import type { DiscoveryDiagnostic } from "../types/pr";
import type { MeasurementStatus, MeasurementExportReceipt, ClientMeasurement, MeasurementCapture } from "../types/measurement";
import type { TranscriptWatch } from "../types/transcript";
/// Typed wrappers around the Tauri command surface in
/// `src-tauri/src/commands.rs`. Every command returns `Result<T, String>` on
/// the Rust side, which Tauri surfaces as a *rejected* promise (not a
/// resolved `Err` value) when the Rust side returns `Err`. Callers that need
/// to distinguish "not authenticated" from a network failure should inspect
/// the rejection message; `AuthGate` covers the common case by gating
/// render on `get_auth_state` before anything else calls in.
///
/// Each wrapper goes through `transport.call` rather than Tauri's
/// `invoke` directly, so the same signatures can be served by a network
/// client on the mobile companion. On the desktop the transport IS
/// `invoke`; see `transport.ts`.

import { call } from "./transport";
import type { PrIdentity, Source } from "../types/identity";
import type { MergeRequest } from "../types/gitlab";
import type {
  IssueBatch,
  JiraConnection,
  KeyLookup,
  LinkIndex,
  ProjectList,
  ProjectStatuses,
  StatusExpectations,
  TransitionResult,
} from "../types/jira";
import type {
  ClaudeMdAdviceMode,
  ClaudeMdAdviceResult,
  ClaudeMdEffectiveScan,
  ClaudePrLink,
  AlertReport,
  Artifact,
  Branch,
  DeleteOutcome,
  ClaudeMdScan,
  ClaudeImported,
  PopulationProgress,
  ClaudeIndexCoverage,
  ClaudeSearchAnswer,
  ClaudeOverview,
  ClaudeCoverage,
  PluginsReport,
  ClaudeRestartList,
  ClaudeSessionDetail,
  ClaudeStopProposal,
  ClaudeStopOutcome,
  WireClaudeSessionList,
  ClaudeUsage,
  ClaudeSubagentRollup,
  ClaudeObservation,
  ClaudeCorpus,
  ProjectReport,
  UpdateRequest,
  UpdateFilter,
  CleanupPrefs,
  LedgerEntry,
  Venv,
  VenvRemoval,
  ArtifactRemoval,
  Assessment,
  DanglingVolume,
  DockerBuild,
  DockerDiskUsage,
  DockerImage,
  DockerState,
  Footprint,
  HealthSample,
  ImageRemovalOutcome,
  NetProcess,
  PrDetail,
  PrStack,
  PullRequest,
  ReviewGates,
  PusherAsk,
  RowPusher,
  Worktree,
  WorktreeScan,
  RepoTree,
  RepoFile,
} from "../types/pr";
import type {
  RemoteTranscriptFind,
  RemoteTranscriptWindow,
  TranscriptBlockText,
  TranscriptPageAnchor,
  TranscriptPageDirection,
} from "../types/transcript";
import type { OpeningPrompt, SessionDigest } from "../types/sessionDigest";
import type { DiagnosticBundle } from "../types/report";

export interface AuthState {
  ok: boolean;
  message: string;
}

export interface GitLabAuthState {
  viewer?: string | null;
  host: string;
  ok: boolean;
  issue: "missingCli" | "unverified" | "timedOut" | "apiUnavailable" | "invalidHost" | null;
  message: string;
  /// False when no host is saved in Settings and the default was checked.
  /// Optional: a desktop older than the phone does not send it.
  configured?: boolean;
  /// Hosts glab reports a login for, read after a failed check. Absent or
  /// null is "not read", never "signed in nowhere".
  signedInHosts?: string[] | null;
}

/// The cached snapshot. Never talks to GitHub. Returns `[]` both when
/// nothing has ever been polled and when auth failed at startup -- callers
/// must consult `getAuthState` to tell those apart.
export const getCached = () => call<PullRequest[]>("get_cached");

export type SourceList = "authored" | "reviewing";
export type SourceCoverage = "complete" | "unknown" | { partial: { total: number | null } };
export type SourceSnapshot = {
  session?: string | null;
  source: Source;
  list: SourceList;
  ownership?: { state: "live_verified" | "credential_bound"; owner: string } | { state: "unverified" | "different_account" } | { state: "saved_desktop"; owner: string; desktop: string };
  data:
    | { state: "missing" | "unreadable" }
    | { state: "withheld"; reason: string }
    | { state: "available"; prs: PullRequest[]; fetched_at: string; stale_secs: number | null; coverage: SourceCoverage }
    | { state: "git_lab_available"; mrs: MergeRequest[]; fetched_at: string; stale_secs: number | null; coverage: SourceCoverage };
};
export type SourceRefreshResult = {
  source: Source;
  list: SourceList;
  prs: PullRequest[] | null;
  mrs: MergeRequest[] | null;
  coverage: SourceCoverage;
};
export type SourcePollUpdate = {
  /** Receipt owner; absent on older desktops. */
  owner?: string | null;
  source: Source;
  list: SourceList;
  phase: "not_requested" | "fetching" | "ready" | "partial" | "unknown" | "retrying" | "failed" | "not_asked";
  error: string | null;
  session: string;
  revision: number;
  receipt_revision: number | null;
  completed_request: string | null;
  last_received_at: string | null;
  mrs: MergeRequest[] | null;
  coverage: SourceCoverage | null;
};
export type SourceRefreshReply = SourceRefreshResult | {
  request_id: string;
  update: SourcePollUpdate;
};
export const getSourceSnapshot = (source: Source, list: SourceList) =>
  call<SourceSnapshot>("get_source_snapshot", { source, list });
export const refreshSelectedSource = (source: Source, list: SourceList, requestId?: string) =>
  call<SourceRefreshReply>("refresh_source", { source, list, requestId });
export const setSourceSelection = (selection: "github" | "gitlab" | "both") =>
  call<void>("set_source_selection", { selection });

/// A user-initiated, out-of-band fetch. Does not persist to SQLite and does
/// not affect the poll loop's cadence.
export const refreshNow = () => call<PullRequest[]>("refresh_now");
/// Opt into correlated replies; older paired desktops still return arrays.
export const refreshSource = (list: "authored" | "reviewing", requestId: string) =>
  call<import("./sourceRefresh").RefreshReply>(list === "authored" ? "refresh_now" : "get_reviewing", { requestId });

/// Interface preferences. Mirrors the Rust `UiPrefs`.
export interface UiPrefs {
  hidden_views: string[];
  close_hides_to_tray: boolean;
  announce_updates: boolean;
  /// Whether the Claude Code integrations are switched on (#916).
  ///
  /// A CAPABILITY, not a `hidden_views` entry. That list means "I do not
  /// want to see this" and `ViewSwitcher` honours it loosely on purpose --
  /// `ALWAYS_OFFERED` and the current-view hatch both override it. A
  /// switched-off integration must not survive either, because there is no
  /// page behind the entry. See the note at the `capabilityOff` check.
  claude_integrations_enabled: boolean;
  /// A launcher template holding `{command}`, or empty for none.
  ///
  /// Empty is the default and means the Claude buttons copy, exactly as
  /// they always have (#1126).
  terminal_command: string;
  /// Whether to write the verbose `[diag]` timing log.
  ///
  /// Kept as a switch rather than removed after v3.5.3: the next
  /// "it is slow on my machine" report wants exactly this log, and
  /// asking someone to install a special build to produce it is much
  /// worse than a checkbox.
  diagnostic_logging: boolean;
  /// Days idle before a virtualenv counts as stale. 0 means the default.
  stale_venv_days: number;
  /// Charge below which the battery alert fires, in percent (#720).
  ///
  /// 0 means "never set" and resolves to 25 in Rust
  /// (`health::alerts::low_percent`), exactly like `stale_venv_days` --
  /// a stored 0 from an upgrade must not silently disable the alert.
  ///
  /// This is CHARGE, not capacity. See `HealthBattery`.
  battery_low_percent: number;
  /// Whether the Jira integration is switched on (epic #2031). A
  /// CAPABILITY, like `claude_integrations_enabled`; defaults off.
  jira_enabled: boolean;
  /// Jira project keys not to match. Empty: every visible project matches.
  jira_excluded_projects: string[];
  /// Per project key, what its tickets should say while a pull request is
  /// open and once it merged (#2034). Absent: the drift rules' defaults.
  jira_status_expectations: Record<string, StatusExpectations>;
  /// Whether pull-request rows show ticket chips. Default true. Off hides
  /// them on PR rows only; the PR's own page, worktree rows and branch
  /// rows keep theirs.
  jira_chips_on_prs: boolean;
  /// How "Start work" names a ticket's branch (#2045), with `{key}` and
  /// `{summary}` placeholders. Empty: the default, `{key}-{summary}`.
  jira_branch_template: string;
  /// Whether the user's open pull requests that name no ticket are marked
  /// "no ticket", with a filter in My PRs (#2046). Default false.
  jira_no_ticket_marker: boolean;
  /// Minutes after a merge before "merged, but the ticket did not move"
  /// is raised (#2042). Default 15; 0 is no wait.
  jira_merge_grace_mins: number;
}

export const getUiPrefs = () => call<UiPrefs>("get_ui_prefs");
export const setUiPrefs = (prefs: UiPrefs, measurementCapture = false) =>
  measurementCapture && import.meta.env.VITE_TARGET === "desktop"
    ? call<MeasurementCapture | null>("set_ui_prefs", { prefs, measurementCapture: true })
    : call<void>("set_ui_prefs", { prefs });

/// Whether the app starts at login.
///
/// Asked of the OS rather than stored: the user can turn it off in
/// System Settings, and a stored flag would then disagree with reality.
export const getAutostart = () => call<boolean>("get_autostart");
export const setAutostart = (enabled: boolean) =>
  call<void>("set_autostart", { enabled });
/// Whether phones can connect to this desktop right now.
///
/// The live state rather than the stored setting, for the same reason
/// as autostart: the two differ when the port could not be bound at
/// startup, and the checkbox should say what is true.
export const getRemoteEnabled = () => call<boolean>("get_remote_enabled");
export const setRemoteEnabled = (enabled: boolean) =>
  call<void>("set_remote_enabled", { enabled });
/// What the app already knows about a worktree's unmerged work.
///
/// Per row rather than per scan: several git calls each, so this is
/// asked only when a user actually opens a row.
export const assessWorktree = (repoPath: string, worktreePath: string, branch: string) =>
  call<Assessment>("assess_worktree", { repoPath, worktreePath, branch });

/// Which desktop notifications the user wants.
///
/// Mirrors the Rust `NotifyPrefs`. Absent on the Rust side means
/// everything on, matching what the app did before the setting existed.
export interface NotifyPrefs {
  enabled: boolean;
  ci_failed: boolean;
  conflicted: boolean;
  /// Notify when a pull request enters the "Ready for review" set: green
  /// checks, no blockers, and the user is a requested reviewer.
  ready_to_review: boolean;
  /// Notify when a pull request APPEARS that was not there before
  /// (#789). Unlike `ready_to_review` this says nothing about state: a
  /// red, conflicted pull request appearing is still news.
  new_pr: boolean;
  /// Notify about this machine's battery: low charge, fast discharge, or
  /// discharging while plugged in (#720).
  ///
  /// One category for all three, because they are one subject to a
  /// person. Until #789 these notified unconditionally, with only the
  /// threshold below to adjust WHEN -- there was no way to want pull
  /// request notifications and not machine ones.
  health_battery: boolean;
  /// Notify when this machine's CPU is busy with nothing in particular
  /// (#791).
  health_cpu: boolean;
  /// Notify when a watched Claude Code session dies (#979).
  ///
  /// Gated TWICE on the desktop: by this and by
  /// `claude_integrations_enabled`, which defaults off. That second gate
  /// is why this one defaults ON despite being new -- nobody can be
  /// interrupted by it without having first asked the app to watch their
  /// Claude sessions. `poll.rs`'s field doc argues it.
  claude_crashed: boolean;
  /// Notify when a pull request and its Jira issue first disagree as a
  /// fact (#2043): open while To Do, or merged and not moved. Default off.
  jira_drift: boolean;
}

export const getNotifyPrefs = () => call<NotifyPrefs>("get_notify_prefs");

export const setNotifyPrefs = (prefs: NotifyPrefs) =>
  call<void>("set_notify_prefs", { prefs });

