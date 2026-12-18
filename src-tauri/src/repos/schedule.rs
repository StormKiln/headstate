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
use chrono::{DateTime, Duration as Span, LocalResult, NaiveDate, NaiveDateTime, TimeZone};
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

/// The log-dedup key for a scheduled run that reached nothing.
pub const FAILED_KEY: &str = "repo_schedule.failed";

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

/// The local time `t`, or the first valid minute after it when a DST gap
/// skips it. An ambiguous time (clocks went back) takes the earlier one.
fn resolve_local<T>(
    mut t: NaiveDateTime,
    resolve: impl Fn(&NaiveDateTime) -> LocalResult<T>,
) -> Option<T> {
    // No gap is longer than a few hours.
    for _ in 0..=240 {
        match resolve(&t) {
            LocalResult::Single(d) => return Some(d),
            LocalResult::Ambiguous(earliest, _) => return Some(earliest),
            LocalResult::None => t += Span::minutes(1),
        }
    }
    None
}

fn slot<Tz: TimeZone>(tz: &Tz, date: NaiveDate, h: u32, m: u32) -> Option<DateTime<Tz>> {
    resolve_local(date.and_hms_opt(h, m, 0)?, |t| tz.from_local_datetime(t))
}

/// When the next run is due, or `None` when the schedule is off (or holds
/// a time that cannot be read, which [`load_pref`] already turns into Off).
///
/// A result at or before `now` means due now.
pub fn next_due<Tz: TimeZone>(
    pref: &SchedulePref,
    last: Option<&LastRun>,
    now: &DateTime<Tz>,
) -> Option<DateTime<Tz>> {
    let now_ms = now.timestamp_millis();
    let interval_ms = match &pref.schedule {
        Schedule::Off => return None,
        Schedule::Minutes { every } => i64::from(*every) * 60_000,
        Schedule::Hours { every } => i64::from(*every) * 3_600_000,
        Schedule::Daily { at } => return daily_due(pref, last, now, parse_time(at)?),
    };
    // From the later of "set" and "last finished": a long run is not
    // followed straight away by another.
    let mut anchor = pref
        .since_ms
        .max(last.map_or(0, |l| l.finished_ms))
        .min(i64::MAX as u64) as i64;
    // A clock set back would otherwise park the next run far in the future.
    if anchor > now_ms.saturating_add(interval_ms) {
        anchor = now_ms;
    }
    now.timezone()
        .timestamp_millis_opt(anchor + interval_ms)
        .single()
}

