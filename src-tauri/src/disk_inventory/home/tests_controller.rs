use super::{
    controller::*,
    model::*,
    rules::Os,
    store::{LatestRead, Owner, Slots, SqliteStore, Store},
    tests_walk::{p, shown, FakeFs},
    walk::Limits,
};
use crate::disk_inventory::model::{Settings, Volume};
use std::{
    sync::{
        atomic::{AtomicI64, AtomicUsize, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};

struct FailingStore {
    inner: SqliteStore,
    promotes_to_fail: AtomicUsize,
    promote_calls: AtomicUsize,
}
impl Store for FailingStore {
    fn settings(&self) -> Result<HomeSettings, String> {
        self.inner.settings()
    }
    fn set_settings(&self, s: &HomeSettings) -> Result<(), String> {
        self.inner.set_settings(s)
    }
    fn latest(&self) -> Result<LatestRead, String> {
        self.inner.latest()
    }
    fn slots(&self, o: &str, l: Option<&str>, n: i64) -> Result<Slots, String> {
        self.inner.slots(o, l, n)
    }
    fn write_running(&self, r: &str, o: &Owner, h: i64, s: &HomeScan) -> Result<(), String> {
        self.inner.write_running(r, o, h, s)
    }
    fn beat(&self, r: &str, h: i64) -> Result<(), String> {
        self.inner.beat(r, h)
    }
    fn delete_slot(&self, r: &str) -> Result<(), String> {
        self.inner.delete_slot(r)
    }
    fn promote(&self, r: &str, o: &str, n: i64, s: &HomeScan) -> Result<(), String> {
        self.promote_calls.fetch_add(1, Ordering::SeqCst);
        if self.promotes_to_fail.load(Ordering::SeqCst) > 0 {
            self.promotes_to_fail.fetch_sub(1, Ordering::SeqCst);
            return Err("disk full".into());
        }
        self.inner.promote(r, o, n, s)
    }
    fn observations(&self) -> Result<Vec<crate::disk_inventory::model::Observation>, String> {
        self.inner.observations()
    }
}

struct Env {
    ctl: Arc<HomeController>,
    store: Arc<dyn Store>,
    clock: Arc<AtomicI64>,
    fs: Arc<FakeFs>,
    _dir: tempfile::TempDir,
}
fn volume() -> Volume {
    Volume {
        device: "v1".into(),
        ..super::tests_store::volume(Some(500))
    }
}
fn make(os: Os, gate: bool, fs: FakeFs, tweak: impl FnOnce(&mut Deps, &mut Hooks)) -> Env {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("t.db");
    crate::store::open_db(&db).unwrap();
    let store: Arc<dyn Store> = Arc::new(SqliteStore { db });
    make_with(os, gate, fs, store, dir, tweak)
}
fn make_with(
    os: Os,
    gate: bool,
    fs: FakeFs,
    store: Arc<dyn Store>,
    dir: tempfile::TempDir,
    tweak: impl FnOnce(&mut Deps, &mut Hooks),
) -> Env {
    let fs = Arc::new(fs);
    let clock = Arc::new(AtomicI64::new(10_000));
    let mut deps = Deps::with_fs(Some(os), std::path::PathBuf::from("/h"), fs.clone());
    deps.limits = Limits {
        large_file: 1000,
        other_folder: 1000,
        ..Limits::default()
    };
    deps.volumes = Arc::new(|_| vec![volume()]);
    deps.timing.heartbeat_every = Duration::from_secs(3600);
    deps.timing.slot_every = 0;
    deps.timing.retry_delay = Duration::from_millis(5);
    let mut hooks = Hooks {
        permits: Some(Arc::new(tokio::sync::Semaphore::new(1))),
        ..Hooks::default()
    };
    tweak(&mut deps, &mut hooks);
    let c = clock.clone();
    let mut ctl = HomeController::new(
        Gate {
            protected_opt_in_verified: gate,
        },
        Arc::new(move || c.load(Ordering::SeqCst)),
        store.clone(),
        deps,
    );
    ctl.install_hooks(hooks);
    Env {
        ctl: Arc::new(ctl),
        store,
        clock,
        fs,
        _dir: dir,
    }
}
async fn run(env: &Env) -> HomeStatus {
    let status = env
        .ctl
        .clone()
        .start(vec![], Settings::default(), false)
        .await
        .unwrap();
    assert!(status.running);
    finished(env).await
}
async fn finished(env: &Env) -> HomeStatus {
    tokio::time::timeout(Duration::from_secs(60), env.ctl.finished_notified())
        .await
        .expect("scan finished");
    let status = env.ctl.status().unwrap();
    assert!(!status.running);
    status
}
fn read(env: &Env) -> HomeRead {
    env.ctl.read().unwrap()
}
fn notes<'a>(scan: &'a HomeScan, kind: &str) -> Vec<&'a NotMeasured> {
    scan.findings
        .not_measured
        .iter()
        .filter(|n| n.kind == kind)
        .collect()
}
fn consent(env: &Env, version: u32) {
    env.store
        .set_settings(&HomeSettings {
            protected_consent: version,
        })
        .unwrap();
}

#[test]
fn opt_in_effective_truth_table() {
    for gate in [false, true] {
        for os in [Os::Macos, Os::Linux, Os::Windows] {
            for consent_version in [0, PROTECTED_CONSENT_VERSION, PROTECTED_CONSENT_VERSION + 1] {
                let expected =
                    gate && os == Os::Macos && consent_version == PROTECTED_CONSENT_VERSION;
                let settings = HomeSettings {
                    protected_consent: consent_version,
                };
                assert_eq!(
                    opt_in_effective(
                        &Gate {
                            protected_opt_in_verified: gate
                        },
                        os,
                        &settings
                    ),
                    expected,
                    "{gate} {os:?} {consent_version}"
                );
            }
        }
    }
}

#[tokio::test]
async fn closed_gate_ignores_stored_consent() {
    let env = make(
        Os::Macos,
        false,
        FakeFs::new().file("Documents/x", 900),
        |_, _| {},
    );
    consent(&env, PROTECTED_CONSENT_VERSION);
    run(&env).await;
    assert_eq!(env.fs.list_count("Documents"), 0);
    let scan = read(&env).scan.unwrap();
    assert!(!scan.configuration.protected_opted_in);
}

#[tokio::test]
async fn setter_refuses_consent_while_gate_closed_and_accepts_only_the_current_version_when_open() {
    let closed = make(Os::Macos, false, FakeFs::new(), |_, _| {});
    let error = closed
        .ctl
        .clone()
        .set_settings(HomeSettings {
            protected_consent: 1,
        })
        .await
        .unwrap_err();
    assert!(error.contains("cannot be included"), "{error}");
    closed
        .ctl
        .clone()
        .set_settings(HomeSettings {
            protected_consent: 0,
        })
        .await
        .unwrap();

    let open = make(Os::Macos, true, FakeFs::new(), |_, _| {});
    open.ctl
        .clone()
        .set_settings(HomeSettings {
            protected_consent: PROTECTED_CONSENT_VERSION,
        })
        .await
        .unwrap();
    assert_eq!(
        open.store.settings().unwrap().protected_consent,
        PROTECTED_CONSENT_VERSION
    );
    assert!(open
        .ctl
        .clone()
        .set_settings(HomeSettings {
            protected_consent: 7
        })
        .await
        .is_err());

    let linux = make(Os::Linux, true, FakeFs::new(), |_, _| {});
    assert!(linux
        .ctl
        .clone()
        .set_settings(HomeSettings {
            protected_consent: 1
        })
        .await
        .is_err());
}

