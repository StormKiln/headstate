//! The client commands' logic, behind the Tauri wrappers in `lib.rs`:
//! one [`Companion`] holds the store, the keys, the connection state,
//! and -- while paired -- the client and the running event subscriber.
//!
//! Separate from `lib.rs` so every command can be driven in a test
//! against the loopback server with no `AppHandle`: the sink and the
//! task spawner are injected.

use jiff::Timestamp;
use serde_json::Value;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use crate::client::{Client, ClientError};
use crate::connection::{Connection, EventSink, Report, State};
use crate::events;
use crate::keys::{DeviceKeys, KeyError};
use crate::notify;
use crate::pairing::{self, Desktop};
use crate::stepup;
use crate::store::Store;
use crate::surface::{self, Class};

/// How a background task is started: `tauri::async_runtime::spawn` in
/// the app, `tokio::spawn` in tests.
pub type Spawner = Arc<dyn Fn(Pin<Box<dyn Future<Output = ()> + Send>>) + Send + Sync>;

struct Live {
    desktop: Desktop,
    client: Arc<Client>,
    events: events::Handle,
}

/// What `call` rejects with when the user dismisses the biometric
/// prompt.
///
/// A cancel is a decision, not a failure, and the UI should say nothing
/// at all -- so it needs to be recognisable rather than merely worded
/// differently from a real error. A Tauri command's error crosses the
/// IPC boundary as a `String`, which is why this is a marker and not a
/// variant; the frontend matches it exactly and swallows it.
///
/// The frontend's copy is `CANCELLED` in `src/lib/cancelled.ts`, and the
/// two are asserted equal by `src/lib/mirroredConstants.test.ts`, which
/// reads this literal via Vite's `?raw`. Until #850 the string existed in
/// THREE hand-written copies -- this one, `cancelled.ts`', and a third
/// inside `cancelled.test.ts` that compared copies two and three -- so
/// changing this one left every test on both sides passing while each
/// dismissed Face ID prompt showed the user a toast reading
/// `headstate:cancelled`: their own decision reported back as an error.
pub const CANCELLED: &str = "headstate:cancelled";

struct ConnectionCheck {
    client: Arc<Client>,
    finished: std::time::Instant,
    result: Result<(), String>,
}

pub struct Companion {
    check: tokio::sync::Mutex<Option<ConnectionCheck>>,
    pairing_epoch: std::sync::atomic::AtomicU64,
    store: Arc<dyn Store>,
    keys: Arc<dyn DeviceKeys>,
    sink: Arc<dyn EventSink>,
    conn: Arc<Connection>,
    spawn: Spawner,
    live: Mutex<Option<Live>>,
}

/// The cached snapshot's timestamp, or `None`, saying so out loud when
/// the cache is unreadable.
///
/// This was `.ok().flatten()`, which threw away `StoreError::Corrupt` --
/// a variant `store.rs` went to deliberate trouble to produce rather
/// than a silent `None` that would read as "not paired". The effect is
/// bounded (the banner loses its timestamp), but on a phone there is no
/// console, so a corrupt cache was undiagnosable.
fn last_poll_from_cache(store: &dyn Store, desktop: &str) -> Option<Timestamp> {
    match events::saved_provider_time(store, desktop) {
        Ok(at) => at,
        Err(e) => {
            log::warn!("companion: the cached snapshot could not be read: {e}");
            None
        }
    }
}

fn connection_check_error(error: ClientError) -> String {
    log::info!(
        "companion: connection check failed ({})",
        crate::client::failure_category(&error)
    );
    match error {
        ClientError::FingerprintMismatch => {
            "The endpoint did not match your paired desktop's identity."
        }
        ClientError::Handshake(_) => {
            "The secure connection failed. Check that this phone is still paired."
        }
        ClientError::Status {
            status: 401 | 403, ..
        } => "The desktop did not authorize this phone.",
        ClientError::TimedOut(_) => {
            "The connection check timed out. Check your private network and try again."
        }
        ClientError::Protocol(_) => "The desktop returned an incompatible connection response.",
        ClientError::Status { .. } => "The desktop could not complete the connection check.",
        ClientError::Unreachable(_) => {
            "Desktop unreachable. Check that the desktop and private network are connected."
        }
    }
    .into()
}

impl Companion {
    pub fn new(
        store: Arc<dyn Store>,
        keys: Arc<dyn DeviceKeys>,
        sink: Arc<dyn EventSink>,
        spawn: Spawner,
    ) -> Self {
        Self {
            check: tokio::sync::Mutex::new(None),
            pairing_epoch: std::sync::atomic::AtomicU64::new(0),
            conn: Arc::new(Connection::new(sink.clone())),
            store,
            keys,
            sink,
            spawn,
            live: Mutex::new(None),
        }
    }

    /// Restore a pairing from the store at startup and start the
    /// subscriber. A record without usable keys is reported and left
    /// in place rather than deleted: the name still belongs in the
    /// banner, and re-pairing replaces it.
    pub fn load(&self) -> Result<(), String> {
        let list = pairing::load_desktops(self.store.as_ref()).map_err(|e| e.to_string())?;
        let Some(desktop) = list.into_iter().next() else {
            return Ok(());
        };
        let last_poll = last_poll_from_cache(self.store.as_ref(), &desktop.fp);
        self.conn.set_desktop(Some(desktop.name.clone()), last_poll);
        let identity = match self.keys.session_identity() {
            Ok(id) => id,
            // The keys are GONE: `generate` was never called, or
            // `destroy` was. Nothing here will fix itself, and the
            // pairing is over.
            Err(KeyError::NoKeys) => {
                log::warn!(
                    "companion: paired with {} but the device keys are gone",
                    desktop.name
                );
                self.conn.set_state(State::Revoked);
                return Ok(());
            }
            // The keys exist and could not be READ right now. On iOS
            // that is routine rather than exceptional: the session
            // items are `kSecAttrAccessibleWhenUnlockedThisDeviceOnly`,
            // so a cold start from a background launch -- a
            // `BGAppRefreshTask` wake, a notification -- reads them
            // while the device is still locked and gets
            // `errSecInteractionNotAllowed`.
            //
            // Reporting that as `Revoked` told the user their desktop
            // had removed this phone, on a healthy pairing, and the
            // banner's advice ("pair again") would have made them
            // discard a perfectly good one. `load` runs once from
            // `setup`, so nothing ever retried and it persisted until
            // the process was killed and cold-started unlocked.
            //
            // `Unreachable` is the honest state: we are paired, we
            // cannot talk to the desktop yet, and `retry_load` below
            // gets another go on the next foreground.
            Err(e) => {
                log::warn!(
                    "companion: paired with {} but the keys are not readable yet: {e}",
                    desktop.name
                );
                self.conn.set_state(State::Unreachable);
                return Ok(());
            }
        };
        let client = Client::new(&identity, &desktop.fp, desktop.addrs.clone(), desktop.port)
            .map_err(|e| e.to_string())?;
        self.attach(desktop, Arc::new(client));
        Ok(())
    }

    /// `pair_from_qr`: the flow in `pairing.rs`, then the subscriber.
    /// Returns the desktop's name.
    pub async fn pair(&self, payload: &str, device_name: Option<String>) -> Result<String, String> {
        self.detach();
        let name = device_name
            .filter(|n| !n.trim().is_empty())
            .unwrap_or_else(|| pairing::default_device_name().to_string());
        let (desktop, client) = pairing::pair(
            self.store.as_ref(),
            self.keys.as_ref(),
            payload,
            &name,
            crate::clock::now(),
        )
        .await
        .map_err(|e| e.to_string())?;
        let name = desktop.name.clone();
        events::forget_snapshot(self.store.as_ref()).map_err(|e| e.to_string())?;
        self.attach(desktop, client);
        Ok(name)
    }

    /// `unpair`: forget every desktop and the snapshot, destroy the
    /// keys, stop the subscriber.
    pub fn unpair(&self) -> Result<(), String> {
        self.detach();
        let mut problems = vec![];
        if let Err(e) = pairing::forget_all(self.store.as_ref()) {
            problems.push(e.to_string());
        }
        if let Err(e) = events::forget_snapshot(self.store.as_ref()) {
            problems.push(e.to_string());
        }
        if let Err(e) = self.keys.destroy() {
            problems.push(e.to_string());
        }
        self.conn.set_desktop(None, None);
        self.conn.set_state(State::Unpaired);
        if problems.is_empty() {
            Ok(())
        } else {
            Err(problems.join("; "))
        }
    }

