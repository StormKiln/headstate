use super::identity::*;
use super::rules::Os;
use std::{
    collections::HashMap,
    io,
    path::{Path, PathBuf},
    sync::Mutex,
};

#[derive(Default)]
struct Links {
    targets: HashMap<PathBuf, PathBuf>,
    seen: Mutex<Vec<PathBuf>>,
}
impl Links {
    fn link(mut self, from: &str, to: &str) -> Self {
        self.targets.insert(PathBuf::from(from), PathBuf::from(to));
        self
    }
    fn touched_under(&self, prefix: &str) -> bool {
        self.seen
            .lock()
            .unwrap()
            .iter()
            .any(|p| p.starts_with(prefix))
    }
}
impl LinkFs for Links {
    fn link_target(&self, path: &Path) -> io::Result<Option<PathBuf>> {
        self.seen.lock().unwrap().push(path.to_path_buf());
        Ok(self.targets.get(path).cloned())
    }
}
fn chain(root: &str, links: &Links, opt_in: bool) -> Chain {
    protected_chain(
        Path::new(root),
        Path::new("/h"),
        Path::new("/h"),
        Os::Macos,
        opt_in,
        links,
    )
}

#[test]
fn a_plain_root_is_clear_and_resolved_to_itself() {
    let links = Links::default();
    assert_eq!(
        chain("/h/code/repo", &links, false),
        Chain::Clear(PathBuf::from("/h/code/repo"))
    );
}

#[test]
fn a_root_inside_a_protected_folder_is_never_stated() {
    let links = Links::default();
    assert_eq!(chain("/h/Documents/code", &links, false), Chain::Protected);
    assert!(
        !links.touched_under("/h/Documents"),
        "{:?}",
        links.seen.lock().unwrap()
    );
}

#[test]
fn a_symlink_root_into_documents_is_protected_without_touching_documents() {
    let links = Links::default().link("/h/code", "/h/Documents/code");
    assert_eq!(chain("/h/code", &links, false), Chain::Protected);
    assert!(!links.touched_under("/h/Documents"));
}

#[test]
fn a_symlink_to_documents_with_a_root_beneath_it_is_protected() {
    let links = Links::default().link("/h/work", "/h/Documents");
    assert_eq!(chain("/h/work/repo", &links, false), Chain::Protected);
    assert!(!links.touched_under("/h/Documents"));
}

#[test]
fn a_relative_link_target_resolves_against_the_link_parent() {
    let links = Links::default().link("/h/code/rel", "../Documents/x");
    assert_eq!(chain("/h/code/rel", &links, false), Chain::Protected);
    let ok = Links::default().link("/h/code/rel", "../other");
    assert_eq!(
        chain("/h/code/rel", &ok, false),
        Chain::Clear(PathBuf::from("/h/other"))
    );
}

#[test]
fn the_canonical_home_is_checked_too() {
    let links = Links::default();
    let result = protected_chain(
        Path::new("/real/h/Documents/x"),
        Path::new("/h"),
        Path::new("/real/h"),
        Os::Macos,
        false,
        &links,
    );
    assert_eq!(result, Chain::Protected);
}

#[test]
fn with_the_opt_in_nothing_is_protected() {
    let links = Links::default();
    assert_eq!(
        chain("/h/Documents/code", &links, true),
        Chain::Clear(PathBuf::from("/h/Documents/code"))
    );
}

#[test]
fn a_loop_of_links_is_skipped_after_forty_hops() {
    let links = Links::default().link("/h/a", "/h/b").link("/h/b", "/h/a");
    assert_eq!(chain("/h/a", &links, false), Chain::TooManyLinks);
}

#[test]
fn other_platforms_have_no_protected_folders() {
    let links = Links::default();
    let result = protected_chain(
        Path::new("/h/Documents/x"),
        Path::new("/h"),
        Path::new("/h"),
        Os::Linux,
        false,
        &links,
    );
    assert_eq!(result, Chain::Clear(PathBuf::from("/h/Documents/x")));
}

#[test]
fn the_recycle_bin_path_is_the_users_own_sid_folder() {
    let path = recycle_bin_path(Path::new("C:/"), "S-1-5-21-1");
    assert!(
        path.ends_with(Path::new("$Recycle.Bin").join("S-1-5-21-1")),
        "{path:?}"
    );
}

#[cfg(unix)]
#[test]
fn a_symlink_root_resolves_to_its_targets_identity() {
    let dir = tempfile::tempdir().unwrap();
    let real = dir.path().join("real");
    std::fs::create_dir(&real).unwrap();
    let link = dir.path().join("link");
    std::os::unix::fs::symlink(&real, &link).unwrap();
    let id = crate::disk_inventory::platform::followed_identity(&link).unwrap();
    assert_eq!(
        id,
        crate::disk_inventory::platform::followed_identity(&real).unwrap()
    );
    use super::walk::{Fs, RealFs};
    assert_eq!(
        id,
        RealFs.lstat(&real).unwrap().identity,
        "must match the walker's directory identity"
    );
}

