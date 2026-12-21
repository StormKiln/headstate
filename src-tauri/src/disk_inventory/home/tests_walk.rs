use super::model::*;
use super::rules::{rules, Os};
use super::walk::*;
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    ffi::OsString,
    io,
    path::{Path, PathBuf},
    sync::{atomic::AtomicBool, Mutex},
    time::Duration,
};

const RECALL_ON_OPEN: u32 = 0x0004_0000;
const RECALL_ON_DATA_ACCESS: u32 = 0x0040_0000;
const OFFLINE: u32 = 0x1000;
const DIR: u32 = 0x10;
const REPARSE: u32 = 0x400;

#[derive(Clone)]
pub(super) enum Node {
    Dir,
    File { size: u64, links: u64 },
    Link,
}
#[derive(Default)]
pub(super) struct FakeFs {
    pub(super) nodes: BTreeMap<PathBuf, Node>,
    children: BTreeMap<PathBuf, Vec<(OsString, Hint)>>,
    lstat_err: HashMap<PathBuf, io::ErrorKind>,
    list_err: HashMap<PathBuf, io::ErrorKind>,
    cut_short: HashMap<PathBuf, (usize, io::ErrorKind)>,
    identity: HashMap<PathBuf, String>,
    volume: HashMap<PathBuf, String>,
    dataless: HashSet<PathBuf>,
    reparse: HashSet<PathBuf>,
    lstats: Mutex<Vec<PathBuf>>,
    lists: Mutex<Vec<PathBuf>>,
}
pub(super) fn p(rel: &str) -> PathBuf {
    Path::new("/h").join(rel)
}
/// How the walker shows `rel`, and the fake's default identity for it. The
/// walker joins one name at a time, so the separator is the platform's own.
pub(super) fn shown(rel: &str) -> String {
    rel.split('/')
        .fold(PathBuf::from("/h"), |path, name| path.join(name))
        .display()
        .to_string()
}
impl FakeFs {
    pub(super) fn new() -> Self {
        let mut f = Self::default();
        f.nodes.insert(PathBuf::from("/h"), Node::Dir);
        f
    }
    fn attach(&mut self, rel: &str, node: Node, hint: Hint) {
        let path = p(rel);
        if let Some(parent) = path.parent() {
            if !self.nodes.contains_key(parent) {
                let rel_parent = parent
                    .strip_prefix("/h")
                    .unwrap()
                    .to_string_lossy()
                    .into_owned();
                self.attach(&rel_parent, Node::Dir, Hint::default());
            }
            self.children
                .entry(parent.to_path_buf())
                .or_default()
                .push((path.file_name().unwrap().to_owned(), hint));
        }
        self.nodes.insert(path, node);
    }
    pub(super) fn dir(mut self, rel: &str) -> Self {
        self.attach(rel, Node::Dir, Hint::default());
        self
    }
    pub(super) fn file(mut self, rel: &str, size: u64) -> Self {
        self.attach(rel, Node::File { size, links: 1 }, Hint::default());
        self
    }
    pub(super) fn linked(mut self, rel: &str, size: u64, id: &str) -> Self {
        self.attach(rel, Node::File { size, links: 2 }, Hint::default());
        self.identity.insert(p(rel), id.into());
        self
    }
    pub(super) fn symlink(mut self, rel: &str) -> Self {
        self.attach(rel, Node::Link, Hint::default());
        self
    }
    pub(super) fn hinted(mut self, rel: &str, node_is_dir: bool, attrs: u32, size: u64) -> Self {
        let node = if node_is_dir {
            Node::Dir
        } else {
            Node::File { size, links: 1 }
        };
        self.attach(
            rel,
            node,
            Hint {
                attrs,
                name_surrogate: false,
            },
        );
        self
    }
    pub(super) fn surrogate(mut self, rel: &str) -> Self {
        self.attach(
            rel,
            Node::Dir,
            Hint {
                attrs: DIR | REPARSE,
                name_surrogate: true,
            },
        );
        self
    }
    pub(super) fn lstat_fails(mut self, rel: &str, kind: io::ErrorKind) -> Self {
        self.lstat_err.insert(p(rel), kind);
        self
    }
    pub(super) fn list_fails(mut self, rel: &str, kind: io::ErrorKind) -> Self {
        self.list_err.insert(p(rel), kind);
        self
    }
    /// The listing fails after `after` entries.
    fn list_cut_short(mut self, rel: &str, after: usize, kind: io::ErrorKind) -> Self {
        self.cut_short.insert(p(rel), (after, kind));
        self
    }
    pub(super) fn same_identity(mut self, rel: &str, id: &str) -> Self {
        self.identity.insert(p(rel), id.into());
        self
    }
    pub(super) fn lstat_fails_abs(mut self, path: &str, kind: io::ErrorKind) -> Self {
        self.lstat_err.insert(PathBuf::from(path), kind);
        self
    }
    pub(super) fn on_volume_abs(mut self, path: &str, v: &str) -> Self {
        self.volume.insert(PathBuf::from(path), v.into());
        self
    }
    pub(super) fn on_volume(mut self, rel: &str, v: &str) -> Self {
        self.volume.insert(p(rel), v.into());
        self
    }
    pub(super) fn dataless(mut self, rel: &str) -> Self {
        self.dataless.insert(p(rel));
        self
    }
    pub(super) fn reparse_in_lstat(mut self, rel: &str) -> Self {
        self.reparse.insert(p(rel));
        self
    }
    pub(super) fn lstat_count(&self, rel: &str) -> usize {
        self.lstats
            .lock()
            .unwrap()
            .iter()
            .filter(|x| **x == p(rel))
            .count()
    }
    pub(super) fn list_count(&self, rel: &str) -> usize {
        self.lists
            .lock()
            .unwrap()
            .iter()
            .filter(|x| **x == p(rel))
            .count()
    }
}
impl Fs for FakeFs {
    fn lstat(&self, path: &Path) -> io::Result<Stat> {
        self.lstats.lock().unwrap().push(path.to_path_buf());
        if let Some(kind) = self.lstat_err.get(path) {
            return Err(io::Error::from(*kind));
        }
        let node = self
            .nodes
            .get(path)
            .ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))?;
        let (kind, allocated, links) = match node {
            Node::Dir => (StatKind::Dir, Some(0), 1),
            Node::File { size, links } => (StatKind::File, Some(*size), *links),
            Node::Link => (StatKind::Symlink, Some(0), 1),
        };
        Ok(Stat {
            kind,
            identity: self
                .identity
                .get(path)
                .cloned()
                .unwrap_or_else(|| path.display().to_string()),
            volume: self
                .volume
                .get(path)
                .cloned()
                .unwrap_or_else(|| "v1".into()),
            allocated,
            links,
            modified: Some(100),
            dataless: self.dataless.contains(path),
            reparse: self.reparse.contains(path),
        })
    }
    fn list_dir(&self, path: &Path) -> io::Result<Listing> {
        self.lists.lock().unwrap().push(path.to_path_buf());
        if let Some(kind) = self.list_err.get(path) {
            return Err(io::Error::from(*kind));
        }
        let entries = self.children.get(path).cloned().unwrap_or_default();
        let cut = self
            .cut_short
            .get(path)
            .map(|(after, kind)| (*after, Err(io::Error::from(*kind))));
        let mut items: Vec<io::Result<Entry>> = entries
            .into_iter()
            .map(|(name, hint)| Ok(Entry { name, hint }))
            .collect();
        if let Some((after, error)) = cut {
            items.insert(after, error);
        }
        collect_listing(items.into_iter())
    }
}