/// Re-run the failed jobs of a pull request's CI.
///
/// Takes the workflow RUN id, not a check id: one call re-runs every
/// failed job in that run, and a per-check call could not restart a job
/// that never started because an earlier one failed.
export const rerunChecks = (repo: string, number: number, runId: number) =>
  call<void>("rerun_checks", { repo, number, runId });

/// The platform and architecture this build was compiled for.
///
/// From Rust compile-time constants rather than the webview, so it
/// cannot disagree with the binary the user is running.
export const buildTarget = () => call<[string, string]>("build_target");

/// How many pull requests await the user's review.
///
/// A count, not a list: the sidebar badge needs a number on every view,
/// and asking for the list costs 6 rate-limit points and ~4s against 1
/// and ~0.9s for this.
export const countReviewing = () => call<number>("count_reviewing");

/// The authenticated user's login.
///
/// Asked once and cached forever: it cannot change during a session.
export const getViewer = () => call<string>("get_viewer");

/// A review verdict. Mirrors the Rust `ReviewVerdict`; the strings must
/// match `parse_verdict` in commands.rs exactly, which rejects anything
/// else rather than guessing.
///
/// GitHub's schema also has DISMISS, deliberately unreachable here: it
/// dismisses someone else's review, which nothing in the UI asks for.
export type ReviewVerdictName = "approve" | "request_changes" | "comment";

/// Submit a review on a pull request.
///
/// The first write to a PR the user does not own. `body` may be empty
/// only for `approve`; the Rust side rejects the other two without it
/// rather than letting GitHub refuse after a round-trip.
export const reviewPr = (
  id: string,
  repo: string,
  number: number,
  verdict: ReviewVerdictName,
  body: string,
) => call<void>("review_pr", { id, repo, number, verdict, body });

export interface BoundReviewRequest {
  id: string; repo: string; number: number; verdict: ReviewVerdictName; body: string;
  expected_head: string; expected_viewer: string;
}
export interface SubmittedReview {
  review_id: string; state: string; actor: string; commit_oid: string;
  submitted_at: string | null; pr_id: string; repo: string; number: number;
}
export type BoundReviewOutcome =
  | { outcome: "acknowledged"; receipt: SubmittedReview }
  | { outcome: "uncertain" | "not_dispatched" | "rejected"; message: string };
export const reviewPrAtHead = (request: BoundReviewRequest) =>
  call<BoundReviewOutcome>("review_pr_at_head", { request });

/// Comment on a pull request without reviewing it.
export const commentOnPr = (id: string, repo: string, number: number, body: string) =>
  call<void>("comment_on_pr", { id, repo, number, body });

/// Resolve a review conversation. Takes the THREAD's id, not the PR's.
export const resolveThread = (threadId: string, repo: string, number: number) =>
  call<void>("resolve_thread", { threadId, repo, number });

/// Reopen a resolved conversation -- the undo for `resolveThread`.
export const unresolveThread = (threadId: string, repo: string, number: number) =>
  call<void>("unresolve_thread", { threadId, repo, number });

/// Reply inside a conversation, keeping the answer attached to the code
/// it is about rather than starting a new top-level comment.
export const replyToThread = (
  threadId: string,
  repo: string,
  number: number,
  body: string,
) => call<void>("reply_to_thread", { threadId, repo, number, body });

/// Repos and their worktrees, WITHOUT safety classification, and what the
/// walk could not read.
///
/// ~800ms for 37 repos and 295 worktrees; safe to block a view on.
///
/// A `WorktreeScan` rather than a bare `WorktreeRepo[]` since #951: a
/// repository whose worktree listing failed was dropped from the payload
/// entirely, so the page read it as "not a repository". The shortfall
/// rides in the SAME payload rather than in a second command, because a
/// second command would mean a second full walk -- which `useWorktrees`'
/// own comment and #846's `retry: false` reasoning both forbid.
export const listWorktrees = () => call<WorktreeScan>("list_worktrees");

/// One directory level of a repository, from the git INDEX (#1031).
///
/// Not from `readdir`, and the measurement is what decides it: 672
/// tracked files against 623,488 on disk in this repository's own
/// checkout, a 928x amplification that is almost entirely
/// `src-tauri/target/` and `node_modules`. `git ls-files` answers in
/// 0.01s where a `scandir`+`stat` of one build directory takes 0.718s.
///
/// `repoPath` is the repository ROOT, and the command re-derives it
/// against the live `list_worktrees` scan before touching a path -- so a
/// selection the sidebar made five minutes ago cannot authorise a read
/// (#1036). `path` is repository-relative, `""` for the root.
///
/// REJECTS rather than returning an empty listing when git fails, which
/// is #846's exact shape and the one thing this must not blur.
export const repoTree = (repoPath: string, path: string) =>
  call<RepoTree>("repo_tree", { repoPath, path });

/// One file's bounded contents (#1033).
///
/// Bounded INSIDE the command -- a 256 KB window from the head, a binary
/// refusal by NUL byte rather than by extension, and the same containment
/// guard `repoTree` uses -- which is the property that makes the
/// `Class::Read` row safe rather than a second set of limits to keep in
/// sync. The phone inherits all three; the 275 MB tracked zip measured in
/// the corpus is never read, let alone sent.
export const repoFile = (repoPath: string, path: string) =>
  call<RepoFile>("repo_file", { repoPath, path });

/// Classify one repo's worktrees. Per repo, and STREAMING: each verdict
/// is also emitted on `worktree-safety` as it is reached.
///
/// "Four git calls each" is what this comment used to say, and it is
/// wrong in the direction that caused #830. The count is UNBOUNDED:
/// `content_landed` on the Rust side spends up to four git calls per
/// CHANGED FILE, so one branch touching 100 files is ~400 calls. That is
/// why a per-call timeout never bounded this pass, and why a 111-worktree
/// repository could show sizes, count to 111, and never resolve a single
/// safety verdict. MEASURED per worktree, serial: a 114ms median against
/// a 3295ms max inside ONE repository -- a 29x spread, because the cost
/// tracks changed files rather than worktree count.
///
/// Await this for the settled set; subscribe to `worktree-safety` for the
/// rows as they land. `useWorktreeSafety` does both.
export const classifyWorktrees = (repoPath: string) =>
  call<Worktree[]>("classify_worktrees", { repoPath });

/// One repository's MAIN CHECKOUT, classified (#1042).
///
/// The All Repositories table's Status column. It had no source at all
/// before this: `upstream` is written only by the Rust `classify`, which
/// the walk runs behind a flag every production caller passes `false`
/// for, so the column was a skeleton by construction rather than by
/// race -- a stuck request would at least have appeared in the logs, and
/// nothing did, because there was no request.
///
/// One repository per call, and ONE worktree per repository. Not
/// `classifyWorktrees`, which classifies every worktree of the
/// repository: the overview renders one row per repository, so on a
/// 145-worktree repository that would be 144 verdicts thrown away. The
/// main checkout is also the cheapest worktree there is -- the Rust side
/// decides its safety without a single git call -- so what this actually
/// costs is reading the refs already on disk.
///
/// It does NOT fetch, and the column depends on that (#1026): on the
/// reporting machine only one of 38 repositories is fresh, and 4 of 8
/// sampled would print a green "up to date" while behind. The verdict is
/// qualified by ref age instead, through `upstreamReasonAged`.
///
/// No streaming counterpart, unlike `classifyWorktrees`. The unit of work
/// IS one row, so the promise settling is the row filling; an event would
/// be a second delivery of the same single answer.
export const classifyRepoUpstream = (repoPath: string) =>
  call<Worktree>("classify_repo_upstream", { repoPath });

/// Apply an action to a pull request.
///
/// Rejects with GitHub's own message on refusal -- "base branch was
/// modified" is display-ready and more useful than a substitute.
export const actOnPr = (
  id: string,
  repo: string,
  number: number,
  action: PrActionName,
) => call<{ inventory_managed: boolean } | void>("act_on_pr", { id, repo, number, action, inventoryManaged: true });

/// One worktree's outcome in a bulk removal. `error` is null on success.
export interface RemovalOutcome {
  path: string;
  error: string | null;
}

/// Remove several worktrees, each safety-checked independently at delete
/// time. Resolves with an outcome per worktree rather than throwing on
/// the first refusal: partial failure is the normal case.
///
/// `runId` is echoed on every `worktree-removal-progress` frame, so the
/// caller can tell its own frames from an overlapping run's (#1544).
export const removeWorktrees = (repoPath: string, worktreePaths: string[], runId: number | null) =>
  call<RemovalOutcome[]>("remove_worktrees", { repoPath, worktreePaths, runId });

/// The newest published release, or null when this build is current.
///
/// Distribution is dmg/exe/deb/AppImage, so no package manager carries
/// updates: a user on a version with a launch-blocking bug otherwise has
/// no way to learn a fix exists.
export const latestRelease = () => call<string | null>("latest_release");

/// --- Jira ---------------------------------------------------------

export const jiraConnection = () => call<JiraConnection>("jira_connection");
export const jiraProjects = () => call<ProjectList>("jira_projects");
/// `fresh` reads past the desktop's cache, for an issue being opened (#2036).
export const jiraIssues = (keys: string[], fresh = false) => call<IssueBatch>("jira_issues", { keys, fresh });
export const jiraAssigned = () => call<IssueBatch>("jira_assigned");
export const jiraLinks = () => call<LinkIndex>("jira_links");
/// Issues matching typed text (#2046): the key itself, or Jira's text search.
export const jiraSearch = (text: string) => call<IssueBatch>("jira_search", { text });
export const jiraFind = (key: string, more: boolean) => call<KeyLookup>("jira_find", { key, more });
export const jiraAcliVersion = () => call<string>("jira_acli_version");
export const jiraProjectStatuses = (project: string) =>
  call<ProjectStatuses>("jira_project_statuses", { project });
/// The one Jira WRITE (#2044): move `key` to the status named `status`.
/// Run only after the user has confirmed the argv `transitionArgv` builds.
export const jiraTransition = (key: string, status: string) =>
  call<TransitionResult>("jira_transition", { key, status });

/// --- Docker -------------------------------------------------------

export const dockerState = () => call<DockerState>("docker_state");
export const dockerBuilds = () => call<DockerBuild[]>("docker_builds");
export const dockerImages = () => call<DockerImage[]>("docker_images");
export const dockerDiskUsage = () => call<DockerDiskUsage>("docker_disk_usage");
export const dockerRemoveImages = (ids: string[]) =>
  call<ImageRemovalOutcome[]>("docker_remove_images", { ids });
export const dockerDanglingVolumes = () => call<DanglingVolume[]>("docker_dangling_volumes");
export const dockerRemoveVolume = (name: string) =>
  call<void>("docker_remove_volume", { name });
/// Returns bytes actually freed, read from the command's own output
/// rather than echoed from an estimate.
export const dockerPruneCache = (until?: string) =>
  call<number>("docker_prune_cache", { until });
export const dockerRunningContainers = () => call<string[]>("docker_running_containers");
export const dockerRestart = () => call<void>("docker_restart");
export const dockerStart = () => call<void>("docker_start");

/// Worktrees handed to Claude Code and still at the head they were
/// assessed at. A branch that has moved since is dropped: the assessment
/// described a different state.
export const assessedWorktrees = () => call<string[]>("assessed_worktrees");

/// Remove a worktree the safety gate refuses. Reached only from a
/// confirmation opened after reading an assessment of that worktree.
export const removeWorktreeForced = (repoPath: string, worktreePath: string) =>
  call<void>("remove_worktree_forced", { repoPath, worktreePath });

/// Remove a merged worktree together with its uncommitted edits (#2114).
///
/// `confirmedPaths` is exactly the list the confirmation showed. The
/// backend re-reads the tree and refuses if the paths differ or the
/// branch beneath them is no longer provably merged; it is not a way past
/// the safety gate, which `removeWorktreeForced` is.
export const removeWorktreeDiscarding = (
  repoPath: string,
  worktreePath: string,
  confirmedPaths: string[],
) => call<void>("remove_worktree_discarding", { repoPath, worktreePath, confirmedPaths });

/// Clear a worktree's lock (#775). Removes nothing -- `git worktree
/// lock` puts it back -- but it clears a guard, so it is reached only
/// from a confirmation naming the holder and the age.
export const unlockWorktree = (repoPath: string, worktreePath: string) =>
  call<void>("unlock_worktree", { repoPath, worktreePath });

