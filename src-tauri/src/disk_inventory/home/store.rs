//! Home scan persistence: versioned JSON under module-local keys in the
//! `settings` table. No migration, so a revert is a real rollback.
use super::model::{HomeScan, HomeSettings, HOME_SCAN_SCHEMA};
use crate::store::open_db;
use rusqlite::{Connection, OptionalExtension, TransactionBehavior};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

pub const SETTINGS_KEY: &str = "disk_home_scan_settings_v1";
pub const LATEST_KEY: &str = "disk_home_scan_latest_v1";
/// A cancelled or partial run kept beside a saved COMPLETE scan, which it must
/// never replace.
pub const PARTIAL_KEY: &str = "disk_home_scan_partial_v1";
/// A prefix: one key per run, `disk_home_scan_running_v1:<run_id>`.
pub const RUNNING_PREFIX: &str = "disk_home_scan_running_v1:";
/// More than twice a batch: a slot older than this has no live owner.
pub const STALE_AFTER: i64 = 300;
const MAX_VALUE: usize = 2 << 20;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Owner {
    pub pid: u32,
    pub instance_id: String,
}

#[derive(Serialize)]
struct LatestRef<'a> {
    schema_version: u32,
    payload: &'a HomeScan,
}
#[derive(Deserialize)]
struct Latest {
    schema_version: u32,
    payload: HomeScan,
}
#[derive(Serialize)]
struct SlotRef<'a> {
    schema_version: u32,
    owner: &'a Owner,
    heartbeat_at: i64,
    payload: &'a HomeScan,
}
#[derive(Deserialize)]
struct SlotIn {
    schema_version: u32,
    owner: Owner,
    heartbeat_at: i64,
    payload: HomeScan,
}
/// Just enough of a slot to age it, whatever its payload version.
#[derive(Deserialize)]
struct Beat {
    owner: Owner,
    heartbeat_at: i64,
}

#[derive(Debug, Default)]
pub struct Slots {
    pub running_elsewhere: bool,
    pub interrupted: Option<HomeScan>,
    pub unreadable: u64,
}
#[derive(Debug)]
pub struct LatestRead {
    pub scan: Option<HomeScan>,
    /// A newer cancelled or partial run kept beside a saved complete scan.
    pub partial: Option<HomeScan>,
    pub unreadable: u64,
}