pub(super) fn dir_node() -> Node {
    Node::Dir
}
pub(super) fn link_node() -> Node {
    Node::Link
}
impl FakeFs {
    /// Files directly under an absolute directory outside home.
    pub(super) fn with_tree(mut self, root: &str, files: &[(&str, u64)]) -> Self {
        let root = PathBuf::from(root);
        self.nodes.insert(root.clone(), Node::Dir);
        for (name, size) in files {
            self.nodes.insert(
                root.join(name),
                Node::File {
                    size: *size,
                    links: 1,
                },
            );
            self.children
                .entry(root.clone())
                .or_default()
                .push((OsString::from(name), Hint::default()));
        }
        self
    }
}

fn config(os: Os) -> WalkConfig {
    let mut c = WalkConfig::new(
        os,
        PathBuf::from("/h"),
        rules(os, Path::new("/h"), &BTreeMap::new(), &[]),
    );
    c.limits = Limits {
        large_file: 1000,
        other_folder: 1000,
        large_top: 50,
        other_top: 25,
        ..Limits::default()
    };
    c.manifest = Box::new(|_, _| None);
    c
}
fn run(fs: &FakeFs, c: WalkConfig) -> (HomeWalk, Findings) {
    let mut w = HomeWalk::start(c, fs).unwrap();
    let stop = AtomicBool::new(false);
    let out = w.batch(fs, usize::MAX, Duration::from_secs(60), &stop);
    assert_eq!(out, Outcome::Done);
    let f = w.findings(false);
    (w, f)
}
fn category<'a>(f: &'a Findings, id: &str) -> &'a HomeCategory {
    f.categories
        .iter()
        .find(|c| c.id == id)
        .unwrap_or_else(|| panic!("no category {id}"))
}
fn notes<'a>(f: &'a Findings, kind: &str) -> Vec<&'a NotMeasured> {
    f.not_measured.iter().filter(|n| n.kind == kind).collect()
}
fn num(s: &str) -> u64 {
    s.parse().unwrap()
}
/// The F7 equality: every measured byte is in exactly one term.
fn sum_of_terms(f: &Findings) -> u64 {
    let cat: u64 = f
        .categories
        .iter()
        .filter_map(|c| c.allocated.as_deref())
        .map(num)
        .sum();
    let ranked = |r: &Ranked| {
        r.rows
            .iter()
            .filter_map(|x| x.allocated.as_deref())
            .map(num)
            .sum::<u64>()
            + num(&r.rest)
    };
    let managed: u64 = f
        .managed
        .iter()
        .filter(|m| m.source == "home")
        .filter_map(|m| m.allocated.as_deref())
        .map(num)
        .sum();
    cat + ranked(&f.other_folders) + ranked(&f.large_files) + num(&f.below_threshold) + managed
}

#[test]
fn categories_other_folders_and_large_files_ranked_without_double_counting() {
    let fs = FakeFs::new()
        .file("Library/Caches/Homebrew/a", 3000)
        .file("Library/Caches/Homebrew/b", 500)
        .file("Library/Caches/com.example.app/blob", 700)
        .file("proj/deep/er/data1", 600)
        .file("proj/deep/er/data2", 600)
        .file("proj/big.iso", 5000)
        .file("loose", 40);
    let (_, f) = run(&fs, config(Os::Macos));
    let brew = category(&f, "developer-caches");
    assert_eq!(brew.allocated.as_deref(), Some("3500"));
    assert_eq!(brew.safety, "rebuildable");
    assert_eq!(category(&f, "app-caches").allocated.as_deref(), Some("700"));
    // The deepest unattributed folder over the threshold, not its parent.
    assert_eq!(f.other_folders.rows.len(), 1);
    assert_eq!(f.other_folders.rows[0].path, shown("proj/deep/er"));
    assert_eq!(f.other_folders.rows[0].allocated.as_deref(), Some("1200"));
    // A large file appears once, under Large files only.
    assert_eq!(f.large_files.rows.len(), 1);
    assert_eq!(f.large_files.rows[0].path, shown("proj/big.iso"));
    assert_eq!(f.below_threshold, "40");
    assert_eq!(f.measured, (3500 + 700 + 1200 + 5000 + 40).to_string());
    assert_eq!(sum_of_terms(&f), num(&f.measured));
    assert!(f.measured_complete);
}

#[test]
fn categories_rank_biggest_first_and_ties_break_by_path() {
    let fs = FakeFs::new()
        .file(".npm/_cacache/x", 100)
        .file(".gradle/caches/x", 300)
        .file(".nuget/packages/x", 300)
        .file("go/pkg/mod/x", 200);
    let (_, f) = run(&fs, config(Os::Linux));
    let rows = &category(&f, "developer-caches").paths;
    let order: Vec<_> = rows.iter().map(|r| r.path.clone()).collect();
    assert_eq!(
        order,
        [
            shown(".gradle/caches"),
            shown(".nuget/packages"),
            shown("go/pkg/mod"),
            shown(".npm/_cacache")
        ]
    );
}

#[test]
fn managed_paths_are_checked_before_the_catch_all_and_stay_in_the_equality() {
    let fs = FakeFs::new()
        .file("Library/Caches/pypoetry/virtualenvs/app-x/lib", 900)
        .file("Library/Caches/com.example.app/blob", 100);
    let (_, f) = run(&fs, config(Os::Macos));
    assert_eq!(category(&f, "app-caches").allocated.as_deref(), Some("100"));
    let poetry = f
        .managed
        .iter()
        .find(|m| m.kind == "poetry-virtualenvs")
        .unwrap();
    assert_eq!(
        (poetry.source.as_str(), poetry.allocated.as_deref()),
        ("home", Some("900"))
    );
    assert_eq!(sum_of_terms(&f), 1000);
}

#[test]
fn manifest_backed_build_folders_are_rebuildable_and_others_are_not() {
    let fs = FakeFs::new()
        .file("code/app/target/debug/x", 2000)
        .file("code/other/target/debug/x1", 700)
        .file("code/other/target/debug/x2", 700)
        .file("code/other/target/debug/x3", 700);
    let mut c = config(Os::Linux);
    c.manifest = Box::new(|parent, name| {
        (name == "target" && parent.ends_with("app")).then_some("Cargo output")
    });
    let (_, f) = run(&fs, c);
    let build = category(&f, "build-output");
    assert_eq!(
        (build.allocated.as_deref(), build.safety.as_str()),
        (Some("2000"), "rebuildable")
    );
    assert_eq!(f.other_folders.rows.len(), 1);
    assert_eq!(
        f.other_folders.rows[0].path,
        shown("code/other/target/debug")
    );
}