/// Clear a repository's stale worktree registrations (#793). Resolves
/// with how many went.
///
/// Takes no worktree path, because `git worktree prune` takes none: it
/// is repo-wide, and a per-row signature would promise a scope git does
/// not offer. Deletes nothing recoverable -- every registration it
/// clears describes a directory git has already reported gone -- so
/// unlike the removal calls it is reached without a confirmation.
export const pruneWorktrees = (repoPath: string) =>
  call<number>("prune_worktrees", { repoPath });

/// The clipboard payload for Claudify, plus whether Claude Code was
/// found. `claude_installed` is advisory: the command is returned either
/// way, since a user may paste it on another machine.
export interface ClaudifyCommand {
  command: string;
  claude_installed: boolean;
}

/// The shell command that hands a worktree to Claude Code.
///
/// Text for the clipboard, not a spawn. GUESSING a terminal is not
/// portable -- macOS has no default-terminal concept, and on Linux
/// `gio open` on a shell script opens an editor -- and the clipboard
/// lands the user in their own shell, where `claude` resolves even
/// though a GUI app's PATH does not include it.
///
/// `claudeLaunchWorktree` below is the configured route added in #1126.
/// It does not replace this one: with no terminal set it refuses, and
/// this stays what the button calls.
export const claudifyCommand = (repoPath: string, worktreePath: string, branch: string) =>
  call<ClaudifyCommand>("claudify_command", { repoPath, worktreePath, branch });

/// Open the configured terminal on a worktree's Claudify command.
///
/// The counterpart to `claudifyCommand`, not a replacement: with no
/// terminal configured this REFUSES, and the copy path above stays the
/// only route. The comment there still holds for the default -- nothing
/// is guessed; this runs only what the user configured (#1126).
///
/// The command is rebuilt in Rust from these three arguments rather
/// than passed as a string, so this can never become "run arbitrary
/// text in a terminal".
///
/// `terms` is the same shape: TOKENS, never flags. `claude_launch_terms`
/// below serves the list they come from, and Rust refuses any token not
/// on it -- so the flags that reach the command line are `&'static str`s
/// compiled into the desktop binary, and nothing typed here can become
/// an argv word (#1214).
export const claudeLaunchWorktree = (
  repoPath: string,
  worktreePath: string,
  branch: string,
  terms: LaunchTerms = {},
) =>
  call<void>("claude_launch_worktree", {
    repoPath,
    worktreePath,
    branch,
    model: terms.model ?? null,
    permissionMode: terms.permissionMode ?? null,
  });

/// Open the configured terminal on a session's resume command.
///
/// `cwd` is what the session recorded; Rust re-checks whether it still
/// exists and decides whether the command carries a `cd`, exactly as
/// the clipboard path does.
export const claudeLaunchSession = (
  sessionId: string,
  cwd: string | null,
  terms: LaunchTerms = {},
) =>
  call<void>("claude_launch_session", {
    sessionId,
    cwd,
    model: terms.model ?? null,
    permissionMode: terms.permissionMode ?? null,
  });

/// Which model and how much autonomy a launch runs on (#1214).
///
/// Both optional, and absent means "say nothing" -- the binary's own
/// default, which is what every launch did before this existed. The
/// values are tokens from `claudeLaunchTerms`; they are typed `string`
/// rather than a union spelled out here on purpose, because a second
/// copy of the vocabulary in TypeScript is exactly the thing that
/// drifts from the Rust enum and then offers a button Rust refuses.
export interface LaunchTerms {
  model?: string | null;
  permissionMode?: string | null;
}

/// The tokens a launch may be started on, from the Rust enum itself.
export interface LaunchTermOptions {
  models: string[];
  permissionModes: string[];
  /// The subset of `permissionModes` that act without asking.
  unattended: string[];
}

/// The exact argv a launch would spawn.
///
/// `program` and `args` as `Command::new(program).args(args)` receives
/// them, NOT a pre-joined sentence: keeping the words apart is what
/// shows the reader which text is one argument, which is the question
/// "could this inject" is really asking.
export interface LaunchPreview {
  program: string;
  args: string[];
}

/// What terms a session can be started on (#1214).
///
/// Served by Rust rather than listed here so the choices the UI offers
/// and the choices Rust accepts are the same list. Claude Code exposes
/// no way to interrogate the installed binary for its accepted values,
/// so the list is deliberately short and every entry is one this
/// repository already has evidence for.
export const claudeLaunchTerms = () => call<LaunchTermOptions>("claude_launch_terms");

/// The argv `claudeLaunchWorktree` would spawn, for the user to read.
///
/// A spawn path takes away what the clipboard gave for free -- the
/// chance to read the line before it runs. This gives it back, and it
/// is the SAME render Rust hands to `Command::new`, not a display
/// string built alongside it.
export const claudeLaunchWorktreePreview = (
  repoPath: string,
  worktreePath: string,
  branch: string,
  terms: LaunchTerms = {},
) =>
  call<LaunchPreview>("claude_launch_worktree_preview", {
    repoPath,
    worktreePath,
    branch,
    model: terms.model ?? null,
    permissionMode: terms.permissionMode ?? null,
  });

/// The argv `claudeLaunchSession` would spawn, for the user to read.
export const claudeLaunchSessionPreview = (
  sessionId: string,
  cwd: string | null,
  terms: LaunchTerms = {},
) =>
  call<LaunchPreview>("claude_launch_session_preview", {
    sessionId,
    cwd,
    model: terms.model ?? null,
    permissionMode: terms.permissionMode ?? null,
  });

/// The command that hands a pull request to Claude Code, for copying
/// (#1455): `cd <main checkout> && claude <prompt>`.
///
/// `repoPath` is the checkout this page chose (`mainCheckoutFor`); Rust
/// RE-CHECKS it against the live scan and against `prRepo` before
/// building anything, so a stale or foreign path is refused rather than
/// used. The line is built in Rust, with Rust's quoting, so copy and
/// launch carry the same bytes.
export const claudifyPrCommand = (repoPath: string, prRepo: string, prompt: string) =>
  call<ClaudifyCommand>("claudify_pr_command", { repoPath, prRepo, prompt });

/// Open the configured terminal on Claude Code in a pull request's main
/// checkout (#1455). Desktop only -- `Class::Local`.
export const claudeLaunchPr = (
  repoPath: string,
  prRepo: string,
  prompt: string,
  terms: LaunchTerms = {},
) =>
  call<void>("claude_launch_pr", {
    repoPath,
    prRepo,
    prompt,
    model: terms.model ?? null,
    permissionMode: terms.permissionMode ?? null,
  });

/// The argv `claudeLaunchPr` would spawn, for the user to read (#1214).
export const claudeLaunchPrPreview = (
  repoPath: string,
  prRepo: string,
  prompt: string,
  terms: LaunchTerms = {},
) =>
  call<LaunchPreview>("claude_launch_pr_preview", {
    repoPath,
    prRepo,
    prompt,
    model: terms.model ?? null,
    permissionMode: terms.permissionMode ?? null,
  });

/// Propose stopping live sessions, with the evidence (#1219).
///
/// Signals nothing. It re-reads the live registry and re-probes the
/// process table on this call, and returns a row per session asked
/// about -- including the refusals, which are the point: a stop refused
/// because the pid was reused is what stops an unrelated process being
/// killed, and a dropped refusal would look like a button that did
/// nothing.
///
/// Desktop only. It is `Class::Local` beside `claudeStopSession` so the
/// phone never renders evidence for an action it cannot take.
export const claudeProposeStop = (sessionIds: string[]) =>
  call<ClaudeStopProposal[]>("claude_propose_stop", { sessionIds });

/// Stop one live session: SIGTERM, then SIGKILL only after a bounded wait.
///
/// Takes the SESSION ID and never a pid. Rust re-derives the pid on this
/// call and refuses if the recorded and actual start times disagree --
/// the session list is ten seconds stale, and signalling a pid read off
/// it is how a process that inherited the number gets killed.
///
/// `Class::Local` with NO dispatch arm: a phone must not be able to kill
/// a session on a Mac it is not sitting at.
export const claudeStopSession = (sessionId: string) =>
  call<ClaudeStopOutcome>("claude_stop_session", { sessionId });

/// How a title change ended (#2046); mirrors `github::mutate::TitleOutcome`.
/// Only `written` is confirmed: `unconfirmed` may or may not have landed.
export type TitleOutcome =
  | { state: "written"; title: string }
  | { state: "unconfirmed"; title: string | null }
  | { state: "changed"; title: string }
  | { state: "already_set" };

/// Set a GitHub pull request's title, only over `expectedTitle` -- the one
/// the row showed -- and read back after (#2046).
export const setPrTitle = (id: string, repo: string, number: number, expectedTitle: string, title: string) =>
  call<TitleOutcome>("set_pr_title", { id, repo, number, expectedTitle, title });

/// Merge a pull request when its checks pass, or cancel that.
///
/// Takes the head OID the row was rendered from: auto-merge fires later
/// and unattended, so without the guard a push after enabling would
/// merge a commit the user never saw.
export const setAutoMerge = (
  id: string,
  repo: string,
  number: number,
  expectedHead: string,
  enable: boolean,
) => call<void>("set_auto_merge", { id, repo, number, expectedHead, enable });

/// How a stack merge ended (#1468); see `StackMergeOutcome` in
/// `github/stack_merge.rs`. `in_progress` is NOT a failure: GitHub accepted
/// it and was still working when Headstate stopped checking.
export type StackMergeOutcome =
  | { kind: "merged"; sha: string | null }
  | { kind: "enqueued" }
  | { kind: "failed"; message: string }
  | { kind: "in_progress"; message: string };

/// Merge, or queue, a native GitHub stack up to and including `number`
/// (#1468). Lands every open pull request beneath it too -- callers confirm
/// with that list first. `expectedHead` makes GitHub refuse rather than
/// land a head the user never saw.
export const mergeStack = (
  repo: string,
  number: number,
  action: "merge_queue" | "direct_merge",
  expectedHead: string,
) => call<StackMergeOutcome>("merge_stack", { repo, number, action, expectedHead });

/// Delete a merged pull request's head branch.
///
/// `merged` is re-checked on the Rust side: deleting the head ref of an
/// OPEN pull request closes it off.
export const deleteHeadBranch = (
  refId: string,
  repo: string,
  number: number,
  branch: string,
  merged: boolean,
) => call<void>("delete_head_branch", { refId, repo, number, branch, merged });

/// Merge the base branch into a pull request's head -- GitHub's "Update
/// branch" button.
///
/// Separate from `actOnPr` because it needs `expectedHead`: GitHub
/// refuses if the branch moved since the row was rendered, so a stale
/// click reports an error rather than updating a commit the user never
/// saw. Pass the `head_oid` from the same row that showed the button.
export const updatePrBranch = (
  id: string,
  repo: string,
  number: number,
  expectedHead: string,
) => call<void>("update_pr_branch", { id, repo, number, expectedHead });
/// One pull request's outcome in a batch. `error` is null on success.
export interface BatchOutcome {
  inventory_managed?: boolean;
  repo: string;
  number: number;
  error: string | null;
}

/// Apply one action to several pull requests.
///
/// Returns an outcome per pull request rather than throwing on the first
/// rejection: partial failure is the normal case for a batch, and a
/// single verdict would hide the rejections.
export const actOnPrs = (
  prs: [string, string, number][],
  action: PrActionName,
) => call<BatchOutcome[]>("act_on_prs", { prs, action });

/// The actions the backend accepts. A union rather than `string`, so a
/// typo is a compile error instead of a runtime "unknown action".
export type PrActionName =
  | "merge"
  | "close"
  | "reopen"
  | "draft"
  | "ready"
  | "enqueue"
  | "dequeue";

/// Everything the detail view shows for one pull request. Cost 1.
export const getPrDetail = (repo: string, number: number) =>
  call<PrDetail>("get_pr_detail", { repo, number });

/// The base branch's review rules and the head's last pusher (#1451,
/// #1454). Two REST reads at most, the rules half cached per (repo, base).
/// Never rejects for a GitHub failure -- those come back as states.
export const getReviewGates = (
  repo: string,
  base: string,
  headRepo: string | null,
  headRef: string,
  headOid: string,
) =>
  call<ReviewGates>("get_review_gates", { repo, base, headRepo, headRef, headOid });

/// Rules and last pusher for every Ready for review row (#1576). Pushers
/// cached by head commit, rules per (repo, base), new reads capped per
/// call and inside the REST budget; a row past either is `declined` (not
/// checked). Never rejects for a GitHub failure.
export const getReadyPushers = (rows: PusherAsk[]) =>
  call<RowPusher[]>("get_ready_pushers", { rows });

