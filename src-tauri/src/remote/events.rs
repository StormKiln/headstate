//! Fan-out of the desktop's Tauri events to paired phones over
//! server-sent events: `GET /v1/events`.
//!
//! # How events get here
//!
//! The poll loop and a few commands `app.emit(...)` the events in
//! [`EVENT_NAMES`], which the frontend's hooks listen for. The hub taps
//! them with `listen_any` on the `AppHandle`, one listener per name,
//! rather than by wrapping each emit site in a helper that also pushes
//! here. Two reasons.
//!
//! A `listen_any` listener sees EVERY emit of that name, from any file,
//! including sites added after this module was written; a helper only
//! catches the sites someone remembered to convert, and a missed one is
//! silent -- the desktop updates and the phone does not.
//!
//! And what the listener receives is the very string Tauri hands the
//! webview: `emit` serialises the payload once with
//! `serde_json::to_string` and delivers that string to Rust and
//! JavaScript listeners alike (`tauri::event::EmitArgs::new`), so the
//! SSE `data:` field is the webview's JSON byte for byte, with no
//! second serialisation that could drift from it. The webview's own
//! payloads are untouched: the hub reads them and never re-emits.
//!
//! Tauri runs Rust listeners on the emitting thread, under its listener
//! lock. The callback retains the latest source frame and pushes onto a
//! `tokio::sync::broadcast` channel; it never awaits or re-enters Tauri.
//!
//! # The stream a phone sees
//!
//! Each frame is
//!
//! ```text
//! event: <tauri event name>\n
//! data: <the JSON the webview received>\n
//! \n
//! ```
//!
//! The first frame is a `prs-updated` carrying the cached snapshot --
//! the same list `get_cached` returns -- so a phone renders immediately
//! after (re)connecting instead of waiting up to a poll interval. It is
//! sent only when that list can be shown as current: an old, never
//! loaded or withheld list sends no opening frame, because a bare array
//! cannot say so and `[]` reads as "no pull requests" (#1997). The
//! latest versioned source frames follow it, so modern clients
//! recover missed rows and status for both lists. A bare comment line `:` goes out after every [`KEEP_ALIVE`]
//! of silence so NAT tables stay warm and the phone can tell idle from
//! dead.
//!
//! The stream ends, and the phone's client reconnects, when:
//!
//! - the device's certificate is revoked. The pairing task broadcasts
//!   the fingerprint; the per-request gate in `listener.rs` cannot help
//!   here because a stream is one long request, so this watch is the
//!   only exit;
//! - the subscriber fell more than the channel's capacity behind. The
//!   dropped frames may have included a `prs-updated`, and a reconnect
//!   replays the snapshot, which is the cheapest way to be correct again;
//! - the listener stops.

use crate::remote::listener::PairedCerts;
use axum::response::sse::{self, KeepAlive, Sse};
use futures_util::stream::{self, Stream, StreamExt};
use std::convert::Infallible;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;
use tauri::{AppHandle, Listener};
use tokio::sync::broadcast::{self, error::RecvError};

/// The route this module serves.
pub const PATH: &str = "/v1/events";

