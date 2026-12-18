//! GitHub mutations.
//!
//! **This module is the only place Headstate writes to GitHub.** Reads
//! live in `query.rs` and stay `search`-only, so the read path remains
//! separately auditable -- the point of keeping them apart.
//!
//! Every mutation takes a GraphQL node ID rather than a number, so the
//! caller must have fetched the PR first. That is deliberate: it means a
//! write can only follow a read of the thing being written.

use super::client::{ClientError, GitHubClient};
use jiff::Timestamp;
use serde_json::json;

/// The "Update branch" mutation, hoisted so its test asserts on the
/// document actually sent rather than a copy that could drift from it.
/// Enable "merge when green".
///
/// Takes `expectedHeadOid` for the same reason update-branch does, and it
/// matters MORE here: auto-merge is a DEFERRED write that fires later,
/// unattended, when the user is not looking. Without the guard, a push
/// after enabling would auto-merge a commit they never saw.
/// Asks for `autoMergeRequest { enabledAt }` rather than the echo.
///
/// This mutation makes a claim about a write GitHub will perform LATER,
/// unattended -- "#N will merge when green" -- which is the hardest kind
/// of claim to make honestly. GitHub can accept the call without arming
/// anything: repository-level auto-merge may be off, or branch protection
/// may forbid the SQUASH method hardcoded here. With only
/// `clientMutationId` back, both look identical to success, and nothing
/// in the app ever reads `autoMergeRequest` afterwards, so no later view
/// could contradict the toast either.
const ENABLE_AUTO_MERGE_DOC: &str = "mutation($id: ID!, $oid: GitObjectID!) { \
     enablePullRequestAutoMerge(input: { pullRequestId: $id, expectedHeadOid: $oid, \
     mergeMethod: SQUASH }) { pullRequest { autoMergeRequest { enabledAt } } } }";

const DISABLE_AUTO_MERGE_DOC: &str = "mutation($id: ID!) { \
     disablePullRequestAutoMerge(input: { pullRequestId: $id }) { clientMutationId } }";

/// Delete a branch, by ref node id.
///
/// There is no `deletePullRequestHeadRef`: the path is `deleteRef` on the
/// Ref node, which is why the list query has to fetch `headRef { id }`.
/// (`deleteLinkedBranch` is for issue-linked branches and takes a
/// different id entirely -- verified by introspection.)
const DELETE_REF_DOC: &str = "mutation($id: ID!) { \
     deleteRef(input: { refId: $id }) { clientMutationId } }";

/// Submit a review: approve, request changes, or plain comment.
///
/// Verified against the live schema by introspection, like every other
/// document here: `addPullRequestReview(input: { pullRequestId: ID!,
/// event: PullRequestReviewEvent, body: String })`.
///
/// This is the first mutation Headstate makes to a pull request it does
/// NOT own, which is the whole point -- the to-review queue was
/// read-only, so the most common action a reviewer takes (approving)
/// meant leaving the app.
///
/// `body` is sent unconditionally rather than omitted when empty. GitHub
/// rejects REQUEST_CHANGES without one, and an empty string produces the
/// same refusal as a missing field -- but sending it keeps one document
/// for all three events instead of branching on the event to pick a
/// query, which is the kind of drift the hoisted-document convention in
/// this module exists to prevent.
/// Asks for the resulting review's `state` rather than just
/// `clientMutationId`. A mutation that returns 200 with no errors is not
/// proof the review landed in the state the user asked for -- GitHub can
/// accept the call and record a PENDING review, which looks identical to
/// success from here and is exactly the reported "I clicked approve and
/// nothing happened". With the state in hand the caller can say so.
const ADD_REVIEW_DOC: &str =
    "mutation($id: ID!, $event: PullRequestReviewEvent!, $body: String) { \
     addPullRequestReview(input: { pullRequestId: $id, event: $event, body: $body }) \
     { pullRequestReview { state commit { oid } pullRequest { id } author { login } } } }";

const ADD_BOUND_REVIEW_DOC: &str =
    "mutation($id: ID!, $head: GitObjectID!, $event: PullRequestReviewEvent!, $body: String) { \
     addPullRequestReview(input: { pullRequestId: $id, commitOID: $head, event: $event, body: $body }) \
     { pullRequestReview { id state submittedAt author { login } commit { oid } \
       pullRequest { id number repository { nameWithOwner } } } } }";

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct BoundReviewRequest {
    pub id: String,
    pub repo: String,
    pub number: u64,
    pub verdict: String,
    pub body: String,
    pub expected_head: String,
    pub expected_viewer: String,
}
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SubmittedReview {
    pub review_id: String,
    pub state: String,
    pub actor: String,
    pub commit_oid: String,
    #[serde(default, with = "crate::clock::serde_utc_opt")]
    pub submitted_at: Option<Timestamp>,
    pub pr_id: String,
    pub repo: String,
    pub number: u64,
}
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum BoundReviewOutcome {
    Acknowledged { receipt: SubmittedReview },
    Uncertain { message: String },
    NotDispatched { message: String },
    Rejected { message: String },
}

/// Comment on a pull request.
///
/// `subjectId` takes the PR's own node id -- the same id every other
/// mutation here uses -- because a pull request IS a comment subject.
const ADD_COMMENT_DOC: &str = "mutation($id: ID!, $body: String!) { \
     addComment(input: { subjectId: $id, body: $body }) { clientMutationId } }";

/// Resolve and unresolve take the THREAD's id, not the pull request's --
/// a different node from every other mutation in this file.
///
/// Unresolve exists because resolving is one click with no in-app undo:
/// without it a mis-click can only be corrected on github.com.
const RESOLVE_THREAD_DOC: &str = "mutation($id: ID!) { \
     resolveReviewThread(input: { threadId: $id }) { thread { isResolved } } }";

const UNRESOLVE_THREAD_DOC: &str = "mutation($id: ID!) { \
     unresolveReviewThread(input: { threadId: $id }) { thread { isResolved } } }";

/// A reply goes INTO an existing thread, which is what distinguishes it
/// from `addComment`: that starts a new top-level conversation, and using
/// it to answer an inline review comment would strand the reply away from
/// the code it is about.
const REPLY_TO_THREAD_DOC: &str = "mutation($id: ID!, $body: String!) { \
     addPullRequestReviewThreadReply(\
       input: { pullRequestReviewThreadId: $id, body: $body }) \
     { clientMutationId } }";

const UPDATE_BRANCH_DOC: &str = "mutation($id: ID!, $oid: GitObjectID!) { \
     updatePullRequestBranch(input: { pullRequestId: $id, expectedHeadOid: $oid }) \
     { clientMutationId } }";

/// Change a pull request's title (#2046), for linking a Jira ticket by
/// putting its key in front. The title, never the branch: renaming a
/// pushed branch closes the GitHub pull request.
const UPDATE_TITLE_DOC: &str = "mutation($id: ID!, $title: String!) { \
     updatePullRequest(input: { pullRequestId: $id, title: $title }) \
     { pullRequest { title } } }";

