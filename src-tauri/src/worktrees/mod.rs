//! Local git worktree discovery.
//!
//! Agents create worktrees; pull requests merge; the worktrees stay. On
//! this machine that is 202 worktrees across 6 repositories in a `~/code`
//! totalling 270 GB, which is how a disk fills up silently.
//!
//! Discovery asks GIT rather than scanning for `.git` files: git owns the
//! truth about which worktrees exist, so there is no orphan-guessing and
//! no false positives from a stale directory.
//!
//! Nothing here talks to GitHub. It is local disk work and deliberately
//! runs off the poll loop.

mod assess;
/// GitHub's record of a merged pull request, as a positive merge signal
/// run AFTER the offline scan (#1440). The one exception to "nothing here
/// talks to GitHub" above, and deliberately outside `scan`.
pub mod github;
mod model;
pub(crate) mod scan;
/// Starting work from a Jira ticket (#2045): the one place a worktree is
/// CREATED.
pub mod start;
/// Submodule state per worktree (#1138).
pub mod submodule;
mod update;

pub use assess::{assess, Assessment};
// `Repo` is still the payload `RepoScan` carries, so it stays exported
// even though #951 left `list_worktrees`' signature naming only the scan.
#[allow(unused_imports)]
pub use model::{Repo, Safety, Worktree};
// `git` is the ONE bounded git invocation in this crate, and the
// repository browser (#1031) needs it for exactly the reason `branches`
// already did: a git call that hangs must become an answer rather than
// park a `spawn_blocking` thread forever. Re-exported rather than
// re-implemented, so `GIT_TIMEOUT` and the spawn retry cover the browser
// too.
pub(crate) use scan::git;
pub use scan::{
    classify_main_checkout, classify_repo_streaming, fetch_refs, head_oid, prune_worktrees,
    pull_checkout, remove_orphan, remove_worktree, remove_worktree_asking,
    remove_worktree_discarding, remove_worktree_forced, remove_worktrees_with_progress,
    repo_identity, size_repo_streaming, unlock_worktree, DiscoveryScope, RemovalOutcome, RepoScan,
};
// Update All (#1012). A loop over `pull_checkout` above, deliberately in
// its own module: the refusal set is the feature, and it is long enough
// to argue in one place rather than as a wing of the scan.
//
// `RepoUpdateOutcome` is the payload `UpdateAllReport` carries, so it
// stays exported even though production code only ever names the report
// -- the same reason `Repo` above carries the allow. A caller that wants
// to destructure an outcome must be able to name its type.
#[allow(unused_imports)]
pub use update::{
    reconcile_update_scope, repository_update_paths, update_all_observed, RepoUpdateOutcome,
    UpdateAllReport, UpdateResult, RUN_CEILING,
};