/// The Tauri events a phone receives, under these exact names. The
/// spec's list; the frontend's hooks in `src/api/hooks.ts` listen for
/// the same names on both builds.
///
/// COMPLETENESS against the frontend is asserted by
/// `src/lib/mirroredConstants.test.ts`, which reads this list via Vite's
/// `?raw` and requires a `POLL_EVENTS` row in `src/api/transport.test.ts`
/// for every name here, and no row for a name absent here. Nothing tied
/// the two together before #850, and `POLL_EVENTS` had in fact lost
/// `"update-run-progress"`.
///
/// The check is worth its weight because the failure it catches is
/// silent and desktop-invisible: a hook that imports Tauri's `listen`
/// directly instead of going through the transport seam works perfectly
/// on the desktop and never fires on the phone, so the page simply never
/// fills in, with no error anywhere.
pub const EVENT_NAMES: &[&str] = &[
    "prs-updated",
    "poll-state",
    "source-poll-status",
    "gitlab-data-changed",
    "poll-error",
    "prs-truncated",
    "prs-incomplete",
    "store-error",
    "worktree-removal-progress",
    "reviewing-short",
    "reviewing-updated",
    "update-run-progress",
    "update-run-done",
    // Widening this list widens a security boundary -- see the module
    // docs on why only these names are re-emitted. Added deliberately
    // (#657) so a phone sees branch rows as they classify rather than
    // a blank page for ten seconds; it carries branch names and
    // verdicts the phone is about to be shown anyway, and no paths.
    "branch-scan-progress",
    // Also deliberate (#724): a bulk deletion ran for ten minutes with
    // nothing on screen. Counts only -- no branch names and no paths,
    // the `worktree-removal-progress` rule.
    "branch-delete-progress",
    // The first entry to break the "counts only" rule above, and the
    // break is deliberate (#754): this one carries a worktree PATH.
    //
    // What makes it acceptable is that `size_worktrees` -- already on
    // the command allowlist -- RETURNS these same `(path, bytes)` pairs
    // to the same client over the same transport. The event is that
    // data arriving per worktree instead of in one batch at the end, so
    // it opens nothing the command has not already opened.
    //
    // It is needed because the walk has no useful upper bound: MEASURED,
    // 21.40s for a single 200 GB checkout, and the cost tracks bytes
    // rather than worktree count. Batching at the end is what left a
    // 100-worktree page showing skeletons for ten minutes.
    "worktree-size",
    // The thirteenth, and it carries the richest payload on this list: a
    // whole `Worktree`, so a path, a branch name, and a safety verdict
    // (#830).
    //
    // Weighed on the `worktree-size` test rather than waved through, and
    // it passes the same way: `classify_worktrees` -- already on the
    // command allowlist as a Read -- RETURNS a `Vec<Worktree>` of these
    // very values to this phone over this transport. The event is that
    // same data arriving per worktree instead of in one batch at the
    // end, so it opens nothing the command has not already opened, and
    // withholding it would not hide a branch name, only delay it.
    //
    // It has to be here because classification has no useful upper bound
    // either, and for a reason a per-call timeout cannot catch:
    // `content_landed` spends up to four git calls PER CHANGED FILE, so
    // one branch can cost an unbounded number of individually-bounded
    // calls. `CLASSIFY_TIMEOUT` is the ceiling; this event is how a row
    // hears the verdict before the slowest branch in the repository is
    // done. A phone feels that hardest: it cannot leave a window open,
    // so what it can show is what arrives while it is in the foreground.
    "worktree-safety",
    // The fifteenth, and the first about a Claude Code session (#1477):
    // `{ session_id, size, seq }` when a RUNNING session's transcript
    // changed, so a phone reading that transcript fetches within about a
    // second instead of waiting out its poll's backoff.
    //
    // It carries NO transcript text, and must never start to. #1488's
    // masking covers `/v1/call` answers only; nothing on this list is
    // masked, so an event is only safe to add here if nothing in it came
    // out of a transcript. `claude::activity`'s
    // `the_payload_carries_no_transcript_content` pins the field set.
    //
    // Weighed on the same test as the entries above, and it passes
    // trivially: `claude_sessions`, an allowlisted Read, already RETURNS
    // every session id to this phone, and a byte size says only that the
    // file changed -- which the phone's next page read would say anyway.
    // No path, no name, no counts.
    //
    // Volume: emitted only on change, at most `MAX_PER_TICK` (8) per
    // second however many sessions are writing, and none while nothing
    // is. A nudge lost to a lag cut or a reconnect costs latency only:
    // the follow keeps its own poll. `claude::activity`'s module docs
    // carry the worst case against `CAPACITY`.
    "claude-session-activity",
    // Opaque watch ID, byte size, sequence only; shares the main activity event cap.
    "claude-transcript-activity",
    // Payload-free receipt for already-allowlisted local population summaries.
    "claude-population-updated",
    // Update All's progress (#1946): `(done, total)`, counts only -- no
    // paths, the `worktree-removal-progress` rule. `update_all_repositories`
    // is an allowlisted Write whose worst case is ~22 minutes, so without
    // this a phone sat on "Checking repository scope…" for the whole run.
    // `update_all_state`, an allowlisted Read, already returns these same
    // counts, so the event opens nothing the command has not.
    "update-all-progress",
    // The scheduled Update All started, ended or was reconfigured (#2108):
    // no payload at all. `get_repo_update_schedule`, an allowlisted Read,
    // already returns far more than "something changed".
    "repo-update-schedule",
];

/// The event name the opening snapshot frame is sent under, so the
/// phone handles it exactly as it handles a poll result.
pub const SNAPSHOT_EVENT: &str = "prs-updated";

/// Silence before a keep-alive comment is written.
pub const KEEP_ALIVE: Duration = Duration::from_secs(15);