    /// Persist the address that just worked, so the next COLD START
    /// begins with it.
    ///
    /// `Client` keeps `preferred` and `discovered` in memory only, and
    /// `load` rebuilds it from `Desktop::addrs` verbatim on every
    /// launch. So a phone that had found its desktop at a new address --
    /// after a DHCP renewal, over mDNS -- threw that away when the
    /// process died and paid the whole walk, plus a three-second
    /// browse, all over again on the next open.
    ///
    /// Writes only when the address has actually CHANGED. A store write
    /// behind every successful command would put disk I/O on the hot
    /// path for a value that changes about as often as the desktop's
    /// lease does.
    ///
    /// Best effort throughout: a failure here costs one slow start, and
    /// is not worth failing the user's command over.
    fn remember_address(&self, client: &Client) {
        let mut live = self.live.lock().unwrap_or_else(|e| e.into_inner());
        if !live
            .as_ref()
            .is_some_and(|l| std::ptr::eq(l.client.as_ref(), client))
        {
            return;
        }
        let Some(best) = client.best_address() else {
            return;
        };
        let mut list = match pairing::load_desktops(self.store.as_ref()) {
            Ok(l) => l,
            Err(e) => {
                log::warn!("companion: could not read the paired desktops to update them: {e}");
                return;
            }
        };
        let Some(d) = list.first_mut() else {
            return;
        };
        if d.addrs.first().is_some_and(|a| *a == best) {
            if let Some(current) = live.as_mut() {
                current.desktop.addrs = d.addrs.clone();
            }
            return;
        }
        // Moved to the front rather than made the only one: the others
        // are still how this desktop is reached from another network,
        // and the QR is not shown again.
        d.addrs.retain(|a| *a != best);
        d.addrs.insert(0, best);
        d.addrs.truncate(pairing::MAX_ADDRESSES);
        let addresses = d.addrs.clone();
        if let Err(e) = pairing::save_desktops(self.store.as_ref(), &list) {
            log::warn!("companion: could not save the desktop's address order: {e}");
        } else if let Some(current) = live.as_mut() {
            current.desktop.addrs = addresses;
        }
    }

    pub fn get_connection_addresses(&self) -> Vec<String> {
        self.live
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .map(|live| live.desktop.addrs.clone())
            .unwrap_or_default()
    }

    /// Verify only the entered endpoint, using the existing pin and phone keys.
    /// A failure never changes the existing pairing, cache or subscriber.
    pub async fn add_connection_address(&self, address: String) -> Result<(), String> {
        pairing::validate_address(&address)?;
        let (old, mut desktop, epoch) = {
            let live = self.live.lock().unwrap_or_else(|e| e.into_inner());
            let current = live.as_ref().ok_or("not paired with a desktop")?;
            (
                current.client.clone(),
                current.desktop.clone(),
                self.pairing_epoch.load(std::sync::atomic::Ordering::SeqCst),
            )
        };
        let identity = self
            .keys
            .session_identity()
            .map_err(|_| "The phone keys are unavailable. Try again after unlocking.")?;
        let candidate = Client::new(&identity, &desktop.fp, vec![address.clone()], desktop.port)
            .map_err(|_| "Could not prepare the secure connection.".to_string())?;
        let hello = candidate
            .check_connection()
            .await
            .map_err(connection_check_error)?;
        if hello.protocol_version != crate::client::PROTOCOL_VERSION {
            return Err(
                "The desktop uses an incompatible Headstate protocol. Update both apps.".into(),
            );
        }
        let mut live = self.live.lock().unwrap_or_else(|e| e.into_inner());
        let current = live
            .as_mut()
            .ok_or("The paired desktop changed during this check.")?;
        if !Arc::ptr_eq(&current.client, &old)
            || epoch != self.pairing_epoch.load(std::sync::atomic::Ordering::SeqCst)
        {
            return Err("The paired desktop changed during this check.".into());
        }
        // A command can learn a new LAN path while verification is in flight.
        // Merge into the current owned record, never the pre-await snapshot.
        desktop = current.desktop.clone();
        desktop.addrs.retain(|a| *a != address);
        desktop.addrs.insert(0, address);
        desktop.addrs.truncate(pairing::MAX_ADDRESSES);
        desktop.hello = Some(hello);
        let client = Arc::new(
            Client::new(&identity, &desktop.fp, desktop.addrs.clone(), desktop.port)
                .map_err(|_| "Could not prepare the secure connection.".to_string())?,
        );
        let mut saved = pairing::load_desktops(self.store.as_ref())
            .map_err(|_| "Could not read the saved pairing.")?;
        let record = saved
            .first_mut()
            .filter(|d| d.fp == desktop.fp)
            .ok_or("The saved pairing changed during this check.")?;
        *record = desktop.clone();
        pairing::save_desktops(self.store.as_ref(), &saved)
            .map_err(|_| "Could not save the verified address.")?;
        // stop() fences publications before the new subscriber can publish.
        // Keep the pairing epoch: this is the same desktop and cache owner.
        current.events.stop();
        *current = Live {
            desktop,
            client,
            events: events::Handle::new(),
        };
        self.start_events(current);
        Ok(())
    }

    pub async fn check_desktop_connection(&self) -> Result<(), String> {
        let started = std::time::Instant::now();
        let (client, _, epoch) = self.snapshot_desktop()?;
        let mut shared = self.check.lock().await;
        if let Some(previous) = shared.as_ref() {
            if Arc::ptr_eq(&previous.client, &client) && previous.finished >= started {
                let live = self.live.lock().unwrap_or_else(|e| e.into_inner());
                if !live
                    .as_ref()
                    .is_some_and(|l| Arc::ptr_eq(&l.client, &client))
                    || epoch != self.pairing_epoch.load(std::sync::atomic::Ordering::SeqCst)
                {
                    return Err("The paired desktop changed during this check.".into());
                }
                return previous.result.clone();
            }
        }
        let response = client.check_connection().await;
        let live = self.live.lock().unwrap_or_else(|e| e.into_inner());
        let current = live
            .as_ref()
            .filter(|l| Arc::ptr_eq(&l.client, &client))
            .filter(|_| epoch == self.pairing_epoch.load(std::sync::atomic::Ordering::SeqCst))
            .ok_or("The paired desktop changed during this check.")?;
        let result = match response {
            Ok(hello) if hello.protocol_version == crate::client::PROTOCOL_VERSION => {
                // A hello proves authentication, not event-stream health or data
                // freshness. Let the one subscriber establish those normally.
                if self.conn.state() == State::Unreachable {
                    current.events.resume();
                }
                Ok(())
            }
            Ok(_) => {
                Err("The desktop uses an incompatible Headstate protocol. Update both apps.".into())
            }
            Err(error) => Err(connection_check_error(error)),
        };
        log::info!(
            "companion: connection check finished in {} ms ({})",
            started.elapsed().as_millis().min(9999),
            if result.is_ok() { "ok" } else { "failed" }
        );
        *shared = Some(ConnectionCheck {
            client,
            finished: std::time::Instant::now(),
            result: result.clone(),
        });
        result
    }

    /// `connection_state`.
    pub fn connection_state(&self) -> Report {
        let mut report = self.conn.report();
        // Whether this phone signs with a post-quantum key, answered
        // for the device the user is holding.
        //
        // The desktop has always shown this in its paired-devices list,
        // but from the phone it was unanswerable -- and the phone is
        // where someone is standing when they wonder what their own
        // hardware does. #670.
        //
        // `None` on a key error rather than `Some(false)`: a Keychain
        // that would not open is not evidence of a classical-only
        // device, and reporting it as one would be exactly the
        // absent-is-not-false mistake this codebase avoids elsewhere.
        report.has_mldsa = self.keys.public_keys().ok().map(|k| k.mldsa_65.is_some());
        report
    }

    /// `subscribe_events`: start the subscriber if it is not running,
    /// wake it if it is. The frontend calls this on first listen and on
    /// every return to the foreground.
    pub fn subscribe(&self) -> Result<(), String> {
        // A paired phone with no live client is the transient-key case
        // in `load`: the pairing is on disk, but the Keychain would not
        // hand over the session identity when the app started, most
        // likely because the device was still locked. `load` runs once
        // from `setup`, so without this it never ran again and the
        // phone stayed dead until the process was cold-started
        // unlocked. The foreground is exactly the moment the device is
        // known to be unlocked, so it is the right place to try again.
        if self
            .live
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_none()
            && self.conn.state() != State::Unpaired
            && self.conn.state() != State::Revoked
        {
            if let Err(e) = self.load() {
                log::warn!("companion: retrying the paired desktop failed: {e}");
            }
        }
        let live = self.live.lock().unwrap_or_else(|e| e.into_inner());
        match live.as_ref() {
            None => Err("not paired with a desktop".into()),
            Some(l) => {
                if l.events.is_stopped() && self.conn.state() != State::Revoked {
                    // Stopped by a handshake failure on a call; a resume
                    // is a request to find out whether that still holds.
                    self.start_events(l);
                }
                l.events.resume();
                Ok(())
            }
        }
    }

