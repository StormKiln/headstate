//! Scope identity and the macOS protected-folder safety rails: nothing under a
//! protected folder is stated while the opt-in is off, even through links.
use super::rules::{component_key, Os, PROTECTED_FOLDERS};
use std::{
    collections::VecDeque,
    io,
    path::{Component, Path, PathBuf},
};

const MAX_LINK_HOPS: u32 = 40;

/// What a path component is, without following it: the link target, or `None`
/// when it is not a link.
pub trait LinkFs: Send + Sync {
    fn link_target(&self, path: &Path) -> io::Result<Option<PathBuf>>;
}
pub struct RealLinks;
impl LinkFs for RealLinks {
    fn link_target(&self, path: &Path) -> io::Result<Option<PathBuf>> {
        if std::fs::symlink_metadata(path)?.file_type().is_symlink() {
            return std::fs::read_link(path).map(Some);
        }
        Ok(None)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Chain {
    /// The root is, or links into, a protected folder. It must not be stated.
    Protected,
    /// Safe to resolve; the path has its links followed lexically.
    Clear(PathBuf),
    TooManyLinks,
    /// Nothing is there.
    Missing,
    Error(String),
}

/// Resolves `root` one component at a time. Before each `lstat` it applies the
/// lexical protected check, so a protected folder is never touched while the
/// opt-in is off. Links are followed by their target text (40 hops at most).
pub fn protected_chain(
    root: &Path,
    home: &Path,
    canonical_home: &Path,
    os: Os,
    opt_in: bool,
    fs: &dyn LinkFs,
) -> Chain {
    if os != Os::Macos || opt_in {
        return Chain::Clear(root.to_path_buf());
    }
    let protected: Vec<Vec<String>> = [home, canonical_home]
        .iter()
        .flat_map(|base| {
            PROTECTED_FOLDERS
                .iter()
                .map(|p| component_key(os, &base.join(p.rel)))
        })
        .collect();
    let is_protected = |path: &Path| {
        let key = component_key(os, path);
        protected.iter().any(|p| key.starts_with(p))
    };
    let mut pending: VecDeque<PathBuf> = root
        .components()
        .map(|c| PathBuf::from(c.as_os_str()))
        .collect();
    let mut resolved = PathBuf::new();
    let mut hops = 0;
    while let Some(piece) = pending.pop_front() {
        match piece.components().next() {
            None | Some(Component::CurDir) => continue,
            Some(Component::ParentDir) => {
                resolved.pop();
                continue;
            }
            Some(_) => resolved.push(&piece),
        }
        if is_protected(&resolved) {
            return Chain::Protected;
        }
        match fs.link_target(&resolved) {
            Err(e) if is_gone(&e) => return Chain::Missing,
            Err(e) => return Chain::Error(e.to_string()),
            Ok(None) => {}
            Ok(Some(target)) => {
                hops += 1;
                if hops > MAX_LINK_HOPS {
                    return Chain::TooManyLinks;
                }
                if target.is_absolute() {
                    resolved = PathBuf::new();
                } else {
                    resolved.pop();
                }
                for component in target.components().rev() {
                    pending.push_front(PathBuf::from(component.as_os_str()));
                }
            }
        }
    }
    Chain::Clear(resolved)
}

/// The Windows Recycle Bin of the user's own SID: the one place outside home
/// that the scan reads.
pub fn recycle_bin_path(volume_root: &Path, sid: &str) -> PathBuf {
    volume_root.join("$Recycle.Bin").join(sid)
}

#[cfg(target_os = "macos")]
mod policy {
    use std::{io, os::raw::c_int};
    const IOPOL_TYPE_VFS_MATERIALIZE_DATALESS_FILES: c_int = 3;
    const IOPOL_SCOPE_THREAD: c_int = 1;
    const IOPOL_MATERIALIZE_DATALESS_FILES_OFF: c_int = 1;
    // sys/resource.h on the macOS SDK: the libc crate version pinned here has
    // no binding for these.
    unsafe extern "C" {
        fn setiopolicy_np(iotype: c_int, scope: c_int, policy: c_int) -> c_int;
        fn getiopolicy_np(iotype: c_int, scope: c_int) -> c_int;
    }
    /// The calling thread's current policy, or -1.
    pub fn current_materialize_policy() -> i32 {
        // SAFETY: plain syscall wrapper with integer arguments; no pointers.
        unsafe {
            getiopolicy_np(
                IOPOL_TYPE_VFS_MATERIALIZE_DATALESS_FILES,
                IOPOL_SCOPE_THREAD,
            )
        }
    }
    pub fn set_materialize_policy(policy: i32) -> io::Result<()> {
        // SAFETY: plain syscall wrapper with integer arguments; no pointers.
        let result = unsafe {
            setiopolicy_np(
                IOPOL_TYPE_VFS_MATERIALIZE_DATALESS_FILES,
                IOPOL_SCOPE_THREAD,
                policy,
            )
        };
        if result == 0 {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    }
    /// Stops this thread's reads from downloading dataless (cloud) files, and
    /// restores the previous policy when dropped, including on panic.
    pub struct IoPolicyGuard {
        prior: i32,
    }
    impl IoPolicyGuard {
        pub fn enter() -> io::Result<Self> {
            let prior = current_materialize_policy();
            if prior < 0 {
                return Err(io::Error::last_os_error());
            }
            set_materialize_policy(IOPOL_MATERIALIZE_DATALESS_FILES_OFF)?;
            Ok(Self { prior })
        }
    }
    impl Drop for IoPolicyGuard {
        fn drop(&mut self) {
            // Nothing useful to do if the restore fails; the thread belongs to a
            // pool and the policy is per thread.
            let _ = set_materialize_policy(self.prior);
        }
    }
}
#[cfg(target_os = "macos")]
pub use policy::{current_materialize_policy, set_materialize_policy, IoPolicyGuard};

/// Other platforms materialize nothing: the guard has nothing to do.
#[cfg(not(target_os = "macos"))]
pub struct IoPolicyGuard;
#[cfg(not(target_os = "macos"))]
impl IoPolicyGuard {
    pub fn enter() -> io::Result<Self> {
        Ok(Self)
    }
}

/// Whether an error means nothing is there: the folder is gone, or one above it
/// was replaced by a file.
pub fn is_gone(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
    )
}
