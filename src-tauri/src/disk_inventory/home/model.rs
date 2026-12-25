//! Wire types for the home scan. Byte counts are decimal strings elsewhere in
//! this module; the types here carry only guidance text.
use serde::{Deserialize, Serialize};

/// Copyable text. It may only remove data its owning tool recreates on demand,
/// so `recreated_by` is required: anything nothing recreates is prose in
/// [`Guidance::text`], never a command.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Command {
    pub text: String,
    pub removes: String,
    pub recreated_by: String,
    pub source: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct Guidance {
    pub text: String,
    pub commands: Vec<Command>,
    pub link_view: Option<String>,
}

pub const HOME_METHOD: &str = "home-allocated-v3";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PathRow {
    pub path: String,
    /// `None` is "reached, nothing counted, stopped": rendered "Not measured".
    pub allocated: Option<String>,
    pub state: String,
    pub items: u64,
    pub modified: Option<i64>,
    pub shares_hard_links: bool,
    /// The bytes of this folder that no other row holds: a folder inside it is
    /// a row of its own. False for a whole folder or a file.
    #[serde(default)]
    pub rest_of_folder: bool,
}

impl PathRow {
    /// A row that counted nothing and did not reach everything under it is
    /// undecided, never `"0"`.
    pub fn allocated_after(counted: u64, reached_all: bool) -> Option<String> {
        (counted > 0 || reached_all).then(|| counted.to_string())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Ranked {
    pub rows: Vec<PathRow>,
    pub over_threshold: u64,
    pub over_threshold_exact: bool,
    pub rest: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct HomeCategory {
    pub id: String,
    pub name: String,
    pub safety: String,
    pub allocated: Option<String>,
    pub state: String,
    pub paths: Vec<PathRow>,
    pub paths_total: u64,
    pub facts: Vec<String>,
    pub guidance: Guidance,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ManagedRow {
    pub kind: String,
    pub label: String,
    pub paths: Vec<String>,
    /// "home" (walked here, inside `measured`) or "inventory" (read at reconcile).
    pub source: String,
    pub allocated: Option<String>,
    pub complete: bool,
    pub view: Option<String>,
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct NotMeasured {
    pub path: String,
    pub kind: String,
    pub reason: String,
    pub affects_completeness: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Thresholds {
    pub large_file: String,
    pub other_folder: String,
    pub large_files_top: u32,
    pub other_folders_top: u32,
}

/// What a walk found. Embedded flat in [`HomeScan`].
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Findings {
    pub visited: u64,
    /// Listed entries gone before they were read: 0 bytes, never incompleteness.
    pub vanished: u64,
    pub measured: String,
    pub measured_complete: bool,
    pub categories: Vec<HomeCategory>,
    pub other_folders: Ranked,
    pub large_files: Ranked,
    pub below_threshold: String,
    pub managed: Vec<ManagedRow>,
    /// Capped; the two counts below are not.
    pub not_measured: Vec<NotMeasured>,
    /// How many there were, and how many of them affect completeness. `None`
    /// in a result saved before they were counted.
    #[serde(default)]
    pub not_measured_total: Option<u64>,
    #[serde(default)]
    pub not_measured_incomplete: Option<u64>,
    pub links_skipped: u64,
    pub thresholds: Thresholds,
}

/// User decision (2026-12-20): the macOS protected-folder opt-in ships on.
/// The gate stays an injected value so tests can close it.
pub const PROTECTED_OPT_IN_VERIFIED: bool = true;
/// Bump whenever the consent sentence changes; older consent is void.
pub const PROTECTED_CONSENT_VERSION: u32 = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Gate {
    pub protected_opt_in_verified: bool,
}
impl Gate {
    pub fn production() -> Self {
        Gate {
            protected_opt_in_verified: PROTECTED_OPT_IN_VERIFIED,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct HomeSettings {
    /// 0 means no consent. Effective only when equal to `PROTECTED_CONSENT_VERSION`.
    pub protected_consent: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProtectedFolder {
    pub path: String,
    pub always_excluded: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct HomeCapabilities {
    pub platform: String,
    pub supported: bool,
    pub unsupported_reason: Option<String>,
    /// macOS only; always listed (they read "Not measured" until opted in).
    pub protected_folders: Vec<ProtectedFolder>,
    pub opt_in_available: bool,
    /// The version the UI must send as `protected_consent`.
    pub consent_version: u32,
    pub settings: HomeSettings,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct HomeStatus {
    pub run_id: Option<String>,
    pub running: bool,
    pub phase: Option<String>,
    pub visited: u64,
    pub current_path: Option<String>,
    pub found: Option<String>,
    /// A continuation is held. Configuration equality is checked at `start`.
    pub resumable: bool,
    pub error: Option<String>,
    pub error_kind: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct HomeConfiguration {
    pub inventory_configuration: String,
    pub pruned: Vec<String>,
    pub unresolved_protected: Vec<String>,
    /// The effective opt-in this run used.
    pub protected_opted_in: bool,
    /// The home folder is, or sits inside, a root the inventory measures.
    #[serde(default)]
    pub overlap: bool,
    /// The home folder and each entry of `pruned`, in the canonical form the
    /// inventory saves. Empty in a result saved before they were kept.
    #[serde(default)]
    pub home_canonical: String,
    #[serde(default)]
    pub pruned_canonical: Vec<String>,
    /// The inventory observation this scan was set up against, and the folders
    /// it measured that no longer existed then.
    #[serde(default)]
    pub inventory_checked: Option<String>,
    #[serde(default)]
    pub inventory_missing: Vec<String>,
}

/// Persisted as is; it holds no read-time field.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct HomeScan {
    pub schema_version: u32,
    pub id: String,
    pub platform: String,
    pub home: String,
    /// `volume.used` is read at the end of the walk.
    pub volume: super::super::model::Volume,
    pub used_at_start: Option<String>,
    pub method: String,
    pub configuration: HomeConfiguration,
    pub started_at: i64,
    pub finished_at: i64,
    /// "complete" | "partial" | "canceled" | "paused" | "interrupted"
    pub status: String,
    /// "canceled" | "time-budget" | "memory-limit" | "interrupted"
    pub stop_reason: Option<String>,
    #[serde(flatten)]
    pub findings: Findings,
    pub save_error: Option<String>,
}
pub const HOME_SCAN_SCHEMA: u32 = 1;

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct Reconciliation {
    pub volume_used: Option<String>,
    pub used_at: Option<i64>,
    pub inventory_observation_id: Option<String>,
    pub inventory_finished_at: Option<i64>,
    pub inventory_measured: Option<String>,
    /// Signed `scan.volume.used - obs.volume.used`, shown beside the figure.
    pub drift: Option<String>,
    /// Signed, never clamped.
    pub unexplained: Option<String>,
    pub includes_unmeasured: bool,
    pub note: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct HomeRead {
    pub scan: Option<HomeScan>,
    /// Read time only; never part of the persisted `HomeScan`.
    pub reconciliation: Option<Reconciliation>,
    /// The newest stale in-progress slot.
    pub interrupted: Option<HomeScan>,
    /// A fresh slot owned by another process.
    pub running_elsewhere: bool,
    /// Inventory-measured areas the home walk pruned, read at reconcile time.
    #[serde(default)]
    pub managed_inventory: Vec<ManagedRow>,
    /// Newer-schema or undecodable slots (#1963).
    pub unreadable: u64,
    pub volume_changed: bool,
    /// When the last COMPLETE scan finished, while `scan` is a cancelled or
    /// partial run shown beside it.
    #[serde(default)]
    pub last_complete_at: Option<i64>,
}