/// The title as GitHub has it now: read before the write, so a title
/// changed on GitHub since the list was read is not overwritten, and
/// again after it, so what is shown is what GitHub reports. A read that
/// serves a write, kept beside it.
const TITLE_READ_DOC: &str = "query($id: ID!) { node(id: $id) { ... on PullRequest { title } } }";

/// How a title change ended. Serialized for the UI, which says each one
/// differently.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum TitleOutcome {
    /// Written, and read back as `title`.
    Written { title: String },
    /// Written, but the read-back failed or showed something else: GitHub
    /// may or may not hold the new title. `title` is what it showed, if
    /// it answered.
    Unconfirmed { title: Option<String> },
    /// Not written: GitHub's title is no longer the one the row showed.
    Changed { title: String },
    /// Not written: GitHub's title is already the one asked for.
    AlreadySet,
}

/// Whether to write, from the title GitHub has now: `None` to go ahead,
/// or why not.
pub(crate) fn title_precheck(now: &str, expected: &str, wanted: &str) -> Option<TitleOutcome> {
    if now == wanted {
        Some(TitleOutcome::AlreadySet)
    } else if now != expected {
        Some(TitleOutcome::Changed { title: now.into() })
    } else {
        None
    }
}

/// What a write ended as, from the read after it.
pub(crate) fn title_after(read: Option<String>, wanted: &str) -> TitleOutcome {
    match read {
        Some(t) if t == wanted => TitleOutcome::Written { title: t },
        other => TitleOutcome::Unconfirmed { title: other },
    }
}

/// A review verdict.
///
/// Separate from `PrAction` on purpose: every `PrAction` sends the
/// identical `{ pullRequestId: $id }` input, which is what lets
/// `mutate_pr` build them all from one format string. A review carries an
/// event AND a body, so folding it in would mean special-casing the very
/// uniformity that makes `PrAction` safe.
///
/// DISMISS exists in the schema but is deliberately absent: it dismisses
/// someone ELSE's review, which is a different act with different social
/// weight, and nothing in the UI asks for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReviewVerdict {
    Approve,
    RequestChanges,
    Comment,
}

impl ReviewVerdict {
    /// The `PullRequestReviewEvent` enum value.
    fn event(self) -> &'static str {
        match self {
            ReviewVerdict::Approve => "APPROVE",
            ReviewVerdict::RequestChanges => "REQUEST_CHANGES",
            ReviewVerdict::Comment => "COMMENT",
        }
    }

    /// For logs. Past tense, matching `PrAction::describe`.
    pub fn describe(self) -> &'static str {
        match self {
            ReviewVerdict::Approve => "approved",
            ReviewVerdict::RequestChanges => "sent change requests to",
            ReviewVerdict::Comment => "reviewed",
        }
    }

    /// Whether GitHub refuses this event without body text.
    ///
    /// Checked in the UI so the user sees "a comment is required" before
    /// they click, rather than a GraphQL refusal after.
    pub fn requires_body(self) -> bool {
        matches!(self, ReviewVerdict::RequestChanges | ReviewVerdict::Comment)
    }
}

/// GitHub's refusal when the pull request is already queued.
///
/// A substring rather than the whole message: `ClientError::Graphql`
/// carries GitHub's text verbatim, and the transport may wrap it. The
/// phrase is still specific enough that no other merge-queue refusal in
/// the reported log contains it.
const ALREADY_QUEUED: &str = "Pull request is already in the queue";

/// What a mutation does to a pull request.
///
/// An enum rather than free-form strings so the UI cannot ask for an
/// action that does not exist, and so logging names them consistently.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PrAction {
    Merge,
    Close,
    Reopen,
    ConvertToDraft,
    MarkReady,
    Enqueue,
    Dequeue,
}

impl PrAction {
    /// The GraphQL mutation field.
    fn field(self) -> &'static str {
        match self {
            PrAction::Merge => "mergePullRequest",
            PrAction::Close => "closePullRequest",
            PrAction::Reopen => "reopenPullRequest",
            PrAction::ConvertToDraft => "convertPullRequestToDraft",
            PrAction::MarkReady => "markPullRequestReadyForReview",
            PrAction::Enqueue => "enqueuePullRequest",
            PrAction::Dequeue => "dequeuePullRequest",
        }
    }

    /// For logs and error messages. Past tense reads correctly in both.
    pub fn describe(self) -> &'static str {
        match self {
            PrAction::Merge => "merged",
            PrAction::Close => "closed",
            PrAction::Reopen => "reopened",
            PrAction::ConvertToDraft => "converted to draft",
            PrAction::MarkReady => "marked ready for review",
            PrAction::Enqueue => "added to the merge queue",
            PrAction::Dequeue => "removed from the merge queue",
        }
    }

    /// What to ask for back, so the answer can be CHECKED rather than
    /// assumed.
    ///
    /// `clientMutationId` is an echo: it proves the mutation parsed, not
    /// that it did anything. For most actions that is all GitHub offers
    /// and the absence of an error really is the answer. Enqueue is the
    /// exception -- see `verify`.
    fn result_selection(self) -> &'static str {
        match self {
            PrAction::Enqueue | PrAction::Dequeue => "mergeQueueEntry { state pullRequest { id headRefOid updatedAt state isDraft isInMergeQueue mergeQueueEntry { state } } }",
            _ => "pullRequest { id headRefOid updatedAt state isDraft isInMergeQueue mergeQueueEntry { state } }",
        }
    }

    /// Whether the payload says the action actually happened.
    ///
    /// The same principle `add_review` already applies to PENDING
    /// reviews: the mutation succeeding is not the same as the change
    /// landing. `enqueuePullRequest` returns no error at all when it
    /// queues nothing -- `mergeQueueEntry` comes back null, or holds an
    /// entry GitHub immediately rejected -- and reporting that as
    /// success is what put "added to the merge queue" on screen for pull
    /// requests that were never in it.
    ///
    /// Unknown states are treated as SUCCESS, matching `add_review`'s
    /// rule: only states known to mean "not queued" are failures, since
    /// guessing that an unfamiliar value means failure would be a worse
    /// error than the one being fixed.
    fn verify(self, payload: &serde_json::Value) -> Result<(), ClientError> {
        if self != PrAction::Enqueue {
            return Ok(());
        }
        let entry = &payload["mergeQueueEntry"];
        if entry.is_null() {
            return Err(ClientError::Graphql(
                "GitHub accepted the request but did not add this pull request \
                 to the merge queue. It may not be mergeable, or the base \
                 branch may not use a merge queue."
                    .into(),
            ));
        }
        match entry["state"].as_str() {
            // Accepted, then rejected: an entry exists but it will never
            // merge, which is the "no record of being added" the report
            // describes once GitHub drops it.
            Some("UNMERGEABLE") => Err(ClientError::Graphql(
                "GitHub queued this pull request and then rejected it as \
                 unmergeable. Check the branch is up to date and its \
                 required checks pass."
                    .into(),
            )),
            Some("LOCKED") => Err(ClientError::Graphql(
                "GitHub could not queue this pull request: the merge queue \
                 is locked."
                    .into(),
            )),
            _ => Ok(()),
        }
    }

    /// Whether a refusal actually describes the state the caller wanted.
    ///
    /// `enqueuePullRequest` fails with "Pull request is already in the
    /// queue" when the pull request is ALREADY queued -- which is the
    /// end state the action asks for. Reporting it as a failure told
    /// the user their request was rejected while the thing they wanted
    /// was already true; a six-day log carried six of these (#746).
    ///
    /// Two ways to arrive here even though `PrActions` and `PrKebab`
    /// both offer `dequeue` rather than `enqueue` once `in_merge_queue`
    /// is set: a row whose queue state is older than the queue itself
    /// (the polls behind it can lag, #744), and `BulkBar`, which
    /// applies one action to an entire selection without filtering out
    /// the rows already in it.
    ///
    /// Deliberately the NARROWEST possible match. Every other
    /// merge-queue refusal in that same log is honest and must keep
    /// failing -- "N of M required status checks are expected", a
    /// transport `Service Error`, and the stacked-PR refusal that needs
    /// a different API (#743). Matching on the exact sentence rather
    /// than on "queue" is what keeps those failing.
    fn is_already_satisfied(self, e: &ClientError) -> bool {
        self == PrAction::Enqueue
            && matches!(e, ClientError::Graphql(m) if m.contains(ALREADY_QUEUED))
    }

    /// Whether this destroys work if done by mistake.
    ///
    /// Only `Close` qualifies. Merging is recoverable (revert, or reopen
    /// the branch) and is the action this app exists to speed up, so it
    /// applies immediately -- its safety comes from the button being
    /// enabled only when `mergeStateStatus` is CLEAN, not from a dialog.
    pub fn is_destructive(self) -> bool {
        matches!(self, PrAction::Close)
    }
}

