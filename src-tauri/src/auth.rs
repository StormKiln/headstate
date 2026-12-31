//! Authentication.
//!
//! The token comes from `GH_TOKEN`/`GITHUB_TOKEN` if either is set, and
//! otherwise from `gh auth token`. Either way it is held in memory only:
//! never written to SQLite, never logged, never sent anywhere but
//! api.github.com.
//!
//! Reading those variables is not credential STORAGE -- Headstate still
//! stores nothing, and `gh` remains the only place a login is persisted.
//! It exists because a desktop launch inherits the session environment
//! rather than the shell's, so a token exported in a shell profile is
//! invisible to the `gh` subprocess and the user is told they are not
//! logged in when they are.

use std::process::Output;

#[derive(Debug, thiserror::Error)]
pub enum AuthError {
    // A GUI app does not inherit the shell's PATH, so "not on PATH" is the
    // common case for a user who has gh working in their terminal. The
    // message names the searched locations so that is diagnosable.
    // The message lists the locations actually searched on THIS platform --
    // naming Homebrew paths to a Windows user is worse than saying nothing,
    // since it suggests the app is looking somewhere it never looked.
    #[error(
        "could not find the GitHub CLI (gh). Headstate looked on PATH and in \
         {searched}. If gh is installed somewhere else, set HEADSTATE_GH to \
         its full path."
    )]
    GhNotFound { searched: String },
    #[error("gh is installed but not logged in: {0}")]
    GhNotLoggedIn(String),
    /// WE stopped waiting. Not "logged out": `gh` never said.
    #[error(
        "gh did not answer within {0}s, so Headstate could not read your login. Run \
         `gh auth token` in a terminal to see what it is waiting for, then reopen Headstate."
    )]
    GhNoAnswer(u64),
    #[error("failed to run gh: {0}")]
    Io(#[from] std::io::Error),
    #[error("failed to build the GitHub client: {0}")]
    ClientBuild(octocrab::Error),
}

/// Parse `gh auth token` output. Split from the subprocess call so it can be
/// tested without spawning anything.
pub fn read_token_from(out: Output) -> Result<String, AuthError> {
    if !out.status.success() {
        return Err(AuthError::GhNotLoggedIn(with_env_hint(
            &String::from_utf8_lossy(&out.stderr),
        )));
    }
    let token = String::from_utf8_lossy(&out.stdout).trim().to_string();
    // A zero exit with empty stdout would otherwise become an empty bearer
    // token and fail much later as a confusing 401.
    if token.is_empty() {
        return Err(AuthError::GhNotLoggedIn(with_env_hint(
            "gh returned an empty token",
        )));
    }
    Ok(token)
}

/// `gh`'s own words, plus the route it cannot know about.
///
/// MEASURED: with no credential at all, `gh auth token` exits 1 and
/// writes "no oauth token found for github.com" to STDERR -- so the
/// failure branch, not the empty-stdout one, is where an
/// unauthenticated user actually lands. Both get this hint, because
/// which branch fires depends on the `gh` version rather than on
/// anything the user did.
///
/// `gh`'s message stays first and verbatim: it is accurate, and it is
/// what a user will search for. What it cannot say is that Headstate
/// may simply not be able to SEE a token the user has set -- an app
/// launched from a desktop menu inherits the session environment, not
/// the shell's, so a variable exported in a shell profile is invisible
/// to it. That is the case this whole change exists for, and a message
/// that only says "not logged in" tells such a user something false.
fn with_env_hint(gh_says: &str) -> String {
    let said = gh_says.trim();
    let prefix = if said.is_empty() {
        String::new()
    } else {
        format!("{said}. ")
    };
    format!(
        "{prefix}Run `gh auth login`, or if you authenticate with GITHUB_TOKEN, \
         make sure that variable is set where Headstate is launched from -- an \
         app started from a desktop menu does not see variables exported in \
         your shell profile."
    )
}

/// Every location searched, for the not-found message.
///
/// Built from the same lists the search walks, so the message cannot claim
/// to have looked somewhere it did not.
fn searched_locations() -> String {
    let mut dirs = user_fallback_dirs();
    dirs.extend(GH_FALLBACK_DIRS.iter().map(|d| (*d).to_string()));
    dirs.join(", ")
}

/// The user's home directory.
///
/// Windows sets `USERPROFILE`, not `HOME` -- only Git-Bash and MSYS
/// shells set the latter, and a GUI-launched app is not started from
/// one. Extracted so the two callers cannot drift: `default_worktree_dirs`
/// read `HOME` unconditionally, which left a first-run Windows user with
/// an empty worktrees view AND cost the Docker page its provenance,
/// since image origins resolve against those same directories.
///
/// # A test build has no real home (#1535)
///
/// Under `cfg(test)` this answers [`test_home::current`] -- `None`
/// unless the test set a fixture home -- and never reads the process
/// environment. Every path this app derives under `~/.claude` (the
/// session registry, the transcript corpus, the handoff file, the global
/// `CLAUDE.md`) starts here, so no test can reach the developer's real
/// `~/.claude` by any call chain, however indirect. Tests that read the
/// real registry passed or failed on whatever happened to be running
/// (#1315): a merge-queue flake waiting to burn a release commit
/// (#1048). `invariants.rs` checks that nothing resolves the home
/// directory around this function.
pub fn home_dir() -> Option<std::path::PathBuf> {
    #[cfg(test)]
    return test_home::current();
    #[cfg(not(test))]
    env_home()
}

