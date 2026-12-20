//! Update All on a schedule (#2108).
//!
//! The Repositories page's **Update N repositories** button fast-forwards
//! every repository's default branch. This module runs that same path on a
//! timer the user sets -- every N minutes, every N hours, or daily at a
//! time -- whether or not the window is open, which is why it is a backend
//! loop and not a frontend timer.
//!
//! It owns *when*, and nothing else. The pull itself is
//! `commands::run_update_all`, the function the button's command calls, so
//! a scheduled run has exactly the button's refusal set and shares its
//! one-run-at-a-time registry slot. `invariants.rs` keeps it that way.
//!
//! # When a run is due
//!
//! [`next_due`] is a pure function of the setting, the last run and the
//! wall clock, recomputed on every turn from one anchor and never by
//! counting intervals. That is what makes a machine that slept through ten
//! intervals run once on wake: `now >= due`, one run, which moves the
//! anchor, and the next `due` is in the future. The loop waits at most a
//! minute at a time because `tokio::time::sleep` does not advance while
//! the machine is suspended.

use super::runs::{Origin, UpdateAllError, UpdateAllState};
use crate::background::{Cycle, Task};
use crate::store::{open_db, settings};
use crate::worktrees::{UpdateAllReport, UpdateResult};
use jiff::civil::{Date, DateTime};
use jiff::tz::{AmbiguousOffset, TimeZone};
use jiff::{SignedDuration, Timestamp, ZonedDateTime};
use serde::{Deserialize, Serialize};
use std::future::Future;
use std::time::Duration;
use tokio::sync::Notify;

/// Fewest minutes between runs. A run over unreachable remotes can take
/// minutes, and every run fetches once per repository from each git host.
pub const MIN_MINUTES: u32 = 5;
pub const MAX_MINUTES: u32 = 1440;
pub const MIN_HOURS: u32 = 1;
pub const MAX_HOURS: u32 = 168;

/// The longest the loop waits before looking at the clock again.
pub const RECHECK: Duration = Duration::from_secs(60);

/// How long after a run that reached no remote the next attempt is made,
/// when the ordinary schedule would wait longer. A laptop that wakes before
/// its network is up fails every fetch, and a daily or six-hourly schedule
/// would then leave the branches stale until the next slot.
///
/// Each further no-remote run in a row doubles the wait (15, 30, 60, 120
/// minutes...), so a machine offline all day is not tried every 15 minutes.
/// The wait never passes the ordinary interval, and a daily schedule never
/// retries past its next slot (see [`backoff_ms`], [`streak_before`]).
pub const RETRY: Duration = Duration::from_secs(15 * 60);

/// How long a run may take before System Health calls the loop stalled: the
/// run's own ceiling, checked before each repository, plus a margin for the
/// scan and the repository in progress when it fires. A run is not cut off
/// by this; it only decides when a still-working loop is reported stuck. The
/// 45 repositories at the 30 s git timeout (about 22 minutes, `runs.rs`) is
/// one machine's measurement and not a bound: the ceiling is what bounds a
/// run.
pub const RUN_BUDGET: Duration =
    crate::worktrees::RUN_CEILING.saturating_add(Duration::from_secs(5 * 60));

/// How far ahead of the clock a recorded time may be before the clock is
/// taken to have been set back. Smaller steps are ordinary NTP correction.
const CLOCK_SLACK_MS: i64 = 60_000;

/// The log-dedup key for a scheduled run that reached nothing.
const FAILED_KEY: &str = "repo_schedule.failed";

/// The event the page and the phone listen for: a scheduled run started or
/// ended, or the setting changed. No payload.
pub const EVENT: &str = "repo-update-schedule";

static WAKE: Notify = Notify::const_new();

/// Wake the loop: the setting changed. A permit is stored if the loop is
/// mid-run, so a change made then is not lost.
pub fn wake() {
    WAKE.notify_one();
}

/// How often the default branches are updated.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Schedule {
    #[default]
    Off,
    Minutes {
        every: u32,
    },
    Hours {
        every: u32,
    },
    /// `at` is `HH:MM` in the desktop's local time.
    Daily {
        at: String,
    },
}

/// The stored preference. `since_ms` is stamped by the backend when the
/// setting is saved, so "every 2 hours" set at 10:00 first runs at 12:00.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SchedulePref {
    pub schedule: Schedule,
    pub since_ms: u64,
}

/// How a scheduled run ended.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "camelCase")]
pub enum LastOutcome {
    Done {
        report: UpdateAllReport,
    },
    /// Did not finish. `report` keeps what a run that died had already
    /// done: partial is not nothing.
    Failed {
        reason: String,
        report: Option<UpdateAllReport>,
    },
}

/// The last scheduled run. Written only by the loop, so a manual run never
/// stands in for "the last automatic run".
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LastRun {
    pub started_ms: u64,
    pub finished_ms: u64,
    pub outcome: LastOutcome,
    /// How many scheduled runs in a row, this one included, reached no
    /// remote under the current setting. 0 for a run that reached one.
    /// Stored with the run, so the backoff survives a restart; a record
    /// written before this field existed reads as 0 (see [`failures`]).
    #[serde(default)]
    pub consecutive_failed: u32,
}

/// Why a schedule is refused, in words for the user. Rejected, not
/// clamped: a value silently changed would contradict what was typed.
pub fn validate(schedule: &Schedule) -> Result<(), String> {
    match schedule {
        Schedule::Off => Ok(()),
        Schedule::Minutes { every } if (MIN_MINUTES..=MAX_MINUTES).contains(every) => Ok(()),
        Schedule::Minutes { .. } => Err(format!(
            "minutes must be between {MIN_MINUTES} and {MAX_MINUTES}"
        )),
        Schedule::Hours { every } if (MIN_HOURS..=MAX_HOURS).contains(every) => Ok(()),
        Schedule::Hours { .. } => Err(format!("hours must be between {MIN_HOURS} and {MAX_HOURS}")),
        Schedule::Daily { at } => parse_time(at)
            .map(|_| ())
            .ok_or_else(|| "the time must be HH:MM, from 00:00 to 23:59".to_string()),
    }
}

/// `HH:MM`, two digits each, 00:00 to 23:59.
fn parse_time(at: &str) -> Option<(u32, u32)> {
    let (h, m) = at.split_once(':')?;
    let two_digits = |s: &str| s.len() == 2 && s.bytes().all(|b| b.is_ascii_digit());
    if !two_digits(h) || !two_digits(m) {
        return None;
    }
    let (h, m): (u32, u32) = (h.parse().ok()?, m.parse().ok()?);
    (h < 24 && m < 60).then_some((h, m))
}

/// The local time `h:m` on `date` in `tz`. A time a DST gap skips moves to
/// the first valid minute after it (the transition instant itself), not
/// jiff's own rule, which would shift it by the gap's length. A time clocks
/// repeat (they went back) takes the earlier of the two.
fn slot(tz: &TimeZone, date: Date, h: u32, m: u32) -> Option<ZonedDateTime> {
    let mut t = DateTime::new(
        date.year(),
        date.month(),
        date.day(),
        h as i8,
        m as i8,
        0,
        0,
    )
    .ok()?;
    // No gap is longer than a few hours.
    for _ in 0..=240 {
        let ambiguous = tz.to_ambiguous_timestamp(t);
        if !matches!(ambiguous.offset(), AmbiguousOffset::Gap { .. }) {
            return ambiguous
                .earlier()
                .ok()
                .map(|at| at.to_zoned_datetime(tz.clone()));
        }
        t = t.checked_add(SignedDuration::from_mins(1)).ok()?;
    }
    None
}

/// `ms` since the epoch, read in `tz`.
fn zoned_from_ms(ms: i64, tz: &TimeZone) -> Option<ZonedDateTime> {
    Some(
        Timestamp::from_millisecond(ms)
            .ok()?
            .to_zoned_datetime(tz.clone()),
    )
}

fn millis(t: &ZonedDateTime) -> i64 {
    t.timestamp().as_millisecond()
}

/// Whether the last run counts as a failure for scheduling, health and the
/// log: it did not finish, or every repository it tried failed.
fn failed(record: &LastRun) -> bool {
    match &record.outcome {
        LastOutcome::Failed { .. } => true,
        LastOutcome::Done { report } => reached_nothing(report),
    }
}

/// How many no-remote runs in a row `record` ends. A failed record written
/// before the count was stored reads as the first.
fn failures(record: &LastRun) -> u32 {
    if failed(record) {
        record.consecutive_failed.max(1)
    } else {
        0
    }
}

/// The wait after the `n`th no-remote run in a row: [`RETRY`], doubled for
/// each one after the first. The doubling stops long after any interval's
/// cap, so a long streak cannot overflow.
fn backoff_ms(n: u32) -> i64 {
    let doublings = n.saturating_sub(1).min(20);
    (RETRY.as_millis() as i64).saturating_mul(1_i64 << doublings)
}

/// The no-remote streak a run at `now` continues: the last run's, when it
/// failed under the current setting and, for a daily schedule, no slot has
/// come round since it started. A slot run starts the count again, so a
/// daily retry waits 15 minutes after each morning's failure.
fn streak_before(pref: &SchedulePref, last: Option<&LastRun>, now: &ZonedDateTime) -> u32 {
    let Some(l) = last.filter(|_| retrying(pref, last, millis(now))) else {
        return 0;
    };
    if let Schedule::Daily { at } = &pref.schedule {
        let slot_since = parse_time(at)
            .and_then(|hm| slots_around(now, hm))
            .is_some_and(|(prev, _)| millis(&prev) > ms_i64(l.started_ms));
        if slot_since {
            return 0;
        }
    }
    failures(l)
}