/// Whether the thread ended up in the state the caller asked for.
///
/// The documents have always selected `thread { isResolved }` -- the field
/// crossed the wire and was thrown away, because both callers used
/// `graphql_mutation`, which discards the payload. So GitHub could accept
/// a resolve it did not apply (raced against a force-push that outdated
/// the thread) and the UI would toast "Conversation resolved" over a chip
/// that stayed amber.
///
/// Same rule as `add_review`'s PENDING check and `PrAction::verify`: only
/// a value KNOWN to contradict the request is a failure. A missing or
/// non-boolean field is left alone, because guessing that an unreadable
/// response means failure would report working resolves as broken -- a
/// worse error than the one being fixed.
fn verify_resolved(thread: &serde_json::Value, want: bool) -> Result<(), ClientError> {
    match thread["isResolved"].as_bool() {
        Some(got) if got != want => Err(ClientError::Graphql(
            if want {
                "GitHub accepted the request but the conversation is still \
                 unresolved. It may have been reopened, or the thread may \
                 have changed since this view loaded."
            } else {
                "GitHub accepted the request but the conversation is still \
                 resolved."
            }
            .into(),
        )),
        _ => Ok(()),
    }
}

/// A legacy successful return is not automatically proof for an inventory effect.
fn confirmed_review_receipt(
    v: &serde_json::Value,
    id: &str,
    verdict: ReviewVerdict,
) -> Option<(String, crate::inventory::ConfirmedReview)> {
    let receipt = &v["addPullRequestReview"]["pullRequestReview"];
    let state = receipt["state"].as_str();
    let review = match (verdict, state) {
        (ReviewVerdict::Approve, Some("APPROVED")) => Some(super::model::ReviewState::Approved),
        (ReviewVerdict::RequestChanges, Some("CHANGES_REQUESTED")) => {
            Some(super::model::ReviewState::ChangesRequested)
        }
        _ => None,
    };
    review.and_then(|review| {
        let head_oid = receipt["commit"]["oid"]
            .as_str()
            .filter(|s| !s.is_empty())?;
        let viewer = receipt["author"]["login"]
            .as_str()
            .filter(|s| !s.is_empty())?;
        (receipt["pullRequest"]["id"].as_str() == Some(id)).then(|| {
            (
                viewer.to_owned(),
                crate::inventory::ConfirmedReview {
                    head_oid: head_oid.into(),
                    review,
                    confirmed_at: crate::clock::now(),
                    receipt: None,
                    unresolved: false,
                    confirmed_by_read: false,
                },
            )
        })
    })
}

/// Internal proof for removing an owned cached row; not a transport-success flag.
#[derive(Debug, Clone)]
pub struct ConfirmedRemoval {
    pub viewer: String,
    pub id: String,
    pub head_oid: String,
}
#[derive(Debug, Clone)]
pub enum ConfirmedAction {
    Removal(ConfirmedRemoval),
    Facts {
        viewer: String,
        observation: crate::store::github_facts::Observation,
    },
}

fn confirmed_removal(
    data: &serde_json::Value,
    id: &str,
    action: PrAction,
    viewer: Option<&str>,
) -> Option<ConfirmedRemoval> {
    let expected = match action {
        PrAction::Merge => "MERGED",
        PrAction::Close => "CLOSED",
        _ => return None,
    };
    let row = &data[action.field()]["pullRequest"];
    if row["id"].as_str() != Some(id) || row["state"].as_str() != Some(expected) {
        return None;
    }
    Some(ConfirmedRemoval {
        viewer: viewer.filter(|v| !v.is_empty())?.into(),
        id: id.into(),
        head_oid: row["headRefOid"].as_str().filter(|h| !h.is_empty())?.into(),
    })
}

impl GitHubClient {
    /// Re-run the failed jobs of an Actions workflow run.
    ///
    /// REST, not GraphQL: there is no re-run mutation in the GraphQL
    /// schema at all (verified by introspection), so this is the only
    /// path. It is still a WRITE and still lives in this module, so the
    /// "reads and writes are separately auditable" split holds.
    ///
    /// Targets the WORKFLOW RUN rather than individual check runs. One
    /// call re-runs everything that failed, where per-check would be one
    /// request each -- and could not re-run a job that never started
    /// because an earlier one failed.
    ///
    /// GitHub answers 403 "This workflow run cannot be retried" for a
    /// run that succeeded or is too old. That text is returned verbatim,
    /// like every other refusal here.
    pub async fn rerun_failed_jobs(&self, repo: &str, run_id: u64) -> Result<(), ClientError> {
        self.rest_post(&format!(
            "/repos/{repo}/actions/runs/{run_id}/rerun-failed-jobs"
        ))
        .await
    }