#[test]
fn pruned_identity_is_not_descended_or_counted() {
    let fs = FakeFs::new().file("repos/a", 9000).file("keep/b", 10);
    let mut c = config(Os::Linux);
    c.prune.insert(shown("repos"));
    let (_, f) = run(&fs, c);
    assert_eq!(f.measured, "10");
    assert_eq!(fs.list_count("repos"), 0);
}

#[test]
fn a_repeated_directory_identity_is_walked_once() {
    let fs = FakeFs::new()
        .file("a/x", 600)
        .file("b/x", 600)
        .same_identity("b", &shown("a"));
    let (_, f) = run(&fs, config(Os::Linux));
    assert_eq!(f.measured, "600");
}

#[test]
fn hard_links_count_once_and_flag_their_row() {
    let fs =
        FakeFs::new()
            .linked(".npm/_cacache/a", 400, "id1")
            .linked(".npm/_cacache/b", 400, "id1");
    let (_, f) = run(&fs, config(Os::Linux));
    let row = &category(&f, "developer-caches").paths[0];
    assert_eq!(row.allocated.as_deref(), Some("400"));
    assert!(row.shares_hard_links);
}

#[test]
fn symlinks_are_counted_as_skipped_not_followed() {
    let fs = FakeFs::new()
        .symlink("link")
        .surrogate("junction")
        .file("x", 5);
    let (_, f) = run(&fs, config(Os::Windows));
    assert_eq!(f.links_skipped, 2);
    assert_eq!(f.measured, "5");
    assert!(f.measured_complete);
    assert_eq!(fs.list_count("junction"), 0);
}

#[test]
fn another_volume_is_noted_and_not_entered() {
    let fs = FakeFs::new().file("mnt/x", 900).on_volume("mnt", "v2");
    let (_, f) = run(&fs, config(Os::Linux));
    assert_eq!(notes(&f, "other-volume").len(), 1);
    assert_eq!(f.measured, "0");
    assert!(f.measured_complete, "another volume is an exclusion");
}

#[test]
fn partly_cloud_dir_makes_scan_incomplete() {
    let fs = FakeFs::new()
        .hinted("OneDrive", true, DIR | RECALL_ON_DATA_ACCESS, 0)
        .file("OneDrive/doc", 1_048_576);
    let (_, f) = run(&fs, config(Os::Windows));
    let n = notes(&f, "cloud-folder");
    assert_eq!(n.len(), 1);
    assert!(n[0].affects_completeness);
    assert!(!f.measured_complete);
    assert_eq!(fs.list_count("OneDrive"), 0);
    assert_eq!(fs.lstat_count("OneDrive"), 0);
}

#[test]
fn recall_on_open_file_is_never_opened() {
    let fs = FakeFs::new().hinted("virtual.bin", false, RECALL_ON_OPEN, 77);
    let (_, f) = run(&fs, config(Os::Windows));
    assert_eq!(fs.lstat_count("virtual.bin"), 0);
    assert_eq!(notes(&f, "cloud-placeholder").len(), 1);
    assert_eq!(f.measured, "0");
}

#[test]
fn recall_on_open_dir_is_excluded_and_complete() {
    let fs = FakeFs::new()
        .hinted("Online", true, DIR | RECALL_ON_OPEN, 0)
        .file("Online/x", 5);
    let (_, f) = run(&fs, config(Os::Windows));
    assert_eq!(fs.list_count("Online"), 0);
    assert_eq!(notes(&f, "cloud-placeholder").len(), 1);
    assert!(f.measured_complete);
}

#[test]
fn reparse_dir_without_recall_bit_is_incomplete() {
    let fs = FakeFs::new().hinted("Odd", true, DIR | REPARSE, 0);
    let (_, f) = run(&fs, config(Os::Windows));
    let n = notes(&f, "cloud-folder");
    assert_eq!(n.len(), 1);
    assert!(n[0].reason.contains("reparse"));
    assert!(!f.measured_complete);
}

#[test]
fn partly_local_files_are_incomplete_with_one_note_per_directory() {
    let fs = FakeFs::new()
        .hinted("d/a", false, RECALL_ON_DATA_ACCESS, 1)
        .hinted("d/b", false, OFFLINE, 1)
        .file("d/c", 5);
    let (_, f) = run(&fs, config(Os::Windows));
    let n = notes(&f, "cloud-file");
    assert_eq!(n.len(), 1);
    assert!(n[0].reason.contains("2 files"));
    assert!(!f.measured_complete);
    assert_eq!((fs.lstat_count("d/a"), fs.lstat_count("d/b")), (0, 0));
}

#[test]
fn a_reparse_file_such_as_dedup_is_measured() {
    let fs = FakeFs::new().hinted("dedup.bin", false, REPARSE, 700);
    let (_, f) = run(&fs, config(Os::Windows));
    assert_eq!(f.measured, "700");
    assert!(f.measured_complete);
}

#[test]
fn a_reparse_directory_seen_only_by_lstat_is_unreadable() {
    let fs = FakeFs::new()
        .file("changed/x", 5)
        .reparse_in_lstat("changed");
    let (_, f) = run(&fs, config(Os::Windows));
    assert_eq!(notes(&f, "unreadable").len(), 1);
    assert!(!f.measured_complete);
}

#[test]
fn vanished_entries_keep_the_scan_complete() {
    let fs = FakeFs::new()
        .file("gone-file", 10)
        .dir("gone-dir")
        .lstat_fails("gone-file", io::ErrorKind::NotFound)
        .list_fails("gone-dir", io::ErrorKind::NotFound)
        .file("kept", 3);
    let (_, f) = run(&fs, config(Os::Linux));
    assert_eq!(f.vanished, 2);
    assert!(f.measured_complete);
    assert!(f.not_measured.is_empty());
    assert_eq!(f.measured, "3");
}

#[test]
fn permission_denied_is_still_denied() {
    let fs = FakeFs::new()
        .dir("locked")
        .list_fails("locked", io::ErrorKind::PermissionDenied)
        .file("ok", 1);
    let (_, f) = run(&fs, config(Os::Linux));
    assert_eq!(f.vanished, 0);
    assert_eq!(notes(&f, "permission").len(), 1);
    assert!(!f.measured_complete);
    let (_, mac) = run(&fs, config(Os::Macos));
    assert_eq!(notes(&mac, "denied").len(), 1);
}