/// Disk sizes for one repo's worktrees, as `[path, bytes]` pairs.
///
/// A full tree walk -- ~13s for 147 worktrees -- so it is a separate
/// query from listing and classification, and arrives last.
///
/// `bytes` is null for a worktree whose walk exceeded the Rust side's
/// per-worktree budget (#769). Null, not absent and not 0: a missing
/// entry leaves the row on a skeleton forever, which is the bug, and 0
/// claims an empty tree the walk never actually saw the bottom of.
export const sizeWorktrees = (repoPath: string) =>
  call<[string, number | null][]>("size_worktrees", { repoPath });

/// Remove a worktree. Rejects anything not provably safe; the gate is
/// re-evaluated on the Rust side rather than trusted from the last scan.
/// Fast-forward a checkout to its upstream. Refuses on a dirty tree and
/// fast-forwards only; returns git's own output or its own refusal.
export const pullCheckout = (path: string) => call<string>("pull_checkout", { path });

/// Refresh one repository's remote refs, moving no branch (#788).
///
/// The counterpart to `pullCheckout` and deliberately not a flag on it:
/// a pull answers "make me current", this answers "tell me the truth".
/// Every verdict on the Worktrees page is computed against `origin/*` on
/// disk and the scan never fetches, so a repository nothing has fetched
/// lately reports local `main` and a frozen `origin/main` as agreeing --
/// green, honestly, about two refs that are both behind.
///
/// Resolves to git's own output, which for a successful fetch is usually
/// the EMPTY STRING: git writes its progress to stderr and says nothing
/// on stdout when there was nothing new. A caller must phrase its own
/// success line rather than showing this.
export const fetchRefs = (path: string) => call<string>("fetch_refs", { path });

/// A new worktree on a new branch, or just the branch (#2045).
export type StartMode = "worktree" | "branch";

/// Why "Start work" cannot run; mirrors `worktrees::start::StartRefusal`.
export type StartRefusal =
  | { state: "invalid_branch"; detail: string }
  | { state: "branch_exists"; branch: string }
  | { state: "remote_branch_exists"; branch: string }
  | { state: "path_exists"; path: string }
  | { state: "path_registered"; path: string }
  | { state: "no_base"; base: string }
  | { state: "could_not_check"; detail: string };

/// What "Start work" would run, exactly, and whether it may.
export interface StartPlan {
  mode: StartMode;
  branch: string;
  /// The directory git runs in.
  cwd: string;
  program: string;
  args: string[];
  /// What the branch starts from; null when it could not be resolved.
  base: string | null;
  worktree_path: string | null;
  /// The Jira keys detection reads in the branch name. Empty: the branch
  /// will not link to its ticket.
  keys: string[];
  refusal: StartRefusal | null;
}

/// What git reports after the work was started.
export interface Started {
  branch: string;
  head: string;
  worktree_path: string | null;
}

/// Read-only: the plan, with every refusal checked now. The repository
/// must be one the desktop's scan listed.
export const startWorkPlan = (repoPath: string, branch: string, mode: StartMode) =>
  call<StartPlan>("start_work_plan", { repoPath, branch, mode });

/// Create it. `shown` is the argv the confirmation displayed: if the plan
/// made now differs, the desktop runs nothing.
export const startWork = (repoPath: string, branch: string, mode: StartMode, shown: string[]) =>
  call<Started>("start_work", { repoPath, branch, mode, shown });

/// Delete an orphaned worktree directory.
///
/// Separate from `removeWorktree` because git cannot remove it -- the
/// repository that owned it is gone. The Rust side re-checks that the
/// path is still orphaned before deleting anything.
export const removeOrphan = (path: string) => call<void>("remove_orphan", { path });

export const removeWorktree = (repoPath: string, worktreePath: string) =>
  call<void>("remove_worktree", { repoPath, worktreePath });

/// Tell the poll loop whether the active view needs live PR data.
export const setViewNeedsGithub = (needs: boolean, reviewing = false) =>
  call<void>("set_view_needs_github", { needs, reviewing });

/// Directories scanned for git checkouts. Defaults to `~/code`.
export const getDiscoveryExclusions = () => call<string[]>("get_discovery_exclusions");
export const setDiscoveryExclusions = (paths: string[]) => call<string[]>("set_discovery_exclusions", { paths });
export const getWorktreeDirs = () => call<string[]>("get_worktree_dirs");

/// Replace the scanned directories. Rejects paths that are not
/// directories, so a typo fails here rather than yielding an empty view.
export const setWorktreeDirs = (dirs: string[]) =>
  call<string[]>("set_worktree_dirs", { dirs });

/// The configured focused poll interval, in seconds.
export const getPollInterval = () => call<number>("get_poll_interval");

/// Set the poll interval. Returns the value actually applied, which may be
/// clamped -- the UI shows what the backend accepted, not what was asked.
export const setPollInterval = (secs: number) =>
  call<number>("set_poll_interval", { secs });

/// Computed once at startup from the `gh` CLI token. `ok: false` means the
/// user needs to run `gh auth login`; `message` is ready-to-display prose.
export const getAuthState = () => call<AuthState>("get_auth_state");
/// The desktop checks glab's configured GitLab host. No token crosses IPC.
export const getGitLabAuthState = () => call<GitLabAuthState>("get_gitlab_auth_state");
export const getGitLabHost = () => call<string>("get_gitlab_host");
export const setGitLabHost = (host: string) => call<string>("set_gitlab_host", { host });

/// Regenerable build output under the configured scan roots.
///
/// Discovery only: every `size_bytes` comes back null. See
/// `sizeArtifacts` for the second pass.
export interface ArtifactScan {
  artifacts: Artifact[];
  failed_roots: { root: string; why: string }[];
}
export const scanArtifacts = () => call<Artifact[]>("scan_artifacts");
export const scanArtifactsReport = async (): Promise<ArtifactScan> => {
  const result = await call<ArtifactScan | Artifact[]>("scan_artifacts_report");
  return Array.isArray(result) ? { artifacts: result, failed_roots: [] } : result;
};

/// Which stored scan to read (#1152).
export type ScanKind = "artifacts" | "venvs" | "worktrees";

/// A previously stored scan, and how old it is.
export interface CachedScan {
  /// The scan's own JSON, exactly as the command returned it.
  ///
  /// Opaque on the Rust side deliberately: a typed store would need one
  /// function per scan and a migration every time a result type gained
  /// a field.
  payload: string;
  /// How many seconds ago it was written.
  ///
  /// ALWAYS present. This is read on a cold start to paint before any
  /// live result exists, so the age is not a caveat on an exceptional
  /// path -- it is what the view labels itself with every time.
  age_secs: number;
  /// Whether it is past the six-hour window.
  ///
  /// Carried rather than re-derived, so Rust and the view cannot
  /// disagree about what counts as old.
  stale: boolean;
}

/// Read a previously stored scan.
///
/// `null` means nothing is stored -- a first run, or a root just added.
/// That is NOT an empty scan, and the caller must keep painting its
/// scanning state for it: #742 records what happens when "nothing
/// found" and "nothing known yet" share a representation.
///
/// NEVER the basis of a removal. `branches/cache.rs` states the rule: a
/// stale "safe to delete" computed against a repository that has since
/// moved on is the one thing a cache must not authorise. Every
/// destructive path re-verifies live at click time.
export const readCachedScan = (kind: ScanKind) =>
  call<CachedScan | null>("read_cached_scan", { kind });

/// Sizes for specific artifact directories, as
/// `[path, bytes, secsSinceWrite]`.
export const sizeArtifacts = (paths: string[]) =>
  call<[string, number, number | null][]>("size_artifacts", { paths });
export const sizeArtifactsReport = (paths: string[]) =>
  call<[string, number | null, number | null][]>("size_artifacts_report", { paths });

/// Remove artifact directories. Each is re-verified at delete time, so a
/// stale row is refused rather than acted on.
export const removeArtifacts = (paths: string[]) =>
  call<ArtifactRemoval[]>("remove_artifacts", { paths });

/// Poetry virtualenvs, classified. Discovery only: sizes and idle times
/// come from `sizeVenvs`.
export const scanVenvs = () => call<Venv[]>("scan_venvs");

/// Sizes and idle times, as `[path, bytes, idleSecs]`.
export const sizeVenvs = (paths: string[]) =>
  call<[string, number, number | null][]>("size_venvs", { paths });

/// Remove virtualenvs. Each is re-verified at delete time.
export const removeVenvs = (paths: string[]) =>
  call<VenvRemoval[]>("remove_venvs", { paths });

/// Record that a human read an assessment for this worktree.
///
/// Deliberately NOT done by `claudifyCommand`: copying a prompt is the
/// start of an assessment, and the flag this sets unlocks removing a
/// worktree past its safety gate.
export const markAssessed = (worktreePath: string) =>
  call<void>("mark_assessed", { worktreePath });

/// Forget that a worktree was assessed, restoring its Claudify action.
export const clearAssessed = (worktreePath: string) =>
  call<void>("clear_assessed", { worktreePath });

/// Run the cleanup pass now and return what it WOULD remove.
///
/// Preview only: the backend has no removal path for this, so it cannot
/// delete regardless of what it is called with.
export const previewCleanup = () => call<LedgerEntry[]>("preview_cleanup");

/// The cleanup ledger, newest first.
export const cleanupLog = () => call<LedgerEntry[]>("cleanup_log");

export const getCleanupPrefs = () => call<CleanupPrefs>("get_cleanup_prefs");
export const setCleanupPrefs = (prefs: CleanupPrefs) =>
  call<void>("set_cleanup_prefs", { prefs });

/// Which dependencies are out of date in one repository.
export const checkPackages = (repoPath: string) =>
  call<ProjectReport[]>("check_packages", { repoPath });

/// The updates as markdown, for handing to an agent.
export const packagesMarkdown = (
  repoPath: string,
  reports: ProjectReport[],
  filter: UpdateFilter,
) => call<string>("packages_markdown", { repoPath, reports, filter });

/// Create a worktree and apply updates in it. Does NOT push.
///
/// Returns where the work landed and what each update actually did.
/// Push the run's branch and open a pull request.
///


/// Reveal the diagnostic log in the file manager. Returns its path.
/// Whether a background task has panicked since launch (#1144).
///
/// A frozen tray badge and a working one render identically, so without
/// this the UI cannot tell "nothing new to report" from "the loop that
/// reports it is dead" -- #1042's collapse one surface over.
export const backgroundPanicked = () => call<boolean>("background_panicked");

/// One background loop's recent history (#1145).
export interface TaskHealth {
  /// A stable identifier: `health-sampler`, `claude-live`, `claude-index`,
  /// `github-poll`, `github-continuation`, `gitlab-poll`,
  /// `claude-activity` or `jira-refresh`.
  task: string;
  /// Failures since the last success. Zero means it is working now.
  consecutive_failures: number;
  /// Failures since the app started.
  ///
  /// A DIFFERENT question from the one above: a loop that fails every
  /// other minute keeps resetting its consecutive count and is plainly
  /// not healthy.
  total_failures: number;
  /// The most recent failure's message, kept even after a recovery --
  /// "it failed 40 times and then recovered" is worth reading, and a
  /// chart with a gap and no explanation is what clearing it produces.
  last_error: string | null;
  /// Epoch milliseconds of the last success.
  ///
  /// `null` means it has never succeeded, which with a non-zero failure
  /// count is a different state from "has not started yet" (#1042).
  last_success_ms: number | null;
  /// Epoch milliseconds at which the loop last came round, whatever the
  /// outcome; `null` before its first cycle.
  ///
  /// Optional, like `stalled`, because a phone may be paired with a
  /// desktop that predates both (#1937); absent reads as "not reported",
  /// never as a stall.
  last_tick_ms?: number | null;
  /// Past the deadline the loop set for its next cycle: stuck, not
  /// failing (#1937). `false` before the first cycle and while the loop
  /// is paused on purpose.
  stalled?: boolean;
  /// Whether it has crossed the failure threshold, or stalled.
  ///
  /// Carried rather than re-derived, so the page and any future
  /// notifier cannot disagree about what counts.
  degraded: boolean;
  /// Waiting on purpose with no deadline: its source is switched off or
  /// not set up (#2036). Optional for a desktop that predates it.
  parked?: boolean;
  /// Epoch ms at which it tries again after being told to wait -- a rate
  /// limit (#2036). `null` on its ordinary cadence, never "retry now".
  retry_at_ms?: number | null;
}

