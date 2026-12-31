use super::model::{Artifact, ArtifactKind, ManifestProof};
use std::path::Path;

/// Directory names that MIGHT be build output, with the kind they imply.
///
/// A name is a candidate, never a verdict: `classify` still has to prove
/// a tool owns the directory before it is offered for removal.
const CANDIDATES: &[(&str, ArtifactKind)] = &[
    ("target", ArtifactKind::CargoTarget),
    (".build", ArtifactKind::SwiftBuild),
    ("bin", ArtifactKind::DotnetBuild),
    ("obj", ArtifactKind::DotnetBuild),
    ("node_modules", ArtifactKind::NodeModules),
    (".terraform", ArtifactKind::Terraform),
    ("dist", ArtifactKind::BuildOutput),
    ("build", ArtifactKind::BuildOutput),
];

/// How deep to walk below a scan root before giving up.
///
/// Artifact directories sit within a few levels of a checkout root, and
/// the walk PRUNES at every match -- it never descends into a
/// `node_modules` looking for more. That is what makes discovery cheap:
/// measured at 54ms for 111 directories across a 221 GB code tree.
const MAX_DEPTH: usize = 4;

/// Every artifact directory under the configured roots, unmeasured.
///
/// Deliberately does NOT size anything. Sizing 111 directories measured
/// at 56 seconds against 54ms to find them, so the two are separate
/// passes and the UI renders the first while the second runs.
///
/// Skips the folders excluded from repository discovery (#1949): the
/// exclusion is the user saying "do not walk this", and the budget and
/// depth notices this walk raises inside an excluded backup are the ones
/// the exclusion exists to remove.
pub fn scan(scope: &crate::worktrees::DiscoveryScope) -> Vec<Artifact> {
    scan_streaming_excluding(scope, &mut |_| {}).0
}

/// [`scan_streaming_excluding`] with no exclusions. Tests only, for the
/// reason `worktrees::scan_dirs_fast_reporting` is: a production walk that
/// ignores the exclusions walks folders the user excluded (#1949).
#[cfg(test)]
pub fn scan_streaming(
    roots: &[String],
    report: &mut dyn FnMut(ScanProgress),
) -> (Vec<Artifact>, Vec<FailedRoot>) {
    scan_streaming_excluding(
        &crate::worktrees::DiscoveryScope {
            roots: roots.to_vec(),
            ..Default::default()
        },
        report,
    )
}

/// Discovery omissions, including unreadable paths, depth limits and unproved candidates.
///
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct FailedRoot {
    pub root: String,
    pub why: String,
}

/// Coverage travels with this exact scan result, rather than a global event.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ArtifactScan {
    pub artifacts: Vec<Artifact>,
    pub failed_roots: Vec<FailedRoot>,
}

/// Progress, as the walk makes it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ScanProgress {
    /// Roots finished so far.
    pub roots_done: usize,
    /// Roots in total, so the UI can say "3 of 4" rather than a count
    /// with no denominator.
    pub roots_total: usize,
    /// Artifact directories found so far.
    pub found: usize,
}

/// [`scan`], reporting as it goes.
///
/// The worktree pages solved the indefinite-spinner problem twice (#754,
/// #830) and the fix was never carried across: this walk takes ~1.5 s
/// over 178 directories on a 221 GB tree with no signal at all, and the
/// venv equivalent 9-40 s.
///
/// `report` is called per ROOT completed rather than per directory
/// found. Per-directory would be 178 events for a 1.5 s walk, which is
/// the render storm the coalescer (#1150) exists to absorb -- and the
/// number that actually answers "is it stuck" is how many roots are
/// left, not how many directories have gone by.
///
/// Returns the failed roots alongside the artifacts, because a caller
/// that only got a `Vec` could not tell a clean machine from one it
/// could not read.
///
/// The roots and exclusions come as one `DiscoveryScope` (#1949), the
/// same scope the repository walk takes, so the two cannot disagree about
/// which folders are scanned.
pub fn scan_streaming_excluding(
    scope: &crate::worktrees::DiscoveryScope,
    report: &mut dyn FnMut(ScanProgress),
) -> (Vec<Artifact>, Vec<FailedRoot>) {
    let roots = &scope.roots;
    let mut out = Vec::new();
    let mut failed = Vec::new();
    for (i, root) in roots.iter().enumerate() {
        let dir = Path::new(root);
        let mut remaining = 10_000;
        let excluded = scope.excluded_under(root);
        walk(
            dir,
            dir,
            0,
            &mut out,
            &mut failed,
            &mut remaining,
            &excluded,
        );
        report(ScanProgress {
            roots_done: i + 1,
            roots_total: roots.len(),
            found: out.len(),
        });
    }
    out.sort_by(|a, b| a.path.cmp(&b.path));
    let mut identities = std::collections::HashSet::new();
    out.retain(|artifact| {
        let path = Path::new(&artifact.path);
        identities.insert(path.canonicalize().unwrap_or_else(|_| path.to_path_buf()))
    });
    failed.sort_by(|a, b| (&a.root, &a.why).cmp(&(&b.root, &b.why)));
    failed.dedup();
    (out, failed)
}

fn omission(failed: &mut Vec<FailedRoot>, path: &Path, why: impl Into<String>) {
    failed.push(FailedRoot {
        root: path.to_string_lossy().into_owned(),
        why: why.into(),
    });
}