#[test]
fn another_error_is_unreadable_and_the_root_error_is_an_error() {
    let fs = FakeFs::new()
        .dir("weird")
        .list_fails("weird", io::ErrorKind::Other);
    let (_, f) = run(&fs, config(Os::Linux));
    assert_eq!(notes(&f, "unreadable").len(), 1);
    let missing = FakeFs::default();
    assert!(HomeWalk::start(config(Os::Linux), &missing).is_err());
}

#[test]
fn macos_protected_folders_are_not_opened_without_the_opt_in() {
    let fs = FakeFs::new()
        .file("Documents/x", 900)
        .file("Library/Containers/app/x", 900)
        .file("Desktop/x", 900);
    let (_, f) = run(&fs, config(Os::Macos));
    assert_eq!(notes(&f, "protected").len(), 3);
    assert_eq!(
        (
            fs.list_count("Documents"),
            fs.list_count("Library/Containers")
        ),
        (0, 0)
    );
    assert_eq!(f.measured, "0");
    assert!(f.measured_complete, "protected is a scope exclusion");
}

#[test]
fn with_the_opt_in_documents_is_walked_and_containers_stays_out_of_scope() {
    let fs = FakeFs::new()
        .file("Documents/x", 900)
        .file("Library/Containers/app/x", 900);
    let mut c = config(Os::Macos);
    c.opt_in = true;
    let (_, f) = run(&fs, c);
    assert_eq!(f.measured, "900");
    assert_eq!(notes(&f, "protected").len(), 0);
    assert_eq!(notes(&f, "out-of-scope").len(), 1);
    assert_eq!(fs.list_count("Library/Containers"), 0);
}

#[test]
fn macos_media_library_packages_are_never_opened_with_or_without_the_opt_in() {
    let fs = FakeFs::new()
        .file("Pictures/Photos Library.photoslibrary/originals/a", 900)
        .file("Movies/Old.TVLIBRARY/x", 900)
        .file("Music/Music Library.musiclibrary/x", 900)
        .file("Pictures/plain/x", 50);
    for opt_in in [false, true] {
        let mut c = config(Os::Macos);
        c.opt_in = opt_in;
        let (_, f) = run(&fs, c);
        assert_eq!(notes(&f, "protected").len(), 3, "opt_in {opt_in}");
        assert_eq!(f.measured, "50", "opt_in {opt_in}");
        assert!(f.measured_complete, "a scope exclusion, opt_in {opt_in}");
    }
    for rel in [
        "Pictures/Photos Library.photoslibrary",
        "Movies/Old.TVLIBRARY",
        "Music/Music Library.musiclibrary",
    ] {
        assert_eq!(fs.list_count(rel), 0, "{rel}");
    }
}

#[test]
fn macos_library_photos_is_never_opened_with_or_without_the_opt_in() {
    let fs = FakeFs::new()
        .file("Library/Photos/Libraries/x", 900)
        .file("Library/Other/y", 50);
    for opt_in in [false, true] {
        let mut c = config(Os::Macos);
        c.opt_in = opt_in;
        let (_, f) = run(&fs, c);
        assert_eq!(notes(&f, "protected").len(), 1, "opt_in {opt_in}");
        assert_eq!(f.measured, "50", "opt_in {opt_in}");
        assert!(f.measured_complete, "opt_in {opt_in}");
    }
    assert_eq!(fs.list_count("Library/Photos"), 0);
    let (_, linux) = run(&fs, config(Os::Linux));
    assert_eq!(linux.measured, "950", "an ordinary folder off macOS");
}

#[test]
fn macos_music_and_tv_library_folders_are_never_opened_with_or_without_the_opt_in() {
    let fs = FakeFs::new()
        .file("Music/Music/Media.localized/song", 900)
        .file("Movies/TV/Media/show", 900)
        .file("Library/Caches/com.apple.TV/cache", 900)
        .file("Music/Other/x", 50)
        .file("Movies/clip", 7);
    for opt_in in [false, true] {
        let mut c = config(Os::Macos);
        c.opt_in = opt_in;
        let (_, f) = run(&fs, c);
        assert_eq!(notes(&f, "protected").len(), 3, "opt_in {opt_in}");
        assert_eq!(f.measured, "57", "opt_in {opt_in}");
        assert!(f.measured_complete, "a scope exclusion, opt_in {opt_in}");
    }
    for rel in ["Music/Music", "Movies/TV", "Library/Caches/com.apple.TV"] {
        assert_eq!(fs.list_count(rel), 0, "{rel}");
    }
    let (_, linux) = run(&fs, config(Os::Linux));
    assert_eq!(linux.measured, "2757", "ordinary folders off macOS");
}

#[test]
fn a_package_named_like_a_photos_library_is_an_ordinary_folder_off_macos() {
    let fs = FakeFs::new().file("Pictures/Photos Library.photoslibrary/a", 900);
    let (_, f) = run(&fs, config(Os::Linux));
    assert_eq!(f.measured, "900");
    assert_eq!(notes(&f, "protected").len(), 0);
}

#[test]
fn eperm_at_a_privacy_folder_is_an_exclusion_and_elsewhere_is_incomplete() {
    let fs = FakeFs::new()
        .dir("Library/Mail")
        .list_fails("Library/Mail", io::ErrorKind::PermissionDenied);
    let (_, f) = run(&fs, config(Os::Macos));
    assert_eq!(notes(&f, "protected").len(), 1);
    assert!(f.measured_complete);
    let other = FakeFs::new()
        .dir("Library/Weird")
        .list_fails("Library/Weird", io::ErrorKind::PermissionDenied);
    let (_, g) = run(&other, config(Os::Macos));
    assert_eq!(notes(&g, "denied").len(), 1);
    assert!(!g.measured_complete);
}

#[test]
fn dataless_directories_are_not_listed_and_dataless_files_are_noted_once_per_directory() {
    let fs = FakeFs::new()
        .file("iCloud/x", 5)
        .dataless("iCloud")
        .file("d/a", 50)
        .file("d/b", 60)
        .dataless("d/a")
        .dataless("d/b")
        .file("d/c", 7);
    let (_, f) = run(&fs, config(Os::Macos));
    assert_eq!(fs.list_count("iCloud"), 0);
    let n = notes(&f, "cloud-placeholder");
    assert_eq!(n.len(), 2);
    assert!(n.iter().all(|x| !x.affects_completeness));
    assert!(n.iter().any(|x| x.reason.contains("2 files")));
    assert_eq!(f.measured, "7");
}

#[test]
fn every_kind_has_a_declared_completeness() {
    use Kind::*;
    let table = [
        (Protected, false),
        (OtherVolume, false),
        (OutOfScope, false),
        (CloudPlaceholder, false),
        (SameFolder, false),
        (CloudFolder, true),
        (CloudFile, true),
        (Denied, true),
        (Permission, true),
        (Unreadable, true),
        (NotReached, true),
        (Limit, true),
    ];
    for (kind, expected) in table {
        assert_eq!(kind.affects_completeness(), expected, "{kind:?}");
        let exhaustive = match kind {
            Protected | OtherVolume | OutOfScope | CloudPlaceholder | SameFolder | CloudFolder
            | CloudFile | Denied | Permission | Unreadable | NotReached | Limit => true,
        };
        assert!(exhaustive);
    }
    assert_eq!(Kind::ALL.len(), table.len());
}