/// Whether the background loops are still doing their job.
///
/// Every background loop logs its failures and carries on --
/// deliberately, so one cannot stop another -- and none had any path to
/// the screen. A gap in the health chart could
/// mean the app was closed OR that the sampler ran every minute for an
/// hour and failed to write every time, and the page said the former.
export const backgroundHealth = () => call<TaskHealth[]>("background_health");

/// A tool's version, or why we do not have one (#1154). Mirrors
/// `tools::version::ToolVersion`.
///
/// `cannotTell` is deliberately distinct from `tooOld` and `notFound`:
/// the remedies differ, and rendering "we could not tell" as "too old"
/// sends a user to upgrade something that may be current.
export type ToolVersion =
  | { state: "ok"; found: string }
  | { state: "tooOld"; found: string; required: string }
  | { state: "notFound" }
  | { state: "cannotTell"; detail: string };

export interface ToolReport {
  name: string;
  path: string | null;
  version: ToolVersion;
  /// What stops working without it. The tools are not equal.
  matters: string;
}

export const toolVersions = () => call<ToolReport[]>("tool_versions");

/// The end of the log, redacted on the Rust side (#1147).
export interface LogTail {
  /// The last bytes of the file, as text.
  text: string;
  /// The byte this excerpt starts at. Zero means the whole file.
  offset: number;
  /// The file's total size in bytes.
  total: number;
  /// Whether anything was cut from the front.
  ///
  /// The panel branches on this to say "showing the last 64 KB of 4.2
  /// MB" rather than presenting an excerpt as the log -- a user who
  /// scrolls to the top of a silent tail, sees no error and concludes
  /// there was none has been told something false.
  truncated: boolean;
  /// Where this came from.
  path: string;
}

/// Read the end of the log.
///
/// `Class::Read`, unlike `revealLog` below: the phone cannot reveal a
/// file in a Finder it does not have, and reading the text is what it
/// actually needs. The tail is redacted before it crosses, so this is
/// safe on the remote transport and safe to paste into a bug report.
///
/// `maxBytes` is capped on the Rust side whatever is asked for.
export const readLogTail = (maxBytes?: number) =>
  call<LogTail>("read_log_tail", { maxBytes: maxBytes ?? null });

export const revealLog = () => call<string>("reveal_log");

/// Everything "Report this" can say about the desktop, redacted (#1575).
///
/// `Class::Read`: on the phone this describes the paired desktop, whose
/// poll the phone's banner reports.
export const diagnosticBundle = () => call<DiagnosticBundle>("diagnostic_bundle");

/// Every scope a session actually loads: the repository, plus
/// `~/.claude/CLAUDE.md` and any `CLAUDE.local.md` (#1131).
///
/// The repo scan alone answered a narrower question, and its token total
/// was short by the global file's weight with nothing saying so.
export const claudeMdEffective = (repoPath: string) =>
  call<ClaudeMdEffectiveScan>("claude_md_effective", { repoPath });

/// Advice about a repository's CLAUDE.md files: every producer's findings,
/// which checks ran, a brief per finding, and where the answer came from.
/// One command for every producer; a producer's failure is Unknown
/// coverage inside the report, never a rejection (#1044).
///
/// Returns the report WRAPPED in its freshness since #1293: the report is
/// cached in the database and `freshness` says whether it was computed
/// now, verified current, served from cache, or could not be verified.
/// `mode` is `"cached"` (the default -- serve the store when the tracked
/// inputs match) or `"fresh"` (run the producers regardless).
export const claudeMdAdvice = (repoPath: string, mode?: ClaudeMdAdviceMode) =>
  call<ClaudeMdAdviceResult>("claude_md_advice", { repoPath, mode: mode ?? null });

/// Which brief a Claudify acts on (#1292).
///
/// An index into the findings the panel is showing, or the whole report
/// — never the prompt text. The backend looks the brief up from the
/// stored report, so what runs is what `brief::render` produced rather
/// than anything TypeScript composed. `Finding::new` renders the brief
/// at construction for exactly this reason, and templating a second
/// prompt here would undo it.
export type ClaudifyTarget = { kind: "finding"; index: number } | { kind: "report" };

/// Open the configured terminal on `claude` started on a brief (#1292).
///
/// Desktop only. The prompt is a positional argument to `claude`, so a
/// multi-line Markdown brief arrives in one argv slot intact; Rust's
/// `prompt_command` records the quoting chain that makes that true.
export const claudeMdAdviceLaunch = (repoPath: string, target: ClaudifyTarget) =>
  call<void>("claude_md_advice_launch", { repoPath, target });

/// The argv `claudeMdAdviceLaunch` would spawn, for the user to read.
///
/// The same render the launch uses. It matters more here than for a
/// resume: the line carries a whole brief, so reading it is the only way
/// to know what the session will be asked to do.
export const claudeMdAdviceLaunchPreview = (repoPath: string, target: ClaudifyTarget) =>
  call<LaunchPreview>("claude_md_advice_launch_preview", { repoPath, target });

/// Every CLAUDE.md in a repository, with its import tree resolved, AND
/// what the scan could not read (#972).
export const scanClaudeMd = (repoPath: string) =>
  call<ClaudeMdScan>("scan_claude_md", { repoPath });

/// The text of one file, for rendering.
export const readClaudeMd = (path: string) => call<string>("read_claude_md", { path });

/// Rescan `~/.claude/projects` into our own cache. Returns what it read
/// AND what it could not read.
export const claudeCancelPopulation = () => call<boolean>("claude_cancel_population");

export const claudeImportTranscripts = (resume = false) => call<ClaudeImported>("claude_import_transcripts", { resume });

/// Search the transcript corpus by content (#1203).
///
/// Returns the verdict AND the coverage, always. An empty result is
/// never a bare empty list: it is either `none` (the whole corpus was
/// searched) or `none_yet` (it was not), and only the first may render
/// as "no matches".
export const claudeSearchTranscripts = (query: string, limit?: number) =>
  call<ClaudeSearchAnswer>("claude_search_transcripts", { query, limit });

/// How much of the corpus is searchable right now (#1203).
///
/// Separate from the search so the coverage can be stated on an EMPTY
/// search box, before anyone has typed.
export const claudeIndexCoverage = () =>
  call<ClaudeIndexCoverage>("claude_index_coverage");

/// Every stored Claude Code session, with liveness derived NOW (#917).
///
/// Liveness is never stored, so this is the only way to know it -- see
/// `ClaudeSessionList`. Rejects when the DATABASE could not be read,
/// which is different from an empty list and must never render as "you
/// have no sessions".
///
/// Returns the WIRE shape: every row, with each liveness reason interned
/// against `reasons` (#985). `useClaudeSessions` hydrates it, and nothing
/// below that hook sees an index.
export const claudeSessions = () => call<WireClaudeSessionList>("claude_sessions");

/// The sessions that produced a pull request with this number, in every
/// repository the link table holds (#1545). The search box's lookup: a
/// bare `#1234` names no repository, and a qualified one is matched
/// case-insensitively by the caller. Also the PR detail panel's lookup
/// since #1557, which retired `claude_sessions_for_pr`: its exact
/// `owner/repo` match missed every link a transferred repository kept
/// under its old owner.
export const claudeSessionsForPrNumber = (number: number) =>
  call<ClaudePrLink[]>("claude_sessions_for_pr_number", { number });

/// What ONE selected session knows that the list does not carry (#985).
///
/// `Class::Read`, so the phone gets it -- and the phone is who the split
/// is for: the list crosses the pairing transport every ten seconds, and
/// it was carrying every session's resume command and transcript path to
/// render one.
///
/// Resolves to `null` when the store has no such id, which is what a
/// session deleted between two polls produces. That is an ANSWER; a
/// rejection means the database could not be read. The view words them
/// differently and must never collapse them (#846).
export const claudeSessionDetail = (sessionId: string) =>
  call<ClaudeSessionDetail | null>("claude_session_detail", { sessionId });

/// A compact, content-free status per session (#1486): liveness, waiting
/// kind, and the last turn's end and outcome. What the phone's
/// notifications are computed from; `Class::Read`, and carries no
/// transcript text.
export const claudeSessionDigest = () => call<SessionDigest>("claude_session_digest");

/// One session's opening prompt (#1486), for the phone's opt-in
/// lock-screen snippet. Transcript text, so masked before it reaches a
/// phone and refused to one that may not read transcripts.
export const claudeTranscriptOpeningPrompt = (sessionId: string) =>
  call<OpeningPrompt>("claude_transcript_opening_prompt", { sessionId });

/// Reveal a session's directory or transcript in the file manager.
/// Returns the path on success.
///
/// `Class::Local` -- the phone has no Finder to reveal into -- so every
/// caller sits behind `IS_MOBILE_BUILD`.
export const claudeRevealPath = (path: string) =>
  call<string>("claude_reveal_path", { path });

/// Aggregates for the Claude Code overview page (#921).
///
/// Two SELECTs over the cache plus a stat per session and one directory
/// listing; measured at 7ms for 1,461 sessions. Writes nothing.
export const claudeOverview = () => call<ClaudeOverview>("claude_overview");

/// What the app has read, against what it holds (#1212).
///
/// Three COUNTs over Headstate's own cache and no filesystem access at
/// all, which is the point: the panel whose subject is the cost of
/// reading the corpus does not read the corpus to draw itself.
export const claudeCoverage = () => call<ClaudeCoverage>("claude_coverage");

/// Installed plugins and what they were actually used for (#1075).
///
/// Unlike every other Claude command this reads transcript BODIES, which
/// is 26 seconds cold over the real corpus. Migration 16's per-file cache
/// makes every later call read only what changed, so this is a normal
/// query after the first one -- but it is not a poll target, and no hook
/// here gives it a `refetchInterval`.
/// Which kind of definition. Mirrors `claude::definitions::Kind`.
export type ClaudeDefinitionKind = "skill" | "agent" | "command";

/// Which scope a definition came from (#1215). Mirrors
/// `claude::definitions::Source`, which is an internally tagged enum.
export type ClaudeDefinitionSource =
  | { scope: "user" }
  | { scope: "project"; path: string }
  | { scope: "plugin"; name: string; path: string };

export interface ClaudeDefinition {
  kind: ClaudeDefinitionKind;
  name: string;
  /// Whether `name` came from frontmatter or from the filename. A skill
  /// directory IS addressed by its name, so the fallback is real rather
  /// than invented -- but a reader still has to be able to tell.
  namedInFrontmatter: boolean;
  description: string | null;
  path: string;
  source: ClaudeDefinitionSource;
}

/// Two or more definitions of one kind claiming one name.
///
/// A REPORT, not a resolution: which one Claude Code loads is a rule
/// Headstate has not measured, so it names the claimants and asserts no
/// winner. `members` index into `ClaudeDefinitions.definitions`.
export interface ClaudeDefinitionCollision {
  kind: ClaudeDefinitionKind;
  name: string;
  members: number[];
}

/// One scope that exists and could not be listed.
export interface ClaudeDefinitionScopeRefusal {
  source: ClaudeDefinitionSource;
  /// The message naming the path and the OS error.
  detail: string;
}

export interface ClaudeDefinitions {
  /// Every definition from every scope. NOTHING is deduped -- a name
  /// claimed twice appears twice, and `collisions` is how a reader
  /// finds out.
  definitions: ClaudeDefinition[];
  collisions: ClaudeDefinitionCollision[];
  /// Per scope, so a walled-off project cannot hide inside a successful
  /// user scan. A permission wall hides an unknown number of
  /// definitions, so this is a message, not a count.
  unreadable: ClaudeDefinitionScopeRefusal[];
}

/// Every skill, subagent and slash command, across user, project and
/// plugin scope (#1129, #1215).
export const claudeDefinitions = () => call<ClaudeDefinitions>("claude_definitions");

export const claudePlugins = () => call<PluginsReport>("claude_plugins");

/// Every running session's resume command, for a restart (#1071).
///
/// A fold of `claude_sessions`: one registry read and one process probe
/// already establish every row's liveness, so this derives none of its
/// own. `claudeOverview` cannot answer it -- `ClaudeResumable` carries
/// the id and the cwd but not the built command.
///
/// Fetched ON DEMAND, never polled. It is the same work the session list
/// already does every ten seconds, and a second timer would double it to
/// answer a question the user asks once before a reboot.
export const claudeRestartList = () => call<ClaudeRestartList>("claude_restart_list");