    /// `remote_call`.
    pub async fn call(&self, command: &str, args: Value) -> Result<Value, String> {
        let class = surface::admit(command).map_err(|e| e.to_string())?;
        let (client, events, desktop_name, desktop_fp) = {
            let live = self.live.lock().unwrap_or_else(|e| e.into_inner());
            let l = live.as_ref().ok_or("not paired with a desktop")?;
            (
                l.client.clone(),
                l.events.clone(),
                l.desktop.name.clone(),
                l.desktop.fp.clone(),
            )
        };
        // A desktop too old to speak this protocol is refused for EVERY
        // command, reads included (#734). Checked before the reachability
        // gate below because it is the one blocked condition retrying
        // cannot resolve: polling a desktop that speaks an older protocol
        // does not upgrade it, it just returns answers this app will
        // misread -- which surfaces as a broken page rather than as the
        // version mismatch it actually is.
        if let Some(why) = self.conn.version_blocked() {
            return Err(format!("{desktop_name} {why}"));
        }
        // Otherwise reads go through whatever the state -- the attempt is
        // how the phone finds out the desktop is back, and `get_cached`
        // has the snapshot to fall back on. Anything that changes
        // something is refused while the desktop is away or has revoked
        // this phone.
        if matches!(class, Class::Write | Class::Destructive) {
            if let Some(why) = self.conn.actions_blocked() {
                return Err(format!("{desktop_name} {why}"));
            }
        }
        let signature = if class == Class::Destructive {
            // On the blocking pool, not this worker. `sign_request`
            // reaches the hardware keys, and on a phone that is where
            // Face ID or the Android BiometricPrompt is SHOWN and
            // waited on -- a sheet that can sit for the full system
            // timeout while the user decides. Inline, that parked a
            // tokio worker for the duration, and the runtime here is
            // small enough that it could starve the event subscriber
            // and any concurrent command.
            let keys = self.keys.clone();
            let cmd = command.to_string();
            let args_for_sig = args.clone();
            let signed = tauri::async_runtime::spawn_blocking(move || {
                stepup::sign_request(
                    keys.as_ref(),
                    &cmd,
                    &args_for_sig,
                    crate::clock::now().as_second(),
                )
            })
            .await
            .map_err(|e| format!("the confirmation could not run: {e}"))?;
            match signed {
                Ok(sig) => Some(sig),
                // The user declined. Reported with a STABLE marker
                // rather than an empty string or prose: `remote.ts`
                // matches on it to stay silent, and an empty error
                // would be indistinguishable from a bug that lost its
                // message. See `CANCELLED` for the contract.
                Err(e) if e.is_cancelled() => return Err(CANCELLED.to_string()),
                Err(e) => return Err(e.to_string()),
            }
        } else {
            None
        };
        let response = client.call(command, &args, signature.as_deref()).await;
        // Check and publish under the same pairing lock. Otherwise an old
        // error could revoke/clear a newly attached pairing after the check.
        let live = self.live.lock().unwrap_or_else(|e| e.into_inner());
        if !live
            .as_ref()
            .is_some_and(|l| Arc::ptr_eq(&l.client, &client))
        {
            return Err("The paired desktop changed during this request.".into());
        }
        match response {
            Ok(value) => {
                if command == "get_source_snapshot" {
                    events::save_owned_receipt(self.store.as_ref(), &desktop_fp, &value)
                        .map_err(|e| e.to_string())?;
                    self.conn
                        .mark_poll(last_poll_from_cache(self.store.as_ref(), &desktop_fp));
                }
                if self.conn.state() == State::Unreachable {
                    // Back, evidently; let the subscriber confirm and
                    // fill in the protocol version.
                    events.resume();
                }
                drop(live);
                self.remember_address(&client);
                Ok(value)
            }
            Err(e) if e.is_handshake() => {
                log::warn!(
                    "companion: the desktop refused this phone ({})",
                    crate::client::failure_category(&e)
                );
                events.stop();
                let _ = events::forget_snapshot(self.store.as_ref());
                self.conn.set_state(State::Revoked);
                Err(format!(
                    "{desktop_name} no longer recognises this phone; pair again"
                ))
            }
            Err(ClientError::Unreachable(m)) => {
                if self.conn.state() != State::Unreachable {
                    self.conn.set_state(State::Unreachable);
                    events.resume();
                }
                if command == "get_source_snapshot"
                    && args["source"]["provider"] == "github"
                    && args["source"]["host"] == "github.com"
                {
                    if let Some(receipt) = events::offline_receipt(
                        self.store.as_ref(),
                        &desktop_fp,
                        args["list"].as_str().unwrap_or(""),
                    )
                    .map_err(|e| e.to_string())?
                    {
                        return Ok(receipt);
                    }
                }
                Err(format!("{desktop_name} is unreachable: {m}"))
            }
            // ONE command was slow; the connection is fine (#1466). The
            // state and the event stream are left exactly as they are:
            // marking the desktop unreachable flashed the banner, and
            // `events.resume()` dropped the stream -- and with it every
            // other call's in-flight frames (`worktree-size`, ...) -- over
            // evidence about this call alone. Other calls may be
            // succeeding at this moment. The desktop may also still be
            // working on it, which is worth saying: a retry is a second
            // copy of the same work, not a reconnect.
            Err(ClientError::TimedOut(_)) => {
                log::info!("companion: command timed out; outcome unconfirmed");
                Err(format!(
                    "{desktop_name} took too long to answer {command}; it may still be working on it"
                ))
            }
            Err(e) => Err(e.to_string()),
        }
    }

    fn attach(&self, desktop: Desktop, client: Arc<Client>) {
        let mut slot = self.live.lock().unwrap_or_else(|e| e.into_inner());
        self.conn.set_desktop(
            Some(desktop.name.clone()),
            last_poll_from_cache(self.store.as_ref(), &desktop.fp),
        );
        self.conn.set_state(State::Connecting);
        let live = Live {
            desktop,
            client,
            events: events::Handle::new(),
        };
        self.start_events(&live);
        *slot = Some(live);
    }

    fn start_events(&self, live: &Live) {
        let sub = events::Subscriber {
            client: live.client.clone(),
            sink: self.sink.clone(),
            store: self.store.clone(),
            conn: self.conn.clone(),
            desktop_fp: live.desktop.fp.clone(),
        };
        (self.spawn)(Box::pin(events::run(sub, live.events.clone())));
    }

    fn detach(&self) {
        self.pairing_epoch
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if let Some(l) = self.live.lock().unwrap_or_else(|e| e.into_inner()).take() {
            l.events.stop();
        }
    }

    /// The live client, for the background window (`background.rs`),
    /// which talks to the desktop directly rather than through
    /// [`Companion::call`]: that path moves the connection state and
    /// wakes the subscriber, and a window in the background does
    /// neither.
    pub(crate) fn client(&self) -> Result<Arc<Client>, String> {
        self.live
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .map(|l| l.client.clone())
            .ok_or_else(|| "not paired with a desktop".to_string())
    }

    pub(crate) fn snapshot_desktop(&self) -> Result<(Arc<Client>, String, u64), String> {
        let live = self.live.lock().unwrap_or_else(|e| e.into_inner());
        let current = live.as_ref().ok_or("not paired with a desktop")?;
        Ok((
            current.client.clone(),
            current.desktop.fp.clone(),
            self.pairing_epoch.load(std::sync::atomic::Ordering::SeqCst),
        ))
    }

    /// Keep the background receipt and its original provider time,
    /// scoped to the pairing generation that requested it.
    pub(crate) fn record_snapshot(&self, prs_json: &str) -> Result<(), String> {
        let value: Value = serde_json::from_str(prs_json).map_err(|e| e.to_string())?;
        let live = self.live.lock().unwrap_or_else(|e| e.into_inner());
        let current = live.as_ref().ok_or("not paired with a desktop")?;
        if value["desktop"].as_str() != Some(current.desktop.fp.as_str())
            || value["pairing_epoch"].as_u64()
                != Some(self.pairing_epoch.load(std::sync::atomic::Ordering::SeqCst))
        {
            return Err("The saved receipt belongs to another desktop.".into());
        }
        events::save_owned_receipt(self.store.as_ref(), &current.desktop.fp, &value["receipt"])
            .map_err(|e| e.to_string())?;
        self.conn.mark_poll(last_poll_from_cache(
            self.store.as_ref(),
            &current.desktop.fp,
        ));
        Ok(())
    }