fn encode<T: Serialize>(value: &T) -> Result<String, String> {
    let text = serde_json::to_string(value).map_err(|e| e.to_string())?;
    if text.len() > MAX_VALUE {
        return Err("The result is too large to save.".into());
    }
    Ok(text)
}
fn slot_key(run_id: &str) -> String {
    format!("{RUNNING_PREFIX}{run_id}")
}
/// The exclusive upper bound of the prefix range (':' + 1 = ';'), so the scan
/// needs no `LIKE` wildcards.
fn prefix_end() -> String {
    format!("{};", &RUNNING_PREFIX[..RUNNING_PREFIX.len() - 1])
}
fn put(conn: &Connection, key: &str, text: &str) -> Result<(), String> {
    conn.execute(
        "INSERT INTO settings (key, value) VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        (key, text),
    )
    .map(|_| ())
    .map_err(|e| e.to_string())
}
fn slots_raw(conn: &Connection) -> Result<Vec<(String, String)>, String> {
    let mut statement = conn
        .prepare("SELECT key, value FROM settings WHERE key >= ?1 AND key < ?2")
        .map_err(|e| e.to_string())?;
    let rows = statement
        .query_map((RUNNING_PREFIX, prefix_end()), |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .map_err(|e| e.to_string())?;
    rows.collect::<Result<_, _>>().map_err(|e| e.to_string())
}

pub fn load_settings(conn: &Connection) -> Result<HomeSettings, String> {
    crate::store::settings::get(conn, SETTINGS_KEY)
        .map(Option::unwrap_or_default)
        .map_err(|e| e.to_string())
}
pub fn save_settings(conn: &Connection, settings: &HomeSettings) -> Result<(), String> {
    crate::store::settings::set(conn, SETTINGS_KEY, settings).map_err(|e| e.to_string())
}

/// One saved result: the scan, and whether it could not be read.
fn read_saved(conn: &Connection, key: &str) -> Result<(Option<HomeScan>, u64), String> {
    let raw: Option<String> = conn
        .query_row("SELECT value FROM settings WHERE key = ?1", [key], |r| {
            r.get(0)
        })
        .optional()
        .map_err(|e| e.to_string())?;
    Ok(
        match raw.map(|text| serde_json::from_str::<Latest>(&text)) {
            None => (None, 0),
            Some(Ok(saved)) if saved.schema_version <= HOME_SCAN_SCHEMA => (Some(saved.payload), 0),
            Some(_) => (None, 1),
        },
    )
}

pub fn read_latest(conn: &Connection) -> Result<LatestRead, String> {
    let (scan, bad_latest) = read_saved(conn, LATEST_KEY)?;
    let (partial, bad_partial) = read_saved(conn, PARTIAL_KEY)?;
    Ok(LatestRead {
        scan,
        partial,
        unreadable: bad_latest + bad_partial,
    })
}

pub fn write_running(
    conn: &Connection,
    run_id: &str,
    owner: &Owner,
    heartbeat_at: i64,
    scan: &HomeScan,
) -> Result<(), String> {
    let text = encode(&SlotRef {
        schema_version: HOME_SCAN_SCHEMA,
        owner,
        heartbeat_at,
        payload: scan,
    })?;
    put(conn, &slot_key(run_id), &text)
}
/// Heartbeat only: rewrites nothing but the timestamp the other instances read.
pub fn beat(conn: &Connection, run_id: &str, heartbeat_at: i64) -> Result<(), String> {
    // One UPDATE: a slot that was just deleted stays deleted. A read followed
    // by a write could put it back.
    conn.execute(
        "UPDATE settings SET value = json_set(value, '$.heartbeat_at', ?1) WHERE key = ?2 AND json_valid(value)",
        (heartbeat_at, slot_key(run_id)),
    )
    .map(|_| ())
    .map_err(|e| e.to_string())
}
pub fn delete_slot(conn: &Connection, run_id: &str) -> Result<(), String> {
    conn.execute("DELETE FROM settings WHERE key = ?1", [slot_key(run_id)])
        .map(|_| ())
        .map_err(|e| e.to_string())
}

/// One IMMEDIATE transaction: write the result (see below), delete this run's slot,
/// this instance's other slots and every stale slot of another instance. A fresh slot of another run is
/// never deleted.
pub fn promote(
    conn: &mut Connection,
    run_id: &str,
    own_instance: &str,
    now: i64,
    scan: &HomeScan,
) -> Result<(), String> {
    let text = encode(&LatestRef {
        schema_version: HOME_SCAN_SCHEMA,
        payload: scan,
    })?;
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|e| e.to_string())?;
    // A complete scan is the result. A cancelled or partial one is, too, unless
    // a complete scan is already saved: that one stays, and the newer run is
    // kept beside it.
    let (saved, _) = read_saved(&tx, LATEST_KEY)?;
    if scan.status == "complete" || !saved.is_some_and(|s| s.status == "complete") {
        put(&tx, LATEST_KEY, &text)?;
        tx.execute("DELETE FROM settings WHERE key = ?1", [PARTIAL_KEY])
            .map_err(|e| e.to_string())?;
    } else {
        put(&tx, PARTIAL_KEY, &text)?;
    }
    delete_slot(&tx, run_id)?;
    for (key, value) in slots_raw(&tx)? {
        // Another instance's stale slot, or any other slot of this one: a
        // process has one live run, and it is the one being promoted.
        let stale = serde_json::from_str::<Beat>(&value).is_ok_and(|b| {
            b.owner.instance_id == own_instance || now - b.heartbeat_at > STALE_AFTER
        });
        if stale {
            tx.execute("DELETE FROM settings WHERE key = ?1", [&key])
                .map_err(|e| e.to_string())?;
        }
    }
    tx.commit().map_err(|e| e.to_string())
}

