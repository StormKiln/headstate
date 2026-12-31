//! The GitHub client: wraps octocrab's GraphQL transport with the two
//! queries the product needs, and maps their responses into typed Rust.
//!
//! Reads by default; writes only on explicit user action. The mutation
//! transport is `graphql_mutation` below, used solely by `mutate.rs`.

use super::map::{map_detail, map_list, map_rate_limit, map_search, map_viewer};
use super::model::{PrDetail, PullRequest};
use super::query::{COUNT_QUERY, PRS_QUERY, PR_DETAIL_QUERY};
use futures_util::{stream, StreamExt};
use octocrab::Octocrab;
use serde_json::json;
use std::sync::{
    atomic::{AtomicBool, AtomicU64, Ordering},
    Arc,
};
use tokio::{sync::Mutex, time::Instant};

#[derive(Debug, thiserror::Error)]
pub enum ClientError {
    #[error("GitHub did not confirm the change. It may have succeeded; refresh and check its state before trying again.")]
    UnconfirmedWrite,
    #[error("{0}")]
    Shared(Arc<ClientError>),
    #[error("GitHub request failed: {}", said_by_github(.0))]
    Api(#[from] octocrab::Error),
    /// GitHub answered with something that is not JSON.
    ///
    /// A reported log showed every poll failing with "Serde Error:
    /// expected value at line 1 column 1" -- octocrab's message for a
    /// body it could not parse -- while the line above it, from
    /// octocrab's own logging, read "failed with status 502 Bad
    /// Gateway". The status was the actionable fact and the user only
    /// ever saw the parse failure, which sent three fixes after the
    /// wrong thing.
    #[error("GitHub could not answer (it returned a {0} rather than data). This usually clears on its own.")]
    NotJson(String),
    /// A concurrent chunk task panicked or was cancelled. Surfaced rather
    /// than ignored: silently dropping a chunk would render a short series
    /// that looks like real data.
    #[error("history fetch task failed: {0}")]
    Join(String),
    /// The request exceeded its wall-clock ceiling. Distinct from a
    /// transport error so the banner can say "timed out" rather than
    /// something generic the user cannot act on.
    #[error("GitHub request timed out after {0}s")]
    Timeout(u64),
    /// The response carried GraphQL errors and no usable data.
    #[error("GitHub GraphQL error: {0}")]
    Graphql(String),
    /// The hourly budget is exhausted. Distinct so the banner can say to
    /// wait rather than implying a network fault the user might chase.
    #[error("GitHub rate limit reached — polling will resume automatically ({0})")]
    RateLimited(String),
    #[error("headstate:not-asked {0}")]
    NotDispatched(String),
    /// Something on THIS machine failed before or around the request: the
    /// local database, or the blocking task that reads it. Distinct from
    /// `Graphql` so a local fault is never reported as GitHub's answer
    /// (#1928). The text names the local step and keeps the underlying error.
    #[error("{0}")]
    Local(String),
    /// GitHub refused the token: HTTP 401, or a GraphQL body saying so.
    ///
    /// # Why this is a variant rather than a message the UI recognises
    ///
    /// The token is read once at startup and held for the process
    /// lifetime, so a revoked or expired one 401s forever with the list
    /// silently going stale. The remedy is a relaunch, and the banner
    /// has offered to say so since #1124 -- but it decided WHEN to say
    /// it by running `/401|unauthorized|bad credentials/i` over the
    /// prose, because the distinction existed nowhere else (#1230).
    ///
    /// That guess was not merely fragile, it was wrong. `ClientError::
    /// Api`'s `Display` renders octocrab's `Error::GitHub` as the bare
    /// word "GitHub", so a genuine HTTP 401 reached the screen as
    /// "GitHub request failed: GitHub" and matched none of the three
    /// alternatives. The remedy appeared only when GitHub happened to
    /// word a GraphQL body "Bad credentials" -- the case the pattern
    /// was least written for.
    ///
    /// Deciding it here, on `source.status_code`, is what makes the
    /// remedy appear for the condition it names.
    ///
    /// # Not transient, and not a rate limit
    ///
    /// `is_transient` returns false: the next tick sends the same dead
    /// token and fails identically, so waiting cannot help and the user
    /// needs to know now. That is the same reasoning `RateLimited`
    /// already records, and the opposite of a transport blip.
    ///
    /// # The marker
    ///
    /// `Display` leads with [`crate::commands::AUTH_EXPIRED`] because
    /// this has to survive `poll-error`, which is a Tauri event
    /// carrying a bare `String`. The frontend strips it before display,
    /// so the sentence a user reads is GitHub's own message exactly as
    /// before. See that constant for why a marker rather than a struct.
    #[error("{marker} GitHub rejected the token: {said}", marker = crate::commands::AUTH_EXPIRED)]
    TokenRejected { said: String },
}

impl ClientError {
    // Preserve typed refusals/timeouts for callers; only octocrab's non-Clone
    // transport error needs an Arc wrapper when an in-flight result is shared.
    pub(super) fn shared(error: Arc<Self>) -> Self {
        match error.as_ref() {
            Self::Shared(inner) => Self::shared(inner.clone()),
            Self::Api(_) => Self::Shared(error),
            Self::NotJson(message) => Self::NotJson(message.clone()),
            Self::Join(message) => Self::Join(message.clone()),
            Self::Timeout(seconds) => Self::Timeout(*seconds),
            Self::Graphql(message) => Self::Graphql(message.clone()),
            Self::RateLimited(message) => Self::RateLimited(message.clone()),
            Self::NotDispatched(message) => Self::NotDispatched(message.clone()),
            Self::Local(message) => Self::Local(message.clone()),
            Self::TokenRejected { said } => Self::TokenRejected { said: said.clone() },
            Self::UnconfirmedWrite => Self::UnconfirmedWrite,
        }
    }

    /// Whether waiting is likely to fix this on its own.
    ///
    /// Transport failures are the common case and almost always recover:
    /// measured on a real log, 5 of 164 polls failed with SendRequest and
    /// EVERY one succeeded on the next tick. A Wi-Fi hiccup, a DNS blip,
    /// a laptop waking up.
    ///
    /// Auth and rate limits are the opposite: the next tick will fail the
    /// same way, so the user needs to know now. Rate limiting is listed
    /// as NOT transient for that reason -- it resolves eventually, but
    /// not within a poll or two, and its message tells the user to wait
    /// rather than chase a network fault.
    pub fn is_transient(&self) -> bool {
        match self {
            Self::Shared(error) => error.is_transient(),
            Self::UnconfirmedWrite | Self::NotDispatched(_) => false,
            // The request never reached GitHub, or the response never
            // came back. Retrying is exactly the right response.
            ClientError::Timeout(_) => true,
            ClientError::Api(e) => is_transport_error(e),
            // A panicked chunk task is a bug, not weather.
            ClientError::Join(_) => false,
            // GraphQL errors mean the server answered and objected: a
            // malformed query, a missing field, a permissions problem.
            // The next identical request objects identically.
            ClientError::Graphql(_) => false,
            ClientError::RateLimited(_) => false,
            // A dead token is the least transient thing there is: the
            // next tick sends the same one. Retrying it quietly is how
            // the list goes stale for an hour with a green status bar.
            ClientError::TokenRejected { .. } => false,
            // Same reasoning as a parse failure from octocrab: the
            // server gave up rather than objected, so the next tick may
            // well succeed.
            ClientError::NotJson(_) => true,
            // A busy or locked database clears when the other writer
            // finishes; the next tick opens it again. A persistent fault
            // still surfaces on the second consecutive failure.
            ClientError::Local(_) => true,
        }
    }
}

/// What went wrong, in GitHub's own words when it used any.
///
/// octocrab's `Error::GitHub` has no display text and prints as its variant
/// name, so every refusal but a 401 reached the user as "GitHub request
/// failed: GitHub" (#2125): the reason a rerun or a new pull request was
/// refused was read, and then dropped. `GitHubError`'s own `Display` is not
/// used because it appends documentation links.
///
/// A 422 often says only "Validation Failed" at the top and puts the reason
/// in `errors`, so each entry that carries a message is kept too.
fn said_by_github(error: &octocrab::Error) -> String {
    let octocrab::Error::GitHub { source, .. } = error else {
        return error.to_string();
    };
    let mut said = source.message.trim().to_string();
    for entry in source.errors.iter().flatten() {
        let detail = entry["message"].as_str().or_else(|| entry.as_str());
        if let Some(detail) = detail.map(str::trim).filter(|d| !d.is_empty()) {
            if !said.contains(detail) {
                if !said.is_empty() {
                    said.push_str(": ");
                }
                said.push_str(detail);
            }
        }
    }
    if said.is_empty() {
        format!("HTTP {}", source.status_code.as_u16())
    } else {
        said
    }
}

/// Whether an octocrab error is a transport failure rather than a reply.
///
/// Octocrab wraps hyper/reqwest failures in `Service`, which is what a
/// dropped connection surfaces as -- the "client error (SendRequest)"
/// the banner was showing. An HTTP status means GitHub answered, which is
/// a different situation even when the status is a server error.
// Invalidate read receipts on entry and on every exit, including cancellation.
struct MutationEpoch<'a>(&'a AtomicU64);
impl<'a> MutationEpoch<'a> {
    fn new(generation: &'a AtomicU64) -> Self {
        generation.fetch_add(1, Ordering::AcqRel);
        Self(generation)
    }
}
impl Drop for MutationEpoch<'_> {
    fn drop(&mut self) {
        self.0.fetch_add(1, Ordering::AcqRel);
    }
}

/// How every write path classifies an octocrab error (#2013).
///
/// - No response: the write may have landed, so `UnconfirmedWrite`.
/// - A 401: GitHub refused the token and did NOT apply the write, so
///   `TokenRejected` -- by the same rule reads use
///   (`read_transport::token_rejected`), so the sign-in remedy appears
///   for a refused approve or merge exactly as for a refused poll.
/// - Anything else GitHub answered: `Api`, as before. A 403 rate or
///   secondary limit is here and never `TokenRejected`.
fn write_error(error: octocrab::Error) -> ClientError {
    if is_transport_error(&error) {
        ClientError::UnconfirmedWrite
    } else if let Some(rejected) = super::read_transport::token_rejected(&error) {
        rejected
    } else {
        ClientError::Api(error)
    }
}

/// GitHub's "Bad credentials" in a GraphQL `errors` array: the shape a
/// refused token takes when it arrives as a 200 rather than a 401. Read
/// off GitHub's body, not our own `Display`, and shared by the read and
/// write paths so they agree (#1230, #2013).
fn graphql_bad_credentials(message: &str) -> bool {
    message.to_lowercase().contains("bad credentials")
}

fn is_transport_error(e: &octocrab::Error) -> bool {
    match e {
        octocrab::Error::Service { .. } | octocrab::Error::Hyper { .. } => true,
        // A body that will not parse is the same network fault as a
        // dropped connection, not GitHub objecting to anything.
        //
        // Reported from a fresh install: two banners within 30 seconds,
        // "client error (SendRequest)" and "expected value at line 1
        // column 1". The first was already suppressed as weather; the
        // second fell through to `_ => false`, was treated as
        // actionable, and surfaced immediately -- so the same fault
        // alarmed the user because half of it happened to arrive as a
        // parse failure. serde's "expected value at line 1 column 1" is
        // its message for an EMPTY or non-JSON body: a truncated
        // response, a captive portal, a proxy answering with HTML.
        //
        // The trade, stated so it is a decision and not an oversight: a
        // PERSISTENT parse failure -- GitHub changing a field type --
        // now takes two ticks to report rather than one. That is the
        // same trade `Service` already accepts, and the alternative is
        // alarming every user whose network hiccups once.
        octocrab::Error::Serde { .. } | octocrab::Error::Json { .. } => true,
        // 5xx is the server having a bad time, which the next tick may
        // well survive. 4xx is us being wrong, and repeating will not
        // help.
        octocrab::Error::GitHub { source, .. } => source.status_code.is_server_error(),
        _ => false,
    }
}

/// Pull requests per search alias.
///
/// 100 is GitHub's page maximum, and what the app has always asked for.
/// MEASURED live: 100 costs 6 rate-limit points, 50 costs 3, 25 costs 2 --
/// so halving the page halves the spend as well as the server-side work.
const PAGE_SIZE: u32 = 25;

/// A ceiling on how many pages one search will fetch.
///
/// 10 pages is 250 pull requests, far past any real review queue. It
/// exists so a pathological `issueCount` cannot fan out into hundreds of
/// concurrent requests.
const MAX_PAGES: u32 = 10;

/// The cursor for a given offset.
///
/// GitHub's search cursors are base64 of `cursor:<offset>` -- VERIFIED
/// against the live API, where a constructed `cursor:25` returns exactly
/// the items that a `first: 27` query holds at positions 26 and 27.
///
/// This is undocumented, which is why a page that fails is treated as a
/// short list rather than an error: if the encoding ever changes, the
/// symptom is a shortfall the UI already reports, not a broken view.
fn offset_cursor(offset: u32) -> String {
    use base64::Engine;
    base64::engine::general_purpose::STANDARD.encode(format!("cursor:{offset}"))
}

/// Drop pull requests that appear more than once in a merged result.
///
/// Offset cursors index a LIVE list. A pull request entering the result
/// set between page 1 and page 2 shifts every later item UP one, so the
/// item at the boundary is returned by two pages -- and the merge step
/// would keep both, rendering one pull request in two rows (#744).
///
/// The mirror image, an item leaving mid-fetch, loses one instead. That
/// one cannot be recovered here; it is accounted for as expected drift
/// where the shortfall is judged.
///
/// A node without an id is KEPT. It cannot be compared, and dropping it
/// would trade a visible duplicate for an invisible loss.
fn dedupe_nodes(merged: &mut serde_json::Value) {
    let Some(nodes) = merged["authored"]["nodes"].as_array_mut() else {
        return;
    };
    let mut seen = std::collections::HashSet::new();
    nodes.retain(|n| match n["id"].as_str() {
        Some(id) => seen.insert(id.to_string()),
        None => true,
    });
}

/// How short a paged result may legitimately be without anything having
/// gone wrong.
///
/// One item per page boundary crossed, because an item leaving the
/// result set mid-fetch costs exactly the item at that boundary; plus a
/// whole page for each page that failed outright.
///
/// Below this, a shortfall is the ordinary consequence of paging a list
/// that is changing -- the user approving pull requests, which is the
/// very activity the view exists for. Above it, something else is wrong
/// and worth saying. 59 of 79 multi-page fetches in a real session log
/// sat at exactly one, and warning about each of them blamed GitHub for
/// the user doing their job.
fn expected_drift(boundaries: u64, failed_pages: u64) -> u64 {
    boundaries + failed_pages * u64::from(PAGE_SIZE)
}

/// The two searches the app runs, named once so the poll path and the
/// review path cannot drift apart.
const AUTHORED_OPEN: &str = "is:pr is:open author:@me";
const REVIEW_REQUESTED: &str = "is:pr is:open review-requested:@me";

/// `Clone` is cheap: `Octocrab` is an `Arc` internally, so a clone
/// shares the same connection pool rather than opening another. That is
/// what lets the paged search spawn its requests concurrently.
#[derive(Clone)]
pub struct GitHubClient {
    octocrab: Octocrab,
    credential: Option<Arc<CredentialBinding>>,
    searches: Arc<Searches>,
    pub(super) scans: Arc<super::scan::Reads>,
    viewer: Arc<tokio::sync::OnceCell<String>>,
    viewer_demand: Arc<std::sync::Mutex<ViewerDemand>>,
    pub(super) advisory: Arc<super::advisory::Advisory>,
    read_transport: Arc<super::read_transport::ReadTransport>,
    read_context: Option<super::admission::ReadContext>,
    read_class: super::admission::ReadClass,
}

// The OnceCell still owns exactly one initializer. Waiters change only its
// queued admission class; dispatch and each caller retain their original bounds.
struct ViewerDemand {
    foreground: usize,
    priority: tokio::sync::watch::Sender<bool>,
}
impl Default for ViewerDemand {
    fn default() -> Self {
        Self {
            foreground: 0,
            priority: tokio::sync::watch::channel(false).0,
        }
    }
}
impl ViewerDemand {
    fn publish_class(&self) {
        let foreground = self.foreground > 0;
        self.priority.send_if_modified(|priority| {
            if *priority == foreground {
                return false;
            }
            *priority = foreground;
            true
        });
    }
}
struct ViewerWaiter(Arc<std::sync::Mutex<ViewerDemand>>);
impl Drop for ViewerWaiter {
    fn drop(&mut self) {
        let mut demand = self.0.lock().unwrap_or_else(|e| e.into_inner());
        demand.foreground -= 1;
        demand.publish_class();
    }
}

struct CredentialBinding {
    digest: String,
    path: std::path::PathBuf,
    // No queued database jobs: clones share one running best-effort save.
    persistence: Arc<tokio::sync::Semaphore>,
    confirmed: std::sync::Mutex<Option<String>>,
}

struct AbortQueuedBinding {
    abort: tokio::task::AbortHandle,
    cancelled: Arc<std::sync::atomic::AtomicBool>,
}
impl Drop for AbortQueuedBinding {
    fn drop(&mut self) {
        self.cancelled
            .store(true, std::sync::atomic::Ordering::Release);
        self.abort.abort();
    }
}

// Client-local: separate accounts never share a result. Only callers which
// overlapped an operation share its answer; a later refresh always asks again.
type SearchAnswer = Result<serde_json::Value, Arc<ClientError>>;
type SearchReceipt = Option<(Instant, u64, SearchAnswer)>;
type DetailReceipt = Option<(Instant, u64, Result<PrDetail, Arc<ClientError>>)>;
type ReadSlots<K, V> = std::sync::Mutex<std::collections::HashMap<K, std::sync::Weak<Mutex<V>>>>;
#[derive(Default)]
struct Searches {
    lists: ReadSlots<(bool, u64), SearchReceipt>,
    generation: AtomicU64,
    reviewing_first: AtomicBool,
    detail_reads: AtomicU64,
    queue_reads: AtomicU64,
    details: ReadSlots<(String, u64, u64), DetailReceipt>,
}

pub(super) struct ActiveRead<'a>(&'a AtomicU64);
impl<'a> ActiveRead<'a> {
    fn new(count: &'a AtomicU64) -> Self {
        count.fetch_add(1, Ordering::Relaxed);
        Self(count)
    }
}
impl Drop for ActiveRead<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}
const SEARCH_BUDGET: std::time::Duration = std::time::Duration::from_secs(30);
const SEARCH_CONCURRENCY: usize = 3;

/// How many fields GitHub refused on the last request, or 0.
///
/// A module-level counter rather than a return value: the partial-data
/// path is buried in a shared helper that every query goes through, and
/// threading an extra channel out of all of them would touch every
/// signature to carry one advisory number.
///
/// Read and cleared by the poll loop after each fetch, so a later
/// complete response stops reporting a shortfall that no longer exists.
pub static REFUSED_FIELDS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// How many fields GitHub refused, read off the response it came with.
///
/// `graphql_partial_ok` stashes the count under a key the mapper
/// ignores, so it travels with its own response rather than through
/// shared state that the next request would overwrite.
pub(super) fn refused_fields(v: &serde_json::Value) -> usize {
    v["__refused"].as_u64().unwrap_or(0) as usize
}

pub(super) fn invalid_cursor_message(message: &str) -> bool {
    let message = message.to_ascii_lowercase();
    message.contains("invalid cursor")
        || message.contains("cursor is invalid")
        || message.contains("not a valid cursor")
}

// Internal classification for the bounded queue search alias only. Neither
// provider prose nor error paths are stored or added to the wire model.
fn mark_queue_cursor_error(data: &mut serde_json::Value, errors: &[serde_json::Value]) {
    let invalid = errors.iter().any(|error| {
        error["path"]
            .as_array()
            .is_some_and(|path| path.len() == 1 && path[0] == "authored")
            && error["message"]
                .as_str()
                .is_some_and(invalid_cursor_message)
    });
    if invalid {
        if let Some(data) = data.as_object_mut() {
            data.insert("__queue_cursor_invalid".into(), true.into());
        }
    }
}

/// List evidence retained before legacy numeric wrappers apply defaults.
#[derive(Clone)]
pub struct FetchedList {
    pub scan: Option<crate::queue_scan::Commit>,
    pub viewer: Option<String>,
    pub prs: Vec<PullRequest>,
    pub total: Option<u64>,
    pub coverage: crate::store::source_cache::Coverage,
}

/// Stable identity AND known head captured from an accepted Checking row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CheckingTarget {
    pub identity: crate::identity::PrIdentity,
    pub id: String,
    pub head: String,
}
impl CheckingTarget {
    pub(crate) fn matches(&self, row: &PullRequest) -> bool {
        self.identity == row.identity()
            && self.id == row.id
            && self.head == row.head_oid
            && !self.id.is_empty()
            && !self.head.is_empty()
    }
}

pub(crate) fn checking_targets(rows: &[PullRequest]) -> Vec<CheckingTarget> {
    let mut targets: Vec<_> = rows
        .iter()
        .filter(|row| {
            row.source == crate::identity::Source::default()
                && row.merge == super::model::MergeState::Checking
                && !row.id.is_empty()
                && !row.head_oid.is_empty()
                && row
                    .observation
                    .as_ref()
                    .is_some_and(|o| o.state == crate::inventory::ObservationState::Observed)
        })
        .map(|row| CheckingTarget {
            identity: row.identity(),
            id: row.id.clone(),
            head: row.head_oid.clone(),
        })
        .collect();
    targets.sort_by(|a, b| {
        (&a.identity.repo, a.identity.number, &a.id, &a.head).cmp(&(
            &b.identity.repo,
            b.identity.number,
            &b.id,
            &b.head,
        ))
    });
    targets.dedup_by(|a, b| a.identity == b.identity);
    targets.truncate(3);
    targets
}