/// When the next run is due, and whether that time is an early retry after
/// runs that reached no remote rather than the ordinary next run.
#[derive(Debug, Clone, PartialEq)]
pub struct Due {
    pub at: ZonedDateTime,
    pub retry: bool,
}

/// When the next run is due, or `None` when the schedule is off (or holds
/// a time that cannot be read, which [`load_pref`] already turns into Off).
pub fn next_due(
    pref: &SchedulePref,
    last: Option<&LastRun>,
    now: &ZonedDateTime,
) -> Option<ZonedDateTime> {
    plan(pref, last, now).map(|d| d.at)
}

/// [`next_due`], saying whether it is a retry.
///
/// A result at or before `now` means due now.
///
/// A recorded time (the last run's, or the setting's own stamp) well ahead
/// of the clock means the clock was set back, so it cannot say when to run:
/// due now. That is stateless on purpose; the run writes a record on the
/// corrected clock, which is the only thing that counts from then on, so
/// every later turn is ordinary. Capping the anchor instead would be
/// recomputed, and pushed out again, on every turn.
///
/// After runs that reached no remote the wait is the backoff
/// ([`backoff_ms`]) while that is shorter than the interval, and the
/// interval once it is not: the cap is the ordinary run, not a retry.
pub fn plan(pref: &SchedulePref, last: Option<&LastRun>, now: &ZonedDateTime) -> Option<Due> {
    let now_ms = millis(now);
    let interval_ms = match &pref.schedule {
        Schedule::Off => return None,
        Schedule::Minutes { every } => i64::from(*every) * 60_000,
        Schedule::Hours { every } => i64::from(*every) * 3_600_000,
        Schedule::Daily { at } => return daily_due(pref, last, now, parse_time(at)?),
    };
    // From the later of "set" and "last finished": a long run is not
    // followed straight away by another.
    let anchor = stamp(pref.since_ms, now_ms).max(last.map_or(0, |l| ms_i64(l.finished_ms)));
    if last.is_some_and(|l| ahead_of(l.finished_ms, now_ms)) {
        return Some(Due {
            at: now.clone(),
            retry: false,
        });
    }
    let retry_ms = last
        .filter(|_| retrying(pref, last, now_ms))
        .map(|l| backoff_ms(failures(l)))
        .filter(|&b| b < interval_ms);
    let wait = retry_ms.unwrap_or(interval_ms);
    zoned_from_ms(anchor.saturating_add(wait), now.time_zone()).map(|at| Due {
        at,
        retry: retry_ms.is_some(),
    })
}

/// A stored time as the clock's type. Past i64 is corrupt; it reads as the
/// largest time rather than wrapping into the past.
fn ms_i64(ms: u64) -> i64 {
    i64::try_from(ms).unwrap_or(i64::MAX)
}

/// Whether a recorded time is further ahead of the clock than ordinary
/// correction explains.
fn ahead_of(recorded_ms: u64, now_ms: i64) -> bool {
    ms_i64(recorded_ms) > now_ms.saturating_add(CLOCK_SLACK_MS)
}

/// When the setting was saved, as the clock now reads. A stamp ahead of the
/// clock was written by a clock that has since been set back, so it says
/// nothing about when to wait: it counts as "long ago", which makes the
/// first run due at once. Clamping it to now instead would be recomputed,
/// and pushed out again, on every turn, and keeping it would hold the anchor
/// in the future after the run that was due has run.
fn stamp(since_ms: u64, now_ms: i64) -> i64 {
    if ahead_of(since_ms, now_ms) {
        0
    } else {
        ms_i64(since_ms)
    }
}

/// The last run failed, and was made under the current setting.
fn retrying(pref: &SchedulePref, last: Option<&LastRun>, now_ms: i64) -> bool {
    last.is_some_and(|l| failed(l) && ms_i64(l.finished_ms) >= stamp(pref.since_ms, now_ms))
}

/// The daily slot at or before `now`, and the one after it.
fn slots_around(now: &ZonedDateTime, (h, m): (u32, u32)) -> Option<(ZonedDateTime, ZonedDateTime)> {
    let tz = now.time_zone();
    let today = now.date();
    let todays = slot(tz, today, h, m)?;
    Some(if todays <= *now {
        (todays, slot(tz, today.tomorrow().ok()?, h, m)?)
    } else {
        (slot(tz, today.yesterday().ok()?, h, m)?, todays)
    })
}

fn daily_due(
    pref: &SchedulePref,
    last: Option<&LastRun>,
    now: &ZonedDateTime,
    hm: (u32, u32),
) -> Option<Due> {
    let tz = now.time_zone();
    let (prev, next) = slots_around(now, hm)?;
    let now_ms = millis(now);
    let ordinary = |at| Some(Due { at, retry: false });
    let latest = stamp(pref.since_ms, now_ms).max(last.map_or(0, |l| ms_i64(l.started_ms)));
    if last.is_some_and(|l| ahead_of(l.started_ms, now_ms)) {
        return ordinary(now.clone());
    }
    // A slot that passed since the last run (or since the setting was
    // saved) is missed, so due now.
    if latest < millis(&prev) {
        return ordinary(prev);
    }
    // Otherwise the next slot, or an earlier retry of a run that reached
    // nothing, never past that slot.
    match last.filter(|_| retrying(pref, last, now_ms)) {
        Some(l) => {
            let finished = ms_i64(l.finished_ms);
            let retry = zoned_from_ms(finished.saturating_add(backoff_ms(failures(l))), tz)?;
            if retry < next {
                Some(Due {
                    at: retry,
                    retry: true,
                })
            } else {
                ordinary(next)
            }
        }
        None => ordinary(next),
    }
}

// ---------------------------------------------------------------------
// Persistence.
// ---------------------------------------------------------------------

/// The preference. Absent, unreadable (written by a newer build) or holding
/// a schedule that fails [`validate`]: Off.
pub fn load_pref(conn: &rusqlite::Connection) -> SchedulePref {
    settings::get::<SchedulePref>(conn, settings::keys::REPO_UPDATE_SCHEDULE)
        .ok()
        .flatten()
        .filter(|p| validate(&p.schedule).is_ok())
        .unwrap_or_default()
}

pub fn store_pref(conn: &rusqlite::Connection, pref: &SchedulePref) -> Result<(), String> {
    settings::set(conn, settings::keys::REPO_UPDATE_SCHEDULE, pref).map_err(|e| e.to_string())
}

/// The last scheduled run. Strict: a record that cannot be read is an
/// error, never "not yet run".
pub fn load_last(conn: &rusqlite::Connection) -> Result<Option<LastRun>, String> {
    settings::get_strict(conn, settings::keys::REPO_UPDATE_SCHEDULE_LAST).map_err(|e| e.to_string())
}

pub fn store_last(conn: &rusqlite::Connection, last: &LastRun) -> Result<(), String> {
    settings::set(conn, settings::keys::REPO_UPDATE_SCHEDULE_LAST, last).map_err(|e| e.to_string())
}

/// What the page is told about the last automatic run.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "state", rename_all = "camelCase")]
pub enum LastView {
    NotYetRun,
    Unreadable {
        reason: String,
    },
    Ran(LastRun),
    /// The loop's newest run, newer than the stored one because writing it
    /// down failed. Shown, since the loop anchors on it, but not as stored.
    Unrecorded {
        run: LastRun,
        reason: String,
    },
}

/// What `get_repo_update_schedule` returns.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    pub schedule: Schedule,
    pub since_ms: u64,
    pub last: LastView,
    /// `None` only when the schedule is off.
    pub next_due_ms: Option<u64>,
    /// `next_due_ms` is an early retry after runs that reached no remote,
    /// not the schedule's ordinary next run.
    pub next_is_retry: bool,
    /// Whether an Update All run, of either origin, is going.
    pub running: bool,
    /// This computer's time zone could not be determined, so a daily time is
    /// read as UTC. Said, not hidden: the page qualifies the time it shows.
    pub zone_unknown: bool,
}

/// A run the loop made but could not write down, and why.
#[derive(Debug, Clone, PartialEq)]
pub struct Unrecorded {
    pub run: LastRun,
    pub reason: String,
}

/// The loop's newest run while storing it has failed, for the page: the
/// loop anchors on it, so the page must show it, and say it is not stored.
#[derive(Debug)]
struct Held(std::sync::Mutex<Option<Unrecorded>>);

impl Held {
    const fn new() -> Self {
        Held(std::sync::Mutex::new(None))
    }

    /// After a run was written down (or not): a failed write holds the run,
    /// a successful one makes the store the record again.
    fn note(&self, record: &LastRun, write: &Result<(), String>) {
        let next = write.as_ref().err().map(|reason| Unrecorded {
            run: record.clone(),
            reason: reason.clone(),
        });
        *self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = next;
    }

    fn get(&self) -> Option<Unrecorded> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }
}

/// The process's held run, written by the loop and read by the command.
static UNRECORDED: Held = Held::new();

/// The last run to show: the stored one, unless the loop holds a newer run
/// it could not store. That run is what the loop anchors on, so the page
/// shows it, marked as not stored rather than passed off as the record.
fn last_view(stored: Result<Option<LastRun>, String>, held: Option<Unrecorded>) -> LastView {
    match (stored, held) {
        (Ok(Some(s)), Some(h)) if s.finished_ms >= h.run.finished_ms => LastView::Ran(s),
        (_, Some(Unrecorded { run, reason })) => LastView::Unrecorded { run, reason },
        (Ok(Some(s)), None) => LastView::Ran(s),
        (Ok(None), None) => LastView::NotYetRun,
        (Err(reason), None) => LastView::Unreadable { reason },
    }
}