fn walk(
    dir: &Path,
    root: &Path,
    depth: usize,
    out: &mut Vec<Artifact>,
    failed: &mut Vec<FailedRoot>,
    remaining: &mut usize,
    excluded: &[std::path::PathBuf],
) {
    // Before the stat, as the repository walk does: an excluded folder is
    // not looked at at all, so a missing or unreadable one reports nothing.
    if excluded.iter().any(|path| dir.starts_with(path)) {
        return;
    }
    match std::fs::symlink_metadata(dir) {
        Ok(m) if m.is_dir() => {}
        Ok(_) => return,
        Err(e) => {
            omission(failed, dir, e.to_string());
            return;
        }
    }
    if *remaining == 0 {
        omission(
            failed,
            dir,
            "Discovery directory budget reached; add this folder as a scan root",
        );
        return;
    }
    *remaining -= 1;
    // Classify the selected root too. Selection alone never supplies ownership.
    if let Some(kind) = dir
        .file_name()
        .and_then(|n| n.to_str())
        .and_then(|name| CANDIDATES.iter().find(|(n, _)| *n == name).map(|(_, k)| *k))
    {
        if let Some(artifact) = classify(dir, kind, root) {
            out.push(artifact);
        } else {
            omission(
                failed,
                dir,
                "Candidate skipped: build-output ownership could not be proved",
            );
        }
        return;
    }
    // An installed environment is not walked, and nothing under it is
    // reported: see [`is_installed_environment`].
    if is_installed_environment(dir) {
        return;
    }
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) => {
            omission(failed, dir, e.to_string());
            return;
        }
    };
    // Whether the depth limit kept the walk out of any subfolder here.
    // Reported ONCE, as this directory, rather than once per subfolder:
    // adding this directory as a scan root recovers all of them, so one
    // row is the whole instruction. Per-subfolder rows turned one deep
    // tree into hundreds of lines.
    let mut beyond_depth = false;
    for entry in entries {
        let entry = match entry {
            Ok(entry) => entry,
            Err(e) => {
                omission(failed, dir, e.to_string());
                continue;
            }
        };
        let path = entry.path();
        match entry.file_type() {
            Ok(kind) if kind.is_dir() => {}
            Ok(_) => continue,
            Err(e) => {
                omission(failed, &path, e.to_string());
                continue;
            }
        }
        if entry.file_name() == ".git" {
            continue;
        }
        // The old walker classified children at MAX_DEPTH, so preserve that
        // boundary while reporting every subtree it could not inspect.
        if depth > MAX_DEPTH {
            // An environment just past the limit is still not a gap.
            if !is_installed_environment(&path) {
                beyond_depth = true;
            }
        } else {
            walk(&path, root, depth + 1, out, failed, remaining, excluded);
        }
        if *remaining == 0 {
            omission(
                failed,
                dir,
                "Discovery directory budget reached; add this folder as a scan root",
            );
            break;
        }
    }
    if beyond_depth {
        omission(failed, dir, DEPTH_LIMIT_REASON);
    }
}

/// Why a directory's subfolders were not inspected.
const DEPTH_LIMIT_REASON: &str = "Discovery depth limit reached; add this folder as a scan root";

/// Whether this directory is an installed package environment rather than
/// a project tree: a Python virtualenv (`pyvenv.cfg`), a conda environment
/// (`conda-meta/`), or a package install tree (`site-packages`,
/// `dist-packages`).
///
/// Not walked, and NOTHING beneath it is reported as incomplete discovery.
/// Build output is what a project's own build writes beside its manifest;
/// an environment holds installed packages, whose `bin/`, `build/` and
/// `dist/` folders are package contents, not output a rebuild regenerates.
/// Walking one produced only noise: every installed package became a
/// depth-limit row (one environment holds hundreds), and its `bin/` an
/// unprovable candidate -- thousands of rows on one machine, none of
/// which a scan root could have turned into an artifact.
///
/// This hides no disk use: the disk-usage inventory measures the folder
/// the environment sits in, and the virtualenv section lists the ones it
/// manages. A genuinely unscanned project folder is still reported.
fn is_installed_environment(dir: &Path) -> bool {
    if dir
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n == "site-packages" || n == "dist-packages")
    {
        return true;
    }
    dir.join("pyvenv.cfg").is_file() || dir.join("conda-meta").is_dir()
}

/// One log line for a whole scan's omissions, or `None` when there were
/// none.
///
/// One WARN per omission flooded the log -- tens of thousands of lines
/// over a day of rescans, the same few reasons repeated. The summary keeps
/// what a reader of the log needs: how many, grouped by reason with the
/// largest group first, and a few example paths per reason. The full list
/// travels in the scan result.
pub fn omission_summary(failed: &[FailedRoot]) -> Option<String> {
    const EXAMPLES: usize = 3;
    if failed.is_empty() {
        return None;
    }
    let mut by_reason: Vec<(&str, Vec<&str>)> = Vec::new();
    for f in failed {
        match by_reason.iter_mut().find(|(why, _)| *why == f.why) {
            Some((_, paths)) => paths.push(&f.root),
            None => by_reason.push((&f.why, vec![&f.root])),
        }
    }
    by_reason.sort_by(|a, b| b.1.len().cmp(&a.1.len()).then(a.0.cmp(b.0)));
    let groups: Vec<String> = by_reason
        .iter()
        .map(|(why, paths)| {
            let shown: Vec<&str> = paths.iter().take(EXAMPLES).copied().collect();
            let more = paths.len() - shown.len();
            let tail = if more > 0 {
                format!(", and {more} more")
            } else {
                String::new()
            };
            format!(
                "{} x \"{why}\" (e.g. {}{tail})",
                paths.len(),
                shown.join(", ")
            )
        })
        .collect();
    Some(format!(
        "artifact scan: discovery incomplete in {} location{}: {}",
        failed.len(),
        if failed.len() == 1 { "" } else { "s" },
        groups.join("; ")
    ))
}

/// Whether a path classifies as an artifact right now.
///
/// The delete-time counterpart to what the walk does, sharing `classify`
/// so the two can never disagree. Removal re-derives this from the
/// filesystem rather than trusting the row the user clicked: that row may
/// be minutes old, and a `.gitignore` change or a replaced directory in
/// between must be caught here, not assumed away.
pub(crate) fn is_artifact(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    let Some(&(_, kind)) = CANDIDATES.iter().find(|(n, _)| *n == name) else {
        return false;
    };
    // `root` only groups the result, and a rejection does not depend on
    // it -- the containment check is the caller's job and is stricter.
    classify(path, kind, path).is_some()
}