fn list_evidence(v: &serde_json::Value, prs: Vec<PullRequest>) -> FetchedList {
    use crate::store::source_cache::Coverage;
    let total = (!v["headstate_paging"]["count_conflict"]
        .as_bool()
        .unwrap_or(false))
    .then(|| {
        v["headstate_paging"]["truest_total"]
            .as_u64()
            .or_else(|| v["authored"]["issueCount"].as_u64())
    })
    .flatten();
    let refused = refused_fields(v) > 0 || v["__partial_errors"].as_u64().unwrap_or(0) > 0;
    let failed = v["headstate_paging"]["failed_pages"].as_u64().unwrap_or(0) > 0;
    let malformed = v["authored"]["nodes"]
        .as_array()
        .is_none_or(|nodes| nodes.len() != prs.len());
    let coverage = if refused
        || failed
        || malformed
        || v["headstate_paging"]["count_conflict"] == true
        || total.is_some_and(|n| n != prs.len() as u64)
    {
        Coverage::Partial { total }
    } else if total.is_none() || v["headstate_paging"]["count_unknown"] == true {
        Coverage::Unknown
    } else {
        Coverage::Complete
    };
    FetchedList {
        scan: None,
        viewer: v["viewer"]["login"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(str::to_owned),
        prs,
        total,
        coverage,
    }
}

impl GitHubClient {
    /// Immutable operation view. Account/cache/admission owners remain shared.
    pub fn with_read_context(&self, mut context: super::admission::ReadContext) -> Self {
        if let Some(parent) = &self.read_context {
            context.deadline = context.deadline.min(parent.deadline);
            if parent.advisory_context.is_some() {
                context.advisory_context = parent.advisory_context.clone();
            }
            if parent.first_attempt.is_some() {
                context.first_attempt = parent.first_attempt.clone();
            }
            if parent.attempts.is_some() {
                context.attempts = parent.attempts.clone();
            }
        }
        let mut view = self.clone();
        view.read_context = Some(context);
        view
    }
    pub(crate) fn with_advisory_context(
        &self,
        caller: crate::remote::context::DispatchContext,
    ) -> Self {
        let mut context = super::admission::ReadContext::new(
            super::admission::ReadClass::Advisory,
            std::time::Duration::from_secs(10),
        );
        context.advisory_context = Some(caller);
        self.with_read_context(context)
    }
    /// Add a row-local admission observer without replacing its parent operation's
    /// once-only observer or any deadline/allowance ownership.
    pub(super) fn with_first_attempt(&self, callback: impl FnOnce() + Send + 'static) -> Self {
        let mut context = self.read_context();
        let parent = context.first_attempt.take();
        context.first_attempt = Some(super::admission::FirstAttempt::new(move || {
            if let Some(parent) = parent {
                parent.observe();
            }
            callback();
        }));
        let mut view = self.clone();
        view.read_context = Some(context);
        view
    }
    pub(super) fn with_scan_context(&self, context: super::admission::ReadContext) -> Self {
        let mut view = self.clone();
        view.read_context = Some(context);
        view
    }

    pub(crate) fn read_context(&self) -> super::admission::ReadContext {
        let mut context = self
            .read_context
            .clone()
            .unwrap_or_else(|| super::admission::ReadContext::new(self.read_class, SEARCH_BUDGET));
        if let Some(live) = &context.live {
            if let Some(demand) = *live.borrow() {
                context.deadline = demand.deadline;
            }
        }
        context
    }

    pub(crate) fn with_attempt_limit(&self, limit: usize) -> Self {
        let mut view = self.clone();
        let mut context = self.read_context();
        context.attempts = Some(context.attempts.as_ref().map_or_else(
            || super::admission::AttemptAllowance::new(limit),
            |parent| parent.child(limit),
        ));
        view.read_context = Some(context);
        view
    }
    pub(crate) fn attempts_remaining(&self) -> usize {
        self.read_context()
            .attempts
            .as_ref()
            .map_or(usize::MAX, |a| a.remaining())
    }

    pub(crate) fn measurement_recorder(&self) -> Option<&crate::measurement::Recorder> {
        self.read_transport.recorder()
    }
    #[cfg(test)]
    pub(crate) fn with_measurement(mut self, recorder: Arc<crate::measurement::Recorder>) -> Self {
        Arc::get_mut(&mut self.read_transport)
            .expect("inject recorder before sharing the client")
            .measurement = Some(recorder);
        self
    }
    pub(crate) fn admission_snapshot(&self) -> super::admission::AdmissionSnapshot {
        self.read_transport.admission.snapshot()
    }

    pub(crate) fn request_budget(&self) -> super::budget::Budget {
        super::budget::Budget::with_transport(self.read_transport.clone())
    }
    #[cfg(test)]
    pub(crate) fn observed_remaining(&self) -> Option<u64> {
        self.read_transport
            .admission
            .remaining(super::admission::Bucket::Graphql)
    }
    pub(crate) fn rest_reserve_allows(&self) -> bool {
        self.read_transport.admission.rest_available()
    }
    pub fn new(octocrab: Octocrab) -> Self {
        Self {
            octocrab,
            credential: None,
            searches: Arc::new(Searches::default()),
            scans: Arc::default(),
            viewer: Arc::default(),
            viewer_demand: Arc::default(),
            advisory: Arc::default(),
            read_transport: Arc::default(),
            read_context: None,
            read_class: super::admission::ReadClass::Foreground,
        }
    }

    /// Bind the exact immutable token used by Octocrab; never expose this digest.
    pub(crate) fn with_credential(mut self, token: &str, path: std::path::PathBuf) -> Self {
        use sha2::{Digest, Sha256};
        let mut digest = Sha256::new();
        for part in [
            "headstate-snapshot-credential-v1",
            "github",
            "github.com",
            token.trim(),
        ] {
            digest.update((part.len() as u64).to_be_bytes());
            digest.update(part.as_bytes());
        }
        self.credential = Some(Arc::new(CredentialBinding {
            digest: digest
                .finalize()
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect(),
            path,
            persistence: Arc::new(tokio::sync::Semaphore::new(1)),
            confirmed: std::sync::Mutex::new(None),
        }));
        self
    }
    pub(crate) fn credential_binding(&self) -> Option<&str> {
        self.credential.as_ref().map(|v| v.digest.as_str())
    }
    async fn persist_verified_viewer(&self, viewer: &str) {
        self.persist_viewer_binding(viewer, false).await;
    }
    async fn persist_viewer_binding(&self, viewer: &str, only_if_unsaved: bool) {
        let Some(binding) = self.credential.clone() else {
            return;
        };
        let confirmed = || {
            binding
                .confirmed
                .lock()
                .expect("credential persistence state")
                .as_deref()
                .is_some_and(|saved| only_if_unsaved || saved == viewer)
        };
        if confirmed() {
            return;
        }
        let deadline = self.read_context().deadline;
        if deadline <= tokio::time::Instant::now() {
            return;
        }
        let Ok(permit) = binding.persistence.clone().try_acquire_owned() else {
            return;
        };
        // A running newer save may have completed between the fast path and
        // acquiring its permit. Cached retries never replace confirmed identity.
        if confirmed() {
            return;
        }
        let viewer = viewer.to_owned();
        let cancelled = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let job_cancelled = cancelled.clone();
        let task = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            if deadline <= tokio::time::Instant::now()
                || job_cancelled.load(std::sync::atomic::Ordering::Acquire)
            {
                return;
            }
            if let Ok(conn) = crate::store::open_db(&binding.path) {
                // Persistence is best-effort, not a reason to hold a verified network
                // answer behind another writer. Never queue a write past its caller.
                if deadline <= tokio::time::Instant::now()
                    || job_cancelled.load(std::sync::atomic::Ordering::Acquire)
                    || conn.busy_timeout(std::time::Duration::ZERO).is_err()
                {
                    return;
                }
                if crate::store::source_cache::save_verified_binding(
                    &conn,
                    &binding.digest,
                    &viewer,
                )
                .is_ok()
                {
                    *binding
                        .confirmed
                        .lock()
                        .expect("credential persistence state") = Some(viewer);
                }
            }
        });
        // Aborts a queued blocking job on cancellation/deadline; a running job keeps
        // the single permit, its immutable binding, and its own deadline checks.
        let _abort = AbortQueuedBinding {
            abort: task.abort_handle(),
            cancelled,
        };
        let _ = tokio::time::timeout_at(deadline, task).await;
    }

    /// Run a GraphQL document, keeping `data` on a PARTIAL success.
    ///
    /// `Octocrab::graphql` deserializes into `GraphqlResponse`, an untagged
    /// enum whose `Err` variant is declared FIRST -- so a 200 carrying both
    /// `data` and a non-empty `errors` array matches `Err` and the usable
    /// `data` is dropped, even though octocrab's own field doc says
    /// "GraphQL returns `data` even in the case of a partial success."
    ///
    /// GitHub returns exactly that when one repository's resolver fails:
    /// every other PR node is present and good. Discarding them meant one
    /// bad repo blanked the whole list and skipped the snapshot write --
    /// defeating `map_search`'s own "one malformed PR should not blank the
    /// list" rule one layer above where it was enforced.
    ///
    /// Errors are only fatal when NO data came back at all.
    pub(super) async fn graphql_partial_ok(
        &self,
        body: &serde_json::Value,
    ) -> Result<serde_json::Value, ClientError> {
        graphql_with_transport(
            &self.octocrab,
            body,
            &self.read_transport,
            self.read_context(),
        )
        .await
    }

    /// A one-shot supplemental read: at most three selected identities and
    /// three actual attempts (retries included), sharing one background deadline.
    /// Keep completed rows when later work fails or exhausts its deadline.
    pub(crate) async fn fetch_checking(
        &self,
        targets: &[CheckingTarget],
        owner: &str,
        budget: std::time::Duration,
    ) -> Vec<PullRequest> {
        if owner.is_empty() || self.known_viewer() != Some(owner) {
            return vec![];
        }
        let _active = ActiveRead::new(&self.searches.queue_reads);
        let client = self
            .with_read_context(super::admission::ReadContext::new(
                super::admission::ReadClass::Background,
                budget,
            ))
            .with_attempt_limit(3);
        let mut rows = vec![];
        for target in targets.iter().take(3) {
            if client.attempts_remaining() == 0 {
                break;
            }
            let value = match client
                .graphql_partial_ok(&json!({
                    "query": super::query::CHECKING_QUERY,
                    "variables": {"id": target.id}
                }))
                .await
            {
                Ok(value) => value,
                Err(_) => break,
            };
            // A response must prove the expected owner itself. Cached viewer
            // identity is only an admission guard, never response evidence.
            if value["viewer"]["login"].as_str() != Some(owner) {
                break;
            }
            if value["checking"]["state"].as_str() != Some("OPEN") {
                continue;
            }
            let mut normalized = json!({"authored":{"nodes":[value["checking"].clone()]}});
            // Refused nullable fields must remain unknown even if the provider
            // could not supply a usable error path. Direct paths are normalized
            // in transport; malformed/null targets never supply an empty receipt.
            if value["__readiness_unknown"] == true || refused_fields(&value) > 0 {
                normalized["__readiness_unknown"] = true.into();
            }
            rows.extend(
                map_search(&normalized)
                    .into_iter()
                    .filter(|row| target.matches(row)),
            );
        }
        rows
    }

    /// Share overlapping equivalent searches, with a deadline that includes
    /// waiting for an existing load. No spawned tasks survive cancellation.
    ///
    /// Reached only through `fetch_prs_snapshot_with_budget` and
    /// `fetch_reviewing_snapshot_with_budget`, which production does not
    /// call: it reads both lists through `advance_scan`, whose own sharing
    /// lives in `scan::Reads`. This and `collect_search_pages` stay because
    /// those two are the integration-test seam (`tests/queue_reliability.rs`,
    /// `tests/read_reliability.rs`); see #2003 before wiring a caller.
    async fn search_with_budget(
        &self,
        query: &str,
        budget: std::time::Duration,
    ) -> Result<serde_json::Value, ClientError> {
        let started = Instant::now();
        let deadline = started + budget;
        let generation = self.searches.generation.load(Ordering::Acquire);
        let _active = ActiveRead::new(&self.searches.queue_reads);
        let slot = {
            let mut active = self
                .searches
                .lists
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            active.retain(|_, weak| weak.strong_count() > 0);
            let key = (query == REVIEW_REQUESTED, generation);
            if let Some(slot) = active.get(&key).and_then(std::sync::Weak::upgrade) {
                slot
            } else {
                let slot = Arc::new(Mutex::new(None));
                active.insert(key, Arc::downgrade(&slot));
                slot
            }
        };
        let mut receipt = tokio::time::timeout_at(deadline, slot.lock())
            .await
            .map_err(|_| ClientError::Timeout(budget.as_secs()))?;
        if let Some((completed, previous_generation, result)) = receipt.as_ref() {
            if *completed >= started && *previous_generation == generation {
                crate::diag!(
                    "[diag] queue search shared elapsed_ms={}",
                    started.elapsed().as_millis()
                );
                return result.clone().map_err(ClientError::shared);
            }
        }
        let result = self
            .collect_search_pages(query, deadline, budget)
            .await
            .map_err(Arc::new);
        *receipt = Some((Instant::now(), generation, result.clone()));
        result.map_err(ClientError::shared)
    }

    pub fn set_reviewing_first(&self, reviewing: bool) -> bool {
        self.searches
            .reviewing_first
            .swap(reviewing, Ordering::Relaxed)
    }

    pub(super) fn active_queue_read(&self) -> ActiveRead<'_> {
        ActiveRead::new(&self.searches.queue_reads)
    }

    pub fn has_interactive_reads(&self) -> bool {
        self.searches.detail_reads.load(Ordering::Relaxed) > 0
            || self.searches.queue_reads.load(Ordering::Relaxed) > 0
    }

    pub fn reviewing_first(&self) -> bool {
        self.searches.reviewing_first.load(Ordering::Relaxed)
    }

    async fn collect_search_pages(
        &self,
        query: &str,
        deadline: Instant,
        budget: std::time::Duration,
    ) -> Result<serde_json::Value, ClientError> {
        // First page at PAGE_SIZE, which also tells us the true total.
        let first = tokio::time::timeout_at(deadline, self.search_page(query, PAGE_SIZE, None))
            .await
            .map_err(|_| ClientError::Timeout(budget.as_secs()))??;
        let total = first["authored"]["issueCount"].as_u64().unwrap_or(0) as u32;
        if total <= PAGE_SIZE {
            return Ok(first);
        }

        let pages = total.div_ceil(PAGE_SIZE).min(MAX_PAGES);
        // Futures owned by the collector are canceled on drop. A bounded
        // stream also prevents a large queue from flooding the provider.
        let mut pending = stream::iter(1..pages)
            .map(|i| self.search_page(query, PAGE_SIZE, Some(offset_cursor(i * PAGE_SIZE))))
            .buffer_unordered(SEARCH_CONCURRENCY);
        let mut rest = Vec::new();
        while let Ok(Some(page)) = tokio::time::timeout_at(deadline, pending.next()).await {
            rest.push(page);
        }
        let missing = pages.saturating_sub(1 + rest.len() as u32);
        for _ in 0..missing {
            rest.push(Err(ClientError::Timeout(budget.as_secs())));
        }
        crate::diag!(
            "[diag] queue pages planned={} completed={} deadline_missing={}",
            pages,
            pages - missing,
            missing
        );

        let mut merged = first;
        // How many pages failed outright, and the truest total any page
        // reported. Both feed the shortfall judgement in the caller,
        // which cannot otherwise tell an expected boundary slip from a
        // page that never arrived (#744).
        let mut failed_pages: u32 = 0;
        // `issueCount` from page 1 is stale the moment the other pages
        // are issued: they are fetched CONCURRENTLY against a live
        // result set. Taking the smallest total any page reported keeps
        // the comparison honest when the list shrank mid-fetch, which is
        // the common case -- the user is working through the queue, and
        // every approval removes one.
        let mut truest_total = total;
        let mut count_unknown = false;
        let mut count_conflict = false;
        let mut partial_errors = merged["__partial_errors"].as_u64().unwrap_or(0);
        let mut all_refused = refused_fields(&merged);
        for page in rest {
            match page {
                Ok(v) => {
                    all_refused += refused_fields(&v);
                    if v["__readiness_unknown"] == true {
                        merged["__readiness_unknown"] = true.into();
                    }
                    partial_errors += v["__partial_errors"].as_u64().unwrap_or(0);
                    if let Some(t) = v["authored"]["issueCount"].as_u64() {
                        count_conflict |= t != u64::from(total);
                        truest_total = truest_total.min(t as u32);
                    } else {
                        count_unknown = true;
                    }
                    if let Some(nodes) = v["authored"]["nodes"].as_array() {
                        if let Some(into) = merged["authored"]["nodes"].as_array_mut() {
                            into.extend(nodes.iter().cloned());
                        }
                    }
                }
                // A failed page is a SHORT list, not a failed fetch. The
                // caller already reports a shortfall by comparing what
                // arrived against `issueCount`, and discarding the pages
                // that did arrive would turn a partial answer into no
                // answer -- the mistake v3.2.5 made.
                Err(e) => {
                    failed_pages += 1;
                    crate::log_dedup::log_while!(
                        warn,
                        "github.search_page_failed",
                        "a page of the search failed ({e}); the list will be short"
                    );
                }
            }
        }

        // Offset cursors index a LIVE list. A pull request leaving the
        // result set between page 1 and page 2 -- approved, merged, or
        // its review request dismissed -- shifts every later item down
        // one, so the item at the page boundary is returned by no page
        // at all. It can also shift the other way and return one item
        // TWICE, which `extend` would happily keep: a duplicate inflates
        // the list and renders the same pull request in two rows.
        //
        // Deduplicating by node id makes the merge idempotent and costs
        // one pass over at most `MAX_PAGES * PAGE_SIZE` nodes. A node
        // without an id cannot be compared, so it is kept -- dropping it
        // would trade a visible duplicate for an invisible loss.
        dedupe_nodes(&mut merged);

        // Recorded for the caller: how many boundaries this fetch
        // crossed, and how many pages were lost. A shortfall no larger
        // than the number of boundaries is ordinary drift and not worth
        // a warning; anything beyond that is worth seeing.
        merged["__refused"] = json!(all_refused);
        merged["__partial_errors"] = json!(partial_errors);
        merged["headstate_paging"] = json!({
            "count_unknown": count_unknown,
            "count_conflict": count_conflict,
            "boundaries": pages.saturating_sub(1),
            "failed_pages": failed_pages,
            "truest_total": truest_total,
        });
        Ok(merged)
    }

    /// One search, one request.
    async fn search_page(
        &self,
        query: &str,
        first: u32,
        after: Option<String>,
    ) -> Result<serde_json::Value, ClientError> {
        self.graphql_partial_ok(&json!({
            "query": PRS_QUERY,
            "variables": { "q": query, "first": first, "after": after },
        }))
        .await
    }

    /// PRs awaiting the user's review.
    ///
    /// Rides along in PRS_QUERY at zero extra rate-limit cost. Kept a
    /// separate call rather than folded into the authored list's type so
    /// the snapshot cache, poll loop and existing commands keep their
    /// shapes.
    /// Fails rather than returning an empty list GitHub did not mean.
    ///
    /// When GitHub refuses fields it nulls the NODES, and the mapper
    /// drops any it cannot render -- so a heavily refused page maps to
    /// ZERO pull requests. Returning that as success caches an empty
    /// list as a valid answer, and because the query is fresh for a
    /// minute, coming back to the view shows "No open pull requests"
    /// indefinitely rather than refetching. That is the reported
    /// behaviour: the first load shows a short list, and every return
    /// after it shows nothing.
    ///
    /// An error is honest here and, unlike an empty success, retries.
    fn reject_empty_after_refusals(
        prs: Vec<PullRequest>,
        refused: usize,
    ) -> Result<Vec<PullRequest>, ClientError> {
        if prs.is_empty() && refused > 0 {
            return Err(ClientError::Graphql(format!(
                "GitHub refused {refused} field(s) and returned no usable pull requests. \
                 This usually clears on the next refresh."
            )));
        }
        Ok(prs)
    }

    /// Fails rather than reporting a COUNT that GitHub refused to supply.
    ///
    /// `reject_empty_after_refusals` above is the same rule for a list,
    /// and it has been right since #317. This is the half that was
    /// missing for five years of count paths (#854): every one of them
    /// read its number through `as_u64().unwrap_or(0)`, so a refused
    /// `search` alias became a confident zero rather than a failure.
    ///
    /// Why zero is the worst possible default for these specific numbers:
    /// they are all "how much happened", so a refusal renders as a
    /// truthful-looking quiet period. `count_reviewing` feeds the sidebar
    /// badge, where it reads as "you are all caught up" on a query that
    /// never answered -- the user then does not look, which is precisely
    /// the outcome the badge exists to prevent. `fetch_periods` and
    /// `fetch_history` feed the delta cards and the chart, where a zeroed
    /// bucket draws a trough: `stats/fetch.rs:1087` refuses to default
    /// exactly there, saying "defaulting here would draw a trough that
    /// reads as a quiet day", and these paths are its untreated siblings.
    ///
    /// An error is honest and, unlike a zero, retries. The wording
    /// matches its list-shaped sibling because the cause and the remedy
    /// are the same.
    ///
    /// Applied when the count is ABSENT and fields were refused, not
    /// whenever anything was refused: a response missing one of six
    /// aliases should still show the five that arrived, which is the
    /// "half a list beats none" rule the whole module is built on.
    fn reject_missing_count_after_refusals(
        value: Option<u64>,
        refused: usize,
        what: &str,
    ) -> Result<u64, ClientError> {
        match value {
            Some(n) => Ok(n),
            None if refused > 0 => Err(ClientError::Graphql(format!(
                "GitHub refused {refused} field(s) and returned no {what}. \
                 This usually clears on the next refresh."
            ))),
            // No refusal: a missing alias is an ordinary empty result.
            None => Ok(0),
        }
    }

    fn owned_list_evidence(&self, value: &serde_json::Value, prs: Vec<PullRequest>) -> FetchedList {
        let mut result = list_evidence(value, prs);
        // This cell belongs to the immutable authenticated client, not to a
        // previous on-disk account. A refused viewer field cannot erase it.
        if result.viewer.is_none() {
            result.viewer = self
                .known_viewer()
                .filter(|viewer| !viewer.is_empty())
                .map(str::to_owned);
        }
        result
    }

    pub(crate) fn known_viewer(&self) -> Option<&str> {
        self.viewer.get().map(String::as_str)
    }

    /// The review-requested search as one bounded read, outside the scan.
    ///
    /// Not a production path: the poll loop and the refresh command read
    /// the queue through `advance_scan` (`source_poll::fetch_github_step`).
    /// Kept because the read-transport tests here and in `tests/` drive
    /// coalescing, deadlines and refusals through it (#1940).
    pub async fn fetch_reviewing_snapshot(&self) -> Result<FetchedList, ClientError> {
        self.fetch_reviewing_snapshot_with_budget(SEARCH_BUDGET)
            .await
    }

    pub async fn fetch_reviewing_snapshot_with_budget(
        &self,
        budget: std::time::Duration,
    ) -> Result<FetchedList, ClientError> {
        // Its OWN request, not both lists. It used to call the removed
        // `fetch_prs_and_reviewing`, so opening To review paid for the
        // authored list as well -- and on a reported account with 40
        // authored and 71 review-requested, that is 111 pull requests
        // fully populated in one query when 71 were wanted.
        //
        // Same shrinking fallback as the authored path: 71 items is
        // nearly twice 40, which is why My pull requests recovered on
        // that account and To review did not.
        // Read the counter for THIS request, before anything else can
        // touch it. Reading it later would race the next poll, and in
        // the test suite it raced other tests.
        // DIAGNOSTIC LOGGING (Settings > diagnostic log).
        let started = std::time::Instant::now();
        let v = self.search_with_budget(REVIEW_REQUESTED, budget).await?;
        if let Some(viewer) = map_viewer(&v).filter(|viewer| !viewer.is_empty()) {
            self.persist_verified_viewer(&viewer).await;
            let _ = self.viewer.set(viewer);
        }
        // Counted from THIS response, not from shared state. A global
        // counter raced the next poll -- and, in the test suite, other
        // tests running in parallel.
        let mapped = map_list(&v, "authored");
        crate::diag!(
            "[diag] fetch_reviewing total {}ms mapped={}",
            started.elapsed().as_millis(),
            mapped.len()
        );
        // The 100 -> 50 fallback returns a SHORT list, and everything
        // downstream presents it as a complete one. The v3.5.3 log on a
        // real machine caught the consequence: a fallback answered with
        // 50 pull requests when the count was 62, and twelve simply
        // vanished -- no error, no banner, nothing to distinguish
        // 50-of-50 from 50-of-62. That is the "numbers are off" report.
        //
        // Reported as a shortfall rather than an error: the 50 that did
        // arrive are real and worth showing, and blanking the list over
        // an incomplete one is the exact regression v3.5.1 had to undo.
        // The smallest total any page reported, not page 1's. See the
        // paging note in `collect_search_pages` (#744).
        let total = v["headstate_paging"]["truest_total"]
            .as_u64()
            .or_else(|| v["authored"]["issueCount"].as_u64())
            .unwrap_or(0);
        let short = total.saturating_sub(mapped.len() as u64);

        // A shortfall no larger than the number of page boundaries
        // crossed is ORDINARY, not a failure: offset cursors index a
        // live list, and a pull request leaving it mid-fetch costs
        // exactly one item per boundary. Warning about it blamed GitHub
        // for the user approving a pull request -- 59 of 79 multi-page
        // fetches in a real session log were short by exactly one, every
        // one of them explainable this way, and the noise buried the
        // failures that mattered.
        //
        // A failed page is different and always worth saying: it is
        // logged where it happens, and it also lifts the threshold here
        // because a lost page of 25 is a shortfall no amount of drift
        // explains.
        let boundaries = v["headstate_paging"]["boundaries"].as_u64().unwrap_or(0);
        let failed = v["headstate_paging"]["failed_pages"].as_u64().unwrap_or(0);
        if short > expected_drift(boundaries, failed) {
            crate::log_dedup::log_while!(
                warn,
                "github.review_list_short",
                "the review list is short: {} of {total} pull requests \
                 (GitHub could not answer the full query)",
                mapped.len()
            );
        } else {
            crate::log_dedup::log_cleared!(
                "github.review_list_short",
                "the review list is whole again"
            );
        }
        let refused = refused_fields(&v);
        Self::reject_empty_after_refusals(mapped, refused)
            .map(|prs| self.owned_list_evidence(&v, prs))
    }

    /// How many pull requests await the user's review.
    ///
    /// A COUNT, not a list. The sidebar badge needs a number, and
    /// fetching 100 fully populated pull requests to render one was the
    /// largest wasted request in the app -- it ran on EVERY view,
    /// including Docker and Worktrees, which show no pull requests at
    /// all. MEASURED: 1 rate-limit point and ~0.9s, against 6 and ~4s
    /// for the list.
    pub async fn count_reviewing(&self) -> Result<u64, ClientError> {
        let v = self
            .graphql_partial_ok(&json!({
                "query": COUNT_QUERY,
                "variables": { "q": REVIEW_REQUESTED },
            }))
            .await?;
        // A refused `matching` alias used to render as 0, which the
        // sidebar badge shows as "nothing awaits your review" (#854).
        Self::reject_missing_count_after_refusals(
            v["matching"]["issueCount"].as_u64(),
            refused_fields(&v),
            "review count",
        )
    }

    /// Run a mutation, treating ANY error as failure.
    ///
    /// Deliberately unlike `graphql_partial_ok`, which keeps `data` when
    /// errors accompany it. That is right for a read -- 26 good PR nodes
    /// beat none -- and wrong for a write: "partly merged" is not a
    /// state, and reporting success while GitHub complained would be the
    /// worst possible outcome for an action the user cannot undo.
    ///
    /// The GitHub message is passed through verbatim: "base branch was
    /// modified" is display-ready and more useful than anything this
    /// layer could substitute.
    /// POST to a REST path with no body and no useful response.
    ///
    /// The one REST write the app makes (re-running failed CI) has no
    /// GraphQL equivalent. The endpoint answers 201 with an EMPTY body,
    /// which is not valid JSON -- so this reads the response as raw
    /// bytes and discards them rather than trying to deserialise
    /// nothing, which is what a plain `post::<_, T>` would do and fail.
    pub(super) async fn rest_post(&self, path: &str) -> Result<(), ClientError> {
        let mut admission = self
            .read_transport
            .admission
            .write(super::admission::Bucket::Rest)?;
        let _epoch = MutationEpoch::new(&self.searches.generation);
        tokio::time::timeout(SEARCH_BUDGET, async {
            #[cfg(feature = "enterprise-harness")]
            let mut metric = crate::enterprise_harness::metrics::Scope::new("write-submitted", 0);
            let response = self
                .octocrab
                ._post(path, None::<&()>)
                .await
                .map_err(write_error)?;
            let status = response.status().as_u16();
            #[cfg(feature = "enterprise-harness")]
            metric.mark("headers", u64::from(status));
            let retry = super::read_transport::response_retry(response.headers());
            self.read_transport.observe_headers(
                super::admission::Bucket::Rest,
                response.status().as_u16(),
                response.headers(),
            );
            let response = octocrab::map_github_error(response)
                .await
                .map_err(|error| {
                    self.read_transport.observe_error(
                        super::admission::Bucket::Rest,
                        &error,
                        retry,
                    );
                    if status < 500 && matches!(&error, octocrab::Error::GitHub { .. }) {
                        admission.complete();
                    }
                    write_error(error)
                })?;
            self.octocrab
                .body_to_string(response)
                .await
                .map_err(write_error)?;
            admission.complete();
            #[cfg(feature = "enterprise-harness")]
            metric.finish("body-complete");
            Ok(())
        })
        .await
        .map_err(|_| ClientError::UnconfirmedWrite)?
    }

    /// A REST POST that CARRIES a body and returns the response.
    ///
    /// Creating a pull request needs both: the request describes what to
    /// open, and the response holds the URL -- which is the only thing
    /// the user actually wants back.
    pub(super) async fn rest_post_json(
        &self,
        path: &str,
        body: &serde_json::Value,
    ) -> Result<serde_json::Value, ClientError> {
        let mut admission = self
            .read_transport
            .admission
            .write(super::admission::Bucket::Rest)?;
        let _epoch = MutationEpoch::new(&self.searches.generation);
        tokio::time::timeout(SEARCH_BUDGET, async {
            #[cfg(feature = "enterprise-harness")]
            let mut metric = crate::enterprise_harness::metrics::Scope::new("write-submitted", 0);
            let response = self
                .octocrab
                ._post(path, Some(body))
                .await
                .map_err(write_error)?;
            let status = response.status().as_u16();
            #[cfg(feature = "enterprise-harness")]
            metric.mark("headers", u64::from(status));
            let retry = super::read_transport::response_retry(response.headers());
            self.read_transport.observe_headers(
                super::admission::Bucket::Rest,
                response.status().as_u16(),
                response.headers(),
            );
            let response = octocrab::map_github_error(response)
                .await
                .map_err(|error| {
                    self.read_transport.observe_error(
                        super::admission::Bucket::Rest,
                        &error,
                        retry,
                    );
                    if status < 500 && matches!(&error, octocrab::Error::GitHub { .. }) {
                        admission.complete();
                    }
                    write_error(error)
                })?;
            let text = self
                .octocrab
                .body_to_string(response)
                .await
                .map_err(write_error)?;
            let value = serde_json::from_str(&text).map_err(|_| ClientError::UnconfirmedWrite)?;
            admission.complete();
            #[cfg(feature = "enterprise-harness")]
            metric.finish("body-complete");
            Ok(value)
        })
        .await
        .map_err(|_| ClientError::UnconfirmedWrite)?
    }

    /// A REST GET, metered into `budget`, returning the parsed body (#1451).
    ///
    /// The app's first REST READ: base-branch rules and branch activity have
    /// no GraphQL form that also names the pusher, so the review gates read
    /// them here. Follows `rest_post_json`'s conventions -- raw response via
    /// octocrab's underscore method, body read as text then parsed -- with
    /// two differences a read needs:
    ///
    /// - **Non-2xx is an error.** `_get` hands back the raw response for
    ///   any status, so a 404 on a repository the viewer cannot read would
    ///   otherwise parse as `{"message": "Not Found"}` and look like an
    ///   answer. `octocrab::map_github_error` turns it into the same
    ///   `ClientError::Api` every other octocrab call produces.
    /// - **Metered before the status is judged.** A refusal still spent a
    ///   request from the `core` pool, and its `X-RateLimit-Remaining` is
    ///   as true as a success's. REST reports no GraphQL `rateLimit`, so it
    ///   is recorded with `Budget::record_rest` -- see
    ///   `budget::OBSERVED_REST_REMAINING` for why the pools stay apart.
    ///
    /// A body that is not JSON is `ClientError::NotJson` rather than
    /// `Null`: unlike the create-PR response, there is no "it probably
    /// worked" reading of an unparseable read.
    pub(super) async fn rest_get(
        &self,
        path: &str,
        budget: &crate::github::budget::Budget,
    ) -> Result<serde_json::Value, ClientError> {
        self.read_transport
            .get(&self.octocrab, path, budget, self.read_context())
            .await
    }

    /// A REST PUT with a JSON body, metered into `budget`, returning the
    /// HTTP status beside the parsed body (#1468).
    ///
    /// Unlike `rest_get`, a non-2xx status is NOT turned into an error
    /// here: the stack merge API answers 400 and 409 with a body that IS the
    /// answer (`status: failed` with GitHub's reason, or the `uuid` of a
    /// merge already running), and mapping those to `ClientError::Api`
    /// would throw away exactly what the caller must show. The caller
    /// judges the status. Metered before anything else, for `rest_get`'s
    /// reason: a refusal still spent a `core` request.
    ///
    /// An unreadable body leaves the dispatched write unconfirmed.
    pub(super) async fn rest_put(
        &self,
        path: &str,
        body: &serde_json::Value,
        budget: &crate::github::budget::Budget,
    ) -> Result<(u16, serde_json::Value), ClientError> {
        let mut admission = self
            .read_transport
            .admission
            .write(super::admission::Bucket::Rest)?;
        let _epoch = MutationEpoch::new(&self.searches.generation);
        tokio::time::timeout(SEARCH_BUDGET, async {
            #[cfg(feature = "enterprise-harness")]
            let mut metric = crate::enterprise_harness::metrics::Scope::new("write-submitted", 0);
            let response = self
                .octocrab
                ._put(path, Some(body))
                .await
                .map_err(write_error)?;
            let status = response.status().as_u16();
            #[cfg(feature = "enterprise-harness")]
            metric.mark("headers", u64::from(status));
            let retry = super::read_transport::response_retry(response.headers());
            self.read_transport.observe_headers(
                super::admission::Bucket::Rest,
                response.status().as_u16(),
                response.headers(),
            );
            let remaining = response
                .headers()
                .get("x-ratelimit-remaining")
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.trim().parse::<u64>().ok());
            budget.record_rest_local(remaining);
            if status >= 500 {
                return Err(ClientError::UnconfirmedWrite);
            }
            let text = self
                .octocrab
                .body_to_string(response)
                .await
                .map_err(write_error)?;
            // A 401 is GitHub refusing the token, so the write was NOT
            // applied -- whatever the body says, and even if it is not
            // JSON. Decided on the status, like every other 401 (#2013);
            // the body only supplies GitHub's own words.
            if status == 401 {
                admission.complete();
                return Err(ClientError::TokenRejected {
                    said: serde_json::from_str::<serde_json::Value>(&text)
                        .ok()
                        .and_then(|v| v["message"].as_str().map(str::to_string))
                        .unwrap_or_else(|| "HTTP 401".into()),
                });
            }
            let value: serde_json::Value =
                serde_json::from_str(&text).map_err(|_| ClientError::UnconfirmedWrite)?;
            // PUT's non-success JSON is a semantic answer consumed by its caller.
            self.read_transport.observe_rest_body(&value, retry);
            admission.complete();
            #[cfg(feature = "enterprise-harness")]
            metric.finish("body-complete");
            Ok((status, value))
        })
        .await
        .map_err(|_| ClientError::UnconfirmedWrite)?
    }

    /// Like `graphql_mutation`, but hands back the `data` object.
    ///
    /// Most mutations only need "did it fail", so `graphql_mutation`
    /// discards the payload. A review is different: the response carries
    /// the state the review actually landed in, and that is the only way
    /// to distinguish an approval from one GitHub filed as PENDING.
    pub(super) async fn graphql_mutation_data(
        &self,
        body: &serde_json::Value,
    ) -> Result<serde_json::Value, ClientError> {
        self.graphql_mutation_inner(body).await
    }

    pub(super) async fn graphql_mutation(
        &self,
        body: &serde_json::Value,
    ) -> Result<(), ClientError> {
        self.graphql_mutation_inner(body).await.map(|_| ())
    }

    async fn graphql_mutation_inner(
        &self,
        body: &serde_json::Value,
    ) -> Result<serde_json::Value, ClientError> {
        let mut admission = self
            .read_transport
            .admission
            .write(super::admission::Bucket::Graphql)?;
        let _epoch = MutationEpoch::new(&self.searches.generation);
        let started = std::time::Instant::now();
        let posted = tokio::time::timeout(SEARCH_BUDGET, async {
            #[cfg(feature = "enterprise-harness")]
            let mut metric = crate::enterprise_harness::metrics::Scope::new("write-submitted", 0);
            let response = self.octocrab._post("/graphql", Some(body)).await?;
            let status = response.status().as_u16();
            #[cfg(feature = "enterprise-harness")]
            metric.mark("headers", u64::from(status));
            let retry = super::read_transport::response_retry(response.headers());
            self.read_transport.observe_headers(
                super::admission::Bucket::Graphql,
                response.status().as_u16(),
                response.headers(),
            );
            let response = octocrab::map_github_error(response)
                .await
                .inspect_err(|error| {
                    self.read_transport.observe_error(
                        super::admission::Bucket::Graphql,
                        error,
                        retry,
                    );
                    if status < 500 && matches!(error, octocrab::Error::GitHub { .. }) {
                        admission.complete();
                    }
                })?;
            let value =
                <serde_json::Value as octocrab::FromResponse>::from_response(response).await?;
            self.read_transport.observe_graphql(&value, retry);
            admission.complete();
            #[cfg(feature = "enterprise-harness")]
            metric.finish("body-complete");
            Ok(value)
        })
        .await;
        crate::diag!(
            "[diag] provider mutation elapsed_ms={} response_received={}",
            started.elapsed().as_millis(),
            matches!(&posted, Ok(Ok(_)))
        );
        let raw: serde_json::Value = match posted {
            Ok(Ok(value)) => value,
            // The REST writes' rule, so a 401 is `TokenRejected` here too
            // (#2013) rather than "GitHub request failed".
            Ok(Err(error)) => return Err(write_error(error)),
            Err(_) => return Err(ClientError::UnconfirmedWrite),
        };

        if let Some(errs) = raw.get("errors").and_then(|e| e.as_array()) {
            if !errs.is_empty() {
                // A partial review object alongside errors can follow a dispatched write.
                // Do not turn that ambiguous receipt into permission to replay it.
                if raw["data"]["addPullRequestReview"]["pullRequestReview"].is_object() {
                    return Err(ClientError::UnconfirmedWrite);
                }
                let msg = errs
                    .iter()
                    .filter_map(|e| e.get("message").and_then(|m| m.as_str()))
                    .collect::<Vec<_>>()
                    .join("; ");
                // A refused token in the 200 shape: nothing was applied,
                // and the remedy is signing in, as for a 401 (#2013).
                if raw.get("data").is_none_or(serde_json::Value::is_null)
                    && graphql_bad_credentials(&msg)
                {
                    return Err(ClientError::TokenRejected { said: msg });
                }
                return Err(ClientError::Graphql(if msg.is_empty() {
                    "GitHub refused the change".to_string()
                } else {
                    msg
                }));
            }
        }

        // A response with neither errors nor data means something is
        // wrong with our request shape; do not report success for it.
        match raw.get("data") {
            Some(d) if !d.is_null() => Ok(d.clone()),
            _ => Err(ClientError::UnconfirmedWrite),
        }
    }

    /// Everything the detail view needs, in one request at cost 1, plus
    /// up to three small follow-ups for extra pages of checks.
    ///
    /// The follow-ups are cursor-dependent and therefore strictly
    /// serial, which makes this the one fetch in the app whose latency
    /// is a multiple of a single POST rather than a single POST. That is
    /// what #790 was: `collect_detail_checks` bounds continuation attempts,
    /// and the inherited absolute deadline bounds the whole chain without
    /// discarding completed primary data when a continuation expires.
    ///
    /// `repo` is `owner/name`; it is split here rather than by the caller
    /// so a malformed value fails in one place with a clear message.
    pub async fn fetch_pr_detail(&self, repo: &str, number: u64) -> Result<PrDetail, ClientError> {
        let _active = ActiveRead::new(&self.searches.detail_reads);
        let started = Instant::now();
        let generation = self.searches.generation.load(Ordering::Acquire);
        let slot = {
            let mut active = self
                .searches
                .details
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            active.retain(|_, weak| weak.strong_count() > 0);
            let key = (repo.to_string(), number, generation);
            if let Some(slot) = active.get(&key).and_then(std::sync::Weak::upgrade) {
                slot
            } else {
                let slot = Arc::new(Mutex::new(None));
                active.insert(key, Arc::downgrade(&slot));
                slot
            }
        };
        let deadline = (started + SEARCH_BUDGET).min(self.read_context().deadline);
        let mut receipt = tokio::time::timeout_at(deadline, slot.lock())
            .await
            .map_err(|_| ClientError::Timeout(SEARCH_BUDGET.as_secs()))?;
        if let Some((completed, previous_generation, result)) = receipt.as_ref() {
            if *completed >= started && *previous_generation == generation {
                return result.clone().map_err(ClientError::shared);
            }
        }
        let mut context = self.read_context();
        context.deadline = deadline;
        let result = self
            .with_read_context(context)
            .fetch_pr_detail_uncached(repo, number)
            .await
            .map_err(Arc::new);
        *receipt = Some((Instant::now(), generation, result.clone()));
        result.map_err(ClientError::shared)
    }

    async fn fetch_pr_detail_uncached(
        &self,
        repo: &str,
        number: u64,
    ) -> Result<PrDetail, ClientError> {
        let (owner, name) = repo
            .split_once('/')
            .ok_or_else(|| ClientError::Graphql(format!("malformed repository: {repo}")))?;
        let body = json!({
            "query": PR_DETAIL_QUERY,
            "variables": { "owner": owner, "repo": name, "number": number }
        });
        let mut v = self.graphql_partial_ok(&body).await?;
        let acquired_at = crate::clock::now();
        if let Some(viewer) = map_viewer(&v).filter(|v| !v.is_empty()) {
            let _ = self.viewer.set(viewer);
        }
        let pr = &v["repository"]["pullRequest"];
        if pr["number"].as_u64() != Some(number)
            || pr["id"].as_str().is_none_or(str::is_empty)
            || pr["headRefOid"].as_str().is_none_or(str::is_empty)
        {
            return Err(ClientError::Graphql(
                "The pull request identity or viewed head could not be confirmed.".into(),
            ));
        }
        // A refusal on THIS document is not survivable by defaulting, and
        // this is the one path where that is counter-intuitive enough to
        // spell out (#854).
        //
        // `map_detail` defaults an absent `totalCount` to the number of
        // items that ARRIVED, deliberately, so that an old cached payload
        // predating #802 reads as "nothing missing" rather than rendering
        // a nonsense "showing 37 of 0". That default is right for a stale
        // payload and actively wrong for a refused one: a response whose
        // `totalCount` GitHub declined then claims the truncated list is
        // complete -- a blocking review thread or a failing check outside
        // the window, on a panel that looks finished. #802 and #790 are
        // both that exact shape, and defaulting turns a refusal into it.
        //
        // So a refusal here is an error rather than a partial render. The
        // detail view is opened deliberately and retries on its own, which
        // is what makes an error affordable here where it would not be on
        // the poll path.
        let refused = refused_fields(&v);
        if refused > 0 {
            return Err(ClientError::Graphql(format!(
                "GitHub refused {refused} field(s) on this pull request, so its checks \
                 and review threads cannot be shown as complete. \
                 This usually clears on the next refresh."
            )));
        }
        let coverage = self
            .collect_detail_checks(&mut v, owner, name, number)
            .await;
        let mut detail = map_detail(&v, repo);
        if let Some(observation) = &mut detail.inventory_facts {
            for fact in &mut observation.facts {
                fact.observed_at = acquired_at;
            }
        }
        detail.checks_coverage = Some(coverage);
        detail.stack = self
            .peek_advisory_stack(repo, number, &detail.head_oid, &detail.base_ref)
            .unwrap_or(super::model::PrStack::Unknown);
        Ok(detail)
    }

    async fn with_viewer_demand<T>(
        &self,
        context: super::admission::ReadContext,
        work: impl std::future::Future<Output = T>,
    ) -> T {
        let mut live = context.live.clone();
        let mut waiter = None;
        tokio::pin!(work);
        loop {
            let effective = match &mut live {
                Some(receiver) => *receiver.borrow_and_update(),
                None => Some(super::admission::LiveRead {
                    class: context.class,
                    deadline: context.deadline,
                }),
            };
            let foreground = effective.is_some_and(|demand| {
                demand.class == super::admission::ReadClass::Foreground
                    && demand.deadline > Instant::now()
            });
            if foreground && waiter.is_none() {
                let mut demand = self.viewer_demand.lock().unwrap_or_else(|e| e.into_inner());
                demand.foreground += 1;
                demand.publish_class();
                waiter = Some(ViewerWaiter(self.viewer_demand.clone()));
            } else if !foreground {
                waiter = None;
            }
            // A scan waiting on the OnceCell still has live consumers. Observe
            // their priority here even though only the initializer enters HTTP.
            tokio::select! { biased;
                changed = async {
                    match &mut live {
                        Some(receiver) => receiver.changed().await,
                        None => std::future::pending().await,
                    }
                } => {
                    if changed.is_err() {
                        drop(waiter);
                        return work.await;
                    }
                }
                _ = tokio::time::sleep_until(effective.map_or(context.deadline, |demand| demand.deadline)), if waiter.is_some() => {
                    waiter = None;
                }
                result = &mut work => return result,
            }
        }
    }

    fn viewer_initializer(&self) -> Self {
        let mut context = self.read_context();
        let demand = self.viewer_demand.lock().unwrap_or_else(|e| e.into_inner());
        context.identity_priority = Some(demand.priority.subscribe());
        self.with_scan_context(context)
    }

    /// The PR list together with GitHub's own match count.
    ///
    /// `PRS_QUERY` is `first: 100` with no pagination, and it already
    /// selects `issueCount` -- nothing read it. Above 100 open PRs the
    /// list, the sidebar, and the priorities strip all reported 100 with
    /// the remainder invisible; the strip in particular is designed never
    /// to have a false negative, and silently dropping PR 118 breaks that
    /// promise. Returning the total lets the UI say "showing 100 of 137"
    /// instead of quietly lying.
    /// The authenticated user's login.
    ///
    /// Its own tiny query rather than plumbed out of the poll pipeline:
    /// the login never changes for a session, so the UI asks once and
    /// caches it forever, and threading a rarely-changing string through
    /// every poll and the SQLite snapshot would cost more than it saves.
    ///
    /// Costs ONE rate-limit point and now SAYS SO: the document is
    /// `query::VIEWER_QUERY`, which selects `rateLimit`. Its doc carries the
    /// measurement and why the field is free (#844). Callers outside the
    /// stats layer -- `get_viewer`, the remote gate, startup -- have no
    /// accumulator to report into and use this; everything in a stats load
    /// uses [`Self::fetch_viewer_metered`] instead.
    pub async fn fetch_viewer(&self) -> Result<String, ClientError> {
        if let Some(viewer) = self.viewer.get() {
            // A later normal call can recover a transiently refused save without
            // another provider request. Successful persistence is binding-local.
            self.persist_viewer_binding(viewer, true).await;
            return Ok(viewer.clone());
        }
        let context = self.read_context();
        self.with_viewer_demand(
            context.clone(),
            tokio::time::timeout_at(
                context.deadline,
                self.viewer.get_or_try_init(|| async {
                    let initializer = self.viewer_initializer();
                    let v = initializer
                        .graphql_partial_ok(&json!({ "query": crate::github::query::VIEWER_QUERY }))
                        .await?;
                    if let Some((remaining, _)) = map_rate_limit(&v) {
                        crate::github::budget::note_remaining(remaining);
                    }
                    let viewer = map_viewer(&v).filter(|v| !v.is_empty()).ok_or_else(|| {
                        ClientError::Graphql("no viewer login in response".into())
                    })?;
                    self.persist_verified_viewer(&viewer).await;
                    Ok(viewer)
                }),
            ),
        )
        .await
        .map_err(|_| ClientError::Timeout(SEARCH_BUDGET.as_secs()))?
        .cloned()
    }

    /// [`Self::fetch_viewer`], reported into a load's accumulator.
    ///
    /// # Why a second method rather than an `Option<&Budget>` parameter
    ///
    /// The defect this fixes (#844) is that a request was unmetered, and
    /// `Option<&Budget>` makes "unmetered" the thing a caller gets by passing
    /// `None` -- an easier path than the correct one, at the exact call sites
    /// that got it wrong. Two named methods make the choice visible in the
    /// call and greppable afterwards: a stats command calling plain
    /// `fetch_viewer` is a defect you can find.
    ///
    /// The three non-stats callers genuinely have no accumulator -- `get_viewer`
    /// answers the UI, the remote gate authenticates, startup probes the token
    /// -- so there is nothing for them to report into, and inventing a
    /// throwaway `Budget` to discard would be accounting theatre. They still
    /// feed their authenticated client transport quota observations.
    pub async fn stats_graphql(
        &self,
        body: &serde_json::Value,
    ) -> Result<serde_json::Value, ClientError> {
        self.graphql_partial_ok(body).await
    }

    pub async fn stats_viewer_metered(
        &self,
        budget: &crate::github::budget::Budget,
    ) -> Result<String, ClientError> {
        // The immutable client owns the token. Never reuse disk identity or
        // another client's login, and never cache a failed lookup.
        let context = self.read_context();
        self.with_viewer_demand(
            context.clone(),
            tokio::time::timeout_at(
                context.deadline,
                self.viewer.get_or_try_init(|| async {
                    self.viewer_initializer().fetch_viewer_metered(budget).await
                }),
            ),
        )
        .await
        .map_err(|_| ClientError::Timeout(SEARCH_BUDGET.as_secs()))?
        .cloned()
    }

    pub async fn fetch_viewer_metered(
        &self,
        budget: &crate::github::budget::Budget,
    ) -> Result<String, ClientError> {
        let v = self
            .graphql_partial_ok(&json!({ "query": crate::github::query::VIEWER_QUERY }))
            .await?;
        // Recorded BEFORE the login is extracted, so a response that answered
        // but carried no login still counts the point it spent.
        budget.record(&v);
        let viewer = map_viewer(&v)
            .filter(|v| !v.is_empty())
            .ok_or_else(|| ClientError::Graphql("no viewer login in response".into()))?;
        self.persist_verified_viewer(&viewer).await;
        Ok(viewer)
    }

    /// One chunk of the worktree view's merged-PR lookup (#1440), raw.
    ///
    /// `branches` must hold at most [`super::query::MERGED_HEADS_CHUNK`]
    /// names; the chunking, the deadline and the strict rule that decides
    /// what the answer is allowed to mean all live in `worktrees::github`,
    /// which is the only caller. Returned unmapped for the same reason the
    /// stats layer's `stats_graphql` is: the reader is next to its rule.
    ///
    /// Metered into `budget`, before anything is read out of the answer,
    /// so a response that carried nothing usable still counts its point.
    pub async fn merged_heads(
        &self,
        owner: &str,
        name: &str,
        branches: &[String],
        budget: &crate::github::budget::Budget,
    ) -> Result<serde_json::Value, ClientError> {
        let mut vars = serde_json::Map::new();
        vars.insert("owner".into(), json!(owner));
        vars.insert("name".into(), json!(name));
        for (i, b) in branches.iter().enumerate() {
            vars.insert(format!("h{i}"), json!(b));
        }
        let v = self
            .graphql_partial_ok(&json!({
                "query": super::query::merged_heads_query(branches.len()),
                "variables": vars,
            }))
            .await?;
        budget.record(&v);
        Ok(v)
    }

    /// One search for pull requests naming a Jira key (#2041), raw.
    ///
    /// The query string, the reserve check and the rule for what the answer
    /// may mean live in `jira::lookup`, the only caller. Metered into
    /// `budget` before anything is read out of the answer.
    pub async fn jira_title_search(
        &self,
        q: &str,
        first: usize,
        budget: &crate::github::budget::Budget,
    ) -> Result<serde_json::Value, ClientError> {
        let v = self
            .graphql_partial_ok(&json!({
                "query": super::query::JIRA_TITLE_SEARCH,
                "variables": { "q": q, "first": first },
            }))
            .await?;
        budget.record(&v);
        Ok(v)
    }

    /// The authored search as one bounded read, outside the scan.
    ///
    /// Not a production path: the poll loop and the refresh command read
    /// both lists through `advance_scan` (`source_poll::fetch_github_step`)
    /// and the source cache. Kept, with `fetch_reviewing_snapshot`, as the
    /// seam the read-transport tests here and in `tests/` drive retries,
    /// cooldowns, coalescing and paging through. It cannot be
    /// `#[cfg(test)]`: integration tests link the library built without
    /// it. Its test-only wrapper `fetch_prs_with_total` went in #2003.
    pub async fn fetch_prs_snapshot(&self) -> Result<FetchedList, ClientError> {
        self.fetch_prs_snapshot_with_budget(SEARCH_BUDGET).await
    }

    pub async fn fetch_prs_snapshot_with_budget(
        &self,
        budget: std::time::Duration,
    ) -> Result<FetchedList, ClientError> {
        let started = std::time::Instant::now();
        let v = self.search_with_budget(AUTHORED_OPEN, budget).await?;
        if let Some(viewer) = map_viewer(&v).filter(|viewer| !viewer.is_empty()) {
            self.persist_verified_viewer(&viewer).await;
            let _ = self.viewer.set(viewer);
        }
        // How long GitHub took, and what it was asked for. A slow
        // response is the leading indicator of the timeout that follows,
        // and neither was recorded anywhere. Counts and timings only --
        // never repository names or titles.
        let elapsed = started.elapsed();
        if elapsed > std::time::Duration::from_secs(5) {
            crate::log_dedup::log_while!(
                warn,
                "github.slow_query",
                "the pull request query took {:.1}s",
                elapsed.as_secs_f32()
            );
        } else {
            crate::log_dedup::log_cleared!(
                "github.slow_query",
                "the pull request query is fast again"
            );
        }
        // Warn before the budget is actually gone, so the user learns
        // about it from a message rather than from a wall of failures.
        if let Some((remaining, reset)) = map_rate_limit(&v) {
            if remaining < 500 {
                crate::log_dedup::log_while!(
                    warn,
                    "github.rate_limit_low",
                    "GitHub rate limit low: {remaining} remaining, resets at {reset}"
                );
            } else {
                crate::log_dedup::log_cleared!(
                    "github.rate_limit_low",
                    "GitHub rate limit recovered"
                );
            }
            // And FEED the stats gate, which had no source of truth at all
            // (#843). This is the poll loop's own read -- it runs every
            // 60-120s whether or not a stats page is open, so it is the only
            // thing in the app that knows the budget is low BEFORE a load
            // starts. `Budget::permits` was structurally always-true without
            // it, because every gate constructs a fresh accumulator
            // immediately before checking it.
            //
            // The one number, two consumers: the warning threshold here and
            // `budget::RESERVE` are deliberately the same 500
            // (`the_reserve_matches_the_existing_low_budget_warning` pins
            // that), so the user cannot get a warning from one and a refusal
            // from the other at different moments.
            crate::github::budget::note_remaining(remaining);
        }
        Ok(self.owned_list_evidence(&v, map_search(&v)))
    }
}

