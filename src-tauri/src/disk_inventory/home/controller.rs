//! The home scan controller: one run at a time, batches under the scan
//! permits, saved results in the settings table, reconciliation at read time.
use super::{
    identity::{protected_chain, Chain, IoPolicyGuard, LinkFs, RealLinks},
    model::*,
    reconcile::{inventory_managed, reconcile, RECONCILE_WINDOW},
    rules::{component_key, rules, Os, Roots, Rule, Rules, Safety, PROTECTED_FOLDERS},
    store::{Owner, SqliteStore, Store},
    walk::{
        notes_cut_marker, Fs, HomeWalk, Limits, Outcome, RealFs, StatKind, WalkConfig, MAX_NOTES,
    },
};
use crate::disk_inventory::{
    commands::inventory_configuration,
    discovery,
    model::{Observation, Settings, Volume},
    platform,
};
use std::{
    collections::{BTreeMap, HashSet},
    io,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, Mutex, OnceLock,
    },
    time::{Duration, Instant},
};

#[cfg(windows)]
use super::identity::recycle_bin_path;

pub type Clock = Arc<dyn Fn() -> i64 + Send + Sync>;
type VolumesFn = Arc<dyn Fn(&Arc<AtomicBool>) -> Vec<Volume> + Send + Sync>;
type IdentityFn = Arc<dyn Fn(&Path) -> io::Result<String> + Send + Sync>;
type CanonicalFn = Arc<dyn Fn(&Path) -> io::Result<PathBuf> + Send + Sync>;
type ProvidersFn = Arc<dyn Fn() -> Vec<ProviderHit> + Send + Sync>;
pub use super::rules::ProviderHit;

const REFUSED: &str = "Protected folders cannot be included in this version";

#[derive(Clone)]
pub struct Timing {
    pub batch_steps: usize,
    pub batch_time: Duration,
    /// Minimum seconds between full slot writes; the heartbeat covers the rest.
    pub slot_every: i64,
    pub heartbeat_every: Duration,
    pub retry_delay: Duration,
    pub total_budget: Duration,
}
impl Default for Timing {
    fn default() -> Self {
        Self {
            // Small enough to publish progress about once a second.
            batch_steps: 50_000,
            batch_time: Duration::from_secs(1),
            slot_every: 10,
            heartbeat_every: Duration::from_secs(60),
            retry_delay: Duration::from_millis(500),
            total_budget: Duration::from_secs(600),
        }
    }
}

struct NoLinks;
impl LinkFs for NoLinks {
    fn link_target(&self, _path: &Path) -> io::Result<Option<PathBuf>> {
        Ok(None)
    }
}

/// Everything the controller reads from the machine, injectable for tests.
#[derive(Clone)]
pub struct Deps {
    pub os: Option<Os>,
    pub home: PathBuf,
    pub env: BTreeMap<String, String>,
    pub fs: Arc<dyn Fs>,
    pub links: Arc<dyn LinkFs>,
    pub identity: IdentityFn,
    pub canonicalize: CanonicalFn,
    pub volumes: VolumesFn,
    pub providers: ProvidersFn,
    pub recycle_bin: Option<PathBuf>,
    pub timing: Timing,
    pub limits: Limits,
}
impl Deps {
    pub fn with_fs(os: Option<Os>, home: PathBuf, fs: Arc<dyn Fs>) -> Self {
        Self {
            os,
            home,
            env: BTreeMap::new(),
            fs,
            links: Arc::new(NoLinks),
            identity: Arc::new(|p| Ok(p.display().to_string())),
            canonicalize: Arc::new(|p| Ok(p.to_path_buf())),
            volumes: Arc::new(|_| vec![]),
            providers: Arc::new(Vec::new),
            recycle_bin: None,
            timing: Timing::default(),
            limits: Limits::default(),
        }
    }
    pub fn production() -> Self {
        let os = match std::env::consts::OS {
            "macos" => Some(Os::Macos),
            "linux" => Some(Os::Linux),
            "windows" => Some(Os::Windows),
            _ => None,
        };
        let home = crate::auth::home_dir().unwrap_or_default();
        let mut deps = Self::with_fs(os, home.clone(), Arc::new(RealFs));
        deps.env = std::env::vars_os()
            .filter_map(|(k, v)| Some((k.into_string().ok()?, v.into_string().ok()?)))
            .collect();
        deps.links = Arc::new(RealLinks);
        deps.identity = Arc::new(platform::followed_identity);
        deps.canonicalize = Arc::new(|p| std::fs::canonicalize(p));
        deps.volumes = Arc::new(platform::volumes);
        deps.providers = Arc::new(|| {
            discovery::provider_paths()
                .into_iter()
                .map(|(path, category)| ProviderHit { path, category })
                .collect()
        });
        #[cfg(windows)]
        {
            deps.recycle_bin = platform::current_user_sid()
                .zip(home.ancestors().last().map(Path::to_path_buf))
                .map(|(sid, root)| recycle_bin_path(&root, &sid));
        }
        deps
    }
}

