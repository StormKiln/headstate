//! Feature-only scoped observations. No SQL, paths, identities, or content leave this module.
use rusqlite::{Connection, Transaction, TransactionBehavior};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, HashMap},
    io::Read,
    path::Path,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Mutex,
    },
    time::Instant,
};
static ENABLED: AtomicBool = AtomicBool::new(true);
static READS: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];
pub fn enabled() -> bool {
    ENABLED.load(Ordering::Relaxed)
}
pub fn configure(enabled: bool) {
    ENABLED.store(enabled, Ordering::Relaxed);
}
pub fn read_bytes(lane: &'static str, bytes: usize) {
    if !enabled() {
        return;
    }
    let index = match lane {
        "metadata" => 0,
        "usage" => 1,
        "index" => 2,
        "links" => 3,
        _ => panic!("fixed resource lane required"),
    };
    READS[index].fetch_add(bytes as u64, Ordering::Relaxed);
    #[cfg(test)]
    READ_CAPTURE.with(|counts| counts.borrow_mut()[index] += bytes as u64);
}
pub struct CountedReader<R> {
    inner: R,
    lane: &'static str,
    #[cfg(test)]
    returned: u64,
}
impl<R> CountedReader<R> {
    pub fn new(inner: R, lane: &'static str) -> Self {
        Self {
            inner,
            lane,
            #[cfg(test)]
            returned: 0,
        }
    }
}
impl<R: Read> Read for CountedReader<R> {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        let n = self.inner.read(buffer)?;
        read_bytes(self.lane, n);
        #[cfg(test)]
        {
            self.returned += n as u64;
        }
        Ok(n)
    }
}
// Explicit allowlist keeps even hostile SQLite table names out of recorder output.
fn table_name(table: &str) -> &'static str {
    match table {
        "queue_scan" => "queue_scan",
        "snapshot" => "snapshot",
        "snapshot_sources" => "snapshot_sources",
        "github_pr_facts" => "github_pr_facts",
        "github_pr_fact_owner" => "github_pr_fact_owner",
        "settings" => "settings",
        "claude_session" => "claude_session",
        "claude_subagent" => "claude_subagent",
        "claude_session_usage" => "claude_session_usage",
        "claude_session_model" => "claude_session_model",
        "claude_session_pr" => "claude_session_pr",
        "claude_usage_ledger" => "claude_usage_ledger",
        "claude_index_ledger" => "claude_index_ledger",
        "claude_index_state" => "claude_index_state",
        "claude_fts_identity" => "claude_fts_identity",
        "claude_transcript_fts_data" => "claude_transcript_fts_data",
        "claude_transcript_fts_idx" => "claude_transcript_fts_idx",
        "claude_transcript_fts_content" => "claude_transcript_fts_content",
        "claude_transcript_fts_docsize" => "claude_transcript_fts_docsize",
        "claude_transcript_fts_config" => "claude_transcript_fts_config",
        "claude_link_baseline" => "claude_link_baseline",
        "claude_link_checkpoint" => "claude_link_checkpoint",
        "claude_link_bytes" => "claude_link_bytes",
        "claude_link_hash" => "claude_link_hash",
        "claude_link_continuation" => "claude_link_continuation",
        "claude_population_generation" => "claude_population_generation",
        "claude_population_state" => "claude_population_state",
        "claude_corpus_epoch" => "claude_corpus_epoch",
        "claude_corpus_directory" => "claude_corpus_directory",
        "claude_corpus_inventory" => "claude_corpus_inventory",
        _ => "unclassified_table",
    }
}
type Mutations = BTreeMap<&'static str, [u64; 3]>;
thread_local! {
    /// The counters of each observed transaction running on this thread, keyed
    /// by its connection's hook id. A connection's hook (installed once, at
    /// open) adds to its own entry only, so a write on another connection is
    /// never counted into this one. No transaction needs `&mut Connection` to
    /// observe itself: rusqlite 0.41 changes a hook only through `&mut`, which
    /// a live `Transaction` borrows. A transaction and its hook share a thread
    /// because a `Connection` is not `Sync`.
    static CURRENT: std::cell::RefCell<HashMap<u64, Mutations>> = std::cell::RefCell::new(HashMap::new());
}
/// Client-data slot that marks a connection as carrying the counting hook.
/// SQLite frees it with the connection, so a later connection at the same
/// address cannot inherit it.
const HOOK_SLOT: &std::ffi::CStr = c"headstate.enterprise.update_hook";
struct HookId(u64);
static NEXT_HOOK_ID: AtomicU64 = AtomicU64::new(1);
/// Register the counting hook on a connection that may later run an observed
/// transaction. Called where the store opens its connections.
pub fn install_update_hook(conn: &mut Connection) {
    let id = NEXT_HOOK_ID.fetch_add(1, Ordering::Relaxed);
    let hooked = conn
        .update_hook(Some(move |action, database: &str, table: &str, _row| {
            count_mutation(id, action, database, table)
        }))
        .is_ok();
    if hooked {
        // A refusal is not silent: the connection stays unmarked, and an
        // observed transaction on it then reports the capture lost.
        // SAFETY: only this module uses HOOK_SLOT, always with a `HookId`.
        let _ = unsafe { conn.set_clientdata(HOOK_SLOT, Some(HookId(id))) };
    }
}
/// The id of the counting hook on this connection, or `None` when it was
/// opened without one. Asks the connection itself rather than comparing row
/// counts: SQLite's update hook skips virtual tables, WITHOUT ROWID tables,
/// the truncate optimization and attached databases, so a count of changes
/// cannot tell a missing hook from an ordinary FTS5 write.
fn hook_id(conn: &Connection) -> Option<u64> {
    // SAFETY: only this module uses HOOK_SLOT, always with a `HookId`.
    unsafe { conn.get_clientdata::<HookId, _>(HOOK_SLOT) }
        .ok()
        .flatten()
        .map(|hook| hook.0)
}
/// A connection without the hook would count nothing, which must not read as
/// "no mutations".
fn note_unhooked() {
    // Tests count into a thread-local instead: the capture-lost flag is
    // process-wide and sticky, so setting it would fail every other test in
    // the process that asserts telemetry was not lost.
    #[cfg(test)]
    UNHOOKED.with(|count| count.set(count.get() + 1));
    #[cfg(not(test))]
    super::metrics::mark_lost();
}
fn count_mutation(id: u64, action: rusqlite::hooks::Action, database: &str, table: &str) {
    if database != "main" {
        return;
    }
    let index = match action {
        rusqlite::hooks::Action::SQLITE_INSERT => 0,
        rusqlite::hooks::Action::SQLITE_UPDATE => 1,
        rusqlite::hooks::Action::SQLITE_DELETE => 2,
        _ => return,
    };
    CURRENT.with(|current| {
        if let Some(counts) = current.borrow_mut().get_mut(&id) {
            counts.entry(table_name(table)).or_default()[index] += 1;
        }
    });
}
fn take_counts(id: Option<u64>) -> Mutations {
    id.and_then(|id| CURRENT.with(|current| current.borrow_mut().remove(&id)))
        .unwrap_or_default()
}
pub struct ObservedTransaction<'a> {
    tx: Option<Transaction<'a>>,
    operation: &'static str,
    observation: Option<TransactionObservation>,
}
struct TransactionObservation {
    requested: Instant,
    acquired: Instant,
    mode: &'static str,
    /// The connection's hook id; `None` when it carries no hook.
    hook: Option<u64>,
}
impl<'a> std::ops::Deref for ObservedTransaction<'a> {
    type Target = Transaction<'a>;
    fn deref(&self) -> &Self::Target {
        self.tx.as_ref().unwrap()
    }
}
pub fn transaction<'a>(
    conn: &'a Connection,
    behavior: TransactionBehavior,
    operation: &'static str,
) -> rusqlite::Result<ObservedTransaction<'a>> {
    transaction_observed(conn, behavior, operation, enabled())
}
fn transaction_observed<'a>(
    conn: &'a Connection,
    behavior: TransactionBehavior,
    operation: &'static str,
    observed: bool,
) -> rusqlite::Result<ObservedTransaction<'a>> {
    assert!(matches!(
        operation,
        "queue"
            | "corpus-metadata"
            | "corpus-usage"
            | "corpus-index"
            | "corpus-discovery"
            | "corpus-links"
            | "corpus-admission"
            | "corpus-pause"
    ));
    // Never replace an outer connection's hook or attribute an unobserved nested scope.
    if !conn.is_autocommit() {
        return Err(rusqlite::Error::InvalidQuery);
    }
    let mode = match behavior {
        TransactionBehavior::Deferred => "deferred",
        TransactionBehavior::Immediate => "immediate",
        TransactionBehavior::Exclusive => "exclusive",
        _ => "unknown",
    };
    let requested = observed.then(Instant::now);
    let tx = match Transaction::new_unchecked(conn, behavior) {
        Ok(tx) => tx,
        Err(error) => {
            if let Some(requested) = requested {
                super::metrics::resource(
                    json!({"kind":"transaction","operation":operation,"transactionMode":mode,"outcome":"begin_failed","waitNs":requested.elapsed().as_nanos() as u64,"holdNs":null,"mutations":{}}),
                );
            }
            return Err(error);
        }
    };
    let observation = if let Some(requested) = requested {
        let acquired = Instant::now();
        let hook = hook_id(conn);
        match hook {
            // Checked before inserting, so a refused attempt cannot replace
            // the counters of the transaction already running.
            Some(id) => {
                let opened = CURRENT.with(|current| {
                    let mut current = current.borrow_mut();
                    if current.contains_key(&id) {
                        return false;
                    }
                    current.insert(id, Mutations::new());
                    true
                });
                if !opened {
                    return Err(rusqlite::Error::InvalidQuery);
                }
            }
            None => note_unhooked(),
        }
        Some(TransactionObservation {
            requested,
            acquired,
            mode,
            hook,
        })
    } else {
        None
    };
    Ok(ObservedTransaction {
        tx: Some(tx),
        operation,
        observation,
    })
}
impl ObservedTransaction<'_> {
    fn terminal(&self, outcome: &'static str) -> Value {
        let Some(observation) = &self.observation else {
            return Value::Null;
        };
        let counted = take_counts(observation.hook);
        let mutations = if outcome == "committed" {
            counted
        } else {
            BTreeMap::new()
        };
        let value = json!({"kind":"transaction","operation":self.operation,"transactionMode":observation.mode,"outcome":outcome,"waitNs":observation.acquired.duration_since(observation.requested).as_nanos() as u64,"holdNs":observation.acquired.elapsed().as_nanos() as u64,"mutations":mutations});
        super::metrics::resource(value.clone());
        value
    }
    pub fn commit(self) -> rusqlite::Result<()> {
        self.commit_observed().map(|_| ())
    }
    fn commit_observed(mut self) -> rusqlite::Result<Value> {
        let result = self.tx.take().unwrap().commit();
        let value = self.terminal(if result.is_ok() {
            "committed"
        } else {
            "commit_failed"
        });
        result.map(|_| value)
    }
}
impl Drop for ObservedTransaction<'_> {
    fn drop(&mut self) {
        if let Some(tx) = self.tx.take() {
            let outcome = if tx.rollback().is_ok() {
                "rolled_back"
            } else {
                "rollback_failed"
            };
            self.terminal(outcome);
        }
        if let Some(observation) = &self.observation {
            take_counts(observation.hook);
        }
    }
}
pub fn file_size(path: &Path) -> Value {
    match std::fs::metadata(path) {
        Ok(meta) => json!({"status":"measured","bytes":meta.len()}),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => json!({"status":"absent"}),
        Err(_) => json!({"status":"unknown","reason":"metadata_unavailable"}),
    }
}
// Periodic and boundary samples can race. Hold snapshot through timestamped
// emission so cumulative values cannot appear to go backwards within a process.
static SAMPLE_CAPTURE: Mutex<()> = Mutex::new(());
fn serialized_sample<T>(capture: impl FnOnce() -> T) -> T {
    let _capture = SAMPLE_CAPTURE.lock().unwrap_or_else(|e| e.into_inner());
    capture()
}
pub fn sample(profile: &Path, boundary: &'static str, phase: &'static str) {
    if !enabled() {
        return;
    }
    serialized_sample(|| {
        let mut system = sysinfo::System::new();
        let pid = sysinfo::get_current_pid().ok();
        let rss = if let Some(pid) = pid {
            system.refresh_processes_specifics(
                sysinfo::ProcessesToUpdate::Some(&[pid]),
                true,
                sysinfo::ProcessRefreshKind::nothing().with_memory(),
            );
            system
                .process(pid)
                .map(|p| json!({"status":"measured","bytes":p.memory()}))
                .unwrap_or_else(|| json!({"status":"unknown","reason":"process_unavailable"}))
        } else {
            json!({"status":"unknown","reason":"pid_unavailable"})
        };
        super::metrics::resource(
            json!({"kind":"sample","boundary":boundary,"phase":phase,"nativeRssInclusive":rss,
        "db":file_size(&profile.join("headstate.db")),"walRetained":file_size(&profile.join("headstate.db-wal")),
        "readBytes":ObjectReads::get()}),
        );
    });
}