/// What the slots say about other runs. `live_run` is this process's own
/// running run, which is not a leftover.
pub fn read_slots(
    conn: &Connection,
    own_instance: &str,
    live_run: Option<&str>,
    now: i64,
) -> Result<Slots, String> {
    let mut out = Slots::default();
    let mut newest: Option<(i64, HomeScan)> = None;
    for (key, value) in slots_raw(conn)? {
        if live_run.is_some_and(|id| key == slot_key(id)) {
            continue;
        }
        let slot = match serde_json::from_str::<SlotIn>(&value) {
            Ok(slot) if slot.schema_version <= HOME_SCAN_SCHEMA => slot,
            _ => {
                out.unreadable += 1;
                continue;
            }
        };
        let foreign_and_fresh =
            slot.owner.instance_id != own_instance && now - slot.heartbeat_at <= STALE_AFTER;
        if foreign_and_fresh {
            out.running_elsewhere = true;
        } else if newest
            .as_ref()
            .is_none_or(|(at, _)| slot.heartbeat_at > *at)
        {
            newest = Some((slot.heartbeat_at, slot.payload));
        }
    }
    out.interrupted = newest.map(|(_, scan)| scan);
    Ok(out)
}

/// The controller's view of persistence, so a test can inject a failure.
pub trait Store: Send + Sync {
    fn settings(&self) -> Result<HomeSettings, String>;
    fn set_settings(&self, settings: &HomeSettings) -> Result<(), String>;
    fn latest(&self) -> Result<LatestRead, String>;
    fn slots(&self, own_instance: &str, live_run: Option<&str>, now: i64) -> Result<Slots, String>;
    fn write_running(
        &self,
        run_id: &str,
        owner: &Owner,
        heartbeat_at: i64,
        scan: &HomeScan,
    ) -> Result<(), String>;
    fn beat(&self, run_id: &str, heartbeat_at: i64) -> Result<(), String>;
    fn delete_slot(&self, run_id: &str) -> Result<(), String>;
    fn promote(
        &self,
        run_id: &str,
        own_instance: &str,
        now: i64,
        scan: &HomeScan,
    ) -> Result<(), String>;
    /// Inventory observations, for reconciliation.
    fn observations(&self) -> Result<Vec<super::super::model::Observation>, String>;
}

pub struct SqliteStore {
    pub db: PathBuf,
}
impl SqliteStore {
    fn conn(&self) -> Result<Connection, String> {
        open_db(&self.db).map_err(|e| e.to_string())
    }
}
impl Store for SqliteStore {
    fn settings(&self) -> Result<HomeSettings, String> {
        load_settings(&self.conn()?)
    }
    fn set_settings(&self, settings: &HomeSettings) -> Result<(), String> {
        save_settings(&self.conn()?, settings)
    }
    fn latest(&self) -> Result<LatestRead, String> {
        read_latest(&self.conn()?)
    }
    fn slots(&self, own_instance: &str, live_run: Option<&str>, now: i64) -> Result<Slots, String> {
        read_slots(&self.conn()?, own_instance, live_run, now)
    }
    fn write_running(
        &self,
        run_id: &str,
        owner: &Owner,
        heartbeat_at: i64,
        scan: &HomeScan,
    ) -> Result<(), String> {
        write_running(&self.conn()?, run_id, owner, heartbeat_at, scan)
    }
    fn beat(&self, run_id: &str, heartbeat_at: i64) -> Result<(), String> {
        beat(&self.conn()?, run_id, heartbeat_at)
    }
    fn delete_slot(&self, run_id: &str) -> Result<(), String> {
        delete_slot(&self.conn()?, run_id)
    }
    fn promote(
        &self,
        run_id: &str,
        own_instance: &str,
        now: i64,
        scan: &HomeScan,
    ) -> Result<(), String> {
        promote(&mut self.conn()?, run_id, own_instance, now, scan)
    }
    fn observations(&self) -> Result<Vec<super::super::model::Observation>, String> {
        crate::store::disk_observations::history(&self.conn()?).map(|h| h.observations)
    }
}