/// The one place the opt-in is decided. The walker and start-up take the
/// resulting bool and never read the gate or the stored consent.
pub fn opt_in_effective(gate: &Gate, os: Os, settings: &HomeSettings) -> bool {
    gate.protected_opt_in_verified
        && os == Os::Macos
        && settings.protected_consent == PROTECTED_CONSENT_VERSION
}

#[cfg(test)]
#[derive(Default)]
pub struct Hooks {
    pub permits: Option<Arc<tokio::sync::Semaphore>>,
    pub before_batch: Option<Arc<dyn Fn(usize) + Send + Sync>>,
    pub cancel_after_batches: Option<usize>,
    pub pause_after_batches: Option<usize>,
    pub elapsed_per_batch: Option<Duration>,
    pub finished: tokio::sync::Notify,
}

struct Job {
    /// The folder actually walked: the home folder, or its target when home is a link.
    home: PathBuf,
    home_device: Option<String>,
    walks: Vec<HomeWalk>,
    current: usize,
    configuration: HomeConfiguration,
    used_at_start: Option<String>,
    volume: Volume,
    started_at: i64,
    elapsed: Duration,
    extra_notes: Vec<NotMeasured>,
}
/// What the inventory measures, so the home walk must not.
#[derive(Default)]
struct Scope {
    prune: HashSet<String>,
    shown: Vec<String>,
    canonical: Vec<String>,
    unresolved: Vec<String>,
    missing: Vec<String>,
    overlap: bool,
}
struct Run {
    status: HomeStatus,
    stop: Arc<AtomicBool>,
    continuation: Option<Job>,
    live: Option<HomeScan>,
}

pub struct HomeController {
    gate: Gate,
    clock: Clock,
    store: Arc<dyn Store>,
    deps: Deps,
    instance_id: String,
    state: Mutex<Run>,
    configuration: Arc<tokio::sync::Mutex<()>>,
    volume_cache: Mutex<Option<(Instant, Option<String>)>>,
    #[cfg(test)]
    pub hooks: Hooks,
    #[cfg(test)]
    pause_after: Mutex<Option<usize>>,
}

fn counter() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    NEXT.fetch_add(1, Ordering::Relaxed)
}
fn platform_name(os: Option<Os>) -> String {
    match os {
        Some(os) => os.name().into(),
        None => std::env::consts::OS.into(),
    }
}
/// The volume whose device holds the home folder, named by the same rule the
/// inventory uses (`volume_for_device`), so the two join on one id. A mount path
/// is not evidence: on macOS `/` is the sealed system volume and the home
/// folder lives on `/System/Volumes/Data`.
fn home_volume(volumes: &[Volume], device: Option<&str>) -> Volume {
    device
        .and_then(|d| platform::volume_for_device(volumes, d))
        .cloned()
        .unwrap_or(Volume {
            id: "unverified:home".into(),
            device: String::new(),
            identity_stable: false,
            mount: String::new(),
            label: String::new(),
            scope: "unknown".into(),
            capacity: None,
            used: None,
            available: None,
            method: "unavailable".into(),
            limitation: Some("The volume holding the home folder could not be identified.".into()),
        })
}
fn is_unverified(id: &str) -> bool {
    id.starts_with("unverified:")
}
fn num(s: &str) -> u64 {
    s.parse().unwrap_or(0)
}
fn merge_ranked(mut a: Ranked, b: Ranked, cap: usize) -> Ranked {
    a.rows.extend(b.rows);
    a.rows.sort_by(|x, y| {
        num(y.allocated.as_deref().unwrap_or("0"))
            .cmp(&num(x.allocated.as_deref().unwrap_or("0")))
            .then_with(|| x.path.cmp(&y.path))
    });
    let mut rest = num(&a.rest) + num(&b.rest);
    for evicted in a.rows.split_off(cap.min(a.rows.len())) {
        rest += num(evicted.allocated.as_deref().unwrap_or("0"));
    }
    a.over_threshold += b.over_threshold;
    a.over_threshold_exact &= b.over_threshold_exact;
    a.rest = rest.to_string();
    a
}
/// Keeps the list bounded, and says so where it was cut.
fn cap_notes(notes: &mut Vec<NotMeasured>) {
    if notes.len() > MAX_NOTES {
        notes.truncate(MAX_NOTES - 1);
        notes.push(notes_cut_marker());
    }
}
fn newest_matching<'a>(
    observations: &'a [Observation],
    volume: &str,
    configuration: &str,
) -> Option<&'a Observation> {
    observations
        .iter()
        .filter(|o| o.volume.id == volume && o.configuration == configuration)
        .max_by_key(|o| o.finished_at)
}
/// Folds a second root's findings (the Recycle Bin) into the home findings,
/// keeping every byte in exactly one term.
fn merge_findings(mut a: Findings, b: Findings) -> Findings {
    a.visited += b.visited;
    a.vanished += b.vanished;
    a.measured = (num(&a.measured) + num(&b.measured)).to_string();
    a.measured_complete &= b.measured_complete;
    a.categories.extend(b.categories);
    a.categories.sort_by(|x, y| {
        let size = |c: &HomeCategory| c.allocated.as_deref().map(num);
        size(y).cmp(&size(x)).then_with(|| x.name.cmp(&y.name))
    });
    let (top_other, top_large) = (
        a.thresholds.other_folders_top as usize,
        a.thresholds.large_files_top as usize,
    );
    a.other_folders = merge_ranked(a.other_folders, b.other_folders, top_other);
    a.large_files = merge_ranked(a.large_files, b.large_files, top_large);
    a.below_threshold = (num(&a.below_threshold) + num(&b.below_threshold)).to_string();
    a.managed.extend(b.managed);
    a.not_measured.extend(b.not_measured);
    cap_notes(&mut a.not_measured);
    let add = |x: Option<u64>, y: Option<u64>| Some(x? + y?);
    a.not_measured_total = add(a.not_measured_total, b.not_measured_total);
    a.not_measured_incomplete = add(a.not_measured_incomplete, b.not_measured_incomplete);
    a.links_skipped += b.links_skipped;
    a
}