#[tokio::test]
async fn open_gate_with_current_consent_walks_documents_and_containers_stay_out_of_scope() {
    let fs = FakeFs::new()
        .file("Documents/x", 900)
        .file("Library/Containers/app/x", 900);
    let env = make(Os::Macos, true, fs, |_, _| {});
    consent(&env, PROTECTED_CONSENT_VERSION);
    run(&env).await;
    let scan = read(&env).scan.unwrap();
    assert!(scan.configuration.protected_opted_in);
    assert_eq!(scan.findings.measured, "900");
    assert_eq!(notes(&scan, "out-of-scope").len(), 1);
    assert_eq!(env.fs.list_count("Library/Containers"), 0);
}

#[tokio::test]
async fn consent_of_an_older_version_needs_re_consent() {
    let env = make(
        Os::Macos,
        true,
        FakeFs::new().file("Documents/x", 900),
        |_, _| {},
    );
    consent(&env, PROTECTED_CONSENT_VERSION + 1);
    run(&env).await;
    assert_eq!(env.fs.list_count("Documents"), 0);
    consent(&env, 0);
    run(&env).await;
    assert_eq!(env.fs.list_count("Documents"), 0);
}

#[tokio::test]
async fn capabilities_report_platform_opt_in_and_the_consent_version() {
    let mac = make(Os::Macos, true, FakeFs::new(), |_, _| {});
    let caps = mac.ctl.capabilities().unwrap();
    assert!(caps.supported && caps.opt_in_available);
    assert_eq!(
        (caps.platform.as_str(), caps.consent_version),
        ("macos", PROTECTED_CONSENT_VERSION)
    );
    assert!(caps
        .protected_folders
        .iter()
        .any(|f| f.path.ends_with("Documents") && !f.always_excluded));
    let closed = make(Os::Macos, false, FakeFs::new(), |_, _| {});
    assert!(!closed.ctl.capabilities().unwrap().opt_in_available);
    assert!(!closed
        .ctl
        .capabilities()
        .unwrap()
        .protected_folders
        .is_empty());
    let linux = make(Os::Linux, true, FakeFs::new(), |_, _| {});
    let caps = linux.ctl.capabilities().unwrap();
    assert!(!caps.opt_in_available && caps.protected_folders.is_empty());
}

#[tokio::test]
async fn an_unsupported_platform_reports_so_and_never_scans() {
    let env = make(Os::Linux, true, FakeFs::new(), |d, _| d.os = None);
    let caps = env.ctl.capabilities().unwrap();
    assert!(!caps.supported && caps.unsupported_reason.is_some());
    let error = env
        .ctl
        .clone()
        .start(vec![], Settings::default(), false)
        .await
        .unwrap_err();
    assert!(error.contains("not available"), "{error}");
}

#[tokio::test]
async fn a_finished_run_is_saved_and_its_slot_removed() {
    let env = make(
        Os::Linux,
        true,
        FakeFs::new().file(".gradle/caches/x", 300).file("loose", 5),
        |_, _| {},
    );
    let status = run(&env).await;
    assert!(status.error.is_none() && !status.resumable);
    let result = read(&env);
    let scan = result.scan.unwrap();
    assert_eq!(
        (scan.status.as_str(), scan.findings.measured.as_str()),
        ("complete", "305")
    );
    assert!(scan.findings.measured_complete);
    assert!(scan.volume.used.is_some() && scan.used_at_start.is_some());
    assert!(result.interrupted.is_none() && !result.running_elsewhere);
    assert_eq!(env.store.latest().unwrap().scan.unwrap().id, scan.id);
    let json = serde_json::to_string(&env.store.latest().unwrap().scan.unwrap()).unwrap();
    assert!(!json.contains("reconciliation"));
}

#[tokio::test]
async fn starting_while_running_returns_the_running_status_and_a_stale_cancel_is_refused() {
    let (tx, rx) = std::sync::mpsc::channel::<()>();
    let rx = Mutex::new(rx);
    let env = make(Os::Linux, true, FakeFs::new().file("a", 1), move |_, h| {
        h.before_batch = Some(Arc::new(move |_| {
            rx.lock()
                .unwrap()
                .recv_timeout(Duration::from_secs(20))
                .ok();
        }));
    });
    let first = env
        .ctl
        .clone()
        .start(vec![], Settings::default(), false)
        .await
        .unwrap();
    let second = env
        .ctl
        .clone()
        .start(vec![], Settings::default(), false)
        .await
        .unwrap();
    assert_eq!(first.run_id, second.run_id);
    assert!(env.ctl.cancel("not-current").is_err());
    tx.send(()).unwrap();
    finished(&env).await;
}

#[tokio::test]
async fn cancel_with_rows_keeps_them_and_cancel_with_nothing_keeps_the_previous_result() {
    let fs = FakeFs::new().file(".npm/_cacache/a", 400).file("z/b", 5);
    let env = make(Os::Linux, true, fs, |d, h| {
        d.timing.batch_steps = 2;
        h.cancel_after_batches = Some(2);
    });
    run(&env).await;
    let scan = read(&env).scan.unwrap();
    assert_eq!(scan.status, "canceled");
    assert_eq!(scan.stop_reason.as_deref(), Some("canceled"));
    assert!(!scan.findings.measured_complete);
    assert!(!notes(&scan, "not-reached").is_empty());

    let nothing = make(
        Os::Linux,
        true,
        FakeFs::new().file("a/b/c/d/e", 5),
        |d, h| {
            d.timing.batch_steps = 1;
            h.cancel_after_batches = Some(1);
        },
    );
    nothing
        .store
        .promote("old", "x", 1, &super::tests_store::sample_scan("old"))
        .unwrap();
    run(&nothing).await;
    assert_eq!(read(&nothing).scan.unwrap().id, "old");
    assert!(nothing
        .store
        .slots("someone", None, 10_000)
        .unwrap()
        .interrupted
        .is_none());
}