/// Whether this directory is really regenerable build output.
///
/// Two ways a name can lie, and each kind is vulnerable to one of them:
///
/// - A `target/` or `node_modules/` with no manifest beside it is not a
///   tool's output at all -- deleting it would cost data rather than a
///   rebuild.
/// - A `dist/` or `build/` may hold COMMITTED source. Some projects
///   check one in. A directory git tracks is not an artifact, and that
///   is the only thing separating the two cases.
fn classify(path: &Path, kind: ArtifactKind, root: &Path) -> Option<Artifact> {
    let parent = path.parent()?;

    match kind.proof() {
        ManifestProof::Named(name) => {
            if !parent.join(name).is_file() {
                return None;
            }
        }
        ManifestProof::AnyExtension(exts) => {
            if !has_file_with_extension(parent, exts) {
                return None;
            }
        }
        ManifestProof::None => {
            if kind == ArtifactKind::BuildOutput && !is_disposable_build_dir(path) {
                // Not gitignored means git is tracking it, or it is
                // outside a repository entirely. Either way it is not
                // ours to offer.
                return None;
            }
        }
    }

    Some(Artifact {
        path: path.to_string_lossy().to_string(),
        kind,
        repo_path: repo_root(parent).unwrap_or_else(|| root.to_string_lossy().to_string()),
        size_bytes: None,
    })
}

/// Whether a `dist`/`build` directory is really disposable output.
///
/// Two disqualifiers, cheapest first, and the ordering is the point.
///
/// The walk prunes at every candidate NAME, so most nested build
/// directories are never reached. But a scan root can start partway down
/// a tree -- pointed straight at a package directory, or reaching one at
/// `MAX_DEPTH` from another root -- and then a bundled dependency's own
/// `dist` is visited with no pruned ancestor above it. Measured on the
/// machine that prompted this feature: 6,194 `dist`/`build` candidates
/// exist against 41 real ones, and asking git about all of them took
/// 4.9s where the path check first takes 1.5s, with identical results.
///
/// That matters because `is_ignored` spawns a process per call, and the
/// whole UI design rests on discovery being fast: the list renders from
/// discovery and fills in sizes afterwards.
fn is_disposable_build_dir(path: &Path) -> bool {
    // Anything beneath a directory we already treat as an artifact
    // belongs to that artifact, not to the project.
    if path.ancestors().skip(1).any(|a| {
        a.file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| CANDIDATES.iter().any(|(c, _)| *c == n))
    }) {
        return false;
    }
    is_ignored(path)
}

/// Whether the directory holds any file with one of these extensions.
///
/// .NET names its project file after the project, so only the extension
/// is fixed -- `Foo.csproj`, `Bar.fsproj`. Reads the directory once
/// rather than globbing, and an unreadable directory answers NO: a proof
/// that could not be gathered is not a proof.
fn has_file_with_extension(dir: &Path, exts: &[&str]) -> bool {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return false;
    };
    entries.flatten().any(|e| {
        e.path()
            .extension()
            .and_then(|x| x.to_str())
            .is_some_and(|x| exts.iter().any(|want| x.eq_ignore_ascii_case(want)))
    })
}

/// Whether git ignores this path.
///
/// Shells out rather than parsing `.gitignore` files: the rules compose
/// across nested files, global config, and `.git/info/exclude`, and a
/// reimplementation that got any of that wrong would offer a tracked
/// directory for deletion.
///
/// A failure -- not a repository, no git, anything -- reads as NOT
/// ignored, so the directory is skipped. The check exists to prove a
/// directory is disposable; being unable to run it proves nothing.
fn is_ignored(path: &Path) -> bool {
    let Some(parent) = path.parent() else {
        return false;
    };
    // RETRIED on a spawn failure. macOS `posix_spawn` intermittently
    // returns ENOENT under load -- reproduced in CI's 8-thread race
    // check -- and a single attempt turns that into "not ignored",
    // which silently drops a real build directory from the view.
    //
    // Only the SPAWN is retried. A git that ran and answered is
    // believed, whatever it said.
    let mut status = None;
    for attempt in 0..3 {
        let attempted = crate::subprocess::background(crate::auth::git_program())
            .arg("-C")
            .arg(parent)
            .arg("check-ignore")
            .arg("-q")
            .arg(path)
            .status();
        match attempted {
            Ok(s) => {
                status = Some(Ok(s));
                break;
            }
            Err(e) => {
                status = Some(Err(e));
                std::thread::sleep(std::time::Duration::from_millis(5 << attempt));
            }
        }
    }
    let status = status.expect("the loop runs at least once");
    // `check-ignore -q` answers in three ways, and only ONE of them is
    // permission: 0 means ignored, 1 means tracked or untracked, and
    // anything else (128 for a broken repository) means it could not
    // answer. All the non-permission cases collapse to false, which is
    // the direction that matters -- an inconclusive check must never
    // read as "safe to delete".
    match status {
        Ok(s) => s.success(),
        // git is not on PATH at all. The answer is still "not
        // disposable", but this one is worth SAYING: it silently
        // removes every `dist`/`build` row from the view, and a user
        // seeing their build output missing has no way to know why.
        //
        // A macOS .app launched from Finder does not inherit a shell's
        // PATH, so this is a real configuration to hit rather than a
        // theoretical one.
        Err(e) => {
            log::warn!(
                "cannot check gitignore status ({e}); \
                 build output directories will not be listed"
            );
            false
        }
    }
}