pub fn status(
    pref: &SchedulePref,
    last: Result<Option<LastRun>, String>,
    unrecorded: Option<Unrecorded>,
    running: bool,
    now: &ZonedDateTime,
) -> Status {
    let last = last_view(last, unrecorded);
    let anchor = match &last {
        LastView::Ran(l) | LastView::Unrecorded { run: l, .. } => Some(l),
        LastView::NotYetRun | LastView::Unreadable { .. } => None,
    };
    let due = plan(pref, anchor, now);
    Status {
        schedule: pref.schedule.clone(),
        since_ms: pref.since_ms,
        next_due_ms: due.as_ref().map(|d| millis(&d.at).max(0) as u64),
        next_is_retry: due.is_some_and(|d| d.retry),
        last,
        running,
        zone_unknown: now.time_zone().is_unknown(),
    }
}

// ---------------------------------------------------------------------
// The loop.
// ---------------------------------------------------------------------

/// What one attempt at a run came to.
#[derive(Debug, Clone, PartialEq)]
pub enum Attempt {
    /// Another run holds the slot. Nothing was started.
    Busy,
    Done(UpdateAllReport),
    Failed {
        reason: String,
        report: Option<UpdateAllReport>,
    },
}

/// What the loop does next.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Next {
    /// Off: wait for [`wake`], with no deadline.
    Park,
    /// Look at the clock again after this long (or on [`wake`]).
    Wait(Duration),
    /// A run just ended: recompute at once.
    Again,
}

/// A run that reached nothing: every repository it tried failed. Offline
/// looks like this, and one repository's bad remote does not.
pub fn reached_nothing(report: &UpdateAllReport) -> bool {
    let failed = report
        .outcomes
        .iter()
        .filter(|o| matches!(o.result, UpdateResult::Failed { .. }))
        .count();
    let reached = report
        .outcomes
        .iter()
        .filter(|o| {
            matches!(
                o.result,
                UpdateResult::Updated { .. } | UpdateResult::AlreadyLevel
            )
        })
        .count();
    failed > 0 && reached == 0
}

fn now_ms() -> u64 {
    crate::background::now_ms()
}

/// One turn of the loop, recorded on `task`. `run` is called only when a
/// run is due. Returns what to do next, the record to store (none when
/// nothing ran or the slot was busy), and whether the task crossed into
/// degraded.
pub async fn turn<F, Fut>(
    task: &Task,
    pref: &SchedulePref,
    last: Option<&LastRun>,
    now: &ZonedDateTime,
    run: F,
) -> (Next, Option<LastRun>, bool)
where
    F: FnOnce() -> Fut,
    Fut: Future<Output = Attempt>,
{
    let Some(due) = next_due(pref, last, now) else {
        task.park();
        return (Next::Park, None, false);
    };
    let until = millis(&due) - millis(now);
    if until > 0 {
        let wait = Duration::from_millis(until as u64).min(RECHECK);
        task.tick(wait);
        return (Next::Wait(wait), None, false);
    }
    let started_ms = now_ms();
    // A long run is working, not stalled: give System Health the run's own
    // budget before it calls the loop stuck.
    task.tick(RUN_BUDGET);
    let attempt = run().await;
    let finished_ms = now_ms().max(started_ms);
    let (outcome, cycle) = match attempt {
        // Nothing recorded, nothing counted: the anchor has not moved, so
        // it runs once the other run ends.
        Attempt::Busy => {
            task.tick(RECHECK);
            return (Next::Wait(RECHECK), None, false);
        }
        Attempt::Done(report) => {
            let cycle = if reached_nothing(&report) {
                Cycle::Failed("no repository could be reached".into())
            } else {
                Cycle::Ok
            };
            (LastOutcome::Done { report }, cycle)
        }
        Attempt::Failed { reason, report } => {
            let cycle = Cycle::Failed(crate::redact::redact(&reason));
            (LastOutcome::Failed { reason, report }, cycle)
        }
    };
    let crossed = task.record_cycle(&[cycle]);
    task.tick(RECHECK);
    let mut record = LastRun {
        started_ms,
        finished_ms,
        outcome,
        consecutive_failed: 0,
    };
    if failed(&record) {
        record.consecutive_failed = streak_before(pref, last, now).saturating_add(1);
    }
    (Next::Again, Some(record), crossed)
}

/// The record the next turn anchors on: the newest run this process made,
/// else the stored one. Preferring the in-memory record is what keeps a
/// failed write from re-arming the schedule: the store would still hold the
/// run before, and the loop would run again at once.
fn anchor_record(held: Option<&LastRun>, stored: Option<LastRun>) -> Option<LastRun> {
    held.cloned().or(stored)
}

/// Whether an Update All run holds the slot. Checked before a scheduled run
/// scans anything, so a long manual run is not rescanned every minute just
/// to be refused.
fn is_busy(runs: &super::runs::UpdateAllRuns) -> bool {
    matches!(runs.state(), Some(UpdateAllState::Running { .. }))
}

/// [`status`] from the settings database at `db`. `Err` when it cannot be
/// opened: the schedule is then unknown, which is not the same as Off.
pub fn status_at(
    db: &std::path::Path,
    running: bool,
    now: &ZonedDateTime,
) -> Result<Status, String> {
    let conn = open_db(db).map_err(|e| e.to_string())?;
    Ok(status_of(&conn, running, now))
}

/// [`status`] from a connection already held, so a command that has just
/// written the setting reports from that write's own connection.
pub fn status_of(conn: &rusqlite::Connection, running: bool, now: &ZonedDateTime) -> Status {
    status(
        &load_pref(conn),
        load_last(conn),
        UNRECORDED.get(),
        running,
        now,
    )
}

type Stored = (SchedulePref, Result<Option<LastRun>, String>);

async fn read_store(app: &tauri::AppHandle) -> Result<Stored, String> {
    let db = crate::commands::db_path(app);
    crate::commands::off_main_thread(move || {
        let conn = open_db(&db).map_err(|e| e.to_string())?;
        Ok((load_pref(&conn), load_last(&conn)))
    })
    .await
}

async fn persist(app: &tauri::AppHandle, record: LastRun) -> Result<(), String> {
    let db = crate::commands::db_path(app);
    crate::commands::off_main_thread(move || {
        let conn = open_db(&db).map_err(|e| e.to_string())?;
        store_last(&conn, &record)
    })
    .await
}

/// Log the settings becoming unreadable once, with reminders, and once when
/// they can be read again.
fn note_store_read(error: Option<&str>) {
    use crate::log_dedup::{log_cleared, log_while};
    match error {
        Some(e) => log_while!(warn, "repo_schedule.read", "scheduled update: {e}"),
        None => log_cleared!(
            "repo_schedule.read",
            "scheduled update can read its settings again"
        ),
    }
}

/// Log a run that could not be recorded once, with reminders. The loop
/// still waits for the next interval, from the record it holds.
fn note_store_write(result: &Result<(), String>) {
    use crate::log_dedup::{log_cleared, log_while};
    match result {
        Err(e) => log_while!(
            warn,
            "repo_schedule.write",
            "scheduled update: could not record the run: {e}"
        ),
        Ok(()) => log_cleared!(
            "repo_schedule.write",
            "scheduled update can record runs again"
        ),
    }
}

/// Log how a run ended: a failure once, with reminders, and its recovery.
fn note_run(record: &LastRun) {
    use crate::log_dedup::{log_cleared, log_while};
    if failed(record) {
        log_while!(
            warn,
            FAILED_KEY,
            "scheduled repository update reached no remote"
        );
    } else {
        log_cleared!(
            FAILED_KEY,
            "scheduled repository update reached its remotes again"
        );
    }
}

async fn pause(next: Next) {
    match next {
        Next::Park => WAKE.notified().await,
        Next::Wait(wait) => {
            tokio::select! {
                _ = WAKE.notified() => {}
                _ = tokio::time::sleep(wait) => {}
            }
        }
        Next::Again => {}
    }
}

/// The log-dedup key for a local time zone that cannot be determined.
const ZONE_KEY: &str = "repo_schedule.zone";

/// Now, in this computer's zone. When the zone cannot be determined jiff
/// falls back to UTC; that is said once in the log and on the page
/// ([`Status::zone_unknown`]) rather than left to look like a wrong time.
pub fn local_now() -> ZonedDateTime {
    use crate::log_dedup::{log_cleared, log_while};
    let now = ZonedDateTime::now();
    if now.time_zone().is_unknown() {
        log_while!(
            warn,
            ZONE_KEY,
            "the local time zone is unknown: a daily update time is read as UTC"
        );
    } else {
        log_cleared!(ZONE_KEY, "the local time zone is known again");
    }
    now
}

/// Start once at desktop setup.
pub fn spawn(app: tauri::AppHandle) {
    use crate::background::{announce_degraded, REPO_SCHEDULE};
    use tauri::Emitter;
    tauri::async_runtime::spawn(async move {
        // The newest run this process made, kept even if it could not be
        // written down.
        let mut held: Option<LastRun> = None;
        loop {
            let (pref, stored) = match read_store(&app).await {
                Ok(stored) => stored,
                Err(e) => {
                    note_store_read(Some(&e));
                    pause(Next::Wait(RECHECK)).await;
                    continue;
                }
            };
            note_store_read(None);
            // An unreadable record anchors on the setting alone.
            let anchor = anchor_record(held.as_ref(), stored.ok().flatten());
            let (next, record, crossed) =
                turn(&REPO_SCHEDULE, &pref, anchor.as_ref(), &local_now(), || {
                    attempt(&app)
                })
                .await;
            if let Some(record) = record {
                note_run(&record);
                let written = persist(&app, record.clone()).await;
                note_store_write(&written);
                UNRECORDED.note(&record, &written);
                held = Some(record);
                let _ = app.emit(EVENT, ());
            }
            announce_degraded(&app, &REPO_SCHEDULE, crossed);
            pause(next).await;
        }
    });
}