/// The home directory the environment names. The one place it is read.
fn env_home() -> Option<std::path::PathBuf> {
    std::env::var(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
        .ok()
        .map(std::path::PathBuf::from)
}

/// What [`home_dir`] answers inside a test build.
///
/// Per THREAD, so one test's fixture home cannot leak into a test running
/// beside it, and restored on drop, so it cannot leak into the next test
/// the same thread runs. A thread the code under test spawns does not
/// inherit it and sees no home at all -- the safe direction.
#[cfg(test)]
pub mod test_home {
    use std::cell::RefCell;
    use std::path::{Path, PathBuf};

    thread_local! {
        static HOME: RefCell<Option<PathBuf>> = const { RefCell::new(None) };
    }

    /// The home this thread's test set, or `None`.
    pub fn current() -> Option<PathBuf> {
        HOME.with(|h| h.borrow().clone())
    }

    /// Restores the previous home when dropped.
    #[must_use = "the home is restored when this is dropped"]
    pub struct Scoped(Option<PathBuf>);

    impl Drop for Scoped {
        fn drop(&mut self) {
            let prev = self.0.take();
            HOME.with(|h| *h.borrow_mut() = prev);
        }
    }

    fn replace(with: Option<PathBuf>) -> Scoped {
        Scoped(HOME.with(|h| std::mem::replace(&mut *h.borrow_mut(), with)))
    }

    /// Make `home` this thread's home directory until the guard drops.
    ///
    /// A temp directory: this is how a test exercises code that derives
    /// paths from the home directory.
    pub fn set(home: &Path) -> Scoped {
        replace(Some(home.to_path_buf()))
    }

    /// The REAL home, for a live probe that measures this machine.
    ///
    /// Allowed only inside an `#[ignore]` test -- one a person runs on
    /// purpose, never CI or the merge queue -- and `invariants.rs`
    /// enforces that. Such a probe may READ real data. It must never
    /// write, move or delete anything under the home it gets here.
    pub fn real_for_a_live_probe() -> Scoped {
        replace(super::env_home())
    }
}

/// Per-user install locations that cannot be written as constants.
///
/// winget and Scoop install under the user's profile, so the path depends
/// on who is logged in. Empty on non-Windows, where the constants above
/// already cover the realistic locations.
pub(crate) fn user_fallback_dirs() -> Vec<String> {
    if !cfg!(windows) {
        return Vec::new();
    }
    let Ok(profile) = std::env::var("USERPROFILE") else {
        return Vec::new();
    };
    vec![
        format!(r"{profile}\AppData\Local\Microsoft\WinGet\Links"),
        format!(r"{profile}\scoop\shims"),
    ]
}

/// The `gh` executable's filename on this platform.
///
/// `gh` on Unix, `gh.exe` on Windows. `EXE_SUFFIX` is a compile-time
/// constant, so this costs nothing and needs no `cfg`.
fn gh_exe() -> String {
    format!("gh{}", std::env::consts::EXE_SUFFIX)
}

/// Directories to search for `gh` beyond the inherited `PATH`.
///
/// A GUI-launched .app does NOT inherit the shell's PATH. On a clean Mac it
/// gets `/usr/bin:/bin:/usr/sbin:/sbin`, and Homebrew installs `gh` outside
/// all of those -- so `Command::new("gh")` fails with NotFound even though
/// `gh` works fine in the user's terminal. Verified: `env -i
/// PATH=/usr/bin:/bin:/usr/sbin:/sbin gh` -> "command not found".
///
/// Ordered most- to least-common within each platform. Chosen per target
/// rather than one merged list: a merged list makes every platform pay to
/// stat paths that cannot exist there, and buries why each entry is here.
#[cfg(target_os = "macos")]
const GH_FALLBACK_DIRS: &[&str] = &[
    // Apple Silicon Homebrew, Intel Homebrew, MacPorts, system.
    "/opt/homebrew/bin",
    "/usr/local/bin",
    "/opt/local/bin",
    "/usr/bin",
];

/// Where `git` lives, beyond `PATH`.
///
/// Same GUI-PATH problem as `gh`, and worse in consequence. A machine
/// where git is only at `/opt/homebrew/bin/git` -- Homebrew, `mise`,
/// `asdf`, anything but the Xcode command line tools -- loses every
/// worktree and branch feature. Xcode's shim at `/usr/bin/git` is last
/// because it prompts to install the CLT if they are absent, so a
/// Homebrew git found first is both faster and quieter.
#[cfg(target_os = "macos")]
const GIT_FALLBACK_DIRS: &[&str] = &[
    "/opt/homebrew/bin",
    "/usr/local/bin",
    "/opt/local/bin",
    "/usr/bin",
];

/// Linux has no PATH-stripping equivalent of the macOS .app problem, but a
/// desktop launcher can still start with a minimal environment, so the same
/// belt-and-braces search applies. These are where distro packages, the
/// official .deb, and manual installs land.
#[cfg(all(unix, not(target_os = "macos")))]
const GH_FALLBACK_DIRS: &[&str] = &[
    "/usr/bin",
    "/usr/local/bin",
    "/snap/bin",
    "/home/linuxbrew/.linuxbrew/bin",
];

/// Where distro packages and manual installs put `git`.
#[cfg(all(unix, not(target_os = "macos")))]
const GIT_FALLBACK_DIRS: &[&str] = &[
    "/usr/bin",
    "/usr/local/bin",
    "/home/linuxbrew/.linuxbrew/bin",
];

/// Windows installs `gh` via winget, the MSI, or Chocolatey/Scoop shims.
/// The absolute paths here are only the machine-wide ones -- per-user
/// locations depend on the profile directory and are resolved at runtime by
/// `user_fallback_dirs` instead.
#[cfg(windows)]
const GH_FALLBACK_DIRS: &[&str] = &[
    r"C:\Program Files\GitHub CLI\bin",
    r"C:\Program Files (x86)\GitHub CLI\bin",
    r"C:\ProgramData\chocolatey\bin",
];

/// Where Git for Windows lands. `cmd` before `bin`: `cmd\git.exe` is the
/// wrapper meant for use outside a Git-Bash shell, which is exactly the
/// context a GUI app spawns from.
#[cfg(windows)]
const GIT_FALLBACK_DIRS: &[&str] = &[
    r"C:\Program Files\Git\cmd",
    r"C:\Program Files\Git\bin",
    r"C:\Program Files (x86)\Git\cmd",
    r"C:\ProgramData\chocolatey\bin",
];

/// Where Claude Code installs, beyond `PATH`.
///
/// Same problem as `gh`: the official installer puts it in
/// `~/.local/bin`, which a GUI app's PATH does not include.
///
/// Less load-bearing than the `gh` list, though. The Claudify command is
/// copied to the clipboard and pasted into the user's own terminal, which
/// IS a login shell and resolves `claude` fine. This only lets the app
/// say "not installed" rather than leaving the user to discover it as a
/// `command not found` after pasting.
fn claude_fallback_dirs() -> Vec<String> {
    let mut dirs = Vec::new();
    if let Some(home) = home_dir() {
        let home = home.to_string_lossy();
        dirs.push(format!("{home}/.local/bin"));
        dirs.push(format!("{home}/.claude/local"));
        if cfg!(windows) {
            dirs.push(format!(r"{home}\AppData\Local\Programs\claude"));
        }
    }
    dirs.extend(GH_FALLBACK_DIRS.iter().map(|d| (*d).to_string()));
    dirs
}

/// Locate the Claude Code binary, or `None`.
///
/// `HEADSTATE_CLAUDE` overrides everything, matching `HEADSTATE_GH`.
pub fn find_claude() -> Option<std::path::PathBuf> {
    // Routed through the shared search when `git` needed the same one
    // (#1125). This function previously carried its own copy of the
    // three tiers; the copy had drifted -- it never consulted
    // `user_fallback_dirs`, so a winget or Scoop install of Claude Code
    // was invisible to it while the same install of `gh` was found.
    let fallbacks = claude_fallback_dirs();
    let fallbacks: Vec<&str> = fallbacks.iter().map(String::as_str).collect();
    find_exe_with(
        &format!("claude{}", std::env::consts::EXE_SUFFIX),
        &fallbacks,
        std::env::var("PATH").ok().as_deref(),
        std::env::var("HEADSTATE_CLAUDE").ok().as_deref(),
    )
}

/// Locate the `gh` binary: `PATH` first, then the known install locations.
///
/// Returns the path to run. `None` means `gh` is genuinely not installed,
/// which is a different message from "installed but not logged in".
pub fn find_gh() -> Option<std::path::PathBuf> {
    find_gh_in(GH_FALLBACK_DIRS)
}

/// The `git` executable to spawn, resolved once.
///
/// Returns the resolved path, or the bare name when the search found
/// nothing. Falling back to `"git"` rather than failing is deliberate:
/// it preserves exactly today's behaviour on a machine where the search
/// comes up empty but the process environment can still resolve it, so
/// this change can only widen the set of machines that work.
///
/// CACHED, unlike `find_gh`. The branch scan calls this hundreds of
/// times across 8 threads (`branches/scan.rs:41`), and a per-call
/// search would stat every fallback directory each time. `gh` is called
/// once per token read and needs no cache.
///
/// The cache also means `HEADSTATE_GIT` is read once per process. That
/// is the same contract `find_gh` has in practice and the one #481
/// argues for: a process-global that changes under a running scan is a
/// worse failure than one that requires a restart.
pub fn git_program() -> &'static std::path::Path {
    static RESOLVED: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();
    RESOLVED.get_or_init(|| find_git().unwrap_or_else(|| std::path::PathBuf::from(git_exe())))
}