/// How much work happened inside one session, from its own transcript
/// (#959).
///
/// `Class::Read`, so the phone gets it: "was that the long session or the
/// typo" is how a user picks which of 1,475 rows to resume, and nothing
/// else on the row answers it.
///
/// On DEMAND, never on the import path -- the rollup is 11x the startup
/// scan's head+tail read, which is why `claude::usage`'s budget exists and
/// why this takes a path rather than being folded into `claude_sessions`.
///
/// Rejects when the transcript could not be read. A resolved `messages: 0`
/// means it WAS read and carried no usage, which is a different fact.
/// Token usage across every measured session (#1134). Mirrors
/// `claude::usage::Profile`.
///
/// The denominators travel with the totals: a sum is only as good as
/// what it covers, and a truncated measurement makes the whole figure a
/// floor.
export interface ClaudeUsageProfile {
  metadataPopulation?: PopulationProgress | null;
  population?: PopulationProgress | null;
  freshSessions?: number;
  staleSessions?: number;
  unknownSessions?: number;
  inputTokens: number;
  outputTokens: number;
  cacheReadTokens: number;
  cacheCreationTokens: number;
  messages: number;
  sessionsMeasured: number;
  sessionsTruncated: number;
  models: { model: string; messages: number }[];
  byDirectory: { cwd: string; outputTokens: number; sessions: number }[];
}

export const claudeUsageProfile = () => call<ClaudeUsageProfile>("claude_usage_profile");

export const claudeSessionUsage = (path: string) =>
  call<ClaudeUsage>("claude_session_usage", { path });

/// What one session's subagents cost, as a figure of its own (#1002).
///
/// ON DEMAND, for the selected session only. It reads one bounded
/// transcript PER CHILD, and the measured corpus has parents with dozens
/// -- so on the list's 10-second poll over 1,524 rows this would be the
/// whole-corpus read `claudeSessionUsage` above already refuses.
///
/// Never added into the parent's own usage. See `ClaudeSubagentRollup`.
export const claudeSubagentRollup = (sessionId: string) =>
  call<ClaudeSubagentRollup>("claude_subagent_rollup", { sessionId });

/// What the hook recorded about one session's failures and denials
/// (#1062, #1063, #1064).
///
/// Returns a THREE-state answer, not a count. `unobserved` means no hook
/// ever watched this session, which is the normal state for history that
/// predates the install -- it must render as "not recorded" and never as
/// zero. See `ClaudeObservation`.
export const claudeSessionEvents = (sessionId: string) =>
  call<ClaudeObservation>("claude_session_events", { sessionId });

/// The failure and denial profile across every stored session.
///
/// The more informative view for denials: one denial is noise, the same
/// denial forty times is a finding (#1064). Carries its own
/// denominators, without which the profile reads as covering everything.
export const claudeEventProfile = () => call<ClaudeCorpus>("claude_event_profile");

/// One clipped block's full text, by the record's id and the block's
/// index (#1475). Bounded server-side too; the response's `clip` says
/// when that bound bit.
///
/// `reveal` is the phone's Reveal button (#1481, #1488): the desktop
/// sends the text unmasked when this device may reveal, and refuses
/// otherwise. A block fetched while the phone shows revealed text must
/// arrive revealed too. Sent only when true, so the desktop's own calls
/// -- which are never masked -- carry exactly the arguments they always
/// did.
///
/// `offset` is the record's `offset` from the message or tool output that
/// showed the block (#1220): with it the fetch reads that one record
/// instead of scanning the file. `null` scans, as does a stale offset.
export const claudeTranscriptBlockText = (
  path: string,
  messageId: string,
  index: number,
  reveal = false,
  offset: number | null = null,
) =>
  call<TranscriptBlockText>("claude_transcript_block_text", {
    path,
    messageId,
    index,
    // Each rides only when set, so a call without them carries exactly
    // the arguments it always did.
    ...(offset !== null ? { offset } : {}),
    ...(reveal ? { reveal: true } : {}),
  });

/// One bounded page of a transcript, before or after an anchor (#1220).
///
/// Open at `{ kind: "end" }` / `"before"`; page back with
/// `{ kind: "cursor", ...window.start }` / `"before"`, forward with
/// `{ kind: "cursor", ...window.end }` / `"after"`. Join pages with
/// `mergeWindows` (`src/lib/transcriptPages.ts`), and label the position
/// with `positionLabel` -- it says "estimate" when the figures are one.
///
/// `limit` is the most messages wanted; `null` is the server's maximum,
/// and a larger ask is clamped to it. `Class::Read`, bounded per call
/// inside the command however large the file.
///
/// `reveal` as `claudeTranscriptBlockText`: sent only when true.
export const claudeTranscriptWatch = (path: string) =>
  call<TranscriptWatch>("claude_transcript_watch", { path });

export const claudeTranscriptPage = (
  path: string,
  anchor: TranscriptPageAnchor,
  direction: TranscriptPageDirection,
  limit: number | null,
  reveal = false,
) =>
  call<RemoteTranscriptWindow>(
    "claude_transcript_page",
    reveal
      ? { path, anchor, direction, limit, reveal: true }
      : { path, anchor, direction, limit },
  );

/// Find messages anywhere in one transcript (#1484): the turn outline
/// when `query` is `null`, otherwise every message whose text holds it,
/// ignoring case. Each hit's `cursor` reads the page starting at it
/// through `claudeTranscriptPage` (`{ kind: "cursor", ...hit.cursor }`,
/// `"after"`).
///
/// Not `claudeSearchTranscripts`: that searches the corpus index, one
/// row per session from each file's first 8 MB, and names sessions, not
/// messages. Bounded inside the command -- `more` and `complete` say
/// when a bound stopped it -- and masked for a phone like a page.
///
/// `reveal` as `claudeTranscriptPage`: sent only when true.
export const claudeTranscriptFind = (
  path: string,
  query: string | null,
  limit: number | null,
  reveal = false,
) =>
  call<RemoteTranscriptFind>(
    "claude_transcript_find",
    reveal ? { path, query, limit, reveal: true } : { path, query, limit },
  );

// ---------------------------------------------------------------------
// The Claude Code hook installer (#915). Rust side:
// `src-tauri/src/claude/install.rs`, where every rule here is argued.
// ---------------------------------------------------------------------

/// Why an install, uninstall or status read could not proceed.
///
/// Mirrors the Rust `Refusal`, which is serialised with an internal `kind`
/// tag. Each variant exists because the REMEDY differs -- `malformed` needs
/// an editor and `io` needs permissions -- so the UI must not flatten them
/// to one message.
export type ClaudeHookRefusal =
  | { kind: "malformed"; path: string; detail: string }
  | { kind: "hooks_not_an_object"; path: string; found: string }
  | { kind: "matcher_not_understood"; path: string; event: string }
  | { kind: "io"; path: string; detail: string };

/// Whether the hooks are installed -- three states, because two would lie.
///
/// `cannot_tell` is the state that must NOT render as `not_installed`. Claude
/// Code silently ignores a `settings.json` it cannot parse, so a user in that
/// state has every hook in the file dead with no symptom -- and the remedy is
/// to fix the JSON, not to press Install. Rendering the two the same sends
/// them round a loop with no explanation.
///
/// # Why `cannot_tell` is an INTERSECTION rather than a nested field
///
/// The Rust enum is `#[serde(tag = "state")]` with `CannotTell(Refusal)` as a
/// newtype variant, and serde FLATTENS a newtype variant's fields into the
/// same object. So the refusal's own `kind`, `path` and `detail` arrive as
/// siblings of `state`, not under a `refusal` key.
///
/// Spelling it the intuitive way (`{ state: "cannot_tell"; refusal: ... }`)
/// would compile, type-check, and read `undefined` at runtime -- a silent
/// failure in the very code path whose whole purpose is to explain a silent
/// failure. `install::tests::the_wire_shape_matches_the_typescript_type`
/// pins the JSON on the Rust side, because nothing generates this type.
/// Every hook matcher in `~/.claude/settings.json`, ours and everyone
/// else's (#1127). Mirrors `claude::install::HookInventory`.
///
/// Foreign matchers fire in every Claude session on the machine, and
/// Headstate read them on every status call and discarded them. This is
/// that discarded half, made visible -- read-only: nothing here edits,
/// reorders or disables a hook, least of all one another tool owns.
export interface ClaudeHookInventory {
  events: ClaudeHookEvent[];
}

export interface ClaudeHookEvent {
  event: string;
  matchers: ClaudeHookMatcher[];
}

export interface ClaudeHookMatcher {
  /// `null` when the entry carries no pattern, which is legal and means
  /// "every tool". Distinct from `""`, which reads as a pattern
  /// matching nothing.
  matcher: string | null;
  commands: string[];
  /// Whether Headstate wrote it, by the same test the installer uses.
  ours: boolean;
}

export type ClaudeHooksStatus =
  | { state: "installed"; command: string }
  | { state: "not_installed" }
  | { state: "stale"; detail: string }
  | ({ state: "cannot_tell" } & ClaudeHookRefusal);

/// What an install changed.
export interface ClaudeHooksInstalled {
  /// The command line written into every matcher.
  command: string;
  /// Events that had no hook of ours and now have one.
  added: string[];
  /// Events where a hook of ours was dropped and rewritten.
  ///
  /// Surfaced rather than swallowed: this is the count that tells a user
  /// their hand-edit was reverted, and reverting an edit without saying so
  /// is its own defect.
  replaced: string[];
  /// True when the settings file did not exist and was created.
  created_file: boolean;
}

/// What an uninstall removed.
export interface ClaudeHooksUninstalled {
  /// Events a hook of ours was removed from.
  removed: string[];
  /// True when there was nothing of ours to remove. Not an error.
  was_absent: boolean;
}

/// Whether the hooks are in `~/.claude/settings.json` right now.
///
/// Read every time, never cached: a cached "installed" is wrong the moment
/// the user hand-edits the file, and this is a file we invite them to edit.
/// Every hook matcher in the file, ours and foreign (#1127).
export const claudeHooksInventory = () =>
  call<ClaudeHookInventory>("claude_hooks_inventory");

/// Which scope a value came from, lowest precedence first.
/// Mirrors `claude::settings::Origin`.
///
/// `"plugin"` is an installed plugin's `.mcp.json` (#1216). It is in
/// THIS union rather than a parallel one so the settings page and the
/// MCP page speak one vocabulary -- see the Rust enum's docs for the
/// decision. `claudeEffectiveSettings` never returns it: no settings
/// file yields a plugin scope.
export type ClaudeSettingsOrigin = "plugin" | "user" | "project" | "local";

export interface ClaudeSettingsContribution {
  origin: ClaudeSettingsOrigin;
  value: unknown;
}

export interface ClaudeResolvedKey {
  key: string;
  /// `null` when a scope outranking the best readable one could not be
  /// parsed, so what it carried is unknown. The lower scope's value is
  /// NOT the answer.
  winner: ClaudeSettingsContribution | null;
  contributions: ClaudeSettingsContribution[];
  undecidable: boolean;
}

export interface ClaudeSettingsRefusal {
  origin: ClaudeSettingsOrigin;
  path: string;
  detail: string;
}

export interface ClaudeEffectiveSettings {
  keys: ClaudeResolvedKey[];
  unreadable: ClaudeSettingsRefusal[];
}

/// What Claude Code actually reads for this repository (#1130).
export const claudeEffectiveSettings = (repoPath: string) =>
  call<ClaudeEffectiveSettings>("claude_effective_settings", { repoPath });

export interface ClaudeConfigCell {
  state: "present" | "absent" | "unknown";
  value: string | null;
  detail: string | null;
}
export interface ClaudeConfigComparison {
  leftLabel: string;
  rightLabel: string;
  limitations: string[];
  rows: {
    id: string;
    category: "settings" | "hooks" | "definitions" | "claudeMd";
    name: string;
    status: "same" | "different" | "onlyLeft" | "onlyRight" | "cannotCompare";
    left: ClaudeConfigCell;
    right: ClaudeConfigCell;
  }[];
}
export const claudeCompareConfig = (leftRepo: string, rightRepo: string | null) =>
  call<ClaudeConfigComparison>("claude_compare_config", { leftRepo, rightRepo });

/// A repository's configuration-health verdict (#1217).
///
/// Three states, because two would lie. `unknown` is NOT a pass with a
/// caveat -- it means a check could not run, and the ranking keeps it out
/// of the passes for that reason.
export type ClaudeHealthVerdict = "pass" | "problem" | "unknown";

