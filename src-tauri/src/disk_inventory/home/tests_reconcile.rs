use super::{model::*, reconcile::*, rules::Os, tests_store::sample_scan};
use crate::disk_inventory::model::Observation;

const GIB: u64 = 1 << 30;

fn obs(used: Option<u64>, measured: u64, finished_at: i64, config: &str) -> Observation {
    let mut o: Observation = serde_json::from_value(serde_json::json!({
        "id":"obs-1","volume":{"id":"vol","identity_stable":true,"mount":"/","label":"Disk","scope":"volume","capacity":null,"used":null,"available":null,"method":"fixture","limitation":null},
        "method":"m","configuration":config,"started_at":1,"finished_at":finished_at,"status":"complete","visited":1,
        "locations":[],"categories":[],"coverage":[],"measured":measured.to_string(),"remainder":null,"accounting_note":null,
        "approximate":false,"comparison":{"baseline_at":null,"reason":null,"changes":[]},"history_error":null
    })).unwrap();
    o.allocation_complete = true;
    o.volume.used = used.map(|u| u.to_string());
    o
}
fn scan(used: u64, start: u64, measured: u64) -> HomeScan {
    let mut s = sample_scan("s");
    s.volume.used = Some(used.to_string());
    s.used_at_start = Some(start.to_string());
    s.finished_at = 10_000;
    s.findings.measured = measured.to_string();
    s
}
fn unexplained(r: &Reconciliation) -> Option<i128> {
    r.unexplained.as_deref().map(|s| s.parse().unwrap())
}

#[test]
fn a_matching_pair_gives_a_signed_unexplained_figure_with_drift_and_both_times() {
    let s = scan(100 * GIB, 100 * GIB, 30 * GIB);
    let r = reconcile(
        &s,
        &[obs(
            Some(100 * GIB - 512 * (1 << 20)),
            20 * GIB,
            10_000 - 3600,
            "cfg",
        )],
    );
    assert_eq!(
        unexplained(&r),
        Some(i128::from(100 * GIB) - i128::from(50 * GIB))
    );
    assert_eq!(
        r.drift.as_deref(),
        Some((512u64 << 20).to_string().as_str())
    );
    assert_eq!(
        (r.used_at, r.inventory_finished_at),
        (Some(10_000), Some(10_000 - 3600))
    );
    assert_eq!(r.inventory_observation_id.as_deref(), Some("obs-1"));
}

#[test]
fn row_1_overlap_never_combines() {
    let mut s = scan(100 * GIB, 100 * GIB, 1);
    s.configuration.overlap = true;
    let r = reconcile(&s, &[obs(Some(100 * GIB), 1, 10_000, "cfg")]);
    assert!(r.unexplained.is_none());
    assert!(r.note.contains("overlap"));
}

#[test]
fn row_2_needs_an_inventory_with_an_equal_configuration() {
    let s = scan(100 * GIB, 100 * GIB, 1);
    let r = reconcile(&s, &[obs(Some(100 * GIB), 1, 10_000, "other")]);
    assert!(r.unexplained.is_none());
    assert!(r.note.contains("different folders"));
    assert!(reconcile(&s, &[]).unexplained.is_none());
}

#[test]
fn the_newest_matching_observation_is_used() {
    let s = scan(100 * GIB, 100 * GIB, 10);
    let mut old = obs(Some(100 * GIB), 1, 9_000, "cfg");
    old.id = "old".into();
    let new = obs(Some(100 * GIB), 2, 9_900, "cfg");
    assert_eq!(
        reconcile(&s, &[old, new])
            .inventory_observation_id
            .as_deref(),
        Some("obs-1")
    );
}

#[test]
fn row_3_an_incomplete_inventory_does_not_combine() {
    let mut o = obs(Some(100 * GIB), 1, 10_000, "cfg");
    o.allocation_complete = false;
    let r = reconcile(&scan(100 * GIB, 100 * GIB, 1), &[o]);
    assert!(r.unexplained.is_none());
    assert!(r.note.contains("not complete"));
}