    /// Open a pull request, returning its URL.
    ///
    /// REST rather than GraphQL: `createPullRequest` needs the
    /// repository's node ID, which would be an extra round trip to look
    /// up from an `owner/repo` we already have. The REST endpoint takes
    /// the slug directly.
    ///
    /// This is the first thing this app does that creates something on
    /// GitHub rather than acting on something already there. GitHub's
    /// own refusal is returned verbatim -- "No commits between main and
    /// x" and "A pull request already exists" are both display-ready and
    /// both actionable, where a reworded version would lose which one it
    /// was.
    pub async fn create_pull_request(
        &self,
        repo: &str,
        head: &str,
        base: &str,
        title: &str,
        body: &str,
    ) -> Result<String, ClientError> {
        let payload = serde_json::json!({
            "title": title,
            "head": head,
            "base": base,
            "body": body,
        });
        let data = self
            .rest_post_json(&format!("/repos/{repo}/pulls"), &payload)
            .await?;
        // The URL is the whole point of the return value. Its absence
        // means the response was not what was expected, which is worth
        // saying rather than returning an empty string that reads as a
        // successful no-op.
        data.get("html_url")
            .and_then(|u| u.as_str())
            .map(str::to_string)
            .ok_or_else(|| {
                // Not `Api`: nothing failed at the transport level.
                // GitHub answered, and the answer was not the shape a
                // created pull request has.
                ClientError::NotJson("pull request response without an html_url".into())
            })
    }

    /// Apply an action to a pull request.
    ///
    /// Returns the GitHub error verbatim on refusal -- a rejected merge
    /// ("base branch was modified", "required status check failed") is
    /// already display-ready prose, and rewording it would lose the
    /// specifics the user needs.
    pub async fn mutate_pr(
        &self,
        id: &str,
        action: PrAction,
    ) -> Result<Option<ConfirmedAction>, ClientError> {
        crate::queue_measurement::run(
            self.measurement_recorder(),
            crate::measurement::OperationClass::Action,
            async {
                let result = async {
                    let query = format!(
                        "mutation($id: ID!) {{ {}(input: {{ {}: $id }}) {{ {} }} }}",
                        action.field(),
                        if action == PrAction::Dequeue {
                            "id"
                        } else {
                            "pullRequestId"
                        },
                        action.result_selection()
                    );
                    let data = match self
                        .graphql_mutation_data(&json!({
                            "query": query,
                            "variables": { "id": id }
                        }))
                        .await
                    {
                        Ok(data) => data,
                        // Asking for a state that already holds is not a failure --
                        // see `is_already_satisfied` for why only this one refusal
                        // is forgiven.
                        Err(e) if action.is_already_satisfied(&e) => return Ok(None),
                        Err(e) => return Err(e),
                    };
                    action.verify(&data[action.field()])?;
                    let payload = &data[action.field()];
                    let node = if matches!(action, PrAction::Enqueue | PrAction::Dequeue) {
                        &payload["mergeQueueEntry"]["pullRequest"]
                    } else {
                        &payload["pullRequest"]
                    };
                    if let Some(viewer) = self.known_viewer() {
                        if node["id"].as_str() == Some(id) {
                            if let Some(mut observation) =
                                crate::store::github_facts::Observation::from_node(
                                    node,
                                    crate::clock::now(),
                                )
                            {
                                use crate::store::github_facts::Value;
                                // Only the acknowledged action is write authority; unrelated
                                // fields in the payload can still be provider-lagged.
                                observation
                                    .facts
                                    .retain(|fact| match (&fact.value, action) {
                                        (Value::Queue(true), PrAction::Enqueue)
                                        | (Value::Queue(false), PrAction::Dequeue)
                                        | (Value::Draft(true), PrAction::ConvertToDraft)
                                        | (Value::Draft(false), PrAction::MarkReady) => true,
                                        (Value::State(state), PrAction::Merge) => state == "merged",
                                        (Value::State(state), PrAction::Close) => state == "closed",
                                        (Value::State(state), PrAction::Reopen) => state == "open",
                                        _ => false,
                                    });
                                if !observation.facts.is_empty() {
                                    return Ok(Some(ConfirmedAction::Facts {
                                        viewer: viewer.into(),
                                        observation,
                                    }));
                                }
                            }
                        }
                    }
                    Ok(confirmed_removal(&data, id, action, self.known_viewer())
                        .map(ConfirmedAction::Removal))
                }
                .await;
                if let Ok(effect) = &result {
                    crate::queue_measurement::mark(
                        self.measurement_recorder(),
                        crate::measurement::Stage::Acknowledged,
                        if effect.is_some() {
                            crate::measurement::Outcome::Success
                        } else {
                            crate::measurement::Outcome::Unknown
                        },
                    );
                }
                result
            },
        )
        .await
    }

    /// Submit a review on a pull request.
    ///
    pub async fn add_review_at_head(&self, request: &BoundReviewRequest) -> BoundReviewOutcome {
        let verdict = match request.verdict.as_str() {
            "approve" => ReviewVerdict::Approve,
            "request_changes" => ReviewVerdict::RequestChanges,
            "comment" => ReviewVerdict::Comment,
            _ => {
                return BoundReviewOutcome::NotDispatched {
                    message: "Unknown review verdict".into(),
                }
            }
        };
        if request.id.is_empty()
            || request.repo.is_empty()
            || request.number == 0
            || request.expected_head.is_empty()
            || request.expected_viewer.is_empty()
            || (verdict.requires_body() && request.body.trim().is_empty())
        {
            return BoundReviewOutcome::NotDispatched { message: "A known pull request, account, viewed head and required review text are needed.".into() };
        }
        if self
            .known_viewer()
            .is_some_and(|viewer| !viewer.eq_ignore_ascii_case(&request.expected_viewer))
        {
            return BoundReviewOutcome::NotDispatched {
                message: "The active GitHub account changed. Check the account before reviewing."
                    .into(),
            };
        }
        let data = match self
            .graphql_mutation_data(&json!({
                "query": ADD_BOUND_REVIEW_DOC,
                "variables": { "id": request.id, "head": request.expected_head,
                    "event": verdict.event(), "body": request.body }
            }))
            .await
        {
            Ok(data) => data,
            Err(ClientError::NotDispatched(message)) => {
                return BoundReviewOutcome::NotDispatched { message }
            }
            Err(ClientError::Graphql(message)) => return BoundReviewOutcome::Rejected { message },
            // GitHub refused the token, so it did NOT apply the review: a
            // definite refusal, never `Uncertain` (#2013). The message
            // keeps the marker so the frontend offers sign-in, not a retry.
            Err(error @ ClientError::TokenRejected { .. }) => {
                return BoundReviewOutcome::Rejected {
                    message: error.to_string(),
                }
            }
            Err(ClientError::Api(octocrab::Error::GitHub { source, .. }))
                if source.status_code.is_client_error() =>
            {
                return BoundReviewOutcome::Rejected {
                    message: source.message.clone(),
                };
            }
            Err(error) => {
                return BoundReviewOutcome::Uncertain {
                    message: error.to_string(),
                }
            }
        };
        let review = &data["addPullRequestReview"]["pullRequestReview"];
        let text =
            |value: &serde_json::Value| value.as_str().filter(|s| !s.is_empty()).map(str::to_owned);
        let receipt = (|| {
            Some(SubmittedReview {
                review_id: text(&review["id"])?,
                state: text(&review["state"])?,
                actor: text(&review["author"]["login"])?,
                commit_oid: text(&review["commit"]["oid"])?,
                submitted_at: review["submittedAt"].as_str().and_then(|s| s.parse().ok()),
                pr_id: text(&review["pullRequest"]["id"])?,
                repo: text(&review["pullRequest"]["repository"]["nameWithOwner"])?,
                number: review["pullRequest"]["number"].as_u64()?,
            })
        })();
        if let Some(receipt) = receipt {
            if receipt.pr_id == request.id
                && receipt.repo.eq_ignore_ascii_case(&request.repo)
                && receipt.number == request.number
                && receipt.commit_oid == request.expected_head
                && receipt.actor.eq_ignore_ascii_case(&request.expected_viewer)
                && receipt.state != "PENDING"
            {
                crate::diag!("[diag] review semantic_receipt=confirmed");
                return BoundReviewOutcome::Acknowledged { receipt };
            }
        }
        crate::diag!("[diag] review semantic_receipt=unconfirmed");
        BoundReviewOutcome::Uncertain { message: "GitHub did not confirm a submitted review for the viewed head and account. Check the pull request on GitHub before trying again; a pending review must be submitted there.".into() }
    }

