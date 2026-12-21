//! The home walker: an iterative post-order DFS that holds no per-entry state.
//! It never follows links, never opens a cloud item, and keeps what it found
//! when a budget runs out.
use super::{
    model::*,
    rules::{component_key, Os, Rules, Safety, MAC_PRIVACY_FOLDERS, PROTECTED_FOLDERS},
};
use std::{
    collections::{HashMap, HashSet},
    ffi::OsString,
    io,
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

pub const RECALL_ON_OPEN: u32 = 0x0004_0000;
pub const RECALL_ON_DATA_ACCESS: u32 = 0x0040_0000;
pub const OFFLINE: u32 = 0x1000;
pub const DIRECTORY: u32 = 0x10;
pub const REPARSE_POINT: u32 = 0x400;
pub const MAX_NOTES: usize = 1000;
/// Folders listed per category; the category's total is still counted in full.
const PATHS_PER_CATEGORY: usize = 25;
/// Categories whose direct children are rows of their own ("per-app" rows).
const CHILD_ROWS: &[&str] = &["app-caches"];

/// What the directory listing says about an entry, before anything is opened.
/// Always zero on Unix; on Windows it comes from the find data.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Hint {
    pub attrs: u32,
    pub name_surrogate: bool,
}
#[derive(Debug, Clone)]
pub struct Entry {
    pub name: OsString,
    pub hint: Hint,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatKind {
    File,
    Dir,
    Symlink,
    Other,
}
#[derive(Debug, Clone)]
pub struct Stat {
    pub kind: StatKind,
    pub identity: String,
    pub volume: String,
    pub allocated: Option<u64>,
    pub links: u64,
    pub modified: Option<i64>,
    /// macOS `SF_DATALESS`: the item has no local bytes.
    pub dataless: bool,
    /// A Windows reparse attribute seen by the handle query.
    pub reparse: bool,
}
/// Media library packages that macOS guards with its own permission.
fn is_media_library(path: &Path) -> bool {
    path.extension().and_then(|e| e.to_str()).is_some_and(|e| {
        MEDIA_LIBRARY_EXTENSIONS
            .iter()
            .any(|m| e.eq_ignore_ascii_case(m))
    })
}
/// Folders (relative to home) that the Photos and Media & Apple Music
/// permissions guard. Listing the folder itself raises the prompt, so the
/// package-extension rule never gets the chance to fire.
const MEDIA_FOLDERS: &[&str] = &[
    "Library/Photos",
    "Music/Music",
    "Movies/TV",
    "Library/Caches/com.apple.TV",
];
/// The stores behind the separate Contacts, Calendars and Reminders
/// permissions. Small, so leaving them alone costs nothing worth a prompt.
const PERSONAL_DATA_FOLDERS: &[&str] = &[
    "Library/Application Support/AddressBook",
    "Library/Calendars",
    "Library/Reminders",
];
const MEDIA_LIBRARY_EXTENSIONS: [&str; 3] = ["photoslibrary", "tvlibrary", "musiclibrary"];

/// A folder's entries, and the error that cut the listing short, if one did.
pub struct Listing {
    pub entries: Vec<Entry>,
    pub cut_short: Option<io::Error>,
}
/// Keeps what was listed before an error: partial is not nothing. An error with
/// nothing listed is the folder's own error, and is told apart by its kind.
pub fn collect_listing(entries: impl Iterator<Item = io::Result<Entry>>) -> io::Result<Listing> {
    let mut listing = Listing {
        entries: vec![],
        cut_short: None,
    };
    for entry in entries {
        match entry {
            Ok(entry) => listing.entries.push(entry),
            Err(e) if listing.entries.is_empty() => return Err(e),
            Err(e) => {
                listing.cut_short = Some(e);
                break;
            }
        }
    }
    Ok(listing)
}

/// The filesystem seam. `lstat` never follows links.
pub trait Fs: Send + Sync {
    fn lstat(&self, path: &Path) -> io::Result<Stat>;
    /// An error here means nothing was listed.
    fn list_dir(&self, path: &Path) -> io::Result<Listing>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Kind {
    Protected,
    OtherVolume,
    OutOfScope,
    CloudPlaceholder,
    /// The same folder by another name: counted, under that name.
    SameFolder,
    CloudFolder,
    CloudFile,
    Denied,
    Permission,
    Unreadable,
    NotReached,
    Limit,
}
impl Kind {
    pub const ALL: [Kind; 12] = [
        Kind::Protected,
        Kind::OtherVolume,
        Kind::OutOfScope,
        Kind::CloudPlaceholder,
        Kind::SameFolder,
        Kind::CloudFolder,
        Kind::CloudFile,
        Kind::Denied,
        Kind::Permission,
        Kind::Unreadable,
        Kind::NotReached,
        Kind::Limit,
    ];
    /// The one place completeness is decided. No kind that can hold bytes on
    /// this volume is an exclusion: exclusions are things that are not on
    /// this volume, declared scope, items with no local representation, and a
    /// folder already counted under another name.
    pub const fn affects_completeness(self) -> bool {
        match self {
            Kind::Protected
            | Kind::OtherVolume
            | Kind::OutOfScope
            | Kind::CloudPlaceholder
            | Kind::SameFolder => false,
            Kind::CloudFolder
            | Kind::CloudFile
            | Kind::Denied
            | Kind::Permission
            | Kind::Unreadable
            | Kind::NotReached
            | Kind::Limit => true,
        }
    }
    pub const fn as_str(self) -> &'static str {
        match self {
            Kind::Protected => "protected",
            Kind::OtherVolume => "other-volume",
            Kind::OutOfScope => "out-of-scope",
            Kind::CloudPlaceholder => "cloud-placeholder",
            Kind::SameFolder => "same-folder",
            Kind::CloudFolder => "cloud-folder",
            Kind::CloudFile => "cloud-file",
            Kind::Denied => "denied",
            Kind::Permission => "permission",
            Kind::Unreadable => "unreadable",
            Kind::NotReached => "not-reached",
            Kind::Limit => "limit",
        }
    }
}

#[derive(Debug, Clone)]
pub struct Limits {
    pub large_file: u64,
    pub other_folder: u64,
    pub large_top: usize,
    pub other_top: usize,
    pub memory: u64,
    pub depth: usize,
}
impl Default for Limits {
    fn default() -> Self {
        Self {
            large_file: 1 << 30,
            other_folder: 1 << 30,
            large_top: 50,
            other_top: 25,
            memory: 512 << 20,
            depth: 64,
        }
    }
}

/// Decides whether a folder is a manifest-backed build folder.
pub type ManifestRule = Box<dyn Fn(&Path, &str) -> Option<&'static str> + Send + Sync>;

pub struct WalkConfig {
    pub os: Os,
    pub home: PathBuf,
    pub rules: Rules,
    /// The effective macOS opt-in, decided once by the controller.
    pub opt_in: bool,
    /// Directory identities the inventory already measures.
    pub prune: HashSet<String>,
    pub limits: Limits,
    /// Decides "manifest-backed build folder"; tests replace it.
    pub manifest: ManifestRule,
}
impl WalkConfig {
    pub fn new(os: Os, home: PathBuf, rules: Rules) -> Self {
        Self {
            os,
            home,
            rules,
            opt_in: false,
            prune: HashSet::new(),
            limits: Limits::default(),
            manifest: Box::new(super::super::discovery::manifest_build_output),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Done,
    Paused,
    Canceled,
    MemoryLimit,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Owner {
    None,
    Row(usize),
    Managed(usize),
}
struct Row {
    category: String,
    safety: Safety,
    path: PathBuf,
    bytes: u64,
    items: u64,
    modified: Option<i64>,
    shares: bool,
    open: bool,
    /// Something under it could not be read or measured.
    partial: bool,
}
struct Managed {
    kind: &'static str,
    label: &'static str,
    view: Option<&'static str>,
    paths: Vec<String>,
    bytes: u64,
    open: u32,
    partial: bool,
}
struct Candidate {
    path: String,
    bytes: u64,
    modified: Option<i64>,
    partial: bool,
    shares: bool,
    /// Only what is left of the folder once the rows inside it are taken out.
    rest_of_folder: bool,
}
struct Frame {
    path: PathBuf,
    entries: Vec<Entry>,
    next: usize,
    owner: Owner,
    row: Option<usize>,
    managed: Option<usize>,
    child_rows: bool,
    un: u64,
    /// Some of `un` is a file that has other hard links.
    shares: bool,
    /// Some of what this folder holds is in another row, or left to the
    /// inventory, so `un` is only the rest of it.
    qualified: bool,
    cloud_files: u64,
    dataless_files: u64,
    modified: Option<i64>,
    mem: u64,
    /// A note that affects completeness was recorded under this folder.
    incomplete: bool,
}

pub struct HomeWalk {
    cfg: WalkConfig,
    root_volume: String,
    frames: Vec<Frame>,
    rows: Vec<Row>,
    managed: Vec<Managed>,
    managed_by_key: HashMap<Vec<String>, usize>,
    rule_by_key: HashMap<Vec<String>, usize>,
    protected: Vec<(Vec<String>, bool)>,
    privacy: Vec<Vec<String>>,
    /// Folders guarded by the Photos or Media permission, so never opened.
    media_folders: Vec<Vec<String>>,
    personal_data_folders: Vec<Vec<String>>,
    home_depth: usize,
    seen_dirs: HashSet<String>,
    hard: HashSet<String>,
    notes: Vec<NotMeasured>,
    note_total: u64,
    note_incomplete: u64,
    pruned: Vec<String>,
    large: Vec<Candidate>,
    large_over: u64,
    large_rest: u64,
    other: Vec<Candidate>,
    other_over: u64,
    other_rest: u64,
    below: u64,
    total: u64,
    visited: u64,
    vanished: u64,
    links: u64,
    memory: u64,
    halted: Option<Outcome>,
    done: bool,
    current: Option<String>,
}

fn safety_str(s: Safety) -> &'static str {
    match s {
        Safety::Rebuildable => "rebuildable",
        Safety::ReviewFirst => "review-first",
        Safety::NotReclaimable => "not-reclaimable",
    }
}
fn newer(a: Option<i64>, b: Option<i64>) -> Option<i64> {
    a.max(b)
}
fn plural(n: u64) -> String {
    format!("{n} file{}", if n == 1 { "" } else { "s" })
}
fn offer(list: &mut Vec<Candidate>, cap: usize, cand: Candidate, rest: &mut u64) {
    list.push(cand);
    list.sort_by(|a, b| b.bytes.cmp(&a.bytes).then_with(|| a.path.cmp(&b.path)));
    if list.len() > cap {
        if let Some(evicted) = list.pop() {
            *rest += evicted.bytes;
        }
    }
}

/// The last entry of a list that was cut at [`MAX_NOTES`].
pub fn notes_cut_marker() -> NotMeasured {
    NotMeasured {
        path: String::new(),
        kind: Kind::Limit.as_str().into(),
        reason: "More than 999 folders were not measured; the rest are not listed.".into(),
        affects_completeness: true,
    }
}

impl HomeWalk {
    /// Reads the home root. An error here is an error, not "vanished".
    pub fn start(cfg: WalkConfig, fs: &dyn Fs) -> Result<Self, String> {
        let stat = fs
            .lstat(&cfg.home)
            .map_err(|e| format!("The home folder could not be read: {e}"))?;
        if stat.kind != StatKind::Dir {
            return Err("The home folder is not a folder.".into());
        }
        let listing = fs
            .list_dir(&cfg.home)
            .map_err(|e| format!("The home folder could not be listed: {e}"))?;
        let os = cfg.os;
        let key = |rel: &str| component_key(os, &cfg.home.join(rel));
        let managed: Vec<Managed> = cfg
            .rules
            .managed
            .iter()
            .map(|m| Managed {
                kind: m.kind,
                label: m.label,
                view: m.view,
                paths: vec![],
                bytes: 0,
                open: 0,
                partial: false,
            })
            .collect();
        let mut walk = Self {
            root_volume: stat.volume.clone(),
            managed_by_key: cfg
                .rules
                .managed
                .iter()
                .enumerate()
                .map(|(i, m)| (component_key(os, &m.path), i))
                .collect(),
            rule_by_key: cfg
                .rules
                .rules
                .iter()
                .enumerate()
                .map(|(i, r)| (r.key.clone(), i))
                .collect(),
            protected: PROTECTED_FOLDERS
                .iter()
                .map(|p| (key(p.rel), p.always_excluded))
                .collect(),
            privacy: MAC_PRIVACY_FOLDERS.iter().map(|rel| key(rel)).collect(),
            media_folders: MEDIA_FOLDERS.iter().map(|rel| key(rel)).collect(),
            personal_data_folders: PERSONAL_DATA_FOLDERS.iter().map(|rel| key(rel)).collect(),
            home_depth: component_key(os, &cfg.home).len(),
            frames: vec![],
            rows: vec![],
            managed,
            seen_dirs: HashSet::from([stat.identity]),
            hard: HashSet::new(),
            notes: vec![],
            note_total: 0,
            note_incomplete: 0,
            pruned: vec![],
            large: vec![],
            large_over: 0,
            large_rest: 0,
            other: vec![],
            other_over: 0,
            other_rest: 0,
            below: 0,
            total: 0,
            visited: 0,
            vanished: 0,
            links: 0,
            memory: 0,
            halted: None,
            done: false,
            current: None,
            cfg,
        };
        let home = walk.cfg.home.clone();
        let (owner, row, managed, child_rows) = walk.root_owner(&home);
        walk.push_listing(home, listing, owner, row, managed, child_rows);
        Ok(walk)
    }

    /// A root that is itself a rule path (the Recycle Bin) belongs to that rule.
    fn root_owner(&mut self, root: &Path) -> (Owner, Option<usize>, Option<usize>, bool) {
        let key = component_key(self.cfg.os, root);
        if let Some(&i) = self.rule_by_key.get(&key) {
            let rule = &self.cfg.rules.rules[i];
            let (category, safety) = (rule.category.clone(), rule.safety);
            let r = self.new_row(category, safety, root);
            return (Owner::Row(r), Some(r), None, false);
        }
        (Owner::None, None, None, false)
    }

    /// Directories skipped because the inventory already measures them.
    pub fn pruned(&self) -> &[String] {
        &self.pruned
    }
    pub fn visited(&self) -> u64 {
        self.visited
    }
    pub fn current_path(&self) -> Option<&str> {
        self.current.as_deref()
    }

    pub fn batch(
        &mut self,
        fs: &dyn Fs,
        steps: usize,
        time: Duration,
        stop: &AtomicBool,
    ) -> Outcome {
        let started = Instant::now();
        let mut taken = 0usize;
        loop {
            if stop.load(Ordering::Relaxed) {
                return Outcome::Canceled;
            }
            if let Some(halt) = self.halted {
                return halt;
            }
            if self.frames.is_empty() {
                self.done = true;
                return Outcome::Done;
            }
            if taken >= steps || started.elapsed() >= time {
                return Outcome::Paused;
            }
            self.step(fs);
            taken += 1;
        }
    }

    /// Records a note and, when what it describes leaves bytes unmeasured under
    /// the folder being read, marks that folder partial. Another volume or a
    /// protected folder is an exclusion for the scan's totals, but a folder that
    /// holds one was not measured in full either. A cloud placeholder has no
    /// bytes here, so nothing of the folder is missing.
    fn note(&mut self, path: &Path, kind: Kind, reason: impl Into<String>) {
        if kind != Kind::CloudPlaceholder {
            if let Some(frame) = self.frames.last_mut() {
                frame.incomplete = true;
            }
        }
        self.push_note(path, kind, reason);
    }

    fn push_note(&mut self, path: &Path, kind: Kind, reason: impl Into<String>) {
        let reason = reason.into();
        self.note_total += 1;
        self.note_incomplete += u64::from(kind.affects_completeness());
        self.memory += (path.as_os_str().len() + reason.len() + 64) as u64;
        if self.notes.len() < MAX_NOTES - 1 {
            self.notes.push(NotMeasured {
                path: path.display().to_string(),
                kind: kind.as_str().into(),
                reason,
                affects_completeness: kind.affects_completeness(),
            });
        } else if self.notes.len() == MAX_NOTES - 1 {
            self.notes.push(notes_cut_marker());
        }
    }

    /// Enters a listed folder. The note about a listing that was cut short goes
    /// under the folder itself, so its row reads as partly measured.
    fn push_listing(
        &mut self,
        path: PathBuf,
        listing: Listing,
        owner: Owner,
        row: Option<usize>,
        managed: Option<usize>,
        child_rows: bool,
    ) {
        let cut = listing.cut_short.map(|e| (path.clone(), e));
        if self.push_frame(path, listing.entries, owner, row, managed, child_rows) {
            if let Some((path, e)) = cut {
                self.note(
                    &path,
                    Kind::Unreadable,
                    format!("Only part of this folder could be listed: {e}"),
                );
            }
        }
    }

    fn push_frame(
        &mut self,
        path: PathBuf,
        entries: Vec<Entry>,
        owner: Owner,
        row: Option<usize>,
        managed: Option<usize>,
        child_rows: bool,
    ) -> bool {
        let mem = path.as_os_str().len() as u64
            + 160
            + entries
                .iter()
                .map(|e| e.name.len() as u64 + 40)
                .sum::<u64>();
        if self.memory + mem > self.cfg.limits.memory {
            self.halted = Some(Outcome::MemoryLimit);
            self.note(
                &path,
                Kind::NotReached,
                "Stopped because the scan reached its memory limit.",
            );
            return false;
        }
        self.memory += mem;
        if let Some(r) = row {
            self.rows[r].open = true;
        }
        if let Some(m) = managed {
            self.managed[m].open += 1;
            self.managed[m].paths.push(path.display().to_string());
        }
        self.frames.push(Frame {
            path,
            entries,
            next: 0,
            owner,
            row,
            managed,
            child_rows,
            un: 0,
            shares: false,
            qualified: false,
            cloud_files: 0,
            dataless_files: 0,
            modified: None,
            mem,
            incomplete: false,
        });
        true
    }

    fn step(&mut self, fs: &dyn Fs) {
        let top = self.frames.len() - 1;
        let frame = &mut self.frames[top];
        if frame.next >= frame.entries.len() {
            self.pop();
            return;
        }
        let entry = &frame.entries[frame.next];
        let (name, hint) = (entry.name.clone(), entry.hint);
        frame.next += 1;
        let path = frame.path.join(&name);
        self.visited += 1;
        self.current = Some(path.display().to_string());
        if self.classify_hint(&path, hint, top) {
            return;
        }
        let stat = match fs.lstat(&path) {
            Ok(stat) => stat,
            Err(e) => return self.entry_error(&path, &e, "could not be read"),
        };
        match stat.kind {
            StatKind::Symlink => self.links += 1,
            StatKind::Dir if stat.reparse => self.note(
                &path,
                Kind::Unreadable,
                "Changed into a reparse point after it was listed; not entered.",
            ),
            StatKind::Dir => self.enter_dir(fs, path, &stat, top),
            StatKind::File => self.count_file(&path, &stat, top),
            StatKind::Other => {}
        }
    }

    /// The Windows hint table. Returns true when the entry is settled without
    /// opening it. All zero on Unix, so it falls through.
    fn classify_hint(&mut self, path: &Path, hint: Hint, top: usize) -> bool {
        let a = hint.attrs;
        if hint.name_surrogate {
            self.links += 1;
            return true;
        }
        if a & RECALL_ON_OPEN != 0 {
            self.note(
                path,
                Kind::CloudPlaceholder,
                "Not stored on this computer (cloud placeholder); not opened.",
            );
            return true;
        }
        let dir = a & DIRECTORY != 0;
        if dir && a & (RECALL_ON_DATA_ACCESS | REPARSE_POINT) != 0 {
            let reason = if a & RECALL_ON_DATA_ACCESS != 0 {
                "Partly stored in the cloud. Headstate does not open it, so nothing is downloaded."
            } else {
                "A Windows reparse folder (for example a cloud-sync folder); not entered."
            };
            self.note(path, Kind::CloudFolder, reason);
            return true;
        }
        if !dir && a & (RECALL_ON_DATA_ACCESS | OFFLINE) != 0 {
            self.frames[top].cloud_files += 1;
            return true;
        }
        false
    }

    fn entry_error(&mut self, path: &Path, e: &io::Error, what: &str) {
        match e.kind() {
            io::ErrorKind::NotFound => self.vanished += 1,
            io::ErrorKind::PermissionDenied => self.permission(path),
            _ => self.note(path, Kind::Unreadable, format!("{what}: {e}")),
        }
    }

    fn permission(&mut self, path: &Path) {
        if self.cfg.os == Os::Macos {
            let key = component_key(self.cfg.os, path);
            if self.privacy.contains(&key) {
                return self.note(path, Kind::Protected, "macOS protects this folder; Headstate cannot read it without Full Disk Access.");
            }
            let opted_in_folder = self.cfg.opt_in
                && self
                    .protected
                    .iter()
                    .any(|(k, _)| *k == component_key(self.cfg.os, path));
            let reason = if opted_in_folder {
                "Permission denied. Allow Headstate under System Settings › Privacy & Security › Files and Folders."
            } else {
                "Permission denied."
            };
            self.note(path, Kind::Denied, reason);
        } else {
            self.note(path, Kind::Permission, "Permission denied.");
        }
    }

    fn count_file(&mut self, path: &Path, stat: &Stat, top: usize) {
        if stat.dataless && self.cfg.os == Os::Macos {
            self.frames[top].dataless_files += 1;
            return;
        }
        if stat.volume != self.root_volume {
            return self.note(
                path,
                Kind::OtherVolume,
                "This file is on another filesystem; it is not measured.",
            );
        }
        let Some(bytes) = stat.allocated else {
            return self.note(path, Kind::Unreadable, "The size on disk is not available.");
        };
        let shares = stat.links > 1;
        if shares {
            self.memory += stat.identity.len() as u64 + 48;
            if !self.hard.insert(stat.identity.clone()) {
                match self.frames[top].owner {
                    Owner::Row(r) => self.rows[r].shares = true,
                    Owner::None => self.frames[top].shares = true,
                    Owner::Managed(_) => {}
                }
                return;
            }
        }
        self.total += bytes;
        let owner = self.frames[top].owner;
        match owner {
            Owner::Row(r) => {
                let row = &mut self.rows[r];
                row.bytes += bytes;
                row.items += 1;
                row.shares |= shares;
                row.modified = newer(row.modified, stat.modified);
            }
            Owner::Managed(m) => self.managed[m].bytes += bytes,
            Owner::None if bytes >= self.cfg.limits.large_file => {
                self.large_over += 1;
                self.frames[top].qualified = true;
                self.memory += path.as_os_str().len() as u64 + 80;
                let cand = Candidate {
                    path: path.display().to_string(),
                    bytes,
                    modified: stat.modified,
                    partial: false,
                    shares,
                    rest_of_folder: false,
                };
                offer(
                    &mut self.large,
                    self.cfg.limits.large_top,
                    cand,
                    &mut self.large_rest,
                );
            }
            Owner::None => {
                let frame = &mut self.frames[top];
                frame.un += bytes;
                frame.shares |= shares;
                frame.modified = newer(frame.modified, stat.modified);
            }
        }
    }

    fn protected_check(&mut self, path: &Path) -> bool {
        if self.cfg.os != Os::Macos {
            return false;
        }
        let key = component_key(self.cfg.os, path);
        let Some(&(_, always)) = self.protected.iter().find(|(k, _)| *k == key) else {
            return false;
        };
        if !self.cfg.opt_in {
            self.note(
                path,
                Kind::Protected,
                "macOS protects this folder; Headstate does not open it.",
            );
        } else if always {
            self.note(
                path,
                Kind::OutOfScope,
                "Other apps' data and iCloud sync folders are not measured.",
            );
        } else {
            return false;
        }
        true
    }

    /// A Photos, TV or Music library (a package, or a folder that holds one), or
    /// the Contacts, Calendars and Reminders stores. Opening one asks for its own
    /// permission, which the folder opt-in does not cover, so it is left alone
    /// whether or not the opt-in is on.
    fn own_permission_check(&mut self, path: &Path) -> bool {
        if self.cfg.os != Os::Macos {
            return false;
        }
        let key = component_key(self.cfg.os, path);
        let reason = if is_media_library(path) || self.media_folders.contains(&key) {
            "macOS protects this media library; Headstate does not open it."
        } else if self.personal_data_folders.contains(&key) {
            "macOS protects this folder; Headstate does not open it."
        } else {
            return false;
        };
        self.note(path, Kind::Protected, reason);
        true
    }

    fn enter_dir(&mut self, fs: &dyn Fs, path: PathBuf, stat: &Stat, top: usize) {
        if stat.volume != self.root_volume {
            return self.note(
                &path,
                Kind::OtherVolume,
                "Another filesystem begins here; it is not measured.",
            );
        }
        self.memory += stat.identity.len() as u64 + 48;
        if !self.seen_dirs.insert(stat.identity.clone()) {
            return self.note(
                &path,
                Kind::SameFolder,
                "This folder has the same identity as one already measured, so it was taken as the same folder and not counted again.",
            );
        }
        if stat.dataless && self.cfg.os == Os::Macos {
            return self.note(
                &path,
                Kind::CloudPlaceholder,
                "Not downloaded from the cloud; not opened.",
            );
        }
        if self.protected_check(&path) || self.own_permission_check(&path) {
            return;
        }
        if self.cfg.prune.contains(&stat.identity) {
            self.pruned.push(path.display().to_string());
            self.frames[top].qualified = true;
            return;
        }
        if self.frames.len() >= self.cfg.limits.depth {
            return self.note(&path, Kind::Limit, "Too deeply nested to measure.");
        }
        let listing = match fs.list_dir(&path) {
            Ok(listing) => listing,
            Err(e) => return self.entry_error(&path, &e, "could not be listed"),
        };
        let (owner, row, managed, child_rows) = self.owner_for(&path, top);
        self.push_listing(path, listing, owner, row, managed, child_rows);
    }

    /// (owner, row created here, managed slot, children get their own rows)
    fn owner_for(
        &mut self,
        path: &Path,
        top: usize,
    ) -> (Owner, Option<usize>, Option<usize>, bool) {
        let key = component_key(self.cfg.os, path);
        if let Some(&m) = self.managed_by_key.get(&key) {
            return (Owner::Managed(m), None, Some(m), false);
        }
        if let Some(&i) = self.rule_by_key.get(&key) {
            let rule = &self.cfg.rules.rules[i];
            let (category, safety) = (rule.category.clone(), rule.safety);
            let child_rows = CHILD_ROWS.contains(&category.as_str());
            let r = self.new_row(category, safety, path);
            return (Owner::Row(r), Some(r), None, child_rows);
        }
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        // A manifest proves a build folder only in a project. Inside an area
        // that already has an owner (a container image, an agent worktree) or an
        // app's own folder, no build brings it back.
        let may_be_project =
            self.frames[top].owner == Owner::None && !self.in_application_folder(&key);
        if let Some(parent) = path.parent().filter(|_| may_be_project) {
            if (self.cfg.manifest)(parent, &name).is_some() {
                let r = self.new_row("build-output".into(), Safety::Rebuildable, path);
                return (Owner::Row(r), Some(r), None, false);
            }
        }
        let parent = &self.frames[top];
        if parent.child_rows {
            if let Some(pr) = parent.row {
                let (category, safety) = (self.rows[pr].category.clone(), self.rows[pr].safety);
                let r = self.new_row(category, safety, path);
                return (Owner::Row(r), Some(r), None, false);
            }
        }
        (parent.owner, None, None, false)
    }

    /// Whether the folder that holds `key` is where installed apps keep their
    /// files, judged by the first name under home. A build folder directly in
    /// home has no such name.
    fn in_application_folder(&self, key: &[String]) -> bool {
        let Some([first, _, ..]) = key.get(self.home_depth..) else {
            return false;
        };
        first.starts_with('.')
            || match self.cfg.os {
                Os::Macos => first == "library" || first == "applications",
                Os::Windows => first == "appdata",
                Os::Linux => false,
            }
    }

    fn new_row(&mut self, category: String, safety: Safety, path: &Path) -> usize {
        self.memory += path.as_os_str().len() as u64 + 120;
        self.rows.push(Row {
            category,
            safety,
            path: path.to_path_buf(),
            bytes: 0,
            items: 0,
            modified: None,
            shares: false,
            open: true,
            partial: false,
        });
        self.rows.len() - 1
    }

    fn pop(&mut self) {
        let Some(frame) = self.frames.pop() else {
            return;
        };
        self.memory = self.memory.saturating_sub(frame.mem);
        let incomplete = frame.incomplete || frame.cloud_files > 0;
        if frame.cloud_files > 0 {
            let reason = format!(
                "{} partly stored in the cloud; not opened.",
                plural(frame.cloud_files)
            );
            self.push_note(&frame.path, Kind::CloudFile, reason);
        }
        if frame.dataless_files > 0 {
            let reason = format!(
                "{} not downloaded from the cloud.",
                plural(frame.dataless_files)
            );
            self.push_note(&frame.path, Kind::CloudPlaceholder, reason);
        }
        if let Some(r) = frame.row {
            self.rows[r].open = false;
            self.rows[r].partial |= incomplete;
        }
        if let Some(m) = frame.managed {
            self.managed[m].open -= 1;
            self.managed[m].partial |= incomplete;
        }
        let owned = match frame.owner {
            Owner::None => 0,
            Owner::Row(r) => self.rows[r].bytes,
            Owner::Managed(m) => self.managed[m].bytes,
        };
        let (mut un, mut qualified, mut shares) = (frame.un, frame.qualified, frame.shares);
        let is_root = self.frames.is_empty();
        // `un` never holds bytes that another row holds, so what is left beside
        // a listed subfolder is a row too, not something to lose sight of.
        if frame.owner == Owner::None && !is_root && un >= self.cfg.limits.other_folder {
            self.other_over += 1;
            self.memory += frame.path.as_os_str().len() as u64 + 80;
            let cand = Candidate {
                path: frame.path.display().to_string(),
                bytes: un,
                modified: frame.modified,
                partial: incomplete,
                shares,
                rest_of_folder: qualified,
            };
            offer(
                &mut self.other,
                self.cfg.limits.other_top,
                cand,
                &mut self.other_rest,
            );
            un = 0;
            shares = false;
            qualified = true;
        }
        match self.frames.last_mut() {
            Some(parent) => {
                parent.un += un;
                parent.shares |= shares;
                parent.qualified |= qualified || owned > 0;
                parent.modified = newer(parent.modified, frame.modified);
                // What is unmeasured below a folder is unmeasured in whatever
                // row or Other-folders candidate that folder's bytes belong to.
                if parent.owner == frame.owner {
                    parent.incomplete |= incomplete;
                }
            }
            None => self.below += un,
        }
    }

    /// A snapshot of what has been measured. `running` is true for the live
    /// view, where open rows are still being measured rather than cut short.
    pub fn findings(&self, running: bool) -> Findings {
        let open_state = if running { "measuring" } else { "partial" };
        let mut notes = self.notes.clone();
        let mut below = self.below;
        let (mut total, mut incomplete) = (self.note_total, self.note_incomplete);
        for frame in &self.frames {
            below += frame.un;
            if !running {
                notes.push(NotMeasured {
                    path: frame.path.display().to_string(),
                    kind: Kind::NotReached.as_str().into(),
                    reason: "Not reached before the scan stopped.".into(),
                    affects_completeness: true,
                });
                total += 1;
                incomplete += 1;
            }
            for (count, kind, text) in [
                (
                    frame.cloud_files,
                    Kind::CloudFile,
                    "partly stored in the cloud; not opened.",
                ),
                (
                    frame.dataless_files,
                    Kind::CloudPlaceholder,
                    "not downloaded from the cloud.",
                ),
            ] {
                if count > 0 {
                    notes.push(NotMeasured {
                        path: frame.path.display().to_string(),
                        kind: kind.as_str().into(),
                        reason: format!("{} {text}", plural(count)),
                        affects_completeness: kind.affects_completeness(),
                    });
                    total += 1;
                    incomplete += u64::from(kind.affects_completeness());
                }
            }
        }
        let complete =
            self.done && self.halted.is_none() && !notes.iter().any(|n| n.affects_completeness);
        Findings {
            visited: self.visited,
            vanished: self.vanished,
            measured: self.total.to_string(),
            measured_complete: complete,
            categories: self.categories(open_state),
            other_folders: self.ranked(&self.other, self.other_over, self.other_rest),
            large_files: self.ranked(&self.large, self.large_over, self.large_rest),
            below_threshold: below.to_string(),
            managed: self.managed_rows(),
            not_measured: notes,
            not_measured_total: Some(total),
            not_measured_incomplete: Some(incomplete),
            links_skipped: self.links,
            thresholds: Thresholds {
                large_file: self.cfg.limits.large_file.to_string(),
                other_folder: self.cfg.limits.other_folder.to_string(),
                large_files_top: self.cfg.limits.large_top as u32,
                other_folders_top: self.cfg.limits.other_top as u32,
            },
        }
    }

    fn ranked(&self, list: &[Candidate], over: u64, rest: u64) -> Ranked {
        let done = self.done;
        Ranked {
            rows: list
                .iter()
                .map(|c| PathRow {
                    path: c.path.clone(),
                    allocated: Some(c.bytes.to_string()),
                    state: if done && !c.partial {
                        "complete"
                    } else {
                        "partial"
                    }
                    .into(),
                    items: 0,
                    modified: c.modified,
                    shares_hard_links: c.shares,
                    rest_of_folder: c.rest_of_folder,
                })
                .collect(),
            over_threshold: over,
            over_threshold_exact: self.done && self.halted.is_none(),
            rest: rest.to_string(),
        }
    }

    fn categories(&self, open_state: &str) -> Vec<HomeCategory> {
        let mut out: Vec<HomeCategory> = vec![];
        for def in &self.cfg.rules.categories {
            let mut rows: Vec<(&Row, Option<String>)> = self
                .rows
                .iter()
                .filter(|r| r.category == def.id && (r.bytes > 0 || r.open || r.partial))
                .map(|r| (r, PathRow::allocated_after(r.bytes, !r.open && !r.partial)))
                .collect();
            if rows.is_empty() {
                continue;
            }
            rows.sort_by(|a, b| {
                b.0.bytes
                    .cmp(&a.0.bytes)
                    .then_with(|| a.0.path.cmp(&b.0.path))
            });
            let known: Vec<u64> = rows
                .iter()
                .filter_map(|(r, a)| a.as_ref().map(|_| r.bytes))
                .collect();
            let state = if rows.iter().any(|(r, _)| r.open) {
                open_state
            } else if rows.iter().any(|(r, _)| r.partial) {
                "partial"
            } else {
                "complete"
            };
            // A category is as safe as its least safe row.
            let safety = rows
                .iter()
                .map(|(r, _)| r.safety)
                .max_by_key(|s| match s {
                    Safety::Rebuildable => 0,
                    Safety::ReviewFirst => 1,
                    Safety::NotReclaimable => 2,
                })
                .unwrap_or(Safety::ReviewFirst);
            out.push(HomeCategory {
                id: def.id.into(),
                name: def.name.into(),
                safety: safety_str(safety).into(),
                allocated: (!known.is_empty()).then(|| known.iter().sum::<u64>().to_string()),
                state: state.into(),
                paths_total: rows.len() as u64,
                paths: rows
                    .iter()
                    .take(PATHS_PER_CATEGORY)
                    .map(|(r, allocated)| PathRow {
                        path: r.path.display().to_string(),
                        allocated: allocated.clone(),
                        state: if r.open {
                            open_state
                        } else if r.partial {
                            "partial"
                        } else {
                            "complete"
                        }
                        .into(),
                        items: r.items,
                        modified: r.modified,
                        shares_hard_links: r.shares,
                        rest_of_folder: false,
                    })
                    .collect(),
                facts: def.facts.clone(),
                guidance: def.guidance.clone(),
            });
        }
        out.sort_by(|a, b| {
            let size =
                |c: &HomeCategory| c.allocated.as_deref().and_then(|s| s.parse::<u64>().ok());
            size(b).cmp(&size(a)).then_with(|| a.name.cmp(&b.name))
        });
        out
    }

    fn managed_rows(&self) -> Vec<ManagedRow> {
        let mut out: Vec<ManagedRow> = vec![];
        for m in self.managed.iter().filter(|m| !m.paths.is_empty()) {
            if let Some(row) = out.iter_mut().find(|r| r.kind == m.kind) {
                row.paths.extend(m.paths.iter().cloned());
                let sum = row
                    .allocated
                    .as_deref()
                    .and_then(|s| s.parse::<u64>().ok())
                    .unwrap_or(0)
                    + m.bytes;
                row.allocated = Some(sum.to_string());
                row.complete &= m.open == 0 && !m.partial;
                continue;
            }
            out.push(ManagedRow {
                kind: m.kind.into(),
                label: m.label.into(),
                paths: m.paths.clone(),
                source: "home".into(),
                allocated: PathRow::allocated_after(m.bytes, m.open == 0 && !m.partial),
                complete: m.open == 0 && !m.partial,
                view: m.view.map(Into::into),
                reason: None,
            });
        }
        out
    }
}

/// The production filesystem.
pub struct RealFs;
impl Fs for RealFs {
    fn lstat(&self, path: &Path) -> io::Result<Stat> {
        let md = std::fs::symlink_metadata(path)?;
        let ft = md.file_type();
        let kind = if ft.is_symlink() {
            StatKind::Symlink
        } else if ft.is_dir() {
            StatKind::Dir
        } else if ft.is_file() {
            StatKind::File
        } else {
            StatKind::Other
        };
        if kind == StatKind::Symlink || kind == StatKind::Other {
            return Ok(Stat {
                kind,
                identity: String::new(),
                volume: String::new(),
                allocated: None,
                links: 1,
                modified: None,
                dataless: false,
                reparse: false,
            });
        }
        let facts = super::super::platform::file_facts_io(path, &md)?;
        let modified = md
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .and_then(|d| i64::try_from(d.as_secs()).ok());
        Ok(Stat {
            kind,
            identity: super::super::platform::walk_identity(facts.identity, &md),
            volume: facts.volume,
            allocated: facts.allocated,
            links: facts.links,
            modified,
            dataless: dataless(&md),
            reparse: reparse(&md),
        })
    }
    fn list_dir(&self, path: &Path) -> io::Result<Listing> {
        collect_listing(std::fs::read_dir(path)?.map(|entry| {
            let entry = entry?;
            Ok(Entry {
                name: entry.file_name(),
                hint: hint_of(&entry)?,
            })
        }))
    }
}
#[cfg(windows)]
fn hint_of(entry: &std::fs::DirEntry) -> io::Result<Hint> {
    use std::os::windows::fs::MetadataExt;
    // Both come from the find data captured while listing; no handle is opened.
    Ok(Hint {
        attrs: entry.metadata()?.file_attributes(),
        name_surrogate: entry.file_type()?.is_symlink(),
    })
}
#[cfg(not(windows))]
fn hint_of(_entry: &std::fs::DirEntry) -> io::Result<Hint> {
    Ok(Hint::default())
}
#[cfg(target_os = "macos")]
fn dataless(md: &std::fs::Metadata) -> bool {
    use std::os::macos::fs::MetadataExt;
    const SF_DATALESS: u32 = 0x4000_0000;
    md.st_flags() & SF_DATALESS != 0
}
#[cfg(not(target_os = "macos"))]
fn dataless(_md: &std::fs::Metadata) -> bool {
    false
}
#[cfg(windows)]
fn reparse(md: &std::fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    md.file_attributes() & REPARSE_POINT != 0
}
#[cfg(not(windows))]
fn reparse(_md: &std::fs::Metadata) -> bool {
    false
}