/// The checkout a directory belongs to, by walking up to the nearest
/// `.git`. Used only for grouping, so None simply means "group under the
/// scan root".
fn repo_root(from: &Path) -> Option<String> {
    let mut cur = Some(from);
    while let Some(d) = cur {
        if d.join(".git").exists() {
            return Some(d.to_string_lossy().to_string());
        }
        cur = d.parent();
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    /// `super::scan` over bare roots with no exclusions, the shape these
    /// tests were written against before #1949.
    pub(super) fn scan(roots: &[String]) -> Vec<Artifact> {
        super::scan(&crate::worktrees::DiscoveryScope {
            roots: roots.to_vec(),
            ..Default::default()
        })
    }

    /// #1949: an excluded folder is not walked, so neither its artifacts
    /// nor the depth and budget notices it would raise are reported --
    /// and a sibling outside the exclusion still is.
    #[test]
    fn discovery_exclusions_skip_artifacts_and_their_notices() {
        let t = tempfile::tempdir().unwrap();
        let backup = t.path().join("backup");
        fs::create_dir_all(backup.join("a/b/c/d/e/f/g/h")).unwrap();
        let live = t.path().join("live");
        fs::create_dir_all(live.join("node_modules")).unwrap();
        fs::write(live.join("package.json"), "{}").unwrap();
        let roots = vec![t.path().to_string_lossy().into_owned()];

        let (_, unexcluded) = scan_streaming(&roots, &mut |_| {});
        assert!(
            unexcluded
                .iter()
                .any(|f| Path::new(&f.root).starts_with(&backup)),
            "the fixture must raise a notice inside the backup: {unexcluded:?}"
        );

        let scope = crate::worktrees::DiscoveryScope {
            roots,
            exclusions: vec![backup.to_string_lossy().into_owned()],
            exclusions_unread: None,
        };
        let (found, failed) = scan_streaming_excluding(&scope, &mut |_| {});
        assert!(
            !failed
                .iter()
                .any(|f| Path::new(&f.root).starts_with(&backup)),
            "{failed:?}"
        );
        assert!(
            !found
                .iter()
                .any(|a| Path::new(&a.path).starts_with(&backup)),
            "{found:?}"
        );
        assert_eq!(
            super::scan(&scope).len(),
            found.len(),
            "the unattended cleanup walk takes the same scope"
        );
    }

    /// Whether git can be run at all.
    ///
    /// The Rust test image has no git binary, and these tests were
    /// unwrapping the spawn -- so they passed locally and panicked in
    /// CI. Returning a bool rather than panicking lets the git-dependent
    /// tests skip explicitly instead of failing for a reason that has
    /// nothing to do with what they check.
    fn git_available() -> bool {
        std::process::Command::new(crate::auth::git_program())
            .arg("--version")
            .status()
            .is_ok()
    }

    /// Initialise a repository, RETRYING a failed spawn.
    ///
    /// macOS `posix_spawn` intermittently fails with ENOENT under the
    /// process pressure of `--test-threads=8`, and this helper used to
    /// discard the result. A failed `git init` then surfaced as an
    /// unrelated assertion — `check-ignore` answering 128 in a directory
    /// with no `.git`, which the scan correctly reads as "cannot prove
    /// this is disposable" and skips. The test that failed was never
    /// the test that was wrong.
    ///
    /// The two `git config` spawns this used to do are gone: no test
    /// here commits, so an identity was never needed, and spawning is
    /// the scarce resource.
    fn git_init(dir: &Path) {
        for attempt in 0..5 {
            let out = std::process::Command::new(crate::auth::git_program())
                .arg("-C")
                .arg(dir)
                .args(["init", "-q"])
                .output();
            if matches!(&out, Ok(o) if o.status.success()) {
                return;
            }
            // Only a spawn failure is worth retrying; a git that ran and
            // refused will refuse again.
            if let Ok(o) = &out {
                panic!(
                    "git init failed: {}",
                    String::from_utf8_lossy(&o.stderr).trim()
                );
            }
            std::thread::sleep(std::time::Duration::from_millis(10 << attempt));
        }
        panic!("git init could not be spawned after 5 attempts");
    }

    /// The happy path: a `target/` beside a `Cargo.toml` is cargo's.
    #[test]
    fn finds_a_cargo_target_beside_its_manifest() {
        let t = tempfile::TempDir::new().unwrap();
        fs::write(t.path().join("Cargo.toml"), "[package]").unwrap();
        fs::create_dir(t.path().join("target")).unwrap();

        let found = scan(&[t.path().to_string_lossy().to_string()]);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].kind, ArtifactKind::CargoTarget);
        assert!(
            found[0].size_bytes.is_none(),
            "discovery must not size: the two passes differ by 1000x"
        );
    }

    /// A name is not a verdict. `target/` with no `Cargo.toml` beside it
    /// is somebody's data directory that happens to share a name --
    /// deleting it costs the data, not a rebuild.
    #[test]
    fn a_target_without_a_manifest_is_not_an_artifact() {
        let t = tempfile::TempDir::new().unwrap();
        fs::create_dir(t.path().join("target")).unwrap();
        assert!(scan(&[t.path().to_string_lossy().to_string()]).is_empty());
    }

    #[test]
    fn node_modules_needs_a_package_json() {
        let t = tempfile::TempDir::new().unwrap();
        fs::create_dir(t.path().join("node_modules")).unwrap();
        assert!(scan(&[t.path().to_string_lossy().to_string()]).is_empty());

        fs::write(t.path().join("package.json"), "{}").unwrap();
        assert_eq!(scan(&[t.path().to_string_lossy().to_string()]).len(), 1);
    }

    /// The sharpest rule in the module: some projects COMMIT a `build/`
    /// of real source. A directory git tracks is not an artifact, and
    /// offering it for deletion would destroy work.
    #[test]
    fn a_tracked_build_directory_is_never_offered() {
        if !git_available() {
            return;
        }
        let t = tempfile::TempDir::new().unwrap();
        git_init(t.path());
        fs::create_dir(t.path().join("build")).unwrap();
        fs::write(t.path().join("build/main.c"), "int main(){}").unwrap();

        assert!(
            scan(&[t.path().to_string_lossy().to_string()]).is_empty(),
            "a build/ that git tracks holds source, not output"
        );
    }

    /// The retry in `is_ignored` has NO unit test, deliberately.
    ///
    /// Its trigger is `posix_spawn` returning ENOENT under process
    /// pressure, which cannot be forced from a test without replacing
    /// the spawn itself. The evidence is the race check: this module
    /// failed at iteration 1 of CI's `--test-threads=8` loop before the
    /// retry and passed 25 consecutive iterations after it.
    ///
    /// Recorded here so the retry is not later removed as untested code.
    /// The test below is what fails when it regresses -- and it fails
    /// pointing at the artifact scan, which is why the cause took two
    /// attempts to find: the first fix retried the TEST HELPER's
    /// `git init` and left the production spawn alone.
    #[test]
    fn a_gitignored_build_directory_is_an_artifact() {
        if !git_available() {
            return;
        }
        let t = tempfile::TempDir::new().unwrap();
        git_init(t.path());
        fs::write(t.path().join(".gitignore"), "build/\n").unwrap();
        fs::create_dir(t.path().join("build")).unwrap();

        let found = scan(&[t.path().to_string_lossy().to_string()]);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].kind, ArtifactKind::BuildOutput);
    }

    /// Outside a repository the ignore check cannot run, and a check that
    /// cannot run proves nothing. It must not read as permission.
    #[test]
    fn a_build_directory_outside_a_repository_is_skipped() {
        let t = tempfile::TempDir::new().unwrap();
        fs::create_dir(t.path().join("dist")).unwrap();
        assert!(scan(&[t.path().to_string_lossy().to_string()]).is_empty());
    }

    /// Pruning at every match is what keeps discovery cheap -- and stops
    /// a vendored `node_modules/foo/node_modules` from being offered
    /// separately from its parent.
    #[test]
    fn the_walk_prunes_at_a_match() {
        let t = tempfile::TempDir::new().unwrap();
        fs::write(t.path().join("package.json"), "{}").unwrap();
        let nested = t.path().join("node_modules/pkg/node_modules");
        fs::create_dir_all(&nested).unwrap();
        fs::write(t.path().join("node_modules/pkg/package.json"), "{}").unwrap();

        let found = scan(&[t.path().to_string_lossy().to_string()]);
        assert_eq!(
            found.len(),
            1,
            "the outer directory subsumes what is inside it"
        );
    }

    /// Following a symlink would count another tree's bytes here and,
    /// far worse, offer removal through a path that is not what it
    /// appears to be.
    ///
    /// The fixture puts a VALID artifact behind the link -- a `target/`
    /// with a `Cargo.toml` beside it -- so the only thing that can
    /// reject it is the symlink rule itself. An earlier version of this
    /// test linked to a directory the manifest check would have refused
    /// anyway, so it passed with the symlink handling removed entirely.
    #[test]
    #[cfg(unix)]
    fn symlinked_directories_are_not_followed() {
        let t = tempfile::TempDir::new().unwrap();
        let real = tempfile::TempDir::new().unwrap();
        fs::create_dir(real.path().join("target")).unwrap();

        // Beside the LINK, so a scanner that followed it would find a
        // manifest and accept.
        fs::write(t.path().join("Cargo.toml"), "[package]").unwrap();
        std::os::unix::fs::symlink(real.path().join("target"), t.path().join("target")).unwrap();

        assert!(
            scan(&[t.path().to_string_lossy().to_string()]).is_empty(),
            "a symlinked target belongs to the tree it points at"
        );
    }

    /// The ignore check exists to PROVE a directory is disposable. Being
    /// unable to run it proves nothing, so a failure must skip the
    /// directory rather than admit it.
    ///
    /// Distinct from the outside-a-repository case above: this pins the
    /// DIRECTION of the failure, which is the half that would silently
    /// offer tracked source if it were inverted.
    #[test]
    fn an_unrunnable_ignore_check_never_reads_as_permission() {
        if !git_available() {
            return;
        }
        let t = tempfile::TempDir::new().unwrap();
        fs::create_dir(t.path().join("dist")).unwrap();
        // A BROKEN gitfile, written directly rather than by initialising
        // a repository and deleting it. The earlier version raced git's
        // own processes -- `remove_dir_all` on a `.git` it may still
        // hold open failed intermittently, about one run in four.
        //
        // `.git` as a FILE containing garbage is what a corrupt worktree
        // link looks like, and `check-ignore` answers it with exit 128:
        // a failure to answer rather than an answer.
        fs::write(t.path().join(".git"), "gitdir: /nonexistent").unwrap();

        assert!(
            scan(&[t.path().to_string_lossy().to_string()]).is_empty(),
            "a check that could not run must not read as permission"
        );
    }

    /// A `dist` inside a `node_modules` is that dependency's own build
    /// output -- it belongs to the artifact above it, not to the project.
    ///
    /// This is also what keeps discovery fast. Measured on the machine
    /// that prompted the feature: 6,194 `dist`/`build` candidates exist,
    /// against 41 real ones. Running the git check on all of them took
    /// 4.0s; rejecting the nested ones by path first took 1.5s, with
    /// identical results.
    #[test]
    fn a_build_dir_inside_another_artifact_belongs_to_it() {
        let t = tempfile::TempDir::new().unwrap();
        git_init(t.path());
        fs::write(
            t.path().join(".gitignore"),
            "node_modules/
dist/
",
        )
        .unwrap();
        fs::write(t.path().join("package.json"), "{}").unwrap();
        let inner = t.path().join("node_modules/pkg/dist");
        fs::create_dir_all(&inner).unwrap();

        let found = scan(&[t.path().to_string_lossy().to_string()]);
        assert_eq!(
            found.len(),
            1,
            "only the node_modules itself: {:?}",
            found.iter().map(|a| &a.path).collect::<Vec<_>>()
        );
        assert_eq!(found[0].kind, ArtifactKind::NodeModules);
    }

    /// The case pruning cannot catch: a scan root that starts BELOW the
    /// artifact directory.
    ///
    /// Pointed at a package directory directly, the walk never sees the
    /// `node_modules` above it, so nothing was pruned and the nested
    /// `dist` is visited normally. Only the ancestor check rejects it.
    /// Without that, a dependency's own build output would be listed as
    /// though it were the project's -- and there are 6,194 such
    /// candidates against 41 real ones on the machine that prompted this
    /// feature, so the check is also what keeps discovery fast.
    #[test]
    fn a_build_dir_reached_below_its_artifact_parent_is_still_subsumed() {
        if !git_available() {
            return;
        }
        let t = tempfile::TempDir::new().unwrap();
        git_init(t.path());
        fs::write(t.path().join(".gitignore"), "dist/\n").unwrap();
        let pkg = t.path().join("node_modules/pkg");
        fs::create_dir_all(pkg.join("dist")).unwrap();

        // Scanning the PACKAGE, not the repository root.
        let found = scan(&[pkg.to_string_lossy().to_string()]);
        assert!(
            found.is_empty(),
            "a dist under node_modules belongs to that dependency: {:?}",
            found.iter().map(|a| &a.path).collect::<Vec<_>>()
        );
    }

    /// THE test for this feature, and it matters more than the happy
    /// path.
    ///
    /// On a machine with no C# at all -- zero `.csproj`, `.sln`, or
    /// `.fsproj` -- there were 813 `bin/` directories, nearly all of
    /// them npm packages. In npm, `bin/` holds executables the package
    /// SHIPS: not regenerable, and deleting one breaks the installed
    /// package. A name-based rule would have offered every one.
    #[test]
    fn a_bin_beside_a_package_json_is_never_dotnet_output() {
        let t = tempfile::TempDir::new().unwrap();
        fs::write(t.path().join("package.json"), "{}").unwrap();
        fs::create_dir(t.path().join("bin")).unwrap();

        let found = scan(&[t.path().to_string_lossy().to_string()]);
        assert!(
            !found.iter().any(|a| a.kind == ArtifactKind::DotnetBuild),
            "a bin/ with no project file beside it is not .NET output: {found:?}"
        );
    }

    #[test]
    fn a_bare_bin_with_no_manifest_is_not_an_artifact() {
        let t = tempfile::TempDir::new().unwrap();
        fs::create_dir(t.path().join("bin")).unwrap();
        assert!(scan(&[t.path().to_string_lossy().to_string()]).is_empty());
    }

    /// The proof is a GLOB, not a filename: .NET names the project file
    /// after the project, so only the extension is fixed.
    #[test]
    fn a_bin_beside_any_project_file_is_dotnet_output() {
        for ext in ["csproj", "fsproj", "vbproj"] {
            let t = tempfile::TempDir::new().unwrap();
            fs::write(t.path().join(format!("Whatever.{ext}")), "<Project/>").unwrap();
            fs::create_dir(t.path().join("bin")).unwrap();
            fs::create_dir(t.path().join("obj")).unwrap();

            let found = scan(&[t.path().to_string_lossy().to_string()]);
            assert_eq!(found.len(), 2, "{ext}: both bin and obj: {found:?}");
            assert!(found.iter().all(|a| a.kind == ArtifactKind::DotnetBuild));
        }
    }

    /// A proof that could not be GATHERED is not a proof.
    ///
    /// If the parent directory cannot be read, there is no evidence a
    /// project file sits there -- and an unreadable directory must not
    /// read as permission, the same rule the gitignore check follows.
    #[test]
    fn an_unreadable_parent_is_not_proof() {
        assert!(
            !has_file_with_extension(Path::new("/nonexistent/nowhere"), &["csproj"]),
            "an unreadable directory cannot prove anything"
        );
    }

    /// Windows and macOS write project files with any casing, and a
    /// case-sensitive check would miss `Foo.CSPROJ` on Linux.
    #[test]
    fn the_project_extension_is_matched_case_insensitively() {
        let t = tempfile::TempDir::new().unwrap();
        fs::write(t.path().join("App.CSPROJ"), "<Project/>").unwrap();
        fs::create_dir(t.path().join("obj")).unwrap();
        assert_eq!(scan(&[t.path().to_string_lossy().to_string()]).len(), 1);
    }

    /// Every artifact must say what puts it back. "You can delete this"
    /// is only actionable alongside that.
    #[test]
    fn every_kind_names_its_rebuild_command() {
        for k in [
            ArtifactKind::CargoTarget,
            ArtifactKind::NodeModules,
            ArtifactKind::Terraform,
            ArtifactKind::BuildOutput,
        ] {
            assert!(!k.regenerated_by().is_empty());
        }
    }
}