/// Whether a finding is proven wrong, or could not be determined.
export type ClaudeHealthSeverity = "problem" | "unknown";

/// Which check produced a finding.
///
/// Carried rather than pattern-matched out of the proof's wording: the
/// remedy differs per check, and a frontend reading sentences would break
/// the first time one was reworded.
export type ClaudeHealthCheck =
  | "settingsParse"
  | "claudeMdImport"
  | "definition"
  | "unreadable";

export interface ClaudeHealthFinding {
  check: ClaudeHealthCheck;
  severity: ClaudeHealthSeverity;
  path: string;
  /// Which settings scope refused, or null for a finding that has none.
  scope: ClaudeSettingsOrigin | null;
  /// The producing code's own sentence -- serde's parse error with its
  /// line and column, or the import resolver's message. Rendered
  /// VERBATIM: paraphrasing it would discard the only actionable thing
  /// in it and turn a check into an opinion.
  proof: string;
  /// The tracked keys this refusal put in doubt, which is the
  /// consequence the user feels.
  undecidableKeys: string[];
}

export interface ClaudeRepoHealth {
  name: string;
  path: string;
  verdict: ClaudeHealthVerdict;
  findings: ClaudeHealthFinding[];
}

export interface ClaudeConfigHealth {
  repos: ClaudeRepoHealth[];
  /// Scan roots the repository walk could not read. The shortfall in the
  /// CENSUS, which is what makes "all clear" honest or not.
  unreadableRoots: string[];
  /// Findings about the machine rather than any repository.
  userFindings: ClaudeHealthFinding[];
}

/// Sweep every scanned repository for silently-broken agent config (#1217).
export const claudeConfigHealth = () =>
  call<ClaudeConfigHealth>("claude_config_health");
/// Which list under `permissions` a rule sits in.
///
/// Part of a rule's identity: the same text under `deny` and under
/// `allow` are opposite instructions.
export type ClaudeRuleList = "allow" | "deny" | "ask";

/// What comparing one recorded rule against the live settings file said.
///
/// `userEdited` is the one that must never render as removable: the rule's
/// value has changed since Headstate wrote it, so it is the user's now.
export type ClaudeRuleOwnership = "ours" | "user_edited" | "gone";

export interface ClaudePermissionVerdict {
  list: ClaudeRuleList;
  rule: string;
  ownership: ClaudeRuleOwnership;
}

export interface ClaudePermissionOwnership {
  verdicts: ClaudePermissionVerdict[];
  /// Ours and untouched: the ONLY rules a removal may act on.
  removable: ClaudePermissionVerdict[];
  /// Entries dropped because the rule is no longer in the file.
  dropped: ClaudePermissionVerdict[];
  ledgerRewritten: boolean;
}

/// Which permission rules in `~/.claude/settings.json` are Headstate's (#1199).
///
/// Rejects rather than resolving when the ledger cannot be read or the
/// settings file cannot be parsed. An empty result would mean "we own
/// nothing", which for an unreadable ledger is the answer that strands
/// every rule Headstate ever wrote.
export const claudePermissionOwnership = () =>
  call<ClaudePermissionOwnership>("claude_permission_ownership");

export const claudeHooksStatus = () => call<ClaudeHooksStatus>("claude_hooks_status");

/// How an MCP server is reached. Mirrors `claude::mcp::Transport`.
export type ClaudeMcpTransport =
  | { kind: "stdio"; command: string }
  | { kind: "url"; url: string }
  /// The entry carried neither a command nor a url. Listed rather than
  /// dropped: a server we cannot describe is still configured.
  | { kind: "unknown" };

export interface ClaudeMcpServer {
  name: string;
  transport: ClaudeMcpTransport;
  /// Which scope defines it -- the load-bearing column (#1216).
  origin: ClaudeSettingsOrigin;
  /// The project path for a project-scope server, or the plugin name for
  /// a plugin-shipped one. `null` for user scope, which has one home.
  scopeDetail: string | null;
}

export interface ClaudeMcpInventory {
  servers: ClaudeMcpServer[];
  /// Scopes that exist and could not be read. NON-EMPTY with an empty
  /// `servers` means "could not read the configuration", which is NOT
  /// "no servers are configured" and must never render as it.
  unreadable: ClaudeSettingsRefusal[];
  /// Whether the read of `~/.claude.json` hit its byte budget. When
  /// true the file was too large to read, which is why `servers` is
  /// empty -- a different remedy from a malformed file.
  truncated: boolean;
  /// The file's size, when it could be measured, so a truncation notice
  /// can state the total rather than only the floor.
  sizeBytes: number | null;
}

/// Every MCP server configured on this machine, and which scope defines
/// it (#1216).
///
/// Takes no arguments: the paths are resolved on the Rust side, which is
/// deliberate for the reason the hook installer gives -- a path supplied
/// over the wire would be a way to make the desktop read an arbitrary
/// file.
export const claudeMcpServers = () => call<ClaudeMcpInventory>("claude_mcp_servers");

/// Install the hooks, appending to whatever is already there.
///
/// Also the reinstall: it drops every matcher it recognises as ours and
/// appends one fresh matcher per event, so running it twice leaves one.
export const claudeInstallHooks = () =>
  call<ClaudeHooksInstalled>("claude_install_hooks");

/// Reinstall. Identical to installing, by design -- a separate button with a
/// separate meaning, sharing one code path so the repair cannot drift.
export const claudeReinstallHooks = () =>
  call<ClaudeHooksInstalled>("claude_reinstall_hooks");

/// Remove Headstate's hooks and nothing else.
export const claudeUninstallHooks = () =>
  call<ClaudeHooksUninstalled>("claude_uninstall_hooks");

/// Every branch in a repository, classified.
///
/// Slow by nature -- ~9s on a 675-branch repository, most of it the
/// patch-id comparison that finds squash merges. The caller shows a
/// loading state rather than pretending this is instant.
export const listBranches = (repoPath: string) =>
  call<Branch[]>("list_branches", { repoPath });

/// Delete local branches. Each one is re-checked at delete time.
export const deleteBranches = (repoPath: string, names: string[]) =>
  call<DeleteOutcome[]>("delete_branches", { repoPath, names });

/// Delete branches ON THE REMOTE.
///
/// Deliberately a different function from `deleteBranches`: this is a
/// push to shared state that no reflog can undo.
export const deleteRemoteBranches = (repoPath: string, names: string[]) =>
  call<DeleteOutcome[]>("delete_remote_branches", { repoPath, names });

/// Apply updates and open a pull request, in the background.
///
/// Returns as soon as the run STARTS. The outcome arrives on the
/// `update-run-done` event -- the wizard used to await the whole run
/// with its modal open, which on a large selection meant minutes of an
/// unchanging "Applying…" and an unusable app (#495).
export const applyUpdatesInBackground = (
  repoPath: string,
  requests: UpdateRequest[],
  branch?: string,
) => call<void>("apply_updates_in_background", { repoPath, requests, branch });

/// What a background update run produced.
export interface UpdateRunDone {
  repoPath: string;
  /// The pull request, when one was opened. Null means none exists —
  /// never a claim that one does.
  url: string | null;
  branch: string | null;
  applied: number;
  failed: number;
  /// Whether the user stopped it. Distinct from `error`: a cancelled
  /// run did not fail, and the packages that landed before the stop
  /// really did land.
  cancelled: boolean;
  /// Why there is no pull request, when there is none.
  error: string | null;
}

/// Ask a background update run to stop.
///
/// It stops after the package it is on, never during one -- a package
/// manager killed halfway leaves a worktree in a state nobody asked
/// for. Rejects when nothing is running in that repository.
export const cancelUpdateRun = (repoPath: string) =>
  call<void>("cancel_update_run", { repoPath });

/// How a repository's update run is going, or how it ended.
///
/// The read for a client that was not listening. Progress and
/// completion are events, and a suspended phone holds no event stream,
/// so one that started a run and slept missed every frame including the
/// terminal one. Null when this desktop has run none for that repo.
export type UpdateRunState =
  | { state: "running"; done: number; total: number }
  | { state: "done"; outcome: UpdateRunDone };

export const updateRunState = (repoPath: string) =>
  call<UpdateRunState | null>("update_run_state", { repoPath });

/// --- Update All Repositories (#1012, epic #1011) ---------------------

/// What happened to ONE repository in an Update All run (#1014).
///
/// Mirrors `UpdateResult` in `src-tauri/src/worktrees/update.rs`. Five
/// states rather than an error-or-not, because an aggregate hides the
/// only distinction that matters -- could-not versus did-not:
///
/// - `updated` — fast-forwarded, carrying git's own output.
/// - `alreadyLevel` — nothing to do. A SUCCESS; never a failure row.
/// - `skipped` — a deliberate non-action with a named reason (on a
///   feature branch, dirty, detached, ahead, diverged). On a working
///   machine this is the expected MAJORITY, and rendering these as errors
///   would make the report unreadable.
/// - `failed` — could not be read or reached. **These are the rows that
///   need attention.**
/// - `notAttempted` — the run stopped before reaching it. Distinct from
///   both: nothing was decided about it at all.
///
/// Git's own message survives in every variant that has one. The
/// categorisation is additional, never a replacement: "could not update"
/// says nothing where git's refusal usually names the problem exactly.
export type UpdateResult =
  | { state: "updated"; message: string }
  | { state: "alreadyLevel" }
  | { state: "skipped"; reason: string }
  | { state: "failed"; error: string }
  | { state: "notAttempted" };

/// One repository's outcome. The path is here — and deliberately NOT in
/// the progress event — because the user needs to know which repository
/// to go to, while a progress event is not a place to leak what they are
/// working on. `remove_worktrees` draws exactly this line.
export interface RepoUpdateOutcome {
  path: string;
  result: UpdateResult;
}

/// What an Update All run did.
///
/// Mirrors `UpdateAllReport`. `outcomes` holds exactly one entry per
/// repository in the scan, in the scan's order — never an aggregate, and
/// a caller wanting "12 of 45" derives it from this.
export interface UpdateAllReport {
  diagnostics?: DiscoveryDiagnostic[];
  outcomes: RepoUpdateOutcome[];
  /// The user stopped it. Not a failure: the repositories fast-forwarded
  /// before the stop really were.
  cancelled: boolean;
  /// The run's wall-clock ceiling fired. Also not a failure: it ran out
  /// of the time it was given.
  timedOut: boolean;
  /// Paths the SCAN could not read (#1025).
  ///
  /// Carried so a user reading only the result still learns the set was
  /// short. These are NOT repositories and must never be counted as
  /// skipped or failed ones — they are a hole in the list, and summing
  /// them into a per-repository outcome would invent rows for things that
  /// were never enumerated.
  unreadable: string[];
}

/// Fast-forward every repository in the configured scan roots.
///
/// The optional displayed scope is checked against a fresh scan before any
/// update: only repositories in both are updated, and each one on either
/// side alone is reported with a reason (#1954), never refusing the rest.
/// Cached branch/safety verdicts are never accepted. Older clients may omit
/// the snapshot and use the freshly discovered scope.
///
/// Resolves with an outcome per repository rather than throwing on the
/// first refusal. Partial completion is the design, not the exception.
export const updateAllRepositories = (expectedPaths?: readonly string[]) =>
  call<UpdateAllReport>("update_all_repositories", expectedPaths ? { expectedPaths } : undefined);

/// Ask the Update All run to stop.
///
/// It stops after the repository it is on, never during one — a `git
/// pull` killed mid-write leaves a repository this app has no story for.
/// Rejects when nothing is running.
export const cancelUpdateAll = () => call<void>("cancel_update_all");

/// How the Update All run is going, or how it ended.
///
/// The read for a client that was not listening. Null when this desktop
/// has run none. `run` numbers the desktop's runs, so a client can tell the
/// run it just started from the one already on record (#1946).
///
/// `failed` is a run that ended without reporting how (#1947): its report
/// was kept by the desktop from what the run recorded, so the repositories
/// it already fast-forwarded are listed, and the rest are not attempted.
export type UpdateAllState =
  | { state: "running"; run: number; done: number; total: number; landed: string[] }
  | { state: "done"; run: number; report: UpdateAllReport }
  | { state: "failed"; run: number; reason: string; report: UpdateAllReport };

export const updateAllState = () => call<UpdateAllState | null>("update_all_state");

