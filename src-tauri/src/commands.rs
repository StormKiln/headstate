//! The Tauri command surface. React never talks to GitHub directly -- it
//! calls these commands and listens for the `prs-updated` event that
//! [`crate::poll`] emits in the background.

use crate::artifacts::scan::ArtifactScan;
use crate::clock::ClockExt;

#[tauri::command]
pub async fn save_markdown(
    window: tauri::WebviewWindow,
    markdown: String,
) -> Result<String, String> {
    crate::markdown_export::save_markdown(window, markdown).await
}

use crate::github::client::GitHubClient;
use crate::github::model::{PrDetail, PullRequest};
use crate::github::mutate::{PrAction, ReviewVerdict};
use crate::store::{open_db, settings, CachedList};
use std::sync::Arc;
use tauri::{AppHandle, Emitter, Manager, State};

/// Enough for the UI to render a real first-run screen (e.g. "install gh
/// and run `gh auth login`") rather than a generic error. `message` is
/// already display-ready prose from `gh`'s own stderr when auth failed; it
/// is never re-wrapped or parsed, and it never contains the token itself.
#[derive(Debug, Clone, serde::Serialize)]
pub struct AuthState {
    pub ok: bool,
    pub message: String,
}

/// Managed state wrapping the client. `None` when startup auth failed (no
/// `gh` token available), so commands that need GitHub can fail with a
/// clear message instead of the generic "state not managed" error Tauri
/// would otherwise return if the client type were unmanaged entirely.
pub struct GhClient(pub Option<Arc<GitHubClient>>);

/// Shown when no client exists. Duplicated across five commands
/// before this; a const means the five cannot drift apart.
///
/// # Why it carries a marker
///
/// This is a "we did not ask" condition, not a "they did not answer" one
/// (#1050, #1124). `GhClient` holds `None`, so no request is ever
/// constructed -- but it rejected through the same `Result<T, String>`
/// channel as `ClientError::Timeout`, and `QueryError` therefore rendered
/// both as one red panel offering the same "Try again". The retry could
/// not work: nothing about pressing it makes a token appear.
///
/// #1050 is the same defect one surface over -- a stats load the process
/// declined to issue, reported as GitHub having not answered, with both
/// halves wrong.
///
/// The marker is how the variant survives the IPC boundary, which
/// flattens everything to a string. Exactly the mechanism
/// `src/lib/cancelled.ts` uses for a dismissed biometric prompt, and for
/// the same reason: the classification exists on this side and has to
/// reach the other one intact.
pub const NOT_ASKED: &str = "headstate:not-asked";

/// The prose shown to the user, after the marker is stripped.
pub const AUTH_ERR_TEXT: &str = "not authenticated: run `gh auth login`";

/// The rejection itself: marker, then the prose.
///
/// One string rather than two fields because a Tauri command's error IS
/// a string; a struct would be serialised and the frontend would parse
/// it, which is a heavier contract for one bit of information.
///
/// That reasoning held while there was ONE bit, and #1202 is the point
/// where it stopped holding: the frontend now pattern-matches message
/// TEXT at a dozen sites to recover distinctions this side already
/// knew. So the remote wire carries [`crate::remote::error_kind`]'s
/// `{kind, message}` object instead -- classified once at
/// `surface::res`, the single place a rejection crosses.
///
/// This constant is NOT superseded. It is still the marker, still
/// embedded in the prose, and still what `classify` matches on; the
/// struct is built around it rather than replacing it, which is why no
/// command signature had to change and why `notAsked.ts` keeps working
/// untouched.
/// Written out rather than concatenated from the two consts above:
/// `concat!` takes literals only, and a `const fn` join is not possible
/// for `&str` on stable. The agreement is asserted by
/// `the_rejection_is_the_marker_then_the_prose` below rather than left
/// to a reader to check.
pub const AUTH_ERR: &str = "headstate:not-asked not authenticated: run `gh auth login`";

/// The marker a failure carries when GitHub REJECTED the token we sent,
/// as opposed to never being asked for one at all (#1230).
///
/// # What it marks, and where that is decided
///
/// It is prepended by [`crate::github::client`] when a request comes
/// back `401 Unauthorized`, or when GraphQL answers "Bad credentials" in
/// a body. The decision is made on a TYPED value at the point the
/// condition is first known -- `octocrab::Error::GitHub`'s `status_code`
/// is an `http::StatusCode`, and the arm tests it for 401. Nothing reads
/// English to reach that decision.
///
/// # Why a marker rather than a struct on the wire
///
/// Exactly `NOT_ASKED`'s reason, and established by measurement rather
/// than assumed: #1230's tier-2 work read all three transports and
/// found that the `{kind, message}` object #1202 put on the remote wire
/// reaches the webview on NEITHER. The desktop's `poll-error` is a
/// Tauri event carrying a bare `String`; the phone's `remote_call` is
/// `Result<Value, String>`, and the companion's proxy reads `message`
/// and drops `kind` one process early. A marker embedded in the prose
/// is the only classification this codebase has that crosses, which is
/// why `NOT_ASKED` was never superseded.
///
/// The kind is still the type: [`crate::remote::error_kind::ErrorKind`]
/// gains `ExpiredToken`, asserted against the TypeScript union in both
/// directions by `mirroredConstants.test.ts`. This constant is only its
/// transport.
///
/// # Why this is not the old regex moved across the boundary
///
/// A marker is a fixed string this crate emits and matches as a prefix
/// against its own constant. The regex it replaces --
/// `/401|unauthorized|bad credentials/i` run over the banner's prose in
/// `AuthGate.tsx` -- was English matched against a pattern that hoped
/// GitHub kept wording things the same way, and it was already wrong:
/// octocrab's `Display` for `Error::GitHub` is the bare word "GitHub",
/// so a real HTTP 401 reached the banner as "GitHub request failed:
/// GitHub" and the regex did not match it. The remedy never appeared
/// for the case it was written for; it fired only when GitHub happened
/// to put "Bad credentials" in a GraphQL body. Deciding on the status
/// code fixes that as a consequence of typing it, which is the argument
/// for typing it.
///
/// # Prefix, not a replacement
///
/// The marker is prepended to whatever the error already said and
/// stripped before display, so the sentence the user reads is
/// unchanged. Only how the remedy is DECIDED changed.
pub const AUTH_EXPIRED: &str = "headstate:expired-token";

pub(crate) fn profile_dir(app: &AppHandle) -> tauri::Result<std::path::PathBuf> {
    #[cfg(feature = "enterprise-harness")]
    if let Some(profile) = app.try_state::<crate::enterprise_harness::Profile>() {
        return Ok(profile.0.clone());
    }
    app.path().app_data_dir()
}

pub fn db_path(app: &AppHandle) -> std::path::PathBuf {
    profile_dir(app)
        .unwrap_or_else(|_| std::path::PathBuf::from("."))
        .join("headstate.db")
}

fn configured_gitlab_host(app: &AppHandle) -> Result<String, String> {
    let conn = open_db(&db_path(app)).map_err(|_| "Could not read the GitLab host setting.")?;
    crate::gitlab::host::read_host(&conn).map_err(|error| error.to_string())
}

fn require_gitlab_host(app: &AppHandle, candidate: &str) -> Result<(), String> {
    let configured = configured_gitlab_host(app)?;
    if candidate == configured {
        Ok(())
    } else {
        Err("This GitLab host is not the one configured in Settings.".into())
    }
}

/// DIAGNOSTIC COMMAND (Settings > diagnostic log).
///
/// Lets the frontend write into the same log file as the Rust side, so
/// one file shows the whole path in order: React deciding to fetch, the
/// command running, the HTTP request, and React settling. Without a
/// shared timeline the two halves cannot be lined up, and the open
/// question is precisely WHICH half the missing minute is in.
///
/// Takes an already-formatted line rather than structured fields: every
/// caller is in this repo and passes counts and timings only.
///
/// The line is dropped when diagnostics are off, so the frontend does
/// not need its own copy of the flag -- one source of truth for one
/// setting.
#[tauri::command]
pub fn diag_log(line: String) {
    // Truncated: a log line is not a channel for page content, and a
    // bounded length means a runaway caller cannot fill the disk.
    let line: String = line.chars().take(300).collect();
    crate::diag!("[diag][ui] {line}");
}

/// The saved authored list as a bare array, for callers that cannot read
/// a qualification. Never talks to GitHub.
///
/// The bare-array contract is kept for wire compatibility: phones from
/// before 9.0 call this and read the answer as `PullRequest[]`, and the
/// first frame of `/v1/events` carries the same list. Callers that can
/// render a qualification read [`get_source_snapshot`] instead, which is
/// what the frontend and the current companion do.
///
/// An array cannot say "old" or "not loaded yet", and an empty array
/// says "you have no open pull requests". So only a list that can be
/// presented as current is answered with rows; every other state is an
/// error naming why (#1997). See [`current_rows`].
#[tauri::command]
pub async fn get_cached(app: AppHandle) -> Result<Vec<PullRequest>, String> {
    off_main_thread(move || get_cached_blocking(app)).await
}

/// [`get_cached`]'s work, on the caller's thread (#1959).
fn get_cached_blocking(app: AppHandle) -> Result<Vec<PullRequest>, String> {
    get_cached_answer(app)?.map_err(|not_current| not_current.0)
}

/// Why a saved list cannot be answered as a bare array: a sentence for
/// the reader. Distinct from an outer `Err`, which means the database
/// could not be read at all.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct NotCurrent(pub(crate) String);

/// [`get_cached`]'s answer, with "the database could not be read" (outer)
/// kept apart from "read, but not presentable as current" (inner). The
/// event stream's opening frame needs the difference: the second is an
/// ordinary state that sends no frame, not a fault worth a warning.
pub(crate) fn get_cached_answer(
    app: AppHandle,
) -> Result<Result<Vec<PullRequest>, NotCurrent>, String> {
    let snapshot = get_source_snapshot_blocking(
        app,
        crate::identity::Source::default(),
        CachedList::Authored,
    )?;
    Ok(current_rows(snapshot.snapshot.data))
}

/// The rows of a saved list only when they can be shown as current.
///
/// - Fresh and verified: the rows, including a measured empty list.
/// - Too old: refused, with its age. Returning `[]` here read as "no pull
///   requests" (#1997); returning the rows bare would present an
///   hour-old list as current. A bare array has no third option.
/// - Never loaded: refused. Absent is not zero.
/// - Withheld or unreadable: refused, with the reason.
fn current_rows(
    data: crate::store::source_cache::SnapshotData,
) -> Result<Vec<PullRequest>, NotCurrent> {
    use crate::store::source_cache::SnapshotData;
    match data {
        SnapshotData::Available {
            prs,
            stale_secs: None,
            ..
        } => Ok(prs),
        SnapshotData::Available {
            stale_secs: Some(age),
            ..
        } => Err(NotCurrent(format!(
            "The saved pull request list is {} old and may no longer be accurate. \
             Refresh to load the current list.",
            coarse_age(age)
        ))),
        SnapshotData::Missing => Err(NotCurrent(
            "No pull request list has been loaded yet. Refresh to load it.".into(),
        )),
        SnapshotData::Withheld { reason } => Err(NotCurrent(reason)),
        SnapshotData::Unreadable | SnapshotData::GitLabAvailable { .. } => Err(NotCurrent(
            "The saved pull request list could not be read. Refresh to load it again.".into(),
        )),
    }
}

/// "3 hours", "2 days": the precision a reader needs to judge a saved list.
fn coarse_age(secs: i64) -> String {
    let (n, unit) = match secs.max(0) {
        s if s < 2 * 60 => (s.max(1), "second"),
        s if s < 2 * 60 * 60 => (s / 60, "minute"),
        s if s < 2 * 24 * 60 * 60 => (s / (60 * 60), "hour"),
        s => (s / (24 * 60 * 60), "day"),
    };
    format!("{n} {unit}{}", if n == 1 { "" } else { "s" })
}

#[cfg(test)]
mod get_cached_tests {
    use super::{current_rows, NotCurrent};
    use crate::github::model::PullRequest;
    use crate::identity::Source;
    use crate::store::source_cache::{
        load_qualified_snapshot, save_owned_source_snapshot, Coverage,
    };
    use crate::store::CachedList;

    fn row() -> PullRequest {
        serde_json::from_value(serde_json::json!({
            "number": 7, "title": "fixture", "url": "https://github.com/o/r/pull/7",
            "repo": "o/r", "author": "alice", "is_draft": false,
            "head_ref": "topic", "base_ref": "main", "created_at": "2026-01-01T00:00:00Z",
            "updated_at": "2026-01-01T00:00:00Z", "ci": "pending", "merge": "checking",
            "review": "review_required", "in_merge_queue": false, "labels": [], "comment_count": 0
        }))
        .unwrap()
    }

    /// `get_cached`'s answer for what is on disk, read the way the
    /// command reads it: owned by `alice`, viewed as `alice`.
    fn answer(rows: Option<&[PullRequest]>, age: &str) -> Result<Vec<PullRequest>, NotCurrent> {
        let dir = tempfile::tempdir().unwrap();
        let conn = crate::store::open_db(&dir.path().join("t.db")).unwrap();
        if let Some(rows) = rows {
            save_owned_source_snapshot(
                &conn,
                &Source::default(),
                CachedList::Authored,
                rows,
                &Coverage::Complete,
                Some("alice"),
            )
            .unwrap();
            conn.execute(
                "UPDATE snapshot SET fetched_at = datetime('now', ?1)",
                [age],
            )
            .unwrap();
        }
        let snapshot = load_qualified_snapshot(
            &conn,
            &Source::default(),
            CachedList::Authored,
            Some("alice"),
            None,
        )
        .unwrap();
        current_rows(snapshot.snapshot.data)
    }

    /// #1997: a saved list too old to show as current answered `Ok([])`,
    /// which the phone stored and painted as "no pull requests". It is
    /// refused instead, with its age -- never an unqualified empty list.
    #[test]
    fn a_stale_list_is_refused_with_its_age_not_answered_as_empty() {
        let got = answer(Some(&[row()]), "-3 hours");
        let Err(NotCurrent(why)) = got else {
            panic!("a stale list must not be answered as a bare array: {got:?}");
        };
        assert!(why.contains("3 hours old"), "{why}");
    }

    /// Absent is not zero: a list never loaded is refused, not `[]`.
    #[test]
    fn a_list_never_loaded_is_refused_not_answered_as_empty() {
        let got = answer(None, "");
        assert!(
            matches!(&got, Err(NotCurrent(why)) if why.contains("loaded yet")),
            "{got:?}"
        );
    }

    /// The other direction: a current list keeps its rows, and a
    /// MEASURED empty list is still an empty answer -- zero is zero.
    #[test]
    fn a_current_list_is_answered_with_its_rows_including_a_measured_empty_one() {
        assert_eq!(answer(Some(&[row()]), "-1 minute").unwrap().len(), 1);
        assert_eq!(answer(Some(&[]), "-1 minute").unwrap(), vec![]);
    }

    #[test]
    fn coarse_age_reads_as_a_person_would_say_it() {
        assert_eq!(super::coarse_age(3601), "60 minutes");
        assert_eq!(super::coarse_age(3 * 3600 + 5), "3 hours");
        assert_eq!(super::coarse_age(86_400), "24 hours");
        assert_eq!(super::coarse_age(3 * 86_400), "3 days");
        assert_eq!(super::coarse_age(60 * 60 * 48), "2 days");
    }
}

/// A user-initiated, out-of-band fetch (e.g. a manual refresh button).
/// Keeps its own source/list cache and status current without changing cadence.
#[tauri::command]
pub async fn refresh_now(
    app: AppHandle,
    client: State<'_, GhClient>,
    request_id: Option<String>,
) -> Result<RefreshReply, String> {
    refresh_reply(app, client, CachedList::Authored, request_id).await
}

/// Legacy callers receive the original array/error contract. Correlated
/// callers receive backend outcomes in-band; an IPC rejection then denotes a
/// transport failure, distinct from a provider failure already in source status.
#[derive(serde::Serialize)]
#[serde(untagged)]
pub enum RefreshReply {
    Legacy(Vec<PullRequest>),
    Correlated {
        request_id: String,
        update: Box<crate::source_poll::Update>,
    },
}

async fn refresh_reply(
    app: AppHandle,
    client: State<'_, GhClient>,
    list: CachedList,
    request_id: Option<String>,
) -> Result<RefreshReply, String> {
    let source = crate::identity::Source::default();
    let result = refresh_source_request(
        app.clone(),
        client,
        source.clone(),
        list,
        request_id.clone(),
    )
    .await;
    if let Some(request_id) = request_id {
        let update = app
            .state::<crate::source_poll::SourcePolls>()
            .snapshot(&source, list)
            .await;
        Ok(RefreshReply::Correlated {
            request_id,
            update: Box::new(update),
        })
    } else {
        result.map(|result| RefreshReply::Legacy(result.prs.expect("GitHub refresh returns PRs")))
    }
}

/// Source-scoped cache/readback for slice 6. Legacy commands stay GitHub-only.
#[tauri::command]
pub async fn get_source_snapshot(
    app: AppHandle,
    source: crate::identity::Source,
    list: CachedList,
) -> Result<crate::store::source_cache::OwnedSourceSnapshot, String> {
    off_main_thread(move || get_source_snapshot_blocking(app, source, list)).await
}

/// [`get_source_snapshot`]'s work, on the caller's thread (#1959).
fn get_source_snapshot_blocking(
    app: AppHandle,
    source: crate::identity::Source,
    list: CachedList,
) -> Result<crate::store::source_cache::OwnedSourceSnapshot, String> {
    if source.provider == crate::identity::Provider::Gitlab {
        require_gitlab_host(&app, &source.host)?;
    }
    let conn = open_db(&db_path(&app)).map_err(|e| e.to_string())?;
    if source.provider == crate::identity::Provider::Gitlab {
        return crate::gitlab::auth::with_known_viewer(&source.host, |viewer| {
            crate::store::source_cache::load_qualified_snapshot(&conn, &source, list, viewer, None)
        })
        .map_err(|e| e.to_string());
    }
    let client = app.state::<GhClient>();
    let github = (source == crate::identity::Source::default())
        .then_some(client.0.as_deref())
        .flatten();
    let mut snapshot = crate::store::source_cache::load_qualified_snapshot(
        &conn,
        &source,
        list,
        github.and_then(|c| c.known_viewer()),
        github.and_then(|c| c.credential_binding()),
    )
    .map_err(|e| e.to_string())?;
    snapshot.session = Some(
        app.state::<crate::source_poll::SourcePolls>()
            .session_id()
            .to_owned(),
    );
    Ok(snapshot)
}

/// Persist the desktop's selected network sources independently of auth.
#[tauri::command]
pub async fn set_source_selection(app: AppHandle, selection: String) -> Result<(), String> {
    off_main_thread(move || {
        set_source_selection_blocking(
            app.clone(),
            selection,
            app.state(),
            app.state(),
            app.state(),
        )
    })
    .await
}

/// [`set_source_selection`]'s work, on the caller's thread (#1959).
fn set_source_selection_blocking(
    app: AppHandle,
    selection: String,
    enabled: State<'_, crate::poll::GithubSourceEnabled>,
    waker: State<'_, crate::poll::Waker>,
    gitlab: State<'_, Arc<crate::gitlab::poll::Control>>,
) -> Result<(), String> {
    if !matches!(selection.as_str(), "github" | "gitlab" | "both") {
        return Err("Unknown source selection".into());
    }
    let conn = open_db(&db_path(&app)).map_err(|e| e.to_string())?;
    crate::store::settings::set(
        &conn,
        crate::store::settings::keys::SOURCE_SELECTION,
        &selection,
    )
    .map_err(|e| e.to_string())?;
    let github = selection != "gitlab";
    enabled
        .0
        .store(github, std::sync::atomic::Ordering::Relaxed);
    waker.0.notify_one();
    if selection == "github" {
        gitlab.select(None);
    } else {
        let host = configured_gitlab_host(&app).inspect_err(|_| {
            gitlab.select(None);
        })?;
        gitlab.select(Some(crate::identity::Source {
            provider: crate::identity::Provider::Gitlab,
            host,
        }));
    }
    Ok(())
}

#[derive(serde::Serialize)]
pub struct SourceRefresh {
    pub source: crate::identity::Source,
    pub list: CachedList,
    pub prs: Option<Vec<PullRequest>>,
    pub mrs: Option<Vec<crate::gitlab::queues::MergeRequest>>,
    pub coverage: crate::store::source_cache::Coverage,
}

#[derive(serde::Serialize)]
#[serde(untagged)]
pub enum SourceRefreshReply {
    Legacy(SourceRefresh),
    Correlated {
        request_id: String,
        update: Box<crate::source_poll::Update>,
    },
}

/// Manual refresh targets exactly one source/list.
#[tauri::command]
pub async fn refresh_source(
    app: AppHandle,
    client: State<'_, GhClient>,
    source: crate::identity::Source,
    list: CachedList,
    request_id: Option<String>,
) -> Result<SourceRefreshReply, String> {
    if source.provider == crate::identity::Provider::Gitlab {
        require_gitlab_host(&app, &source.host)?;
    }
    let result = refresh_source_request(
        app.clone(),
        client,
        source.clone(),
        list,
        request_id.clone(),
    )
    .await;
    if let Some(request_id) = request_id {
        let update = app
            .state::<crate::source_poll::SourcePolls>()
            .snapshot(&source, list)
            .await;
        Ok(SourceRefreshReply::Correlated {
            request_id,
            update: Box::new(update),
        })
    } else {
        result.map(SourceRefreshReply::Legacy)
    }
}

async fn refresh_source_request(
    app: AppHandle,
    client: State<'_, GhClient>,
    source: crate::identity::Source,
    list: CachedList,
    request_id: Option<String>,
) -> Result<SourceRefresh, String> {
    use crate::source_poll::{self, Failure};
    // No receipt yet in this process: typically the first Refresh after a
    // restart, which the pass cadence must not swallow (#1938).
    let cold = app
        .state::<source_poll::SourcePolls>()
        .get(&source, list)
        .receipt_revision
        .is_none();
    let attempt = source_poll::begin_request(&app, source.clone(), list, request_id).await;
    let gitlab_source = source.provider == crate::identity::Provider::Gitlab
        && crate::gitlab::host::validate(&source.host).is_ok();
    let refusal = if !gitlab_source && source != crate::identity::Source::default() {
        Some("headstate:not-asked: fetching is not enabled for this source".to_string())
    } else if !gitlab_source && client.0.is_none() {
        Some(AUTH_ERR.to_string())
    } else {
        None
    };
    if let Some(message) = refusal {
        source_poll::fail(
            &app,
            attempt,
            Failure {
                message: message.clone(),
                transient: false,
                not_asked: true,
                superseded: false,
            },
        )
        .await;
        return Err(message);
    }
    if gitlab_source {
        return refresh_gitlab_request(app, source, list, attempt).await;
    }
    // The loader owns its deadline so completed pages survive a timeout.
    let client = client.0.as_ref().expect("checked above");
    let fetched =
        source_poll::fetch_github_refresh(&app, client, list, crate::poll::FETCH_TIMEOUT, cold)
            .await;
    match fetched {
        Ok(result) => {
            let Some(publication) = source_poll::success_publication(&app, &attempt).await else {
                let winner = source_poll::winner(&app, &attempt, Ok(result))?;
                return Ok(SourceRefresh {
                    source,
                    list,
                    prs: Some(winner.prs),
                    mrs: None,
                    coverage: winner.coverage,
                });
            };
            let result = match source_poll::reconcile_github(&app, &publication, result).await {
                Ok(result) => result,
                Err(failure) => {
                    let message = failure.message.clone();
                    let superseded = failure.superseded;
                    source_poll::complete(&app, publication, Err(failure));
                    // A lost write race answers with the winner's receipt,
                    // which is already published (#1933).
                    if let Some(winner) = superseded
                        .then(|| source_poll::latest(&app, &source, list))
                        .flatten()
                    {
                        return Ok(SourceRefresh {
                            source,
                            list,
                            prs: Some(winner.prs),
                            mrs: None,
                            coverage: winner.coverage,
                        });
                    }
                    return Err(message);
                }
            };
            let receipt = result.clone();
            // No snapshot write here: `reconcile_github` above already saved
            // it in its own transaction, or failed this refresh (#1940).
            let crate::github::client::FetchedList {
                prs,
                total,
                coverage,
                ..
            } = result;
            if list == CachedList::Reviewing {
                crate::poll::emit_reviewing(&app, &receipt);
            } else {
                let truncated = total.map(|total| {
                    if total > crate::inventory::observed_count(&prs) {
                        total
                    } else {
                        0
                    }
                });
                let _ = app.emit("prs-truncated", truncated);
            }
            source_poll::complete(&app, publication, Ok(receipt));
            Ok(SourceRefresh {
                source,
                list,
                prs: Some(prs),
                mrs: None,
                coverage,
            })
        }
        Err(error) => {
            if let Some(publication) = source_poll::publication(&app, &attempt).await {
                let message = error.message.clone();
                source_poll::complete(&app, publication, Err(error));
                Err(message)
            } else {
                let winner = source_poll::winner(&app, &attempt, Err(error.message))?;
                Ok(SourceRefresh {
                    source,
                    list,
                    prs: Some(winner.prs),
                    mrs: None,
                    coverage: winner.coverage,
                })
            }
        }
    }
}

async fn refresh_gitlab_request(
    app: AppHandle,
    source: crate::identity::Source,
    list: CachedList,
    attempt: crate::source_poll::Attempt,
) -> Result<SourceRefresh, String> {
    use crate::source_poll::{self, Failure};
    match crate::gitlab::queues::fetch(&source, list, &db_path(&app), |receipt| async {
        if let Some(publication) = source_poll::success_publication(&app, &attempt).await {
            match source_poll::reconcile_gitlab(&app, &publication, receipt).await {
                Ok(receipt) => {
                    source_poll::complete_gitlab(&app, publication, Ok(receipt));
                    return true;
                }
                Err(error) => source_poll::complete_gitlab(&app, publication, Err(error)),
            }
        }
        false
    })
    .await
    {
        Ok(result) => {
            let Some(publication) = source_poll::success_publication(&app, &attempt).await else {
                let winner = source_poll::winner_gitlab(&app, &attempt, Ok(result))?;
                return Ok(SourceRefresh {
                    source,
                    list,
                    prs: None,
                    mrs: Some(winner.mrs),
                    coverage: winner.coverage,
                });
            };
            let result = match source_poll::reconcile_gitlab(&app, &publication, result).await {
                Ok(r) => r,
                Err(error) => {
                    let message = error.message.clone();
                    source_poll::complete_gitlab(&app, publication, Err(error));
                    return Err(message);
                }
            };
            let receipt = result.clone();
            // No snapshot write here: `reconcile_gitlab` above already saved
            // it, or failed this refresh (#1940).
            source_poll::complete_gitlab(&app, publication, Ok(receipt));
            Ok(SourceRefresh {
                source,
                list,
                prs: None,
                mrs: Some(result.mrs),
                coverage: result.coverage,
            })
        }
        Err(error) => {
            let message = error.to_string();
            let failure = Failure {
                message: message.clone(),
                transient: error.transient(),
                not_asked: matches!(error, crate::gitlab::queues::QueueError::MissingCli),
                superseded: false,
            };
            if let Some(publication) = source_poll::publication(&app, &attempt).await {
                source_poll::complete_gitlab(&app, publication, Err(failure));
                Err(message)
            } else {
                let winner = source_poll::winner_gitlab(&app, &attempt, Err(message))?;
                Ok(SourceRefresh {
                    source,
                    list,
                    prs: None,
                    mrs: Some(winner.mrs),
                    coverage: winner.coverage,
                })
            }
        }
    }
}

/// Apply an action to a pull request.
///
/// **The only command that writes to GitHub.** The read-only invariant
/// asserted elsewhere in this codebase is now "reads by default, writes
/// only on explicit user action" -- see `github::mutate`.
///
/// Confirmation is the UI's job, not this layer's: a command cannot show
/// a dialog, and putting the policy here would mean a caller that forgot
/// to confirm silently gets the destructive path anyway. What this DOES
/// guarantee is that every write is logged with repo, number and action,
/// so "did I merge that?" has an answer.
#[derive(Debug, serde::Serialize)]
pub struct PrActionOutcome {
    pub inventory_managed: bool,
}
impl PrActionOutcome {
    pub(crate) fn for_request(inventory_managed: Option<bool>) -> Option<Self> {
        inventory_managed.unwrap_or(false).then_some(Self {
            inventory_managed: true,
        })
    }
}

#[tauri::command]
#[allow(clippy::too_many_arguments)] // Existing IPC arguments plus optional old-phone reply compatibility.
pub async fn act_on_pr(
    app: AppHandle,
    client: State<'_, GhClient>,
    waker: State<'_, crate::poll::Waker>,
    id: String,
    repo: String,
    number: u64,
    action: String,
    inventory_managed: Option<bool>,
) -> Result<Option<PrActionOutcome>, String> {
    crate::queue_measurement::run(
        crate::measurement_desktop::recorder(),
        crate::measurement::OperationClass::Action,
        async {
            let client = client.0.clone().ok_or_else(|| AUTH_ERR.to_string())?;
            let act = parse_action(&action)?;

            let operation = crate::source_poll::fact_operation(&app, &repo, number).await;
            match client.mutate_pr(&id, act).await {
                Ok(effect) => {
                    if let Some(effect) = effect {
                        crate::source_poll::record_confirmed_action(
                            &app, &repo, number, effect, operation,
                        )
                        .await;
                    }
                    log::info!("{repo}#{number} {}", act.describe());
                    // Refresh promptly rather than waiting out the poll interval:
                    // the list would otherwise keep showing a PR as open for up
                    // to two minutes after merging it.
                    waker.0.notify_one();
                    Ok(PrActionOutcome::for_request(inventory_managed))
                }
                Err(e) => {
                    log::warn!("{repo}#{number} could not be {}: {e}", act.describe());
                    Err(e.to_string())
                }
            }
        },
    )
    .await
}

/// Merge, or add to the merge queue, a native GitHub stack up to and
/// including `number` (#1468).
///
/// GitHub merges a stacked pull request only through its asynchronous
/// merge API, and that lands every open pull request beneath `number` as
/// well. The frontend confirms with that list before calling this; this
/// command carries out what was agreed and reports how it ended.
///
/// `action` is `merge_queue` or `direct_merge`. `expected_head` is the head
/// the user was looking at, so GitHub refuses rather than landing commits
/// they never saw.
///
/// The REST pool is checked BEFORE submitting: declining to ask is reported
/// as that, not as GitHub refusing.
#[tauri::command]
pub async fn merge_stack(
    client: State<'_, GhClient>,
    waker: State<'_, crate::poll::Waker>,
    repo: String,
    number: u64,
    action: String,
    expected_head: String,
) -> Result<crate::github::stack_merge::StackMergeOutcome, String> {
    use crate::github::stack_merge::{StackMergeAction, StackMergeOutcome};
    let client = client.0.clone().ok_or_else(|| AUTH_ERR.to_string())?;
    let action = StackMergeAction::parse(&action)?;
    let budget = client.request_budget();
    if !client.rest_reserve_allows() {
        return Err(
            "Not submitted: GitHub's REST rate limit is nearly spent. Try again after it resets."
                .into(),
        );
    }
    let out = client
        .merge_stack(&repo, number, action, &expected_head, &budget)
        .await;
    match &out {
        Ok(StackMergeOutcome::Failed { message }) => {
            log::warn!("{repo}#{number} stack merge failed: {message}")
        }
        Ok(outcome) => {
            log::info!("{repo}#{number} stack merge: {outcome:?}");
            // Merged, queued or still running: the list should catch up now
            // rather than a poll interval later.
            waker.0.notify_one();
        }
        Err(e) => log::warn!("{repo}#{number} stack merge could not run: {e}"),
    }
    out
}

/// Re-run the failed jobs of a pull request's CI.
///
/// Takes the workflow RUN id, which the detail query now fetches per
/// check. One call re-runs every failed job in that run.
#[tauri::command]
pub async fn rerun_checks(
    client: State<'_, GhClient>,
    waker: State<'_, crate::poll::Waker>,
    repo: String,
    number: u64,
    run_id: u64,
) -> Result<(), String> {
    let client = client.0.clone().ok_or_else(|| AUTH_ERR.to_string())?;
    match client.rerun_failed_jobs(&repo, run_id).await {
        Ok(()) => {
            log::info!("{repo}#{number} failed checks re-run requested");
            // CI state changes as a result, so the list should catch up
            // rather than keep showing the old red until the next tick.
            waker.0.notify_one();
            Ok(())
        }
        Err(e) => {
            log::warn!("{repo}#{number} could not re-run checks: {e}");
            Err(e.to_string())
        }
    }
}

/// The platform this build is running on.
///
/// Compile-time constants, so this cannot disagree with the binary. Used
/// by the error report, where both diagnoses so far needed to know the
/// platform and neither could get it from the error text.
#[tauri::command]
pub fn build_target() -> (String, String) {
    (
        std::env::consts::OS.to_string(),
        std::env::consts::ARCH.to_string(),
    )
}

/// Who the token belongs to.
///
/// Cached forever by the caller: a login does not change during a
/// session. Used to tell the user's own pull requests from everyone
/// else's, which decides whether approving is even offered -- GitHub
/// refuses self-approval.
#[tauri::command]
pub async fn get_viewer(client: State<'_, GhClient>) -> Result<String, String> {
    let client = client.0.clone().ok_or_else(|| AUTH_ERR.to_string())?;
    client.fetch_viewer().await.map_err(|e| e.to_string())
}

/// Submit exactly once against the head the user viewed. Legacy review_pr remains unchanged.
#[tauri::command]
pub async fn review_pr_at_head(
    app: AppHandle,
    client: State<'_, GhClient>,
    request: crate::github::mutate::BoundReviewRequest,
) -> Result<crate::github::mutate::BoundReviewOutcome, String> {
    use crate::github::mutate::BoundReviewOutcome;
    let Some(client) = client.0.clone() else {
        return Ok(BoundReviewOutcome::NotDispatched {
            message: AUTH_ERR.into(),
        });
    };
    let outcome = client.add_review_at_head(&request).await;
    if let BoundReviewOutcome::Acknowledged { receipt } = &outcome {
        let review = match receipt.state.as_str() {
            "APPROVED" => Some(crate::github::model::ReviewState::Approved),
            "CHANGES_REQUESTED" => Some(crate::github::model::ReviewState::ChangesRequested),
            _ => None,
        };
        if let Some(review) = review {
            crate::source_poll::record_confirmed_review(
                &app,
                &receipt.repo,
                receipt.number,
                &receipt.actor,
                crate::inventory::ConfirmedReview {
                    head_oid: receipt.commit_oid.clone(),
                    review,
                    confirmed_at: crate::clock::now(),
                    receipt: Some(receipt.clone()),
                    unresolved: false,
                    confirmed_by_read: false,
                },
            )
            .await;
            let app = app.clone();
            let receipt = receipt.clone();
            tauri::async_runtime::spawn(async move {
                tokio::time::sleep(std::time::Duration::from_secs(15 * 60)).await;
                crate::source_poll::qualify_confirmed_review(&app, &receipt).await;
            });
        }
        app.state::<crate::poll::Waker>().0.notify_one();
    }
    Ok(outcome)
}

/// Submit a review on a pull request.
///
/// The first write path for a PR the user does not own. Body text is
/// validated HERE as well as in the UI: a command is a public surface,
/// and GitHub refusing an empty REQUEST_CHANGES after a round-trip is a
/// worse error than refusing it before one.
#[tauri::command]
pub async fn review_pr(
    app: AppHandle,
    client: State<'_, GhClient>,
    id: String,
    repo: String,
    number: u64,
    verdict: String,
    body: String,
) -> Result<(), String> {
    let client = client.0.clone().ok_or_else(|| AUTH_ERR.to_string())?;
    let v = parse_verdict(&verdict)?;
    if v.requires_body() && body.trim().is_empty() {
        return Err(format!(
            "GitHub requires a comment to {}.",
            match v {
                ReviewVerdict::RequestChanges => "request changes",
                _ => "leave a review comment",
            }
        ));
    }

    match client.add_review(&id, v, &body).await {
        Ok(effect) => {
            if let Some((viewer, effect)) = effect {
                crate::source_poll::record_confirmed_review(&app, &repo, number, &viewer, effect)
                    .await;
            }
            // Never log the body: review text is the user's words about
            // someone else's work, and logs are not the place for it.
            log::info!("{repo}#{number} {}", v.describe());
            app.state::<crate::poll::Waker>().0.notify_one();
            Ok(())
        }
        Err(e) => {
            log::warn!("{repo}#{number} could not be reviewed: {e}");
            Err(e.to_string())
        }
    }
}

/// Comment on a pull request.
#[tauri::command]
pub async fn comment_on_pr(
    client: State<'_, GhClient>,
    id: String,
    repo: String,
    number: u64,
    body: String,
) -> Result<(), String> {
    let client = client.0.clone().ok_or_else(|| AUTH_ERR.to_string())?;
    if body.trim().is_empty() {
        return Err("A comment cannot be empty.".to_string());
    }
    match client.add_comment(&id, &body).await {
        Ok(()) => {
            log::info!("{repo}#{number} commented");
            Ok(())
        }
        Err(e) => {
            log::warn!("{repo}#{number} could not be commented on: {e}");
            Err(e.to_string())
        }
    }
}

/// Resolve a review conversation.
///
/// `thread_id` is the THREAD's node id, not the pull request's -- a
/// different node from every other mutation command here.
#[tauri::command]
pub async fn resolve_thread(
    client: State<'_, GhClient>,
    thread_id: String,
    repo: String,
    number: u64,
) -> Result<(), String> {
    let client = client.0.clone().ok_or_else(|| AUTH_ERR.to_string())?;
    match client.resolve_thread(&thread_id).await {
        Ok(()) => {
            log::info!("{repo}#{number} resolved a conversation");
            Ok(())
        }
        Err(e) => {
            log::warn!("{repo}#{number} could not resolve a conversation: {e}");
            Err(e.to_string())
        }
    }
}

/// Reopen a resolved review conversation.
///
/// The undo for `resolve_thread`. Resolving is a single click and GitHub
/// offers no confirmation, so without this a mis-click could only be
/// corrected by leaving the app.
#[tauri::command]
pub async fn unresolve_thread(
    client: State<'_, GhClient>,
    thread_id: String,
    repo: String,
    number: u64,
) -> Result<(), String> {
    let client = client.0.clone().ok_or_else(|| AUTH_ERR.to_string())?;
    match client.unresolve_thread(&thread_id).await {
        Ok(()) => {
            log::info!("{repo}#{number} reopened a conversation");
            Ok(())
        }
        Err(e) => {
            log::warn!("{repo}#{number} could not reopen a conversation: {e}");
            Err(e.to_string())
        }
    }
}

/// Reply inside a review conversation.
///
/// Not `comment_on_pr`: that starts a new top-level comment, which would
/// strand the answer away from the code it is about.
#[tauri::command]
pub async fn reply_to_thread(
    client: State<'_, GhClient>,
    thread_id: String,
    repo: String,
    number: u64,
    body: String,
) -> Result<(), String> {
    let client = client.0.clone().ok_or_else(|| AUTH_ERR.to_string())?;
    // Matches `comment_on_pr`: GitHub accepts an empty reply and posts a
    // blank comment, which is never what the click meant.
    if body.trim().is_empty() {
        return Err("A reply cannot be empty.".to_string());
    }
    match client.reply_to_thread(&thread_id, &body).await {
        Ok(()) => {
            log::info!("{repo}#{number} replied to a conversation");
            Ok(())
        }
        Err(e) => {
            log::warn!("{repo}#{number} could not reply to a conversation: {e}");
            Err(e.to_string())
        }
    }
}

/// Map the frontend's verdict name onto the typed verdict.
fn parse_verdict(v: &str) -> Result<ReviewVerdict, String> {
    match v {
        "approve" => Ok(ReviewVerdict::Approve),
        "request_changes" => Ok(ReviewVerdict::RequestChanges),
        "comment" => Ok(ReviewVerdict::Comment),
        other => Err(format!("unknown review verdict: {other}")),
    }
}

/// Everything the detail view shows for one pull request.
///
/// Fetched on open rather than in the poll loop: it is per-PR and only
/// needed while the view is on screen.
/// Map the frontend's action name onto the typed action.
///
/// Shared by the single and batch commands so the two cannot drift into
/// accepting different sets of names -- the batch would otherwise reject
/// an action the kebab menu happily offers.
fn parse_action(action: &str) -> Result<PrAction, String> {
    match action {
        "merge" => Ok(PrAction::Merge),
        "close" => Ok(PrAction::Close),
        "reopen" => Ok(PrAction::Reopen),
        "draft" => Ok(PrAction::ConvertToDraft),
        "ready" => Ok(PrAction::MarkReady),
        "enqueue" => Ok(PrAction::Enqueue),
        "dequeue" => Ok(PrAction::Dequeue),
        other => Err(format!("unknown action: {other}")),
    }
}

/// One pull request's outcome in a batch.
///
/// `error` is `None` on success. A batch reports every outcome rather
/// than a single verdict: partial failure is the normal case here, not
/// the exception -- some mutations are rejected while others apply, and
/// a lone "done" would hide the rejections.
#[derive(Debug, serde::Serialize)]
pub struct BatchOutcome {
    pub inventory_managed: bool,
    pub repo: String,
    pub number: u64,
    pub error: Option<String>,
}

/// How many mutations may be in flight at once.
///
/// GitHub applies secondary rate limits to concurrent mutations, and a
/// batch is exactly the shape that trips them -- the premise of this
/// feature is that AI-assisted work produces *many* pull requests, so
/// forty at once is a realistic batch, not a pathological one. Four is
/// well inside the limit while still finishing a large batch promptly.
const BATCH_CONCURRENCY: usize = 4;

#[tauri::command]
/// Apply one action to several pull requests.
///
/// Deliberately not a loop over `act_on_pr` from the frontend: that
/// would fire every mutation at once and wake the poll loop once per
/// success. This bounds concurrency and wakes once at the end.
pub async fn act_on_prs(
    app: AppHandle,
    client: State<'_, GhClient>,
    waker: State<'_, crate::poll::Waker>,
    prs: Vec<(String, String, u64)>,
    action: String,
) -> Result<Vec<BatchOutcome>, String> {
    let client = client.0.clone().ok_or_else(|| AUTH_ERR.to_string())?;
    let act = parse_action(&action)?;

    let mut outcomes = Vec::with_capacity(prs.len());
    for chunk in prs.chunks(BATCH_CONCURRENCY) {
        let mut set = tokio::task::JoinSet::new();
        for (id, repo, number) in chunk {
            let (client, id, repo, number) = (client.clone(), id.clone(), repo.clone(), *number);
            let app = app.clone();
            set.spawn(async move {
                let operation = crate::source_poll::fact_operation(&app, &repo, number).await;
                let error = match client.mutate_pr(&id, act).await {
                    Ok(effect) => {
                        if let Some(effect) = effect {
                            crate::source_poll::record_confirmed_action(
                                &app, &repo, number, effect, operation,
                            )
                            .await;
                        }
                        log::info!("{repo}#{number} {}", act.describe());
                        None
                    }
                    Err(e) => {
                        log::warn!("{repo}#{number} could not be {}: {e}", act.describe());
                        Some(e.to_string())
                    }
                };
                BatchOutcome {
                    inventory_managed: true,
                    repo,
                    number,
                    error,
                }
            });
        }
        while let Some(res) = set.join_next().await {
            match res {
                Ok(o) => outcomes.push(o),
                // A panicked task must not vanish silently, or the batch
                // would report fewer outcomes than it was given and the
                // UI would show a PR as neither succeeded nor failed.
                Err(e) => return Err(format!("a batch task failed: {e}")),
            }
        }
    }

    // Once, at the end -- not per success, which would wake the poll loop
    // forty times for a forty-PR batch.
    waker.0.notify_one();
    Ok(outcomes)
}

#[tauri::command]
/// Merge the base branch into a pull request's head.
///
/// Separate from `act_on_pr` because it needs the head OID: GitHub
/// refuses if the branch moved since the caller last saw it, which turns
/// a stale click into a clear error instead of an update to a commit the
/// user never looked at.
pub async fn update_pr_branch(
    client: State<'_, GhClient>,
    waker: State<'_, crate::poll::Waker>,
    id: String,
    repo: String,
    number: u64,
    expected_head: String,
) -> Result<(), String> {
    let client = client.0.clone().ok_or_else(|| AUTH_ERR.to_string())?;
    match client.update_pr_branch(&id, &expected_head).await {
        Ok(()) => {
            log::info!("{repo}#{number} branch updated from base");
            waker.0.notify_one();
            Ok(())
        }
        Err(e) => {
            log::warn!("{repo}#{number} branch could not be updated: {e}");
            Err(e.to_string())
        }
    }
}

/// Set a pull request's title, for linking a Jira ticket by its key
/// (#2046). `expected_title` is the title the row showed: GitHub's is read
/// first and nothing is written if it has changed since, and it is read
/// again after, so the answer is what GitHub reports rather than what was
/// sent. The title only -- renaming a pushed branch closes the pull request.
#[tauri::command]
pub async fn set_pr_title(
    client: State<'_, GhClient>,
    waker: State<'_, crate::poll::Waker>,
    id: String,
    repo: String,
    number: u64,
    expected_title: String,
    title: String,
) -> Result<crate::github::mutate::TitleOutcome, String> {
    let client = client.0.clone().ok_or_else(|| AUTH_ERR.to_string())?;
    match client.set_title(&id, &expected_title, &title).await {
        Ok(outcome) => {
            log::info!("{repo}#{number} title change: {outcome:?}");
            waker.0.notify_one();
            Ok(outcome)
        }
        Err(e) => {
            log::warn!("{repo}#{number} title could not be changed: {e}");
            Err(e.to_string())
        }
    }
}

#[tauri::command]
/// Merge this pull request when its checks pass.
///
/// Takes the head OID the row was rendered from. Auto-merge is a
/// DEFERRED write -- it fires unattended, later -- so without the guard
/// a push after enabling would merge a commit the user never saw.
/// Verified live: a stale OID is refused with "expected head oid does
/// not match the current head oid".
pub async fn set_auto_merge(
    client: State<'_, GhClient>,
    waker: State<'_, crate::poll::Waker>,
    id: String,
    repo: String,
    number: u64,
    expected_head: String,
    enable: bool,
) -> Result<(), String> {
    let client = client.0.clone().ok_or_else(|| AUTH_ERR.to_string())?;
    let result = if enable {
        client.enable_auto_merge(&id, &expected_head).await
    } else {
        client.disable_auto_merge(&id).await
    };
    match result {
        Ok(()) => {
            log::info!(
                "{repo}#{number} auto-merge {}",
                if enable { "enabled" } else { "disabled" }
            );
            waker.0.notify_one();
            Ok(())
        }
        Err(e) => {
            log::warn!("{repo}#{number} auto-merge change refused: {e}");
            Err(e.to_string())
        }
    }
}

#[tauri::command]
/// Delete a merged pull request's head branch.
///
/// The `merged` flag is checked HERE, not trusted from the caller:
/// deleting the head ref of an OPEN pull request closes it off, and this
/// is the last place that can refuse. Measured demand: 31 of the last 60
/// merged PRs on a real account still held a live remote branch.
pub async fn delete_head_branch(
    client: State<'_, GhClient>,
    waker: State<'_, crate::poll::Waker>,
    ref_id: String,
    repo: String,
    number: u64,
    branch: String,
    merged: bool,
) -> Result<(), String> {
    if !merged {
        return Err("refusing to delete the branch of a pull request that has not merged".into());
    }
    let client = client.0.clone().ok_or_else(|| AUTH_ERR.to_string())?;
    match client.delete_ref(&ref_id).await {
        Ok(()) => {
            log::info!("{repo}#{number} head branch {branch} deleted");
            waker.0.notify_one();
            Ok(())
        }
        Err(e) => {
            log::warn!("{repo}#{number} branch {branch} could not be deleted: {e}");
            Err(e.to_string())
        }
    }
}

/// One pull request's detail, for the view opened by clicking a row.
///
/// Bounded by `poll::FETCH_TIMEOUT`, the same ceiling the poll loop and
/// `refresh_now` use. Added for #790, where clicking a PR showed
/// "Loading pull request…" for over 30 seconds with nothing to act on.
///
/// This is the path that most needed a ceiling and was the only fetch
/// without one. Every other GitHub fetch is either bounded here or runs
/// in the background where a long one costs nobody's attention; this one
/// is a user gesture with a blocked view behind it, and its worst case
/// was the product of four uncapped multipliers -- up to 4 serial check
/// pages, times octocrab's `max_retries: 3` at a 60-second minimum wait
/// on a 429 (`auth.rs`), times TanStack's retries on top. Minutes,
/// legitimately, with no error and no end.
///
/// The reasoning at `refresh_now` applies unchanged and is the reason a
/// transport timeout is not enough on its own: read and write timeouts
/// bound one socket operation, restart on every retry, and never fire at
/// all against a server that trickles bytes. Only a wall-clock ceiling
/// around the whole command bounds what the user is actually waiting on.
///
/// 30s is generous for this fetch and deliberately so: the budget exists
/// to convert an unbounded hang into an actionable error, not to tighten
/// a latency target. A real fetch that needs 25 seconds should still
/// succeed.
///
/// NOT also applied on the mobile companion's forwarding path
/// (`src-mobile`): this bound is inside the command, so a phone's
/// `remote_call` inherits it for the GitHub work itself. The hop from
/// phone to desktop has no timeout of its own and an unreachable desktop
/// is a separate failure with a separate fix -- see the PR for #790.
#[tauri::command]
pub async fn get_pr_detail(
    app: AppHandle,
    client: State<'_, GhClient>,
    repo: String,
    number: u64,
) -> Result<PrDetail, String> {
    crate::queue_measurement::run(
        crate::measurement_desktop::recorder(),
        crate::measurement::OperationClass::Detail,
        async {
            // DIAGNOSTIC LOGGING (Settings > diagnostic log). Brackets the whole
            // command for the reason `get_reviewing` gives: without it the log
            // holds the individual POSTs and no total, so a 30-second click
            // could not be attributed to the command at all -- and the gap
            // between the summed POSTs and this elapsed time is exactly where
            // octocrab's rate-limit wait hides, which nothing else records.
            // The repository and number are NOT logged: the diagnostic log is
            // something a user pastes into an issue, and a private repository's
            // name is not ours to put in it.
            crate::diag!("[diag] cmd get_pr_detail start");
            let started = std::time::Instant::now();
            let client = client.0.clone().ok_or_else(|| AUTH_ERR.to_string())?;
            // The scoped client owns one deadline and can return completed check pages
            // when a continuation expires; an outer timeout would discard that progress.
            let client = client.with_read_context(crate::github::admission::ReadContext::new(
                crate::github::admission::ReadClass::Foreground,
                crate::poll::FETCH_TIMEOUT,
            ));
            let review_generation = crate::source_poll::review_read_generation(&app);
            let operation = crate::source_poll::fact_operation(&app, &repo, number).await;
            let mut out = client
                .fetch_pr_detail(&repo, number)
                .await
                .map_err(|e| e.to_string());
            if let Ok(detail) = &mut out {
                if let Some(observation) = &mut detail.inventory_facts {
                    for fact in &mut observation.facts {
                        fact.operation = Some(operation.clone());
                    }
                }
            }
            if let (Ok(detail), Some(viewer)) = (&out, client.known_viewer()) {
                crate::source_poll::record_review_readback(&app, detail, viewer, review_generation)
                    .await;
            }
            crate::diag!(
                "[diag] cmd get_pr_detail end {}ms {}",
                started.elapsed().as_millis(),
                match &out {
                    Ok(d) => format!("ok checks={}/{}", d.checks.len(), d.checks_total),
                    Err(e) => format!("err: {e}"),
                }
            );
            out
        },
    )
    .await
}

/// Whether the viewer's approval can count, and whether conversations must
/// be resolved before merge, for one pull request (#1451, #1454).
///
/// Separate from `get_pr_detail` rather than folded into it, for three
/// reasons: it is REST, from a different rate-limit pool, and must not sit
/// inside that command's 30-second chain; the rules half is cached per
/// (repository, base) and most opens answer from memory; and every failure
/// here is ADVISORY -- it renders nothing new -- where a detail failure is
/// an error the view has to show.
///
/// Never an `Err` for a GitHub failure: those fold into
/// `BaseRules::Unreadable` / `LastPusher::Unknown`, and a budget refusal
/// into `Declined`, so the view can tell "we did not ask" from "GitHub did
/// not answer" (#1050). `Err` is only "no client".
///
/// `head_repo` is `None` when the detail has not arrived or the fork is
/// gone; the pusher is then declined rather than guessed from the base.
#[tauri::command]
pub async fn get_review_gates(
    client: State<'_, GhClient>,
    repo: String,
    base: String,
    head_repo: Option<String>,
    head_ref: String,
    head_oid: String,
) -> Result<crate::github::gates::ReviewGates, String> {
    // Repository and branch names are not logged, for the reason
    // `get_pr_detail` gives.
    crate::diag!("[diag] cmd get_review_gates start");
    let started = std::time::Instant::now();
    let client = client.0.clone().ok_or_else(|| AUTH_ERR.to_string())?;
    let budget = client.request_budget();
    let out = crate::github::gates::review_gates(
        &client,
        &budget,
        &repo,
        &base,
        head_repo.as_deref(),
        &head_ref,
        &head_oid,
        crate::poll::FETCH_TIMEOUT,
    )
    .await;
    crate::diag!(
        "[diag] cmd get_review_gates end {}ms rest_requests={}",
        started.elapsed().as_millis(),
        budget.rest_requests()
    );
    Ok(out)
}

/// Each strip lookup's own ceiling (#1576). Shorter than `FETCH_TIMEOUT`:
/// these are advisory, run a chunk at a time, and a hung one should cost
/// its row, not half a minute of the whole strip.
const STRIP_PER_REQUEST: std::time::Duration = std::time::Duration::from_secs(10);

/// Who pushed each Ready for review row's head, and what each base's
/// rules say (#1576).
///
/// The strip's batched counterpart of `get_review_gates`, built from the
/// same parts (`github::gates`): rules cached per (repository, base),
/// pushers cached per (head repository, head commit), and at most
/// a shared actual-attempt allowance across calls, inside the REST
/// budget. A row past the cap or the budget comes back `Declined` -- not
/// checked -- so the strip never mistakes "we did not ask" for "we could
/// not tell" (#1050).
///
/// Multirow calls share a continuation context keyed by logical membership.
/// At most 512 recent contexts are admitted per account; an additional distinct
/// batch returns an actionable error before provider work. Retrying the same
/// batch retains its cursor; five idle minutes may retire it. Singleton callers
/// need no context. Response shape and successful observation caches are unchanged.
/// `Err` is authentication or context admission, never a GitHub read failure.
#[tauri::command]
pub async fn get_ready_pushers(
    client: State<'_, GhClient>,
    rows: Vec<crate::github::gates::PusherAsk>,
) -> Result<Vec<crate::github::gates::RowPusher>, String> {
    get_ready_pushers_with_context(
        client,
        rows,
        crate::remote::context::DispatchContext::desktop(),
    )
    .await
}
pub(crate) async fn get_ready_pushers_with_context(
    client: State<'_, GhClient>,
    rows: Vec<crate::github::gates::PusherAsk>,
    context: crate::remote::context::DispatchContext,
) -> Result<Vec<crate::github::gates::RowPusher>, String> {
    // Names are not logged, for the reason `get_pr_detail` gives.
    crate::diag!("[diag] cmd get_ready_pushers start rows={}", rows.len());
    let started = std::time::Instant::now();
    let client = client
        .0
        .clone()
        .ok_or_else(|| AUTH_ERR.to_string())?
        .with_advisory_context(context);
    let budget = client.request_budget();
    let out =
        crate::github::gates::strip_pushers(&client, &budget, &rows, STRIP_PER_REQUEST).await?;
    crate::diag!(
        "[diag] cmd get_ready_pushers end {}ms rest_requests={}",
        started.elapsed().as_millis(),
        budget.rest_requests()
    );
    Ok(out)
}

#[tauri::command]
/// A previously stored scan, for the cold start (#1152).
///
/// `Class::Read`: it returns what a scan already found, which is the
/// same class as the scan itself.
///
/// Returns `None` when nothing is stored -- a first run, or a root the
/// user just added. That is NOT an empty scan, and the caller must keep
/// painting its scanning state for it: #742 records what happens when
/// "nothing found" and "nothing known yet" share a representation.
///
/// The payload is the scan's own JSON, opaque here. Deserialising it
/// would mean this command knowing all three result types and gaining a
/// migration every time one of them changes a field.
///
/// # This is never the source of a removal decision
///
/// `branches/cache.rs` states the rule and it holds: a stale "safe to
/// delete" computed against a repository that has since moved on is the
/// one thing a cache must not authorise. Every destructive path
/// re-verifies against the live filesystem at click time --
/// `remove_artifacts` already does. What this feeds is the first paint.
pub async fn read_cached_scan(
    app: AppHandle,
    kind: crate::store::scans::ScanKind,
) -> Result<Option<crate::store::scans::CachedScan>, String> {
    let scope = discovery_scope(&app).await?;
    // The walks that honour exclusions key on them; venvs deliberately do
    // not honour them (see `scan_venvs`), so they key on the roots.
    let dirs = match kind {
        crate::store::scans::ScanKind::Worktrees | crate::store::scans::ScanKind::Artifacts => {
            discovery_cache_scope(&scope)
        }
        _ => scope.roots,
    };
    let db = db_path(&app);
    tauri::async_runtime::spawn_blocking(move || {
        let conn = open_db(&db).map_err(|e| e.to_string())?;
        crate::store::scans::load(&conn, kind, &scan_key(&dirs)).map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| format!("could not read the scan cache: {e}"))?
}

/// The cache key for a scan over a set of roots (#1152).
///
/// The scans take a LIST of directories and return one flat result, so
/// the key is the whole set rather than one path. Sorted and joined, so
/// reordering the configured directories does not orphan the previous
/// entry and re-blank the page.
///
/// It also means changing the set invalidates by construction: a user
/// who adds a directory gets a cache miss and a scanning state, which is
/// correct -- the old result did not cover the new root.
fn scan_key(dirs: &[String]) -> String {
    let mut v: Vec<&str> = dirs.iter().map(String::as_str).collect();
    v.sort_unstable();
    v.join("\u{1f}")
}

/// Store a successful scan, best-effort.
///
/// Failures are logged and swallowed: a cache that could not be written
/// costs the NEXT cold start a blank page, and turning that into a
/// failed scan would cost the user the result they are looking at right
/// now. A refused database is "do not write", not "no data" (#1143).
///
/// The open and the write run on the blocking pool: every caller is an
/// async command, and doing them inline held a runtime worker for up to
/// the five-second `busy_timeout` (#1959, the #1090 shape).
async fn remember_scan<T: serde::Serialize>(
    app: &AppHandle,
    kind: crate::store::scans::ScanKind,
    dirs: &[String],
    value: &T,
) {
    let Ok(payload) = serde_json::to_string(value) else {
        log::warn!("scan cache: could not serialise a {kind:?} result");
        return;
    };
    let db = db_path(app);
    let key = scan_key(dirs);
    // Logged on change (#1966): this runs after every scan, so a broken
    // database repeated the same line for as long as it stayed broken.
    off_main_thread(move || match open_db(&db) {
        Ok(conn) => {
            if let Err(e) = crate::store::scans::save(&conn, kind, &key, &payload) {
                crate::log_dedup::log_while!(
                    warn,
                    "scan_cache.store",
                    "scan cache: could not store a {kind:?} result: {e}"
                );
            } else {
                crate::log_dedup::log_cleared!("scan_cache.store", "scan cache: storing again");
            }
            crate::log_dedup::log_cleared!("scan_cache.open", "scan cache: database open again");
        }
        Err(e) => crate::log_dedup::log_while!(
            warn,
            "scan_cache.open",
            "scan cache: no database to store a {kind:?} result: {e}"
        ),
    })
    .await
}

/// Repos and their worktrees, unclassified, WITH what could not be read.
///
/// Fast enough to block a view on: ~800ms for 37 repos and 295 worktrees
/// on this machine. Safety classification is four git calls per worktree
/// and takes ~16s across that set, so it is a separate command the UI
/// calls per repo as results arrive.
///
/// Returns `RepoScan` rather than `Vec<Repo>` since #951. A repository
/// whose `git worktree list` failed was previously dropped from this
/// payload entirely, so the page read it as "not a repository" -- and
/// `RepoPickerSidebar` then rendered "No repositories found in the
/// scanned folders", a DIAGNOSIS pointing at settings that were fine.
/// The shortfall has to travel in the same payload as the repositories:
/// a second command asking a second time would mean a second full walk,
/// which is what `hooks.ts` and #846's `retry: false` reasoning forbid.
///
/// Deliberately NOT an `Err`. The repositories that did read are real and
/// worth showing -- the trade `ArtifactsPage` states -- so a single
/// unreadable directory labels the list partial rather than blanking it.
#[tauri::command]
pub async fn list_worktrees(app: AppHandle) -> Result<crate::worktrees::RepoScan, String> {
    let scope = discovery_scope(&app).await?;
    let cache_scope = discovery_cache_scope(&scope);
    // Blocking filesystem and subprocess work: keep it off the async
    // runtime's worker threads.
    let out = tauri::async_runtime::spawn_blocking(move || scope.scan())
        .await
        .map_err(|e| e.to_string())?;
    // Stored so the next cold start paints rows instead of a blank page
    // (#1152). Paths and sizes only -- `Safety` rides along in the
    // payload but `read_cached_scan` is never the source of a removal
    // decision, and every destructive path re-verifies live.
    remember_scan(
        &app,
        crate::store::scans::ScanKind::Worktrees,
        &cache_scope,
        &out,
    )
    .await;
    // And in memory, so the file browser can validate a click against
    // this scan instead of walking again (#1952).
    remember_scanned_repos(&cache_scope, &out);
    // And in the Jira index, when Jira is on (#2035).
    crate::jira::commands::note_worktrees(&app, &out).await;
    Ok(out)
}

/// Classify one repo's worktrees. See `list_worktrees`.
///
/// Each worktree is ALSO emitted on `worktree-safety` as its verdict is
/// reached, so a row can fill the moment its own answer exists rather
/// than holding a skeleton until the slowest branch in the repository
/// finishes. That is #830: a 111-worktree repository showed sizes and
/// counted to 111, and the safety column -- the reason the page exists --
/// stayed skeletal indefinitely, because this command returned only when
/// every worktree was done. The return value is kept so a caller that
/// only wants the final set can ignore the events entirely.
///
/// This is the `size_worktrees` treatment arriving at the pass that
/// needed it more. The size pass was split out first because it was
/// assumed to be the only slow one -- `hooks.ts` records the "three
/// orders of magnitude" reasoning -- and classification was left whole
/// on the strength of a ~16s figure. A bound per git call was mistaken
/// for a bound per worktree; `CLASSIFY_TIMEOUT` explains why it is not.
///
/// A `Safety::Unknown` verdict carrying "classification did not finish"
/// is emitted like any other answer, and DELIBERATELY rather than
/// omitted: a skeleton is a promise that a value is coming, and #830 is
/// what that promise looks like when it is never kept. "Could not
/// classify" is an answer. It must never be flattened toward `Safe` --
/// `is_safe()` is a two-variant allowlist precisely so that a verdict we
/// could not reach can never authorise a deletion.
#[tauri::command]
pub async fn classify_worktrees(
    app: AppHandle,
    repo_path: String,
) -> Result<Vec<crate::worktrees::Worktree>, String> {
    // ONE pass per repository at a time (#1582). A second request while a
    // pass runs JOINS it -- it waits for the same result, and the rows it
    // is showing fill from the same `worktree-safety` events -- rather
    // than starting a second pass beside the first. Before this, a focus
    // refetch, or an invalidation after a removal, started a whole second
    // pass on a 141-worktree repository while the first was still
    // running: twice the workers, twice the git, on the same disk.
    //
    // But only a pass started SINCE the last mutation (#1943). A Pull,
    // Fetch or Update All moves refs, and the hook that ran it then
    // invalidates this query; joining a pass that began before the pull
    // handed the refetch the pre-pull verdicts ("N behind"), which the
    // page then cached for five minutes -- #346 again. The epoch is part
    // of the key, so a request after a mutation starts its own pass while
    // the older one finishes for whoever was already waiting on it.
    join_classify_pass(&repo_path.clone(), move |epoch| {
        classify_pass(app, repo_path, epoch)
    })
    .await?
}

/// Bumped by every command that can move a checkout's refs (pull, fetch,
/// Update All). A classification pass belongs to the epoch it started in
/// (#1943). Process-wide rather than per repository: `pull_checkout` and
/// `fetch_refs` are given a checkout path, not the repository key the
/// passes are filed under, and an extra pass for the one repository the
/// user is looking at is the whole cost of being coarse.
static CLASSIFY_EPOCH: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn classify_epoch() -> u64 {
    CLASSIFY_EPOCH.load(std::sync::atomic::Ordering::SeqCst)
}

/// A checkout's refs may have moved: no pass already running may answer
/// a request made from now on (#1943).
fn invalidate_classify_passes() {
    CLASSIFY_EPOCH.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
}

/// Join the current epoch's pass for `repo_path`, or start one with
/// `start`, which is told the epoch it belongs to (#1943).
async fn join_classify_pass<F, Fut>(
    repo_path: &str,
    start: F,
) -> Result<Result<Vec<crate::worktrees::Worktree>, String>, String>
where
    F: FnOnce(u64) -> Fut,
    Fut: std::future::Future<Output = Result<Vec<crate::worktrees::Worktree>, String>>
        + Send
        + 'static,
{
    let epoch = classify_epoch();
    let key = format!("{epoch}\0{repo_path}");
    classify_passes()
        .join_or_start(&key, move || start(epoch))
        .await
}

/// The passes running now, one per repository path.
fn classify_passes() -> &'static SingleFlight<Result<Vec<crate::worktrees::Worktree>, String>> {
    static PASSES: std::sync::OnceLock<
        SingleFlight<Result<Vec<crate::worktrees::Worktree>, String>>,
    > = std::sync::OnceLock::new();
    PASSES.get_or_init(SingleFlight::new)
}

/// One classification pass: the offline verdicts, streamed, then GitHub's
/// record of merges. See `classify_worktrees`.
async fn classify_pass(
    app: AppHandle,
    repo_path: String,
    epoch: u64,
) -> Result<Vec<crate::worktrees::Worktree>, String> {
    // Under CLASSIFICATION's permits, not the scan permits the size walks
    // hold (#1582) -- see `classify_permits`. Held by the walk itself
    // rather than by this future, as `scan_blocking` explains. Two
    // failure modes, both real: the join can fail if the blocking task
    // panicked, and classification itself can fail if git refuses.
    // Flattened rather than swallowed, so an unreadable repo surfaces as
    // an error instead of as zero worktrees.
    let emitter = app.clone();
    let path = repo_path.clone();
    let rows = classify_blocking(move || {
        let mut out = Vec::new();
        crate::worktrees::classify_repo_streaming(&path, &mut |w| {
            // Emitted per worktree rather than batched, for the reason
            // `size_worktrees` gives: batching would reintroduce exactly
            // the wait this exists to remove.
            //
            // Not once a mutation has superseded this pass (#1943): the
            // newer pass is streaming the post-pull verdicts, and a late
            // pre-pull one would overwrite them on screen.
            if classify_epoch() == epoch {
                let _ = emitter.emit("worktree-safety", w);
            }
            out.push(w.clone());
        })?;
        Ok::<_, String>(out)
    })
    .await??;
    // The disk walk is done and its permit went with it; the lookup
    // below is network, not disk, and must not hold the next scan out.

    // GitHub's record of a merge, AFTER the offline pass (#1440). Every
    // verdict above is already on screen; this can only turn some
    // `unmerged`/`unpushed` rows into `merged_as_pr`, and every way it can
    // fail leaves them exactly as they are. Upgraded rows are re-emitted
    // so the streamed view agrees with the returned set.
    let client = app.state::<GhClient>().0.clone();
    let (rows, changed) = crate::worktrees::github::enrich(client, &repo_path, rows).await;
    if classify_epoch() == epoch {
        for i in changed {
            let _ = app.emit("worktree-safety", &rows[i]);
        }
    }
    Ok(rows)
}

/// One repository's main checkout, classified. See `classify_worktrees`.
///
/// The All Repositories table's Status column (#1042). That column was an
/// indefinite skeleton and nothing appeared in the logs, because there
/// was no failing call -- there was NO CALL. `Worktree::upstream` is
/// written in exactly one place, `classify`, which the walk runs only
/// behind `with_safety`, and `list_worktrees` above reaches the walk
/// through `scan_dirs_fast_reporting`, which passes `false`. So the
/// field the table reads was `None` for every row by construction.
///
/// # Why a second command rather than `with_safety: true`
///
/// Because the landing page would become the slowest screen in the app.
/// The fast scan is fast deliberately: classification spends an UNBOUNDED
/// number of git calls per worktree (`content_landed` spends up to four
/// per CHANGED FILE), bounded only by a 45s `CLASSIFY_TIMEOUT` each, and
/// the overview covers every repository in the scan roots -- ~38 on the
/// reporting machine, one of them with 145 worktrees. Flipping the flag
/// would classify all ~295 of them inline, to render 38 rows.
///
/// # Why not `classify_worktrees`
///
/// Same reason at one remove: that command classifies every worktree of
/// the repository, and this table renders one row per repository. Calling
/// it once per repository would do the same ~295-worktree pass, merely
/// spread across 38 promises. `classify_main_checkout` does exactly the
/// one worktree the row is about.
///
/// # Per repository, so rows resolve independently
///
/// One call per repository rather than one call for all of them, which is
/// `useAllWorktreeSizes`' granularity and for its reason: a repository
/// whose git is slow must not hold the other 37 on skeletons. There is no
/// streaming event here and none is needed -- the unit of work IS one
/// row, so the promise settling is the row filling.
///
/// # A failure is an answer, never a skeleton
///
/// The `Err` arm is what the frontend renders as a failed row.
/// `classify_main_checkout` itself never returns a `Worktree` whose
/// `upstream` is `None`: an abandoned classification comes back as
/// `Upstream::Unknown` carrying why. Between the two, every row leaves
/// Pending -- which is the whole of #1042, since Pending and Unknown are
/// deliberately distinct states and the bug was that nothing moved a row
/// out of the first one at all.
///
/// No fetch, deliberately and measurably (#1026). See
/// `classify_main_checkout`.
#[tauri::command]
pub async fn classify_repo_upstream(
    repo_path: String,
) -> Result<crate::worktrees::Worktree, String> {
    // One budget across every filesystem scan (#1149), held by the
    // walk itself rather than by this future -- see `scan_blocking`.
    // Blocking git work: off the async runtime's worker threads, the
    // same treatment `list_worktrees` above gives the walk.
    scan_blocking(move || crate::worktrees::classify_main_checkout(&repo_path)).await?
}

/// Disk sizes for one repo's worktrees, as `(path, bytes)` pairs.
///
/// Separate from classification because it is a full tree walk, and the
/// walk is the expensive part of this view by a wide margin: MEASURED,
/// 21.40s for a single 200 GB checkout against 0.78s for a 0.33 GB one.
/// The cost tracks bytes and file count, not worktree count.
///
/// Each pair is ALSO emitted on `worktree-size` as it is measured, so a
/// view can fill a row in the moment its answer exists rather than
/// holding every row on a skeleton until the slowest tree finishes --
/// which is what #754 reported as an indefinite load. The return value
/// is kept so a caller that only wants the final set can ignore the
/// events entirely.
///
/// A `None` size is a worktree whose walk exceeded `SIZE_TIMEOUT`. It is
/// emitted like any other answer, and it is emitted DELIBERATELY rather
/// than omitted: #769 was a repository where a row simply never heard
/// back, and a skeleton with nothing behind it is the failure #754 set
/// out to remove. `None` means "could not measure" and must never be
/// flattened to 0 on the way out -- zero bytes reads as "this tree is
/// empty, delete it", which for an unmeasurable checkout is the most
/// damaging thing this column could say.
#[tauri::command]
pub async fn size_worktrees(
    app: AppHandle,
    repo_path: String,
) -> Result<Vec<(String, Option<u64>)>, String> {
    // One budget across every filesystem scan (#1149), held by the
    // walk itself rather than by this future -- see `scan_blocking`.
    scan_blocking(move || {
        let mut out = Vec::new();
        crate::worktrees::size_repo_streaming(&repo_path, &mut |path, bytes| {
            // Emitted per worktree rather than batched: batching would
            // reintroduce exactly the wait this exists to remove.
            let _ = app.emit("worktree-size", (path, bytes));
            out.push((path.to_string(), bytes));
        })?;
        Ok(out)
    })
    .await?
}

/// Regenerable build output under the configured scan roots.
///
/// Discovery only -- every `size_bytes` comes back None. The two passes
/// are separate because they differ by three orders of magnitude:
/// measured on a real 221 GB code tree, finding 178 directories takes
/// ~1.5s where sizing them takes ~56s. Blocking the view on the second
/// would repeat the "All repositories never populates" complaint that
/// shaped the worktree view.
#[tauri::command]
pub async fn scan_artifacts(app: AppHandle) -> Result<Vec<crate::artifacts::Artifact>, String> {
    scan_artifacts_report(app)
        .await
        .map(|report| legacy_artifact_rows(report.artifacts))
}

fn legacy_artifact_rows(
    artifacts: Vec<crate::artifacts::Artifact>,
) -> Vec<crate::artifacts::Artifact> {
    // Released companions validate the old ArtifactKind enum. New kinds
    // are available through the report command, whose schema includes them.
    artifacts
        .into_iter()
        .filter(|artifact| artifact.kind != crate::artifacts::ArtifactKind::SwiftBuild)
        .collect()
}

#[tauri::command]
pub async fn scan_artifacts_report(app: AppHandle) -> Result<ArtifactScan, String> {
    // One budget across every filesystem scan (#1149), held by the
    // walk itself rather than by this future -- see `scan_blocking`.
    // The SAME roots the worktree view scans. A second directory setting
    // would be one more thing to keep in sync, and a user who has told
    // the app where their code lives has already answered this question.
    //
    // And the same exclusions (#1949): this walk's depth and budget
    // notices inside an excluded backup are what the exclusion is for.
    let scope = discovery_scope(&app).await?;
    let dirs = discovery_cache_scope(&scope);
    // Progress, so the page can say "3 of 4 roots, 142 found" rather
    // than showing an unqualified spinner for a walk it cannot see the
    // end of (#1151). One event per ROOT: per-directory would be 178
    // for a 1.5 s walk, and the number that answers "is it stuck" is
    // how many roots are left.
    let emitter = app.clone();
    let (out, failed) = scan_blocking(move || {
        crate::artifacts::scan::scan_streaming_excluding(&scope, &mut |p| {
            use tauri::Emitter;
            let _ = emitter.emit("artifact-scan-progress", p);
        })
    })
    .await?;
    // A root that could not be read is NAMED, never silently dropped:
    // an empty list for a configured directory reads as an answer about
    // it (#846). Every path travels in the result below; the log gets
    // one summary per scan (count by reason, a few examples), because
    // one line per path was tens of thousands of lines a day.
    if let Some(summary) = crate::artifacts::omission_summary(&failed) {
        log::warn!("{summary}");
    }
    // The failed roots are reported in the return value below; the
    // `artifact-scan-failed-roots` event that also carried them had no
    // listener on either platform and is gone (#1940).
    //
    // ~1.5 s to discover and ~56 s to size, every cold start, against a
    // blank page (#1152). The cache holds what this scan actually found,
    // and a root that could not be read contributes nothing to it.
    remember_scan(&app, crate::store::scans::ScanKind::Artifacts, &dirs, &out).await;
    Ok(ArtifactScan {
        artifacts: out,
        failed_roots: failed,
    })
}

/// Sizes for artifact directories, as `(path, bytes, secs_since_write)`.
///
/// Takes explicit paths rather than rescanning, so the caller measures
/// exactly what it is showing -- a rescan here could return a directory
/// the list does not have a row for.
///
/// `secs_since_write` rides along because the walk already stats every
/// entry: asking a second question of the same `metadata()` call is
/// free, and it is the ONLY signal that a build is currently writing
/// there. Build output is gitignored, so no git check can see it.
/// How many sizing walks may run at once.
///
/// These are disk-bound, and the frontend fires one per repository
/// group -- 54 concurrently on a real machine. Measured there: groups of
/// TWO directories took 17.6 seconds, which is contention rather than
/// work, and it blocked an artifact removal behind it for 20 seconds.
///
/// A cap makes the total no slower (the disk is the bottleneck either
/// way) while leaving the blocking pool free for everything else --
/// which is what actually made the UI look frozen.
/// One budget for every filesystem scan, not two that cannot see each
/// other (#1149).
///
/// `SIZE_LIMIT` bounded the artifact and venv sizing and nothing else,
/// while `size_worktrees` spawned `SIZE_WORKERS` (8) OS threads per call
/// and the frontend fired one call per repository. On the reporting
/// machine that is ~38 repositories, so up to ~304 concurrent disk
/// walkers competing for one disk -- the same contention the comment
/// above measured at 17.6 seconds for groups of two.
///
/// Sized from the machine rather than a literal. The disk is the
/// bottleneck either way, so a cap costs no total wall clock; what it
/// buys is that the blocking pool stays free, and an interactive action
/// -- a removal, a page switch -- is not queued behind three hundred
/// walkers.
///
/// A `OnceLock` rather than `const_new` because the width is computed:
/// `available_parallelism` can fail, and four is the figure the
/// measurement above already justified.
///
/// In an `Arc` so a permit can be OWNED, and so moved onto the blocking
/// pool with the walk it pays for -- see `scan_blocking` (#1467).
fn scan_permits() -> &'static std::sync::Arc<tokio::sync::Semaphore> {
    static PERMITS: std::sync::OnceLock<std::sync::Arc<tokio::sync::Semaphore>> =
        std::sync::OnceLock::new();
    PERMITS.get_or_init(|| {
        let n = std::thread::available_parallelism()
            .map(|n| n.get().clamp(2, 8))
            .unwrap_or(4);
        std::sync::Arc::new(tokio::sync::Semaphore::new(n))
    })
}

/// Classification's OWN permits, apart from the scan permits (#1582).
///
/// Classification used to draw from `scan_permits`, the same budget as
/// every size walk. The Worktrees page starts both passes at once, and a
/// size walk is long -- MEASURED, 21.40s for one 200 GB checkout, and
/// minutes across a repository of 141 -- so the walks could hold every
/// permit while classification waited behind them. #1582's report fits
/// that: over five minutes before the "checking what is safe to remove"
/// countdown began at all.
///
/// Its own class rather than a place at the front of the same queue,
/// because the two do different work for different ends. Sizing is a disk
/// walk and only informational; classification is git processes, and it
/// is the answer the user ACTS on -- nothing on the page can be removed
/// until it arrives. A priority inside one semaphore would still make a
/// classification wait for a walk that already holds a permit to finish.
///
/// Two, because a pass is already `CLASSIFY_WORKERS` threads wide and
/// `classify_worktrees` runs one pass per repository: two lets a second
/// repository's pass start while the first finishes, without letting a
/// burst of repository switches put dozens of git workers on one disk.
///
/// `classify_repo_upstream` stays on the scan permits: it is one worktree
/// per repository for the overview's table, fired for every repository
/// at once, and giving it this class would queue the Worktrees page's
/// pass behind ~38 of them.
fn classify_permits() -> &'static std::sync::Arc<tokio::sync::Semaphore> {
    static PERMITS: std::sync::OnceLock<std::sync::Arc<tokio::sync::Semaphore>> =
        std::sync::OnceLock::new();
    PERMITS.get_or_init(|| std::sync::Arc::new(tokio::sync::Semaphore::new(2)))
}

/// `scan_blocking`, under classification's own permits (#1582). The
/// permit is held by the walk, for `scan_blocking`'s reason (#1467).
async fn classify_blocking<T, F>(walk: F) -> Result<T, String>
where
    T: Send + 'static,
    F: FnOnce() -> T + Send + 'static,
{
    blocking_under(classify_permits().clone(), walk).await
}

/// At most one run of a keyed job at a time; a second request while one
/// runs JOINS it and receives the same result (#1582).
///
/// The run is SPAWNED, not driven by whichever caller started it: a
/// caller that goes away (the phone's call timeout, a page unmount) must
/// not cancel a pass other callers are waiting on, and could not stop the
/// blocking work underneath anyway. Its entry is removed when the run
/// ends, including by a panic, so the next request after it starts
/// fresh.
pub(crate) struct SingleFlight<T> {
    running: std::sync::Mutex<
        std::collections::HashMap<String, tokio::sync::watch::Receiver<Option<T>>>,
    >,
}

impl<T: Clone + Send + Sync + 'static> SingleFlight<T> {
    pub(crate) fn new() -> Self {
        Self {
            running: std::sync::Mutex::new(std::collections::HashMap::new()),
        }
    }

    /// Join the run for `key` if there is one, or start one with `start`.
    ///
    /// `Err` only when the run ended without a result, which is a panic
    /// inside it: "stopped" rather than a fabricated answer.
    pub(crate) async fn join_or_start<F, Fut>(
        &'static self,
        key: &str,
        start: F,
    ) -> Result<T, String>
    where
        F: FnOnce() -> Fut,
        Fut: std::future::Future<Output = T> + Send + 'static,
    {
        let mut rx = {
            let mut running = self.running.lock().unwrap_or_else(|p| p.into_inner());
            match running.get(key) {
                Some(rx) => rx.clone(),
                None => {
                    let (tx, rx) = tokio::sync::watch::channel(None);
                    running.insert(key.to_string(), rx.clone());
                    let run = start();
                    let done = Finished {
                        flight: self,
                        key: key.to_string(),
                    };
                    tauri::async_runtime::spawn(async move {
                        let out = run.await;
                        // Removed BEFORE the result is published, so a
                        // request that arrives after it starts a new run
                        // instead of joining a finished one.
                        drop(done);
                        let _ = tx.send(Some(out));
                    });
                    rx
                }
            }
        };
        let out = match rx.wait_for(Option::is_some).await {
            Ok(v) => v.clone().ok_or_else(|| "waited for a result".to_string()),
            Err(_) => Err("the classification stopped before it finished".to_string()),
        };
        out
    }
}

/// Removes a run's entry when the run ends, however it ends.
struct Finished<T: 'static> {
    flight: &'static SingleFlight<T>,
    key: String,
}

impl<T> Drop for Finished<T> {
    fn drop(&mut self) {
        self.flight
            .running
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(&self.key);
    }
}

/// Take a permit from `permits`. Owned, so it can outlive the future
/// that took it -- which is the point (#1467).
///
/// `acquire` only fails when the semaphore is closed, which never
/// happens for a process-lifetime static -- but the error is reported
/// rather than unwrapped, because a panic here would take down a scan
/// for a condition that has a perfectly good message.
async fn permit_from(
    permits: std::sync::Arc<tokio::sync::Semaphore>,
) -> Result<tokio::sync::OwnedSemaphorePermit, String> {
    permits
        .acquire_owned()
        .await
        .map_err(|e| format!("could not schedule the scan: {e}"))
}

/// Run a filesystem walk on the blocking pool under a scan permit that
/// the WALK holds, for as long as the walk actually runs (#1467).
///
/// The permit used to be a local of the async command, with the walk in
/// `spawn_blocking` below it. When the caller went away -- the phone's
/// `CALL_TIMEOUT` closing the connection, which drops the dispatch
/// future -- the permit was dropped with the future, but the blocking
/// walk kept going, because `spawn_blocking` cannot be cancelled. The
/// next call took the freed permit and started a second walk beside it,
/// so the #1149 cap was exceeded exactly when the disk was already slow
/// enough for a caller to give up.
///
/// Moving the permit into the closure ties it to the work rather than to
/// whoever is waiting for the work. An abandoned walk still finishes --
/// nothing can stop it -- but it now finishes holding its permit, and
/// the next caller waits for it as it should.
///
/// The only way a command should reach the blocking pool for a scan;
/// `every_filesystem_scan_takes_a_permit` holds the walks to it.
pub(crate) async fn scan_blocking<T, F>(walk: F) -> Result<T, String>
where
    T: Send + 'static,
    F: FnOnce() -> T + Send + 'static,
{
    blocking_under(scan_permits().clone(), walk).await
}

/// `scan_blocking` against a given semaphore, so a test can hold a
/// budget of its own instead of the process-wide one every other test
/// is also drawing on.
pub(crate) async fn blocking_under<T, F>(
    permits: std::sync::Arc<tokio::sync::Semaphore>,
    walk: F,
) -> Result<T, String>
where
    T: Send + 'static,
    F: FnOnce() -> T + Send + 'static,
{
    let permit = permit_from(permits).await?;
    tauri::async_runtime::spawn_blocking(move || {
        // Dropped when the walk returns, and not before -- whether or not
        // anyone is still awaiting this.
        let _permit = permit;
        walk()
    })
    .await
    .map_err(|e| e.to_string())
}

/// Run a command's database work on the blocking pool, and wait for it
/// without holding the caller's thread (#1959).
///
/// Tauri runs a plain `fn` command on the MAIN thread. `open_db` sets a
/// five-second `busy_timeout`, so a sync command that opens the database
/// while a background writer holds it freezes the whole window for up to
/// that long. Every such command is an `async fn` that hands its
/// unchanged body, kept as `<name>_blocking`, to this.
///
/// A panic in `work` is re-raised here rather than turned into a value:
/// the sync command it replaces would have panicked too, and several of
/// these commands have no error channel to carry it in.
/// `no_sync_command_opens_the_database` holds commands to it.
pub(crate) async fn off_main_thread<T, F>(work: F) -> T
where
    T: Send + 'static,
    F: FnOnce() -> T + Send + 'static,
{
    match tauri::async_runtime::spawn_blocking(work).await {
        Ok(value) => value,
        Err(tauri::Error::JoinError(e)) if e.is_panic() => {
            std::panic::resume_unwind(e.into_panic())
        }
        Err(e) => panic!("database work did not complete: {e}"),
    }
}

#[cfg(test)]
mod off_main_thread_tests {
    use super::*;
    use std::future::Future;
    use std::task::Poll;

    /// Poll `fut` exactly once and report whether it finished. Returns
    /// as soon as the poll does, which is the property under test: the
    /// caller is handed back its thread rather than held by the work.
    async fn poll_once<F: Future + Unpin>(fut: &mut F) -> Poll<F::Output> {
        std::future::poll_fn(|cx| Poll::Ready(std::pin::Pin::new(&mut *fut).poll(cx))).await
    }

    /// The #1959 shape: another connection holds the write lock, and a
    /// command writes a setting. The sync command did that open and write
    /// on the caller's (the main) thread, which then sat in `open_db`'s
    /// five-second `busy_timeout`. Through `off_main_thread` the caller's
    /// first poll returns Pending WHILE the lock is still held, the write
    /// runs on another thread, and it lands once the lock is released.
    ///
    /// Deterministic without a sleep: the lock is released only after the
    /// pending poll has been observed and the worker has reported in, and
    /// the write cannot finish before the release.
    #[tokio::test]
    async fn database_work_does_not_hold_the_callers_thread_while_the_file_is_locked() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("headstate.db");
        let holder = open_db(&path).unwrap();
        holder.execute_batch("BEGIN IMMEDIATE").unwrap();

        let caller = std::thread::current().id();
        let (started, worker) = std::sync::mpsc::channel();
        let db = path.clone();
        let mut write = Box::pin(off_main_thread(move || {
            started.send(std::thread::current().id()).unwrap();
            let conn = open_db(&db).map_err(|e| e.to_string())?;
            settings::set(&conn, settings::keys::POLL_INTERVAL_SECS, &120u64)
                .map_err(|e| e.to_string())
        }));

        assert!(
            poll_once(&mut write).await.is_pending(),
            "the caller must get its thread back while another connection holds the lock"
        );
        let worker = worker.recv().unwrap();
        assert_ne!(
            worker, caller,
            "the database work ran on the caller's thread"
        );

        holder.execute_batch("COMMIT").unwrap();
        assert_eq!(write.await, Ok(()));
        let stored: Option<u64> =
            settings::get(&holder, settings::keys::POLL_INTERVAL_SECS).unwrap();
        assert_eq!(
            stored,
            Some(120),
            "the write landed once the lock was released"
        );
    }

    /// A panic in the work is the command's panic, not a value: the sync
    /// commands this replaced would have panicked, and several have no
    /// error channel to report one in.
    #[tokio::test]
    #[should_panic(expected = "store exploded")]
    async fn a_panic_in_the_work_reaches_the_caller() {
        off_main_thread::<(), _>(|| panic!("store exploded")).await;
    }
}

/// Older companions require numeric sizes; an incomplete measurement fails.
#[tauri::command]
pub async fn size_artifacts(paths: Vec<String>) -> Result<Vec<(String, u64, Option<u64>)>, String> {
    size_artifacts_report(paths)
        .await?
        .into_iter()
        .map(|(path, bytes, age)| {
            bytes
                .map(|bytes| (path.clone(), bytes, age))
                .ok_or_else(|| format!("could not completely measure {path}"))
        })
        .collect()
}

#[tauri::command]
pub async fn size_artifacts_report(
    paths: Vec<String>,
) -> Result<Vec<(String, Option<u64>, Option<u64>)>, String> {
    // Held for the whole walk, by the walk -- see `scan_blocking`.
    scan_blocking(move || {
        // DIAGNOSTIC LOGGING (Settings > diagnostic log). Per-directory,
        // for the same reason as `size_venvs`: the total says the batch
        // was slow, this says which entry made it slow.
        let started = std::time::Instant::now();
        let total = paths.len();
        let out: Vec<(String, Option<u64>, Option<u64>)> = paths
            .into_iter()
            .enumerate()
            .map(|(i, p)| {
                let each = std::time::Instant::now();
                let (bytes, age) = crate::artifacts::measure_complete(std::path::Path::new(&p));
                crate::diag!(
                    "[diag] size_artifacts {}/{} {}ms {:?}b",
                    i + 1,
                    total,
                    each.elapsed().as_millis(),
                    bytes
                );
                (p, bytes, age)
            })
            .collect();
        crate::diag!(
            "[diag] size_artifacts total {}ms n={total}",
            started.elapsed().as_millis()
        );
        out
    })
    .await
}

/// Remove artifact directories, re-verifying each at delete time.
///
/// The scan roots are passed to the backend rather than trusted from the
/// caller: containment is the only thing between a bad path and
/// `remove_dir_all` on an arbitrary directory, so the boundary it checks
/// against must come from settings, not from the request.
#[tauri::command]
pub async fn remove_artifacts(
    app: AppHandle,
    paths: Vec<String>,
) -> Result<Vec<crate::artifacts::ArtifactRemoval>, String> {
    // Containment roots: the configured roots, never narrowed by the
    // exclusions, and never a guessed default when they cannot be read.
    let roots = get_worktree_dirs(app.clone()).await?;
    // DIAGNOSTIC LOGGING (Settings > diagnostic log). This is the
    // BACKEND half of the freeze report: paired with the frontend's
    // `ui remove_artifacts` marks, it separates a slow `remove_dir_all`
    // from a slow render. The work is already off the event loop, so if
    // this number is small and the UI one is large, the cost is in the
    // frontend.
    let started = std::time::Instant::now();
    let count = paths.len();
    crate::diag!("[diag] remove_artifacts start n={count}");
    let out = tauri::async_runtime::spawn_blocking(move || {
        crate::artifacts::remove_artifacts(&paths, &roots)
    })
    .await
    .map_err(|e| e.to_string())?;
    crate::diag!(
        "[diag] remove_artifacts done {}ms n={count}",
        started.elapsed().as_millis()
    );
    let failed = out.iter().filter(|o| o.error.is_some()).count();
    log::info!(
        "artifact removal: {} of {} removed",
        out.len() - failed,
        out.len()
    );
    Ok(out)
}

/// Poetry virtualenvs, classified against every directory we can see.
///
/// Discovery only: sizes and idle times come from `size_venvs`, because
/// deciding staleness needs a full walk of each venv and the list should
/// paint before that finishes.
#[tauri::command]
pub async fn scan_venvs(app: AppHandle) -> Result<Vec<crate::caches::Venv>, String> {
    // One budget across every filesystem scan (#1149), held by the
    // walk itself rather than by this future -- see `scan_blocking`.
    //
    // The bare roots, NOT the discovery scope: a deliberate opt-out of the
    // exclusions (#1949). A venv is orphaned when no project directory
    // hashes to it, so leaving an excluded folder out of the set would
    // mark every venv whose project lives there as removable. Exclusions
    // narrow what is listed; they must never make something look orphaned.
    let roots = get_worktree_dirs(app.clone()).await?;
    let emitter = app.clone();
    let scanned = roots.clone();
    let out = scan_blocking(move || {
        let dirs = crate::caches::project_dirs_streaming(&scanned, &mut |p| {
            use tauri::Emitter;
            // Every 200 directories, not every one: the walk visits
            // 28,144 on a real machine and per-directory events are the
            // render storm the coalescer exists to absorb (#1151).
            //
            // `remove_venvs` calls the NON-streaming form deliberately:
            // it re-verifies before deleting and nobody is watching a
            // progress bar for it.
            let _ = emitter.emit("venv-walk-progress", p);
        });
        log::info!(
            "venv scan: {} candidate project directories{}",
            dirs.dirs.len(),
            if dirs.truncated {
                " (TRUNCATED -- orphan verdicts withheld)"
            } else {
                ""
            }
        );
        crate::caches::scan_poetry(&dirs)
    })
    .await?;
    // 9-40 s measured, every cold start, against a blank page (#1152).
    remember_scan(&app, crate::store::scans::ScanKind::Venvs, &roots, &out).await;
    Ok(out)
}

/// Sizes and idle times, as `(path, bytes, idle_secs)`.
///
/// The idle time is the whole reason this is a second pass: it comes
/// from the DEEPEST file mtime, which needs the same walk as the size.
/// Poetry touches a venv's root without writing inside, so the
/// directory's own mtime reports a year-old venv as days old.
#[tauri::command]
pub async fn size_venvs(paths: Vec<String>) -> Result<Vec<(String, u64, Option<u64>)>, String> {
    // Shares the artifact cap: both walk the same disk, and a venv batch
    // competing with a 54-way artifact fan-out is the same contention.
    scan_blocking(move || {
        // DIAGNOSTIC LOGGING (Settings > diagnostic log).
        //
        // PER-VENV, not just a total: these are walked serially in one
        // call, so a single pathological path -- a network mount, a
        // permission wall -- stalls every other row with nothing on
        // screen changing. A total says "slow"; this says WHICH.
        let started = std::time::Instant::now();
        let total = paths.len();
        let out: Vec<(String, u64, Option<u64>)> = paths
            .into_iter()
            .enumerate()
            .map(|(i, p)| {
                let each = std::time::Instant::now();
                let (bytes, idle) = crate::caches::measure(std::path::Path::new(&p));
                crate::diag!(
                    "[diag] size_venvs {}/{} {}ms",
                    i + 1,
                    total,
                    each.elapsed().as_millis() // Deliberately NO name, not even a basename: a venv
                                               // directory is `<project>-<hash>-py3.13`, so the
                                               // basename IS the project name. The index answers
                                               // "which one was slow" without naming it, and
                                               // Settings promises this log carries no such names.
                );
                (p, bytes, idle)
            })
            .collect();
        crate::diag!(
            "[diag] size_venvs total {}ms n={}",
            started.elapsed().as_millis(),
            total
        );
        out
    })
    .await
}

/// Remove Poetry virtualenvs, re-verifying each at delete time.
///
/// The project directories are re-walked HERE rather than taken from the
/// request: whether a venv is orphaned depends entirely on that set, and
/// a caller supplying a short one could turn any live venv into a
/// deletion candidate.
#[tauri::command]
pub async fn remove_venvs(
    app: AppHandle,
    paths: Vec<String>,
) -> Result<Vec<crate::caches::VenvRemoval>, String> {
    // MANUAL removal is not gated by a setting.
    //
    // This used to read `remove_stale_venvs`, on the reasoning that a
    // staleness threshold is a guess about intent. That argument holds
    // for AUTOMATIC cleanup, where the app acts on its own -- and it was
    // wrong here. The user is looking at a list, ticking a specific row,
    // and confirming in a dialog: the tick IS the intent, and no other
    // artifact asks permission twice. A Rust `target` costs minutes to
    // rebuild and has no such gate; a virtualenv is `poetry install`.
    //
    // `RemovalPolicy` remains for automatic cleanup, which still needs a
    // threshold it can be conservative about.
    //
    // The safety that matters is untouched and lives in `remove_venv`:
    // re-verified at delete time, symlinks refused, containment inside
    // Poetry's cache enforced. Those are facts about the path rather
    // than guesses about intent.
    let prefs = get_ui_prefs(app.clone()).await;
    let policy = crate::caches::RemovalPolicy {
        allow_stale: true,
        stale_days: crate::poll::stale_venv_days(&prefs),
    };
    // The bare roots, for `scan_venvs`' reason: the orphan verdict needs
    // every project directory, excluded or not (#1949).
    let roots = get_worktree_dirs(app).await?;
    let out = tauri::async_runtime::spawn_blocking(move || {
        let dirs = crate::caches::project_dirs(&roots);
        crate::caches::remove_venvs(&paths, &dirs, policy)
    })
    .await
    .map_err(|e| e.to_string())?;
    let failed = out.iter().filter(|o| o.error.is_some()).count();
    log::info!(
        "venv removal: {} of {} removed",
        out.len() - failed,
        out.len()
    );
    Ok(out)
}

/// Record that a human read an assessment for this worktree.
///
/// Split out of `claudify_command`, which used to do it as a side effect
/// of copying the prompt. That conflated "I asked for an assessment"
/// with "I read one" -- and the flag it sets is what unlocks removing a
/// worktree past the safety gate, which `remove_worktree_forced`
/// describes as needing "the record that a human looked at what would be
/// lost".
///
/// Keyed by the head OID it was assessed AT, so the mark expires the
/// moment the branch moves: a verdict about different commits is not a
/// verdict about these ones.
#[tauri::command]
pub async fn mark_assessed(app: AppHandle, worktree_path: String) -> Result<(), String> {
    off_main_thread(move || mark_assessed_blocking(app, worktree_path)).await
}

/// [`mark_assessed`]'s work, on the caller's thread (#1959).
fn mark_assessed_blocking(app: AppHandle, worktree_path: String) -> Result<(), String> {
    let conn = open_db(&db_path(&app)).map_err(|e| e.to_string())?;
    let head = crate::worktrees::head_oid(&worktree_path)
        .map_err(|e| format!("could not read the worktree's head: {e}"))?;
    set_assessed(&conn, &worktree_path, Some(head))
        .map_err(|e| format!("could not record the assessment: {e}"))
}

/// Add (`Some(head)`) or drop (`None`) one worktree's assessment mark.
///
/// Strict and atomic (#1960): the marks used to be read with a fallback
/// to an empty map and written back whole, so a busy database or an
/// unreadable value wiped every other mark. A read failure now refuses
/// the write and leaves the stored marks as they were.
fn set_assessed(
    conn: &rusqlite::Connection,
    worktree_path: &str,
    head: Option<String>,
) -> Result<(), crate::store::StoreError> {
    settings::update_strict(
        conn,
        settings::keys::ASSESSED_WORKTREES,
        |seen: &mut std::collections::BTreeMap<String, String>| match head {
            Some(head) => seen.insert(worktree_path.to_owned(), head.clone()) != Some(head),
            None => seen.remove(worktree_path).is_some(),
        },
    )
}

/// Forget that a worktree was assessed.
///
/// The mark is what turns Claudify into "Remove anyway…", and it
/// persists across restarts -- so a single exploratory click removed the
/// only way to copy that worktree's prompt, permanently, until the
/// branch happened to move. This is the way back.
///
/// Removing a mark is the SAFE direction: it re-locks the force-removal
/// path rather than unlocking it, so it needs no confirmation of its
/// own.
#[tauri::command]
pub async fn clear_assessed(app: AppHandle, worktree_path: String) -> Result<(), String> {
    off_main_thread(move || clear_assessed_blocking(app, worktree_path)).await
}

/// [`clear_assessed`]'s work, on the caller's thread (#1959).
fn clear_assessed_blocking(app: AppHandle, worktree_path: String) -> Result<(), String> {
    let conn = open_db(&db_path(&app)).map_err(|e| e.to_string())?;
    set_assessed(&conn, &worktree_path, None)
        .map_err(|e| format!("could not clear the assessment: {e}"))
}

/// What automatic cleanup would remove, run now.
///
/// PREVIEW ONLY: `cleanup::propose` has no removal path, so this command
/// cannot delete regardless of what it is passed. That is the property
/// making Phase 1 reviewable on the predicate's merits alone.
///
/// Writes the result to the ledger before returning it, so the record
/// exists whether or not anyone is looking at the window when the pass
/// runs.
#[tauri::command]
pub async fn preview_cleanup(app: AppHandle) -> Result<Vec<crate::cleanup::LedgerEntry>, String> {
    let scope = discovery_scope(&app).await?;
    let db = db_path(&app);
    let now = crate::clock::now().to_rfc3339();
    tauri::async_runtime::spawn_blocking(move || {
        let conn = open_db(&db).map_err(|e| e.to_string())?;
        let prefs = crate::cleanup::prefs(&conn);
        let entries = crate::cleanup::propose(&prefs, &scope, &now);
        crate::cleanup::record(&conn, &entries);
        log::info!("cleanup preview: {} entries", entries.len());
        Ok(entries)
    })
    .await
    .map_err(|e| e.to_string())?
}

/// The cleanup ledger, newest first.
#[tauri::command]
pub async fn cleanup_log(app: AppHandle) -> Result<Vec<crate::cleanup::LedgerEntry>, String> {
    off_main_thread(move || cleanup_log_blocking(app)).await
}

/// [`cleanup_log`]'s work, on the caller's thread (#1959).
fn cleanup_log_blocking(app: AppHandle) -> Result<Vec<crate::cleanup::LedgerEntry>, String> {
    let conn = open_db(&db_path(&app)).map_err(|e| e.to_string())?;
    crate::cleanup::recent(&conn, 200).map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn get_cleanup_prefs(app: AppHandle) -> crate::cleanup::CleanupPrefs {
    off_main_thread(move || get_cleanup_prefs_blocking(app)).await
}

/// [`get_cleanup_prefs`]'s work, on the caller's thread (#1959).
fn get_cleanup_prefs_blocking(app: AppHandle) -> crate::cleanup::CleanupPrefs {
    open_db(&db_path(&app))
        .ok()
        .map(|c| crate::cleanup::prefs(&c))
        .unwrap_or_default()
}

#[tauri::command]
pub async fn set_cleanup_prefs(
    app: AppHandle,
    prefs: crate::cleanup::CleanupPrefs,
) -> Result<(), String> {
    off_main_thread(move || set_cleanup_prefs_blocking(app, prefs)).await
}

/// [`set_cleanup_prefs`]'s work, on the caller's thread (#1959).
fn set_cleanup_prefs_blocking(
    app: AppHandle,
    prefs: crate::cleanup::CleanupPrefs,
) -> Result<(), String> {
    // Remove mode is NOT accepted. The type carries the variant so the
    // ledger and settings shapes do not change in Phase 2, but nothing
    // in Phase 1 may store it -- a setting that does nothing is worse
    // than one that does not exist, because the user believes it.
    if prefs.mode == crate::cleanup::CleanupMode::Remove {
        return Err("automatic removal is not available yet; this build previews only".into());
    }
    let conn = open_db(&db_path(&app)).map_err(|e| e.to_string())?;
    settings::set(&conn, settings::keys::CLEANUP_PREFS, &prefs).map_err(|e| e.to_string())
}

/// The scheduled Update All: the setting, the last automatic run and when
/// the next is due (#2108).
#[tauri::command]
pub async fn get_repo_update_schedule(
    app: AppHandle,
) -> Result<crate::repos::schedule::Status, String> {
    off_main_thread(move || repo_update_schedule_status(&app)).await
}

/// An `Err` when the settings cannot be opened: the schedule is then not
/// known, and answering "Off" would be a confident statement about a
/// setting nobody read.
fn repo_update_schedule_status(app: &AppHandle) -> Result<crate::repos::schedule::Status, String> {
    crate::repos::schedule::status_at(
        &db_path(app),
        update_all_running(app),
        &crate::repos::schedule::local_now(),
    )
}

fn update_all_running(app: &AppHandle) -> bool {
    matches!(
        app.state::<crate::repos::runs::UpdateAllRuns>().state(),
        Some(crate::repos::runs::UpdateAllState::Running { .. })
    )
}

/// Change the schedule. Validated, not clamped; the backend stamps when it
/// was set, since that anchors the first run.
#[tauri::command]
pub async fn set_repo_update_schedule(
    app: AppHandle,
    schedule: crate::repos::schedule::Schedule,
) -> Result<crate::repos::schedule::Status, String> {
    off_main_thread(move || {
        use crate::repos::schedule;
        schedule::validate(&schedule)?;
        let conn = open_db(&db_path(&app)).map_err(|e| e.to_string())?;
        let pref = schedule::SchedulePref {
            schedule,
            since_ms: crate::background::now_ms(),
        };
        schedule::store_pref(&conn, &pref)?;
        schedule::wake();
        let _ = app.emit(schedule::EVENT, ());
        // From the connection that saved it: a second open failing must not
        // report a setting that was saved as a failed save.
        Ok(schedule::status_of(
            &conn,
            update_all_running(&app),
            &crate::repos::schedule::local_now(),
        ))
    })
    .await
}

/// Which dependencies are out of date in one repository.
///
/// On demand, never on a timer: these commands hit package registries and
/// take seconds on a large tree. That is a per-repo click, not something
/// to do in the background across every repository.
#[tauri::command]
pub async fn check_packages(
    repo_path: String,
) -> Result<Vec<crate::packages::ProjectReport>, String> {
    // TWO PHASES.
    //
    // The blocking pass spawns each ecosystem's tool and parses its
    // output. Terraform and Swift have no such tool, so they come back
    // with `latest == current` and `Bump::Unknown`, and `registry::
    // enrich` fills those in over HTTP afterwards.
    //
    // Split this way rather than made async throughout because the
    // subprocess work must stay off the event loop, and the network work
    // must not sit inside a blocking task.
    let mut reports = tauri::async_runtime::spawn_blocking(move || {
        let reports = crate::packages::run::check_repo(std::path::Path::new(&repo_path));
        // Counts only -- never package names, which would put a private
        // dependency list in a log meant to be shared.
        log::info!(
            "package check: {} projects, {} outdated",
            reports.len(),
            reports
                .iter()
                .flat_map(|p| &p.reports)
                .map(|r| r.outdated.len())
                .sum::<usize>()
        );
        reports
    })
    .await
    .map_err(|e| e.to_string())?;

    // Phase two. Only touches rows whose ecosystem needs a registry, and
    // a failed lookup leaves the row at `Bump::Unknown` rather than
    // claiming it is current.
    crate::packages::registry::enrich(&mut reports).await;

    Ok(reports)
}

/// Push an update run's branch and open a pull request.
///
/// PHASE 2, and the first code in this app that writes to a shared
/// remote. Everything before it was local: worktrees, removals and
/// applies are all undoable by the user alone, and this is not.
///
/// # No longer a command (#964)
///
/// There was a `#[tauri::command] open_update_pr` wrapper over this,
/// taking `State<GhClient>` and doing nothing else. #626 replaced the
/// two-phase flow with `apply_updates_in_background`, which calls THIS
/// function directly -- so the wrapper had no desktop caller while
/// remaining dispatchable from a paired phone at `Class::Write`.
///
/// The wrapper is gone and this is not: it is the live code, with two
/// callers before the removal and one after. The `_inner` suffix stays
/// deliberately -- renaming it to `open_update_pr` would put a plain
/// `fn open_update_pr` back in this module, which is exactly the name a
/// future reader running #964's `generate_handler!`-versus-`tauri.ts`
/// comparison would expect to find registered.
///
/// Still split from the background task rather than inlined there, for
/// the reason the old doc gave: the refusals below -- nothing applied,
/// and an ecosystem whose resolved constraint cannot be read back -- are
/// rules, and a second implementation would be a second set of rules to
/// keep in step.
pub(crate) async fn open_update_pr_inner(
    client: &GhClient,
    repo_path: &str,
    report: crate::packages::apply::RunReport,
) -> Result<String, String> {
    let client = client.0.clone().ok_or_else(|| AUTH_ERR.to_string())?;
    let repo_path = repo_path.to_string();

    // Nothing applied, nothing to open. A pull request with an empty
    // diff is noise, and GitHub refuses it anyway ("No commits
    // between") -- better to say so before pushing.
    if report.results.iter().all(|r| r.error.is_some()) {
        return Err("no updates were applied, so there is nothing to open".into());
    }

    // Only ecosystems whose resolved constraint can be READ BACK.
    //
    // The body's whole value is stating what actually landed. Poetry,
    // uv, .NET and CocoaPods report `resolved_constraint` as None --
    // reading those manifests safely needs a real TOML/XML parser -- so
    // a description would have to say "not verified" about every row,
    // which is not a description worth opening a pull request with.
    //
    // Refused BEFORE the push, so a run that cannot be described does
    // not leave a branch on the remote.
    if !report
        .ecosystems
        .iter()
        .all(|e| crate::packages::pr::can_describe(*e))
    {
        return Err(
            "a pull request can only be opened for npm and yarn so far: the other \
             ecosystems do not report what version actually landed, and the \
             description would have to guess."
                .into(),
        );
    }

    let worktree = std::path::PathBuf::from(&report.worktree);
    let base = crate::packages::apply::default_branch(&worktree)
        .ok_or("could not determine the default branch from origin/HEAD")?;
    let slug = crate::worktrees::repo_identity(&repo_path)
        .ok_or("could not determine owner/repo from the git remote")?;

    // Committed, pushed, THEN opened. A failure at any step leaves the
    // worktree in place with its changes intact, which is what phase 1
    // already delivered -- so a partial run costs nothing that was not
    // already there.
    crate::packages::apply::commit_all(&worktree, &crate::packages::pr::title(&report.results))?;
    crate::packages::apply::push_branch(&worktree, &report.branch)?;

    let url = client
        .create_pull_request(
            &slug,
            &report.branch,
            &base,
            &crate::packages::pr::title(&report.results),
            &crate::packages::pr::body(&report),
        )
        .await
        .map_err(|e| e.to_string())?;

    log::info!("opened {url} from {}", report.branch);
    Ok(url)
}

/// The updates as markdown, for handing to an agent.
#[tauri::command]
pub fn packages_markdown(
    repo_path: String,
    reports: Vec<crate::packages::ProjectReport>,
    filter: crate::packages::markdown::Filter,
) -> String {
    crate::packages::markdown::render(&repo_path, &reports, filter)
}

// `apply_package_updates` stood here and is gone (#964).
//
// It was phase 1 of the two-phase update wizard -- create a worktree,
// apply the updates in it, push and open the pull request separately --
// and its own comment made the strongest case for looking at it: "The
// FIRST command in this app that runs a package manager in a mode that
// WRITES, which is why it carries the same care the destructive git
// paths do."
//
// #626 replaced the phasing with `apply_updates_in_background`, which
// does both halves in one cancellable background task and reaches the
// apply through `packages::apply::run_on_branch_cancellable` rather than
// through this command. So from #626 onwards nothing on the desktop
// could call it, while `remote/surface.rs` still classed it
// `Destructive` and `dispatch` still routed to it: a paired phone could
// invoke a package manager in write mode down a path the desktop UI had
// no route to and no frontend test exercised.
//
// That is what made the care wrong rather than merely redundant. Care is
// applied to a path somebody is looking at; this was care applied to a
// path nobody could reach, which is how a path rots.
//
// The helpers it called are untouched -- `packages::apply::run` and its
// cancellable sibling are the live code, exercised by the background
// task and by `packages::apply`'s own tests.

/// Reveal the diagnostic log in the file manager.
///
/// A command rather than the opener plugin's `open-url`: that is
/// ACL-gated to the http/https scope (see `capabilities/default.json`),
/// and revealing a local file would need a new grant. App commands
/// registered through `generate_handler!` are not ACL-gated, so this
/// keeps the capability surface unchanged.
///
/// Returns the PATH on success, so the caller can show it even where
/// revealing is unsupported -- being told where the file is beats a
/// button that silently does nothing.
#[tauri::command]
/// Whether a background task has panicked since launch (#1144).
///
/// The tray badge and the status bar otherwise cannot tell "nothing new
/// to report" from "the loop that reports it is dead" -- they render
/// identically, which is #1042's Pending-vs-Unknown collapse one surface
/// over.
///
/// A bare bool rather than the panic's detail: the UI's question is
/// whether background work has stopped, and the message, location and
/// backtrace belong in the log where they sit together. `reveal_log`
/// below is the remedy this points at.
pub fn background_panicked() -> bool {
    crate::panic_hook::panicked()
}

#[tauri::command]
/// Whether the background loops are still doing their job (#1145).
///
/// `Class::Read`: it reports state about the DESKTOP's own loops, which
/// is the same question `background_panicked` beside it answers and the
/// same reason that one is Read. A phone diagnosing "why has the chart
/// stopped" reasonably asks it.
///
/// Sync and infallible: it reads two atomics and clones two short
/// strings. No subprocess, no file, no database -- so
/// `no_sync_command_reaches_a_subprocess_or_a_whole_file` is satisfied
/// by construction rather than by a `spawn_blocking` that would cost
/// more than the work.
pub fn background_health() -> Vec<crate::background::TaskHealth> {
    crate::background::snapshot_all()
}

#[tauri::command]
/// What version of each external tool this machine has (#1154).
///
/// Probed through the same resolvers the app uses everywhere else, so
/// this reports the binary Headstate would actually run rather than
/// whatever is first on an interactive PATH -- a GUI-launched .app does
/// not inherit that PATH, which is why those resolvers exist.
pub async fn tool_versions() -> Result<Vec<crate::tools::version::ToolReport>, String> {
    tauri::async_runtime::spawn_blocking(crate::tools::version::report_all)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
/// The end of the log, for the panel that shows it (#1147).
///
/// `Class::Read`: it returns text about the desktop, which is exactly
/// what a phone diagnosing a failure needs -- and the gap it closes is
/// the one `reveal_log` cannot, because there is no Finder on the phone
/// to reveal into. `reveal_log` stays `Class::Local` and stays offered:
/// this shows the tail, that opens the whole file.
///
/// Redacted in `diag::tail::read`, on the far side of this boundary, so
/// no caller can forget to.
///
/// # Why `spawn_blocking`
///
/// It opens and reads a file, which
/// `no_sync_command_reaches_a_subprocess_or_a_whole_file` forbids on a
/// sync command for the freeze it causes (#1090) -- and this one is
/// reached from a panel a user may leave open, and dispatched inline on
/// the HTTP listener for a paired phone.
pub async fn read_log_tail(
    app: AppHandle,
    max_bytes: Option<u32>,
) -> Result<crate::diag::tail::LogTail, String> {
    use tauri::Manager;
    let dir = app
        .path()
        .app_log_dir()
        .map_err(|e| format!("could not locate the log directory: {e}"))?;
    let file = dir.join("headstate.log");
    let want = max_bytes.unwrap_or(crate::diag::tail::DEFAULT_BYTES);
    tauri::async_runtime::spawn_blocking(move || {
        crate::diag::tail::read(&file, want).map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| format!("could not read the log: {e}"))?
}

#[tauri::command]
/// Everything "Report this" can say about this machine, redacted (#1575).
///
/// `Class::Read`, and served to a paired phone. The poll whose failure
/// the phone's banner shows runs HERE, so the phone's report is about
/// this machine's poll, `gh` and log -- and every part of the bundle is
/// already a Read on its own (`build_target`, `tool_versions`,
/// `read_log_tail`, `get_poll_interval`). Refusing the bundle would
/// withhold nothing and cost the phone's report its whole substance.
///
/// Infallible: every part that cannot be gathered is `None` with a note,
/// so a report is never lost to one lookup (#1044).
pub async fn diagnostic_bundle(app: AppHandle) -> crate::report::DiagnosticBundle {
    use tauri::Manager;
    let version = app.package_info().version.to_string();
    let interval = app
        .try_state::<crate::poll::PollInterval>()
        .map(|s| s.0.load(std::sync::atomic::Ordering::Relaxed));
    let log_file = app
        .path()
        .app_log_dir()
        .ok()
        .map(|d| d.join("headstate.log"));
    crate::report::bundle(version, interval, log_file, || {
        app.try_state::<GhClient>()
            .and_then(|state| state.0.as_ref().map(|client| client.admission_snapshot()))
    })
    .await
}

#[tauri::command]
pub fn reveal_log(app: AppHandle) -> Result<String, String> {
    use tauri::Manager;
    let dir = app
        .path()
        .app_log_dir()
        .map_err(|e| format!("could not locate the log directory: {e}"))?;
    let file = dir.join("headstate.log");
    let shown = file.to_string_lossy().into_owned();
    // Reveal the FILE, not just the directory, so the user does not have
    // to find it among rotated siblings.
    match tauri_plugin_opener::reveal_item_in_dir(&file) {
        Ok(()) => Ok(shown),
        // The path is still useful when revealing is unsupported, so
        // this reports where to look rather than only that it failed.
        Err(e) => Err(format!("could not open {shown}: {e}")),
    }
}

/// Every CLAUDE.md in a repository, with its import tree resolved, AND
/// everything the scan could not read.
///
/// Returns a `Scan` rather than a bare `Vec` since #972. The list alone
/// could not distinguish "this repository has none" from "we could not
/// look", so an unreadable file rendered as #846's own sentence -- "No
/// CLAUDE.md files in this repository" -- about a file the user can see on
/// disk. `Ok` is still the only outcome for a scan that RAN, because a
/// partial answer labelled partial beats an error page: the files that did
/// read are real, and the shortfall travels beside them.
#[tauri::command]
pub async fn claude_md_effective(
    repo_path: String,
) -> Result<crate::claudemd::EffectiveScan, String> {
    tauri::async_runtime::spawn_blocking(move || {
        // `home()` here rather than inside the scan, so the scan itself
        // stays a pure function of its two paths and remains testable
        // without touching `$HOME` -- process-global state that would
        // race every other test in the binary. `scan_effective_opt`
        // records a missing home as an unreadable scope.
        let repo = std::path::PathBuf::from(&repo_path);
        let home = crate::claudemd::home();
        crate::claudemd::scan_effective_opt(&repo, home.as_deref())
    })
    .await
    .map_err(|e| e.to_string())
}

/// Advice about a repository's CLAUDE.md files: every producer's
/// findings, which checks ran, a brief per finding, and where the answer
/// came from.
///
/// One command for every producer rather than one per check: each
/// command costs five wiring points twice over for the phone, and
/// per-check results make "grouped by file" a frontend join. `Ok` is the
/// only outcome for a run that RAN: a producer's failure is one check's
/// `Unknown` coverage inside the report, never a rejection of the whole
/// run (#1044). A rejection here is the blocking task itself failing.
///
/// `home()` is resolved here for `claude_md_effective`'s reason, and a
/// missing home is tolerated the same way: the report still runs over
/// the repository scan, which records the scope it could not look for.
///
/// The store is opened here, the way `claude_import_transcripts` opens
/// it, and handed to the producers as `Context::conn`. The transcripts
/// producer reads sessions through it and writes only Headstate's own
/// caches, which is why the command stays `Class::Read`. A store that
/// cannot be opened is not a rejection: `conn` is `None`, that one
/// producer reports itself Unknown, nothing is cached, and the producers
/// that need no store still answer (#1044).
///
/// The definitions inventory is built the way `claude_definitions`
/// builds it -- user root, this repository's `.claude`, installed
/// plugins -- so a skill a CLAUDE.md names is checked against every
/// scope Claude Code would load it from. Unlike there, the plugins are
/// only the installs that apply to this repository
/// (`plugins::for_repository`, #1364): another repository's project
/// install, or a version a more specific scope replaces, is not loaded
/// here and is not analysed here. Each root that could not be
/// resolved is a `ScopeRefusal` in the inventory rather than a reason
/// to drop the whole thing: the rot and skills producers read those
/// refusals and report a skill they cannot find as Unknown, not missing.
///
/// The scan, the inventory and the store are each built ONCE here and
/// every producer sees the same three; `advice::report_in` exists for
/// the store-less callers (tests, and a run over a bare checkout). The
/// whole run sits on ONE `spawn_blocking`, because the transcript pass
/// is a whole-body read of every session under the repository and must
/// never run on the async runtime or on the live pass (#1246).
///
/// # The report is cached, and the answer says so (#1293)
///
/// `advice::cache::serve` decides between running the producers and
/// serving the stored report, and returns the `Freshness` that says
/// which. The scan and the inventory are still built on every call
/// BEFORE that decision, and deliberately: they are the fingerprint's
/// input, so there is no way to know whether the cache is current
/// without them. What the cache saves is the eight producers on top --
/// and the transcript pass is most of that.
///
/// `mode` is the caller's, never guessed here: `Cached` is what opening
/// a repository wants, `Fresh` is what Refresh wants, and a command that
/// decided for itself would make Refresh a no-op exactly when a user
/// presses it. It is `Option` on the wire so an existing caller that
/// omits it gets `Mode::Cached`.
#[tauri::command]
pub async fn claude_md_advice(
    app: AppHandle,
    repo_path: String,
    mode: Option<crate::claudemd::advice::Mode>,
) -> Result<crate::claudemd::advice::AdviceResult, String> {
    use crate::claude::definitions as defs;
    let db = db_path(&app);
    let mode = mode.unwrap_or_default();
    tauri::async_runtime::spawn_blocking(move || {
        let repo = std::path::PathBuf::from(&repo_path);
        let home = crate::claudemd::home();
        // The definitions inventory, built once here for every producer
        // that reads it: the user root, THIS repository's `.claude` and
        // the plugin installs that apply to THIS repository (#1364) --
        // not every install `claude_definitions` lists, which includes
        // other repositories' project installs and superseded versions.
        // A plugin list that could not be read is a refusal inside the
        // inventory, as it is there, and so is an install whose
        // applicability could not be decided.
        let user = defs::user_root();
        let (installed, plugin_refusal) = installed_plugins();
        let installed = crate::claude::plugins::for_repository(installed, &repo);
        let plugins = plugin_roots(installed.applied);
        let roots = defs::roots(user.clone(), std::slice::from_ref(&repo), &plugins);
        let mut inv = defs::scan_scopes(&roots);
        for (p, detail) in installed.undecided {
            inv.unreadable.push(defs::ScopeRefusal {
                source: defs::Source::Plugin {
                    name: p.name,
                    path: p.install_path.unwrap_or_default(),
                },
                detail,
            });
        }
        if user.is_none() {
            inv.unreadable.push(defs::ScopeRefusal {
                source: defs::Source::User,
                detail: "~/.claude: no home directory is set".to_string(),
            });
        }
        if let Some(detail) = plugin_refusal {
            inv.unreadable.push(defs::ScopeRefusal {
                source: defs::Source::Plugin {
                    name: String::new(),
                    path: String::new(),
                },
                detail,
            });
        }
        let conn = open_db(&db).ok();
        let scan = crate::claudemd::scan_effective_opt(&repo, home.as_deref());
        let cx = crate::claudemd::advice::Context {
            repo: &repo,
            home: home.as_deref(),
            scan: &scan,
            definitions: Some(&inv),
            conn: conn.as_ref(),
        };
        crate::claudemd::advice::cache::serve(&cx, mode, &crate::clock::now().to_rfc3339())
    })
    .await
    .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn scan_claude_md(repo_path: String) -> Result<crate::claudemd::Scan, String> {
    tauri::async_runtime::spawn_blocking(move || {
        crate::claudemd::scan_repo(std::path::Path::new(&repo_path))
    })
    .await
    .map_err(|e| e.to_string())
}

/// The text of one file, for rendering.
///
/// Read fresh rather than carried in the scan: the scan holds every file
/// in a repository, and shipping all of their contents to the frontend
/// to display one is a lot of bytes crossing the bridge for nothing.
///
/// # Why `spawn_blocking` (#1090)
///
/// `read_to_string` of an arbitrary path is an UNBOUNDED read: nothing
/// here caps the file, and `remote/surface.rs` dispatched this inline, so
/// a large CLAUDE.md held the phone's listener as well as the desktop's
/// runtime. A `stat` is one syscall and stays inline elsewhere in this
/// file; reading a whole file is not, and that is the line
/// `no_sync_command_reaches_a_subprocess_or_a_whole_file` draws.
#[tauri::command]
pub async fn read_claude_md(path: String) -> Result<String, String> {
    // No containment check because there is no write here and no
    // deletion -- this reads a path the user picked from a list the app
    // produced. The risk a containment check guards against elsewhere
    // (`remove_dir_all` on an arbitrary path) does not exist for a read.
    tauri::async_runtime::spawn_blocking(move || {
        std::fs::read_to_string(&path).map_err(|e| format!("could not read {path}: {e}"))
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Remove a worktree, refusing anything not provably safe.
///
/// The safety gate is re-evaluated inside `remove_worktree` rather than
/// trusted from whatever the UI last saw: a scan is a snapshot, and the
/// user may have started editing since.
///
/// Logged with path and branch, so "where did that go?" has an answer.
///
/// Signed in, the gate has a second route (#1440): a row the offline
/// checks refuse as unmerged or unpushed is put to GitHub, fresh, and
/// removed only if a merged pull request contains its HEAD. See
/// `worktrees::github`.
#[tauri::command]
pub async fn remove_worktree(
    client: State<'_, GhClient>,
    repo_path: String,
    worktree_path: String,
) -> Result<(), String> {
    let wt = worktree_path.clone();
    let repo = repo_path.clone();
    let client = client.0.clone();
    let result = tauri::async_runtime::spawn_blocking(move || match client {
        Some(c) => {
            let ask = crate::worktrees::github::blocking_ask(c, repo.clone());
            crate::worktrees::remove_worktree_asking(&repo, &wt, &ask)
        }
        None => crate::worktrees::remove_worktree(&repo, &wt),
    })
    .await
    .map_err(|e| e.to_string())?;

    match &result {
        Ok(()) => log::info!("removed worktree {worktree_path}"),
        Err(e) => log::warn!("refused to remove worktree {worktree_path}: {e}"),
    }
    result
}

/// Fast-forward a checkout to its upstream.
///
/// The FIRST command that writes to a local checkout, so it carries the
/// same care the destructive ones do: it refuses on a dirty tree, it
/// fast-forwards only, and it returns git's own refusal rather than a
/// generic message. `pull_checkout` re-checks the state itself rather
/// than trusting the scan.
#[tauri::command]
pub async fn pull_checkout(path: String) -> Result<String, String> {
    let p = path.clone();
    let result = tauri::async_runtime::spawn_blocking(move || crate::worktrees::pull_checkout(&p))
        .await
        .map_err(|e| e.to_string())?;
    // Whatever the outcome: a refused pull may still have fetched.
    invalidate_classify_passes();

    match &result {
        Ok(_) => log::info!("updated checkout {}", crate::redact::redact(&path)),
        Err(e) => log::warn!(
            "refused to update checkout {}: {e}",
            crate::redact::redact(&path)
        ),
    }
    result
}

/// Refresh one repository's remote refs without moving a branch (#788).
///
/// The counterpart to `pull_checkout`, and the reason it is a separate
/// command rather than a flag on that one: the two answer different
/// questions. `pull_checkout` MOVES the checkout, which is what you want
/// once you know you are behind; this only makes the page's comparison
/// true again, which is what you want before you know anything. Until
/// now the only way to refresh `origin/*` from inside the app was to
/// perform the merge, so finding out whether you were behind required
/// ceasing to be behind.
///
/// Does no rescan of its own. The invalidation that repaints the rows
/// belongs to the frontend hook, which already owns the query keys --
/// emitting a scan from here would race the one the hook triggers and
/// double the work for one click.
#[tauri::command]
pub async fn fetch_refs(path: String) -> Result<String, String> {
    let p = path.clone();
    let result = tauri::async_runtime::spawn_blocking(move || crate::worktrees::fetch_refs(&p))
        .await
        .map_err(|e| e.to_string())?;
    // Whatever the outcome: a fetch that failed part-way may still have
    // moved some refs.
    invalidate_classify_passes();

    match &result {
        Ok(_) => log::info!("fetched refs for {}", crate::redact::redact(&path)),
        Err(e) => log::warn!(
            "could not fetch refs for {}: {e}",
            crate::redact::redact(&path)
        ),
    }
    result
}

/// What "Start work" would run for a ticket (#2045), and whether it may.
///
/// Read-only: it resolves the base, derives the worktree's directory and
/// checks every refusal, and runs nothing that writes. The confirmation
/// renders exactly the argv this returns.
///
/// `repo_path` must be a repository the last scan listed
/// ([`scanned_repo_root`]): the phone can call this, and a caller-supplied
/// path is not a repository the user chose to track.
#[tauri::command]
pub async fn start_work_plan(
    app: AppHandle,
    repo_path: String,
    branch: String,
    mode: crate::worktrees::start::StartMode,
) -> Result<crate::worktrees::start::StartPlan, String> {
    scanned_repo_root(app, &repo_path).await?;
    tauri::async_runtime::spawn_blocking(move || {
        crate::worktrees::start::plan(std::path::Path::new(&repo_path), &branch, mode)
    })
    .await
    .map_err(|e| e.to_string())
}

/// Create the branch, or the worktree on it, that [`start_work_plan`]
/// showed (#2045). `shown` is the argv the confirmation displayed; if the
/// plan made now differs, nothing runs.
///
/// The one command that CREATES a worktree. It deletes nothing and moves
/// no existing ref, and every refusal is re-checked here rather than
/// trusted from the dialog. The worktree's directory is derived on the
/// desktop from the repository, never taken from the caller.
///
/// Moving the ticket to In Progress (#2044) is deliberately not here: this
/// is a git operation, and a failed Jira write must not read as a failed
/// branch. The frontend asks for the transition after this succeeds.
#[tauri::command]
pub async fn start_work(
    app: AppHandle,
    repo_path: String,
    branch: String,
    mode: crate::worktrees::start::StartMode,
    shown: Vec<String>,
) -> Result<crate::worktrees::start::Started, String> {
    scanned_repo_root(app, &repo_path).await?;
    let repo = repo_path.clone();
    let result = tauri::async_runtime::spawn_blocking(move || {
        crate::worktrees::start::start(std::path::Path::new(&repo), &branch, mode, &shown)
    })
    .await
    .map_err(|e| e.to_string())?;
    // A new ref: no pass already running may answer for this repository.
    invalidate_classify_passes();
    match &result {
        Ok(s) => log::info!(
            "started work on a new {} in {}",
            if s.worktree_path.is_some() {
                "worktree"
            } else {
                "branch"
            },
            crate::redact::redact(&repo_path)
        ),
        Err(e) => log::warn!(
            "refused to start work in {}: {e}",
            crate::redact::redact(&repo_path)
        ),
    }
    result
}

/// Delete an orphaned worktree directory.
///
/// Separate from `remove_worktree` because git cannot do it: the
/// repository that owned the checkout is gone, so there is nothing to
/// run `git worktree remove` against. That makes it a plain recursive
/// delete, and `remove_orphan` re-derives orphan status itself rather
/// than trusting this call.
///
/// The scan roots are passed to the backend rather than trusted from the
/// caller, the same rule `remove_artifacts` above states: containment is
/// one of the two things between a bad path and `remove_dir_all` on an
/// arbitrary directory, so the boundary it checks against must come from
/// settings, not from the request. This call used to pass the path alone
/// (#854) -- the one recursive delete in the app with neither a symlink
/// check nor a containment check, reachable from a paired peer.
#[tauri::command]
pub async fn remove_orphan(app: AppHandle, path: String) -> Result<(), String> {
    // An unreadable setting refuses the removal: containment against a
    // guessed `~/code` is not containment against what the user chose.
    let roots = get_worktree_dirs(app).await?;
    let p = path.clone();
    let result =
        tauri::async_runtime::spawn_blocking(move || crate::worktrees::remove_orphan(&p, &roots))
            .await
            .map_err(|e| e.to_string())?;

    match &result {
        Ok(()) => log::info!("removed orphaned worktree {}", crate::redact::redact(&path)),
        Err(e) => log::warn!(
            "refused to remove orphan {}: {e}",
            crate::redact::redact(&path)
        ),
    }
    result
}

/// Directories scanned for git checkouts.
///
/// Defaults to `~/code` when unset, so the app works with no
/// configuration on a machine that follows that convention -- and says
/// what it scanned rather than silently finding nothing.
///
/// An `Err` when the setting could not be read (#1956). This used to fold
/// a database that would not open, a query that failed and a value that
/// would not decode into "the user configured `~/code`", so a busy
/// database silently scanned -- and cached, and offered for deletion
/// containment -- a folder nobody chose. Only an UNSET (or emptied)
/// setting means the default.
#[tauri::command]
pub async fn get_worktree_dirs(app: AppHandle) -> Result<Vec<String>, String> {
    // Off the main thread (#1959): the read can wait out busy_timeout.
    let db = db_path(&app);
    off_main_thread(move || worktree_dirs_at(&db)).await
}

fn worktree_dirs_at(db: &std::path::Path) -> Result<Vec<String>, String> {
    let conn = open_db(db).map_err(settings_database_error)?;
    read_worktree_dirs(&conn)
}

fn settings_database_error(e: impl std::fmt::Display) -> String {
    format!("could not open the settings database: {e}")
}

fn read_worktree_dirs(conn: &rusqlite::Connection) -> Result<Vec<String>, String> {
    match settings::get_strict::<Vec<String>>(conn, settings::keys::WORKTREE_DIRS) {
        Ok(Some(dirs)) if !dirs.is_empty() => Ok(dirs),
        Ok(_) => Ok(default_worktree_dirs()),
        Err(e) => Err(format!("could not read the scan folders setting: {e}")),
    }
}

fn read_discovery_exclusions(conn: &rusqlite::Connection) -> Result<Vec<String>, String> {
    settings::get_strict(conn, settings::keys::DISCOVERY_EXCLUSIONS)
        .map(|value| value.unwrap_or_default())
        .map_err(|e| format!("could not read the discovery exclusions setting: {e}"))
}

/// The roots and exclusions every discovery walker scans (#1949, #1956).
///
/// The two settings fail differently on purpose. Roots that could not be
/// read are an `Err`: there is no honest set to scan. Exclusions that
/// could not be read are NOT -- the roots are real, and scanning them
/// without exclusions can only visit more -- so the scan runs and says so
/// (`DiscoveryScope::exclusions_unread`), rather than the page failing
/// over a filter.
async fn discovery_scope(app: &AppHandle) -> Result<crate::worktrees::DiscoveryScope, String> {
    // Off the main thread (#1959), like every other settings read.
    let db = db_path(app);
    off_main_thread(move || discovery_scope_at(&db)).await
}

fn discovery_scope_at(db: &std::path::Path) -> Result<crate::worktrees::DiscoveryScope, String> {
    let conn = open_db(db).map_err(settings_database_error)?;
    let roots = read_worktree_dirs(&conn)?;
    let (exclusions, exclusions_unread) = match read_discovery_exclusions(&conn) {
        Ok(exclusions) => (exclusions, None),
        Err(e) => {
            log::warn!("discovery: {e}; scanning without exclusions");
            (Vec::new(), Some(e))
        }
    };
    Ok(crate::worktrees::DiscoveryScope {
        roots,
        exclusions,
        exclusions_unread,
    })
}

/// Capture policy in the cache identity so an old in-flight scan cannot
/// overwrite the snapshot used after exclusions change.
///
/// A scope whose exclusions could not be read keys on the roots alone,
/// which is exactly what its scan covered.
fn discovery_cache_scope(scope: &crate::worktrees::DiscoveryScope) -> Vec<String> {
    discovery_cache_key(&scope.roots, &scope.exclusions)
}

fn discovery_cache_key(dirs: &[String], exclusions: &[String]) -> Vec<String> {
    let mut scope = dirs.to_vec();
    if !exclusions.is_empty() {
        let mut sorted = exclusions.to_vec();
        sorted.sort();
        sorted.dedup();
        scope.push(format!(
            "discovery-exclusions:{}",
            serde_json::to_string(&sorted).expect("string list")
        ));
    }
    scope
}

#[tauri::command]
pub async fn get_discovery_exclusions(app: AppHandle) -> Result<Vec<String>, String> {
    // Off the main thread (#1959).
    let db = db_path(&app);
    off_main_thread(move || {
        let conn = open_db(&db).map_err(settings_database_error)?;
        read_discovery_exclusions(&conn)
    })
    .await
}

fn validate_discovery_exclusions(paths: Vec<String>) -> Result<Vec<String>, String> {
    let mut result = Vec::new();
    for path in paths {
        let path = expand_tilde(path.trim());
        if path.is_empty() {
            continue;
        }
        let path = std::path::Path::new(&path);
        if !path.is_absolute()
            || path
                .components()
                .any(|c| matches!(c, std::path::Component::ParentDir))
        {
            return Err("Use an absolute folder path without '..' for discovery exclusions".into());
        }
        // Keep the user's spelling (including missing paths). Alias matching
        // is resolved by the scanner, so recreation remains excluded.
        result.push(
            path.components()
                .collect::<std::path::PathBuf>()
                .to_string_lossy()
                .into_owned(),
        );
    }
    result.sort();
    result.dedup();
    Ok(result)
}

#[tauri::command]
pub async fn set_discovery_exclusions(
    app: AppHandle,
    paths: Vec<String>,
) -> Result<Vec<String>, String> {
    off_main_thread(move || set_discovery_exclusions_blocking(app, paths)).await
}

/// [`set_discovery_exclusions`]'s work, on the caller's thread (#1959).
fn set_discovery_exclusions_blocking(
    app: AppHandle,
    paths: Vec<String>,
) -> Result<Vec<String>, String> {
    let paths = validate_discovery_exclusions(paths)?;
    let conn = open_db(&db_path(&app)).map_err(|e| e.to_string())?;
    settings::set(&conn, settings::keys::DISCOVERY_EXCLUSIONS, &paths)
        .map_err(|e| e.to_string())?;
    // The worktrees scan cache is keyed on roots AND exclusions, so a
    // changed exclusion set already misses; this drops the rows keyed on
    // the old policy, exactly as `set_worktree_dirs` does for the roots
    // (#1950). Best-effort for the same reason as there -- including when
    // the roots cannot be read: the setting the user changed is saved,
    // and an unknown root set is a reason not to tidy, not to fail.
    match read_worktree_dirs(&conn) {
        Ok(dirs) => {
            if let Err(e) = crate::store::scans::retain_only(
                &conn,
                &scan_key(&dirs),
                &scan_key(&discovery_cache_key(&dirs, &paths)),
            ) {
                log::warn!("scan cache: could not drop entries for the previous exclusions: {e}");
            }
        }
        Err(e) => log::warn!("scan cache: not tidied after an exclusions change: {e}"),
    }
    Ok(paths)
}

/// `~/code` if it exists, else nothing.
///
/// Returning a path that does not exist would make the worktrees view
/// report "no repos found" for a directory the user never chose.
pub fn default_worktree_dirs() -> Vec<String> {
    crate::auth::home_dir()
        .map(|h| h.join("code"))
        .filter(|p| p.is_dir())
        .map(|p| vec![p.to_string_lossy().into_owned()])
        .unwrap_or_default()
}

/// Replace the scanned directories.
///
/// Non-existent paths are rejected rather than stored: a typo should fail
/// visibly here, not silently produce an empty worktrees view later.
#[tauri::command]
/// Build history: what was built, how long it took, and how much came
/// from cache.
///
/// The context and revision ARE resolved here, in parallel.
///
/// They were not, and that was a silent bug: `parse_history` hardcodes
/// `context: None, revision: None`, and `enrich` -- the only thing that
/// fills them -- was called from exactly one place, an `#[ignore]`d
/// test. `buildForImage` filters on `b.revision &&`, so with revision
/// always null the build fold in the expanded image row NEVER rendered.
/// The tests passed because the fixture injects a synthetic revision.
///
/// So the "half that mattered" kept from the retired Builds page (#365)
/// was never actually delivered, which is why the Docker surface reads
/// as having little to say.
///
/// Parallel because `inspect` is a subprocess: MEASURED at ~2s per
/// record serially, which blew a two-minute timeout across fifty
/// records. Eight workers mirrors `CLASSIFY_WORKERS` in the worktree
/// scanner, whose author measured 12 and 16 as REGRESSIONS -- the number
/// is empirical, not a core count.
///
/// BLOCKING work, so it goes to a blocking thread. Every command in this
/// module used to be a plain `fn`, which runs on the async runtime's
/// worker and stalls it -- clicking Docker in the menu froze the WHOLE
/// UI for seconds, not just this view (#496). `list_branches` already
/// had the right shape; these did not.
pub async fn docker_builds() -> Result<Vec<crate::docker::Build>, String> {
    tauri::async_runtime::spawn_blocking(docker_builds_blocking)
        .await
        .map_err(|e| e.to_string())?
}

fn docker_builds_blocking() -> Result<Vec<crate::docker::Build>, String> {
    const ENRICH_WORKERS: usize = 8;

    let mut builds = crate::docker::docker(&["buildx", "history", "ls", "--format", "{{json .}}"])
        .map(|out| crate::docker::parse_history(&out))?;

    let chunk = builds.len().div_ceil(ENRICH_WORKERS).max(1);
    std::thread::scope(|scope| {
        for part in builds.chunks_mut(chunk) {
            scope.spawn(move || {
                for b in part {
                    crate::docker::enrich(b);
                }
            });
        }
    });

    Ok(builds)
}

#[tauri::command]
/// Whether Docker can be talked to.
///
/// A stopped daemon is a state, not an error: reporting it as a failure
/// -- or as an empty image list -- would say the machine is clean when
/// the truth is that we could not ask.
pub async fn docker_state() -> crate::docker::DockerState {
    // See `docker_builds`: a plain `fn` here blocks the async runtime.
    tauri::async_runtime::spawn_blocking(crate::docker::state)
        .await
        // A join failure means we could not ASK, which is precisely
        // what `Unknown` means -- never `NotRunning`, which would tell
        // the user to start a daemon that may well be running.
        .unwrap_or_else(|e| crate::docker::DockerState::Unknown(e.to_string()))
}

#[tauri::command]
/// Images with provenance and in-use resolved.
///
/// Resolved against the same directories the worktrees view scans, so a
/// machine configured once works for both.
pub async fn docker_images(app: AppHandle) -> Result<Vec<crate::docker::Image>, String> {
    let scope = discovery_scope(&app).await?;
    // The heaviest of these: `scan_dirs_fast` is the same full worktree
    // expansion the Worktrees view pays ~2.6s for, and `classify` then
    // runs git per repository on top of it. Blocking the runtime on
    // that is what froze the app on every switch to this view.
    tauri::async_runtime::spawn_blocking(move || docker_images_blocking(scope))
        .await
        .map_err(|e| e.to_string())?
}

fn docker_images_blocking(
    scope: crate::worktrees::DiscoveryScope,
) -> Result<Vec<crate::docker::Image>, String> {
    // EXPANDED into repositories, not passed as scan roots.
    //
    // `classify` resolves a SHA-shaped image tag by running git in each
    // path it is given, so handing it `~/code` asked git about a
    // directory that is not a repository -- every lookup failed, no
    // image resolved an origin, and the whole Docker page's provenance
    // was silently empty. MEASURED on a real machine: 0 of 24 images
    // resolved an origin with the roots, against 20 of 26 with the
    // repositories.
    //
    // `scan_dirs_fast` is the same expansion the Worktrees view uses,
    // which is why that view worked and this one did not.
    //
    // The REPORTING form, and the report is logged rather than returned
    // (#951). This command's payload is `Vec<Image>` and an unreadable
    // repository is not a property of any image in it, so there is
    // nowhere honest to put the shortfall -- but losing it silently is
    // the bug being fixed, not a lesser version of it. What it costs here
    // is bounded and worth naming: a repository the walk could not read
    // is a repository `classify` never gets to ask about, so an image
    // built there resolves no origin and its provenance column reads
    // blank -- the SAME failure, measured at 0-of-24 versus 20-of-26,
    // that the expansion above exists to fix. A warning naming the paths
    // is what turns "provenance is missing for some images" from a
    // mystery into a lookup.
    //
    // Not escalated to an `Err`: the images that DID resolve are real,
    // and blanking the Docker page because one directory in `~/code` was
    // unreadable is the trade `ArtifactsPage` explicitly refuses.
    let scan = scope.scan();
    if scan.is_partial() {
        log::warn!(
            "docker: {} scan {} could not be read, so image provenance may be \
             incomplete: {}",
            scan.unreadable.len(),
            if scan.unreadable.len() == 1 {
                "path"
            } else {
                "paths"
            },
            scan.unreadable.join("; ")
        );
    }
    let repos: Vec<std::path::PathBuf> = scan
        .repos
        .into_iter()
        .map(|r| std::path::PathBuf::from(r.path))
        .collect();
    crate::docker::classify(&repos)
}

#[tauri::command]
/// Where the disk actually went. Images are only part of it.
pub async fn docker_disk_usage() -> Result<crate::docker::DiskUsage, String> {
    // See `docker_builds`.
    tauri::async_runtime::spawn_blocking(|| {
        crate::docker::docker(&["system", "df"]).map(|out| crate::docker::disk_usage(&out))
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
/// Remove images by ID, reporting each independently.
///
/// In-use is re-checked per image at removal time, not trusted from the
/// listing: a container may have started since.
///
/// Off the main thread, like every `docker_*` command: a plain `fn` here is
/// the whole window frozen for as long as Docker takes, per image (#2118).
pub async fn docker_remove_images(
    ids: Vec<String>,
) -> Result<Vec<crate::docker::RemovalOutcome>, String> {
    let outcomes = tauri::async_runtime::spawn_blocking(move || crate::docker::remove_images(&ids))
        .await
        .map_err(|e| e.to_string())?;
    let failed = outcomes.iter().filter(|o| o.error.is_some()).count();
    log::info!(
        "docker: removed {} of {} images",
        outcomes.len() - failed,
        outcomes.len()
    );
    Ok(outcomes)
}

#[tauri::command]
/// Volumes attached to nothing.
///
/// `spawn_blocking` for the reason `docker_builds` gives (#496, #1090):
/// this runs two `docker` subprocesses, and `docker/reclaim.rs` measures
/// `system df -v` at 1.94 s cold. Inline that is a worker held for two
/// seconds -- or for the full 20 s `CALL_TIMEOUT` with the daemon
/// mid-restart -- and the whole UI freezes, not just the Docker page.
///
/// `remote/surface.rs` already wrapped this arm for the phone, citing
/// #496 in as many words. The desktop path did not, and that asymmetry is
/// what proved this was a live defect rather than a theoretical one.
pub async fn docker_dangling_volumes() -> Result<Vec<crate::docker::DanglingVolume>, String> {
    tauri::async_runtime::spawn_blocking(crate::docker::dangling_volumes)
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
/// Remove one volume. Never bulk: a wrongly deleted volume costs data,
/// where a wrongly deleted image costs a rebuild.
pub async fn docker_remove_volume(name: String) -> Result<(), String> {
    log::warn!("docker: removing volume {}", crate::redact::redact(&name));
    tauri::async_runtime::spawn_blocking(move || crate::docker::remove_volume(&name))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
/// Clear build cache, returning what was actually freed.
pub async fn docker_prune_cache(until: Option<String>) -> Result<u64, String> {
    let freed = tauri::async_runtime::spawn_blocking(move || {
        crate::docker::prune_build_cache(until.as_deref())
    })
    .await
    .map_err(|e| e.to_string())??;
    log::info!("docker: build cache prune freed {freed} bytes");
    Ok(freed)
}

#[tauri::command]
/// Containers a restart would stop, so the confirmation can name them.
///
/// `spawn_blocking` for the same reason as `docker_dangling_volumes`
/// above (#1090): it shells out to the daemon, and a daemon that is not
/// answering holds the caller for `CALL_TIMEOUT`. This one fires behind a
/// confirmation dialog, which is precisely when a frozen UI is least
/// explicable.
pub async fn docker_running_containers() -> Result<Vec<String>, String> {
    tauri::async_runtime::spawn_blocking(crate::docker::running_containers)
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
/// Restart the Docker engine.
pub async fn docker_restart() -> Result<(), String> {
    log::warn!("docker: restarting the engine");
    tauri::async_runtime::spawn_blocking(crate::docker::restart_engine)
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
/// Start a stopped engine.
pub async fn docker_start() -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(crate::docker::start_engine)
        .await
        .map_err(|e| e.to_string())?
}

/// One `worktree-removal-progress` frame: the `done`th of `total`
/// removals has finished, and whether it removed the worktree.
///
/// # Which row, without a path (#1544)
///
/// The list used to change only when the whole batch returned, so a
/// hundred-row removal showed an unchanged list for 30 seconds. Saying
/// which row went needs a join key, and the obvious one -- the path --
/// is exactly what this event must not carry: it is on the remote
/// allowlist and forwarded to the phone, and a progress event is not a
/// place to leak what the user is working on.
///
/// So the key is the INDEX. `remove_worktrees_with_progress` reports in
/// the order of the paths it was given, so frame `done` is
/// `worktree_paths[done - 1]` -- a list the calling webview already
/// holds, because it sent it. A local-only Tauri `Channel` was the other
/// option and was rejected: removal is offered on the phone
/// (`remove_worktrees` is dispatched remotely), and a `Channel` cannot
/// cross the remote transport, so the phone would have kept the bug.
///
/// `run` is the caller's own token, echoed back unchanged. The event is
/// app-global and two removals can overlap -- one from the desktop, one
/// from the phone -- and an index is meaningless against the other
/// run's list: mapped there, it would drop a row that is still on disk.
/// A number, never a string, so it cannot carry anything but a number.
/// `None` for a caller that sent none; such a frame names no run, and a
/// listener must not map it onto its own.
#[derive(serde::Serialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct WorktreeRemovalFrame {
    pub run: Option<u64>,
    pub done: usize,
    pub total: usize,
    pub removed: bool,
}

impl WorktreeRemovalFrame {
    /// The frame for one finished removal. The ONLY place a frame is
    /// built, and it takes the outcome whole so that what reaches the
    /// wire is decided here: a boolean, never the path or the reason.
    pub fn of(
        run: Option<u64>,
        done: usize,
        total: usize,
        outcome: &crate::worktrees::RemovalOutcome,
    ) -> Self {
        Self {
            run,
            done,
            total,
            removed: outcome.error.is_none(),
        }
    }
}

#[tauri::command]
/// Remove several worktrees, reporting each one's outcome.
///
/// The per-worktree safety gate is unchanged: this is N safe deletions,
/// not one bulk deletion. Each is re-checked at delete time, so a
/// worktree that went dirty since the scan is refused while the rest
/// proceed.
///
/// `run_id` is echoed on every [`WorktreeRemovalFrame`] so the caller
/// can tell its own frames from another run's.
pub async fn remove_worktrees(
    app: AppHandle,
    repo_path: String,
    worktree_paths: Vec<String>,
    run_id: Option<u64>,
) -> Result<Vec<crate::worktrees::RemovalOutcome>, String> {
    // `spawn_blocking`, unlike the previous version. Removal is
    // sequential git plumbing at a few hundred milliseconds each, so
    // ~100 worktrees blocked the async runtime for about 30 seconds --
    // which also stalled the poll loop and every other command. The
    // single-worktree command already did this; the bulk one, which
    // blocks far longer, did not.
    // The same second route `remove_worktree` has (#1440), asked only for
    // rows the offline gate refuses as unmerged or unpushed.
    let client = app.state::<GhClient>().0.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let ask = client.map(|c| {
            crate::worktrees::github::blocking_ask_many(
                c,
                repo_path.clone(),
                worktree_paths.clone(),
            )
        });
        let ask_ref = ask.as_ref().map(|a| a as crate::worktrees::github::Ask<'_>);
        let outcomes = crate::worktrees::remove_worktrees_with_progress(
            &repo_path,
            &worktree_paths,
            ask_ref,
            |done, total, outcome| {
                // Counts and a flag -- never paths. A progress event is
                // not a place to leak what the user is working on.
                let frame = WorktreeRemovalFrame::of(run_id, done, total, outcome);
                let _ = app.emit("worktree-removal-progress", frame);
            },
        );
        let failed = outcomes.iter().filter(|o| o.error.is_some()).count();
        log::info!(
            "bulk removal: {} of {} removed",
            outcomes.len() - failed,
            outcomes.len()
        );
        outcomes
    })
    .await
    .map_err(|e| format!("bulk removal failed to run: {e}"))
}

#[tauri::command]
/// Remove a worktree the safety gate refuses.
///
/// Reached only from a confirmation the user opened after reading an
/// assessment of this specific worktree. The flag is not a convenience:
/// it is the record that a human looked at what would be lost.
pub async fn remove_worktree_forced(
    app: AppHandle,
    repo_path: String,
    worktree_path: String,
) -> Result<(), String> {
    // Off the runtime, like its siblings: this is git plus deleting a whole
    // checkout, and inline it held a worker for all of it (#2118).
    let path = worktree_path.clone();
    tauri::async_runtime::spawn_blocking(move || {
        crate::worktrees::remove_worktree_forced(&repo_path, &path)
    })
    .await
    .map_err(|e| format!("removal failed to run: {e}"))??;
    // Drop the mark: the worktree is gone, so keeping it would leave a
    // stale entry that outlives the thing it described.
    // A refused database is "do not write", not "no data" (#1143). The
    // mark is left in place deliberately: a stale entry is recoverable,
    // and writing to a schema this build does not understand is not.
    match open_db(&db_path(&app)) {
        Err(e) if e.forbids_writing() => {
            log::warn!("not dropping the assessment mark: {e}");
        }
        Err(_) => {}
        Ok(conn) => {
            // Strict (#1960): an unreadable map is left alone, not
            // replaced by an empty one.
            if let Err(e) = set_assessed(&conn, &worktree_path, None) {
                log::warn!("not dropping the assessment mark: {e}");
            }
        }
    }
    log::warn!("{worktree_path} removed past the safety gate");
    Ok(())
}

#[tauri::command]
/// Remove a worktree whose only obstacle is uncommitted edits, after the
/// user confirmed exactly which paths those are (#2114).
///
/// `confirmed_paths` is the list the confirmation showed. The gate in
/// `worktrees::remove_worktree_discarding` compares it with what `git
/// status` says NOW and refuses on any difference, and re-proves the
/// verdict beneath the edits fresh, asking GitHub fresh when signed in --
/// the same second route `remove_worktree` has (#1440). It never skips the
/// gate the way `remove_worktree_forced` does.
///
/// Drops the assessment mark like the forced removal does, for the same
/// reason: the worktree is gone, and a mark that outlives it describes
/// nothing.
///
/// `spawn_blocking`: a status, a merge check, and possibly a GitHub round
/// trip, then the removal.
pub async fn remove_worktree_discarding(
    app: AppHandle,
    repo_path: String,
    worktree_path: String,
    confirmed_paths: Vec<String>,
) -> Result<(), String> {
    let client = app.state::<GhClient>().0.clone();
    let repo = repo_path.clone();
    let wt = worktree_path.clone();
    let result = tauri::async_runtime::spawn_blocking(move || {
        let ask = client.map(|c| crate::worktrees::github::blocking_ask(c, repo.clone()));
        let ask_ref = ask.as_ref().map(|a| a as crate::worktrees::github::Ask<'_>);
        crate::worktrees::remove_worktree_discarding(&repo, &wt, &confirmed_paths, ask_ref)
    })
    .await
    .map_err(|e| format!("removal failed to run: {e}"))?;
    match &result {
        Ok(()) => log::warn!("{worktree_path} removed with its uncommitted changes"),
        Err(e) => log::warn!("refused to discard and remove {worktree_path}: {e}"),
    }
    result?;
    match open_db(&db_path(&app)) {
        Err(e) if e.forbids_writing() => {
            log::warn!("not dropping the assessment mark: {e}");
        }
        Err(_) => {}
        Ok(conn) => {
            if let Err(e) = set_assessed(&conn, &worktree_path, None) {
                log::warn!("not dropping the assessment mark: {e}");
            }
        }
    }
    Ok(())
}

#[tauri::command]
/// Clear a worktree's lock (#775).
///
/// Reached only from a confirmation that names the holder, the age, and
/// what the worktree would be underneath -- the reading #753 wanted
/// before anyone clears a claim, which is why it declined a bare
/// button.
///
/// Removes NOTHING. It clears a guard, and the safety gate is untouched
/// by it: the worktree is re-classified afterwards and is removable
/// only if it earns that on its own. Logged at `info` rather than
/// `warn` for the same reason -- this is a reversible operation, and
/// reserving `warn` for the unrecoverable one keeps that signal worth
/// reading.
///
/// `spawn_blocking`: two git calls, one of which lists every worktree
/// in the repository.
pub async fn unlock_worktree(repo_path: String, worktree_path: String) -> Result<(), String> {
    let repo = repo_path.clone();
    let wt = worktree_path.clone();
    tauri::async_runtime::spawn_blocking(move || crate::worktrees::unlock_worktree(&repo, &wt))
        .await
        .map_err(|e| format!("unlock failed to run: {e}"))??;
    log::info!("{worktree_path} unlocked");
    Ok(())
}

#[tauri::command]
/// Clear a repository's stale worktree registrations (#793).
///
/// Takes no worktree path, and that is the whole shape of the thing:
/// `git worktree prune` is repo-wide, so a per-row command would have
/// promised a scope git does not offer. The UI matches it with one
/// header affordance carrying the count.
///
/// No confirmation dialog behind it, unlike every other cleanup command
/// here. There is nothing to confirm: each registration it clears
/// describes a directory git has already reported gone, so there is no
/// tree to lose work from and no branch or commit is touched. A dialog
/// asking "are you sure?" about an operation with no recoverable loss
/// teaches the user to click through the dialogs that do matter.
///
/// Logged at `info` rather than `warn` for the same reason
/// `unlock_worktree` is: `warn` is reserved here for the unrecoverable
/// action, and spending it on bookkeeping makes that signal worth less.
/// The COUNT is logged, because "pruned 0" and "pruned 12" are different
/// events on a support log and a bare "pruned" is neither.
///
/// `spawn_blocking`: three git calls, two of which list every worktree
/// in the repository -- ~150 on a real one.
pub async fn prune_worktrees(repo_path: String) -> Result<u64, String> {
    let repo = repo_path.clone();
    let cleared =
        tauri::async_runtime::spawn_blocking(move || crate::worktrees::prune_worktrees(&repo))
            .await
            .map_err(|e| format!("prune failed to run: {e}"))??;
    log::info!(
        "{}: pruned {cleared} stale worktree registration(s)",
        crate::redact::redact(&repo_path)
    );
    Ok(cleared)
}

/// Everything the app already knows about one worktree's unmerged work.
///
/// `claudify_command` has always computed this whole struct and then
/// discarded all of it except a shell string -- so the app could say
/// "+240/-18 across 11 files, 4 commits ahead, last touched 3 weeks
/// ago" and instead asked the user to leave, paste a command into a
/// terminal, and wait for an agent to rediscover it.
///
/// `canClaudify` counts 124 of 268 worktrees in that state, which is the
/// largest single group. Claude Code stays for the genuine judgment
/// calls; these numbers triage the easy majority first.
///
/// `spawn_blocking`: several git calls per worktree, and it is opened
/// per row rather than per scan.
#[tauri::command]
pub async fn assess_worktree(
    repo_path: String,
    worktree_path: String,
    branch: String,
) -> Result<crate::worktrees::Assessment, String> {
    tauri::async_runtime::spawn_blocking(move || {
        crate::worktrees::assess(&repo_path, &worktree_path, &branch)
    })
    .await
    .map_err(|e| format!("could not assess this worktree: {e}"))
}

#[tauri::command]
/// The shell command that hands a worktree to Claude Code.
///
/// Returns text for the clipboard rather than spawning anything.
/// GUESSING a terminal is not portable: macOS has no default-terminal
/// concept at all (no LaunchServices handler exists, so a machine with
/// both Terminal.app and iTerm gives no way to know which the user
/// wants), and on Linux `x-terminal-emulator` is Debian-only while
/// `gio open` on a shell script opens an editor. The clipboard works
/// identically everywhere and lands the user in their OWN shell.
///
/// That argument survives #1126, which added [`claude_launch_worktree`]:
/// it rules out guessing, not asking. With `terminal_command` unset --
/// the default -- this is still the only route, and nothing is spawned.
/// What changed is that a user who tells the app which terminal they
/// use gets it opened; this function is unchanged and builds the same
/// string either way.
///
/// It also sidesteps PATH: `claude` lives in `~/.local/bin`, outside a
/// GUI app's PATH, but the pasted command runs in a login shell where it
/// resolves fine.
pub fn claudify_command(
    repo_path: String,
    worktree_path: String,
    branch: String,
) -> ClaudifyCommand {
    let facts = crate::worktrees::assess(&repo_path, &worktree_path, &branch);
    // Fall back to the bare name: the command is going to a login shell,
    // which resolves it even when this process could not.
    let claude = crate::auth::find_claude();
    let installed = claude.is_some();
    let bin = claude
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|| "claude".to_string());

    // NOTE: copying the command deliberately does NOT record an
    // assessment.
    //
    // It used to. The mark gates "Remove anyway…", and `commands.rs`
    // describes that flag as "the record that a human looked at what
    // would be lost" -- but copying a prompt is the START of an
    // assessment, not the end of one. Marking here armed a force-remove
    // button on a worktree nobody had actually read a verdict for, and
    // it did so seconds later when the query refetched, swapping a
    // narrow "Claudify" for a wide "Remove anyway…" and re-flowing every
    // column in the table.
    //
    // `mark_assessed` is what records it, called once the user says they
    // have read the result.

    ClaudifyCommand {
        command: facts.command(&bin),
        claude_installed: installed,
    }
}

/// Open the configured terminal on an already-built command (#1126).
///
/// Shared by [`claude_launch_worktree`] and [`claude_launch_session`],
/// which differ only in where the command string comes from. Neither
/// builds one: `claudify_command` and `sessions::resume_command` are
/// reused verbatim, caveats and shell-quoting included, so the line that
/// runs is the same line the clipboard would have carried.
///
/// # Why `spawn_blocking`
///
/// `Command::spawn` is a real subprocess, and
/// `no_sync_command_reaches_a_subprocess_or_a_whole_file` forbids one on
/// a sync command for the freeze it causes (#1090). `spawn` does not
/// wait for the child -- a terminal lives as long as the user keeps it
/// open -- but it still forks, and `remote/surface.rs` would dispatch a
/// sync command inline on the HTTP listener.
///
/// # The terms are spliced here, not built here (#1214)
///
/// `terms` arrives as two TOKENS which
/// [`crate::claude::terms::Terms::parse`] has already turned into a
/// closed enum -- so the flag words added to `command` are `&'static
/// str`s compiled into this binary, and no caller-supplied text reaches
/// the line. That is the same rule as the paragraph above, one level
/// down: neither the command nor now the flags are text the caller
/// chose.
async fn launch_in_terminal(
    app: &AppHandle,
    command: String,
    terms: crate::claude::terms::Terms,
    cwd: Option<String>,
) -> Result<(), String> {
    let template = read_ui_prefs(app).terminal_command;
    let command = terms.splice(&command);
    tauri::async_runtime::spawn_blocking(move || {
        crate::claude::launch::launch(&template, &command, cwd.as_deref())
            .map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| format!("terminal launch did not run: {e}"))?
}

/// The tokens the frontend may choose from, and how to describe them.
///
/// Served rather than hardcoded in TypeScript, which is the point of
/// #1214's closed vocabulary: the list the UI renders and the list Rust
/// accepts are the SAME list, so a frontend cannot offer a button whose
/// value the backend refuses. `claude_launch_terms` below returns it.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LaunchTermOptions {
    /// Model tokens, in the order to list them.
    pub models: Vec<String>,
    /// Permission-mode tokens, in increasing order of autonomy.
    pub permission_modes: Vec<String>,
    /// The subset of `permission_modes` that act without asking, so the
    /// UI can warn about exactly those without a second copy of the
    /// judgment.
    pub unattended: Vec<String>,
}

#[tauri::command]
/// What terms a session can be started on (#1214).
///
/// `Class::Read`: a list of tokens with no side effect. It is NOT
/// `Class::Local` even though the launch buttons are -- the phone
/// showing what the desktop would offer is harmless, and classing a
/// constant list as Local would make the desktop refuse to forward a
/// read that cannot do anything.
pub fn claude_launch_terms() -> LaunchTermOptions {
    use crate::claude::terms::{Model, PermissionMode};
    LaunchTermOptions {
        models: Model::ALL.iter().map(|m| m.token().to_string()).collect(),
        permission_modes: PermissionMode::ALL
            .iter()
            .map(|m| m.token().to_string())
            .collect(),
        unattended: PermissionMode::ALL
            .iter()
            .filter(|m| m.is_unattended())
            .map(|m| m.token().to_string())
            .collect(),
    }
}

/// The exact argv a launch would spawn, for the user to read first.
///
/// `program` and `args` are the pair `Command::new(program).args(args)`
/// receives -- not a rendered sentence. The UI joins them for display;
/// keeping them apart here is what makes "which word is one argument"
/// visible at all, which is the question a shell-injection worry is
/// actually asking.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LaunchPreview {
    pub program: String,
    pub args: Vec<String>,
}

/// Build the preview, or say why there would be no launch.
///
/// Shared by the two preview commands for the same reason
/// `launch_in_terminal` is shared: they differ only in where the built
/// command comes from.
fn preview_in_terminal(
    app: &AppHandle,
    command: &str,
    terms: crate::claude::terms::Terms,
) -> Result<LaunchPreview, String> {
    let template = read_ui_prefs(app).terminal_command;
    let (program, args) = terms
        .preview(&template, command)
        .map_err(|e| e.to_string())?;
    Ok(LaunchPreview { program, args })
}

#[tauri::command]
/// Open the configured terminal on the Claudify command for a worktree.
///
/// `Class::Local`: it opens a window on THIS machine, which is the
/// stated test for that class -- the phone cannot act on a terminal
/// that appeared on a Mac it cannot see.
///
/// The command is rebuilt here rather than passed in from the frontend.
/// Accepting a command string from the caller would make this "run
/// whatever you are given in a terminal", which is a different and much
/// larger capability than "open the button the user just pressed"; a
/// paired phone is already refused by the class, but the remote surface
/// is not the only thing that could ever call it.
///
/// # The terms (#1214)
///
/// `model` and `permission_mode` are TOKENS, not flags. They are looked
/// up in a closed enum before anything is built, and an unrecognised one
/// is refused here rather than forwarded -- so the widened signature
/// does not widen the capability: the caller still chooses only from a
/// list this binary compiled in. `None` on either means "say nothing",
/// which is byte-for-byte what this command did before.
pub async fn claude_launch_worktree(
    app: AppHandle,
    repo_path: String,
    worktree_path: String,
    branch: String,
    model: Option<String>,
    permission_mode: Option<String>,
) -> Result<(), String> {
    // FIRST, before any work: a term we do not recognise means the
    // caller asked for a session we cannot promise, and building the
    // command before finding that out only makes the refusal slower.
    let terms = crate::claude::terms::Terms::parse(model.as_deref(), permission_mode.as_deref())
        .map_err(|e| e.to_string())?;
    let built = {
        let repo = repo_path.clone();
        let wt = worktree_path.clone();
        tauri::async_runtime::spawn_blocking(move || claudify_command(repo, wt, branch))
            .await
            .map_err(|e| format!("could not build the command: {e}"))?
    };
    // The worktree path IS the directory the command cds into, so the
    // gone-directory refusal in `launch` covers a worktree removed
    // since the page was rendered.
    launch_in_terminal(&app, built.command, terms, Some(worktree_path)).await
}

#[tauri::command]
/// The exact argv `claude_launch_worktree` would spawn (#1214).
///
/// `Class::Local`, like the launch it describes: it reads the terminal
/// template, which is a property of the desktop, and describes a window
/// that would open there. Showing a phone the argv of a launch it can
/// never perform is an invitation to a button that always errors, which
/// is what that class exists to prevent.
///
/// This exists because a spawn path takes away the thing the clipboard
/// path gave for free. Copying let the user read the line before running
/// it; a button does not, and `LaunchError::CwdMissing` already states
/// the rule that follows -- spawning on someone's behalf has to be
/// stricter, because they are not reading the line before it runs.
///
/// `spawn_blocking` because `claudify_command` runs several `git`
/// subprocesses per call.
pub async fn claude_launch_worktree_preview(
    app: AppHandle,
    repo_path: String,
    worktree_path: String,
    branch: String,
    model: Option<String>,
    permission_mode: Option<String>,
) -> Result<LaunchPreview, String> {
    let terms = crate::claude::terms::Terms::parse(model.as_deref(), permission_mode.as_deref())
        .map_err(|e| e.to_string())?;
    let built = tauri::async_runtime::spawn_blocking(move || {
        claudify_command(repo_path, worktree_path, branch)
    })
    .await
    .map_err(|e| format!("could not build the command: {e}"))?;
    preview_in_terminal(&app, &built.command, terms)
}

#[tauri::command]
/// Open the configured terminal on the resume command for a session.
///
/// `Class::Local`, for the reason [`claude_launch_worktree`] states.
///
/// `cwd` is passed to the launcher ONLY when the command is anchored --
/// that is, when `resume_command` decided the directory is there and
/// emitted a `cd`. An unanchored command carries a caveat saying it will
/// resume wherever it runs, and refusing to launch it for a missing
/// directory would refuse the very case the caveat exists to describe.
///
/// `model` and `permission_mode` are tokens refused before anything is
/// built, exactly as in [`claude_launch_worktree`].
pub async fn claude_launch_session(
    app: AppHandle,
    session_id: String,
    cwd: Option<String>,
    model: Option<String>,
    permission_mode: Option<String>,
) -> Result<(), String> {
    let terms = crate::claude::terms::Terms::parse(model.as_deref(), permission_mode.as_deref())
        .map_err(|e| e.to_string())?;
    let state = {
        let c = cwd.clone();
        tauri::async_runtime::spawn_blocking(move || {
            crate::claude::sessions::check_cwd(c.as_deref())
        })
        .await
        .map_err(|e| format!("could not check the directory: {e}"))?
    };
    let built = crate::claude::sessions::resume_command(&session_id, cwd.as_deref(), &state);
    let anchor = built.anchored.then(|| cwd.clone()).flatten();
    launch_in_terminal(&app, built.command, terms, anchor).await
}

#[tauri::command]
/// The exact argv `claude_launch_session` would spawn (#1214).
///
/// `Class::Local`, for the reason [`claude_launch_worktree_preview`]
/// states. `check_cwd` is a `metadata` call rather than a subprocess,
/// but this is `async` alongside it: the worktree preview must be, and
/// a pair of previews where one blocks the runtime and one does not is
/// the kind of asymmetry #1090 is about.
pub async fn claude_launch_session_preview(
    app: AppHandle,
    session_id: String,
    cwd: Option<String>,
    model: Option<String>,
    permission_mode: Option<String>,
) -> Result<LaunchPreview, String> {
    let terms = crate::claude::terms::Terms::parse(model.as_deref(), permission_mode.as_deref())
        .map_err(|e| e.to_string())?;
    let state = {
        let c = cwd.clone();
        tauri::async_runtime::spawn_blocking(move || {
            crate::claude::sessions::check_cwd(c.as_deref())
        })
        .await
        .map_err(|e| format!("could not check the directory: {e}"))?
    };
    let built = crate::claude::sessions::resume_command(&session_id, cwd.as_deref(), &state);
    preview_in_terminal(&app, &built.command, terms)
}

/// The main checkout a pull request's Claudify may start in (#1455).
///
/// The frontend names the directory it chose (from the same scan), and
/// this CHECKS that choice rather than trusting it. Three conditions,
/// each its own refusal because each has a different remedy:
///
/// - `repo_path` is one of the scanned repositories -- the rule
///   [`scanned_repo_root`] states: without it, "start `claude` in the
///   checkout" is "start `claude` in any directory the caller names".
/// - That repository's `identity` (from its `origin` remote) is the
///   pull request's `owner/repo`. Compared case-insensitively, because
///   GitHub's names are, and `mainCheckoutFor` in `src/lib/worktrees.ts`
///   applies the same rule to pick it.
/// - It is not bare. A bare repository has no working tree to run in.
///
/// Compared on CANONICAL paths, for `scanned_repo_root`'s reason: two
/// spellings of one directory must not read as two repositories. The
/// path returned is the SCAN's spelling, which is the one the user saw.
///
/// Pure over the scan so it can be tested without an `AppHandle`.
fn pr_checkout(
    repos: &[crate::worktrees::Repo],
    repo_path: &str,
    pr_repo: &str,
) -> Result<String, String> {
    let want = std::path::Path::new(repo_path)
        .canonicalize()
        .map_err(|e| format!("{repo_path}: could not be read: {e}"))?;
    let scanned = repos
        .iter()
        .find(|r| {
            std::path::Path::new(&r.path)
                .canonicalize()
                .is_ok_and(|p| p == want)
        })
        .ok_or_else(|| format!("{repo_path} is no longer one of the scanned repositories"))?;
    let same_repo = scanned
        .identity
        .as_deref()
        .is_some_and(|id| id.eq_ignore_ascii_case(pr_repo));
    if !same_repo {
        return Err(format!(
            "{repo_path} is a checkout of {}, not {pr_repo}",
            scanned
                .identity
                .as_deref()
                .unwrap_or("a repository with no origin remote")
        ));
    }
    if scanned.bare {
        return Err(format!(
            "{repo_path} is a bare repository, so there is no checkout to start in"
        ));
    }
    Ok(scanned.path.clone())
}

/// The line a pull request's Claudify runs: `cd <checkout> && claude <prompt>`.
///
/// Built HERE, by [`crate::claude::launch::prompt_command`], so the
/// copy path and the launch path carry the same bytes and the quoting is
/// the one that module's docs verify end to end.
///
/// # The prompt comes from the caller, and why that is bounded
///
/// Unlike `claude_launch_worktree` and `claude_md_advice_launch`, the
/// prompt is composed by the frontend (`src/lib/agentPrompt.ts`) from
/// the pull request it is showing -- the backend holds no copy of that
/// fetch to rebuild it from. What keeps this from being "run whatever you
/// are given" is that the prompt never becomes shell: `prompt_command`
/// single-quotes it into ONE argv slot of `claude`, the directory is
/// re-derived by [`pr_checkout`], and the launch is `Class::Local` with
/// the whole argv shown before it runs (#1214). An empty prompt, or one
/// with a NUL byte no argv can carry, is refused rather than launched.
fn pr_claude_command(prompt: &str, checkout: &str) -> Result<String, String> {
    if prompt.trim().is_empty() {
        return Err("there is no prompt to start Claude Code on".to_string());
    }
    if prompt.contains('\0') {
        return Err("the prompt contains a NUL byte, which no command line can carry".to_string());
    }
    Ok(crate::claude::launch::prompt_command(prompt, checkout))
}

/// [`pr_checkout`] against the LIVE scan, then the line to run.
///
/// Re-scanned rather than read from a cache, for `scanned_repo_root`'s
/// reason: a selection the page made minutes ago must not authorise a
/// directory that has since gone.
async fn pr_claudify_line(
    app: AppHandle,
    repo_path: &str,
    pr_repo: &str,
    prompt: &str,
) -> Result<(String, String), String> {
    let scan = list_worktrees(app).await?;
    let checkout = pr_checkout(&scan.repos, repo_path, pr_repo)?;
    let path = checkout.clone();
    let actual =
        tauri::async_runtime::spawn_blocking(move || crate::worktrees::scan::repo_identity(&path))
            .await
            .map_err(|_| "Could not verify the checkout origin")?;
    if !actual
        .as_deref()
        .is_some_and(|actual| actual.eq_ignore_ascii_case(pr_repo))
    {
        return Err("The checkout origin changed. Rescan repositories before launching.".into());
    }
    let line = pr_claude_command(prompt, &checkout)?;
    Ok((checkout, line))
}

#[tauri::command]
/// The command that hands a pull request to Claude Code, for copying (#1455).
///
/// `Class::Read`, like `claudify_command`: it returns a string and runs
/// nothing, and a phone can show it to be typed at the desktop.
/// `claude_installed` is advisory, exactly as there -- the line is
/// returned either way.
pub async fn claudify_pr_command(
    app: AppHandle,
    repo_path: String,
    pr_repo: String,
    prompt: String,
) -> Result<ClaudifyCommand, String> {
    let (_, command) = pr_claudify_line(app, &repo_path, &pr_repo, &prompt).await?;
    // `find_claude` walks PATH and the fallback directories; off the
    // runtime for #1090's reason.
    let claude_installed = tauri::async_runtime::spawn_blocking(crate::auth::find_claude)
        .await
        .map_err(|e| format!("could not look for Claude Code: {e}"))?
        .is_some();
    Ok(ClaudifyCommand {
        command,
        claude_installed,
    })
}

#[tauri::command]
/// Open the configured terminal on Claude Code in a pull request's main
/// checkout (#1455).
///
/// `Class::Local`, for the reason [`claude_launch_worktree`] states: it
/// opens a window on THIS machine. The terms are tokens refused before
/// anything is built, exactly as there, and the checkout is the launch's
/// working directory, so `launch`'s gone-directory refusal covers a
/// checkout deleted since the scan.
pub async fn claude_launch_pr(
    app: AppHandle,
    repo_path: String,
    pr_repo: String,
    prompt: String,
    model: Option<String>,
    permission_mode: Option<String>,
) -> Result<(), String> {
    let terms = crate::claude::terms::Terms::parse(model.as_deref(), permission_mode.as_deref())
        .map_err(|e| e.to_string())?;
    let (checkout, line) = pr_claudify_line(app.clone(), &repo_path, &pr_repo, &prompt).await?;
    launch_in_terminal(&app, line, terms, Some(checkout)).await
}

#[tauri::command]
/// The exact argv `claude_launch_pr` would spawn (#1214, #1455).
///
/// `Class::Local`, for the reason [`claude_launch_worktree_preview`]
/// states. The same [`pr_claudify_line`] as the launch, so the preview
/// cannot describe a different line from the one that runs.
pub async fn claude_launch_pr_preview(
    app: AppHandle,
    repo_path: String,
    pr_repo: String,
    prompt: String,
    model: Option<String>,
    permission_mode: Option<String>,
) -> Result<LaunchPreview, String> {
    let terms = crate::claude::terms::Terms::parse(model.as_deref(), permission_mode.as_deref())
        .map_err(|e| e.to_string())?;
    let (_, line) = pr_claudify_line(app.clone(), &repo_path, &pr_repo, &prompt).await?;
    preview_in_terminal(&app, &line, terms)
}

/// Which brief a Claudify acts on (#1292).
///
/// An index into `Report.findings`, or the whole report. Deliberately
/// NOT the prompt text: the frontend names which finding it means and
/// the backend looks the brief up, so the text that runs is the text
/// `brief::render` produced. Letting the caller post a prompt would
/// reintroduce exactly the disagreement `Finding::new` exists to
/// prevent -- it renders the brief at construction because "a `Finding`
/// built by hand could carry a `brief` that names a different subject
/// than its `subject` field, and the panel copies the brief without
/// reading it".
///
/// It is also the capability argument `claude_launch_worktree` makes:
/// accepting arbitrary text to run in a terminal is a much larger thing
/// than running the button the user pressed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum ClaudifyTarget {
    /// One finding, by its position in `Report.findings` as served.
    #[serde(rename_all = "camelCase")]
    Finding { index: usize },
    /// Every brief, plus a line per check that could not run.
    Report,
}

/// The brief a target names, from the report the panel is showing.
///
/// Read from the CACHE (`Mode::Cached`), never by re-running the
/// producers. Two reasons, and both matter:
///
/// - A full run is a whole-body read of every session under the
///   repository (#1246). Pressing Claudify must not cost that.
/// - A re-run could return DIFFERENT findings than the ones on screen,
///   at which point `index` would address a different finding than the
///   user clicked. Resolving against the stored report is what makes the
///   index mean what the panel meant by it.
///
/// An index past the end is an error rather than a clamp: it means the
/// panel and the store disagree about the report, and silently
/// Claudifying the wrong finding is the failure this whole issue is
/// written against.
/// # Why `spawn_blocking`
///
/// The store read is `rusqlite`, which is synchronous, and both callers
/// are `#[tauri::command] async`. `system_health_history` and
/// `health_alerts` put the same `open_db` behind `spawn_blocking` for
/// the reason #1090 records: a sync read on the async runtime blocks it,
/// and `remote/surface.rs` would run it inline on the HTTP listener.
///
/// The row is small and indexed by repository, so this is not the
/// whole-file shape the guard names -- but a decoded report is every
/// finding and every brief, and doing it off the runtime costs nothing
/// and matches what every neighbouring command already does.
async fn claudify_brief(
    app: &AppHandle,
    repo_path: &str,
    target: ClaudifyTarget,
) -> Result<String, String> {
    let repo = std::path::PathBuf::from(repo_path);
    let db = db_path(app);
    tauri::async_runtime::spawn_blocking(move || {
        let conn = open_db(&db).map_err(|e| e.to_string())?;
        let cached = crate::claudemd::advice::cache::load(&conn, &repo)?.ok_or_else(|| {
            "No advice report is stored for this repository yet. Open the Advice tab and let \
             it finish, then try again."
                .to_string()
        })?;
        brief_of(&cached.report, target)
    })
    .await
    .map_err(|e| format!("could not read the stored report: {e}"))?
}

/// The brief a target names, from a report already in hand.
///
/// Split from [`claudify_brief`] so the resolution can be tested without
/// an `AppHandle` or a database -- this is the half with the rule in it,
/// and the half above is only where the report comes from.
fn brief_of(
    report: &crate::claudemd::advice::Report,
    target: ClaudifyTarget,
) -> Result<String, String> {
    match target {
        ClaudifyTarget::Report => Ok(report.brief.clone()),
        // Out of range is an ERROR, never a clamp to the nearest
        // finding. It means the panel and the store disagree about the
        // report, and Claudifying whatever happens to sit at the last
        // index would hand an agent a brief about a different file than
        // the one the user clicked -- silently, because every brief is
        // well-formed. That is the exact failure `Finding::new` renders
        // the brief at construction to prevent, arriving by a different
        // route.
        ClaudifyTarget::Finding { index } => report
            .findings
            .get(index)
            .map(|f| f.brief.clone())
            .ok_or_else(|| {
                format!(
                    "That finding is no longer in the stored report ({} finding{}), so there \
                     is nothing to Claudify. Re-check and try again.",
                    report.findings.len(),
                    if report.findings.len() == 1 { "" } else { "s" }
                )
            }),
    }
}

#[tauri::command]
/// Open the configured terminal on `claude` started on a brief (#1292).
///
/// `Class::Local`, for the reason [`claude_launch_worktree`] states: it
/// opens a window on THIS machine, which a paired phone cannot see.
///
/// The prompt is looked up here rather than passed in -- see
/// [`ClaudifyTarget`] -- and built into a shell line by
/// [`crate::claude::launch::prompt_command`], whose docs record how a
/// multi-line Markdown brief survives quoting into one argv slot.
///
/// The repository is the working directory, stated rather than defaulted
/// silently: a brief names absolute paths, but `claude` still has to
/// start somewhere, and the repository the advice is ABOUT is the only
/// defensible choice. `launch` refuses with `CwdMissing` if it is gone,
/// which is the right answer -- a prompt about a repository that is not
/// there should not open a session anywhere else.
pub async fn claude_md_advice_launch(
    app: AppHandle,
    repo_path: String,
    target: ClaudifyTarget,
) -> Result<(), String> {
    let prompt = claudify_brief(&app, &repo_path, target).await?;
    let command = crate::claude::launch::prompt_command(&prompt, &repo_path);
    let template = read_ui_prefs(&app).terminal_command;
    let cwd = repo_path.clone();
    tauri::async_runtime::spawn_blocking(move || {
        crate::claude::launch::launch(&template, &command, Some(&cwd)).map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| format!("terminal launch did not run: {e}"))?
}

#[tauri::command]
/// The exact argv [`claude_md_advice_launch`] would spawn (#1292).
///
/// `Class::Local`, beside the launch it previews. #1214 established that
/// a spawn path must show the line first -- "a spawn path takes away
/// what the clipboard gave for free: the chance to read the line before
/// it runs" -- and a Claudify that silently opened a terminal would be a
/// worse version of a thing this app already does properly.
///
/// It matters more here than for a resume, not less. A resume command is
/// one short line a reader can take in at a glance; this one carries a
/// whole Markdown brief, so seeing it is the only way to know what the
/// session will be asked to do.
///
/// The SAME `prompt_command` render the launch uses, not a display
/// string built alongside it -- a preview that is assembled separately
/// is a preview that can disagree with what runs.
pub async fn claude_md_advice_launch_preview(
    app: AppHandle,
    repo_path: String,
    target: ClaudifyTarget,
) -> Result<LaunchPreview, String> {
    let prompt = claudify_brief(&app, &repo_path, target).await?;
    let command = crate::claude::launch::prompt_command(&prompt, &repo_path);
    let template = read_ui_prefs(&app).terminal_command;
    let parsed = crate::claude::launch::Template::parse(&template).map_err(|e| e.to_string())?;
    let (program, args) = parsed.render(&command);
    Ok(LaunchPreview { program, args })
}

/// Read the live registry and probe the pids it names, NOW.
///
/// Shared by [`claude_propose_stop`] and [`claude_stop_session`] so the
/// two cannot diverge about what "the registry says" means, and so
/// neither can be given a registry read that some caller cached.
///
/// Returns the registry and the probe together because they are one
/// observation: a probe refreshed against a different set of pids than
/// the registry listed would pair a start time against the wrong entry.
///
/// The probe also covers the `.key`-only records and every un-ended run's
/// pid (#1569). None of those can be CONFIRMED for a stop, but a refusal
/// must know whether one of them is this session running, or it reports a
/// running session as not running -- and a pid missing from a refreshed
/// table reads as gone.
fn registry_and_probe(
    runs: Option<&std::collections::HashMap<String, Vec<crate::claude::liveness::Run>>>,
) -> (
    crate::claude::liveness::Registry,
    crate::claude::liveness::SysinfoProbe,
) {
    let registry = match crate::claude::liveness::registry_dir() {
        Some(dir) => crate::claude::liveness::read_registry(&dir),
        None => crate::claude::liveness::Registry {
            failure: Some("no home directory, so the live session registry is unreachable".into()),
            ..Default::default()
        },
    };
    let mut pids: Vec<u32> = registry.probe_pids();
    for run in runs.into_iter().flat_map(|r| r.values()).flatten() {
        if run.ended_at.is_none() {
            pids.push(run.pid);
        }
    }
    pids.sort_unstable();
    pids.dedup();
    let probe = crate::claude::liveness::SysinfoProbe::for_pids(&pids);
    (registry, probe)
}

/// Every session's hook-recorded runs, read NOW, or why they could not be.
///
/// For [`crate::claude::stop::Runs`]: the error is carried to the refusal
/// rather than read as "no runs", which would say a session is not running
/// when nothing was checked (#1569).
fn stop_runs(
    db: &std::path::Path,
) -> Result<std::collections::HashMap<String, Vec<crate::claude::liveness::Run>>, String> {
    let conn = open_db(db).map_err(|e| e.to_string())?;
    crate::claude::sessions::runs_by_session(&conn).map_err(|e| e.to_string())
}

/// Propose stopping one or more live sessions, with the evidence (#1219).
///
/// `Class::Local`, and this is the half that could arguably have been
/// `Read` -- it signals nothing. It is `Local` anyway, because splitting
/// the classification would put the evidence for an action on the phone
/// beside a button that can only reject, which is the #603/#604/#606
/// shape `surfaceGuard.test.ts` exists to stop.
///
/// Nothing here decides a session SHOULD be stopped. Per
/// `health::runaway`'s Notice-vs-Alert framing a stuck session is an
/// indicator, so this states what is true about one -- how long it has
/// run, how often it auto-compacted, and what it last said -- and the
/// user decides. `claude::stop::propose` caps the pass, and refusals are
/// rows rather than omissions.
///
/// # Why `async`
///
/// It refreshes the process table and reads a transcript tail per
/// session. `no_sync_command_reaches_a_subprocess_or_a_whole_file`
/// forbids either on a sync command, and `remote/surface.rs` would
/// dispatch a sync command inline.
#[tauri::command]
pub async fn claude_propose_stop(
    app: AppHandle,
    session_ids: Vec<String>,
) -> Result<Vec<crate::claude::stop::StopProposal>, String> {
    let db = db_path(&app);
    tauri::async_runtime::spawn_blocking(move || {
        let runs = stop_runs(&db);
        let (registry, probe) = registry_and_probe(runs.as_ref().ok());
        let conn = open_db(&db).ok();
        let now = crate::clock::now().timestamp();
        let runs = runs.as_ref().map_err(String::as_str);
        let proposals = crate::claude::stop::propose(
            &probe,
            &registry,
            runs,
            &session_ids,
            |id, started_at| {
                let entry = registry.entries.get(id);
                // Read through `sessions::detail`, the SAME reader the
                // detail pane uses, so the proposal and the pane cannot
                // disagree about the session the user is looking at.
                let detail = conn
                    .as_ref()
                    .and_then(|c| crate::claude::sessions::detail(c, id).ok())
                    .flatten();
                crate::claude::stop::StopEvidence {
                    name: entry.and_then(|e| e.name.clone()),
                    cwd: entry.and_then(|e| e.cwd.clone()),
                    status: entry.and_then(|e| e.status.clone()),
                    uptime_secs: started_at.map(|s| (now - s).max(0)),
                    // `None` stays `None`: no `PreCompact` record is a
                    // silence, not a zero (#1065).
                    auto_compactions: detail
                        .as_ref()
                        .and_then(|d| d.compactions.as_ref())
                        .map(|c| c.auto as u32),
                    // The LAST TURN, which the issue requires be shown
                    // before acting. Read through the same bounded
                    // `preview::tail` the old preview pane used; `None`
                    // when it could not be read, which the UI states
                    // rather than rendering a blank as "it said nothing".
                    last_turn: detail
                        .as_ref()
                        .and_then(|d| d.transcript_path.as_deref())
                        .and_then(|p| crate::claude::preview::tail(std::path::Path::new(p)).ok())
                        .and_then(|preview| last_turn_text(&preview)),
                }
            },
        );
        Ok(proposals)
    })
    .await
    .map_err(|e| format!("the stop proposal did not run: {e}"))?
}

/// The newest thing the session actually SAID, for the proposal's
/// evidence.
///
/// Text blocks only, newest message first: a tool result is usually a
/// file and a tool name is not what the session was saying. `None` when
/// the window held no prose, which is a real answer and not a blank.
fn last_turn_text(preview: &crate::claude::preview::Preview) -> Option<String> {
    /// Long enough to show what it was working on, short enough that a
    /// proposal stays readable beside the rest of the evidence.
    const MAX: usize = 600;
    for message in preview.messages.iter().rev() {
        for block in &message.blocks {
            if let crate::claude::preview::Block::Text { text, .. } = block {
                let trimmed = text.trim();
                if trimmed.is_empty() {
                    continue;
                }
                return Some(match trimmed.char_indices().nth(MAX) {
                    // Says it was cut, rather than presenting a
                    // truncation as the whole of what was said.
                    Some((at, _)) => format!("{}…", &trimmed[..at]),
                    None => trimmed.to_string(),
                });
            }
        }
    }
    None
}

/// Stop one live session: SIGTERM, then SIGKILL only after a bounded
/// wait (#1219).
///
/// `Class::Local`, and the class is the safety property rather than a
/// rendering hint: there is **no dispatch arm** for this command in
/// `remote/surface.rs`, so a paired phone cannot kill a session on a Mac
/// it is not sitting at. `Destructive` was considered and rejected --
/// a stopped session keeps its transcript and can be resumed, so a
/// step-up signature would be friction disproportionate to a recoverable
/// action and would make the genuinely irreversible actions feel routine.
///
/// # The pid is re-derived HERE, not taken from the caller
///
/// `session_id` is what this accepts; a pid is not. The session list is
/// ten seconds stale (`CLAUDE_POLL_MS`) and signalling a pid read off it
/// is how an unrelated process that inherited the number gets killed.
/// `caches/mod.rs`'s "re-derived NOW" rule is the precedent, and
/// `claude::stop::confirm` applies it: the registry is re-read, the
/// process table re-probed, and the two paired with
/// `liveness::START_TOLERANCE_SECS`. A start time that cannot be
/// confirmed is `Unknown`, and `Unknown` REFUSES.
///
/// # Why `async`
///
/// It signals a process and waits on it. A sync command doing either is
/// the freeze `no_sync_command_reaches_a_subprocess_or_a_whole_file`
/// exists to prevent.
///
/// # Two whole functions rather than one with a `cfg` block inside
///
/// `health::runaway::nice_of` is the house pattern and this follows it.
/// A single body with `#[cfg(not(unix))] { return Err(..) }` above the
/// Unix arm compiles on Windows to a `return` followed by code that can
/// never run, which `-D warnings` rejects as `unreachable_code` -- a
/// failure visible only on the Windows runner. Gating the WHOLE function
/// cannot produce that shape.
#[tauri::command]
#[cfg(unix)]
pub async fn claude_stop_session(
    app: AppHandle,
    session_id: String,
) -> Result<crate::claude::stop::StopOutcome, String> {
    let db = db_path(&app);
    tauri::async_runtime::spawn_blocking(move || {
        // BOTH re-derived on this call. Nothing about the process is
        // carried in from the proposal that put the button on screen.
        // The runs only word a refusal (#1569); they never confirm a pid.
        let runs = stop_runs(&db);
        let (registry, probe) = registry_and_probe(runs.as_ref().ok());
        let runs = runs.as_ref().map_err(String::as_str);
        let confirmed = crate::claude::stop::confirm(&probe, &registry, runs, &session_id)
            .map_err(|r| r.why())?;
        crate::claude::stop::stop(&crate::claude::stop::UnixSignaller, &confirmed)
    })
    .await
    .map_err(|e| format!("the stop did not run: {e}"))?
}

/// Windows has no SIGTERM, so there is no stop to offer.
///
/// Refused rather than faked. The whole design rests on giving the
/// session a chance to write its transcript before anything harder
/// happens, and a platform with no graceful signal cannot honour that --
/// so this says so instead of reaching for `TerminateProcess`, which is
/// SIGKILL's equivalent and is precisely what `registry.rs`'s measurement
/// argues against.
#[tauri::command]
#[cfg(not(unix))]
pub async fn claude_stop_session(
    session_id: String,
) -> Result<crate::claude::stop::StopOutcome, String> {
    let _ = session_id;
    Err(
        "stopping a session needs SIGTERM, which this platform does not have -- end it from \
         its own window instead"
            .into(),
    )
}

#[tauri::command]
/// Worktrees that have been assessed and are still at the head they were
/// assessed at.
///
/// A branch that has moved since is dropped: the assessment described a
/// different state, and offering an override on a stale verdict is
/// exactly the mistake this feature could otherwise introduce.
///
/// # Why `spawn_blocking` (#1090)
///
/// This opens SQLite and then runs `git rev-parse HEAD` -- a real
/// subprocess with a three-attempt spawn retry -- ONCE PER assessed
/// worktree, sequentially. The reporting machine carries ~295 worktrees
/// across 38 repositories, and `useAssessed`'s `staleTime: 5_000` re-runs
/// this on a five-second cadence for as long as the Worktrees page is
/// open. As a plain `fn` that is N subprocesses on an async runtime
/// worker every five seconds, which is the freeze
/// `docker_commands_never_block_the_async_runtime` was written about --
/// and `remote/surface.rs` dispatched it inline, so it stalled the
/// phone's HTTP listener as well.
///
/// The payload is a list of strings, so there is nothing to stream: the
/// whole fix is getting the work off the runtime.
pub async fn assessed_worktrees(app: AppHandle) -> Vec<String> {
    let db = db_path(&app);
    tauri::async_runtime::spawn_blocking(move || {
        let Ok(conn) = open_db(&db) else {
            return Vec::new();
        };
        let seen: std::collections::BTreeMap<String, String> =
            settings::get(&conn, settings::keys::ASSESSED_WORKTREES)
                .ok()
                .flatten()
                .unwrap_or_default();

        seen.into_iter()
            .filter(|(path, oid)| {
                crate::worktrees::head_oid(path).is_ok_and(|current| &current == oid)
            })
            .map(|(path, _)| path)
            .collect()
    })
    .await
    // A join failure is a panic in the closure above, and this command
    // returns no error channel. Empty is what every other failure path
    // here already returns -- an unreadable database, an unparseable
    // setting -- so the badge is simply absent rather than wrong.
    .unwrap_or_default()
}

/// The clipboard payload, plus whether Claude Code was actually found.
///
/// `claude_installed` is advisory only: the command is copied either way,
/// because a user may be pasting it on another machine.
#[derive(Debug, serde::Serialize)]
pub struct ClaudifyCommand {
    pub command: String,
    pub claude_installed: bool,
}

#[tauri::command]
pub async fn set_worktree_dirs(app: AppHandle, dirs: Vec<String>) -> Result<Vec<String>, String> {
    off_main_thread(move || set_worktree_dirs_blocking(app, dirs)).await
}

/// [`set_worktree_dirs`]'s work, on the caller's thread (#1959).
fn set_worktree_dirs_blocking(app: AppHandle, dirs: Vec<String>) -> Result<Vec<String>, String> {
    let ok = validate_dirs(dirs)?;
    let conn = open_db(&db_path(&app)).map_err(|e| e.to_string())?;
    // Unreadable exclusions must not refuse a change to the ROOTS (#1956):
    // a scan then runs without them and stores under the roots-only key,
    // which is the key kept here.
    let exclusions = read_discovery_exclusions(&conn).unwrap_or_else(|e| {
        log::warn!("discovery: {e}; keeping the roots-only scan cache");
        Vec::new()
    });
    let worktree_scope = discovery_cache_key(&ok, &exclusions);
    settings::set(&conn, settings::keys::WORKTREE_DIRS, &ok).map_err(|e| e.to_string())?;
    // Drop scan caches keyed on the OLD set (#1152). Nothing stale is
    // painted without this -- the key is the whole set, so a changed
    // set already misses -- but those rows would never be read again,
    // and a user who reorganises their directories a few times would
    // accumulate a table of dead payloads.
    //
    // Best-effort: failing to tidy a cache must not fail the setting
    // the user actually asked to change.
    if let Err(e) =
        crate::store::scans::retain_only(&conn, &scan_key(&ok), &scan_key(&worktree_scope))
    {
        log::warn!("scan cache: could not drop entries for the previous roots: {e}");
    }
    log::info!("worktree directories set to {} path(s)", ok.len());
    Ok(ok)
}

/// Expand a leading `~`, or return the path unchanged.
///
/// `~` and `~/...` only. `~otheruser/...` is deliberately NOT handled: it
/// needs the passwd database, it is not what the placeholder offers, and
/// silently treating `~bob/code` as a literal directory name is a clearer
/// failure than half-expanding it into someone else's home.
///
/// Returns the input untouched when there is no home directory to expand
/// against, so the caller's `is_dir()` check then rejects it with the same
/// "not a directory" message rather than this returning a confusing
/// half-path. A machine with no `HOME` (or `USERPROFILE` on Windows) has
/// no `~` to mean anything.
fn expand_tilde(d: &str) -> String {
    let rest = match d.strip_prefix('~') {
        Some(r) => r,
        None => return d.to_string(),
    };
    // `~` alone, or `~/` and `~\` on Windows. `~foo` falls through: it is
    // another user's home, which is out of scope above.
    let rest = match rest {
        "" => "",
        r if r.starts_with('/') || (cfg!(windows) && r.starts_with('\\')) => &r[1..],
        _ => return d.to_string(),
    };
    match crate::auth::home_dir() {
        Some(home) if rest.is_empty() => home.to_string_lossy().into_owned(),
        Some(home) => home.join(rest).to_string_lossy().into_owned(),
        None => d.to_string(),
    }
}

/// Trim, expand `~`, drop blanks, and reject anything that is not a
/// directory.
///
/// Split from the command so it is testable without an AppHandle. A typo
/// must fail HERE, visibly, rather than being stored and producing an
/// empty worktrees view that looks like "you have no worktrees".
///
/// # Why the tilde is expanded, and why the EXPANDED form is stored
///
/// The field's own placeholder is `~/code` (`SettingsDialog.tsx:444`), and
/// before #945 typing exactly that was rejected with `not a directory:
/// ~/code` -- the app refusing the value it suggested. This is the second
/// thing a new user does, after `gh auth login`, and six of the nine views
/// are empty until it succeeds, so the first-run cost of getting it wrong
/// is most of the app.
///
/// The expanded path is what gets stored, not the `~` form. There is one
/// consumer of the stored value (`commands.rs:1491`, feeding the scan), so
/// expanding once at this boundary means nothing downstream has to know
/// about tildes -- as against storing `~/code` and re-expanding at every
/// read, which is the same rule in two places waiting to disagree.
///
/// The visible cost is that Settings redisplays `/Users/me/code` after a
/// save rather than the `~/code` that was typed. That is the honest
/// direction: it is the path being scanned, and a stored `~` would also
/// silently follow the user to a different machine or a changed `HOME`,
/// pointing the scan somewhere they never chose.
pub fn validate_dirs(dirs: Vec<String>) -> Result<Vec<String>, String> {
    let (ok, bad): (Vec<String>, Vec<String>) = dirs
        .into_iter()
        .map(|d| expand_tilde(d.trim()))
        .filter(|d| !d.is_empty())
        .partition(|d| std::path::Path::new(d).is_dir());

    if bad.is_empty() {
        Ok(ok)
    } else {
        Err(format!("not a directory: {}", bad.join(", ")))
    }
}

/// Tell the poll loop whether the active view needs live PR data.
///
/// Switching BACK to a PR view wakes the loop, so the list is fresh
/// immediately rather than after up to a full background interval.
/// Switching away does not wake it -- there is nothing to hurry for.
#[tauri::command]
pub fn set_view_needs_github(
    needs: bool,
    state: State<'_, crate::poll::ViewNeedsGithub>,
    waker: State<'_, crate::poll::Waker>,
    client: State<'_, GhClient>,
    reviewing: Option<bool>,
) {
    let first = reviewing.unwrap_or(false);
    let changed = client
        .0
        .as_ref()
        .is_some_and(|client| client.set_reviewing_first(first) != first);
    let was = state.0.swap(needs, std::sync::atomic::Ordering::Relaxed);
    if needs && (!was || changed) {
        waker.0.notify_one();
    }
}

/// The configured focused poll interval, in seconds.
#[tauri::command]
/// The newest published release, when it is newer than this build.
///
/// Distribution is dmg/exe/deb/AppImage, so no package manager carries
/// updates -- a user who installed a version with a launch-blocking bug
/// had no mechanism at all to discover the fix. That is not
/// hypothetical: v1.0.0 never left the splash screen on a second
/// machine, and v2.0.0 emptied both PR views on upgrade.
///
/// Unauthenticated and cheap: the releases endpoint needs no token, and
/// this runs once at startup rather than on the poll loop.
pub async fn latest_release(app: AppHandle) -> Option<String> {
    // The RUNTIME version, not CARGO_PKG_VERSION. The release workflow
    // stamps the tag into the manifests at build time and never commits
    // them, so the compiled-in constant reads 0.1.0 in a dev build and
    // would report every release as an update.
    let current = &app.package_info().version;
    // Through the authenticated client, which already exists -- rather
    // than adding an HTTP dependency for one request. The endpoint is
    // public, so this works whether or not the token has any scopes.
    //
    // The canonical owner (#1575): the repository moved, and this named
    // the old one. `release_notes::REPO` and `src/lib/repo.ts` spell the
    // same slug, and tests on both sides assert they agree.
    let json: serde_json::Value = octocrab::instance()
        .get("/repos/StormKiln/headstate/releases/latest", None::<&()>)
        .await
        .ok()?;
    let tag = json.get("tag_name")?.as_str()?;

    // Compare semantic precedence so an older or metadata-only release does
    // not announce itself as an update. A malformed tag is an unusable
    // response, handled as silently as the network and JSON failures above.
    newer_release(current, tag)
}

fn newer_release(current: &semver::Version, remote_tag: &str) -> Option<String> {
    let tag = remote_tag.strip_prefix('v').unwrap_or(remote_tag);
    let remote = semver::Version::parse(tag).ok()?;
    (remote.cmp_precedence(current) == std::cmp::Ordering::Greater).then(|| tag.to_string())
}

#[cfg(test)]
mod latest_release_tests {
    use super::newer_release;
    use semver::Version;

    fn installed(version: &str) -> Version {
        Version::parse(version).expect("installed fixture is valid semver")
    }

    #[test]
    fn only_a_strictly_newer_patch_is_available() {
        let current = installed("8.2.3");
        assert_eq!(newer_release(&current, "v8.2.2"), None);
        assert_eq!(newer_release(&current, "8.2.3"), None);
        assert_eq!(newer_release(&current, "v8.2.4"), Some("8.2.4".into()));
    }

    #[test]
    fn prereleases_follow_semver_precedence() {
        let current = installed("8.2.3-alpha.1");
        assert_eq!(
            newer_release(&current, "v8.2.3-alpha.2"),
            Some("8.2.3-alpha.2".into())
        );
        assert_eq!(newer_release(&current, "v8.2.3-alpha.0"), None);
        assert_eq!(newer_release(&current, "v8.2.3"), Some("8.2.3".into()));
        assert_eq!(
            newer_release(&installed("8.2.3"), "v8.2.4-alpha.1"),
            Some("8.2.4-alpha.1".into())
        );
        assert_eq!(newer_release(&installed("8.2.3"), "v8.2.3-rc.1"), None);
    }

    #[test]
    fn malformed_tags_are_ignored() {
        let current = installed("8.2.3");
        assert_eq!(newer_release(&current, "release-8.2.4"), None);
        assert_eq!(newer_release(&current, "vnot-a-version"), None);
    }

    #[test]
    fn build_metadata_alone_is_not_an_update() {
        let current = installed("8.2.3+build.1");
        assert_eq!(newer_release(&current, "v8.2.3+build.2"), None);
    }
}

#[tauri::command]
pub fn get_poll_interval(state: State<'_, crate::poll::PollInterval>) -> u64 {
    state.0.load(std::sync::atomic::Ordering::Relaxed)
}

/// Which desktop notifications the user wants.
///
/// Absent means everything on, matching what the app did before this
/// setting existed -- an upgrade must not silently mute a feature.
#[tauri::command]
pub async fn get_notify_prefs(app: AppHandle) -> crate::poll::NotifyPrefs {
    off_main_thread(move || load_notify_prefs(app)).await
}

/// [`get_notify_prefs`]'s work, on the caller's thread (#1959). The
/// background samplers in `lib.rs` already run off the main thread.
pub(crate) fn load_notify_prefs(app: AppHandle) -> crate::poll::NotifyPrefs {
    open_db(&db_path(&app))
        .ok()
        .and_then(|c| crate::store::settings::get(&c, settings::keys::NOTIFY_PREFS).ok())
        .flatten()
        .unwrap_or_default()
}

/// Interface preferences.
#[tauri::command]
pub async fn get_ui_prefs(app: AppHandle) -> crate::poll::UiPrefs {
    off_main_thread(move || read_ui_prefs(&app)).await
}

/// Read interface preferences, or the defaults if unreadable.
///
/// Shared with the window event handler, which needs
/// `close_hides_to_tray` and runs outside any command. Every failure
/// path returns the default, which is the app's pre-existing behaviour:
/// a database problem must not silently start QUITTING an app the user
/// expects to hide.
pub fn read_ui_prefs(app: &AppHandle) -> crate::poll::UiPrefs {
    open_db(&db_path(app))
        .ok()
        .and_then(|c| crate::store::settings::get(&c, settings::keys::UI_PREFS).ok())
        .flatten()
        .unwrap_or_default()
}

/// Whether the app is registered to start at login.
///
/// Asked of the OS rather than stored: the user can disable it from
/// System Settings, and a stored flag would then disagree with reality.
#[tauri::command]
pub fn get_autostart(app: AppHandle) -> bool {
    use tauri_plugin_autostart::ManagerExt;
    app.autolaunch().is_enabled().unwrap_or(false)
}

/// Register or unregister start-at-login.
#[tauri::command]
pub fn set_autostart(app: AppHandle, enabled: bool) -> Result<(), String> {
    use tauri_plugin_autostart::ManagerExt;
    let mgr = app.autolaunch();
    let res = if enabled { mgr.enable() } else { mgr.disable() };
    res.map_err(|e| e.to_string())?;
    log::info!("start at login: {enabled}");
    Ok(())
}

/// Change interface preferences.
#[tauri::command]
pub async fn set_ui_prefs(
    app: AppHandle,
    prefs: crate::poll::UiPrefs,
    measurement_capture: Option<bool>,
) -> Result<Option<crate::measurement::CaptureIdentity>, String> {
    off_main_thread(move || set_ui_prefs_blocking(app, prefs, measurement_capture)).await
}

/// [`set_ui_prefs`]'s work, on the caller's thread (#1959).
fn set_ui_prefs_blocking(
    app: AppHandle,
    prefs: crate::poll::UiPrefs,
    measurement_capture: Option<bool>,
) -> Result<Option<crate::measurement::CaptureIdentity>, String> {
    let conn = open_db(&db_path(&app)).map_err(|e| e.to_string())?;
    let was_jira = read_ui_prefs(&app).jira_enabled;
    crate::store::settings::set(&conn, settings::keys::UI_PREFS, &prefs)
        .map_err(|e| e.to_string())?;
    // Jira switched on or off: the background refresh starts or parks now,
    // not at the end of a ten-minute wait (#2036). Only on a change, so
    // every other preference saved does not set off a Jira pass.
    if was_jira != prefs.jira_enabled {
        crate::jira::refresh::wake();
    }
    // Applied immediately rather than at the next launch. Someone who
    // just ticked the box to capture a problem should get the log for
    // the problem they are currently reproducing, not the next one.
    crate::diag::set_enabled(prefs.diagnostic_logging);
    crate::measurement_desktop::set_enabled(prefs.diagnostic_logging);
    log::info!(
        "ui: {} view(s) hidden, close_hides_to_tray={}, diagnostics={}",
        prefs.hidden_views.len(),
        prefs.close_hides_to_tray,
        prefs.diagnostic_logging
    );
    Ok(crate::measurement_desktop::recorder()
        .and_then(|r| r.preference_capture(measurement_capture == Some(true))))
}

/// Change which desktop notifications are sent.
///
/// No waker: the poll loop reads this per tick, so the next poll picks it
/// up without being nudged. Unlike the poll interval there is nothing
/// in-memory to update -- the loop is the only reader.
#[tauri::command]
pub async fn set_notify_prefs(
    app: AppHandle,
    prefs: crate::poll::NotifyPrefs,
) -> Result<(), String> {
    off_main_thread(move || set_notify_prefs_blocking(app, prefs)).await
}

/// [`set_notify_prefs`]'s work, on the caller's thread (#1959).
fn set_notify_prefs_blocking(
    app: AppHandle,
    prefs: crate::poll::NotifyPrefs,
) -> Result<(), String> {
    let conn = open_db(&db_path(&app)).map_err(|e| e.to_string())?;
    crate::store::settings::set(&conn, settings::keys::NOTIFY_PREFS, &prefs)
        .map_err(|e| e.to_string())?;
    // Counts only -- which repos break is not a setting and not logged.
    log::info!(
        "notifications: enabled={} ci={} conflicts={}",
        prefs.enabled,
        prefs.ci_failed,
        prefs.conflicted
    );
    Ok(())
}

/// Set the focused poll interval, clamped to the allowed range.
///
/// Wakes the poll loop so a SHORTENED interval takes effect immediately
/// rather than after the previous, longer sleep expires -- otherwise
/// dropping from an hour to a minute would appear to do nothing for up to
/// an hour. Returns the value actually applied, so the UI reflects the
/// clamp rather than showing a number the backend rejected.
#[tauri::command]
pub async fn set_poll_interval(app: AppHandle, secs: u64) -> u64 {
    off_main_thread(move || {
        set_poll_interval_blocking(app.clone(), secs, app.state(), app.state(), app.state())
    })
    .await
}

/// [`set_poll_interval`]'s work, on the caller's thread (#1959).
fn set_poll_interval_blocking(
    app: AppHandle,
    secs: u64,
    state: State<'_, crate::poll::PollInterval>,
    waker: State<'_, crate::poll::Waker>,
    gitlab: State<'_, Arc<crate::gitlab::poll::Control>>,
) -> u64 {
    let applied = crate::poll::clamp_interval(secs);
    state.0.store(applied, std::sync::atomic::Ordering::Relaxed);

    // Persist so the choice survives a relaunch. A write failure is
    // logged, not surfaced: the setting is already live in memory, and
    // refusing the change because the disk is unhappy would be worse than
    // forgetting it next launch.
    match open_db(&db_path(&app))
        .and_then(|c| crate::store::settings::set(&c, settings::keys::POLL_INTERVAL_SECS, &applied))
    {
        Ok(()) => log::info!("poll interval set to {applied}s"),
        Err(e) => log::warn!("poll interval set to {applied}s but not persisted: {e}"),
    }

    waker.0.notify_one();
    gitlab.wake();
    applied
}

/// How many pull requests await the user's review.
///
/// The sidebar badge needs a number on EVERY view, including ones that
/// show no pull requests. Asking for the count rather than the list
/// costs 1 rate-limit point against 6, and ~0.9s against ~4s.
#[tauri::command]
pub async fn count_reviewing(client: State<'_, GhClient>) -> Result<u64, String> {
    // DIAGNOSTIC LOGGING (Settings > diagnostic log). Cheap and runs on every
    // view, so it doubles as a liveness check: if the badge count keeps
    // returning quickly while the list hangs, the account and token are
    // fine and the problem is specific to the heavy query.
    let started = std::time::Instant::now();
    let client = client.0.clone().ok_or_else(|| AUTH_ERR.to_string())?;
    let out = client.count_reviewing().await.map_err(|e| e.to_string());
    crate::diag!(
        "[diag] cmd count_reviewing {}ms {:?}",
        started.elapsed().as_millis(),
        out
    );
    out
}

#[tauri::command]
pub async fn get_reviewing(
    app: AppHandle,
    client: State<'_, GhClient>,
    request_id: Option<String>,
) -> Result<RefreshReply, String> {
    refresh_reply(app, client, CachedList::Reviewing, request_id).await
}

/// A COMPLETE count of pull requests for one subject and scope (#824).
///
#[tauri::command]
pub fn get_auth_state(state: State<'_, AuthState>) -> AuthState {
    state.inner().clone()
}

#[tauri::command]
pub async fn get_gitlab_host(app: AppHandle) -> Result<String, String> {
    off_main_thread(move || configured_gitlab_host(&app)).await
}

#[tauri::command]
pub async fn set_gitlab_host(app: AppHandle, host: String) -> Result<String, String> {
    off_main_thread(move || set_gitlab_host_blocking(app.clone(), host, app.state())).await
}

/// [`set_gitlab_host`]'s work, on the caller's thread (#1959).
fn set_gitlab_host_blocking(
    app: AppHandle,
    host: String,
    control: State<'_, Arc<crate::gitlab::poll::Control>>,
) -> Result<String, String> {
    let conn = open_db(&db_path(&app)).map_err(|_| "Could not save the GitLab host setting.")?;
    let host = crate::gitlab::host::write_host(&conn, &host).map_err(|e| e.to_string())?;
    let selected = crate::store::settings::get::<String>(
        &conn,
        crate::store::settings::keys::SOURCE_SELECTION,
    )
    .ok()
    .flatten()
    .is_some_and(|selection| selection == "gitlab" || selection == "both");
    control.select(selected.then(|| crate::identity::Source {
        provider: crate::identity::Provider::Gitlab,
        host: host.clone(),
    }));
    Ok(host)
}

/// GitLab authentication is checked independently of GitHub startup auth.
/// The CLI retains the credential; only a fixed status and host cross IPC.
#[tauri::command]
pub async fn get_gitlab_auth_state(app: AppHandle) -> crate::gitlab::auth::AuthState {
    let setting = open_db(&db_path(&app))
        .map_err(|_| crate::gitlab::host::HostError::Storage)
        .and_then(|conn| crate::gitlab::host::read_host_setting(&conn));
    match setting {
        Ok((host, configured)) => crate::gitlab::auth::check_host(&host, configured).await,
        Err(_) => crate::gitlab::auth::AuthState::invalid_host(),
    }
}

#[derive(Default)]
struct PopulationRegistry {
    discovery: std::sync::Arc<std::sync::Mutex<crate::claude::corpus_inventory::DiscoveryRuntime>>,
    paused: bool,
    next_id: u64,
    active: std::collections::HashMap<u64, crate::claude::transcript::PopulationControl>,
}
impl PopulationRegistry {
    fn register(&mut self, control: crate::claude::transcript::PopulationControl) -> u64 {
        if self.paused {
            control.cancel();
        }
        self.next_id += 1;
        self.active.insert(self.next_id, control);
        self.next_id
    }
    fn cancel(&mut self) {
        self.paused = true;
        for control in self.active.values() {
            control.cancel();
        }
    }
}
fn admit_population_state(
    conn: &mut rusqlite::Connection,
    registry: &std::sync::Mutex<PopulationRegistry>,
    control: &crate::claude::transcript::PopulationControl,
    resume: bool,
) -> Result<u64, String> {
    // All durable admission/cancellation operations take the database write
    // lock before the registry lock. No stale pause read can race a resume.
    #[cfg(feature = "enterprise-harness")]
    let tx = crate::enterprise_harness::resources::transaction(
        conn,
        rusqlite::TransactionBehavior::Immediate,
        "corpus-admission",
    )
    .map_err(|e| e.to_string())?;
    #[cfg(not(feature = "enterprise-harness"))]
    let tx = conn
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .map_err(|e| e.to_string())?;
    let stored = settings::get_strict::<bool>(&tx, settings::keys::CLAUDE_POPULATION_PAUSED)
        .map_err(|e| e.to_string())?
        .unwrap_or(false);
    let mut registry = registry.lock().unwrap_or_else(|e| e.into_inner());
    let paused = if resume && !control.stopped() {
        settings::set(&tx, settings::keys::CLAUDE_POPULATION_PAUSED, &false)
            .map_err(|e| e.to_string())?;
        false
    } else {
        stored || registry.paused
    };
    tx.commit().map_err(|e| e.to_string())?;
    registry.paused = paused;
    Ok(registry.register(control.clone()))
}

fn persist_population_pause(
    conn: &mut rusqlite::Connection,
    registry: &std::sync::Mutex<PopulationRegistry>,
) -> Result<(), String> {
    #[cfg(feature = "enterprise-harness")]
    let tx = crate::enterprise_harness::resources::transaction(
        conn,
        rusqlite::TransactionBehavior::Immediate,
        "corpus-pause",
    )
    .map_err(|e| e.to_string())?;
    #[cfg(not(feature = "enterprise-harness"))]
    let tx = conn
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .map_err(|e| e.to_string())?;
    let registry = registry.lock().unwrap_or_else(|e| e.into_inner());
    if registry.paused {
        settings::set(&tx, settings::keys::CLAUDE_POPULATION_PAUSED, &true)
            .map_err(|e| e.to_string())?;
        crate::claude::transcript::cancel_stored_progress(&tx).map_err(|e| e.to_string())?;
        tx.commit().map_err(|e| e.to_string())?;
    }
    Ok(())
}

static CLAUDE_POPULATION: std::sync::LazyLock<std::sync::Mutex<PopulationRegistry>> =
    std::sync::LazyLock::new(|| std::sync::Mutex::new(PopulationRegistry::default()));
struct PopulationRegistration<'a> {
    id: u64,
    registry: &'a std::sync::Mutex<PopulationRegistry>,
}
impl Drop for PopulationRegistration<'_> {
    fn drop(&mut self) {
        self.registry
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .active
            .remove(&self.id);
    }
}

/// Cancel corpus work and pause its automatic continuation until explicit import.
#[tauri::command]
pub async fn claude_cancel_population(app: tauri::AppHandle) -> Result<bool, String> {
    CLAUDE_POPULATION
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .cancel();
    let db = db_path(&app);
    tauri::async_runtime::spawn_blocking(move || {
        let mut conn = open_db(&db).map_err(|e| e.to_string())?;
        persist_population_pause(&mut conn, &CLAUDE_POPULATION)?;
        Ok(true)
    })
    .await
    .map_err(|e| e.to_string())?
}

async fn admit_population(
    slots: std::sync::Arc<tokio::sync::Semaphore>,
    control: &crate::claude::transcript::PopulationControl,
) -> Result<Option<tokio::sync::OwnedSemaphorePermit>, String> {
    tokio::select! {
        biased;
        () = control.cancelled() => Ok(None),
        permit = slots.acquire_owned() => {
            let permit = permit.map_err(|e| e.to_string())?;
            if control.stopped() { Ok(None) } else { Ok(Some(permit)) }
        }
    }
}

#[cfg(test)]
mod assessed_tests {
    use super::*;
    use std::collections::BTreeMap;

    fn stored(conn: &rusqlite::Connection) -> String {
        conn.query_row(
            "SELECT value FROM settings WHERE key=?1",
            [settings::keys::ASSESSED_WORKTREES],
            |r| r.get(0),
        )
        .unwrap()
    }

    /// #1960: an unreadable map must refuse the mark, not be replaced
    /// by a map holding only the new one.
    #[test]
    fn a_mark_over_an_unreadable_map_is_refused_and_the_marks_survive() {
        let dir = tempfile::tempdir().unwrap();
        let conn = open_db(&dir.path().join("t.db")).unwrap();
        set_assessed(&conn, "/w/a", Some("a1".into())).unwrap();
        set_assessed(&conn, "/w/b", Some("b1".into())).unwrap();
        let marks: BTreeMap<String, String> =
            settings::get_strict(&conn, settings::keys::ASSESSED_WORKTREES)
                .unwrap()
                .unwrap();
        assert_eq!(marks.len(), 2);

        // A value this build cannot decode (corrupt, or a newer shape).
        let corrupt = r#"{"/w/a":{"head":"a1"},"/w/b":{"head":"b1"}}"#;
        conn.execute(
            "UPDATE settings SET value=?1 WHERE key=?2",
            rusqlite::params![corrupt, settings::keys::ASSESSED_WORKTREES],
        )
        .unwrap();
        assert!(set_assessed(&conn, "/w/c", Some("c1".into())).is_err());
        assert!(set_assessed(&conn, "/w/a", None).is_err());
        assert_eq!(stored(&conn), corrupt);
    }

    #[test]
    fn marks_are_added_and_cleared_individually() {
        let dir = tempfile::tempdir().unwrap();
        let conn = open_db(&dir.path().join("t.db")).unwrap();
        set_assessed(&conn, "/w/a", Some("a1".into())).unwrap();
        set_assessed(&conn, "/w/b", Some("b1".into())).unwrap();
        set_assessed(&conn, "/w/a", None).unwrap();
        let marks: BTreeMap<String, String> =
            settings::get_strict(&conn, settings::keys::ASSESSED_WORKTREES)
                .unwrap()
                .unwrap();
        assert_eq!(
            marks,
            BTreeMap::from([("/w/b".to_string(), "b1".to_string())])
        );
    }
}

#[cfg(test)]
mod corpus_cancel_tests {
    use super::*;
    #[test]
    fn missing_corpus_root_is_stable_absence_across_rotations_and_reopen() {
        use crate::claude::transcript::{PopulationControl, PopulationStatus};
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("never-created");
        let db = dir.path().join("absent.db");
        let mut conn = open_db(&db).unwrap();
        let slots = std::sync::Arc::new(tokio::sync::Semaphore::new(1));
        for first in 0..8usize {
            if first == 4 {
                drop(conn);
                conn = open_db(&db).unwrap();
            }
            settings::set(
                &conn,
                settings::keys::CLAUDE_POPULATION_NEXT_LANE,
                &(first % 4),
            )
            .unwrap();
            let out = populate_live_corpus(
                &mut conn,
                Some(&root),
                &PopulationControl::default(),
                &std::sync::Mutex::new(PopulationRegistry::default()),
                &slots,
            );
            for progress in [
                out.metadata.unwrap(),
                out.usage.unwrap(),
                out.indexed.unwrap().population,
            ] {
                assert_eq!(
                    progress.status,
                    PopulationStatus::Complete,
                    "fresh missing root is not failed discovery; first lane {first}"
                );
            }
            assert_eq!(
                conn.query_row("SELECT count(*) FROM claude_corpus_epoch", [], |r| r
                    .get::<_, i64>(0))
                    .unwrap(),
                0,
                "stable absence must not churn epochs"
            );
        }
        std::fs::create_dir_all(root.join("synthetic")).unwrap();
        std::fs::write(
            root.join("synthetic/new.jsonl"),
            "{\"type\":\"user\",\"sessionId\":\"new\",\"message\":{\"content\":\"new history\"}}\n",
        )
        .unwrap();
        let registry = std::sync::Mutex::new(PopulationRegistry::default());
        for _ in 0..4 {
            populate_live_corpus(
                &mut conn,
                Some(&root),
                &PopulationControl::default(),
                &registry,
                &slots,
            );
        }
        assert_eq!(
            conn.query_row("SELECT count(*) FROM claude_index_ledger", [], |r| r
                .get::<_, i64>(0))
                .unwrap(),
            1
        );
    }

    #[test]
    fn missing_root_with_legacy_facts_without_inventory_stays_qualified() {
        use crate::claude::transcript::{PopulationControl, PopulationStatus};
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("missing");
        let mut conn = open_db(&dir.path().join("legacy.db")).unwrap();
        conn.execute("INSERT INTO claude_session(session_id,first_seen_at) VALUES('legacy','2026-01-01T00:00:00Z')", []).unwrap();
        conn.execute("INSERT INTO claude_session_pr(session_id,repo,number,url,first_seen_at) VALUES('legacy','octocat/hello-world',1,'https://github.com/octocat/hello-world/pull/1','fixture')", []).unwrap();
        let slots = std::sync::Arc::new(tokio::sync::Semaphore::new(1));
        for first in 0..4usize {
            settings::set(&conn, settings::keys::CLAUDE_POPULATION_NEXT_LANE, &first).unwrap();
            let out = populate_live_corpus(
                &mut conn,
                Some(&root),
                &PopulationControl::default(),
                &std::sync::Mutex::new(PopulationRegistry::default()),
                &slots,
            );
            for progress in [
                out.metadata.unwrap(),
                out.usage.unwrap(),
                out.indexed.unwrap().population,
            ] {
                assert_eq!(progress.status, PopulationStatus::Deferred);
                assert!(!progress.total_known);
            }
        }
        assert_eq!(
            conn.query_row("SELECT count(*) FROM claude_session", [], |r| r
                .get::<_, i64>(0))
                .unwrap(),
            1
        );
        assert_eq!(
            conn.query_row("SELECT count(*) FROM claude_session_pr", [], |r| r
                .get::<_, i64>(0))
                .unwrap(),
            1
        );
        assert_eq!(
            conn.query_row("SELECT count(*) FROM claude_corpus_epoch", [], |r| r
                .get::<_, i64>(0))
                .unwrap(),
            0
        );
    }

    #[test]
    fn disappeared_corpus_root_preserves_accepted_index_and_links() {
        use crate::claude::transcript::PopulationControl;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("projects");
        std::fs::create_dir_all(root.join("synthetic")).unwrap();
        std::fs::write(root.join("synthetic/stable.jsonl"), "{\"type\":\"user\",\"sessionId\":\"stable\",\"message\":{\"content\":\"https://github.com/octocat/hello-world/pull/1\"}}\n").unwrap();
        use std::io::Write;
        writeln!(std::fs::OpenOptions::new().append(true).open(root.join("synthetic/stable.jsonl")).unwrap(), "{}", serde_json::json!({"type":"pr-link","sessionId":"stable","prNumber":1,"prUrl":"https://github.com/octocat/hello-world/pull/1","prRepository":"octocat/hello-world","timestamp":"2026-09-11T12:00:00.000Z"})).unwrap();
        let db = dir.path().join("retained.db");
        let mut conn = open_db(&db).unwrap();
        crate::claude::linkscan::reset(&conn, 0).unwrap();
        let registry = std::sync::Mutex::new(PopulationRegistry::default());
        let slots = std::sync::Arc::new(tokio::sync::Semaphore::new(1));
        let counts = |conn: &rusqlite::Connection| {
            [
                "claude_index_ledger",
                "claude_link_checkpoint",
                "claude_session_pr",
            ]
            .map(|table| {
                conn.query_row(&format!("SELECT count(*) FROM {table}"), [], |r| {
                    r.get::<_, i64>(0)
                })
                .unwrap()
            })
        };
        // Discovery and every lane run on wall-clock slices, so how many
        // passes acceptance takes depends on the runner. One pass suffices
        // locally; four left a table empty on a contended Windows runner
        // (#2097, after #1977), cause unconfirmed. This test is about what
        // survives the root disappearing, so set up until the source is
        // actually accepted rather than for a fixed count.
        let mut accepted = false;
        let mut last = Vec::new();
        for pass in 0..32 {
            let out = populate_live_corpus(
                &mut conn,
                Some(&root),
                &PopulationControl::default(),
                &registry,
                &slots,
            );
            if counts(&conn) == [1, 1, 1] {
                accepted = true;
                break;
            }
            // Lane errors are logged and swallowed by design, so keep what the
            // pass reported: a repeat of #2097 then says which lane, and why.
            last.push(format!(
                "pass {pass}: rows={:?} index={:?} links={:?} metadata={:?} usage={:?}",
                counts(&conn),
                out.index_health,
                out.links
                    .map(|l| (l.links_added, l.deferred, l.stopped, l.unreadable.len())),
                out.metadata.map(|p| p.status),
                out.usage.map(|p| p.status),
            ));
        }
        assert!(
            accepted,
            "setup never accepted the source:\n{}",
            last.join("\n")
        );
        let epoch: (i64, i64) = conn
            .query_row(
                "SELECT accepted,staging FROM claude_corpus_epoch",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        for table in [
            "claude_index_ledger",
            "claude_link_checkpoint",
            "claude_session_pr",
        ] {
            assert_eq!(
                conn.query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r
                    .get::<_, i64>(0))
                    .unwrap(),
                1
            );
        }
        // Windows refuses this rename while population holds any handle inside
        // the root (#1977); Linux allows it, so assert the cause directly.
        #[cfg(target_os = "linux")]
        assert_eq!(
            crate::claude::corpus_probe::open_handles_under(&root),
            Vec::<std::path::PathBuf>::new()
        );
        std::fs::rename(&root, dir.path().join("retained-projects")).unwrap();
        drop(conn);
        let mut conn = open_db(&db).unwrap();
        for _ in 0..8 {
            populate_live_corpus(
                &mut conn,
                Some(&root),
                &PopulationControl::default(),
                &registry,
                &slots,
            );
        }
        assert_eq!(
            conn.query_row(
                "SELECT accepted,staging FROM claude_corpus_epoch",
                [],
                |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?))
            )
            .unwrap(),
            epoch
        );
        for table in [
            "claude_index_ledger",
            "claude_link_checkpoint",
            "claude_session_pr",
        ] {
            assert_eq!(
                conn.query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r
                    .get::<_, i64>(0))
                    .unwrap(),
                1,
                "missing root must preserve {table}"
            );
        }
        std::fs::rename(dir.path().join("retained-projects"), &root).unwrap();
        for _ in 0..4 {
            populate_live_corpus(
                &mut conn,
                Some(&root),
                &PopulationControl::default(),
                &registry,
                &slots,
            );
        }
        assert_eq!(
            conn.query_row("SELECT count(*) FROM claude_index_ledger", [], |r| r
                .get::<_, i64>(0))
                .unwrap(),
            1
        );
    }

    #[test]
    fn durable_pause_survives_reopen_and_automatic_admission_until_explicit_resume() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("pause.db");
        let mut conn = open_db(&path).unwrap();
        let registry = std::sync::Mutex::new(PopulationRegistry::default());
        let old = crate::claude::transcript::PopulationControl::discovery();
        admit_population_state(&mut conn, &registry, &old, false).unwrap();
        registry.lock().unwrap().cancel();
        persist_population_pause(&mut conn, &registry).unwrap();
        drop(conn);
        let mut conn = open_db(&path).unwrap();
        let restarted = std::sync::Mutex::new(PopulationRegistry::default());
        let automatic = crate::claude::transcript::PopulationControl::discovery();
        admit_population_state(&mut conn, &restarted, &automatic, false).unwrap();
        assert!(
            automatic.stopped(),
            "automatic admission after restart must remain paused"
        );
        let explicit = crate::claude::transcript::PopulationControl::discovery();
        admit_population_state(&mut conn, &restarted, &explicit, true).unwrap();
        assert!(!explicit.stopped());
        assert!(old.stopped());
        assert!(automatic.stopped());
        let next = crate::claude::transcript::PopulationControl::discovery();
        admit_population_state(
            &mut conn,
            &std::sync::Mutex::new(PopulationRegistry::default()),
            &next,
            false,
        )
        .unwrap();
        assert!(!next.stopped());
    }

    #[test]
    fn delayed_cancel_persistence_cannot_override_explicit_resume() {
        let dir = tempfile::tempdir().unwrap();
        let mut conn = open_db(&dir.path().join("pause.db")).unwrap();
        let registry = std::sync::Mutex::new(PopulationRegistry::default());
        registry.lock().unwrap().cancel();
        let resumed = crate::claude::transcript::PopulationControl::discovery();
        admit_population_state(&mut conn, &registry, &resumed, true).unwrap();
        persist_population_pause(&mut conn, &registry).unwrap();
        assert!(
            !settings::get_strict::<bool>(&conn, settings::keys::CLAUDE_POPULATION_PAUSED)
                .unwrap()
                .unwrap_or(false)
        );
        assert!(!resumed.stopped());
    }

    #[test]
    fn automatic_live_pass_does_not_touch_corpus_while_durably_paused_or_busy() {
        use crate::background::IndexOutcome;
        let dir = tempfile::tempdir().unwrap();
        let mut conn = open_db(&dir.path().join("pause.db")).unwrap();
        let registry = std::sync::Mutex::new(PopulationRegistry::default());
        registry.lock().unwrap().cancel();
        persist_population_pause(&mut conn, &registry).unwrap();
        let restarted = std::sync::Mutex::new(PopulationRegistry::default());
        let slots = std::sync::Arc::new(tokio::sync::Semaphore::new(1));
        // A non-directory would produce a scan fault if admission reached it.
        let root = dir.path().join("not-a-directory");
        std::fs::write(&root, "do not scan").unwrap();
        let paused = populate_live_corpus(
            &mut conn,
            Some(&root),
            &crate::claude::transcript::PopulationControl::default(),
            &restarted,
            &slots,
        );
        assert_eq!(paused.index_health, IndexOutcome::Paused);
        assert!(paused.indexed.is_none() && paused.metadata.is_none() && paused.usage.is_none());
        let resume = crate::claude::transcript::PopulationControl::discovery();
        admit_population_state(&mut conn, &restarted, &resume, true).unwrap();
        let permit = slots.clone().try_acquire_owned().unwrap();
        let busy = populate_live_corpus(
            &mut conn,
            Some(&root),
            &crate::claude::transcript::PopulationControl::default(),
            &restarted,
            &slots,
        );
        assert_eq!(busy.index_health, IndexOutcome::Busy);
        assert!(busy.indexed.is_none());
        drop(permit);
    }

    #[test]
    fn accepted_index_progress_precedes_slow_incomplete_discovery() {
        use crate::claude::{corpus_probe, transcript::PopulationControl};
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("projects");
        let project = root.join("synthetic");
        std::fs::create_dir_all(&project).unwrap();
        let source = project.join("accepted.jsonl");
        let body = |text: &str| {
            format!("{{\"type\":\"user\",\"sessionId\":\"accepted\",\"message\":{{\"content\":\"{text}\"}}}}\n")
        };
        std::fs::write(&source, body("initial")).unwrap();
        let mut conn = open_db(&dir.path().join("progress.db")).unwrap();
        let registry = std::sync::Mutex::new(PopulationRegistry::default());
        let slots = std::sync::Arc::new(tokio::sync::Semaphore::new(1));
        corpus_probe::configure(std::time::Duration::from_millis(1100), None);
        populate_live_corpus(
            &mut conn,
            Some(&root),
            &PopulationControl::default(),
            &registry,
            &slots,
        );
        corpus_probe::configure(std::time::Duration::ZERO, None);
        // One bounded pass is not a fixture certificate on a contended runner.
        // Force that setup split above, then continue until the real index has
        // accepted the source before testing index-before-discovery ordering.
        let mut certified = false;
        for _ in 0..32 {
            let out = populate_live_corpus(
                &mut conn,
                Some(&root),
                &PopulationControl::default(),
                &registry,
                &slots,
            );
            let progress = &out.indexed.as_ref().unwrap().population;
            if progress.status == crate::claude::transcript::PopulationStatus::Complete
                && progress.total_known
                && progress.total == 1
                && progress.completed == 1
                && progress.failed == 0
            {
                certified = true;
                break;
            }
        }
        assert!(
            certified,
            "fixture setup never obtained certified index coverage"
        );
        std::fs::write(&source, body("accepted changed progress")).unwrap();
        for i in 0..256 {
            std::fs::write(project.join(format!("extra-{i}.jsonl")), "").unwrap();
        }
        settings::set(&conn, settings::keys::CLAUDE_POPULATION_NEXT_LANE, &3usize).unwrap();
        let control = PopulationControl::default();
        corpus_probe::configure(
            std::time::Duration::from_micros(100),
            Some((64, control.clone())),
        );
        let result = populate_live_corpus(&mut conn, Some(&root), &control, &registry, &slots);
        corpus_probe::configure(std::time::Duration::ZERO, None);
        assert_eq!(
            result.indexed.unwrap().indexed,
            1,
            "accepted source must publish before slow discovery exhausts the pass"
        );
        let found:i64=conn.query_row("SELECT count(*) FROM claude_transcript_fts WHERE claude_transcript_fts MATCH 'changed'",[],|r|r.get(0)).unwrap();
        assert_eq!(found, 1);
    }

    // Test-only bounded convergence, not an extension of any production slice.
    // Each call still uses the real one-second discovery and lane deadlines.
    fn fixture_is_certified(out: &LivePopulation) -> bool {
        use crate::claude::transcript::PopulationStatus;
        let progress = [
            out.metadata.as_ref().unwrap(),
            out.usage.as_ref().unwrap(),
            &out.indexed.as_ref().unwrap().population,
        ];
        for p in progress {
            assert!(matches!(
                p.status,
                PopulationStatus::Complete | PopulationStatus::Deferred
            ));
            assert_eq!(p.failed, 0);
        }
        let link = out.links.as_ref().unwrap();
        assert!(link.stopped.is_none());
        assert!(link.unreadable.is_empty());
        progress.iter().all(|p| {
            p.status == PopulationStatus::Complete
                && p.total_known
                && p.total == 1
                && p.completed == 1
        }) && link.deferred == 0
            && !link.not_started
    }

    #[test]
    fn stable_inventory_completes_all_lanes_across_rotations_without_body_rereads() {
        use crate::claude::transcript::PopulationControl;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("projects");
        let project = root.join("synthetic");
        std::fs::create_dir_all(&project).unwrap();
        std::fs::write(project.join("stable.jsonl"), "{\"type\":\"user\",\"sessionId\":\"stable\",\"timestamp\":\"2026-01-01T00:00:00Z\",\"cwd\":\"/synthetic\",\"message\":{\"content\":\"stable source\"}}\n").unwrap();
        let path = dir.path().join("stable.db");
        let mut conn = open_db(&path).unwrap();
        crate::claude::linkscan::reset(&conn, 0).unwrap();
        let registry = std::sync::Mutex::new(PopulationRegistry::default());
        let slots = std::sync::Arc::new(tokio::sync::Semaphore::new(1));
        // Setup must actually certify all lanes; a fixed number of warmups
        // cannot establish authority on a slow or contended filesystem.
        let mut certified = false;
        for _ in 0..32 {
            let out = populate_live_corpus(
                &mut conn,
                Some(&root),
                &PopulationControl::default(),
                &registry,
                &slots,
            );
            if fixture_is_certified(&out) {
                certified = true;
                break;
            }
        }
        assert!(certified, "fixture setup never obtained certified coverage");
        drop(conn);
        let mut conn = open_db(&path).unwrap();
        for first in 0..4usize {
            let mut certified = false;
            for attempt in 0..32 {
                settings::set(&conn, settings::keys::CLAUDE_POPULATION_NEXT_LANE, &first).unwrap();
                #[cfg(feature = "enterprise-harness")]
                crate::enterprise_harness::resources::take_read_capture();
                // Deterministically split the fresh epoch once. Subsequent calls
                // resume it under the same production slice, without delay.
                crate::claude::corpus_probe::configure(
                    if attempt == 0 {
                        std::time::Duration::from_millis(1100)
                    } else {
                        std::time::Duration::ZERO
                    },
                    None,
                );
                let out = populate_live_corpus(
                    &mut conn,
                    Some(&root),
                    &PopulationControl::default(),
                    &registry,
                    &slots,
                );
                crate::claude::corpus_probe::configure(std::time::Duration::ZERO, None);
                #[cfg(feature = "enterprise-harness")]
                assert_eq!(
                    crate::enterprise_harness::resources::take_read_capture(),
                    [0; 4],
                    "unchanged rotation {first}, continuation {attempt} must not reread bodies"
                );
                let complete = fixture_is_certified(&out);
                if attempt == 0 {
                    assert!(!complete, "forced split must remain qualified");
                }
                if complete {
                    certified = true;
                    break;
                }
            }
            assert!(
                certified,
                "rotation {first} never obtained certified coverage"
            );
        }
    }

    #[test]
    fn expensive_usage_cannot_keep_index_behind_it_across_ticks_and_restart() {
        use crate::claude::population_schedule::Lane;
        use crate::claude::transcript::{PopulationControl, PopulationStatus};
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("projects");
        let project = root.join("synthetic");
        std::fs::create_dir_all(&project).unwrap();
        std::fs::write(project.join("small.jsonl"),
            "{\"type\":\"user\",\"sessionId\":\"small\",\"timestamp\":\"2026-01-01T00:00:00Z\",\"message\":{\"content\":\"searchable fairness fixture\"}}\n").unwrap();
        let path = dir.path().join("fair.db");
        let registry = std::sync::Mutex::new(PopulationRegistry::default());
        let slots = std::sync::Arc::new(tokio::sync::Semaphore::new(1));
        let mut conn = open_db(&path).unwrap();
        crate::claude::linkscan::reset(&conn, 0).unwrap();
        // Establish membership without running any body-processing lane. The
        // fairness assertion must not depend on first-discovery speed.
        let mut discovery = crate::claude::corpus_inventory::DiscoveryRuntime::default();
        let mut certified = false;
        for _ in 0..32 {
            let slice = crate::claude::corpus_inventory::reconcile_corpus(
                &mut conn,
                &root,
                &PopulationControl::default(),
                &mut discovery,
            )
            .unwrap();
            if slice.authoritative {
                certified = true;
                break;
            }
        }
        assert!(certified, "membership setup never certified");
        let before: i64 = conn
            .query_row("SELECT count(*) FROM claude_transcript_fts", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(before, 0, "setup must not pre-index the fairness fixture");
        settings::set(&conn, settings::keys::CLAUDE_POPULATION_NEXT_LANE, &2usize).unwrap();
        let mut expired = false;
        let first = populate_live_corpus_with_controls(
            &mut conn,
            Some(&root),
            &PopulationControl::default(),
            &registry,
            &slots,
            &mut |lane, root| {
                if lane == Lane::Usage {
                    expired = true;
                }
                if expired {
                    root.with_budget(std::time::Duration::ZERO)
                } else {
                    lane.control(root)
                }
            },
        );
        assert_eq!(first.usage.unwrap().status, PopulationStatus::TimedOut);
        assert_eq!(
            first.indexed.unwrap().population.status,
            PopulationStatus::TimedOut
        );
        drop(conn);
        let mut conn = open_db(&path).unwrap();
        expired = false;
        crate::claude::corpus_probe::configure(std::time::Duration::from_millis(1100), None);
        let mut second_order = Vec::new();
        let second = populate_live_corpus_with_controls(
            &mut conn,
            Some(&root),
            &PopulationControl::default(),
            &registry,
            &slots,
            &mut |lane, root| {
                second_order.push(lane);
                if lane == Lane::Usage {
                    expired = true;
                }
                if expired {
                    root.with_budget(std::time::Duration::ZERO)
                } else {
                    lane.control(root)
                }
            },
        );
        crate::claude::corpus_probe::configure(std::time::Duration::ZERO, None);
        let indexed = second.indexed.unwrap();
        assert_eq!(second_order.first(), Some(&Lane::Index));
        assert_eq!(
            indexed.indexed, 1,
            "the second tick must publish new index work"
        );
        assert_eq!(indexed.population.completed, 1);
        assert_eq!(
            indexed.population.status,
            PopulationStatus::Deferred,
            "forced split qualifies coverage without discarding index progress"
        );
        let found:i64=conn.query_row("SELECT count(*) FROM claude_transcript_fts WHERE claude_transcript_fts MATCH 'searchable'",[],|r|r.get(0)).unwrap();
        assert_eq!(found, 1, "second-tick progress must be durably searchable");
        assert_eq!(second.usage.unwrap().status, PopulationStatus::TimedOut);
        let mut certified = false;
        for _ in 0..32 {
            let out = populate_live_corpus(
                &mut conn,
                Some(&root),
                &PopulationControl::default(),
                &registry,
                &slots,
            );
            if fixture_is_certified(&out) {
                assert_eq!(out.index_health, crate::background::IndexOutcome::Healthy);
                certified = true;
                break;
            }
        }
        assert!(
            certified,
            "fairness fixture never obtained certified coverage"
        );
    }

    #[test]
    fn live_history_is_consumed_even_when_corpus_is_paused_or_busy() {
        use crate::claude::transcript::PopulationControl;
        for paused in [true, false] {
            let home = tempfile::tempdir().unwrap();
            let _home = crate::auth::test_home::set(home.path());
            let path = home.path().join("history.db");
            let mut conn = open_db(&path).unwrap();
            let registry = std::sync::Mutex::new(PopulationRegistry::default());
            if paused {
                registry.lock().unwrap().cancel();
                persist_population_pause(&mut conn, &registry).unwrap();
            }
            let handoff = crate::claude::handoff::path_in(home.path());
            std::fs::create_dir_all(handoff.parent().unwrap()).unwrap();
            std::fs::write(&handoff, concat!(r#"{"v":1,"event":"SessionStart","session_id":"synthetic-history","ppid":777,"ts":"2026-01-01T00:00:00Z","source":"startup"}"#, "\n")).unwrap();
            let slots = std::sync::Arc::new(tokio::sync::Semaphore::new(0));
            let state = claude_live_pass_with_population(
                &path,
                &PopulationControl::default(),
                &registry,
                &slots,
            )
            .unwrap();
            assert_eq!(state.handoff.runs, 1);
            assert_eq!(
                state.index_health,
                if paused {
                    crate::background::IndexOutcome::Paused
                } else {
                    crate::background::IndexOutcome::Busy
                }
            );
            let count: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM claude_run WHERE session_id='synthetic-history'",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(count, 1);
        }
    }

    #[test]
    fn failed_or_cancelled_resume_never_clears_durable_pause() {
        use crate::claude::transcript::PopulationControl;
        let dir = tempfile::tempdir().unwrap();
        let mut conn = open_db(&dir.path().join("pause.db")).unwrap();
        let registry = std::sync::Mutex::new(PopulationRegistry::default());
        registry.lock().unwrap().cancel();
        persist_population_pause(&mut conn, &registry).unwrap();
        let cancelled = PopulationControl::discovery();
        cancelled.cancel();
        admit_population_state(&mut conn, &registry, &cancelled, true).unwrap();
        assert!(
            settings::get_strict::<bool>(&conn, settings::keys::CLAUDE_POPULATION_PAUSED)
                .unwrap()
                .unwrap()
        );
        conn.execute_batch("CREATE TRIGGER reject_resume BEFORE UPDATE ON settings WHEN NEW.key='claude_population_paused' BEGIN SELECT RAISE(FAIL, 'synthetic resume rejection'); END;").unwrap();
        let resumed = PopulationControl::discovery();
        assert!(admit_population_state(&mut conn, &registry, &resumed, true).is_err());
        assert!(registry.lock().unwrap().paused);
        assert!(
            settings::get_strict::<bool>(&conn, settings::keys::CLAUDE_POPULATION_PAUSED)
                .unwrap()
                .unwrap()
        );
        conn.execute_batch("DROP TRIGGER reject_resume; UPDATE settings SET value='broken' WHERE key='claude_population_paused';").unwrap();
        assert!(
            admit_population_state(&mut conn, &registry, &PopulationControl::default(), false)
                .is_err()
        );
    }

    #[tokio::test]
    async fn queued_cancelled_import_cannot_revive_when_a_new_import_resumes() {
        let slots = std::sync::Arc::new(tokio::sync::Semaphore::new(0));
        let mut registry = PopulationRegistry::default();
        let queued = crate::claude::transcript::PopulationControl::discovery();
        registry.register(queued.clone());
        registry.cancel();
        registry.paused = false;
        let resumed = crate::claude::transcript::PopulationControl::discovery();
        registry.register(resumed.clone());
        let cancelled = tokio::time::timeout(
            std::time::Duration::from_millis(250),
            admit_population(slots.clone(), &queued),
        )
        .await
        .unwrap()
        .unwrap();
        assert!(cancelled.is_none());
        slots.add_permits(1);
        assert!(admit_population(slots, &resumed).await.unwrap().is_some());
    }

    #[test]
    fn explicit_cancel_pauses_only_registered_corpus_work_until_resume() {
        let mut registry = PopulationRegistry::default();
        let active = crate::claude::transcript::PopulationControl::discovery();
        let unrelated = crate::claude::transcript::PopulationControl::default();
        registry.register(active.clone());
        registry.cancel();
        assert_eq!(
            active.stop_reason(),
            Some(crate::claude::transcript::PopulationStatus::Cancelled)
        );
        assert!(!unrelated.stopped());
        let next_tick = crate::claude::transcript::PopulationControl::default();
        registry.register(next_tick.clone());
        assert!(next_tick.stopped());
        registry.paused = false;
        let resumed = crate::claude::transcript::PopulationControl::discovery();
        registry.register(resumed.clone());
        assert!(!resumed.stopped());
    }
}

static CLAUDE_POPULATION_SLOTS: std::sync::LazyLock<std::sync::Arc<tokio::sync::Semaphore>> =
    std::sync::LazyLock::new(|| std::sync::Arc::new(tokio::sync::Semaphore::new(2)));

/// Discover local transcripts with cooperative cancellation. Stable metadata and
/// usage commit per file; whole-corpus links and attribution publish atomically.
/// Partial discovery retains prior derived facts and reports qualified progress.
#[tauri::command]
pub async fn claude_import_transcripts(
    app: tauri::AppHandle,
    resume: Option<bool>,
) -> Result<crate::claude::store::Imported, String> {
    let control = crate::claude::transcript::PopulationControl::discovery();
    let _cancel = crate::claude::transcript::CancelPopulation(control.clone());
    let db = db_path(&app);
    let admission_db = db.clone();
    let admission_control = control.clone();
    let registration = tauri::async_runtime::spawn_blocking(move || {
        let mut conn = open_db(&admission_db).map_err(|e| e.to_string())?;
        admit_population_state(
            &mut conn,
            &CLAUDE_POPULATION,
            &admission_control,
            resume.unwrap_or(false),
        )
        .map(|id| PopulationRegistration {
            id,
            registry: &CLAUDE_POPULATION,
        })
    })
    .await
    .map_err(|e| e.to_string())??;
    let Some(permit) = admit_population(CLAUDE_POPULATION_SLOTS.clone(), &control).await? else {
        return Ok(crate::claude::store::Imported {
            population: crate::claude::transcript::PopulationProgress {
                status: crate::claude::transcript::PopulationStatus::Cancelled,
                ..Default::default()
            },
            ..Default::default()
        });
    };
    tauri::async_runtime::spawn_blocking(move || {
        let _permit = permit;
        let _registration = registration;
        // Taken BEFORE the scan reads a byte: a transcript appended while
        // the scan runs has an mtime after this, so the live pass's
        // incremental link read covers it (#1557).
        let since_ms = crate::clock::now().timestamp_millis();
        let root = crate::claude::transcript::projects_dir()
            .ok_or_else(|| "no home directory".to_string())?;
        let mut conn = open_db(&db).map_err(|e| e.to_string())?;
        let mut attempts = 0;
        let imported = loop {
            let generation = crate::claude::transcript::population_generation(&conn, "import")
                .map_err(|e| e.to_string())?;
            let _activity =
                crate::claude::transcript::PopulationActivity::new(&conn, "import", generation);
            let initial = crate::claude::transcript::PopulationProgress {
                phase: crate::claude::transcript::PopulationPhase::Discovery,
                status: crate::claude::transcript::PopulationStatus::Running,
                ..Default::default()
            };
            crate::claude::transcript::persist_progress(&conn, "import", generation, &initial)
                .map_err(|e| e.to_string())?;
            let mut last_progress: Option<std::time::Instant> = None;
            let scan =
                crate::claude::transcript::scan_with_progress(&root, &control, &mut |progress| {
                    if last_progress
                        .is_none_or(|last| last.elapsed() >= std::time::Duration::from_millis(100))
                        || progress.completed == progress.total
                    {
                        if let Err(e) = crate::claude::transcript::persist_progress(
                            &conn, "import", generation, &progress,
                        ) {
                            log::warn!("claude: could not checkpoint discovery progress: {e}");
                        }
                        last_progress = Some(std::time::Instant::now());
                    }
                });
            let imported =
                crate::claude::store::import_controlled_since(&mut conn, scan, &control, since_ms)
                    .map_err(|e| e.to_string())?;
            attempts += 1;
            // At most one discovery restart. Persisted local checkpoints survive;
            // an unstable corpus returns useful partial data without caching its graph.
            if imported.population.status
                != crate::claude::transcript::PopulationStatus::Invalidated
                || attempts >= 2
                || control.stopped()
            {
                break imported;
            }
        };
        Ok(imported)
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Search the transcript corpus by content (#1203, epic #1121).
///
/// The app has always held 1,482 transcripts and 0.83 GB of text and
/// indexed only their metadata, so "find the session where I was
/// debugging the FSEvents thing" was unanswerable from data already on
/// disk. This answers it, over the FTS5 index the live pass populates.
///
/// # An unfinished index may never say "no matches"
///
/// The whole point of the return type. [`SearchAnswer`] carries a
/// three-way [`Verdict`] and its [`Coverage`] together, so there is no
/// way for a caller to render an empty result without the numbers that
/// qualify it:
///
/// | state | what the user reads |
/// |---|---|
/// | hits | the hits |
/// | nothing matched, whole corpus searched | "no matches" |
/// | nothing matched, index still building | "no matches in the 340 of 1,482 sessions indexed so far" |
///
/// The third row is the feature. 6.0 removed that conflation from four
/// other surfaces (#846, #1042, #1044, #1152), and a search box is the
/// place a user is least likely to question an empty result.
///
/// Coverage describes the last observed/indexed corpus. Background population
/// owns discovery and writes; search reads coverage, progress and hits from one
/// committed SQLite snapshot. `spawn_blocking` keeps DB work off the async runtime.
///
/// [`SearchAnswer`]: crate::claude::search::SearchAnswer
/// [`Verdict`]: crate::claude::search::Verdict
/// [`Coverage`]: crate::claude::search::Coverage
///
/// `matching` is which text `query` is matched against (#1519), as
/// `claude_transcript_find` states: absent from the webview, written by
/// `remote::privacy::admit` for a phone.
#[tauri::command]
pub async fn claude_search_transcripts(
    app: tauri::AppHandle,
    query: String,
    limit: Option<usize>,
    matching: Option<crate::remote::privacy::Matching>,
) -> Result<crate::claude::search::SearchAnswer, String> {
    let db = db_path(&app);
    let matching = matching.unwrap_or(crate::remote::privacy::Matching::Unmasked);
    tauri::async_runtime::spawn_blocking(move || {
        let conn = open_db(&db).map_err(|e| e.to_string())?;
        // Stored readback: discovery and its state writes belong to population.
        crate::claude::search::search(&conn, &query, limit.unwrap_or(50), Vec::new(), matching)
            .map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Searchable coverage of the last observed transcript corpus (#1203).
///
/// Separate from the search itself so a UI can state coverage on an
/// EMPTY search box -- "1,482 sessions searchable", or "340 of 1,482
/// indexed so far" -- which is the honest thing to show before anyone
/// has typed. A number that only appears alongside results cannot be
/// shown then, and a search box that says nothing about its own
/// readiness invites the user to read the first empty result as settled.
#[tauri::command]
pub async fn claude_index_coverage(
    app: tauri::AppHandle,
) -> Result<crate::claude::search::Coverage, String> {
    let db = db_path(&app);
    tauri::async_runtime::spawn_blocking(move || {
        let conn = open_db(&db).map_err(|e| e.to_string())?;
        crate::claude::search::coverage(&conn, Vec::new()).map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Every stored Claude Code session, with liveness derived NOW (#917).
///
/// The Claude Code view's only data source. Each row carries a
/// three-state liveness and the resume command that matches its cwd's
/// three-state existence check -- see `claude::sessions` for why both are
/// tri-state and what collapsing either one breaks.
///
/// # Why every ROW, and no paging -- but not every FIELD (#985)
///
/// Every row, still. Paging in SQL would move the sort and the search to
/// a place that cannot answer a keystroke, and would turn "showing 200
/// of 1,474" into a round-trip whose number could disagree with the rows
/// beside it. The frontend caps what it DRAWS and says the real total; it
/// never receives a silently short list, which is the rule #846 exists
/// for.
///
/// What each row CARRIES is bounded instead. Measured on the real
/// corpus, the fields the list renders, searches, filters and counts on
/// are the cheap ones; 65% of the bytes were read only by the detail
/// pane, for the one session the user selected. Those moved to
/// [`claude_session_detail`]. 990 -> 315 bytes per row, 1.392 MB ->
/// 0.443 MB per poll, with search still over the whole corpus, the chip
/// counts still over every row, and the stated total still just
/// `sessions.len()`. `claude::sessions::SessionList` carries the full
/// per-field breakdown and what was rejected.
///
/// # Absent is not zero
///
/// [`SessionList`] carries `registry_failure` and `registry_unreadable`
/// as data. An unreadable `~/.claude/sessions` (it is mode `0700`) means
/// every row's liveness is `Unknown`, and the view has to say that rather
/// than render 1,438 rows of settled-looking answers. An `Err` from here
/// means the DATABASE could not be read, which the view renders as
/// `QueryError` and never as "you have no sessions".
///
/// `spawn_blocking` because it reads a directory, probes the process
/// table and queries SQLite -- all blocking, and none of it belongs on
/// the async runtime.
///
/// [`SessionList`]: crate::claude::sessions::SessionList
#[tauri::command]
pub async fn claude_sessions(
    app: tauri::AppHandle,
) -> Result<crate::claude::sessions::SessionList, String> {
    let db = db_path(&app);
    tauri::async_runtime::spawn_blocking(move || {
        let conn = open_db(&db).map_err(|e| e.to_string())?;
        crate::claude::sessions::list(&conn).map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

/// A compact status per session, for the phone's notifications (#1486).
///
/// `Class::Read` on the remote surface: it is what the phone's background
/// refresh window reads to decide "finished", "waiting" and "errored".
/// It carries NO transcript text -- identifiers, a closed vocabulary and
/// timestamps only (`claude::digest`'s module docs, and its
/// `digest_carries_no_transcript_text` test) -- which is why it has no
/// row in `remote/privacy.rs`'s `TRANSCRIPT_TEXT`: there is nothing in it
/// to mask.
#[tauri::command]
pub async fn claude_session_digest(
    app: tauri::AppHandle,
) -> Result<crate::claude::digest::SessionDigest, String> {
    let db = db_path(&app);
    tauri::async_runtime::spawn_blocking(move || {
        let conn = open_db(&db).map_err(|e| e.to_string())?;
        crate::claude::digest::read(&conn, crate::clock::now()).map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

/// The first thing the user typed in ONE session (#1486), for the phone's
/// opt-in lock-screen snippet.
///
/// Transcript text, so it is listed in `remote/privacy.rs`'s
/// `TRANSCRIPT_TEXT` and masked before it crosses -- and refused outright
/// for a phone whose "read session transcripts" switch is off. Named
/// `transcript` so the masking invariant would catch a missing row.
#[tauri::command]
pub async fn claude_transcript_opening_prompt(
    app: tauri::AppHandle,
    session_id: String,
) -> Result<crate::claude::sessions::OpeningPrompt, String> {
    let db = db_path(&app);
    tauri::async_runtime::spawn_blocking(move || {
        let conn = open_db(&db).map_err(|e| e.to_string())?;
        crate::claude::sessions::opening_prompt(&conn, &session_id).map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

/// The sessions that produced a pull request with this number, in every
/// repository the link table holds (#1545).
///
/// The search box's lookup. A bare `#1234` names no repository, and the
/// tracked open pull requests it used to be resolved against do not hold
/// the merged ones -- so the PR a session made was usually not searched
/// for at all. `store::sessions_for_pr_number` carries the measurement.
///
/// Also the PR detail panel's lookup since #1557, which retired
/// `claude_sessions_for_pr`. That command matched `repo = ?` exactly, so
/// a pull request shown under a transferred repository's NEW owner found
/// none of the links written under the old one. The panel now asks by
/// number and picks its answer with `matchPrLinks`, as the search does,
/// and the two share one cached answer per number.
#[tauri::command]
pub async fn claude_sessions_for_pr_number(
    app: AppHandle,
    number: u64,
) -> Result<Vec<crate::claude::subagent::PrLink>, String> {
    let db = db_path(&app);
    tauri::async_runtime::spawn_blocking(move || {
        let conn = open_db(&db).map_err(|e| e.to_string())?;
        crate::claude::store::sessions_for_pr_number(&conn, number).map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

/// What ONE Claude Code session knows that the list does not carry (#985).
///
/// The other half of the split above: the resume command, the transcript
/// path and its stat, the Claude version, the start time and the run
/// count -- 65% of the old payload, read only by the detail pane. Fetched
/// for the session the user selected rather than pushed for all 1,474 on
/// every 10-second poll.
///
/// # `Ok(None)` is an answer, and not the same as an error
///
/// `None` means the store does not have this id -- what a session
/// deleted between two polls produces, and the view renders it by
/// returning to the list. An `Err` means the DATABASE could not be read,
/// which is a different sentence and a different remedy. Collapsing them
/// would tell a user whose disk is unreadable that their session no
/// longer exists (#846).
///
/// The liveness comes back derived on THIS read rather than copied from
/// the list's, because the detail pane is where the reason is shown and
/// a reason should be as fresh as the verdict it explains.
#[tauri::command]
pub async fn claude_session_detail(
    app: tauri::AppHandle,
    session_id: String,
) -> Result<Option<crate::claude::sessions::SessionDetail>, String> {
    let db = db_path(&app);
    tauri::async_runtime::spawn_blocking(move || {
        let conn = open_db(&db).map_err(|e| e.to_string())?;
        crate::claude::sessions::detail(&conn, &session_id).map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

/// What one session's subagents cost, as a figure of its own (#1002).
///
/// Reads each attributed child's transcript with #959's bounded summariser
/// and sums the four counters SEPARATELY -- never into the parent's own,
/// and never into one blended total. `claude::sessions::SubagentRollup`
/// carries both arguments at length.
///
/// # Why on demand rather than on the list row
///
/// It costs one bounded transcript read per child, and the measured
/// corpus has parents with dozens. Doing it for all 1,524 rows on every
/// 10-second poll is the whole-corpus read that `transcript.rs` and
/// `usage.rs` both exist to avoid. The detail pane asks about one
/// session, which is the bargain `claude_session_usage` already strikes.
///
/// `Class::Read`: it reads files under `~/.claude/projects` and the app's
/// own database, and writes nothing. The phone wants this answer for the
/// same reason the desktop does.
///
/// # Absent is not zero
///
/// A child whose transcript could not be read lands in
/// `SubagentRollup::unreadable` and contributes nothing to the sums, so
/// the totals are a floor the UI must label. `SubagentRollup::observed()`
/// is the gate that stops four zeros rendering as a measurement.
#[tauri::command]
pub async fn claude_subagent_rollup(
    app: tauri::AppHandle,
    session_id: String,
) -> Result<crate::claude::sessions::SubagentRollup, String> {
    let db = db_path(&app);
    // `spawn_blocking` because it reads up to 8 MB per child off disk,
    // which does not belong on the async runtime -- the same reason
    // `claude_session_usage` wraps its own read.
    tauri::async_runtime::spawn_blocking(move || {
        let conn = open_db(&db).map_err(|e| e.to_string())?;
        crate::claude::sessions::subagent_rollup(&conn, &session_id).map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

/// What the hook recorded about ONE session's failures and denials
/// (#1062, #1063, #1064).
///
/// # Why this is its own command and not a field on `claude_session_detail`
///
/// It needs the install status, which `claude_session_detail` does not
/// read -- and reading it there would put a settings-file parse on the
/// path of every detail open. More importantly the two FAIL separately:
/// a detail read that failed must not also cost the user the failure
/// profile, and a failure profile that could not be read must not blank
/// the resume command. `SessionDetail` already carries `registry_failure`
/// for exactly this reason.
///
/// # Cost
///
/// Two indexed queries and one settings parse. No transcript is read: the
/// hook recorded all of this in O(1) as it happened, which is the entire
/// argument for the events existing.
#[tauri::command]
pub async fn claude_session_events(
    app: tauri::AppHandle,
    session_id: String,
) -> Result<crate::claude::events::Observation, String> {
    let db = db_path(&app);
    tauri::async_runtime::spawn_blocking(move || {
        let installed = crate::claude::install::recording_events(&claude_hooks_status()?);
        let conn = open_db(&db).map_err(|e| e.to_string())?;
        crate::claude::events::for_session(&conn, &session_id, &installed)
            .map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

/// The failure and denial profile ACROSS every stored session (#1062,
/// #1063, #1064).
///
/// The more informative of the two views, and #1064 says why: one denial
/// is noise, the same denial forty times is a finding, and only the
/// cross-session view can tell them apart.
///
/// Carries its own denominators -- see [`crate::claude::events::Corpus`].
/// A profile over 3 observed sessions out of 1,461 stored is a very
/// different statement from the same profile over all of them, and
/// without the denominator the two render identically.
#[tauri::command]
pub async fn claude_event_profile(
    app: tauri::AppHandle,
) -> Result<crate::claude::events::Corpus, String> {
    let db = db_path(&app);
    tauri::async_runtime::spawn_blocking(move || {
        let installed = crate::claude::install::recording_events(&claude_hooks_status()?);
        let conn = open_db(&db).map_err(|e| e.to_string())?;
        crate::claude::events::across_sessions(&conn, &installed).map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

/// What one pass over both live sources found (#913, epic #910).
///
/// The two halves are returned together because they are ONE answer to
/// "what are my Claude sessions doing", and because separating them would
/// let a UI render a sweep against a stale consumption or vice versa.
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct ClaudeLiveState {
    #[serde(skip)]
    pub(crate) index_health: crate::background::IndexOutcome,
    /// Links the link lane added this pass. Not on the wire; read by
    /// [`ClaudeLiveState::population_changed`].
    #[serde(skip)]
    pub(crate) links_added: usize,
    pub metadata_population: Option<crate::claude::transcript::PopulationProgress>,
    pub usage_population: Option<crate::claude::transcript::PopulationProgress>,
    /// What the hook's handoff file contributed.
    pub handoff: crate::claude::handoff::Consumed,
    /// What the registry sweep contributed, including crashes found.
    pub sweep: crate::claude::crash::Recorded,
    /// The sessions the registry says are running right now, with the
    /// pid, `procStart`, `cwd` and `name` it carries. Returned as data so
    /// the list view (#917) can show live rows without asking a second
    /// time and getting a different moment's answer.
    pub running: Vec<crate::claude::registry::Live>,
    /// Registry records whose liveness could not be confirmed. NOT folded
    /// into `running`: migration 11's NULL `pid_start_time` means "cannot
    /// confirm", which must read as Unknown rather than Running.
    pub unconfirmed: Vec<crate::claude::registry::Live>,
    /// What the transcript content index did this pass (#1203).
    ///
    /// `None` when the pass could not scan the corpus at all, which is a
    /// different state from an index that ran and found nothing to do --
    /// the same absent-is-not-zero line the fields above draw. Its
    /// `unreadable` is the count #1145's failure reporting consumes: a
    /// transcript that could not be indexed is a known gap in what a
    /// search can cover, not a silent absence.
    pub indexed: Option<crate::claude::search::Indexed>,
}

/// What one live pass observed, as the Claude summary views would see it
/// (#1941). Two passes with equal receipts and no writes changed nothing
/// those views read.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct PopulationReceipt {
    metadata: Option<crate::claude::transcript::PopulationProgress>,
    usage: Option<crate::claude::transcript::PopulationProgress>,
    handoff: crate::claude::handoff::Consumed,
    sweep: crate::claude::crash::Recorded,
    indexed: Option<crate::claude::search::Indexed>,
}

impl ClaudeLiveState {
    pub(crate) fn population_receipt(&self) -> PopulationReceipt {
        PopulationReceipt {
            metadata: self.metadata_population.clone(),
            usage: self.usage_population.clone(),
            handoff: self.handoff.clone(),
            sweep: self.sweep.clone(),
            indexed: self.indexed.clone(),
        }
    }

    /// Whether this pass stored anything: hook records, crashes, links,
    /// or sessions written (not skipped as unchanged) by a population lane.
    fn wrote(&self) -> bool {
        let wrote_progress = |p: &Option<crate::claude::transcript::PopulationProgress>| {
            p.as_ref().is_some_and(|p| p.completed > p.unchanged)
        };
        self.handoff.runs > 0
            || self.handoff.sessions > 0
            || self.sweep.crashed > 0
            || self.links_added > 0
            || wrote_progress(&self.metadata_population)
            || wrote_progress(&self.usage_population)
            || self
                .indexed
                .as_ref()
                .is_some_and(|i| i.indexed > 0 || i.population.completed > i.population.unchanged)
    }

    /// Whether `claude-population-updated` should fire after this pass.
    ///
    /// It used to fire after EVERY pass, once a minute, and each one makes
    /// the frontend invalidate and refetch five Claude summary queries
    /// (#1941). Now only when the pass wrote something, or what it observed
    /// differs from the previous pass (a total moved, a lane failed or
    /// recovered, a session started) -- erring toward an extra event,
    /// which costs a refetch, over a missed one, which leaves a view stale.
    /// The first pass always fires: there is nothing to compare it with.
    pub(crate) fn population_changed(&self, previous: Option<&PopulationReceipt>) -> bool {
        self.wrote() || previous != Some(&self.population_receipt())
    }
}

/// Consume the hook's handoff file and sweep the live session registry
/// (#913, epic #910).
///
/// Two sources, one pass, in this order and for this reason: the sweep
/// resolves each pid's `procStart`, and the consumer needs those to fill
/// `pid_start_time`. The hook cannot supply it -- reading its own
/// parent's start time is `sysctl` work inside a 1.5 second budget -- and
/// this side gets it from a file read it is doing anyway.
///
/// # Polling, not a watcher
///
/// Called on a timer. `notify` is not a dependency and adding one would
/// buy the exact failure this epic forbids: a dead FSEvents stream
/// reports "no new sessions" indistinguishably from "the watch died", and
/// on macOS it dies silently. A poll that stops shows up as a log that
/// stops.
///
/// # Absent is not zero
///
/// Every count that could not be read reaches the caller as data --
/// `handoff.unparseable`, `handoff.unknown_version`, `sweep.unreadable`,
/// both `write_failures`. An `Err` means the source could not be read at
/// all, which the UI must render as a failure rather than as "no
/// sessions": the two have opposite remedies and the second is alarming
/// when it is false (#846, where a `= []` default made a REJECTED scan
/// read as "no CLAUDE.md files in this repository").
///
/// # What it writes
///
/// Its own database, plus a truncation of Headstate's OWN handoff file
/// after the records in it are committed. Nothing else under `~/.claude`
/// is written: the registry belongs to Claude Code and one of those files
/// is rewritten by its owner every few seconds.
#[tauri::command]
pub async fn claude_poll_live(app: tauri::AppHandle) -> Result<ClaudeLiveState, String> {
    let db = db_path(&app);
    let control = crate::claude::transcript::PopulationControl::default();
    let _cancel = crate::claude::transcript::CancelPopulation(control.clone());
    tauri::async_runtime::spawn_blocking(move || claude_live_pass_controlled(&db, &control))
        .await
        .map_err(|e| e.to_string())?
}

/// One pass over both live sources, synchronously (#947).
///
/// Extracted from [`claude_poll_live`] so the background timer in
/// `lib.rs` and the command share ONE implementation. The ordering rules
/// below are safety properties, and two copies of them is two things to
/// keep in step -- which is the drift `CLAUDE_PAGES` and `HEALTH_PAGES`
/// exist to prevent, applied to a pair of orderings rather than a pair of
/// lists.
///
/// Sync on purpose: both callers already have a blocking context. The
/// command wraps it in `spawn_blocking`, and the timer is its own thread.
pub fn claude_live_pass(db: &std::path::Path) -> Result<ClaudeLiveState, String> {
    claude_live_pass_controlled(db, &crate::claude::transcript::PopulationControl::default())
}

fn claude_live_pass_controlled(
    db: &std::path::Path,
    control: &crate::claude::transcript::PopulationControl,
) -> Result<ClaudeLiveState, String> {
    claude_live_pass_with_population(db, control, &CLAUDE_POPULATION, &CLAUDE_POPULATION_SLOTS)
}

fn claude_live_pass_with_population(
    db: &std::path::Path,
    control: &crate::claude::transcript::PopulationControl,
    registry: &std::sync::Mutex<PopulationRegistry>,
    slots: &std::sync::Arc<tokio::sync::Semaphore>,
) -> Result<ClaudeLiveState, String> {
    {
        let home = crate::auth::home_dir()
            .ok_or_else(|| "no home directory, so ~/.claude cannot be read".to_string())?;

        // The sweep first: it is what resolves `procStart` into the
        // confirmed start times the consumer stores as `pid_start_time`.
        let registry_dir = crate::claude::registry::dir_in(&home);
        let swept = crate::claude::registry::sweep(&registry_dir)?;
        let mut start_times = crate::claude::crash::start_times(&swept);
        // And the confirmed start times of the `.key`-only processes a
        // terminal launch leaves (#1534). The sweep reads only `.json`
        // records, so without these a terminal-launched session's run is
        // stored with a NULL start time and its process can never be
        // named. A `.json`'s own time wins where both exist.
        let keyed = crate::claude::liveness::read_registry(&registry_dir);
        if !keyed.unnamed.is_empty() {
            let pids: Vec<u32> = keyed.unnamed.iter().map(|u| u.pid).collect();
            let probe = crate::claude::liveness::SysinfoProbe::for_pids(&pids);
            for (pid, t) in crate::claude::liveness::unnamed_start_times(&probe, &keyed) {
                start_times.entry(pid).or_insert(t);
            }
        }

        let mut conn = open_db(db).map_err(|e| e.to_string())?;
        let sweep = crate::claude::crash::record(&mut conn, &swept)?;

        // A stored offset that cannot be read falls back to zero, which
        // re-reads the file. That is the safe direction: re-reading is a
        // no-op by construction, whereas guessing a non-zero offset would
        // skip records permanently.
        let offset = crate::claude::handoff::Offset(
            crate::store::settings::get::<u64>(&conn, settings::keys::CLAUDE_HANDOFF_OFFSET)
                .unwrap_or(None)
                .unwrap_or(0),
        );
        let handoff = crate::claude::handoff::consume(
            &mut conn,
            &crate::claude::handoff::path_in(&home),
            offset,
            &start_times,
        )?;
        // Persisted AFTER the consume committed. The reverse order would
        // advance the offset past records that never reached the
        // database, and nothing would ever read them again.
        if let Err(e) = crate::store::settings::set(
            &conn,
            settings::keys::CLAUDE_HANDOFF_OFFSET,
            &handoff.offset,
        ) {
            // Not a failure of the pass: the records are stored. The cost
            // is that the next pass re-reads them, which the upserts make
            // a no-op. Said out loud rather than swallowed.
            log::warn!("claude: could not persist the handoff offset: {e}");
        }

        // History and crash detection stay available even when corpus work is
        // paused, cancelled or waiting for admission.
        let root = crate::claude::transcript::projects_dir();
        let population = populate_live_corpus(&mut conn, root.as_deref(), control, registry, slots);

        Ok(ClaudeLiveState {
            index_health: population.index_health,
            links_added: population.links_added,
            metadata_population: population.metadata,
            usage_population: population.usage,
            handoff,
            sweep,
            running: swept.running,
            unconfirmed: swept.unknown,
            indexed: population.indexed,
        })
    }
}

#[derive(Default)]
struct LivePopulation {
    links_added: usize,
    #[cfg(any(test, feature = "enterprise-harness"))]
    links: Option<crate::claude::linkscan::Refreshed>,
    #[cfg(feature = "enterprise-harness")]
    link_errors: Vec<String>,
    indexed: Option<crate::claude::search::Indexed>,
    metadata: Option<crate::claude::transcript::PopulationProgress>,
    usage: Option<crate::claude::transcript::PopulationProgress>,
    index_health: crate::background::IndexOutcome,
}

fn populate_live_corpus(
    conn: &mut rusqlite::Connection,
    root: Option<&std::path::Path>,
    control: &crate::claude::transcript::PopulationControl,
    registry: &std::sync::Mutex<PopulationRegistry>,
    slots: &std::sync::Arc<tokio::sync::Semaphore>,
) -> LivePopulation {
    populate_live_corpus_with_controls(conn, root, control, registry, slots, &mut |lane, root| {
        lane.control(root)
    })
}

fn populate_live_corpus_with_controls(
    conn: &mut rusqlite::Connection,
    root: Option<&std::path::Path>,
    control: &crate::claude::transcript::PopulationControl,
    registry: &std::sync::Mutex<PopulationRegistry>,
    slots: &std::sync::Arc<tokio::sync::Semaphore>,
    control_for_lane: &mut impl FnMut(
        crate::claude::population_schedule::Lane,
        &crate::claude::transcript::PopulationControl,
    ) -> crate::claude::transcript::PopulationControl,
) -> LivePopulation {
    use crate::background::IndexOutcome;
    use crate::claude::population_schedule::{processing_order, Lane};
    use crate::claude::transcript::PopulationStatus;
    let mut out = LivePopulation::default();
    let id = match admit_population_state(conn, registry, control, false) {
        Ok(id) => id,
        Err(error) => {
            out.index_health = IndexOutcome::Failed(error);
            return out;
        }
    };
    let _registration = PopulationRegistration { id, registry };
    if control.stopped() {
        out.index_health = if registry.lock().unwrap_or_else(|e| e.into_inner()).paused {
            IndexOutcome::Paused
        } else if control.stop_reason() == Some(PopulationStatus::TimedOut) {
            IndexOutcome::TimedOut
        } else {
            IndexOutcome::Cancelled
        };
        return out;
    }
    let Ok(_permit) = slots.clone().try_acquire_owned() else {
        out.index_health = IndexOutcome::Busy;
        return out;
    };
    let Some(root) = root else {
        out.index_health = IndexOutcome::Failed("No transcript directory is available".into());
        return out;
    };
    let order = match processing_order(conn) {
        Ok(order) => order,
        Err(error) => {
            out.index_health = IndexOutcome::Failed(error.to_string());
            return out;
        }
    };
    let mut scan = match crate::claude::corpus_inventory::load_population_scan(conn, root, control)
    {
        Ok(scan) => scan,
        Err(error) => {
            out.index_health = IndexOutcome::Failed(error.to_string());
            return out;
        }
    };
    let discovery = registry
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .discovery
        .clone();
    // Rotation is persisted before work: timeout or interruption cannot pin an
    // expensive usage source ahead of the index forever. Each slice shares the
    // root cancellation and is capped by its remaining deadline.
    let mut authoritative = false;
    let mut first_control = None;
    for (position, lane) in order
        .into_iter()
        .chain(std::iter::once(order[0]))
        .enumerate()
    {
        if position == 4 && !authoritative {
            break;
        }
        if position == 1 {
            let mut runtime = discovery.lock().unwrap_or_else(|e| e.into_inner());
            match crate::claude::corpus_inventory::reconcile_corpus(
                conn,
                root,
                control,
                &mut runtime,
            ) {
                Ok(slice) => {
                    authoritative = slice.authoritative;
                    scan = slice.scan;
                }
                Err(error) => {
                    log::warn!("claude: corpus discovery failed: {error}");
                    if let Ok(observed) =
                        crate::claude::corpus_inventory::load_population_scan(conn, root, control)
                    {
                        scan = observed;
                    }
                    scan.unreadable_dirs.push(error.to_string());
                }
            }
        }
        // Revisit the first lane after completed discovery to finalize truthful
        // totals/pruning. Its original deadline is retained; no extra budget.
        let lane_control = if position == 4 {
            first_control.take().expect("first lane has a control")
        } else {
            control_for_lane(lane, control)
        };
        if position == 0 {
            first_control = Some(lane_control.clone());
        }
        match lane {
            Lane::Links => match crate::claude::linkscan::refresh_controlled(
                conn,
                &scan,
                crate::claude::linkscan::BYTES_PER_PASS,
                &lane_control,
            ) {
                Ok(done) => {
                    if !done.unreadable.is_empty() {
                        log::warn!(
                            "claude: link population: {} source failures",
                            done.unreadable.len()
                        );
                    }
                    out.links_added += done.links_added;
                    #[cfg(any(test, feature = "enterprise-harness"))]
                    {
                        out.links = Some(done);
                    }
                }
                Err(error) => {
                    log::warn!("claude: link population failed: {error}");
                    #[cfg(feature = "enterprise-harness")]
                    out.link_errors.push(error.to_string());
                }
            },
            Lane::Metadata => match crate::claude::store::metadata_pass(conn, &scan, &lane_control)
            {
                Ok(progress) => out.metadata = Some(progress),
                Err(error) => log::warn!("claude: metadata population failed: {error}"),
            },
            Lane::Usage => match crate::claude::store::usage_pass(conn, &scan, &lane_control) {
                Ok(done) => out.usage = Some(done.population),
                Err(error) => log::warn!("claude: usage population failed: {error}"),
            },
            Lane::Index => {
                let result =
                    crate::claude::search::index_pass_controlled(conn, &scan, &lane_control)
                        .map_err(|e| e.to_string());
                out.index_health =
                    IndexOutcome::from_index(result.as_ref().map_err(String::as_str));
                out.indexed = result.ok();
            }
        }
    }
    out
}

/// Aggregates for the Claude Code overview page (#921, epic #910).
///
/// Counts over the sessions already in the cache, each classified by the
/// session list's own verdict for its row. It derives NO liveness of its own --
/// see `claude/overview.rs`, which argues why a second derivation on the
/// same page is a defect rather than a convenience.
///
/// # Two failures, kept separate on purpose
///
/// A database that could not be read is an `Err`: there is nothing honest
/// to draw, and a struct of zeros would render 30 chart columns and a
/// "0 resumable" tile that look exactly like a measured quiet month. That
/// is the worst version of the absent-is-not-zero bug because a flat line
/// does not look absent, and #846 is the same defect one view over.
///
/// A live registry that could not be read is NOT an error: every count
/// over stored history is still valid, so the report comes back with
/// `live_failure` set and the page draws the aggregates above a banner
/// saying the running figure cannot be trusted. Refusing the whole page
/// for a 3-file directory would hide 1,461 sessions of real data.
///
/// `spawn_blocking` because it stats one directory per session -- 1,461
/// of them on the development machine, measured at 22-31 ms warm, which
/// is small but is still disk work that does not belong on the async
/// runtime.
#[tauri::command]
pub async fn claude_overview(
    app: tauri::AppHandle,
) -> Result<crate::claude::overview::OverviewReport, String> {
    let db = db_path(&app);
    tauri::async_runtime::spawn_blocking(move || {
        // Every row's verdict comes off the session list itself (#1534),
        // so this page cannot offer Resume on a row the list calls "could
        // not tell".
        let conn = open_db(&db).map_err(|e| e.to_string())?;
        crate::claude::overview::report(&conn, crate::clock::now()).map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

/// What the app has read, against what it holds (#1212, epic #1121).
///
/// The single place that states the corpus's scope, so the coverage
/// caveat on every other Claude figure is stated once instead of
/// re-argued at each call site. `claude/coverage.rs` carries the whole
/// reasoning, including why this is counts-with-denominators and never a
/// score.
///
/// # Why this is cheap where `claude_overview` is not
///
/// `claude_overview` stats one directory per session. This touches no
/// filesystem at all -- three `COUNT`s over Headstate's own cache -- and
/// that bound is deliberate: a panel whose subject is the cost of
/// reading the corpus must not read the corpus to draw itself.
///
/// `spawn_blocking` anyway, because it opens SQLite, which is blocking
/// work that does not belong on the async runtime however small it is.
///
/// A database that could not be read is an `Err`, for the reason
/// `claude_overview` gives one variant of: a struct of zeros would
/// render "0 of 0 sessions" on every row, which looks exactly like an
/// empty corpus. That is the absent-is-not-zero defect committed by the
/// one panel written to prevent it.
#[tauri::command]
pub async fn claude_coverage(
    app: tauri::AppHandle,
) -> Result<crate::claude::coverage::CoverageReport, String> {
    let db = db_path(&app);
    tauri::async_runtime::spawn_blocking(move || {
        let conn = open_db(&db).map_err(|e| e.to_string())?;
        crate::claude::coverage::report(&conn).map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Every running session's resume command, for a restart (#1071).
///
/// The user is about to reboot and wants the lines that bring their
/// sessions back. `claude_overview` cannot answer this: `ClaudeResumable`
/// carries the id and the cwd but not the BUILT command, and rebuilding
/// it on the frontend would reproduce the quoting the review of #918
/// caught -- the id is `path.file_stem()` of an arbitrary `*.jsonl`, not
/// a validated UUID.
///
/// # Why this shares `claude_sessions`' derivation
///
/// It calls `claude::sessions::list` and folds the result, rather than
/// reading the registry a second time. One registry read and one process
/// probe already establish every row's liveness, and a second derivation
/// on the same machine at the same moment is two answers to one question
/// -- #984, where the overview and the session list disagreed about the
/// same rows off the same read.
///
/// The fold is `claude::export::restart_list`, which is where the
/// inclusive-on-uncertainty argument lives: `Running` and `Unknown` are
/// both exported, in separate halves, and only `Dead` is dropped. A
/// session wrongly omitted is work the user rebooted away.
///
/// `spawn_blocking` for the reason `claude_sessions` is: a directory
/// read, a process probe and a SQLite query, none of which belongs on the
/// async runtime.
#[tauri::command]
pub async fn claude_restart_list(
    app: tauri::AppHandle,
) -> Result<crate::claude::export::RestartList, String> {
    let db = db_path(&app);
    tauri::async_runtime::spawn_blocking(move || {
        let conn = open_db(&db).map_err(|e| e.to_string())?;
        let list = crate::claude::sessions::list(&conn).map_err(|e| e.to_string())?;
        Ok(crate::claude::export::restart_list(&list))
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Installed plugins and what they were actually used for (#1075).
///
/// # Why this one is allowed to read the corpus body
///
/// Every other Claude command is bounded precisely so nothing touches
/// the 1.7 GB of transcript bodies on a normal path. This one must: a
/// plugin call can appear anywhere in a file, so the question cannot be
/// answered from a 40-record head and a 16 KB tail.
///
/// It pays for that with migration 16's per-file cache, so the
/// 26-second cold read happens ONCE and every later call reads only
/// transcripts whose mtime or size moved. `claude/plugins.rs` argues the
/// whole design, including why this does not contradict
/// `transcript.rs`'s no-incremental-machinery rule.
///
/// A database that could not be read is an `Err`, for the reason
/// `claude_overview` gives: a struct of zeros would draw a chart and a
/// "0 calls" column that look exactly like a measured absence, and on
/// THIS page that argues for uninstalling a plugin the user relies on.
#[tauri::command]
/// Every skill, subagent and slash command, across every scope (#1129,
/// #1215).
///
/// `claude_plugins` reports which plugins ship a `skills/` directory and
/// nothing about what is in it, so a user could not answer "what
/// subagents do I have". Hand-written definitions -- the ones belonging
/// to no plugin -- were invisible entirely.
///
/// # Three kinds of scope, and no winner between them
///
/// #1129 scanned `~/.claude` alone, which on a machine with ~38
/// repositories hid every project-scoped definition and everything
/// shipped by an installed plugin. This walks all three and stamps each
/// result with its `Source`.
///
/// It does NOT dedupe. A project skill and a user skill with the same
/// name are reported as a `Collision` naming both, because which one
/// Claude Code actually loads is a rule this app has not measured --
/// the argument `claude::definitions`' header makes at length, and the
/// same one `claude::settings::KEYS` makes for its deliberately short
/// list.
///
/// # Why the roots are resolved here
///
/// `definitions::scan_scopes` takes its roots as a parameter so it is
/// testable without a home directory, a settings database or an
/// `installed_plugins.json` -- process-global and app-global state that
/// would race every other test in the binary. Resolving them is this
/// command's job, and the three resolutions fail INDEPENDENTLY: no home
/// directory still leaves the projects worth scanning, and an
/// unreadable plugin inventory still leaves the user root.
///
/// No home directory is a REFUSAL, not an empty inventory: "you have no
/// skills" and "we could not look" are different answers, and the
/// second must not render as the first. It stays a refusal because
/// without a home there are no plugins either, and `~/.claude` is where
/// most definitions live -- a partial answer with that hole in it would
/// be the confident-wrong shape in a new place.
///
/// `spawn_blocking` because this is now N directory walks rather than
/// one, and the invariant test forbids a sync command doing either.
pub async fn claude_definitions(
    app: AppHandle,
) -> Result<crate::claude::definitions::Inventory, String> {
    use crate::claude::definitions as defs;

    let user = defs::user_root()
        .ok_or_else(|| "no home directory is set, so ~/.claude could not be read".to_string())?;
    let scope = discovery_scope(&app).await?;
    // The plugin inventory, read on the blocking pool with everything
    // else. A plugin list we could not read is NOT an error: the user
    // and project scopes are real answers and worth showing, the trade
    // `list_worktrees` states. It surfaces as a `ScopeRefusal` below.
    tauri::async_runtime::spawn_blocking(move || {
        let (repos, repo_refusals) = defs::project_roots(&scope);
        let (installed, plugin_refusal) = installed_plugins();
        let plugins = plugin_roots(installed);
        let roots = defs::roots(Some(user), &repos, &plugins);
        let mut out = defs::scan_scopes(&roots);
        // A directory we could not even walk LOOKING for a `.claude` can
        // hide any number of project scopes, so it is reported with the
        // rest rather than dropped -- the same rule `RepoScan::unreadable`
        // follows one layer up.
        for detail in repo_refusals {
            out.unreadable.push(defs::ScopeRefusal {
                source: defs::Source::Project {
                    path: String::new(),
                },
                detail,
            });
        }
        if let Some(detail) = plugin_refusal {
            out.unreadable.push(defs::ScopeRefusal {
                source: defs::Source::Plugin {
                    name: String::new(),
                    path: String::new(),
                },
                detail,
            });
        }
        out
    })
    .await
    .map_err(|e| e.to_string())
}

/// Every install in `installed_plugins.json`, plus why the inventory
/// could not be read.
///
/// Reads the same `installed_plugins.json` `claude_plugins` does, via
/// `plugins::parse_inventory`, so the two pages name plugins
/// identically.
fn installed_plugins() -> (Vec<crate::claude::plugins::InstalledPlugin>, Option<String>) {
    let Some(dir) = crate::claude::plugins::plugins_dir() else {
        // Unreachable in practice -- the caller already refused without a
        // home -- but stated rather than unwrapped.
        return (Vec::new(), None);
    };
    let path = dir.join("installed_plugins.json");
    let body = match std::fs::read_to_string(&path) {
        Ok(b) => b,
        // An ABSENT inventory is a machine with no plugins, not a
        // failure, and reporting it would make the honest signal
        // worthless -- `absent_directories_are_not_reported_as_unreadable`
        // one layer down.
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return (Vec::new(), None),
        Err(e) => return (Vec::new(), Some(format!("{}: {e}", path.display()))),
    };
    match crate::claude::plugins::parse_inventory(&body) {
        Ok(list) => (list, None),
        Err(e) => (Vec::new(), Some(format!("{}: {e}", path.display()))),
    }
}

/// Installs as the `(name, install_path)` roots `definitions::roots`
/// takes. A plugin with no recorded install path is SKIPPED rather than
/// guessed at: `plugins.rs`'s ownership table records what a derived
/// path rule costs, and inventing one here would attribute a stranger's
/// definitions to a plugin.
fn plugin_roots(installed: Vec<crate::claude::plugins::InstalledPlugin>) -> Vec<(String, String)> {
    installed
        .into_iter()
        .filter_map(|p| p.install_path.map(|ip| (p.name, ip)))
        .collect()
}

#[tauri::command]
/// Every MCP server configured on this machine, and which scope defines
/// it (#1216).
///
/// Before this the app could not name a single MCP tool: the only trace
/// of MCP anywhere in the backend was `plugins.rs` matching a filename
/// to set one boolean, and `~/.claude.json` -- where the configuration
/// actually lives -- was never opened.
///
/// `async` because it reads files, which the
/// `no_sync_command_reaches_a_subprocess_or_a_whole_file` invariant
/// forbids a sync command from doing. The read itself is bounded and
/// READ-ONLY: `~/.claude.json` is Claude Code's live state file,
/// rewritten by its owner while it runs, so this never writes to it and
/// never holds more than `mcp::BUDGET_BYTES` of it.
///
/// No home directory is a REFUSAL, not an empty inventory, for the
/// reason `claude_definitions` gives one line up: "you have no MCP
/// servers" and "we could not look" are different answers, and the
/// second must not render as the first.
pub async fn claude_mcp_servers() -> Result<crate::claude::mcp::Inventory, String> {
    let home = crate::auth::home_dir().ok_or_else(|| {
        "no home directory is set, so ~/.claude.json could not be read".to_string()
    })?;
    let plugins = crate::claude::plugins::plugins_dir()
        .ok_or_else(|| "no home directory is set, so ~/.claude could not be read".to_string())?;
    tauri::async_runtime::spawn_blocking(move || crate::claude::mcp::inventory_in(&home, &plugins))
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn claude_plugins(
    app: tauri::AppHandle,
) -> Result<crate::claude::plugins::PluginsReport, String> {
    let db = db_path(&app);
    tauri::async_runtime::spawn_blocking(move || {
        let conn = open_db(&db).map_err(|e| e.to_string())?;
        crate::claude::plugins::report(&conn, crate::clock::now()).map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Reveal a session's working directory or its transcript in the file
/// manager (#917).
///
/// Modelled on [`reveal_log`], and an app command for the same reason
/// that one is: `generate_handler!` commands are not ACL-gated, while
/// the opener plugin's `open-url` is scoped to http/https in
/// `capabilities/default.json` and would refuse a `file://` path
/// SILENTLY. So this keeps the capability surface unchanged and reports
/// its failures.
///
/// Returns the path on success, so the caller can show where the thing
/// is even where revealing is unsupported.
///
/// # Why it refuses a path it was not given by us
///
/// The argument is a path from a row the frontend already holds, but a
/// remote caller could send any string -- so this is `Class::Local` and
/// the phone cannot reach it at all (it has no Finder to reveal into,
/// which is the stated test). The existence check here is not security,
/// it is honesty: revealing a deleted worktree silently opens the user's
/// home directory on macOS, which looks like the button did something
/// wrong rather than that the directory is one of the 84% that are gone.
#[tauri::command]
pub fn claude_reveal_path(path: String) -> Result<String, String> {
    let p = std::path::Path::new(&path);
    match std::fs::metadata(p) {
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err(format!("{path} no longer exists"))
        }
        // Not "gone": the same distinction `claude::sessions::check_cwd`
        // draws. A permission error means the path may well be there.
        Err(e) => return Err(format!("could not check {path}: {e}")),
    }
    match tauri_plugin_opener::reveal_item_in_dir(p) {
        Ok(()) => Ok(path),
        Err(e) => Err(format!("could not open {path}: {e}")),
    }
}

/// The transcript path a remote caller is allowed to read.
///
/// # Why this guard exists and `claude_reveal_path` has none
///
/// `claude_reveal_path` is `Class::Local`: only this machine's own
/// frontend can reach it, so the path it is handed came from a row the
/// frontend already holds. The two commands below are `Class::Read` --
/// the whole point, since the phone is where the transcript is otherwise
/// unreachable -- and a `Class::Read` command's argument arrives over the
/// pairing transport from a paired device. A paired device is trusted to
/// read Headstate's data; it is not a reason to turn a path parameter
/// into "read any file on this machine and send it back".
///
/// So both commands resolve the path and require it to be a `.jsonl`
/// under `~/.claude/projects`, which is the only place session
/// transcripts live (`transcript.rs`'s walk is what defines that) and is
/// exactly the set of files the session list already names.
///
/// `canonicalize` rather than a string prefix test, because
/// `~/.claude/projects/../../.ssh/id_rsa` has the prefix and is not under
/// the root. It also resolves symlinks, which is the same reason
/// `session_files` uses `file_type` rather than `metadata` -- a symlinked
/// project directory must not become a path into an arbitrary tree.
///
/// # Errors
///
/// Names which test failed, because the remedies differ: a path that is
/// not there is a deleted transcript (`transcript_state` already says so
/// on the row), and a path outside the root is a caller asking for
/// something this command does not serve.
fn claude_transcript_path(path: &str) -> Result<std::path::PathBuf, String> {
    let root = crate::claude::transcript::projects_dir()
        .ok_or_else(|| "could not find your home directory".to_string())?;
    transcript_path_in(&root, path)
}

/// [`claude_transcript_path`] against a given root.
///
/// Split out so the tests cannot reach the developer's own
/// `~/.claude/projects` -- the same rule `claude_settings_target` follows
/// for the settings installer, and for the same reason: a guard tested
/// against the real home directory is a guard tested on one machine's
/// accidents.
pub(crate) fn transcript_path_in(
    root: &std::path::Path,
    path: &str,
) -> Result<std::path::PathBuf, String> {
    // The ROOT is canonicalized too: on macOS `/Users/...` resolves
    // through `/System/Volumes/Data`, so comparing a resolved path
    // against an unresolved root fails on every real machine.
    let root = root
        .canonicalize()
        .map_err(|e| format!("{}: could not be read: {e}", root.display()))?;
    let p = std::path::Path::new(path)
        .canonicalize()
        .map_err(|e| format!("{path}: could not be read: {e}"))?;
    if !p.starts_with(&root) {
        return Err(format!(
            "{path} is not a Claude Code transcript under {}",
            root.display()
        ));
    }
    if p.extension().and_then(|e| e.to_str()) != Some("jsonl") {
        return Err(format!("{path} is not a transcript file"));
    }
    if !p.is_file() {
        return Err(format!("{path} is not a file"));
    }
    Ok(p)
}

/// How much work happened inside one session (#959).
///
/// Summed from the session's OWN transcript, on demand, because the
/// rollup is 11x the cost of the startup scan's head+tail read and must
/// never join it -- `claude::usage`'s module docs carry the measurement.
///
/// # Whole, not bounded (#1086)
///
/// `summarise_whole`, not `summarise`. A SELECTED session is one file the
/// user explicitly asked about, read once, off the runtime. The cap this
/// used to inherit made every figure a floor for exactly the long
/// sessions where the question is real, and the UI then had to say so:
/// the largest transcript in the measured corpus holds 16,748 messages
/// and the capped read reported 1,250 of them.
///
/// MEASURED at 160 ms release for that 76.7 MB file, not the 24 ms #1086
/// predicted -- see `usage::summarise_whole`, which records the
/// disagreement rather than quietly adopting the better number.
///
/// `BUDGET_BYTES` is untouched and still bounds the bulk path -- the
/// 3.8 s figure it defends against is a whole-CORPUS read over 1,502
/// files, which is a different question from this one. See that
/// constant's docs.
///
/// `Class::Read`. It reads one file under `~/.claude/projects` and writes
/// nothing, and the phone wants this answer for the same reason the
/// desktop does -- see `claude_transcript_page` below, which shares
/// the same path guard.
///
/// # Absent is not zero
///
/// An `Err` means the transcript could not be READ. A `Usage` whose
/// `messages` is 0 means it was read and carried no usage block, which is
/// 24 of 1,502 real sessions. The UI must render those differently, and
/// `Usage::observed()` is the gate.
#[tauri::command]
/// Token usage summed across every measured session (#1134).
///
/// Reads the stored rows rather than the transcripts: `usage.rs`
/// measures a whole-corpus read at 3.8 s, which the import pass pays
/// once and a command must not.
pub async fn claude_usage_profile(app: AppHandle) -> Result<crate::claude::usage::Profile, String> {
    let db = db_path(&app);
    tauri::async_runtime::spawn_blocking(move || {
        let conn = open_db(&db).map_err(|e| e.to_string())?;
        crate::claude::store::usage_profile(&conn).map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn claude_session_usage(path: String) -> Result<crate::claude::usage::Usage, String> {
    let p = claude_transcript_path(&path)?;
    // `spawn_blocking` because it reads a whole transcript off disk --
    // 76.7 MB for the largest in the measured corpus -- which does not
    // belong on the async runtime, the same reason `claude_sessions`
    // wraps its query. Removing the byte cap (#1086) makes this MORE
    // load-bearing, not less.
    tauri::async_runtime::spawn_blocking(move || crate::claude::usage::summarise_whole(&p))
        .await
        .map_err(|e| e.to_string())?
}

/// One clipped block's full text, by the record's uuid and the block's
/// index (#1475).
///
/// The "show all 38,210 characters" behind a per-block clip. Full text
/// comes through this bounded fetch rather than by lifting the per-block
/// cap on the page: see `transcript_model::block_text` for the design.
///
/// `offset` is the record's `offset` from the page that showed the block
/// (#1220): with it the fetch reads that one record, streamed, instead of
/// scanning the file. `null`, or an offset that no longer names the
/// record, falls back to the scan.
///
/// `Class::Read`: reads one `.jsonl` through the `claude_transcript_path`
/// guard and writes nothing. Bounded server-side at
/// `transcript_model::FULL_TEXT_CHARS`, and the response says when that
/// bound bit, so the phone cannot be handed a 38 MB tool result by
/// asking for one.
#[tauri::command]
pub async fn claude_transcript_block_text(
    path: String,
    message_id: String,
    index: usize,
    offset: Option<u64>,
) -> Result<crate::claude::transcript_model::TranscriptBlockText, String> {
    let p = claude_transcript_path(&path)?;
    tauri::async_runtime::spawn_blocking(move || {
        crate::claude::transcript_model::block_text(&p, &message_id, index, offset)
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Renew a bounded, expiring metadata observation for an explicitly viewed
/// transcript. Read-class: no durable write, same path and privacy admission
/// as a page read. Errors never include the requested path.
#[tauri::command]
pub async fn claude_transcript_watch(
    app: AppHandle,
    path: String,
) -> Result<crate::claude::activity::WatchLease, String> {
    if !read_ui_prefs(&app).claude_integrations_enabled {
        return Err("Transcript watch refused: integration disabled".into());
    }
    tauri::async_runtime::spawn_blocking(move || crate::claude::activity::register(&path))
        .await
        .map_err(|_| "Transcript activity watch unavailable".to_string())?
}

/// One bounded page of a transcript, before or after a cursor (#1220).
///
/// The viewer's way to "what happened earlier" in a transcript of any
/// size: pages of `transcript_model::TranscriptMessage`, read backwards
/// from the end or from any cursor a previous page returned, each one
/// O(page) wherever it lands. See `claude::transcript_page` for the
/// bounds, the oversized-record rule, the position estimate and where
/// pages are merged (the client, by id, with the seam info each page
/// carries).
///
/// `limit` is the most messages wanted, clamped to
/// `transcript_page::PAGE_MESSAGES`; `null` means that maximum.
///
/// `Class::Read`, and the phone's case is STRONGER than the desktop's:
/// the desktop user can `cat` the file and the companion user cannot
/// reach the machine. One `.jsonl` under `~/.claude/projects` through
/// the `claude_transcript_path` guard, nothing written. Bounded INSIDE the command whatever the
/// caller asks: at most `PAGE_MESSAGES` messages and
/// `transcript_page::PAGE_READ_BOUND` bytes read into memory (percentage
/// anchors additionally allow two bounded 64 KiB alignment reads), and a
/// record over `RECORD_HOLD_BYTES` streamed and clipped rather than
/// held -- so a paired phone paging through a 70 MB transcript is handed
/// one bounded page per call, never the file.
///
/// The position index it consults is built on a worker thread the first
/// time a transcript is paged; the call never waits for it, and says
/// which basis its position figures rest on.
#[tauri::command]
pub async fn claude_transcript_page(
    path: String,
    anchor: crate::claude::transcript_page::PageAnchor,
    direction: crate::claude::transcript_page::PageDirection,
    limit: Option<usize>,
) -> Result<crate::claude::transcript_page::TranscriptWindow, String> {
    let p = claude_transcript_path(&path)?;
    tauri::async_runtime::spawn_blocking(move || {
        crate::claude::transcript_page::page(&p, &anchor, direction, limit)
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Find messages anywhere in ONE transcript (#1484): the turn outline
/// when `query` is null, otherwise every message whose text contains it.
///
/// Not `claude_search_transcripts`, which answers a different question:
/// it searches the corpus index, one row per SESSION built from the
/// first 8 MB of each file, and returns sessions and snippets -- no
/// message ids, and nothing past the 8 MB bound. The viewer needs the
/// message, anywhere in a file of any size, so this streams the one
/// file. Each hit carries a page cursor at its record, so the viewer
/// reads the page holding it with `claude_transcript_page`.
///
/// `Class::Read` on `claude_transcript_page`'s grounds: one `.jsonl`
/// through the `claude_transcript_path` guard, nothing written. Bounded
/// inside the command whatever the caller asks: one record held at a
/// time, at most `transcript_page::FIND_HITS` hits, and
/// `transcript_page::FIND_DEADLINE` of scanning, past which it answers
/// with what it found and says where it stopped.
///
/// `matching` is which text `query` is matched against (#1519). The
/// webview never sends it and matches the real text. A phone's call has
/// it written by `remote::privacy::admit` -- masked unless the call
/// reveals -- so a phone cannot use hit-or-miss to test for a secret.
#[tauri::command]
pub async fn claude_transcript_find(
    path: String,
    query: Option<String>,
    limit: Option<usize>,
    matching: Option<crate::remote::privacy::Matching>,
) -> Result<crate::claude::transcript_page::TranscriptFind, String> {
    let p = claude_transcript_path(&path)?;
    let matching = matching.unwrap_or(crate::remote::privacy::Matching::Unmasked);
    tauri::async_runtime::spawn_blocking(move || {
        crate::claude::transcript_page::find(&p, query.as_deref(), limit, matching)
    })
    .await
    .map_err(|e| e.to_string())?
}

// ---------------------------------------------------------------------
// The repository browser (#1030-#1036, epic #1011). Rust side:
// `repos/mod.rs`, where the git-index listing, the 256 KB bound and the
// containment guard are each argued at length.
// ---------------------------------------------------------------------

/// The repository root the browser was pointed at, RE-DERIVED against the
/// live scan (#1036).
///
/// `caches/mod.rs:520-565` states the rule and its numbered step 4 is the
/// pattern: *"Still not owned by a live project. **Re-derived NOW**: if
/// the project directory came back since the scan, this is no longer an
/// orphan and must not be removed on the strength of a stale verdict."*
///
/// The browser's version of a stale verdict is the sidebar's selection: a
/// path the UI held five minutes ago, over a machine where ~100 sibling
/// worktrees are created and destroyed by agents continuously, so a
/// repository directory vanishing mid-browse is the normal case rather
/// than the edge one.
///
/// It is also what replaces the extension check the transcript guard
/// leans on. `transcript_path_in` has one fixed root, one extension and
/// one file type; this has a caller-chosen root and no extension to
/// check, so WITHOUT this step "browse this repository" is "read any file
/// on this machine", because the caller picks the root. The containment
/// guard is only as strong as the root it contains against.
///
/// A repository in the scan's `unreadable` set is still browsable, and
/// that is deliberate: `RepoScan::is_partial`'s comment says a shortfall
/// is "DELIBERATELY not a reason to discard the repositories that WERE
/// read".
///
/// # Errors
///
/// Its own message, distinct from every path refusal below, because the
/// remedy is different: this one means the SELECTION is stale and the
/// sidebar should clear it, not that the path was wrong.
///
/// # Not a full walk per click (#1952)
///
/// This used to call `list_worktrees` on every `repo_tree` and `repo_file`
/// -- a walk of every root, four git calls per repository and a SQLite
/// write, once per click in the file browser. It now checks the
/// repositories of the last COMPLETED scan over the same roots and
/// exclusions, if that scan is younger than [`SCANNED_REPOS_TTL`], and
/// walks again only on a miss. A hit still requires the directory to
/// canonicalise, so a repository deleted since that scan is refused; a
/// repository removed from the roots changes the scope and misses.
async fn scanned_repo_root(app: AppHandle, repo_path: &str) -> Result<std::path::PathBuf, String> {
    // The same key `list_worktrees` records its scan under.
    let scope = discovery_cache_scope(&discovery_scope(&app).await?);
    scanned_repo_root_with(scanned_repos(), &scope, repo_path, || async move {
        // `list_worktrees` records its result in `scanned_repos()`.
        let scan = list_worktrees(app).await?;
        Ok(scan.repos.into_iter().map(|r| r.path).collect())
    })
    .await
}

/// How long a completed scan may answer `scanned_repo_root` (#1952).
const SCANNED_REPOS_TTL: std::time::Duration = std::time::Duration::from_secs(60);

/// The repositories of the last completed `list_worktrees`, and what it
/// covered.
struct ScannedRepos {
    scope: Vec<String>,
    at: std::time::Instant,
    paths: Vec<String>,
}

fn scanned_repos() -> &'static std::sync::Mutex<Option<ScannedRepos>> {
    static LAST: std::sync::Mutex<Option<ScannedRepos>> = std::sync::Mutex::new(None);
    &LAST
}

fn remember_scanned_repos(scope: &[String], scan: &crate::worktrees::RepoScan) {
    *scanned_repos().lock().unwrap_or_else(|p| p.into_inner()) = Some(ScannedRepos {
        scope: scope.to_vec(),
        at: std::time::Instant::now(),
        paths: scan.repos.iter().map(|r| r.path.clone()).collect(),
    });
}

/// `scanned_repo_root`, with the memo and the walk passed in so a test can
/// count walks (#1952).
async fn scanned_repo_root_with<F, Fut>(
    memo: &std::sync::Mutex<Option<ScannedRepos>>,
    scope: &[String],
    repo_path: &str,
    rescan: F,
) -> Result<std::path::PathBuf, String>
where
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = Result<Vec<String>, String>>,
{
    // Compared on the CANONICAL path, not on the string. The scan reports
    // `/Users/...` and a caller may send the same directory through
    // `/System/Volumes/Data/Users/...` on macOS; two spellings of one
    // directory must not read as two repositories.
    let want = std::path::Path::new(repo_path)
        .canonicalize()
        .map_err(|e| format!("{repo_path}: could not be read: {e}"))?;
    let listed = |paths: &[String]| {
        paths.iter().any(|p| {
            std::path::Path::new(p)
                .canonicalize()
                .is_ok_and(|p| p == want)
        })
    };
    let hit = memo
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .as_ref()
        .is_some_and(|m| {
            m.scope == scope && m.at.elapsed() < SCANNED_REPOS_TTL && listed(&m.paths)
        });
    if hit {
        return Ok(want);
    }
    let paths = rescan().await?;
    if listed(&paths) {
        return Ok(want);
    }
    Err(format!(
        "{repo_path} is no longer one of the scanned repositories"
    ))
}

/// One directory level of a repository, from the git index (#1031).
///
/// `Class::Read`. It lists one directory level and writes nothing -- the
/// same classification `list_worktrees`, `scan_artifacts` and
/// `read_claude_md` already carry -- and the browser is exactly the case
/// where the phone's need is strongest, because the phone cannot reach
/// the machine at all.
///
/// The listing comes from the INDEX rather than from `readdir`, measured
/// at 928x fewer entries and fifty times faster; `repos`' module docs
/// carry the figures. Both limits that make the `Read` row safe -- the
/// containment guard and the re-derived root -- live inside this command,
/// so a phone's `remote_call` inherits them rather than reimplementing
/// them.
///
/// # Absent is not zero
///
/// An `Err` means the directory could not be LISTED: git failed, the path
/// was refused, or the repository is no longer scanned. A `Tree` with no
/// entries means git listed it and it holds no tracked files. Those are
/// different answers with different remedies and the UI must render them
/// differently (#1036).
#[tauri::command]
pub async fn repo_tree(
    app: AppHandle,
    repo_path: String,
    path: String,
) -> Result<crate::repos::Tree, String> {
    let root = scanned_repo_root(app, &repo_path).await?;
    // `spawn_blocking` because it spawns git and stats the directory,
    // which does not belong on the async runtime -- the same reason
    // `list_worktrees` wraps its walk.
    tauri::async_runtime::spawn_blocking(move || crate::repos::tree(&root, &path))
        .await
        .map_err(|e| e.to_string())?
}

/// One file's bounded contents (#1033).
///
/// `Class::Read`. It reads at most 256 KB of one file and writes nothing.
///
/// Every limit lives HERE rather than in the frontend or the phone -- the
/// 256 KB window, the binary refusal and the containment guard -- which
/// is the property that makes the `Read` row safe rather than a second
/// set of limits to keep in sync, the rule `stats_board` is classed by
/// and `claude_transcript_page` restates. A phone that asks for the
/// 275 MB tracked zip is handed 256 KB with the truncation stated,
/// because this command never reads more.
///
/// # Absent is not zero
///
/// Three outcomes, three renderings: an `Err` means the file could not be
/// READ; a response with `binary: true` means it was read and is not
/// text; a response with empty content and `binary: false` means the file
/// is genuinely empty, of which this corpus has real ones (`.gitkeep`).
#[tauri::command]
pub async fn repo_file(
    app: AppHandle,
    repo_path: String,
    path: String,
) -> Result<crate::repos::FileRead, String> {
    let root = scanned_repo_root(app, &repo_path).await?;
    // `spawn_blocking` for the reason `claude_session_usage` gives about
    // its own read: this reads up to 256 KB off disk plus a `stat`, and
    // that does not belong on the async runtime.
    tauri::async_runtime::spawn_blocking(move || crate::repos::file(&root, &path))
        .await
        .map_err(|e| e.to_string())?
}

/// Bring every repository level with its remote default branch (#1012).
///
/// The per-repository refusal set is unchanged: this is **N safe
/// fast-forwards, not one bulk update**, exactly as `remove_worktrees`
/// beside it is "N safe deletions, not one bulk deletion". Each
/// repository's preconditions are re-derived at the moment it is acted
/// on, so a repository that went dirty since the table was drawn is
/// skipped mid-run while the rest proceed.
///
/// # It scans, and it does not take a list from the caller
///
/// The paths come from `list_worktrees`' own scan, run HERE, rather than
/// arriving as an argument from whatever the table was showing. Two
/// reasons, and the second is the one that matters:
///
/// - The table's list may be minutes old, and `caches/mod.rs`'s rule is
///   that the set a bulk action rests on is re-derived at the moment of
///   acting, not trusted from the UI.
/// - A caller-supplied list would make this command a way to pull
///   arbitrary paths. Deriving the set from the configured scan roots
///   keeps the blast radius exactly what the button's label claims, which
///   is the property that makes the `Write` surface row safe for a phone
///   (#1019).
///
/// # The shortfall travels with the result (#1025)
///
/// `scan_dirs_fast_reporting` returns `RepoScan { repos, unreadable }`,
/// and `unreadable` is carried into the report rather than dropped. The
/// run is NOT refused over a partial scan -- unlike `remove_venv`, whose
/// verdict is unsound over an incomplete set, this command's
/// per-repository decision is correct regardless of what the walk missed.
/// What a partial scan invalidates is the word "all", so the report says
/// the census was short and the button names the number it can see.
///
/// Returns immediately? **No** -- unlike `apply_updates_in_background`
/// this awaits, because it returns the whole report and the caller wants
/// it. Progress arrives on `update-all-progress` meanwhile, and the
/// registry holds the outcome for a client that was asleep.
#[tauri::command]
pub async fn update_all_repositories(
    app: AppHandle,
    expected_paths: Option<Vec<String>>,
) -> Result<crate::worktrees::UpdateAllReport, String> {
    run_update_all(&app, expected_paths, crate::repos::runs::Origin::Manual)
        .await
        .map_err(|e| e.to_string())
}

/// The whole Update All run, for the button's command and for the
/// scheduler (#2108): one implementation, so a scheduled run has exactly
/// the refusal set of a click. The error is typed so the scheduler can
/// tell "another run is going" (wait) from "this run failed" (report it)
/// without matching on words.
pub(crate) async fn run_update_all(
    app: &AppHandle,
    expected_paths: Option<Vec<String>>,
    origin: crate::repos::runs::Origin,
) -> Result<crate::worktrees::UpdateAllReport, crate::repos::runs::UpdateAllError> {
    use crate::repos::runs::UpdateAllError;
    let scope = discovery_scope(app).await.map_err(UpdateAllError::failed)?;

    // The scan first, and on the blocking pool: it walks the scan roots
    // and spawns a `git worktree list` per repository.
    let scan = tauri::async_runtime::spawn_blocking(move || scope.scan())
        .await
        .map_err(|e| UpdateAllError::failed(format!("could not scan for repositories: {e}")))?;

    // The MAIN CHECKOUT of each repository, which is what the button is
    // about. A repository's other worktrees are branches the user is
    // working on, and pulling them is a different promise entirely.
    let discovered = crate::worktrees::repository_update_paths(&scan.repos);
    // The displayed scope against the fresh one (#1954). Never refused as
    // a whole: the repositories both agree on are updated, and every other
    // one gets an outcome naming why it was left alone.
    let (paths, left_alone) = match expected_paths {
        Some(expected) => crate::worktrees::reconcile_update_scope(&expected, &discovered),
        None => (discovered, Vec::new()),
    };
    let unreadable = scan.unreadable;
    let diagnostics = scan.diagnostics;

    // Claimed BEFORE anything is spawned, and the claim is what refuses a
    // second run: two runs pulling the same 45 repositories would put two
    // `git pull` invocations in one repository, contending on
    // `index.lock`. It also returns the flag the run reads to stop, so
    // the registry owns both halves -- `apply_updates_in_background`'s
    // shape exactly.
    //
    // The claim is a guard (#1947): however this function leaves, the
    // registry does not stay `Running`.
    let runs = app.state::<crate::repos::runs::UpdateAllRuns>();
    let claim = runs.start(&paths)?;
    let stop = claim.stop_flag();

    let run_total = paths.len();
    let _ = app.emit("update-all-progress", (0usize, run_total));

    let progress_app = app.clone();
    let run_unreadable = unreadable.clone();
    let joined = tauri::async_runtime::spawn_blocking(move || {
        crate::worktrees::update_all_observed(
            &paths,
            run_unreadable,
            &stop,
            |done, total, outcome| {
                // Into the registry, so a client that was asleep for the
                // whole run can still ask how far it got -- and so a run
                // that dies keeps what it already applied (#1947).
                progress_app
                    .state::<crate::repos::runs::UpdateAllRuns>()
                    .outcome_landed(outcome.clone());
                // Counts only -- never paths. The same rule the two
                // progress emitters beside this one state in identical
                // terms: a progress event is not a place to leak what the
                // user is working on. The repository paths are in the
                // RESULT, where the user needs them to know where to go.
                let _ = progress_app.emit("update-all-progress", (done, total));
            },
        )
    })
    .await;
    // Before the match: a run that died part-way may still have moved refs
    // (#1943), so the classify epoch moves whether or not it finished.
    invalidate_classify_passes();
    let mut report = match joined {
        Ok(report) => report,
        Err(e) => {
            // Partial is not nothing: the registry keeps every outcome the
            // run recorded before it died, and says how it ended.
            let failed = claim.failed(
                format!("the update run failed to finish: {e}"),
                crate::worktrees::UpdateAllReport {
                    diagnostics,
                    outcomes: left_alone,
                    cancelled: false,
                    timed_out: false,
                    unreadable,
                },
            );
            // The run's own outcomes come first; the scope's follow.
            let attempted = failed
                .outcomes
                .iter()
                .take(run_total)
                .filter(|o| !matches!(o.result, crate::worktrees::UpdateResult::NotAttempted))
                .count();
            return Err(UpdateAllError::Failed {
                reason: format!(
                    "the update run failed to finish after {attempted} of {run_total} repositories: {e}"
                ),
                partial: Some(failed),
            });
        }
    };
    report.diagnostics = diagnostics;
    report.outcomes.extend(left_alone);

    let updated = report
        .outcomes
        .iter()
        .filter(|o| matches!(o.result, crate::worktrees::UpdateResult::Updated { .. }))
        .count();
    let failed = report
        .outcomes
        .iter()
        .filter(|o| matches!(o.result, crate::worktrees::UpdateResult::Failed { .. }))
        .count();
    // The log line distinguishes could-not from did-not, for the same
    // reason the UI's summary must: "12 of 45" would say nothing.
    log::info!(
        "update all{}: {updated} updated, {failed} could not be reached, of {} repositories{}",
        match origin {
            crate::repos::runs::Origin::Manual => "",
            crate::repos::runs::Origin::Scheduled => " (scheduled)",
        },
        report.outcomes.len(),
        if report.is_partial() {
            format!(
                " ({} directories could not be read)",
                report.unreadable.len()
            )
        } else {
            String::new()
        }
    );

    // Recorded BEFORE returning, so a phone that slept through the run
    // can read the outcome even though it held no event stream.
    claim.finished(report.clone());
    Ok(report)
}

/// Ask the Update All run to stop.
///
/// It stops after the repository it is on, never during one: a `git pull`
/// killed mid-write leaves a repository in a state this app has no story
/// for, and the whole safety argument for `--ff-only` rests on a
/// repository being either fast-forwarded or untouched.
///
/// Stopping between repositories is clean by construction, and the
/// repositories already fast-forwarded stay fast-forwarded -- the report
/// says how far it got rather than discarding the work.
///
/// Errors when nothing is running, rather than succeeding quietly: a
/// Cancel that appears to work on a run that already finished is its own
/// small lie.
#[tauri::command]
pub fn cancel_update_all(runs: State<'_, crate::repos::runs::UpdateAllRuns>) -> Result<(), String> {
    runs.cancel()
}

/// How the Update All run is going, or how it ended.
///
/// The read a client uses when it was not listening. Progress and the
/// result are events and a return value, and a suspended phone holds
/// neither (`src-mobile/src/background.rs`), so a phone that started a
/// run and went to sleep would otherwise never learn how it ended --
/// which is precisely what `apply_updates_in_background`'s surface row
/// refuses: *starting something you cannot stop or see the end of is not
/// a feature*.
///
/// `None` when this process has never run one.
#[tauri::command]
pub fn update_all_state(
    runs: State<'_, crate::repos::runs::UpdateAllRuns>,
) -> Option<crate::repos::runs::UpdateAllState> {
    runs.state()
}

// ---------------------------------------------------------------------
// The Claude Code hook installer (#915). Rust side:
// `claude/install.rs`, which is where every rule below is argued.
// ---------------------------------------------------------------------

/// `~/.claude/settings.json` and this process's binary, or a reason not to.
///
/// The one place the real paths are resolved, so that every function in
/// `claude::install` keeps taking them as parameters -- which is what makes
/// the tests in that module incapable of reaching the developer's own
/// settings file.
fn claude_settings_target() -> Result<(std::path::PathBuf, std::path::PathBuf), String> {
    let home = crate::auth::home_dir()
        .ok_or_else(|| "no home directory, so there is no ~/.claude to install into".to_string())?;
    let exe = crate::claude::install::current_exe().map_err(|e| e.to_string())?;
    Ok((crate::claude::install::settings_path_in(&home), exe))
}

/// Whether Headstate's hooks are in `~/.claude/settings.json` right now.
///
/// READ every time, never cached (epic #910 §5.5). A cached "installed" is
/// wrong the moment the user hand-edits the file -- and this is a file we
/// invite them to edit, because the malformed refusal tells them to.
///
/// Returns a [`Status`] rather than a bool, and that is the whole point:
/// the third state, `CannotTell`, must not render as "not installed". Claude
/// Code IGNORES a settings file it cannot parse, silently -- measured -- so a
/// user in that state has every hook in the file dead with no symptom, and
/// the remedy is an editor rather than the Install button.
///
/// A `Read` on the remote surface: it reads one file and has no side
/// effects, and "is that desktop recording?" is a reasonable thing to ask
/// from a phone.
///
/// [`Status`]: crate::claude::install::Status
#[tauri::command]
pub fn claude_hooks_inventory() -> Result<crate::claude::install::HookInventory, String> {
    let (path, _exe) = claude_settings_target()?;
    // The Refusal's own sentence, not a generic message: it names the
    // file and what was wrong with it, and `refusalText` on the frontend
    // renders it verbatim. An empty inventory here would say "no hooks
    // are installed" for a file that could not be parsed.
    crate::claude::install::inventory(&path).map_err(|r| r.to_string())
}

#[tauri::command]
/// What Claude Code actually reads for this repository (#1130).
///
/// `events.rs` records every `PermissionDenied` and tallies it by tool,
/// so the EFFECT of a permission rule was visible while the rule itself
/// was not -- a user had to open three files and merge them mentally.
///
/// No home directory is a refusal rather than an empty result: "nothing
/// is configured" and "we could not look" are different answers.
pub async fn claude_effective_settings(
    repo_path: String,
) -> Result<crate::claude::settings::Effective, String> {
    let home = crate::auth::home_dir()
        .ok_or_else(|| "no home directory is set, so ~/.claude could not be read".to_string())?;
    tauri::async_runtime::spawn_blocking(move || {
        crate::claude::settings::effective_in(&home, std::path::Path::new(&repo_path))
    })
    .await
    .map_err(|e| e.to_string())
}

#[tauri::command]
/// Sweep every scanned repository for silently-broken agent configuration
/// (#1217).
///
/// `install.rs` measured the failure this answers: a corrupt
/// `settings.json` produced a Claude Code that started normally and whose
/// hooks never ran, with nothing on stderr. Headstate detected exactly
/// one instance of that, for one file, as a side effect of the install
/// dialog. This asks the same question of every checkout.
///
/// `async`, and not incidentally: the sweep opens settings files and
/// walks CLAUDE.md trees across ~38 repositories. `invariants.rs`'s
/// `no_sync_command_reaches_a_subprocess_or_a_whole_file` forbids exactly
/// that on a sync command, because it would run on the UI thread.
///
/// No home directory is a REFUSAL rather than an empty sweep: two of the
/// three settings scopes and the global CLAUDE.md all hang off it, so
/// without one every repository would be reported as clean on the
/// strength of three checks that never ran. That is the precise
/// substitution this ticket exists to prevent.
pub async fn claude_config_health(
    app: AppHandle,
) -> Result<crate::claude::confighealth::Sweep, String> {
    let home = crate::auth::home_dir()
        .ok_or_else(|| "no home directory is set, so ~/.claude could not be read".to_string())?;
    let scope = discovery_scope(&app).await?;

    tauri::async_runtime::spawn_blocking(move || {
        // The census first. `DiscoveryScope::scan` returns what it could
        // not read alongside what it found, and that shortfall is carried
        // into the sweep rather than dropped (#1025): it is what makes
        // "38 repositories are clean" honest or not.
        let scan = scope.scan();
        let repos: Vec<(String, String)> = scan
            .repos
            .iter()
            .map(|r| (r.name.clone(), r.path.clone()))
            .collect();
        let mut sweep = crate::claude::confighealth::sweep_in(&home, &repos, scan.unreadable);

        // The machine-wide half, attached to no repository. A definition
        // directory under `~/.claude` is loaded into every session on the
        // machine, so blaming it on one checkout would be a wrong answer
        // repeated once per repository.
        sweep.user_findings = crate::claude::confighealth::user_findings(&home);
        sweep
    })
    .await
    .map_err(|e| e.to_string())
}

#[tauri::command]
pub fn claude_hooks_status() -> Result<crate::claude::install::Status, String> {
    let (path, exe) = match claude_settings_target() {
        Ok(t) => t,
        // Even THIS is a status rather than an error, for the same reason:
        // a caller that got an `Err` would have to choose a state to show,
        // and the tempting choice is "not installed".
        Err(e) => {
            return Ok(crate::claude::install::Status::CannotTell(
                crate::claude::install::Refusal::Io {
                    path: "~/.claude/settings.json".to_string(),
                    detail: e,
                },
            ))
        }
    };
    Ok(crate::claude::install::status(&path, &exe))
}

/// Install the hooks, appending to whatever is already there.
///
/// `Class::Local` -- the phone cannot do this at all. It edits a config file
/// outside Headstate's ownership, shared with other tools, and the refusal
/// cases need a human reading an explanation at the machine with the broken
/// file. Nobody needs to install a hook from a phone: it only matters for
/// sessions started at that desktop's keyboard.
///
/// This is also the REINSTALL: it drops every matcher it recognises as ours
/// and appends one fresh matcher per event, in one atomic write. So it is
/// idempotent, and it is the repair for a stale path after the app moves.
#[tauri::command]
pub fn claude_install_hooks() -> Result<crate::claude::install::Installed, String> {
    let (path, exe) = claude_settings_target()?;
    crate::claude::install::install(&path, &exe).map_err(|e| e.to_string())
}

/// Reinstall the hooks. Identical to [`claude_install_hooks`] by design.
///
/// A separate command rather than a flag because it is a separate BUTTON
/// with a separate meaning to the user -- "repair this" rather than "set
/// this up" -- and the UI needs to be able to offer one without the other.
/// That they share an implementation is the point of §5.3: one code path
/// means the repair cannot drift from the install.
#[tauri::command]
pub fn claude_reinstall_hooks() -> Result<crate::claude::install::Installed, String> {
    claude_install_hooks()
}

/// Remove Headstate's hooks and nothing else.
///
/// `Class::Local`, like install: the risk is not deletion, it is corrupting
/// another tool's config remotely with no way to see the result. Refusing
/// outright beats gating it behind a biometric step-up.
///
/// Takes no binary path: ownership is decided by the marker and the
/// subcommand, neither of which depends on where the app currently lives.
/// An uninstall keyed on today's path would strand the matcher of an app
/// that has since moved -- which is precisely the hook that most needs
/// removing.
#[tauri::command]
pub fn claude_uninstall_hooks() -> Result<crate::claude::install::Uninstalled, String> {
    let home = crate::auth::home_dir().ok_or_else(|| {
        "no home directory, so there is no ~/.claude to uninstall from".to_string()
    })?;
    crate::claude::install::uninstall(&crate::claude::install::settings_path_in(&home))
        .map_err(|e| e.to_string())
}

// ---------------------------------------------------------------------
// The permission-rule ownership ledger (#1199). Rust side:
// `claude/permissions.rs`, which is where every rule below is argued.
// ---------------------------------------------------------------------

/// Which permission rules in `~/.claude/settings.json` are Headstate's.
///
/// The ledger, not the UI. #1199 exists because the marker pattern
/// `claude_uninstall_hooks` relies on does NOT transfer: a hook matcher
/// points at our own binary and is recognisable, while
/// `"Bash(git status:*)"` written by Headstate is byte-identical to one
/// the user typed. Removing by marker would strand every rule we wrote;
/// removing by value would delete the user's.
///
/// So this compares a sidecar ledger -- Headstate's own file, in
/// Headstate's own data directory, NOT in `~/.claude` -- against the
/// live settings file, and reports three states per rule. The one that
/// matters most is the middle one: a rule whose value has changed since
/// we wrote it is the user's now, and is never offered for removal.
///
/// # Why this refuses rather than returning an empty answer
///
/// Two refusals reach the caller verbatim, and neither may render as
/// "nothing is ours":
///
/// - A ledger that cannot be read is **Unknown**. Treating it as an
///   empty ledger is how a removal pass strands every rule we wrote.
/// - A settings file that cannot be parsed is refused with its parse
///   error, line and column included. Claude Code ignores such a file
///   silently, so the user's remedy is an editor.
///
/// `async` because it reads two files and may write one, which is what
/// `invariants::no_sync_command_reaches_a_subprocess_or_a_whole_file`
/// requires of anything touching the filesystem.
///
/// A `Read` on the remote surface despite the ledger sweep it performs:
/// the only file it writes is Headstate's OWN bookkeeping, it never
/// touches the user's settings, and "which of these rules did Headstate
/// put there" is a reasonable thing to ask from a phone. The operations
/// that CHANGE `~/.claude/settings.json` are not exposed at all.
#[tauri::command]
pub async fn claude_permission_ownership(
    app: AppHandle,
) -> Result<crate::claude::permissions::Reconciled, String> {
    let home = crate::auth::home_dir()
        .ok_or_else(|| "no home directory, so there is no ~/.claude to read".to_string())?;
    let data = app
        .path()
        .app_data_dir()
        .map_err(|e| format!("no data directory for the ownership ledger: {e}"))?;
    tauri::async_runtime::spawn_blocking(move || {
        crate::claude::permissions::reconcile(
            &crate::claude::install::settings_path_in(&home),
            &crate::claude::permissions::ledger_path_in(&data),
        )
        .map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Bounded stack metadata for the shared Ready strip; no full-detail reads.
#[tauri::command]
pub async fn get_ready_stacks(
    client: State<'_, GhClient>,
    rows: Vec<crate::github::ready_stacks::StackAsk>,
    selected: Option<bool>,
) -> Result<Vec<crate::github::ready_stacks::RowStack>, String> {
    get_ready_stacks_with_context(
        client,
        rows,
        selected,
        crate::remote::context::DispatchContext::desktop(),
    )
    .await
}
pub(crate) async fn get_ready_stacks_with_context(
    client: State<'_, GhClient>,
    rows: Vec<crate::github::ready_stacks::StackAsk>,
    selected: Option<bool>,
    context: crate::remote::context::DispatchContext,
) -> Result<Vec<crate::github::ready_stacks::RowStack>, String> {
    let client = client
        .0
        .clone()
        .ok_or_else(|| AUTH_ERR.to_string())?
        .with_advisory_context(context);
    crate::github::ready_stacks::ready_stacks_with_demand(&client, rows, selected.unwrap_or(false))
        .await
}

#[cfg(test)]
mod pr_claudify_tests {
    use super::{pr_checkout, pr_claude_command};
    use crate::worktrees::Repo;

    fn repo(identity: Option<&str>, path: &std::path::Path, bare: bool) -> Repo {
        Repo {
            identity: identity.map(str::to_string),
            name: "r".to_string(),
            path: path.to_string_lossy().into_owned(),
            bare,
            ..Repo::default()
        }
    }

    /// The scanned checkout of the PR's repository is accepted, matched
    /// case-insensitively, and returned in the SCAN's spelling.
    #[test]
    fn a_scanned_checkout_of_the_prs_repository_is_accepted() {
        let dir = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        let repos = vec![
            repo(Some("octocat/spoon-knife"), other.path(), false),
            repo(Some("OctoCat/Hello-World"), dir.path(), false),
        ];
        let got =
            pr_checkout(&repos, &dir.path().to_string_lossy(), "octocat/hello-world").unwrap();
        assert_eq!(got, dir.path().to_string_lossy());
    }

    /// A directory the scan does not hold is refused, even when it
    /// exists: otherwise the caller chooses where `claude` starts.
    #[test]
    fn a_directory_outside_the_scan_is_refused() {
        let scanned = tempfile::tempdir().unwrap();
        let elsewhere = tempfile::tempdir().unwrap();
        let repos = vec![repo(Some("octocat/hello-world"), scanned.path(), false)];
        let e = pr_checkout(
            &repos,
            &elsewhere.path().to_string_lossy(),
            "octocat/hello-world",
        )
        .unwrap_err();
        assert!(e.contains("no longer one of the scanned"), "{e}");
    }

    /// A scanned checkout of a DIFFERENT repository is refused, as is a
    /// bare clone of the right one and a checkout with no remote.
    #[test]
    fn a_checkout_of_another_repository_or_a_bare_clone_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().to_string_lossy().into_owned();

        let other = vec![repo(Some("octocat/spoon-knife"), dir.path(), false)];
        let e = pr_checkout(&other, &path, "octocat/hello-world").unwrap_err();
        assert!(e.contains("octocat/spoon-knife"), "{e}");

        let none = vec![repo(None, dir.path(), false)];
        let e = pr_checkout(&none, &path, "octocat/hello-world").unwrap_err();
        assert!(e.contains("no origin remote"), "{e}");

        let bare = vec![repo(Some("octocat/hello-world"), dir.path(), true)];
        let e = pr_checkout(&bare, &path, "octocat/hello-world").unwrap_err();
        assert!(e.contains("bare"), "{e}");
    }

    /// `cd <checkout> && claude <prompt>`, with both quoted so neither a
    /// path nor a prompt can become a second shell word.
    #[test]
    fn the_line_cds_into_the_checkout_and_quotes_the_prompt() {
        let line = pr_claude_command(
            "Review octocat/hello-world#42\n\n  git fetch origin 'x'\\''y'\n$(whoami)",
            "/code/it's here",
        )
        .unwrap();
        assert_eq!(
            line,
            "cd '/code/it'\\''s here' && claude 'Review octocat/hello-world#42\n\n  \
             git fetch origin '\\''x'\\''\\'\\'''\\''y'\\''\n$(whoami)'"
        );
    }

    /// An empty prompt or one no argv can carry is refused, not launched.
    #[test]
    fn an_empty_or_nul_prompt_is_refused() {
        assert!(pr_claude_command("  \n", "/code/r").is_err());
        assert!(pr_claude_command("a\0b", "/code/r").is_err());
    }

    /// The terms dialog's flags (#1214) land after `claude`, before the
    /// prompt -- the line is one `splice` recognises, not a new shape.
    #[test]
    fn the_chosen_terms_land_between_claude_and_the_prompt() {
        let line = pr_claude_command("Review it", "/code/r").unwrap();
        let terms = crate::claude::terms::Terms::parse(Some("opus"), None).unwrap();
        assert_eq!(
            terms.splice(&line),
            "cd '/code/r' && claude --model opus 'Review it'"
        );
    }
}

#[cfg(test)]
mod claudify_tests {
    use super::{brief_of, ClaudifyTarget};
    use crate::claudemd::advice::{Check, Evidence, Finding, Locator, Report, Severity, Subject};

    fn finding(text: &str, path: &str) -> Finding {
        Finding::new(
            Check::Imports,
            Severity::Problem,
            Subject::ClaudeMd {
                path: path.to_string(),
                scope: crate::claudemd::Scope::Repo,
                section: None,
            },
            vec![Evidence {
                at: Locator::File {
                    path: path.to_string(),
                    line: None,
                },
                measured: "m".to_string(),
            }],
            text.to_string(),
        )
    }

    fn report(findings: Vec<Finding>) -> Report {
        Report {
            repo: "/r".to_string(),
            findings,
            checks: vec![],
            brief: "# the whole document".to_string(),
        }
    }

    /// An index resolves to THAT finding's brief, rendered by
    /// `brief::render` -- not to anything composed here.
    #[test]
    fn an_index_resolves_to_that_findings_own_brief() {
        let r = report(vec![
            finding("first", "/r/a.md"),
            finding("second", "/r/b.md"),
        ]);
        let got = brief_of(&r, ClaudifyTarget::Finding { index: 1 }).unwrap();
        assert_eq!(got, r.findings[1].brief);
        // And it really is the SECOND one, not merely some brief.
        assert!(got.contains("second"), "{got}");
        assert!(got.contains("/r/b.md"), "{got}");
    }

    /// The whole report resolves to `Report.brief`, which the backend
    /// rendered. Nothing is concatenated at the call site.
    #[test]
    fn the_report_target_resolves_to_the_reports_own_brief() {
        let r = report(vec![finding("only", "/r/a.md")]);
        assert_eq!(
            brief_of(&r, ClaudifyTarget::Report).unwrap(),
            "# the whole document"
        );
    }

    /// An index past the end REFUSES rather than clamping.
    ///
    /// Clamping would hand an agent a well-formed brief about a
    /// different file than the user clicked, with nothing anywhere
    /// saying so -- which is why this is an error and why the message
    /// says what to do about it.
    #[test]
    fn an_index_past_the_end_refuses_rather_than_clamping() {
        let r = report(vec![finding("only", "/r/a.md")]);
        let e = brief_of(&r, ClaudifyTarget::Finding { index: 7 }).unwrap_err();
        assert!(e.contains("1 finding"), "{e}");
        assert!(e.to_lowercase().contains("re-check"), "{e}");
        // An empty report refuses too, rather than returning nothing
        // that reads as success.
        assert!(brief_of(&report(vec![]), ClaudifyTarget::Finding { index: 0 }).is_err());
    }
}

#[cfg(test)]
mod tests {

    /// `claude-population-updated` fires when a live pass changed what the
    /// Claude summaries read, not once a minute regardless (#1941).
    ///
    /// Before: every pass emitted, so two quiet passes were two events and
    /// ten refetches. After: the first pass announces (nothing to compare
    /// with), a quiet repeat does not, and any write or moved figure does.
    #[test]
    fn the_population_event_fires_only_when_a_pass_changed_something() {
        use crate::claude::transcript::PopulationProgress;
        let settled = PopulationProgress {
            total: 10,
            total_known: true,
            completed: 10,
            unchanged: 10,
            ..Default::default()
        };
        let quiet = ClaudeLiveState {
            metadata_population: Some(settled.clone()),
            usage_population: Some(settled.clone()),
            indexed: Some(crate::claude::search::Indexed {
                population: settled.clone(),
                unchanged: 10,
                ..Default::default()
            }),
            ..Default::default()
        };
        let mut last = None;
        let mut emitted = 0;
        for _ in 0..3 {
            if quiet.population_changed(last.as_ref()) {
                emitted += 1;
            }
            last = Some(quiet.population_receipt());
        }
        assert_eq!(emitted, 1, "three quiet passes, one announcement");
        let last = last.unwrap();

        // Anything the pass STORED announces, even when every figure it
        // reports is the same as last time.
        let wrote: [fn(&mut ClaudeLiveState); 6] = [
            |s| s.handoff.runs = 1,
            |s| s.sweep.crashed = 1,
            |s| s.links_added = 1,
            |s| s.metadata_population.as_mut().unwrap().unchanged = 9,
            |s| s.usage_population.as_mut().unwrap().unchanged = 9,
            |s| s.indexed.as_mut().unwrap().indexed = 1,
        ];
        for (i, change) in wrote.iter().enumerate() {
            let mut pass = quiet.clone();
            change(&mut pass);
            assert!(
                pass.population_changed(Some(&pass.population_receipt())),
                "write {i} did not announce"
            );
        }

        // So does a figure that moved without a write: a new transcript
        // raises a total, a failure appears, a lane could not run.
        let moved: [fn(&mut ClaudeLiveState); 3] = [
            |s| s.indexed.as_mut().unwrap().population.total = 11,
            |s| s.indexed.as_mut().unwrap().unreadable = vec!["x".into()],
            |s| s.usage_population = None,
        ];
        for (i, change) in moved.iter().enumerate() {
            let mut pass = quiet.clone();
            change(&mut pass);
            assert!(
                pass.population_changed(Some(&last)),
                "change {i} did not announce"
            );
        }
    }
    #[test]
    fn a_removal_frame_carries_no_path() {
        let dir = tempfile::TempDir::new().unwrap();
        let repo = dir.path().to_string_lossy().to_string();
        let paths: Vec<String> = (0..3)
            .map(|i| {
                dir.path()
                    .join(format!("private-wt-{i}"))
                    .to_string_lossy()
                    .to_string()
            })
            .collect();

        let mut frames = Vec::new();
        let outcomes =
            crate::worktrees::remove_worktrees_with_progress(&repo, &paths, None, |d, t, o| {
                frames.push(super::WorktreeRemovalFrame::of(Some(7), d, t, o));
            });
        assert_eq!(frames.len(), 3);
        assert!(
            outcomes.iter().all(|o| o.error.is_some()),
            "every path is missing, so every outcome is a refusal carrying text"
        );

        for f in &frames {
            let json = serde_json::to_value(f).unwrap();
            let mut keys: Vec<&str> = json
                .as_object()
                .unwrap()
                .keys()
                .map(String::as_str)
                .collect();
            keys.sort_unstable();
            assert_eq!(keys, vec!["done", "removed", "run", "total"], "{json}");
            let text = json.to_string();
            for p in &paths {
                let base = std::path::Path::new(p)
                    .file_name()
                    .unwrap()
                    .to_string_lossy()
                    .into_owned();
                assert!(!text.contains(&base), "frame leaks {base}: {text}");
            }
            assert!(!text.contains(&repo), "frame leaks the repo path: {text}");
        }
        assert!(frames.iter().all(|f| !f.removed && f.run == Some(7)));
    }

    /// `removed` is the outcome's success, and nothing else.
    #[test]
    fn a_removal_frame_says_removed_only_for_a_success() {
        let ok = crate::worktrees::RemovalOutcome {
            path: "/x/a".into(),
            error: None,
        };
        let refused = crate::worktrees::RemovalOutcome {
            path: "/x/b".into(),
            error: Some("dirty".into()),
        };
        assert!(super::WorktreeRemovalFrame::of(None, 1, 2, &ok).removed);
        assert!(!super::WorktreeRemovalFrame::of(None, 2, 2, &refused).removed);
    }

    /// #1149: one budget across every filesystem scan.
    ///
    /// `SIZE_LIMIT` bounded two commands and nothing else, while
    /// `size_worktrees` spawned eight OS threads per call and the
    /// frontend fired one per repository -- ~304 concurrent walkers on
    /// the reporting machine, against one disk.
    #[test]
    fn the_scan_budget_is_bounded_and_shared() {
        let sem = super::scan_permits();
        let n = sem.available_permits();
        assert!(n >= 2, "a budget of {n} would serialise every scan");
        assert!(
            n <= 8,
            "a budget of {n} is not a budget -- the contention this exists to stop \
             was measured at 17.6 seconds for groups of two"
        );
    }

    /// The SAME semaphore for every caller. Two budgets that cannot see
    /// each other is the state this replaces, and a fresh one per call
    /// would be exactly that with extra steps.
    #[test]
    fn every_caller_shares_one_budget() {
        assert!(
            std::ptr::eq(super::scan_permits(), super::scan_permits()),
            "scan_permits must return one shared semaphore, not a new one per call"
        );
    }

    /// A permit is actually taken and released, so a scan cannot leak
    /// one and starve every later caller.
    #[tokio::test]
    async fn a_permit_is_returned_when_the_scan_ends() {
        let before = super::scan_permits().available_permits();
        {
            let _p = super::permit_from(super::scan_permits().clone())
                .await
                .expect("a permit is available");
            assert_eq!(
                super::scan_permits().available_permits(),
                before - 1,
                "holding a permit must reduce the budget"
            );
        }
        assert_eq!(
            super::scan_permits().available_permits(),
            before,
            "and dropping it must return the permit"
        );
    }

    /// #1467: a walk its caller abandoned keeps its permit until the walk
    /// itself finishes, and the next caller waits for it.
    ///
    /// The phone's `CALL_TIMEOUT` drops the dispatch future, and
    /// `spawn_blocking` cannot be cancelled, so the walk runs on. With the
    /// permit held by the future it was released at once and a second
    /// walk started beside the first -- exceeding the #1149 cap exactly
    /// when the disk was slow. A budget of its own, so no other test's
    /// scan can move the count.
    #[tokio::test]
    async fn an_abandoned_walk_keeps_its_permit_until_it_finishes() {
        use std::sync::Arc;
        use std::time::Duration;
        let permits = Arc::new(tokio::sync::Semaphore::new(1));
        let (started_tx, started_rx) = tokio::sync::oneshot::channel::<()>();
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();

        let first = tokio::spawn(super::blocking_under(permits.clone(), move || {
            let _ = started_tx.send(());
            // The walk: still on the disk until the test lets it go.
            let _ = release_rx.recv();
        }));
        started_rx.await.expect("the walk started");
        // The caller gives up, as the phone does at its deadline.
        first.abort();
        let _ = first.await;
        assert_eq!(
            permits.available_permits(),
            0,
            "an abandoned walk that is still running must still hold its permit"
        );

        let second = tokio::spawn(super::blocking_under(permits.clone(), || 7));
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(
            !second.is_finished(),
            "the next walk must wait for the abandoned one, not start beside it"
        );

        release_tx.send(()).expect("the walk is waiting");
        let got = tokio::time::timeout(Duration::from_secs(10), second)
            .await
            .expect("the next walk ran once the first finished")
            .expect("joined")
            .expect("ran");
        assert_eq!(got, 7);
        assert_eq!(
            permits.available_permits(),
            1,
            "and every permit is back once both walks are done"
        );
    }

    /// Two overlapping classification requests for one repository run ONE
    /// pass, and both get its result (#1582, candidate 2).
    ///
    /// A focus refetch, or an invalidation after a removal, used to start
    /// a whole second pass on a 141-worktree repository while the first
    /// was still running. The second caller now joins the first.
    #[tokio::test]
    async fn overlapping_requests_for_one_key_share_one_run() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::Arc;
        use std::time::Duration;
        static FLIGHT: std::sync::LazyLock<super::SingleFlight<Result<u32, String>>> =
            std::sync::LazyLock::new(super::SingleFlight::new);
        let starts = Arc::new(AtomicUsize::new(0));
        let (release_tx, release_rx) = tokio::sync::oneshot::channel::<()>();

        let s = starts.clone();
        let first = tokio::spawn(
            FLIGHT.join_or_start("/code/acme/widget", move || async move {
                s.fetch_add(1, Ordering::SeqCst);
                let _ = release_rx.await;
                Ok(7)
            }),
        );
        while starts.load(Ordering::SeqCst) == 0 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        let s = starts.clone();
        let second = tokio::spawn(
            FLIGHT.join_or_start("/code/acme/widget", move || async move {
                s.fetch_add(1, Ordering::SeqCst);
                Ok(8)
            }),
        );
        // The first caller goes away, as the phone does at its deadline.
        // The run is not its to cancel: the second is still waiting on it.
        tokio::time::sleep(Duration::from_millis(50)).await;
        first.abort();
        let _ = first.await;
        release_tx.send(()).expect("the run is still waiting");

        let got = tokio::time::timeout(Duration::from_secs(10), second)
            .await
            .expect("the joined request finished")
            .expect("joined");
        assert_eq!(
            got,
            Ok(Ok(7)),
            "the second request gets the FIRST run's result"
        );
        assert_eq!(starts.load(Ordering::SeqCst), 1, "one run, not two");

        // Once it has finished, the next request starts a fresh run.
        let s = starts.clone();
        let again = FLIGHT
            .join_or_start("/code/acme/widget", move || async move {
                s.fetch_add(1, Ordering::SeqCst);
                Ok(9)
            })
            .await;
        assert_eq!(again, Ok(Ok(9)));
        assert_eq!(starts.load(Ordering::SeqCst), 2);
    }

    /// A request made after a pull does NOT join the classification pass
    /// that started before it (#1943). Joining it handed the refetch the
    /// pre-pull verdicts ("N behind"), which the page cached for five
    /// minutes. A request in the same epoch still joins (#1582).
    #[tokio::test]
    async fn a_request_after_a_mutation_starts_a_new_pass_rather_than_joining() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::Arc;
        use std::time::Duration;
        let repo = "/code/acme/epoch-1943";
        let starts = Arc::new(AtomicUsize::new(0));
        let (release_tx, release_rx) = tokio::sync::oneshot::channel::<()>();

        // The pre-pull pass, held open as a slow repository would hold it.
        let s = starts.clone();
        let before = tokio::spawn(super::join_classify_pass(repo, move |_| async move {
            s.fetch_add(1, Ordering::SeqCst);
            let _ = release_rx.await;
            Err("pre-pull verdicts".to_string())
        }));
        while starts.load(Ordering::SeqCst) == 0 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }

        // A same-epoch request still joins the running pass.
        let s = starts.clone();
        let joined = tokio::spawn(super::join_classify_pass(repo, move |_| async move {
            s.fetch_add(1, Ordering::SeqCst);
            Err("must not run".to_string())
        }));
        // Let it reach the flight before the pull lands (the test runtime
        // is single-threaded, so one yield runs it to its first await).
        tokio::task::yield_now().await;

        // The pull lands; the hook's refetch arrives.
        super::invalidate_classify_passes();
        let s = starts.clone();
        let after = tokio::time::timeout(
            Duration::from_secs(10),
            super::join_classify_pass(repo, move |_| async move {
                s.fetch_add(1, Ordering::SeqCst);
                Err("post-pull verdicts".to_string())
            }),
        )
        .await
        .expect("the post-pull request does not wait on the pre-pull pass");
        assert_eq!(
            after,
            Ok(Err("post-pull verdicts".to_string())),
            "the request after the pull must get a pass started after it"
        );
        assert_eq!(
            starts.load(Ordering::SeqCst),
            2,
            "a second pass was started"
        );

        release_tx
            .send(())
            .expect("the pre-pull pass is still waiting");
        let pre = Ok(Err("pre-pull verdicts".to_string()));
        assert_eq!(before.await.expect("ran"), pre);
        assert_eq!(
            joined.await.expect("ran"),
            pre,
            "same-epoch callers still join"
        );
        assert_eq!(starts.load(Ordering::SeqCst), 2);
    }

    /// The file browser validates a click against the last completed scan
    /// instead of walking every root again (#1952), and walks only on a
    /// miss: a stale memo, another scope, or a path the memo lacks.
    #[tokio::test]
    async fn the_file_browser_does_not_rescan_per_click() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let dir = tempfile::tempdir().expect("tempdir");
        let repo = dir.path().join("widget");
        std::fs::create_dir(&repo).expect("repo dir");
        let repo = repo.to_string_lossy().into_owned();
        let other = dir.path().join("gadget");
        std::fs::create_dir(&other).expect("other dir");
        let other = other.to_string_lossy().into_owned();
        let scope = vec!["/code".to_string()];
        let memo = std::sync::Mutex::new(Some(super::ScannedRepos {
            scope: scope.clone(),
            at: std::time::Instant::now(),
            paths: vec![repo.clone()],
        }));
        let walks = AtomicUsize::new(0);
        let walk = |found: Vec<String>| {
            let walks = &walks;
            move || async move {
                walks.fetch_add(1, Ordering::SeqCst);
                Ok(found)
            }
        };

        for _ in 0..3 {
            super::scanned_repo_root_with(&memo, &scope, &repo, walk(vec![]))
                .await
                .expect("a scanned repository is browsable");
        }
        assert_eq!(walks.load(Ordering::SeqCst), 0, "three clicks, no walk");

        // A path the memo lacks walks once, and is refused if the walk
        // does not find it either.
        let got = super::scanned_repo_root_with(&memo, &scope, &other, walk(vec![])).await;
        assert!(got.is_err(), "{got:?}");
        assert_eq!(walks.load(Ordering::SeqCst), 1);

        // Another set of roots is a miss, and so is an old memo.
        let elsewhere = vec!["/elsewhere".to_string()];
        super::scanned_repo_root_with(&memo, &elsewhere, &repo, walk(vec![repo.clone()]))
            .await
            .expect("found by the walk");
        assert_eq!(walks.load(Ordering::SeqCst), 2);
        if let Some(m) = memo.lock().expect("memo").as_mut() {
            m.at = std::time::Instant::now()
                .checked_sub(super::SCANNED_REPOS_TTL * 2)
                .expect("an instant two TTLs ago");
        }
        let got = super::scanned_repo_root_with(&memo, &scope, &repo, walk(vec![])).await;
        assert!(got.is_err(), "a stale memo does not authorise: {got:?}");
        assert_eq!(walks.load(Ordering::SeqCst), 3);
    }

    /// A run that ends without a result (a panic) says it stopped, and
    /// does not leave its key joined to a run that will never answer.
    #[tokio::test]
    async fn a_run_that_panics_is_an_error_and_is_not_joined_again() {
        static FLIGHT: std::sync::LazyLock<super::SingleFlight<Result<u32, String>>> =
            std::sync::LazyLock::new(super::SingleFlight::new);
        let got = FLIGHT
            .join_or_start("/code/acme/gadget", || async { panic!("the pass failed") })
            .await;
        assert!(got.is_err(), "no result is not a result: {got:?}");
        let again = FLIGHT
            .join_or_start("/code/acme/gadget", || async { Ok(3) })
            .await;
        assert_eq!(again, Ok(Ok(3)), "the next request starts a fresh run");
    }

    /// Classification holds a permit of its OWN class, not a scan permit
    /// (#1582, candidate 3), so it cannot queue behind the size walks.
    /// No other test draws on classification's permits, so the count
    /// inside the walk is this walk's alone.
    #[tokio::test]
    async fn classification_holds_its_own_permit_not_a_scan_permit() {
        let before = super::classify_permits().available_permits();
        let inside = super::classify_blocking(|| super::classify_permits().available_permits())
            .await
            .expect("ran");
        assert_eq!(
            inside,
            before - 1,
            "the classification walk must hold one of classification's permits"
        );
        assert!(
            !std::sync::Arc::ptr_eq(super::classify_permits(), super::scan_permits()),
            "classification's permits must not be the scan permits the size walks hold"
        );
        assert_eq!(super::classify_permits().available_permits(), before);
    }

    /// #1124: the three constants must agree, since `AUTH_ERR` is
    /// written out rather than composed.
    #[test]
    fn the_rejection_is_the_marker_then_the_prose() {
        assert_eq!(
            super::AUTH_ERR,
            format!("{} {}", super::NOT_ASKED, super::AUTH_ERR_TEXT),
            "AUTH_ERR must stay the marker, one space, then the prose"
        );
    }

    /// The marker must be recognisable as one: a bare prose prefix would
    /// eventually collide with a real GitHub error message.
    #[test]
    fn the_marker_is_namespaced() {
        assert!(
            super::NOT_ASKED.starts_with("headstate:"),
            "a marker crossing the IPC boundary must be namespaced, like `cancelled.ts`'s"
        );
    }

    /// The whole point: this rejection must be distinguishable from one
    /// GitHub actually produced. If a real client error ever started
    /// with the marker, the UI would withhold a retry that would have
    /// worked.
    #[test]
    fn a_real_client_error_does_not_look_not_asked() {
        let timeout = crate::github::client::ClientError::Timeout(60).to_string();
        assert!(
            !timeout.starts_with(super::NOT_ASKED),
            "a timeout is a question GitHub did not answer, not one we declined to ask"
        );
    }

    /// The path guard the two `Class::Read` transcript commands share
    /// (#959, #982).
    ///
    /// `claude_reveal_path` needs no such guard because it is
    /// `Class::Local`: its argument can only come from this machine's own
    /// frontend. These two are `Class::Read` -- the phone is the case they
    /// exist for -- so the argument arrives over the pairing transport,
    /// and a paired device being trusted to read Headstate's data is not
    /// a reason to turn a path parameter into "read any file on this
    /// machine and send it back".
    mod transcript_path {
        use super::super::transcript_path_in;
        use std::io::Write;
        use std::path::Path;

        /// A `TempDir` no other run can name, removed when dropped (#1554).
        struct Tmp(tempfile::TempDir);
        impl Tmp {
            fn new(tag: &str) -> Self {
                Tmp(tempfile::Builder::new()
                    .prefix(&format!("headstate-tpath-{tag}-"))
                    .tempdir()
                    .unwrap())
            }
            fn path(&self) -> &Path {
                self.0.path()
            }
        }

        fn touch(p: &Path) {
            if let Some(d) = p.parent() {
                std::fs::create_dir_all(d).unwrap();
            }
            let mut f = std::fs::File::create(p).unwrap();
            writeln!(f, "{{}}").unwrap();
        }

        /// The happy path: a real transcript resolves.
        #[test]
        fn a_transcript_under_the_root_resolves() {
            let tmp = Tmp::new("ok");
            let root = tmp.path().join("projects");
            let t = root.join("slug").join("e5dff3bd.jsonl");
            touch(&t);
            let got = transcript_path_in(&root, t.to_str().unwrap()).unwrap();
            assert!(got.ends_with("e5dff3bd.jsonl"));
        }

        /// **The sabotage test.** Replace `canonicalize` with a string
        /// `starts_with` on the raw argument and this passes a path that
        /// escapes the root by traversal. That is the whole reason the
        /// resolution happens before the containment test, and it is the
        /// difference between a scoped reader and an arbitrary one.
        #[test]
        fn a_traversal_out_of_the_root_is_refused() {
            let tmp = Tmp::new("traverse");
            let root = tmp.path().join("projects");
            std::fs::create_dir_all(root.join("slug")).unwrap();
            let secret = tmp.path().join("secret.jsonl");
            touch(&secret);

            // The ROOT AS RESOLVED is the prefix, so the only thing
            // standing between this and the secret is the resolution of
            // `..`. Built this way deliberately, and by sabotage rather
            // than by foresight: an earlier version of this test spelled
            // the prefix as `root` unresolved, and on macOS
            // `/var` resolves to `/private/var` -- so with `canonicalize`
            // removed the refusal still happened, for the wrong reason,
            // and this test PASSED on the broken guard it exists to
            // catch. A guard test that passes on the sabotage is worse
            // than none.
            //
            // `join`, never a `format!` with `/` separators. Windows
            // `canonicalize` returns a VERBATIM path (`\\?\C:\...`), and
            // the verbatim namespace takes no forward slashes and does no
            // `..` resolution -- so a string-built path failed to open at
            // all and this test reported error 123 instead of the
            // containment refusal. CI found it; the GUARD was right and
            // the test was spelling its input in a Unix-only way.
            let resolved_root = root.canonicalize().unwrap();
            let sneaky = resolved_root
                .join("slug")
                .join("..")
                .join("..")
                .join("secret.jsonl");
            let e = transcript_path_in(&root, sneaky.to_str().unwrap()).unwrap_err();
            assert!(
                e.contains("is not a Claude Code transcript under"),
                "a path that resolves outside the root must be refused, and \
                 a raw string prefix test does not refuse it: {e}"
            );
        }

        /// A file genuinely elsewhere, with no traversal trickery.
        #[test]
        fn a_path_outside_the_root_is_refused() {
            let tmp = Tmp::new("outside");
            let root = tmp.path().join("projects");
            std::fs::create_dir_all(&root).unwrap();
            let elsewhere = tmp.path().join("elsewhere.jsonl");
            touch(&elsewhere);
            let e = transcript_path_in(&root, elsewhere.to_str().unwrap()).unwrap_err();
            assert!(e.contains("is not a Claude Code transcript under"), "{e}");
        }

        /// Inside the root but not a transcript. The extension test is a
        /// second narrowing, not a substitute for the first: a settings
        /// file that happened to live under the root is still not
        /// something these commands serve.
        #[test]
        fn a_non_jsonl_file_inside_the_root_is_refused() {
            let tmp = Tmp::new("ext");
            let root = tmp.path().join("projects");
            let f = root.join("slug").join("notes.txt");
            touch(&f);
            let e = transcript_path_in(&root, f.to_str().unwrap()).unwrap_err();
            assert!(e.contains("is not a transcript file"), "{e}");
        }

        /// A directory named like a transcript. `is_file` is what stops a
        /// read of a directory becoming an error from deep inside the
        /// reader rather than a stated refusal here.
        #[test]
        fn a_directory_is_refused() {
            let tmp = Tmp::new("dir");
            let root = tmp.path().join("projects");
            let d = root.join("slug").join("odd.jsonl");
            std::fs::create_dir_all(&d).unwrap();
            let e = transcript_path_in(&root, d.to_str().unwrap()).unwrap_err();
            assert!(e.contains("is not a file"), "{e}");
        }

        /// A path that is not there NAMES that, rather than reading as a
        /// containment refusal. The remedies differ: a deleted transcript
        /// is a row whose `transcript_state` already says `gone`, and a
        /// path outside the root is a caller asking for something else.
        #[test]
        fn a_missing_path_says_so_rather_than_claiming_it_is_out_of_bounds() {
            let tmp = Tmp::new("missing");
            let root = tmp.path().join("projects");
            std::fs::create_dir_all(&root).unwrap();
            let gone = root.join("slug").join("gone.jsonl");
            let e = transcript_path_in(&root, gone.to_str().unwrap()).unwrap_err();
            assert!(e.contains("could not be read"), "{e}");
            assert!(
                !e.contains("is not a Claude Code transcript"),
                "a deleted transcript is not a caller reaching out of bounds: {e}"
            );
        }

        /// A symlink out of the root is followed and then refused.
        ///
        /// `canonicalize` resolves symlinks, which is deliberate and is
        /// the same reason `transcript.rs`'s walk uses `file_type` rather
        /// than `metadata` -- a symlinked project directory must not
        /// become a path into an arbitrary tree.
        ///
        /// `#[cfg(unix)]` because `std::os::unix::fs::symlink` is a Unix
        /// API; Windows needs a different call and, without developer
        /// mode, a privilege. Four Windows-only failures have already
        /// cost this repository.
        #[cfg(unix)]
        #[test]
        fn a_symlink_pointing_out_of_the_root_is_refused() {
            let tmp = Tmp::new("symlink");
            let root = tmp.path().join("projects");
            std::fs::create_dir_all(root.join("slug")).unwrap();
            let secret = tmp.path().join("secret.jsonl");
            touch(&secret);
            let link = root.join("slug").join("innocent.jsonl");
            std::os::unix::fs::symlink(&secret, &link).unwrap();

            // Spelled through the RESOLVED root, for the reason
            // `a_traversal_out_of_the_root_is_refused` records: an
            // unresolved prefix would make this refuse on `/var` vs
            // `/private/var` and pass on a guard that never followed the
            // link at all.
            let resolved_root = root.canonicalize().unwrap();
            // `join` rather than a `format!` with `/`, matching the
            // traversal test above. This one is `cfg(unix)` so it cannot
            // hit the verbatim-path problem that broke that one -- but a
            // second spelling of the same construction is how the next
            // reader learns the wrong habit.
            let through_root = resolved_root.join("slug").join("innocent.jsonl");
            let e = transcript_path_in(&root, through_root.to_str().unwrap()).unwrap_err();
            assert!(
                e.contains("is not a Claude Code transcript under"),
                "a symlink is followed BEFORE the containment test, or the \
                 root is a suggestion: {e}"
            );
        }
    }

    /// #336: `docker_builds` must actually ENRICH.
    ///
    /// `parse_history` hardcodes `context: None, revision: None`, and
    /// `buildForImage` filters on `b.revision &&`. So a `docker_builds`
    /// that forgets to call `enrich` compiles, passes every other test,
    /// and silently renders no build information at all -- which is
    /// exactly what shipped.
    ///
    /// Asserted on the SOURCE because the behaviour needs a Docker
    /// daemon with build records, which CI has neither of. A source
    /// check is weak, but the alternative here was no check, and this
    /// bug survived precisely because nothing looked.
    #[test]
    fn docker_builds_enriches_rather_than_returning_bare_history() {
        let src = include_str!("commands.rs");
        // The blocking half, not the async wrapper: the enrichment
        // lives there now (#496 moved it off the runtime).
        let start = src
            .find("fn docker_builds_blocking()")
            .expect("docker_builds_blocking not found");
        let body = &src[start..start + 1200];
        assert!(
            body.contains("enrich"),
            "docker_builds must enrich, or context and revision stay null \
             and the build fold never renders"
        );
    }

    /// No Docker command may be a plain `fn`.
    ///
    /// A synchronous `#[tauri::command]` runs on the async runtime's
    /// worker and BLOCKS it, so the whole UI freezes -- not just the
    /// view that asked. Clicking Docker in the menu hung the app for
    /// 5+ seconds because all four of these were sync, and the
    /// heaviest re-runs the full worktree expansion (#496).
    ///
    /// Asserted on the source for the same reason as the enrichment
    /// check above: the behaviour needs a Docker daemon, and this bug
    /// survived precisely because nothing looked.
    ///
    /// # Why this list is now SIX names and not four, and why it stays
    ///
    /// The general rule moved to
    /// `invariants::no_sync_command_reaches_a_subprocess_or_a_whole_file`,
    /// which covers every `#[tauri::command]` in all three crates rather
    /// than a list anyone has to remember to extend. #1090's finding was
    /// exactly that gap: `docker_dangling_volumes` and
    /// `docker_running_containers` shell out too, were both plain `fn`,
    /// and sat one name away from a rule that already covered them in
    /// spirit.
    ///
    /// This is kept, extended to those two, because it asserts something
    /// the general guard deliberately cannot see. The general guard reads
    /// a command's OWN body and does not follow calls -- see its doc on
    /// why one hop of name-matching produced four false positives out of
    /// six flags. Every command below delegates to `crate::docker`, so
    /// none of them names `Command::new` itself, and reverting any one to
    /// `pub fn` would be invisible to a body scan. The signature check
    /// here is what catches that, for the six commands measured to hurt.
    #[test]
    fn docker_commands_never_block_the_async_runtime() {
        let src = include_str!("commands.rs");
        for name in [
            "docker_builds",
            "docker_state",
            "docker_images",
            "docker_disk_usage",
            // Added by #1090. `docker/reclaim.rs` measures `system df -v`
            // at 1.94 s cold, and `CALL_TIMEOUT` is 20 s.
            "docker_dangling_volumes",
            "docker_running_containers",
            // Added by #2118: the five that CHANGE something were still
            // plain `fn`, one name away from this list.
            "docker_remove_images",
            "docker_remove_volume",
            "docker_prune_cache",
            "docker_restart",
            "docker_start",
        ] {
            assert!(
                src.contains(&format!("pub async fn {name}")),
                "{name} must be `pub async fn` and hand its work to \
                 spawn_blocking; a plain `fn` stalls the runtime and \
                 freezes the entire UI"
            );
            assert!(
                !src.contains(&format!("pub fn {name}(")),
                "{name} still has a blocking signature"
            );
        }
        // And whatever is added next: a list only covers what someone
        // remembered to put in it, which is how #1090 and #2118 happened.
        let sync: Vec<&str> = src
            .lines()
            .filter(|l| l.starts_with("pub fn docker_"))
            .collect();
        assert!(sync.is_empty(), "blocking Docker commands: {sync:?}");
    }

    /// `remove_worktree_forced` hands its git and its deletion to
    /// `spawn_blocking`, as its siblings do (#2118).
    #[test]
    fn forced_removal_runs_off_the_runtime() {
        let src = include_str!("commands.rs").replace("\r\n", "\n");
        let at = src.find("pub async fn remove_worktree_forced(").unwrap();
        let body = &src[at..at + src[at..].find("\n}\n").unwrap()];
        let blocking = body.find("spawn_blocking").expect("no spawn_blocking");
        let work = body.find("worktrees::remove_worktree_forced(").unwrap();
        assert!(
            blocking < work,
            "the removal must run inside spawn_blocking"
        );
    }

    /// `assessed_worktrees` does not hold a runtime worker while
    /// spawning git (#1090).
    ///
    /// # Why a source check rather than a behavioural one
    ///
    /// The same trade the Docker checks above make, and for a sharper
    /// reason: the defect is not in what this command RETURNS, which is
    /// correct and was never in doubt. It is in which thread the
    /// `git rev-parse HEAD` subprocesses run on -- once per assessed
    /// worktree, ~295 of them on the reporting machine, on `useAssessed`'s
    /// five-second cadence. A behavioural test would need a runtime, a
    /// database, and a few hundred real worktrees to observe anything at
    /// all, and would still be asserting on wall-clock time.
    ///
    /// The general guard in `invariants.rs` cannot see this one either:
    /// the subprocess is inside `worktrees::head_oid`, one call away.
    #[test]
    fn assessed_worktrees_spawns_its_git_off_the_runtime() {
        let src = include_str!("commands.rs");
        assert!(
            src.contains("pub async fn assessed_worktrees"),
            "assessed_worktrees must be `pub async fn`: it runs \
             `git rev-parse HEAD` once per assessed worktree, and as a \
             plain `fn` those subprocesses ran on the async runtime's \
             worker every five seconds"
        );
        let start = src
            .find("pub async fn assessed_worktrees")
            .expect("assessed_worktrees not found");
        let rest = &src[start + 1..];
        let end = rest
            .find("\n#[tauri::command]")
            .map(|i| start + 1 + i)
            .unwrap_or(src.len());
        let body = &src[start..end];
        assert!(
            body.contains("spawn_blocking"),
            "assessed_worktrees is async but does its git work on the \
             runtime anyway -- an `async fn` that never yields blocks \
             exactly as hard as a plain one"
        );
        assert!(
            body.contains("head_oid"),
            "assessed_worktrees must still expire an assessment whose \
             branch has moved; without the head check it would offer an \
             override on a stale verdict"
        );
    }

    #[test]
    fn verdict_names_round_trip_and_reject_anything_else() {
        assert_eq!(parse_verdict("approve").unwrap(), ReviewVerdict::Approve);
        assert_eq!(
            parse_verdict("request_changes").unwrap(),
            ReviewVerdict::RequestChanges
        );
        assert_eq!(parse_verdict("comment").unwrap(), ReviewVerdict::Comment);
        assert!(
            parse_verdict("APPROVE").is_err(),
            "casing must not slip through"
        );
        assert!(
            parse_verdict("dismiss").is_err(),
            "dismiss is deliberately unreachable"
        );
        assert!(parse_verdict("").is_err());
    }

    use super::*;

    /// Both commands must accept exactly the same action names. If they
    /// drift, the batch rejects an action the kebab menu offers -- a
    /// failure that only shows up when a user selects rows and acts.
    #[test]
    fn every_offered_action_parses() {
        for name in [
            "merge", "close", "reopen", "draft", "ready", "enqueue", "dequeue",
        ] {
            assert!(parse_action(name).is_ok(), "{name} should parse");
        }
    }

    /// An unknown action names itself in the error, so a typo in the
    /// frontend is diagnosable from the message alone.
    #[test]
    fn an_unknown_action_is_named_in_the_error() {
        let err = parse_action("frobnicate").unwrap_err();
        assert!(err.contains("frobnicate"), "got: {err}");
    }

    /// A batch is issued in chunks, never all at once: GitHub applies
    /// secondary rate limits to concurrent mutations, and the premise of
    /// this feature is that AI-assisted work produces *many* pull
    /// requests, so a forty-PR batch is realistic rather than
    /// pathological. Asserting on the const alone would be vacuous
    /// (clippy says so), so this exercises the chunking the command
    /// actually performs.
    #[test]
    fn a_large_batch_is_issued_in_bounded_chunks() {
        let batch: Vec<u64> = (0..40).collect();
        let chunks: Vec<_> = batch.chunks(BATCH_CONCURRENCY).collect();

        assert!(
            chunks.iter().all(|c| c.len() <= BATCH_CONCURRENCY),
            "no chunk may exceed the concurrency bound"
        );
        assert!(
            chunks.len() > 1,
            "a 40-PR batch must be split, not fired at once"
        );
        // Every pull request is issued exactly once -- a chunking bug
        // that dropped or duplicated one would report the wrong outcomes.
        assert_eq!(chunks.concat(), batch);
    }

    #[test]
    fn discovery_exclusion_settings_and_cache_scope_survive_changes() {
        let tmp = tempfile::tempdir().unwrap();
        let absent = tmp
            .path()
            .join("future-backup")
            .to_string_lossy()
            .into_owned();
        let paths =
            validate_discovery_exclusions(vec![format!("  {absent}  "), absent.clone(), "".into()])
                .unwrap();
        assert_eq!(paths, vec![absent]);
        assert!(validate_discovery_exclusions(vec!["relative/backup".into()]).is_err());
        assert!(validate_discovery_exclusions(vec![tmp
            .path()
            .join("../backup")
            .to_string_lossy()
            .into_owned()])
        .is_err());
        let db = tmp.path().join("settings.sqlite");
        let conn = open_db(&db).unwrap();
        settings::set(&conn, settings::keys::DISCOVERY_EXCLUSIONS, &paths).unwrap();
        drop(conn);
        let conn = open_db(&db).unwrap();
        assert_eq!(
            settings::get_strict::<Vec<String>>(&conn, settings::keys::DISCOVERY_EXCLUSIONS)
                .unwrap(),
            Some(paths.clone())
        );
        let roots = vec![tmp.path().to_string_lossy().into_owned()];
        let old_key = scan_key(&discovery_cache_key(&roots, &[]));
        let new_key = scan_key(&discovery_cache_key(&roots, &paths));
        assert_ne!(old_key, new_key);
        crate::store::scans::save(
            &conn,
            crate::store::scans::ScanKind::Worktrees,
            &old_key,
            "old late response",
        )
        .unwrap();
        assert!(crate::store::scans::load(
            &conn,
            crate::store::scans::ScanKind::Worktrees,
            &new_key
        )
        .unwrap()
        .is_none());
        assert_eq!(discovery_cache_key(&roots, &[]), roots);
        let mut reversed = vec!["b".into(), "a".into()];
        let scope = discovery_cache_key(&roots, &reversed);
        reversed.reverse();
        assert_eq!(scope, discovery_cache_key(&roots, &reversed));
    }

    /// #1956: a scan-folders setting that could not be read is an error,
    /// never "the user configured `~/code`". Before, a value written by a
    /// newer build, a failed query and an unopenable database all became
    /// the default -- which was then scanned, cached, and used as the
    /// containment boundary for deletes.
    #[test]
    fn an_unreadable_scan_folders_setting_is_an_error_not_the_default() {
        let tmp = tempfile::tempdir().unwrap();
        let db = tmp.path().join("settings.sqlite");
        let conn = open_db(&db).unwrap();
        // Unset and emptied are the two states that DO mean the default.
        assert!(worktree_dirs_at(&db).is_ok());
        settings::set(&conn, settings::keys::WORKTREE_DIRS, &Vec::<String>::new()).unwrap();
        assert!(worktree_dirs_at(&db).is_ok());
        let configured = vec![tmp.path().to_string_lossy().into_owned()];
        settings::set(&conn, settings::keys::WORKTREE_DIRS, &configured).unwrap();
        assert_eq!(worktree_dirs_at(&db).unwrap(), configured);

        // A shape this build cannot decode, as a newer build might write.
        conn.execute(
            "UPDATE settings SET value = ?1 WHERE key = ?2",
            [r#"{"roots":["/elsewhere"]}"#, settings::keys::WORKTREE_DIRS],
        )
        .unwrap();
        let err = worktree_dirs_at(&db).expect_err("an undecodable setting is not the default");
        assert!(err.contains("scan folders"), "{err}");
        assert!(
            discovery_scope_at(&db).is_err(),
            "no honest set of roots to scan"
        );

        // The settings table itself unreadable.
        conn.execute("DROP TABLE settings", []).unwrap();
        assert!(worktree_dirs_at(&db).is_err());

        // A database that cannot be opened at all: its path is a folder.
        assert!(worktree_dirs_at(tmp.path()).is_err());
    }

    /// #1956: exclusions that could not be read do not fail discovery.
    /// The roots were read, and scanning without exclusions can only visit
    /// more, so the scan runs -- and says it ran without them, as a
    /// settings failure rather than an unreadable path.
    #[test]
    fn unreadable_exclusions_scan_without_them_and_say_so() {
        let tmp = tempfile::tempdir().unwrap();
        let db = tmp.path().join("settings.sqlite");
        let root = tmp.path().join("code");
        std::fs::create_dir(&root).unwrap();
        let roots = vec![root.to_string_lossy().into_owned()];
        let conn = open_db(&db).unwrap();
        settings::set(&conn, settings::keys::WORKTREE_DIRS, &roots).unwrap();
        let excluded = vec![root.join("backup").to_string_lossy().into_owned()];
        settings::set(&conn, settings::keys::DISCOVERY_EXCLUSIONS, &excluded).unwrap();

        let readable = discovery_scope_at(&db).unwrap();
        assert_eq!(readable.exclusions, excluded);
        assert_eq!(readable.exclusions_unread, None);
        assert!(readable
            .scan()
            .diagnostics
            .iter()
            .all(|d| d.kind != crate::worktrees::scan::DiscoveryDiagnosticKind::SettingsError));

        conn.execute(
            "UPDATE settings SET value = 'not json' WHERE key = ?1",
            [settings::keys::DISCOVERY_EXCLUSIONS],
        )
        .unwrap();
        let scope = discovery_scope_at(&db).expect("unreadable exclusions must not fail the scan");
        assert_eq!(scope.roots, roots, "the roots that WERE read are kept");
        assert!(scope.exclusions.is_empty());
        assert!(scope.exclusions_unread.is_some());
        // Keyed on exactly what the scan covered: the roots, unexcluded.
        assert_eq!(discovery_cache_scope(&scope), roots);

        let scan = scope.scan();
        let said: Vec<_> = scan
            .diagnostics
            .iter()
            .filter(|d| d.kind == crate::worktrees::scan::DiscoveryDiagnosticKind::SettingsError)
            .collect();
        assert_eq!(said.len(), 1, "{:?}", scan.diagnostics);
        assert_eq!(said[0].root, roots[0]);
        assert!(said[0].message.contains("exclusions could not be read"));
        // A settings failure, not an unreadable path: the safety gates
        // keyed on `is_partial()` are unchanged.
        assert!(!scan.is_partial(), "{:?}", scan.unreadable);
    }

    #[test]
    fn validate_dirs_accepts_real_directories() {
        let d = tempfile::TempDir::new().unwrap();
        let p = d.path().to_string_lossy().into_owned();
        assert_eq!(validate_dirs(vec![p.clone()]).unwrap(), vec![p]);
    }

    #[test]
    fn validate_dirs_trims_and_drops_blanks() {
        let d = tempfile::TempDir::new().unwrap();
        let p = d.path().to_string_lossy().into_owned();
        let out = validate_dirs(vec![format!("  {p}  "), "".into(), "   ".into()]).unwrap();
        assert_eq!(out, vec![p]);
    }

    /// The point of validating at all: a typo should fail loudly rather
    /// than being stored and later rendering as "no worktrees found".
    #[test]
    fn validate_dirs_rejects_a_path_that_is_not_a_directory() {
        let err = validate_dirs(vec!["/definitely/not/here".into()]).unwrap_err();
        assert!(err.contains("/definitely/not/here"), "{err}");
    }

    /// A file is not a directory, and the error should say so rather than
    /// accepting it and failing during the scan.
    #[test]
    fn validate_dirs_rejects_a_file() {
        let d = tempfile::TempDir::new().unwrap();
        let f = d.path().join("a-file");
        std::fs::write(&f, "x").unwrap();
        assert!(validate_dirs(vec![f.to_string_lossy().into_owned()]).is_err());
    }

    /// #945: the field's own placeholder is `~/code`, and typing it used to
    /// be rejected with `not a directory: ~/code`.
    ///
    /// Against a FIXTURE home (#1535). `expand_tilde` reads
    /// `auth::home_dir`, which in a test build answers the thread's
    /// `test_home` -- so no process-wide `HOME` mutation, and nothing the
    /// test does can touch the developer's real home. Until #1535 these
    /// two tests used the real one, and the second created and removed a
    /// directory in it.
    #[test]
    fn validate_dirs_expands_a_bare_tilde_to_the_home_directory() {
        let home = tempfile::TempDir::new().unwrap();
        let _home = crate::auth::test_home::set(home.path());
        let out = validate_dirs(vec!["~".into()]).expect("a bare ~ is the home directory");
        assert_eq!(
            out,
            vec![home.path().to_string_lossy().into_owned()],
            "the stored value must be the EXPANDED path, not `~`: one consumer \
             reads it and re-expanding at every read is the same rule in two places"
        );
    }

    /// `~/<subdir>` is the placeholder's actual shape.
    #[test]
    fn validate_dirs_expands_a_tilde_prefixed_subdirectory() {
        let home = tempfile::TempDir::new().unwrap();
        let _home = crate::auth::test_home::set(home.path());
        let dir = home.path().join("code");
        std::fs::create_dir_all(&dir).unwrap();

        let out = validate_dirs(vec!["~/code".into()]);

        assert_eq!(
            out.expect("~/<subdir> must expand"),
            vec![dir.to_string_lossy().into_owned()]
        );
    }

    /// With no home, `~` is refused rather than expanded against nothing.
    ///
    /// A test build has no home unless it sets one (#1535), so this is
    /// also the shape every other test in the binary sees.
    #[test]
    fn validate_dirs_refuses_a_tilde_when_there_is_no_home() {
        assert!(
            crate::auth::home_dir().is_none(),
            "a test build has no home"
        );
        assert!(validate_dirs(vec!["~/code".into()]).is_err());
    }

    /// `~otheruser/...` is NOT expanded, and the refusal is the point.
    ///
    /// Expanding it needs the passwd database, it is not what the
    /// placeholder offers, and half-expanding `~bob/code` into this user's
    /// home would point the scan at a path nobody chose. Falling through to
    /// the `is_dir()` check rejects it by name instead.
    #[test]
    fn validate_dirs_does_not_expand_another_users_home() {
        let err = validate_dirs(vec!["~nobody-such-user/code".into()])
            .expect_err("another user's home is not expanded, so it is not a directory");
        assert!(
            err.contains("~nobody-such-user/code"),
            "the error must name the path as TYPED, so the user can see it was \
             taken literally: {err}"
        );
    }

    #[test]
    fn auth_error_names_the_command_that_fixes_it() {
        assert!(AUTH_ERR.contains("gh auth login"));
    }
}

/// The machine's current state.
///
/// Cheap -- single-digit milliseconds -- but it reads the kernel, so it
/// goes to a blocking worker like every other read here.
///
/// The `Collector` is managed state rather than built per call: sysinfo
/// reports CPU use SINCE THE LAST REFRESH, so a fresh instance every
/// time would report an idle machine forever (`health::collect`).
#[tauri::command]
pub async fn system_health(
    collector: State<'_, std::sync::Arc<crate::health::collect::Collector>>,
) -> Result<crate::health::Sample, String> {
    let collector = collector.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        collector.sample(&crate::clock::now().to_rfc3339())
    })
    .await
    .map_err(|e| e.to_string())
}

/// The last 24 hours, downsampled.
///
/// Bounded by `store::health::MAX_POINTS` inside the query, so a caller
/// cannot ask for the raw series however long the app has been running.
/// The phone reads this over the LAN, where an unbounded payload is the
/// mistake that made `size_worktrees` time out (#661).
#[tauri::command]
pub async fn system_health_history(app: AppHandle) -> Result<Vec<crate::health::Sample>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let conn = open_db(&db_path(&app)).map_err(|e| e.to_string())?;
        crate::store::health::history(&conn).map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Every health condition currently true of this machine (#789).
///
/// The rules run HERE and nowhere else. A caller that wanted to notify
/// about this machine's health -- the paired phone does -- would
/// otherwise have to reimplement every threshold in `health::alerts` and
/// `health::runaway`, in a separate crate, and the two copies would
/// drift silently. A drifted copy of an interrupt-the-user rule is worse
/// than no rule: it keeps passing its own tests while describing
/// behaviour the app no longer has.
///
/// So this returns verdicts, not data: `health::AlertReport` carries the
/// condition key and the desktop's own wording. The caller adds only
/// what the desktop cannot know -- whose machine it is -- and
/// deduplicates on the key.
///
/// # Why there is no `Fired` here
///
/// This reports what IS true, not what is NEW, exactly as
/// `health::alerts::evaluate` does and for the same reason: dedup state
/// belongs to whoever is doing the notifying. The desktop's sampler has
/// its own `Fired`; the phone has its own; and a command that returned
/// only transitions would make the answer depend on who asked last,
/// which would mean two clients each seeing half the alerts.
///
/// Reads the stored series, like `system_health_history`, so both the
/// charts and the rules see the same gap-preserving, downsampled data.
/// The process table is read for the aggregate CPU rule's "no single
/// process explains it" clause -- see `health::runaway`.
#[tauri::command]
pub async fn health_alerts(app: AppHandle) -> Result<Vec<crate::health::AlertReport>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let conn = open_db(&db_path(&app)).map_err(|e| e.to_string())?;
        let history = crate::store::health::history(&conn).map_err(|e| e.to_string())?;
        let threshold = crate::health::alerts::low_percent(read_ui_prefs(&app).battery_low_percent);

        let mut out: Vec<crate::health::AlertReport> =
            crate::health::alerts::evaluate(&history, threshold)
                .into_iter()
                .map(|a| crate::health::AlertReport {
                    key: a.key().to_string(),
                    title: a.title(),
                    body: a.body(),
                    // None for all five: battery, thermal and the rest are
                    // conditions about the MACHINE, with no process to
                    // point at (#943).
                    pid: None,
                })
                .collect();

        // A fresh `Table` per call rather than managed state, unlike
        // `Collector` and `Footprints`. Those are live readings on a
        // timer, where a held instance is what makes a CPU delta mean
        // anything; this is an occasional question from a phone, so the
        // two refreshes it needs are done here and the instance is
        // dropped.
        //
        // `read_twice`, never two `read` calls: `sysinfo` will not
        // recompute a CPU delta inside `MINIMUM_CPU_UPDATE_INTERVAL`, so
        // back-to-back reads report every process at 0% -- and a zero
        // `top_cpu_percent` makes the aggregate rule conclude that
        // nothing explains the load, firing on a legitimate build. That
        // wait is why `read_twice` exists and why it lives in
        // `health::runaway` rather than here.
        let table = crate::health::runaway::Table::new();
        let (_, aggregate) = table.read_twice();
        out.extend(
            crate::health::runaway::evaluate(&history, Some(&aggregate))
                .into_iter()
                .map(|a| crate::health::AlertReport {
                    key: a.key().to_string(),
                    title: a.title(),
                    body: a.body(),
                    // The aggregate CPU alert is about the machine, and its
                    // whole content is that NO single process explains the
                    // load -- so a pid here would contradict the sentence
                    // (#943).
                    pid: None,
                }),
        );

        // #872's oversubscription notice. Computed HERE rather than in
        // the poll loop, unlike the watch notices below: this rule is
        // pure over the stored series -- `runaway::oversubscribed` reads
        // `Sample::load`, which every row already carries -- so it needs
        // no accumulator and nothing to remember between calls. The
        // series is the one the charts draw, which is the same property
        // `runaway::evaluate` above relies on.
        //
        // `aggregate.cores` is 0 when `available_parallelism` failed, and
        // `oversubscribed` reads that as "cannot say" and returns `None`
        // rather than dividing -- a division would be an infinity that
        // cleared the threshold on every machine whose core count could
        // not be read. Absent is not zero.
        let machine = crate::health::runaway::oversubscribed(&history, aggregate.cores);
        out.extend(
            machine
                .iter()
                .map(|n| crate::health::AlertReport {
                    key: n.key(),
                    title: n.title(),
                    body: n.body(),
                    // `Notice::pid` answers `None` for the machine-wide
                    // variant, which is what this is -- taken from the
                    // accessor rather than hard-coded so the two cannot
                    // disagree if a third variant ever lands (#943).
                    pid: n.pid(),
                })
                .collect::<Vec<_>>(),
        );

        // #1218's join: the session COUNT beside the machine condition
        // directly above. The two halves were both already here on the
        // same timer and nothing put them in one sentence.
        //
        // # Why the sweep is re-read here rather than the live pass reused
        //
        // Because `claude_live_pass` WRITES -- it records crash rows and
        // truncates Headstate's own handoff file -- and a read-only
        // health query must not do either as a side effect of being
        // asked. `registry::sweep_default` is the read half of exactly
        // that pass and the source `ClaudeLiveState` builds both its
        // fields from (`running` is `swept.running`, `unconfirmed` is
        // `swept.unknown`), so this is the SAME derivation of liveness,
        // not a second one. #984 is what a second one costs: an overview
        // and a list disagreeing about the same rows off the same read.
        //
        // A sweep that could not be read produces NO notice rather than a
        // count of zero. Absent is not zero, and here a zero would be
        // silently un-joinable anyway -- `concurrency` returns `None`
        // below `CONCURRENT_SESSIONS`, so the failure mode is silence in
        // both directions. Said out loud in the log rather than swallowed.
        //
        // Gated on `claude_integrations_enabled` for the reason the poll
        // loop gates its own pass: a user who turned the feature off must
        // not have `~/.claude` read on their behalf, and a health page
        // that quietly kept reading it would be the thing the switch
        // exists to stop.
        if read_ui_prefs(&app).claude_integrations_enabled {
            match crate::claude::registry::sweep_default() {
                Ok(swept) => out.extend(
                    crate::health::runaway::concurrency(
                        swept.running.len(),
                        // `unknown`, NOT added to `running`. Migration 11's
                        // NULL `pid_start_time` means "cannot confirm",
                        // which reads as Unknown rather than Running -- the
                        // distinction `ClaudeLiveState` keeps and this
                        // carries through to the notice as its own field.
                        swept.unknown.len(),
                        machine.as_ref(),
                    )
                    .into_iter()
                    .map(|n| crate::health::AlertReport {
                        key: n.key(),
                        title: n.title(),
                        body: n.body(),
                        // `None`: this row is about several sessions and
                        // the machine they share, so there is no single
                        // pid to look with. From the accessor, like the
                        // rows above.
                        pid: n.pid(),
                    }),
                ),
                Err(e) => log::warn!(
                    "health: could not sweep the Claude session registry, \
                     so the concurrency notice is withheld: {e}"
                ),
            }
        }

        // #865's watch notices: processes holding a moderate amount of
        // CPU for long enough to be worth a human glance. Read from the
        // poll loop's shared result rather than recomputed, because the
        // duration half of the rule lives in its long-running `Watcher`
        // -- a fresh `Table` here would see every process at 0.0 minutes
        // and surface nothing. See `runaway::Watched`.
        //
        // Appended after the alerts, so anything that would interrupt
        // the user sorts above anything that merely wants a look.
        // `get` returns None both before the first pass and once the newest
        // pass is older than `NOTICE_MAX_AGE` (#908), so a dead poll loop
        // serves nothing rather than its last answer. The age is folded into
        // each body, because a claim about the present should carry the age
        // of its evidence -- the same honesty #788 put on the worktree row's
        // "up to date with upstream".
        if let Some((age, notices)) = app
            .state::<std::sync::Arc<crate::health::runaway::Watched>>()
            .get()
        {
            out.extend(notices.into_iter().map(|n| crate::health::AlertReport {
                key: n.key(),
                title: n.title(),
                body: crate::health::runaway::with_age(&n.body(), age),
                // THE one that matters (#943). These are #865's watch
                // notices -- the ones whose body ends "Worth a look" -- and
                // this is the pid the reader looks with. `Some` for a
                // single process, `None` for a collapsed row.
                pid: n.pid(),
            }));
        }
        Ok(out)
    })
    .await
    .map_err(|e| e.to_string())?
}

/// What Headstate itself is costing, right now (#665).
/// What is using this machine, right now (#687, #721).
///
/// Feeds the System Health CPU and Memory detail pages, and nothing
/// else: the machine's top processes by CPU and by resident set, the
/// same two summed by process name, and how many processes were running
/// in total so each page can say what it is NOT showing.
///
/// A kernel read of the already-open process table -- no subprocess, no
/// directory walk -- so it is safe to call as often as those pages
/// refresh, and `health::footprint` carries a test asserting it stays
/// that way.
///
/// # The name is historical, and deliberately not fixed
///
/// This was #665's "What Headstate is costing" panel: our own process,
/// the `git`/`gh`/Docker subprocesses we spawn, and the Docker daemon.
/// #795 removed that panel and those three fields -- a once-a-second
/// sample could not catch the bursty `git` fan-out that is our real
/// cost, so it reported us as cheap, confidently and wrongly.
///
/// The command kept the name. Renaming it would mean changing a literal
/// string in two remote-surface allowlists (`remote::surface` here and
/// `src-mobile/src/surface.rs`), which a phone build pinned to an older
/// desktop cannot follow -- a wire break for a word. So the misnomer
/// stays and this paragraph is the fix.
///
/// # No disk sizing here, still
///
/// Worktree, artifact, venv and Docker sizes come from `size_worktrees`,
/// `size_artifacts`, `size_venvs` and `docker_disk_usage`, which the
/// Worktrees, Artifacts and Docker views own. There is no combined
/// command on purpose: those four take seconds to tens of seconds
/// (`size_worktrees` was the #661 timeout) and must never share a call
/// site with something this cheap. #796 removed the one view that
/// summed them into a "what of this is ours" figure, so nothing calls
/// them together any more -- which makes the rule easier to keep, not
/// less necessary.
#[tauri::command]
pub async fn system_footprint(
    footprints: State<'_, std::sync::Arc<crate::health::footprint::Footprints>>,
) -> Result<crate::health::Footprint, String> {
    let footprints = footprints.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        footprints.sample(&crate::clock::now().to_rfc3339())
    })
    .await
    .map_err(|e| e.to_string())
}

/// Which processes are using the network, right now (#718).
///
/// # This blocks for about FIVE SECONDS on macOS, by construction
///
/// `nettop` samples for a full interval before it prints, and `-L 1`
/// waits that interval out -- measured at 5.06-5.25 s across every
/// flag combination that might have shortened it, against 0.08 s of
/// CPU. It is a sleep, not work, and there is no faster route to
/// per-process attribution without elevation. `health::netproc` carries
/// the full table and the reasoning.
///
/// # So this is NOT `system_health`, and must never be called beside it
///
/// The live view polls `system_health` every five seconds
/// (`HEALTH_POLL_MS`). A 5.1-second subprocess on a 5-second timer
/// means each call outlives the interval that spawned it: `nettop`
/// processes would overlap continuously for as long as the app was
/// open. That is #661's failure -- a slow command on a shared timer --
/// so this is a SEPARATE command driven by the Network detail page's own
/// slower cadence, and it exists separately from `system_health`
/// precisely so it cannot be folded into that sample by accident.
///
/// Returns an empty list on every platform but macOS, which is the
/// honest answer rather than a zero: no unprivileged per-process
/// attribution exists on Linux, and Windows' is real unwritten work.
#[tauri::command]
pub async fn system_network_processes() -> Result<Vec<crate::health::NetProcess>, String> {
    tauri::async_runtime::spawn_blocking(crate::health::netproc::read)
        .await
        .map_err(|e| e.to_string())
}

/// The event name a branch scan reports its progress under.
///
/// One name, two frame shapes, because it is one stream: a `listed`
/// frame then `classified` frames, and a consumer that saw only the
/// second kind could not know how many to expect. On the allowlists in
/// `remote/events.rs` and `src-mobile/src/events.rs`, so the phone
/// receives it too.
pub const BRANCH_SCAN_PROGRESS: &str = "branch-scan-progress";

/// One frame of a branch scan.
///
/// `repo` is on EVERY frame, and load-bearing rather than
/// informational: the events are app-global while the scan is
/// per-repository, so a page that changed repository mid-scan would
/// otherwise fold the old repository's verdicts into the new
/// repository's rows.
///
/// The paths are NOT in the payload beyond the repository the caller
/// already named, matching the rule `worktree-removal-progress`
/// follows -- a progress event is not a place to leak what the user is
/// working on. Branch names are here because they are the join key,
/// and the page is already showing them.
#[derive(serde::Serialize, Clone, Debug)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum BranchScanFrame {
    /// Every branch, metadata only, all verdicts `Pending`. Sent once,
    /// before any classification, and it carries the total: that is
    /// what lets the page say "47 of 512" and so makes a stream that
    /// died at 47 visibly incomplete rather than merely finished-looking.
    #[serde(rename_all = "camelCase")]
    Listed {
        repo: String,
        total: usize,
        branches: Vec<crate::branches::Branch>,
    },
    /// A batch of settled verdicts, by branch name.
    #[serde(rename_all = "camelCase")]
    Classified {
        repo: String,
        verdicts: Vec<(String, crate::branches::Deletable)>,
    },
}

/// Emits [`BranchScanFrame`]s as the scan produces them.
struct BranchScanEmitter {
    app: AppHandle,
    repo: String,
}

impl crate::branches::Progress for BranchScanEmitter {
    fn listed(&self, branches: &[crate::branches::Branch]) {
        let _ = self.app.emit(
            BRANCH_SCAN_PROGRESS,
            BranchScanFrame::Listed {
                repo: self.repo.clone(),
                total: branches.len(),
                branches: branches.to_vec(),
            },
        );
    }

    fn classified(&self, verdicts: &[(String, crate::branches::Deletable)]) {
        // Called from all eight classification threads. `emit` takes
        // `&self` and Tauri's handle is `Sync`, so no lock is needed
        // here -- and adding one would serialise the workers behind
        // the reporting, which is the opposite of the point.
        let _ = self.app.emit(
            BRANCH_SCAN_PROGRESS,
            BranchScanFrame::Classified {
                repo: self.repo.clone(),
                verdicts: verdicts.to_vec(),
            },
        );
    }
}

/// Every branch in a repository, classified.
///
/// Blocking git work -- measured at ~9s on a 675-branch repository --
/// so it goes to a blocking thread rather than an async worker.
///
/// `scan_cached`, not `scan`: this is the read-only listing, and the
/// page refetches on a deliberately short `staleTime`, so an unchanged
/// repository was paying the full scan every ten seconds. The cache is
/// keyed on the ref state, so it returns only when nothing that could
/// change an answer has moved (#657). Deletion still calls `scan`
/// directly and is unaffected.
///
/// # Why it also streams
///
/// The cache fixed the REPEAT visit and structurally cannot fix the
/// cold one -- there is nothing to serve. So this reports what it
/// finds as it finds it: one `listed` frame with every row, then
/// verdicts as the threads settle them (#657). The return value is
/// unchanged and remains the authority; the frames are an early view
/// of the same work, not a second source of truth.
#[tauri::command]
pub async fn list_branches(
    app: AppHandle,
    repo_path: String,
) -> Result<Vec<crate::branches::Branch>, String> {
    let (handle, path) = (app.clone(), repo_path.clone());
    let branches = tauri::async_runtime::spawn_blocking(move || {
        let emitter = BranchScanEmitter {
            app,
            repo: repo_path.clone(),
        };
        crate::branches::scan_cached_with_progress(std::path::Path::new(&repo_path), &emitter)
    })
    .await
    .map_err(|e| e.to_string())??;
    // Noted in the Jira index, when Jira is on (#2035).
    crate::jira::commands::note_branches(&handle, &path, &branches).await;
    Ok(branches)
}

/// The event name a branch DELETION reports its progress under.
///
/// Separate from [`BRANCH_SCAN_PROGRESS`] even though the deletion's
/// first phase is a scan. They describe different operations to the
/// user -- one fills a list in, the other is destroying refs -- and a
/// page that folded them together would show a deletion's re-check as
/// the listing reclassifying itself. On the allowlists in
/// `remote/events.rs` and `src-mobile/src/events.rs`, so the phone
/// receives it too.
pub const BRANCH_DELETE_PROGRESS: &str = "branch-delete-progress";

/// One frame of a running branch deletion.
///
/// Two shapes because a deletion has two phases with genuinely
/// different meanings, and reporting them as one counter is the bug
/// (#724): the safety re-check is a full uncached scan at ~64ms per
/// branch, so on the reported 562-branch batch a single counter sat at
/// 0/562 for minutes before the first ref came off. `Checking` names
/// that wait; `Deleting` counts what is actually being destroyed.
///
/// `repo` is on every frame for the reason the scan's frames carry it:
/// the events are app-global while the work is per-repository.
///
/// No paths beyond the repository the caller itself named -- the rule
/// `worktree-removal-progress` follows. Branch names are absent from
/// the payload entirely: unlike the scan, which is filling a list of
/// them in, nothing here needs a join key. Counts are enough.
#[derive(serde::Serialize, Clone, Debug)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum BranchDeleteFrame {
    /// The safety re-check has classified `done` of `total` branches.
    ///
    /// `total` is every branch in the repository, not the batch: the
    /// gate scans the whole repository once. Nothing has been deleted
    /// while these arrive, which is precisely what the phase label has
    /// to convey.
    #[serde(rename_all = "camelCase")]
    Checking {
        repo: String,
        done: usize,
        total: usize,
    },
    /// `done` of `total` selected branches attempted, `failed` refused.
    ///
    /// `failed` rides along on every frame rather than waiting for the
    /// summary: a batch losing thirty branches to refusals is
    /// something the user wants while the run is still going.
    #[serde(rename_all = "camelCase")]
    Deleting {
        repo: String,
        done: usize,
        total: usize,
        failed: usize,
    },
}

/// Emits [`BranchDeleteFrame`]s as a deletion proceeds.
struct BranchDeleteEmitter {
    app: AppHandle,
    repo: String,
}

impl crate::branches::DeleteProgress for BranchDeleteEmitter {
    fn checking(&self, done: usize, total: usize) {
        // Called from the scan's eight classification threads. `emit`
        // takes `&self` and Tauri's handle is `Sync`, so no lock --
        // and one here would serialise the workers behind the
        // reporting.
        let _ = self.app.emit(
            BRANCH_DELETE_PROGRESS,
            BranchDeleteFrame::Checking {
                repo: self.repo.clone(),
                done,
                total,
            },
        );
    }

    fn deleted(&self, done: usize, total: usize, failed: usize) {
        let _ = self.app.emit(
            BRANCH_DELETE_PROGRESS,
            BranchDeleteFrame::Deleting {
                repo: self.repo.clone(),
                done,
                total,
                failed,
            },
        );
    }
}

/// Delete local branches, re-checking each one at delete time.
///
/// # Why it reports progress
///
/// It ran for over ten minutes on a 562-branch selection with nothing
/// on screen, and the user could not tell a slow batch from a hung one
/// (#724). The re-check is the slow half and it happens BEFORE any
/// deletion, so the two are reported as separate phases: a counter
/// that sits at 0 through the longest part of the wait is the failure
/// being fixed, not the fix.
///
/// The gate itself does not move. This still re-checks against a fresh
/// uncached scan; the frames observe that scan, they do not replace or
/// shorten it.
#[tauri::command]
pub async fn delete_branches(
    app: AppHandle,
    repo_path: String,
    names: Vec<String>,
) -> Result<Vec<crate::branches::DeleteOutcome>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let emitter = BranchDeleteEmitter {
            app,
            repo: repo_path.clone(),
        };
        crate::branches::delete_local_with_progress(&repo_path, &names, &emitter)
    })
    .await
    .map_err(|e| e.to_string())
}

/// Delete branches ON THE REMOTE.
///
/// A separate command from `delete_branches` on purpose: this pushes to
/// shared state, and there is no reflog on the other side to recover a
/// mistake from. Keeping it distinct means the UI cannot reach it by
/// the same control.
///
/// Reports the same two phases (#724), and the second phase matters
/// more here: every deletion is a network round trip.
#[tauri::command]
pub async fn delete_remote_branches(
    app: AppHandle,
    repo_path: String,
    names: Vec<String>,
) -> Result<Vec<crate::branches::DeleteOutcome>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let emitter = BranchDeleteEmitter {
            app,
            repo: repo_path.clone(),
        };
        crate::branches::delete_remote_with_progress(&repo_path, &names, &emitter)
    })
    .await
    .map_err(|e| e.to_string())
}

/// Apply updates, open a pull request, and report when it is up.
///
/// Returns IMMEDIATELY. The wizard used to await the whole run with the
/// modal open on one unchanging "Applying…" label -- and the run is a
/// package-manager command per package, so on a repository with 122
/// selected it sat there for minutes with the app unusable (#495).
///
/// Progress and completion arrive as events, the same shape the
/// worktree removal uses: `update-run-progress` with (done, total)
/// after each package, then `update-run-done`. The work runs to
/// completion regardless of what is on screen, so navigating away does
/// not cancel it.
///
/// The progress half was missing until #626 -- this comment described
/// it, `run_on_branch` took no callback, and only the terminal event
/// ever fired. A phone feels that hardest: it has no window to leave
/// open and watch.
#[tauri::command]
pub async fn apply_updates_in_background(
    app: AppHandle,
    client: State<'_, GhClient>,
    repo_path: String,
    requests: Vec<crate::packages::apply::UpdateRequest>,
    branch: Option<String>,
) -> Result<(), String> {
    // Checked HERE as well as inside the run: this command returns
    // immediately, so a bad name would otherwise be reported only by a
    // notification minutes later, long after the moment the user could
    // connect it to what they typed.
    if let Some(b) = branch.as_deref() {
        crate::packages::apply::valid_branch_name(b)?;
    }
    // Claimed BEFORE anything is spawned, and the claim is what refuses
    // a second run: two package managers in one worktree is not a thing
    // to discover afterwards. It also returns the flag the run reads to
    // stop, so the registry owns both halves.
    let stop = app
        .state::<crate::packages::runs::UpdateRuns>()
        .start(&repo_path, requests.len())?;

    // Cloned OUT of `State` before spawning: the guard borrows the
    // app handle and cannot outlive this function, but the task must.
    let gh = GhClient(client.0.clone());
    tauri::async_runtime::spawn(async move {
        let repo = repo_path.clone();
        let reqs = requests.clone();
        let progress_app = app.clone();
        let progress_repo = repo_path.clone();
        let stop_flag = stop.clone();
        let applied = tauri::async_runtime::spawn_blocking(move || {
            crate::packages::apply::run_on_branch_cancellable(
                std::path::Path::new(&repo),
                &reqs,
                branch.as_deref(),
                |done, total| {
                    // Counts only -- never package names. Same rule as
                    // the worktree removal's progress beside it.
                    let _ = progress_app.emit("update-run-progress", (done, total));
                    // And into the registry, so a client that was
                    // asleep for the whole run can still ask.
                    progress_app
                        .state::<crate::packages::runs::UpdateRuns>()
                        .progress(&progress_repo, done, total);
                },
                move || stop_flag.load(std::sync::atomic::Ordering::SeqCst),
            )
        })
        .await;
        let was_cancelled = stop.load(std::sync::atomic::Ordering::SeqCst);

        let report = match applied {
            Ok(Ok(r)) => r,
            Ok(Err(e)) => {
                finish(&app, UpdateRunDone::failed(&repo_path, e));
                return;
            }
            Err(e) => {
                finish(&app, UpdateRunDone::failed(&repo_path, e.to_string()));
                return;
            }
        };

        // Stopped by the user. Not a failure: the packages that landed
        // before the stop really did land, and the worktree holding
        // them still exists -- so this reports what happened rather
        // than opening a pull request nobody asked to finish.
        if was_cancelled {
            let mut done = UpdateRunDone::worktree_only(&repo_path, &report, "cancelled");
            done.cancelled = true;
            finish(&app, done);
            return;
        }

        // Every package failed: there is nothing to open a pull request
        // about, and saying one is coming would be a lie.
        if report.results.iter().all(|r| r.error.is_some()) {
            finish(
                &app,
                UpdateRunDone::worktree_only(&repo_path, &report, "no update applied"),
            );
            return;
        }

        match crate::commands::open_update_pr_inner(&gh, &repo_path, report.clone()).await {
            Ok(url) => finish(&app, UpdateRunDone::opened(&repo_path, &report, url)),
            // The worktree still exists and the updates are still in it;
            // only the pull request did not happen. Say exactly that.
            Err(e) => finish(&app, UpdateRunDone::worktree_only(&repo_path, &report, &e)),
        }
    });
    Ok(())
}

/// Ask a background update run to stop.
///
/// It stops after the package it is on, never during one: a package
/// manager killed halfway leaves a worktree in a state nobody asked
/// for. So this returns immediately and the run ends a moment later,
/// reporting what it managed to apply.
///
/// Errors when nothing is running in that repository, rather than
/// succeeding quietly -- a Cancel that appears to work on a run that
/// already finished is its own small lie.
#[tauri::command]
pub fn cancel_update_run(
    runs: State<'_, crate::packages::runs::UpdateRuns>,
    repo_path: String,
) -> Result<(), String> {
    runs.cancel(&repo_path)
}

/// How a repository's background update run is going, or how it ended.
///
/// The read a client uses when it was not listening. Progress and
/// completion are events, and a suspended phone holds no event stream
/// (`src-mobile/src/background.rs`), so one that started a run and went
/// to sleep missed every frame including the terminal one. Without this
/// it could start a run and then genuinely never learn how it ended.
///
/// `None` when this process has never run one for that repository.
#[tauri::command]
pub fn update_run_state(
    runs: State<'_, crate::packages::runs::UpdateRuns>,
    repo_path: String,
) -> Option<crate::packages::runs::RunState> {
    runs.state(&repo_path)
}

/// What a background update run produced.
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateRunDone {
    pub repo_path: String,
    /// The pull request, when one was opened.
    pub url: Option<String>,
    pub branch: Option<String>,
    pub applied: usize,
    pub failed: usize,
    /// Whether the user stopped it. Distinct from `error`: a cancelled
    /// run did not fail, it was asked to stop, and the packages that
    /// landed before it did really did land.
    pub cancelled: bool,
    /// Why no pull request, when there is none. Never a claim that one
    /// exists.
    pub error: Option<String>,
}

impl UpdateRunDone {
    fn opened(repo: &str, r: &crate::packages::apply::RunReport, url: String) -> Self {
        Self {
            repo_path: repo.to_string(),
            url: Some(url),
            branch: Some(r.branch.clone()),
            applied: r.results.iter().filter(|x| x.error.is_none()).count(),
            failed: r.results.iter().filter(|x| x.error.is_some()).count(),
            cancelled: false,
            error: None,
        }
    }
    fn worktree_only(repo: &str, r: &crate::packages::apply::RunReport, why: &str) -> Self {
        Self {
            repo_path: repo.to_string(),
            url: None,
            branch: Some(r.branch.clone()),
            applied: r.results.iter().filter(|x| x.error.is_none()).count(),
            failed: r.results.iter().filter(|x| x.error.is_some()).count(),
            cancelled: false,
            error: Some(why.to_string()),
        }
    }
    fn failed(repo: &str, why: String) -> Self {
        Self {
            repo_path: repo.to_string(),
            url: None,
            branch: None,
            applied: 0,
            failed: 0,
            cancelled: false,
            error: Some(why),
        }
    }
}

/// Emit the outcome and, when a pull request went up, notify.
fn finish(app: &AppHandle, done: UpdateRunDone) {
    use tauri_plugin_notification::NotificationExt;

    // Recorded BEFORE the event. Every exit from the run goes through
    // here -- the three error arms, the all-failed case, and success --
    // which makes this the one place that cannot be forgotten, and the
    // reason the registry entry is always consistent with what was
    // emitted.
    //
    // It is also what a client that missed the event reads later:
    // `update_run_state` returns exactly this.
    app.state::<crate::packages::runs::UpdateRuns>()
        .finished(&done.repo_path, done.clone());

    if let Err(e) = app.emit("update-run-done", &done) {
        log::warn!("could not emit update-run-done: {e}");
    }

    // ONLY for a pull request that actually exists. A run that stopped
    // at the worktree still did useful work, but interrupting the user
    // to say "ready" about something that is not there is worse than
    // staying quiet -- the toast carries that case.
    let Some(url) = done.url.as_deref() else {
        return;
    };
    if !crate::poll::notification_allowed(app) {
        return;
    }
    let body = match done.failed {
        0 => format!("{} package(s) updated", done.applied),
        n => format!("{} updated, {n} could not be", done.applied),
    };
    if let Err(e) = app
        .notification()
        .builder()
        .title("Package update pull request is ready")
        .body(body)
        .show()
    {
        log::warn!("failed to show notification: {e}");
    }
    log::info!("update run opened {url}");
}

/// Full identity is mandatory: these writes never fall through to GitHub.
#[tauri::command]
pub async fn gitlab_action_capabilities(
    app: AppHandle,
    identity: crate::identity::PrIdentity,
) -> Result<crate::gitlab::actions::Capabilities, String> {
    require_gitlab_host(&app, &identity.source.host)?;
    crate::gitlab::actions::capabilities(&identity).await
}

#[tauri::command]
pub async fn gitlab_action(
    app: AppHandle,
    request: crate::gitlab::actions::ActionRequest,
) -> Result<crate::gitlab::actions::Receipt, String> {
    require_gitlab_host(&app, &request.identity.source.host)
        .map_err(|message| format!("{NOT_ASKED} {message}"))?;
    crate::gitlab::poll::after_mutation(
        async {
            let result = crate::gitlab::actions::execute(&request).await;
            if let Ok(receipt) = &result {
                crate::source_poll::record_gitlab_action(&app, &request, receipt).await;
            }
            crate::source_poll::invalidate_gitlab(&app, &request.identity.source).await;
            crate::gitlab::queues::invalidate_identity(&request.identity);
            let _ = app.emit("gitlab-data-changed", &request.identity);
            result
        },
        |list| {
            let app = app.clone();
            let source = request.identity.source.clone();
            tauri::async_runtime::spawn(async move {
                let attempt = crate::source_poll::begin(&app, source.clone(), list).await;
                let _ = refresh_gitlab_request(app, source, list, attempt).await;
            });
        },
    )
    .await
}

#[tauri::command]
pub async fn get_gitlab_detail(
    app: AppHandle,
    identity: crate::identity::PrIdentity,
) -> Result<crate::gitlab::detail::MergeRequestDetail, String> {
    require_gitlab_host(&app, &identity.source.host)?;
    crate::gitlab::detail::fetch(&identity)
        .await
        .map_err(|issue| format!("GitLab detail unavailable ({issue:?})."))
}

/// Desktop-local typed measurement status. No journal contents or private path.
#[tauri::command]
pub fn measurement_status() -> crate::measurement::JournalStatus {
    crate::measurement_desktop::status()
}
#[tauri::command]
pub async fn measurement_export(
    window: tauri::WebviewWindow,
) -> Result<crate::measurement::ExportReceipt, String> {
    crate::measurement_desktop::export(window).await
}
#[tauri::command]
pub fn measurement_client_events(
    batch: Vec<crate::measurement::ClientMeasurement>,
) -> Result<(), String> {
    if let Some(recorder) = crate::measurement_desktop::recorder() {
        recorder.client_events(batch).map_err(|e| e.to_string())?;
    }
    Ok(())
}

#[tauri::command]
pub async fn claude_compare_config(
    app: AppHandle,
    left_repo: String,
    right_repo: Option<String>,
) -> Result<crate::claude::compare::Comparison, String> {
    compare_config_for_caller(app, left_repo, right_repo, false).await
}

/// Remote callers get masked previews; the wire accepts no masking bypass.
pub(crate) async fn claude_compare_config_remote(
    app: AppHandle,
    left_repo: String,
    right_repo: Option<String>,
) -> Result<crate::claude::compare::Comparison, String> {
    compare_config_for_caller(app, left_repo, right_repo, true).await
}

async fn compare_config_for_caller(
    app: AppHandle,
    left_repo: String,
    right_repo: Option<String>,
    remote: bool,
) -> Result<crate::claude::compare::Comparison, String> {
    let left = scanned_repo_root(app.clone(), &left_repo).await?;
    let right = match right_repo {
        Some(repo) => Some(scanned_repo_root(app, &repo).await?),
        None => None,
    };
    let home = crate::auth::home_dir().ok_or_else(|| "no home directory is set".to_string())?;
    tauri::async_runtime::spawn_blocking(move || {
        if remote {
            crate::claude::compare::compare_remote(&home, &left, right.as_deref())
        } else {
            crate::claude::compare::compare(&home, &left, right.as_deref())
        }
    })
    .await
    .map_err(|e| e.to_string())?
}

#[cfg(test)]
mod artifact_wire_compatibility_tests {
    use super::*;

    #[test]
    fn legacy_discovery_keeps_known_rows_without_sending_new_enum_variants() {
        let row = |kind| crate::artifacts::Artifact {
            path: "fixture".into(),
            repo_path: "repo".into(),
            kind,
            size_bytes: None,
        };
        let rows = legacy_artifact_rows(vec![
            row(crate::artifacts::ArtifactKind::CargoTarget),
            row(crate::artifacts::ArtifactKind::SwiftBuild),
        ]);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].kind, crate::artifacts::ArtifactKind::CargoTarget);
    }

    #[tokio::test]
    async fn legacy_sizes_keep_numeric_wire_and_fail_closed_when_report_is_unknown() {
        let temp = tempfile::tempdir().unwrap();
        let empty = temp.path().to_string_lossy().into_owned();
        let report = size_artifacts_report(vec![empty.clone()]).await.unwrap();
        assert_eq!(report[0].1, Some(0));
        let legacy = size_artifacts(vec![empty]).await.unwrap();
        assert_eq!(legacy[0].1, 0);
        let missing = temp.path().join("missing").to_string_lossy().into_owned();
        assert_eq!(
            size_artifacts_report(vec![missing.clone()]).await.unwrap()[0].1,
            None
        );
        assert!(size_artifacts(vec![missing]).await.is_err());
    }
}

/// Synthetic-root adapter only; all lane execution remains in production code.
#[cfg(feature = "enterprise-harness")]
pub(crate) mod enterprise_corpus {
    use super::*;
    use crate::enterprise_harness::corpus::ValidatedCorpus;
    pub(crate) struct Runtime {
        registry: std::sync::Mutex<PopulationRegistry>,
        slots: std::sync::Arc<tokio::sync::Semaphore>,
        permission: std::sync::Mutex<Option<std::fs::Permissions>>,
        fault_receipts: std::sync::Mutex<Vec<serde_json::Value>>,
    }
    impl Default for Runtime {
        fn default() -> Self {
            Self {
                registry: Default::default(),
                slots: std::sync::Arc::new(tokio::sync::Semaphore::new(1)),
                permission: Default::default(),
                fault_receipts: Default::default(),
            }
        }
    }
    #[cfg(test)]
    mod tests {
        use super::*;
        #[test]
        fn real_population_preserves_rollback_authority_and_durable_pause_across_reopen() {
            use std::io::Write;
            let dir = tempfile::tempdir().unwrap();
            std::fs::write(dir.path().join(".enterprise-synthetic"), "unit-only").unwrap();
            let root = dir.path().join("generated-corpus/projects");
            std::fs::create_dir_all(&root).unwrap();
            let validated = ValidatedCorpus::new(dir.path(), &root).unwrap();
            let db = dir.path().join("headstate.db");
            let conn = open_db(&db).unwrap();
            let runtime = Runtime::default();
            runtime.initialize(&db, &validated).unwrap();
            let project = root.join("synthetic");
            std::fs::create_dir(&project).unwrap();
            for n in 0..128 {
                let mut file =
                    std::fs::File::create(project.join(format!("session-{n:03}.jsonl"))).unwrap();
                writeln!(file, "{}", serde_json::json!({"type":"user","timestamp":"2026-10-18T12:00:00Z","cwd":project,"message":{"role":"user","content":format!("mixedneedle{n:03}")}})).unwrap();
                writeln!(file, "{}", serde_json::json!({"type":"assistant","timestamp":"2026-10-18T12:00:01Z","message":{"role":"assistant","model":"claude-sonnet-4-20250514","usage":{"input_tokens":11,"output_tokens":7},"content":[{"type":"tool_use","id":format!("t{n}"),"name":"Bash","input":{"command":"gh pr create"}}]}})).unwrap();
            }
            std::fs::write(project.join("malformed.jsonl"), "{invalid json\n").unwrap();
            // Isolated adapter test calls are not the native benchmark cadence.
            for _ in 0..8 {
                runtime.pass(&db, &validated).unwrap();
            }
            let before = runtime.status(&db, &validated).unwrap();
            assert!(runtime.initialize(&db, &validated).is_err());
            assert_eq!(
                runtime.status(&db, &validated).unwrap(),
                before,
                "reinitialization cannot wipe accepted corpus data"
            );
            assert!(before["counts"]["sessions"].as_i64().unwrap() >= 128);
            assert!(before["counts"]["indexed"].as_i64().unwrap() >= 128);
            assert!(
                before["counts"]["checkpoints"].as_i64().unwrap() >= 128,
                "actual links lane checkpoint authority"
            );
            let answer = crate::claude::search::search(
                &conn,
                "mixedneedle001",
                50,
                Vec::new(),
                crate::remote::privacy::Matching::Unmasked,
            )
            .unwrap();
            assert!(matches!(
                answer.verdict,
                crate::claude::search::Verdict::Matches { .. }
            ));
            runtime.fault(&db, &validated, true).unwrap();
            let mut append = std::fs::OpenOptions::new()
                .append(true)
                .open(project.join("session-001.jsonl"))
                .unwrap();
            writeln!(append, "{}", serde_json::json!({"type":"user","timestamp":"2026-10-18T12:00:02Z","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"t1","content":"https://github.com/synthetic-lab/repo-1/pull/52","is_error":false}]}})).unwrap();
            let failed = runtime.pass(&db, &validated).unwrap();
            assert!(
                failed["linkErrors"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|error| error
                        .as_str()
                        .unwrap()
                        .contains("enterprise_mixed_declared_link_rollback")),
                "actual production link failure receipt required"
            );
            let after = runtime.status(&db, &validated).unwrap();
            for index in [1, 2, 4] {
                assert_ne!(
                    before["healthyAuthority"][0][index], after["healthyAuthority"][0][index],
                    "metadata activity/index bytes/usage bytes must independently advance"
                );
            }
            assert_eq!(
                before["linkAuthority"], after["linkAuthority"],
                "FAIL must not publish partial link/checkpoint/digest authority"
            );
            runtime.pause(&db, &validated).unwrap();
            runtime.fault(&db, &validated, false).unwrap();
            let reopened = Runtime::default();
            assert_eq!(reopened.status(&db, &validated).unwrap()["paused"], true);
            assert_eq!(
                reopened.pass(&db, &validated).unwrap()["indexOutcome"],
                "Paused"
            );
            assert_eq!(
                reopened.status(&db, &validated).unwrap()["linkAuthority"],
                before["linkAuthority"]
            );
            reopened.resume(&db, &validated).unwrap();
            for _ in 0..4 {
                reopened.pass(&db, &validated).unwrap();
            }
            let recovered = reopened.status(&db, &validated).unwrap();
            assert_eq!(recovered["counts"]["links"], 1);
            assert_ne!(
                recovered["linkAuthority"]["checkpoint"],
                before["linkAuthority"]["checkpoint"]
            );
        }
        #[test]
        fn empty_initialization_is_durable_and_cannot_reset_existing_authority() {
            let dir = tempfile::tempdir().unwrap();
            std::fs::write(dir.path().join(".enterprise-synthetic"), "unit-only").unwrap();
            let root = dir.path().join("generated-corpus/projects");
            std::fs::create_dir_all(&root).unwrap();
            let validated = ValidatedCorpus::new(dir.path(), &root).unwrap();
            let db = dir.path().join("headstate.db");
            let conn = open_db(&db).unwrap();
            let runtime = Runtime::default();
            std::fs::write(root.join("pending.jsonl"), "must not read or import").unwrap();
            assert!(runtime.initialize(&db, &validated).is_err());
            assert_eq!(
                conn.query_row("SELECT COUNT(*) FROM claude_link_baseline", [], |r| r
                    .get::<_, i64>(0))
                    .unwrap(),
                0
            );
            std::fs::remove_file(root.join("pending.jsonl")).unwrap();
            runtime.initialize(&db, &validated).unwrap();
            let before: i64 = conn
                .query_row("SELECT since_ms FROM claude_link_baseline", [], |r| {
                    r.get(0)
                })
                .unwrap();
            // A new runtime models reopen: durable authority, not a local bool,
            // refuses initialization even with the root still empty.
            assert!(Runtime::default().initialize(&db, &validated).is_err());
            assert_eq!(
                conn.query_row("SELECT since_ms FROM claude_link_baseline", [], |r| r
                    .get::<_, i64>(0))
                    .unwrap(),
                before
            );
            std::fs::write(root.join("accepted.jsonl"), "retained source").unwrap();
            assert!(runtime.initialize(&db, &validated).is_err());
            assert_eq!(
                std::fs::read_to_string(root.join("accepted.jsonl")).unwrap(),
                "retained source"
            );
        }
    }
    #[cfg(unix)]
    fn make_unreadable(
        path: &std::path::Path,
    ) -> Result<(std::fs::Permissions, std::io::Error), String> {
        use std::os::unix::fs::PermissionsExt;
        let permissions = std::fs::metadata(path)
            .map_err(|e| e.to_string())?
            .permissions();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o000))
            .map_err(|e| e.to_string())?;
        match std::fs::File::open(path) {
            Ok(_) => {
                std::fs::set_permissions(path, permissions).map_err(|e| e.to_string())?;
                Err("permission failure unavailable: actual open succeeded".into())
            }
            Err(error) => Ok((permissions, error)),
        }
    }
    #[cfg(not(unix))]
    fn make_unreadable(
        _path: &std::path::Path,
    ) -> Result<(std::fs::Permissions, std::io::Error), String> {
        Err("permission fault requires Unix capability".into())
    }
    impl Runtime {
        fn connection(
            &self,
            db: &std::path::Path,
            root: &ValidatedCorpus,
        ) -> Result<rusqlite::Connection, String> {
            root.check_tree()?;
            if !db
                .canonicalize()
                .map_err(|e| e.to_string())?
                .starts_with(root.profile())
            {
                return Err("synthetic database escaped marked profile".into());
            }
            open_db(db).map_err(|e| e.to_string())
        }
        pub(crate) fn initialize(
            &self,
            db: &std::path::Path,
            root: &ValidatedCorpus,
        ) -> Result<(), String> {
            // Exclusive with all production population work. This is setup of a
            // genuine empty import, never a cursor reset for an existing corpus.
            let _permit = self
                .slots
                .clone()
                .try_acquire_owned()
                .map_err(|_| "corpus initialization requires idle worker".to_string())?;
            let mut conn = self.connection(db, root)?;
            if std::fs::read_dir(root.root())
                .map_err(|e| e.to_string())?
                .next()
                .is_some()
            {
                return Err("corpus initialization requires an empty generated root".into());
            }
            for table in [
                "claude_session",
                "claude_link_baseline",
                "claude_population_state",
                "claude_population_generation",
                "claude_corpus_inventory",
                "claude_corpus_epoch",
                "claude_index_ledger",
                "claude_usage_ledger",
            ] {
                let count: i64 = conn
                    .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0))
                    .map_err(|e| e.to_string())?;
                if count != 0 {
                    return Err("corpus initialization refuses existing durable authority".into());
                }
            }
            let control = crate::claude::transcript::PopulationControl::discovery();
            let id = admit_population_state(&mut conn, &self.registry, &control, false)?;
            let _registration = PopulationRegistration {
                id,
                registry: &self.registry,
            };
            let since_ms = crate::clock::now().timestamp_millis();
            let scan = crate::claude::transcript::scan_controlled(root.root(), &control);
            if scan.is_partial() || scan.absent_root.is_some() || !scan.sessions.is_empty() {
                return Err("empty corpus changed during initialization".into());
            }
            let imported =
                crate::claude::store::import_controlled_since(&mut conn, scan, &control, since_ms)
                    .map_err(|e| e.to_string())?;
            if !imported.write_failures.is_empty()
                || imported.population.status
                    != crate::claude::transcript::PopulationStatus::Complete
            {
                return Err("empty production import did not complete".into());
            }
            Ok(())
        }
        pub(crate) fn pass(
            &self,
            db: &std::path::Path,
            root: &ValidatedCorpus,
        ) -> Result<serde_json::Value, String> {
            let mut conn = self.connection(db, root)?;
            let control = crate::claude::transcript::PopulationControl::default();
            let result = populate_live_corpus(
                &mut conn,
                Some(root.root()),
                &control,
                &self.registry,
                &self.slots,
            );
            Ok(
                serde_json::json!({"indexOutcome":format!("{:?}",result.index_health),"links":format!("{:?}",result.links),"linkErrors":result.link_errors,"indexed":result.indexed,"metadata":result.metadata,"usage":result.usage,"stored":self.status(db,root)?}),
            )
        }
        pub(crate) fn permission_fault(
            &self,
            root: &ValidatedCorpus,
            enabled: bool,
        ) -> Result<(), String> {
            root.check_tree()?;
            let path = root.root().join("synthetic/unreadable.jsonl");
            let mut original = self.permission.lock().unwrap_or_else(|e| e.into_inner());
            if enabled {
                if original.is_some() {
                    return Err("permission fault already enabled".into());
                }
                let (permissions, error) = make_unreadable(&path)?;
                *original = Some(permissions);
                self.fault_receipts.lock().unwrap_or_else(|e|e.into_inner()).push(serde_json::json!({"kind":"permission-on","source":"synthetic/unreadable.jsonl","actualOpenError":error.to_string(),"osCode":error.raw_os_error()}));
            } else if let Some(permissions) = original.take() {
                std::fs::set_permissions(&path, permissions).map_err(|e| e.to_string())?;
                self.fault_receipts.lock().unwrap_or_else(|e|e.into_inner()).push(serde_json::json!({"kind":"permission-off","source":"synthetic/unreadable.jsonl"}));
            }
            Ok(())
        }
        pub(crate) fn fault(
            &self,
            db: &std::path::Path,
            root: &ValidatedCorpus,
            enabled: bool,
        ) -> Result<(), String> {
            let conn = self.connection(db, root)?;
            if enabled {
                let target = root.root().join("synthetic/session-001.jsonl");
                if !target.is_file() {
                    return Err("declared append source required for fault".into());
                }
                let quoted = target.to_string_lossy().replace('\'', "''");
                conn.execute_batch(&format!("CREATE TRIGGER enterprise_mixed_link_rollback BEFORE INSERT ON claude_link_checkpoint WHEN NEW.path='{quoted}' BEGIN SELECT RAISE(FAIL,'enterprise_mixed_declared_link_rollback'); END;")).map_err(|e|e.to_string())?;
            } else {
                conn.execute_batch("DROP TRIGGER IF EXISTS enterprise_mixed_link_rollback;")
                    .map_err(|e| e.to_string())?;
            }
            Ok(())
        }
        pub(crate) fn pause(
            &self,
            db: &std::path::Path,
            root: &ValidatedCorpus,
        ) -> Result<(), String> {
            self.registry
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .cancel();
            let mut conn = self.connection(db, root)?;
            persist_population_pause(&mut conn, &self.registry)
        }
        pub(crate) fn resume(
            &self,
            db: &std::path::Path,
            root: &ValidatedCorpus,
        ) -> Result<(), String> {
            let mut conn = self.connection(db, root)?;
            let control = crate::claude::transcript::PopulationControl::default();
            let id = admit_population_state(&mut conn, &self.registry, &control, true)?;
            drop(PopulationRegistration {
                id,
                registry: &self.registry,
            });
            Ok(())
        }
        pub(crate) fn cancel_active(&self) {
            for control in self
                .registry
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .active
                .values()
            {
                control.cancel();
            }
        }
        pub(crate) fn status(
            &self,
            db: &std::path::Path,
            root: &ValidatedCorpus,
        ) -> Result<serde_json::Value, String> {
            let conn = self.connection(db, root)?;
            let paused =
                settings::get_strict::<bool>(&conn, settings::keys::CLAUDE_POPULATION_PAUSED)
                    .map_err(|e| e.to_string())?
                    .unwrap_or(false);
            let mut progress = serde_json::Map::new();
            for lane in ["metadata", "usage", "index", "links"] {
                progress.insert(
                    lane.into(),
                    serde_json::to_value(
                        crate::claude::transcript::stored_progress(&conn, lane)
                            .map_err(|e| e.to_string())?,
                    )
                    .map_err(|e| e.to_string())?,
                );
            }
            let mut counts = serde_json::Map::new();
            for (label, sql) in [
                ("sessions", "SELECT COUNT(*) FROM claude_session"),
                ("indexed", "SELECT COUNT(*) FROM claude_index_ledger"),
                ("usage", "SELECT COUNT(*) FROM claude_usage_ledger"),
                ("links", "SELECT COUNT(*) FROM claude_session_pr"),
                ("checkpoints", "SELECT COUNT(*) FROM claude_link_checkpoint"),
            ] {
                let count: i64 = conn
                    .query_row(sql, [], |row| row.get(0))
                    .map_err(|e| e.to_string())?;
                counts.insert(label.into(), serde_json::json!(count));
            }
            fn rows(
                conn: &rusqlite::Connection,
                sql: &str,
                target: &str,
            ) -> Result<Vec<serde_json::Value>, String> {
                let mut statement = conn.prepare(sql).map_err(|e| e.to_string())?;
                let result = statement
                    .query_map([target], |row| row.get::<_, String>(0))
                    .map_err(|e| e.to_string())?;
                result
                    .map(|row| {
                        serde_json::from_str(&row.map_err(|e| e.to_string())?)
                            .map_err(|e| e.to_string())
                    })
                    .collect()
            }
            let target = root
                .root()
                .join("synthetic/session-001.jsonl")
                .to_string_lossy()
                .into_owned();
            let links = rows(&conn, "SELECT json_array(session_id,repo,number,url,first_seen_at) FROM claude_session_pr WHERE ?1 IS NOT NULL ORDER BY session_id,repo,number", &target)?;
            let checkpoint = rows(&conn, "SELECT json_array(path,offset,payload,hash_count) FROM claude_link_checkpoint WHERE path=?1", &target)?;
            let bytes = rows(&conn, "SELECT json_array(hex(line),hex(tail),hex(last_block),hex(audit),hex(provenance)) FROM claude_link_bytes WHERE path=?1", &target)?;
            let hashes = rows(&conn, "SELECT json_array(block,hex(digest)) FROM claude_link_hash WHERE path=?1 ORDER BY block", &target)?;
            let usage = rows(&conn, "SELECT json_array(session_id,messages,input_tokens,output_tokens,cache_read,cache_creation,truncated) FROM claude_session_usage WHERE ?1 IS NOT NULL ORDER BY session_id", &target)?;
            let sessions = rows(&conn, "SELECT json_array(session_id,cwd,opening_prompt) FROM claude_session WHERE ?1 IS NOT NULL ORDER BY session_id", &target)?;
            let indexed_sources = rows(&conn, "SELECT json_array(session_id,size_bytes,truncated) FROM claude_index_ledger WHERE ?1 IS NOT NULL ORDER BY session_id", &target)?;
            let healthy = rows(&conn, "SELECT json_array(s.session_id,s.last_activity_at,i.size_bytes,i.mtime_ns,u.size_bytes,u.mtime_ns) FROM claude_session s LEFT JOIN claude_index_ledger i ON i.session_id=s.session_id LEFT JOIN claude_usage_ledger u ON u.session_id=s.session_id WHERE s.session_id='session-001' AND ?1 IS NOT NULL", &target)?;
            let coverage = crate::claude::coverage::report(&conn).map_err(|e| e.to_string())?;
            Ok(
                serde_json::json!({"paused":paused,"progress":progress,"counts":counts,"coverage":coverage,"sessions":sessions,"usage":usage,"healthyAuthority":healthy,"indexedSources":indexed_sources,"fixtureFaultReceipts":self.fault_receipts.lock().unwrap_or_else(|e|e.into_inner()).clone(),"linkAuthority":{"links":links,"checkpoint":checkpoint,"bytes":bytes,"hashes":hashes}}),
            )
        }
    }
}