#[test]
fn no_local_bytes_kind_is_an_exclusion() {
    let exclusions: HashSet<_> = Kind::ALL
        .iter()
        .filter(|k| !k.affects_completeness())
        .map(|k| k.as_str())
        .collect();
    assert_eq!(
        exclusions,
        HashSet::from([
            "protected",
            "other-volume",
            "out-of-scope",
            "cloud-placeholder",
            "same-folder"
        ])
    );
}

#[test]
fn a_cancelled_walk_keeps_what_it_measured_and_lists_what_it_did_not_reach() {
    let mut fs = FakeFs::new();
    for i in 0..20 {
        fs = fs
            .file(&format!(".npm/_cacache/f{i}"), 100)
            .file(&format!("later/g{i}"), 100);
    }
    let mut w = HomeWalk::start(config(Os::Linux), &fs).unwrap();
    let stop = AtomicBool::new(false);
    assert_eq!(
        w.batch(&fs, 10, Duration::from_secs(60), &stop),
        Outcome::Paused
    );
    let f = w.findings(false);
    let row = &category(&f, "developer-caches");
    assert!(row.allocated.is_some());
    assert_eq!(row.state, "partial");
    assert!(!f.measured_complete);
    assert!(notes(&f, "not-reached")
        .iter()
        .all(|n| n.affects_completeness));
    assert!(!notes(&f, "not-reached").is_empty());
    assert_eq!(sum_of_terms(&f), num(&f.measured));
}

#[test]
fn a_row_reached_with_nothing_counted_is_not_measured_never_zero() {
    assert_eq!(PathRow::allocated_after(0, false), None);
    assert_eq!(PathRow::allocated_after(0, true).as_deref(), Some("0"));
    assert_eq!(PathRow::allocated_after(5, false).as_deref(), Some("5"));
    let fs = FakeFs::new()
        .dir(".npm/_cacache")
        .file(".npm/_cacache/big/x", 5)
        .file("aaa", 1);
    let mut w = HomeWalk::start(config(Os::Linux), &fs).unwrap();
    let stop = AtomicBool::new(false);
    // One step reaches the first directory entry only.
    w.batch(&fs, 3, Duration::from_secs(60), &stop);
    let f = w.findings(false);
    for c in &f.categories {
        for r in &c.paths {
            assert_ne!(r.allocated.as_deref(), Some("0"), "{r:?}");
        }
    }
}

#[test]
fn n_batches_give_the_same_result_as_one() {
    let mut fs = FakeFs::new();
    for i in 0..30 {
        fs = fs
            .file(&format!("p{}/q/f{i}", i % 4), 70 + i)
            .file(&format!(".gradle/caches/c{i}"), 20);
    }
    let (_, whole) = run(&fs, config(Os::Linux));
    let mut w = HomeWalk::start(config(Os::Linux), &fs).unwrap();
    let stop = AtomicBool::new(false);
    let mut batches = 0;
    while w.batch(&fs, 7, Duration::from_secs(60), &stop) == Outcome::Paused {
        batches += 1;
    }
    assert!(batches > 3);
    assert_eq!(w.findings(false), whole);
}

#[test]
fn the_memory_budget_ends_the_scan_partial() {
    let mut fs = FakeFs::new();
    for i in 0..50 {
        fs = fs.file(&format!("dir/file-with-a-long-name-{i}"), 10);
    }
    let mut c = config(Os::Linux);
    c.limits.memory = 600;
    let mut w = HomeWalk::start(c, &fs).unwrap();
    let stop = AtomicBool::new(false);
    assert_eq!(
        w.batch(&fs, usize::MAX, Duration::from_secs(60), &stop),
        Outcome::MemoryLimit
    );
    let f = w.findings(false);
    assert!(!f.measured_complete);
    assert!(!notes(&f, "not-reached").is_empty());
}

#[test]
fn the_depth_cap_is_incompleteness() {
    let mut rel = String::new();
    for i in 0..5 {
        rel.push_str(&format!("d{i}/"));
    }
    let fs = FakeFs::new().file(&format!("{rel}f"), 5);
    let mut c = config(Os::Linux);
    c.limits.depth = 3;
    let (_, f) = run(&fs, c);
    assert_eq!(notes(&f, "limit").len(), 1);
    assert!(!f.measured_complete);
}

#[test]
fn cancel_is_reported_and_a_second_stop_is_idempotent() {
    let fs = FakeFs::new().file("a", 1);
    let mut w = HomeWalk::start(config(Os::Linux), &fs).unwrap();
    let stop = AtomicBool::new(true);
    assert_eq!(
        w.batch(&fs, usize::MAX, Duration::from_secs(60), &stop),
        Outcome::Canceled
    );
    assert_eq!(
        w.batch(&fs, usize::MAX, Duration::from_secs(60), &stop),
        Outcome::Canceled
    );
}

#[test]
fn candidate_rows_are_disjoint_and_capped_with_the_rest_kept() {
    let mut fs = FakeFs::new();
    for i in 0..30 {
        fs = fs
            .file(&format!("f{i:02}/a"), 600)
            .file(&format!("f{i:02}/b"), 600 + i);
    }
    let (_, f) = run(&fs, config(Os::Linux));
    assert_eq!(f.other_folders.rows.len(), 25);
    assert_eq!(f.other_folders.over_threshold, 30);
    assert!(f.other_folders.over_threshold_exact);
    assert_ne!(f.other_folders.rest, "0");
    assert_eq!(sum_of_terms(&f), num(&f.measured));
    let mut paths: Vec<_> = f.other_folders.rows.iter().map(|r| &r.path).collect();
    paths.dedup();
    assert_eq!(paths.len(), 25);
}