    /// The first write Headstate makes to a PR it does not own. Returns
    /// GitHub's refusal verbatim, like every other mutation here: "Can
    /// not approve your own pull request" is exactly what the user needs
    /// to read, and rewording it would lose that.
    pub async fn add_review(
        &self,
        id: &str,
        verdict: ReviewVerdict,
        body: &str,
    ) -> Result<Option<(String, crate::inventory::ConfirmedReview)>, ClientError> {
        let v = self
            .graphql_mutation_data(&json!({
                "query": ADD_REVIEW_DOC,
                "variables": { "id": id, "event": verdict.event(), "body": body }
            }))
            .await?;

        // The mutation succeeding is not the same as the review landing.
        // A PENDING review -- one GitHub filed but did not submit -- is
        // returned without any error, and reporting that as success is
        // what left the user staring at an unchanged button wondering
        // whether the click registered.
        //
        // Missing state is unconfirmed, not success. Any other nonempty state,
        // including one this build does not recognise, is left alone:
        // guessing that an unfamiliar state means failure would be a
        // worse error than the one being fixed.
        let state = v["addPullRequestReview"]["pullRequestReview"]["state"].as_str();
        if state.is_none_or(str::is_empty) {
            return Err(ClientError::UnconfirmedWrite);
        }
        if state == Some("PENDING") {
            return Err(ClientError::Graphql(
                "GitHub accepted the review but left it pending rather than \
                 submitting it. Open the pull request on GitHub to submit it."
                    .into(),
            ));
        }
        Ok(confirmed_review_receipt(&v, id, verdict))
    }

    /// Comment on a pull request without reviewing it.
    ///
    /// Distinct from a COMMENT review: this is a plain issue comment on
    /// the conversation, which is what the detail view already displays
    /// 50 of. A COMMENT review appears as a review in the timeline.
    pub async fn add_comment(&self, id: &str, body: &str) -> Result<(), ClientError> {
        self.graphql_mutation(&json!({
            "query": ADD_COMMENT_DOC,
            "variables": { "id": id, "body": body }
        }))
        .await
    }

    /// Resolve a review conversation.
    ///
    /// Takes the THREAD id from `ReviewThread.id`, not the pull request's.
    pub async fn resolve_thread(&self, thread_id: &str) -> Result<(), ClientError> {
        let data = self
            .graphql_mutation_data(&json!({
                "query": RESOLVE_THREAD_DOC,
                "variables": { "id": thread_id }
            }))
            .await?;
        verify_resolved(&data["resolveReviewThread"]["thread"], true)
    }

    /// Reopen a review conversation that was resolved.
    pub async fn unresolve_thread(&self, thread_id: &str) -> Result<(), ClientError> {
        let data = self
            .graphql_mutation_data(&json!({
                "query": UNRESOLVE_THREAD_DOC,
                "variables": { "id": thread_id }
            }))
            .await?;
        verify_resolved(&data["unresolveReviewThread"]["thread"], false)
    }

    /// Reply within a review conversation, keeping the answer attached to
    /// the code it is about rather than starting a new top-level comment.
    pub async fn reply_to_thread(&self, thread_id: &str, body: &str) -> Result<(), ClientError> {
        self.graphql_mutation(&json!({
            "query": REPLY_TO_THREAD_DOC,
            "variables": { "id": thread_id, "body": body }
        }))
        .await
    }

    /// Merge the base branch into a pull request's head -- GitHub's
    /// "Update branch" button.
    ///
    /// `expected_head` is the head OID the caller last saw. GitHub
    /// refuses if the branch has moved since, which is the whole point:
    /// without it, a stale click would quietly update a commit the user
    /// never looked at. The issue this implements calls out exactly that
    /// race ("the base moved between the check and the click"), and the
    /// argument is how GitHub lets us lose it rather than paper over it.
    /// Merge this pull request as soon as its checks pass.
    ///
    /// The answer to the most common blocked state: on a real account 6
    /// of 24 open PRs are UNSTABLE -- checks still running -- which is
    /// precisely "I would merge this the moment CI goes green", and the
    /// only way to say so was to leave the app.
    pub async fn enable_auto_merge(
        &self,
        id: &str,
        expected_head: &str,
    ) -> Result<(), ClientError> {
        let data = self
            .graphql_mutation_data(&json!({
                "query": ENABLE_AUTO_MERGE_DOC,
                "variables": { "id": id, "oid": expected_head }
            }))
            .await?;
        // `enabledAt` absent means nothing was armed. Distinguished from
        // an unreadable response the same way every other check here is:
        // only a MISSING request object is a failure, and a present one
        // whose timestamp we cannot parse is left alone.
        if data["enablePullRequestAutoMerge"]["pullRequest"]["autoMergeRequest"].is_null() {
            return Err(ClientError::Graphql(
                "GitHub accepted the request but did not enable auto-merge. \
                 The repository may not allow it, or branch protection may \
                 not permit squash merges."
                    .into(),
            ));
        }
        Ok(())
    }

    /// Cancel it, mirroring the enqueue/dequeue pair.
    pub async fn disable_auto_merge(&self, id: &str) -> Result<(), ClientError> {
        self.graphql_mutation(&json!({
            "query": DISABLE_AUTO_MERGE_DOC,
            "variables": { "id": id }
        }))
        .await
    }

    /// Delete a merged pull request's head branch.
    ///
    /// Measured: 31 of the last 60 merged PRs on a real account still
    /// held a live remote branch, 12 of them merged within two days.
    /// This is the app's own thesis -- agents create branches, PRs merge,
    /// the leftovers stay -- applied to the one domain where it did
    /// nothing.
    ///
    /// The caller must have established the PR is merged or closed:
    /// deleting the head ref of an OPEN pull request closes it off.
    pub async fn delete_ref(&self, ref_id: &str) -> Result<(), ClientError> {
        self.graphql_mutation(&json!({
            "query": DELETE_REF_DOC,
            "variables": { "id": ref_id }
        }))
        .await
    }