#[cfg(target_os = "macos")]
mod iopolicy {
    use super::super::identity::{
        current_materialize_policy, set_materialize_policy, IoPolicyGuard,
    };
    const ON: i32 = 2;
    const OFF: i32 = 1;

    #[test]
    fn the_guard_turns_materialization_off_and_restores_the_prior_policy() {
        std::thread::spawn(|| {
            set_materialize_policy(ON).unwrap();
            {
                let _guard = IoPolicyGuard::enter().unwrap();
                assert_eq!(current_materialize_policy(), OFF);
            }
            assert_eq!(current_materialize_policy(), ON);
        })
        .join()
        .unwrap();
    }

    #[test]
    fn the_prior_policy_is_restored_when_the_walk_panics() {
        std::thread::spawn(|| {
            set_materialize_policy(ON).unwrap();
            let result = std::panic::catch_unwind(|| {
                let _guard = IoPolicyGuard::enter().unwrap();
                assert_eq!(current_materialize_policy(), OFF);
                panic!("the walk failed");
            });
            assert!(result.is_err());
            assert_eq!(current_materialize_policy(), ON);
        })
        .join()
        .unwrap();
    }
}

#[cfg(windows)]
mod windows_real {
    use crate::disk_inventory::{
        home::{
            rules::{component_key, rules, Os},
            walk::*,
        },
        platform::followed_identity,
    };
    use std::{collections::BTreeMap, process::Command, sync::atomic::AtomicBool, time::Duration};

    #[test]
    fn a_junction_root_resolves_to_its_target_and_the_target_is_pruned() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().canonicalize().unwrap();
        std::fs::create_dir_all(home.join("real")).unwrap();
        std::fs::write(home.join("real/blob"), vec![1u8; 1 << 20]).unwrap();
        let status = Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(home.join("link"))
            .arg(home.join("real"))
            .status()
            .unwrap();
        assert!(status.success());
        let root_id = followed_identity(&home.join("link")).unwrap();
        assert_eq!(root_id, followed_identity(&home.join("real")).unwrap());
        let mut c = WalkConfig::new(
            Os::Windows,
            home.clone(),
            rules(Os::Windows, &home, &BTreeMap::new(), &[]),
        );
        c.prune.insert(root_id);
        c.limits = Limits {
            large_file: u64::MAX,
            other_folder: u64::MAX,
            ..Limits::default()
        };
        let mut w = HomeWalk::start(c, &RealFs).unwrap();
        let stop = AtomicBool::new(false);
        assert_eq!(
            w.batch(&RealFs, usize::MAX, Duration::from_secs(60), &stop),
            Outcome::Done
        );
        let f = w.findings(false);
        assert_eq!(f.measured, "0");
        assert_eq!(f.links_skipped, 1);
    }

    #[test]
    fn a_non_verbatim_root_has_the_same_identity_as_its_verbatim_form() {
        let dir = tempfile::tempdir().unwrap();
        let plain = dir.path().to_path_buf();
        let verbatim = plain.canonicalize().unwrap();
        assert_eq!(
            followed_identity(&plain).unwrap(),
            followed_identity(&verbatim).unwrap()
        );
    }

    #[test]
    fn a_real_canonical_path_has_the_same_key_as_its_plain_spelling() {
        // The Windows folder, not a temp folder: a temp path can hold an 8.3
        // short name, which canonicalize expands.
        let plain = std::path::PathBuf::from(std::env::var_os("SystemRoot").unwrap());
        let canonical = plain.canonicalize().unwrap();
        assert!(!canonical.starts_with(&plain), "{canonical:?}");
        assert_eq!(
            component_key(Os::Windows, &canonical),
            component_key(Os::Windows, &plain)
        );
    }
}

#[test]
fn a_folder_whose_parent_became_a_file_is_gone_on_a_real_disk() {
    let dir = tempfile::tempdir().unwrap();
    let parent = dir.path().join("wt");
    std::fs::write(&parent, "now a file").unwrap();
    for path in [parent.join("feature"), dir.path().join("never")] {
        let error = crate::disk_inventory::platform::followed_identity(&path).unwrap_err();
        assert!(super::identity::is_gone(&error), "{path:?}: {error:?}");
        assert_eq!(
            protected_chain(&path, dir.path(), dir.path(), Os::Macos, false, &RealLinks),
            Chain::Missing,
            "{path:?}"
        );
    }
    assert!(!super::identity::is_gone(
        &io::ErrorKind::PermissionDenied.into()
    ));
}