    /// Which notifications this phone should send (#789).
    ///
    /// An unreadable preference falls back to the default -- everything
    /// on -- rather than to silence, matching `poll::read_notify_prefs`
    /// on the desktop. A database problem must not quietly turn off a
    /// feature the user is relying on, because the failure would be
    /// indistinguishable from "nothing happened".
    pub(crate) fn notify_prefs(&self) -> notify::PhoneNotifyPrefs {
        match crate::store::get_json(self.store.as_ref(), notify::PREFS_KEY) {
            Ok(Some(prefs)) => prefs,
            Ok(None) => notify::PhoneNotifyPrefs::default(),
            Err(e) => {
                log::warn!("notify: preferences unreadable, using the defaults: {e}");
                notify::PhoneNotifyPrefs::default()
            }
        }
    }

    pub(crate) fn set_notify_prefs(&self, prefs: &notify::PhoneNotifyPrefs) -> Result<(), String> {
        crate::store::put_json(self.store.as_ref(), notify::PREFS_KEY, prefs)
            .map_err(|e| e.to_string())
    }

    /// The pull requests the last notification pass compared against.
    ///
    /// An unreadable record is [`notify::Previous::First`], NOT an empty
    /// list. That is the whole of the first-sync suppression: an empty
    /// list would make every pull request on the machine look new and
    /// fire a burst, which is exactly the failure a corrupt store must
    /// not cause. The cost of getting it wrong in this direction is one
    /// missed round of notifications.
    pub(crate) fn notify_seen(&self) -> notify::Previous {
        match crate::store::get_json::<notify::Seen>(self.store.as_ref(), notify::SEEN_KEY) {
            Ok(Some(seen)) => seen.as_previous(),
            Ok(None) => notify::Previous::First,
            Err(e) => {
                log::warn!("notify: the seen set is unreadable; suppressing this pass: {e}");
                notify::Previous::First
            }
        }
    }

    pub(crate) fn record_notify_seen(&self, prs: &[notify::Pr]) -> Result<(), String> {
        crate::store::put_json(
            self.store.as_ref(),
            notify::SEEN_KEY,
            &notify::Seen::of(prs),
        )
        .map_err(|e| e.to_string())
    }

    /// What the last session pass saw (#1486). Unreadable is
    /// [`notify::SessionsPrevious::First`] -- announce nothing -- for
    /// [`Companion::notify_seen`]'s reason.
    pub(crate) fn sessions_seen(&self) -> notify::SessionsPrevious {
        match crate::store::get_json::<notify::SessionsSeen>(
            self.store.as_ref(),
            notify::SESSIONS_SEEN_KEY,
        ) {
            Ok(Some(seen)) => notify::SessionsPrevious::Known(seen),
            Ok(None) => notify::SessionsPrevious::First,
            Err(e) => {
                log::warn!("notify: the session marks are unreadable; suppressing this pass: {e}");
                notify::SessionsPrevious::First
            }
        }
    }

    pub(crate) fn record_sessions_seen(&self, seen: &notify::SessionsSeen) -> Result<(), String> {
        crate::store::put_json(self.store.as_ref(), notify::SESSIONS_SEEN_KEY, seen)
            .map_err(|e| e.to_string())
    }

    /// Drop the session marks, so the next pass is a first sync. What
    /// switching session notifications off does: switching them back on
    /// must announce what happens next, not everything since.
    pub(crate) fn forget_sessions_seen(&self) -> Result<(), String> {
        // Only when there is something to forget: a removal saves the
        // vault, and a window with sessions off should not write at all.
        match self.store.get(notify::SESSIONS_SEEN_KEY) {
            Ok(None) => Ok(()),
            _ => self
                .store
                .remove(notify::SESSIONS_SEEN_KEY)
                .map_err(|e| e.to_string()),
        }
    }

    /// The sessions muted on this phone. Unreadable is NONE muted: a
    /// store problem must cost a mute, not silence every session.
    pub(crate) fn session_mutes(&self) -> notify::SessionMutes {
        match crate::store::get_json(self.store.as_ref(), notify::SESSION_MUTES_KEY) {
            Ok(Some(m)) => m,
            Ok(None) => notify::SessionMutes::default(),
            Err(e) => {
                log::warn!("notify: session mutes unreadable, muting none: {e}");
                notify::SessionMutes::default()
            }
        }
    }

    pub(crate) fn set_session_muted(&self, session_id: &str, muted: bool) -> Result<(), String> {
        let mut m = self.session_mutes();
        if muted {
            m.sessions.insert(session_id.to_string());
        } else {
            m.sessions.remove(session_id);
        }
        crate::store::put_json(self.store.as_ref(), notify::SESSION_MUTES_KEY, &m)
            .map_err(|e| e.to_string())
    }