    /// The title GitHub has now; see `TITLE_READ_DOC`.
    async fn read_title(&self, id: &str) -> Result<String, ClientError> {
        let v = self
            .graphql_partial_ok(&json!({ "query": TITLE_READ_DOC, "variables": { "id": id } }))
            .await?;
        v["node"]["title"]
            .as_str()
            .map(str::to_string)
            .ok_or_else(|| {
                ClientError::Graphql("GitHub did not return this pull request's title.".into())
            })
    }

    /// Set a pull request's title to `title`, if GitHub's is still
    /// `expected` (#2046). Re-reads it after, and reports what it read.
    pub async fn set_title(
        &self,
        id: &str,
        expected: &str,
        title: &str,
    ) -> Result<TitleOutcome, ClientError> {
        let now = self.read_title(id).await?;
        if let Some(stop) = title_precheck(&now, expected, title) {
            return Ok(stop);
        }
        self.graphql_mutation_data(&json!({
            "query": UPDATE_TITLE_DOC,
            "variables": { "id": id, "title": title }
        }))
        .await?;
        Ok(title_after(self.read_title(id).await.ok(), title))
    }

    pub async fn update_pr_branch(&self, id: &str, expected_head: &str) -> Result<(), ClientError> {
        self.graphql_mutation(&json!({
            "query": UPDATE_BRANCH_DOC,
            "variables": { "id": id, "oid": expected_head }
        }))
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every action maps to a real mutation, verified against the live
    /// schema by introspection before this was written.
    #[test]
    fn every_action_names_a_real_mutation() {
        for (action, field) in [
            (PrAction::Merge, "mergePullRequest"),
            (PrAction::Close, "closePullRequest"),
            (PrAction::Reopen, "reopenPullRequest"),
            (PrAction::ConvertToDraft, "convertPullRequestToDraft"),
            (PrAction::MarkReady, "markPullRequestReadyForReview"),
            (PrAction::Enqueue, "enqueuePullRequest"),
            (PrAction::Dequeue, "dequeuePullRequest"),
        ] {
            assert_eq!(action.field(), field);
        }
    }

    /// Verified against the live schema by introspection:
    /// `PullRequestReviewEvent` is exactly COMMENT / APPROVE /
    /// REQUEST_CHANGES / DISMISS.
    #[test]
    fn removal_needs_terminal_state_matching_identity_head_and_known_account() {
        let data = json!({"mergePullRequest": {"pullRequest": {"id": "PR-a", "headRefOid": "head-a", "state": "MERGED"}}});
        let proof = confirmed_removal(&data, "PR-a", PrAction::Merge, Some("fixture")).unwrap();
        assert_eq!(proof.id, "PR-a");
        assert_eq!(proof.head_oid, "head-a");
        assert!(confirmed_removal(&data, "PR-b", PrAction::Merge, Some("fixture")).is_none());
        assert!(confirmed_removal(&data, "PR-a", PrAction::Merge, None).is_none());
        for key in ["id", "headRefOid", "state"] {
            let mut absent = data.clone();
            absent["mergePullRequest"]["pullRequest"][key] = serde_json::Value::Null;
            assert!(confirmed_removal(&absent, "PR-a", PrAction::Merge, Some("fixture")).is_none());
        }
        let open = json!({"closePullRequest": {"pullRequest": {"id": "PR-a", "headRefOid": "head-a", "state": "OPEN"}}});
        assert!(confirmed_removal(&open, "PR-a", PrAction::Close, Some("fixture")).is_none());
    }

    #[test]
    fn inventory_review_effect_requires_matching_semantic_receipt() {
        let valid = json!({"addPullRequestReview": {"pullRequestReview": {"state": "APPROVED", "commit": {"oid": "head-a"}, "pullRequest": {"id": "PR-a"}, "author": {"login": "fixture"}}}});
        let (viewer, effect) =
            confirmed_review_receipt(&valid, "PR-a", ReviewVerdict::Approve).unwrap();
        assert_eq!(viewer, "fixture");
        assert_eq!(effect.head_oid, "head-a");
        assert!(confirmed_review_receipt(&valid, "PR-b", ReviewVerdict::Approve).is_none());
        assert!(confirmed_review_receipt(&valid, "PR-a", ReviewVerdict::RequestChanges).is_none());
        for key in ["commit", "pullRequest", "author", "state"] {
            let mut absent = valid.clone();
            absent["addPullRequestReview"]["pullRequestReview"][key] = serde_json::Value::Null;
            assert!(confirmed_review_receipt(&absent, "PR-a", ReviewVerdict::Approve).is_none());
        }
    }

    #[test]
    fn every_verdict_names_a_real_event() {
        assert_eq!(ReviewVerdict::Approve.event(), "APPROVE");
        assert_eq!(ReviewVerdict::RequestChanges.event(), "REQUEST_CHANGES");
        assert_eq!(ReviewVerdict::Comment.event(), "COMMENT");
    }

    /// Approving with no words is normal and GitHub allows it. The other
    /// two are refused without a body, so the UI must ask first rather
    /// than let the user discover it through a GraphQL error.
    #[test]
    fn only_approve_may_omit_the_body() {
        assert!(!ReviewVerdict::Approve.requires_body());
        assert!(ReviewVerdict::RequestChanges.requires_body());
        assert!(ReviewVerdict::Comment.requires_body());
    }

    /// The documents are hoisted so these assert on what is actually
    /// sent, not on a copy that could drift.
    #[test]
    fn bound_review_document_selects_identity_head_and_ordered_receipt() {
        for field in [
            "commitOID: $head",
            "$head: GitObjectID!",
            "id state submittedAt",
            "author { login }",
            "commit { oid }",
            "pullRequest { id number repository { nameWithOwner } }",
        ] {
            assert!(ADD_BOUND_REVIEW_DOC.contains(field), "missing {field}");
        }
    }

    #[test]
    fn review_document_targets_the_pull_request_and_carries_the_event() {
        assert!(ADD_REVIEW_DOC.contains("addPullRequestReview"));
        assert!(ADD_REVIEW_DOC.contains("pullRequestId: $id"));
        assert!(ADD_REVIEW_DOC.contains("event: $event"));
        assert!(ADD_REVIEW_DOC.contains("$event: PullRequestReviewEvent!"));
    }

    /// `addComment` takes `subjectId`, NOT `pullRequestId` -- a different
    /// argument name from every other mutation in this module, and the
    /// kind of detail that is easy to get wrong from memory.
    #[test]
    fn comment_document_uses_subject_id() {
        assert!(ADD_COMMENT_DOC.contains("addComment"));
        assert!(ADD_COMMENT_DOC.contains("subjectId: $id"));
        assert!(!ADD_COMMENT_DOC.contains("pullRequestId"));
    }

    /// DISMISS is in the schema but must not be reachable: it dismisses
    /// someone else's review, which nothing in the UI asks for.
    #[test]
    fn dismiss_is_not_offered() {
        for v in [
            ReviewVerdict::Approve,
            ReviewVerdict::RequestChanges,
            ReviewVerdict::Comment,
        ] {
            assert_ne!(v.event(), "DISMISS");
        }
    }

    /// The thread mutations take `threadId`/`pullRequestReviewThreadId`,
    /// NOT the pull request id every other mutation here uses. Sending a
    /// PR id to these is the mistake this pins: GitHub answers with a type
    /// error, and the reply lands nowhere.
    #[test]
    fn thread_mutations_address_the_thread_not_the_pull_request() {
        assert!(RESOLVE_THREAD_DOC.contains("resolveReviewThread"));
        assert!(RESOLVE_THREAD_DOC.contains("threadId"));
        assert!(UNRESOLVE_THREAD_DOC.contains("unresolveReviewThread"));
        assert!(UNRESOLVE_THREAD_DOC.contains("threadId"));
        assert!(REPLY_TO_THREAD_DOC.contains("addPullRequestReviewThreadReply"));
        assert!(REPLY_TO_THREAD_DOC.contains("pullRequestReviewThreadId"));
        // A reply must not be routed through addComment, which would post
        // a top-level comment detached from the code under discussion.
        assert!(!REPLY_TO_THREAD_DOC.contains("addComment"));
    }

    /// The bug this guards: `enqueuePullRequest` returns NO error when it
    /// queues nothing, so asking only for `clientMutationId` reported
    /// "added to the merge queue" for pull requests that were never in
    /// it. The answer is in `mergeQueueEntry`, which must be requested.
    #[test]
    fn enqueue_asks_for_the_field_that_proves_it_worked() {
        for action in [
            PrAction::Enqueue,
            PrAction::Dequeue,
            PrAction::Merge,
            PrAction::Close,
            PrAction::Reopen,
            PrAction::ConvertToDraft,
            PrAction::MarkReady,
        ] {
            let selection = action.result_selection();
            for field in ["id", "headRefOid", "updatedAt", "state"] {
                assert!(selection.contains(field));
            }
            if matches!(action, PrAction::Enqueue | PrAction::Dequeue) {
                assert!(selection.starts_with("mergeQueueEntry { state pullRequest"));
            }
        }
    }

    /// A null entry means nothing was queued at all.
    #[test]
    fn a_null_merge_queue_entry_is_a_failure() {
        let err = PrAction::Enqueue
            .verify(&json!({ "mergeQueueEntry": null }))
            .unwrap_err();
        assert!(
            err.to_string().contains("did not add"),
            "the message must say what GitHub actually did: {err}"
        );
    }

    /// Accepted, then rejected. An entry exists, so a null check alone
    /// would pass this -- and the pull request still never merges.
    #[test]
    fn an_unmergeable_entry_is_a_failure() {
        let err = PrAction::Enqueue
            .verify(&json!({ "mergeQueueEntry": { "state": "UNMERGEABLE" } }))
            .unwrap_err();
        assert!(err.to_string().contains("unmergeable"), "{err}");
    }

    #[test]
    fn a_locked_queue_is_a_failure() {
        let err = PrAction::Enqueue
            .verify(&json!({ "mergeQueueEntry": { "state": "LOCKED" } }))
            .unwrap_err();
        assert!(err.to_string().contains("locked"), "{err}");
    }

    /// The states that mean it worked.
    #[test]
    fn a_queued_entry_is_a_success() {
        for state in ["QUEUED", "AWAITING_CHECKS", "MERGEABLE"] {
            assert!(
                PrAction::Enqueue
                    .verify(&json!({ "mergeQueueEntry": { "state": state } }))
                    .is_ok(),
                "{state} means the pull request is in the queue"
            );
        }
    }

    /// Same rule as `add_review`'s PENDING check: only states KNOWN to
    /// mean "not queued" are failures. Treating an unfamiliar value as a
    /// failure would report a working enqueue as broken, which is a worse
    /// error than the one being fixed.
    #[test]
    fn an_unknown_entry_state_is_not_treated_as_failure() {
        assert!(PrAction::Enqueue
            .verify(&json!({ "mergeQueueEntry": { "state": "SOME_NEW_STATE" } }))
            .is_ok());
    }

    /// The refusal that means the request already got what it asked
    /// for: the pull request is queued, so a failure toast is wrong
    /// (#746).
    #[test]
    fn already_in_the_queue_is_not_a_failure() {
        let e = ClientError::Graphql("Pull request is already in the queue".into());
        assert!(PrAction::Enqueue.is_already_satisfied(&e));
    }

    /// The other merge-queue refusals from the same log. Each is an
    /// honest "no" -- checks really are missing, and the stacked-PR case
    /// needs a different API (#743) -- so each must keep reaching the
    /// user as a failure.
    #[test]
    fn the_genuine_merge_queue_refusals_still_fail() {
        for message in [
            "Pull request 1 of 2 required status checks are expected.",
            "This pull request is part of a stack and must be enqueued using \
             the asynchronous merge REST API.",
            "Pull request is not mergeable",
        ] {
            let e = ClientError::Graphql(message.into());
            assert!(
                !PrAction::Enqueue.is_already_satisfied(&e),
                "{message} is a real refusal and must keep failing"
            );
        }
    }

    /// A transport failure carries no GraphQL message at all, so it can
    /// never be mistaken for the queued state.
    #[test]
    fn a_transport_failure_is_never_forgiven() {
        let e = ClientError::NotJson("Service Error: client error (SendRequest)".into());
        assert!(!PrAction::Enqueue.is_already_satisfied(&e));
    }

    /// Scoped to enqueue. "Already in the queue" coming back from a
    /// DEQUEUE would mean the pull request did not leave, which is a
    /// failure and must not be swallowed by a message match alone.
    #[test]
    fn only_enqueue_forgives_the_already_queued_message() {
        let e = ClientError::Graphql("Pull request is already in the queue".into());
        for a in [
            PrAction::Merge,
            PrAction::Close,
            PrAction::Reopen,
            PrAction::ConvertToDraft,
            PrAction::MarkReady,
            PrAction::Dequeue,
        ] {
            assert!(!a.is_already_satisfied(&e), "{a:?} must not forgive this");
        }
    }

    /// The check is enqueue-specific. Every other action's payload is an
    /// echo, and demanding a queue entry from `mergePullRequest` would
    /// fail every merge.
    #[test]
    fn other_actions_are_not_subject_to_the_queue_check() {
        for a in [PrAction::Merge, PrAction::Close, PrAction::Dequeue] {
            assert!(a.verify(&json!({ "clientMutationId": null })).is_ok());
        }
    }

    /// The bug: the documents ALWAYS selected `thread { isResolved }`, but
    /// both callers used the discarding helper, so the proof crossed the
    /// wire and was thrown away. GitHub can accept a resolve it does not
    /// apply.
    #[test]
    fn a_resolve_that_did_not_take_is_a_failure() {
        let err = verify_resolved(&json!({ "isResolved": false }), true).unwrap_err();
        assert!(
            err.to_string().contains("still \nunresolved")
                || err.to_string().contains("still unresolved"),
            "{err}"
        );
    }

    #[test]
    fn an_unresolve_that_did_not_take_is_a_failure() {
        let err = verify_resolved(&json!({ "isResolved": true }), false).unwrap_err();
        assert!(err.to_string().contains("still resolved"), "{err}");
    }

    #[test]
    fn a_thread_in_the_requested_state_is_a_success() {
        assert!(verify_resolved(&json!({ "isResolved": true }), true).is_ok());
        assert!(verify_resolved(&json!({ "isResolved": false }), false).is_ok());
    }

    /// Same restraint as `add_review`'s PENDING check and
    /// `PrAction::verify`: only a value KNOWN to contradict the request
    /// fails. Treating an unreadable response as failure would report
    /// working resolves as broken.
    #[test]
    fn an_unreadable_thread_is_not_treated_as_failure() {
        assert!(verify_resolved(&json!(null), true).is_ok());
        assert!(verify_resolved(&json!({}), true).is_ok());
        assert!(verify_resolved(&json!({ "isResolved": "yes" }), true).is_ok());
    }

    /// Auto-merge claims a write GitHub will perform LATER, unattended.
    /// With only `clientMutationId` back, "accepted but armed nothing"
    /// and "armed" were indistinguishable -- and nothing in the app reads
    /// `autoMergeRequest` afterwards, so no later view could correct it.
    #[test]
    fn auto_merge_asks_for_proof_that_it_armed() {
        assert!(ENABLE_AUTO_MERGE_DOC.contains("autoMergeRequest"));
        assert!(ENABLE_AUTO_MERGE_DOC.contains("enabledAt"));
        assert!(
            !ENABLE_AUTO_MERGE_DOC.contains("clientMutationId"),
            "the echo field proves only that the mutation parsed"
        );
    }

    /// The thread documents must keep selecting their proof field --
    /// dropping it is what created this bug, and it is invisible at the
    /// call site.
    #[test]
    fn thread_documents_select_their_proof_field() {
        assert!(RESOLVE_THREAD_DOC.contains("isResolved"));
        assert!(UNRESOLVE_THREAD_DOC.contains("isResolved"));
    }

    /// Only Close destroys work. Merging is recoverable and is the action
    /// this app exists to speed up, so a dialog in front of it would
    /// defeat the point -- its safety comes from the button being enabled
    /// only when GitHub says the PR is mergeable.
    #[test]
    fn only_closing_is_treated_as_destructive() {
        assert!(PrAction::Close.is_destructive());
        for a in [
            PrAction::Merge,
            PrAction::Reopen,
            PrAction::ConvertToDraft,
            PrAction::MarkReady,
            PrAction::Enqueue,
            PrAction::Dequeue,
        ] {
            assert!(!a.is_destructive(), "{a:?} should not need confirmation");
        }
    }

    /// Auto-merge is a DEFERRED write: it fires later, unattended, when
    /// nobody is looking. That is categorically different from the
    /// immediate actions whose safety comes from the button being
    /// enabled only on CLEAN, so the mutation pins expectedHeadOid --
    /// without it, a push after enabling auto-merges a commit the user
    /// never saw.
    #[test]
    fn auto_merge_pins_the_head_it_was_enabled_on() {
        assert!(
            ENABLE_AUTO_MERGE_DOC.contains("$oid: GitObjectID!"),
            "the OID must be non-null or it can be silently omitted"
        );
        assert!(ENABLE_AUTO_MERGE_DOC.contains("expectedHeadOid: $oid"));
        assert!(ENABLE_AUTO_MERGE_DOC.contains("enablePullRequestAutoMerge"));
        // Disabling needs no OID: cancelling is safe whatever the head is.
        assert!(!DISABLE_AUTO_MERGE_DOC.contains("expectedHeadOid"));
    }

    /// The mutation is `deleteRef`, not a PR-specific one -- there is no
    /// `deletePullRequestHeadRef`, and `deleteLinkedBranch` is for
    /// issue-linked branches and takes a different id.
    #[test]
    fn deleting_a_branch_uses_the_ref_node() {
        assert!(DELETE_REF_DOC.contains("deleteRef"));
        assert!(DELETE_REF_DOC.contains("refId: $id"));
        assert!(!DELETE_REF_DOC.contains("deleteLinkedBranch"));
    }

    /// Descriptions are logged and shown in errors, so they must read as
    /// prose in both: "octocat/hello-world#42 merged".
    #[test]
    fn descriptions_read_as_past_tense_prose() {
        assert_eq!(PrAction::Merge.describe(), "merged");
        assert_eq!(PrAction::Enqueue.describe(), "added to the merge queue");
        assert_eq!(PrAction::MarkReady.describe(), "marked ready for review");
    }

    /// Updating a branch must send `expectedHeadOid`. Without it GitHub
    /// updates whatever the head is *now*, so a click on a stale row
    /// would act on a commit the user never saw. The typed `GitObjectID!`
    /// declaration is what makes the argument non-optional at the wire
    /// level, so both halves are pinned here.
    #[test]
    fn updating_a_branch_pins_the_expected_head() {
        let doc = UPDATE_BRANCH_DOC;
        assert!(
            doc.contains("$oid: GitObjectID!"),
            "the OID must be declared non-null or it can be silently omitted"
        );
        assert!(
            doc.contains("expectedHeadOid: $oid"),
            "the OID must actually be passed to the mutation"
        );
        assert!(doc.contains("updatePullRequestBranch"));
    }

    /// #2046: the title write sends the title and asks for it back, and the
    /// read names the node -- never the branch.
    #[test]
    fn title_documents_carry_what_they_need() {
        assert!(UPDATE_TITLE_DOC
            .contains("updatePullRequest(input: { pullRequestId: $id, title: $title })"));
        assert!(UPDATE_TITLE_DOC.contains("pullRequest { title }"));
        assert!(
            !UPDATE_TITLE_DOC.contains("headRef"),
            "the branch is never renamed"
        );
        assert!(TITLE_READ_DOC.contains("node(id: $id) { ... on PullRequest { title } }"));
    }

    #[test]
    fn a_title_is_written_only_over_the_one_the_row_showed() {
        assert_eq!(title_precheck("fix", "fix", "ABC-1: fix"), None);
        assert_eq!(
            title_precheck("ABC-1: fix", "fix", "ABC-1: fix"),
            Some(TitleOutcome::AlreadySet)
        );
        assert_eq!(
            title_precheck("fix it", "fix", "ABC-1: fix"),
            Some(TitleOutcome::Changed {
                title: "fix it".into()
            })
        );
    }

    #[test]
    fn a_write_is_confirmed_only_by_reading_it_back() {
        assert_eq!(
            title_after(Some("ABC-1: fix".into()), "ABC-1: fix"),
            TitleOutcome::Written {
                title: "ABC-1: fix".into()
            }
        );
        assert_eq!(
            title_after(None, "ABC-1: fix"),
            TitleOutcome::Unconfirmed { title: None }
        );
        assert_eq!(
            title_after(Some("other".into()), "ABC-1: fix"),
            TitleOutcome::Unconfirmed {
                title: Some("other".into())
            }
        );
    }
}
