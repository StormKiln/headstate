use super::{model::*, store::*};
use crate::disk_inventory::model::Volume;

pub(super) fn volume(used: Option<u64>) -> Volume {
    Volume {
        id: "vol".into(),
        device: String::new(),
        identity_stable: true,
        mount: "/".into(),
        label: "Disk".into(),
        scope: "volume".into(),
        capacity: Some("1000".into()),
        used: used.map(|u| u.to_string()),
        available: None,
        method: "fixture".into(),
        limitation: None,
    }
}
pub(super) fn findings(measured: u64, complete: bool) -> Findings {
    Findings {
        visited: 1,
        vanished: 0,
        measured: measured.to_string(),
        measured_complete: complete,
        categories: vec![],
        other_folders: Ranked {
            rows: vec![],
            over_threshold: 0,
            over_threshold_exact: true,
            rest: "0".into(),
        },
        large_files: Ranked {
            rows: vec![],
            over_threshold: 0,
            over_threshold_exact: true,
            rest: "0".into(),
        },
        below_threshold: measured.to_string(),
        managed: vec![],
        not_measured: vec![],
        not_measured_total: Some(0),
        not_measured_incomplete: Some(0),
        links_skipped: 0,
        thresholds: Thresholds {
            large_file: "1".into(),
            other_folder: "1".into(),
            large_files_top: 50,
            other_folders_top: 25,
        },
    }
}
pub(super) fn sample_scan(id: &str) -> HomeScan {
    HomeScan {
        schema_version: HOME_SCAN_SCHEMA,
        id: id.into(),
        platform: "linux".into(),
        home: "/h".into(),
        volume: volume(Some(500)),
        used_at_start: Some("500".into()),
        method: HOME_METHOD.into(),
        configuration: HomeConfiguration {
            inventory_configuration: "cfg".into(),
            pruned: vec![],
            unresolved_protected: vec![],
            protected_opted_in: false,
            overlap: false,
            home_canonical: String::new(),
            pruned_canonical: vec![],
            inventory_checked: None,
            inventory_missing: vec![],
        },
        started_at: 1000,
        finished_at: 1010,
        status: "complete".into(),
        stop_reason: None,
        findings: findings(100, true),
        save_error: None,
    }
}
fn owner(instance: &str) -> Owner {
    Owner {
        pid: 1,
        instance_id: instance.into(),
    }
}
fn db() -> (tempfile::TempDir, rusqlite::Connection) {
    let dir = tempfile::tempdir().unwrap();
    let conn = crate::store::open_db(&dir.path().join("t.db")).unwrap();
    (dir, conn)
}
fn raw_put(conn: &rusqlite::Connection, key: &str, value: &str) {
    conn.execute(
        "INSERT OR REPLACE INTO settings (key, value) VALUES (?1, ?2)",
        (key, value),
    )
    .unwrap();
}
fn slot_exists(conn: &rusqlite::Connection, run: &str) -> bool {
    conn.query_row(
        "SELECT COUNT(*) FROM settings WHERE key = ?1",
        [format!("{RUNNING_PREFIX}{run}")],
        |r| r.get::<_, i64>(0),
    )
    .unwrap()
        == 1
}

#[test]
fn the_keys_are_distinct_module_local_and_prefixed() {
    let keys = [SETTINGS_KEY, LATEST_KEY, PARTIAL_KEY, RUNNING_PREFIX];
    for (i, a) in keys.iter().enumerate() {
        assert!(a.starts_with("disk_home_scan_"), "{a}");
        for b in &keys[i + 1..] {
            assert_ne!(a, b);
            assert!(!a.starts_with(b) && !b.starts_with(a), "{a} / {b}");
        }
    }
}

#[test]
fn settings_default_to_no_consent_and_round_trip() {
    let (_dir, conn) = db();
    assert_eq!(load_settings(&conn).unwrap().protected_consent, 0);
    save_settings(
        &conn,
        &HomeSettings {
            protected_consent: 1,
        },
    )
    .unwrap();
    assert_eq!(load_settings(&conn).unwrap().protected_consent, 1);
}