/// Frames buffered per subscriber before it is considered lost. The
/// burstiest producer is `worktree-removal-progress`, one frame per
/// worktree removed; a phone keeps up with that unless its socket has
/// stopped draining, and then ending the stream is the right answer.
///
/// The steadiest producer is `claude-session-activity` (#1477): only on
/// change, and capped at `claude::activity::MAX_PER_TICK` frames per
/// second however many sessions are writing -- so nudges alone take at
/// least `CAPACITY / MAX_PER_TICK` = 32 s of a socket not draining to
/// fill this, and a nudge lost to the cut costs latency, not data.
pub(crate) const CAPACITY: usize = 256;

/// One event as the webview received it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Emitted {
    /// The Tauri event name; becomes the SSE `event:` field.
    pub name: String,
    /// The serialised payload, as `serde_json::to_string` produced it;
    /// becomes the SSE `data:` field verbatim.
    pub json: String,
}

/// Produces the opening snapshot: the serialised `Vec<PullRequest>`
/// that `get_cached` returns. A closure, like the listener's
/// `ViewerLookup`, so this module needs neither the database nor a
/// Tauri app to be tested. `None` means no snapshot frame is sent (the
/// database could not be read, or the list cannot be shown as current);
/// the phone falls back to `get_cached` over `/v1/call` as it would
/// anyway, and that answers with the reason.
pub type SnapshotSource =
    Arc<dyn Fn() -> Pin<Box<dyn Future<Output = Option<String>> + Send>> + Send + Sync>;

type SourceFrames = Arc<
    std::sync::Mutex<
        std::collections::HashMap<
            (crate::identity::Source, crate::store::CachedList),
            SourceReplay,
        >,
    >,
>;

/// What a reconnecting phone is replayed for one source/list.
///
/// A status event leaves out rows it would only repeat (#1941,
/// `SourcePolls::event_update`), so the newest frame alone may carry no
/// rows. The newest frame that DID is kept beside it while the newer
/// status still describes the same receipt -- same `receipt_revision`,
/// same owner -- and replayed first, so the phone still opens with rows.
#[derive(Default)]
struct SourceReplay {
    /// The newest frame that carried rows, with the receipt it describes.
    rows: Option<(Emitted, Option<u64>, Option<String>)>,
    /// A newer frame that carried no rows, if there is one.
    status: Option<Emitted>,
}

/// The broadcast every subscriber hangs off. One per process, held in
/// `gate::Remote`, attached to the app once at startup; the listener
/// clones the `Arc` each time it starts.
pub struct Hub {
    tx: broadcast::Sender<Emitted>,
    snapshot: SnapshotSource,
    sources: SourceFrames,
}

/// Retain the newest publication for each source/list, including while no
/// phone is connected, plus the newest one with rows when the newest has
/// none (see [`SourceReplay`]). Parsing just the routing fields skips the
/// row payload.
fn remember_source(sources: &SourceFrames, event: &Emitted) {
    if event.name != "source-poll-status" {
        return;
    }
    #[derive(serde::Deserialize)]
    struct Key {
        source: crate::identity::Source,
        list: crate::store::CachedList,
        #[serde(default)]
        receipt_revision: Option<u64>,
        #[serde(default)]
        owner: Option<String>,
        #[serde(default)]
        prs: Option<serde::de::IgnoredAny>,
        #[serde(default)]
        mrs: Option<serde::de::IgnoredAny>,
    }
    let Ok(key) = serde_json::from_str::<Key>(&event.json) else {
        return;
    };
    let mut sources = sources.lock().unwrap_or_else(|e| e.into_inner());
    let replay = sources.entry((key.source, key.list)).or_default();
    if key.prs.is_some() || key.mrs.is_some() {
        replay.rows = Some((event.clone(), key.receipt_revision, key.owner));
        replay.status = None;
    } else {
        // Rows describing another receipt (or none) must not be replayed
        // under this status.
        if replay.rows.as_ref().is_some_and(|(_, revision, owner)| {
            *revision != key.receipt_revision || *owner != key.owner
        }) {
            replay.rows = None;
        }
        replay.status = Some(event.clone());
    }
}

/// The frames a newly connected phone is replayed, oldest first per
/// source/list: the last rows, then any newer status.
fn replay_sources(sources: &SourceFrames) -> Vec<Emitted> {
    sources
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .values()
        .flat_map(|replay| {
            replay
                .rows
                .iter()
                .map(|(frame, _, _)| frame.clone())
                .chain(replay.status.clone())
        })
        .collect()
}