/// The `git` executable's filename on this platform.
fn git_exe() -> String {
    format!("git{}", std::env::consts::EXE_SUFFIX)
}

/// Where `git` actually is, or `None` if the search came up empty.
///
/// `None` is NOT "git is not installed" -- the process may still
/// resolve it through an environment this search cannot see. It means
/// "we could not locate it ourselves", which is why `git_program`
/// degrades to the bare name rather than reporting an absence.
pub fn find_git() -> Option<std::path::PathBuf> {
    find_git_in(GIT_FALLBACK_DIRS)
}

/// `find_git` with the fallback list injected, for the same testability
/// reason `find_gh_in` exists.
pub fn find_git_in(fallbacks: &[&str]) -> Option<std::path::PathBuf> {
    find_exe_with(
        &git_exe(),
        fallbacks,
        std::env::var("PATH").ok().as_deref(),
        std::env::var("HEADSTATE_GIT").ok().as_deref(),
    )
}

/// The locations searched, for an error message that can be acted on.
///
/// Built from the same constant the search uses, so a message can never
/// name a directory that was not actually looked in.
pub fn git_searched() -> String {
    GIT_FALLBACK_DIRS.join(", ")
}

/// `find_gh` with the fallback list injected, so the fallback branch --
/// the entire fix for a GUI app's PATH not containing Homebrew -- is
/// testable without depending on what is installed on the test machine.
pub fn find_gh_in(fallbacks: &[&str]) -> Option<std::path::PathBuf> {
    find_gh_with(
        fallbacks,
        std::env::var("PATH").ok().as_deref(),
        std::env::var("HEADSTATE_GH").ok().as_deref(),
    )
}