#[test]
fn the_latest_result_round_trips_without_a_reconciliation_key() {
    let (_dir, mut conn) = db();
    assert!(read_latest(&conn).unwrap().scan.is_none());
    promote(&mut conn, "r1", "me", 2000, &sample_scan("r1")).unwrap();
    let latest = read_latest(&conn).unwrap();
    assert_eq!(latest.scan.unwrap(), sample_scan("r1"));
    let raw: String = conn
        .query_row(
            "SELECT value FROM settings WHERE key = ?1",
            [LATEST_KEY],
            |r| r.get(0),
        )
        .unwrap();
    assert!(!raw.contains("reconciliation"), "{raw}");
}

#[test]
fn a_newer_schema_or_garbage_is_unreadable_never_never_run() {
    let (_dir, conn) = db();
    raw_put(&conn, LATEST_KEY, r#"{"schema_version":99,"payload":{}}"#);
    let latest = read_latest(&conn).unwrap();
    assert!(latest.scan.is_none());
    assert_eq!(latest.unreadable, 1);
    raw_put(&conn, LATEST_KEY, "not json");
    assert_eq!(read_latest(&conn).unwrap().unreadable, 1);
    raw_put(
        &conn,
        &format!("{RUNNING_PREFIX}x"),
        r#"{"schema_version":99}"#,
    );
    raw_put(&conn, &format!("{RUNNING_PREFIX}y"), "garbage");
    assert_eq!(read_slots(&conn, "me", None, 0).unwrap().unreadable, 2);
}

#[test]
fn a_value_over_two_mib_is_refused() {
    let (_dir, conn) = db();
    let mut scan = sample_scan("big");
    scan.home = "x".repeat(3 << 20);
    let error = write_running(&conn, "big", &owner("me"), 1, &scan).unwrap_err();
    assert!(error.contains("too large"), "{error}");
}

#[test]
fn fresh_foreign_slots_mean_running_elsewhere_and_stale_ones_mean_interrupted() {
    let (_dir, conn) = db();
    write_running(&conn, "a", &owner("other"), 1000, &sample_scan("a")).unwrap();
    let fresh = read_slots(&conn, "me", None, 1000 + STALE_AFTER).unwrap();
    assert!(fresh.running_elsewhere);
    assert!(fresh.interrupted.is_none());
    let stale = read_slots(&conn, "me", None, 1000 + STALE_AFTER + 1).unwrap();
    assert!(!stale.running_elsewhere);
    assert_eq!(stale.interrupted.unwrap().id, "a");
}

#[test]
fn the_live_run_of_this_process_is_not_a_leftover_and_an_own_dead_run_is_interrupted() {
    let (_dir, conn) = db();
    write_running(&conn, "live", &owner("me"), 1000, &sample_scan("live")).unwrap();
    assert!(read_slots(&conn, "me", Some("live"), 1000)
        .unwrap()
        .interrupted
        .is_none());
    let own_dead = read_slots(&conn, "me", None, 1000).unwrap();
    assert_eq!(own_dead.interrupted.unwrap().id, "live");
    assert!(!own_dead.running_elsewhere);
}

#[test]
fn the_newest_stale_slot_is_the_interrupted_one() {
    let (_dir, conn) = db();
    write_running(&conn, "old", &owner("o1"), 100, &sample_scan("old")).unwrap();
    write_running(&conn, "new", &owner("o2"), 200, &sample_scan("new")).unwrap();
    assert_eq!(
        read_slots(&conn, "me", None, 10_000)
            .unwrap()
            .interrupted
            .unwrap()
            .id,
        "new"
    );
}

#[test]
fn promotion_deletes_its_own_and_stale_slots_and_never_a_fresh_one() {
    let (_dir, mut conn) = db();
    write_running(&conn, "mine", &owner("me"), 1000, &sample_scan("mine")).unwrap();
    write_running(&conn, "stale", &owner("dead"), 100, &sample_scan("stale")).unwrap();
    write_running(&conn, "fresh", &owner("other"), 1000, &sample_scan("fresh")).unwrap();
    promote(&mut conn, "mine", "me", 1000 + 60, &sample_scan("mine")).unwrap();
    assert!(!slot_exists(&conn, "mine"));
    assert!(!slot_exists(&conn, "stale"));
    assert!(slot_exists(&conn, "fresh"));
    assert_eq!(read_latest(&conn).unwrap().scan.unwrap().id, "mine");
}

#[test]
fn a_heartbeat_changes_only_the_timestamp() {
    let (_dir, conn) = db();
    write_running(&conn, "a", &owner("other"), 1000, &sample_scan("a")).unwrap();
    beat(&conn, "a", 5000).unwrap();
    assert!(
        read_slots(&conn, "me", None, 5000 + STALE_AFTER)
            .unwrap()
            .running_elsewhere
    );
    beat(&conn, "missing", 1).unwrap();
}

#[test]
fn the_slot_range_does_not_catch_other_keys() {
    let (_dir, conn) = db();
    raw_put(&conn, "disk_home_scan_runningXv1:q", "x");
    raw_put(&conn, "disk_home_scan_running_v2:q", "x");
    assert_eq!(read_slots(&conn, "me", None, 0).unwrap().unreadable, 0);
}

#[test]
fn a_heartbeat_never_brings_back_a_deleted_slot() {
    let (_dir, conn) = db();
    write_running(&conn, "a", &owner("me"), 1000, &sample_scan("a")).unwrap();
    delete_slot(&conn, "a").unwrap();
    beat(&conn, "a", 5000).unwrap();
    assert!(!slot_exists(&conn, "a"));
}

#[test]
fn promotion_also_removes_this_instances_other_dead_slots() {
    let (_dir, mut conn) = db();
    write_running(
        &conn,
        "old-own",
        &owner("me"),
        1000,
        &sample_scan("old-own"),
    )
    .unwrap();
    write_running(&conn, "mine", &owner("me"), 1000, &sample_scan("mine")).unwrap();
    write_running(
        &conn,
        "fresh-other",
        &owner("other"),
        1000,
        &sample_scan("fresh-other"),
    )
    .unwrap();
    promote(&mut conn, "mine", "me", 1060, &sample_scan("mine")).unwrap();
    assert!(!slot_exists(&conn, "old-own"));
    assert!(slot_exists(&conn, "fresh-other"));
}

fn with_status(id: &str, status: &str, finished_at: i64) -> HomeScan {
    let mut scan = sample_scan(id);
    scan.status = status.into();
    scan.findings.measured_complete = status == "complete";
    scan.finished_at = finished_at;
    scan
}

#[test]
fn a_cancelled_or_partial_scan_never_replaces_a_saved_complete_one() {
    let (_dir, mut conn) = db();
    promote(
        &mut conn,
        "a",
        "me",
        2000,
        &with_status("a", "complete", 1010),
    )
    .unwrap();
    promote(
        &mut conn,
        "b",
        "me",
        2001,
        &with_status("b", "canceled", 1500),
    )
    .unwrap();
    let read = read_latest(&conn).unwrap();
    assert_eq!(
        read.scan.as_ref().unwrap().id,
        "a",
        "the complete result stays"
    );
    assert_eq!(
        read.partial.as_ref().unwrap().id,
        "b",
        "the newer partial is kept beside it"
    );
    // A later partial replaces the earlier partial, not the complete one.
    promote(
        &mut conn,
        "c",
        "me",
        2002,
        &with_status("c", "paused", 1600),
    )
    .unwrap();
    let read = read_latest(&conn).unwrap();
    assert_eq!(
        (
            read.scan.unwrap().id.as_str(),
            read.partial.unwrap().id.as_str()
        ),
        ("a", "c")
    );
}

#[test]
fn a_complete_scan_replaces_both_and_a_partial_with_nothing_complete_becomes_the_latest() {
    let (_dir, mut conn) = db();
    promote(
        &mut conn,
        "p",
        "me",
        2000,
        &with_status("p", "canceled", 1000),
    )
    .unwrap();
    let read = read_latest(&conn).unwrap();
    assert_eq!(
        read.scan.as_ref().unwrap().id,
        "p",
        "nothing complete to protect"
    );
    assert!(read.partial.is_none());
    promote(
        &mut conn,
        "a",
        "me",
        2001,
        &with_status("a", "complete", 1100),
    )
    .unwrap();
    promote(
        &mut conn,
        "q",
        "me",
        2002,
        &with_status("q", "canceled", 1200),
    )
    .unwrap();
    assert!(read_latest(&conn).unwrap().partial.is_some());
    promote(
        &mut conn,
        "b",
        "me",
        2003,
        &with_status("b", "complete", 1300),
    )
    .unwrap();
    let read = read_latest(&conn).unwrap();
    assert_eq!(read.scan.unwrap().id, "b");
    assert!(
        read.partial.is_none(),
        "a new complete result retires the older partial"
    );
}
