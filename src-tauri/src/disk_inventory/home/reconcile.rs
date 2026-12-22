//! Read-time reconciliation of a home scan with an inventory observation. It
//! shows a combined "unexplained" figure only when it cannot be confidently
//! wrong: every doubt suppresses it.
use super::model::{HomeConfiguration, HomeScan, ManagedRow, Reconciliation};
use super::rules::{component_key, Os, Roots};
use super::walk::Kind;
use crate::disk_inventory::model::{Location, Observation};
use std::{collections::BTreeMap, path::Path};

/// Two scans further apart than this are never combined (an outer bound).
pub const RECONCILE_WINDOW: i64 = 24 * 3600;
const MIN_DRIFT: u64 = 1 << 30;

/// How far `used` may move between or during the scans before the figure is
/// suppressed: 1 GiB or 1 %, whichever is more. A judgment, named so it can
/// change in one place.
pub const fn drift_limit(used: u64) -> u64 {
    let percent = used / 100;
    if percent > MIN_DRIFT {
        percent
    } else {
        MIN_DRIFT
    }
}

fn parse(value: Option<&str>) -> Option<u64> {
    value.and_then(|s| s.parse().ok())
}
const NEGATIVE: &str = "Measured allocation exceeds reported usage. Sharing or measurement timing prevents exact reconciliation.";
/// Standing limits of a walk that takes no snapshot.
const LIMITS: &str = "A folder moved between the scans, or space freed outside both scans, can offset a change and hide it from this figure.";

fn suppressed(mut base: Reconciliation, note: impl Into<String>) -> Reconciliation {
    base.unexplained = None;
    base.note = note.into();
    base
}

pub fn reconcile(scan: &HomeScan, history: &[Observation]) -> Reconciliation {
    let mut out = Reconciliation {
        volume_used: scan.volume.used.clone(),
        used_at: Some(scan.finished_at),
        includes_unmeasured: scan
            .findings
            .not_measured
            .iter()
            .any(|n| !n.affects_completeness),
        ..Reconciliation::default()
    };
    if scan.configuration.overlap {
        return suppressed(
            out,
            "The inventory and the home scan overlap; totals are not combined.",
        );
    }
    if history.is_empty() {
        return suppressed(out, "There is no disk usage inventory to combine with yet; measure disk usage to combine totals.");
    }
    let Some(obs) = history
        .iter()
        .filter(|o| {
            o.volume.id == scan.volume.id
                && o.configuration == scan.configuration.inventory_configuration
        })
        .max_by_key(|o| o.finished_at)
    else {
        return suppressed(out, "The disk usage inventory was taken with different folders; rescan it to combine totals.");
    };
    out.inventory_observation_id = Some(obs.id.clone());
    out.inventory_finished_at = Some(obs.finished_at);
    out.inventory_measured = obs.measured.clone();
    let inventory_measured = parse(obs.measured.as_deref());
    if !obs.allocation_complete || inventory_measured.is_none() {
        return suppressed(out, "Disk usage below is not complete yet.");
    }
    if !scan.findings.measured_complete {
        return suppressed(
            out,
            "The home scan did not finish, so totals are not combined.",
        );
    }
    let (Some(used), Some(start), Some(inventory_used)) = (
        parse(scan.volume.used.as_deref()),
        parse(scan.used_at_start.as_deref()),
        parse(obs.volume.used.as_deref()),
    ) else {
        return suppressed(
            out,
            "Disk usage was not reported for one of the scans, so totals are not combined.",
        );
    };
    if (scan.finished_at - obs.finished_at).abs() > RECONCILE_WINDOW {
        let older = if obs.finished_at < scan.finished_at {
            "rescan the disk usage inventory"
        } else {
            "scan the home folder again"
        };
        return suppressed(
            out,
            format!("The two scans are more than a day apart; {older} to combine totals."),
        );
    }
    match shared_folders(scan, obs) {
        Shared::None => {}
        Shared::Gone => return suppressed(
            out,
            "The inventory includes folders that no longer exist; rescan the disk usage inventory to combine totals.",
        ),
        Shared::Counted => return suppressed(
            out,
            "The disk usage inventory also measures folders that this scan counted; scan again to combine totals.",
        ),
    }
    let drift = i128::from(used) - i128::from(inventory_used);
    out.drift = Some(drift.to_string());
    let limit = i128::from(drift_limit(used));
    if drift.abs() > limit {
        return suppressed(out, format!("Disk usage changed by {drift} bytes between the two scans; rescan the disk usage inventory to combine totals."));
    }
    let during = i128::from(used) - i128::from(start);
    if during.abs() > limit {
        return suppressed(out, format!("Disk usage changed by {during} bytes while the home scan ran; scan again to combine totals."));
    }
    let measured = parse(Some(&scan.findings.measured)).unwrap_or(0);
    let value =
        i128::from(used) - i128::from(inventory_measured.unwrap_or(0)) - i128::from(measured);
    let mut note = if value < 0 {
        NEGATIVE.to_string()
    } else {
        "The remainder is an accounting difference, not space known to be disposable.".to_string()
    };
    note.push_str(&format!(
        " Disk usage changed by {drift} bytes between the two scans. {LIMITS}"
    ));
    if out.includes_unmeasured {
        note.push_str(" Includes folders that were not measured (listed below).");
    }
    out.unexplained = Some(value.to_string());
    out.note = note;
    out
}