fn daily_due<Tz: TimeZone>(
    pref: &SchedulePref,
    last: Option<&LastRun>,
    now: &DateTime<Tz>,
    (h, m): (u32, u32),
) -> Option<DateTime<Tz>> {
    let tz = now.timezone();
    let today = now.date_naive();
    let todays = slot(&tz, today, h, m)?;
    let (prev, next) = if todays <= *now {
        (todays, slot(&tz, today.succ_opt()?, h, m)?)
    } else {
        (slot(&tz, today.pred_opt()?, h, m)?, todays)
    };
    let latest = pref
        .since_ms
        .max(last.map_or(0, |l| l.started_ms))
        .min(i64::MAX as u64) as i64;
    // A slot that passed since the last run (or since the setting was
    // saved) is missed, so due now; otherwise the next slot.
    if latest < prev.timestamp_millis() {
        Some(prev)
    } else {
        Some(next)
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
    Unreadable { reason: String },
    Ran(LastRun),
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
    /// Whether an Update All run, of either origin, is going.
    pub running: bool,
}

pub fn status<Tz: TimeZone>(
    pref: &SchedulePref,
    last: Result<Option<LastRun>, String>,
    running: bool,
    now: &DateTime<Tz>,
) -> Status {
    let anchor = last.as_ref().ok().and_then(Option::as_ref);
    let next_due_ms = next_due(pref, anchor, now).map(|d| d.timestamp_millis().max(0) as u64);
    Status {
        schedule: pref.schedule.clone(),
        since_ms: pref.since_ms,
        last: match last {
            Ok(Some(l)) => LastView::Ran(l),
            Ok(None) => LastView::NotYetRun,
            Err(reason) => LastView::Unreadable { reason },
        },
        next_due_ms,
        running,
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
pub async fn turn<Tz, F, Fut>(
    task: &Task,
    pref: &SchedulePref,
    last: Option<&LastRun>,
    now: &DateTime<Tz>,
    run: F,
) -> (Next, Option<LastRun>, bool)
where
    Tz: TimeZone,
    F: FnOnce() -> Fut,
    Fut: Future<Output = Attempt>,
{
    let Some(due) = next_due(pref, last, now) else {
        task.park();
        return (Next::Park, None, false);
    };
    let until = due.timestamp_millis() - now.timestamp_millis();
    if until > 0 {
        let wait = Duration::from_millis(until as u64).min(RECHECK);
        task.tick(wait);
        return (Next::Wait(wait), None, false);
    }
    let started_ms = now_ms();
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
    let record = LastRun {
        started_ms,
        finished_ms,
        outcome,
    };
    (Next::Again, Some(record), crossed)
}

/// Whether a recorded run counts as a failure for the log and for health.
fn failed(record: &LastRun) -> bool {
    match &record.outcome {
        LastOutcome::Failed { .. } => true,
        LastOutcome::Done { report } => reached_nothing(report),
    }
}

/// Start once at desktop setup.
pub fn spawn(app: tauri::AppHandle) {
    use crate::background::{announce_degraded, REPO_SCHEDULE};
    use crate::log_dedup::{log_cleared, log_while};
    use tauri::Emitter;
    tauri::async_runtime::spawn(async move {
        loop {
            let db = crate::commands::db_path(&app);
            let read = crate::commands::off_main_thread(move || {
                let conn = open_db(&db).map_err(|e| e.to_string())?;
                Ok::<_, String>((load_pref(&conn), load_last(&conn)))
            })
            .await;
            let (pref, last) = match read {
                Ok(read) => read,
                Err(e) => {
                    log_while!(warn, "repo_schedule.store", "scheduled update: {e}");
                    tokio::select! {
                        _ = WAKE.notified() => {}
                        _ = tokio::time::sleep(RECHECK) => {}
                    }
                    continue;
                }
            };
            log_cleared!(
                "repo_schedule.store",
                "scheduled update can read its settings again"
            );
            // An unreadable record anchors on the setting alone.
            let anchor = last.as_ref().ok().and_then(Option::as_ref);
            let run_app = app.clone();
            let (next, record, crossed) = turn(
                &REPO_SCHEDULE,
                &pref,
                anchor,
                &chrono::Local::now(),
                || async move {
                    let _ = run_app.emit(EVENT, ());
                    attempt(&run_app).await
                },
            )
            .await;
            if let Some(record) = record {
                let db = crate::commands::db_path(&app);
                let stored = crate::commands::off_main_thread(move || {
                    open_db(&db)
                        .map_err(|e| e.to_string())
                        .and_then(|c| store_last(&c, &record))
                        .map(|()| record)
                })
                .await;
                match stored {
                    Ok(record) => {
                        if failed(&record) {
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
                    Err(e) => log::warn!("scheduled update: could not record the run: {e}"),
                }
                let _ = app.emit(EVENT, ());
            }
            announce_degraded(&app, &REPO_SCHEDULE, crossed);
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
    });
}

/// One scheduled run, through the same function the button uses.
async fn attempt(app: &tauri::AppHandle) -> Attempt {
    use tauri::Manager;
    match crate::commands::run_update_all(app, None, Origin::Scheduled).await {
        Ok(report) => Attempt::Done(report),
        Err(UpdateAllError::Busy) => Attempt::Busy,
        Err(UpdateAllError::Failed(reason)) => {
            // The registry keeps what a run that died had already done.
            let report = match app.state::<super::runs::UpdateAllRuns>().state() {
                Some(UpdateAllState::Failed { report, .. }) => Some(*report),
                _ => None,
            };
            Attempt::Failed { reason, report }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::log_dedup::{Gate, Line, REMINDER_EVERY};
    use crate::worktrees::RepoUpdateOutcome;
    use chrono::{FixedOffset, Utc};
    use std::sync::atomic::{AtomicBool, Ordering};
    use tempfile::TempDir;

    fn tz() -> FixedOffset {
        FixedOffset::east_opt(0).unwrap()
    }

    fn at(day: u32, h: u32, m: u32) -> DateTime<FixedOffset> {
        tz().with_ymd_and_hms(2026, 12, day, h, m, 0).unwrap()
    }

    fn ms(d: &DateTime<FixedOffset>) -> u64 {
        d.timestamp_millis() as u64
    }

    fn pref(schedule: Schedule, since: &DateTime<FixedOffset>) -> SchedulePref {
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

    fn ran(started: &DateTime<FixedOffset>, finished: &DateTime<FixedOffset>) -> LastRun {
        LastRun {
            started_ms: ms(started),
            finished_ms: ms(finished),
            outcome: LastOutcome::Done {
                report: report(vec![UpdateResult::AlreadyLevel]),
            },
        }
    }

    // ---- types and validation (step 1) ----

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

    // ---- next_due (step 2) ----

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

    #[test]
    fn a_time_inside_a_dst_gap_moves_to_the_first_valid_minute_after_it() {
        let east = FixedOffset::east_opt(3600).unwrap();
        let day = NaiveDate::from_ymd_opt(2026, 3, 29).unwrap();
        // 02:00..03:00 does not exist on this day.
        let resolve = |t: &NaiveDateTime| {
            if t.format("%H").to_string() == "02" {
                LocalResult::None
            } else {
                east.from_local_datetime(t)
            }
        };
        let got = resolve_local(day.and_hms_opt(2, 30, 0).unwrap(), resolve).unwrap();
        assert_eq!(got.format("%H:%M").to_string(), "03:00");
    }

    #[test]
    fn an_ambiguous_time_takes_the_earlier_one() {
        let early = Utc.with_ymd_and_hms(2026, 10, 25, 0, 30, 0).unwrap();
        let late = Utc.with_ymd_and_hms(2026, 10, 25, 1, 30, 0).unwrap();
        let got = resolve_local(
            NaiveDate::from_ymd_opt(2026, 10, 25)
                .unwrap()
                .and_hms_opt(2, 30, 0)
                .unwrap(),
            |_| LocalResult::Ambiguous(early, late),
        );
        assert_eq!(got, Some(early));
    }

    #[test]
    fn a_clock_set_back_does_not_park_the_next_run_in_the_future() {
        let p = pref(Schedule::Hours { every: 1 }, &at(18, 0, 0));
        let last = ran(&at(25, 10, 0), &at(25, 10, 5));
        let now = at(18, 12, 0);
        let due = next_due(&p, Some(&last), &now).unwrap();
        assert_eq!(due, at(18, 13, 0));
    }

    // ---- persistence (step 3) ----

    fn db() -> (TempDir, std::path::PathBuf) {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("t.db");
        (dir, path)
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
        let s = status(&p, Ok(None), false, &at(18, 10, 5));
        assert_eq!(s.last, LastView::NotYetRun);
        assert_eq!(s.next_due_ms, Some(ms(&at(18, 12, 0))));
        let off = status(&SchedulePref::default(), Ok(None), false, &at(18, 10, 5));
        assert_eq!(off.next_due_ms, None);
    }

    // ---- the loop (step 5) ----

    async fn turn_with(
        task: &Task,
        p: &SchedulePref,
        last: Option<&LastRun>,
        now: &DateTime<FixedOffset>,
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

    fn due_now() -> (SchedulePref, DateTime<FixedOffset>) {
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
        let now = tz().with_ymd_and_hms(2026, 12, 18, 9, 4, 40).unwrap();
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
