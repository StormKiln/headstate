//! One retained owner per executable/host, with explicit per-operation context.

use crate::clock::ClockExt;
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU64, AtomicUsize, Ordering},
        Arc, LazyLock, Mutex,
    },
    time::Duration,
};
use tokio::{
    sync::{OwnedSemaphorePermit, Semaphore},
    time::Instant,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Class {
    Foreground,
    Background,
    Advisory,
}
struct State {
    touched: Instant,
    admitted: bool,
    generation: u64,
    viewer: Option<String>,
    blocked: Option<Instant>,
    probe: bool,
    revision: u64,
    reset: Option<u64>,
    cycle: Instant,
    advisory: usize,
}
pub struct Owner {
    state: Mutex<State>,
    total: Arc<Semaphore>,
    background: Arc<Semaphore>,
    pub identity: tokio::sync::Mutex<()>,
    identity_foreground: AtomicUsize,
    identity_changed: tokio::sync::Notify,
}
pub(super) struct IdentityWaiter(Arc<Owner>);
impl Drop for IdentityWaiter {
    fn drop(&mut self) {
        if self.0.identity_foreground.fetch_sub(1, Ordering::AcqRel) == 1 {
            self.0.identity_changed.notify_waiters();
        }
    }
}
static NEXT_OWNER: AtomicU64 = AtomicU64::new(1);
type Owners = HashMap<(PathBuf, String), Arc<Owner>>;
static OWNERS: LazyLock<Mutex<Owners>> = LazyLock::new(Mutex::default);
/// Hold the current CLI ownership generation for a synchronous cache read.
/// A disk login is never installed into this session state.
pub(crate) fn with_known_viewer<T>(
    program: &Path,
    host: &str,
    read: impl FnOnce(Option<&str>) -> T,
) -> T {
    let owner = OWNERS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&(program.to_owned(), host.to_lowercase()))
        .cloned();
    if let Some(owner) = owner {
        let state = owner.state.lock().unwrap_or_else(|e| e.into_inner());
        read(state.viewer.as_deref())
    } else {
        read(None)
    }
}
#[derive(Clone)]
pub struct Context {
    pub owner: Arc<Owner>,
    pub generation: u64,
    pub class: Class,
    pub deadline: Instant,
    pub allowance: Option<Arc<AtomicUsize>>,
}
/// Internal publication token. No credentials or wire representation.
#[derive(Clone)]
pub(crate) struct Token {
    owner: Arc<Owner>,
    generation: u64,
}
impl std::fmt::Debug for Token {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GitLabSession")
            .field("generation", &self.generation)
            .finish()
    }
}
impl PartialEq for Token {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.owner, &other.owner) && self.generation == other.generation
    }
}
impl Eq for Token {}
impl Token {
    // Synchronous only: never hold this authority across process or async work.
    // Publication gate -> owner -> snapshot/state locks; transport only takes owner.
    pub(crate) fn with_current<T>(&self, work: impl FnOnce() -> T) -> Option<T> {
        let state = self.owner.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.generation != self.generation {
            return None;
        }
        Some(work())
    }
}
impl Context {
    pub(crate) fn with_token(&self, token: Token) -> Self {
        let mut next = self.clone();
        next.owner = token.owner;
        next.generation = token.generation;
        next
    }
    pub(crate) fn token(&self) -> Token {
        Token {
            owner: self.owner.clone(),
            generation: self.generation,
        }
    }
    pub fn new(program: &Path, host: &str, class: Class, deadline: Instant) -> Self {
        let mut owners = OWNERS.lock().unwrap_or_else(|e| e.into_inner());
        let key = (program.to_owned(), host.to_lowercase());
        if !owners.contains_key(&key) && owners.len() >= 512 {
            let victim = owners
                .iter()
                .filter_map(|(key, owner)| {
                    let state = owner.state.lock().unwrap_or_else(|e| e.into_inner());
                    (Arc::strong_count(owner) == 1
                        && state.blocked.is_none()
                        && !state.probe
                        && state.cycle.elapsed() >= Duration::from_secs(30))
                    .then(|| (key.clone(), state.touched))
                })
                .min_by_key(|(_, touched)| *touched)
                .map(|(key, _)| key);
            if let Some(victim) = victim {
                owners.remove(&victim);
            }
        }
        let owner = owners.get(&key).cloned().unwrap_or_else(|| {
            let admitted = owners.len() < 512;
            let owner = Arc::new(Owner {
                state: Mutex::new(State {
                    touched: Instant::now(),
                    admitted,
                    generation: NEXT_OWNER.fetch_add(1, Ordering::AcqRel),
                    viewer: None,
                    blocked: None,
                    probe: false,
                    revision: 0,
                    reset: None,
                    cycle: Instant::now(),
                    advisory: 0,
                }),
                total: Arc::new(Semaphore::new(4)),
                background: Arc::new(Semaphore::new(2)),
                identity: tokio::sync::Mutex::new(()),
                identity_foreground: AtomicUsize::new(0),
                identity_changed: tokio::sync::Notify::new(),
            });
            if admitted {
                owners.insert(key, owner.clone());
            }
            owner
        });
        let generation = {
            let mut state = owner.state.lock().unwrap_or_else(|e| e.into_inner());
            state.touched = Instant::now();
            state.generation
        };
        Self {
            owner,
            generation,
            class,
            deadline,
            allowance: None,
        }
    }
    pub fn current(&self) -> bool {
        self.owner
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .generation
            == self.generation
    }
    pub(super) fn identity_waiter(&self) -> Option<IdentityWaiter> {
        if self.class != Class::Foreground || !self.current() || Instant::now() >= self.deadline {
            return None;
        }
        if self
            .owner
            .identity_foreground
            .fetch_add(1, Ordering::AcqRel)
            == 0
        {
            self.owner.identity_changed.notify_waiters();
        }
        Some(IdentityWaiter(self.owner.clone()))
    }
    pub async fn admit(&self, identity: bool) -> Result<Permit, ()> {
        // Check cooldown before joining a semaphore queue, and again at dispatch.
        self.eligible(identity)?;
        let (background, total) = loop {
            let changed = self.owner.identity_changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            let foreground = self.class == Class::Foreground
                || (identity && self.owner.identity_foreground.load(Ordering::Acquire) > 0);
            let acquire = async {
                let background = if foreground {
                    None
                } else {
                    Some(
                        self.owner
                            .background
                            .clone()
                            .acquire_owned()
                            .await
                            .map_err(|_| ())?,
                    )
                };
                let total = self
                    .owner
                    .total
                    .clone()
                    .acquire_owned()
                    .await
                    .map_err(|_| ())?;
                Ok::<_, ()>((background, total))
            };
            tokio::select! { biased;
                _ = &mut changed, if identity => continue,
                result = tokio::time::timeout_at(self.deadline, acquire) => break result.map_err(|_| ())??,
            }
        };
        self.eligible(identity)?;
        let mut state = self.owner.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.generation != self.generation || state.probe || Instant::now() >= self.deadline {
            return Err(());
        }
        let recovery = state.blocked.is_some();
        if recovery && (!identity || state.blocked.is_some_and(|until| until > Instant::now())) {
            return Err(());
        }
        if state.cycle.elapsed() >= Duration::from_secs(30) {
            state.cycle = Instant::now();
            state.advisory = 0;
        }
        if self.class == Class::Advisory && state.advisory >= 8 {
            return Err(());
        }
        if let Some(allowance) = &self.allowance {
            allowance
                .fetch_update(Ordering::AcqRel, Ordering::Acquire, |n| n.checked_sub(1))
                .map_err(|_| ())?;
        }
        if self.class == Class::Advisory {
            state.advisory += 1;
        }
        if recovery {
            state.probe = true;
        }
        Ok(Permit {
            context: self.clone(),
            revision: state.revision,
            recovery,
            finished: false,
            spawned: false,
            _total: total,
            _background: background,
        })
    }
    fn eligible(&self, identity: bool) -> Result<(), ()> {
        let s = self.owner.state.lock().unwrap_or_else(|e| e.into_inner());
        if !s.admitted
            || s.generation != self.generation
            || s.probe
            || s.blocked.is_some_and(|at| at > Instant::now() || !identity)
            || Instant::now() >= self.deadline
        {
            Err(())
        } else {
            Ok(())
        }
    }
}
pub struct Permit {
    context: Context,
    revision: u64,
    recovery: bool,
    finished: bool,
    pub spawned: bool,
    _total: OwnedSemaphorePermit,
    _background: Option<OwnedSemaphorePermit>,
}
impl Permit {
    pub fn observe(
        &self,
        status: u16,
        remaining: Option<u64>,
        reset: Option<u64>,
        retry: Option<Duration>,
    ) {
        let mut s = self
            .context
            .owner
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if s.generation != self.context.generation {
            return;
        }
        let older_quota = matches!((s.reset, reset), (Some(old), Some(new)) if new < old);
        if !older_quota {
            if let Some(reset) = reset {
                s.reset = Some(reset);
            }
        }
        // Quota windows are ordered, but a fresh throttle remains authoritative.
        if status == 429 || (!older_quota && remaining == Some(0)) {
            let duration = retry
                .or_else(|| {
                    reset.map(|epoch| {
                        Duration::from_secs(
                            epoch
                                .saturating_sub(crate::clock::now().timestamp().max(0) as u64)
                                .max(1),
                        )
                    })
                })
                .unwrap_or(Duration::from_secs(60));
            let until = Instant::now()
                .checked_add(duration)
                .unwrap_or_else(|| Instant::now() + Duration::from_secs(315360000));
            s.blocked = Some(s.blocked.map_or(until, |old| old.max(until)));
            s.revision += 1;
        }
    }
    pub fn finish(&mut self, viewer: Option<&str>) -> Option<Token> {
        let mut s = self
            .context
            .owner
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if s.generation != self.context.generation {
            return None;
        }
        if let Some(viewer) = viewer {
            if s.viewer.as_deref().is_some_and(|old| old != viewer) {
                s.generation = NEXT_OWNER.fetch_add(1, Ordering::AcqRel);
                // Only this fully consumed identity response may retire an account.
                if s.revision == self.revision {
                    s.blocked = None;
                    s.reset = None;
                }
                s.cycle = Instant::now();
                s.advisory = 0;
            }
            s.viewer = Some(viewer.to_owned());
        }
        if self.recovery && viewer.is_some() && s.revision == self.revision {
            s.blocked = None;
        }
        if self.recovery {
            s.probe = false;
            if viewer.is_none() {
                let until = Instant::now() + Duration::from_secs(5);
                s.blocked = Some(s.blocked.map_or(until, |old| old.max(until)));
            }
        }
        self.finished = true;
        Some(Token {
            owner: self.context.owner.clone(),
            generation: s.generation,
        })
    }
}
impl Drop for Permit {
    fn drop(&mut self) {
        let mut s = self
            .context
            .owner
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if s.generation != self.context.generation {
            return;
        }
        if !self.spawned {
            if self.context.class == Class::Advisory {
                s.advisory = s.advisory.saturating_sub(1);
            }
            if let Some(allowance) = &self.context.allowance {
                allowance.fetch_add(1, Ordering::Release);
            }
        }
        if self.recovery && !self.finished {
            s.probe = false;
            let until = Instant::now() + Duration::from_secs(5);
            s.blocked = Some(s.blocked.map_or(until, |old| old.max(until)));
        }
    }
}