/// The pruned folders, in the canonical form when the scan saved it.
fn pruned_roots(os: Os, configuration: &HomeConfiguration) -> Roots {
    Roots::new(configuration.pruned.iter().enumerate().map(|(i, shown)| {
        let path = configuration.pruned_canonical.get(i).unwrap_or(shown);
        component_key(os, Path::new(path))
    }))
}

/// Why the inventory's folders outside the pruned ones keep the totals apart.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Shared {
    None,
    /// Deleted since the inventory ran: only a new inventory drops them.
    Gone,
    /// Counted by both: another home scan leaves them to the inventory.
    Counted,
}

/// Looks for folders the inventory measured that the home walk did not leave to
/// it: linked worktrees and Cargo targets outside the configured folders. Their
/// bytes are in both totals, or in the inventory's alone though they are gone.
fn shared_folders(scan: &HomeScan, observation: &Observation) -> Shared {
    let Some(os) = Os::from_name(&scan.platform) else {
        return Shared::Counted;
    };
    let key = |path: &str| component_key(os, Path::new(path));
    let configuration = &scan.configuration;
    let home = key(if configuration.home_canonical.is_empty() {
        &scan.home
    } else {
        &configuration.home_canonical
    });
    let pruned = pruned_roots(os, configuration);
    // What the walk was not allowed to open, it did not count. A folder skipped
    // as one it already measured is not here: it was counted by its other name.
    let skipped = Roots::new(
        scan.findings
            .not_measured
            .iter()
            .filter(|n| {
                [Kind::Protected, Kind::OutOfScope]
                    .iter()
                    .any(|k| n.kind == k.as_str())
            })
            .map(|n| &n.path)
            .chain(&configuration.unresolved_protected)
            .map(|path| key(path)),
    );
    let checked = configuration.inventory_checked.as_deref() == Some(observation.id.as_str());
    let gone = Roots::new(
        configuration
            .inventory_missing
            .iter()
            .filter(|_| checked)
            .map(|path| key(path)),
    );
    let mut shared = Shared::None;
    for location in &observation.locations {
        let at = key(&location.path);
        if location.allocated.as_deref() == Some("0")
            || !at.starts_with(&home)
            || pruned.holding(&at).is_some()
            || skipped.holding(&at).is_some()
        {
            continue;
        }
        // A new inventory comes first: it can also drop the other folders.
        if gone.holding(&at).is_some() {
            return Shared::Gone;
        }
        shared = Shared::Counted;
    }
    shared
}

/// The areas the home walk pruned because the inventory measures them, sized
/// from the inventory's locations inside each. The inventory saves canonical
/// paths, so both sides are compared by the key of that form. A pruned folder
/// inside another one has no row: its bytes are in the outer one's.
pub fn inventory_managed(
    os: Os,
    configuration: &HomeConfiguration,
    observation: Option<&Observation>,
) -> Vec<ManagedRow> {
    let roots = pruned_roots(os, configuration);
    let mut inside: BTreeMap<usize, Vec<&Location>> =
        roots.positions().map(|at| (at, vec![])).collect();
    for location in observation.iter().flat_map(|o| &o.locations) {
        let holder = roots.holding(&component_key(os, Path::new(&location.path)));
        if let Some(under) = holder.and_then(|at| inside.get_mut(&at)) {
            under.push(location);
        }
    }
    inside
        .into_iter()
        .map(|(at, under)| {
            let root = &configuration.pruned[at];
            let sizes: Vec<Option<u64>> = under
                .iter()
                .map(|l| parse(l.allocated.as_deref()))
                .collect();
            let complete = !under.is_empty()
                && under.iter().all(|l| l.complete)
                && sizes.iter().all(Option::is_some);
            ManagedRow {
                kind: "inventory".into(),
                label: root.clone(),
                paths: vec![root.clone()],
                source: "inventory".into(),
                allocated: complete.then(|| sizes.iter().flatten().sum::<u64>().to_string()),
                complete,
                view: Some("worktrees".into()),
                reason: (!complete).then(|| "Not measured by the disk usage inventory yet.".into()),
            }
        })
        .collect()
}