impl HomeController {
    pub fn new(gate: Gate, clock: Clock, store: Arc<dyn Store>, deps: Deps) -> Self {
        Self {
            gate,
            clock,
            store,
            deps,
            instance_id: format!("{}-{}", std::process::id(), counter()),
            state: Mutex::new(Run {
                status: HomeStatus::default(),
                stop: Arc::new(AtomicBool::new(false)),
                continuation: None,
                live: None,
            }),
            configuration: Arc::new(tokio::sync::Mutex::new(())),
            volume_cache: Mutex::new(None),
            #[cfg(test)]
            hooks: Hooks::default(),
            #[cfg(test)]
            pause_after: Mutex::new(None),
        }
    }
    pub fn production(db: PathBuf) -> Self {
        let clock: Clock = Arc::new(|| crate::clock::now().as_second());
        Self::new(
            Gate::production(),
            clock,
            Arc::new(SqliteStore { db }),
            Deps::production(),
        )
    }
    #[cfg(test)]
    pub fn install_hooks(&mut self, hooks: Hooks) {
        *self.pause_after.lock().unwrap() = hooks.pause_after_batches;
        self.hooks = hooks;
    }
    #[cfg(test)]
    pub fn set_pause_after(&self, value: Option<usize>) {
        *self.pause_after.lock().unwrap() = value;
    }
    #[cfg(test)]
    pub async fn finished_notified(&self) {
        self.hooks.finished.notified().await;
    }