#[cfg(test)]
mod streaming_tests {
    use super::tests::scan;
    use super::*;

    /// A `TempDir` no other run can name, removed when dropped (#1554).
    /// `.0` is its path, so the tests read as they did.
    struct Tmp(
        std::path::PathBuf,
        // Never read: held so the directory lives exactly as long as this.
        #[allow(dead_code)] tempfile::TempDir,
    );
    impl Tmp {
        fn new(name: &str) -> Self {
            let dir = tempfile::Builder::new()
                .prefix(&format!("headstate-scan-{name}-"))
                .tempdir()
                .unwrap();
            Self(dir.path().to_path_buf(), dir)
        }
        fn s(&self) -> String {
            self.0.to_string_lossy().into_owned()
        }
    }

    #[test]
    fn a_root_that_cannot_be_opened_is_reported_rather_than_omitted() {
        // THE rule (#1151, #846). A root the scan could not read
        // contributes nothing, and reporting "no build output found"
        // for it is the confident wrong answer -- the user configured
        // that directory and would reasonably read an empty list as an
        // answer about it.
        let (found, failed) = scan_streaming(
            &["/definitely/not/a/directory/anywhere".to_string()],
            &mut |_| {},
        );
        assert!(found.is_empty());
        assert_eq!(failed.len(), 1);
        assert!(failed[0].root.contains("definitely/not"));
        assert!(!failed[0].why.is_empty(), "the reason must travel too");
    }

