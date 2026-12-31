//! Patch ids already worked out, so moving one ref does not cost them all.
//!
//! # Why this can be remembered when a verdict cannot
//!
//! [`super::cache`] keeps whole answers against the whole ref state, so one
//! commit in any worktree, or one fetch, discards every verdict -- and the
//! next listing paid for all of them again (#2123). Nearly all of that cost
//! is patch ids, and those are not about refs: the patch id of a commit, and
//! of the diff between two commits, are functions of commits that never
//! change. What moves is WHICH commits a branch and the default point at, and
//! that is still read from the refs on every scan.
//!
//! So nothing here can hold a verdict. A branch that moved has a new tip, so
//! its old entry is not looked up; a default branch that moved gains commits,
//! which are asked about, and may move a merge base, which is part of the key.
//!
//! # Listing only
//!
//! The delete gate does not come through here. It re-checks with
//! `scan::scan`, which measures everything, as it always has.
//!
//! Nothing is written to disk, for `cache`'s reason.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// How many repositories are remembered: the most recently listed. An entry
/// is up to 5000 mainline commits, so this is what bounds the memory.
const REPOSITORIES: usize = 8;

/// A merge base and a branch tip, both full commit ids.
pub(super) type Span = (String, String);

/// What is known about one repository. `None` for a value is a measured
/// "no patch" -- a merge commit, an empty diff -- and never a failed read,
/// which is not stored at all.
#[derive(Debug, Default, Clone)]
pub(super) struct Known {
    pub mainline: HashMap<String, Option<String>>,
    pub branches: HashMap<Span, Option<String>>,
}

static KNOWN: Mutex<Vec<(PathBuf, Arc<Known>)>> = Mutex::new(Vec::new());

/// What is already known about `dir`; empty when nothing is.
pub(super) fn recall(dir: &Path) -> Arc<Known> {
    let known = KNOWN.lock().unwrap_or_else(|e| e.into_inner());
    known
        .iter()
        .find(|(path, _)| path == dir)
        .map(|(_, k)| k.clone())
        .unwrap_or_default()
}

/// Replace what is known about `dir` with what the latest scan used, so
/// entries for commits nothing points at any more do not accumulate.
pub(super) fn remember(dir: &Path, latest: Known) {
    let mut known = KNOWN.lock().unwrap_or_else(|e| e.into_inner());
    known.retain(|(path, _)| path != dir);
    known.insert(0, (dir.to_path_buf(), Arc::new(latest)));
    known.truncate(REPOSITORIES);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_most_recent_repositories_are_kept() {
        let _guard = crate::branches::cache::SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let at = |i: usize| PathBuf::from("bounded-patches-fixture").join(i.to_string());
        for i in 0..=REPOSITORIES {
            let mut k = Known::default();
            k.mainline.insert("a".into(), None);
            remember(&at(i), k);
        }
        assert!(KNOWN.lock().unwrap_or_else(|e| e.into_inner()).len() <= REPOSITORIES);
        assert!(recall(&at(0)).mainline.is_empty());
    }
}