    fn lock(&self) -> Result<std::sync::MutexGuard<'_, Run>, String> {
        self.state
            .lock()
            .map_err(|_| "Scan state unavailable".to_string())
    }
    pub fn status(&self) -> Result<HomeStatus, String> {
        Ok(self.lock()?.status.clone())
    }
    pub fn cancel(&self, run_id: &str) -> Result<(), String> {
        let state = self.lock()?;
        if state.status.run_id.as_deref() != Some(run_id) {
            return Err("That scan is no longer current.".into());
        }
        state.stop.store(true, Ordering::Relaxed);
        Ok(())
    }

    pub fn capabilities(&self) -> Result<HomeCapabilities, String> {
        let os = self.deps.os;
        let settings = self.store.settings()?;
        Ok(HomeCapabilities {
            platform: platform_name(os),
            supported: os.is_some(),
            unsupported_reason: os
                .is_none()
                .then(|| "Home scan is not available on this platform.".to_string()),
            protected_folders: if os == Some(Os::Macos) {
                PROTECTED_FOLDERS
                    .iter()
                    .map(|p| ProtectedFolder {
                        path: self.deps.home.join(p.rel).display().to_string(),
                        always_excluded: p.always_excluded,
                    })
                    .collect()
            } else {
                vec![]
            },
            opt_in_available: self.gate.protected_opt_in_verified && os == Some(Os::Macos),
            consent_version: PROTECTED_CONSENT_VERSION,
            settings,
        })
    }

    pub async fn set_settings(self: Arc<Self>, settings: HomeSettings) -> Result<(), String> {
        let _configuration = self.configuration.clone().lock_owned().await;
        if settings.protected_consent != 0 {
            let available = self.gate.protected_opt_in_verified && self.deps.os == Some(Os::Macos);
            if !available {
                return Err(format!("{REFUSED}."));
            }
            if settings.protected_consent != PROTECTED_CONSENT_VERSION {
                return Err("That consent is out of date; reload and confirm again.".into());
            }
        }
        if self.lock()?.status.running {
            return Err("Stop the current scan before changing its settings.".into());
        }
        let store = self.store.clone();
        tauri::async_runtime::spawn_blocking(move || store.set_settings(&settings))
            .await
            .map_err(|e| e.to_string())?
    }

    pub async fn start(
        self: Arc<Self>,
        roots: Vec<String>,
        inventory: Settings,
        fresh: bool,
    ) -> Result<HomeStatus, String> {
        let _configuration = self.configuration.clone().lock_owned().await;
        let os = self
            .deps
            .os
            .ok_or("Home scan is not available on this platform.")?;
        if self.deps.home.as_os_str().is_empty() {
            return Err("The home folder is not known.".into());
        }
        let store = self.store.clone();
        let settings = tauri::async_runtime::spawn_blocking(move || store.settings())
            .await
            .map_err(|e| e.to_string())??;
        let opt_in = opt_in_effective(&self.gate, os, &settings);
        let configuration = inventory_configuration(&roots, &inventory)?;
        let (run_id, stop, status, resumed) = {
            let mut state = self.lock()?;
            if state.status.running {
                return Ok(state.status.clone());
            }
            // The held walk is always taken, so a fresh start drops it; a resume
            // gets a whole new time budget, not what the first run had left.
            let resumed = state
                .continuation
                .take()
                .filter(|j| {
                    !fresh
                        && j.configuration.inventory_configuration == configuration
                        && j.configuration.protected_opted_in == opt_in
                })
                .map(|mut job| {
                    job.elapsed = Duration::ZERO;
                    job
                });
            let run_id = format!("{}-{}-{}", std::process::id(), (self.clock)(), counter());
            state.stop = Arc::new(AtomicBool::new(false));
            state.live = None;
            state.status = HomeStatus {
                run_id: Some(run_id.clone()),
                running: true,
                phase: Some("setup".into()),
                ..HomeStatus::default()
            };
            (run_id, state.stop.clone(), state.status.clone(), resumed)
        };
        let controller = self.clone();
        tauri::async_runtime::spawn(async move {
            controller
                .drive(
                    run_id,
                    stop,
                    resumed,
                    (roots, inventory, opt_in, configuration),
                )
                .await;
        });
        Ok(status)
    }

    #[cfg(test)]
    async fn under_permit<T, F>(&self, work: F) -> Result<T, String>
    where
        T: Send + 'static,
        F: FnOnce() -> T + Send + 'static,
    {
        match &self.hooks.permits {
            Some(permits) => crate::commands::blocking_under(permits.clone(), work).await,
            None => crate::commands::scan_blocking(work).await,
        }
    }
    #[cfg(not(test))]
    async fn under_permit<T, F>(&self, work: F) -> Result<T, String>
    where
        T: Send + 'static,
        F: FnOnce() -> T + Send + 'static,
    {
        crate::commands::scan_blocking(work).await
    }

    async fn drive(
        self: Arc<Self>,
        run_id: String,
        stop: Arc<AtomicBool>,
        resumed: Option<Job>,
        request: (Vec<String>, Settings, bool, String),
    ) {
        let mut job = match resumed {
            Some(job) => job,
            None => {
                let controller = self.clone();
                let work = move || controller.setup(request);
                match self.under_permit(work).await.and_then(|r| r) {
                    Ok(job) => job,
                    Err(error) => return self.fail(&run_id, error).await,
                }
            }
        };
        let heartbeat = self.spawn_heartbeat(run_id.clone());
        let live = self.build_scan(&job, "partial", None, job.volume.clone(), true);
        let mut last_slot = self.write_slot(&run_id, &live, None).await;
        let mut batches = 0usize;
        let outcome = loop {
            if stop.load(Ordering::Relaxed) {
                break Outcome::Canceled;
            }
            let (controller, stop_for_batch, index) = (self.clone(), stop.clone(), batches);
            let work = move || controller.run_batch(job, &stop_for_batch, index);
            // Held until the batch holds a permit; only then is the walker the
            // thing that is or is not moving.
            self.set_phase("queued");
            match self.under_permit(work).await.and_then(|r| r) {
                Ok((next, outcome)) => {
                    job = next;
                    batches += 1;
                    let live = self.build_scan(&job, "partial", None, job.volume.clone(), true);
                    if (self.clock)() - last_slot.unwrap_or(0) >= self.deps.timing.slot_every {
                        last_slot = self.write_slot(&run_id, &live, last_slot).await;
                    }
                    if let Ok(mut state) = self.state.lock() {
                        state.status.found = Some(live.findings.measured.clone());
                        state.live = Some(live);
                    }
                    if self.test_cancel(batches, &stop) {
                        continue;
                    }
                    if outcome == Outcome::Paused && self.budget_exhausted(&job, batches) {
                        break Outcome::Paused;
                    }
                    if outcome != Outcome::Paused {
                        break outcome;
                    }
                }
                Err(error) => {
                    heartbeat.abort();
                    return self.fail(&run_id, error).await;
                }
            }
        };
        heartbeat.abort();
        self.finalize(run_id, job, outcome).await;
    }

    #[cfg(test)]
    fn test_cancel(&self, batches: usize, stop: &AtomicBool) -> bool {
        if self.hooks.cancel_after_batches == Some(batches) {
            stop.store(true, Ordering::Relaxed);
            return true;
        }
        false
    }
    #[cfg(not(test))]
    fn test_cancel(&self, _batches: usize, _stop: &AtomicBool) -> bool {
        false
    }
    #[cfg(test)]
    fn budget_exhausted(&self, job: &Job, batches: usize) -> bool {
        self.pause_after
            .lock()
            .is_ok_and(|p| p.is_some_and(|n| batches >= n))
            || job.elapsed >= self.deps.timing.total_budget
    }
    #[cfg(not(test))]
    fn budget_exhausted(&self, job: &Job, _batches: usize) -> bool {
        job.elapsed >= self.deps.timing.total_budget
    }

    fn set_phase(&self, phase: &str) {
        if let Ok(mut state) = self.state.lock() {
            state.status.phase = Some(phase.into());
        }
    }

    /// Start-up. Every filesystem call it makes runs here, inside the first
    /// `scan_blocking` closure and under the iopolicy guard: nothing under a
    /// protected folder is resolved while the opt-in is off.
    fn setup(&self, request: (Vec<String>, Settings, bool, String)) -> Result<Job, String> {
        let (roots, inventory, opt_in, configuration) = request;
        let os = self
            .deps
            .os
            .ok_or("Home scan is not available on this platform.")?;
        let _guard = IoPolicyGuard::enter()
            .map_err(|e| format!("Could not stop cloud downloads for this scan: {e}"))?;
        let home = self.walked_home();
        let canonical_home =
            (self.deps.canonicalize)(&self.deps.home).unwrap_or_else(|_| self.deps.home.clone());
        let home_device = self.deps.fs.lstat(&home).ok().map(|s| s.volume);
        // A fresh flag, not the run's: the platform read starts a program that
        // refuses once the run is cancelled, and the saved result would lose
        // the volume's facts.
        let volume = home_volume(
            &(self.deps.volumes)(&Arc::new(AtomicBool::new(false))),
            home_device.as_deref(),
        );
        let mut scope = Scope::default();
        let home_key = component_key(os, &canonical_home);
        let rails = |path: &Path| {
            protected_chain(path, &home, &canonical_home, os, opt_in, &*self.deps.links)
        };
        for root in discovery::scope_paths(&roots, &inventory) {
            self.prune_root(&mut scope, os, &home_key, &root, rails(&root));
        }
        // The inventory also follows linked worktrees and Cargo targets out of
        // the configured folders. Without this they would be counted by both.
        // Best effort: when this cannot be read, reading the result refuses to
        // combine totals that share a folder.
        let observations = self.store.observations().unwrap_or_default();
        let latest = newest_matching(&observations, &volume.id, &configuration);
        for path in self.measured_elsewhere(os, &scope, latest) {
            self.prune_root(&mut scope, os, &home_key, &path, rails(&path));
        }
        let Scope {
            prune,
            shown: pruned_roots,
            canonical: pruned_canonical,
            unresolved,
            missing,
            mut overlap,
        } = scope;
        if (self.deps.identity)(&home).is_ok_and(|id| prune.contains(&id)) {
            overlap = true;
        }
        let hits: Vec<ProviderHit> = (self.deps.providers)()
            .into_iter()
            .filter(|h| {
                opt_in
                    || !matches!(
                        protected_chain(
                            &h.path,
                            &home,
                            &canonical_home,
                            os,
                            opt_in,
                            &*self.deps.links
                        ),
                        Chain::Protected
                    )
            })
            .collect();
        let table = rules(os, &home, &self.deps.env, &hits);
        let trash = self
            .deps
            .recycle_bin
            .clone()
            .map(|bin| (bin_rules(os, &table, &bin), bin));
        let mut config = WalkConfig::new(os, home.clone(), table);
        config.opt_in = opt_in;
        config.prune = prune;
        config.limits = self.deps.limits.clone();
        let primary = HomeWalk::start(config, &*self.deps.fs)?;
        let mut walks = vec![primary];
        let mut extra_notes = vec![];
        // A bin that has never been used does not exist yet: empty, not unreadable.
        let trash = trash.filter(|(_, bin)| {
            !matches!(self.deps.fs.lstat(bin), Err(e) if e.kind() == io::ErrorKind::NotFound)
        });
        if let Some((bin_rules, bin)) = trash {
            let mut config = WalkConfig::new(os, bin.clone(), bin_rules);
            config.limits = self.deps.limits.clone();
            match HomeWalk::start(config, &*self.deps.fs) {
                Ok(walk) => walks.push(walk),
                Err(e) => extra_notes.push(NotMeasured {
                    path: bin.display().to_string(),
                    kind: "unreadable".into(),
                    reason: format!("The Recycle Bin could not be read: {e}"),
                    affects_completeness: true,
                }),
            }
        }
        Ok(Job {
            home,
            home_device,
            walks,
            current: 0,
            configuration: HomeConfiguration {
                inventory_configuration: configuration,
                pruned: pruned_roots,
                unresolved_protected: unresolved,
                protected_opted_in: opt_in,
                overlap,
                home_canonical: canonical_home.display().to_string(),
                pruned_canonical,
                inventory_checked: latest.map(|o| o.id.clone()),
                inventory_missing: missing,
            },
            used_at_start: volume.used.clone(),
            volume,
            started_at: (self.clock)(),
            elapsed: Duration::ZERO,
            extra_notes,
        })
    }

    fn prune_root(&self, scope: &mut Scope, os: Os, home: &[String], root: &Path, chain: Chain) {
        let path = match chain {
            Chain::Protected => return scope.unresolved.push(root.display().to_string()),
            Chain::Missing => return scope.missing.push(root.display().to_string()),
            Chain::TooManyLinks | Chain::Error(_) => return,
            Chain::Clear(path) => path,
        };
        let id = match (self.deps.identity)(&path) {
            Ok(id) => id,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                return scope.missing.push(root.display().to_string())
            }
            Err(_) => return,
        };
        let canonical = (self.deps.canonicalize)(&path).unwrap_or_else(|_| path.clone());
        scope.overlap |= [&path, &canonical]
            .iter()
            .any(|p| home.starts_with(&component_key(os, p)));
        // The same folder by another name is one folder.
        if scope.prune.insert(id) {
            scope.shown.push(path.display().to_string());
            scope.canonical.push(canonical.display().to_string());
        }
    }

    /// The topmost folders the latest inventory measured in full outside the
    /// folders already pruned. One it could not measure is left to the walk, so
    /// its size is not lost to both. So is every one when the inventory is too
    /// old to combine with: its size may say little about the folder now.
    fn measured_elsewhere(
        &self,
        os: Os,
        scope: &Scope,
        latest: Option<&Observation>,
    ) -> Vec<PathBuf> {
        let now = (self.clock)();
        let Some(latest) = latest.filter(|o| (now - o.finished_at).abs() <= RECONCILE_WINDOW)
        else {
            return vec![];
        };
        let key = |path: &str| component_key(os, Path::new(path));
        let pruned = Roots::new(scope.canonical.iter().map(|path| key(path)));
        let outside: Vec<&str> = latest
            .locations
            .iter()
            .filter(|l| l.complete && l.allocated.is_some())
            .map(|l| l.path.as_str())
            .filter(|path| pruned.holding(&key(path)).is_none())
            .collect();
        Roots::new(outside.iter().map(|path| key(path)))
            .positions()
            .map(|at| PathBuf::from(outside[at]))
            .collect()
    }

    fn run_batch(
        &self,
        mut job: Job,
        stop: &Arc<AtomicBool>,
        index: usize,
    ) -> Result<(Job, Outcome), String> {
        self.set_phase("walking");
        #[cfg(test)]
        if let Some(hook) = &self.hooks.before_batch {
            hook(index);
        }
        #[cfg(not(test))]
        let _ = index;
        // A failure here must stop the scan: without the guard a read could
        // download a cloud file.
        let _guard = IoPolicyGuard::enter()
            .map_err(|e| format!("Could not stop cloud downloads for this scan: {e}"))?;
        let started = Instant::now();
        let at = job.current;
        let timing = &self.deps.timing;
        let mut outcome =
            job.walks[at].batch(&*self.deps.fs, timing.batch_steps, timing.batch_time, stop);
        job.elapsed += started.elapsed();
        #[cfg(test)]
        if let Some(extra) = self.hooks.elapsed_per_batch {
            job.elapsed += extra;
        }
        if outcome == Outcome::Done && at + 1 < job.walks.len() {
            job.current += 1;
            outcome = Outcome::Paused;
        }
        if let Ok(mut state) = self.state.lock() {
            state.status.visited = job.walks.iter().map(HomeWalk::visited).sum();
            state.status.current_path = job.walks[job.current].current_path().map(str::to_string);
        }
        Ok((job, outcome))
    }

    fn finish(&self, job: Job, status: &str, reason: Option<&str>) -> (Job, HomeScan) {
        let volume = home_volume(
            &(self.deps.volumes)(&Arc::new(AtomicBool::new(false))),
            job.home_device.as_deref(),
        );
        let scan = self.build_scan(&job, status, reason, volume, false);
        (job, scan)
    }

    fn build_scan(
        &self,
        job: &Job,
        status: &str,
        reason: Option<&str>,
        volume: Volume,
        running: bool,
    ) -> HomeScan {
        let mut findings = job.walks[0].findings(running);
        for walk in &job.walks[1..] {
            findings = merge_findings(findings, walk.findings(running));
        }
        if !job.extra_notes.is_empty() {
            findings.measured_complete &= !job.extra_notes.iter().any(|n| n.affects_completeness);
            findings
                .not_measured
                .extend(job.extra_notes.iter().cloned());
            cap_notes(&mut findings.not_measured);
            let extra = job.extra_notes.len() as u64;
            let affecting = job.extra_notes.iter().filter(|n| n.affects_completeness);
            let affecting = affecting.count() as u64;
            findings.not_measured_total = findings.not_measured_total.map(|n| n + extra);
            findings.not_measured_incomplete =
                findings.not_measured_incomplete.map(|n| n + affecting);
        }
        HomeScan {
            schema_version: HOME_SCAN_SCHEMA,
            id: self
                .status()
                .ok()
                .and_then(|s| s.run_id)
                .unwrap_or_default(),
            platform: platform_name(self.deps.os),
            home: job.home.display().to_string(),
            volume,
            used_at_start: job.used_at_start.clone(),
            method: HOME_METHOD.into(),
            configuration: job.configuration.clone(),
            started_at: job.started_at,
            finished_at: (self.clock)(),
            status: status.into(),
            stop_reason: reason.map(str::to_string),
            findings,
            save_error: None,
        }
    }

    fn owner(&self) -> Owner {
        Owner {
            pid: std::process::id(),
            instance_id: self.instance_id.clone(),
        }
    }
    /// Best effort: a failed slot write never fails the run. Returns the clock
    /// time of the last successful write.
    async fn write_slot(
        &self,
        run_id: &str,
        scan: &HomeScan,
        previous: Option<i64>,
    ) -> Option<i64> {
        let (store, owner, id, scan, now) = (
            self.store.clone(),
            self.owner(),
            run_id.to_string(),
            scan.clone(),
            (self.clock)(),
        );
        let written = tauri::async_runtime::spawn_blocking(move || {
            store.write_running(&id, &owner, now, &scan)
        })
        .await;
        match written {
            Ok(Ok(())) => Some(now),
            _ => previous,
        }
    }
    fn spawn_heartbeat(self: &Arc<Self>, run_id: String) -> tauri::async_runtime::JoinHandle<()> {
        let controller = self.clone();
        tauri::async_runtime::spawn(async move {
            loop {
                tokio::time::sleep(controller.deps.timing.heartbeat_every).await;
                let (store, now, id) = (
                    controller.store.clone(),
                    (controller.clock)(),
                    run_id.clone(),
                );
                // Best effort: the next beat or batch write corrects a miss.
                let _ = tauri::async_runtime::spawn_blocking(move || store.beat(&id, now)).await;
            }
        })
    }

    async fn fail(&self, run_id: &str, error: String) {
        let (store, id) = (self.store.clone(), run_id.to_string());
        let _ = tauri::async_runtime::spawn_blocking(move || store.delete_slot(&id)).await;
        if let Ok(mut state) = self.state.lock() {
            state.status.running = false;
            state.status.phase = None;
            state.status.current_path = None;
            state.status.error = Some(error);
            state.status.error_kind = Some("failed".into());
        }
        #[cfg(test)]
        self.hooks.finished.notify_one();
    }

    async fn finalize(self: Arc<Self>, run_id: String, job: Job, outcome: Outcome) {
        // The walker is done; a count that no longer moves is not a prompt.
        self.set_phase("finishing");
        let (status, reason) = match outcome {
            Outcome::Done => ("complete", None),
            Outcome::Canceled => ("canceled", Some("canceled")),
            Outcome::Paused => ("paused", Some("time-budget")),
            Outcome::MemoryLimit => ("partial", Some("memory-limit")),
        };
        let controller = self.clone();
        let work = move || controller.finish(job, status, reason);
        let (job, mut scan) = match self.under_permit(work).await {
            Ok(done) => done,
            Err(error) => return self.fail(&run_id, error).await,
        };
        let counted = outcome == Outcome::Done
            || scan.findings.measured != "0"
            || !scan.findings.categories.is_empty();
        let mut keep_live = false;
        if counted {
            if let Err(error) = self.promote(&run_id, &scan).await {
                scan.save_error = Some(format!("The result could not be saved: {error}"));
                keep_live = true;
            }
        } else {
            let (store, id) = (self.store.clone(), run_id.clone());
            let _ = tauri::async_runtime::spawn_blocking(move || store.delete_slot(&id)).await;
        }
        if let Ok(mut state) = self.state.lock() {
            state.status.running = false;
            state.status.phase = None;
            state.status.current_path = None;
            state.status.found = Some(scan.findings.measured.clone());
            state.status.resumable = outcome == Outcome::Paused;
            state.continuation = (outcome == Outcome::Paused).then_some(job);
            state.live = keep_live.then_some(scan);
        }
        #[cfg(test)]
        self.hooks.finished.notify_one();
    }

    /// One retry after a pause; a second failure is reported and the slot kept.
    async fn promote(&self, run_id: &str, scan: &HomeScan) -> Result<(), String> {
        let mut last = String::new();
        for attempt in 0..2 {
            if attempt > 0 {
                tokio::time::sleep(self.deps.timing.retry_delay).await;
            }
            let (store, id, instance, scan, now) = (
                self.store.clone(),
                run_id.to_string(),
                self.instance_id.clone(),
                scan.clone(),
                (self.clock)(),
            );
            match tauri::async_runtime::spawn_blocking(move || {
                store.promote(&id, &instance, now, &scan)
            })
            .await
            {
                Ok(Ok(())) => return Ok(()),
                Ok(Err(error)) => last = error,
                Err(error) => last = error.to_string(),
            }
        }
        Err(last)
    }

    pub fn read(&self) -> Result<HomeRead, String> {
        let (live, running_id) = {
            let state = self.lock()?;
            (
                state.live.clone(),
                state
                    .status
                    .running
                    .then(|| state.status.run_id.clone())
                    .flatten(),
            )
        };
        let now = (self.clock)();
        let shown_run = running_id
            .clone()
            .or_else(|| live.as_ref().map(|s| s.id.clone()));
        let latest = self.store.latest()?;
        let slots = self
            .store
            .slots(&self.instance_id, shown_run.as_deref(), now)?;
        // The run in front of the user: the live one, else a newer cancelled or
        // partial run, else the saved complete scan.
        let last_complete_at = latest
            .scan
            .as_ref()
            .filter(|s| s.status == "complete")
            .map(|s| s.finished_at);
        let scan = live.or(latest.partial).or(latest.scan);
        let last_complete_at =
            last_complete_at.filter(|_| scan.as_ref().is_some_and(|s| s.status != "complete"));
        let observations = self.store.observations()?;
        let matching = scan.as_ref().and_then(|s| {
            newest_matching(
                &observations,
                &s.volume.id,
                &s.configuration.inventory_configuration,
            )
        });
        let interrupted = slots.interrupted.map(|mut s| {
            s.status = "interrupted".into();
            s.stop_reason = Some("interrupted".into());
            s
        });
        Ok(HomeRead {
            reconciliation: scan
                .as_ref()
                .filter(|_| running_id.is_none())
                .map(|s| reconcile(s, &observations)),
            managed_inventory: scan
                .as_ref()
                .zip(self.deps.os)
                .map(|(s, os)| inventory_managed(os, &s.configuration, matching))
                .unwrap_or_default(),
            last_complete_at,
            // An unverified id means `diskutil` did not answer, which says
            // nothing about which disk home is on: suppress, never guess.
            volume_changed: scan.as_ref().is_some_and(|s| {
                !is_unverified(&s.volume.id)
                    && self
                        .current_volume_id()
                        .is_some_and(|id| !is_unverified(&id) && id != s.volume.id)
            }),
            running_elsewhere: slots.running_elsewhere,
            unreadable: latest.unreadable + slots.unreadable,
            interrupted,
            scan,
        })
    }

    /// The folder the scan walks: the home folder, or what it links to when the
    /// home folder is itself a link. Setup and the read-time disk check both ask
    /// this, so they never disagree about which disk home is on.
    fn walked_home(&self) -> PathBuf {
        let home = self.deps.home.clone();
        let is_link = self
            .deps
            .fs
            .lstat(&home)
            .is_ok_and(|s| s.kind == StatKind::Symlink);
        if is_link {
            (self.deps.canonicalize)(&home).unwrap_or(home)
        } else {
            home
        }
    }

    /// The home volume's id, cached for a minute: finding it can start a program.
    fn current_volume_id(&self) -> Option<String> {
        let mut cache = self.volume_cache.lock().ok()?;
        if let Some((at, id)) = cache.as_ref() {
            if at.elapsed() < Duration::from_secs(60) {
                return id.clone();
            }
        }
        let device = self
            .deps
            .fs
            .lstat(&self.walked_home())
            .ok()
            .map(|s| s.volume);
        let volume = home_volume(
            &(self.deps.volumes)(&Arc::new(AtomicBool::new(false))),
            device.as_deref(),
        );
        let id = (volume.id != "unverified:home").then_some(volume.id);
        *cache = Some((Instant::now(), id.clone()));
        id
    }
}