#[cfg(test)]
mod snapshot_tests {
    use super::*;
    use crate::clock::ClockExt;
    #[tokio::test(start_paused = true)]
    async fn cancelled_identity_waiter_restores_background_admission() {
        let dir = tempfile::tempdir().unwrap();
        let bg = Context::new(
            &dir.path().join("glab"),
            "cancel.example",
            Class::Background,
            Instant::now() + Duration::from_secs(5),
        );
        let a = bg.admit(false).await.unwrap();
        let b = bg.admit(false).await.unwrap();
        let mut fg = bg.clone();
        fg.class = Class::Foreground;
        let c = fg.admit(false).await.unwrap();
        let d = fg.admit(false).await.unwrap();
        let demand = fg.identity_waiter().unwrap();
        let queued = bg.admit(true);
        tokio::pin!(queued);
        tokio::select! { biased;
            _ = &mut queued => panic!("total capacity exhausted"),
            _ = std::future::ready(()) => {}
        }
        drop(demand);
        drop((c, d));
        tokio::select! { biased;
            _ = &mut queued => panic!("cancelled demand cannot retain foreground priority"),
            _ = std::future::ready(()) => {}
        }
        drop((a, b));
        assert!(queued.await.is_ok());
    }

    #[tokio::test]
    async fn older_quota_exhaustion_without_fresh_throttle_does_not_block() {
        let dir = tempfile::tempdir().unwrap();
        let context = Context::new(
            &dir.path().join("glab"),
            "old-quota.example",
            Class::Foreground,
            Instant::now() + Duration::from_secs(5),
        );
        let permit = context.admit(false).await.unwrap();
        let reset = crate::clock::now().timestamp() as u64 + 3600;
        permit.observe(200, Some(100), Some(reset), None);
        permit.observe(200, Some(0), Some(reset - 60), None);
        drop(permit);
        assert!(context.admit(false).await.is_ok());
    }