#[cfg(unix)]
#[test]
fn the_real_filesystem_counts_hard_links_once_skips_symlinks_and_reports_unreadable() {
    crate::test_permissions::skip_unless_chmod_denies!();
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().canonicalize().unwrap();
    std::fs::create_dir_all(home.join("a")).unwrap();
    std::fs::write(home.join("a/f"), vec![1u8; 20_000]).unwrap();
    std::fs::hard_link(home.join("a/f"), home.join("a/g")).unwrap();
    std::os::unix::fs::symlink(home.join("a"), home.join("link")).unwrap();
    std::fs::create_dir_all(home.join("locked")).unwrap();
    std::fs::set_permissions(home.join("locked"), std::fs::Permissions::from_mode(0o000)).unwrap();
    let os = if cfg!(target_os = "macos") {
        Os::Macos
    } else {
        Os::Linux
    };
    let mut c = WalkConfig::new(os, home.clone(), rules(os, &home, &BTreeMap::new(), &[]));
    c.limits = Limits {
        large_file: u64::MAX,
        other_folder: u64::MAX,
        ..Limits::default()
    };
    let mut w = HomeWalk::start(c, &RealFs).unwrap();
    let stop = AtomicBool::new(false);
    assert_eq!(
        w.batch(&RealFs, usize::MAX, Duration::from_secs(30), &stop),
        Outcome::Done
    );
    let f = w.findings(false);
    std::fs::set_permissions(home.join("locked"), std::fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(f.links_skipped, 1);
    let single = std::fs::metadata(home.join("a/f")).unwrap();
    use std::os::unix::fs::MetadataExt;
    assert_eq!(f.measured, (single.blocks() * 512).to_string());
    assert_eq!(f.not_measured.len(), 1, "{:?}", f.not_measured);
    assert!(!f.measured_complete);
    assert_eq!(sum_of_terms(&f), num(&f.measured));
}

fn row_states(f: &Findings, id: &str) -> Vec<(String, String)> {
    category(f, id)
        .paths
        .iter()
        .map(|r| (r.path.clone(), r.state.clone()))
        .collect()
}

#[test]
fn a_denied_folder_inside_a_row_makes_that_row_partial_not_measured_in_full() {
    let fs = FakeFs::new()
        .file(".gradle/caches/ok", 300)
        .dir(".gradle/caches/locked")
        .list_fails(".gradle/caches/locked", io::ErrorKind::PermissionDenied)
        .file(".npm/_cacache/fine", 200);
    let (_, f) = run(&fs, config(Os::Linux));
    let states = row_states(&f, "developer-caches");
    assert!(
        states.contains(&(shown(".gradle/caches"), "partial".into())),
        "{states:?}"
    );
    assert!(
        states.contains(&(shown(".npm/_cacache"), "complete".into())),
        "a sibling row is not affected: {states:?}"
    );
    assert_eq!(category(&f, "developer-caches").state, "partial");
    assert_eq!(
        category(&f, "developer-caches").allocated.as_deref(),
        Some("500"),
        "the floor is still shown"
    );
    assert!(!f.measured_complete);
}

#[test]
fn every_incompleteness_kind_and_another_volume_below_a_row_makes_it_partial() {
    let unreadable = FakeFs::new()
        .file(".gradle/caches/a", 100)
        .dir(".gradle/caches/odd")
        .list_fails(".gradle/caches/odd", io::ErrorKind::Other);
    let other_volume = FakeFs::new()
        .file(".gradle/caches/a", 100)
        .file(".gradle/caches/mnt/x", 5)
        .on_volume(".gradle/caches/mnt", "v2");
    let mut deep = config(Os::Linux);
    deep.limits.depth = 3;
    let too_deep = FakeFs::new()
        .file(".gradle/caches/a", 100)
        .file(".gradle/caches/d/e/f", 5);
    for (name, fs, cfg) in [
        ("unreadable", unreadable, config(Os::Linux)),
        ("other-volume", other_volume, config(Os::Linux)),
        ("too deep", too_deep, deep),
    ] {
        let (_, f) = run(&fs, cfg);
        let states = row_states(&f, "developer-caches");
        assert_eq!(
            states,
            vec![(shown(".gradle/caches"), "partial".to_string())],
            "{name}"
        );
    }
}

#[test]
fn partial_passes_up_through_nested_folders_to_an_other_folders_row() {
    let fs = FakeFs::new()
        .file("proj/a/x", 600)
        .file("proj/a/y", 600)
        .dir("proj/a/locked")
        .list_fails("proj/a/locked", io::ErrorKind::PermissionDenied)
        .file("clean/x", 600)
        .file("clean/y", 600);
    let (_, f) = run(&fs, config(Os::Linux));
    let state = |rel: &str| {
        f.other_folders
            .rows
            .iter()
            .find(|r| r.path == shown(rel))
            .map(|r| r.state.clone())
    };
    assert_eq!(state("proj/a").as_deref(), Some("partial"));
    assert_eq!(state("clean").as_deref(), Some("complete"));
}

#[test]
fn a_cloud_placeholder_below_a_row_does_not_make_it_partial() {
    let fs = FakeFs::new()
        .file("Library/Caches/Homebrew/a", 100)
        .file("Library/Caches/Homebrew/icloud/x", 5)
        .dataless("Library/Caches/Homebrew/icloud");
    let (_, f) = run(&fs, config(Os::Macos));
    assert_eq!(row_states(&f, "developer-caches")[0].1, "complete");
}

#[test]
fn a_nested_build_folder_belongs_to_the_one_above_it() {
    let fs = FakeFs::new()
        .file("proj/node_modules/a", 300)
        .file("proj/node_modules/foo/node_modules/x", 700);
    let mut c = config(Os::Linux);
    c.manifest = Box::new(|_, name| (name == "node_modules").then_some("Node dependencies"));
    let (_, f) = run(&fs, c);
    let build = category(&f, "build-output");
    assert_eq!(build.paths_total, 1, "{:?}", build.paths);
    assert_eq!(build.allocated.as_deref(), Some("1000"));
}

#[test]
fn a_category_takes_the_weakest_safety_of_its_rows() {
    use super::rules::{CategoryDef, Rule, Rules, Safety};
    let def = CategoryDef {
        id: "mixed",
        name: "Mixed",
        facts: vec![],
        guidance: Default::default(),
    };
    let rule = |rel: &str, safety, why: Option<&str>| {
        let path = p(rel);
        Rule {
            category: "mixed".into(),
            key: super::rules::component_key(Os::Linux, &path),
            path,
            safety,
            why_rebuildable: why.map(str::to_string),
        }
    };
    let rules = Rules {
        categories: vec![def],
        rules: vec![
            rule("a", Safety::Rebuildable, Some("tool")),
            rule("b", Safety::ReviewFirst, None),
        ],
        managed: vec![],
    };
    let fs = FakeFs::new().file("a/x", 900).file("b/x", 100);
    let c = WalkConfig::new(Os::Linux, PathBuf::from("/h"), rules);
    let (_, f) = run(&fs, c);
    assert_eq!(
        category(&f, "mixed").safety,
        "review-first",
        "the larger row is rebuildable but the category is not"
    );
}

#[test]
fn a_refused_opted_in_folder_points_at_system_settings() {
    let fs = FakeFs::new()
        .dir("Documents")
        .list_fails("Documents", io::ErrorKind::PermissionDenied);
    let mut c = config(Os::Macos);
    c.opt_in = true;
    let (_, f) = run(&fs, c);
    let n = notes(&f, "denied");
    assert_eq!(n.len(), 1);
    assert!(
        n[0].reason.contains("System Settings") && n[0].reason.contains("Files and Folders"),
        "{}",
        n[0].reason
    );
}

#[test]
fn a_denied_folder_deep_inside_a_row_makes_the_row_partial() {
    // The note lands three folders below the row, so the mark has to travel up.
    let fs = FakeFs::new()
        .file(".gradle/caches/ok", 300)
        .file(".gradle/caches/x/y/data", 50)
        .dir(".gradle/caches/x/y/locked")
        .list_fails(".gradle/caches/x/y/locked", io::ErrorKind::PermissionDenied);
    let (_, f) = run(&fs, config(Os::Linux));
    assert_eq!(
        row_states(&f, "developer-caches"),
        vec![(shown(".gradle/caches"), "partial".to_string())]
    );
}

#[test]
fn a_partial_row_does_not_make_the_folder_around_it_partial() {
    // `proj` is an Other-folders row; `proj/target` is a build row with a denied folder.
    // Each is a different attribution, so the row's gap is not the folder's.
    let fs = FakeFs::new()
        .file("proj/a1", 600)
        .file("proj/a2", 600)
        .file("proj/target/x", 10)
        .dir("proj/target/locked")
        .list_fails("proj/target/locked", io::ErrorKind::PermissionDenied);
    let mut c = config(Os::Linux);
    c.manifest = Box::new(|_, name| (name == "target").then_some("Cargo output"));
    let (_, f) = run(&fs, c);
    assert_eq!(
        row_states(&f, "build-output"),
        vec![(shown("proj/target"), "partial".to_string())]
    );
    let proj = f
        .other_folders
        .rows
        .iter()
        .find(|r| r.path == shown("proj"))
        .expect("proj is an Other folders row");
    assert_eq!(proj.state, "complete");
}

fn any_node_modules(c: &mut WalkConfig) {
    c.manifest = Box::new(|_, name| (name == "node_modules").then_some("Node dependencies"));
}
fn other_row<'a>(f: &'a Findings, rel: &str) -> Option<&'a PathRow> {
    f.other_folders.rows.iter().find(|r| r.path == shown(rel))
}