#[test]
fn row_4_an_incomplete_home_scan_does_not_combine() {
    let mut s = scan(100 * GIB, 100 * GIB, 1);
    s.findings.measured_complete = false;
    let r = reconcile(&s, &[obs(Some(100 * GIB), 1, 10_000, "cfg")]);
    assert!(r.unexplained.is_none());
    assert!(r.note.contains("did not finish"));
}

#[test]
fn row_5_a_missing_used_figure_does_not_combine() {
    let o = obs(Some(100 * GIB), 1, 10_000, "cfg");
    let mut a = scan(100 * GIB, 100 * GIB, 1);
    a.volume.used = None;
    let mut b = scan(100 * GIB, 100 * GIB, 1);
    b.used_at_start = None;
    for s in [a, b] {
        assert!(reconcile(&s, std::slice::from_ref(&o))
            .unexplained
            .is_none());
    }
    let r = reconcile(
        &scan(100 * GIB, 100 * GIB, 1),
        &[obs(None, 1, 10_000, "cfg")],
    );
    assert!(r.unexplained.is_none());
    assert!(r.note.contains("not reported"));
}

#[test]
fn row_6_more_than_a_day_apart_does_not_combine_even_with_no_drift() {
    let s = scan(100 * GIB, 100 * GIB, 1);
    let r = reconcile(&s, &[obs(Some(100 * GIB), 1, 10_000 - 25 * 3600, "cfg")]);
    assert!(r.unexplained.is_none());
    assert!(r.note.contains("more than a day"));
}

#[test]
fn drift_5gib_within_an_hour_suppresses() {
    let s = scan(105 * GIB, 105 * GIB, 1);
    let r = reconcile(&s, &[obs(Some(100 * GIB), 1, 10_000 - 3600, "cfg")]);
    assert!(r.unexplained.is_none());
    assert!(r.note.contains("changed by"));
}

#[test]
fn the_drift_limit_is_one_gib_or_one_percent() {
    assert_eq!(drift_limit(100 * GIB), GIB);
    assert_eq!(drift_limit(1024 * GIB), 1024 * GIB / 100);
    let big = 1024 * GIB;
    let s = |d: u64| scan(big + d, big + d, 1);
    assert!(reconcile(&s(8 * GIB), &[obs(Some(big), 1, 10_000, "cfg")])
        .unexplained
        .is_some());
    assert!(reconcile(&s(11 * GIB), &[obs(Some(big), 1, 10_000, "cfg")])
        .unexplained
        .is_none());
}

#[test]
fn row_8_change_during_the_home_scan_suppresses() {
    let s = scan(102 * GIB, 100 * GIB - 1, 1);
    let r = reconcile(&s, &[obs(Some(102 * GIB), 1, 10_000, "cfg")]);
    assert!(r.unexplained.is_none());
    assert!(r.note.contains("while the home scan ran"));
}

#[test]
fn a_negative_figure_is_shown_with_the_over_reported_note_never_clamped() {
    let s = scan(10 * GIB, 10 * GIB, 8 * GIB);
    let r = reconcile(&s, &[obs(Some(10 * GIB), 5 * GIB, 10_000, "cfg")]);
    assert_eq!(unexplained(&r), Some(-(3 * i128::from(GIB))));
    assert!(r.note.contains("exceeds reported usage"));
}

#[test]
fn exclusions_are_flagged_and_the_standing_limits_are_stated() {
    let mut s = scan(100 * GIB, 100 * GIB, 1);
    s.findings.not_measured.push(NotMeasured {
        path: "/h/Desktop".into(),
        kind: "protected".into(),
        reason: "x".into(),
        affects_completeness: false,
    });
    let r = reconcile(&s, &[obs(Some(100 * GIB), 1, 10_000, "cfg")]);
    assert!(r.includes_unmeasured);
    assert!(r.note.contains("not measured"));
    assert!(
        r.note.contains("moved"),
        "a moved folder is a stated limit: {}",
        r.note
    );
    assert!(
        r.note.contains("outside"),
        "space freed outside both scans is a stated limit: {}",
        r.note
    );
}