    #[test]
    fn a_readable_root_is_not_reported_as_failed() {
        // The other direction: an EMPTY root is a real answer, not a
        // failure, and flagging it would teach the user to ignore the
        // warning that matters.
        let t = Tmp::new("empty");
        let (found, failed) = scan_streaming(&[t.s()], &mut |_| {});
        assert!(found.is_empty());
        assert!(failed.is_empty(), "{failed:?}");
    }

    #[test]
    fn one_failed_root_does_not_stop_the_others() {
        // A scan that abandoned the remaining roots would lose real
        // results over one unreadable path.
        let t = Tmp::new("mixed");
        std::fs::create_dir_all(t.0.join("proj/target")).unwrap();
        std::fs::write(t.0.join("proj/Cargo.toml"), b"").unwrap();

        let (found, failed) = scan_streaming(&["/nope/nowhere".to_string(), t.s()], &mut |_| {});
        assert_eq!(failed.len(), 1);
        assert_eq!(
            found.len(),
            1,
            "the good root's artifact must survive: {found:?}"
        );
    }

    #[test]
    fn progress_is_reported_once_per_root_with_a_denominator() {
        // "3 of 4 roots" rather than a count with nothing to compare it
        // to -- the number that answers "is it stuck".
        let a = Tmp::new("p1");
        let b = Tmp::new("p2");
        let mut seen: Vec<ScanProgress> = Vec::new();
        scan_streaming(&[a.s(), b.s()], &mut |p| seen.push(p));

        assert_eq!(seen.len(), 2);
        assert_eq!(seen[0].roots_done, 1);
        assert_eq!(seen[1].roots_done, 2);
        assert!(seen.iter().all(|p| p.roots_total == 2));
    }