/// One scheduled run, through the same function the button uses.
async fn attempt(app: &tauri::AppHandle) -> Attempt {
    use tauri::{Emitter, Manager};
    if is_busy(&app.state::<super::runs::UpdateAllRuns>()) {
        return Attempt::Busy;
    }
    let _ = app.emit(EVENT, ());
    match crate::commands::run_update_all(app, None, Origin::Scheduled).await {
        Ok(report) => Attempt::Done(report),
        Err(UpdateAllError::Busy) => Attempt::Busy,
        Err(UpdateAllError::Failed { reason, partial }) => Attempt::Failed {
            reason,
            report: partial,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::log_dedup::{Gate, Line, REMINDER_EVERY};
    use crate::worktrees::RepoUpdateOutcome;
    use std::sync::atomic::{AtomicBool, Ordering};
    use tempfile::TempDir;

    fn tz() -> TimeZone {
        TimeZone::UTC
    }

    fn local(zone: &TimeZone, y: i16, mo: i8, d: i8, h: i8, mi: i8) -> ZonedDateTime {
        DateTime::new(y, mo, d, h, mi, 0, 0)
            .unwrap()
            .to_zoned_datetime(zone.clone())
            .unwrap()
    }

    fn at(day: u32, h: u32, m: u32) -> ZonedDateTime {
        local(&tz(), 2026, 12, day as i8, h as i8, m as i8)
    }

    fn ms(d: &ZonedDateTime) -> u64 {
        millis(d) as u64
    }

    fn pref(schedule: Schedule, since: &ZonedDateTime) -> SchedulePref {
        SchedulePref {
            schedule,
            since_ms: ms(since),
        }
    }

    fn report(results: Vec<UpdateResult>) -> UpdateAllReport {
        UpdateAllReport {
            diagnostics: vec![],
            outcomes: results
                .into_iter()
                .enumerate()
                .map(|(i, result)| RepoUpdateOutcome {
                    path: format!("/r{i}"),
                    result,
                })
                .collect(),
            cancelled: false,
            timed_out: false,
            unreadable: vec![],
        }
    }

    fn ran(started: &ZonedDateTime, finished: &ZonedDateTime) -> LastRun {
        LastRun {
            consecutive_failed: 0,
            started_ms: ms(started),
            finished_ms: ms(finished),
            outcome: LastOutcome::Done {
                report: report(vec![UpdateResult::AlreadyLevel]),
            },
        }
    }

    // ---- types and validation ----

    #[test]
    fn the_setting_round_trips_through_json() {
        for s in [
            Schedule::Off,
            Schedule::Minutes { every: 30 },
            Schedule::Hours { every: 2 },
            Schedule::Daily { at: "09:30".into() },
        ] {
            let p = SchedulePref {
                schedule: s,
                since_ms: 7,
            };
            let back: SchedulePref =
                serde_json::from_str(&serde_json::to_string(&p).unwrap()).expect("round trip");
            assert_eq!(back, p);
        }
        assert_eq!(
            serde_json::to_value(Schedule::Hours { every: 2 }).unwrap(),
            serde_json::json!({"kind": "hours", "every": 2})
        );
    }

    #[test]
    fn an_unknown_kind_does_not_parse() {
        assert!(serde_json::from_str::<Schedule>(r#"{"kind":"weekly"}"#).is_err());
    }

    #[test]
    fn every_bound_is_accepted_and_refused_on_both_sides() {
        let m = |every| validate(&Schedule::Minutes { every });
        let h = |every| validate(&Schedule::Hours { every });
        assert!(m(4).is_err() && m(5).is_ok() && m(1440).is_ok() && m(1441).is_err());
        assert!(h(0).is_err() && h(1).is_ok() && h(168).is_ok() && h(169).is_err());
        let d = |at: &str| validate(&Schedule::Daily { at: at.into() });
        assert!(d("00:00").is_ok() && d("23:59").is_ok());
        for bad in ["24:00", "9:00", "09:60", "09:5", "ab:cd", "0900", ""] {
            assert!(d(bad).is_err(), "{bad:?} must be refused");
        }
        assert!(validate(&Schedule::Off).is_ok());
    }

    // ---- next_due ----

    #[test]
    fn off_is_never_due() {
        let now = at(18, 12, 0);
        assert_eq!(next_due(&pref(Schedule::Off, &now), None, &now), None);
    }

    #[test]
    fn the_first_run_is_one_interval_after_the_setting_was_saved() {
        let set = at(18, 10, 0);
        let p = pref(Schedule::Hours { every: 2 }, &set);
        assert_eq!(next_due(&p, None, &at(18, 10, 1)), Some(at(18, 12, 0)));
    }

    #[test]
    fn the_interval_counts_from_when_the_last_run_finished_not_started() {
        let p = pref(Schedule::Minutes { every: 5 }, &at(18, 8, 0));
        let last = ran(&at(18, 10, 0), &at(18, 10, 22));
        assert_eq!(
            next_due(&p, Some(&last), &at(18, 10, 23)),
            Some(at(18, 10, 27))
        );
    }

    #[test]
    fn ten_missed_intervals_are_one_run_and_then_the_next_is_in_the_future() {
        let p = pref(Schedule::Minutes { every: 30 }, &at(18, 0, 0));
        let last = ran(&at(18, 1, 0), &at(18, 1, 1));
        // Asleep for five hours: ten intervals went by.
        let woke = at(18, 6, 2);
        let due = next_due(&p, Some(&last), &woke).unwrap();
        assert!(due <= woke, "overdue means run now");
        // The run happens once, and finishes at wake time.
        let after = ran(&woke, &woke);
        let next = next_due(&p, Some(&after), &woke).unwrap();
        assert!(next > woke, "one run, not ten");
        assert_eq!(next, at(18, 6, 32));
    }

    #[test]
    fn daily_waits_for_todays_slot_and_then_for_tomorrows() {
        let p = pref(Schedule::Daily { at: "14:00".into() }, &at(17, 9, 0));
        let yesterday_run = ran(&at(17, 14, 0), &at(17, 14, 1));
        assert_eq!(
            next_due(&p, Some(&yesterday_run), &at(18, 9, 0)),
            Some(at(18, 14, 0))
        );
        let todays_run = ran(&at(18, 14, 0), &at(18, 14, 1));
        assert_eq!(
            next_due(&p, Some(&todays_run), &at(18, 15, 0)),
            Some(at(19, 14, 0))
        );
    }

    #[test]
    fn daily_that_missed_a_slot_is_due_now() {
        let p = pref(Schedule::Daily { at: "14:00".into() }, &at(16, 9, 0));
        let last = ran(&at(17, 14, 0), &at(17, 14, 1));
        let now = at(18, 20, 0);
        // Yesterday's run is before today's 14:00 slot, which passed.
        let due = next_due(&p, Some(&last), &now).unwrap();
        assert_eq!(due, at(18, 14, 0));
        assert!(due <= now);
    }

    #[test]
    fn daily_set_after_todays_slot_waits_for_tomorrow() {
        let p = pref(Schedule::Daily { at: "09:00".into() }, &at(18, 10, 0));
        assert_eq!(next_due(&p, None, &at(18, 10, 5)), Some(at(19, 9, 0)));
    }

    fn new_york() -> TimeZone {
        TimeZone::get("America/New_York").unwrap()
    }

    #[test]
    fn an_unknown_local_zone_is_reported_not_hidden_and_reads_the_time_as_utc() {
        let unknown = DateTime::new(2026, 12, 18, 10, 5, 0, 0)
            .unwrap()
            .to_zoned_datetime(TimeZone::unknown())
            .unwrap();
        assert!(unknown.time_zone().is_unknown());
        let p = pref(Schedule::Daily { at: "09:00".into() }, &at(18, 10, 0));
        let s = status(&p, Ok(None), None, false, &unknown);
        assert!(s.zone_unknown, "the page must be told");
        // The slot is read as UTC: tomorrow 09:00Z.
        assert_eq!(s.next_due_ms, Some(ms(&at(19, 9, 0))));
        let known = status(&p, Ok(None), None, false, &at(18, 10, 5));
        assert!(!known.zone_unknown);
    }

    #[test]
    fn a_time_inside_a_dst_gap_moves_to_the_first_valid_minute_after_it() {
        // 2027-03-14: clocks jump from 02:00 EST to 03:00 EDT, so 02:30 does
        // not exist. The first valid minute is 03:00 -- not jiff's own
        // reading of 02:30, which would be 03:30.
        let ny = new_york();
        let date = Date::new(2027, 3, 14).unwrap();
        let got = slot(&ny, date, 2, 30).unwrap();
        assert_eq!(got, local(&ny, 2027, 3, 14, 3, 0));
        assert_eq!(got.timestamp().to_string(), "2027-03-14T07:00:00Z");
        // The edges of the gap: the last valid minute before, and a plain one.
        assert_eq!(
            slot(&ny, date, 1, 59).unwrap().timestamp().to_string(),
            "2027-03-14T06:59:00Z"
        );
        assert_eq!(
            slot(&ny, date, 3, 0).unwrap().timestamp().to_string(),
            "2027-03-14T07:00:00Z"
        );
    }

    #[test]
    fn an_ambiguous_time_takes_the_earlier_one() {
        // 2027-11-07: 01:30 happens twice, first in EDT (05:30Z), then in EST.
        let ny = new_york();
        let got = slot(&ny, Date::new(2027, 11, 7).unwrap(), 1, 30).unwrap();
        assert_eq!(got.timestamp().to_string(), "2027-11-07T05:30:00Z");
    }

    #[test]
    fn a_daily_schedule_across_a_real_dst_change_keeps_the_local_time() {
        let ny = new_york();
        // Saturday evening before the spring-forward: the next 09:00 is
        // Sunday's, which is 13:00Z (EDT), a day less an hour away.
        let now = local(&ny, 2027, 3, 13, 20, 0);
        let p = pref(
            Schedule::Daily { at: "09:00".into() },
            &local(&ny, 2027, 3, 1, 0, 0),
        );
        let last = LastRun {
            consecutive_failed: 0,
            started_ms: ms(&local(&ny, 2027, 3, 13, 9, 0)),
            finished_ms: ms(&local(&ny, 2027, 3, 13, 9, 5)),
            outcome: LastOutcome::Done {
                report: report(vec![UpdateResult::AlreadyLevel]),
            },
        };
        let due = next_due(&p, Some(&last), &now).unwrap();
        assert_eq!(due, local(&ny, 2027, 3, 14, 9, 0));
        assert_eq!(due.timestamp().to_string(), "2027-03-14T13:00:00Z");
        // A slot in the gap is due at the transition itself.
        let gap = pref(
            Schedule::Daily { at: "02:30".into() },
            &local(&ny, 2027, 3, 1, 0, 0),
        );
        let ran_yesterday = LastRun {
            consecutive_failed: 0,
            started_ms: ms(&local(&ny, 2027, 3, 13, 2, 30)),
            finished_ms: ms(&local(&ny, 2027, 3, 13, 2, 35)),
            outcome: LastOutcome::Done {
                report: report(vec![UpdateResult::AlreadyLevel]),
            },
        };
        let due = next_due(&gap, Some(&ran_yesterday), &local(&ny, 2027, 3, 14, 1, 0)).unwrap();
        assert_eq!(due.timestamp().to_string(), "2027-03-14T07:00:00Z");
    }

    #[test]
    fn a_clock_set_back_still_runs_on_the_next_turns_not_when_the_old_clock_returns() {
        // The last run is recorded a week ahead of the (corrected) clock.
        let last = ran(&at(25, 10, 0), &at(25, 10, 5));
        for schedule in [
            Schedule::Hours { every: 1 },
            Schedule::Minutes { every: 5 },
            Schedule::Daily { at: "09:00".into() },
        ] {
            let p = pref(schedule, &at(18, 0, 0));
            // Every minute turn: the run is due now each time, until a run
            // writes a record on the new clock.
            for minute in 0..5 {
                let now = at(18, 12, minute);
                let due = next_due(&p, Some(&last), &now).unwrap();
                assert!(due <= now, "{p:?} at {now}: due {due} is still ahead");
            }
            // A run on the new clock makes the following due time ordinary.
            let fresh = ran(&at(18, 12, 5), &at(18, 12, 6));
            let due = next_due(&p, Some(&fresh), &at(18, 12, 7)).unwrap();
            assert!(due > at(18, 12, 7), "{p:?}");
            assert!(due <= at(19, 12, 7), "within one interval or day: {due}");
        }
    }

    #[test]
    fn a_setting_stamped_by_a_clock_that_was_ahead_does_not_make_runs_back_to_back() {
        // Saved a week "ahead", then the clock was corrected back.
        let future_since = at(25, 0, 0);
        for schedule in [
            Schedule::Hours { every: 1 },
            Schedule::Minutes { every: 5 },
            Schedule::Daily { at: "09:00".into() },
        ] {
            let p = pref(schedule.clone(), &future_since);
            // Never run: due at once, since the stamp cannot say when to wait.
            let now = at(18, 12, 0);
            assert!(next_due(&p, None, &now).unwrap() <= now, "{schedule:?}");
            // Then the run happened and was recorded on the corrected clock:
            // every following turn is ordinary, not due again.
            let fresh = ran(&at(18, 12, 0), &at(18, 12, 1));
            for minute in [2, 3, 4] {
                let later = at(18, 12, minute);
                let due = next_due(&p, Some(&fresh), &later).unwrap();
                assert!(
                    due > later,
                    "{schedule:?} at {later}: due {due} is not ahead"
                );
                assert!(
                    due <= at(19, 12, minute),
                    "within one interval or slot: {due}"
                );
            }
            // A record ahead of the clock as well changes nothing about that.
            let ahead = ran(&at(25, 1, 0), &at(25, 1, 1));
            assert!(next_due(&p, Some(&ahead), &now).unwrap() <= now);
        }
    }

    #[test]
    fn a_few_seconds_of_clock_correction_is_not_a_set_back() {
        let p = pref(Schedule::Hours { every: 1 }, &at(18, 0, 0));
        let last = ran(&at(18, 11, 59), &at(18, 12, 0));
        // The clock stepped back 20 s after the run finished.
        let now = at(18, 11, 59) + SignedDuration::from_secs(40);
        assert_eq!(next_due(&p, Some(&last), &now), Some(at(18, 13, 0)));
    }

    fn offline_run(finished: &ZonedDateTime) -> LastRun {
        LastRun {
            consecutive_failed: 0,
            started_ms: ms(finished),
            finished_ms: ms(finished),
            outcome: LastOutcome::Done {
                report: report(vec![UpdateResult::Failed { error: "x".into() }]),
            },
        }
    }

    #[test]
    fn a_run_that_reached_no_remote_is_retried_within_fifteen_minutes() {
        let p = pref(Schedule::Hours { every: 6 }, &at(18, 0, 0));
        let off = offline_run(&at(18, 9, 0));
        assert_eq!(next_due(&p, Some(&off), &at(18, 9, 1)), Some(at(18, 9, 15)));
        // A run that did reach its remotes keeps the ordinary interval.
        let ok = ran(&at(18, 9, 0), &at(18, 9, 0));
        assert_eq!(next_due(&p, Some(&ok), &at(18, 9, 1)), Some(at(18, 15, 0)));
        // A short interval is never stretched to the retry delay.
        let five = pref(Schedule::Minutes { every: 5 }, &at(18, 0, 0));
        assert_eq!(
            next_due(&five, Some(&off), &at(18, 9, 1)),
            Some(at(18, 9, 5))
        );
        // Nor is a run that failed before it could start.
        let died = LastRun {
            outcome: LastOutcome::Failed {
                reason: "no scan roots".into(),
                report: None,
            },
            ..ran(&at(18, 9, 0), &at(18, 9, 0))
        };
        assert_eq!(
            next_due(&p, Some(&died), &at(18, 9, 1)),
            Some(at(18, 9, 15))
        );
    }

    #[test]
    fn a_daily_run_that_reached_no_remote_is_retried_before_the_next_slot() {
        let p = pref(Schedule::Daily { at: "09:00".into() }, &at(17, 0, 0));
        // Opened the laptop at 09:30 with no network yet.
        let off = offline_run(&at(18, 9, 30));
        assert_eq!(
            next_due(&p, Some(&off), &at(18, 9, 31)),
            Some(at(18, 9, 45))
        );
        // A failure right before the next slot waits for the slot, not past it.
        let late = offline_run(&at(18, 8, 55));
        let due = next_due(&p, Some(&late), &at(18, 8, 56)).unwrap();
        assert_eq!(due, at(18, 9, 0));
        // And success goes to tomorrow as before.
        let ok = ran(&at(18, 9, 30), &at(18, 9, 30));
        assert_eq!(next_due(&p, Some(&ok), &at(18, 9, 31)), Some(at(19, 9, 0)));
    }

    // ---- backoff after runs that reached no remote ----

    /// A run that reached no remote, the `n`th in a row.
    /// A stored time past i64 is corrupt, but every reader must read it the
    /// same way: `retrying` wrapped it negative while the others saturated.
    #[test]
    fn a_finish_time_past_i64_reads_as_the_largest_time_everywhere() {
        let now = at(18, 12, 0);
        let p = pref(Schedule::Hours { every: 1 }, &at(18, 9, 0));
        let mut wrapped = offline_run(&at(18, 11, 0));
        wrapped.finished_ms = u64::MAX;
        let mut saturated = wrapped.clone();
        saturated.finished_ms = i64::MAX as u64;
        assert_eq!(
            retrying(&p, Some(&wrapped), millis(&now)),
            retrying(&p, Some(&saturated), millis(&now))
        );
        assert!(retrying(&p, Some(&wrapped), millis(&now)));
        assert_eq!(ms_i64(u64::MAX), i64::MAX);
        assert_eq!(ms_i64(7), 7);
    }

    fn offline_nth(finished: &ZonedDateTime, n: u32) -> LastRun {
        LastRun {
            consecutive_failed: n,
            ..offline_run(finished)
        }
    }

    /// The wait after the `n`th no-remote run in a row, in minutes, and
    /// whether it is reported as a retry.
    fn wait_after(p: &SchedulePref, n: u32) -> (i64, bool) {
        let finished = at(18, 9, 0);
        let due = plan(p, Some(&offline_nth(&finished, n)), &at(18, 9, 1)).unwrap();
        ((millis(&due.at) - millis(&finished)) / 60_000, due.retry)
    }

    #[test]
    fn consecutive_no_remote_runs_back_off_doubling_from_fifteen_minutes() {
        let p = pref(Schedule::Hours { every: 6 }, &at(18, 0, 0));
        let got: Vec<_> = (1..=7).map(|n| wait_after(&p, n)).collect();
        assert_eq!(
            got,
            vec![
                (15, true),
                (30, true),
                (60, true),
                (120, true),
                (240, true),
                // The cap: the ordinary interval, which is the normal run.
                (360, false),
                (360, false),
            ]
        );
        // A very long streak neither overflows nor passes the interval.
        assert_eq!(wait_after(&p, u32::MAX), (360, false));
    }

    #[test]
    fn the_backoff_is_capped_at_the_interval_for_minutes_and_hours() {
        let minutes = pref(Schedule::Minutes { every: 45 }, &at(18, 0, 0));
        let waits: Vec<_> = (1..=4).map(|n| wait_after(&minutes, n).0).collect();
        assert_eq!(waits, vec![15, 30, 45, 45]);
        let hourly = pref(Schedule::Hours { every: 1 }, &at(18, 0, 0));
        let waits: Vec<_> = (1..=4).map(|n| wait_after(&hourly, n).0).collect();
        assert_eq!(waits, vec![15, 30, 60, 60]);
        // An interval shorter than the first retry is never stretched to it,
        // and is the ordinary run, not a retry.
        let short = pref(Schedule::Minutes { every: 5 }, &at(18, 0, 0));
        assert_eq!(wait_after(&short, 1), (5, false));
        assert_eq!(wait_after(&short, 6), (5, false));
    }

    #[test]
    fn a_daily_backoff_never_passes_the_next_slot() {
        let p = pref(Schedule::Daily { at: "09:00".into() }, &at(17, 0, 0));
        let evening = at(18, 20, 0);
        // The fifth in a row waits 4 hours: midnight, before tomorrow's slot.
        let due = plan(&p, Some(&offline_nth(&evening, 5)), &at(18, 20, 1)).unwrap();
        assert_eq!(
            due,
            Due {
                at: at(19, 0, 0),
                retry: true
            }
        );
        // The seventh would wait 16 hours, past the slot: the slot it is.
        let due = plan(&p, Some(&offline_nth(&evening, 7)), &at(18, 20, 1)).unwrap();
        assert_eq!(
            due,
            Due {
                at: at(19, 9, 0),
                retry: false
            }
        );
    }

    /// The streak `turn` records for a run that ended as `attempt`, after
    /// `last`, at `now`.
    async fn streak_after(
        p: &SchedulePref,
        last: Option<&LastRun>,
        now: &ZonedDateTime,
        attempt: Attempt,
    ) -> u32 {
        let task = Task::new("t");
        let (_, rec, _, called) = turn_with(&task, p, last, now, attempt).await;
        assert!(called, "due at {now}");
        rec.expect("recorded").consecutive_failed
    }

    fn offline_attempt() -> Attempt {
        Attempt::Done(report(vec![UpdateResult::Failed { error: "x".into() }]))
    }

    #[tokio::test]
    async fn each_no_remote_run_in_a_row_adds_one_and_a_run_that_reaches_a_remote_resets() {
        let p = pref(Schedule::Hours { every: 6 }, &at(18, 0, 0));
        assert_eq!(
            streak_after(&p, None, &at(18, 6, 0), offline_attempt()).await,
            1
        );
        let third = offline_nth(&at(18, 9, 0), 2);
        let now = at(18, 10, 0);
        assert_eq!(
            streak_after(&p, Some(&third), &now, offline_attempt()).await,
            3
        );
        // A run that died counts as one too.
        let died = Attempt::Failed {
            reason: "no scan roots".into(),
            report: None,
        };
        assert_eq!(streak_after(&p, Some(&third), &now, died).await, 3);
        // Reaching a remote, with updates or with refusals, resets.
        let ok = Attempt::Done(report(vec![UpdateResult::AlreadyLevel]));
        assert_eq!(streak_after(&p, Some(&third), &now, ok).await, 0);
        let refused = Attempt::Done(report(vec![
            UpdateResult::Failed { error: "x".into() },
            UpdateResult::AlreadyLevel,
            UpdateResult::Skipped {
                reason: "dirty".into(),
            },
        ]));
        assert_eq!(streak_after(&p, Some(&third), &now, refused).await, 0);
        // And then the ordinary interval applies.
        let back = ran(&now, &now);
        assert_eq!(
            plan(&p, Some(&back), &at(18, 10, 1)),
            Some(Due {
                at: at(18, 16, 0),
                retry: false
            })
        );
    }

    #[tokio::test]
    async fn changing_the_setting_resets_the_backoff() {
        // Four no-remote runs in a row, then the setting was saved again.
        let streak = offline_nth(&at(18, 9, 0), 4);
        let p = pref(Schedule::Hours { every: 6 }, &at(18, 9, 30));
        // The ordinary first run after a save, not a retry.
        assert_eq!(
            plan(&p, Some(&streak), &at(18, 9, 31)),
            Some(Due {
                at: at(18, 15, 30),
                retry: false
            })
        );
        // And the next no-remote run starts the count again.
        assert_eq!(
            streak_after(&p, Some(&streak), &at(18, 15, 30), offline_attempt()).await,
            1
        );
    }

    #[tokio::test]
    async fn a_daily_slot_restarts_the_backoff() {
        let p = pref(Schedule::Daily { at: "09:00".into() }, &at(17, 0, 0));
        // The seventh retry was last night; this morning's slot run fails.
        let streak = LastRun {
            started_ms: ms(&at(18, 20, 0)),
            ..offline_nth(&at(18, 20, 0), 7)
        };
        let n = streak_after(&p, Some(&streak), &at(19, 9, 0), offline_attempt()).await;
        assert_eq!(n, 1, "the slot run starts the count again");
        // So the next attempt is 15 minutes after it.
        let after_slot = offline_nth(&at(19, 9, 0), n);
        assert_eq!(
            plan(&p, Some(&after_slot), &at(19, 9, 1)),
            Some(Due {
                at: at(19, 9, 15),
                retry: true
            })
        );
        // A retry before the slot keeps counting.
        let retry = offline_nth(&at(19, 0, 0), 5);
        assert_eq!(
            streak_after(&p, Some(&retry), &at(19, 4, 0), offline_attempt()).await,
            6
        );
    }

    #[test]
    fn the_backoff_survives_a_restart() {
        let (_d, path) = db();
        let p = pref(Schedule::Hours { every: 6 }, &at(18, 0, 0));
        let third = offline_nth(&at(18, 9, 0), 3);
        {
            let conn = open_db(&path).unwrap();
            store_pref(&conn, &p).unwrap();
            store_last(&conn, &third).unwrap();
        }
        // A new process: nothing held, everything read back.
        let conn = open_db(&path).unwrap();
        let s = status_of_at(&conn, None, false, &at(18, 9, 1));
        assert_eq!(
            s.next_due_ms,
            Some(ms(&at(18, 10, 0))),
            "60 minutes, the third wait"
        );
        assert!(s.next_is_retry);
        // A failed record written before the count existed is one failure.
        let mut old = serde_json::to_value(offline_run(&at(18, 9, 0))).unwrap();
        old.as_object_mut().unwrap().remove("consecutiveFailed");
        settings::set(&conn, settings::keys::REPO_UPDATE_SCHEDULE_LAST, &old).unwrap();
        let s = status_of_at(&conn, None, false, &at(18, 9, 1));
        assert_eq!(s.next_due_ms, Some(ms(&at(18, 9, 15))));
    }

    #[test]
    fn the_status_marks_a_retry_apart_from_the_normal_next_run() {
        let p = pref(Schedule::Hours { every: 6 }, &at(18, 0, 0));
        let off = offline_nth(&at(18, 9, 0), 1);
        let s = status(&p, Ok(Some(off)), None, false, &at(18, 9, 1));
        assert_eq!(
            (s.next_due_ms, s.next_is_retry),
            (Some(ms(&at(18, 9, 15))), true)
        );
        let ok = ran(&at(18, 9, 0), &at(18, 9, 0));
        let s = status(&p, Ok(Some(ok)), None, false, &at(18, 9, 1));
        assert_eq!(
            (s.next_due_ms, s.next_is_retry),
            (Some(ms(&at(18, 15, 0))), false)
        );
    }

    // ---- a run the loop holds but could not store ----

    #[test]
    fn the_page_shows_the_run_the_loop_holds_when_storing_it_failed_and_says_so() {
        let p = pref(Schedule::Hours { every: 2 }, &at(18, 0, 0));
        let stored = ran(&at(18, 6, 0), &at(18, 6, 1));
        let newer = ran(&at(18, 9, 0), &at(18, 9, 1));
        let held = Unrecorded {
            run: newer.clone(),
            reason: "database is locked".into(),
        };
        let s = status(
            &p,
            Ok(Some(stored.clone())),
            Some(held.clone()),
            false,
            &at(18, 9, 2),
        );
        assert_eq!(
            s.last,
            LastView::Unrecorded {
                run: newer.clone(),
                reason: "database is locked".into()
            }
        );
        // The time the loop will act on: two hours after the held run, not
        // after the stored one (which would be 08:01, due now).
        assert_eq!(s.next_due_ms, Some(ms(&at(18, 11, 1))));
        // Also over a record that cannot be read, or none.
        let s = status(
            &p,
            Err("junk".into()),
            Some(held.clone()),
            false,
            &at(18, 9, 2),
        );
        assert!(
            matches!(s.last, LastView::Unrecorded { .. }),
            "{:?}",
            s.last
        );
        let s = status(&p, Ok(None), Some(held.clone()), false, &at(18, 9, 2));
        assert!(
            matches!(s.last, LastView::Unrecorded { .. }),
            "{:?}",
            s.last
        );
        // A stored run at least as new wins: it is the record.
        let later = ran(&at(18, 10, 0), &at(18, 10, 1));
        let s = status(
            &p,
            Ok(Some(later.clone())),
            Some(held),
            false,
            &at(18, 10, 2),
        );
        assert_eq!(s.last, LastView::Ran(later));
    }

    #[test]
    fn a_failed_write_is_held_and_a_later_successful_one_clears_it() {
        let held = Held::new();
        assert_eq!(held.get(), None);
        let first = ran(&at(18, 9, 0), &at(18, 9, 1));
        held.note(&first, &Err("disk full".into()));
        assert_eq!(
            held.get(),
            Some(Unrecorded {
                run: first,
                reason: "disk full".into()
            })
        );
        let second = ran(&at(18, 11, 0), &at(18, 11, 1));
        held.note(&second, &Ok(()));
        assert_eq!(held.get(), None, "stored, so the store is the record again");
    }

    #[test]
    fn the_unrecorded_view_serializes_with_its_run_and_reason() {
        let v = LastView::Unrecorded {
            run: ran(&at(18, 9, 0), &at(18, 9, 1)),
            reason: "disk full".into(),
        };
        let json = serde_json::to_value(&v).unwrap();
        assert_eq!(json["state"], "unrecorded");
        assert_eq!(json["reason"], "disk full");
        assert_eq!(json["run"]["consecutiveFailed"], 0);
    }

    // ---- a real time zone, across its transitions (America/New_York) ----

    /// `n` minutes after `from`.
    fn plus_min(from: &ZonedDateTime, n: i64) -> ZonedDateTime {
        from.checked_add(SignedDuration::from_mins(n)).unwrap()
    }

    #[test]
    fn an_hourly_schedule_waits_one_real_hour_across_both_transitions() {
        let ny = new_york();
        let p = pref(Schedule::Hours { every: 1 }, &local(&ny, 2027, 3, 1, 0, 0));
        // Spring forward: 01:30 EST + 1 h is 03:30 EDT, one real hour.
        let before = local(&ny, 2027, 3, 14, 1, 30);
        let due = next_due(&p, Some(&ran(&before, &before)), &plus_min(&before, 1)).unwrap();
        assert_eq!(due.timestamp().to_string(), "2027-03-14T07:30:00Z");
        assert_eq!((due.hour(), due.minute()), (3, 30));
        // Fall back: the first 01:30 (EDT) + 1 h is the second 01:30 (EST).
        let first = local(&ny, 2027, 11, 7, 1, 30);
        assert_eq!(first.timestamp().to_string(), "2027-11-07T05:30:00Z");
        let due = next_due(&p, Some(&ran(&first, &first)), &plus_min(&first, 1)).unwrap();
        assert_eq!(due.timestamp().to_string(), "2027-11-07T06:30:00Z");
        assert_eq!((due.hour(), due.minute()), (1, 30));
    }

    #[test]
    fn a_daily_slot_in_the_repeated_hour_runs_once_not_twice() {
        let ny = new_york();
        let p = pref(
            Schedule::Daily { at: "01:30".into() },
            &local(&ny, 2027, 11, 1, 0, 0),
        );
        // It ran at the first 01:30 (EDT).
        let first = local(&ny, 2027, 11, 7, 1, 30);
        let last = ran(&first, &plus_min(&first, 1));
        // Every minute through the repeated hour, including the second
        // 01:30 (EST, an hour later), nothing is due until tomorrow's.
        let tomorrow = "2027-11-08T06:30:00Z";
        for m in 2..=120 {
            let now = plus_min(&first, m);
            let due = next_due(&p, Some(&last), &now).unwrap();
            assert_eq!(due.timestamp().to_string(), tomorrow, "at {now}");
        }
    }

    #[test]
    fn a_daily_slot_in_the_gap_runs_at_the_transition_and_once() {
        let ny = new_york();
        let p = pref(
            Schedule::Daily { at: "02:30".into() },
            &local(&ny, 2027, 3, 1, 0, 0),
        );
        let yesterday = local(&ny, 2027, 3, 13, 2, 30);
        let last = ran(&yesterday, &plus_min(&yesterday, 1));
        // Asleep through the gap: woken at 04:00 EDT, the missed slot (the
        // transition, 07:00Z) is due now.
        let woke = local(&ny, 2027, 3, 14, 4, 0);
        let due = next_due(&p, Some(&last), &woke).unwrap();
        assert_eq!(due.timestamp().to_string(), "2027-03-14T07:00:00Z");
        // Run at the transition: the rest of the day waits for tomorrow's
        // 02:30, which is EDT and exists.
        let ran_at = local(&ny, 2027, 3, 14, 3, 0);
        let today = ran(&ran_at, &plus_min(&ran_at, 1));
        for m in [2, 30, 60, 600] {
            let now = plus_min(&ran_at, m);
            let due = next_due(&p, Some(&today), &now).unwrap();
            assert_eq!(
                due.timestamp().to_string(),
                "2027-03-15T06:30:00Z",
                "at {now}"
            );
        }
    }

    #[tokio::test]
    async fn a_daily_slot_in_the_gap_is_run_once_by_the_loop_across_the_transition() {
        // The scheduler's turn, minute by minute through the spring-forward,
        // with the record each run writes: exactly one run, at the transition.
        let ny = new_york();
        let p = pref(
            Schedule::Daily { at: "02:30".into() },
            &local(&ny, 2027, 3, 13, 12, 0),
        );
        let task = Task::new("t");
        let mut last: Option<LastRun> = None;
        let mut runs = vec![];
        let start = local(&ny, 2027, 3, 14, 1, 0);
        for m in 0..=180 {
            let now = plus_min(&start, m);
            let (_, rec, _, called) = turn_with(
                &task,
                &p,
                last.as_ref(),
                &now,
                Attempt::Done(report(vec![UpdateResult::AlreadyLevel])),
            )
            .await;
            if called {
                runs.push(now.timestamp().to_string());
                // The record as the clock of this test reads it.
                let mut rec = rec.unwrap();
                rec.started_ms = ms(&now);
                rec.finished_ms = ms(&now);
                last = Some(rec);
            }
        }
        assert_eq!(runs, vec!["2027-03-14T07:00:00Z".to_string()]);
    }

    // ---- persistence ----

    fn db() -> (TempDir, std::path::PathBuf) {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("t.db");
        (dir, path)
    }

    fn status_of_at(
        conn: &rusqlite::Connection,
        unrecorded: Option<Unrecorded>,
        running: bool,
        now: &ZonedDateTime,
    ) -> Status {
        status(&load_pref(conn), load_last(conn), unrecorded, running, now)
    }

    #[test]
    fn an_absent_setting_is_off() {
        let (_d, path) = db();
        let conn = open_db(&path).unwrap();
        assert_eq!(load_pref(&conn), SchedulePref::default());
        assert_eq!(load_pref(&conn).schedule, Schedule::Off);
        assert_eq!(load_last(&conn), Ok(None));
    }

    #[test]
    fn the_setting_and_the_last_run_survive_reopening_the_database() {
        let (_d, path) = db();
        let p = pref(Schedule::Minutes { every: 15 }, &at(18, 9, 0));
        let last = ran(&at(18, 9, 15), &at(18, 9, 16));
        {
            let conn = open_db(&path).unwrap();
            store_pref(&conn, &p).unwrap();
            store_last(&conn, &last).unwrap();
        }
        let conn = open_db(&path).unwrap();
        assert_eq!(load_pref(&conn), p);
        assert_eq!(load_last(&conn).unwrap(), Some(last));
    }

    #[test]
    fn a_stored_schedule_that_fails_validation_reads_as_off() {
        let (_d, path) = db();
        let conn = open_db(&path).unwrap();
        let bad = pref(Schedule::Minutes { every: 1 }, &at(18, 9, 0));
        store_pref(&conn, &bad).unwrap();
        assert_eq!(load_pref(&conn).schedule, Schedule::Off);
        // And one from a newer build.
        settings::set(
            &conn,
            settings::keys::REPO_UPDATE_SCHEDULE,
            &serde_json::json!({"schedule": {"kind": "weekly"}, "sinceMs": 1}),
        )
        .unwrap();
        assert_eq!(load_pref(&conn).schedule, Schedule::Off);
    }

    #[test]
    fn a_corrupt_last_run_is_an_error_not_not_yet_run() {
        let (_d, path) = db();
        let conn = open_db(&path).unwrap();
        settings::set(&conn, settings::keys::REPO_UPDATE_SCHEDULE_LAST, &"junk").unwrap();
        assert!(load_last(&conn).is_err());
        let s = status(
            &pref(Schedule::Hours { every: 1 }, &at(18, 9, 0)),
            load_last(&conn),
            None,
            false,
            &at(18, 9, 30),
        );
        assert!(
            matches!(s.last, LastView::Unreadable { .. }),
            "{:?}",
            s.last
        );
        assert!(s.next_due_ms.is_some(), "still scheduled from the setting");
    }

    #[test]
    fn status_says_not_yet_run_and_when_next() {
        let p = pref(Schedule::Hours { every: 2 }, &at(18, 10, 0));
        let s = status(&p, Ok(None), None, false, &at(18, 10, 5));
        assert_eq!(s.last, LastView::NotYetRun);
        assert_eq!(s.next_due_ms, Some(ms(&at(18, 12, 0))));
        let off = status(
            &SchedulePref::default(),
            Ok(None),
            None,
            false,
            &at(18, 10, 5),
        );
        assert_eq!(off.next_due_ms, None);
    }

    // ---- the loop ----

    async fn turn_with(
        task: &Task,
        p: &SchedulePref,
        last: Option<&LastRun>,
        now: &ZonedDateTime,
        attempt: Attempt,
    ) -> (Next, Option<LastRun>, bool, bool) {
        let called = AtomicBool::new(false);
        let (next, rec, crossed) = turn(task, p, last, now, || async {
            called.store(true, Ordering::SeqCst);
            attempt
        })
        .await;
        (next, rec, crossed, called.load(Ordering::SeqCst))
    }

    fn due_now() -> (SchedulePref, ZonedDateTime) {
        (
            pref(Schedule::Minutes { every: 5 }, &at(18, 9, 0)),
            at(18, 9, 10),
        )
    }

    #[tokio::test]
    async fn off_parks_and_never_runs() {
        let task = Task::new("t");
        let (next, rec, crossed, called) = turn_with(
            &task,
            &SchedulePref::default(),
            None,
            &at(18, 9, 0),
            Attempt::Busy,
        )
        .await;
        assert_eq!(
            (next, rec.is_none(), crossed, called),
            (Next::Park, true, false, false)
        );
        assert!(task.snapshot().parked);
    }

    #[tokio::test]
    async fn not_due_waits_at_most_a_minute_and_never_runs() {
        let task = Task::new("t");
        let p = pref(Schedule::Hours { every: 2 }, &at(18, 9, 0));
        let (next, rec, _, called) = turn_with(&task, &p, None, &at(18, 9, 5), Attempt::Busy).await;
        assert_eq!(next, Next::Wait(RECHECK));
        assert!(rec.is_none() && !called);
        // Closer than a minute: waits only until due.
        let p = pref(Schedule::Minutes { every: 5 }, &at(18, 9, 0));
        let now = at(18, 9, 4) + SignedDuration::from_secs(40);
        let (next, _, _, called) = turn_with(&task, &p, None, &now, Attempt::Busy).await;
        assert_eq!(next, Next::Wait(Duration::from_secs(20)));
        assert!(!called);
    }

    #[tokio::test]
    async fn busy_records_nothing_counts_nothing_and_retries_in_a_minute() {
        let task = Task::new("t");
        let (p, now) = due_now();
        let (next, rec, crossed, called) = turn_with(&task, &p, None, &now, Attempt::Busy).await;
        assert!(called);
        assert_eq!(next, Next::Wait(RECHECK));
        assert!(rec.is_none() && !crossed);
        let h = task.snapshot();
        assert_eq!((h.consecutive_failures, h.total_failures), (0, 0));
    }

    #[tokio::test]
    async fn a_finished_run_is_recorded_as_done_and_healthy() {
        let task = Task::new("t");
        let (p, now) = due_now();
        let rep = report(vec![UpdateResult::AlreadyLevel]);
        let (next, rec, crossed, _) =
            turn_with(&task, &p, None, &now, Attempt::Done(rep.clone())).await;
        assert_eq!(next, Next::Again);
        assert!(!crossed);
        let rec = rec.expect("recorded");
        assert_eq!(rec.outcome, LastOutcome::Done { report: rep });
        assert!(!failed(&rec));
        assert!(task.snapshot().last_success_ms.is_some());
    }

    #[tokio::test]
    async fn a_failed_run_is_recorded_and_counted() {
        let task = Task::new("t");
        let (p, now) = due_now();
        let (_, rec, crossed, _) = turn_with(
            &task,
            &p,
            None,
            &now,
            Attempt::Failed {
                reason: "no scan roots".into(),
                report: None,
            },
        )
        .await;
        assert!(!crossed, "one failure is a blip");
        assert!(failed(&rec.unwrap()));
        assert_eq!(task.snapshot().consecutive_failures, 1);
    }

    #[tokio::test]
    async fn a_run_that_reached_nothing_counts_as_failed_but_one_bad_remote_does_not() {
        let offline = report(vec![
            UpdateResult::Failed { error: "x".into() },
            UpdateResult::Failed { error: "y".into() },
        ]);
        assert!(reached_nothing(&offline));
        let mixed = report(vec![
            UpdateResult::Failed { error: "x".into() },
            UpdateResult::Updated {
                message: "m".into(),
            },
        ]);
        assert!(!reached_nothing(&mixed));
        assert!(
            !reached_nothing(&report(vec![])),
            "no repositories is not offline"
        );
        let skipped = report(vec![UpdateResult::Skipped {
            reason: "dirty".into(),
        }]);
        assert!(!reached_nothing(&skipped));
    }

    #[tokio::test]
    async fn two_failed_runs_cross_into_degraded_exactly_once() {
        let task = Task::new("t");
        let (p, now) = due_now();
        let fail = || Attempt::Failed {
            reason: "offline".into(),
            report: None,
        };
        let (_, _, first, _) = turn_with(&task, &p, None, &now, fail()).await;
        let (_, _, second, _) = turn_with(&task, &p, None, &now, fail()).await;
        assert_eq!((first, second), (false, true));
    }

    #[tokio::test]
    async fn a_run_longer_than_the_stall_grace_is_not_reported_as_stalled() {
        let task = Task::new("t");
        // The previous turn's wait set a deadline of a minute plus the grace.
        task.tick(RECHECK);
        let (p, now) = due_now();
        let mut stalled_during = None;
        let _ = turn(&task, &p, None, &now, || async {
            // Ten minutes into a long run, as System Health would see it.
            let later = crate::background::mono_ms() + 10 * 60_000;
            stalled_during = Some(task.snapshot_at(later).stalled);
            Attempt::Done(report(vec![UpdateResult::AlreadyLevel]))
        })
        .await;
        assert_eq!(stalled_during, Some(false), "a working run is not a stall");
    }

    #[test]
    fn the_newest_run_in_memory_anchors_the_schedule_over_the_stored_one() {
        let older = ran(&at(18, 8, 0), &at(18, 8, 1));
        let newer = ran(&at(18, 9, 0), &at(18, 9, 1));
        assert_eq!(
            anchor_record(Some(&newer), Some(older.clone())),
            Some(newer)
        );
        assert_eq!(anchor_record(None, Some(older.clone())), Some(older));
        assert_eq!(anchor_record(None, None), None);
    }

    #[tokio::test]
    async fn a_run_that_could_not_be_recorded_does_not_start_another_at_once() {
        // The store still holds the run before; the loop holds the new one.
        let task = Task::new("t");
        let p = pref(Schedule::Hours { every: 2 }, &at(18, 0, 0));
        let stored = ran(&at(18, 6, 0), &at(18, 6, 1));
        let now = at(18, 10, 0);
        let (_, record, _, called) = turn_with(
            &task,
            &p,
            Some(&stored),
            &now,
            Attempt::Done(report(vec![UpdateResult::AlreadyLevel])),
        )
        .await;
        assert!(called, "due, so it ran");
        assert!(
            record.is_some(),
            "a record, even though the write will fail"
        );
        // The loop keeps it as the run that just happened, on the test's clock.
        let held = ran(&now, &now);
        let anchor = anchor_record(Some(&held), Some(stored.clone()));
        let (next, _, _, called) =
            turn_with(&task, &p, anchor.as_ref(), &at(18, 10, 1), Attempt::Busy).await;
        assert!(!called, "nothing runs straight after a run");
        assert_eq!(next, Next::Wait(RECHECK));
        // Without the held record the stale store would have re-armed it.
        let (_, _, _, called) =
            turn_with(&task, &p, Some(&stored), &at(18, 10, 1), Attempt::Busy).await;
        assert!(called, "the defect this guards against");
    }

    #[test]
    fn a_running_update_is_busy_before_anything_is_scanned() {
        let runs = super::super::runs::UpdateAllRuns::default();
        assert!(!is_busy(&runs));
        let claim = runs.start(&["/r".to_string()]).expect("claim");
        assert!(is_busy(&runs));
        claim.finished(report(vec![UpdateResult::AlreadyLevel]));
        assert!(!is_busy(&runs), "a finished run does not hold the slot");
    }

    #[test]
    fn an_unopenable_settings_database_is_an_error_not_off() {
        let dir = TempDir::new().unwrap();
        // A directory is not a database file.
        let got = status_at(dir.path(), false, &at(18, 9, 0));
        let why = got.expect_err("not a database");
        // The page prefixes it once; the cause must not repeat the sentence.
        assert!(!why.to_lowercase().contains("update schedule"), "{why}");
        let (_d, path) = db();
        open_db(&path).unwrap();
        let ok = status_at(&path, false, &at(18, 9, 0)).expect("readable");
        assert_eq!(ok.schedule, Schedule::Off);
    }

    #[test]
    fn a_failing_schedule_logs_once_then_reminds_not_on_every_run() {
        let mut gate = Gate::new(REMINDER_EVERY);
        let t0 = std::time::Instant::now();
        let lines: Vec<Line> = (0..3u32)
            .filter_map(|i| gate.holds(FAILED_KEY, t0 + Duration::from_secs(240) * i))
            .collect();
        assert_eq!(
            lines,
            vec![Line::Started],
            "three failures inside the reminder window"
        );
        // A run still failing once the window has passed is a reminder.
        assert!(matches!(
            gate.holds(FAILED_KEY, t0 + REMINDER_EVERY),
            Some(Line::Reminder { .. })
        ));
    }
}