/// Rules for the second root: the Recycle Bin is one `trash` row.
fn bin_rules(os: Os, table: &Rules, bin: &Path) -> Rules {
    Rules {
        categories: table
            .categories
            .iter()
            .filter(|c| c.id == "trash")
            .cloned()
            .collect(),
        rules: vec![Rule {
            category: "trash".into(),
            key: component_key(os, bin),
            path: bin.to_path_buf(),
            safety: Safety::ReviewFirst,
            why_rebuildable: None,
        }],
        managed: vec![],
    }
}

static CONTROLLER: OnceLock<Arc<HomeController>> = OnceLock::new();
fn controller(app: &tauri::AppHandle) -> Arc<HomeController> {
    CONTROLLER
        .get_or_init(|| Arc::new(HomeController::production(crate::commands::db_path(app))))
        .clone()
}

#[tauri::command]
pub async fn disk_home_scan_capabilities(
    app: tauri::AppHandle,
) -> Result<HomeCapabilities, String> {
    let controller = controller(&app);
    tauri::async_runtime::spawn_blocking(move || controller.capabilities())
        .await
        .map_err(|e| e.to_string())?
}
#[tauri::command]
pub async fn set_disk_home_scan_settings(
    app: tauri::AppHandle,
    settings: HomeSettings,
) -> Result<(), String> {
    controller(&app).set_settings(settings).await
}
#[tauri::command]
pub async fn start_disk_home_scan(
    app: tauri::AppHandle,
    fresh: Option<bool>,
) -> Result<HomeStatus, String> {
    let roots = crate::commands::get_worktree_dirs(app.clone()).await?;
    let inventory =
        crate::disk_inventory::commands::inventory_settings(crate::commands::db_path(&app)).await?;
    controller(&app)
        .start(roots, inventory, fresh.unwrap_or(false))
        .await
}
#[tauri::command]
pub fn cancel_disk_home_scan(run_id: String) -> Result<(), String> {
    match CONTROLLER.get() {
        Some(controller) => controller.cancel(&run_id),
        None => Err("That scan is no longer current.".into()),
    }
}
#[tauri::command]
pub fn disk_home_scan_status() -> Result<HomeStatus, String> {
    CONTROLLER
        .get()
        .map_or_else(|| Ok(HomeStatus::default()), |c| c.status())
}
#[tauri::command]
pub async fn disk_home_scan_result(app: tauri::AppHandle) -> Result<HomeRead, String> {
    let controller = controller(&app);
    tauri::async_runtime::spawn_blocking(move || controller.read())
        .await
        .map_err(|e| e.to_string())?
}