impl Hub {
    pub fn new(snapshot: SnapshotSource) -> Self {
        let (tx, _) = broadcast::channel(CAPACITY);
        Self {
            tx,
            snapshot,
            sources: Arc::default(),
        }
    }

    /// Tap every emit of every name in [`EVENT_NAMES`]. Call once; the
    /// listeners live as long as the app and are never removed.
    pub fn attach(&self, app: &AppHandle) {
        for name in EVENT_NAMES {
            let tx = self.tx.clone();
            let sources = self.sources.clone();
            app.listen_any(*name, move |event| {
                // No receivers is the usual state (no phone connected)
                // and not an error.
                let event = Emitted {
                    name: (*name).to_string(),
                    json: event.payload().to_string(),
                };
                remember_source(&sources, &event);
                let _ = tx.send(event);
            });
        }
    }

    /// Push an event by hand. `json` must already be serialised, as
    /// `serde_json::to_string` would produce it, because it is written
    /// to the wire verbatim. Production goes through [`Hub::attach`];
    /// this is for tests and for code with no `AppHandle` in reach.
    pub fn publish(&self, name: &str, json: String) {
        let event = Emitted {
            name: name.to_string(),
            json,
        };
        remember_source(&self.sources, &event);
        let _ = self.tx.send(event);
    }

    fn subscribe(&self) -> broadcast::Receiver<Emitted> {
        self.tx.subscribe()
    }

    async fn snapshot(&self) -> Option<String> {
        (self.snapshot)().await
    }
}

/// What one subscriber brings: who it is and how to learn it was
/// revoked.
pub struct Subscriber {
    /// The peer's certificate fingerprint, from the `Peer` extension.
    pub fingerprint: String,
    /// `PairingState::subscribe_revocations()`; a message naming
    /// `fingerprint` ends the stream.
    pub revocations: broadcast::Receiver<String>,
    /// Consulted only when the revocation channel lagged, since the
    /// missed message may have been this device's.
    pub paired: Arc<dyn PairedCerts>,
}

/// Open the stream for one paired phone. `None` when the device is not
/// paired -- which the listener's gate has already checked, but the
/// gate ran before `sub.revocations` existed and a revocation in that
/// gap would otherwise go unseen.
pub async fn subscribe(
    hub: &Hub,
    sub: Subscriber,
) -> Option<Sse<impl Stream<Item = Result<sse::Event, Infallible>>>> {
    // Subscribe BEFORE reading the snapshot: an update landing between
    // the two is then queued behind the snapshot rather than lost.
    let events = hub.subscribe();
    if !sub.paired.is_paired(&sub.fingerprint) {
        return None;
    }
    let first = hub.snapshot().await.map(|json| Emitted {
        name: SNAPSHOT_EVENT.to_string(),
        json,
    });
    // The legacy SQLite frame keeps older clients compatible. Modern clients
    // need versioned receipts/status too: they deliberately ignore unversioned
    // rows after seeing source status. Replay both lists without waiting for a
    // new poll; queued older events are rejected by their revisions.
    let sources = replay_sources(&hub.sources);
    let frames = stream::iter(first.into_iter().chain(sources))
        .chain(live(events, sub))
        .map(|e| Ok(sse::Event::default().event(e.name).data(e.json)));
    Some(Sse::new(frames).keep_alive(KeepAlive::new().interval(KEEP_ALIVE)))
}

/// Events after the snapshot, until one of the exits in the module docs.
fn live(
    events: broadcast::Receiver<Emitted>,
    sub: Subscriber,
) -> impl Stream<Item = Emitted> + Send {
    stream::unfold((events, sub), |(mut events, mut sub)| async move {
        loop {
            tokio::select! {
                event = events.recv() => match event {
                    Ok(e) => return Some((e, (events, sub))),
                    Err(RecvError::Lagged(n)) => {
                        log::info!(
                            "remote: an event subscriber fell {n} frames behind; \
                             ending its stream so it reconnects and gets a snapshot"
                        );
                        return None;
                    }
                    Err(RecvError::Closed) => return None,
                },
                revoked = sub.revocations.recv() => match revoked {
                    Ok(fp) if fp == sub.fingerprint => {
                        log::info!("remote: ending the event stream of a revoked device");
                        return None;
                    }
                    Ok(_) => {}
                    Err(RecvError::Lagged(_)) => {
                        if !sub.paired.is_paired(&sub.fingerprint) {
                            return None;
                        }
                    }
                    // The pairing state is gone, so nothing could tell
                    // us about a revocation: better no stream than one
                    // that can never be cut.
                    Err(RecvError::Closed) => return None,
                },
            }
        }
    })
}