/// How many fields GitHub refused on this response.
///
/// The same reading `refused_fields` does, exported for the stats layer:
/// its `Outcome` carries the count so a partial total says so, and that
/// is one of the things #824 item 8 requires.
pub fn refused_fields_of(v: &serde_json::Value) -> usize {
    refused_fields(v)
}

/// Direct-node errors use [checking, field, ...]. Preserve their readiness
/// qualification before the ordinary transport discards provider error paths.
fn mark_list_readiness_errors(data: &mut serde_json::Value, errors: &[serde_json::Value]) {
    crate::inventory::mark_readiness_errors(data, errors);
    if data.get("checking").is_none() {
        return;
    }
    let mut normalized = json!({"authored":{"nodes":[data["checking"].clone()]}});
    let remapped: Vec<_> = errors
        .iter()
        .map(|error| {
            let mut error = error.clone();
            if let Some(path) = error["path"].as_array_mut() {
                if path.first().and_then(|p| p.as_str()) == Some("checking") {
                    path.splice(0..1, [json!("authored"), json!("nodes"), json!(0)]);
                }
            }
            error
        })
        .collect();
    crate::inventory::mark_readiness_errors(&mut normalized, &remapped);
    data["checking"] = normalized["authored"]["nodes"][0].clone();
    if normalized["__readiness_unknown"] == true {
        data["__readiness_unknown"] = true.into();
    }
}

/// See `GitHubClient::graphql_partial_ok`. A free function so the
/// concurrent history chunks, which own a cloned `Octocrab` inside a
/// spawned task, get the same partial-success handling.
#[cfg(test)]
async fn graphql_partial_ok(
    octocrab: &Octocrab,
    body: &serde_json::Value,
) -> Result<serde_json::Value, ClientError> {
    graphql_with_transport(
        octocrab,
        body,
        &super::read_transport::ReadTransport::default(),
        super::admission::ReadContext::new(super::admission::ReadClass::Foreground, SEARCH_BUDGET),
    )
    .await
}

async fn graphql_with_transport(
    octocrab: &Octocrab,
    body: &serde_json::Value,
    transport: &super::read_transport::ReadTransport,
    context: super::admission::ReadContext,
) -> Result<serde_json::Value, ClientError> {
    let raw = transport.post_with(octocrab, body, context).await?;

    let errors = raw.get("errors").and_then(|e| e.as_array());
    let data = raw.get("data").filter(|d| !d.is_null());

    match (data, errors) {
        (Some(d), Some(errs)) if !errs.is_empty() => {
            // Keeping `data` is right -- one repository's failed resolver
            // must not blank the whole list. Throwing the errors away was
            // not: this is exactly the shape of a FORBIDDEN or SAML-SSO
            // problem (HTTP 200, partial data, an org silently missing),
            // and the result was a short list under a green "Up to date"
            // with nothing in the log either.
            //
            // Logged by TYPE and count, never by repository name: this is
            // a public repo and the privacy rule applies to logs too.
            let types: Vec<&str> = errs
                .iter()
                .filter_map(|e| e.get("type").and_then(|t| t.as_str()))
                .collect();
            // The types repeat -- 124 errors is usually one cause, not
            // 124 -- so report the distinct set and a count rather than
            // printing the same string a hundred times.
            let mut distinct: Vec<&str> = types.clone();
            distinct.sort_unstable();
            distinct.dedup();
            // One EXAMPLE message, not just the types. Diagnosing this
            // stalled for days because the log recorded
            // "RESOURCE_LIMITS_EXCEEDED" 124 times and never the text,
            // which is where GitHub says WHICH limit and often which
            // field. One is enough -- they repeat -- and it is capped so
            // a long message cannot flood the log.
            //
            // GitHub's own words, and it does not name repositories in
            // them; the privacy rule still holds for everything the app
            // writes itself.
            let example: String = errs
                .first()
                .and_then(|e| e.get("message"))
                .and_then(|m| m.as_str())
                .unwrap_or("")
                .chars()
                .take(200)
                .collect();
            crate::log_dedup::log_while!(
                warn,
                "github.graphql_partial_errors",
                "GraphQL returned {} error(s) alongside usable data; \
                 some results may be missing. Types: {:?}. Example: {}",
                errs.len(),
                distinct,
                example
            );

            // RESOURCE_LIMITS_EXCEEDED on an SSO-protected org is not a
            // rate limit and not a timeout: the token resolves the node
            // and is then refused the fields. It arrives as HTTP 200
            // with partial data, so nothing else in the app treats it as
            // a failure -- the user sees a short or empty list under a
            // green status bar and no explanation.
            //
            // Surfaced rather than only logged, because it is the one
            // error here the user can actually fix, and the fix is not
            // guessable: `gh auth login` again and authorise the token
            // for the organisation.
            // NOT an error. v3.2.5 escalated this to one, which broke
            // the rule stated three comments above -- "one repository's
            // failed resolver must not blank the whole list" -- and did
            // exactly that: a user who had been seeing a partial review
            // queue started seeing nothing at all.
            //
            // GitHub returned usable data alongside the complaint, and a
            // short list beats an empty one. The count is carried out to
            // the UI separately so the shortfall is VISIBLE rather than
            // silent, which was the real problem the escalation was
            // trying to solve.
            if types.contains(&"RESOURCE_LIMITS_EXCEEDED") {
                REFUSED_FIELDS.store(errs.len(), std::sync::atomic::Ordering::Relaxed);
                // Also on the response, so a caller can read the count
                // for the request it actually made.
                let mut d = d.clone();
                mark_list_readiness_errors(&mut d, errs);
                super::detail_checks::mark_errors(&mut d, errs);
                mark_queue_cursor_error(&mut d, errs);
                if let Some(obj) = d.as_object_mut() {
                    obj.insert("__refused".into(), errs.len().into());
                }
                return Ok(d);
            }

            // Background page coverage must not turn a partial resolver
            // response into a complete receipt merely because the remaining
            // fields look well formed (#1626). Separate from the existing
            // permission-refusal count so other callers keep their messaging.
            let mut data = d.clone();
            mark_list_readiness_errors(&mut data, errs);
            super::detail_checks::mark_errors(&mut data, errs);
            mark_queue_cursor_error(&mut data, errs);
            if let Some(obj) = data.as_object_mut() {
                obj.insert("__partial_errors".into(), errs.len().into());
            }
            Ok(data)
        }
        (Some(d), _) => Ok(d.clone()),
        (None, Some(errs)) if !errs.is_empty() => {
            let msg = errs
                .iter()
                .filter_map(|e| e.get("message").and_then(|m| m.as_str()))
                .collect::<Vec<_>>()
                .join("; ");
            // Name the condition rather than leaving a generic failure the
            // user cannot tell from a network problem or a bad token.
            if msg.to_lowercase().contains("rate limit") {
                return Err(ClientError::RateLimited(msg));
            }
            // The OTHER shape a refused token arrives in, and the only
            // one the old banner regex ever caught: GitHub answers 200
            // with `data: null` and "Bad credentials" in the errors
            // array rather than an HTTP 401. Both are the same condition
            // with the same remedy, so both produce the same variant --
            // the point of typing it is that the consumer stops caring
            // which shape it came in.
            //
            // This one IS a string test, and it is here rather than in
            // the UI for the reason `RateLimited` above is: it is the
            // point the condition is first known, GitHub's body is the
            // only evidence that exists at this shape, and it is decided
            // once rather than re-derived at every consumer.
            if graphql_bad_credentials(&msg) {
                return Err(ClientError::TokenRejected { said: msg });
            }
            Err(ClientError::Graphql(if msg.is_empty() {
                "GraphQL request failed".to_string()
            } else {
                msg
            }))
        }
        (None, _) => Err(ClientError::Graphql(
            "GraphQL response contained no data".to_string(),
        )),
    }
}