#[tokio::test]
async fn out_of_budget_is_paused_resumable_and_continuing_reaches_the_complete_total() {
    let mut fs = FakeFs::new();
    for i in 0..12 {
        fs = fs
            .file(&format!(".gradle/caches/f{i}"), 100)
            .file(&format!("d{}/g{i}", i % 3), 50);
    }
    let env = make(Os::Linux, true, fs, |d, h| {
        d.timing.batch_steps = 4;
        h.pause_after_batches = Some(2);
    });
    let paused = run(&env).await;
    assert!(paused.resumable);
    let scan = read(&env).scan.unwrap();
    assert_eq!(
        (scan.status.as_str(), scan.stop_reason.as_deref()),
        ("paused", Some("time-budget"))
    );
    assert!(!scan.findings.measured_complete);
    assert!(scan.findings.measured.parse::<u64>().unwrap() < 1800);
    env.ctl.set_pause_after(None);
    let done = run(&env).await;
    assert!(!done.resumable);
    assert_eq!(read(&env).scan.unwrap().findings.measured, "1800");
}

#[tokio::test]
async fn changing_the_roots_after_a_pause_starts_a_fresh_run() {
    let mut fs = FakeFs::new();
    for i in 0..10 {
        fs = fs.file(&format!("d/f{i}"), 10);
    }
    let env = make(Os::Linux, true, fs, |d, h| {
        d.timing.batch_steps = 3;
        h.pause_after_batches = Some(1);
    });
    assert!(run(&env).await.resumable);
    env.ctl.set_pause_after(None);
    let status = env
        .ctl
        .clone()
        .start(vec!["/somewhere".into()], Settings::default(), false)
        .await
        .unwrap();
    assert!(!status.resumable);
    finished(&env).await;
    assert_eq!(read(&env).scan.unwrap().findings.measured, "100");
}

#[tokio::test]
async fn inventory_roots_are_pruned_and_overlap_is_detected() {
    let fs = FakeFs::new().file("repos/a", 900).file("keep/b", 10);
    let env = make(Os::Linux, true, fs, |_, _| {});
    env.ctl
        .clone()
        .start(
            vec![p("repos").display().to_string()],
            Settings::default(),
            false,
        )
        .await
        .unwrap();
    finished(&env).await;
    let scan = read(&env).scan.unwrap();
    assert_eq!(scan.findings.measured, "10");
    assert_eq!(
        scan.configuration.pruned,
        vec![p("repos").display().to_string()]
    );
    assert!(!scan.configuration.overlap);

    let overlap = make(Os::Linux, true, FakeFs::new().file("a", 5), |_, _| {});
    overlap
        .ctl
        .clone()
        .start(
            vec![p("").display().to_string()],
            Settings::default(),
            false,
        )
        .await
        .unwrap();
    finished(&overlap).await;
    assert!(read(&overlap).scan.unwrap().configuration.overlap);
}

#[tokio::test]
async fn a_plain_root_above_a_verbatim_canonical_home_overlaps_on_windows() {
    for (root, expected) in [
        (r"C:\Users", true),
        (r"\\?\C:\Users", true),
        (r"C:\Use", false),
        (r"D:\Users", false),
    ] {
        let fs = FakeFs::new().file("a", 5);
        let env = make(Os::Windows, true, fs, |d, _| {
            d.canonicalize = Arc::new(|path| {
                let home = path == std::path::Path::new("/h");
                Ok(if home {
                    std::path::PathBuf::from(r"\\?\C:\Users\Sam")
                } else {
                    path.to_path_buf()
                })
            });
        });
        env.ctl
            .clone()
            .start(vec![root.into()], Settings::default(), false)
            .await
            .unwrap();
        finished(&env).await;
        let scan = read(&env).scan.unwrap();
        assert_eq!(scan.configuration.overlap, expected, "{root}");
    }
}

#[tokio::test]
async fn roots_in_or_linking_into_a_protected_folder_are_never_resolved() {
    let fs = FakeFs::new().file("Documents/code/x", 5);
    let env = make(Os::Macos, true, fs, |_, _| {});
    env.ctl
        .clone()
        .start(
            vec![p("Documents/code").display().to_string()],
            Settings::default(),
            false,
        )
        .await
        .unwrap();
    finished(&env).await;
    let scan = read(&env).scan.unwrap();
    assert_eq!(
        scan.configuration.unresolved_protected,
        vec![p("Documents/code").display().to_string()]
    );
    assert!(scan.configuration.pruned.is_empty());
    assert_eq!(env.fs.lstat_count("Documents/code"), 0);
}

#[tokio::test]
async fn two_controllers_one_db() {
    let (tx, rx) = std::sync::mpsc::channel::<()>();
    let rx = Mutex::new(rx);
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("t.db");
    crate::store::open_db(&db).unwrap();
    let store: Arc<dyn Store> = Arc::new(SqliteStore { db });
    let a = make_with(
        Os::Linux,
        true,
        FakeFs::new().file("a", 1),
        store.clone(),
        tempfile::tempdir().unwrap(),
        move |_, h| {
            h.before_batch = Some(Arc::new(move |_| {
                rx.lock()
                    .unwrap()
                    .recv_timeout(Duration::from_secs(20))
                    .ok();
            }));
        },
    );
    let b = make_with(
        Os::Linux,
        true,
        FakeFs::new(),
        store.clone(),
        dir,
        |_, _| {},
    );
    a.ctl
        .clone()
        .start(vec![], Settings::default(), false)
        .await
        .unwrap();
    let seen = loop {
        let r = read(&b);
        if r.running_elsewhere {
            break r;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    };
    assert!(
        seen.interrupted.is_none(),
        "A fresh slot is never interrupted"
    );
    tx.send(()).unwrap();
    finished(&a).await;
    // A promoted: B's promotion must not remove a fresh foreign slot; A's slot is gone now.
    assert!(!read(&b).running_elsewhere);
    // A dead run: a slot whose heartbeat is old reads as interrupted for B.
    store
        .write_running(
            "dead",
            &Owner {
                pid: 9,
                instance_id: "dead".into(),
            },
            100,
            &super::tests_store::sample_scan("dead"),
        )
        .unwrap();
    let r = read(&b);
    assert_eq!(r.interrupted.unwrap().id, "dead");
    assert!(!r.running_elsewhere);
}

#[tokio::test]
async fn a_failed_promotion_is_retried_once_then_reported_and_the_slot_is_kept() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("t.db");
    crate::store::open_db(&db).unwrap();
    let failing = Arc::new(FailingStore {
        inner: SqliteStore { db },
        promotes_to_fail: AtomicUsize::new(1),
        promote_calls: AtomicUsize::new(0),
    });
    let store: Arc<dyn Store> = failing.clone();
    let once = make_with(
        Os::Linux,
        true,
        FakeFs::new().file("a", 5),
        store.clone(),
        dir,
        |_, _| {},
    );
    run(&once).await;
    assert_eq!(failing.promote_calls.load(Ordering::SeqCst), 2);
    assert!(read(&once).scan.unwrap().save_error.is_none());

    failing.promotes_to_fail.store(2, Ordering::SeqCst);
    failing.promote_calls.store(0, Ordering::SeqCst);
    let twice = make_with(
        Os::Linux,
        true,
        FakeFs::new().file("a", 5),
        store,
        tempfile::tempdir().unwrap(),
        |_, _| {},
    );
    run(&twice).await;
    assert_eq!(failing.promote_calls.load(Ordering::SeqCst), 2);
    let scan = read(&twice).scan.unwrap();
    assert!(scan
        .save_error
        .as_deref()
        .unwrap()
        .contains("could not be saved"));
    assert_eq!(scan.findings.measured, "5");
}