    #[tokio::test(start_paused = true)]
    async fn fresh_throttle_with_older_quota_reset_still_blocks_admission() {
        let dir = tempfile::tempdir().unwrap();
        let context = Context::new(
            &dir.path().join("glab"),
            "throttle.example",
            Class::Foreground,
            Instant::now() + Duration::from_secs(5),
        );
        let permit = context.admit(false).await.unwrap();
        let reset = crate::clock::now().timestamp() as u64 + 3600;
        permit.observe(200, Some(100), Some(reset), None);
        permit.observe(
            429,
            Some(99),
            Some(reset - 60),
            Some(Duration::from_secs(120)),
        );
        drop(permit);
        assert!(context.admit(false).await.is_err());
        let state = context.owner.state.lock().unwrap();
        assert_eq!(state.reset, Some(reset));
        assert_eq!(
            state.blocked,
            Some(Instant::now() + Duration::from_secs(120))
        );
    }

    #[tokio::test]
    async fn verified_cli_owner_qualifies_offline_cache_without_new_admission() {
        use crate::{
            identity::{Provider, Source},
            store::{source_cache::*, CachedList},
        };
        let dir = tempfile::tempdir().unwrap();
        let program = dir.path().join("fixture-glab");
        let host = "offline.example";
        let source = Source {
            provider: Provider::Gitlab,
            host: host.into(),
        };
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        crate::store::migrate(&conn).unwrap();
        save_owned_gitlab_snapshot(
            &conn,
            &source,
            CachedList::Reviewing,
            &[],
            &Coverage::Complete,
            Some("alice"),
        )
        .unwrap();
        let read = || {
            with_known_viewer(&program, host, |viewer| {
                load_qualified_snapshot(&conn, &source, CachedList::Reviewing, viewer, None)
                    .unwrap()
            })
        };
        assert!(matches!(
            read().snapshot.data,
            SnapshotData::Withheld { .. }
        ));
        let context = Context::new(
            &program,
            host,
            Class::Foreground,
            Instant::now() + Duration::from_secs(5),
        );
        context
            .admit(true)
            .await
            .unwrap()
            .finish(Some("alice"))
            .unwrap();
        assert!(matches!(
            read().snapshot.data,
            SnapshotData::GitLabAvailable { .. }
        ));
        let current = Context::new(
            &program,
            host,
            Class::Foreground,
            Instant::now() + Duration::from_secs(5),
        );
        current
            .admit(true)
            .await
            .unwrap()
            .finish(Some("bob"))
            .unwrap();
        assert!(matches!(
            read().snapshot.data,
            SnapshotData::Withheld { .. }
        ));
    }
}