struct ObjectReads;
impl ObjectReads {
    fn get() -> Value {
        json!({"metadata":READS[0].load(Ordering::Relaxed),"usage":READS[1].load(Ordering::Relaxed),"index":READS[2].load(Ordering::Relaxed),"links":READS[3].load(Ordering::Relaxed)})
    }
}
type Sampler = (std::sync::mpsc::Sender<()>, std::thread::JoinHandle<()>);
static SAMPLER: Mutex<Option<Sampler>> = Mutex::new(None);
pub fn start(profile: &Path) {
    if !enabled() {
        return;
    }
    let profile = profile.to_owned();
    let (send, receive) = std::sync::mpsc::channel();
    let thread = std::thread::spawn(move || {
        while receive
            .recv_timeout(std::time::Duration::from_secs(1))
            .is_err()
        {
            sample(&profile, "interval", "unscoped");
        }
    });
    *SAMPLER.lock().unwrap() = Some((send, thread));
}
pub fn stop() {
    if let Some((send, thread)) = SAMPLER.lock().unwrap().take() {
        let _ = send.send(());
        let _ = thread.join();
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::{Connection, TransactionBehavior::Immediate};
    use std::sync::Arc;
    #[test]
    fn concurrent_sample_snapshot_and_emission_are_serialized() {
        use std::sync::mpsc;
        let counter = Arc::new(AtomicU64::new(0));
        let emitted = Arc::new(Mutex::new(Vec::new()));
        let (captured_tx, captured_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let a = counter.clone();
        let output = emitted.clone();
        let first = std::thread::spawn(move || {
            serialized_sample(|| {
                let value = a.load(Ordering::SeqCst);
                captured_tx.send(()).unwrap();
                release_rx.recv().unwrap();
                output.lock().unwrap().push(value);
            })
        });
        captured_rx.recv().unwrap();
        counter.store(1, Ordering::SeqCst);
        let (attempt_tx, attempt_rx) = mpsc::channel();
        let (done_tx, done_rx) = mpsc::channel();
        let output = emitted.clone();
        let second = std::thread::spawn(move || {
            attempt_tx.send(()).unwrap();
            serialized_sample(|| {
                output.lock().unwrap().push(counter.load(Ordering::SeqCst));
                done_tx.send(()).unwrap();
            });
        });
        attempt_rx.recv().unwrap();
        let blocked = done_rx
            .recv_timeout(std::time::Duration::from_millis(50))
            .is_err();
        release_tx.send(()).unwrap();
        first.join().unwrap();
        second.join().unwrap();
        assert!(
            blocked,
            "a later sample cannot emit before an earlier snapshot"
        );
        assert_eq!(*emitted.lock().unwrap(), vec![0, 1]);
    }
    #[test]
    fn resource_commits_rollback_connection_isolation_and_privacy() {
        super::super::metrics::take_resource_capture();
        take_unhooked();
        let mut a = Connection::open_in_memory().unwrap();
        install_update_hook(&mut a);
        // `b` carries the hook too, as every store connection does: its
        // writes on this thread are still not `a`'s.
        let mut b = Connection::open_in_memory().unwrap();
        install_update_hook(&mut b);
        for c in [&a, &b] {
            c.execute_batch("CREATE TABLE claude_session(id INTEGER PRIMARY KEY, body TEXT); CREATE TABLE private_canary(id INTEGER)").unwrap();
        }
        let tx = transaction(&a, Immediate, "corpus-metadata").unwrap();
        tx.execute("INSERT INTO claude_session VALUES(1,'SECRET_CANARY')", [])
            .unwrap();
        b.execute(
            "INSERT INTO claude_session VALUES(2,'OTHER_CONNECTION')",
            [],
        )
        .unwrap();
        // A second observed transaction on another connection of this thread
        // keeps its own count, and leaves `a`'s alone.
        let other = transaction(&b, Immediate, "corpus-metadata").unwrap();
        other
            .execute(
                "INSERT INTO claude_session VALUES(3,'OTHER_CONNECTION')",
                [],
            )
            .unwrap();
        assert_eq!(
            other.commit_observed().unwrap()["mutations"]["claude_session"],
            serde_json::json!([1, 0, 0])
        );
        assert!(transaction(&a, Immediate, "corpus-metadata").is_err());
        tx.execute("UPDATE claude_session SET body='PATH_CANARY'", [])
            .unwrap();
        tx.execute("DELETE FROM claude_session WHERE id=1", [])
            .unwrap();
        tx.execute("INSERT INTO private_canary VALUES(1)", [])
            .unwrap();
        let observation = tx.commit_observed().unwrap();
        assert_eq!(
            observation["mutations"]["claude_session"],
            serde_json::json!([1, 1, 1])
        );
        let text = observation.to_string();
        for secret in [
            "SECRET_CANARY",
            "OTHER_CONNECTION",
            "PATH_CANARY",
            "private_canary",
            "INSERT",
        ] {
            assert!(!text.contains(secret));
        }
        let tx = transaction(&a, Immediate, "corpus-metadata").unwrap();
        tx.execute("INSERT INTO claude_session VALUES(3,'rollback')", [])
            .unwrap();
        drop(tx);
        let captured = super::super::metrics::take_resource_capture();
        assert_eq!(captured.len(), 3);
        assert_eq!(captured[1]["outcome"], "committed");
        assert_eq!(captured[2]["outcome"], "rolled_back");
        assert_eq!(captured[2]["mutations"], serde_json::json!({}));
        assert_eq!(take_unhooked(), 0);
        assert_eq!(
            a.query_row("SELECT count(*) FROM claude_session", [], |r| r
                .get::<_, i64>(0))
                .unwrap(),
            0
        );
    }
    #[test]
    fn resource_failed_commit_discards_callbacks_and_fts_reports_shadow_rows() {
        super::super::metrics::take_resource_capture();
        let mut conn = Connection::open_in_memory().unwrap();
        install_update_hook(&mut conn);
        conn.execute_batch("PRAGMA foreign_keys=ON; CREATE TABLE parent(id INTEGER PRIMARY KEY); CREATE TABLE claude_session(id INTEGER REFERENCES parent(id) DEFERRABLE INITIALLY DEFERRED); CREATE VIRTUAL TABLE claude_transcript_fts USING fts5(body)").unwrap();
        let tx = transaction(&conn, Immediate, "corpus-metadata").unwrap();
        tx.execute("INSERT INTO claude_session VALUES(1)", [])
            .unwrap();
        assert!(tx.commit().is_err());
        let failed = super::super::metrics::take_resource_capture();
        assert_eq!(failed[0]["outcome"], "commit_failed");
        assert_eq!(failed[0]["mutations"], serde_json::json!({}));
        let tx = transaction(&conn, Immediate, "corpus-index").unwrap();
        tx.execute("INSERT INTO claude_transcript_fts VALUES('synthetic')", [])
            .unwrap();
        let report = tx.commit_observed().unwrap();
        assert!(report["mutations"]
            .get("claude_transcript_fts_data")
            .is_some());
        assert!(report["mutations"].get("claude_transcript_fts").is_none());
    }
    #[test]
    fn resource_writes_the_update_hook_skips_are_not_read_as_a_missing_hook() {
        // SQLite's update hook does not fire for these (the DELETE is on a
        // table with no foreign keys, so SQLite truncates it; the store's
        // link tables take part in foreign keys, so there it does fire), so
        // the connection's change count runs ahead of the hook's: none of
        // them means the hook is missing.
        take_unhooked();
        let mut conn = Connection::open_in_memory().unwrap();
        install_update_hook(&mut conn);
        conn.execute_batch(
            "CREATE VIRTUAL TABLE claude_transcript_fts USING fts5(body);
             CREATE TABLE claude_link_checkpoint(id INTEGER PRIMARY KEY);
             INSERT INTO claude_link_checkpoint VALUES(1),(2);
             CREATE TABLE claude_fts_identity(id TEXT PRIMARY KEY) WITHOUT ROWID;
             CREATE TEMP TABLE scratch(id INTEGER);",
        )
        .unwrap();
        for statement in [
            "INSERT INTO claude_transcript_fts VALUES('synthetic')",
            "DELETE FROM claude_link_checkpoint",
            "INSERT INTO claude_fts_identity VALUES('synthetic')",
            "INSERT INTO temp.scratch VALUES(1)",
        ] {
            let tx = transaction(&conn, Immediate, "corpus-index").unwrap();
            tx.execute(statement, []).unwrap();
            tx.commit().unwrap();
            assert_eq!(take_unhooked(), 0, "{statement}");
        }
    }
    #[test]
    fn resource_a_connection_without_the_hook_is_reported_lost() {
        take_unhooked();
        let bare = Connection::open_in_memory().unwrap();
        bare.execute_batch("CREATE TABLE claude_session(id INTEGER PRIMARY KEY)")
            .unwrap();
        let tx = transaction(&bare, Immediate, "corpus-metadata").unwrap();
        tx.execute("INSERT INTO claude_session VALUES(1)", [])
            .unwrap();
        tx.commit().unwrap();
        assert_eq!(take_unhooked(), 1);
        // The mark goes with its connection: a later one opened without the
        // hook, even at a reused address, does not inherit it.
        let mut hooked = Connection::open_in_memory().unwrap();
        install_update_hook(&mut hooked);
        transaction(&hooked, Immediate, "corpus-metadata")
            .unwrap()
            .commit()
            .unwrap();
        assert_eq!(take_unhooked(), 0);
        drop(hooked);
        let reopened = Connection::open_in_memory().unwrap();
        transaction(&reopened, Immediate, "corpus-metadata")
            .unwrap()
            .commit()
            .unwrap();
        assert_eq!(take_unhooked(), 1);
    }
    #[test]
    fn resource_disabled_preserves_commit_without_hook_timer_or_record() {
        super::super::metrics::take_resource_capture();
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("CREATE TABLE claude_session(id INTEGER PRIMARY KEY)")
            .unwrap();
        let tx = transaction_observed(&conn, Immediate, "corpus-metadata", false).unwrap();
        assert!(tx.observation.is_none());
        tx.execute("INSERT INTO claude_session VALUES(1)", [])
            .unwrap();
        tx.commit().unwrap();
        assert!(super::super::metrics::take_resource_capture().is_empty());
        assert_eq!(take_unhooked(), 0);
        assert_eq!(
            conn.query_row("SELECT count(*) FROM claude_session", [], |r| r
                .get::<_, i64>(0))
                .unwrap(),
            1
        );
    }
    #[test]
    fn resource_writer_wait_excludes_hold_and_begin_failure() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test.db");
        let a = Connection::open(&path).unwrap();
        a.execute_batch("CREATE TABLE claude_session(id INTEGER PRIMARY KEY)")
            .unwrap();
        let mut b = Connection::open(&path).unwrap();
        install_update_hook(&mut b);
        b.busy_timeout(std::time::Duration::from_millis(5)).unwrap();
        let blocker = a.unchecked_transaction().unwrap();
        blocker
            .execute("INSERT INTO claude_session VALUES(1)", [])
            .unwrap();
        assert!(transaction(&b, Immediate, "corpus-metadata").is_err());
        blocker.rollback().unwrap();
        let (send, receive) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || {
            let tx = a.unchecked_transaction().unwrap();
            tx.execute("INSERT INTO claude_session VALUES(1)", [])
                .unwrap();
            send.send(()).unwrap();
            std::thread::sleep(std::time::Duration::from_millis(80));
            tx.commit().unwrap();
        });
        receive.recv().unwrap();
        b.busy_timeout(std::time::Duration::from_secs(2)).unwrap();
        let report = transaction(&b, Immediate, "corpus-metadata")
            .unwrap()
            .commit_observed()
            .unwrap();
        worker.join().unwrap();
        assert!(report["waitNs"].as_u64().unwrap() >= 50_000_000);
        assert!(report["holdNs"].as_u64().unwrap() < report["waitNs"].as_u64().unwrap());
        assert_eq!(report["transactionMode"], "immediate");
        assert_eq!(report["mutations"], serde_json::json!({}));
    }
    #[test]
    fn resource_actual_short_reads_and_absent_wal() {
        struct Short;
        impl std::io::Read for Short {
            fn read(&mut self, b: &mut [u8]) -> std::io::Result<usize> {
                b[0] = 1;
                Ok(1)
            }
        }
        let mut reader = CountedReader::new(Short, "index");
        assert_eq!(std::io::Read::read(&mut reader, &mut [0; 100]).unwrap(), 1);
        assert_eq!(reader.returned, 1);
        let temp = tempfile::tempdir().unwrap();
        assert_eq!(file_size(&temp.path().join("missing"))["status"], "absent");
    }
}

#[cfg(test)]
thread_local! { static READ_CAPTURE: std::cell::RefCell<[u64;4]> = const { std::cell::RefCell::new([0;4]) }; }
#[cfg(test)]
pub(crate) fn take_read_capture() -> [u64; 4] {
    READ_CAPTURE.with(|counts| std::mem::replace(&mut *counts.borrow_mut(), [0; 4]))
}
#[cfg(test)]
thread_local! { static UNHOOKED: std::cell::Cell<u64> = const { std::cell::Cell::new(0) }; }
#[cfg(test)]
fn take_unhooked() -> u64 {
    UNHOOKED.with(|count| count.replace(0))
}