#[cfg(test)]
mod tests {
    fn checking_node(number: u64) -> serde_json::Value {
        let raw: serde_json::Value =
            serde_json::from_str(include_str!("../../tests/fixtures/search.json")).unwrap();
        let mut node = raw["authored"]["nodes"][0].clone();
        node["id"] = format!("id-{number}").into();
        node["number"] = number.into();
        node["headRefOid"] = "head".into();
        node["state"] = "OPEN".into();
        node
    }
    fn checking_rows(numbers: &[u64]) -> Vec<PullRequest> {
        let nodes: Vec<_> = numbers
            .iter()
            .map(|n| {
                let mut node = checking_node(*n);
                node["mergeable"] = "UNKNOWN".into();
                node
            })
            .collect();
        map_search(&json!({"authored":{"nodes":nodes}}))
    }
    async fn checking_client(server: &MockServer) -> GitHubClient {
        // Match production auth::build_client: the metered transport owns retries.
        let client = GitHubClient::new(
            Octocrab::builder()
                .base_uri(server.uri())
                .unwrap()
                .personal_token("synthetic")
                .add_retry_config(octocrab::service::middleware::retry::RetryConfig::None)
                .build()
                .unwrap(),
        );
        Mock::given(method("POST"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(json!({"data":{"viewer":{"login":"fixture"}}})),
            )
            .mount(server)
            .await;
        client.fetch_viewer().await.unwrap();
        server.reset().await;
        client
    }
    #[tokio::test]
    async fn checking_selection_caps_and_deduplicates_actual_direct_requests() {
        let server = MockServer::start().await;
        let client = checking_client(&server).await;
        Mock::given(method("POST"))
            .respond_with(|request: &wiremock::Request| {
                let body: serde_json::Value = serde_json::from_slice(&request.body).unwrap();
                let id = body["variables"]["id"].as_str().unwrap();
                let number = id.strip_prefix("id-").unwrap().parse().unwrap();
                assert!(!body["query"].as_str().unwrap().contains("search("));
                ResponseTemplate::new(200).set_body_json(
                    json!({"data":{"viewer":{"login":"fixture"},"checking":checking_node(number)}}),
                )
            })
            .mount(&server)
            .await;
        let mut rows = checking_rows(&[5, 3, 2, 1, 3, 4]);
        rows[0].head_oid.clear();
        let targets = checking_targets(&rows);
        assert_eq!(
            targets
                .iter()
                .map(|t| t.identity.number)
                .collect::<Vec<_>>(),
            [1, 2, 3]
        );
        let result = client
            .fetch_checking(&targets, "fixture", std::time::Duration::from_secs(2))
            .await;
        assert_eq!(
            result.iter().map(|r| r.number).collect::<Vec<_>>(),
            [1, 2, 3]
        );
        assert_eq!(server.received_requests().await.unwrap().len(), 3);
    }
    #[tokio::test]
    async fn checking_partial_success_survives_timeout_and_retry_uses_shared_allowance() {
        for timeout in [true, false] {
            let server = MockServer::start().await;
            let client = checking_client(&server).await;
            let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let counted = calls.clone();
            Mock::given(method("POST")).respond_with(move |_: &wiremock::Request| {
                let call = counted.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                if call == 0 {
                    ResponseTemplate::new(200).set_body_json(json!({"data":{"viewer":{"login":"fixture"},"checking":checking_node(1)}}))
                } else if timeout {
                    ResponseTemplate::new(200).set_delay(std::time::Duration::from_secs(2))
                        .set_body_json(json!({"data":{"viewer":{"login":"fixture"},"checking":checking_node(2)}}))
                } else { ResponseTemplate::new(502) }
            }).mount(&server).await;
            let budget = if timeout {
                std::time::Duration::from_millis(150)
            } else {
                std::time::Duration::from_secs(3)
            };
            let result = client
                .fetch_checking(
                    &checking_targets(&checking_rows(&[1, 2, 3])),
                    "fixture",
                    budget,
                )
                .await;
            assert_eq!(result.iter().map(|r| r.number).collect::<Vec<_>>(), [1]);
            assert_eq!(
                calls.load(std::sync::atomic::Ordering::Relaxed),
                if timeout { 2 } else { 3 }
            );
        }
    }
    #[tokio::test]
    async fn checking_unreadable_wrong_owner_head_identity_and_terminal_rows_supply_no_observation()
    {
        for defect in [
            "owner",
            "head",
            "id",
            "number",
            "repo",
            "terminal",
            "missing",
            "malformed",
        ] {
            let server = MockServer::start().await;
            let client = checking_client(&server).await;
            let mut node = checking_node(1);
            let owner = if defect == "owner" {
                "other"
            } else {
                "fixture"
            };
            match defect {
                "head" => node["headRefOid"] = "new-head".into(),
                "id" => node["id"] = "replacement".into(),
                "number" => node["number"] = 9.into(),
                "repo" => node["repository"]["nameWithOwner"] = "different/repo".into(),
                "terminal" => node["state"] = "MERGED".into(),
                "missing" => node = serde_json::Value::Null,
                "malformed" => node["title"] = serde_json::Value::Null,
                _ => {}
            }
            Mock::given(method("POST"))
                .respond_with(
                    ResponseTemplate::new(200)
                        .set_body_json(json!({"data":{"viewer":{"login":owner},"checking":node}})),
                )
                .mount(&server)
                .await;
            let result = client
                .fetch_checking(
                    &checking_targets(&checking_rows(&[1])),
                    "fixture",
                    std::time::Duration::from_secs(2),
                )
                .await;
            assert!(result.is_empty(), "{defect}");
            assert_eq!(server.received_requests().await.unwrap().len(), 1);
        }
    }
    #[tokio::test]
    async fn checking_direct_resolver_error_preserves_unknown_readiness() {
        let server = MockServer::start().await;
        let client = checking_client(&server).await;
        let mut node = checking_node(1);
        node["reviewDecision"] = serde_json::Value::Null;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "data":{"viewer":{"login":"fixture"},"checking":node},
                "errors":[{"path":["checking","reviewDecision"],"type":"FORBIDDEN"}]
            })))
            .mount(&server)
            .await;
        let result = client
            .fetch_checking(
                &checking_targets(&checking_rows(&[1])),
                "fixture",
                std::time::Duration::from_secs(2),
            )
            .await;
        assert_eq!(result.len(), 1);
        assert!(result[0]
            .observation
            .as_ref()
            .unwrap()
            .unknown_fields
            .contains(&crate::inventory::ReadinessField::Review));
    }

    /// #744: a pull request returned by two pages must appear once.
    ///
    /// Offset cursors index a live list, so an item entering mid-fetch
    /// shifts the boundary and hands the same node to two pages. The
    /// merge used to keep both.
    #[test]
    fn conflicting_page_counts_do_not_authorize_removal() {
        let response = json!({"authored": {"nodes": [], "issueCount": 0},
            "headstate_paging": {"count_conflict": true, "truest_total": 0}});
        let result = list_evidence(&response, vec![]);
        assert_eq!(result.total, None);
        assert_eq!(
            result.coverage,
            crate::store::source_cache::Coverage::Partial { total: None }
        );
    }

    #[test]
    fn resolver_errors_never_prove_complete_inventory() {
        let response = json!({"authored": {"nodes": [], "issueCount": 0}, "__partial_errors": 1});
        assert_eq!(
            list_evidence(&response, vec![]).coverage,
            crate::store::source_cache::Coverage::Partial { total: Some(0) }
        );
    }

    #[test]
    fn source_coverage_distinguishes_missing_totals_from_measured_zero() {
        use crate::store::source_cache::Coverage;
        let missing = json!({"authored": {"nodes": []}});
        let result = list_evidence(&missing, vec![]);
        assert_eq!(result.total, None);
        assert_eq!(result.coverage, Coverage::Unknown);
        let empty = json!({"authored": {"nodes": [], "issueCount": 0}});
        let result = list_evidence(&empty, vec![]);
        assert_eq!(result.total, Some(0));
        assert_eq!(result.coverage, Coverage::Complete);
    }

    #[test]
    fn source_coverage_retains_refusals_failed_pages_and_unknown_page_counts() {
        use crate::store::source_cache::Coverage;
        for response in [
            json!({"authored": {"nodes": [], "issueCount": 0}, "__refused": 1}),
            json!({"authored": {"nodes": [], "issueCount": 0}, "headstate_paging": {"failed_pages": 1}}),
            json!({"authored": {"nodes": [null], "issueCount": 0}}),
        ] {
            assert_eq!(
                list_evidence(&response, vec![]).coverage,
                Coverage::Partial { total: Some(0) }
            );
        }
        assert_eq!(
            list_evidence(&json!({"authored": {"nodes": []}, "__refused": 1}), vec![]).coverage,
            Coverage::Partial { total: None }
        );
        assert_eq!(
            list_evidence(
                &json!({"authored": {"nodes": [], "issueCount": 0},
            "headstate_paging": {"count_unknown": true}}),
                vec![]
            )
            .coverage,
            Coverage::Unknown
        );
    }

    #[test]
    fn a_node_returned_by_two_pages_appears_once() {
        let mut merged = serde_json::json!({
            "authored": { "nodes": [
                {"id": "PR_1", "title": "first"},
                {"id": "PR_2", "title": "second"},
                {"id": "PR_1", "title": "first"},
            ]}
        });
        super::dedupe_nodes(&mut merged);
        let nodes = merged["authored"]["nodes"].as_array().unwrap();
        assert_eq!(nodes.len(), 2, "the duplicate is dropped: {nodes:?}");
        // ORDER preserved, and the FIRST occurrence kept: the list is
        // sorted by the search, and keeping the later copy would move a
        // pull request down the page for no reason the user can see.
        assert_eq!(nodes[0]["id"], "PR_1");
        assert_eq!(nodes[1]["id"], "PR_2");
    }

    /// A node with no id cannot be compared. Keeping it risks a visible
    /// duplicate; dropping it loses a pull request silently, which is
    /// worse.
    #[test]
    fn nodes_without_an_id_are_kept() {
        let mut merged = serde_json::json!({
            "authored": { "nodes": [{"title": "a"}, {"title": "b"}] }
        });
        super::dedupe_nodes(&mut merged);
        assert_eq!(merged["authored"]["nodes"].as_array().unwrap().len(), 2);
    }

    /// A response with no nodes array at all must not panic.
    #[test]
    fn dedupe_tolerates_a_missing_nodes_array() {
        let mut merged = serde_json::json!({"authored": {}});
        super::dedupe_nodes(&mut merged);
        let mut empty = serde_json::json!({});
        super::dedupe_nodes(&mut empty);
    }

    /// #744: one item per boundary is ordinary drift, and a lost page is
    /// a whole page.
    #[test]
    fn expected_drift_allows_one_item_per_boundary() {
        // Single page: no boundary, so nothing is expected to go
        // missing and any shortfall is real.
        assert_eq!(super::expected_drift(0, 0), 0);
        // Two pages, one boundary: the 59-of-79 case from the log.
        assert_eq!(super::expected_drift(1, 0), 1);
        assert_eq!(super::expected_drift(3, 0), 3);
        // A failed page is a whole page missing, on top of drift.
        assert_eq!(super::expected_drift(1, 1), 1 + u64::from(super::PAGE_SIZE));
    }

    /// Serialises the tests that assert an exact `REFUSED_FIELDS` value.
    ///
    /// It is ONE process-global counter and five tests each reset it and
    /// then assert a specific number, so under `--test-threads=8`
    /// whichever pair interleaves loses. CI runs the suite in a loop as
    /// a race check, which is where it surfaced.
    ///
    /// `tokio::sync::Mutex`, not `std::sync::Mutex`: these are
    /// `#[tokio::test]`s and the window that needs protecting contains
    /// the `.await` on the mock server. Holding a std guard across an
    /// await is a deadlock on a multi-threaded runtime, and clippy
    /// rejects it -- which is how the first attempt at this failed.
    ///
    /// The global itself is the real defect; this makes the existing
    /// assertions honest without weakening them. Making the counter
    /// injectable is the better fix and a larger change.
    async fn refused_fields_lock() -> tokio::sync::MutexGuard<'static, ()> {
        static LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
        LOCK.lock().await
    }

    use super::super::mutate::ReviewVerdict;
    use super::*;
    use wiremock::matchers::{body_string_contains, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    /// The authored list's rows, read through `fetch_prs_snapshot`: the
    /// same search and mapping the removed `fetch_prs` ran (#1998), so
    /// these transport tests keep exercising it.
    async fn authored(client: &GitHubClient) -> Result<Vec<PullRequest>, ClientError> {
        client.fetch_prs_snapshot().await.map(|list| list.prs)
    }

    async fn client_for(server: &MockServer) -> GitHubClient {
        let oc = octocrab::Octocrab::builder()
            .base_uri(server.uri())
            .unwrap()
            .personal_token("test-token".to_string())
            .build()
            .unwrap();
        GitHubClient::new(oc)
    }

    /// #2125: a refusal reaches the user in GitHub's words, not as the name
    /// of octocrab's error variant, and without its documentation links.
    #[tokio::test]
    async fn a_refusal_says_what_github_said() {
        use wiremock::matchers::method;
        use wiremock::{Mock, ResponseTemplate};
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(|request: &wiremock::Request| {
                if request.url.path().ends_with("/rerun-failed-jobs") {
                    ResponseTemplate::new(403).set_body_json(json!({
                        "message": "This workflow run cannot be retried",
                        "documentation_url": "https://docs.github.com/rest"
                    }))
                } else {
                    ResponseTemplate::new(422).set_body_json(json!({
                        "message": "Validation Failed",
                        "errors": [{ "message": "No commits between main and feature" }],
                        "documentation_url": "https://docs.github.com/rest"
                    }))
                }
            })
            .mount(&server)
            .await;
        let client = client_for(&server).await;
        let rerun = client
            .rerun_failed_jobs("octocat/hello-world", 1)
            .await
            .unwrap_err()
            .to_string();
        assert!(
            rerun.contains("This workflow run cannot be retried"),
            "{rerun}"
        );
        let open = client
            .create_pull_request("octocat/hello-world", "feature", "main", "t", "b")
            .await
            .unwrap_err()
            .to_string();
        assert!(
            open.contains("Validation Failed: No commits between main and feature"),
            "{open}"
        );
        for said in [rerun, open] {
            assert!(!said.contains("docs.github.com"), "{said}");
        }
    }

    #[tokio::test]
    async fn first_attempt_observer_survives_child_context_and_retries_without_leaking() {
        use super::super::admission::{FirstAttempt, ReadClass, ReadContext};
        use std::sync::atomic::{AtomicUsize, Ordering};
        let server = MockServer::start().await;
        let observed = Arc::new(AtomicUsize::new(0));
        let count = observed.clone();
        let requests = Arc::new(AtomicUsize::new(0));
        let calls = requests.clone();
        Mock::given(method("GET"))
            .respond_with(move |_: &wiremock::Request| {
                assert_eq!(count.load(Ordering::SeqCst), 1, "observation precedes HTTP");
                if calls.fetch_add(1, Ordering::SeqCst) == 0 {
                    ResponseTemplate::new(503).set_body_json(json!({"message":"retry"}))
                } else {
                    ResponseTemplate::new(200).set_body_json(json!([]))
                }
            })
            .mount(&server)
            .await;
        let client = client_for(&server).await;
        let mut context = ReadContext::new(ReadClass::Advisory, std::time::Duration::from_secs(5));
        let paired = crate::remote::context::DispatchContext::paired_for_test();
        context.advisory_context = Some(paired.clone());
        let count = observed.clone();
        context.first_attempt = Some(FirstAttempt::new(move || {
            count.fetch_add(1, Ordering::SeqCst);
        }));
        let operation = client.with_read_context(context);
        let child = operation.with_read_context(ReadContext::new(
            ReadClass::Advisory,
            std::time::Duration::from_secs(5),
        ));
        let row_observed = Arc::new(AtomicUsize::new(0));
        let row_count = row_observed.clone();
        let child = child.with_first_attempt(move || {
            row_count.fetch_add(1, Ordering::SeqCst);
        });
        assert_eq!(
            child
                .read_context()
                .advisory_context
                .as_ref()
                .unwrap()
                .principal(),
            paired.principal()
        );
        child
            .rest_get("/first-stage", &client.request_budget())
            .await
            .unwrap();
        operation
            .rest_get("/second-stage", &client.request_budget())
            .await
            .unwrap();
        assert_eq!(
            requests.load(Ordering::SeqCst),
            3,
            "retry and second stage both dispatched"
        );
        assert_eq!(observed.load(Ordering::SeqCst), 1);
        assert_eq!(
            row_observed.load(Ordering::SeqCst),
            1,
            "row observation composes with parent across retries"
        );
        let desktop =
            client.with_advisory_context(crate::remote::context::DispatchContext::desktop());
        assert!(
            matches!(
                desktop
                    .rest_get("/late-desktop", &client.request_budget())
                    .await,
                Err(ClientError::NotDispatched(_))
            ),
            "new principal does not borrow the paired leader's remaining discovery credit"
        );
        assert_eq!(requests.load(Ordering::SeqCst), 3);
        assert!(client.read_context().advisory_context.is_none());
        assert!(
            client.read_context().first_attempt.is_none(),
            "managed client must not retain a row observer"
        );
    }

    #[tokio::test]
    async fn verified_credential_survives_offline_restart_without_hydrating_live_viewer() {
        use crate::store::{source_cache::*, CachedList};
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(json!({"data":{"viewer":{"login":"alice"}}})),
            )
            .expect(1)
            .mount(&server)
            .await;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("cache.db");
        let conn = crate::store::open_db(&path).unwrap();
        save_owned_source_snapshot(
            &conn,
            &Default::default(),
            CachedList::Authored,
            &[],
            &Coverage::Complete,
            Some("alice"),
        )
        .unwrap();
        let client = client_for(&server)
            .await
            .with_credential("fixture-token-a", path.clone());
        assert!(matches!(
            load_qualified_snapshot(
                &conn,
                &Default::default(),
                CachedList::Authored,
                None,
                client.credential_binding()
            )
            .unwrap()
            .snapshot
            .data,
            SnapshotData::Withheld { .. }
        ));
        assert_eq!(client.fetch_viewer().await.unwrap(), "alice");
        let restarted = client_for(&server)
            .await
            .with_credential("fixture-token-a", path.clone());
        assert_eq!(restarted.known_viewer(), None);
        let saved = load_qualified_snapshot(
            &conn,
            &Default::default(),
            CachedList::Authored,
            restarted.known_viewer(),
            restarted.credential_binding(),
        )
        .unwrap();
        assert!(matches!(saved.ownership, Ownership::CredentialBound { .. }));
        assert!(matches!(
            saved.snapshot.data,
            SnapshotData::Available { .. }
        ));
        assert_eq!(restarted.known_viewer(), None);
        let changed = client_for(&server)
            .await
            .with_credential("fixture-token-b", path);
        assert!(matches!(
            load_qualified_snapshot(
                &conn,
                &Default::default(),
                CachedList::Authored,
                None,
                changed.credential_binding()
            )
            .unwrap()
            .snapshot
            .data,
            SnapshotData::Withheld { .. }
        ));
        let wire = serde_json::to_string(&saved).unwrap();
        assert!(!wire.contains("fixture-token"));
        assert!(!wire.contains(restarted.credential_binding().unwrap()));
    }

    #[tokio::test]
    async fn credential_binding_persistence_respects_viewer_deadline() {
        use std::time::{Duration, Instant};

        struct HeldWriter {
            release: Option<std::sync::mpsc::Sender<()>>,
            thread: Option<std::thread::JoinHandle<()>>,
        }
        impl HeldWriter {
            fn finish(mut self) {
                drop(self.release.take());
                self.thread.take().unwrap().join().unwrap();
            }
        }
        impl Drop for HeldWriter {
            fn drop(&mut self) {
                // Channel closure releases the transaction even on assertion panic.
                drop(self.release.take());
                if let Some(thread) = self.thread.take() {
                    let _ = thread.join();
                }
            }
        }

        let scenario = async {
            let artifact =
                std::env::var_os("HEADSTATE_CREDENTIAL_PROBE_DIR").map(std::path::PathBuf::from);
            let temporary = tempfile::tempdir().unwrap();
            let root = artifact.as_deref().unwrap_or_else(|| temporary.path());
            std::fs::create_dir_all(root).unwrap();
            let mut observations = Vec::new();
            for metered in [false, true] {
                for existing in [false, true] {
                    let server = MockServer::start().await;
                    Mock::given(method("POST"))
                        .respond_with(
                            ResponseTemplate::new(200)
                                // Deliberately longer than the isolated persistence
                                // budget: network readiness is not a 50ms promise (#1778).
                                .set_delay(Duration::from_millis(100))
                                .set_body_json(
                                    json!({"data":{"viewer":{"login":"synthetic-viewer"}}}),
                                ),
                        )
                        .expect(1)
                        .mount(&server)
                        .await;
                    let path = root.join(format!("binding-{metered}-{existing}.db"));
                    let conn = crate::store::open_db(&path).unwrap();
                    let client = client_for(&server)
                        .await
                        .with_credential("synthetic-binding-probe", path.clone());
                    if existing {
                        crate::store::source_cache::save_verified_binding(
                            &conn,
                            client.credential_binding().unwrap(),
                            "synthetic-viewer",
                        )
                        .unwrap();
                    }
                    drop(conn);
                    let (ready_tx, ready_rx) = tokio::sync::oneshot::channel();
                    let (release_tx, release_rx) = std::sync::mpsc::channel();
                    let writer_path = path.clone();
                    let writer = HeldWriter {
                        release: Some(release_tx),
                        thread: Some(std::thread::spawn(move || {
                            let conn = crate::store::open_db(&writer_path).unwrap();
                            conn.execute_batch("BEGIN IMMEDIATE").unwrap();
                            let _ = ready_tx.send(());
                            assert_ne!(
                                release_rx.recv_timeout(Duration::from_secs(30)),
                                Err(std::sync::mpsc::RecvTimeoutError::Timeout),
                                "fixture writer was never released"
                            );
                            conn.execute_batch("ROLLBACK").unwrap();
                        })),
                    };
                    ready_rx.await.unwrap();

                    // Both public paths must return verified HTTP data while a
                    // writer remains held. Use their normal transport budget.
                    let network_started = Instant::now();
                    let result = if metered {
                        client
                            .fetch_viewer_metered(&crate::github::budget::Budget::new())
                            .await
                    } else {
                        client.fetch_viewer().await
                    };
                    let network_elapsed = network_started.elapsed().as_millis();
                    assert_eq!(result.as_ref().unwrap(), "synthetic-viewer");

                    // Now measure only persistence under the short deadline,
                    // with no HTTP or writer-release race inside that budget.
                    let started = Instant::now();
                    let timer = tokio::spawn(async move {
                        tokio::time::sleep(Duration::from_millis(20)).await;
                        started.elapsed().as_millis()
                    });
                    let short =
                        client.with_read_context(super::super::admission::ReadContext::new(
                            super::super::admission::ReadClass::Foreground,
                            Duration::from_millis(50),
                        ));
                    short.persist_verified_viewer("synthetic-viewer").await;
                    let elapsed = started.elapsed().as_millis();
                    let timer_elapsed = timer.await.unwrap();
                    writer.finish();
                    let persistence = client.credential.as_ref().unwrap().persistence.clone();
                    // A running or cancelled blocking job must retire before
                    // checking for a late write, not after the assertion.
                    drop(persistence.acquire().await.unwrap());
                    let conn = crate::store::open_db(&path).unwrap();
                    let saved: i64 = conn
                        .query_row("SELECT count(*) FROM snapshot_credentials", [], |r| {
                            r.get(0)
                        })
                        .unwrap();
                    assert_eq!(
                        saved,
                        i64::from(existing),
                        "a contended save must not publish after its caller retires"
                    );

                    if !metered {
                        assert_eq!(client.fetch_viewer().await.unwrap(), "synthetic-viewer");
                        let recovered: i64 = conn
                            .query_row("SELECT count(*) FROM snapshot_credentials", [], |r| {
                                r.get(0)
                            })
                            .unwrap();
                        assert_eq!(
                            recovered, 1,
                            "normal cached viewer call retries a refused save without new HTTP"
                        );
                    }
                    let receipts = server.received_requests().await.unwrap().len();
                    assert_eq!(receipts, 1);
                    observations.push(json!({"metered":metered,"alreadyBound":existing,
                            "networkElapsedMs":network_elapsed,"elapsedMs":elapsed,"timerMs":timer_elapsed,
                            "success":true,"providerReceipts":receipts,"bindingSaved":saved==1}));
                }
            }
            let evidence = serde_json::to_string_pretty(&observations).unwrap();
            println!("credential binding probe: {evidence}");
            if artifact.is_some() {
                std::fs::write(root.join("result.json"), &evidence).unwrap();
            }
        };
        tokio::time::timeout(Duration::from_secs(30), scenario)
            .await
            .expect("the synchronized persistence probe must finish within its fixture budget");
    }

    #[tokio::test]
    async fn credential_binding_cached_identity_does_not_overwrite_newer_verified_binding() {
        let server = MockServer::start().await;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("binding.db");
        let conn = crate::store::open_db(&path).unwrap();
        let client = client_for(&server)
            .await
            .with_credential("synthetic-token", path);
        Mock::given(method("POST"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(json!({"data":{"viewer":{"login":"synthetic-old-login"}}})),
            )
            .mount(&server)
            .await;
        assert_eq!(client.fetch_viewer().await.unwrap(), "synthetic-old-login");
        server.reset().await;
        Mock::given(method("POST"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(json!({"data":{"viewer":{"login":"synthetic-current-login"}}})),
            )
            .expect(1)
            .mount(&server)
            .await;
        assert_eq!(
            client
                .fetch_viewer_metered(&crate::github::budget::Budget::new())
                .await
                .unwrap(),
            "synthetic-current-login"
        );
        // This test preserves the existing cached-viewer semantics. A retry for
        // that older cache entry must not roll back newer durable verification.
        assert_eq!(client.fetch_viewer().await.unwrap(), "synthetic-old-login");
        let owner: String = conn
            .query_row("SELECT owner FROM snapshot_credentials", [], |r| r.get(0))
            .unwrap();
        assert_eq!(owner, "synthetic-current-login");
        assert_eq!(server.received_requests().await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn credential_binding_confirmed_save_does_not_reopen_database_on_cached_viewer() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(json!({"data":{"viewer":{"login":"synthetic-viewer"}}})),
            )
            .expect(1)
            .mount(&server)
            .await;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("binding.db");
        drop(crate::store::open_db(&path).unwrap());
        let client = client_for(&server)
            .await
            .with_credential("synthetic-token", path.clone());
        assert_eq!(client.fetch_viewer().await.unwrap(), "synthetic-viewer");
        // Preserve the DB under another name: any attempted reopen would recreate
        // the original path. A confirmed binding needs neither DB nor HTTP work.
        std::fs::rename(&path, dir.path().join("retained.db")).unwrap();
        for _ in 0..10 {
            assert_eq!(client.fetch_viewer().await.unwrap(), "synthetic-viewer");
        }
        assert!(!path.exists());
        assert_eq!(server.received_requests().await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn credential_binding_failed_save_keeps_durable_owner_and_cached_verified_viewer() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(json!({"data":{"viewer":{"login":"synthetic-viewer"}}})),
            )
            .expect(1)
            .mount(&server)
            .await;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("binding.db");
        let conn = crate::store::open_db(&path).unwrap();
        let client = client_for(&server)
            .await
            .with_credential("synthetic-token", path);
        crate::store::source_cache::save_verified_binding(
            &conn,
            client.credential_binding().unwrap(),
            "synthetic-previous",
        )
        .unwrap();
        conn.execute_batch("CREATE TRIGGER refuse_binding BEFORE UPDATE ON snapshot_credentials BEGIN SELECT RAISE(ABORT, 'synthetic failure'); END").unwrap();
        assert_eq!(client.fetch_viewer().await.unwrap(), "synthetic-viewer");
        assert_eq!(client.fetch_viewer().await.unwrap(), "synthetic-viewer");
        let owner: String = conn
            .query_row("SELECT owner FROM snapshot_credentials", [], |r| r.get(0))
            .unwrap();
        assert_eq!(owner, "synthetic-previous");
        assert_eq!(server.received_requests().await.unwrap().len(), 1);
    }

    #[test]
    fn credential_binding_queued_job_is_bounded_cancelled_and_never_publishes_late() {
        use futures_util::FutureExt;

        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .max_blocking_threads(1)
            .build()
            .unwrap();
        runtime.block_on(async {
            let scenario = async {
                let server = MockServer::start().await;
                let dir = tempfile::tempdir().unwrap();
                let path = dir.path().join("binding.db");
                let conn = crate::store::open_db(&path).unwrap();
                let client = client_for(&server)
                    .await
                    .with_credential("synthetic-old", path.clone());
                let gate = client.credential.as_ref().unwrap().persistence.clone();
                let (started_tx, started_rx) = tokio::sync::oneshot::channel();
                let (release_tx, release_rx) = std::sync::mpsc::channel();
                let blocker = tokio::task::spawn_blocking(move || {
                    started_tx.send(()).unwrap();
                    // Sender drop releases this worker on assertion panic; the real
                    // bound also prevents a paused-clock fixture from waiting forever.
                    assert_ne!(
                        release_rx.recv_timeout(std::time::Duration::from_secs(30)),
                        Err(std::sync::mpsc::RecvTimeoutError::Timeout),
                        "fixture worker was never released"
                    );
                });
                started_rx.await.unwrap();
                let pending_client = client.clone();
                let pending = tokio::spawn(async move {
                    pending_client
                        .persist_verified_viewer("synthetic-old-viewer")
                        .await;
                });
                while gate.available_permits() != 0 {
                    tokio::task::yield_now().await;
                }
                // All overlapping callers skip rather than enqueue another blocking job.
                for _ in 0..100 {
                    client.persist_verified_viewer("synthetic-old-viewer").await;
                    assert_eq!(gate.available_permits(), 0);
                }
                pending.abort();
                let _ = pending.await;
                release_tx.send(()).unwrap();
                blocker.await.unwrap();
                drop(gate.acquire().await.unwrap());
                let count: i64 = conn
                    .query_row("SELECT count(*) FROM snapshot_credentials", [], |r| {
                        r.get(0)
                    })
                    .unwrap();
                assert_eq!(
                    count, 0,
                    "aborted queued job cannot publish after its caller retires"
                );
                let (started_tx, started_rx) = tokio::sync::oneshot::channel();
                let (release_tx, release_rx) = std::sync::mpsc::channel();
                let blocker = tokio::task::spawn_blocking(move || {
                    started_tx.send(()).unwrap();
                    // Sender drop releases this worker on assertion panic; the real
                    // bound also prevents a paused-clock fixture from waiting forever.
                    assert_ne!(
                        release_rx.recv_timeout(std::time::Duration::from_secs(30)),
                        Err(std::sync::mpsc::RecvTimeoutError::Timeout),
                        "fixture worker was never released"
                    );
                });
                started_rx.await.unwrap();
                // HTTP and worker readiness are outside the virtual deadline.
                // This fresh binding is unconfirmed, so persistence must really queue.
                tokio::time::pause();
                let clock_start = tokio::time::Instant::now();
                let timer = tokio::time::sleep(std::time::Duration::from_millis(20));
                tokio::pin!(timer);
                let short = client.with_read_context(super::super::admission::ReadContext::new(
                    super::super::admission::ReadClass::Foreground,
                    std::time::Duration::from_millis(50),
                ));
                let pending = short.persist_verified_viewer("synthetic-old-viewer");
                tokio::pin!(pending);
                assert!(
                    pending.as_mut().now_or_never().is_none(),
                    "persistence must await its occupied worker"
                );
                assert_eq!(
                    gate.available_permits(),
                    0,
                    "the persistence job really queued"
                );
                // Poll borrowed pinned futures: no await can silently advance
                // virtual time beyond the deadline being tested (#1778).
                tokio::time::advance(std::time::Duration::from_millis(25)).await;
                assert!(
                    timer.as_mut().now_or_never().is_some(),
                    "the runtime timer must progress while persistence waits"
                );
                assert!(
                    pending.as_mut().now_or_never().is_none(),
                    "persistence must not return before its deadline"
                );
                tokio::time::advance(std::time::Duration::from_millis(35)).await;
                assert!(
                    pending.as_mut().now_or_never().is_some(),
                    "persistence must return once its 50ms deadline passes"
                );
                assert!(clock_start.elapsed() <= std::time::Duration::from_millis(60));
                tokio::time::resume();
                // The caller finished at its deadline with the worker still held.
                release_tx.send(()).unwrap();
                blocker.await.unwrap();
                drop(gate.acquire().await.unwrap());
                let count: i64 = conn
                    .query_row("SELECT count(*) FROM snapshot_credentials", [], |r| {
                        r.get(0)
                    })
                    .unwrap();
                assert_eq!(
                    count, 0,
                    "deadline also retires queued persistence without a late write"
                );
                let replacement = client_for(&server)
                    .await
                    .with_credential("synthetic-new", path);
                replacement
                    .persist_verified_viewer("synthetic-new-viewer")
                    .await;
                let rows: Vec<(String, String)> = conn
                    .prepare("SELECT binding,owner FROM snapshot_credentials")
                    .unwrap()
                    .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
                    .unwrap()
                    .map(Result::unwrap)
                    .collect();
                assert_eq!(
                    rows,
                    vec![(
                        replacement.credential_binding().unwrap().into(),
                        "synthetic-new-viewer".into()
                    )]
                );
                assert!(server.received_requests().await.unwrap().is_empty());
            };
            tokio::time::timeout(std::time::Duration::from_secs(30), scenario)
                .await
                .expect("the synchronized queued-persistence probe must finish");
        });
    }

    #[tokio::test]
    async fn cold_viewer_follower_scan_can_promote_shared_initializer() {
        use super::super::admission::{Bucket, LiveRead, ReadClass, ReadContext};
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(json!({"data":{"viewer":{"login":"fixture"}}})),
            )
            .expect(1)
            .mount(&server)
            .await;
        let client = client_for(&server).await;
        let mut context =
            ReadContext::new(ReadClass::Background, std::time::Duration::from_secs(3));
        let a = client
            .read_transport
            .admission
            .read(Bucket::Graphql, context.clone())
            .await
            .unwrap();
        let b = client
            .read_transport
            .admission
            .read(Bucket::Graphql, context.clone())
            .await
            .unwrap();
        let demand = Some(LiveRead {
            class: ReadClass::Background,
            deadline: context.deadline,
        });
        let (_leader_live, receiver) = tokio::sync::watch::channel(demand);
        context.live = Some(receiver);
        let background = client.with_scan_context(context.clone());
        let leader = background.fetch_viewer();
        tokio::pin!(leader);
        tokio::select! { biased;
            _ = &mut leader => panic!("background saturated"),
            _ = std::future::ready(()) => {}
        }
        let (follower_live, receiver) = tokio::sync::watch::channel(demand);
        context.live = Some(receiver);
        let joined = client.with_scan_context(context);
        let follower = joined.fetch_viewer();
        tokio::pin!(follower);
        tokio::select! { biased;
            _ = &mut follower => panic!("initializer is still queued"),
            _ = std::future::ready(()) => {}
        }
        follower_live.send_modify(|demand| demand.as_mut().unwrap().class = ReadClass::Foreground);
        let (first, second) = tokio::time::timeout(std::time::Duration::from_secs(1), async {
            tokio::join!(leader, follower)
        })
        .await
        .unwrap();
        assert_eq!(first.unwrap(), "fixture");
        assert_eq!(second.unwrap(), "fixture");
        assert_eq!(server.received_requests().await.unwrap().len(), 1);
        drop((a, b));
    }

    #[tokio::test]
    async fn cold_viewer_preserves_existing_scan_promotion() {
        use super::super::admission::{Bucket, LiveRead, ReadClass, ReadContext};
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(json!({"data":{"viewer":{"login":"fixture"}}})),
            )
            .expect(1)
            .mount(&server)
            .await;
        let client = client_for(&server).await;
        let mut context =
            ReadContext::new(ReadClass::Background, std::time::Duration::from_secs(3));
        let a = client
            .read_transport
            .admission
            .read(Bucket::Graphql, context.clone())
            .await
            .unwrap();
        let b = client
            .read_transport
            .admission
            .read(Bucket::Graphql, context.clone())
            .await
            .unwrap();
        let (live, receiver) = tokio::sync::watch::channel(Some(LiveRead {
            class: ReadClass::Background,
            deadline: context.deadline,
        }));
        context.live = Some(receiver);
        let background = client.with_scan_context(context);
        let leader = background.fetch_viewer();
        tokio::pin!(leader);
        tokio::select! { biased;
            _ = &mut leader => panic!("background saturated"),
            _ = std::future::ready(()) => {}
        }
        live.send_modify(|demand| demand.as_mut().unwrap().class = ReadClass::Foreground);
        assert_eq!(
            tokio::time::timeout(std::time::Duration::from_secs(1), leader)
                .await
                .unwrap()
                .unwrap(),
            "fixture"
        );
        drop((a, b));
    }

    #[tokio::test]
    async fn cancelled_viewer_joiner_restores_background_priority() {
        use super::super::admission::{Bucket, ReadClass, ReadContext};
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(json!({"data":{"viewer":{"login":"fixture"}}})),
            )
            .expect(1)
            .mount(&server)
            .await;
        let client = client_for(&server).await;
        let background = client.with_read_context(ReadContext::new(
            ReadClass::Background,
            std::time::Duration::from_secs(3),
        ));
        let a = client
            .read_transport
            .admission
            .read(Bucket::Graphql, background.read_context())
            .await
            .unwrap();
        let b = client
            .read_transport
            .admission
            .read(Bucket::Graphql, background.read_context())
            .await
            .unwrap();
        let c = client
            .read_transport
            .admission
            .read(Bucket::Graphql, client.read_context())
            .await
            .unwrap();
        let d = client
            .read_transport
            .admission
            .read(Bucket::Graphql, client.read_context())
            .await
            .unwrap();
        let leader = background.fetch_viewer();
        tokio::pin!(leader);
        tokio::select! { biased;
            _ = &mut leader => panic!("background saturated"),
            _ = std::future::ready(()) => {}
        }
        {
            let follower = client.fetch_viewer();
            tokio::pin!(follower);
            tokio::select! { biased;
                _ = &mut follower => panic!("total saturated"),
                _ = std::future::ready(()) => {}
            }
            tokio::select! { biased;
                _ = &mut leader => panic!("total saturated"),
                _ = std::future::ready(()) => {}
            }
        }
        drop((c, d));
        tokio::select! { biased;
            _ = &mut leader => panic!("cancelled foreground cannot promote background"),
            _ = std::future::ready(()) => {}
        }
        {
            let demand = client.viewer_demand.lock().unwrap();
            assert_eq!(demand.foreground, 0);
            assert!(!*demand.priority.borrow());
        }
        assert!(server.received_requests().await.unwrap().is_empty());
        drop((a, b));
        assert_eq!(leader.await.unwrap(), "fixture");
        // Independent immutable account owners cannot inherit the cached login.
        assert!(client_for(&server).await.viewer.get().is_none());
    }

    #[tokio::test]
    async fn cold_viewer_foreground_promotes_background_initializer() {
        use super::super::admission::{Bucket, ReadClass, ReadContext};
        for metered in [false, true] {
            let server = MockServer::start().await;
            Mock::given(method("POST"))
                .respond_with(
                    ResponseTemplate::new(200)
                        .set_body_json(json!({"data":{"viewer":{"login":"fixture"}}})),
                )
                .expect(1)
                .mount(&server)
                .await;
            let client = client_for(&server).await;
            let context =
                ReadContext::new(ReadClass::Background, std::time::Duration::from_secs(3));
            let held_a = client
                .read_transport
                .admission
                .read(Bucket::Graphql, context.clone())
                .await
                .unwrap();
            let held_b = client
                .read_transport
                .admission
                .read(Bucket::Graphql, context.clone())
                .await
                .unwrap();
            let background = client.with_read_context(context);
            let budget = crate::github::budget::Budget::seeded_for_test(100, 0);
            let leader = async {
                if metered {
                    background.stats_viewer_metered(&budget).await
                } else {
                    background.fetch_viewer().await
                }
            };
            tokio::pin!(leader);
            tokio::select! { biased;
                _ = &mut leader => panic!("background identity escaped saturation"),
                _ = std::future::ready(()) => {}
            }
            let foreground = client.with_read_context(ReadContext::new(
                ReadClass::Foreground,
                std::time::Duration::from_secs(1),
            ));
            let (bg, fg) = tokio::join!(leader, foreground.fetch_viewer());
            assert!(
                fg.is_ok(),
                "foreground cannot wait behind background admission: {fg:?}"
            );
            assert!(bg.is_ok());
            assert_eq!(server.received_requests().await.unwrap().len(), 1);
            drop((held_a, held_b));
        }
    }

    #[tokio::test]
    async fn short_viewer_waiter_cannot_outlive_its_own_deadline() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_delay(std::time::Duration::from_millis(100))
                    .set_body_json(json!({"data":{"viewer":{"login":"octocat"}}})),
            )
            .expect(1)
            .mount(&server)
            .await;
        let client = client_for(&server).await;
        let leader_client = client.clone();
        let leader = tokio::spawn(async move { leader_client.fetch_viewer().await });
        while server.received_requests().await.unwrap().is_empty() {
            tokio::task::yield_now().await;
        }
        let short = client.with_read_context(super::super::admission::ReadContext::new(
            super::super::admission::ReadClass::Background,
            std::time::Duration::from_millis(10),
        ));
        assert!(
            short.fetch_viewer().await.is_err(),
            "queued identity wait shares the caller deadline"
        );
        assert_eq!(leader.await.unwrap().unwrap(), "octocat");
        assert_eq!(client.fetch_viewer().await.unwrap(), "octocat");
    }

    #[tokio::test]
    async fn ordinary_viewer_coalesces_success_and_retries_failure() {
        let server = MockServer::start().await;
        let client = client_for(&server).await;
        Mock::given(method("POST"))
            .respond_with(
                ResponseTemplate::new(403).set_body_json(json!({"message":"synthetic refusal"})),
            )
            .expect(1)
            .mount(&server)
            .await;
        assert!(client.fetch_viewer().await.is_err());
        server.reset().await;
        Mock::given(method("POST"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_delay(std::time::Duration::from_millis(30))
                    .set_body_json(json!({"data":{"viewer":{"login":"octocat"}}})),
            )
            .expect(1)
            .mount(&server)
            .await;
        let (a, b) = tokio::join!(client.fetch_viewer(), client.fetch_viewer());
        assert_eq!(a.unwrap(), "octocat");
        assert_eq!(b.unwrap(), "octocat");
        assert_eq!(client.fetch_viewer().await.unwrap(), "octocat");
        assert_eq!(server.received_requests().await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn secondary_body_retry_deadline_is_shared_by_reads_and_writes() {
        use super::super::admission::Bucket;
        for mutation in [false, true] {
            for (status, retry, secondary) in [
                (200, Some("300"), true),
                (403, None, true),
                (403, None, false),
            ] {
                let server = MockServer::start().await;
                let message = if secondary {
                    "You have exceeded a secondary rate limit"
                } else {
                    "Resource not accessible by integration"
                };
                let body = if status == 200 {
                    json!({"errors":[{"message":message}]})
                } else {
                    json!({"message":message})
                };
                let mut response = ResponseTemplate::new(status).set_body_json(body);
                if let Some(retry) = retry {
                    response = response.insert_header("retry-after", retry);
                }
                Mock::given(method("POST"))
                    .respond_with(response)
                    .expect(1)
                    .mount(&server)
                    .await;
                let client = client_for(&server).await;
                let query = json!({"query":"synthetic"});
                if mutation {
                    assert!(client.graphql_mutation_inner(&query).await.is_err());
                } else {
                    assert!(client.stats_graphql(&query).await.is_err());
                }
                tokio::time::pause();
                if secondary {
                    assert!(client.stats_graphql(&query).await.is_err());
                    assert!(client
                        .rest_get("/synthetic", &client.request_budget())
                        .await
                        .is_err());
                    assert!(matches!(
                        client.graphql_mutation_inner(&query).await,
                        Err(ClientError::NotDispatched(_))
                    ));
                    assert!(matches!(
                        client.rest_post("/synthetic").await,
                        Err(ClientError::NotDispatched(_))
                    ));
                    tokio::time::advance(std::time::Duration::from_secs(if retry.is_some() {
                        299
                    } else {
                        59
                    }))
                    .await;
                    assert!(client.read_transport.admission.write(Bucket::Rest).is_err());
                    assert!(client
                        .read_transport
                        .admission
                        .write(Bucket::Graphql)
                        .is_err());
                    tokio::time::advance(std::time::Duration::from_secs(1)).await;
                    let probe = client.read_transport.admission.write(Bucket::Rest).unwrap();
                    assert!(client
                        .read_transport
                        .admission
                        .write(Bucket::Graphql)
                        .is_err());
                    drop(probe);
                } else {
                    assert!(client.read_transport.admission.write(Bucket::Rest).is_ok());
                    assert!(client
                        .read_transport
                        .admission
                        .write(Bucket::Graphql)
                        .is_ok());
                }
                assert_eq!(
                    server.received_requests().await.unwrap().len(),
                    1,
                    "blocked cross-protocol calls must not dispatch"
                );
                tokio::time::resume();
            }
        }
    }

    #[tokio::test]
    async fn stalled_write_bodies_keep_recovery_closed_after_cancellation() {
        use super::super::admission::Bucket;
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        for kind in 0..4 {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = listener.local_addr().unwrap();
            let (headers_tx, headers_rx) = tokio::sync::oneshot::channel();
            let server = tokio::spawn(async move {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut bytes = [0; 4096];
                let received = socket.read(&mut bytes).await.unwrap();
                assert!(received > 0, "the server must receive a real write");
                socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\nContent-Type: application/json\r\n\r\n{").await.unwrap();
                headers_tx.send(()).unwrap();
                std::future::pending::<()>().await;
            });
            let client = GitHubClient::new(
                Octocrab::builder()
                    .base_uri(format!("http://{address}"))
                    .unwrap()
                    .personal_token("synthetic")
                    .add_retry_config(octocrab::service::middleware::retry::RetryConfig::None)
                    .build()
                    .unwrap(),
            );
            client
                .read_transport
                .admission
                .limit(Bucket::Graphql, 1, true);
            tokio::time::pause();
            tokio::time::advance(std::time::Duration::from_secs(1)).await;
            tokio::time::resume();
            let worker_client = client.clone();
            let worker = tokio::spawn(async move {
                match kind {
                    0 => worker_client
                        .graphql_mutation_inner(&json!({"query":"mutation Synthetic {}"}))
                        .await
                        .map(|_| ()),
                    1 => worker_client
                        .rest_post_json("/synthetic", &json!({}))
                        .await
                        .map(|_| ()),
                    2 => worker_client
                        .rest_put("/synthetic", &json!({}), &worker_client.request_budget())
                        .await
                        .map(|_| ()),
                    _ => worker_client.rest_post("/synthetic").await,
                }
            });
            headers_rx.await.unwrap();
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            assert!(
                !worker.is_finished(),
                "write kind {kind} must consume its body"
            );
            assert!(client.read_transport.admission.write(Bucket::Rest).is_err());
            tokio::time::pause();
            if kind == 0 {
                tokio::time::advance(SEARCH_BUDGET).await;
                assert!(matches!(
                    worker.await.unwrap(),
                    Err(ClientError::UnconfirmedWrite)
                ));
            } else {
                worker.abort();
                assert!(worker.await.unwrap_err().is_cancelled());
            }
            assert!(
                client.read_transport.admission.write(Bucket::Rest).is_err(),
                "kind {kind}"
            );
            assert!(
                client
                    .read_transport
                    .admission
                    .write(Bucket::Graphql)
                    .is_err(),
                "kind {kind}"
            );
            tokio::time::advance(std::time::Duration::from_secs(1)).await;
            let probe = client.read_transport.admission.write(Bucket::Rest).unwrap();
            assert!(client
                .read_transport
                .admission
                .write(Bucket::Graphql)
                .is_err());
            drop(probe);
            server.abort();
            tokio::time::resume();
        }
    }

    #[tokio::test]
    async fn consumed_write_responses_recover_but_malformed_json_does_not() {
        use super::super::admission::Bucket;
        for kind in 0..4 {
            for case in 0..3 {
                if kind == 3 && case == 1 {
                    continue;
                }
                let malformed = case == 1;
                let server = MockServer::start().await;
                let text = if case == 2 {
                    r#"{"message":"Resource not accessible by integration"}"#
                } else if malformed {
                    "{"
                } else {
                    r#"{"data":{"accepted":true}}"#
                };
                Mock::given(wiremock::matchers::any())
                    .respond_with(
                        ResponseTemplate::new(if case == 2 { 403 } else { 200 })
                            .set_body_string(text),
                    )
                    .expect(1)
                    .mount(&server)
                    .await;
                let client = client_for(&server).await;
                client
                    .read_transport
                    .admission
                    .limit(Bucket::Graphql, 1, true);
                tokio::time::pause();
                tokio::time::advance(std::time::Duration::from_secs(1)).await;
                tokio::time::resume();
                let result = match kind {
                    0 => client
                        .graphql_mutation_inner(&json!({"query":"mutation Synthetic {}"}))
                        .await
                        .map(|_| ()),
                    1 => client
                        .rest_post_json("/synthetic", &json!({}))
                        .await
                        .map(|_| ()),
                    2 => client
                        .rest_put("/synthetic", &json!({}), &client.request_budget())
                        .await
                        .map(|_| ()),
                    _ => client.rest_post("/synthetic").await,
                };
                tokio::time::pause();
                if malformed {
                    assert!(
                        matches!(result, Err(ClientError::UnconfirmedWrite)),
                        "kind {kind}: {result:?}"
                    );
                    assert!(client.read_transport.admission.write(Bucket::Rest).is_err());
                    assert!(client
                        .read_transport
                        .admission
                        .write(Bucket::Graphql)
                        .is_err());
                } else {
                    if case == 2 && kind != 2 {
                        assert!(matches!(result, Err(ClientError::Api(_))));
                    } else {
                        result.unwrap();
                    }
                    let a = client.read_transport.admission.write(Bucket::Rest).unwrap();
                    let b = client
                        .read_transport
                        .admission
                        .write(Bucket::Graphql)
                        .unwrap();
                    drop((a, b));
                }
                tokio::time::resume();
            }
        }
    }

    #[tokio::test]
    async fn mutation_body_limit_prevents_the_next_dispatch() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(200).set_body_json(
                json!({"errors":[{"type":"RATE_LIMITED","message":"rate limit exceeded"}]}),
            ))
            .expect(1)
            .mount(&server)
            .await;
        let client = client_for(&server).await;
        assert!(client
            .graphql_mutation_inner(&json!({"query":"mutation Synthetic {}"}))
            .await
            .is_err());
        assert!(matches!(
            client
                .graphql_mutation_inner(&json!({"query":"mutation Synthetic {}"}))
                .await,
            Err(ClientError::NotDispatched(_))
        ));
    }

    #[tokio::test]
    async fn scan_allowance_counts_dispatches_and_confirmation_cannot_retry() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(500))
            .mount(&server)
            .await;
        let client = GitHubClient::new(
            octocrab::Octocrab::builder()
                .base_uri(server.uri())
                .unwrap()
                .personal_token("fixture".to_string())
                .add_retry_config(octocrab::service::middleware::retry::RetryConfig::None)
                .build()
                .unwrap(),
        );
        let step = client.with_attempt_limit(3);
        let confirmation = step.with_attempt_limit(1);
        assert!(confirmation
            .graphql_partial_ok(&json!({"query":"query Confirm { viewer { login } }"}))
            .await
            .is_err());
        assert_eq!(
            server.received_requests().await.unwrap().len(),
            1,
            "confirmation has one actual attempt"
        );
        let tail = step
            .clone()
            .with_read_context(super::super::admission::ReadContext::new(
                super::super::admission::ReadClass::Background,
                std::time::Duration::from_secs(5),
            ));
        assert!(tail
            .graphql_partial_ok(&json!({"query":"query Tail { viewer { login } }"}))
            .await
            .is_err());
        assert!(step
            .graphql_partial_ok(&json!({"query":"query Extra { viewer { login } }"}))
            .await
            .is_err());
        assert_eq!(server.received_requests().await.unwrap().len(), 3);
    }

    #[tokio::test]
    async fn measurement_action_acknowledgment_distinguishes_confirmed_and_uncertain_with_one_write(
    ) {
        use crate::measurement::{Config, Platform, Recorder, Role};
        for confirmed in [true, false] {
            let dir = tempfile::tempdir().unwrap();
            let recorder = Arc::new(
                Recorder::new(Config {
                    directory: dir.path().canonicalize().unwrap().join("journal"),
                    epoch: [47; 16],
                    role: Role::Desktop,
                    platform: Platform::Macos,
                    build: "synthetic".into(),
                })
                .unwrap(),
            );
            recorder.set_enabled(true);
            let server = MockServer::start().await;
            let node = if confirmed {
                json!({"id":"PRIVATE_PR", "headRefOid":"PRIVATE_HEAD", "state":"OPEN",
                "updatedAt":"2026-10-01T00:00:00Z", "isInMergeQueue":true, "mergeQueueEntry":{"state":"QUEUED"}})
            } else {
                serde_json::Value::Null
            };
            Mock::given(method("POST"))
                .respond_with(ResponseTemplate::new(200).set_body_json(json!({"data":{
                    "enqueuePullRequest":{"mergeQueueEntry":{"state":"QUEUED", "pullRequest":node}}
                }})))
                .expect(1)
                .mount(&server)
                .await;
            let client = client_for(&server).await.with_measurement(recorder.clone());
            client.viewer.set("PRIVATE_OWNER".into()).unwrap();
            let result = client
                .mutate_pr("PRIVATE_PR", super::super::mutate::PrAction::Enqueue)
                .await
                .unwrap();
            assert_eq!(result.is_some(), confirmed);
            assert_eq!(server.received_requests().await.unwrap().len(), 1);
            let path = dir.path().canonicalize().unwrap().join("report.jsonl");
            recorder.export_to(path.clone()).await.unwrap();
            let text = std::fs::read_to_string(path).unwrap();
            assert!(!text.contains("PRIVATE"));
            let events: Vec<serde_json::Value> = text
                .lines()
                .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
                .filter_map(|v| v.get("event").cloned())
                .collect();
            let ack = events
                .iter()
                .find(|e| e["stage"] == "acknowledged")
                .unwrap();
            assert_eq!(ack["operation_class"], "action");
            assert_eq!(
                ack["outcome"],
                if confirmed { "success" } else { "unknown" }
            );
            assert_eq!(events.iter().filter(|e| e["stage"] == "started").count(), 1);
            assert_eq!(
                events.iter().filter(|e| e["stage"] == "completed").count(),
                1
            );
        }
    }

    #[tokio::test]
    async fn partial_lists_reuse_only_the_same_clients_verified_viewer() {
        let server = MockServer::start().await;
        let fixture: serde_json::Value =
            serde_json::from_str(include_str!("../../tests/fixtures/search.json")).unwrap();
        Mock::given(method("POST")).respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "data": {"viewer": null, "authored": {"issueCount": 3, "nodes": [fixture["authored"]["nodes"][0].clone()]}},
            "errors": [{"path": ["viewer"]}]
        }))).mount(&server).await;
        let client = client_for(&server).await;
        client.viewer.set("fixture".into()).unwrap();
        for result in [
            client.fetch_prs_snapshot().await.unwrap(),
            client.fetch_reviewing_snapshot().await.unwrap(),
        ] {
            assert_eq!(result.viewer.as_deref(), Some("fixture"));
            assert_eq!(result.prs.len(), 1);
            assert!(matches!(
                result.coverage,
                crate::store::source_cache::Coverage::Partial { .. }
            ));
        }
        let unknown = client_for(&server).await;
        assert_eq!(
            unknown.fetch_reviewing_snapshot().await.unwrap().viewer,
            None
        );
    }

    /// The verification must be wired into the CALLER, not merely exist.
    ///
    /// `verify_resolved` can be perfectly correct and perfectly unused:
    /// the original bug was exactly that shape, since the document always
    /// selected `thread { isResolved }` and the caller discarded it. A
    /// unit test on the helper cannot see that, so this drives the real
    /// method through a server that answers "accepted, still unresolved".
    #[tokio::test]
    async fn resolve_reports_failure_when_the_thread_did_not_resolve() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/graphql"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "data": { "resolveReviewThread": { "thread": { "isResolved": false } } }
            })))
            .mount(&server)
            .await;

        let err = client_for(&server)
            .await
            .resolve_thread("RT_1")
            .await
            .expect_err("a resolve that did not take must not report success");
        assert!(
            err.to_string().contains("still"),
            "the message must say what GitHub actually did: {err}"
        );
    }

    #[tokio::test]
    async fn resolve_succeeds_when_the_thread_really_resolved() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/graphql"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "data": { "resolveReviewThread": { "thread": { "isResolved": true } } }
            })))
            .mount(&server)
            .await;

        client_for(&server)
            .await
            .resolve_thread("RT_1")
            .await
            .unwrap();
    }

    /// Auto-merge claims a FUTURE unattended write. GitHub accepts the
    /// call and arms nothing when the repository forbids the method --
    /// which looked identical to success, and nothing in the app reads
    /// `autoMergeRequest` afterwards to contradict the toast.
    #[tokio::test]
    async fn auto_merge_reports_failure_when_nothing_was_armed() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/graphql"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "data": { "enablePullRequestAutoMerge": {
                    "pullRequest": { "autoMergeRequest": null }
                } }
            })))
            .mount(&server)
            .await;

        let err = client_for(&server)
            .await
            .enable_auto_merge("PR_1", "deadbeef")
            .await
            .expect_err("auto-merge that armed nothing must not report success");
        assert!(err.to_string().contains("did not enable"), "{err}");
    }

    #[tokio::test]
    async fn auto_merge_succeeds_when_it_really_armed() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/graphql"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "data": { "enablePullRequestAutoMerge": {
                    "pullRequest": { "autoMergeRequest": { "enabledAt": "2026-09-01T10:00:00Z" } }
                } }
            })))
            .mount(&server)
            .await;

        client_for(&server)
            .await
            .enable_auto_merge("PR_1", "deadbeef")
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn the_authored_list_maps_the_response() {
        let server = MockServer::start().await;
        let body: serde_json::Value =
            serde_json::from_str(include_str!("../../tests/fixtures/search.json")).unwrap();
        Mock::given(method("POST"))
            .and(path("/graphql"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "data": body
            })))
            .mount(&server)
            .await;

        let prs = authored(&client_for(&server).await).await.unwrap();
        assert_eq!(prs.len(), 3);
        assert_eq!(prs[0].number, 42);
    }

    /// The reported bug, at its root: "I clicked approve, saw no error,
    /// and it had not worked."
    ///
    /// GitHub can accept `addPullRequestReview` and file the review as
    /// PENDING -- HTTP 200, no `errors` array, nothing for the old code
    /// to object to. It reported success, the button reset to "Approve",
    /// and the approval was never submitted.
    /// The silent truncation the v3.5.3 log caught on a real machine:
    /// the fallback answered with 50 pull requests when the count was
    /// 62, and twelve vanished with no error and no banner.
    #[tokio::test]
    async fn a_short_review_list_reports_how_many_are_missing() {
        let server = MockServer::start().await;
        let nodes: Vec<serde_json::Value> = (0..3)
            .map(|i| {
                serde_json::json!({
                    "number": i + 1, "title": "t", "url": "u",
                    "createdAt": "2026-08-20T10:00:00Z",
                    "updatedAt": "2026-08-20T10:00:00Z",
                    "repository": {"nameWithOwner": "octocat/hello-world"}
                })
            })
            .collect();
        Mock::given(method("POST"))
            .and(path("/graphql"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "data": { "authored": { "issueCount": 10, "nodes": nodes } }
            })))
            .mount(&server)
            .await;

        let list = client_for(&server)
            .await
            .fetch_reviewing_snapshot()
            .await
            .unwrap();
        assert_eq!(list.prs.len(), 3, "the pull requests that arrived are kept");
        let short = list
            .total
            .map(|total| total.saturating_sub(list.prs.len() as u64));
        assert_eq!(short, Some(7), "and the seven that did not are reported");
    }

    /// A complete list must report NO shortfall, or the banner would
    /// cry wolf on every normal fetch.
    #[tokio::test]
    async fn a_complete_review_list_reports_no_shortfall() {
        let server = MockServer::start().await;
        let nodes: Vec<serde_json::Value> = (0..3)
            .map(|i| {
                serde_json::json!({
                    "number": i + 1, "title": "t", "url": "u",
                    "createdAt": "2026-08-20T10:00:00Z",
                    "updatedAt": "2026-08-20T10:00:00Z",
                    "repository": {"nameWithOwner": "octocat/hello-world"}
                })
            })
            .collect();
        Mock::given(method("POST"))
            .and(path("/graphql"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "data": { "authored": { "issueCount": 3, "nodes": nodes } }
            })))
            .mount(&server)
            .await;

        let list = client_for(&server)
            .await
            .fetch_reviewing_snapshot()
            .await
            .unwrap();
        let short = list
            .total
            .map(|total| total.saturating_sub(list.prs.len() as u64));
        assert_eq!(short, Some(0));
    }

    #[tokio::test]
    async fn a_review_left_pending_is_reported_as_a_failure() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/graphql"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "data": { "addPullRequestReview": {
                    "pullRequestReview": { "state": "PENDING" }
                }}
            })))
            .mount(&server)
            .await;

        let err = client_for(&server)
            .await
            .add_review("PR_1", ReviewVerdict::Approve, "")
            .await
            .expect_err("a pending review has not been submitted");
        assert!(
            err.to_string().contains("pending"),
            "the message must say what actually happened: {err}"
        );
    }

    #[tokio::test]
    async fn a_submitted_review_succeeds() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/graphql"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "data": { "addPullRequestReview": {
                    "pullRequestReview": { "state": "APPROVED" }
                }}
            })))
            .mount(&server)
            .await;
        assert!(client_for(&server)
            .await
            .add_review("PR_1", ReviewVerdict::Approve, "")
            .await
            .is_ok());
    }

    /// An unfamiliar state must NOT be treated as failure. Guessing that
    /// an unrecognised value means the review did not land would break
    /// approving outright the next time GitHub adds a state.
    #[tokio::test]
    async fn an_unrecognised_review_state_is_not_treated_as_failure() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/graphql"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "data": { "addPullRequestReview": {
                    "pullRequestReview": { "state": "SOMETHING_NEW" }
                }}
            })))
            .mount(&server)
            .await;
        assert!(client_for(&server)
            .await
            .add_review("PR_1", ReviewVerdict::Approve, "")
            .await
            .is_ok());
    }

    #[tokio::test]
    async fn an_api_error_is_returned_not_panicked_on() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/graphql"))
            .respond_with(ResponseTemplate::new(500))
            .mount(&server)
            .await;

        assert!(authored(&client_for(&server).await).await.is_err());
    }

    /// Reported from a fresh install: two banners within 30 seconds,
    /// "client error (SendRequest)" and "expected value at line 1
    /// column 1". Both are the SAME network fault. The first was already
    /// suppressed as weather; the second was treated as actionable and
    /// surfaced immediately.
    ///
    /// Served through a real mock rather than constructed by hand:
    /// octocrab's `Serde` variant has no public constructor, and going
    /// through an actual truncated response proves the classification
    /// applies to what the client genuinely produces rather than to an
    /// error I built to match it.
    #[tokio::test]
    async fn a_truncated_response_is_treated_as_weather() {
        let server = MockServer::start().await;
        // An empty 200 body: what a captive portal, a proxy, or a
        // half-open connection produces. serde's "expected value at
        // line 1 column 1" is exactly its message for this.
        Mock::given(method("POST"))
            .and(path("/graphql"))
            .respond_with(ResponseTemplate::new(200).set_body_raw("", "application/json"))
            .mount(&server)
            .await;

        let err = authored(&client_for(&server).await).await.unwrap_err();
        assert!(
            err.is_transient(),
            "a truncated response must wait for a second opinion, not alarm the user: {err}"
        );
        // `should_surface` is private to the poll module and asserts the
        // consequence there; what this owns is the classification.
    }

    /// A server that accepts the connection and then never answers must
    /// not hang the caller forever.
    ///
    /// Reported: a fresh install sat on "Loading pull requests" for
    /// minutes. `refresh_now` -- the cold-start path, taken whenever the
    /// cache is empty -- had no overall timeout, and the client's
    /// transport timeouts do not cover it: the client's own comment says
    /// a server that trickles bytes keeps a read alive indefinitely, and
    /// with `retry` enabled each attempt restarts them.
    ///
    /// Uses a 1-second bound rather than the real 90 so the test is
    /// fast; what it asserts is that the timeout FIRES, which is the
    /// property `refresh_now` now depends on.
    #[tokio::test]
    async fn a_stalled_response_is_bounded_by_a_timeout() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/graphql"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(serde_json::json!({"data": {}}))
                    .set_delay(std::time::Duration::from_secs(30)),
            )
            .mount(&server)
            .await;

        let client = client_for(&server).await;
        let r = tokio::time::timeout(std::time::Duration::from_secs(1), authored(&client)).await;
        assert!(
            r.is_err(),
            "a stalled request must be cut off, not awaited forever"
        );
    }

    /// A reported log showed EVERY poll failing for over an hour with
    /// 502 Bad Gateway, and 124 `RESOURCE_LIMITS_EXCEEDED` errors on the
    /// one response that got through -- GitHub timing out while
    /// resolving nested fields on a 100-item page. The list never
    /// populated at all.
    ///
    /// Half a list beats none, and the truncation is already surfaced,
    /// so the UI says "showing 50 of N" rather than claiming that is
    /// everything.
    /// The 502 this used to work around is now PREVENTED rather than
    /// retried.
    ///
    /// The old ladder asked for 100 items, took a ~10s timeout, then
    /// asked for 50 and took another. MEASURED against the live API: on
    /// a dense account both rungs fail, so it was ~21s of waste before a
    /// truncated list -- which matches the 20.8s and 21.3s in the
    /// original report exactly.
    ///
    /// The cause was never page size in general. It was
    /// `mergeStateStatus`, which GitHub computes per pull request
    /// synchronously: measured at ~154ms each against a ~0.7s baseline
    /// for the whole search. At 25 the query lands inside the timeout.
    /// No mock in this file may select `rateLimit` (#875).
    ///
    /// # What this is actually protecting
    ///
    /// `fetch_prs_snapshot_with_budget` calls `budget::note_remaining` in
    /// this file, which stores to the PROCESS-WIDE `OBSERVED_REMAINING`.
    /// `budget.rs` serialises every test that touches that static behind
    /// `observed_test_lock()`, and #874's invariant enforces the rule --
    /// for SYNC tests. The async tests here structurally cannot comply:
    /// the lock returns a `std::sync::MutexGuard`, and clippy's
    /// `await_holding_lock` under `-D warnings` refuses to let one be held
    /// across an `.await`. Adding the lock does not race; it fails the
    /// build, measured at five errors while #874 was being written.
    ///
    /// So these tests are safe today for ONE reason only: the branch that
    /// calls `note_remaining` is gated on `map_rate_limit` returning
    /// `Some`, which needs `rateLimit.remaining` to be a number, and no
    /// mock response in this file supplies one. That is an accident of the
    /// fixtures, not a design -- and it is one line from untrue. A mock
    /// gaining a `rateLimit` field for any unrelated reason silently arms
    /// a cross-test race that nothing would report, because the resulting
    /// flake would surface in `budget.rs` rather than here.
    ///
    /// #868 was exactly this shape: a rule written down, code correct by
    /// accident, and a flake in another file when the accident ended. This
    /// converts the accident into a checked fact so the arming is what
    /// fails, loudly, in the file that caused it.
    ///
    /// Asserting the ABSENCE of a field rather than adding the lock,
    /// deliberately: the lock is unavailable here for a reason that is not
    /// this test's to fix. #875 records the async-lock options, and if one
    /// is ever adopted this assertion is what should be deleted, in that
    /// change, on purpose.
    #[test]
    fn no_mock_here_arms_the_process_wide_budget_race() {
        let src = include_str!("client.rs");
        // The test module only -- a `rateLimit` selection in a real
        // document above is the whole point of the feature and must not
        // trip this.
        let tests = src.split_once("mod tests {").expect("the test module").1;
        // Stop before this function's own body. It necessarily contains
        // the field name -- in the scan, in the message -- and a guard
        // that reports itself reports nothing useful. Anchored on the fn
        // name rather than a line number so moving the test does not
        // silently turn the scan into a no-op over the whole module.
        let needle = concat!("fn ", "no_mock_here_arms_the_process_wide_budget_race");
        let scanned = tests.split_once(needle).map_or(tests, |(before, _)| before);
        assert!(
            scanned.len() < tests.len(),
            "the scan must stop at this test; if it was renamed, update `needle`"
        );
        let offenders: Vec<&str> = scanned
            .lines()
            .filter(|l| l.contains("rate") && l.contains("Limit"))
            // A doc comment explaining the hazard is not the hazard. This
            // exclusion is narrow on purpose: #874's own sabotage proof
            // showed a comment standing in for code is the trap these
            // source-reading guards fall into, so only `///` and `//`
            // lines are skipped, never a line with code on it.
            .filter(|l| {
                let t = l.trim_start();
                !t.starts_with("///") && !t.starts_with("//")
            })
            .collect();
        assert!(
            offenders.is_empty(),
            "a mock here now selects `rateLimit`, which arms the \
             OBSERVED_REMAINING race these async tests cannot lock against \
             (#875). Either drop the field from the mock, or adopt an async \
             form of `observed_test_lock` and delete this assertion \
             deliberately. Offending lines:\n{}",
            offenders.join("\n")
        );
    }

    #[tokio::test]
    async fn the_first_page_is_small_enough_to_answer() {
        let server = MockServer::start().await;
        // A 100-item request would go unmatched and fail the test; only
        // PAGE_SIZE is mocked.
        Mock::given(method("POST"))
            .and(path("/graphql"))
            .and(body_string_contains("\"first\":25"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "data": {"authored": {"issueCount": 1, "nodes": []}, "reviewing": {"nodes": []}}
            })))
            .mount(&server)
            .await;

        let list = client_for(&server)
            .await
            .fetch_prs_snapshot()
            .await
            .expect("a 25-item page must not need a fallback");
        assert_eq!(list.total, Some(1));
    }

    /// A result larger than one page is fetched as SEVERAL pages, and
    /// they are merged.
    ///
    /// Cursors are constructed rather than chained -- GitHub's search
    /// cursor is base64 of `cursor:<offset>`, verified against the live
    /// API -- so the pages issue concurrently instead of waiting on each
    /// other.
    #[tokio::test]
    async fn a_large_result_is_fetched_as_several_pages() {
        let server = MockServer::start().await;
        let node = |n: u64| {
            serde_json::json!({
                "number": n, "title": "t", "url": "u",
                "createdAt": "2026-01-01T00:00:00Z",
                "updatedAt": "2026-01-01T00:00:00Z",
                "repository": {"nameWithOwner": "octocat/hello-world"}
            })
        };

        // Page one reports a total of 30, so a second page is needed.
        Mock::given(method("POST"))
            .and(path("/graphql"))
            .and(body_string_contains("\"after\":null"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "data": {"authored": {"issueCount": 30, "nodes": [node(1)]}, "reviewing": {"nodes": []}}
            })))
            .mount(&server)
            .await;
        // The second page, addressed by a constructed offset cursor.
        Mock::given(method("POST"))
            .and(path("/graphql"))
            .and(body_string_contains("Y3Vyc29yOjI1"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "data": {"authored": {"issueCount": 30, "nodes": [node(2)]}, "reviewing": {"nodes": []}}
            })))
            .mount(&server)
            .await;

        let list = client_for(&server)
            .await
            .fetch_prs_snapshot()
            .await
            .unwrap();
        let prs = list.prs;
        assert_eq!(list.total, Some(30), "the true total comes from issueCount");
        assert_eq!(prs.len(), 2, "both pages are merged: {prs:?}");
    }

    #[tokio::test]
    async fn later_page_resolver_evidence_survives_aggregation() {
        let server = MockServer::start().await;
        let fixture: serde_json::Value =
            serde_json::from_str(include_str!("../../tests/fixtures/search.json")).unwrap();
        let first = fixture["authored"]["nodes"][0].clone();
        let mut second = first.clone();
        second["number"] = 999.into();
        second["id"] = "PR-second".into();
        second["commits"] = serde_json::Value::Null;
        Mock::given(method("POST")).and(path("/graphql")).and(body_string_contains("\"after\":null"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"data": {"viewer": {"login": "fixture"}, "authored": {"issueCount": 26, "nodes": [first]}}})))
            .mount(&server).await;
        Mock::given(method("POST")).and(path("/graphql")).and(body_string_contains("Y3Vyc29yOjI1"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"data": {"authored": {"issueCount": 27, "nodes": [second]}}, "errors": [{"type": "INTERNAL", "path": ["authored", "nodes", 0, "commits"]}]})))
            .mount(&server).await;
        let raw = client_for(&server)
            .await
            .collect_search_pages(
                REVIEW_REQUESTED,
                tokio::time::Instant::now() + SEARCH_BUDGET,
                SEARCH_BUDGET,
            )
            .await
            .unwrap();
        assert_eq!(raw["__partial_errors"], 1);
        assert_eq!(raw["headstate_paging"]["count_conflict"], true);
        let rows = map_list(&raw, "authored");
        assert!(rows[1]
            .observation
            .as_ref()
            .unwrap()
            .unknown_fields
            .contains(&crate::inventory::ReadinessField::Ci));
        let evidence = list_evidence(&raw, rows);
        assert_eq!(evidence.total, None);
        assert_eq!(evidence.viewer.as_deref(), Some("fixture"));
        assert_eq!(
            evidence.coverage,
            crate::store::source_cache::Coverage::Partial { total: None }
        );
    }

    /// A page that FAILS is a short list, not a failed fetch.
    ///
    /// Discarding the pages that did arrive would turn a partial answer
    /// into no answer -- the mistake v3.2.5 made, and the reason the UI
    /// compares what arrived against `issueCount` rather than trusting
    /// the length.
    #[tokio::test]
    async fn a_failed_page_shortens_the_list_rather_than_emptying_it() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/graphql"))
            .and(body_string_contains("\"after\":null"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "data": {
                    "authored": {"issueCount": 30, "nodes": [{
                        "number": 1, "title": "t", "url": "u",
                        "createdAt": "2026-01-01T00:00:00Z",
                        "updatedAt": "2026-01-01T00:00:00Z",
                        "repository": {"nameWithOwner": "octocat/hello-world"}
                    }]},
                    "reviewing": {"nodes": []}
                }
            })))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/graphql"))
            .and(body_string_contains("Y3Vyc29yOjI1"))
            .respond_with(ResponseTemplate::new(502).set_body_raw("", "text/html"))
            .mount(&server)
            .await;

        let list = client_for(&server)
            .await
            .fetch_prs_snapshot()
            .await
            .expect("a failed page must not fail the whole fetch");
        assert_eq!(list.prs.len(), 1, "what arrived is kept");
        assert_eq!(list.total, Some(30), "and the shortfall stays visible");
    }

    /// Only when the SERVER gave up. A 401 means asking again changes
    /// nothing, and retrying would spend the budget twice for the same
    /// answer -- and on a bad token, double the failed requests.
    /// The message the user actually reads. "Serde Error: expected
    /// value at line 1 column 1" describes a parser's internal state and
    /// hides that GitHub answered 502 -- which is what sent three fixes
    /// after the wrong cause.
    #[tokio::test]
    async fn a_non_json_response_says_so_in_plain_words() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/graphql"))
            .respond_with(ResponseTemplate::new(502).set_body_raw("<html>", "text/html"))
            .mount(&server)
            .await;

        let err = authored(&client_for(&server).await).await.unwrap_err();
        let msg = err.to_string();
        assert!(
            !msg.contains("line 1 column 1"),
            "no parser internals: {msg}"
        );
        assert!(msg.contains("could not answer"), "{msg}");
        // And it is still weather, so one blip stays quiet.
        assert!(err.is_transient(), "{msg}");
    }

    /// `$first` is non-null, so every call site must pass it.
    ///
    /// It became a variable when the page size did, and the since-removed
    /// `fetch_prs_and_reviewing` was missed -- GitHub then rejected that
    /// query outright ("Variable $first of type Int! was provided
    /// invalid value") and the review queue returned nothing at all.
    /// This asserts the review path specifically, since that is the one
    /// that broke.
    #[tokio::test]
    async fn every_call_site_supplies_the_page_size() {
        // Process-global counter: a previous test's refusals would
        // otherwise make this empty fixture look like a refused page.
        let _guard = refused_fields_lock().await;
        REFUSED_FIELDS.store(0, std::sync::atomic::Ordering::Relaxed);
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/graphql"))
            .and(body_string_contains("\"first\":"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "data": {"authored": {"nodes": []}, "reviewing": {"nodes": []}}
            })))
            .mount(&server)
            .await;

        // Unmatched requests 404 in wiremock, so a call that omits
        // `first` fails here rather than passing silently.
        assert!(client_for(&server)
            .await
            .fetch_reviewing_snapshot()
            .await
            .is_ok());
    }

    /// To review fetches ONLY the review queue.
    ///
    /// It used to call the since-removed `fetch_prs_and_reviewing`, so
    /// opening that view also fetched the authored list -- on a reported
    /// account, 111
    /// fully populated pull requests when 71 were wanted. That is why My
    /// pull requests recovered there once the page shrank and To review
    /// did not.
    #[tokio::test]
    async fn the_review_queue_does_not_fetch_the_authored_list() {
        // Process-global counter: a previous test's refusals would
        // otherwise make this empty fixture look like a refused page.
        let _guard = refused_fields_lock().await;
        REFUSED_FIELDS.store(0, std::sync::atomic::Ordering::Relaxed);
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/graphql"))
            .and(body_string_contains("review-requested"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "data": {"authored": {"nodes": []}}
            })))
            .expect(1)
            .mount(&server)
            .await;

        // Any request NOT matching `review-requested` is unmatched and
        // 404s, so fetching the authored list too fails this.
        assert!(client_for(&server)
            .await
            .fetch_reviewing_snapshot()
            .await
            .is_ok());
    }

    #[tokio::test]
    async fn an_auth_failure_is_not_retried_smaller() {
        let server = MockServer::start().await;
        let mock = Mock::given(method("POST"))
            .and(path("/graphql"))
            .respond_with(ResponseTemplate::new(401).set_body_json(serde_json::json!({
                "message": "Bad credentials"
            })))
            .expect(1)
            .named("exactly one attempt");
        server.register(mock).await;

        assert!(client_for(&server)
            .await
            .fetch_prs_snapshot()
            .await
            .is_err());
        // `expect(1)` is verified on drop: a second attempt fails the test.
    }

    /// Rate-limit exhaustion is named, not left as a generic failure the
    /// user cannot tell from a network fault or a bad token.
    #[tokio::test]
    async fn rate_limit_errors_say_so() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/graphql"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "data": null,
                "errors": [{ "message": "API rate limit exceeded for user ID 1." }]
            })))
            .mount(&server)
            .await;

        let err = authored(&client_for(&server).await).await.unwrap_err();
        assert!(matches!(err, ClientError::RateLimited(_)), "got {err:?}");
        assert!(err.to_string().contains("resume automatically"));
    }

    /// An HTTP 401 is the condition the relaunch remedy names, and it
    /// must be recognised from the STATUS rather than from the words
    /// (#1230).
    ///
    /// This is the case the deleted regex existed for and could not
    /// see: `ClientError::Api` renders octocrab's `Error::GitHub` as the
    /// bare word "GitHub", so this response reached the banner as
    /// "GitHub request failed: GitHub" and
    /// `/401|unauthorized|bad credentials/i` matched none of it. The
    /// remedy never appeared for a real expired token.
    ///
    /// Asserted through the real client against a real 401 response, so
    /// what it proves is the path -- octocrab's error shape, the arm
    /// that reads `status_code`, and the marker on the way out -- and
    /// not a hand-built error value that could agree with a broken arm.
    #[tokio::test]
    async fn a_401_is_a_rejected_token_read_off_the_status_not_the_prose() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/graphql"))
            .respond_with(ResponseTemplate::new(401).set_body_json(json!({
                "message": "Bad credentials",
                "documentation_url": "https://docs.github.com/graphql"
            })))
            .mount(&server)
            .await;

        let err = authored(&client_for(&server).await).await.unwrap_err();
        assert!(
            matches!(err, ClientError::TokenRejected { .. }),
            "a 401 must be a rejected token, got {err:?}"
        );
        // The marker, because `poll-error` carries a bare string and it
        // is the only thing that crosses.
        assert!(
            err.to_string().starts_with(crate::commands::AUTH_EXPIRED),
            "the marker must lead the message: {err}"
        );
        // Not transient, which is what makes `poll::should_surface`
        // raise the banner on the FIRST failure rather than waiting for
        // a second opinion. Waiting is wrong here: the next tick sends
        // the same dead token.
        assert!(!err.is_transient());
    }

    /// GitHub answering 200 with "Bad credentials" in the body is the
    /// same condition in the other shape, and must produce the same
    /// variant.
    ///
    /// This is the ONLY shape the deleted regex ever caught, so it is
    /// the one that must not regress.
    #[tokio::test]
    async fn bad_credentials_in_a_graphql_body_is_the_same_rejected_token() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/graphql"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "data": null,
                "errors": [{ "message": "Bad credentials" }]
            })))
            .mount(&server)
            .await;

        let err = authored(&client_for(&server).await).await.unwrap_err();
        assert!(
            matches!(err, ClientError::TokenRejected { .. }),
            "got {err:?}"
        );
        assert!(err.to_string().starts_with(crate::commands::AUTH_EXPIRED));
    }

    /// A 403 is NOT an expired token, and must not offer its remedy.
    ///
    /// The half that costs a wrong answer rather than a missing one.
    /// GitHub returns 403 for a scope the token lacks, an organisation
    /// behind SAML, and secondary rate limiting -- none of which
    /// `gh auth login` and a relaunch fixes. Telling a user their token
    /// expired when it did not sends them to re-authenticate against a
    /// problem that will still be there afterwards.
    ///
    /// Paired with the 401 test deliberately: an arm written
    /// `is_client_error()` instead of `== 401` passes that one and fails
    /// this one, and nothing else in the suite would notice.
    #[tokio::test]
    async fn a_403_is_not_a_rejected_token() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/graphql"))
            .respond_with(ResponseTemplate::new(403).set_body_json(json!({
                "message": "Resource protected by organization SAML enforcement."
            })))
            .mount(&server)
            .await;

        let err = authored(&client_for(&server).await).await.unwrap_err();
        assert!(
            !matches!(err, ClientError::TokenRejected { .. }),
            "a 403 must not claim the token expired, got {err:?}"
        );
        assert!(
            !err.to_string().contains(crate::commands::AUTH_EXPIRED),
            "the marker must not be on a 403: {err}"
        );
    }

    /// A 403 rate or secondary limit is a rate limit, never a refused
    /// token (#2008).
    ///
    /// The frontend now withholds "Try again" for the `expired-token`
    /// kind, so the cost of a 403 limit landing there is a reader told to
    /// re-authenticate and denied the retry that works after the reset.
    /// Both shapes: a `retry-after` header, and the body's own wording
    /// with no header.
    #[tokio::test]
    async fn a_403_rate_limit_is_rate_limited_not_a_rejected_token() {
        for retry_after in [Some("60"), None] {
            let server = MockServer::start().await;
            let mut response = ResponseTemplate::new(403).set_body_json(json!({
                "message": "You have exceeded a secondary rate limit. Please wait a few minutes before you try again."
            }));
            if let Some(seconds) = retry_after {
                response = response.insert_header("retry-after", seconds);
            }
            Mock::given(method("POST"))
                .and(path("/graphql"))
                .respond_with(response)
                .mount(&server)
                .await;

            let err = authored(&client_for(&server).await).await.unwrap_err();
            assert!(
                matches!(err, ClientError::RateLimited(_)),
                "retry-after {retry_after:?}: a 403 limit must be a rate limit, got {err:?}"
            );
            assert!(
                !err.to_string().contains(crate::commands::AUTH_EXPIRED),
                "the marker must not be on a 403 limit: {err}"
            );
        }
    }

    /// The REST read shape of a 401 is the same refused token as the
    /// GraphQL one (#2008): `rest_get` goes through `read_transport`'s
    /// own status mapping, not the GraphQL reader's.
    #[tokio::test]
    async fn a_rest_401_is_a_rejected_token() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/synthetic"))
            .respond_with(ResponseTemplate::new(401).set_body_json(json!({
                "message": "Bad credentials"
            })))
            .mount(&server)
            .await;

        let client = client_for(&server).await;
        let err = client
            .rest_get("/synthetic", &client.request_budget())
            .await
            .unwrap_err();
        assert!(
            matches!(err, ClientError::TokenRejected { .. }),
            "a REST 401 must be a rejected token, got {err:?}"
        );
        assert!(err.to_string().starts_with(crate::commands::AUTH_EXPIRED));
    }

    /// Drive one write transport: 0 GraphQL mutation, 1 REST POST with a
    /// body (create PR), 2 REST PUT (stack merge), 3 bodiless REST POST
    /// (rerun checks).
    async fn write_through(client: &GitHubClient, kind: usize) -> Result<(), ClientError> {
        match kind {
            0 => client
                .graphql_mutation_inner(&json!({"query":"mutation Synthetic {}"}))
                .await
                .map(|_| ()),
            1 => client
                .rest_post_json("/synthetic", &json!({}))
                .await
                .map(|_| ()),
            2 => client
                .rest_put("/synthetic", &json!({}), &client.request_budget())
                .await
                .map(|_| ()),
            _ => client.rest_post("/synthetic").await,
        }
    }

    /// A 401 on a WRITE is a rejected token, exactly as on a read (#2013).
    ///
    /// The GraphQL mutation path mapped it to `Api` -- "GitHub request
    /// failed" with a retry that sends the same dead token -- and the
    /// stack-merge PUT handed `(401, body)` back as an answer. A 401 also
    /// means GitHub did NOT apply the write, so it must never read as the
    /// uncertain outcome a stalled write gets, and is sent exactly once.
    #[tokio::test]
    async fn a_401_on_every_write_is_a_rejected_token_not_an_uncertain_outcome() {
        for kind in 0..4 {
            let server = MockServer::start().await;
            Mock::given(wiremock::matchers::any())
                .respond_with(ResponseTemplate::new(401).set_body_json(json!({
                    "message": "Bad credentials"
                })))
                .expect(1)
                .named("exactly one attempt")
                .mount(&server)
                .await;
            let err = write_through(&bound_client_for(&server).await, kind)
                .await
                .unwrap_err();
            assert!(
                matches!(&err, ClientError::TokenRejected { said } if said == "Bad credentials"),
                "write {kind}: a 401 must be a rejected token, got {err:?}"
            );
            assert!(
                err.to_string().starts_with(crate::commands::AUTH_EXPIRED),
                "write {kind}: the marker must lead: {err}"
            );
            assert!(!err.is_transient(), "write {kind}");
        }
    }

    /// The 200 shape of a refused token on a mutation: no data, "Bad
    /// credentials" in `errors`. Same variant as the read path gives it.
    #[tokio::test]
    async fn bad_credentials_in_a_mutation_body_is_a_rejected_token() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "data": null,
                "errors": [{ "message": "Bad credentials" }]
            })))
            .mount(&server)
            .await;
        let err = write_through(&bound_client_for(&server).await, 0)
            .await
            .unwrap_err();
        assert!(
            matches!(err, ClientError::TokenRejected { .. }),
            "got {err:?}"
        );
    }

    /// A 403 rate or secondary limit on a write is NOT a rejected token
    /// (#2013): signing in clears neither, and the sign-in remedy would
    /// withhold the retry that works after the reset.
    #[tokio::test]
    async fn a_403_limit_on_a_write_is_not_a_rejected_token() {
        for kind in 0..4 {
            for retry_after in [Some("60"), None] {
                let server = MockServer::start().await;
                let mut response = ResponseTemplate::new(403).set_body_json(json!({
                    "message": "You have exceeded a secondary rate limit. Please wait a few minutes before you try again."
                }));
                if let Some(seconds) = retry_after {
                    response = response.insert_header("retry-after", seconds);
                }
                Mock::given(wiremock::matchers::any())
                    .respond_with(response)
                    .mount(&server)
                    .await;
                let result = write_through(&bound_client_for(&server).await, kind).await;
                assert!(
                    !matches!(result, Err(ClientError::TokenRejected { .. })),
                    "write {kind}, retry-after {retry_after:?}: got {result:?}"
                );
                if let Err(err) = result {
                    assert!(!err.to_string().contains(crate::commands::AUTH_EXPIRED));
                }
            }
        }
    }

    /// A 5xx is not a rejected token either, and stays transient.
    ///
    /// `server_gave_up` and `is_transient` both already depend on the
    /// 5xx arm of this same match; a new arm placed above them that
    /// swallowed server errors would turn every 502 into a permanent
    /// "your token expired" banner.
    #[tokio::test]
    async fn a_502_is_still_a_transient_server_failure() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/graphql"))
            .respond_with(ResponseTemplate::new(502).set_body_json(json!({
                "message": "Bad gateway"
            })))
            .mount(&server)
            .await;

        let err = authored(&client_for(&server).await).await.unwrap_err();
        assert!(
            !matches!(err, ClientError::TokenRejected { .. }),
            "got {err:?}"
        );
        assert!(err.is_transient(), "a 502 must stay transient: {err:?}");
    }

    /// A mutation that GitHub refuses must NOT report success.
    ///
    /// Deliberately unlike the read path, which keeps partial data: for
    /// a write, "partly merged" is not a state, and claiming success
    /// while GitHub complained is the worst outcome for an action the
    /// user cannot undo.
    #[tokio::test]
    async fn a_refused_mutation_is_an_error_with_github_s_own_words() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/graphql"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "data": { "mergePullRequest": null },
                "errors": [{ "message": "Base branch was modified. Review and try the merge again." }]
            })))
            .mount(&server)
            .await;

        let err = client_for(&server)
            .await
            .mutate_pr("PR_abc", crate::github::mutate::PrAction::Merge)
            .await
            .unwrap_err();
        assert!(
            err.to_string().contains("Base branch was modified"),
            "GitHub's own message must survive: {err}"
        );
    }

    #[tokio::test]
    async fn a_clean_mutation_succeeds() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/graphql"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "data": { "closePullRequest": { "clientMutationId": null } }
            })))
            .mount(&server)
            .await;

        client_for(&server)
            .await
            .mutate_pr("PR_abc", crate::github::mutate::PrAction::Close)
            .await
            .expect("a clean response is success");
    }

    /// A response with neither data nor errors means our request shape is
    /// wrong; reporting success would hide that.
    #[tokio::test]
    async fn an_empty_mutation_response_is_not_success() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/graphql"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({})))
            .mount(&server)
            .await;

        assert!(client_for(&server)
            .await
            .mutate_pr("PR_abc", crate::github::mutate::PrAction::Merge)
            .await
            .is_err());
    }

    /// `issueCount` is what makes truncation visible; it was requested by
    /// the query and read by nothing, so >100 open PRs silently became 100.
    #[tokio::test]
    async fn reports_the_true_total_when_the_page_truncates() {
        let server = MockServer::start().await;
        let body: serde_json::Value =
            serde_json::from_str(include_str!("../../tests/fixtures/search.json")).unwrap();
        // The fixture has 3 nodes; claim GitHub matched 137.
        let mut truncated = body.clone();
        truncated["authored"]["issueCount"] = json!(137);
        Mock::given(method("POST"))
            .and(path("/graphql"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "data": truncated })))
            .mount(&server)
            .await;

        let list = client_for(&server)
            .await
            .fetch_prs_snapshot()
            .await
            .unwrap();
        let prs = list.prs;
        // `fetch_prs_with_total` read an absent total as 0; asserting the
        // `Some` is the stronger form of the same check (#2003).
        let total = list.total.expect("an agreed issueCount is a known total");
        // The mock answers EVERY page with the same 3 nodes, so the
        // merged list is a multiple of 3 rather than 3 -- that is an
        // artefact of the fixture, not of the code. What this test is
        // for is the TOTAL: `issueCount` must be reported as GitHub
        // stated it, however many nodes actually arrived, because that
        // difference is what the UI turns into "showing N of M".
        assert!(!prs.is_empty(), "the page that arrived is kept");
        assert_eq!(total, 137, "the UI needs the real total to say so");
        assert!(
            u64::from(prs.len() as u32) < total,
            "and a short list must stay visibly short"
        );
    }

    /// The bug this replaced: octocrab's `GraphqlResponse` is untagged
    /// with `Err` first, so a 200 carrying BOTH `data` and `errors`
    /// deserialized as an error and threw away every good node. GitHub
    /// sends exactly that when one repo's resolver fails.
    #[tokio::test]
    async fn a_partial_success_keeps_the_good_nodes() {
        let server = MockServer::start().await;
        // The same three-PR fixture the clean-success test uses; the only
        // difference is the `errors` array riding alongside it.
        let body: serde_json::Value =
            serde_json::from_str(include_str!("../../tests/fixtures/search.json")).unwrap();
        Mock::given(method("POST"))
            .and(path("/graphql"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "data": body,
                "errors": [{
                    "type": "SERVICE_UNAVAILABLE",
                    "message": "Something went wrong while executing your query."
                }]
            })))
            .mount(&server)
            .await;

        let prs = authored(&client_for(&server).await).await.unwrap();
        assert_eq!(prs.len(), 3, "a partial success must not blank the list");
        assert_eq!(prs[0].number, 42);
    }

    /// A page GitHub refused so heavily that NOTHING maps must not be
    /// cached as "you have no pull requests".
    ///
    /// Reported: the first load of To review showed a short list, and
    /// every return to it afterwards showed "No open pull requests"
    /// indefinitely. GitHub nulls the nodes whose fields it refused, the
    /// mapper drops what it cannot render, and an empty success is fresh
    /// for a minute -- so the view never refetched.
    ///
    /// An error is honest and, unlike an empty success, retries.
    #[tokio::test]
    async fn a_wholly_refused_page_is_an_error_not_an_empty_list() {
        let _guard = refused_fields_lock().await;
        REFUSED_FIELDS.store(0, std::sync::atomic::Ordering::Relaxed);
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/graphql"))
            // Nodes present but unrenderable, which is what a refusal
            // produces: the mapper drops every one.
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "data": {"authored": {"nodes": [{"number": 1}, {"number": 2}]}},
                "errors": [{"type": "RESOURCE_LIMITS_EXCEEDED", "message": "refused"}]
            })))
            .mount(&server)
            .await;

        let Err(err) = client_for(&server).await.fetch_reviewing_snapshot().await else {
            panic!("a refused page with no usable rows must fail");
        };
        assert!(err.to_string().contains("refused"), "{err}");
    }

    /// A genuinely empty queue is still success. Turning "you have
    /// nothing to review" into an error would be its own wrong answer.
    #[tokio::test]
    async fn an_honestly_empty_queue_is_not_an_error() {
        let _guard = refused_fields_lock().await;
        REFUSED_FIELDS.store(0, std::sync::atomic::Ordering::Relaxed);
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/graphql"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "data": {"authored": {"nodes": []}}
            })))
            .mount(&server)
            .await;

        assert!(client_for(&server)
            .await
            .fetch_reviewing_snapshot()
            .await
            .unwrap()
            .prs
            .is_empty());
    }

    /// Partial data is KEPT, not escalated to an error.
    ///
    /// v3.2.5 turned RESOURCE_LIMITS_EXCEEDED into a hard failure so the
    /// user would stop seeing a silently-short list. It made things
    /// worse: a user who had been seeing a partial review queue started
    /// seeing nothing at all, with "could not return 86 of the fields
    /// requested" where the list used to be.
    ///
    /// It also broke the rule this function's own comment states -- one
    /// repository's failed resolver must not blank the whole list.
    ///
    /// The shortfall is still surfaced, via `REFUSED_FIELDS`, so it is
    /// visible without being fatal.
    #[tokio::test]
    async fn an_over_budget_response_keeps_the_data_it_got() {
        let _guard = refused_fields_lock().await;
        REFUSED_FIELDS.store(0, std::sync::atomic::Ordering::Relaxed);
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/graphql"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "data": {"authored": {"nodes": [{
                    "number": 1, "title": "t", "url": "u",
                    "createdAt": "2026-01-01T00:00:00Z",
                    "updatedAt": "2026-01-01T00:00:00Z",
                    "repository": {"nameWithOwner": "octocat/hello-world"}
                }]}},
                "errors": [
                    {"type": "RESOURCE_LIMITS_EXCEEDED", "message": "refused"},
                    {"type": "RESOURCE_LIMITS_EXCEEDED", "message": "refused"}
                ]
            })))
            .mount(&server)
            .await;

        let prs = authored(&client_for(&server).await)
            .await
            .expect("must not fail");
        assert_eq!(
            prs.len(),
            1,
            "the pull request GitHub DID return must survive"
        );
        assert_eq!(
            REFUSED_FIELDS.load(std::sync::atomic::Ordering::Relaxed),
            2,
            "the shortfall must still be reported"
        );
    }

    /// A partial success keeps its data AND surfaces the errors.
    ///
    /// This is the FORBIDDEN / SAML-SSO shape: HTTP 200, `data` present,
    /// some nodes null, and an `errors` array. Keeping the data is
    /// correct; discarding the errors meant an org's pull requests went
    /// missing under a green "Up to date", with nothing in the log
    /// either -- the one failure that was completely invisible.
    #[tokio::test]
    async fn partial_success_keeps_data_and_does_not_hide_the_errors() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/graphql"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "data": { "authored": { "nodes": [] } },
                "errors": [{
                    "type": "FORBIDDEN",
                    "message": "Resource not accessible by personal access token"
                }]
            })))
            .mount(&server)
            .await;

        let octo = octocrab::Octocrab::builder()
            .base_uri(server.uri())
            .unwrap()
            .build()
            .unwrap();

        let out = graphql_partial_ok(&octo, &serde_json::json!({"query": "{ x }"}))
            .await
            .expect("partial data must still be returned");
        assert!(out.get("authored").is_some(), "the usable data survives");
    }

    /// Errors are still fatal when nothing usable came back, and the
    /// message reaches the banner rather than being swallowed.
    #[tokio::test]
    async fn errors_without_data_are_still_an_error() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/graphql"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "data": null,
                "errors": [{ "message": "Could not resolve to a Repository" }]
            })))
            .mount(&server)
            .await;

        let err = authored(&client_for(&server).await).await.unwrap_err();
        assert!(
            err.to_string()
                .contains("Could not resolve to a Repository"),
            "message must reach the user: {err}"
        );
    }

    /// A pull request can carry more checks than one page returns, and a
    /// failure is not necessarily on the first page. Observed live: 63
    /// checks, both failures past the first page, so the detail view
    /// listed nothing but green while the rollup said FAILURE. Paging is
    /// what makes the list honest.
    fn progress_detail_fixture() -> serde_json::Value {
        json!({"repository":{"pullRequest":{"id":"PR-fixture","number":42,"title":"Primary detail","body":"Keep this description","headRefOid":"head-a","baseRefName":"main","mergeStateStatus":"CLEAN","commits":{"nodes":[{"commit":{"oid":"head-a","statusCheckRollup":{"state":"SUCCESS","contexts":{"totalCount":2,"pageInfo":{"hasNextPage":true,"endCursor":"first"},"nodes":[{"id":"check-a","name":"first check","conclusion":"SUCCESS"}]}}}}]}}}})
    }

    #[tokio::test]
    async fn detail_progress_does_not_wait_for_or_dispatch_optional_stack() {
        let server = MockServer::start().await;
        let mut primary = progress_detail_fixture();
        primary["repository"]["pullRequest"]["commits"]["nodes"][0]["commit"]
            ["statusCheckRollup"] = serde_json::Value::Null;
        Mock::given(method("POST"))
            .and(body_string_contains("isMergeQueueEnabled"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"data":primary})))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(body_string_contains("query PrStack"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_delay(std::time::Duration::from_secs(2))
                    .set_body_json(json!({"data":{}})),
            )
            .mount(&server)
            .await;
        let client = client_for(&server).await;
        let detail = tokio::time::timeout(
            std::time::Duration::from_millis(200),
            client.fetch_pr_detail("acme/alpha", 42),
        )
        .await
        .expect("primary must not await ancestry")
        .unwrap();
        assert_eq!(detail.title, "Primary detail");
        assert_eq!(
            server.received_requests().await.unwrap().len(),
            1,
            "no detached ancestry read"
        );
    }

    #[tokio::test]
    async fn detail_progress_preserves_primary_when_check_continuation_fails() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(body_string_contains("isMergeQueueEnabled"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(json!({"data":progress_detail_fixture()})),
            )
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(body_string_contains("ChecksPage"))
            .respond_with(ResponseTemplate::new(403))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(body_string_contains("query PrStack"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"data":{}})))
            .mount(&server)
            .await;
        let detail = client_for(&server)
            .await
            .fetch_pr_detail("acme/alpha", 42)
            .await
            .expect("later checks failure must keep primary");
        assert_eq!(detail.title, "Primary detail");
        assert_eq!(detail.checks.len(), 1);
        let wire = serde_json::to_value(detail).unwrap();
        assert_eq!(wire["checks_coverage"]["state"], "partial");
        assert_eq!(wire["checks_coverage"]["total"], 2);
    }

    #[tokio::test]
    async fn detail_progress_checks_evidence_distinguishes_null_errors_and_bad_chains() {
        for case in [
            "no-ci",
            "empty",
            "missing-rollup",
            "checks-error",
            "unrelated-error",
            "unrelated-commit-error",
            "wrong-head",
            "wrong-commit",
            "count-conflict",
            "missing-total",
            "repeated-cursor",
            "missing-cursor",
            "duplicate",
            "bad-node",
        ] {
            let server = MockServer::start().await;
            let mut primary = progress_detail_fixture();
            let rollup = "/repository/pullRequest/commits/nodes/0/commit/statusCheckRollup";
            let context = format!("{rollup}/contexts");
            let mut errors = json!([]);
            match case {
                "no-ci" | "checks-error" | "unrelated-error" | "unrelated-commit-error" => {
                    *primary.pointer_mut(rollup).unwrap() = serde_json::Value::Null;
                }
                "missing-rollup" => {
                    primary
                        .pointer_mut("/repository/pullRequest/commits/nodes/0/commit")
                        .unwrap()
                        .as_object_mut()
                        .unwrap()
                        .remove("statusCheckRollup");
                }
                "empty" => {
                    *primary.pointer_mut(&context).unwrap() = json!({"totalCount":0,"nodes":[],"pageInfo":{"hasNextPage":false,"endCursor":null}});
                }
                "missing-cursor" => {
                    primary.pointer_mut(&context).unwrap()["pageInfo"]["endCursor"] =
                        serde_json::Value::Null;
                }
                _ => {}
            }
            if case == "checks-error" {
                errors = json!([{"path":["repository","pullRequest","commits"],"message":"Synthetic unavailable"}]);
            }
            if case == "unrelated-commit-error" {
                errors = json!([{"path":["repository","pullRequest","commits","nodes",0,"commit","committedDate"],"message":"Synthetic optional unavailable"}]);
            }
            if case == "unrelated-error" {
                errors = json!([{"path":["repository","pullRequest","comments"],"message":"Synthetic unavailable"}]);
            }
            Mock::given(method("POST"))
                .and(body_string_contains("isMergeQueueEnabled"))
                .respond_with(
                    ResponseTemplate::new(200)
                        .set_body_json(json!({"data":primary,"errors":errors})),
                )
                .mount(&server)
                .await;
            let mut page = progress_detail_fixture();
            *page.pointer_mut(&context).unwrap() = json!({"totalCount":2,"nodes":[{"id":"check-b","name":"second check","conclusion":"FAILURE"}],"pageInfo":{"hasNextPage":false,"endCursor":"second"}});
            match case {
                "wrong-head" => page["repository"]["pullRequest"]["headRefOid"] = json!("head-b"),
                "wrong-commit" => {
                    page["repository"]["pullRequest"]["commits"]["nodes"][0]["commit"]["oid"] =
                        json!("head-b")
                }
                "count-conflict" => page.pointer_mut(&context).unwrap()["totalCount"] = json!(3),
                "missing-total" => page
                    .pointer_mut(&context)
                    .unwrap()
                    .as_object_mut()
                    .unwrap()
                    .remove("totalCount")
                    .map(|_| ())
                    .unwrap(),
                "repeated-cursor" => {
                    page.pointer_mut(&context).unwrap()["pageInfo"] =
                        json!({"hasNextPage":true,"endCursor":"first"})
                }
                "duplicate" => {
                    page.pointer_mut(&context).unwrap()["nodes"][0]["id"] = json!("check-a")
                }
                "bad-node" => page.pointer_mut(&context).unwrap()["nodes"] = json!([null]),
                _ => {}
            }
            Mock::given(method("POST"))
                .and(body_string_contains("ChecksPage"))
                .respond_with(ResponseTemplate::new(200).set_body_json(json!({"data":page})))
                .mount(&server)
                .await;
            let d = client_for(&server)
                .await
                .fetch_pr_detail("acme/alpha", 42)
                .await
                .unwrap();
            let wire = serde_json::to_value(&d).unwrap();
            let complete = matches!(
                case,
                "no-ci" | "empty" | "unrelated-error" | "unrelated-commit-error"
            );
            assert_eq!(
                wire["checks_coverage"]["state"] == "complete",
                complete,
                "{case}"
            );
            if complete {
                assert_eq!(wire["checks_coverage"]["total"], 0, "{case}");
            }
            if matches!(
                case,
                "wrong-head" | "wrong-commit" | "duplicate" | "bad-node" | "missing-cursor"
            ) {
                assert_eq!(d.checks.len(), 1, "{case}");
            }
            if matches!(
                case,
                "count-conflict"
                    | "wrong-head"
                    | "wrong-commit"
                    | "repeated-cursor"
                    | "missing-cursor"
                    | "missing-rollup"
                    | "checks-error"
            ) {
                assert!(wire["checks_coverage"]["total"].is_null(), "{case}");
            }
            assert!(
                server.received_requests().await.unwrap().len() <= 2,
                "{case}"
            );
        }
    }

    #[tokio::test]
    async fn detail_progress_terminal_cursor_must_prove_a_coherent_chain() {
        for case in [
            "valid",
            "repeated",
            "missing",
            "null",
            "empty",
            "oversized",
            "cyclic",
        ] {
            let server = MockServer::start().await;
            let context =
                "/repository/pullRequest/commits/nodes/0/commit/statusCheckRollup/contexts";
            let count = if case == "cyclic" { 3 } else { 2 };
            let mut primary = progress_detail_fixture();
            primary.pointer_mut(context).unwrap()["totalCount"] = json!(count);
            Mock::given(method("POST"))
                .and(body_string_contains("isMergeQueueEnabled"))
                .respond_with(ResponseTemplate::new(200).set_body_json(json!({"data": primary})))
                .mount(&server)
                .await;
            Mock::given(method("POST"))
                .and(body_string_contains("ChecksPage"))
                .respond_with(move |request: &wiremock::Request| {
                    let body: serde_json::Value = request.body_json().unwrap();
                    let middle = case == "cyclic" && body["variables"]["after"] == "first";
                    let cursor = match case {
                        "repeated" => json!("first"),
                        "cyclic" if !middle => json!("first"),
                        "null" => serde_json::Value::Null,
                        "empty" => json!(""),
                        "oversized" => json!("x".repeat(4097)),
                        _ => json!("second"),
                    };
                    let mut page = progress_detail_fixture();
                    *page.pointer_mut(context).unwrap() = json!({"totalCount":count,
                        "nodes":[{"id":if middle { "check-middle" } else { "check-terminal" },"name":"observed check","conclusion":"SUCCESS"}],
                        "pageInfo":{"hasNextPage":middle,"endCursor":cursor}});
                    if case == "missing" {
                        page.pointer_mut(context).unwrap()["pageInfo"].as_object_mut().unwrap().remove("endCursor");
                    }
                    ResponseTemplate::new(200).set_body_json(json!({"data":page}))
                }).mount(&server).await;
            let d = client_for(&server)
                .await
                .fetch_pr_detail("acme/alpha", 42)
                .await
                .unwrap();
            let coverage = serde_json::to_value(&d.checks_coverage).unwrap();
            assert_eq!(d.number, 42, "{case}: primary retained");
            assert_eq!(
                d.checks.len(),
                count,
                "{case}: all valid observations retained"
            );
            assert_eq!(coverage["state"] == "complete", case == "valid", "{case}");
            if case != "valid" {
                assert!(coverage["total"].is_null(), "{case}");
            }
            assert_eq!(
                server.received_requests().await.unwrap().len(),
                count,
                "{case}: no additional requests"
            );
        }
    }

    #[tokio::test]
    async fn detail_progress_deadline_keeps_first_page_and_ends_requests() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(body_string_contains("isMergeQueueEnabled"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(json!({"data":progress_detail_fixture()})),
            )
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(body_string_contains("ChecksPage"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_delay(std::time::Duration::from_secs(60))
                    .set_body_json(json!({"data":{}})),
            )
            .mount(&server)
            .await;
        let client =
            client_for(&server)
                .await
                .with_read_context(super::super::admission::ReadContext::new(
                    super::super::admission::ReadClass::Foreground,
                    // Room for the first page on a loaded runner; the
                    // stalled checks page outlasts it many times over.
                    std::time::Duration::from_secs(3),
                ));
        let started = Instant::now();
        let d = client.fetch_pr_detail("acme/alpha", 42).await.unwrap();
        assert!(started.elapsed() < std::time::Duration::from_secs(20));
        assert_eq!(d.checks.len(), 1);
        assert_eq!(
            d.checks_coverage.unwrap().state,
            super::super::model::ChecksState::Partial
        );
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        assert_eq!(server.received_requests().await.unwrap().len(), 2);
    }

    #[tokio::test]
    async fn detail_progress_uses_only_exact_clients_cached_ancestry() {
        let server = MockServer::start().await;
        let mut primary = progress_detail_fixture();
        primary["repository"]["pullRequest"]["commits"]["nodes"][0]["commit"]
            ["statusCheckRollup"] = serde_json::Value::Null;
        Mock::given(method("POST"))
            .and(body_string_contains("isMergeQueueEnabled"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"data":primary})))
            .mount(&server)
            .await;
        Mock::given(method("POST")).and(body_string_contains("query PrStack")).respond_with(ResponseTemplate::new(200).set_body_json(json!({"data":{"repository":{"defaultBranchRef":{"name":"main"},"pullRequest":{"number":42,"headRefOid":"head-a","headRefName":"topic","baseRefName":"main","stackEntry":{"position":1,"stack":{"number":7,"size":1}}}}}}))).mount(&server).await;
        let client = client_for(&server).await;
        super::super::ready_stacks::ready_stacks(
            &client,
            vec![super::super::ready_stacks::StackAsk {
                identity: crate::identity::PrIdentity {
                    source: Default::default(),
                    repo: "acme/alpha".into(),
                    number: 42,
                },
                head_oid: Some("head-a".into()),
                base_ref: Some("main".into()),
            }],
        )
        .await
        .unwrap();
        let d = client.fetch_pr_detail("acme/alpha", 42).await.unwrap();
        assert!(matches!(
            d.stack,
            super::super::model::PrStack::Stacked {
                native: true,
                size: 1,
                ..
            }
        ));
        let other = client_for(&server)
            .await
            .fetch_pr_detail("acme/alpha", 42)
            .await
            .unwrap();
        assert!(matches!(other.stack, super::super::model::PrStack::Unknown));
        assert_eq!(
            server.received_requests().await.unwrap().len(),
            3,
            "one advisory and two primary reads"
        );
    }

    #[tokio::test]
    async fn detail_progress_missing_or_denied_primary_never_becomes_success() {
        for raw in [
            json!({"data":{"repository":{"pullRequest":null}}}),
            json!({"errors":[{"message":"Synthetic denied"}]}),
            json!({"data":{"repository":{"pullRequest":{"number":42,"id":"PR","headRefOid":null}}}}),
        ] {
            let server = MockServer::start().await;
            Mock::given(method("POST"))
                .respond_with(ResponseTemplate::new(200).set_body_json(raw))
                .mount(&server)
                .await;
            assert!(client_for(&server)
                .await
                .fetch_pr_detail("acme/alpha", 42)
                .await
                .is_err());
            assert_eq!(server.received_requests().await.unwrap().len(), 1);
        }
    }

    #[tokio::test]
    async fn pr_detail_follows_check_pagination() {
        let server = MockServer::start().await;

        // The detail query: one check, and a cursor saying more remain.
        Mock::given(method("POST"))
            .and(path("/graphql"))
            .and(body_string_contains("mergeStateStatus"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "data": {"repository": {"pullRequest": {
                    "id":"PR-fixture", "headRefOid":"head-a", "baseRefName":"main", "number": 42,
                    "commits": {"nodes": [{"commit": {"oid":"head-a","statusCheckRollup": {
                        "state": "FAILURE",
                        "contexts": {
                            "totalCount":2,
                            "pageInfo": {"hasNextPage": true, "endCursor": "CUR1"},
                            "nodes": [{"id":"passing", "name": "passing-one", "conclusion": "SUCCESS",
                                       "detailsUrl": "https://x/1"}]
                        }
                    }}}]}
                }}}
            })))
            .mount(&server)
            .await;

        // The follow-up page, carrying the failure the first page omitted.
        Mock::given(method("POST"))
            .and(path("/graphql"))
            .and(body_string_contains("ChecksPage"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "data": {"repository": {"pullRequest": {
                    "number":42,"headRefOid":"head-a",
                    "commits": {"nodes": [{"commit": {"oid":"head-a","statusCheckRollup": {
                        "contexts": {
                            "totalCount":2,
                            "pageInfo": {"hasNextPage": false, "endCursor": "CUR1"},
                            "nodes": [{"id":"failing", "name": "failing-two", "conclusion": "FAILURE",
                                       "detailsUrl": "https://x/2"}]
                        }
                    }}}]}
                }}}
            })))
            .mount(&server)
            .await;

        let d = client_for(&server)
            .await
            .fetch_pr_detail("acme/alpha", 42)
            .await
            .unwrap();

        let names: Vec<&str> = d.checks.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(
            names,
            vec!["passing-one", "failing-two"],
            "every page of checks must reach the detail view"
        );
        assert_eq!(
            d.checks[1].state, "failure",
            "a failure on a later page must survive the merge"
        );
    }

    /// The page budget is what bounds the one serial request chain in the
    /// app (#790). A rollup that never says `hasNextPage: false` is the
    /// shape that used to cost 20 POSTs and over 30 seconds of spinner;
    /// the assertion is on the REQUEST COUNT, because the latency this
    /// guards is a multiple of it and nothing else in the test can see
    /// the difference.
    #[tokio::test]
    async fn pr_detail_stops_paging_checks_at_the_budget() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/graphql"))
            .and(body_string_contains("isMergeQueueEnabled"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "data": {"repository": {"pullRequest": {
                    "id":"PR-fixture", "headRefOid":"head-a", "baseRefName":"main", "number": 42, "title": "t",
                    "commits": {"nodes": [{"commit": {"oid":"head-a","statusCheckRollup": {
                        "contexts": {
                            "totalCount": 412,
                            "pageInfo": {"hasNextPage": true, "endCursor": "CUR0"},
                            "nodes": [{"id":"a", "name": "a", "conclusion": "SUCCESS"}]
                        }
                    }}}]}
                }}}
            })))
            .mount(&server)
            .await;

        // Always another page, and always a fresh cursor so the loop's
        // own "cursor did not advance" guard is not what stops it.
        Mock::given(method("POST"))
            .and(path("/graphql"))
            .and(body_string_contains("ChecksPage"))
            .respond_with(|request: &wiremock::Request| {
                let body: serde_json::Value=request.body_json().unwrap();
                let cursor=body["variables"]["after"].as_str().unwrap();
                let next=format!("{cursor}-next");
                ResponseTemplate::new(200).set_body_json(json!({"data":{"repository":{"pullRequest":{
                    "number":42,"headRefOid":"head-a","commits":{"nodes":[{"commit":{"oid":"head-a","statusCheckRollup":{"contexts":{
                        "totalCount":412,"pageInfo":{"hasNextPage":true,"endCursor":next},"nodes":[{"id":cursor,"name":cursor,"conclusion":"SUCCESS"}]
                    }}}}]}
                }}}}))
            })
            .mount(&server)
            .await;

        let d = client_for(&server)
            .await
            .fetch_pr_detail("acme/alpha", 42)
            .await
            .unwrap();

        // The stack lookup (#1452) runs BESIDE this chain, not in it, so it
        // is not part of the serial count this test guards.
        let posts = server
            .received_requests()
            .await
            .unwrap()
            .iter()
            .filter(|r| !String::from_utf8_lossy(&r.body).contains("query PrStack"))
            .count();
        assert_eq!(
            posts, 4,
            "one detail query plus at most three check pages; {posts} POSTs is the #790 chain"
        );
        assert_eq!(d.checks.len(), 4, "every page fetched must still be merged");
        assert_eq!(
            d.checks_total, 412,
            "a capped list must carry GitHub's own count so the panel can say what is missing"
        );
    }

    /// Absent `totalCount` reads as "nothing missing", not as zero.
    ///
    /// A cached payload written before #790 added the field, or a partial
    /// response that dropped it, would otherwise make the panel claim
    /// "showing 1 of 0" -- a subtraction against a count smaller than the
    /// list, which is the failure mode `poll::truncation_payload` takes
    /// the same care over.
    #[tokio::test]
    async fn pr_detail_without_a_check_total_reports_unknown_coverage() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/graphql"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "data": {"repository": {"pullRequest": {
                    "id":"PR-fixture", "headRefOid":"head-a", "baseRefName":"main", "number": 42, "title": "t",
                    "commits": {"nodes": [{"commit": {"oid":"head-a","statusCheckRollup": {
                        "contexts": {
                            "pageInfo": {"hasNextPage": false, "endCursor": null},
                            "nodes": [{"id":"a", "name": "a", "conclusion": "SUCCESS"}]
                        }
                    }}}]}
                }}}
            })))
            .mount(&server)
            .await;

        let d = client_for(&server)
            .await
            .fetch_pr_detail("acme/alpha", 42)
            .await
            .unwrap();
        assert_eq!(d.checks.len(), 1);
        assert_eq!(
            d.checks_coverage.as_ref().unwrap().state,
            super::super::model::ChecksState::Unknown
        );
        assert_eq!(
            d.checks_total, 1,
            "legacy count remains compatible; modern coverage must qualify unknown"
        );
    }

    /// Every `graphql_partial_ok` call site consults the refusal count.
    ///
    /// # What it enforces
    ///
    /// A production function that runs a GraphQL document through
    /// `graphql_partial_ok` must also read `refused_fields` from the
    /// response -- directly, or by handing it to one of the two rejecters
    /// -- or appear in `NO_REFUSAL_READ` below with a recorded reason.
    ///
    /// # The findings it would have caught (#854)
    ///
    /// `graphql_partial_ok` exists to keep `data` when `errors`
    /// accompanies it, which is right: 26 good PR nodes beat none. The
    /// corollary is that every caller inherits a response that may be
    /// PARTIAL and has to decide what to do about it. One caller did:
    /// `fetch_reviewing_snapshot` has called
    /// `reject_empty_after_refusals` since #317, whose doc spells the cost
    /// out -- a refused page cached as "No open pull requests", shown
    /// indefinitely because the query stays fresh for a minute.
    ///
    /// Five count paths did not, and each read its number through
    /// `as_u64().unwrap_or(0)`:
    ///
    /// - `count_reviewing` -- the sidebar badge, which then reads "you
    ///   are all caught up" on a query that never answered.
    /// - `fetch_periods` and `fetch_history` -- the delta cards and the
    ///   chart, where a zeroed bucket draws a trough.
    /// - `fetch_stats` -- a confident zero merged pull requests.
    /// - `fetch_cycle_trend` -- the sharpest: `map_cycle_trend` derives
    ///   `sampled` from the count, so a refused total flips `sampled` to
    ///   FALSE and a 100-PR sample of a busy week is presented as the
    ///   complete week.
    ///
    /// The rule was written down the whole time, twice.
    /// `reject_empty_after_refusals` sits thirty lines above
    /// `count_reviewing`, and `stats/fetch.rs:1087` refuses to default a
    /// missing bucket in so many words -- "defaulting here would draw a
    /// trough that reads as a quiet day". Neither reached these five.
    ///
    /// # What it cannot see
    ///
    /// - **Whether the consultation is CORRECT.** It checks that
    ///   `refused_fields` is read in the same function, not that the
    ///   answer changes anything. A caller that reads the count and
    ///   discards it passes. The behavioural tests beside each path are
    ///   what cover that.
    /// - **A call it cannot follow.** `search_page` runs the document and
    ///   its CALLER consults refusals; a text scan cannot see across that
    ///   boundary, so both halves of such a split need an entry below.
    /// - **`stats_graphql`'s callers**, which are in another module
    ///   entirely. `stats/fetch.rs`' seven readers all call
    ///   `refused_fields_of`, and
    ///   `every_stats_read_goes_through_the_process_wide_permit` is what
    ///   keeps that the only door.
    #[test]
    fn every_partial_ok_call_site_consults_the_refusal_count() {
        /// Call sites that legitimately do not read the count, each with
        /// its reason. An explicit, reviewed list rather than a looser
        /// pattern, for the reason `check-privacy.sh:120` gives: a guard
        /// that cries wolf is a guard somebody disables.
        const NO_REFUSAL_READ: &[(&str, &str)] = &[
            // Runs the document; its callers consult the count on the
            // response it returns. `fetch_reviewing_snapshot` does so
            // through `reject_empty_after_refusals`.
            (
                "search_page",
                "returns the raw response; its callers read the count",
            ),
            // The viewer login. A refusal here cannot become a confident
            // wrong answer: an absent login is already treated as the
            // failure it is rather than as a user named "".
            (
                "fetch_viewer",
                "an absent login is already handled as a failure, not defaulted",
            ),
            (
                "fetch_viewer_metered",
                "as `fetch_viewer`; this one also records the spend",
            ),
            // The stats layer's door. Its readers each call
            // `refused_fields_of`, which a scan of this file cannot see.
            (
                "stats_graphql",
                "the stats layer reads the count at each of its own readers",
            ),
            // #1440. A refusal can only SHRINK what this answers: its
            // mapper treats a null alias as unanswered and skips a node
            // missing a field, and the only thing an answer can do is
            // upgrade a worktree to merged. Nothing is ever rendered as
            // "GitHub found no merge", so there is no zero to lie with.
            (
                "merged_heads",
                "`worktrees::github::map_merged_heads` reads a refused alias as unanswered",
            ),
            // One search node. `jira::lookup::map_search` refuses a reply
            // with no `search` object rather than reading it as "no pull
            // requests", and the UI says "searched" only for an answer.
            (
                "jira_title_search",
                "`jira::lookup::map_search` refuses a reply without a search object",
            ),
            // The machinery itself, not a caller of it.
            ("graphql_partial_ok", "the helper itself"),
        ];

        // Line endings normalised before any byte pattern runs. A Windows
        // checkout with `core.autocrlf` has CRLF, so the `"\n#[cfg(test)]"`
        // split below finds nothing there and `prod` becomes the WHOLE
        // file -- test code included, judged by production rules. A false
        // positive on one platform only. `health::runaway` and
        // `src-mobile::background` each record observing exactly this on
        // the `platform (windows-latest)` job.
        let src = include_str!("client.rs").replace("\r\n", "\n");
        let src = src.as_str();
        let prod = src.split_once("\n#[cfg(test)]").map_or(src, |(p, _)| p);
        // `fn` openers at both indentations: free functions at column 0
        // and methods inside the `impl` block.
        const FN: &[&str] = &[
            "\n    fn ",
            "\n    pub fn ",
            "\n    pub async fn ",
            "\n    pub(super) async fn ",
            "\n    async fn ",
            "\nfn ",
            "\npub fn ",
            "\npub async fn ",
            "\nasync fn ",
        ];

        let mut seen: Vec<String> = Vec::new();
        let mut at = 0usize;
        while let Some(i) = prod[at..].find("graphql_partial_ok(") {
            let hit = at + i;
            at = hit + 1;
            let line_start = prod[..hit].rfind('\n').map_or(0, |j| j + 1);
            let line_end = prod[hit..].find('\n').map_or(prod.len(), |j| hit + j);
            let line = &prod[line_start..line_end];
            // A comment naming the helper. This file discusses it at
            // length, so without the skip the guard would fire on the
            // very prose that states the rule it enforces.
            if line.trim_start().starts_with("//") {
                continue;
            }

            // The enclosing function: back to the nearest `fn`, forward to
            // the next one, so the read has to be in THIS function.
            let before = &prod[..hit];
            let start = FN.iter().filter_map(|m| before.rfind(m)).max().unwrap_or(0);
            let body = &prod[start..];
            let rel = hit - start;
            // Searched FROM the hit, not from the start of the body.
            // `body.find(m)` finds each pattern's FIRST occurrence, which
            // may already be behind `rel` -- so filtering those out
            // discards the pattern entirely rather than looking for its
            // next occurrence, and the body then ran to the next pattern
            // that happened to appear later. That gave `count_reviewing` a
            // 5,797-byte body spanning six functions, so it "consulted"
            // refusals that a neighbour consulted, and the guard passed
            // over the very defect it was written for. Caught only by
            // reverting the fix and watching it NOT fail.
            let end = FN
                .iter()
                .filter_map(|m| body[rel..].find(m).map(|e| rel + e))
                .min()
                .unwrap_or(body.len());
            let body = &body[..end];
            let name = body
                .split_once("fn ")
                .and_then(|(_, r)| r.split(['(', '<']).next())
                .unwrap_or("<unknown>")
                .trim()
                .to_string();

            seen.push(name.clone());
            if NO_REFUSAL_READ.iter().any(|(n, _)| *n == name) {
                continue;
            }
            // Reading the count, in any of the three spellings: the reader
            // itself, or either rejecter -- which takes the count as an
            // argument, so calling one means having read it.
            let consults = body.contains("refused_fields(")
                || body.contains("reject_empty_after_refusals")
                || body.contains("reject_missing_count_after_refusals");
            assert!(
                consults,
                "`{name}` runs a document through `graphql_partial_ok` and never reads \
                 `refused_fields` from the response. `graphql_partial_ok` keeps `data` \
                 when GitHub refuses fields -- deliberately -- so every caller inherits \
                 a response that may be PARTIAL and has to say so rather than render it \
                 as an answer. A refused count read through `unwrap_or(0)` is the worst \
                 shape this takes: zero is indistinguishable from a quiet week, and \
                 `count_reviewing` showed exactly that on the sidebar badge as \
                 \"nothing awaits your review\" (#854). Use \
                 `reject_empty_after_refusals` for a list or \
                 `reject_missing_count_after_refusals` for a count, or record here why \
                 this one cannot.\n    {}",
                line.trim()
            );
        }

        // Guards the guard. A renamed helper or a moved file would
        // otherwise leave this passing over an empty list --
        // `every_stats_query_meters_itself` asserts the same way and for
        // the same reason.
        assert!(
            seen.len() >= 9,
            "only {} `graphql_partial_ok` call site(s) found; the scan is broken, not \
             the code",
            seen.len()
        );
        // And every exemption must still correspond to a real call site,
        // so the list cannot quietly outlive what it excuses. A stale
        // entry is how an allowlist stops describing the code.
        for (name, why) in NO_REFUSAL_READ {
            assert!(
                seen.iter().any(|s| s == name),
                "NO_REFUSAL_READ excuses `{name}` ({why}), which no longer calls \
                 `graphql_partial_ok`. Remove the entry."
            );
        }
    }
    async fn bound_client_for(server: &MockServer) -> GitHubClient {
        GitHubClient::new(
            octocrab::Octocrab::builder()
                .base_uri(server.uri())
                .unwrap()
                .personal_token("synthetic-token".to_string())
                .add_retry_config(octocrab::service::middleware::retry::RetryConfig::None)
                .build()
                .unwrap(),
        )
    }
    #[tokio::test]
    async fn head_bound_review_sends_viewed_commit_once_and_returns_semantic_receipt() {
        use super::super::mutate::{BoundReviewOutcome, BoundReviewRequest};
        let server = MockServer::start().await;
        Mock::given(method("POST")).and(path("/graphql")).respond_with(ResponseTemplate::new(200).set_body_json(json!({"data":{"addPullRequestReview":{"pullRequestReview":{"id":"REVIEW-1","state":"APPROVED","submittedAt":"2026-10-01T12:00:00Z","author":{"login":"fixture"},"commit":{"oid":"viewed-head"},"pullRequest":{"id":"PR-7","number":7,"repository":{"nameWithOwner":"fixture/project"}}}}}}))).mount(&server).await;
        let result = bound_client_for(&server)
            .await
            .add_review_at_head(&BoundReviewRequest {
                id: "PR-7".into(),
                repo: "fixture/project".into(),
                number: 7,
                verdict: "approve".into(),
                body: String::new(),
                expected_head: "viewed-head".into(),
                expected_viewer: "fixture".into(),
            })
            .await;
        let calls = server.received_requests().await.unwrap();
        assert_eq!(calls.len(), 1, "no read preflight or write replay");
        let body: serde_json::Value = calls[0].body_json().unwrap();
        assert_eq!(body["variables"]["head"], "viewed-head");
        assert!(body["query"].as_str().unwrap().contains("commitOID: $head"));
        assert!(
            matches!(result,BoundReviewOutcome::Acknowledged{receipt} if receipt.review_id=="REVIEW-1" && receipt.commit_oid=="viewed-head")
        );
    }

    #[tokio::test]
    async fn head_bound_review_requires_identity_and_never_replays_ambiguous_results() {
        use super::super::mutate::{BoundReviewOutcome, BoundReviewRequest};
        let request = BoundReviewRequest {
            id: "PR-7".into(),
            repo: "fixture/project".into(),
            number: 7,
            verdict: "approve".into(),
            body: String::new(),
            expected_head: "viewed-head".into(),
            expected_viewer: "fixture".into(),
        };
        for (state, actor, head, present, acknowledged) in [
            ("APPROVED", "fixture", "viewed-head", true, true),
            ("FUTURE_SUBMITTED", "fixture", "viewed-head", true, true),
            ("PENDING", "fixture", "viewed-head", true, false),
            ("", "fixture", "viewed-head", true, false),
            ("APPROVED", "other", "viewed-head", true, false),
            ("APPROVED", "fixture", "other-head", true, false),
            ("APPROVED", "fixture", "viewed-head", false, false),
        ] {
            let server = MockServer::start().await;
            let receipt = if present {
                json!({"id":"REVIEW-1", "state":state, "author":{"login":actor}, "commit":{"oid":head}, "pullRequest":{"id":"PR-7", "number":7, "repository":{"nameWithOwner":"fixture/project"}}})
            } else {
                serde_json::Value::Null
            };
            Mock::given(method("POST"))
                .respond_with(ResponseTemplate::new(200).set_body_json(
                    json!({"data":{"addPullRequestReview":{"pullRequestReview":receipt}}}),
                ))
                .mount(&server)
                .await;
            let outcome = bound_client_for(&server)
                .await
                .add_review_at_head(&request)
                .await;
            assert_eq!(
                matches!(outcome, BoundReviewOutcome::Acknowledged { .. }),
                acknowledged
            );
            assert_eq!(server.received_requests().await.unwrap().len(), 1);
        }
        for (status, body, rejected) in [
            (
                200,
                json!({"errors":[{"message":"Cannot approve own pull request"}]}),
                true,
            ),
            (200, json!({"data":null}), false),
            (
                403,
                json!({"message":"Resource not accessible by integration"}),
                true,
            ),
            (
                200,
                json!({"data":{"addPullRequestReview":{"pullRequestReview":{"id":"REVIEW-1"}}},"errors":[{"message":"optional review field refused"}]}),
                false,
            ),
            (502, json!({"message":"temporary synthetic failure"}), false),
        ] {
            let server = MockServer::start().await;
            Mock::given(method("POST"))
                .respond_with(ResponseTemplate::new(status).set_body_json(body))
                .mount(&server)
                .await;
            let outcome = bound_client_for(&server)
                .await
                .add_review_at_head(&request)
                .await;
            assert_eq!(
                matches!(outcome, BoundReviewOutcome::Rejected { .. }),
                rejected
            );
            assert!(!matches!(outcome, BoundReviewOutcome::Acknowledged { .. }));
            assert_eq!(server.received_requests().await.unwrap().len(), 1);
        }
        let server = MockServer::start().await;
        let mut missing = request;
        missing.expected_head.clear();
        assert!(matches!(
            bound_client_for(&server)
                .await
                .add_review_at_head(&missing)
                .await,
            BoundReviewOutcome::NotDispatched { .. }
        ));
        assert!(server.received_requests().await.unwrap().is_empty());
    }
    /// A review GitHub refused for the token was NOT applied (#2013): it is
    /// `Rejected` -- carrying the marker so the frontend offers sign-in --
    /// never `Uncertain`, which would hold the review as unresolved and
    /// tell the user to check GitHub for a write that cannot have landed.
    /// Both shapes: an HTTP 401, and "Bad credentials" in a 200 body.
    #[tokio::test]
    async fn head_bound_review_with_a_rejected_token_is_rejected_not_uncertain() {
        use super::super::mutate::{BoundReviewOutcome, BoundReviewRequest};
        let request = BoundReviewRequest {
            id: "PR-7".into(),
            repo: "fixture/project".into(),
            number: 7,
            verdict: "approve".into(),
            body: String::new(),
            expected_head: "viewed-head".into(),
            expected_viewer: "fixture".into(),
        };
        for (status, body) in [
            (401, json!({"message":"Bad credentials"})),
            (
                200,
                json!({"data":null,"errors":[{"message":"Bad credentials"}]}),
            ),
        ] {
            let server = MockServer::start().await;
            Mock::given(method("POST"))
                .respond_with(ResponseTemplate::new(status).set_body_json(body))
                .expect(1)
                .mount(&server)
                .await;
            let outcome = bound_client_for(&server)
                .await
                .add_review_at_head(&request)
                .await;
            match outcome {
                BoundReviewOutcome::Rejected { message } => assert!(
                    message.starts_with(crate::commands::AUTH_EXPIRED),
                    "status {status}: the marker must lead: {message}"
                ),
                other => panic!("status {status}: expected Rejected, got {other:?}"),
            }
        }
    }
    #[tokio::test]
    async fn head_bound_review_timeout_is_uncertain_once_and_cooldown_never_dispatches() {
        use super::super::mutate::{BoundReviewOutcome, BoundReviewRequest};
        let request = BoundReviewRequest {
            id: "PR-7".into(),
            repo: "fixture/project".into(),
            number: 7,
            verdict: "approve".into(),
            body: String::new(),
            expected_head: "viewed-head".into(),
            expected_viewer: "fixture".into(),
        };
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_delay(std::time::Duration::from_secs(120))
                    .set_body_json(json!({"data":null})),
            )
            .mount(&server)
            .await;
        let client = bound_client_for(&server).await;
        let worker = tokio::spawn({
            let client = client.clone();
            let request = request.clone();
            async move { client.add_review_at_head(&request).await }
        });
        while server.received_requests().await.unwrap().is_empty() {
            tokio::task::yield_now().await;
        }
        tokio::time::pause();
        tokio::time::advance(SEARCH_BUDGET).await;
        assert!(matches!(
            worker.await.unwrap(),
            BoundReviewOutcome::Uncertain { .. }
        ));
        tokio::time::resume();
        assert_eq!(server.received_requests().await.unwrap().len(), 1);
        let server = MockServer::start().await;
        let client = bound_client_for(&server).await;
        client
            .read_transport
            .admission
            .limit(super::super::admission::Bucket::Graphql, 300, true);
        assert!(matches!(
            client.add_review_at_head(&request).await,
            BoundReviewOutcome::NotDispatched { .. }
        ));
        assert!(server.received_requests().await.unwrap().is_empty());
    }
    #[tokio::test]
    async fn legacy_review_missing_receipt_is_not_success() {
        use super::super::mutate::ReviewVerdict;
        for receipt in [serde_json::Value::Null, json!({}), json!({"state":""})] {
            let server = MockServer::start().await;
            Mock::given(method("POST"))
                .respond_with(ResponseTemplate::new(200).set_body_json(
                    json!({"data":{"addPullRequestReview":{"pullRequestReview":receipt}}}),
                ))
                .mount(&server)
                .await;
            assert!(matches!(
                bound_client_for(&server)
                    .await
                    .add_review("PR-7", ReviewVerdict::Approve, "")
                    .await,
                Err(ClientError::UnconfirmedWrite)
            ));
            assert_eq!(server.received_requests().await.unwrap().len(), 1);
        }
    }
}