    #[test]
    fn a_failed_root_still_advances_the_progress_count() {
        // Otherwise the bar stalls at "2 of 4" forever on a machine
        // with an unreadable root, which is the stuck-looking state
        // this whole issue is about.
        let t = Tmp::new("adv");
        let mut seen: Vec<ScanProgress> = Vec::new();
        scan_streaming(&["/nope/nowhere".to_string(), t.s()], &mut |p| seen.push(p));
        assert_eq!(seen.len(), 2);
        assert_eq!(seen.last().unwrap().roots_done, 2);
    }

    #[test]
    fn the_final_order_is_still_deterministic() {
        // `scan`'s own comment: "so a rescan does not visibly reshuffle
        // rows that have not changed". Streaming must not cost that.
        let t = Tmp::new("order");
        for n in ["zeta", "alpha", "middle"] {
            std::fs::create_dir_all(t.0.join(n).join("target")).unwrap();
            std::fs::write(t.0.join(n).join("Cargo.toml"), b"").unwrap();
        }
        let (found, _) = scan_streaming(&[t.s()], &mut |_| {});
        let paths: Vec<&str> = found.iter().map(|a| a.path.as_str()).collect();
        let mut sorted = paths.clone();
        sorted.sort_unstable();
        assert_eq!(paths, sorted, "{paths:?}");
    }

    #[test]
    fn the_non_streaming_scan_still_works_and_agrees() {
        // `scan` is now a wrapper. If the two ever disagreed, every
        // existing caller would silently change behaviour.
        let t = Tmp::new("agree");
        std::fs::create_dir_all(t.0.join("proj/target")).unwrap();
        std::fs::write(t.0.join("proj/Cargo.toml"), b"").unwrap();
        let plain = scan(&[t.s()]);
        let (streamed, _) = scan_streaming(&[t.s()], &mut |_| {});
        assert_eq!(plain, streamed);
    }
}

#[cfg(test)]
mod coverage_tests {
    use super::*;
    use std::fs;

    #[test]
    fn explicit_target_and_swift_roots_require_proof_and_overlaps_are_unique() {
        let tmp = tempfile::tempdir().unwrap();
        fs::write(tmp.path().join("Cargo.toml"), "[package]").unwrap();
        fs::write(
            tmp.path().join("Package.swift"),
            "// swift-tools-version: 6.0",
        )
        .unwrap();
        let target = tmp.path().join("target");
        let swift = tmp.path().join(".build");
        fs::create_dir(&target).unwrap();
        fs::create_dir(&swift).unwrap();
        let (found, failed) = scan_streaming(
            &[
                target.to_string_lossy().into_owned(),
                swift.to_string_lossy().into_owned(),
                tmp.path().to_string_lossy().into_owned(),
            ],
            &mut |_| {},
        );
        assert_eq!(found.len(), 2);
        assert!(found.iter().any(|a| a.kind == ArtifactKind::SwiftBuild));
        assert!(failed.is_empty(), "{failed:?}");
        fs::remove_file(tmp.path().join("Package.swift")).unwrap();
        let (found, failed) = scan_streaming(&[swift.to_string_lossy().into_owned()], &mut |_| {});
        assert!(found.is_empty());
        assert_eq!(failed.len(), 1);
        assert!(!is_artifact(&swift));
    }

    #[test]
    fn beyond_depth_limit_is_partial_and_targeted_root_recovers_artifact() {
        let tmp = tempfile::tempdir().unwrap();
        let project = tmp.path().join("a/b/c/d/e/f");
        fs::create_dir_all(project.join("target")).unwrap();
        fs::write(project.join("Cargo.toml"), "[package]").unwrap();
        let (found, failed) =
            scan_streaming(&[tmp.path().to_string_lossy().into_owned()], &mut |_| {});
        assert!(found.is_empty());
        // Named as the directory whose subfolders went unread, which is
        // the root to add.
        let parent = project.parent().unwrap();
        assert!(
            failed
                .iter()
                .any(|f| Path::new(&f.root) == parent && f.why.contains("depth limit")),
            "{failed:?}"
        );
        let (found, failed) = scan_streaming(&[parent.to_string_lossy().into_owned()], &mut |_| {});
        assert_eq!(found.len(), 1);
        assert!(failed.is_empty());
    }