fn pruned(roots: &[&str]) -> HomeConfiguration {
    HomeConfiguration {
        pruned: roots.iter().map(|r| r.to_string()).collect(),
        ..sample_scan("s").configuration
    }
}
fn location(
    id: &str,
    path: &str,
    bytes: &str,
    complete: bool,
) -> crate::disk_inventory::model::Location {
    crate::disk_inventory::model::Location {
        id: id.into(),
        identity_stable: true,
        path: path.into(),
        aliases: vec![],
        owners: vec![],
        category: "Cargo output".into(),
        evidence: vec![],
        logical: None,
        allocated: Some(bytes.into()),
        known_allocated: None,
        reclaimable: None,
        complete,
        active: false,
        review_only: true,
    }
}

#[test]
fn inventory_managed_rows_sum_locations_under_a_pruned_root() {
    let mut o = obs(Some(100 * GIB), 1, 10_000, "cfg");
    o.locations = vec![
        location("a", "/h/repos/a/target", "100", true),
        location("b", "/h/repos/b/target", "50", true),
        location("c", "/h/elsewhere", "9", true),
    ];
    let rows = inventory_managed(Os::Linux, &pruned(&["/h/repos"]), Some(&o));
    assert_eq!(rows.len(), 1);
    assert_eq!(
        (
            rows[0].source.as_str(),
            rows[0].allocated.as_deref(),
            rows[0].complete
        ),
        ("inventory", Some("150"), true)
    );
    o.locations[1].complete = false;
    assert!(!inventory_managed(Os::Linux, &pruned(&["/h/repos"]), Some(&o))[0].complete);
    assert_eq!(
        inventory_managed(Os::Linux, &pruned(&["/h/repos"]), None)[0].allocated,
        None
    );
}

#[test]
fn a_plain_pruned_root_holds_the_verbatim_locations_the_inventory_saved_on_windows() {
    let mut o = obs(Some(100 * GIB), 1, 10_000, "cfg");
    o.locations = vec![
        location("a", r"\\?\C:\Users\Sam\repos\a\target", "100", true),
        location("b", r"\\?\C:\Users\Sam\repos2\target", "50", true),
        location("c", r"\\?\D:\Users\Sam\repos\target", "9", true),
    ];
    for root in [r"C:\Users\Sam\repos", r"\\?\C:\Users\Sam\repos"] {
        let rows = inventory_managed(Os::Windows, &pruned(&[root]), Some(&o));
        assert_eq!(rows[0].allocated.as_deref(), Some("100"), "{root}");
        assert!(rows[0].complete && rows[0].reason.is_none(), "{root}");
        assert_eq!(rows[0].label, root, "shown as the user gave it");
    }
}

#[test]
fn nested_pruned_roots_count_each_location_once() {
    let mut o = obs(Some(100 * GIB), 1, 10_000, "cfg");
    o.locations = vec![
        location("a", "/h/code/a/target", "100", true),
        location("b", "/h/code/b", "7", true),
        location("c", "/h/code-old/x", "900", true),
    ];
    for roots in [["/h/code", "/h/code/a"], ["/h/code/a", "/h/code"]] {
        let rows = inventory_managed(Os::Linux, &pruned(&roots), Some(&o));
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert_eq!(rows[0].label, "/h/code");
        assert_eq!(rows[0].allocated.as_deref(), Some("107"));
    }
}

#[test]
fn a_linked_root_is_matched_by_its_canonical_path_and_shown_as_given() {
    let mut o = obs(Some(100 * GIB), 1, 10_000, "cfg");
    o.locations = vec![location("a", "/data/code/a", "100", true)];
    let mut c = pruned(&["/h/code"]);
    c.pruned_canonical = vec!["/data/code".into()];
    let rows = inventory_managed(Os::Linux, &c, Some(&o));
    assert_eq!(
        (rows[0].label.as_str(), rows[0].allocated.as_deref()),
        ("/h/code", Some("100"))
    );
    assert!(rows[0].reason.is_none());
}