/// How often Update All runs by itself (#2108). Mirrors
/// `repos::schedule::Schedule`; `daily.at` is `HH:MM` in the desktop's
/// local time.
export type RepoUpdateSchedule =
  | { kind: "off" }
  | { kind: "minutes"; every: number }
  | { kind: "hours"; every: number }
  | { kind: "daily"; at: string };

/// How a scheduled run ended. A `failed` run keeps the partial report the
/// desktop recorded, when it has one.
export type RepoUpdateLastOutcome =
  | { state: "done"; report: UpdateAllReport }
  | { state: "failed"; reason: string; report: UpdateAllReport | null };

export interface RepoUpdateLastRun {
  startedMs: number;
  finishedMs: number;
  outcome: RepoUpdateLastOutcome;
  /// Scheduled runs in a row, this one included, that reached no remote; 0
  /// for a run that reached one. Drives the retry backoff. A failed run
  /// stored before the count existed reads 0 here; the scheduler counts it
  /// as 1.
  consecutiveFailed: number;
}

/// The scheduled Update All, as the desktop reports it.
///
/// `last` keeps four states apart: never run (`notYetRun`, which is not
/// "updated 0"), a record that could not be read (`unreadable`), a stored
/// run (`ran`), and a newer run the desktop made but could not store
/// (`unrecorded`, with why). `nextDueMs` is null only when the schedule is
/// off; in the past it means due now. `nextIsRetry` marks it as an early
/// retry after runs that reached no remote, not the ordinary next run.
/// `running` is any Update All run, scheduled or not.
export interface RepoUpdateScheduleStatus {
  schedule: RepoUpdateSchedule;
  sinceMs: number;
  last:
    | { state: "notYetRun" }
    | { state: "unreadable"; reason: string }
    | ({ state: "ran" } & RepoUpdateLastRun)
    | { state: "unrecorded"; run: RepoUpdateLastRun; reason: string };
  nextDueMs: number | null;
  nextIsRetry: boolean;
  running: boolean;
  /// This computer's time zone could not be determined, so a daily time is
  /// read as UTC.
  zoneUnknown: boolean;
}

export const getRepoUpdateSchedule = () =>
  call<RepoUpdateScheduleStatus>("get_repo_update_schedule");

/// Rejects with the desktop's own message when the value is out of range.
export const setRepoUpdateSchedule = (schedule: RepoUpdateSchedule) =>
  call<RepoUpdateScheduleStatus>("set_repo_update_schedule", { schedule });

// ---------------------------------------------------------------------
// Phone pairing (mobile companion). Rust side: src-tauri/src/remote/pairing.rs
// Callers: the pairing hooks in hooks.ts, behind Settings > Phone.
// ---------------------------------------------------------------------

/// What the pairing QR code encodes. Field names are the wire format the
/// phone parses, so they stay snake_case and terse.
export interface PairingQrPayload {
  v: 1;
  name: string;
  /// Every non-loopback address of this machine, IPv4 first, overlay
  /// addresses included; the phone tries them in order.
  addrs: string[];
  port: number;
  /// `sha256:<hex>` of the desktop certificate.
  fp: string;
  /// base64url, single use, expires at `exp`.
  token: string;
  /// Unix seconds.
  exp: number;
}

/// Settings > Pair a phone. Mints a two-minute, single-use token and
/// returns what to render as a QR code. Rejects until the desktop has a
/// certificate.
export const issuePairingToken = () =>
  call<PairingQrPayload>("issue_pairing_token");

/// Payload of the `pairing-request` event: a phone has proved it holds
/// the token and is waiting on the user's decision.
export interface PairingRequest {
  request_id: number;
  device_name: string;
  /// Lowercase hex, no prefix. Show it in blocks of four; the phone shows
  /// the same string so the two can be compared.
  fingerprint: string;
  /// Whether the phone offered a post-quantum step-up key.
  has_mldsa: boolean;
}

/// Answer a `pairing-request`.
///
/// `replaceExisting` matters only when a device with the same name is
/// already paired (check `listPairedDevices` when the event arrives):
/// `true` replaces it, `false` keeps both, and leaving it out rejects
/// with a message naming the device while the request stays pending --
/// so the modal can ask "replace or keep both?" and answer again. The
/// desktop never picks either on its own.
export const respondToPairing = (
  requestId: number,
  approve: boolean,
  replaceExisting?: boolean,
) =>
  call<void>("respond_to_pairing", {
    requestId,
    approve,
    replaceExisting: replaceExisting ?? null,
  });

/// A paired phone as Settings lists it. No key material.
export interface PairedDevice {
  id: number;
  name: string;
  /// Lowercase hex, no prefix.
  cert_fp: string;
  has_mldsa: boolean;
  /// RFC 3339.
  paired_at: string;
  /// RFC 3339, or null until the device's first connection after pairing.
  last_seen: string | null;
  /// "Allow this phone to read session transcripts" (#1488). On by
  /// default.
  transcripts_allowed: boolean;
  /// "Allow this phone to reveal hidden text" (#1488). Off by default:
  /// the phone gets transcript text with likely secrets masked.
  reveal_allowed: boolean;
}

export const listPairedDevices = () =>
  call<PairedDevice[]>("list_paired_devices");

/// Delete the row and close that phone's open connections. A second
/// click on an already-revoked device resolves rather than rejects.
export const revokePairedDevice = (id: number) =>
  call<void>("revoke_paired_device", { id });

/// What one phone may read of the session transcripts (#1488). Both
/// switches in one call; the phone's very next request is judged by
/// them. Rejects when the phone was revoked in the meantime.
export const setPairedDeviceAccess = (
  id: number,
  transcriptsAllowed: boolean,
  revealAllowed: boolean,
) => call<void>("set_paired_device_access", { id, transcriptsAllowed, revealAllowed });

/// The machine's health right now, sampled on demand.
///
/// A fresh reading each call rather than the newest stored row: the
/// panel's headline numbers are "what is happening", and reading them
/// out of the minute-resolution history would show a value up to a
/// minute stale beside a chart that is honest about its resolution.
///
/// `Class::Read`, so the phone can ask a paired desktop for this and
/// get the DESKTOP's health -- which is the point of the companion's
/// version of the view.
export const systemHealth = () => call<HealthSample>("system_health");

/// The last 24 hours, downsampled server-side.
///
/// Bounded at `store::health::MAX_POINTS` (120) inside the SQL, so this
/// cannot return the raw ~1440-row series however long the app has been
/// running. The bound lives on the Rust side deliberately: the phone
/// reads this over the LAN, and an unbounded payload there is the
/// mistake that made `size_worktrees` time out (#661).
///
/// The result is oldest-first and is NOT evenly spaced in time. Rows
/// are bucketed by position, not by clock, so a stretch when the app
/// was closed comes back as two adjacent samples hours apart rather
/// than as a run of empty buckets. Consumers must therefore look at
/// `sampled_at` to find the gaps -- see `splitOnGaps` in
/// `SystemHealthPage`.
export const systemHealthHistory = () =>
  call<HealthSample[]>("system_health_history");

/// Every health condition that is true right now (#864).
///
/// Not transitions: the Rust side returns the full current set so two
/// clients cannot each see half the alerts. Deduplicate on `key`, which
/// is stable across changing figures.
///
/// This is the CPU runaway rules' only path to a screen. They were
/// evaluated on every poll and by this command, and until #864 nothing
/// in the frontend called it -- so an 8.5-hour, 12-process runaway
/// produced no visible output anywhere. Bounded like
/// `systemHealthHistory` by being a fixed small set of conditions rather
/// than a series, so it is safe to read over the LAN from the phone.
export const healthAlerts = () => call<AlertReport[]>("health_alerts");

/// What is using this machine, right now (#687, #721).
///
/// The machine's top processes by CPU and by resident set, the same two
/// summed by name, and the total process count. A kernel read of the
/// already-open process table -- no subprocess, no directory walk -- so
/// it is as cheap as `systemHealth` and safe to poll beside it.
///
/// # The name is a leftover, on purpose
///
/// It fed #665's "What Headstate is costing" panel, which reported our
/// own process, the `git`/`gh`/Docker subprocesses we spawn, and the
/// Docker daemon. #795 removed the panel and those three fields: a
/// once-a-second sample could not catch the bursty `git` fan-out that is
/// our real cost, so it told users we were cheap when we were not
/// measurable this way.
///
/// The COMMAND STRING could not follow. It is matched as a literal in
/// two remote-surface allowlists, one of which ships in the phone app on
/// its own release tag, so renaming it breaks a phone paired with an
/// older desktop. A misnomer with a paragraph beats a wire break.
///
/// There is deliberately no companion wrapper for disk sizing. Those
/// figures come from `sizeWorktrees`, `sizeArtifacts`, `sizeVenvs` and
/// `dockerDiskUsage`, which already exist above and are what the
/// Worktrees, Artifacts and Docker views show. They take seconds to tens
/// of seconds (`size_worktrees` was the #661 timeout at ~13s for 147
/// worktrees) and must never share a call site with something this
/// cheap. #796 removed the last view that summed all four.
///
/// `Class::Read`, so the phone can ask a paired desktop for this and get
/// the DESKTOP's answer -- which is the only reading that makes sense
/// there: it is the machine you left running.
export const systemFootprint = () => call<Footprint>("system_footprint");

/// Which processes are using the network, right now (#718).
///
/// # This call takes about FIVE SECONDS to return
///
/// Not a slow network, not a hung app: `nettop` samples for a full
/// interval before it prints, and no flag shortens it (measured at
/// 5.06-5.25s across every combination that might have). The caller is
/// therefore required to SAY so while it waits -- a spinner that sits
/// for five seconds without explanation is its own bug -- and to keep
/// this off the five-second health poll entirely, which is why it is a
/// separate command rather than a field on `system_health`.
///
/// See `useNetworkProcesses` for the cadence that follows from that,
/// and `health::netproc` on the Rust side for the measurements.
///
/// Returns an empty list on every platform but macOS: there is no
/// unprivileged per-process attribution on Linux, and Windows' is real
/// unwritten work. The view states the reason rather than drawing an
/// empty table.
export const systemNetworkProcesses = () =>
  call<NetProcess[]>("system_network_processes");

export const getGitLabDetail = (identity: import("../types/identity").PrIdentity) =>
  call<import("../types/gitlabActions").GitLabDetail>("get_gitlab_detail", { identity });
export const getGitLabActionCapabilities = (identity: import("../types/identity").PrIdentity) =>
  call<import("../types/gitlabActions").GitLabCapabilities>("gitlab_action_capabilities", { identity });
export const gitLabAction = (request: import("../types/gitlabActions").GitLabActionRequest) =>
  call<import("../types/gitlabActions").GitLabReceipt>("gitlab_action", { request });

/// Bounded metadata-only stack lookups for Ready rows (#1602).
export type StackAsk = PrIdentity & { head_oid?: string; base_ref?: string };
export const getReadyStacks = (rows: StackAsk[], selected = false) =>
  call<(PrIdentity & { advisory_progress?: import("../types/pr").AdvisoryProgress; stack: PrStack; head_oid?: string; base_ref?: string; valid_for_ms?: number; last_known_stack?: { value: PrStack; age_ms: number } })[]>("get_ready_stacks", { rows, ...(selected ? { selected: true } : {}) });

/// Where a notification click goes: the pull request, or for a Jira drift
/// notice (#2043) the issue it names. Mirrors
/// `notification_navigation::Target`, whose issue key is absent, not null,
/// when there is none.
export type NotificationTarget = PrIdentity & { jira_key?: string };

/** Desktop notification clicks wait here until the app shell mounts. */
export const takeNotificationPr = () => call<NotificationTarget | null>("take_notification_pr");

/// Client-local native Markdown export on both desktop and companion.
export const MARKDOWN_EXPORT_BYTES = 8 * 1024 * 1024;
export type ExportOutcome = 'saved' | 'cancelled' | 'shared' | 'presented';
export function saveMarkdown(markdown: string): Promise<ExportOutcome> {
  if (new TextEncoder().encode(markdown).byteLength > MARKDOWN_EXPORT_BYTES) {
    return Promise.reject(new Error('The export exceeds 8 MiB. Select fewer turns and try again.'));
  }
  return call<ExportOutcome>('save_markdown', {markdown});
}

export const measurementStatus = () => call<MeasurementStatus>("measurement_status");
export const exportMeasurements = () => call<MeasurementExportReceipt>("measurement_export");
export const recordClientMeasurements = (batch: ReadonlyArray<ClientMeasurement>) => call<void>("measurement_client_events", { batch });