#[tokio::test]
async fn a_stalled_batch_does_not_make_a_live_run_look_stale() {
    let (tx, rx) = std::sync::mpsc::channel::<()>();
    let rx = Mutex::new(rx);
    let env = make(Os::Linux, true, FakeFs::new().file("a", 1), move |d, h| {
        d.timing.heartbeat_every = Duration::from_millis(20);
        h.before_batch = Some(Arc::new(move |_| {
            rx.lock()
                .unwrap()
                .recv_timeout(Duration::from_secs(20))
                .ok();
        }));
    });
    env.ctl
        .clone()
        .start(vec![], Settings::default(), false)
        .await
        .unwrap();
    // Wait for the slot, then advance the clock by more than STALE_AFTER while the batch is stuck.
    loop {
        if env
            .store
            .slots("other", None, 10_000)
            .unwrap()
            .running_elsewhere
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    env.clock.store(10_000 + 1000, Ordering::SeqCst);
    let fresh = loop {
        let slots = env.store.slots("other", None, 10_000 + 1000).unwrap();
        if slots.running_elsewhere {
            break true;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    };
    assert!(
        fresh,
        "the heartbeat timer must refresh the slot while a batch is stuck"
    );
    tx.send(()).unwrap();
    finished(&env).await;
}

#[tokio::test]
async fn the_windows_recycle_bin_is_walked_as_a_second_root_and_merged_into_trash() {
    let bin = std::path::PathBuf::from("/bin");
    let mut fs = FakeFs::new().file("x", 7);
    fs.nodes.insert(bin.clone(), super::tests_walk::dir_node());
    let fs = fs.with_tree("/bin", &[("junk", 600), ("more", 400)]);
    let env = make(Os::Windows, true, fs, move |d, _| d.recycle_bin = Some(bin));
    run(&env).await;
    let scan = read(&env).scan.unwrap();
    let trash = scan
        .findings
        .categories
        .iter()
        .find(|c| c.id == "trash")
        .expect("trash row");
    assert_eq!(trash.allocated.as_deref(), Some("1000"));
    assert_eq!(scan.findings.measured, "1007");
}

#[tokio::test]
async fn an_unreadable_recycle_bin_is_a_not_measured_row_that_affects_completeness() {
    let fs = FakeFs::new()
        .file("x", 7)
        .lstat_fails_abs("/locked-bin", std::io::ErrorKind::PermissionDenied);
    let env = make(Os::Windows, true, fs, |d, _| {
        d.recycle_bin = Some("/locked-bin".into())
    });
    run(&env).await;
    let scan = read(&env).scan.unwrap();
    let n = notes(&scan, "unreadable");
    assert_eq!(n.len(), 1);
    assert!(n[0].reason.contains("Recycle Bin") && n[0].affects_completeness);
    assert!(!scan.findings.measured_complete);
}

#[tokio::test]
async fn a_recycle_bin_that_does_not_exist_yet_is_empty_not_incomplete() {
    let env = make(Os::Windows, true, FakeFs::new().file("x", 7), |d, _| {
        d.recycle_bin = Some("/missing-bin".into())
    });
    run(&env).await;
    let scan = read(&env).scan.unwrap();
    assert!(
        scan.findings.not_measured.is_empty(),
        "{:?}",
        scan.findings.not_measured
    );
    assert!(scan.findings.measured_complete);
    assert!(scan.findings.categories.iter().all(|c| c.id != "trash"));
}

#[tokio::test]
async fn an_unverified_volume_id_never_yields_a_different_disk_message() {
    // `diskutil` failing turns an `apfs:` id into `unverified:<mount>`; that is
    // not evidence of another disk, in either direction.
    for (saved, current, flagged) in [
        ("unverified:/System/Volumes/Data", "apfs:a", false),
        ("apfs:a", "unverified:/System/Volumes/Data", false),
        ("apfs:b", "apfs:a", true),
    ] {
        let data = Volume {
            id: current.into(),
            device: "v1".into(),
            ..volume()
        };
        let env = make(Os::Linux, true, FakeFs::new().file("a", 5), move |d, _| {
            let vols = vec![data.clone()];
            d.volumes = Arc::new(move |_| vols.clone());
        });
        let mut other = super::tests_store::sample_scan("other");
        other.volume.id = saved.into();
        env.store.promote("other", "x", 1, &other).unwrap();
        assert_eq!(
            read(&env).volume_changed,
            flagged,
            "saved {saved}, current {current}"
        );
    }
}

#[tokio::test]
async fn the_phase_is_finishing_after_the_last_batch_not_walking() {
    let seen = Arc::new(Mutex::new(Vec::<Option<String>>::new()));
    let slot: Arc<Mutex<Option<Arc<HomeController>>>> = Arc::new(Mutex::new(None));
    let (seen_in, slot_in) = (seen.clone(), slot.clone());
    let env = make(Os::Linux, true, FakeFs::new().file("a", 5), move |d, _| {
        // `volumes()` runs inside `finish`, once per call; record the phase then.
        d.volumes = Arc::new(move |_| {
            if let Some(ctl) = slot_in.lock().unwrap().as_ref() {
                seen_in.lock().unwrap().push(ctl.status().unwrap().phase);
            }
            vec![volume()]
        });
    });
    *slot.lock().unwrap() = Some(env.ctl.clone());
    run(&env).await;
    let phases = seen.lock().unwrap().clone();
    assert!(
        phases.contains(&Some("finishing".to_string())),
        "{phases:?}"
    );
    assert!(!phases.contains(&Some("walking".to_string())), "{phases:?}");
}

#[tokio::test]
async fn a_saved_scan_on_another_volume_is_flagged() {
    let env = make(Os::Linux, true, FakeFs::new().file("a", 5), |_, _| {});
    run(&env).await;
    assert!(!read(&env).volume_changed);
    let mut other = super::tests_store::sample_scan("other");
    other.volume.id = "somewhere-else".into();
    env.store.promote("other", "x", 1, &other).unwrap();
    assert!(read(&env).volume_changed);
}

#[tokio::test]
async fn read_reconciles_at_read_time_with_the_matching_inventory() {
    let env = make(Os::Linux, true, FakeFs::new().file("a", 5), |_, _| {});
    run(&env).await;
    let result = read(&env);
    let reconciliation = result.reconciliation.unwrap();
    assert!(
        reconciliation.unexplained.is_none(),
        "no inventory observation yet"
    );
    assert!(reconciliation
        .note
        .contains("no disk usage inventory to combine with"));
}

#[tokio::test]
async fn scan_again_starts_fresh_and_continue_resumes() {
    let mut fs = FakeFs::new();
    for i in 0..12 {
        fs = fs.file(&format!("d/f{i}"), 10);
    }
    let env = make(Os::Linux, true, fs, |d, h| {
        d.timing.batch_steps = 4;
        h.pause_after_batches = Some(1);
    });
    assert!(run(&env).await.resumable);
    let paused_id = read(&env).scan.unwrap().id;
    let lists_after_first_run = env.fs.list_count("");
    env.ctl.set_pause_after(None);
    let status = env
        .ctl
        .clone()
        .start(vec![], Settings::default(), true)
        .await
        .unwrap();
    assert!(!status.resumable);
    assert_ne!(
        status.run_id.unwrap(),
        paused_id,
        "a fresh scan is a new run"
    );
    finished(&env).await;
    assert_eq!(
        env.fs.list_count(""),
        lists_after_first_run + 1,
        "fresh start lists the home folder again"
    );
    assert_eq!(read(&env).scan.unwrap().findings.measured, "120");

    // Continuing does not start over.
    let mut fs = FakeFs::new();
    for i in 0..12 {
        fs = fs.file(&format!("d/f{i}"), 10);
    }
    let env = make(Os::Linux, true, fs, |d, h| {
        d.timing.batch_steps = 4;
        h.pause_after_batches = Some(1);
    });
    assert!(run(&env).await.resumable);
    let after_first = env.fs.list_count("");
    env.ctl.set_pause_after(None);
    env.ctl
        .clone()
        .start(vec![], Settings::default(), false)
        .await
        .unwrap();
    finished(&env).await;
    assert_eq!(
        env.fs.list_count(""),
        after_first,
        "continue resumes the held walk"
    );
}

#[tokio::test]
async fn every_resume_gets_a_fresh_time_budget() {
    let mut fs = FakeFs::new();
    for i in 0..20 {
        fs = fs.file(&format!("d/f{i}"), 10);
    }
    // Each batch counts as four seconds against a ten second budget, so one run
    // gets three batches. The walk needs five: one resume must finish it.
    let env = make(Os::Linux, true, fs, |d, h| {
        d.timing.batch_steps = 5;
        d.timing.total_budget = Duration::from_secs(10);
        h.elapsed_per_batch = Some(Duration::from_secs(4));
    });
    assert!(run(&env).await.resumable);
    env.ctl
        .clone()
        .start(vec![], Settings::default(), false)
        .await
        .unwrap();
    let status = finished(&env).await;
    assert!(
        !status.resumable,
        "the resumed run was cut off by the first run's elapsed time"
    );
    assert_eq!(read(&env).scan.unwrap().status, "complete");
}

#[tokio::test]
async fn a_cancelled_scan_keeps_its_volume_facts() {
    let mut fs = FakeFs::new();
    for i in 0..10 {
        fs = fs.file(&format!(".npm/_cacache/f{i}"), 100);
    }
    let env = make(Os::Linux, true, fs, |d, h| {
        d.timing.batch_steps = 3;
        h.cancel_after_batches = Some(1);
        // The platform read starts a program, and refuses once the run is cancelled.
        d.volumes = Arc::new(|stop| {
            if stop.load(Ordering::Relaxed) {
                vec![]
            } else {
                vec![volume()]
            }
        });
    });
    run(&env).await;
    let scan = read(&env).scan.unwrap();
    assert_eq!(scan.status, "canceled");
    assert_eq!(scan.volume.id, "vol");
    assert!(scan.volume.used.is_some());
    assert!(!read(&env).volume_changed);
}

#[tokio::test]
async fn the_home_volume_is_the_one_whose_device_holds_the_home_folder() {
    let root = Volume {
        id: "root".into(),
        device: "a".into(),
        mount: "/".into(),
        ..volume()
    };
    let data = Volume {
        id: "data".into(),
        device: "b".into(),
        mount: "/System/Volumes/Data".into(),
        ..volume()
    };
    let fs = FakeFs::new().file("x", 5).on_volume("", "b");
    let env = make(Os::Linux, true, fs, move |d, _| {
        let vols = vec![root.clone(), data.clone()];
        d.volumes = Arc::new(move |_| vols.clone());
    });
    run(&env).await;
    assert_eq!(
        read(&env).scan.unwrap().volume.id,
        "data",
        "not the system volume whose mount path is a prefix of home"
    );
}

#[tokio::test]
async fn two_volumes_sharing_the_home_device_resolve_to_the_data_volume() {
    // Stock macOS: the sealed system volume and the Data volume report one
    // device, and the sealed one sorts first.
    let sealed = Volume {
        id: "unverified:/".into(),
        device: "b".into(),
        mount: "/".into(),
        used: None,
        ..volume()
    };
    let data = Volume {
        id: "data".into(),
        device: "b".into(),
        mount: "/System/Volumes/Data".into(),
        ..volume()
    };
    let fs = FakeFs::new().file("x", 5).on_volume("", "b");
    let env = make(Os::Linux, true, fs, move |d, _| {
        let vols = vec![sealed.clone(), data.clone()];
        d.volumes = Arc::new(move |_| vols.clone());
    });
    run(&env).await;
    let scan = read(&env).scan.unwrap();
    assert_eq!(scan.volume.id, "data");
    assert!(scan.volume.used.is_some());
}

#[tokio::test]
async fn the_home_result_joins_the_inventory_on_a_stock_mac_where_two_volumes_share_a_device() {
    // The sealed volume sorts first and both report one device. The inventory
    // names its volume with `volume_for_device`; the home scan must name the
    // same one, or the read path finds no matching observation.
    let sealed = Volume {
        id: "unverified:/".into(),
        device: "b".into(),
        mount: "/".into(),
        used: None,
        ..volume()
    };
    let data = Volume {
        id: "apfs:data".into(),
        device: "b".into(),
        mount: "/System/Volumes/Data".into(),
        ..volume()
    };
    let vols = vec![sealed, data];
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("t.db");
    crate::store::open_db(&db).unwrap();
    let store: Arc<dyn Store> = Arc::new(SqliteStore { db: db.clone() });
    let fs = FakeFs::new()
        .file("repos/a", 900)
        .file("keep/b", 10)
        .on_volume("", "b");
    let list = vols.clone();
    let env = make_with(Os::Linux, true, fs, store, dir, move |d, _| {
        d.volumes = Arc::new(move |_| list.clone());
    });
    env.ctl
        .clone()
        .start(
            vec![p("repos").display().to_string()],
            Settings::default(),
            false,
        )
        .await
        .unwrap();
    finished(&env).await;
    let scan = read(&env).scan.unwrap();

    let inventory_volume = crate::disk_inventory::platform::volume_for_device(&vols, "b")
        .unwrap()
        .clone();
    assert_eq!(scan.volume.id, inventory_volume.id);
    let mut observation: crate::disk_inventory::model::Observation =
        serde_json::from_value(serde_json::json!({
            "id":"obs-1","volume":inventory_volume,"method":"m",
            "configuration":scan.configuration.inventory_configuration,
            "started_at":1,"finished_at":scan.finished_at - 10,"status":"complete","visited":1,
            "locations":[{"id":"l","identity_stable":true,"path":p("repos").display().to_string(),
                "aliases":[],"owners":[],"category":"c","evidence":[],"logical":"900","allocated":"900",
                "reclaimable":null,"complete":true,"active":false,"review_only":false}],
            "categories":[],"coverage":[],"measured":"900","remainder":null,"accounting_note":null,
            "approximate":false,"comparison":{"baseline_at":null,"reason":null,"changes":[]},"history_error":null
        }))
        .unwrap();
    observation.allocation_complete = true;
    crate::store::disk_observations::save(&mut crate::store::open_db(&db).unwrap(), &observation)
        .unwrap();

    let result = read(&env);
    let note = result.reconciliation.unwrap().note;
    assert!(!note.contains("different folders"), "{note}");
    let repo = &result.managed_inventory[0];
    assert!(repo.complete, "{:?}", repo.reason);
    assert_eq!(repo.allocated.as_deref(), Some("900"));
}

#[tokio::test]
async fn the_phase_is_walking_only_while_the_walker_holds_a_permit() {
    let mut fs = FakeFs::new();
    for i in 0..12 {
        fs = fs.file(&format!("d/f{i}"), 10);
    }
    let permits = Arc::new(tokio::sync::Semaphore::new(1));
    let gate = Arc::new((std::sync::Mutex::new(false), std::sync::Condvar::new()));
    let (p, g) = (permits.clone(), gate.clone());
    let env = make(Os::Linux, true, fs, move |d, h| {
        d.timing.batch_steps = 4;
        h.permits = Some(p);
        h.pause_after_batches = Some(1);
        h.before_batch = Some(Arc::new(move |index| {
            if index == 0 {
                let (open, cv) = &*g;
                let mut open = open.lock().unwrap();
                while !*open {
                    open = cv.wait(open).unwrap();
                }
            }
        }));
    });
    env.ctl
        .clone()
        .start(vec![], Settings::default(), false)
        .await
        .unwrap();
    // Inside the first batch, which holds the permit.
    let walking = async {
        loop {
            if env.ctl.status().unwrap().phase.as_deref() == Some("walking") {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(30), walking)
        .await
        .expect("walking while the batch runs");
    {
        let (open, cv) = &*gate;
        *open.lock().unwrap() = true;
        cv.notify_all();
    }
    assert!(finished(&env).await.resumable);

    // Resuming while every permit is taken elsewhere: the scan is queued, and
    // nothing the walker does is the reason the count is not moving.
    let held = permits.clone().acquire_owned().await.unwrap();
    env.ctl.set_pause_after(None);
    env.ctl
        .clone()
        .start(vec![], Settings::default(), false)
        .await
        .unwrap();
    let phase = || env.ctl.status().unwrap().phase;
    // Before it queues, the run writes its slot, which takes as long as it takes.
    let set_up = async {
        while phase().as_deref() == Some("setup") {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(30), set_up)
        .await
        .expect("setup ends");
    assert_eq!(
        phase().as_deref(),
        Some("queued"),
        "waiting for a permit is not walking"
    );
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(phase().as_deref(), Some("queued"), "and stays queued");
    drop(held);
    finished(&env).await;
}

#[tokio::test]
async fn a_home_that_is_a_symlink_is_scanned_through_to_its_target() {
    let mut fs = FakeFs::new()
        .file("real-file", 40)
        .on_volume_abs("/linkhome", "rootdev");
    fs.nodes.insert(
        std::path::PathBuf::from("/linkhome"),
        super::tests_walk::link_node(),
    );
    // The link sits on the system disk, the folder it points to on another.
    let root = Volume {
        id: "rootvol".into(),
        device: "rootdev".into(),
        mount: "/".into(),
        ..volume()
    };
    let target = Volume {
        id: "vol".into(),
        device: "v1".into(),
        mount: "/data".into(),
        ..volume()
    };
    let env = make(Os::Linux, true, fs, move |d, _| {
        d.home = "/linkhome".into();
        d.canonicalize = Arc::new(|_| Ok(std::path::PathBuf::from("/h")));
        let vols = vec![root.clone(), target.clone()];
        d.volumes = Arc::new(move |_| vols.clone());
    });
    run(&env).await;
    let result = read(&env);
    let scan = result.scan.unwrap();
    assert_eq!(scan.findings.measured, "40");
    assert!(scan.findings.measured_complete);
    assert_eq!(scan.volume.id, "vol");
    assert!(
        !result.volume_changed,
        "the link's own disk is not the disk the home folder is on"
    );
}

#[tokio::test]
async fn a_run_whose_result_could_not_be_saved_is_not_also_interrupted() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("t.db");
    crate::store::open_db(&db).unwrap();
    let failing = Arc::new(FailingStore {
        inner: SqliteStore { db },
        promotes_to_fail: AtomicUsize::new(2),
        promote_calls: AtomicUsize::new(0),
    });
    let env = make_with(
        Os::Linux,
        true,
        FakeFs::new().file("a", 5),
        failing,
        dir,
        |_, _| {},
    );
    run(&env).await;
    let result = read(&env);
    assert!(result.scan.unwrap().save_error.is_some());
    assert!(
        result.interrupted.is_none(),
        "the same run must not show as both the result and an interruption"
    );
}

#[tokio::test]
async fn a_cancelled_run_never_replaces_the_saved_complete_scan_and_is_shown_beside_it() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("t.db");
    crate::store::open_db(&db).unwrap();
    let store: Arc<dyn Store> = Arc::new(SqliteStore { db });
    let first = make_with(
        Os::Linux,
        true,
        FakeFs::new().file(".npm/_cacache/a", 100),
        store.clone(),
        tempfile::tempdir().unwrap(),
        |_, _| {},
    );
    run(&first).await;
    let complete = read(&first).scan.unwrap();
    assert_eq!(complete.status, "complete");

    let mut fs = FakeFs::new();
    for i in 0..10 {
        fs = fs.file(&format!(".npm/_cacache/f{i}"), 100);
    }
    first.clock.store(20_000, Ordering::SeqCst);
    let second = make_with(Os::Linux, true, fs, store.clone(), dir, |d, h| {
        d.timing.batch_steps = 3;
        h.cancel_after_batches = Some(1);
    });
    second.clock.store(20_000, Ordering::SeqCst);
    run(&second).await;
    let result = read(&second);
    let shown = result.scan.unwrap();
    assert_eq!(
        shown.status, "canceled",
        "the cancelled run is the current one"
    );
    assert_eq!(
        result.last_complete_at,
        Some(complete.finished_at),
        "and says when the last complete scan was"
    );
    let saved = store.latest().unwrap().scan.unwrap();
    assert_eq!(
        (saved.id.as_str(), saved.status.as_str()),
        (complete.id.as_str(), "complete")
    );
}

#[tokio::test]
async fn a_complete_scan_has_no_earlier_complete_date() {
    let env = make(Os::Linux, true, FakeFs::new().file("a", 5), |_, _| {});
    run(&env).await;
    assert_eq!(read(&env).last_complete_at, None);
}

/// A finished inventory of the root `repos` whose linked worktree `wt/feature`
/// lies outside it.
fn inventory_with_a_worktree_outside(scan: &HomeScan, id: &str, at: i64) -> serde_json::Value {
    let location = |rel: &str, bytes: &str| {
        serde_json::json!({"id":rel,"identity_stable":true,"path":shown(rel),
            "aliases":[],"owners":[],"category":"Repository files","evidence":[],"logical":bytes,"allocated":bytes,
            "reclaimable":null,"complete":true,"active":false,"review_only":false})
    };
    serde_json::json!({
        "id":id,"volume":scan.volume,"method":"m",
        "configuration":scan.configuration.inventory_configuration,
        "started_at":1,"finished_at":at,"status":"complete","visited":1,
        "locations":[location("repos/a", "900"), location("wt/feature", "5000"), location("wt/feature/target", "70")],
        "categories":[],"coverage":[],"measured":"5970","remainder":null,"accounting_note":null,
        "approximate":false,"comparison":{"baseline_at":null,"reason":null,"changes":[]},"history_error":null,
        "allocation_complete":true
    })
}

#[tokio::test]
async fn a_linked_worktree_outside_the_roots_is_not_counted_by_both_scans() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("t.db");
    crate::store::open_db(&db).unwrap();
    let store: Arc<dyn Store> = Arc::new(SqliteStore { db: db.clone() });
    let fs = FakeFs::new()
        .file("repos/a/x", 900)
        .file("wt/feature/src", 5000)
        .file("wt/feature/target/o", 70)
        .file("keep/b", 10);
    let env = make_with(Os::Linux, true, fs, store, dir, |_, _| {});
    let scan_once = || async {
        env.ctl
            .clone()
            .start(
                vec![p("repos").display().to_string()],
                Settings::default(),
                true,
            )
            .await
            .unwrap();
        finished(&env).await;
        read(&env)
    };
    let first = scan_once().await.scan.unwrap();
    assert_eq!(
        first.findings.measured, "5080",
        "nothing says otherwise yet"
    );
    let saved = inventory_with_a_worktree_outside(&first, "obs-1", first.finished_at);
    crate::store::disk_observations::save(
        &mut crate::store::open_db(&db).unwrap(),
        &serde_json::from_value(saved).unwrap(),
    )
    .unwrap();

    let before = read(&env).reconciliation.unwrap();
    assert!(before.unexplained.is_none(), "{before:?}");
    assert!(before.note.contains("scan again"), "{}", before.note);

    let again = scan_once().await;
    let scan = again.scan.unwrap();
    assert_eq!(scan.findings.measured, "10");
    assert_eq!(
        scan.configuration.pruned,
        ["repos", "wt/feature"].map(shown),
        "a folder inside a pruned one is not pruned again"
    );
    assert!(scan.findings.large_files.rows.is_empty(), "not a new win");
    let handled: Vec<_> = again
        .managed_inventory
        .iter()
        .map(|r| (r.label.clone(), r.allocated.clone().unwrap()))
        .collect();
    assert_eq!(
        handled,
        [
            (p("repos").display().to_string(), "900".to_string()),
            (shown("wt/feature"), "5070".to_string())
        ]
    );
    let after = again.reconciliation.unwrap();
    assert!(!after.note.contains("scan again"), "{}", after.note);
}

#[tokio::test]
async fn one_folder_named_twice_is_one_handled_row_matched_by_its_real_path() {
    let fs = FakeFs::new().file("real/a", 900).file("keep/b", 10);
    let env = make(Os::Linux, true, fs, |d, _| {
        let real = |path: &std::path::Path| {
            if path == p("link") {
                p("real")
            } else {
                path.to_path_buf()
            }
        };
        d.identity = Arc::new(move |path| Ok(real(path).display().to_string()));
        d.canonicalize = Arc::new(move |path| Ok(real(path)));
    });
    let roots = ["link", "real"].map(|r| p(r).display().to_string());
    env.ctl
        .clone()
        .start(roots.to_vec(), Settings::default(), false)
        .await
        .unwrap();
    finished(&env).await;
    let scan = read(&env).scan.unwrap();
    assert_eq!(scan.findings.measured, "10");
    assert_eq!(scan.configuration.pruned, [roots[0].clone()]);
    assert_eq!(scan.configuration.pruned_canonical, [roots[1].clone()]);
    assert_eq!(
        scan.configuration.home_canonical,
        std::path::Path::new("/h").display().to_string()
    );
}

#[tokio::test]
async fn the_recycle_bins_unmeasured_folders_are_counted_and_the_cut_is_marked() {
    let mut fs = FakeFs::new().with_tree("/bin", &[("old", 40)]);
    for i in 0..1200 {
        let rel = format!("locked{i}");
        fs = fs
            .dir(&rel)
            .list_fails(&rel, std::io::ErrorKind::PermissionDenied);
    }
    let env = make(
        Os::Windows,
        true,
        fs.lstat_fails_abs("/bin/old", std::io::ErrorKind::PermissionDenied),
        |d, _| d.recycle_bin = Some("/bin".into()),
    );
    run(&env).await;
    let f = read(&env).scan.unwrap().findings;
    assert_eq!(f.not_measured_total, Some(1201));
    assert_eq!(f.not_measured_incomplete, Some(1201));
    assert_eq!(f.not_measured.len(), 1000);
    let last = f.not_measured.last().unwrap();
    assert!(last.path.is_empty() && last.reason.contains("not listed"));
}

struct GoneLinks(std::path::PathBuf, std::io::ErrorKind);
impl super::identity::LinkFs for GoneLinks {
    fn link_target(&self, path: &std::path::Path) -> std::io::Result<Option<std::path::PathBuf>> {
        if path == self.0 {
            return Err(self.1.into());
        }
        Ok(None)
    }
}
/// An environment with the root `repos` and one home scan done, so that a
/// matching inventory can be saved.
async fn scanned(
    os: Os,
    fs: FakeFs,
    tweak: impl FnOnce(&mut Deps, &mut Hooks),
) -> (Env, std::path::PathBuf, HomeScan) {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("t.db");
    crate::store::open_db(&db).unwrap();
    let store: Arc<dyn Store> = Arc::new(SqliteStore { db: db.clone() });
    let env = make_with(os, true, fs, store, dir, tweak);
    let first = scan_repos(&env).await.scan.unwrap();
    (env, db, first)
}
async fn scan_repos(env: &Env) -> HomeRead {
    env.ctl
        .clone()
        .start(
            vec![p("repos").display().to_string()],
            Settings::default(),
            true,
        )
        .await
        .unwrap();
    finished(env).await;
    read(env)
}
fn save_inventory(db: &std::path::Path, observation: serde_json::Value) {
    crate::store::disk_observations::save(
        &mut crate::store::open_db(db).unwrap(),
        &serde_json::from_value(observation).unwrap(),
    )
    .unwrap();
}

#[tokio::test]
async fn a_deleted_worktree_asks_for_the_inventory_and_not_for_another_home_scan() {
    use std::io::ErrorKind::{NotADirectory, NotFound};
    // The second kind: a folder above it was replaced by a file.
    for (os, gone) in [Os::Linux, Os::Macos]
        .into_iter()
        .flat_map(|os| [(os, NotFound), (os, NotADirectory)])
    {
        let fs = FakeFs::new().file("repos/a/x", 900).file("keep/b", 10);
        let (env, db, first) = scanned(os, fs, |d, _| {
            d.identity = Arc::new(move |path| {
                if path.starts_with(p("wt")) {
                    return Err(gone.into());
                }
                Ok(path.display().to_string())
            });
            d.links = Arc::new(GoneLinks(p("wt/feature"), gone));
        })
        .await;
        save_inventory(
            &db,
            inventory_with_a_worktree_outside(&first, "obs-1", first.finished_at),
        );
        for run in 1..=2 {
            let again = scan_repos(&env).await;
            let note = again.reconciliation.unwrap();
            assert!(note.unexplained.is_none(), "{os:?} {gone:?} run {run}");
            assert!(
                note.note.contains("no longer exist")
                    && note.note.contains("rescan the disk usage inventory")
                    && !note.note.contains("scan again"),
                "{os:?} {gone:?} run {run}: {}",
                note.note
            );
        }
        // What the note asks for clears it.
        let mut fresh = inventory_with_a_worktree_outside(&first, "obs-2", first.finished_at + 5);
        fresh["locations"].as_array_mut().unwrap().truncate(1);
        save_inventory(&db, fresh);
        let cleared = read(&env).reconciliation.unwrap();
        assert!(
            !cleared.note.contains("no longer exist") && !cleared.note.contains("scan again"),
            "{os:?}: {}",
            cleared.note
        );
    }
}

#[tokio::test]
async fn a_worktree_measured_only_in_part_stays_in_the_walk() {
    let fs = || {
        FakeFs::new()
            .file("repos/a/x", 900)
            .file("wt/feature/src", 5000)
            .file("wt/feature/target/o", 70)
            .file("keep/b", 10)
    };
    for (field, value) in [
        ("complete", serde_json::json!(false)),
        ("allocated", serde_json::Value::Null),
    ] {
        let (env, db, first) = scanned(Os::Linux, fs(), |_, _| {}).await;
        let mut partly = inventory_with_a_worktree_outside(&first, "obs-1", first.finished_at);
        partly["locations"].as_array_mut().unwrap().truncate(2);
        partly["locations"][1][field] = value;
        partly["allocation_complete"] = serde_json::json!(false);
        save_inventory(&db, partly);
        let scan = scan_repos(&env).await.scan.unwrap();
        assert_eq!(scan.findings.measured, "5080", "{field}");
        assert_eq!(
            scan.configuration.pruned,
            [p("repos").display().to_string()],
            "{field}"
        );
    }
}

#[tokio::test]
async fn an_old_inventory_does_not_take_a_worktree_out_of_the_walk() {
    let fs = FakeFs::new()
        .file("repos/a/x", 900)
        .file("wt/feature/src", 900_000)
        .file("keep/b", 10);
    let (env, db, first) = scanned(Os::Linux, fs, |_, _| {}).await;
    save_inventory(
        &db,
        inventory_with_a_worktree_outside(&first, "obs-1", first.finished_at),
    );
    env.clock
        .fetch_add(super::reconcile::RECONCILE_WINDOW, Ordering::SeqCst);
    let at_the_limit = scan_repos(&env).await.scan.unwrap();
    assert_eq!(at_the_limit.findings.measured, "10");
    env.clock.fetch_add(1, Ordering::SeqCst);
    let later = scan_repos(&env).await;
    assert_eq!(later.scan.unwrap().findings.measured, "900010");
    let note = later.reconciliation.unwrap().note;
    assert!(
        note.contains("more than a day apart") && note.contains("the disk usage inventory"),
        "the scan that is too old is the inventory: {note}"
    );
}

/// The same on the real filesystem of the machine the test runs on, where
/// identities come from the system and the inventory's paths are canonical
/// (verbatim on Windows) while home and the root are as a user gives them.
#[tokio::test]
async fn a_real_worktree_outside_the_roots_is_left_to_the_inventory() {
    use super::walk::{Fs, RealFs};
    let Some(os) = Os::from_name(std::env::consts::OS) else {
        return;
    };
    let tree = tempfile::tempdir().unwrap();
    let home = tree.path().to_path_buf();
    let at = |names: &[&str]| {
        names
            .iter()
            .fold(home.clone(), |path, name| path.join(name))
    };
    for folder in [&["repos", "a"][..], &["wt", "feature"], &["keep"]] {
        std::fs::create_dir_all(at(folder)).unwrap();
        std::fs::write(at(folder).join("file"), vec![1u8; 20_000]).unwrap();
    }
    let device = RealFs.lstat(&home).unwrap().volume;
    let size = |names: &[&str]| {
        let stat = RealFs.lstat(&at(names).join("file")).unwrap();
        stat.allocated.unwrap()
    };
    let start = |env: &Env| {
        env.ctl.clone().start(
            vec![at(&["repos"]).display().to_string()],
            Settings::default(),
            true,
        )
    };
    let (walked_home, real_device) = (home.clone(), device.clone());
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("t.db");
    crate::store::open_db(&db).unwrap();
    let store: Arc<dyn Store> = Arc::new(SqliteStore { db: db.clone() });
    let env = make_with(os, true, FakeFs::new(), store, dir, move |d, _| {
        d.home = walked_home;
        d.fs = Arc::new(RealFs);
        d.links = Arc::new(super::identity::RealLinks);
        d.identity = Arc::new(crate::disk_inventory::platform::followed_identity);
        d.canonicalize = Arc::new(|path| std::fs::canonicalize(path));
        d.volumes = Arc::new(move |_| {
            vec![Volume {
                device: real_device.clone(),
                ..volume()
            }]
        });
    });
    start(&env).await.unwrap();
    finished(&env).await;
    let first = read(&env).scan.unwrap();
    let both = size(&["wt", "feature"]) + size(&["keep"]);
    assert_eq!(first.findings.measured, both.to_string());

    let mut saved = inventory_with_a_worktree_outside(&first, "obs-1", first.finished_at);
    let locations = saved["locations"].as_array_mut().unwrap();
    locations.truncate(2);
    for (location, names) in locations
        .iter_mut()
        .zip([["repos", "a"], ["wt", "feature"]])
    {
        let canonical = std::fs::canonicalize(at(&names)).unwrap();
        location["path"] = serde_json::json!(canonical.display().to_string());
    }
    save_inventory(&db, saved);
    start(&env).await.unwrap();
    finished(&env).await;
    let again = read(&env);
    let scan = again.scan.unwrap();
    assert_eq!(scan.findings.measured, size(&["keep"]).to_string());
    let sizes: Vec<_> = again
        .managed_inventory
        .iter()
        .map(|row| row.allocated.as_deref())
        .collect();
    assert_eq!(sizes, [Some("900"), Some("5000")]);
}
