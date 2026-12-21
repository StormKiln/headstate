/** Decimal byte strings preserve native integer precision across IPC. */
export interface DiskVolume {
    id: string;
    identity_stable: boolean;
    mount: string;
    label: string;
    scope: string;
    capacity: string | null;
    used: string | null;
    available: string | null;
    method: string;
    limitation: string | null;
}
export interface DiskLocation {
    id: string;
    identity_stable: boolean;
    path: string;
    aliases: string[];
    owners: string[];
    category: string;
    evidence: string[];
    logical: string | null;
    allocated: string | null;
    known_allocated?: string | null;
    allocation_complete?: boolean;
    reclaimable: string | null;
    complete: boolean;
    active: boolean;
    review_only: boolean;
}
export interface DiskObservation {
    id: string;
    volume: DiskVolume;
    method: string;
    configuration: string;
    started_at: number;
    finished_at: number;
    status: string;
    visited: number;
    locations: DiskLocation[];
    categories: {
        name: string;
        allocated: string | null;
    known_allocated?: string | null;
    allocation_complete?: boolean;
        logical: string | null;
        locations: string[];
    }[];
    coverage: {
        path: string;
        affects_completeness?: boolean;
        reason: string;
    }[];
    measured: string | null;
    known_allocated?: string | null;
    allocation_complete?: boolean;
    remainder: string | null;
    accounting_note: string | null;
    approximate: boolean;
    comparison: {
        baseline_at: number | null;
        reason: string | null;
        changes: {
            location_id: string;
            path: string;
            bytes: string | null;
            kind?: string;
            reason?: string | null;
        }[];
    };
    history_error: string | null;
}
export interface DiskStatus {
    run_id: string | null;
    running: boolean;
    resumable?: boolean;
    phase?: string | null;
    remaining?: number;
    visited: number;
    current_path: string | null;
    observations: DiskObservation[];
    error: string | null;
}
export interface DiskSettings {
    external_roots: string[];
    additional_locations: boolean;
}
/** Saved history, with how many saved rows could not be read (#1963). */
export interface DiskHistory {
    observations: DiskObservation[];
    unreadable: number;
}

/** The home scan. Byte counts are decimal strings; `null` is "not measured", never 0. */
export interface HomeGuidanceCommand {
    text: string;
    removes: string;
    recreated_by: string;
    source: string;
}
export interface HomeGuidance {
    text: string;
    commands: HomeGuidanceCommand[];
    link_view: string | null;
}
export interface HomePathRow {
    path: string;
    allocated: string | null;
    state: "complete" | "measuring" | "partial";
    items: number;
    modified: number | null;
    shares_hard_links: boolean;
    /** Only the bytes no other row holds: a folder inside this one is a row of its own. */
    rest_of_folder: boolean;
}
export interface HomeCategory {
    id: string;
    name: string;
    safety: "rebuildable" | "review-first" | "not-reclaimable";
    allocated: string | null;
    state: "complete" | "measuring" | "partial";
    paths: HomePathRow[];
    paths_total: number;
    facts: string[];
    guidance: HomeGuidance;
}
export interface HomeRanked {
    rows: HomePathRow[];
    over_threshold: number;
    over_threshold_exact: boolean;
    rest: string;
}
export interface HomeManagedRow {
    kind: string;
    label: string;
    paths: string[];
    source: "home" | "inventory";
    allocated: string | null;
    complete: boolean;
    view: string | null;
    reason: string | null;
}
export interface HomeNotMeasured {
    path: string;
    kind: string;
    reason: string;
    affects_completeness: boolean;
}
export interface HomeScan {
    schema_version: number;
    id: string;
    platform: string;
    home: string;
    volume: DiskVolume;
    used_at_start: string | null;
    method: string;
    configuration: {
        inventory_configuration: string;
        pruned: string[];
        unresolved_protected: string[];
        protected_opted_in: boolean;
        overlap: boolean;
        home_canonical: string;
        pruned_canonical: string[];
        inventory_checked: string | null;
        inventory_missing: string[];
    };
    started_at: number;
    finished_at: number;
    status: "complete" | "partial" | "canceled" | "paused" | "interrupted";
    stop_reason: string | null;
    visited: number;
    vanished: number;
    measured: string;
    measured_complete: boolean;
    categories: HomeCategory[];
    other_folders: HomeRanked;
    large_files: HomeRanked;
    below_threshold: string;
    managed: HomeManagedRow[];
    /** Capped at 1,000; the two counts are not. `null` in a result saved before they were kept. */
    not_measured: HomeNotMeasured[];
    not_measured_total: number | null;
    not_measured_incomplete: number | null;
    links_skipped: number;
    thresholds: { large_file: string; other_folder: string; large_files_top: number; other_folders_top: number };
    save_error: string | null;
}
export interface HomeReconciliation {
    volume_used: string | null;
    used_at: number | null;
    inventory_observation_id: string | null;
    inventory_finished_at: number | null;
    inventory_measured: string | null;
    drift: string | null;
    unexplained: string | null;
    includes_unmeasured: boolean;
    note: string;
}
export interface HomeRead {
    scan: HomeScan | null;
    reconciliation: HomeReconciliation | null;
    interrupted: HomeScan | null;
    running_elsewhere: boolean;
    managed_inventory: HomeManagedRow[];
    unreadable: number;
    volume_changed: boolean;
    /** When the last COMPLETE scan finished, while `scan` is a cancelled or partial run shown beside it. */
    last_complete_at: number | null;
}
export interface HomeStatus {
    run_id: string | null;
    running: boolean;
    phase: string | null;
    visited: number;
    current_path: string | null;
    found: string | null;
    resumable: boolean;
    error: string | null;
    error_kind: string | null;
}
export interface HomeCapabilities {
    platform: string;
    supported: boolean;
    unsupported_reason: string | null;
    protected_folders: { path: string; always_excluded: boolean }[];
    opt_in_available: boolean;
    consent_version: number;
    settings: { protected_consent: number };
}
