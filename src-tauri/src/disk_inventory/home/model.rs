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
    pub not_measured: Vec<NotMeasured>,
    pub links_skipped: u64,
    pub thresholds: Thresholds,
}

/// User decision (2026-12-20): the macOS protected-folder opt-in ships on.
/// The gate stays an injected value so tests can close it.
pub const PROTECTED_OPT_IN_VERIFIED: bool = true;
/// Bump whenever the consent sentence changes; older consent is void.
pub const PROTECTED_CONSENT_VERSION: u32 = 1;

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