/// `pub(crate)`: the loopback test in `remote/loopback_tests.rs` reads
/// the event stream through the same client as the tests here.
#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::remote::identity::Identity;
    use crate::remote::listener::tests::{client_config, serve_with, MemoryCerts};
    use serde_json::json;
    use std::net::SocketAddr;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpStream;
    use tokio_rustls::client::TlsStream;

    fn fixed_snapshot(json: Option<String>) -> SnapshotSource {
        Arc::new(move || {
            let json = json.clone();
            Box::pin(async move { json })
        })
    }

    fn subscriber(fp: &str, certs: &Arc<MemoryCerts>) -> (Subscriber, broadcast::Sender<String>) {
        let (tx, rx) = broadcast::channel(16);
        let sub = Subscriber {
            fingerprint: fp.to_string(),
            revocations: rx,
            paired: certs.clone(),
        };
        (sub, tx)
    }

    /// What Tauri's `emit` hands the webview for a payload: one compact
    /// `serde_json::to_string`. The hub must deliver exactly this.
    fn webview_json(payload: &serde_json::Value) -> String {
        serde_json::to_string(payload).unwrap()
    }

    // ---- the stream, without a socket ------------------------------

    #[tokio::test]
    async fn a_published_event_reaches_a_subscriber_unchanged() {
        let hub = Hub::new(fixed_snapshot(None));
        let certs = Arc::new(MemoryCerts::default());
        certs.pair("ab");
        let (sub, _keep) = subscriber("ab", &certs);
        let mut s = Box::pin(live(hub.subscribe(), sub));

        let payload = json!({"repoPath": "/tmp/octocat/hello-world", "applied": 2, "failed": 0});
        hub.publish("update-run-done", webview_json(&payload));
        assert_eq!(
            s.next().await,
            Some(Emitted {
                name: "update-run-done".into(),
                json: webview_json(&payload),
            })
        );
    }

    #[tokio::test]
    async fn revoking_this_device_ends_the_stream_and_revoking_another_does_not() {
        let hub = Hub::new(fixed_snapshot(None));
        let certs = Arc::new(MemoryCerts::default());
        certs.pair("ab");
        let (sub, revocations) = subscriber("ab", &certs);
        let mut s = Box::pin(live(hub.subscribe(), sub));

        revocations.send("cd".into()).unwrap();
        hub.publish("poll-state", "\"idle\"".into());
        assert_eq!(s.next().await.map(|e| e.name), Some("poll-state".into()));

        revocations.send("ab".into()).unwrap();
        assert_eq!(s.next().await, None);
    }

    /// A subscriber that fell behind is cut rather than fed a gap: its
    /// reconnect replays the snapshot, which a gap could never do.
    #[tokio::test]
    async fn a_lagging_subscriber_is_ended() {
        let hub = Hub::new(fixed_snapshot(None));
        let certs = Arc::new(MemoryCerts::default());
        certs.pair("ab");
        let (sub, _keep) = subscriber("ab", &certs);
        let mut s = Box::pin(live(hub.subscribe(), sub));

        for i in 0..=CAPACITY {
            hub.publish("worktree-removal-progress", format!("[{i},{CAPACITY}]"));
        }
        assert_eq!(s.next().await, None);
    }

    /// The gate ran before the revocation watch existed; `subscribe`
    /// re-checks so a device revoked in between gets nothing.
    #[tokio::test]
    async fn subscribe_refuses_a_device_that_is_no_longer_paired() {
        let hub = Hub::new(fixed_snapshot(Some("[]".into())));
        let certs = Arc::new(MemoryCerts::default());
        let (sub, _keep) = subscriber("ab", &certs);
        assert!(subscribe(&hub, sub).await.is_none());
    }

    // ---- over the wire ---------------------------------------------

    /// A phone's view of the stream: one mTLS connection, the HTTP/1.1
    /// response head, then SSE frames out of hyper's chunked body.
    pub(crate) struct SseClient {
        tls: TlsStream<TcpStream>,
        raw: Vec<u8>,
        pub(crate) status: u16,
        pub(crate) content_type: String,
        body_start: usize,
        delivered: usize,
    }

    impl SseClient {
        pub(crate) async fn connect(addr: SocketAddr, phone: &Identity, server_fp: &str) -> Self {
            let connector = tokio_rustls::TlsConnector::from(client_config(Some(phone), server_fp));
            let tcp = TcpStream::connect(addr).await.unwrap();
            let name = rustls::pki_types::ServerName::try_from("localhost").unwrap();
            let mut tls = connector.connect(name, tcp).await.unwrap();
            tls.write_all(
                format!(
                    "GET {PATH} HTTP/1.1\r\nHost: localhost\r\nAccept: text/event-stream\r\n\r\n"
                )
                .as_bytes(),
            )
            .await
            .unwrap();

            let mut raw = Vec::new();
            let head_end = loop {
                if let Some(i) = find(&raw, b"\r\n\r\n") {
                    break i;
                }
                let mut buf = [0u8; 4096];
                let n = read_with_timeout(&mut tls, &mut buf).await;
                assert!(n > 0, "connection closed before the response head");
                raw.extend_from_slice(&buf[..n]);
            };
            let head = String::from_utf8_lossy(&raw[..head_end]).to_string();
            let status = head.split_whitespace().nth(1).unwrap().parse().unwrap();
            let header = |name: &str| {
                head.lines()
                    .find_map(|l| {
                        l.split_once(':')
                            .filter(|(k, _)| k.eq_ignore_ascii_case(name))
                    })
                    .map(|(_, v)| v.trim().to_string())
                    .unwrap_or_default()
            };
            assert_eq!(
                header("transfer-encoding"),
                "chunked",
                "the test decodes hyper's chunked framing; the head was:\n{head}"
            );
            Self {
                tls,
                raw,
                status,
                content_type: header("content-type"),
                body_start: head_end + 4,
                delivered: 0,
            }
        }

        /// The SSE body decoded so far, plus whether the final chunk
        /// has arrived.
        pub(crate) fn body(&self) -> (Vec<u8>, bool) {
            dechunk(&self.raw[self.body_start..])
        }

        /// The next `(event, data)` frame, or `None` once the server has
        /// finished the body. Panics on silence, so a hang is a failure
        /// rather than a wait.
        pub(crate) async fn next_frame(&mut self) -> Option<(String, String)> {
            loop {
                let (body, done) = self.body();
                let frames = parse_frames(&body);
                if let Some(f) = frames.get(self.delivered) {
                    self.delivered += 1;
                    return Some(f.clone());
                }
                if done {
                    return None;
                }
                let mut buf = [0u8; 4096];
                let n = read_with_timeout(&mut self.tls, &mut buf).await;
                if n == 0 {
                    return None;
                }
                self.raw.extend_from_slice(&buf[..n]);
            }
        }
    }

    async fn read_with_timeout(tls: &mut TlsStream<TcpStream>, buf: &mut [u8]) -> usize {
        match tokio::time::timeout(Duration::from_secs(5), tls.read(buf)).await {
            Ok(Ok(n)) => n,
            // The server's close_notify or a reset after it dropped the
            // connection both read as "no more bytes".
            Ok(Err(_)) => 0,
            Err(_) => panic!("no bytes from the event stream within 5s"),
        }
    }

    fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
        hay.windows(needle.len()).position(|w| w == needle)
    }

    /// Decode the complete chunks of an HTTP/1.1 chunked body; the
    /// second value is whether the terminating zero-length chunk arrived.
    fn dechunk(mut b: &[u8]) -> (Vec<u8>, bool) {
        let mut out = Vec::new();
        loop {
            let Some(nl) = find(b, b"\r\n") else {
                return (out, false);
            };
            let size = usize::from_str_radix(std::str::from_utf8(&b[..nl]).unwrap().trim(), 16)
                .expect("a chunk-size line");
            if size == 0 {
                return (out, true);
            }
            let start = nl + 2;
            let end = start + size;
            if b.len() < end + 2 {
                return (out, false);
            }
            out.extend_from_slice(&b[start..end]);
            b = &b[end + 2..];
        }
    }

    /// Complete frames only: `event:`/`data:` pairs separated by a
    /// blank line. Comment lines (keep-alives) are skipped.
    fn parse_frames(body: &[u8]) -> Vec<(String, String)> {
        let text = std::str::from_utf8(body).unwrap();
        let Some((complete, _partial)) = text.rsplit_once("\n\n") else {
            return Vec::new();
        };
        complete
            .split("\n\n")
            .filter_map(|frame| {
                let mut name = None;
                let mut data = Vec::new();
                for line in frame.lines() {
                    if let Some(v) = line.strip_prefix("event: ") {
                        name = Some(v.to_string());
                    } else if let Some(v) = line.strip_prefix("data: ") {
                        data.push(v);
                    }
                }
                name.map(|n| (n, data.join("\n")))
            })
            .collect()
    }

    /// The checklist test: the JSON the webview received arrives on the
    /// phone byte for byte, under the same event name, after the
    /// snapshot frame that lets it paint before the next poll.
    #[tokio::test]
    async fn a_phone_gets_the_snapshot_then_each_emit_with_the_webviews_json() {
        let snapshot = json!([{
            "id": "PR_kwDOA", "number": 1347, "title": "Amazing new feature",
            "url": "https://github.com/octocat/hello-world/pull/1347",
            "repo": "octocat/hello-world", "author": "octocat", "isDraft": false
        }]);
        let hub = Arc::new(Hub::new(fixed_snapshot(Some(webview_json(&snapshot)))));
        let certs = Arc::new(MemoryCerts::default());
        let server = serve_with(certs, hub.clone()).await;
        let phone = Identity::generate().unwrap();
        server.certs.pair(&phone.fingerprint());

        let mut client = SseClient::connect(server.handle.local_addr(), &phone, &server.fp).await;
        assert_eq!(client.status, 200);
        assert!(
            client.content_type.starts_with("text/event-stream"),
            "content-type was {}",
            client.content_type
        );

        // Snapshot first, before any poll.
        assert_eq!(
            client.next_frame().await,
            Some(("prs-updated".into(), webview_json(&snapshot)))
        );

        // Then what the poll loop emits, exactly as the webview sees it.
        let update = json!([{
            "id": "PR_kwDOB", "number": 1348, "title": "Fix the thing\nwith a newline",
            "url": "https://github.com/octocat/spoon-knife/pull/1348",
            "repo": "octocat/spoon-knife", "author": "octocat", "isDraft": true
        }]);
        hub.publish("prs-updated", webview_json(&update));
        assert_eq!(
            client.next_frame().await,
            Some(("prs-updated".into(), webview_json(&update)))
        );
        hub.publish("poll-state", webview_json(&json!("fetching")));
        assert_eq!(
            client.next_frame().await,
            Some(("poll-state".into(), "\"fetching\"".into()))
        );

        // And the framing on the wire is the plain SSE form, one data
        // line per frame.
        let (body, _) = client.body();
        let expected = format!(
            "event: prs-updated\ndata: {}\n\nevent: prs-updated\ndata: {}\n\nevent: poll-state\ndata: \"fetching\"\n\n",
            webview_json(&snapshot),
            webview_json(&update)
        );
        assert_eq!(String::from_utf8(body).unwrap(), expected);
        server.handle.stop().await;
    }

    #[tokio::test]
    async fn reconnect_replays_a_missed_source_publication_without_another_poll() {
        let hub = Arc::new(Hub::new(fixed_snapshot(Some("[]".into()))));
        let certs = Arc::new(MemoryCerts::default());
        let server = serve_with(certs, hub.clone()).await;
        let phone = Identity::generate().unwrap();
        server.certs.pair(&phone.fingerprint());
        let frame = |revision| {
            webview_json(&json!({
                "source": { "provider": "github", "host": "github.com" },
                "list": "reviewing", "session": "desktop", "revision": revision,
                "receipt_revision": revision, "phase": "ready", "error": null,
                "prs": [{ "number": revision }]
            }))
        };
        hub.publish("source-poll-status", frame(1));
        let mut client = SseClient::connect(server.handle.local_addr(), &phone, &server.fp).await;
        assert_eq!(
            client.next_frame().await,
            Some(("prs-updated".into(), "[]".into()))
        );
        assert_eq!(
            client.next_frame().await,
            Some(("source-poll-status".into(), frame(1)))
        );
        drop(client);
        // This publication happens while the phone has no event connection.
        hub.publish("source-poll-status", frame(2));
        let mut resumed = SseClient::connect(server.handle.local_addr(), &phone, &server.fp).await;
        assert_eq!(
            resumed.next_frame().await,
            Some(("prs-updated".into(), "[]".into()))
        );
        assert_eq!(
            resumed.next_frame().await,
            Some(("source-poll-status".into(), frame(2)))
        );
        server.handle.stop().await;
    }

    /// A status event without rows does not cost a reconnecting phone its
    /// rows (#1941). Before, every event carried them, so replaying the
    /// newest frame alone was enough; now the newest may be a `fetching`
    /// status that left unchanged rows out.
    #[test]
    fn replay_keeps_the_last_rows_beside_a_newer_status_for_the_same_receipt() {
        let sources = SourceFrames::default();
        let frame = |revision: u64, receipt: Option<u64>, owner: &str, rows: bool| Emitted {
            name: "source-poll-status".into(),
            json: webview_json(&json!({
                "source": { "provider": "github", "host": "github.com" },
                "list": "authored", "session": "desktop", "revision": revision,
                "receipt_revision": receipt, "owner": owner,
                "phase": if rows { "ready" } else { "fetching" }, "error": null,
                "prs": if rows { json!([{ "number": 1 }]) } else { serde_json::Value::Null },
                "mrs": null
            })),
        };
        let with_rows = frame(2, Some(2), "fixture", true);
        remember_source(&sources, &with_rows);
        assert_eq!(replay_sources(&sources), vec![with_rows.clone()]);

        // A status for the same receipt: the rows are replayed first.
        let fetching = frame(3, Some(2), "fixture", false);
        remember_source(&sources, &fetching);
        assert_eq!(
            replay_sources(&sources),
            vec![with_rows.clone(), fetching.clone()]
        );

        // A status for a different receipt or owner retires the old rows.
        let other_owner = frame(4, Some(2), "someone-else", false);
        remember_source(&sources, &other_owner);
        assert_eq!(replay_sources(&sources), vec![other_owner]);
        remember_source(&sources, &with_rows);
        let newer_receipt = frame(5, Some(5), "fixture", false);
        remember_source(&sources, &newer_receipt);
        assert_eq!(replay_sources(&sources), vec![newer_receipt]);

        // New rows replace everything before them.
        let newest = frame(6, Some(6), "fixture", true);
        remember_source(&sources, &newest);
        assert_eq!(replay_sources(&sources), vec![newest]);
    }

    #[tokio::test]
    async fn a_revoked_phones_stream_ends() {
        let hub = Arc::new(Hub::new(fixed_snapshot(Some("[]".into()))));
        let certs = Arc::new(MemoryCerts::default());
        let server = serve_with(certs, hub.clone()).await;
        let phone = Identity::generate().unwrap();
        server.certs.pair(&phone.fingerprint());
        let other = Identity::generate().unwrap();
        server.certs.pair(&other.fingerprint());

        let mut client = SseClient::connect(server.handle.local_addr(), &phone, &server.fp).await;
        assert_eq!(
            client.next_frame().await,
            Some(("prs-updated".into(), "[]".into()))
        );

        // Someone else's revocation is not ours.
        server.certs.revoke(&other.fingerprint());
        server.revocations.send(other.fingerprint()).unwrap();
        hub.publish("poll-state", "\"idle\"".into());
        assert_eq!(
            client.next_frame().await,
            Some(("poll-state".into(), "\"idle\"".into()))
        );

        // Ours is.
        server.certs.revoke(&phone.fingerprint());
        server.revocations.send(phone.fingerprint()).unwrap();
        assert_eq!(client.next_frame().await, None, "the stream must end");
        assert!(
            client.body().1,
            "the body must be finished, not cut mid-chunk"
        );
        server.handle.stop().await;
    }

    #[tokio::test]
    async fn no_snapshot_means_no_opening_frame() {
        let hub = Arc::new(Hub::new(fixed_snapshot(None)));
        let certs = Arc::new(MemoryCerts::default());
        let server = serve_with(certs, hub.clone()).await;
        let phone = Identity::generate().unwrap();
        server.certs.pair(&phone.fingerprint());

        let mut client = SseClient::connect(server.handle.local_addr(), &phone, &server.fp).await;
        hub.publish("poll-error", "\"rate limited\"".into());
        assert_eq!(
            client.next_frame().await,
            Some(("poll-error".into(), "\"rate limited\"".into()))
        );
        server.handle.stop().await;
    }

    /// The nudges' worst case fits the buffer with room to spare: a
    /// subscriber is not cut by nudges alone until its socket has
    /// stopped draining for `CAPACITY / MAX_PER_TICK` ticks (#1477).
    #[test]
    fn nudges_alone_take_thirty_seconds_of_a_stalled_socket_to_fill_the_buffer() {
        let ticks = CAPACITY / crate::claude::activity::MAX_PER_TICK;
        let secs = ticks as u64 * crate::claude::activity::TICK.as_secs();
        assert!(secs >= 30, "only {secs}s of nudges fill CAPACITY");
    }

    #[test]
    fn keep_alive_is_fifteen_seconds() {
        assert_eq!(KEEP_ALIVE, Duration::from_secs(15));
    }
}