    /// The paired desktop's name, for the copy that must say whose
    /// machine a health alert is about.
    pub(crate) fn desktop_name(&self) -> Option<String> {
        let live = self.live.lock().unwrap_or_else(|e| e.into_inner());
        live.as_ref().map(|l| l.desktop.name.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::connection::tests::Recorder;
    use crate::keys::{KeyError, PublicKeys, SessionIdentity, Signatures, SoftwareKeys};
    use crate::store::MemoryStore;
    use crate::testing::{Reply, TestServer};
    use base64::Engine;
    use serde_json::json;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;

    fn companion(store: Arc<MemoryStore>, rec: Arc<Recorder>) -> Companion {
        Companion::new(
            store.clone(),
            Arc::new(SoftwareKeys::new(store)),
            rec,
            Arc::new(|f| {
                tokio::spawn(f);
            }),
        )
    }

    async fn address_fixture() -> (Companion, Arc<MemoryStore>, TestServer) {
        let store = Arc::new(MemoryStore::default());
        let keys = Arc::new(SoftwareKeys::new(store.clone()));
        keys.generate().unwrap();
        let server = TestServer::start().await;
        server.pair(&keys.session_identity().unwrap().fingerprint());
        let c = Companion::new(
            store.clone(),
            keys,
            Arc::new(Recorder::default()),
            Arc::new(|_| {}),
        );
        let desktop = Desktop {
            name: "Desktop".into(),
            fp: server.fp.clone(),
            addrs: vec!["192.0.2.1".into()],
            port: server.port(),
            paired_at: "2026-10-09".into(),
            hello: None,
        };
        pairing::save_desktops(store.as_ref(), &[desktop]).unwrap();
        c.load().unwrap();
        store.put(events::SNAPSHOT_KEY, b"preserved").unwrap();
        (c, store, server)
    }

    #[tokio::test]
    async fn a_path_remembered_during_verification_is_not_overwritten() {
        let (c, store, server) = address_fixture().await;
        let learned = Arc::new(
            Client::new(
                &c.keys.session_identity().unwrap(),
                &server.fp,
                vec![server.addr()],
                server.port(),
            )
            .unwrap(),
        );
        learned.hello().await.unwrap();
        c.live.lock().unwrap().as_mut().unwrap().client = learned.clone();
        let release = Arc::new(tokio::sync::Notify::new());
        server.reply("/v1/hello", Reply::HeldJson { release: release.clone(), body: json!({"desktop_version":"10.0.0","protocol_version":crate::client::PROTOCOL_VERSION,"viewer_login":null}).to_string() });
        let before = server.requests().len();
        let (result, ()) =
            tokio::join!(c.add_connection_address("::ffff:127.0.0.1".into()), async {
                until(|| server.requests().len() > before).await;
                c.remember_address(&learned);
                release.notify_one();
            });
        result.unwrap();
        assert_eq!(
            pairing::load_desktops(store.as_ref()).unwrap()[0].addrs,
            vec!["::ffff:127.0.0.1".into(), server.addr(), "192.0.2.1".into()]
        );
    }

    #[tokio::test]
    async fn remembered_new_lan_path_survives_remote_address_enrollment_and_restart() {
        let (c, store, server) = address_fixture().await;
        let learned = Arc::new(
            Client::new(
                &c.keys.session_identity().unwrap(),
                &server.fp,
                vec![server.addr()],
                server.port(),
            )
            .unwrap(),
        );
        learned.hello().await.unwrap();
        c.live.lock().unwrap().as_mut().unwrap().client = learned.clone();
        c.remember_address(&learned);
        assert_eq!(
            c.get_connection_addresses(),
            vec![server.addr(), "192.0.2.1".into()]
        );
        c.add_connection_address("::ffff:127.0.0.1".into())
            .await
            .unwrap();
        let again = Companion::new(
            store,
            c.keys.clone(),
            Arc::new(Recorder::default()),
            Arc::new(|_| {}),
        );
        again.load().unwrap();
        assert_eq!(
            again.get_connection_addresses(),
            vec!["::ffff:127.0.0.1".into(), server.addr(), "192.0.2.1".into()]
        );
    }

    #[tokio::test]
    async fn late_verified_address_cannot_restore_an_unpaired_desktop() {
        let (c, store, server) = address_fixture().await;
        let release = Arc::new(tokio::sync::Notify::new());
        server.reply("/v1/hello", Reply::HeldJson { release: release.clone(), body: json!({"desktop_version":"10.0.0","protocol_version":crate::client::PROTOCOL_VERSION,"viewer_login":null}).to_string() });
        let (result, ()) = tokio::join!(c.add_connection_address(server.addr()), async {
            until(|| !server.requests().is_empty()).await;
            c.unpair().unwrap();
            release.notify_one();
        });
        assert!(result.unwrap_err().contains("changed"));
        assert!(pairing::load_desktops(store.as_ref()).unwrap().is_empty());
        assert!(store.get(events::SNAPSHOT_KEY).unwrap().is_none());
        assert_eq!(c.connection_state().state, State::Unpaired);
        assert!(c.get_connection_addresses().is_empty());
    }

    #[tokio::test]
    async fn a_full_address_book_retains_seven_prior_paths_and_rejects_http_denial() {
        let (c, store, server) = address_fixture().await;
        let old: Vec<_> = (1..=8).map(|n| format!("192.0.2.{n}")).collect();
        c.live.lock().unwrap().as_mut().unwrap().desktop.addrs = old.clone();
        server.reply(
            "/v1/hello",
            Reply::text(403, "private-address.example must not be displayed"),
        );
        let error = c.add_connection_address(server.addr()).await.unwrap_err();
        assert!(!error.contains("private-address"));
        assert_eq!(c.get_connection_addresses(), old);
        server.reply("/v1/hello", Reply::json(200, json!({"desktop_version":"10.0.0","protocol_version":crate::client::PROTOCOL_VERSION,"viewer_login":null})));
        c.add_connection_address(server.addr()).await.unwrap();
        let saved = pairing::load_desktops(store.as_ref()).unwrap();
        assert_eq!(saved[0].addrs.len(), 8);
        assert_eq!(&saved[0].addrs[1..], &old[..7]);
    }

    #[tokio::test]
    async fn address_enrollment_preserves_pairing_cache_and_old_addresses_after_restart() {
        let (c, store, server) = address_fixture().await;
        let epoch = c.snapshot_desktop().unwrap().2;
        let keys = c.keys.session_identity().unwrap().fingerprint();
        c.add_connection_address(server.addr()).await.unwrap();
        assert_eq!(
            c.get_connection_addresses(),
            vec![server.addr(), "192.0.2.1".into()]
        );
        assert_eq!(c.snapshot_desktop().unwrap().2, epoch);
        assert_eq!(c.keys.session_identity().unwrap().fingerprint(), keys);
        assert_eq!(
            store.get(events::SNAPSHOT_KEY).unwrap().as_deref(),
            Some(b"preserved".as_slice())
        );
        let again = Companion::new(
            store,
            c.keys.clone(),
            Arc::new(Recorder::default()),
            Arc::new(|_| {}),
        );
        again.load().unwrap();
        assert_eq!(
            again.get_connection_addresses(),
            vec![server.addr(), "192.0.2.1".into()]
        );
        assert!(server.requests().iter().all(|r| r.path == "/v1/hello"));
    }

    #[tokio::test]
    async fn rejected_address_never_changes_pairing_or_cache() {
        let (c, store, server) = address_fixture().await;
        let original = pairing::load_desktops(store.as_ref()).unwrap();
        let wrong = TestServer::start().await;
        // Same endpoint, wrong expected certificate: never replace the pin.
        c.live.lock().unwrap().as_mut().unwrap().desktop.fp = wrong.fp.clone();
        assert!(c.add_connection_address(server.addr()).await.is_err());
        assert_eq!(pairing::load_desktops(store.as_ref()).unwrap(), original);
        assert_eq!(
            store.get(events::SNAPSHOT_KEY).unwrap().as_deref(),
            Some(b"preserved".as_slice())
        );
        assert!(server.requests().is_empty());
        c.live.lock().unwrap().as_mut().unwrap().desktop.fp = server.fp.clone();
        server.revoke(&c.keys.session_identity().unwrap().fingerprint());
        assert!(c.add_connection_address(server.addr()).await.is_err());
        assert_eq!(pairing::load_desktops(store.as_ref()).unwrap(), original);
        assert_eq!(
            store.get(events::SNAPSHOT_KEY).unwrap().as_deref(),
            Some(b"preserved".as_slice())
        );
    }

    #[tokio::test]
    async fn concurrent_checks_only_probe_hello_once_without_replaying_commands() {
        let (c, _, server) = address_fixture().await;
        c.add_connection_address(server.addr()).await.unwrap();
        let before = server.requests().len();
        let results = tokio::join!(
            c.check_desktop_connection(),
            c.check_desktop_connection(),
            c.check_desktop_connection()
        );
        results.0.unwrap();
        results.1.unwrap();
        results.2.unwrap();
        assert_eq!(server.requests().len() - before, 1);
        assert!(server.requests().iter().all(|r| r.path == "/v1/hello"));
    }

    /// The phone can say whether it holds a post-quantum key (#670).
    ///
    /// `SoftwareKeys` always generates ML-DSA, so a generated set
    /// reports true. The desktop has always shown this in its
    /// paired-devices list; this is the phone answering for itself,
    /// which is the device someone is holding when they wonder.
    #[tokio::test]
    async fn the_report_says_whether_this_phone_has_a_post_quantum_key() {
        let store = Arc::new(MemoryStore::default());
        let c = companion(store.clone(), Arc::new(Recorder::default()));
        SoftwareKeys::new(store).generate().unwrap();
        assert_eq!(c.connection_state().has_mldsa, Some(true));
    }

    /// A keychain that will not open is NOT a classical-only device.
    ///
    /// Reporting `Some(false)` there would tell the user their hardware
    /// lacks a capability it has -- the absent-is-not-false mistake
    /// this codebase avoids everywhere else. It reports `None`, and the
    /// UI renders nothing rather than a claim.
    ///
    /// A dedicated fixture rather than `LockedKeys`, which gates only
    /// `session_identity` (it models a cold start on a locked device,
    /// a different scenario) and would leave `public_keys` readable --
    /// so the test would pass on the wrong path.
    #[tokio::test]
    async fn an_unreadable_keychain_is_unknown_not_a_no() {
        struct Unreadable;
        impl DeviceKeys for Unreadable {
            fn generate(&self) -> Result<PublicKeys, KeyError> {
                Err(KeyError::Unavailable("locked".into()))
            }
            fn destroy(&self) -> Result<(), KeyError> {
                Ok(())
            }
            fn public_keys(&self) -> Result<PublicKeys, KeyError> {
                Err(KeyError::Unavailable("the device is locked".into()))
            }
            fn sign(&self, _bytes: &[u8]) -> Result<Signatures, KeyError> {
                Err(KeyError::Unavailable("locked".into()))
            }
            fn session_identity(&self) -> Result<SessionIdentity, KeyError> {
                Err(KeyError::Unavailable("locked".into()))
            }
        }

        let c = Companion::new(
            Arc::new(MemoryStore::default()),
            Arc::new(Unreadable),
            Arc::new(Recorder::default()),
            Arc::new(|f| {
                tokio::spawn(f);
            }),
        );
        assert_eq!(
            c.connection_state().has_mldsa,
            None,
            "a locked keychain must not be reported as a device without ML-DSA"
        );
    }

    /// Keys that refuse to be read until told otherwise, wrapping a
    /// real `SoftwareKeys` for everything else.
    ///
    /// Models the iOS Keychain on a locked device: the items exist, and
    /// `SecItemCopyMatching` answers `errSecInteractionNotAllowed`,
    /// which reaches Rust as `KeyError::Unavailable`. Nothing is
    /// missing and nothing is broken; it is simply not readable yet.
    struct LockedKeys {
        inner: SoftwareKeys,
        locked: AtomicBool,
    }

    impl LockedKeys {
        fn new(store: Arc<MemoryStore>) -> Self {
            Self {
                inner: SoftwareKeys::new(store),
                locked: AtomicBool::new(false),
            }
        }
        fn lock(&self) {
            self.locked.store(true, Ordering::SeqCst);
        }
        fn unlock(&self) {
            self.locked.store(false, Ordering::SeqCst);
        }
        fn blocked(&self) -> bool {
            self.locked.load(Ordering::SeqCst)
        }
    }

    impl DeviceKeys for LockedKeys {
        fn generate(&self) -> Result<PublicKeys, KeyError> {
            self.inner.generate()
        }
        fn destroy(&self) -> Result<(), KeyError> {
            self.inner.destroy()
        }
        fn public_keys(&self) -> Result<PublicKeys, KeyError> {
            self.inner.public_keys()
        }
        fn sign(&self, bytes: &[u8]) -> Result<Signatures, KeyError> {
            self.inner.sign(bytes)
        }
        fn session_identity(&self) -> Result<SessionIdentity, KeyError> {
            if self.blocked() {
                return Err(KeyError::Unavailable("the device is locked".into()));
            }
            self.inner.session_identity()
        }
    }

    /// A phone whose keys cannot be READ at startup is not a phone whose
    /// desktop revoked it.
    ///
    /// `load` reported every `session_identity` failure as `Revoked`,
    /// and on iOS the common cause is entirely benign: the session items
    /// are `WhenUnlockedThisDeviceOnly`, so a cold start from a
    /// background launch reads them while the device is still locked.
    /// The user was told their desktop had removed this phone, and the
    /// banner told them to pair again -- discarding a healthy pairing.
    #[tokio::test]
    async fn a_locked_keychain_is_not_a_revocation() {
        let store = Arc::new(MemoryStore::default());
        // One keys object across both companions: the store is shared,
        // so the session identity -- and therefore the fingerprint the
        // desktop paired with -- is the same one either way. Locking it
        // models the Keychain refusing to hand that identity over, not
        // the identity changing.
        let keys = Arc::new(LockedKeys::new(store.clone()));
        let spawn: Spawner = Arc::new(|f| {
            tokio::spawn(f);
        });
        let c = Companion::new(
            store.clone(),
            keys.clone(),
            Arc::new(Recorder::default()),
            spawn.clone(),
        );
        let server = TestServer::start().await;
        server.open_window(true);
        server.reply("/v1/events", Reply::sse(&[("prs-updated", "[]")], true));
        let qr = server.qr(&token(), crate::clock::now().as_second() + 120);
        c.pair(&qr, None).await.unwrap();
        // The harness admits a fingerprint only once told to, the way
        // the desktop does after a person approves the request.
        let fp = server.requests()[0].peer_fp.clone();
        server.pair(&fp);
        server.open_window(false);
        // Stop the first companion's subscriber so only the reloaded
        // one is talking to the server.
        c.detach();

        // Restart with the device locked, as a background launch does.
        keys.lock();
        let again = Companion::new(
            store.clone(),
            keys.clone(),
            Arc::new(Recorder::default()),
            spawn.clone(),
        );
        again.load().unwrap();
        assert_ne!(
            again.connection_state().state,
            State::Revoked,
            "a locked keychain must not read as the desktop removing this phone"
        );
        assert_eq!(again.connection_state().state, State::Unreachable);
        // The desktop's name still belongs in the banner.
        assert!(again.connection_state().desktop.is_some());

        // Unlocked, the next foreground recovers on its own -- no
        // re-pairing, and no cold start.
        keys.unlock();
        again.subscribe().unwrap();
        until(|| again.connection_state().state == State::Connected).await;
    }

    /// Keys that are genuinely GONE still end the pairing: nothing will
    /// bring them back, and pretending otherwise leaves the phone
    /// retrying forever.
    #[tokio::test]
    async fn destroyed_keys_are_still_a_revocation() {
        let store = Arc::new(MemoryStore::default());
        let c = companion(store.clone(), Arc::new(Recorder::default()));
        let server = TestServer::start().await;
        server.open_window(true);
        server.reply("/v1/events", Reply::sse(&[("prs-updated", "[]")], true));
        let qr = server.qr(&token(), crate::clock::now().as_second() + 120);
        c.pair(&qr, None).await.unwrap();

        SoftwareKeys::new(store.clone()).destroy().unwrap();
        let again = companion(store.clone(), Arc::new(Recorder::default()));
        again.load().unwrap();
        assert_eq!(again.connection_state().state, State::Revoked);
    }

    /// The address that worked survives a cold start.
    ///
    /// `Client` keeps `preferred` and `discovered` in memory, and
    /// `load` rebuilds it from `Desktop::addrs` verbatim -- so a phone
    /// that had walked past a dead address paid that walk again on
    /// every launch, and a desktop found at a NEW address over mDNS was
    /// forgotten entirely when the process died.
    #[tokio::test]
    async fn the_address_that_answered_is_remembered_across_a_restart() {
        let store = Arc::new(MemoryStore::default());
        let c = companion(store.clone(), Arc::new(Recorder::default()));
        let server = TestServer::start().await;
        server.open_window(true);
        server.reply("/v1/events", Reply::sse(&[("prs-updated", "[]")], true));
        server.reply("/v1/call/get_cached", Reply::json(200, json!([])));
        let qr = server.qr(&token(), crate::clock::now().as_second() + 120);
        c.pair(&qr, None).await.unwrap();
        let fp = server.requests()[0].peer_fp.clone();
        server.pair(&fp);
        server.open_window(false);

        // Put a dead address in front, as a stale QR entry would be.
        let mut list = pairing::load_desktops(store.as_ref()).unwrap();
        let live = list[0].addrs[0].clone();
        list[0].addrs = vec!["192.0.2.1".into(), live.clone()];
        pairing::save_desktops(store.as_ref(), &list).unwrap();

        // A restart picks that order up, and one successful call is
        // enough to correct it on disk.
        let again = companion(store.clone(), Arc::new(Recorder::default()));
        again.load().unwrap();
        again.call("get_cached", json!({})).await.unwrap();

        let saved = pairing::load_desktops(store.as_ref()).unwrap();
        assert_eq!(
            saved[0].addrs.first().map(String::as_str),
            Some(live.as_str()),
            "the address that answered should be tried first next launch"
        );
        // The others are kept: they are still how this desktop is
        // reached from another network, and the QR is not shown again.
        assert!(saved[0].addrs.iter().any(|a| a == "192.0.2.1"));
    }

    /// Polls until `cond` holds, or fails the test.
    ///
    /// The budget is deliberately generous and overridable: these tests
    /// pass in milliseconds on a developer machine and have taken over
    /// five minutes on a loaded CI runner, where the suite itself ran
    /// for 316s. A timeout that fits a laptop turns a slow runner into a
    /// red build for no reason (#569, and again on mobile-v0.1.10).
    async fn until(mut cond: impl FnMut() -> bool) {
        let secs = std::env::var("HEADSTATE_TEST_TIMEOUT_SECS")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(120);
        tokio::time::timeout(Duration::from_secs(secs), async {
            while !cond() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("condition within {secs}s"));
    }

    fn token() -> String {
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode([9u8; 32])
    }

    async fn paired() -> (TestServer, Arc<MemoryStore>, Arc<Recorder>, Companion) {
        let store = Arc::new(MemoryStore::default());
        let rec = Arc::new(Recorder::default());
        let c = companion(store.clone(), rec.clone());
        let server = TestServer::start().await;
        server.open_window(true);
        server.reply(
            "/v1/events",
            Reply::sse(&[("prs-updated", r#"[{"number":1347}]"#), ("source-poll-status", r#"{"session":"fixture-session","source":{"provider":"github","host":"github.com"},"list":"authored","owner":"alice","receipt_revision":1,"prs":[{"number":1347}],"last_received_at":"2025-12-31T00:00:00Z","coverage":"complete"}"#)], true),
        );
        let qr = server.qr(&token(), crate::clock::now().as_second() + 120);
        assert_eq!(c.pair(&qr, None).await.unwrap(), "octocat's laptop");
        // The test server pairs whoever the window admitted.
        let fp = server.requests()[0].peer_fp.clone();
        server.pair(&fp);
        server.open_window(false);
        // Connected is set after `hello`; the snapshot frame that fills in
        // `last_poll` arrives a moment later on the stream. Wait for both, or
        // a busy runner reads the report between the two.
        until(|| {
            let r = c.connection_state();
            r.state == State::Connected && r.last_poll.is_some()
        })
        .await;
        (server, store, rec, c)
    }

    #[tokio::test]
    async fn unpaired_commands_say_so() {
        let c = companion(
            Arc::new(MemoryStore::default()),
            Arc::new(Recorder::default()),
        );
        assert_eq!(c.connection_state().state, State::Unpaired);
        assert_eq!(c.subscribe().unwrap_err(), "not paired with a desktop");
        assert_eq!(
            c.call("get_cached", json!({})).await.unwrap_err(),
            "not paired with a desktop"
        );
        assert_eq!(
            c.call("reveal_log", json!({})).await.unwrap_err(),
            "`reveal_log` is only available on the desktop"
        );
        assert_eq!(
            c.call("drop_database", json!({})).await.unwrap_err(),
            "`drop_database` is not a Headstate command"
        );
        assert!(c.unpair().is_ok(), "unpair is idempotent");
    }

    #[tokio::test]
    async fn pairing_connects_and_reports_the_desktop() {
        let (server, store, rec, c) = paired().await;
        let report = c.connection_state();
        assert_eq!(report.desktop.as_deref(), Some("octocat's laptop"));
        assert_eq!(report.protocol_version, Some(2));
        assert!(report.last_poll.is_some());
        assert_eq!(rec.last("prs-updated").unwrap(), r#"[{"number":1347}]"#);
        assert_eq!(
            server.requests()[0].header("content-type"),
            Some("application/json")
        );
        assert_eq!(pairing::load_desktops(store.as_ref()).unwrap().len(), 1);
        assert!(c.subscribe().is_ok());
    }

    #[tokio::test]
    async fn calls_are_forwarded_and_destructive_ones_carry_the_signature() {
        let (server, _, _, c) = paired().await;
        server.reply(
            "/v1/call/get_viewer",
            Reply::json(200, json!("synthetic-viewer")),
        );
        server.reply("/v1/call/remove_orphan", Reply::json(200, json!(null)));
        assert_eq!(
            c.call("get_viewer", json!({})).await.unwrap(),
            json!("synthetic-viewer")
        );
        assert_eq!(
            c.call("remove_orphan", json!({"path": "/srv/x"}))
                .await
                .unwrap(),
            json!(null)
        );
        let reqs = server.requests();
        let read = reqs
            .iter()
            .find(|r| r.path == "/v1/call/get_viewer")
            .unwrap();
        assert_eq!(read.header("x-headstate-signature"), None);
        let rm = reqs
            .iter()
            .find(|r| r.path == "/v1/call/remove_orphan")
            .unwrap();
        let sig = rm.header("x-headstate-signature").unwrap();
        assert!(sig.starts_with("v1;ts="));
        assert!(sig.contains(";ecdsa=") && sig.contains(";mldsa="));
        assert_eq!(
            serde_json::from_str::<Value>(&rm.body).unwrap(),
            json!({"path": "/srv/x"})
        );
    }

    #[tokio::test]
    async fn a_desktop_error_is_passed_through_verbatim() {
        let (server, _, _, c) = paired().await;
        server.reply(
            "/v1/call/refresh_now",
            Reply::text(500, "gh auth status failed"),
        );
        assert_eq!(
            c.call("refresh_now", json!({})).await.unwrap_err(),
            "gh auth status failed"
        );
    }

    #[tokio::test]
    async fn background_reply_from_retired_same_fingerprint_pairing_is_refused() {
        let (_server, _store, _rec, c) = paired().await;
        let (_, desktop, pairing_epoch) = c.snapshot_desktop().unwrap();
        let pending = json!({"desktop":desktop,"pairing_epoch":pairing_epoch,"receipt":{
            "session":"old-session","source":{"provider":"github","host":"github.com"},"list":"authored",
            "ownership":{"state":"live_verified","owner":"alice"},"data":{"state":"available","prs":[],"fetched_at":"2026-01-01T00:00:00Z","stale_secs":null,"coverage":"complete"}}});
        c.detach();
        c.load().unwrap();
        assert_eq!(c.snapshot_desktop().unwrap().1, pending["desktop"]);
        assert!(c.record_snapshot(&pending.to_string()).is_err());
    }

    #[tokio::test]
    async fn while_unreachable_the_list_comes_from_the_cache_and_actions_are_refused() {
        let (server, _, _, c) = paired().await;
        let receipt = json!({"session":"fixture-session","source":{"provider":"github","host":"github.com"},"list":"authored",
            "ownership":{"state":"live_verified","owner":"alice"},"data":{"state":"available","prs":[{"number":1347}],
            "fetched_at":"2026-01-01T00:00:00Z","stale_secs":86400,"coverage":"complete"}});
        server.reply(
            "/v1/call/get_source_snapshot",
            Reply::json(200, receipt.clone()),
        );
        let args = json!({"source":{"provider":"github","host":"github.com"},"list":"authored"});
        assert_eq!(
            c.call("get_source_snapshot", args.clone()).await.unwrap(),
            receipt
        );
        server.go_away();
        until(|| c.connection_state().state == State::Unreachable).await;
        assert!(
            c.call("get_cached", json!({})).await.is_err(),
            "legacy ownerless cache is withheld"
        );
        let saved = c.call("get_source_snapshot", args).await.unwrap();
        assert_eq!(saved["data"]["prs"], receipt["data"]["prs"]);
        assert_eq!(saved["data"]["fetched_at"], receipt["data"]["fetched_at"]);
        assert_eq!(saved["ownership"]["state"], "saved_desktop");
        assert_eq!(c.connection_state().protocol_version, None);
        let err = c
            .call("act_on_pr", json!({"id": "PR_1"}))
            .await
            .unwrap_err();
        assert_eq!(
            err,
            "octocat's laptop is unreachable; actions are disabled until it is back"
        );
        let err = c
            .call("remove_orphan", json!({"path": "/x"}))
            .await
            .unwrap_err();
        assert!(err.contains("actions are disabled"));
        // Other reads are attempted and fail honestly.
        let err = c.call("get_viewer", json!({})).await.unwrap_err();
        assert!(err.starts_with("octocat's laptop is unreachable:"), "{err}");
        let err = c
            .call(
                "claude_transcript_watch",
                json!({"path":"/fixture/session.jsonl"}),
            )
            .await
            .unwrap_err();
        assert!(
            err.starts_with("octocat's laptop is unreachable:"),
            "ephemeral read interest attempts recovery: {err}"
        );
        let err = c
            .call("set_view_needs_github", json!({"needs":true}))
            .await
            .unwrap_err();
        assert!(err.contains("actions are disabled"));
    }

    #[tokio::test]
    async fn call_error_keeps_pairing_ownership_through_snapshot_removal() {
        struct CheckedStore {
            inner: Arc<MemoryStore>,
            companion: Mutex<std::sync::Weak<Companion>>,
            checked: AtomicBool,
        }
        impl Store for CheckedStore {
            fn get(&self, key: &str) -> Result<Option<Vec<u8>>, crate::store::StoreError> {
                self.inner.get(key)
            }
            fn put(&self, key: &str, value: &[u8]) -> Result<(), crate::store::StoreError> {
                self.inner.put(key, value)
            }
            fn remove(&self, key: &str) -> Result<(), crate::store::StoreError> {
                let c = self.companion.lock().unwrap().upgrade().unwrap();
                // This is the destructive publication seam. A replacement
                // attach must not acquire ownership between check and clear.
                assert!(
                    c.live.try_lock().is_err(),
                    "pairing replacement could interleave with old error publication"
                );
                self.checked.store(true, Ordering::SeqCst);
                self.inner.remove(key)
            }
        }
        let (server, store, _, mut c) = paired().await;
        c.live.lock().unwrap().as_ref().unwrap().events.stop();
        let checked = Arc::new(CheckedStore {
            inner: store,
            companion: Mutex::new(std::sync::Weak::new()),
            checked: AtomicBool::new(false),
        });
        c.store = checked.clone();
        let c = Arc::new(c);
        *checked.companion.lock().unwrap() = Arc::downgrade(&c);
        server.revoke(&server.requests()[0].peer_fp);
        server.end_streams();
        loop {
            if c.call("get_viewer", json!({})).await.is_err() {
                break;
            }
            tokio::task::yield_now().await;
        }
        assert!(checked.checked.load(Ordering::SeqCst));
        assert_eq!(c.connection_state().state, State::Revoked);
    }

    #[tokio::test]
    async fn a_handshake_refusal_on_a_call_is_revocation() {
        let (server, store, _, c) = paired().await;
        let fp = server.requests()[0].peer_fp.clone();
        server.revoke(&fp);
        server.end_streams();
        // Whichever notices first -- the subscriber's next hello or this
        // call -- the outcome is the same state.
        let err = loop {
            match c.call("get_viewer", json!({})).await {
                Err(e) => break e,
                Ok(_) => tokio::time::sleep(Duration::from_millis(20)).await,
            }
        };
        until(|| c.connection_state().state == State::Revoked).await;
        assert!(
            err.contains("no longer recognises this phone")
                || err.contains("no longer paired with this phone"),
            "{err}"
        );
        assert_eq!(
            c.call("get_viewer", json!({})).await.unwrap_err(),
            "octocat's laptop no longer recognises this phone; pair again"
        );
        // The record and the name stay for the banner until re-pairing.
        assert_eq!(
            c.connection_state().desktop.as_deref(),
            Some("octocat's laptop")
        );
        assert_eq!(pairing::load_desktops(store.as_ref()).unwrap().len(), 1);
    }

    /// One slow command is not an unreachable desktop (#1466).
    ///
    /// A call that runs out its timeout fails on its own, with a message
    /// that says the desktop was slow -- and leaves the connection state
    /// and the event stream exactly as they were. Before, it marked the
    /// desktop unreachable and restarted the stream, dropping every other
    /// call's in-flight frames.
    #[tokio::test]
    async fn a_slow_call_leaves_the_connection_and_the_stream_alone() {
        let (server, _, _, c) = paired().await;
        server.reply("/v1/call/size_worktrees", Reply::Stall);
        // The same desktop, with a call timeout a test can wait out. Only
        // `call` uses this client; the subscriber keeps its own.
        {
            let identity = c.keys.session_identity().unwrap();
            let mut live = c.live.lock().unwrap();
            let l = live.as_mut().unwrap();
            l.client = Arc::new(
                Client::with_call_timeout(
                    &identity,
                    &l.desktop.fp,
                    l.desktop.addrs.clone(),
                    l.desktop.port,
                    Duration::from_millis(500),
                )
                .unwrap(),
            );
        }
        // One call first, so the fresh client has its address and the
        // slow call below sends no `hello` of its own to be miscounted.
        server.reply("/v1/call/get_viewer", Reply::json(200, json!({"ok": 1})));
        c.call("get_viewer", json!({})).await.unwrap();
        let streams = |s: &TestServer| {
            s.requests()
                .iter()
                .filter(|r| r.path == "/v1/events" || r.path == "/v1/hello")
                .count()
        };
        let before = streams(&server);

        let err = c
            .call("size_worktrees", json!({"paths": ["/srv/r"]}))
            .await
            .unwrap_err();
        assert_eq!(
            err,
            "octocat's laptop took too long to answer size_worktrees; it may still be working on it"
        );
        assert_eq!(c.connection_state().state, State::Connected);

        // A restarted stream shows up as a fresh hello and events request
        // on the server. Give one time to arrive, then check none did.
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert_eq!(c.connection_state().state, State::Connected);
        assert_eq!(
            streams(&server),
            before,
            "the event stream must not be restarted over one slow call"
        );
        // And the connection still serves other calls.
        assert_eq!(
            c.call("get_viewer", json!({})).await.unwrap(),
            json!({"ok": 1})
        );
    }

    #[tokio::test]
    async fn unpair_forgets_everything() {
        let (_server, store, _, c) = paired().await;
        c.unpair().unwrap();
        let report = c.connection_state();
        assert_eq!(report.state, State::Unpaired);
        assert_eq!(report.desktop, None);
        assert!(pairing::load_desktops(store.as_ref()).unwrap().is_empty());
        assert!(events::cached_snapshot(store.as_ref()).unwrap().is_none());
        assert_eq!(
            SoftwareKeys::new(store.clone()).public_keys().unwrap_err(),
            KeyError::NoKeys
        );
        assert_eq!(c.subscribe().unwrap_err(), "not paired with a desktop");
    }

    /// #734: an older desktop is refused for EVERYTHING, not just
    /// writes.
    ///
    /// This replaces `an_older_desktop_is_read_only`, which asserted the
    /// opposite because that was the old behaviour. Letting reads through
    /// meant the phone rendered pages from a desktop whose answers it
    /// could misread, and the resulting breakage looked like a phone bug
    /// rather than a version mismatch.
    #[tokio::test]
    async fn an_older_desktop_is_refused_entirely() {
        let store = Arc::new(MemoryStore::default());
        let rec = Arc::new(Recorder::default());
        let c = companion(store, rec);
        let server = TestServer::start().await;
        server.open_window(true);
        server.reply(
            "/v1/hello",
            Reply::json(
                200,
                json!({"desktop_version": "4.0.0", "protocol_version": 0, "viewer_login": null}),
            ),
        );
        server.reply("/v1/events", Reply::sse(&[("prs-updated", "[]")], true));
        server.reply(
            "/v1/call/get_viewer",
            Reply::json(200, json!({"merged_week": 1})),
        );
        let qr = server.qr(&token(), crate::clock::now().as_second() + 120);
        c.pair(&qr, None).await.unwrap();
        let fp = server.requests()[0].peer_fp.clone();
        server.pair(&fp);
        server.open_window(false);
        until(|| c.connection_state().state == State::Connected).await;
        let report = c.connection_state();
        assert_eq!(report.protocol_version, Some(0));
        assert!(report.stale, "old desktop: shown as stale");

        // The read is refused, and names the desktop and the reason.
        let err = c.call("get_viewer", json!({})).await.unwrap_err();
        assert!(
            err.starts_with("octocat's laptop runs an older Headstate"),
            "a read against an old desktop must be refused: {err}"
        );

        // And the write, as before.
        let err = c
            .call("act_on_pr", json!({"id": "PR_1"}))
            .await
            .unwrap_err();
        assert!(
            err.starts_with("octocat's laptop runs an older Headstate"),
            "{err}"
        );

        let err = c
            .call(
                "claude_transcript_watch",
                json!({"path":"/fixture/session.jsonl"}),
            )
            .await
            .unwrap_err();
        assert!(err.starts_with("octocat's laptop runs an older Headstate"));

        // The refusal happens on the PHONE: nothing was sent to a
        // desktop that cannot answer it correctly. Asserting on the
        // request log rather than only on the error keeps this honest --
        // an error raised after a round trip would pass the checks above
        // while still driving the old desktop.
        assert!(
            !server
                .requests()
                .iter()
                .any(|r| r.path.starts_with("/v1/call/")),
            "no command may reach an unsupported desktop: {:?}",
            server
                .requests()
                .iter()
                .map(|r| r.path.clone())
                .collect::<Vec<_>>()
        );
    }

    /// The other half: a CURRENT desktop is unaffected. Without this the
    /// strict gate could pass by refusing everything.
    #[tokio::test]
    async fn a_current_desktop_still_serves_reads() {
        let (server, _store, _rec, c) = paired().await;
        server.reply(
            "/v1/call/get_viewer",
            Reply::json(200, json!("synthetic-viewer")),
        );
        assert_eq!(
            c.call("get_viewer", json!({})).await.unwrap(),
            json!("synthetic-viewer"),
            "a desktop on the current protocol must still answer reads"
        );
    }

    #[tokio::test]
    async fn a_pairing_is_restored_from_the_store_at_startup() {
        let (server, store, _, c) = paired().await;
        c.detach();
        let rec = Arc::new(Recorder::default());
        let again = companion(store, rec);
        again.load().unwrap();
        assert_eq!(
            again.connection_state().desktop.as_deref(),
            Some("octocat's laptop")
        );
        assert_eq!(
            again.connection_state().last_poll.as_deref(),
            Some("2025-12-31T00:00:00Z"),
            "restart preserves original provider evidence"
        );
        // Wait for the RESUBSCRIBE itself, not merely for the state to
        // read Connected. Those are different moments: the restarted
        // client can report Connected while its `/v1/events` request is
        // still in flight, so asserting the count immediately after is a
        // race that only loses on a slow runner -- which is how
        // mobile-v0.1.10 went red with 85 of 86 tests passing.
        until(|| {
            server
                .requests()
                .iter()
                .filter(|r| r.path == "/v1/events")
                .count()
                >= 2
        })
        .await;
        assert_eq!(again.connection_state().state, State::Connected);
    }
}
