//! Local and remote branches, per repository, with cleanup of merged ones.
//!
//! Separate from `worktrees` because the questions differ: a worktree
//! is a directory that may hold uncommitted work, while a branch is a
//! ref whose only real question is whether its content already landed.
//! They share the git helper and the patch-id technique, not the model.

pub mod cache;
pub mod delete;
pub mod model;
mod patches;
pub mod scan;

pub use delete::{
    delete_local, delete_local_with_progress, delete_remote, delete_remote_with_progress,
    DeleteOutcome, DeleteProgress,
};
pub use model::{Branch, Deletable, Location, MergedHow};
pub use scan::{scan, scan_cached, scan_cached_with_progress, Progress};