/// The same search with the ENVIRONMENT injected.
///
/// The tests for this replaced the process's `PATH` with a temp
/// directory holding only a fake `gh`. `PATH` is process-global, so
/// under `--test-threads=8` every concurrent spawn of `git` elsewhere
/// in the suite failed with ENOENT for the duration (#481). Injecting
/// the environment tests the same logic without editing everyone's.
pub fn find_gh_with(
    fallbacks: &[&str],
    path: Option<&str>,
    explicit: Option<&str>,
) -> Option<std::path::PathBuf> {
    find_exe_with(&gh_exe(), fallbacks, path, explicit)
}

/// The search itself, with the executable name injected.
///
/// Extracted from `find_gh_with` when `git` needed the identical
/// three-tier search (#1125). The ORDER is the contract and is shared:
/// an explicit override, then `PATH`, then per-user installs, then
/// machine-wide fallbacks. Anything that searched fallbacks before
/// `PATH` would ignore a deliberately-installed binary in favour of
/// whatever a package manager left lying around.
pub fn find_exe_with(
    exe: &str,
    fallbacks: &[&str],
    path: Option<&str>,
    explicit: Option<&str>,
) -> Option<std::path::PathBuf> {
    // An explicit override wins over everything: the escape hatch for a
    // non-standard install, and the only thing a user can act on when the
    // fallback list does not cover their setup.
    if let Some(explicit) = explicit {
        let p = std::path::PathBuf::from(explicit);
        if p.is_file() {
            return Some(p);
        }
    }
    // `PATH` next so an explicitly-installed gh beats the fallbacks.
    if let Some(path) = path {
        for dir in std::env::split_paths(path) {
            let candidate = dir.join(exe);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    // Per-user installs before machine-wide ones: if a user installed gh
    // for themselves, that is the one they mean.
    for dir in user_fallback_dirs() {
        let candidate = std::path::Path::new(&dir).join(exe);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    for dir in fallbacks {
        let candidate = std::path::Path::new(dir).join(exe);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

/// A token from the environment, in the order `gh` itself prefers.
///
/// `gh auth token` already honours these, and a subprocess inherits the
/// environment -- so on a TERMINAL launch this changes nothing. It
/// matters for a DESKTOP launch, where the app inherits the session
/// environment rather than the shell's: a `GITHUB_TOKEN` exported in
/// `~/.bashrc` is simply not there for `gh` to find, and a user whose
/// only credential is that variable is told they are not logged in.
///
/// GH_TOKEN wins over GITHUB_TOKEN because that is `gh`'s own
/// precedence. Diverging would hand the app a different token from the
/// one the user's terminal uses, which is worse than supporting neither.
///
/// Empty and whitespace-only values are NOT credentials: they would
/// otherwise become an empty bearer token and fail as a confusing 401
/// much later -- the same failure the empty-stdout guard on the `gh`
/// path already exists to prevent.
fn token_from_env() -> Option<String> {
    ["GH_TOKEN", "GITHUB_TOKEN"]
        .iter()
        .filter_map(|k| std::env::var(k).ok())
        .map(|v| v.trim().to_string())
        .find(|v| !v.is_empty())
}

/// The token, from the environment or from `gh`.
///
/// NOT unit-tested end to end, deliberately. `gh auth token` inherits
/// the same variables this reads and returns the same string, so on any
/// machine with `gh` installed the two paths are indistinguishable by
/// result -- and `find_gh` searches hardcoded fallback directories, so
/// emptying PATH does not make `gh` unreachable either. Two attempts at
/// such a test passed with the environment lookup deleted.
///
/// `token_from_env` carries the rules that CAN be tested: precedence,
/// trimming, and rejecting empty values.
pub fn read_token() -> Result<String, AuthError> {
    // Before shelling out: if the token is already here, `gh` would only
    // hand back the same value, and it may not be installed at all.
    if let Some(token) = token_from_env() {
        return Ok(token);
    }
    let gh = find_gh().ok_or_else(|| AuthError::GhNotFound {
        searched: searched_locations(),
    })?;
    let mut cmd = crate::subprocess::background(&gh);
    cmd.args(["auth", "token"]);
    ask_gh(cmd, GH_LIMIT)
}

/// How long `gh auth token` may take. It makes no network call, so this is
/// far past a slow disk or a keychain; what it stops is a `gh` that hangs.
const GH_LIMIT: std::time::Duration = std::time::Duration::from_secs(15);

/// Bounded, because this runs on the main thread before the window opens: a
/// `gh` that never finished left the app never appearing at all (#2160).
fn ask_gh(cmd: std::process::Command, limit: std::time::Duration) -> Result<String, AuthError> {
    use crate::subprocess::{self, Failure, OnExpiry};
    match subprocess::run(cmd, None, limit, OnExpiry::KillTree) {
        Ok(out) => read_token_from(out),
        Err(Failure::Io(e)) if e.kind() == std::io::ErrorKind::NotFound => {
            Err(AuthError::GhNotFound {
                searched: searched_locations(),
            })
        }
        Err(Failure::Io(e)) => Err(AuthError::Io(e)),
        Err(Failure::Expired(d) | Failure::Silent(d)) => Err(AuthError::GhNoAnswer(d.as_secs())),
    }
}

pub fn build_client(token: &str) -> Result<octocrab::Octocrab, AuthError> {
    octocrab::Octocrab::builder()
        .personal_token(token.to_string())
        // Without these, octocrab's Config leaves every timeout as None. A
        // hung TCP connection -- a closed laptop lid, a captive portal that
        // blackholes rather than resets -- then never returns and never
        // errors, and the poll loop awaits it forever: no error banner, no
        // next tick, silent stale data for the rest of the session.
        //
        // These bound the transport. `poll::FETCH_TIMEOUT` bounds the whole
        // request on top, because a server that trickles bytes can keep a
        // read alive indefinitely without ever tripping a read timeout.
        .set_connect_timeout(Some(std::time::Duration::from_secs(10)))
        .set_read_timeout(Some(std::time::Duration::from_secs(30)))
        .set_write_timeout(Some(std::time::Duration::from_secs(30)))
        // Reads own a bounded, observable retry policy. The shared client
        // must never automatically replay a GraphQL/REST write after a 5xx.
        .add_retry_config(octocrab::service::middleware::retry::RetryConfig::None)
        .build()
        .map_err(AuthError::ClientBuild)
}

#[cfg(test)]
mod tests {

    /// The `git` search, with the environment injected for the reason
    /// `find_gh_with`'s doc comment gives: `PATH` is process-global and
    /// editing it under `--test-threads=8` broke every concurrent spawn
    /// in the suite (#481).
    mod git_search {
        use super::super::find_exe_with;

        /// A fake executable, since the search tests `is_file`.
        fn touch(dir: &std::path::Path, name: &str) -> std::path::PathBuf {
            let p = dir.join(name);
            std::fs::write(&p, "").unwrap();
            p
        }

        #[test]
        fn an_explicit_override_wins_over_path() {
            let tmp = tempfile::tempdir().unwrap();
            let on_path = tmp.path().join("onpath");
            let explicit_dir = tmp.path().join("explicit");
            std::fs::create_dir_all(&on_path).unwrap();
            std::fs::create_dir_all(&explicit_dir).unwrap();
            touch(&on_path, "git");
            let want = touch(&explicit_dir, "git");

            let got = find_exe_with(
                "git",
                &[],
                Some(on_path.to_str().unwrap()),
                Some(want.to_str().unwrap()),
            );
            assert_eq!(got.as_deref(), Some(want.as_path()));
        }

        /// The ordering that matters most: a git the user deliberately
        /// installed must beat whatever a package manager left in a
        /// fallback directory.
        #[test]
        fn path_wins_over_the_fallbacks() {
            let tmp = tempfile::tempdir().unwrap();
            let on_path = tmp.path().join("onpath");
            let fallback = tmp.path().join("fallback");
            std::fs::create_dir_all(&on_path).unwrap();
            std::fs::create_dir_all(&fallback).unwrap();
            let want = touch(&on_path, "git");
            touch(&fallback, "git");

            let got = find_exe_with(
                "git",
                &[fallback.to_str().unwrap()],
                Some(on_path.to_str().unwrap()),
                None,
            );
            assert_eq!(got.as_deref(), Some(want.as_path()));
        }

        /// The whole point of the change: a GUI-launched app whose PATH
        /// does not contain the git the user actually has.
        #[test]
        fn a_fallback_is_found_when_path_has_nothing() {
            let tmp = tempfile::tempdir().unwrap();
            let empty = tmp.path().join("empty");
            let fallback = tmp.path().join("fallback");
            std::fs::create_dir_all(&empty).unwrap();
            std::fs::create_dir_all(&fallback).unwrap();
            let want = touch(&fallback, "git");

            let got = find_exe_with(
                "git",
                &[fallback.to_str().unwrap()],
                Some(empty.to_str().unwrap()),
                None,
            );
            assert_eq!(got.as_deref(), Some(want.as_path()));
        }

        /// An override naming something that is not there must NOT be
        /// honoured -- it falls through to the real search rather than
        /// returning a path that cannot be spawned.
        #[test]
        fn a_missing_override_does_not_win() {
            let tmp = tempfile::tempdir().unwrap();
            let on_path = tmp.path().join("onpath");
            std::fs::create_dir_all(&on_path).unwrap();
            let want = touch(&on_path, "git");

            let got = find_exe_with(
                "git",
                &[],
                Some(on_path.to_str().unwrap()),
                Some(tmp.path().join("nope").to_str().unwrap()),
            );
            assert_eq!(got.as_deref(), Some(want.as_path()));
        }

        #[test]
        fn nothing_anywhere_is_none() {
            let tmp = tempfile::tempdir().unwrap();
            let empty = tmp.path().join("empty");
            std::fs::create_dir_all(&empty).unwrap();
            assert!(find_exe_with("git", &[], Some(empty.to_str().unwrap()), None).is_none());
        }

        /// `git_program` degrades to the bare name rather than failing,
        /// so a machine where the search finds nothing behaves exactly
        /// as it did before this change.
        #[test]
        fn the_program_falls_back_to_the_bare_name() {
            let p = super::super::git_program();
            assert!(
                p.is_absolute()
                    || p == std::path::Path::new("git")
                    || p == std::path::Path::new("git.exe")
            );
        }
    }
    /// A user whose ONLY credential is `GITHUB_TOKEN` gets nothing from
    /// a desktop launch: the app inherits the session environment, not
    /// the shell's, so a variable exported in `~/.bashrc` is simply not
    /// there for the `gh` subprocess to inherit. Reading it directly is
    /// what makes a terminal launch, a `.desktop` Environment= entry,
    /// and CI all work.
    #[test]
    fn a_token_in_the_environment_is_used() {
        temp_env::with_vars(
            [
                ("GH_TOKEN", None::<&str>),
                ("GITHUB_TOKEN", Some("ghp_from_env")),
            ],
            || assert_eq!(token_from_env().as_deref(), Some("ghp_from_env")),
        );
    }

    /// `gh` prefers GH_TOKEN over GITHUB_TOKEN, and so must this -- or a
    /// user with both set gets a different token from the app than from
    /// their terminal, which is worse than not supporting either.
    #[test]
    fn gh_token_wins_over_github_token() {
        temp_env::with_vars(
            [
                ("GH_TOKEN", Some("ghp_gh")),
                ("GITHUB_TOKEN", Some("ghp_github")),
            ],
            || assert_eq!(token_from_env().as_deref(), Some("ghp_gh")),
        );
    }

    /// An empty or whitespace-only variable is NOT a credential. Treating
    /// it as one produces an empty bearer token and a 401 much later,
    /// which is the same confusing failure the empty-stdout guard on the
    /// `gh` path already exists to prevent.
    #[test]
    fn an_empty_variable_is_not_a_token() {
        temp_env::with_vars(
            [("GH_TOKEN", Some("")), ("GITHUB_TOKEN", Some("   "))],
            || assert_eq!(token_from_env(), None),
        );
    }

    /// Surrounding whitespace is stripped, matching how the `gh` path
    /// already trims its stdout. A trailing newline from a `.env` file
    /// must not become part of the bearer token.
    #[test]
    fn a_token_is_trimmed() {
        temp_env::with_vars(
            [
                ("GH_TOKEN", None::<&str>),
                ("GITHUB_TOKEN", Some("  ghp_padded\n")),
            ],
            || assert_eq!(token_from_env().as_deref(), Some("ghp_padded")),
        );
    }

    #[test]
    fn no_variables_means_no_token() {
        temp_env::with_vars(
            [("GH_TOKEN", None::<&str>), ("GITHUB_TOKEN", None::<&str>)],
            || assert_eq!(token_from_env(), None),
        );
    }

    use super::*;
    use std::process::{ExitStatus, Output};

    /// Both platforms expose `ExitStatusExt::from_raw`, but they mean
    /// different things by "raw": Unix wants a wait(2) status, where the
    /// exit code lives in the high byte, and Windows wants the exit code
    /// itself. Passing a shifted value on Windows would make every
    /// "failed" case look like exit code 256 -- still non-zero, so the
    /// tests would pass for the wrong reason.
    fn exit_status(code: i32) -> ExitStatus {
        #[cfg(unix)]
        {
            use std::os::unix::process::ExitStatusExt;
            ExitStatus::from_raw(code << 8)
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::ExitStatusExt;
            ExitStatus::from_raw(code as u32)
        }
    }

    fn output(code: i32, stdout: &str, stderr: &str) -> Output {
        Output {
            status: exit_status(code),
            stdout: stdout.as_bytes().to_vec(),
            stderr: stderr.as_bytes().to_vec(),
        }
    }

    #[test]
    fn trims_the_token() {
        let t = read_token_from(output(0, "gho_abc123\n", "")).unwrap();
        assert_eq!(t, "gho_abc123");
    }

    #[test]
    fn reports_logged_out() {
        let err = read_token_from(output(1, "", "not logged in")).unwrap_err();
        assert!(matches!(err, AuthError::GhNotLoggedIn(_)));
    }

    /// MEASURED: with no credential, `gh auth token` exits 1 and writes
    /// "no oauth token found for github.com" to STDERR. So this -- not
    /// the empty-stdout branch -- is where an unauthenticated user
    /// actually lands, and it is the message they will read.
    #[test]
    fn a_failed_gh_still_explains_the_environment_route() {
        let err =
            read_token_from(output(1, "", "no oauth token found for github.com")).unwrap_err();
        let msg = err.to_string();
        // gh's own words survive: accurate, and what a user will search.
        assert!(msg.contains("no oauth token found"), "{msg}");
        assert!(
            msg.contains("gh auth login"),
            "must name the login route: {msg}"
        );
        assert!(
            msg.contains("GITHUB_TOKEN"),
            "must name the env-var route: {msg}"
        );
    }

    /// A failure with nothing on stderr must not produce a message that
    /// opens with a stray separator.
    #[test]
    fn a_silent_failure_still_gives_guidance() {
        let msg = read_token_from(output(1, "", "")).unwrap_err().to_string();
        assert!(msg.contains("gh auth login"), "{msg}");
        assert!(!msg.contains(": ."), "no empty prefix: {msg}");
    }

    /// A zero exit with empty stdout. NOT what `gh` does today -- it
    /// exits 1 and writes to stderr, which the test above covers -- but
    /// a version that returned success with nothing would otherwise
    /// produce an empty bearer token and a confusing 401 much later.
    #[test]
    fn empty_stdout_is_logged_out_not_a_valid_token() {
        let err = read_token_from(output(0, "   \n", "")).unwrap_err();
        assert!(matches!(err, AuthError::GhNotLoggedIn(_)));

        // Both branches carry the guidance, because which one fires
        // depends on the `gh` version rather than on anything the user
        // did.
        let msg = err.to_string();
        assert!(
            msg.contains("gh auth login"),
            "must name the login route: {msg}"
        );
        assert!(
            msg.contains("GITHUB_TOKEN"),
            "must name the env-var route: {msg}"
        );
    }

    /// A `gh` that hangs is given up on, and is not called logged out
    /// (#2160).
    #[cfg(unix)]
    #[test]
    fn a_gh_that_hangs_is_given_up_on() {
        use std::time::{Duration, Instant};
        let sh = |script: &str| {
            let mut cmd = crate::subprocess::background("/bin/sh");
            cmd.args(["-c", script]);
            cmd
        };
        let token = ask_gh(sh("echo tok"), Duration::from_secs(30)).unwrap();
        assert_eq!(token, "tok");

        let started = Instant::now();
        let err = ask_gh(sh("sleep 60"), Duration::from_secs(1)).unwrap_err();
        assert!(started.elapsed() < Duration::from_secs(20));
        assert!(matches!(err, AuthError::GhNoAnswer(1)), "{err}");
        assert!(!err.to_string().contains("not logged in"), "{err}");
    }

    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;

    /// A stand-in `gh`, named as this platform names it.
    ///
    /// Uses `gh_exe()` rather than a literal "gh" so these tests exercise
    /// the same name resolution the app does -- a hardcoded "gh" here
    /// would let a Windows-broken search pass every test.
    fn fake_gh(dir: &std::path::Path) -> std::path::PathBuf {
        std::fs::create_dir_all(dir).unwrap();
        let p = dir.join(gh_exe());
        std::fs::write(&p, "#!/bin/sh\necho tok\n").unwrap();
        // Executability only matters on Unix, and `from_mode` does not
        // exist on Windows. The search checks `is_file`, not the mode.
        #[cfg(unix)]
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        p
    }

    // The whole point: a GUI app's PATH does not include Homebrew, so
    // discovery must not depend on PATH alone.
    #[test]
    fn finds_gh_via_path() {
        let t = tempfile::TempDir::new().unwrap();
        let tmp = t.path().join("path");
        let bin = fake_gh(&tmp);
        // Injected, not edited: replacing the process PATH broke every
        // concurrent `git` spawn in the suite (#481).
        assert_eq!(find_gh_with(&[], tmp.to_str(), None), Some(bin.clone()));
    }

    #[test]
    fn explicit_override_wins_over_path() {
        let t = tempfile::TempDir::new().unwrap();
        let a = t.path().join("a");
        let b = t.path().join("b");
        fake_gh(&a);
        let want = fake_gh(&b);
        assert_eq!(
            find_gh_with(&[], a.to_str(), want.to_str()),
            Some(want.clone())
        );
    }

    // An override pointing at nothing must fall through, not hard-fail.
    #[test]
    fn bogus_override_falls_back_to_path() {
        let t = tempfile::TempDir::new().unwrap();
        let tmp = t.path().join("fb");
        let bin = fake_gh(&tmp);
        assert_eq!(
            find_gh_with(&[], tmp.to_str(), Some("/nonexistent/gh")),
            Some(bin.clone())
        );
    }

    // THE REGRESSION TEST for the v1.0.0 hang. A GUI-launched .app gets
    // PATH=/usr/bin:/bin:/usr/sbin:/sbin, which excludes Homebrew, so
    // PATH-only lookup found nothing and the app reported "gh not
    // installed" to a user whose terminal `gh` works fine.
    #[test]
    fn finds_gh_outside_path_via_fallback_dirs() {
        let t = tempfile::TempDir::new().unwrap();
        let brew = t.path().join("brew");
        let want = fake_gh(&brew);
        let empty = t.path().join("nopath");
        std::fs::create_dir_all(&empty).unwrap();
        let fallbacks = [brew.to_str().unwrap()];
        // A PATH with no gh on it at all, as a GUI app sees.
        assert_eq!(
            find_gh_with(&fallbacks, empty.to_str(), None),
            Some(want.clone())
        );
    }

    #[test]
    fn returns_none_when_gh_is_nowhere() {
        let t = tempfile::TempDir::new().unwrap();
        let empty = t.path().join("empty");
        std::fs::create_dir_all(&empty).unwrap();
        // Only meaningful if the machine has no gh in a fallback dir.
        if GH_FALLBACK_DIRS
            .iter()
            .all(|d| !std::path::Path::new(d).join("gh").is_file())
        {
            assert_eq!(find_gh_with(GH_FALLBACK_DIRS, empty.to_str(), None), None);
        }
    }

    /// The executable name must follow the platform. Windows installs
    /// `gh.exe`, so a hardcoded "gh" finds nothing and the app tells a
    /// user with gh installed that it is not installed.
    #[test]
    fn the_executable_name_follows_the_platform() {
        let want = if cfg!(windows) { "gh.exe" } else { "gh" };
        assert_eq!(gh_exe(), want);
    }

    /// A file named plain `gh` must NOT satisfy the search on Windows --
    /// that is the bug. On Unix it must, since that is the real name.
    #[test]
    fn a_bare_gh_file_matches_only_where_that_is_the_real_name() {
        let t = tempfile::TempDir::new().unwrap();
        let tmp = t.path().join("bare");
        std::fs::create_dir_all(&tmp).unwrap();
        let bare = tmp.join("gh");
        std::fs::write(&bare, "x").unwrap();

        let found = find_gh_with(&[], tmp.to_str(), None);
        if cfg!(windows) {
            assert_eq!(found, None, "a bare `gh` is not an executable on Windows");
        } else {
            assert_eq!(found, Some(bare.clone()));
        }
    }

    /// The fallback list is per-platform, so it must never contain paths
    /// that belong to a different OS -- searching Homebrew on Windows is
    /// wasted work and, worse, appears in the not-found message.
    #[test]
    fn fallback_dirs_belong_to_this_platform() {
        for dir in GH_FALLBACK_DIRS {
            if cfg!(windows) {
                assert!(dir.contains(':'), "{dir} is not a Windows path");
            } else {
                assert!(dir.starts_with('/'), "{dir} is not a Unix path");
            }
        }
    }

    /// The not-found message must name the places actually searched. It
    /// used to hardcode the macOS list, which told a Windows user the app
    /// had looked in /opt/homebrew -- somewhere it never looked.
    #[test]
    fn the_not_found_message_names_only_real_search_locations() {
        let msg = AuthError::GhNotFound {
            searched: searched_locations(),
        }
        .to_string();
        assert!(msg.contains("HEADSTATE_GH"), "must name the escape hatch");
        for dir in GH_FALLBACK_DIRS {
            assert!(msg.contains(dir), "message omits {dir}");
        }
        if cfg!(windows) {
            assert!(
                !msg.contains("/opt/homebrew"),
                "message names a macOS path on Windows"
            );
        }
    }
}

#[cfg(test)]
mod live {
    use super::*;

    /// Reproduces the v1.0.0 launch condition: the PATH a GUI-launched
    /// .app actually receives on a clean Mac. Run manually:
    /// `cargo test --lib live_gui_path -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_gui_path_still_finds_gh() {
        temp_env::with_vars(
            [
                ("PATH", Some("/usr/bin:/bin:/usr/sbin:/sbin")),
                ("HEADSTATE_GH", None),
            ],
            || {
                let found = find_gh();
                println!("gh on a GUI PATH: {found:?}");
                assert!(found.is_some(), "gh must be findable off-PATH");
                let token = read_token();
                println!("read_token ok: {}", token.is_ok());
                assert!(token.is_ok(), "token read must succeed: {token:?}");
            },
        );
    }
}