#[test]
fn a_build_folder_inside_an_owned_area_belongs_to_that_area() {
    let layer = ".local/share/containers/storage/overlay/abc/diff/app/node_modules/x";
    let fs = FakeFs::new()
        .file(".local/share/containers/meta", 10)
        .file(layer, 5000)
        .file(".claude/worktrees/w/src", 7)
        .file(".claude/worktrees/w/node_modules/x", 3000)
        .file("Downloads/proj/node_modules/x", 400);
    let mut c = config(Os::Linux);
    any_node_modules(&mut c);
    let (_, f) = run(&fs, c);
    assert!(
        f.categories.iter().all(|c| c.id != "build-output"),
        "{:?}",
        f.categories
    );
    let vm = category(&f, "vm-images");
    assert_eq!(
        (vm.allocated.as_deref(), vm.safety.as_str()),
        (Some("5010"), "review-first")
    );
    assert_eq!(category(&f, "downloads").allocated.as_deref(), Some("400"));
    let agents = f
        .managed
        .iter()
        .find(|m| m.kind == "agent-worktrees")
        .unwrap();
    assert_eq!(agents.allocated.as_deref(), Some("3007"));
    assert_eq!(sum_of_terms(&f), num(&f.measured));
}

#[test]
fn application_folders_are_never_called_rebuildable() {
    for (os, app) in [
        (Os::Linux, ".vscode/extensions/ms/node_modules"),
        (Os::Macos, ".nvm/versions/node_modules"),
        (Os::Macos, "Library/Application Support/App/node_modules"),
        (Os::Macos, "Applications/App.app/node_modules"),
        (Os::Windows, "AppData/Roaming/App/node_modules"),
    ] {
        let fs = FakeFs::new()
            .file(&format!("{app}/a"), 700)
            .file(&format!("{app}/b"), 700)
            .file("code/app/node_modules/x", 50)
            .file("node_modules/x", 5);
        let mut c = config(os);
        any_node_modules(&mut c);
        let (_, f) = run(&fs, c);
        let build = category(&f, "build-output");
        assert_eq!(
            build.allocated.as_deref(),
            Some("55"),
            "{app}: a project's own folder, and one directly in home, still count"
        );
        assert_eq!(
            other_row(&f, app).and_then(|r| r.allocated.as_deref()),
            Some("1400"),
            "{app} is still findable"
        );
    }
}

#[test]
fn what_is_left_of_a_folder_beside_a_large_subfolder_is_its_own_row() {
    let mut fs = FakeFs::new()
        .file("Movies/show/a", 600)
        .file("Movies/show/b", 600)
        .file("small/deep/a", 600)
        .file("small/deep/b", 600)
        .file("small/loose", 30);
    for i in 0..100 {
        fs = fs.file(&format!("Movies/clip{i:03}"), 900);
    }
    let (_, f) = run(&fs, config(Os::Linux));
    let bytes = |rel: &str| other_row(&f, rel).and_then(|r| r.allocated.as_deref());
    assert_eq!(bytes("Movies"), Some("90000"), "exclusive of Movies/show");
    assert_eq!(bytes("Movies/show"), Some("1200"));
    assert_eq!(f.other_folders.rows[0].path, shown("Movies"), "ranked");
    assert_eq!(bytes("small"), None, "a small remainder is not a row");
    assert_eq!(f.below_threshold, "30");
    assert_eq!(f.other_folders.over_threshold, 3);
    assert_eq!(sum_of_terms(&f), num(&f.measured));
}

#[test]
fn a_folder_that_holds_a_skipped_library_is_not_measured_in_full() {
    let fs = FakeFs::new()
        .file("Pictures/a", 600)
        .file("Pictures/b", 600)
        .file("Pictures/Photos Library.photoslibrary/x", 900_000)
        .file("Library/Caches/Homebrew/x", 10)
        .file("Library/Caches/com.apple.TV/x", 10)
        .file("plain/a", 1000);
    let (_, f) = run(&fs, config(Os::Macos));
    assert_eq!(other_row(&f, "Pictures").unwrap().state, "partial");
    assert_eq!(category(&f, "developer-caches").state, "complete");
    assert!(
        f.measured_complete,
        "a declared exclusion does not make the scan incomplete"
    );
    let scoped = FakeFs::new()
        .file("Library/a", 600)
        .file("Library/b", 600)
        .file("Library/Containers/x", 5);
    let mut c = config(Os::Macos);
    c.opt_in = true;
    let (_, g) = run(&scoped, c);
    assert_eq!(other_row(&g, "Library").unwrap().state, "partial");
}