#[test]
fn a_folder_both_scans_measured_never_combines() {
    let combined = |path: &str, bytes: &str, change: &dyn Fn(&mut HomeScan)| {
        let mut s = scan(100 * GIB, 100 * GIB, 30 * GIB);
        s.configuration.pruned = vec!["/h/code".into()];
        change(&mut s);
        let mut o = obs(Some(100 * GIB), 20 * GIB, 10_000, "cfg");
        o.locations = vec![
            location("in", "/h/code/repo", "10", true),
            location("x", path, bytes, true),
        ];
        let r = reconcile(&s, &[o]);
        if r.unexplained.is_none() {
            assert!(r.note.contains("scan again"), "{}", r.note);
        }
        r.unexplained.is_some()
    };
    let same = |_: &mut HomeScan| {};
    assert!(!combined("/h/wt/feature", "10", &same), "a linked worktree");
    assert!(
        combined("/h/wt/empty", "0", &same),
        "nothing to count twice"
    );
    assert!(
        combined("/elsewhere/wt", "10", &same),
        "home never walked it"
    );
    assert!(combined("/h/code/b", "10", &same), "pruned");
    assert!(combined("/h/wt/feature", "10", &|s| s
        .configuration
        .pruned
        .push("/h/wt/feature".into())));
    let protected = |s: &mut HomeScan| {
        s.findings.not_measured.push(NotMeasured {
            path: "/h/Documents".into(),
            kind: "protected".into(),
            reason: "r".into(),
            affects_completeness: false,
        });
    };
    assert!(
        combined("/h/Documents/wt", "10", &protected),
        "home did not open it, so it counted nothing there"
    );
    let linked_home = |s: &mut HomeScan| s.configuration.home_canonical = "/vol/h".into();
    assert!(!combined("/vol/h/wt", "10", &linked_home));
}

#[test]
fn a_folder_counted_under_another_name_is_still_counted_twice() {
    for (kind, combined) in [("same-folder", false), ("out-of-scope", true)] {
        let mut s = scan(100 * GIB, 100 * GIB, 30 * GIB);
        s.findings.not_measured.push(NotMeasured {
            path: "/h/mnt".into(),
            kind: kind.into(),
            reason: "r".into(),
            affects_completeness: false,
        });
        let mut o = obs(Some(100 * GIB), 20 * GIB, 10_000, "cfg");
        o.locations = vec![location("a", "/h/mnt/wt", "10", true)];
        assert_eq!(
            reconcile(&s, &[o]).unexplained.is_some(),
            combined,
            "{kind}"
        );
    }
}

#[test]
fn a_missing_folder_is_only_missing_from_the_inventory_the_scan_checked() {
    let mut s = scan(100 * GIB, 100 * GIB, 30 * GIB);
    s.configuration.inventory_missing = vec!["/h/wt".into()];
    s.configuration.inventory_checked = Some("obs-1".into());
    let mut o = obs(Some(100 * GIB), 20 * GIB, 10_000, "cfg");
    o.locations = vec![location("a", "/h/wt/target", "10", true)];
    assert!(reconcile(&s, &[o.clone()]).note.contains("no longer exist"));
    o.locations.push(location("b", "/h/other", "10", true));
    assert!(reconcile(&s, &[o.clone()]).note.contains("no longer exist"));
    o.id = "obs-2".into();
    assert!(
        reconcile(&s, &[o]).note.contains("scan again"),
        "a newer inventory found it, so another home scan leaves it out"
    );
}

#[test]
fn scans_too_far_apart_name_the_older_one() {
    let s = scan(100 * GIB, 100 * GIB, 1);
    let at = |finished| reconcile(&s, &[obs(Some(100 * GIB), 1, finished, "cfg")]).note;
    assert!(at(10_000 - RECONCILE_WINDOW - 1).contains("rescan the disk usage inventory"));
    assert!(at(10_000 + RECONCILE_WINDOW + 1).contains("scan the home folder again"));
}

#[test]
fn with_no_inventory_it_does_not_speak_of_one_that_was_taken() {
    let s = scan(100 * GIB, 100 * GIB, 1);
    let none = reconcile(&s, &[]);
    assert!(none.unexplained.is_none());
    assert!(
        none.note.contains("no disk usage inventory") && none.note.contains("measure disk usage"),
        "{}",
        none.note
    );
    let other = reconcile(&s, &[obs(Some(100 * GIB), 1, 10_000, "other folders")]);
    assert!(other.note.contains("different folders"), "{}", other.note);
}