    #[test]
    fn many_subfolders_past_the_depth_limit_are_one_notice() {
        let tmp = tempfile::tempdir().unwrap();
        let deep = ["a", "b", "c", "d", "e"]
            .iter()
            .fold(tmp.path().to_path_buf(), |p, c| p.join(c));
        for name in ["one", "two", "three", "four"] {
            fs::create_dir_all(deep.join(name)).unwrap();
        }
        let (_, failed) = scan_streaming(&[tmp.path().to_string_lossy().into_owned()], &mut |_| {});
        assert_eq!(
            failed,
            vec![FailedRoot {
                root: deep.to_string_lossy().into_owned(),
                why: DEPTH_LIMIT_REASON.into(),
            }]
        );
    }

    #[test]
    fn nothing_inside_an_installed_environment_is_reported() {
        let tmp = tempfile::tempdir().unwrap();
        let project = tmp.path().join("project");
        // A virtualenv deep enough that its packages pass the depth
        // limit, with a `bin/` no manifest can prove.
        let venv = project.join(".venv");
        fs::create_dir_all(venv.join("bin")).unwrap();
        fs::write(venv.join("pyvenv.cfg"), "home = /x").unwrap();
        for pkg in ["alpha", "beta", "gamma"] {
            fs::create_dir_all(venv.join("lib/python3/site-packages").join(pkg).join("sub"))
                .unwrap();
        }
        // A conda environment, and a bare install tree outside both.
        let conda = project.join("env");
        fs::create_dir_all(conda.join("conda-meta")).unwrap();
        fs::create_dir_all(conda.join("bin")).unwrap();
        fs::create_dir_all(project.join("x/y/site-packages/pkg/deeper/still")).unwrap();
        let (_, failed) = scan_streaming(&[tmp.path().to_string_lossy().into_owned()], &mut |_| {});
        assert!(failed.is_empty(), "{failed:?}");
    }

    #[test]
    fn a_real_deep_project_folder_beside_an_environment_is_still_reported() {
        let tmp = tempfile::tempdir().unwrap();
        let venv = tmp.path().join("project/.venv");
        fs::create_dir_all(venv.join("lib/python3/site-packages/pkg/sub")).unwrap();
        fs::write(venv.join("pyvenv.cfg"), "home = /x").unwrap();
        let unread = ["project", "app", "plugins", "one", "permissions"]
            .iter()
            .fold(tmp.path().to_path_buf(), |p, c| p.join(c));
        fs::create_dir_all(unread.join("generated")).unwrap();
        let (_, failed) = scan_streaming(&[tmp.path().to_string_lossy().into_owned()], &mut |_| {});
        assert_eq!(
            failed,
            vec![FailedRoot {
                root: unread.to_string_lossy().into_owned(),
                why: DEPTH_LIMIT_REASON.into(),
            }]
        );
    }

    #[test]
    fn an_artifact_beside_an_environment_is_still_found() {
        let tmp = tempfile::tempdir().unwrap();
        let project = tmp.path().join("project");
        fs::create_dir_all(project.join("target")).unwrap();
        fs::write(project.join("Cargo.toml"), "[package]").unwrap();
        fs::create_dir_all(project.join(".venv/bin")).unwrap();
        fs::write(project.join(".venv/pyvenv.cfg"), "home = /x").unwrap();
        let found = super::tests::scan(&[tmp.path().to_string_lossy().into_owned()]);
        assert_eq!(found.len(), 1);
        assert!(found[0].path.ends_with("target"));
    }

    fn omitted(root: &str, why: &str) -> FailedRoot {
        FailedRoot {
            root: root.into(),
            why: why.into(),
        }
    }

    #[test]
    fn a_clean_scan_logs_no_summary() {
        assert_eq!(omission_summary(&[]), None);
    }

    #[test]
    fn the_log_summary_counts_by_reason_largest_first_with_capped_examples() {
        let mut failed: Vec<FailedRoot> = (0..5)
            .map(|i| omitted(&format!("/fixture/deep{i}"), DEPTH_LIMIT_REASON))
            .collect();
        failed.push(omitted("/fixture/locked", "Permission denied"));
        let line = omission_summary(&failed).unwrap();
        assert!(
            line.starts_with("artifact scan: discovery incomplete in 6 locations: 5 x"),
            "{line}"
        );
        assert!(line.contains("/fixture/deep0, /fixture/deep1, /fixture/deep2, and 2 more"));
        assert!(!line.contains("/fixture/deep3"), "{line}");
        assert!(line.contains("1 x \"Permission denied\" (e.g. /fixture/locked)"));
        // Largest group first.
        assert!(line.find("depth limit").unwrap() < line.find("Permission denied").unwrap());
        // ONE line, however many paths.
        assert!(!line.contains('\n'));
    }

    #[test]
    fn a_single_omission_is_singular() {
        let line = omission_summary(&[omitted("/fixture/x", "Permission denied")]).unwrap();
        assert!(line.contains("in 1 location:"), "{line}");
    }

    #[cfg(unix)]
    #[test]
    fn unreadable_descendant_is_partial_without_losing_readable_results() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let blocked = tmp.path().join("blocked");
        fs::create_dir(&blocked).unwrap();
        fs::create_dir(tmp.path().join("target")).unwrap();
        fs::write(tmp.path().join("Cargo.toml"), "[package]").unwrap();
        fs::set_permissions(&blocked, fs::Permissions::from_mode(0o0)).unwrap();
        let denied = fs::read_dir(&blocked).is_err();
        let (found, failed) =
            scan_streaming(&[tmp.path().to_string_lossy().into_owned()], &mut |_| {});
        fs::set_permissions(&blocked, fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(found.len(), 1);
        if denied {
            assert!(
                failed.iter().any(|f| f.root == blocked.to_string_lossy()),
                "{failed:?}"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn explicit_symlink_is_never_classified_or_followed() {
        use super::tests::scan;
        let tmp = tempfile::tempdir().unwrap();
        fs::write(tmp.path().join("Cargo.toml"), "[package]").unwrap();
        fs::create_dir(tmp.path().join("real")).unwrap();
        let target = tmp.path().join("target");
        std::os::unix::fs::symlink(tmp.path().join("real"), &target).unwrap();
        assert!(scan(&[target.to_string_lossy().into_owned()]).is_empty());
    }
}