#[test]
fn macos_contacts_calendars_and_reminders_are_never_opened() {
    let private = [
        "Library/Application Support/AddressBook",
        "Library/Calendars",
        "Library/Reminders",
    ];
    let mut fs = FakeFs::new().file("Library/Application Support/Other/x", 50);
    for rel in private {
        fs = fs.file(&format!("{rel}/x"), 900);
    }
    for opt_in in [false, true] {
        let mut c = config(Os::Macos);
        c.opt_in = opt_in;
        let (_, f) = run(&fs, c);
        let n = notes(&f, "protected");
        assert_eq!(n.len(), 3, "opt_in {opt_in}");
        assert!(
            n.iter().all(|n| !n.reason.contains("media")),
            "not described as a media library: {n:?}"
        );
        assert_eq!(f.measured, "50", "opt_in {opt_in}");
        assert!(f.measured_complete, "opt_in {opt_in}");
    }
    for rel in private {
        assert_eq!(fs.list_count(rel), 0, "{rel}");
    }
    let (_, linux) = run(&fs, config(Os::Linux));
    assert_eq!(linux.measured, "2750", "ordinary folders off macOS");
}

#[test]
fn other_folders_and_large_files_say_when_they_share_hard_links() {
    let fs = FakeFs::new()
        .linked("shared/a", 900, "i1")
        .linked("shared/b", 900, "i2")
        .linked("shared/again", 900, "i1")
        .linked("shared/big", 5000, "i3")
        .linked("dups/a", 900, "i1")
        .file("dups/own", 1100)
        .file("alone/a", 1100)
        .linked("up/in/a", 10, "i4")
        .file("up/b", 995);
    let (_, f) = run(&fs, config(Os::Linux));
    let shares = |rel: &str| other_row(&f, rel).unwrap().shares_hard_links;
    assert!(shares("shared"));
    assert!(shares("up"), "a small subfolder's bytes and flag pass up");
    assert!(f
        .large_files
        .rows
        .iter()
        .any(|r| r.path == shown("shared/big") && r.shares_hard_links));
    assert!(f
        .large_files
        .rows
        .iter()
        .any(|r| r.path == shown("alone/a") && !r.shares_hard_links));
}

#[test]
fn a_file_on_another_volume_is_noted_like_a_folder_is() {
    let fs = FakeFs::new()
        .file("d/a", 1)
        .file("d/mounted", 900)
        .on_volume("d/mounted", "v2");
    let (_, f) = run(&fs, config(Os::Linux));
    let n = notes(&f, "other-volume");
    assert_eq!(n.len(), 1);
    assert_eq!(n[0].path, shown("d/mounted"));
    assert_eq!(f.measured, "1");
    assert!(f.measured_complete);
}

#[test]
fn a_folder_skipped_for_a_repeated_identity_is_noted() {
    let fs = FakeFs::new()
        .file("a/x", 600)
        .file("b/x", 600)
        .same_identity("b", &shown("a"));
    let (_, f) = run(&fs, config(Os::Linux));
    assert_eq!(f.measured, "600");
    assert_eq!(f.not_measured.len(), 1, "{:?}", f.not_measured);
    assert_eq!(f.not_measured[0].path, shown("b"));
    assert!(f.not_measured[0].reason.contains("same identity"));
    assert_eq!(f.not_measured[0].kind, "same-folder", "it was counted");
}

#[test]
fn a_listing_that_fails_part_way_keeps_what_it_listed_and_says_so() {
    let fs = FakeFs::new()
        .file("d/a", 600)
        .file("d/b", 600)
        .file("d/never-listed", 9000)
        .list_cut_short("d", 2, io::ErrorKind::Other);
    let (_, f) = run(&fs, config(Os::Linux));
    assert_eq!(f.measured, "1200");
    let row = other_row(&f, "d").unwrap();
    assert_eq!(
        (row.allocated.as_deref(), row.state.as_str()),
        (Some("1200"), "partial")
    );
    let n = notes(&f, "unreadable");
    assert_eq!((n.len(), n[0].path.as_str()), (1, shown("d").as_str()));
    assert!(n[0].reason.contains("Only part"));
    assert!(!f.measured_complete);

    let home = FakeFs::new()
        .file("a", 5)
        .file("b", 9)
        .list_cut_short("", 1, io::ErrorKind::Other);
    let (_, g) = run(&home, config(Os::Linux));
    assert_eq!(g.measured, "5");
    assert!(!g.measured_complete, "the home folder itself was cut short");
}

#[test]
fn only_a_remainder_row_is_marked_as_the_rest_of_its_folder() {
    let fs = FakeFs::new()
        .file("m/show/a", 600)
        .file("m/show/b", 600)
        .file("m/c", 700)
        .file("m/d", 700);
    let (_, f) = run(&fs, config(Os::Linux));
    assert!(other_row(&f, "m").unwrap().rest_of_folder);
    assert!(!other_row(&f, "m/show").unwrap().rest_of_folder);
}

#[test]
fn the_not_measured_counts_go_past_the_listed_cap() {
    let mut fs = FakeFs::new().file("mnt/x", 1).on_volume("mnt", "v2");
    for i in 0..1500 {
        let rel = format!("locked{i}");
        fs = fs
            .dir(&rel)
            .list_fails(&rel, io::ErrorKind::PermissionDenied);
    }
    let (_, f) = run(&fs, config(Os::Linux));
    assert_eq!(f.not_measured.len(), 1000);
    assert_eq!(
        (f.not_measured_total, f.not_measured_incomplete),
        (Some(1501), Some(1500))
    );
}

#[test]
fn a_listing_that_fails_before_its_first_entry_is_a_folder_that_could_not_be_listed() {
    let fs = FakeFs::new()
        .file("Library/Mail/x", 5)
        .list_cut_short("Library/Mail", 0, io::ErrorKind::PermissionDenied)
        .file("gone/x", 5)
        .list_cut_short("gone", 0, io::ErrorKind::NotFound);
    let (_, f) = run(&fs, config(Os::Macos));
    assert_eq!(notes(&f, "protected").len(), 1, "{:?}", f.not_measured);
    assert_eq!(f.not_measured.len(), 1);
    assert_eq!(f.vanished, 1);
    assert!(f.measured_complete);
}

#[test]
fn a_row_is_the_rest_of_its_folder_whatever_was_taken_out_of_it() {
    let fs = FakeFs::new()
        .file("v/film", 50_000)
        .file("v/a", 700)
        .file("v/b", 700)
        .file("p/node_modules/x", 40_000)
        .file("p/a", 700)
        .file("p/b", 700)
        .file("top/in/film", 50_000)
        .file("top/a", 700)
        .file("top/b", 700)
        .file("code/repo/x", 9_000)
        .file("code/a", 700)
        .file("code/b", 700)
        .file("whole/a", 700)
        .dir("whole/node_modules")
        .file("whole/b", 700);
    let mut c = config(Os::Linux);
    any_node_modules(&mut c);
    c.prune.insert(shown("code/repo"));
    let (_, f) = run(&fs, c);
    for rel in ["v", "p", "top", "code"] {
        let row = other_row(&f, rel).unwrap();
        assert_eq!(row.allocated.as_deref(), Some("1400"), "{rel}");
        assert!(row.rest_of_folder, "{rel}");
    }
    assert!(
        !other_row(&f, "whole").unwrap().rest_of_folder,
        "an empty build folder took nothing out"
    );
}
