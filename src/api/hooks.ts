import { observeCorpusPopulation } from "./corpusPopulationEvents";
import { commandError } from "../lib/errorKind";
import { observeTranscript } from "./transcriptMeasurement";
import { beginCaptureWrite, acceptCaptureWrite } from "./measurementCapture";
import { hydratePossibleProcesses } from "@/lib/possibleProcesses";
import { assertCurrent, display, receipt, useAdvisorySession, useEvidenceExpiry, type Evidence } from "./advisoryEvidence";
import { useDetailSourceGeneration, detailSourceGeneration, beginDetailRead, detailReadIsCurrent, detailNeedsRevalidation, resumeDetailRevalidation, reviewReconciliations, reviewKey } from "./detailRevalidation";
import { reconcileReviewDetail, submitBoundReview, reviewReadGeneration, reviewAccountGeneration } from "./reviewOperations";
import { useTranscriptWatch } from "./useTranscriptWatch";
import { DetailPollBackoff } from "./detailPolling";
import { type QueryClient, type UseQueryResult, QueryClientContext, useQueries, useQuery, useQueryClient } from "@tanstack/react-query";
import { toast } from "sonner";
import { type View, useFilters } from "../store/filters";
import { listen, type UnlistenFn } from "./transport";
import { safeUnlisten } from "./unlisten";
import { receiptAdvisory } from "./sourceRefresh";
import { invalidateSourceMeasurements, clearAuthoredError, patchSourceRows, readAuthored, readRetained, refreshWithState, useSourceRefresh } from "./sourceRefreshHooks";
import { diagMark, timeCall, timed } from "./diag";
import { useLayoutEffect, useRef, useContext, useCallback, useEffect, useMemo, useState, useSyncExternalStore } from "react";
import type {
  AlertReport,
  ClaudeMdAdviceMode,
  Artifact,
  Branch,
  BranchDeleteFrame,
  BranchScanFrame,
  ClaudeImported,
  ClaudeOverview,
  ClaudeCoverage,
  PluginsReport,
  ClaudeUsage,
  ClaudeSubagentRollup,
  ClaudeObservation,
  ClaudeCorpus,
  ClaudeIndexCoverage,
  ClaudeSearchAnswer,
  ClaudeSessionList,
  ClaudeSessionDetail,
  ClaudePrLink,
  WireClaudeSessionList,
  Liveness,
  CleanupPrefs,
  DockerImage,
  Footprint,
  HealthSample,
  NetProcess,
  PrDetail,
  ReviewGates,
  PullRequest,
  Upstream,
  Venv,
  Worktree,
  WorktreeRemovalFrame,
  WorktreeScan,
} from "../types/pr";
import type {
  ClaudeDefinitions,
  ClaudeEffectiveSettings,
  ClaudeConfigHealth,
  ClaudeMcpInventory,
  ClaudeUsageProfile,
  PrActionName,
  ToolReport,
  TaskHealth,
  LogTail,
  RemovalOutcome,
  ScanKind,
} from "./tauri";
import { type FollowLive, TranscriptFollower } from "@/lib/transcriptFollow";
import type { PageCursor, SessionActivity, TranscriptMessage } from "@/types/transcript";
import { createCoalescer } from "@/lib/coalesce";
import { createLimiter, withDeadline } from "@/lib/limiter";
import { IS_MOBILE_BUILD } from "@/lib/target";
import { matchPrLinks, parsePrQuery, type PrQuery } from "@/lib/claudePrs";
import {
  toolVersions,
  readLogTail,
  readCachedScan,
  backgroundPanicked,
  backgroundHealth,
  claudeHooksInventory,
  claudeMdEffective,
  claudeMdAdvice,
  claudeDefinitions,
  claudeEffectiveSettings,
  claudeConfigHealth,
  claudeMcpServers,
  claudeUsageProfile,
  actOnPrs,
  updatePrBranch,
  // The four unscoped account-wide commands (#826). Their wrappers never
  // left `tauri.ts` -- #829 deleted only the hooks -- so restoring the page
  // is these four imports and the hooks below, not a rebuilt feature.
  getPollInterval,
  getRemoteEnabled,
  setRemoteEnabled,
  issuePairingToken,
  listPairedDevices,
  respondToPairing,
  revokePairedDevice,
  setPairedDeviceAccess,
  type PairingQrPayload,
  type PairingRequest,
  actOnPr,
  mergeStack,
  getPrDetail,
  getReviewGates,
  getWorktreeDirs,
  getDiscoveryExclusions,
  setDiscoveryExclusions,
  classifyRepoUpstream,
  classifyWorktrees,
  listBranches,
  systemHealth,
  healthAlerts,
  systemHealthHistory,
  systemFootprint,
  systemNetworkProcesses,
  type UpdateRunDone,
  listWorktrees,
  removeWorktree,
  pullCheckout,
  fetchRefs,
  updateAllRepositories,
  cancelUpdateAll,
  updateAllState,
  getRepoUpdateSchedule,
  setRepoUpdateSchedule,
  type UpdateAllState,
  removeOrphan,
  assessedWorktrees,
  dockerBuilds,
  dockerDanglingVolumes,
  dockerDiskUsage,
  dockerImages,
  dockerPruneCache,
  dockerRemoveImages,
  dockerRemoveVolume,
  dockerState,
  deleteHeadBranch,
  pruneWorktrees,
  removeWorktreeForced,
  removeWorktreeDiscarding,
  unlockWorktree,
  setAutoMerge,
  removeWorktrees,
  removeArtifacts,
  clearAssessed,
  markAssessed,
  checkPackages,
  readClaudeMd,
  claudeImportTranscripts,
  claudeCancelPopulation,
  claudeOverview,
  claudeCoverage,
  claudePlugins,
  claudeSessionUsage,
  claudeSubagentRollup,
  claudeSessionEvents,
  claudeEventProfile,
  claudeSearchTranscripts,
  claudeIndexCoverage,
  claudeSessions,
  claudeSessionDetail,
  claudeSessionsForPrNumber,
  claudeTranscriptPage,
  claudeTranscriptFind,
  claudeHooksStatus,
  claudeInstallHooks,
  claudeReinstallHooks,
  claudeUninstallHooks,
  cleanupLog,
  getCleanupPrefs,
  previewCleanup,
  removeVenvs,
  setCleanupPrefs,
  scanVenvs,
  sizeVenvs,
  scanArtifactsReport,
  sizeArtifacts,
  sizeArtifactsReport,
  sizeWorktrees,
  repoTree,
  repoFile,
  countReviewing,
  cancelUpdateRun,
  updateRunState,
  setPollInterval,
  setViewNeedsGithub,
  setWorktreeDirs,
  commentOnPr,
  replyToThread,
  resolveThread,
  unresolveThread,
  getViewer,
  rerunChecks,
  getUiPrefs,
  setUiPrefs,
  type UiPrefs,
  getAutostart,
  setAutostart,
  assessWorktree,
  getNotifyPrefs,
  setNotifyPrefs,
  type NotifyPrefs,
  type ReviewVerdictName,
} from "./tauri";

/// The PR list. Seeded from the SQLite snapshot so the first paint shows
/// real content, then reconciled by the Rust poll loop via `prs-updated`.
/// React never talks to GitHub directly.
///
/// `get_cached` returns `[]` only for a measured empty list. A snapshot
/// that is stale, was never loaded, or is withheld is an error carrying
/// its reason, not `[]` (#1997, as of #2000; before that it answered all
/// of those with `[]`). On that error this hook falls back to
/// `refresh_now`, so the first paint is never a bare empty screen while
/// the first poll (~3s cold) is in flight. Callers that
/// need "never authenticated" vs. "authenticated, still loading" should
/// consult `get_auth_state` (see `AuthGate`).
export function usePullRequests(enabled = true) {
  const qc = useQueryClient();

  const source = useSourceRefresh("authored");
  const read = useCallback(() => readAuthored(qc), [qc]);
  const query = useQuery({
    queryKey: ["prs"],
    queryFn: read,
    enabled,
    staleTime: Infinity,
  });
  const retainedAt = source.fetchedAt ? Date.parse(source.fetchedAt.includes("T") ? source.fetchedAt : `${source.fetchedAt.replace(" ", "T")}Z`) : undefined;
  return { ...query, data: source.prs ?? query.data, dataUpdatedAt: retainedAt ?? query.dataUpdatedAt, staleSecs: source.staleSecs ?? null, savedOwner: source.savedOwner };
}

/// Poll errors are reconciled with command outcomes in the shared source store.
/// Explicit user dismissal; later provider outcomes can show a new error.
export function clearPollError(): void {
  clearAuthoredError();
}

/// `src-tauri/src/tray.rs` emits `refresh-requested` when the user clicks
/// "Refresh now" in the tray menu. That click has no other effect on its
/// own -- it only fires the event -- so without a listener the menu item is
/// silently dead: the click succeeds, the event fires, and nothing happens.
///
/// It calls `refreshNow()` directly rather than invalidating the `["prs"]`
/// query -- see the comment on the call itself for why. (This paragraph
/// previously claimed the opposite of what the code does.)
/// Ask GitHub now, and put the answer where the list reads it.
///
/// Shared by the tray's "Refresh now" (through `refresh-requested`) and
/// by the phone's pull-to-refresh gesture, which have identical
/// meaning and had better not drift: both are "the user asked for fresh
/// data", as opposed to the poll loop's own cadence.
///
/// `refreshNow()` directly, NOT `invalidateQueries`. Invalidating would
/// re-run `usePullRequests`'s queryFn, which reads the SQLite snapshot
/// first and only falls back to the network when that snapshot is
/// empty. The poll loop writes a snapshot every tick, so it never is --
/// meaning an invalidate would re-read the same rows the user is
/// already looking at. A manual refresh has to mean "ask GitHub now",
/// or the user waits out the 60s/300s cadence believing they refreshed.
///
/// Rejections go into the poll-error store rather than being thrown:
/// that is the channel the banner already watches, and a manual refresh
/// that failed silently is how the tray menu item used to behave.
async function refreshFromGitHub(qc: QueryClient): Promise<void> {
  try {
    await refreshWithState(qc, "authored");
  } catch {
    // The shared source state distinguishes provider outcomes from transport
    // failures and keeps the latter visible until this request is recovered.
  }
}

/// A stable "refresh now" for the phone's pull-to-refresh gesture.
///
/// Stable because `usePullToRefresh` keys its effect on the callback:
/// a new function each render would tear down and re-attach three
/// touch listeners on every render of the whole app shell.
export function useRefreshFromGesture(): () => Promise<void> {
  const qc = useQueryClient();
  useSourceRefresh("authored");
  return useCallback(() => refreshFromGitHub(qc), [qc]);
}

export function useRefreshRequested(enabled = true): void {
  const qc = useQueryClient();
  useSourceRefresh("authored");

  useEffect(() => {
    // Same guarded pattern as the two listeners above -- see their comments
    // for why the `cancelled` flag is load-bearing under StrictMode.
    let unlisten: UnlistenFn | undefined;
    let cancelled = false;

    listen("refresh-requested", () => {
      // The shared implementation: see `refreshFromGitHub` for why this
      // is a direct call rather than an invalidate, and why a failure
      // goes to the poll-error store. Extracted when the phone's
      // pull-to-refresh gained the same meaning (#639); a second copy
      // would have drifted.
      if (enabled) void refreshFromGitHub(qc);
    }).then(
      (fn) => {
        if (cancelled) safeUnlisten(fn);
        else unlisten = fn;
      },
      () => {},
    );

    return () => {
      cancelled = true;
      safeUnlisten(unlisten);
    };
  }, [qc, enabled]);
}

/// The latest provider or foreground transport failure for the authored list.
/// Versioned source outcomes cannot clear an unrelated phone transport error.
export function usePollError(): string | null {
  return useSourceRefresh("authored").error;
}

/// Whether the poll loop is currently fetching.
///
/// Emitted by the Rust loop rather than inferred from `isFetching`: the
/// tray refresh path calls `refreshNow` outside the queryFn, so the query
/// flag never flips for it. The loop that knows is the one that says.
export function usePollState(): "idle" | "fetching" | "retrying" {
  const [state, setState] = useState<"idle" | "fetching" | "retrying">("idle");

  useEffect(() => {
    let unlisten: UnlistenFn | undefined;
    let cancelled = false;
    listen<string>("poll-state", (e) => {
      setState(
        e.payload === "fetching"
          ? "fetching"
          : e.payload === "retrying"
            ? "retrying"
            : "idle",
      );
    }).then(
      (fn) => {
        if (cancelled) safeUnlisten(fn);
        else unlisten = fn;
      },
      () => {},
    );
    return () => {
      cancelled = true;
      safeUnlisten(unlisten);
    };
  }, []);

  return state;
}

/// Which views render polled GitHub pull-request data (#1936).
///
/// An ALLOWLIST, total over `View`: a view added to `ALL_VIEWS` does not
/// typecheck until someone decides which way it goes. The previous
/// `view !== "worktrees"` was a one-entry denylist, so Repositories,
/// Branches, System Health, Claude Code and every later view kept the
/// focused GitHub cadence and competed for scan permits while showing no
/// pull request at all.
const VIEW_NEEDS_GITHUB: Record<View, boolean> = {
  "my-prs": true,
  "to-review": true,
  // Reads the authored list for titles and branch names only -- no CI or
  // review state -- so the background cadence is enough (epic #2031).
  jira: false,
  worktrees: false,
  branches: false,
  docker: false,
  artifacts: false,
  packages: false,
  "claude-md": false,
  "claude-code": false,
  repositories: false,
  "system-health": false,
};

/// Keep the poll cadence in step with the active view.
///
/// Only views in `VIEW_NEEDS_GITHUB` ask for the focused rate; every other
/// view drops the loop to the background rate. It does NOT stop: the tray
/// badge would silently go stale, and the badge staying honest while the
/// window is not being watched is the reason polling lives in Rust.
export function useViewCadence(view: View): void {
  useEffect(() => {
    // Phone demand uses explicit minute/resume refreshes; cadence belongs to the desktop.
    if (IS_MOBILE_BUILD) return;
    // Cadence is an optimisation, so a host without the command must not
    // break the page -- but the failure is logged rather than swallowed,
    // because a cadence the backend never heard about is otherwise
    // invisible.
    void setViewNeedsGithub(VIEW_NEEDS_GITHUB[view], view === "to-review").catch((e: unknown) => {
      console.warn("set_view_needs_github failed", e);
    });
  }, [view]);
}

/// Refresh the PR list from GITHUB after a write, and seed the cache.
///
/// `invalidateQueries(["prs"])` alone does nothing here, and this is the
/// bug behind "I closed a PR and it stayed in the list until I reloaded".
/// The query's own `queryFn` reads the SQLite snapshot first and only
/// falls through to a live fetch when that snapshot is EMPTY -- so with
/// any PRs at all, the refetch re-reads the very rows the user is looking
/// at. The invalidation was a no-op by construction.
///
/// The `prs-updated` push from the woken poll loop does eventually
/// correct it, but that is a full GitHub round-trip after the click with
/// nothing on screen to say so, and if that one poll fails the list stays
/// wrong for another interval -- up to 2 minutes focused, 10 backgrounded.
///
/// Costs one extra request per write (2 rate-limit points against
/// 5000/hour). It stays NON-OPTIMISTIC: the row disappears because GitHub
/// says it is gone, never because we assumed the write succeeded.
/// Query functions, defined ONCE at module scope.
///
/// `timed()` returns a new function on every call, so wrapping inline
/// in a hook body handed TanStack a different `queryFn` identity each
/// render. Hoisting is correct regardless of whether that ever caused
/// a refetch: a queryFn is configuration, and rebuilding it per render
/// is the kind of thing that bites later even when it is currently
/// harmless.
/// Local-scan timings, for "slow on my machine" reports about the
/// Artifacts, Virtualenvs and Docker views. Hoisted for the same reason
/// as the GitHub ones above.
const SCAN_ARTIFACTS_FN = timed("scan_artifacts_report", scanArtifactsReport);
const SCAN_VENVS_FN = timed("scan_venvs", scanVenvs);

const REVIEWING_COUNT_FN = timed("reviewing-count", countReviewing);
const REVIEWING_COUNT_KEY = ["reviewing-count"] as const;

/// Invalidate the review list AND its sidebar badge (#1930).
///
/// `["reviewing"]` does not prefix-match `["reviewing-count"]`, so every
/// site that invalidated the list left the badge on its old number.
function invalidateReviewing(qc: QueryClient) {
  void qc.invalidateQueries({ queryKey: ["reviewing"] });
  void qc.invalidateQueries({ queryKey: REVIEWING_COUNT_KEY });
}


/// The `refreshPrs` currently in flight, so a second caller joins it
/// instead of starting a rival (#742).
///
/// One user gesture routinely causes two of these. Approving a pull
/// request refreshes, and the auto-enqueue that follows refreshes again
/// seconds later -- and `refresh_now` searches every watched repository,
/// which on the account that reported this took 7-17 seconds. The second
/// call would abandon the first mid-flight, which is what surfaced as
/// "Background refresh failed": a real session log held 25 refreshes
/// started with no matching completion, every one of them preceded by a
/// second action within seconds.
///
/// Joining rather than debouncing, deliberately. A debounce would delay
/// the first refresh hoping a second arrives; this starts immediately
/// and lets whoever asks next share the answer. The caller's contract is
/// unchanged either way: await it, and the list is up to date.
let refreshInFlight: Promise<void> | null = null;

async function refreshPrs(qc: QueryClient): Promise<void> {
  // A caller arriving mid-flight gets the SAME promise. Note this is
  // shared across every mutation, which is the point: they all refresh
  // the same `["prs"]` key, so two concurrent fetches of it can only
  // disagree about which answer lands last.
  if (refreshInFlight) return refreshInFlight;

  refreshInFlight = (async () => {
    try {
      await refreshWithState(qc, "authored");
    } catch {
      // The write already succeeded; only the read-back failed. Fall back
      // to the poll loop, which the Rust side has already woken. Throwing
      // here would report a successful action as failed.
      void qc.invalidateQueries({ queryKey: ["prs"] });
    } finally {
      // Cleared before the promise resolves to its awaiters, so the next
      // gesture after this one starts a genuinely fresh fetch rather
      // than joining a settled promise.
      refreshInFlight = null;
    }
  })();

  return refreshInFlight;
}

/// The two cached lists that hold `PullRequest[]` rows.
///
/// Same pair, and the same reason, as `cachedRow` below: My PRs and To
/// review are separate queries over overlapping pull requests, and a PR
/// the user acted on can be in either or both. Patching one and not the
/// other is how a row disappears from the list you are standing on and
/// survives on the one you switch to.
const LIST_KEYS = [["prs"], ["reviewing"]] as const;

/// Write a CONFIRMED state change into the cached list rows now, so the
/// list predicates see it without waiting for a whole-account refresh.
///
/// There is no rollback here, and that is the design rather than an
/// omission. Every call site runs this in a mutation's SUCCESS arm,
/// after the backend has verified the write landed -- so there is no
/// "restore on failure" branch for it to need: on a rejection this code
/// never runs, the rows are never touched, and the caller's
/// `toast.error` carries GitHub's own refusal text ("base branch was
/// modified", "already in the merge queue", a permissions refusal).
/// The row is still there and the failure is stated, which is what
/// #1276's honesty constraint asks for.
///
/// This is the boundary worth naming, in #846/#1042's terms. What is
/// unconfirmed is only the READ-BACK: `refreshPrs` is a whole-account
/// search, 7-17 seconds on the account that reported #742, and
/// `["reviewing"]` is a second one. Writing the write's own outcome
/// while those run is reporting a fact we have, not guessing at one we
/// do not. Patching BEFORE the mutation resolved would be the other
/// thing, and would silently drop a pull request the merge queue went
/// on to refuse -- worse than the stale row, because the user would
/// believe it was handled and never revisit it. So the patch is placed
/// after the await, deliberately, on every path.
///
/// `listPatchFor` withholds the two actions whose success this still
/// cannot honestly represent locally; see its own comment.
function patchListRows(
  qc: QueryClient,
  repo: string,
  number: number,
  patch: Partial<PullRequest>,
  identity?: { id: string; head_oid: string },
): void {
  for (const key of LIST_KEYS) {
    // Update the same rows the hooks render, even if query-cache GC removed
    // their mirrored entry. Cached-only rows stay cached; do not invent a live
    // receipt for a confirmed local mutation.
    const apply = (items: PullRequest[]) => items.some((p) => p.repo === repo && p.number === number)
      ? items.map((p) => p.repo === repo && p.number === number && (!identity || (p.id === identity.id && p.head_oid === identity.head_oid)) ? { ...p, ...patch } : p)
      : items;
    const patched = patchSourceRows(qc, key[0] === "prs" ? "authored" : "reviewing", apply);
    const rows = patched ?? qc.getQueryData<PullRequest[]>(key);
    if (rows === undefined || !rows.some((p) => p.repo === repo && p.number === number)) continue;
    qc.setQueryData<PullRequest[]>(key, patched ?? apply(rows));
  }
}

/// What each action claims about the list row, or `undefined` for an
/// action whose effect the list cannot represent.
///
/// Only the fields the LIST predicates read, and only where the action's
/// success settles them:
///
/// - `enqueue`/`dequeue` set `in_merge_queue`, which `readyForReview`
///   and `readyToQueue` both test.
/// - `draft`/`ready` set `is_draft`, which every strip predicate tests.
/// - `merge` and `close` remove the pull request from the list
///   altogether, and `undefined` here leaves them to `refreshPrs` --
///   deliberately. A merge is irreversible and the existing comment on
///   `useActOnPr` already refuses to render it before GitHub agrees;
///   this change does not overturn that judgement.
/// - `reopen` adds a pull request the list does not have, which no local
///   patch can synthesise.
function listPatchFor(action: PrActionName): Partial<PullRequest> | undefined {
  switch (action) {
    case "enqueue":
      return { in_merge_queue: true };
    case "dequeue":
      return { in_merge_queue: false };
    case "draft":
      return { is_draft: true };
    case "ready":
      return { is_draft: false };
    default:
      return undefined;
  }
}

// A completion belongs to the account and connection that dispatched it.
function captureActionOwnership(qc: QueryClient) {
  const owner = qc.getQueryData<string>(["viewer"]);
  const account = reviewAccountGeneration(qc);
  const source = detailSourceGeneration(qc);
  return () => owner === qc.getQueryData<string>(["viewer"])
    && account === reviewAccountGeneration(qc) && detailReadIsCurrent(qc, source);
}

/// Apply an action to a pull request, then refresh what it affected.
///
/// The list row is patched only AFTER the mutation resolves, never
/// before it (#1276). That is the narrow sense in which this is
/// optimistic: GitHub has confirmed the WRITE, and what we have not
/// confirmed is the read-back -- `refreshPrs` is a whole-account search
/// that measured 7-17 seconds on the account that reported this, and
/// `["reviewing"]` is a second search of comparable cost. Until one of
/// them lands, the list keeps rendering the pre-action snapshot, which
/// is what put an approved and queued pull request back in "Ready for
/// review" and made the user re-scan the list to find their place.
///
/// The earlier comment here said "NOT optimistic ... a merge either
/// happened or did not, and showing a PR as merged before GitHub agreed
/// would be a lie about a state the user cannot undo". That judgement
/// stands and is why `listPatchFor` returns `undefined` for `merge` and
/// `close`: those two still wait for the refresh. What changed is the
/// reversible middle -- enqueue, dequeue, draft, ready -- where the
/// write has already been confirmed and only the read is behind.
///
/// On rejection nothing is patched at all: `.then`'s success arm does
/// not run, so the row stays exactly where it was and `PrActions`'s
/// `toast.error` states the failure in GitHub's own words. There is no
/// rollback because there is nothing to roll back -- see
/// `patchListRows` for why that is the shape rather than a gap.
export function useActOnPr() {
  const qc = useQueryClient();
  return (
    id: string,
    repo: string,
    number: number,
    action: PrActionName,
  ) => {
    const current = captureActionOwnership(qc);
    const row = cachedRow(qc, repo, number);
    return actOnPr(id, repo, number, action).then(async (outcome) => {
      if (!current()) return;
      if (outcome?.inventory_managed) {
        // Native receipts already update every cache. Preserve one source of
        // truth, including successful idempotent writes without field proof.
        void qc.invalidateQueries({ queryKey: ["pr-detail", repo, number] });
        return;
      }
      const patch = listPatchFor(action);
      if (patch !== undefined && row?.id === id) patchListRows(qc, repo, number, patch, row);
      void qc.invalidateQueries({ queryKey: ["pr-detail", repo, number] });
      invalidateReviewing(qc);
      await refreshPrs(qc);
    });
  };
}

/// Merge or queue a native GitHub stack (#1468), then bring the detail
/// and the list up to date.
///
/// Refreshes on EVERY outcome, including `failed` and `in_progress`: an
/// atomic failure changes nothing, but a stack still in progress may land
/// at any moment, and a stale "Merge stack" button invites a second
/// submission.
export function useMergeStack() {
  const qc = useQueryClient();
  return (
    repo: string,
    number: number,
    action: "merge_queue" | "direct_merge",
    expectedHead: string,
  ) =>
    mergeStack(repo, number, action, expectedHead).then((outcome) => {
      void qc.invalidateQueries({ queryKey: ["pr-detail", repo, number] });
      invalidateReviewing(qc);
      void refreshPrs(qc);
      return outcome;
    });
}

/// Who the token belongs to.
///
/// `staleTime: Infinity` because a login cannot change during a session,
/// so this is one request per launch. Used to decide whether approving is
/// offered at all -- GitHub refuses self-approval, and the UI should say
/// so before the click rather than after a round-trip.
export function useViewer() {
  return useQuery({ queryKey: ["viewer"], queryFn: getViewer, staleTime: Infinity });
}

/// Re-run a pull request's failed CI.
///
/// Invalidates the detail view, where the check list lives, and
/// refreshes the list because the rollup state changes too.
export function useRerunChecks() {
  const qc = useQueryClient();
  return (repo: string, number: number, runId: number) =>
    rerunChecks(repo, number, runId).then(async () => {
      void qc.invalidateQueries({ queryKey: ["pr-detail", repo, number] });
      await refreshPrs(qc);
    });
}

/// The `latestReviews` state each verdict produces.
///
/// `comment` is absent deliberately: a COMMENT review does not change
/// whether the viewer has approved, so seeding one would be inventing a
/// state change that did not happen.
export const REVIEW_STATE: Partial<Record<ReviewVerdictName, string>> = {
  approve: "APPROVED",
  request_changes: "CHANGES_REQUESTED",
};

/// `detail` with the viewer's own review replaced by `state`.
///
/// Pure and non-mutating: React Query compares by reference, and editing
/// the cached object in place would leave components rendering the old
/// value.
export function withOwnReview(detail: PrDetail, viewer: string, state: string): PrDetail {
  const others = detail.latest_reviews.filter((r) => r.author !== viewer);
  return { ...detail, latest_reviews: [...others, { author: viewer, state }] };
}

// A verified write completes independently of its full readback. Query-owned
// review receipts preserve the acknowledgement through provider read lag, while
// the ordinary query lifecycle coalesces reads and publishes all accepted fields.
const mergeReadbacks = new WeakMap<object, { head: string; account: number }>();

async function mergeFieldsAfterReview(
  qc: QueryClient,
  repo: string,
  number: number,
): Promise<void> {
  const key = reviewKey(repo, number);
  let pending = reviewReconciliations.get(qc);
  if (!pending) {
    pending = new Map();
    reviewReconciliations.set(qc, pending);
  }
  const generation = Symbol();
  pending.set(key, generation);
  const query = qc.getQueryCache().find({ queryKey: ["pr-detail", repo, number], exact: true });
  const detail = query?.state.data as PrDetail | undefined;
  if (query && detail) mergeReadbacks.set(query, { head: detail.head_oid, account: reviewAccountGeneration(qc) });
  qc.setQueryData<PrDetail>(["pr-detail", repo, number], (prev) =>
    prev ? { ...prev, merge_status: "unknown" } : prev,
  );
  try {
    // Use the real query lifecycle: publish every retrieved field, coalesce
    // manual/source reads, and let successful readback acknowledge its facts.
    await qc.fetchQuery({
      queryKey: ["pr-detail", repo, number],
      queryFn: ({ signal }) => readPrDetail(qc, repo, number, signal, "after-review"),
      staleTime: 0, retry: false,
      meta: qc.getQueryCache().find({ queryKey: ["pr-detail", repo, number], exact: true })?.meta ?? {},
    });
  } catch {
    // The verified review succeeded. Keep mergeability unknown and let the
    // bounded detail poll recover, without reporting the write as failed.
  } finally {
    if (pending.get(key) === generation) {
      pending.delete(key);
      resumeDetailRevalidation(qc, repo, number);
      // Re-evaluate the detail poll even if the read failed: no new response
      // would otherwise notify its observer that reconciliation ended.
      qc.getQueryCache().find({ queryKey: ["pr-detail", repo, number], exact: true })?.setState({});
    }
  }
}

/// Submit a review on a pull request.
///
/// Invalidates `["reviewing"]` and refreshes the PR list: approving a PR
/// removes it from the review queue, and the queue is the surface the
/// user is standing on when they do this.
export function useReviewPr() {
  const qc = useQueryClient();
  return async (id: string, repo: string, number: number, verdict: ReviewVerdictName, body: string, expectedHead?: string, expectedViewer?: string) => {
    const before = qc.getQueryData<PrDetail>(["pr-detail", repo, number]);
    const viewer = qc.getQueryData<string>(["viewer"]);
    const outcome = await submitBoundReview(qc, { id, repo, number, verdict, body,
      expected_head: expectedHead ?? before?.head_oid ?? "", expected_viewer: expectedViewer ?? viewer ?? "" });
    if (outcome.outcome !== "acknowledged") throw new Error(outcome.message);
    await qc.cancelQueries({ queryKey: ["pr-detail", repo, number], exact: true });
    qc.setQueryData<PrDetail>(["pr-detail", repo, number], prev => prev ? reconcileReviewDetail(qc, prev) : prev);
    const receipt = outcome.receipt;
    if (receipt.state === "APPROVED" || receipt.state === "CHANGES_REQUESTED") {
      for (const key of LIST_KEYS) {
        const apply = (rows: PullRequest[]) => rows.map(row => row.repo === repo && row.number === number && row.head_oid === receipt.commit_oid ? {
          ...row, observation: {
            ...(row.observation ?? { state: "observed" as const, last_observed_at: null, unknown_fields: [], retained_fields: [] }),
            confirmed_review: { head_oid: receipt.commit_oid, review: receipt.state === "APPROVED" ? "approved" as const : "changes_requested" as const,
              confirmed_at: new Date().toISOString(), receipt },
          },
        } : row);
        const patched = patchSourceRows(qc, key[0] === "prs" ? "authored" : "reviewing", apply);
        qc.setQueryData<PullRequest[]>(key, rows => patched ?? (rows ? apply(rows) : rows));
      }
    }
    invalidateReviewing(qc);
    void mergeFieldsAfterReview(qc, repo, number);
    void refreshPrs(qc);
    return outcome.receipt;
  };
}

/// Comment on a pull request.
///
/// Only the detail view changes: a comment does not alter any state the
/// list renders, so refreshing the whole list would be a wasted request.
export function useCommentOnPr() {
  const qc = useQueryClient();
  return (id: string, repo: string, number: number, body: string) =>
    commentOnPr(id, repo, number, body).then(() => {
      void qc.invalidateQueries({ queryKey: ["pr-detail", repo, number] });
    });
}

/// Resolve, reopen, and reply on a review conversation.
///
/// All three invalidate the detail query, because all three change the
/// unresolved COUNT the header renders beside the thread list. Leaving it
/// stale would put "2 unresolved conversations" above a list showing one
/// -- the header contradicting the section beneath it.
///
/// The list queries are deliberately untouched: `unresolved_threads` is
/// on the list model too, but a poll refreshes it within the minute and
/// invalidating a 6-second query for a number nobody is looking at is the
/// cost #328 measured and rejected.
///
/// AWAITED, not `void`-ed. A fire-and-forget invalidation settles the
/// promise immediately, so the button cleared its busy state before the
/// data it depends on existed -- the same defect as #377, which these
/// three inherited by being written one commit before that fix. The
/// backend now verifies each of these mutations landed, so refetching
/// here is confirming a known-good result rather than hoping.
export function useResolveThread() {
  const qc = useQueryClient();
  return (threadId: string, repo: string, number: number) =>
    resolveThread(threadId, repo, number).then(async () => {
      await qc.refetchQueries({ queryKey: ["pr-detail", repo, number] });
    });
}

export function useUnresolveThread() {
  const qc = useQueryClient();
  return (threadId: string, repo: string, number: number) =>
    unresolveThread(threadId, repo, number).then(async () => {
      await qc.refetchQueries({ queryKey: ["pr-detail", repo, number] });
    });
}

export function useReplyToThread() {
  const qc = useQueryClient();
  return (threadId: string, repo: string, number: number, body: string) =>
    replyToThread(threadId, repo, number, body).then(async () => {
      await qc.refetchQueries({ queryKey: ["pr-detail", repo, number] });
    });
}

/// Regenerable build output under the configured scan roots.
///
/// Discovery only. Sizes come from `useArtifactSizes`, because the two
/// passes differ by three orders of magnitude and blocking the list on
/// the slow one would leave the view empty for a minute -- the exact
/// complaint that shaped the worktree page.
/// How far a scan has got, for the page that would otherwise show an
/// unqualified spinner (#1151).
export interface ScanProgress {
  roots_done: number;
  roots_total: number;
  found: number;
}

/// Progress through the project-directory walk.
///
/// `visited` rather than a percentage: the walk discovers the tree as
/// it goes and has no denominator, and a fabricated percentage that
/// sticks at 90% is worse than an honest rising count.
export interface WalkProgress {
  found: number;
  visited: number;
  max_dirs: number;
}

/// A root the scan could not read.
export interface FailedRoot {
  root: string;
  why: string;
}

/// The latest progress event of a kind, or undefined before the first.
///
/// NOT coalesced, and it does not need to be: progress is a single
/// latest value, so `setState` with the newest payload is already one
/// render per event -- and the Rust side emits one per root (artifacts)
/// or one per 200 directories (venvs) precisely so there is no burst to
/// absorb. `useStreamingSizes` coalesces because it accumulates ~295
/// distinct entries; this replaces one.
///
/// `undefined` means no event has arrived yet, which the caller must
/// render as "starting" rather than as zero progress -- a "0 of 0"
/// reads as a scan that found nothing to do.
function useLatestEvent<T>(event: string, enabled: boolean): T | undefined {
  const [latest, setLatest] = useState<T | undefined>(undefined);
  useEffect(() => {
    if (!enabled) return;
    let cancelled = false;
    let unlisten: UnlistenFn | undefined;
    listen<T>(event, (e) => {
      if (!cancelled) setLatest(e.payload);
    }).then(
      (fn) => {
        if (cancelled) safeUnlisten(fn);
        else unlisten = fn;
      },
      () => {},
    );
    return () => {
      cancelled = true;
      safeUnlisten(unlisten);
    };
  }, [event, enabled]);
  // Gated on `enabled` at READ time rather than cleared in the effect.
  //
  // Clearing would be a synchronous `setState` in an effect, which is a
  // cascading render. This rules out the same thing -- a figure from
  // the previous scan shown against the next one -- for free, because a
  // disabled hook returns nothing whatever is left in state.
  //
  // An `enabled`-tagged payload was tried and removed: the tag is
  // written inside an effect that has already returned early when
  // disabled, so it is always `true` and the comparison can never fail.
  return enabled ? latest : undefined;
}

/// How far the artifact scan has got (#1151).
export function useArtifactScanProgress(enabled: boolean) {
  return useLatestEvent<ScanProgress>("artifact-scan-progress", enabled);
}

/// Roots the artifact scan could not read.
///
/// Separate from the progress, because they answer different questions
/// and only one of them stops being true when the scan finishes: the
/// progress is transient, and "we could not read /Volumes/code" is a
/// fact about the result the user is now looking at.
export function useArtifactScanFailures(enabled: boolean) {
  const query = useQuery({ queryKey: ["artifacts"], queryFn: SCAN_ARTIFACTS_FN, enabled: false });
  return enabled ? query.data?.failed_roots : undefined;
}

/// How far the virtualenv directory walk has got (#1151).
export function useVenvWalkProgress(enabled: boolean) {
  return useLatestEvent<WalkProgress>("venv-walk-progress", enabled);
}

/// A stored scan for the cold start, parsed, or undefined (#1152).
///
/// # Why this is a separate query rather than `initialData`
///
/// `initialData` would make the live query look SETTLED -- `isLoading`
/// false, `dataUpdatedAt` set -- so the page could not tell a cached
/// result from a fresh one, which is exactly the conflation #742
/// records. Kept apart, the caller has both and can label which it is
/// showing.
///
/// Reading is cheap (one indexed row and a `JSON.parse`) and happens
/// once: `staleTime: Infinity`, because the cache only changes when a
/// scan writes it, and the scan's own query is what the page then
/// switches to.
///
/// A parse failure yields `undefined`, not a throw: a corrupt cache row
/// must cost the cold-start paint and nothing else.
///
/// # The key carries the scope the backend keys on (#1962)
///
/// `read_cached_scan` looks the row up by kind AND by the sorted root
/// set -- plus the discovery exclusions, for worktrees and artifacts. Keyed by kind
/// alone, this side held one answer per kind for the whole session, so
/// after a directory change the Artifacts page went on painting the
/// previous folders' scan, with its age, because `staleTime: Infinity`
/// never asked again. With the scope in the key, a new root set is a
/// new entry: an answer read under the old roots cannot be served under
/// the new ones, whatever invalidation does or does not run.
///
/// Not read until the scope is known. Reading without it would cache
/// whatever the backend's current scope is under a key that names none.
export function useCachedScan<T>(kind: ScanKind, enabled: boolean) {
  const dirs = useQuery({ queryKey: ["worktree-dirs"], queryFn: getWorktreeDirs, staleTime: Infinity, enabled });
  const scoped = kind === "worktrees" || kind === "artifacts";
  const exclusions = useQuery({
    queryKey: ["discovery-exclusions"],
    queryFn: getDiscoveryExclusions,
    staleTime: Infinity,
    enabled: enabled && scoped,
  });
  const scope = cachedScanScope(dirs.data, scoped ? exclusions.data : []);
  const query = useQuery({
    queryKey: ["cached-scan", kind, scope],
    queryFn: () => readCachedScan(kind), // No `signal`: an unmount must not discard a finished read (#1944, #1974).
    enabled: enabled && scope !== null,
    staleTime: Infinity,
    // A cache miss is the answer, not a failure to retry three times.
    retry: false,
  });
  const raw = query.data;
  if (!raw) return undefined;
  try {
    return {
      data: JSON.parse(raw.payload) as T,
      ageSecs: raw.age_secs,
      stale: raw.stale,
    };
  } catch {
    return undefined;
  }
}

/// What `read_cached_scan` keys a row on, as a query-key part, or
/// `null` while either half is unknown -- including an answer that is not
/// a list, which names no scope. Sorted, as the backend's `scan_key`
/// sorts, so reordering the directories is not a new entry.
function cachedScanScope(dirs: string[] | undefined, exclusions: string[] | undefined) {
  if (!Array.isArray(dirs) || !Array.isArray(exclusions)) return null;
  return { roots: [...dirs].sort(), exclusions: [...exclusions].sort() };
}

const diskRefreshes = new WeakMap<QueryClient, Map<string, Promise<unknown>>>();
function refreshDiskMeasurements<T>(qc: QueryClient, discovery: string, measurement: string, refresh: () => Promise<T>): Promise<T> {
  let running = diskRefreshes.get(qc);
  if (!running) { running = new Map(); diskRefreshes.set(qc, running); }
  const existing = running.get(discovery);
  if (existing) return existing as Promise<T>;
  const task: Promise<T> = Promise.resolve().then(async () => {
    await Promise.all([qc.cancelQueries({ queryKey: [discovery] }), qc.cancelQueries({ queryKey: [measurement] })]);
    await qc.invalidateQueries({ queryKey: [measurement], refetchType: "none" });
    const result = await refresh();
    if (running.get(discovery) === task) await qc.refetchQueries({ queryKey: [measurement], type: "active" }, { cancelRefetch: false });
    return result;
  });
  running.set(discovery, task);
  void task.finally(() => { if (running.get(discovery) === task) running.delete(discovery); }).catch(() => {});
  return task;
}

export function useArtifacts(enabled: boolean) {
  const qc = useQueryClient();
  const query = useQuery({
    queryKey: ["artifacts"],
    // `signal` is deliberately NOT read (#1974), for `useWorktrees`'
    // reason (#1944): reading it makes the last observer's unmount
    // cancel the query and revert it, but this walk cannot be aborted,
    // so it ran to the end and its finished answer was thrown away.
    // `refreshDiskMeasurements` and a root change still cancel it
    // explicitly; `cancelQueries` rejects the in-flight fetch either way.
    queryFn: () => SCAN_ARTIFACTS_FN(),
    enabled,
    // The set changes when someone builds or clones, not on a timer.
    staleTime: 60 * 1000,
    // `retry: false`, against the default `retry: 3` (#846).
    //
    // This is a filesystem walk, not a network call. The default turned
    // one rejection into FOUR sequential walks of the whole code tree --
    // measured at ~1.5s for 178 directories on a 221 GB tree, longer on
    // a cold cache -- and then `ArtifactsPage` reported "No build output
    // found in the scanned directories": a clean machine, after silently
    // trying three times to look at a dirty one. `useWorktreeSizes`
    // records the same reasoning for the same class of query.
    //
    // Acceptable only because the page now has an explicit retry, which
    // is the rule `useStatsBoard` states.
    retry: false,
    // An in-session revisit must not re-walk the tree (#1152). The
    // default `gcTime` is five minutes, so leaving the page and coming
    // back after lunch discarded the result and paid the whole scan
    // again -- on a query measured in tens of seconds.
    //
    // Set HERE rather than as a `QueryClient` default: raising it
    // globally would keep every cheap query's payload alive for an
    // hour to fix three expensive ones, and `hooks.ts` already reserves
    // `gcTime: Infinity` for a few-KB PR detail rather than applying it
    // broadly.
    gcTime: 60 * 60 * 1000,
  });
  return { ...query, data: query.data?.artifacts, refetch: (...args: Parameters<typeof query.refetch>) => refreshDiskMeasurements(qc, "artifacts", "artifact-sizes", () => query.refetch(...args)) };
}

/// Sizes for artifact directories, measured in per-repository batches.
///
/// Batched by repo rather than one query for everything, so the page
/// fills in progressively instead of staying blank until the slowest
/// directory finishes. A 61 GB `target/` can take tens of seconds on its
/// own; the other 177 rows should not wait behind it.
///
/// `staleTime` is long for the same reason as the worktree equivalent: a
/// directory's size does not change unless its contents do.
type ArtifactMeasurement = [string, number | null, number | null, boolean?, number?];

// Membership belongs in the key so an obsolete response cannot replace a new
// scope. Reuse only fresh, non-invalidated measurements from sibling keys.
function retainedMeasurements<T>(
  qc: QueryClient,
  prefix: string[],
  entries: (data: T) => [string, unknown][],
  allowStale = false,
) {
  const retained = new Map<string, unknown>();
  const queries = qc
    .getQueryCache()
    .findAll({ queryKey: prefix })
    .filter(
      (q) =>
        q.state.data !== undefined &&
        (allowStale || (!q.state.isInvalidated && Date.now() - q.state.dataUpdatedAt < 5 * 60 * 1000)),
    )
    .sort((a, b) => a.state.dataUpdatedAt - b.state.dataUpdatedAt);
  for (const query of queries) {
    for (const [path, value] of entries(query.state.data as T))
      retained.set(path, value);
  }
  return retained;
}

function artifactMeasurements(qc: QueryClient, repo: string, allowStale = false) {
  const rows = new Map<string, ArtifactMeasurement>();
  for (const query of qc.getQueryCache().findAll({ queryKey: ["artifact-sizes", repo] })) {
    if (!allowStale && query.state.isInvalidated) continue;
    for (const row of (query.state.data as ArtifactMeasurement[] | undefined) ?? []) {
      const measuredAt = row[4] ?? query.state.dataUpdatedAt;
      if (!allowStale && (row[1] === null || row[3] || Date.now() - measuredAt >= 5 * 60 * 1000)) continue;
      if ((rows.get(row[0])?.[4] ?? -1) <= measuredAt) rows.set(row[0], [row[0], row[1], row[2], row[3], measuredAt]);
    }
  }
  return rows;
}

export function useArtifactSizes(artifacts: Artifact[], enabled: boolean) {
  const qc = useQueryClient();
  const groups = useMemo(() => {
    const byRepo = new Map<string, string[]>();
    for (const a of artifacts) {
      const list = byRepo.get(a.repo_path) ?? [];
      list.push(a.path);
      byRepo.set(a.repo_path, list);
    }
    return [...byRepo.entries()].sort(([a], [b]) => a.localeCompare(b));
  }, [artifacts]);
  return useQueries({
    queries: groups.map(([repo, members], i) => {
      const paths = [...new Set(members)].sort();
      const key = ["artifact-sizes", repo, paths];
      const retained = () => artifactMeasurements(qc, repo);
      const warm = () => { const cached = retained(); return paths.flatMap((path) => cached.has(path) ? [cached.get(path)!] : []); };
      return {
        queryKey: key,
        initialData: () => {
          const rows = warm();
          return rows.length === paths.length ? rows : undefined;
        },
        initialDataUpdatedAt: () => Math.min(...warm().map((row) => row[4] ?? Date.now())),
        placeholderData: warm,
        // No `signal` (#1974): these measurements are paid for once the
        // call returns, and reading it made an unmount drop them.
        queryFn: async () => {
          const refresh = qc.getQueryState(key)?.isInvalidated;
          const previous = artifactMeasurements(qc, repo, true);
          const kept = refresh ? new Map<string, unknown>() : retained();
          const missing = paths.filter((path) => !kept.has(path));
          const measured = missing.length
            ? await timeCall(`size_artifacts[#${i}] n=${missing.length}`, () =>
                sizeArtifactsReport(missing),
              )
            : [];
          for (const row of measured) {
            const before = previous.get(row[0]) as ArtifactMeasurement | undefined;
            kept.set(row[0], row[1] === null && before?.[1] != null ? [row[0], before[1], null, true, before[4]] : [row[0], row[1], row[2], false, Date.now()]);
          }
          return paths.flatMap((path) => {
            const row = kept.get(path) as ArtifactMeasurement | undefined;
            return row ? [row] : [];
          });
        },
        enabled,
        staleTime: 5 * 60 * 1000,
        retry: false,
      };
    }),
    // `combine` with a stable identity, so the maps are rebuilt only when a
    // measurement changes. Built in the render body they were new on every
    // render, and the page's sort over them never hit its memo (#2144).
    combine: useCallback((results: UseQueryResult<ArtifactMeasurement[]>[]) => {
      const sizes = new Map<string, number>();
      const ages = new Map<string, number>();
      for (const [index, result] of results.entries()) {
        const [repo, paths] = groups[index];
        const retained = artifactMeasurements(qc, repo, true);
        const rows = result.data ?? paths.flatMap((path) => retained.has(path) ? [retained.get(path)!] : []);
        for (const [path, bytes, age] of rows) {
          if (bytes !== null) sizes.set(path, bytes);
          if (age !== null) ages.set(path, age);
        }
      }
      return {
        sizes,
        ages,
        /// How many repositories have not answered yet -- the number that
        /// makes a partially-filled page legible rather than broken.
        pending: results.filter((r) => r.isFetching).length,
        total: results.length,
        /// How many batches FAILED outright (#956).
        ///
        /// Counted separately from `pending`, because a failed batch leaves
        /// `pending` and never comes back: a caller that only watches
        /// `pending` sees the number fall to zero and concludes everything was
        /// measured. #769 is the shape of that mistake -- silence read as
        /// success. Copied from `useAllWorktreeSizes`, whose comment has said
        /// exactly this for longer than this hook has been wrong.
        ///
        /// `size_artifacts` genuinely rejects: it `map_err`s a semaphore
        /// acquire and then runs inside `spawn_blocking`, whose join can fail.
        /// With `retry: false` reasoning nearby, one rejection is final.
        failed: results.filter((r) => r.isError || r.data?.some(([, bytes, , incomplete]) => bytes === null || incomplete)).length,
      };
    }, [groups, qc]),
  });
}

/// Remove artifact directories.
///
/// Invalidates the scan AND the sizes: a removed directory must leave
/// the list, and a stale size row would otherwise keep counting bytes
/// that are no longer there.
export function useRemoveArtifacts() {
  const qc = useQueryClient();
  return async (paths: string[]) => {
    const out = await removeArtifacts(paths);
    // The SCAN is invalidated: a removed directory must leave the list.
    await qc.invalidateQueries({ queryKey: ["artifacts"] });
    // The SIZES are not.
    //
    // Invalidating them re-walked every group on the machine. Measured
    // on a real removal: 54 concurrent `size_artifacts` calls all
    // finishing around 17.8s, with groups of TWO directories taking
    // 17.6s -- contention, not measurement. The 20.4s "freeze" after a
    // deletion was this, not `remove_dir_all` and not rendering.
    //
    // A removal is the one operation whose effect on other rows is
    // known to be nil: the removed directories are gone and the rest
    // are untouched. So the removed entries are dropped from the cached
    // results and everything else stands. `useRemoveWorktrees` already
    // does exactly this.
    const gone = new Set(out.filter((o) => o.error === null).map((o) => o.path));
    if (gone.size > 0) {
      qc.setQueriesData<ArtifactMeasurement[]>(
        { queryKey: ["artifact-sizes"] },
        (old) => old?.filter(([path]) => !gone.has(path)),
      );
    }
    return out;
  };
}

/// Poetry virtualenvs, classified.
///
/// Discovery only. Sizes and idle times come from `useVenvSizes`,
/// because deciding staleness needs a full walk of each venv.
export function useVenvs(enabled: boolean) {
  const q = useQuery({
    queryKey: ["venvs"],
    queryFn: SCAN_VENVS_FN,
    enabled,
    // 30 MINUTES, not 60 seconds.
    //
    // A one-minute staleTime on a scan that takes 9-40 SECONDS means
    // the page spends most of its life re-measuring. Measured on a real
    // machine: rescans at 18:28, 18:31, 18:34, 18:37 -- each 9-40s of
    // scan followed by up to 73s of sizing, so the list never settled
    // and sizes never appeared to populate.
    //
    // Virtualenvs do not appear and disappear on a one-minute cadence.
    // The manual refresh and the post-removal invalidation are what
    // update this promptly; the timer only needs to catch drift.
    staleTime: 30 * 60 * 1000,
    // A background refetch mid-session restarts the whole cycle for no
    // benefit -- the data is minutes old at worst.
    refetchOnWindowFocus: false,
    // `retry: false`, and the pairing with an explicit retry is what
    // makes that acceptable (#846).
    //
    // The two settings above are correct for DATA and were a trap for a
    // FAILURE: `staleTime: 30 * 60 * 1000` with `refetchOnWindowFocus:
    // false` meant a rejected scan sat there for half an hour with
    // nothing re-running it and nothing offering to. `VenvSection` read
    // only `isLoading`, so the whole section -- its orphan count, its
    // bulk-remove button -- silently ceased to exist for thirty minutes
    // on a machine that might hold 78 removable virtualenvs.
    //
    // The default `retry: 3` made it worse, not better: three silent
    // re-runs of a scan measured at 26 SECONDS (walking 28,144
    // directories) is over a minute of looking broken before the section
    // vanishes. `hooks.ts` states the governing rule on `useStatsBoard`
    // -- `retry: false` is acceptable "because the view has an explicit
    // retry that tells the user it is trying again" -- and the section
    // now renders `QueryError` with exactly that.
    retry: false,
    // An in-session revisit must not re-walk the tree (#1152). The
    // default `gcTime` is five minutes, so leaving the page and coming
    // back after lunch discarded the result and paid the whole scan
    // again -- on a query measured in tens of seconds.
    //
    // Set HERE rather than as a `QueryClient` default: raising it
    // globally would keep every cheap query's payload alive for an
    // hour to fix three expensive ones, and `hooks.ts` already reserves
    // `gcTime: Infinity` for a few-KB PR detail rather than applying it
    // broadly.
    gcTime: 60 * 60 * 1000,
  });
  // The previous scan, for the cold start (#1975, `useWorktrees`' #1950
  // shape). `scan_venvs` saves every result and nothing read it back, so
  // a 9-40 s walk started from "Looking for…" on every launch. Read only
  // while the live scan is in flight, and kept BESIDE `data`, never in
  // it: `VenvSection` tells pending from "none found" by `data`, and a
  // saved row must never reach the remove path.
  const cached = useCachedScan<Venv[]>("venvs", q.isLoading);
  return {
    ...q,
    /// The last stored scan and its age, while the live one is pending
    /// and only then. Read-only by contract (`ArtifactsFromCache` states
    /// the rule): for painting, never for removal or a verdict.
    cached: q.isLoading ? cached : undefined,
  };
}

/// How many virtualenvs one sizing request measures.
///
/// Small enough that a stalled entry holds up few others, large enough
/// that the IPC round trips do not dominate. Four matches the backend's
/// concurrency cap, so a chunk maps to one permit rather than queueing
/// against itself.
const VENV_CHUNK = 4;

/// Sizes and idle times for virtualenvs.
///
/// One batch rather than per-project groups: unlike artifacts, venvs are
/// individually small (under a gigabyte each on a real cache), so no
/// single one holds up the rest and the added query keys would only
/// fragment the cache.
export function useVenvSizes(venvs: Venv[], enabled: boolean) {
  const paths = venvs.map((v) => v.path);

  // CHUNKED, so results land progressively.
  //
  // This was one query over every virtualenv, which meant one silent
  // wait: measured on a real machine at up to 73 seconds with a single
  // boolean `measuring` and nothing on screen changing. Worse, one
  // unreadable path -- a network mount, a permission wall -- stalled
  // every other row behind it.
  //
  // Chunks rather than one query per venv: 13 separate IPC round trips
  // for 13 directories is its own cost, and the backend already logs
  // per-venv timings for the "which one is slow" question. Four is
  // small enough that a stalled chunk holds up at most three others.
  const chunks: string[][] = [];
  for (let i = 0; i < paths.length; i += VENV_CHUNK) {
    chunks.push(paths.slice(i, i + VENV_CHUNK));
  }

  const results = useQueries({
    queries: chunks.map((chunk, i) => ({
      // Keyed on the chunk's OWN paths, not its index. An index would
      // reuse a cache entry for a different set after a removal --
      // the same trap `artifact-sizes` hit with `paths.length`.
      queryKey: ["venv-sizes", ...chunk],
      queryFn: () => timeCall(`size_venvs[#${i}] n=${chunk.length}`, () => sizeVenvs(chunk)),
      enabled: enabled && chunk.length > 0,
      // Matched to the scan. Sizing walks every virtualenv, and a short
      // window meant it re-ran almost as often as it finished.
      staleTime: 30 * 60 * 1000,
      refetchOnWindowFocus: false,
    })),
  });

  const sizes = new Map<string, number>();
  const idle = new Map<string, number>();
  for (const r of results) {
    for (const [path, bytes, secs] of r.data ?? []) {
      sizes.set(path, bytes);
      if (secs !== null) idle.set(path, secs);
    }
  }
  return {
    sizes,
    idle,
    measuring: results.some((r) => r.isFetching),
    /// How many chunks have not answered yet, and how many there are.
    /// The pair is what makes a partially-filled page legible rather
    /// than looking stuck -- the same thing `useArtifactSizes` reports.
    pending: results.filter((r) => r.isFetching).length,
    total: results.length,
    /// How many chunks FAILED outright (#956).
    ///
    /// The same field, for the same reason, as `useArtifactSizes` and
    /// `useAllWorktreeSizes`: a rejected chunk is neither fetching nor
    /// holding data, so it contributes nothing to `pending` and `pending`
    /// reaches 0 with measurements missing. A caller reading `pending ===
    /// 0` as "fully measured" then puts an understated byte count on a
    /// Remove button.
    failed: results.filter((r) => r.isError).length,
  };
}

/// Remove virtualenvs, then refresh what is left.
export function useRemoveVenvs() {
  const qc = useQueryClient();
  return async (paths: string[]) => {
    const out = await removeVenvs(paths);
    await qc.invalidateQueries({ queryKey: ["venvs"] });
    await qc.invalidateQueries({ queryKey: ["venv-sizes"] });
    return out;
  };
}

/// Automatic cleanup preferences.
export function useCleanupPrefs() {
  const qc = useQueryClient();
  const { data } = useQuery({
    queryKey: ["cleanup-prefs"],
    queryFn: getCleanupPrefs,
    staleTime: Infinity,
  });
  return {
    prefs: data,
    set: async (prefs: CleanupPrefs) => {
      await setCleanupPrefs(prefs);
      await qc.invalidateQueries({ queryKey: ["cleanup-prefs"] });
    },
  };
}

/// The cleanup ledger, and a way to run a pass now.
///
/// Running it on demand is the whole of Phase 1's value: the user turns
/// the feature on, clicks once, and reads what it WOULD have removed on
/// their own machine -- rather than being asked to trust a rule they
/// have never seen applied.
export function useCleanupLog(enabled: boolean) {
  const qc = useQueryClient();
  const { data = [], isLoading, isError, refetch } = useQuery({
    queryKey: ["cleanup-log"],
    queryFn: cleanupLog,
    enabled,
    staleTime: 30_000,
    // Paired with the explicit retry the component now renders, the way
    // #846 paired them on `useArtifacts`, `useVenvs` and `useClaudeMd`:
    // a silent background retry makes a failure look like a slow load.
    retry: false,
  });
  return {
    entries: data,
    isLoading,
    // `isError` and `refetch` are RETURNED since #854. Without them the
    // component could not comply however it was written -- the hook is
    // the whole reason this surface was not fixable by #846, which
    // changed four components and no hooks' return shapes. An audit
    // ledger that reads "No reports yet" because the read FAILED is the
    // sharpest form of this bug: the component's own purpose is turning
    // "trust this predicate" into "I have read this list".
    isError,
    refetch,
    run: async () => {
      const out = await previewCleanup();
      await qc.invalidateQueries({ queryKey: ["cleanup-log"] });
      return out;
    },
  };
}

/// Outdated packages for one repository.
///
/// `enabled` gates it on a repo actually being selected, and it never
/// runs on a timer: these commands hit registries and take seconds.
export function usePackages(repoPath: string | undefined) {
  return useQuery({
    queryKey: ["packages", repoPath],
    queryFn: () => checkPackages(repoPath as string),
    enabled: Boolean(repoPath),
    // Long, because the answer changes when a registry publishes, not
    // when the user clicks around. Refetching costs seconds and network.
    staleTime: 10 * 60 * 1000,
  });
}


/// Every scope a session loads, not only the repository (#1131).
///
/// Replaces `useClaudeMd` rather than sitting beside it: two queries
/// reading the same repository would let the per-file list and the
/// combined total disagree about the scan they describe, which is the
/// disagreement this page exists to prevent.
export function useClaudeMdEffective(repoPath: string | undefined) {
  return useQuery({
    queryKey: ["claude-md-effective", repoPath],
    queryFn: () => claudeMdEffective(repoPath as string),
    enabled: Boolean(repoPath),
    staleTime: 30_000,
    retry: false,
  });
}

/// Advice about a repository's CLAUDE.md files, and where the answer
/// came from.
///
/// `enabled` is whether the panel is open: fetched only then, so the
/// page's file list and content pane never wait on the producers. A
/// closed panel shows no state at all, which is different from a query
/// that was asked and failed.
///
/// `mode` is in the query key since #1293. A `"fresh"` read and a
/// `"cached"` read of the same repository are different questions with
/// different answers -- one runs the producers, one may serve the store
/// -- and sharing a key would let a cached result satisfy a caller that
/// asked for a run. The default stays `"cached"`, which is what opening
/// the panel wants.
export function useClaudeMdAdvice(
  repoPath: string | undefined,
  enabled: boolean,
  mode: ClaudeMdAdviceMode = "cached",
) {
  return useQuery({
    queryKey: ["claude-md-advice", repoPath, mode],
    queryFn: () => claudeMdAdvice(repoPath as string, mode),
    enabled: Boolean(repoPath) && enabled,
    staleTime: 30_000,
    retry: false,
  });
}

/// The text of one file.
///
/// Fetched separately from the scan: holding every file's contents to
/// display one is a lot of bytes across the bridge for nothing.
///
/// `retry: false` and an explicit retry in the pane (#846). A file
/// renamed or deleted between the scan and the click -- a real
/// possibility at `staleTime: 30_000` -- is a settled refusal, not a
/// flaky call, so three silent re-reads only delay saying so. The pane
/// used to render NOTHING on a rejection: `textLoading` false, `text`
/// undefined, both arms of its chain failing and the chain ending at
/// `null`.
export function useClaudeMdText(path: string | undefined) {
  return useQuery({
    queryKey: ["claude-md-text", path],
    queryFn: () => readClaudeMd(path as string),
    enabled: Boolean(path),
    staleTime: 30_000,
    retry: false,
  });
}

/// One directory level of a repository, from the git index (#1031).
///
/// Keyed on BOTH the repository and the path, so descending is a cache
/// miss for the new level rather than a refetch of the old one, and two
/// repositories that both have a `src/` never share an entry.
///
/// `retry: false`, and `useClaudeMdText`'s reason applies unchanged: a
/// directory removed between the scan and the click is a real possibility
/// -- ~100 sibling agent worktrees are created and destroyed continuously
/// on this machine -- and a settled refusal is not a flaky call, so three
/// silent re-reads only delay saying so. The page offers an explicit
/// retry instead, which is honest about being a second attempt (#1036).
///
/// A rejection is NOT an empty listing. `data` is left `undefined` on a
/// failure rather than defaulted to a tree with no entries, which is
/// #846 exactly: the four outcomes the page renders are distinguishable
/// only if this hook keeps them distinguishable.
export function useRepoTree(repoPath: string | undefined, path: string) {
  return useQuery({
    queryKey: ["repo-tree", repoPath, path],
    queryFn: () => repoTree(repoPath as string, path),
    enabled: Boolean(repoPath),
    staleTime: 30_000,
    retry: false,
  });
}

/// One file's bounded contents (#1033).
///
/// Fetched only when a file is selected, for `useClaudeMdText`'s reason:
/// holding every file's contents to display one is a lot of bytes across
/// the bridge for nothing -- and here the bridge may be the pairing
/// transport to a phone.
///
/// `retry: false` for the same reason as the listing above, and one more
/// of its own that is measured: the git index and the filesystem already
/// disagree today. Two tracked files in that corpus do not exist on disk,
/// both indexed symlinks whose targets are gone. A file in the listing
/// that cannot be read is a settled answer about that file, not a
/// transient one -- and it does NOT invalidate the listing, which is the
/// `PartialScanNotice` trade: one unreadable entry is not evidence the
/// other 650 are wrong.
export function useRepoFile(repoPath: string | undefined, path: string | undefined) {
  return useQuery({
    queryKey: ["repo-file", repoPath, path],
    queryFn: () => repoFile(repoPath as string, path as string),
    enabled: Boolean(repoPath) && Boolean(path),
    staleTime: 30_000,
    retry: false,
  });
}

/// How often the Claude Code view re-derives liveness.
///
/// Liveness is not stored (migration 11 has no `status` column), so the
/// ONLY way a row stops saying "running" is this poll. 10 seconds is the
/// same order as `useSystemHealth`'s and for the same reason: it is a
/// question about the machine right now, and the cost is one directory
/// read of a handful of files plus a scoped `sysinfo` refresh -- three
/// pids against 1,438 sessions on the real machine.
///
/// It also supplies `now` to the page without a clock read during render
/// (see `useClaudeSessions`).
const CLAUDE_POLL_MS = 10_000;

/// Every Claude Code session, with liveness derived on each poll (#917).
///
/// # Why it imports first, once
///
/// A fresh database has no `claude_session` rows at all, so the view
/// would open empty on a machine with 1,438 real sessions on disk. The
/// import is a full rescan measured at 1.4s for the real corpus and is
/// idempotent by construction (it upserts on `session_id`), so running
/// it once when this view first mounts is simpler and more correct than
/// any incremental scheme -- #914's own reasoning.
///
/// It is a SEPARATE query rather than part of the list's `queryFn` so
/// that its failure is separable: a rescan that could not read
/// `~/.claude/projects` must not take the stored list down with it, and
/// the list's own 10-second poll must not re-scan 1,438 transcripts
/// every tick. The import runs once per mount; the list polls.
///
/// `retry: false` on both: a permission error on `~/.claude` is a
/// settled refusal, not a flaky call, and three silent re-reads only
/// delay saying so (the rule #846 applied to `useClaudeMd`).
///
/// # `dataUpdatedAt` is the page's `now`
///
/// Returned so the page can pass it down rather than reading
/// `Date.now()` during render -- the purity rule `Sparkline` and
/// `HealthConditions` both state, and which `yarn lint` enforces. It
/// advances once per poll, which is also the honest edge for "how old is
/// this reading": the last moment we actually heard from the machine.
/// Resolve each row's interned liveness reason back into its sentence
/// (#985).
///
/// The inverse of the backend's `Reasons` table, and the ONE place the
/// wire shape is known: every consumer below this sees `Liveness` with
/// its `why`, unchanged from before the split.
///
/// # An index with no entry is `unknown`, and says so
///
/// It should be impossible -- the backend builds the table and the
/// indices in one pass -- so this arm is about what happens if it ever is
/// not. The alternatives were worse: `?? ""` would put an empty tooltip
/// under a confident "Not running", and `?? "not running"` would invent
/// grounds the app does not have. `unknown` with a reason naming the
/// failure is the honest reading, and it is the state the app already
/// renders as "Could not tell" (#846, #841 -- `unknown` must never be
/// shown as a shade of `dead`, because "not running" is what offers
/// Resume).
///
/// Exported for its test.
export function hydrateClaudeSessions(wire: WireClaudeSessionList): ClaudeSessionList {
  const why = (ix: number): string | null => wire.reasons[ix] ?? null;
  return {
    sessions: wire.sessions.map((s) => {
      let liveness: Liveness;
      if (s.liveness.state === "running") {
        liveness = { state: "running", pid: s.liveness.pid, status: s.liveness.status };
      } else {
        const reason = why(s.liveness.why);
        liveness =
          reason === null
            ? {
                state: "unknown",
                why: `the reason for this session's state did not arrive (index ${s.liveness.why} of ${wire.reasons.length})`,
              }
            : { state: s.liveness.state, why: reason };
        if (s.liveness.state === "unknown" && liveness.state === "unknown") {
          const evidence = hydratePossibleProcesses(s.liveness.possible_processes, wire.possible_process_groups);
          if (evidence) liveness.possible_processes = evidence;
        }
      }
      return {
        session_id: s.session_id,
        name: s.name,
        // #1133. Was missing from this copy, so the opening prompt never
        // reached the row; `?? null` because a cached list may predate it.
        opening_prompt: s.opening_prompt ?? null,
        cwd: s.cwd,
        git_branch: s.git_branch,
        last_activity_at: s.last_activity_at,
        liveness,
        cwd_state: s.cwd_state,
        kind: s.kind,
        subagents: s.subagents,
        // Carried through UNCHANGED, like every field but `liveness`.
        // This mapper is the one place a list field can silently vanish:
        // it is a field-by-field copy, so a new field that is not
        // mentioned here arrives on the wire, typechecks on both sides
        // and reaches no component. The row would then render no waiting
        // indicator on every session forever, which looks exactly like
        // "nothing is waiting" (#1067's own failure mode).
        waiting: s.waiting,
        context_pressure: s.context_pressure,
      };
    }),
    registry_failure: wire.registry_failure,
    registry_unreadable: wire.registry_unreadable,
    registry_unnamed: wire.registry_unnamed,
    // Carried, not dropped (#1485): a withheld opening prompt must read as
    // "turned off for this phone", not as a session that had none.
    ...(wire.masking ? { masking: wire.masking } : {}),
  };
}

/// What one SELECTED session knows that the list does not carry (#985).
///
/// # Keyed by id, and polled with the list
///
/// `CLAUDE_POLL_MS`, the same tick as the list, because the detail pane
/// shows a LIVENESS -- and liveness is derived per read, so a detail that
/// did not poll would keep saying "running" under a list that had already
/// stopped. That is the staleness the split had to avoid, moved from the
/// rows to the pane.
///
/// It is one row, so this costs about what one row of the old list cost:
/// the saving is that the other 1,473 no longer come with it.
///
/// `retry: false`, this feature's rule: a database that could not be read
/// is a settled refusal, and three silent re-reads only delay saying so.
///
/// A resolved `null` means the store has no such id -- a session deleted
/// between two polls -- which the caller renders differently from a
/// rejection (#846).
export function useClaudeSessionDetail(sessionId: string | null, enabled: boolean) {
  return useQuery<ClaudeSessionDetail | null>({
    queryKey: ["claude-session-detail", sessionId],
    queryFn: () => claudeSessionDetail(sessionId as string),
    enabled: enabled && sessionId !== null && sessionId !== "",
    refetchInterval: enabled && sessionId ? CLAUDE_POLL_MS : false,
    staleTime: CLAUDE_POLL_MS - 1_000,
    retry: false,
  });
}

/// Whether the document is visible, for the transcript follow (#1476):
/// hidden -- the window minimised, or the phone's app backgrounded --
/// stops the reads entirely. Absent `document` reads as visible.
function subscribeVisibility(onChange: () => void): () => void {
  document.addEventListener("visibilitychange", onChange);
  return () => document.removeEventListener("visibilitychange", onChange);
}
function documentVisible(): boolean {
  return typeof document === "undefined" || document.visibilityState !== "hidden";
}

/// What liveness says about whether a session is writing, as the follow
/// reads it (`transcriptFollow.ts`).
function followLive(liveness: Liveness): FollowLive {
  switch (liveness.state) {
    case "running":
      return "running";
    case "unknown":
      return "unknown";
    case "dead":
      return "not-running";
  }
}

/// One transcript, live, paged and bounded (#1476): the viewer's data.
///
/// Everything is argued in `src/lib/transcriptFollow.ts`: the newest
/// page first, older pages on `loadOlder`, live growth on an adaptive
/// cadence that stops while hidden, at most `MAX_RESIDENT` messages held,
/// and a rewrite answered by re-anchoring on the reader's message id.
/// This hook binds it to a path and to React.
///
/// Not react-query, deliberately: the transcript is the SUM of many
/// reads, joined by id, and the cursor each read continues from is an
/// input the next one needs, which a single react-query entry
/// cannot hold. Nothing else shares this cache.
///
/// `reveal` is the phone's Reveal (#1481, #1488): a separate follower,
/// so the masked one stays underneath and a refused reveal leaves the
/// masked text on screen. `enabled: false` pauses a follower and keeps
/// what it holds.
///
/// `sessionId` is the session whose MAIN transcript `path` is: a
/// `claude-session-activity` nudge for it reads at once (#1477), and a
/// nudge for any other session is ignored here. Omitted for a subagent's
/// transcript. Explicit child views opt into an expiring opaque watch;
/// ordinary polling remains the fallback whenever a nudge is lost.
export function useClaudeTranscriptLive(
  path: string | null,
  options: {
    liveness: Liveness;
    enabled?: boolean;
    reveal?: boolean;
    /// Open at this message, using its saved page cursor when available.
    openAt?: string | null;
    openAtCursor?: PageCursor | null;
    /// The session `path` belongs to, for its activity nudges (#1477).
    sessionId?: string | null;
    /// Explicit child view, paused when covered by a nested child.
    watchActivity?: boolean;
  },
) {
  const { liveness, enabled = true, reveal = false, openAt = null, openAtCursor = null, sessionId = null, watchActivity = false } = options;
  const measurementClient = useContext(QueryClientContext);
  const on = enabled && path !== null && path !== "";
  const key = `${reveal ? "reveal" : "masked"}:${path ?? ""}`;
  const make = () =>
    new TranscriptFollower(
      async (anchor, direction) => {
        const started = performance.now();
        const page = await claudeTranscriptPage(path as string, anchor, direction, null, reveal);
        observeTranscript(measurementClient,{phase:"page",rows:page.page.messages.length,elapsed_ms:Math.max(0,Math.round(performance.now()-started))});
        return page;
      },
      { openAt, openAtCursor, observe:value=>observeTranscript(measurementClient,value) },
    );
  // A follower belongs to ONE file: a cursor is an offset into it. A new
  // path is a new follower, swapped during render so the pane never
  // shows one transcript's messages under another's header.
  const [held, setHeld] = useState(() => ({ key, follower: make() }));
  let follower = held.follower;
  if (held.key !== key) {
    follower = make();
    setHeld({ key, follower });
  }

  const visible = useSyncExternalStore(subscribeVisibility, documentVisible, () => true);
  const live = followLive(liveness);
  useEffect(() => follower.setLive(live), [follower, live]);
  useEffect(() => {
    follower.setVisible(visible);
    // A backgrounded phone is where iOS reclaims memory first.
    if (!visible && IS_MOBILE_BUILD) follower.relievePressure();
  }, [follower, visible]);
  useEffect(() => {
    if (!on) return;
    follower.start();
    return () => follower.stop();
  }, [follower, on]);
  // Through the transport seam, so the phone hears it too.
  useEffect(() => {
    if (!on || sessionId === null || sessionId === "") return;
    let unlisten: UnlistenFn | undefined;
    let cancelled = false;
    listen<SessionActivity>(SESSION_ACTIVITY_EVENT, (e) => {
      // Another session's nudge is the list's news, not this pane's.
      if (e.payload.session_id !== sessionId) return;
      follower.nudge(e.payload.size);
    }).then(
      (fn) => {
        if (cancelled) safeUnlisten(fn);
        else unlisten = fn;
      },
      () => {},
    );
    return () => {
      cancelled = true;
      safeUnlisten(unlisten);
    };
  }, [follower, on, sessionId]);

  const snapshot = useSyncExternalStore(follower.subscribe, follower.getSnapshot);
  useTranscriptWatch(follower, path, on && visible && watchActivity && snapshot.messages !== undefined);
  const actions = useMemo(
    () => ({
      loadOlder: () => void follower.loadOlder(),
      loadNewer: () => void follower.loadNewer(),
      jumpToLatest: () => void follower.jumpToLatest(),
      refresh: () => follower.refresh(),
      setViewport: (first: string, last: string) => follower.setViewport(first, last),
      seek: (id: string, at: PageCursor | null) => follower.seek(id, at),
      seekPosition: (percent: number) => follower.seekPosition(percent),
      cursorFor: (id: string) => follower.cursorFor(id),
      loadOlderUntil: (wanted: (m: TranscriptMessage) => boolean) =>
        follower.loadOlderUntil(wanted),
    }),
    [follower],
  );
  return { ...snapshot, ...actions };
}

/// Find messages anywhere in one transcript (#1484): the turn outline
/// when `query` is `null`, otherwise the messages holding it.
///
/// Asked only while `enabled` -- the outline panel or the find box is
/// open -- because it streams the whole file. `retry: false`: a find
/// that failed is said, not silently re-run. Not polled: the outline of
/// a growing session is re-asked when the panel is reopened, and the
/// newest turns are in the follow's own pages meanwhile.
export function useClaudeTranscriptFind(
  path: string | null,
  query: string | null,
  options: { enabled: boolean; reveal?: boolean },
) {
  const { enabled, reveal = false } = options;
  return useQuery({
    queryKey: ["claude-transcript-find", path, query, reveal],
    queryFn: () => claudeTranscriptFind(path as string, query, null, reveal),
    enabled: enabled && path !== null && path !== "" && (query === null || query.trim() !== ""),
    staleTime: 0,
    gcTime: 60_000,
    retry: false,
  });
}

/// What `useClaudeTranscriptLive` returns: what a host passes down.
export type TranscriptLive = ReturnType<typeof useClaudeTranscriptLive>;

/// The desktop's content-free nudge that a running session's transcript
/// changed (#1477). `claude::activity` on the desktop; on the phone's
/// allowlist as well, so the phone hears it through the transport.
export const SESSION_ACTIVITY_EVENT = "claude-session-activity";

/// How long a nudge keeps a session "active now" in the list. Nudges come
/// about once a second while a session writes, so a few missed ones do
/// not flicker the badge, and a session that went quiet loses it soon.
export const ACTIVE_NOW_MS = 10_000;

/// The sessions the desktop saw writing in the last `ACTIVE_NOW_MS`
/// (#1477), for the list's "active now" badge.
///
/// Every nudge, for every session: the list is where other sessions'
/// nudges go -- they never read a transcript. Empty until a nudge
/// arrives, which is what a session that has not written looks like
/// too; the badge is only ever an addition to a row, never a claim that
/// an unbadged session is quiet, since a nudge can be lost.
///
/// Expiry is a timer per session, not a clock read at render, so a
/// repaint for any other reason cannot move a badge.
export function useSessionActivity(): ReadonlySet<string> {
  const [active, setActive] = useState<ReadonlySet<string>>(() => new Set());
  useEffect(() => {
    const timers = new Map<string, ReturnType<typeof setTimeout>>();
    let unlisten: UnlistenFn | undefined;
    let cancelled = false;
    listen<SessionActivity>(SESSION_ACTIVITY_EVENT, (e) => {
      const id = e.payload.session_id;
      const held = timers.get(id);
      if (held !== undefined) clearTimeout(held);
      timers.set(
        id,
        setTimeout(() => {
          timers.delete(id);
          setActive((prev) => {
            if (!prev.has(id)) return prev;
            const next = new Set(prev);
            next.delete(id);
            return next;
          });
        }, ACTIVE_NOW_MS),
      );
      setActive((prev) => (prev.has(id) ? prev : new Set(prev).add(id)));
    }).then(
      (fn) => {
        if (cancelled) safeUnlisten(fn);
        else unlisten = fn;
      },
      () => {},
    );
    return () => {
      cancelled = true;
      safeUnlisten(unlisten);
      for (const t of timers.values()) clearTimeout(t);
    };
  }, []);
  return active;
}

/// How long a pull request link lookup is trusted (#1557).
///
/// The link table is no longer written only by the import: the live pass
/// adds links written since, once a minute (`claude::linkscan`). So an
/// answer can move between imports, and caching it forever would keep a
/// just-opened PR unfound however often the table caught up. One minute,
/// the cadence of the pass that can change the answer. The query itself
/// is one indexed read of a table of about a thousand rows.
const PR_LINKS_STALE_MS = 60_000;

/// The one lookup the search box and the PR detail panel share (#1557).
///
/// Same key, same function, same freshness -- so whichever asks first
/// warms the other, and a Rescan's invalidation reaches both.
function prLinksByNumber(number: number, enabled: boolean) {
  return {
    queryKey: ["claude-sessions-for-pr-number", number] as const,
    queryFn: () => claudeSessionsForPrNumber(number),
    enabled: enabled && number > 0,
    staleTime: PR_LINKS_STALE_MS,
    // A machine with no imported transcripts answers with an empty
    // list, not an error. Retrying an empty answer three times delays
    // saying so.
    retry: false,
  };
}

/// What the PR detail panel's lookup found (#1211, #1557).
///
/// The same four states as `PrQueryState`, for the same reason: a failed
/// lookup has said nothing about who wrote the PR, and must never be
/// worded as "no session".
export type PrSessionsState =
  | { state: "off" }
  | { state: "loading" }
  | { state: "done"; links: ClaudePrLink[]; elsewhere: ClaudePrLink[] }
  | { state: "failed"; error: string };

/// The Claude sessions that produced this pull request (#1211).
///
/// The reverse of `SessionDetail.pull_requests`, and the more useful
/// direction: a PR fails CI, and the transcript of the session that
/// wrote it is one click away rather than a search through 1,453 rows
/// whose titles collide -- `preview.rs` measures 286 of 1,438 sessions
/// sharing a title with another.
///
/// # By number, then matched (#1557)
///
/// It asked `claude_sessions_for_pr` for exactly `owner/repo`, and a
/// link records the repository as it was named when the PR was opened.
/// So a PR shown under a transferred repository's NEW owner found none
/// of the links written before the transfer. It now asks by number and
/// picks the answer with `matchPrLinks`, exactly as the search does:
/// the same repository compared case-insensitively, and the same name
/// under another owner returned apart as `elsewhere`, for the panel to
/// state as a fact rather than list as a match.
///
/// # Re-asked while it has no answer
///
/// A PR opened a minute ago is exactly the one whose link the live pass
/// may not have read yet. While the panel has no session for its PR it
/// re-asks on the pass's cadence; once it has one it stops, because a
/// session that produced a PR does not stop having produced it.
///
/// `enabled` because this is a secondary panel on a detail view that
/// already fetches the PR itself -- a closed detail should not pay for
/// it.
export function useClaudeSessionsForPr(
  repo: string,
  number: number,
  enabled: boolean,
): PrSessionsState {
  const on = enabled && repo !== "" && number > 0;
  const query: PrQuery = { repo, number };
  const lookup = useQuery<ClaudePrLink[]>({
    ...prLinksByNumber(number, on),
    refetchInterval: (q) =>
      q.state.data !== undefined && matchPrLinks(q.state.data, query).links.length > 0
        ? false
        : PR_LINKS_STALE_MS,
  });
  if (!on) return { state: "off" };
  if (lookup.isError) return { state: "failed", error: prLookupError(lookup.error) };
  if (lookup.data === undefined) return { state: "loading" };
  return { state: "done", ...matchPrLinks(lookup.data, query) };
}

/// What a PR-shaped search query resolved to (#1280, #1545).
///
/// An absence has to say which absence it is (#846, #1044):
///
/// | state | what happened |
/// |---|---|
/// | `"off"` | the query is not a pull request reference -- nothing was asked |
/// | `"loading"` | the lookup is in flight |
/// | `"done"` | the lookup answered; `links` may be empty, which is a real answer |
/// | `"failed"` | the lookup rejected -- nothing is known about who wrote the PR |
///
/// `"done"` with an empty `links` is the finding "no session recorded
/// for this PR". `"failed"` is NOT that, and the caller must never word
/// them alike -- a database that could not be read has said nothing
/// about who wrote the PR.
///
/// There was an `"unresolved"` state until #1545: a bare `#1234` whose
/// repository the tracked OPEN pull requests could not name, for which
/// no lookup ran. The lookup is now by number alone, so every reference
/// is asked about and the "we never asked" case no longer exists.
///
/// `elsewhere` is `matchPrLinks`'s: links for the same repository name
/// under another owner, when a qualified query matched nothing. They are
/// NOT in `links` and the list does not show them.
export type PrQueryState =
  | { state: "off" }
  | { state: "loading"; ref: string }
  | { state: "done"; ref: string; links: ClaudePrLink[]; elsewhere: ClaudePrLink[] }
  | { state: "failed"; ref: string; error: string };

/// How long the search box rests before a PR reference reaches the
/// backend (#1280).
///
/// Typing `owner/repo#1234` passes through fifteen prefixes, four of
/// which parse as a reference (`owner/repo#1`, `#12`, ...). Firing on
/// each would be four command round trips for one query the user was
/// midway through typing. 250 ms is below the threshold where a pause
/// reads as lag and above a fast typist's inter-key gap.
const PR_QUERY_DEBOUNCE_MS = 250;

/// The reason a lookup rejected, as prose.
///
/// Tauri surfaces a Rust `Err(String)` as a rejected promise carrying
/// the bare string, while a transport failure rejects with an `Error` --
/// the same two shapes `QueryError`'s own `errorMessage` normalises.
/// Duplicated as four lines here rather than imported, because
/// `hooks.ts` pulling in a component module to format a string would
/// make every consumer of the API layer depend on the view layer.
///
/// Never empty: a failure with no message still has to render as a
/// failure, and "" would make the caller's arm read as a success.
function prLookupError(err: unknown): string {
  if (typeof err === "string" && err !== "") return err;
  if (err instanceof Error && err.message !== "") return err.message;
  return "the lookup rejected without saying why";
}

/// Resolve a search query to the sessions that produced the PR it names.
///
/// # Why this is debounced and the text filter is not
///
/// The text filter is a pass over an array already in memory, which
/// `useMatchedSessions` runs through `useDeferredValue` precisely so no
/// keystroke is dropped. This is a command round trip to SQLite, so the
/// same treatment would be wrong: a deferred value still fires for every
/// character, it merely fires late.
///
/// # Why the parse comes before the debounce
///
/// So that ordinary prose costs nothing at all. `parsePrQuery` rejects
/// "notarization" synchronously, which is the overwhelming majority of
/// what is typed here, and only a query that really names a pull request
/// ever starts a timer.
export function useClaudeSessionsForPrQuery(query: string, enabled: boolean): PrQueryState {
  const parsed = useMemo(() => parsePrQuery(query), [query]);
  // The parse RESULT is debounced, not the raw text. Two prefixes that
  // parse to the same reference -- which cannot happen for a number, but
  // can when trailing whitespace is typed -- settle without restarting
  // the timer, and a query that stops being a reference clears it.
  const key = parsed === null ? "" : `${parsed.repo ?? ""}#${parsed.number}`;
  // `""` on mount rather than `key`, so a component that mounts with a
  // reference already in the box -- a restored search, or a remount
  // while the user was mid-query -- still waits out the debounce
  // instead of firing on its first render.
  const [settled, setSettled] = useState("");
  useEffect(() => {
    if (key === settled) return;
    const t = setTimeout(() => setSettled(key), PR_QUERY_DEBOUNCE_MS);
    return () => clearTimeout(t);
    // `settled` IS a dependency (#1965; it was suppressed). The re-run it
    // causes when the timer lands schedules nothing: the timer only ever
    // lands with `settled` set to the current `key` -- a key change
    // clears the old timer first -- so the guard above returns.
  }, [key, settled]);

  const ref = settled === key ? key : "";
  const live = ref === "" ? null : parsed;

  // By NUMBER alone (#1545), for every form of reference. The link table
  // is itself the list of repositories that can answer, so a bare
  // `#1234` needs no repository resolved first -- and a qualified one is
  // matched case-insensitively in `matchPrLinks` rather than by an exact
  // `repo = ?` that missed `Acme/API` against `acme/api`.
  const number = live?.number ?? 0;
  // Shared with the PR detail panel (#1557): one key, one answer per
  // number, whichever asks first.
  const lookup = useQuery<ClaudePrLink[]>(prLinksByNumber(number, enabled && live !== null));

  // Derived during render rather than stored, so there is no effect
  // writing state and no frame where the two disagree.
  //
  // Memoised on what it is derived from (#2144): a fresh object each render
  // re-ran the page's filter over every session, on every scroll event.
  const { isError, error, data } = lookup;
  return useMemo((): PrQueryState => {
    // Disabled is "off", not "loading": nothing was asked, and a lookup
    // that will never run must not render as one in flight (#1042).
    if (live === null || !enabled) return { state: "off" };
    if (isError) return { state: "failed", ref, error: prLookupError(error) };
    if (data === undefined) return { state: "loading", ref };
    return { state: "done", ref, ...matchPrLinks(data, live) };
  }, [live, enabled, ref, isError, error, data]);
}

export function useClaudeSessions(enabled: boolean) {
  const list = useQuery<ClaudeSessionList>({
    queryKey: ["claude-sessions"],
    // Hydrated HERE, in the `queryFn`, so the interning is a transport
    // detail with one boundary. Everything downstream -- the search, the
    // chips, the badges, the tests -- sees `Liveness` with its sentence,
    // exactly as it did before #985.
    queryFn: async () => hydrateClaudeSessions(await claudeSessions()),
    enabled,
    refetchInterval: enabled ? CLAUDE_POLL_MS : false,
    staleTime: CLAUDE_POLL_MS - 1_000,
    retry: false,
  });

  // The one-shot import. `staleTime: Infinity` so it does not re-run on
  // a remount within the session; the "Rescan" button fetches it
  // explicitly when the user wants a fresh read of disk.
  const imported = useQuery<ClaudeImported>({
    queryKey: ["claude-import"],
    queryFn: () => claudeImportTranscripts(false),
    enabled,
    staleTime: Infinity,
    retry: false,
  });

  const qc = useQueryClient();
  const rescanInFlight = useRef<Promise<void> | null>(null);
  return {
    list,
    imported,
    /// `now`, resolved once per poll rather than per render.
    now: list.dataUpdatedAt,
    cancelPopulation: async () => {
      await claudeCancelPopulation();
      await Promise.all([
        qc.invalidateQueries({ queryKey: ["claude-usage-profile"] }),
        qc.invalidateQueries({ queryKey: ["claude-index-coverage"] }),
      ]);
    },
    /// Re-read `~/.claude/projects` and then the list. Both, in that
    /// order: a rescan that did not refresh the list would leave the
    /// user looking at the rows from before it.
    rescan: () => {
      if (rescanInFlight.current) return rescanInFlight.current;
      const scan = (async () => {
        await qc.cancelQueries({ queryKey: ["claude-import"] });
        try {
          // Use the same query lifecycle so the page observes pending/error
          // while retaining the last receipt and the independently stored list.
          await qc.fetchQuery({
            queryKey: ["claude-import"],
            queryFn: () => claudeImportTranscripts(true),
            staleTime: 0,
            retry: false,
          });
        } catch {
          // The query error is rendered by Banners; event handlers need not
          // rethrow an already-visible failure as an unhandled rejection.
          return;
        }
        await Promise.all([
          qc.invalidateQueries({ queryKey: ["claude-sessions"] }),
          qc.invalidateQueries({ queryKey: ["claude-sessions-for-pr-number"] }),
          qc.invalidateQueries({ queryKey: ["claude-usage-profile"] }),
          qc.invalidateQueries({ queryKey: ["claude-index-coverage"] }),
        ]);
      })();
      rescanInFlight.current = scan.finally(() => { rescanInFlight.current = null; });
      return rescanInFlight.current;
    },
  };
}


/// How much work happened inside one session (#959).
///
/// # Not polled, and keyed by PATH
///
/// A session's usage never changes once the session is dead, which is
/// 1,295 of 1,474 rows on the real corpus. A 10-second poll of a figure
/// that cannot move would be the one expensive read on this page repeated
/// forever -- the rollup is 11x the cost of the startup scan's head+tail.
/// So `staleTime: Infinity`: it is read when a session is selected and
/// cached under that transcript's path.
///
/// The PATH is the key rather than the session id, because the path is
/// what the command takes and because a transcript that moved is a
/// different file with a different answer.
///
/// `retry: false`, the rule this whole feature follows: a permission
/// error on `~/.claude` is a settled refusal, not a flaky call, and three
/// silent re-reads only delay saying so (#846).
///
/// # No `= {}` default
///
/// A rejected read must reach the caller's error arm. Four zeroes for a
/// transcript that could not be read is a confident wrong answer with a
/// credible shape, which is precisely what this feature is filed against.
/// Token usage across every measured session (#1134).
///
/// Re-read the cheap stored summary while background population advances.
export function useClaudeUsageProfile(enabled = true, importing = false) {
  const client = useQueryClient();
  useEffect(() => enabled ? observeCorpusPopulation(client) : undefined, [client, enabled]);
  return useQuery<ClaudeUsageProfile>({
    queryKey: ["claude-usage-profile"],
    queryFn: claudeUsageProfile,
    enabled,
    staleTime: 29_000,
    refetchInterval: (query) => {
      const statuses = [query.state.data?.metadataPopulation?.status, query.state.data?.population?.status];
      if (enabled && (importing || statuses.includes("running"))) return 1_000;
      return enabled && statuses.some((status) => status === "deferred" || status === "invalidated" || status === "timed_out") ? 30_000 : false;
    },
    retry: false,
  });
}

///
/// `live` re-reads on `USAGE_LIVE_MS` while the session runs (#1485): the
/// transcript header shows "so far" figures, and a running session's
/// grow. Off by default, so every other caller keeps its one read.
export function useClaudeSessionUsage(path: string | null, live = false) {
  return useQuery<ClaudeUsage>({
    queryKey: ["claude-usage", path],
    queryFn: () => claudeSessionUsage(path as string),
    // The path is required, so the query simply does not run without one
    // -- a session with no transcript is a real row and must not produce
    // a rejected query that reads as a failure.
    enabled: path !== null && path !== "",
    staleTime: Infinity,
    refetchInterval: live && path ? USAGE_LIVE_MS : false,
    retry: false,
  });
}

/// How often a running session's usage is re-read for the header. A
/// whole-transcript read, so slower than the list's poll.
const USAGE_LIVE_MS = 60_000;

/// What one session's subagents cost, as a figure of its own (#1002).
///
/// # Keyed by session id, and not polled
///
/// The session id rather than a path, because the rollup is over the
/// CHILDREN's transcripts and there is no single path to key on. Keyed by
/// the parent whose figure it is.
///
/// `staleTime: Infinity` for `useClaudeSessionUsage`'s reason, doubled: a
/// dead session's usage cannot move, and this reads one bounded
/// transcript PER CHILD -- the measured corpus has parents with dozens.
/// Polling it every ten seconds would be the whole-corpus read the
/// bounded summariser exists to avoid, once per tick.
///
/// `enabled` on the caller's own test for whether there is anything to
/// roll up: a session with no attributed subagents must not produce a
/// query at all, rather than one that resolves to zeros.
///
/// `retry: false` and no `= {}` default, the rule this feature follows
/// throughout: a rejected read must reach the caller's error arm, because
/// zeros for a rollup that could not be read is a confident wrong answer
/// with a credible shape.
export function useClaudeSubagentRollup(sessionId: string | null) {
  return useQuery<ClaudeSubagentRollup>({
    queryKey: ["claude-subagent-rollup", sessionId],
    queryFn: () => claudeSubagentRollup(sessionId as string),
    enabled: sessionId !== null && sessionId !== "",
    staleTime: Infinity,
    retry: false,
  });
}

/// What the hook recorded about one session's failures and denials
/// (#1062, #1063, #1064).
///
/// `staleTime: Infinity` because the handoff file is consumed by the live
/// poll rather than by this query: a session's stored events change only
/// when `claude_poll_live` commits new ones, and re-asking on a timer
/// would be a settings parse plus two queries per tick for an answer that
/// almost never moves.
///
/// `retry: false` and no `= {}` default, the rule this feature follows
/// throughout. A rejected read must reach the caller's error arm --
/// rendering "0 failures" for a read that failed is the same confident
/// wrong answer with the same credible shape (#846), and here it is worse
/// than usual because zero is also a perfectly ordinary real value.
export function useClaudeSessionEvents(sessionId: string | null) {
  const client = useQueryClient();
  const enabled = sessionId !== null && sessionId !== "";
  useEffect(() => enabled ? observeCorpusPopulation(client) : undefined, [client, enabled]);
  return useQuery<ClaudeObservation>({
    queryKey: ["claude-session-events", sessionId],
    queryFn: () => claudeSessionEvents(sessionId as string),
    enabled,
    staleTime: Infinity,
    retry: false,
  });
}

/// The failure and denial profile across every stored session.
///
/// `enabled` on the caller, because the overview page asks for it only
/// when it is actually showing that section.
export function useClaudeEventProfile(enabled = true) {
  const client = useQueryClient();
  useEffect(() => enabled ? observeCorpusPopulation(client) : undefined, [client, enabled]);
  return useQuery<ClaudeCorpus>({
    queryKey: ["claude-event-profile"],
    queryFn: () => claudeEventProfile(),
    enabled,
    staleTime: Infinity,
    retry: false,
  });
}

/// Content search over the transcript corpus (#1203).
///
/// # Why the empty query is not run
///
/// `enabled` is false for a blank box, so no query is issued and the
/// hook stays `pending` rather than resolving to a result. An empty
/// search box that resolved to "no matches" would answer a question
/// nobody asked -- and it is the same conflation this feature exists to
/// remove, reached from the other side.
///
/// # Why there is no `staleTime: Infinity`
///
/// The index grows underneath this. A result cached forever would go on
/// reporting "340 of 1,482 indexed" after the index finished, which
/// turns an honest partial answer into a stale false one -- and the
/// partial answer is the thing the user is being asked to trust.
export function useClaudeTranscriptSearch(query: string, enabled = true) {
  const trimmed = query.trim();
  const client = useQueryClient();
  const observing = enabled && trimmed.length > 0;
  useEffect(() => observing ? observeCorpusPopulation(client) : undefined, [client, observing]);
  return useQuery<ClaudeSearchAnswer>({
    queryKey: ["claude-transcript-search", trimmed],
    queryFn: () => claudeSearchTranscripts(trimmed),
    enabled: enabled && trimmed.length > 0,
    staleTime: 30_000,
    retry: false,
  });
}

/// How much of the corpus is searchable right now (#1203).
///
/// Polled, because the index is being built underneath the page: a
/// coverage figure that never moved would leave a user watching "340 of
/// 1,482" forever and conclude the feature is broken, when in fact it
/// is working exactly as designed and would have finished in ten
/// minutes.
export function useClaudeIndexCoverage(enabled = true) {
  const client = useQueryClient();
  useEffect(() => enabled ? observeCorpusPopulation(client) : undefined, [client, enabled]);
  return useQuery<ClaudeIndexCoverage>({
    queryKey: ["claude-index-coverage"],
    queryFn: () => claudeIndexCoverage(),
    enabled,
    refetchInterval: enabled ? 30_000 : false,
    retry: false,
  });
}

/// Installed plugins and their measured usage (#1075).
///
/// # Why this never polls
///
/// The first call reads every transcript body -- 26 seconds over the
/// real corpus -- and later calls read only what changed. A
/// `refetchInterval` would be a background full-corpus read on a timer,
/// which is exactly what `transcript.rs`'s bounded window exists to
/// prevent. `staleTime: Infinity` because the answer changes only when
/// the user runs Claude Code, and a manual refetch is the honest way to
/// ask again.
///
/// `retry: false` on the same grounds as the hooks above: the failures
/// this can have -- no home directory, an unreadable database -- are
/// settled refusals that a second identical call cannot fix.
/// Every skill, subagent and slash command in `~/.claude` (#1129).
///
/// `staleTime: Infinity` matching `useClaudePlugins`: these are files a
/// user edits by hand, not state that moves under them, so a refetch on
/// every focus would be a directory walk for nothing.
export function useClaudeDefinitions(enabled = true) {
  return useQuery<ClaudeDefinitions>({
    queryKey: ["claude-definitions"],
    queryFn: () => claudeDefinitions(),
    enabled,
    staleTime: Infinity,
    retry: false,
  });
}

export function useClaudePlugins(enabled = true) {
  return useQuery<PluginsReport>({
    queryKey: ["claude-plugins"],
    queryFn: () => claudePlugins(),
    enabled,
    staleTime: Infinity,
    retry: false,
  });
}

/// How often the Claude Code overview re-reads.
///
/// 10 seconds, the same order as `useSystemHealth`, and for the same
/// reason: the running count is derived per read (nothing is stored, per
/// migration 11's deliberate lack of a `status` column), so this poll is
/// the ONLY thing that makes a session stop saying "running". The cost is
/// two SELECTs and a stat per session -- measured at 7ms for 1,461
/// sessions -- which makes a 10-second tick trivially affordable.
///
/// It also supplies `now` without a clock read during render; see below.
const CLAUDE_OVERVIEW_POLL_MS = 10_000;

/// The Claude Code overview's aggregates (#921).
///
/// # `retry: false`, and the page retries explicitly
///
/// A permission error on `~/.claude` is a settled refusal, not a flaky
/// call, so three silent re-reads only delay saying so. That is the rule
/// #846 applied to `useClaudeMd` one view over, and the stakes are higher
/// here: this page's failure mode is a CHART, and a chart of zeros reads
/// as a measured quiet month rather than as an absent reading.
///
/// There is deliberately no `= {}` default anywhere in the chain. The page
/// switches on `isError` BEFORE it switches on emptiness, so a rejected
/// query renders the reason and never "no sessions".
///
/// # `dataUpdatedAt` is the page's `now`
///
/// Returned so the page can pass it down rather than reading `Date.now()`
/// during render -- the purity rule `Sparkline` and `HealthConditions`
/// both state, and which `yarn lint` enforces. It advances once per poll,
/// which is also the honest edge for "how old is this reading": the last
/// moment we actually heard from the machine.
///
/// # The rescan is separate, and manual
///
/// `claude_overview` READS the cache; it never populates it. So on a
/// machine whose cache is empty the page says so and offers Rescan, rather
/// than silently running a 1,461-transcript disk walk on every mount. Two
/// reasons it is not folded into the poll: a rescan that failed must not
/// take the stored aggregates down with it, and a 10-second poll must not
/// re-read 881 MB of transcript tails every tick.
///
/// #917's session list owns the one-shot import at mount. Once both ship,
/// opening either page fills the cache for both -- they share
/// `["claude-import"]`, so the query key is the coordination and neither
/// page needs to know about the other.
export function useClaudeOverview(enabled: boolean) {
  const query = useQuery<ClaudeOverview>({
    queryKey: ["claude-overview"],
    queryFn: claudeOverview,
    enabled,
    refetchInterval: enabled ? CLAUDE_OVERVIEW_POLL_MS : false,
    staleTime: CLAUDE_OVERVIEW_POLL_MS - 1_000,
    retry: false,
  });

  const qc = useQueryClient();
  return {
    query,
    /// Resolved once per poll rather than per render.
    now: query.dataUpdatedAt,
    /// Re-read `~/.claude/projects`, then the aggregates. In that order:
    /// refreshing the aggregates first would show the user the figures
    /// from before their rescan.
    ///
    /// The error is thrown rather than swallowed, so the caller can say
    /// which half failed. A rescan that could not read the transcript
    /// directory and then silently refreshed unchanged aggregates is the
    /// button that looks like it worked.
    rescan: async () => {
      await claudeImportTranscripts();
      await qc.invalidateQueries({ queryKey: ["claude-import"] });
      await qc.invalidateQueries({ queryKey: ["claude-overview"] });
      await qc.invalidateQueries({ queryKey: ["claude-coverage"] });
    },
  };
}

/// What the app has read, against what it holds (#1212).
///
/// Shares `useClaudeOverview`'s cadence rather than picking its own: the
/// two are read side by side on one page, and a coverage row that
/// refreshed on a different tick would disagree with the counts above it
/// for as long as the offset lasted -- #984's defect arrived at through
/// timing instead of through a second derivation.
///
/// Cheap enough to poll: three COUNTs over the local cache, no
/// filesystem work at all. The rescan in `useClaudeOverview` invalidates
/// this key too, because a rescan is exactly the thing that moves these
/// numbers.
export function useClaudeCoverage(enabled: boolean) {
  return useQuery<ClaudeCoverage>({
    queryKey: ["claude-coverage"],
    queryFn: claudeCoverage,
    enabled,
    refetchInterval: enabled ? CLAUDE_OVERVIEW_POLL_MS : false,
    staleTime: CLAUDE_OVERVIEW_POLL_MS - 1_000,
    retry: false,
  });
}

/// Merge the base branch into a pull request's head.
///
/// Invalidates the same keys as `useActOnPr`: the update changes CI
/// state and mergeability, so a row left showing "behind" after a
/// successful update would be stale in exactly the way the button was
/// meant to fix.
export function useUpdatePrBranch() {
  const qc = useQueryClient();
  return (id: string, repo: string, number: number, expectedHead: string) =>
    updatePrBranch(id, repo, number, expectedHead).then(async () => {
      void qc.invalidateQueries({ queryKey: ["pr-detail", repo, number] });
      invalidateReviewing(qc);
      await refreshPrs(qc);
    });
}

/// Apply one action to several pull requests.
///
/// Invalidates once after the whole batch rather than per pull request:
/// forty mutations would otherwise trigger forty refetches of the same
/// list. Resolves with per-PR outcomes; it rejects only if the batch
/// itself could not run.
export function useActOnPrs() {
  const qc = useQueryClient();
  return (prs: [string, string, number][], action: PrActionName) => {
    const current = captureActionOwnership(qc);
    const identities = prs.map(([id, repo, number]) => ({ id, repo, number, row: cachedRow(qc, repo, number) }));
    return actOnPrs(prs, action).then(async (outcomes) => {
      if (!current() || outcomes.every(o => o.inventory_managed)) return outcomes;
      // Per OUTCOME, not per requested pull request (#1276). A batch
      // fails partially as its normal case -- that is why `actOnPrs`
      // returns an outcome each instead of throwing on the first
      // rejection -- so patching all forty rows because the call
      // resolved would drop rows for pull requests GitHub refused, and
      // `BulkBar` would report those failures over a list that had
      // already hidden them.
      const patch = listPatchFor(action);
      if (patch !== undefined) {
        for (const o of outcomes) {
          const target = identities.find(p => p.repo === o.repo && p.number === o.number);
          if (!o.inventory_managed && o.error === null && target?.row?.id === target?.id) patchListRows(qc, o.repo, o.number, patch, target?.row);
        }
      }
      invalidateReviewing(qc);
      await refreshPrs(qc);
      return outcomes;
    });
  };
}

/// Enable or cancel "merge when green".
export function useSetAutoMerge() {
  const qc = useQueryClient();
  return (id: string, repo: string, number: number, expectedHead: string, enable: boolean) =>
    setAutoMerge(id, repo, number, expectedHead, enable).then(async () => {
      void qc.invalidateQueries({ queryKey: ["pr-detail", repo, number] });
      await refreshPrs(qc);
    });
}

/// Delete a merged pull request's head branch.
export function useDeleteHeadBranch() {
  const qc = useQueryClient();
  return (refId: string, repo: string, number: number, branch: string, merged: boolean) =>
    deleteHeadBranch(refId, repo, number, branch, merged).then(async () => {
      void qc.invalidateQueries({ queryKey: ["pr-detail", repo, number] });
      await refreshPrs(qc);
    });
}

/// The list row for one pull request, from whichever cached list holds it.
///
/// Both `["prs"]` (My PRs) and `["reviewing"]` (To review) hold
/// `PullRequest[]`, and the detail view is reachable from either -- so
/// checking only one would leave half the rows with no seed. `["prs"]`
/// first because it is the larger list and the one that is warm on
/// launch.
///
/// Deliberately reads the CACHE rather than taking the row as a prop.
/// Threading a `PullRequest` down from `App` would seed only the click
/// path: a refetch, a remount, or a PR reached any other way would have
/// nothing, and the component would need two code paths for the same
/// data. The cache is already the single source for these rows.
function cachedRow(
  qc: QueryClient,
  repo: string | undefined,
  number: number | undefined,
): PullRequest | undefined {
  if (!repo || !number) return undefined;
  for (const key of [["prs"], ["reviewing"]]) {
    const row = qc
      .getQueryData<PullRequest[]>(key)
      ?.find((p) => p.repo === repo && p.number === number);
    if (row) return row;
  }
  return undefined;
}

/// A `PrDetail` from a list row, for the fields the two types share.
///
/// Everything here is a fact the row already carried and the user was
/// looking at when they clicked -- title, number, author, the branch
/// pair, the diff size, the merge and review state. The rest is left at
/// its EMPTY value rather than invented: no body, no comments, no review
/// threads, no checks. `PrDetailView` hides an empty section, so the
/// placeholder renders as the real view minus the parts that have not
/// arrived, not as a page of zeroes claiming to be complete.
///
/// `additions`/`deletions`/`changed_files` are the exception to "the row
/// already had it": the list query does not select them (see
/// `PRS_QUERY`), so the diff size is genuinely missing until the detail
/// lands. Zero is the honest value and the view suppresses the line at
/// zero rather than printing "+0 −0 across 0 files".
///
/// `checks_total: 0` matters: the Checks section is hidden while `checks`
/// is empty, and a non-zero total with an empty list would make it claim
/// "showing 0 of 12" on data nobody fetched.
function seedFromRow(row: PullRequest): PrDetail {
  return {
    id: row.id,
    number: row.number,
    title: row.title,
    url: row.url,
    // The list only carries OPEN pull requests, and `PrDetailView` reads
    // this to decide whether to offer "Delete branch" -- an action that
    // must never appear on a guess. Lowercase to match the mapper, which
    // lowercases GitHub's `state`.
    state: "open",
    is_draft: row.is_draft,
    // The row's own dates (#1457), so the header's age is there from the
    // first frame. The row has no commit time: absent until the detail
    // lands, and the header omits it rather than guessing.
    created_at: row.created_at,
    ready_at: row.ready_at ?? null,
    last_commit_at: null,
    body: "",
    author: row.author,
    repo: row.repo,
    head_ref: row.head_ref,
    head_oid: row.head_oid,
    head_ref_id: row.head_ref_id,
    base_ref: row.base_ref,
    merge_status: row.merge_status,
    review: row.review,
    latest_reviews: row.latest_reviews,
    // NOT on the list row. False offers a plain Merge, which is the same
    // safe direction the Rust mapper defaults to: GitHub refuses it if
    // the branch really does require the queue.
    merge_queue_enabled: false,
    in_merge_queue: row.in_merge_queue,
    additions: 0,
    deletions: 0,
    changed_files: 0,
    unresolved_threads: row.unresolved_threads,
    comment_count: row.comment_count,
    comments: [],
    review_threads: [],
    // Zero for the same reason as `checks_total` below: `ReviewThreads`
    // renders nothing while the list is empty, and a non-zero total
    // against it would claim "Showing 0 of 12" about threads nobody has
    // fetched. The row does carry `unresolved_threads`, but that is a
    // count of OPEN threads and not the connection total, so it is not a
    // stand-in here (#802).
    review_threads_total: 0,
    checks: [],
    checks_total: 0,
  };
}

async function readPrDetail(qc: QueryClient, repo: string, number: number, signal: AbortSignal,
  reason: "after-review" | "source" | "query",
): Promise<PrDetail> {
  return timeCall("pr-detail", async () => {
    const sourceGeneration = beginDetailRead(qc, repo, number);
    const generation = reviewReadGeneration(qc);
    const accountGeneration = reviewAccountGeneration(qc);
    const before = qc.getQueryData<PrDetail>(["pr-detail", repo, number]);
    diagMark(`detail read reason=${reason} outcome=start`);
    let fresh: PrDetail;
    try { fresh = await getPrDetail(repo, number); }
    catch (error) {
      diagMark(`detail read reason=${reason} outcome=failed`);
      throw error;
    }
    const discard = (cause: "cancelled" | "account" | "source" | "identity" | "head") => {
      diagMark(`detail read reason=${reason} outcome=discarded cause=${cause}`);
      throw new Error("The pull request changed while refreshing. Refresh to load its current state.");
    };
    if (signal.aborted) return discard("cancelled");
    if (reviewAccountGeneration(qc) !== accountGeneration) return discard("account");
    if (!detailReadIsCurrent(qc, sourceGeneration)) return discard("source");
    if (fresh.repo.toLowerCase() !== repo.toLowerCase() || fresh.number !== number) return discard("identity");
    const current = qc.getQueryData<PrDetail>(["pr-detail", repo, number]);
    if (current?.head_oid !== before?.head_oid && current?.head_oid !== fresh.head_oid) return discard("head");
    const accepted = reconcileReviewDetail(qc, fresh, generation);
    const query = qc.getQueryCache().find({ queryKey: ["pr-detail", repo, number], exact: true });
    if (query) mergeReadbacks.delete(query);
    diagMark(`detail read reason=${reason} outcome=accepted`);
    return accepted;
  });
}

/// One pull request's detail, fetched when the view opens.
///
/// Not part of the poll loop: it is per-PR and only wanted while on
/// screen.
///
/// SEEDED from the clicked row (#790). The fetch behind this is the
/// slowest in the app -- up to four serial GitHub round-trips, because
/// the check rollup pages on a cursor -- and the view used to render a
/// bare "Loading pull request…" for all of it, despite the row the user
/// just clicked already holding the title, number, author, branch pair
/// and review state. The felt wait is now the time for the BODY and the
/// CHECKS to arrive, not the time for the page to exist.
///
/// `placeholderData`, not `initialData`. The distinction is the whole
/// point: `initialData` would be written into the cache as if it had
/// been fetched, so `staleTime` would suppress the real fetch for 30
/// seconds and the body would never load. `placeholderData` is render-
/// only -- it never enters the cache, it leaves `isPlaceholderData` true
/// so the view can mark what is provisional, and the fetch runs
/// regardless.
///
/// A PR reached with no cached row (a cold launch straight into a detail
/// view, a repository filtered out of both lists) gets `undefined` back
/// and the original spinner. That path is unchanged and is why the
/// spinner branch stays.
export function usePrDetail(repo: string | undefined, number: number | undefined) {
  const qc = useQueryClient();
  // One backoff per pull request this hook is showing: a fresh one when
  // the identity changes, the same one across re-renders. Held in state
  // and replaced during render (React's "adjust state when a prop
  // changes"), not `useMemo([repo, number])`: the memo listed deps its
  // body never read (#1965), and a memo is a cache React may drop, not a
  // place to keep state that must survive.
  const [backoff, setBackoff] = useState(() => ({ repo, number, polling: new DetailPollBackoff() }));
  const moved = backoff.repo !== repo || backoff.number !== number;
  const polling = moved ? new DetailPollBackoff() : backoff.polling;
  if (moved) setBackoff({ repo, number, polling });
  const result = useQuery({
    queryKey: ["pr-detail", repo, number],
    // Observer option updates must preserve the query-owned confirmed review fact.
    meta: qc.getQueryCache().find({ queryKey: ["pr-detail", repo, number], exact: true })?.meta ?? {},
    // DIAGNOSTIC LOGGING (Settings > diagnostic log). `timeCall` rather
    // than `timed`, because the query function closes over per-render
    // arguments and so cannot be hoisted to module scope -- see
    // `diag.ts`. This is the line that tells a slow COMMAND from a slow
    // RENDER: the Rust side's `[diag] cmd get_pr_detail` pair brackets
    // the fetch, and the gap between the two is React's (#790).
    queryFn: ({ signal }) => readPrDetail(qc, repo as string, number as number, signal,
      detailNeedsRevalidation(qc, repo as string, number as number) ? "source" : "query"),
    enabled: Boolean(repo && number),
    staleTime: 30_000,
    // Evaluated on every render, which is what makes it work: the row
    // can land in the cache AFTER this view mounts (open the app on a
    // detail view, the poll arrives a second later) and a value captured
    // once would miss it.
    placeholderData: () => {
      const row = cachedRow(qc, repo, number);
      return row ? seedFromRow(row) : undefined;
    },
    // The provider read now retries once inside the command's total budget.
    // A second frontend retry would multiply that budget for a cold view.
    retry: false,
    // A whole session, against the default five minutes (#790). `gcTime`
    // is how long an UNUSED entry survives, not how long it is trusted
    // -- `staleTime: 30_000` above is still what decides that -- so this
    // does not serve stale CI state: a revisit past 30 seconds refetches
    // either way. What it changes is whether that refetch happens BEHIND
    // the previous answer or behind a blank spinner. At the default, a
    // triage session that works through a list and comes back to a pull
    // request six minutes later paid the full cold load again.
    //
    // Unbounded deliberately. The entry is one pull request's detail, a
    // few KB; a heavy day is tens of them, and the cost of holding them
    // is far below the cost of re-fetching them through the slowest
    // query in the app. They are dropped on relaunch like everything
    // else in this cache.
    gcTime: Infinity,
    // Keep recomputing mergeability live, with bounded backoff. The verified
    // review's read-back owns its request until it finishes; do not duplicate it.
    refetchInterval: (query) =>
      reviewReconciliations.get(qc)?.has(reviewKey(repo as string, number as number))
        ? false
        : polling.delay(
            query.state.data?.head_oid ?? "",
            // Terminal PRs no longer need mergeability computation. Positive
            // source revalidation (including a reopen) remains independent.
            (query.state.data?.state !== "closed" && query.state.data?.state !== "merged" && query.state.data?.merge_status === "unknown") || detailNeedsRevalidation(qc, repo as string, number as number),
            Math.max(query.state.dataUpdatedAt, query.state.errorUpdatedAt),
          ),
  });
  const query = qc.getQueryCache().find({ queryKey: ["pr-detail", repo, number], exact: true });
  const readback = query && mergeReadbacks.get(query);
  const awaitingReadback = (!!readback && readback.head === result.data?.head_oid && readback.account === reviewAccountGeneration(qc))
    || detailNeedsRevalidation(qc, repo as string, number as number);
  const mergeEvidence = result.isError ? "unavailable" as const
    : awaitingReadback ? (result.isFetching ? "refreshing" as const : "unavailable" as const)
    : result.isPlaceholderData ? "unavailable" as const
    : result.data?.merge_status === "unknown" ? "provider-pending" as const : "settled" as const;
  return { ...result, mergeEvidence };
}

/// The base branch's review rules and the head's last pusher, for the
/// detail view (#1451, #1454).
///
/// Waits for the REAL detail: the seeded placeholder has no `head_repo`
/// (the list query does not select it), and asking without one would
/// come back "pusher declined" and cache that under a key the real
/// answer then has to displace. `head_repo` is `undefined` only on the
/// placeholder -- the real detail carries a string or null.
///
/// Keyed on the head commit, so a push re-asks who pushed. The rules half
/// is cached per (repo, base) on the Rust side, so re-asking is cheap.
interface GateReceipt {
  value: ReviewGates;
  rules?: Evidence<ReviewGates["rules"]>;
  pusher?: Evidence<ReviewGates["last_pusher"]>;
  nextRead: number;
  staleFor: number;
}
export function useReviewGates(pr: PrDetail | undefined, isPlaceholder: boolean) {
  const qc = useQueryClient();
  const session = useAdvisorySession(qc);
  const sourceGeneration = useDetailSourceGeneration(qc);
  const viewer = useViewer();
  const visible = useSyncExternalStore(subscribeVisibility, documentVisible, () => true);
  const ready = pr !== undefined && !isPlaceholder && pr.head_repo !== undefined && !!viewer.data;
  const query = useQuery({
    queryKey: ["review-gates", viewer.data, session.generation, sourceGeneration,
      pr?.repo, pr?.base_ref, pr?.head_repo ?? null, pr?.head_ref, pr?.head_oid],
    queryFn: async ({ signal }): Promise<GateReceipt> => {
      const p = pr as PrDetail;
      const started = performance.now();
      const value = await getReviewGates(p.repo, p.base_ref, p.head_repo ?? null, p.head_ref, p.head_oid);
      assertCurrent(signal, session.generation, session.current);
      if (!detailReadIsCurrent(qc, sourceGeneration)) throw new DOMException("Connection retired", "AbortError");
      const rules = value.rules.state === "read" ? receipt(value.rules, value.rules_valid_for_ms, 600_000, started) : undefined;
      const pusher = value.last_pusher.state === "known" ? receipt(value.last_pusher, value.pusher_valid_for_ms, 60_000, started) : undefined;
      const expiry = Math.min(rules?.expiresAt ?? 0, value.last_pusher.state === "not_needed" ? Infinity : pusher?.expiresAt ?? 0);
      // One selected query, never a row interval. Inconclusive reads retry at
      // most twice a minute; original successful receipts keep their own TTLs.
      const nextRead = Math.max(performance.now() + 30_000, expiry);
      return { value, rules, pusher, nextRead, staleFor: Math.max(0, expiry - performance.now()) };
    },
    enabled: ready && visible,
    staleTime: query => query.state.data?.staleFor ?? 0,
    retry: false,
    refetchOnWindowFocus: false,
    refetchInterval: query => query.state.fetchStatus === "fetching" ? false : query.state.status === "error" ? 30_000 : Math.max(1, (query.state.data?.nextRead ?? performance.now() + 30_000) - performance.now()),
  });
  const value = query.data;
  useEvidenceExpiry(() => [value?.rules?.expiresAt, value?.pusher?.expiresAt].filter((at): at is number => at !== undefined), ready);
  const data: ReviewGates | undefined = value && { ...value.value,
    rules: value.value.rules.state === "read" && display(value.rules)?.freshness !== "fresh"
      ? { state: "declined", reason: "Policy needs revalidation" } : value.value.rules,
    last_pusher: value.value.last_pusher.state === "known" && display(value.pusher)?.freshness !== "fresh"
      ? { state: "declined", reason: "Pusher needs revalidation" } : value.value.last_pusher,
  };
  return { ...query, data };
}

export { useReadyPushers } from "./useReadyPushers";

/// Repos with worktrees. Listing only -- see `useWorktreeSafety`.
///
/// `staleTime` is short but non-zero: the set changes when the user
/// creates or removes a worktree, not on a timer, so refetching on every
/// mount would spend a second of subprocess work for nothing.
/// Every repository and its worktrees.
///
/// `enabled` defaults to true because the three callers that discover
/// repositories -- the sidebar, the picker, the Worktrees page -- exist
/// to show this and would only ever pass true. The parameter is for the
/// System Health footprint panel, which must not scan until the user
/// asks: its disk figures are gated behind an explicit action, and
/// discovery is part of what that gate has to cover. `list_worktrees`
/// is not free, and a scan that runs on view open is the beginning of
/// the #661 shape even when the sizing behind it is deferred.
///
/// # `data` is still the repository list (#951)
///
/// The command now returns a `WorktreeScan` -- the repositories AND the
/// paths the walk could not read -- but this hook keeps `data` as
/// `WorktreeRepo[]` and hands the shortfall back beside it as
/// `unreadable`. That is deliberate, and it is the frontend half of the
/// wrapper design on the Rust side: four components read `data` and every
/// one of them wants the repositories, so folding the scan object into
/// `data` would have churned all four plus their fixtures for no gain and
/// obscured the actual fix.
///
/// ONE query, spread and re-shaped -- not two `useQuery` calls on the same
/// key and not a second command. There is only one scan, and asking twice
/// would mean walking `~/code` twice, which is what this hook's own note
/// above and #846's `retry: false` reasoning both forbid.
///
/// `data` is left `undefined` while the query is pending and on a
/// rejection, exactly as before, because three of the four consumers
/// distinguish those from an empty list and `WorktreeSidebar`'s comment
/// says why.
export function useWorktrees(enabled = true) {
  const qc = useQueryClient();
  const q = useQuery({
    queryKey: ["worktrees"],
    // `signal` is deliberately NOT read (#1944). In TanStack v5, reading
    // it opts the query into cancellation when its last observer
    // unmounts, and the query then reverts -- but the walk behind this
    // `invoke` cannot be aborted, so it ran to completion anyway and its
    // finished answer was thrown away. A user moving between views
    // mid-scan never saw the list fill. Explicit cancellation still
    // works without it: `cancelQueries` rejects the in-flight fetch
    // whether or not the function looked at its signal, which is what
    // `refreshDiskMeasurements` and `setExclusions` rely on.
    queryFn: () => listWorktrees(),
    enabled,
    staleTime: 30_000,
  });
  // The previous scan, for the cold start (#1950, the #1152 goal). Read
  // only while discovery has never answered: once it has, the live
  // result is strictly better. Kept BESIDE `data`, never in it -- the
  // reason `useCachedScan` gives for not being `initialData` -- so a
  // caller can label which one it is showing, and the consumers that
  // tell pending from empty by `data === undefined` keep that meaning.
  const cached = useCachedScan<WorktreeScan>("worktrees", q.isLoading);
  return {
    ...q,
    refetch: (...args: Parameters<typeof q.refetch>) => refreshDiskMeasurements(qc, "worktrees", "worktree-sizes", () => q.refetch(...args)),
    data: q.data?.repos,
    /// What the walk could not read. `[]` rather than `undefined` when
    /// there is nothing to report AND while the scan is still pending: a
    /// scan that has not answered has not reported a shortfall either,
    /// and the difference between "not yet" and "nothing" is already
    /// carried by `isLoading`.
    unreadable: q.data?.unreadable ?? EMPTY_UNREADABLE,
    diagnostics: q.data?.diagnostics,
    /// The last stored scan and its age, while the live one is pending
    /// and only then; `undefined` once discovery has answered, when there
    /// is no stored scan, or when it could not be parsed. Read-only by
    /// contract: nothing may act on a row from it (`ArtifactsFromCache`
    /// states the rule), so it is for painting, never for removal.
    cached: q.isLoading ? cached : undefined,
  };
}

/// One frozen empty array, so `unreadable` keeps a stable identity when
/// there is nothing to report. A fresh `[]` per render would make every
/// `useMemo` keyed on it recompute forever.
const EMPTY_UNREADABLE: readonly string[] = Object.freeze<string[]>([]);

/// Verdicts streaming in from the Rust side, one worktree at a time.
///
/// The Rust command emits `worktree-safety` per worktree as it reaches a
/// verdict, and this collects them into a map that grows while the
/// command is still running.
///
/// Why a subscription rather than just awaiting the command -- the
/// `useStreamingSizes` argument, arriving at the column that needed it
/// more (#830). Classification's cost tracks CHANGED FILES, not worktree
/// count: MEASURED per worktree, a 114ms median against a 3295ms max
/// INSIDE one repository, a 29x spread. Awaiting the whole set means
/// every row waits on the worst branch in the repository, which on a
/// 111-worktree machine was a safety column that never resolved at all.
/// Partial answers are the entire point, so they must be observable
/// before the promise settles.
///
/// Keyed by absolute path, which is unique across repositories, so one
/// subscription serves every view without them having to agree on
/// anything -- exactly as the size stream does.
///
/// Unlike the size stream there is no null-versus-absent distinction to
/// keep: a worktree that could not be classified arrives with a real
/// `Safety` value (`unknown`, carrying why), because the Rust side has an
/// honest verdict for that case and the size pass had no honest number.
/// An absent key still means "no verdict yet".
function useStreamingSafety(): Map<string, Worktree> {
  const [seen, setSeen] = useState<Map<string, Worktree>>(() => new Map());

  useEffect(() => {
    // The same guarded teardown as every other listener here -- see
    // `usePullRequests` for why the promise cannot be unwrapped naively.
    let unlisten: UnlistenFn | undefined;
    let cancelled = false;
    // Batched per frame, exactly as the size stream is (#1150): the
    // safety pass lands one verdict per worktree and the same ~295-row
    // burst costs the same 295 re-renders without it.
    const coalescer = createCoalescer<Worktree>((batch) => {
      setSeen((prev) => {
        const next = new Map(prev);
        for (const w of batch) next.set(w.path, w);
        return next;
      });
    });
    listen<Worktree>("worktree-safety", (e) => {
      coalescer.push(e.payload);
    }).then(
      (fn) => {
        if (cancelled) safeUnlisten(fn);
        else unlisten = fn;
      },
      () => {},
    );
    return () => {
      cancelled = true;
      coalescer.stop();
      safeUnlisten(unlisten);
    };
  }, []);

  return seen;
}

/// Safety for one repo's worktrees, landing one worktree at a time.
///
/// Fetched only when that repo is selected -- classifying all 37
/// repositories up front would take ~16s.
///
/// `partial` carries the verdicts that have landed while the query is
/// still in flight. Until #830 this hook offered only the settled `data`,
/// so the page had nothing to show between "started" and "every worktree
/// classified" -- and on the reporting machine that gap never ended. The
/// size pass got this treatment in #754 on the argument that it was the
/// slow one; classification was left whole on the strength of a ~16s
/// figure that assumed a bounded number of git calls per worktree. It is
/// not bounded (see `classifyWorktrees`), so the gap had no ceiling.
///
/// `pending`, `total` and `failed` are reported for the reason
/// `useAllWorktreeSizes` reports them, and with the same separation of
/// `failed` from `pending`: a caller that only watches `pending` sees it
/// fall to zero and concludes everything was classified. Here the two
/// numbers mean:
///
///   - `pending` -- listed worktrees with no verdict yet. Falls to zero
///     when every row has heard something, success or not.
///   - `failed` -- worktrees whose verdict is `unknown`, i.e. the Rust
///     side gave up (`CLASSIFY_TIMEOUT`) or git refused. These have
///     ARRIVED, so they are not pending; they are also not answers the
///     user can act on, so reporting them inside `pending` would hide
///     them and reporting them as successes would be a lie.
///
/// `total` is the number of worktrees the listing says exist, which is
/// the only honest denominator: counting only what has arrived would make
/// "3 of 3" true at every instant of a 111-worktree classification.
///
/// NOT the default `retry: 3`. The `useWorktreeSizes` reasoning applies
/// unchanged and with a sharper edge: this pass is now bounded per
/// worktree, so a rejection is a real refusal rather than a timeout, and
/// three silent re-runs of a pass measured in seconds-to-minutes puts the
/// column back on skeletons for four times as long before saying
/// anything. A failed classification is not a flaky network call.
export function useWorktreeSafety(repoPath: string | undefined, listed?: Worktree[]) {
  const streamed = useStreamingSafety();
  const query = useQuery({
    // Keyed on the repo alone, and deliberately NOT on the worktree
    // count. A count in the key makes every sibling key change the
    // moment one worktree is removed, which refetches the entire view --
    // the mistake `useArtifactSizes` records at length.
    queryKey: ["worktree-safety", repoPath],
    queryFn: () => classifyWorktrees(repoPath as string),
    enabled: Boolean(repoPath),
    // NOT refetched on focus, and stale only after five minutes (#1582).
    // A pass on a 141-worktree repository takes minutes, so the old 30s
    // `staleTime` plus the app-wide focus refetch meant that leaving the
    // window and coming back started a SECOND whole pass on top of the
    // first. The verdicts change when the user acts -- a removal, a
    // fetch, a pull -- and each of those invalidates this key itself.
    // The desktop also joins a request to a pass already running for the
    // same repository, so an invalidation mid-pass waits for that pass
    // rather than starting another.
    staleTime: 5 * 60_000,
    refetchOnWindowFocus: false,
    retry: false,
  });

  // The settled answer wins on any path it has: it is the authoritative
  // set, and the stream is only ever an early view of the same pass.
  // Streamed values go in FIRST so that ordering holds -- the same rule
  // `useAllWorktreeSizes` merges by.
  const verdicts = useMemo(() => {
    const out = new Map<string, Worktree>();
    // Only this repository's rows. The stream is keyed by absolute path
    // across every repository, so a previously-opened repository's
    // verdicts are still in the map and must not be counted against this
    // one's totals.
    const paths = new Set((listed ?? []).map((w) => w.path));
    for (const [p, w] of streamed) if (paths.size === 0 || paths.has(p)) out.set(p, w);
    if (query.data) for (const w of query.data) out.set(w.path, w);
    return out;
  }, [streamed, query.data, listed]);

  const total = listed?.length ?? query.data?.length ?? 0;
  const failed = [...verdicts.values()].filter((w) => w.safety.kind === "unknown").length;
  return {
    ...query,
    partial: verdicts,
    /// Listed worktrees with no verdict of any kind yet. Never negative:
    /// the stream can carry a path the current listing does not have if a
    /// worktree was removed mid-pass.
    pending: Math.max(0, total - verdicts.size),
    total,
    failed,
  };
}

/// Sizes streaming in from the Rust side, one worktree at a time.
///
/// The Rust command emits `worktree-size` per worktree as it finishes
/// walking it, and this collects them into a map that grows while the
/// command is still running.
///
/// Why a subscription rather than just awaiting the command: the walk is
/// the expensive pass by a wide margin, and its cost tracks BYTES, not
/// worktree count -- MEASURED, 21.40s for a single 200 GB checkout
/// against 0.78s for a 0.33 GB one. Awaiting the whole set means every
/// row waits on the largest tree, which on a 100-worktree machine is the
/// indefinite page of skeletons #754 reported. Partial answers are the
/// entire point, so they must be observable before the promise settles.
///
/// Keyed by absolute path, which is unique across repositories, so one
/// subscription serves both the per-repository and all-repositories
/// views without them having to agree on anything.
///
/// A null VALUE means the Rust side gave up on that worktree's walk
/// (#769); an absent KEY means it has not been walked yet. The map has
/// to keep those apart, because they render differently -- "not
/// measured" against a skeleton -- and collapsing them is what left a
/// row promising a number for 15 minutes.
function useStreamingSizes(): Map<string, number | null> {
  const [sizes, setSizes] = useState<Map<string, number | null>>(() => new Map());
  useRefetchFailedSizesOnReconnect();

  useEffect(() => {
    // The same guarded teardown as every other listener here -- see
    // `usePullRequests` for why the promise cannot be unwrapped naively.
    let unlisten: UnlistenFn | undefined;
    let cancelled = false;
    // One state update per FRAME rather than per event (#1150). A fresh
    // Map is still what React needs to see a change; what changes is
    // that a burst of ~295 sizes allocates one rather than 295, and
    // costs one re-render rather than 295 -- each of which rebuilds
    // every derived row and re-sorts the list.
    //
    // The null-versus-absent distinction is load-bearing and survives
    // untouched: `null` means "could not measure" and must never
    // flatten to 0.
    const coalescer = createCoalescer<[string, number | null]>((batch) => {
      setSizes((prev) => {
        const next = new Map(prev);
        for (const [path, bytes] of batch) next.set(path, bytes);
        return next;
      });
    });
    listen<[string, number | null]>("worktree-size", (e) => {
      coalescer.push(e.payload);
    }).then(
      (fn) => {
        if (cancelled) safeUnlisten(fn);
        else unlisten = fn;
      },
      () => {},
    );
    return () => {
      cancelled = true;
      // Stopped BEFORE the unlisten: a batch committing into an
      // unmounted component is the one thing this indirection could
      // newly break.
      coalescer.stop();
      safeUnlisten(unlisten);
    };
  }, []);

  return sizes;
}

/// How many `size_worktrees` calls the phone has in flight at once
/// (#1459). See `src/lib/limiter.ts` for why the phone queues its own
/// calls. Two, the floor of the desktop's own scan-permit pool
/// (`scan_permits` in `commands.rs` clamps to 2..=8), so the phone never
/// asks for more walks than the smallest desktop admits at once, and
/// there is no idle permit while the phone has more waiting.
///
/// Unbounded on the desktop, which is exactly what it was: its invoke
/// has no deadline, so a call waiting on a permit costs nothing but
/// time, and the desktop's permits already bound the disk.
const PHONE_SIZE_CALLS = 2;

const sizeCalls = createLimiter(IS_MOBILE_BUILD ? PHONE_SIZE_CALLS : Number.POSITIVE_INFINITY);

/// The phone's backstop for a size call that never settles (#1459).
///
/// The companion already bounds every call at `CALL_TIMEOUT` (120s,
/// `src-mobile/src/client.rs`) and rejects when it passes, so this is
/// NOT the deadline a user normally meets. It exists because a promise
/// that never settles leaves the query fetching forever -- a skeleton
/// nothing moves out of Pending, which is #1042's shape and #1459's
/// symptom. Whatever the reason the companion's answer did not arrive
/// (an older companion, a response lost in the webview bridge), the row
/// must end up saying it could not be measured.
///
/// Longer than `CALL_TIMEOUT` so it can never pre-empt the companion's
/// own, more specific, message; `hooks.worktreeSizes.test.tsx` reads the
/// Rust constant to hold that. Started when the call is SENT, after any
/// wait in `sizeCalls`, so queueing never counts against it.
export const PHONE_SIZE_DEADLINE_MS = 135_000;

/// One repository's sizes, through the phone's queue and deadline.
function measureSizes(repoPath: string): Promise<Map<string, number | null>> {
  return sizeCalls
    .run(repoPath, () =>
      IS_MOBILE_BUILD
        ? withDeadline(
            sizeWorktrees(repoPath),
            PHONE_SIZE_DEADLINE_MS,
            "the desktop did not answer in time",
          )
        : sizeWorktrees(repoPath),
    )
    .then((pairs) => new Map(pairs));
}

/// Retry the size queries that FAILED once the phone reconnects (#1459).
///
/// A size call fails on the phone when the desktop was unreachable or
/// the call outlived `CALL_TIMEOUT`. Either way the query settles in
/// error, the rows say "not measured", and -- with `retry: false` --
/// nothing asks again until a focus change happens to. The companion
/// emits `connection-state` each time it (re)opens the event stream, so
/// a transition INTO `connected` is the moment a retry can succeed.
///
/// Only settled failures. A call still in flight keeps going: its
/// settled answer carries every size the stream may have dropped across
/// the reconnect, so re-issuing it would only start a second walk of the
/// same tree on the desktop -- a JS-side refetch cannot cancel the first,
/// which the companion is still waiting on. And never a success:
/// `staleTime` governs those as it always has.
///
/// `cancelRefetch: false` because both size hooks mount this on the
/// Worktrees page; the second call must join the first refetch, not
/// cancel and restart it.
///
/// Phone only. The desktop has no connection to lose, and no one emits
/// `connection-state` there.
function useRefetchFailedSizesOnReconnect(): void {
  const qc = useQueryClient();
  useEffect(() => {
    if (!IS_MOBILE_BUILD) return;
    let unlisten: UnlistenFn | undefined;
    let cancelled = false;
    let previous: string | undefined;
    listen<{ state?: string }>("connection-state", (e) => {
      const state = e.payload?.state;
      const reconnected = state === "connected" && previous !== "connected";
      previous = state;
      if (!reconnected) return;
      void qc.refetchQueries(
        {
          queryKey: ["worktree-sizes"],
          type: "active",
          predicate: (q) => q.state.status === "error" && q.state.fetchStatus === "idle",
        },
        { cancelRefetch: false },
      );
    }).then(
      (fn) => {
        if (cancelled) safeUnlisten(fn);
        else unlisten = fn;
      },
      () => {},
    );
    return () => {
      cancelled = true;
      safeUnlisten(unlisten);
    };
  }, [qc]);
}

/// Disk sizes for one repo's worktrees, keyed by path.
///
/// The slowest of the three passes by far, so it is last: the list
/// appears, then safety, then sizes.
///
/// `partial` carries the sizes that have landed while the query is still
/// in flight. Until #754 this hook offered only the settled `data`, so
/// the per-repository view had nothing to show between "started" and
/// "every worktree measured" -- and on a repository with a large
/// checkout that gap is minutes. The all-repositories view got
/// progressive fill from having one query per repository; the
/// per-repository view is ONE query, so it needed the finer grain.
///
/// Sizes change only when the tree does, so they are cached for longer
/// than the rest.
function worktreeSizeOptions(
  qc: QueryClient,
  repoPath: string | undefined,
  members?: string[],
) {
  const paths = members ? [...new Set(members)].sort() : undefined;
  const warm = () => {
    if (!repoPath || !paths) return undefined;
    const retained = retainedMeasurements<Map<string, number | null>>(
      qc,
      ["worktree-sizes", repoPath],
      (data) => [...data],
    );
    const selected = new Map<string, number | null>();
    for (const path of paths) {
      if (retained.has(path))
        selected.set(path, retained.get(path) as number | null);
    }
    return selected;
  };
  return {
    queryKey: paths
      ? ["worktree-sizes", repoPath, paths]
      : ["worktree-sizes", repoPath],
    initialData: () => {
      const data = warm();
      return data && data.size === paths?.length ? data : undefined;
    },
    initialDataUpdatedAt: () => {
      const queries = qc.getQueryCache().findAll({ queryKey: ["worktree-sizes", repoPath] });
      const stamps = (paths ?? []).map((path) => Math.max(0, ...queries.filter((q) => (q.state.data as Map<string, number | null> | undefined)?.has(path)).map((q) => q.state.dataUpdatedAt)));
      // `Math.min()` of nothing is `Infinity`, which made a member-less
      // query never stale (#1957). No members, no age to inherit.
      return stamps.length > 0 ? Math.min(...stamps) : undefined;
    },
    // Maps are not structurally shared by TanStack's default JSON comparator.
    // An equivalent placeholder must not notify every observer on each parent
    // render, including disabled observers retained by the all-repository hook.
    structuralSharing: (previous: unknown, next: unknown) => {
      if (previous instanceof Map && next instanceof Map && previous.size === next.size
        && [...next].every(([path, bytes]) => previous.has(path) && previous.get(path) === bytes)) {
        return previous;
      }
      return next;
    },
    placeholderData: warm,
    // No `signal`, for `useWorktrees`' reason (#1944): the walk cannot
    // be aborted, so cancelling on unmount only discarded its answer.
    queryFn: async () => {
      const measured = await measureSizes(repoPath as string);
      return paths
        ? new Map([...measured].filter(([path]) => paths.includes(path)))
        : measured;
    },
    staleTime: 5 * 60 * 1000,
    retry: false,
  };
}

export function useWorktreeSizes(
  repoPath: string | undefined,
  members?: string[],
) {
  const qc = useQueryClient();
  const partial = useStreamingSizes();
  const query = useQuery({
    ...worktreeSizeOptions(qc, repoPath, members),
    enabled: Boolean(repoPath),
  });
  // The repository on screen goes first (#1459). When it was opened
  // from All repositories, its call may still be waiting behind every
  // other repository's on the phone; this is the one the user is
  // looking at.
  useEffect(() => {
    if (repoPath) sizeCalls.promote(repoPath);
  }, [repoPath]);
  const streamed = members
    ? new Map([...partial].filter(([path]) => members.includes(path)))
    : partial;
  return {
    ...query,
    partial: streamed,
    /// What a row should show: the settled walk once it has answered,
    /// and until then whatever is retained with the stream merged OVER
    /// it (#1942).
    ///
    /// Merged, not picked. The page used to read `data ?? partial`, but
    /// with `members` passed `placeholderData` always yields a Map --
    /// empty when nothing is retained -- so `data` was never undefined
    /// and the stream was never reached: every row waited for the
    /// slowest tree in the repository, which is #754 back again. The
    /// stream wins over the placeholder because it is the newer
    /// measurement; the settled answer wins over both because it is the
    /// whole walk.
    sizes:
      query.data !== undefined && !query.isPlaceholderData
        ? query.data
        : new Map<string, number | null>([...(query.data ?? []), ...streamed]),
  };
}

/// Sizes for EVERY repository, landing one worktree at a time.
///
/// MEASURED, and the numbers that used to be here were wrong in a way
/// that mattered: this claimed `size_repo` "shells out to `du`" at
/// "roughly 0.75s each". It does neither -- it is a native recursive
/// walk, and its cost tracks BYTES rather than worktree count. On one
/// checkout: 21.40s for a 200 GB main checkout, 0.78s for a 0.33 GB
/// worktree, 0.01s for a 0.01 GB one. A per-worktree average is
/// meaningless, and believing one is what made #754 look like a hang
/// rather than a walk that had not finished.
///
/// Two levels of granularity, because one was not enough:
///
///   - one query PER REPOSITORY, so a repository's results land without
///     waiting for the others;
///   - `worktree-size` events merged on top, so a row fills as soon as
///     its OWN tree is walked rather than waiting for the largest tree
///     in its repository.
///
/// The per-repository queries share `worktree-sizes` keys with
/// `useWorktreeSizes`, so opening a repository afterwards is free.
///
/// `staleTime` is long for the same reason it is on the single-repo
/// hook: a worktree's size does not change unless its contents do.
export function useAllWorktreeSizes(
  repoPaths: string[],
  enabled: boolean,
  repos?: { path: string; worktrees: { path: string }[] }[],
) {
  const qc = useQueryClient();
  const streamed = useStreamingSizes();
  const results = useQueries({
    queries: repoPaths.map((path) => ({
      ...worktreeSizeOptions(
        qc,
        path,
        repos?.find((repo) => repo.path === path)?.worktrees.map((w) => w.path),
      ),
      enabled,
    })),
  });

  // Merged into one map, so callers do not care that it arrived in
  // pieces. Streamed values go in FIRST so a settled query's answer
  // wins on any key it has -- the settled set is the authoritative one,
  // and the stream is only ever an early view of the same walk.
  //
  // A PLACEHOLDER is not a settled answer (#1942). It is what was
  // retained from an earlier walk, so it fills only the paths the
  // stream has not measured yet: overwriting a fresh streamed size with
  // an older retained one would show a number the current walk has
  // already superseded.
  const currentPaths = repos
    ? new Set(repos.flatMap((repo) => repo.worktrees.map((w) => w.path)))
    : undefined;
  const sizes = new Map<string, number | null>(
    [...streamed].filter(([path]) => !currentPaths || currentPaths.has(path)),
  );
  for (const r of results) {
    if (!r.data) continue;
    for (const [k, v] of r.data) {
      if (r.isPlaceholderData && streamed.has(k)) continue;
      sizes.set(k, v);
    }
  }
  return {
    sizes,
    /// How many repositories have not answered yet -- the number that
    /// makes a partially-filled page legible rather than broken.
    pending: results.filter((r) => r.isFetching).length,
    total: results.length,
    /// How many repositories FAILED outright.
    ///
    /// Counted separately from `pending`, because a failed repository
    /// leaves `pending` and never comes back: a caller that only
    /// watches `pending` sees the number fall to zero and concludes
    /// everything was measured. #769 is the shape of that mistake --
    /// silence read as success.
    failed: results.filter((r) => r.isError).length,
  };
}

/// The upstream verdict for every repository's MAIN CHECKOUT, one
/// repository at a time (#1042).
///
/// # What was wrong, and why nothing was in the logs
///
/// The All Repositories table reads `upstream` off the main checkout the
/// scan already lists, on the reasoning that the field is "already on the
/// wire". It is not, and never was: `Worktree::upstream` is written in
/// exactly one place on the Rust side, inside `classify`, which the walk
/// runs only behind a `with_safety` flag that every production caller
/// passes `false` for. The path that would have set it is `#[cfg(test)]`.
/// So the column was an indefinite skeleton BY CONSTRUCTION -- not a
/// stuck request, which would have left a trace, but no request at all.
///
/// # One query per repository, which is the whole shape
///
/// `useAllWorktreeSizes`' granularity, for its reason: a repository whose
/// git is slow must not hold the other 37 rows on skeletons. Each row
/// resolves, or fails, entirely on its own.
///
/// There is deliberately no streaming event underneath, unlike the size
/// and safety passes. Those stream because one call covers many rows and
/// the rows must not wait for each other; here the unit of work IS one
/// row, so the promise settling is the row filling and an event would be
/// a second delivery of the same single answer.
///
/// # A failed repository is an ANSWER, not a longer wait
///
/// The map carries `Upstream` values only. A repository whose
/// classification rejected is recorded as `Upstream::Unknown` carrying
/// the refusal, because the caller renders an absent entry as a PENDING
/// skeleton -- "not computed yet" -- and a row that can never be computed
/// must stop making that promise. This is the `Safety::Pending` versus
/// `Safety::Unknown` distinction the Worktrees page already draws,
/// applied to the field this table actually reads. #1042's requirement in
/// one line: nothing may skeleton forever.
///
/// # No fetch
///
/// The command reads refs already on disk and this adds nothing. The
/// table's no-fetch property is measured (#1026) and the verdicts are
/// qualified by ref age rather than made fresh by a network call to every
/// remote in the scan root -- 13 of which have never been contacted from
/// the reporting machine at all.
///
/// `staleTime` is long for `useWorktreeSizes`' reason at a different
/// scale: a repository's position against its upstream changes when the
/// user acts or when its refs are fetched, and both of those invalidate
/// this key explicitly rather than being waited for.
///
/// NOT the default `retry: 3`, the same refusal every pass in this file
/// makes: a rejection here is git declining, not a flaky network call,
/// and three silent re-runs would put the cell back on a skeleton for
/// four times as long before saying anything.
export function useRepoUpstreams(repoPaths: readonly string[], enabled = true) {
  const results = useQueries({
    queries: repoPaths.map((path) => ({
      queryKey: ["repo-upstream", path],
      queryFn: () => classifyRepoUpstream(path),
      enabled,
      staleTime: 5 * 60 * 1000,
      retry: false,
    })),
  });

  // Built inline rather than in a memo, exactly as `useAllWorktreeSizes`
  // builds its size map: `useQueries` returns a fresh results array on
  // every render anyway, so a memo over it would recompute regardless
  // while adding a dependency array to get wrong. The loop is over the
  // repositories in the scan root -- 38 on the reporting machine.
  const upstreams = new Map<string, Upstream>();
  repoPaths.forEach((path, i) => {
    const r = results[i];
    if (r?.data?.upstream) {
      upstreams.set(path, r.data.upstream);
      return;
    }
    // The rejection arm, and it must produce a VALUE. `r.error` is the
    // Rust refusal, which already says what failed -- "could not list
    // worktrees: ..." -- so it is carried through rather than replaced
    // with a sentence of this layer's own.
    if (r?.isError) {
      upstreams.set(path, { kind: "unknown", n: errorText(r.error) });
    }
    // Anything else is genuinely still in flight, and an absent key is
    // how the caller spells that. It renders as a skeleton, which is
    // honest for exactly as long as the query is running -- and only
    // then, which is the whole of #1042.
  });

  return {
    upstreams,
    /// Repositories with no answer of any kind yet. Falls to zero when
    /// every row has heard something, success or failure.
    pending: results.filter((r) => r.isPending).length,
    /// Repositories whose classification REJECTED, counted separately
    /// from `pending` for `useAllWorktreeSizes`' reason: a caller
    /// watching only `pending` sees it reach zero and concludes
    /// everything was measured. #769 is the shape of that mistake.
    failed: results.filter((r) => r.isError).length,
    total: results.length,
  };
}

/// A query rejection as the string the cell will show.
///
/// Tauri rejects with the command's own `Err` string, which is already
/// display-ready and names what failed. An `Error` instance is unwrapped
/// to its message; anything else is stringified rather than dropped,
/// because a cell that says a failure happened without saying what is
/// still better than a cell that keeps promising an answer.
function errorText(e: unknown): string {
  if (typeof e === "string") return e;
  if (e instanceof Error) return e.message;
  return String(e);
}
/// Remove a worktree, then refresh both queries.
///
/// Deliberately NOT optimistic. Every other mutation in this app updates
/// locally first, but this one deletes files: showing a row as gone
/// before the deletion succeeded would be a lie about the filesystem, and
/// the failure case here is "your work is still there", which the user
/// needs to see rather than have hidden.
/// Fast-forward a checkout to its upstream.
///
/// Invalidates the worktree list on success rather than patching a row:
/// the upstream line is the whole reason the action exists, and a
/// successful pull that left "behind by 40" on screen would look like
/// it had failed. Unlike removal there is no long re-classification to
/// avoid -- the row count does not change.
export function usePullCheckout() {
  const qc = useQueryClient();
  return (path: string) =>
    pullCheckout(path).then((out) => {
      void qc.invalidateQueries({ queryKey: ["worktrees"] });
      // AND the safety classification, which is what actually renders
      // the "N commits behind upstream" line. Invalidating only the
      // base list left the row yellow for ~10 seconds after a
      // SUCCESSFUL pull, until something else happened to refresh it --
      // so the button looked like it had done nothing, which is exactly
      // what #346 reported.
      void qc.invalidateQueries({ queryKey: ["worktree-safety"] });
      // AND the overview's verdicts (#1042), which are a THIRD cache
      // holding the same ahead/behind fact for the All Repositories
      // table. It has a five-minute `staleTime`, so without this a
      // successful pull would leave that table saying "40 behind" for
      // five minutes -- #346's report, in the new place.
      void qc.invalidateQueries({ queryKey: ["repo-upstream"] });
      return out;
    });
}

/// Refresh one repository's remote refs without moving a branch (#788).
///
/// Invalidates exactly what `usePullCheckout` does, and for the same
/// reason: `fetched_at` lives on the worktree LIST (it is
/// `FETCH_HEAD`'s mtime, stat'd during the scan) while the
/// ahead/behind counts come from the CLASSIFICATION pass, so a refresh
/// that invalidated only one of the two would leave the page
/// half-updated -- a row whose age note said "just now" beside an
/// ahead/behind from before the fetch, which is a worse lie than the
/// stale one this feature exists to stop.
///
/// Does NOT unwrap git's output into a user-facing message. `git fetch`
/// prints its progress to stderr and nothing to stdout, so a successful
/// refresh resolves to the empty string -- the caller must phrase its
/// own success line. That asymmetry with `usePullCheckout`, whose `git
/// pull` does say "Already up to date.", is the reason this is not
/// simply the same hook with a different command string.
export function useFetchRefs() {
  const qc = useQueryClient();
  return (path: string) =>
    fetchRefs(path).then((out) => {
      void qc.invalidateQueries({ queryKey: ["worktrees"] });
      void qc.invalidateQueries({ queryKey: ["worktree-safety"] });
      // And the overview's verdicts (#1042). Sharpest here of the three:
      // this feature exists to make a stale verdict fresh, and the All
      // Repositories table is the surface that most loudly qualifies its
      // verdicts by ref age. A refresh that updated the age note and not
      // the verdict beside it would be the exact half-updated row this
      // hook's own comment refuses.
      void qc.invalidateQueries({ queryKey: ["repo-upstream"] });
      return out;
    });
}

/// Fast-forward every repository in the scan roots (#1012).
///
/// Invalidates exactly what `usePullCheckout` does, and for the same
/// reason: `fetched_at` lives on the worktree LIST while the ahead/behind
/// counts come from the CLASSIFICATION pass, so refreshing one without
/// the other leaves the page half-updated -- a row whose age note says
/// "just now" beside an ahead/behind from before the pull.
///
/// Invalidated even when the run reports failures or was cancelled, and
/// that is deliberate: a partial run really did move some repositories,
/// and leaving those rows saying "40 behind" would make a run that
/// half-worked look like one that did nothing -- which is #346's exact
/// report about the single-repository button.
export function useUpdateAllRepositories() {
  const qc = useQueryClient();
  return (expectedPaths?: readonly string[]) =>
    updateAllRepositories(expectedPaths).finally(() => {
      // On a rejection too (#1947, #1954): a run that died part-way, or a
      // phone whose call timed out while the desktop carried on, may still
      // have moved repositories, and a scope the desktop found changed is
      // only fixed by a fresh list.
      invalidateUpdatedRepositories(qc);
      // The registry is the record of how the run went (#1946).
      void qc.invalidateQueries({ queryKey: UPDATE_ALL_STATE_KEY });
    });
}

function invalidateUpdatedRepositories(qc: QueryClient) {
  void qc.invalidateQueries({ queryKey: ["worktrees"] });
  void qc.invalidateQueries({ queryKey: ["worktree-safety"] });
  // And the overview's verdicts (#1042). This button lives ON the
  // All Repositories table, so its own rows are the ones that would
  // otherwise sit stale for five minutes -- a run that moved 30
  // repositories, reporting so, above a table still saying they are
  // behind.
  void qc.invalidateQueries({ queryKey: ["repo-upstream"] });
}

const UPDATE_ALL_STATE_KEY = ["update-all-state"] as const;

/// How often a running Update All is re-read from the desktop's registry.
const UPDATE_ALL_POLL_MS = 2_000;

/// The desktop's record of the Update All run: going, or how the last one
/// ended (#1946).
///
/// The run outlives whoever started it. On the desktop the button unmounts
/// when the user leaves the page and the run carries on for up to ~22
/// minutes; on the phone the call itself gives up after 120 s while the
/// desktop carries on. Component state and the command's return value both
/// die with them, so this registry read is what the button shows from.
///
/// Polls while the run is going, and stops once it has ended. Refetched on
/// mount, so returning to the page shows the run as it is now. When a run
/// this hook watched ends, the repository views are invalidated, because
/// the caller that would have done it may be long gone.
export function useUpdateAllState(): { data: UpdateAllState | null | undefined; refetch: () => Promise<UpdateAllState | null | undefined> } {
  const qc = useQueryClient();
  const query = useQuery({
    queryKey: UPDATE_ALL_STATE_KEY,
    queryFn: updateAllState,
    staleTime: 0,
    refetchOnMount: "always",
    refetchInterval: (q) => (q.state.data?.state === "running" ? UPDATE_ALL_POLL_MS : false),
  });
  const data = query.data;
  const watched = useRef<number | null>(null);
  // Rows already re-read for the watched run, so each repository's
  // verdict is refreshed once, as it finishes, rather than every row
  // waiting for the whole run to end.
  const refreshed = useRef(new Set<string>());
  useEffect(() => {
    if (data?.state === "running") {
      if (watched.current !== data.run) refreshed.current = new Set();
      watched.current = data.run;
      for (const path of data.landed ?? []) {
        if (refreshed.current.has(path)) continue;
        refreshed.current.add(path);
        void qc.invalidateQueries({ queryKey: ["repo-upstream", path] });
      }
    } else if (data && watched.current === data.run) {
      watched.current = null;
      invalidateUpdatedRepositories(qc);
    }
  }, [data, qc]);
  const { refetch } = query;
  return {
    data,
    refetch: useCallback(() => refetch().then((r) => r.data), [refetch]),
  };
}

const REPO_UPDATE_SCHEDULE_KEY = ["repo-update-schedule"] as const;

/// How often the schedule is re-read while it is on, so a missed event
/// delays the page by at most this long (#2108).
const REPO_UPDATE_SCHEDULE_POLL_MS = 60_000;

/// The schedule saves in flight, one after another. The desktop runs each
/// off its main thread, so two sent together can land in either order and
/// leave the earlier value stored; sent in turn, the last one made wins.
/// Module-wide, since every control writes the same one setting.
let repoScheduleSaves: Promise<unknown> = Promise.resolve();

/// How long one save may hold the queue. A remote call whose link dropped
/// may never settle, and every later save would wait behind it.
const REPO_SCHEDULE_SAVE_TIMEOUT_MS = 30_000;

/// The scheduled Update All: the setting, the last automatic run and when
/// the next is due (#2108).
///
/// The desktop emits `repo-update-schedule` when a scheduled run starts or
/// ends and when the setting changes. It carries nothing, so the answer is
/// re-read. The Update All registry is re-read too: a run the user did not
/// start shows as running on an open page as soon as it begins, instead of
/// once its first repository finishes.
export function useRepoUpdateSchedule() {
  const qc = useQueryClient();
  const query = useQuery({
    queryKey: REPO_UPDATE_SCHEDULE_KEY,
    queryFn: getRepoUpdateSchedule,
    staleTime: 0,
    refetchOnMount: "always",
    // Also while the last read failed: no event comes to retry it while the
    // schedule is off or the settings stay unreadable.
    refetchInterval: (q) =>
      q.state.status === "error" || (q.state.data && q.state.data.schedule.kind !== "off")
        ? REPO_UPDATE_SCHEDULE_POLL_MS
        : false,
  });
  useEffect(() => {
    let unlisten: UnlistenFn | undefined;
    let cancelled = false;
    listen("repo-update-schedule", () => {
      void qc.invalidateQueries({ queryKey: REPO_UPDATE_SCHEDULE_KEY });
      void qc.invalidateQueries({ queryKey: UPDATE_ALL_STATE_KEY });
    }).then(
      (fn) => {
        if (cancelled) safeUnlisten(fn);
        else unlisten = fn;
      },
      () => {},
    );
    return () => {
      cancelled = true;
      safeUnlisten(unlisten);
    };
  }, [qc]);
  const set = useCallback(
    (schedule: Parameters<typeof setRepoUpdateSchedule>[0]) => {
      const run = repoScheduleSaves.then(async () => {
        let timer: ReturnType<typeof setTimeout> | undefined;
        // Unanswered is not refused: the save may still land, so the page
        // re-reads what the desktop holds instead of assuming either way.
        const unanswered = new Promise<never>((_resolve, reject) => {
          timer = setTimeout(() => {
            void qc.invalidateQueries({ queryKey: REPO_UPDATE_SCHEDULE_KEY });
            reject(
              new Error(
                `The desktop did not answer within ${REPO_SCHEDULE_SAVE_TIMEOUT_MS / 1000} seconds; the change may or may not have been saved`,
              ),
            );
          }, REPO_SCHEDULE_SAVE_TIMEOUT_MS);
        });
        try {
          const status = await Promise.race([setRepoUpdateSchedule(schedule), unanswered]);
          // A read sent before this save stored its value would overwrite it.
          await qc.cancelQueries({ queryKey: REPO_UPDATE_SCHEDULE_KEY });
          qc.setQueryData(REPO_UPDATE_SCHEDULE_KEY, status);
          return status;
        } finally {
          clearTimeout(timer);
        }
      });
      repoScheduleSaves = run.catch(() => undefined);
      return run;
    },
    [qc],
  );
  return { data: query.data, error: query.error, set };
}

/// Ask the Update All run to stop.
///
/// Rejects when nothing is running, which the caller must surface rather
/// than swallow: a Cancel that appears to work on a run that already
/// finished is its own small lie.
export function useCancelUpdateAll() {
  return () => cancelUpdateAll();
}

/// How far the Update All run has got, or null when idle.
///
/// The same shape as `useRemovalProgress` and `useUpdateProgress` beside
/// it, and for a reason those two make with room to spare: removal was
/// judged to warrant progress at ~30 seconds, and this run's BEST case is
/// 40 seconds while its worst is 22 minutes. MEASURED -- 45 repositories,
/// `git fetch --dry-run` at 25ms-1055ms each, and every call bounded by
/// `GIT_TIMEOUT` at 30s when a remote is unreachable.
///
/// Counts only. The event carries no paths, which is the rule all three
/// emitters state in identical terms: a progress event is not a place to
/// leak what the user is working on. The paths are in the RESULT, where
/// the user needs them.
export function useUpdateAllProgress(runId = 0): { done: number; total: number } | null {
  const activeRun = useRef(runId);
  useLayoutEffect(() => { activeRun.current = runId; }, [runId]);
  const [observed, setObserved] = useState<{ runId: number; progress: { done: number; total: number } } | null>(null);

  useEffect(() => {
    let unlisten: UnlistenFn | undefined;
    let cancelled = false;
    listen<[number, number]>("update-all-progress", (e) => {
      const [done, total] = e.payload;
      // Keep the terminal count until the command resolves. A new local run
      // hides the previous run immediately, without resubscribing to events.
      setObserved({ runId: activeRun.current, progress: { done, total } });
    }).then(
      (fn) => {
        if (cancelled) safeUnlisten(fn);
        else unlisten = fn;
      },
      () => {},
    );
    return () => {
      cancelled = true;
      safeUnlisten(unlisten);
    };
  }, []);

  return observed?.runId === runId ? observed.progress : null;
}

/// How big ONE orphaned directory is, measured when asked (#845).
///
/// Every other size on the worktree page comes from `sizeWorktrees`,
/// and an orphan is the one row that cannot use it: that command opens
/// with `git worktree list` inside the repository, and an orphan's
/// repository is exactly what is gone -- so it returns `Err` rather
/// than a number. The Orphaned view therefore has NO size at all (the
/// listing leaves `size_bytes: None`, and `useAllWorktreeSizes` is
/// gated on the all-repositories view), which is why the confirmation
/// this feeds had nothing to say about how much was about to go.
///
/// So it reuses `sizeArtifacts`, which takes EXPLICIT PATHS and walks
/// them with no git involved -- the one existing command that can
/// measure a directory nothing owns. The name is a misnomer here and
/// that is deliberate: the command string is matched as a literal in
/// two remote-surface allowlists, one of which ships in the phone app
/// on its own release tag, so a clearer name would break a phone
/// paired with an older desktop. `tauri.ts:874` records the same trade
/// for the same reason. It is `Class::Read` in both surfaces, so this
/// works from the companion as well as the desktop.
///
/// `enabled` is the dialog being open, not the row existing. A walk per
/// orphan on mount would measure directories nobody asked about -- and
/// on the machine that prompted #845 that is 2.5 GB across three trees.
/// Measuring at the moment of the question is also what makes the
/// number trustworthy: it describes the directory as it is now, not as
/// it was when the page loaded.
///
/// `retry: false`, matching every other sizing query here. A failed
/// walk is not a flaky network call, and the dialog has a BRANCH for
/// "could not be measured" -- repeating an expensive walk three times
/// to reach the same branch only delays the question.
export function useOrphanSize(path: string | undefined, enabled: boolean) {
  const query = useQuery({
    queryKey: ["orphan-size", path],
    queryFn: async () => {
      const out = await sizeArtifacts([path as string]);
      // The walk answers for the one path it was given, or for none.
      // An empty result is NOT zero bytes: zero reads as "this tree is
      // empty, delete it", which for an unmeasurable directory is the
      // most damaging thing this dialog could say -- the same rule
      // `size_worktrees` states about flattening its own nulls.
      return out[0]?.[1] ?? null;
    },
    enabled: enabled && Boolean(path),
    staleTime: 5 * 60 * 1000,
    retry: false,
  });
  return {
    /// The measured bytes, or null when the walk answered nothing.
    bytes: query.data ?? null,
    /// Still walking. Kept separate from a null result for the reason
    /// `VenvSection` learned the hard way: "still measuring" and "there
    /// is nothing to measure" are opposite answers, and one value for
    /// both is how a dialog ends up stating a figure it does not have.
    measuring: query.isFetching,
    /// The walk REFUSED. Distinct from a null result again: this is the
    /// case the dialog must name out loud, because it is the second
    /// thing about an orphan that could not be checked.
    failed: query.isError,
  };
}

/// Delete an orphaned worktree directory.
///
/// Invalidates rather than patching a row: an orphan's removal changes
/// what the Orphaned section contains, and that section disappears
/// entirely at zero.
export function useRemoveOrphan() {
  const qc = useQueryClient();
  return (path: string) =>
    removeOrphan(path).then(() => {
      void qc.invalidateQueries({ queryKey: ["worktrees"] });
    });
}

export function useRemoveWorktree() {
  const qc = useQueryClient();
  return (repoPath: string, worktreePath: string) =>
    removeWorktree(repoPath, worktreePath).then(() => {
      // Drop the row rather than invalidating. Invalidation re-runs
      // `classify_repo` over EVERY worktree in the repo, sequentially --
      // ~0.35s each, so 51 seconds on a 146-worktree repo, during which
      // the deleted row sits there looking undeleted.
      //
      // It is also unnecessary: removing a worktree cannot change any
      // other worktree's safety, since each verdict is computed from that
      // worktree's own state. Filtering the cache is instant and exactly
      // as accurate as re-running 146 git commands.
      qc.setQueryData<Worktree[]>(["worktree-safety", repoPath], (old) =>
        old?.filter((w) => w.path !== worktreePath),
      );
      // The repo listing IS invalidated: it is cheap, and a repo that
      // just lost its last worktree should leave the sidebar.
      void qc.invalidateQueries({ queryKey: ["worktrees"] });
    });
}

/// Drop removed worktrees from every cached list that could show them.
///
/// EVERY cached classification, not just the selected repository's.
/// The bulk button's targets come from what is DISPLAYED, which on the
/// all-repositories view spans many repos -- while this used to update
/// only the selected one, so rows in other repositories came straight
/// back from their stale cache. Filtering every cached list by path is
/// safe regardless of which repository a path belongs to: a path not in
/// a list leaves it unchanged.
///
/// The base listing too, and by EDITING it rather than only
/// invalidating. The page renders `classified ?? selected?.worktrees`,
/// so when the classification has not arrived it falls back to this
/// list, and invalidation alone leaves the removed rows on screen until
/// the refetch lands.
///
/// `unreadable` is carried through UNCHANGED (#951). Removing a worktree
/// says nothing about a path the scan could not read, so dropping the
/// report here would clear the partial-scan banner on an unrelated
/// action -- and the next refetch would bring it back.
function dropRemovedWorktrees(qc: QueryClient, removed: ReadonlySet<string>) {
  qc.setQueriesData<Worktree[]>({ queryKey: ["worktree-safety"] }, (old) =>
    old?.filter((w) => !removed.has(w.path)),
  );
  qc.setQueryData<WorktreeScan>(["worktrees"], (old) =>
    old && {
      ...old,
      repos: old.repos.map((r) => ({
        ...r,
        worktrees: r.worktrees.filter((w) => !removed.has(w.path)),
      })),
    },
  );
}

/// A token for one bulk removal, echoed on its progress frames.
///
/// A number, because the Rust side accepts nothing else and the event
/// it rides on is forwarded to the phone. Random rather than a counter:
/// the desktop and the phone each run their own copy of this module, so
/// two counters would both start at 1 and collide on the first overlap.
function newRemovalRun(): number {
  return Math.floor(Math.random() * Number.MAX_SAFE_INTEGER);
}

/// Remove several worktrees, dropping each row as ITS removal succeeds.
///
/// Drops paths from the cache rather than invalidating, for the same
/// reason a single removal does: re-classifying 146 worktrees takes
/// ~51s, and removing worktrees cannot change any other worktree's
/// safety.
///
/// # One row at a time (#1544)
///
/// The cache used to change only when the whole batch returned, so a
/// hundred-row removal -- sequential at a few hundred ms each -- left
/// the list unchanged for 30 seconds. Each `worktree-removal-progress`
/// frame now says whether ITS removal succeeded, and frame `done` is the
/// outcome of `worktreePaths[done - 1]`: the frame carries no path,
/// because the event is forwarded to the phone, and this list is the
/// one this call sent, so the index is enough. Only frames bearing this
/// call's `run` are mapped; another run's index names a row in a list
/// this call never saw.
///
/// A refused row is never dropped: `removed: false` does nothing here,
/// and the final outcomes -- which the caller's toast reads -- are the
/// record of why.
///
/// # Partial is not nothing
///
/// If the call rejects midway, the rows already dropped STAY dropped:
/// they are gone from disk, and restoring them would show deleted work
/// as present. The repository listing is invalidated either way so the
/// next read is the truth.
///
/// `onRemoved` is called once per removed path, as it goes.
export function useRemoveWorktrees() {
  const qc = useQueryClient();
  return async (
    repoPath: string,
    worktreePaths: string[],
    onRemoved?: (path: string) => void,
  ): Promise<RemovalOutcome[]> => {
    const run = newRemovalRun();
    const dropped = new Set<string>();
    const drop = (paths: string[]) => {
      const fresh = paths.filter((p) => !dropped.has(p));
      if (fresh.length === 0) return;
      for (const p of fresh) dropped.add(p);
      dropRemovedWorktrees(qc, new Set(fresh));
      for (const p of fresh) onRemoved?.(p);
    };

    // Subscribed BEFORE the call, or the first frames could land before
    // anything listens. A listener that cannot be installed costs only
    // the live updates: the outcomes below still drop every removed row.
    let unlisten: UnlistenFn | undefined;
    try {
      unlisten = await listen<WorktreeRemovalFrame>("worktree-removal-progress", (e) => {
        const f = e.payload;
        if (f.run !== run || !f.removed) return;
        const path = worktreePaths[f.done - 1];
        if (path !== undefined) drop([path]);
      });
    } catch {
      unlisten = undefined;
    }

    try {
      const outcomes = await removeWorktrees(repoPath, worktreePaths, run);
      // The outcomes are the record: anything a frame did not deliver
      // (a frame lost in transit, or arriving after this) is dropped
      // here, and a refusal is not.
      drop(outcomes.filter((o) => o.error === null).map((o) => o.path));
      return outcomes;
    } finally {
      safeUnlisten(unlisten);
      void qc.invalidateQueries({ queryKey: ["worktrees"] });
    }
  };
}

/// Which worktrees have been assessed, so the row can say so.
export function useAssessed() {
  return useQuery({
    queryKey: ["assessed-worktrees"],
    queryFn: assessedWorktrees,
    staleTime: 5_000,
  });
}

/// Record that a human read an assessment.
///
/// Invalidates the assessed list so the row's action updates -- which is
/// the point: the change is now the deliberate result of the user saying
/// they read the verdict, rather than a delayed side effect of copying a
/// command.
export function useMarkAssessed() {
  const qc = useQueryClient();
  return async (worktreePath: string) => {
    await markAssessed(worktreePath);
    await qc.invalidateQueries({ queryKey: ["assessed-worktrees"] });
  };
}

/// Forget a worktree's assessment.
///
/// The inverse of `useMarkAssessed`, and the way back from a one-way
/// door: the mark persists across restarts, so without this an
/// exploratory click removed that worktree's Claudify action for good.
export function useClearAssessed() {
  const qc = useQueryClient();
  return async (worktreePath: string) => {
    await clearAssessed(worktreePath);
    await qc.invalidateQueries({ queryKey: ["assessed-worktrees"] });
  };
}

/// Remove a worktree past the safety gate.
///
/// Separate hook from `useRemoveWorktree` on purpose: the two are not
/// interchangeable, and a single function with a boolean would make the
/// dangerous call one typo away from the safe one.
export function useRemoveWorktreeForced() {
  const qc = useQueryClient();
  return (repoPath: string, worktreePath: string) =>
    removeWorktreeForced(repoPath, worktreePath).then(() => {
      qc.setQueryData<Worktree[]>(["worktree-safety", repoPath], (old) =>
        old?.filter((w) => w.path !== worktreePath),
      );
      void qc.invalidateQueries({ queryKey: ["assessed-worktrees"] });
      void qc.invalidateQueries({ queryKey: ["worktrees"] });
    });
}

/// Remove a merged worktree together with its uncommitted edits (#2114).
///
/// Its own hook for the reason `useRemoveWorktreeForced` is: it is a
/// different, narrower command with a different argument, and one hook
/// with a flag would put the broader gate-skipping call one typo away.
/// Drops the row from the cache the same way, since the command either
/// removed the directory or refused.
export function useRemoveWorktreeDiscarding() {
  const qc = useQueryClient();
  return (repoPath: string, worktreePath: string, confirmedPaths: string[]) =>
    removeWorktreeDiscarding(repoPath, worktreePath, confirmedPaths).then(() => {
      qc.setQueryData<Worktree[]>(["worktree-safety", repoPath], (old) =>
        old?.filter((w) => w.path !== worktreePath),
      );
      void qc.invalidateQueries({ queryKey: ["assessed-worktrees"] });
      void qc.invalidateQueries({ queryKey: ["worktrees"] });
    });
}

/// Clear a worktree's lock (#775).
///
/// INVALIDATES rather than patching the row, which is the opposite of
/// what `useRemoveWorktree` does and deliberately so. Removal knows the
/// answer -- the row is gone -- so it filters the cache and skips
/// re-running `classify_repo` over every worktree. Unlocking does not:
/// the whole point is that the verdict underneath was hidden by the
/// lock, and the row must now be re-classified to show it.
///
/// Patching in the `underlying` verdict the lock was carrying would be
/// the tempting shortcut and would be wrong twice over. It was computed
/// at scan time and the tree may have moved since; and it would make
/// the app's own display value into a safety verdict, which is the one
/// place a stale answer deletes something. The gate re-checks at
/// removal time regardless, so a wrong row here would only mislead.
export function useUnlockWorktree() {
  const qc = useQueryClient();
  return (repoPath: string, worktreePath: string) =>
    unlockWorktree(repoPath, worktreePath).then(() => {
      void qc.invalidateQueries({ queryKey: ["worktree-safety"] });
      void qc.invalidateQueries({ queryKey: ["worktrees"] });
    });
}

/// Clear the locks on several worktrees, reporting each one's outcome
/// (#792).
///
/// N sequential unlocks, not one bulk call, and deliberately no new Rust
/// command for it. `unlock_worktree` re-checks the target against the
/// repository's own listing on every call, and that per-target check is
/// the thing worth keeping: a batch endpoint would either repeat it N
/// times anyway or drop it, and dropping it on the bulk path is how a
/// bulk path becomes the dangerous one.
///
/// `allSettled`, never `all`. One row somebody else already unlocked
/// between the scan and the click is an ordinary race -- the scan is a
/// snapshot -- and `all` would abandon the remaining unlocks over it.
/// Partial success is the normal case, so the caller is handed every
/// outcome and says so.
///
/// Sequential rather than parallel. Each call shells out to `git
/// worktree list`, and 20 of those at once on a 150-worktree repository
/// is a thundering herd for no gain: the work is git's disk, not ours.
///
/// Invalidates ONCE at the end rather than per unlock, for the reason
/// `useUnlockWorktree` documents -- the row must be re-classified
/// because the verdict underneath was hidden by the lock -- but twenty
/// invalidations would mean twenty `classify_repo` passes over every
/// worktree in the repository.
export function useUnlockWorktrees() {
  const qc = useQueryClient();
  return async (repoPath: string, worktreePaths: string[]) => {
    const outcomes: { path: string; error: string | null }[] = [];
    for (const path of worktreePaths) {
      try {
        await unlockWorktree(repoPath, path);
        outcomes.push({ path, error: null });
      } catch (e) {
        // The same unwrapping `errorMessage` does in `QueryError.tsx`,
        // inlined rather than imported: this is the api layer and that is
        // a component module, so importing it here would invert the
        // layering for four lines. A bare `String(e)` would render
        // "Error: that worktree is not locked" -- git's own words with
        // a class name bolted on -- where the rest of the app shows the
        // message alone.
        //
        // Falls back to a fixed sentence rather than to `String(e)` for
        // anything else: a thrown object stringifies to "[object
        // Object]", and a row in a failure list reading that tells the
        // user strictly less than "it failed" does.
        const msg =
          typeof e === "string"
            ? e
            : e instanceof Error
              ? e.message
              : "the unlock failed for an unknown reason";
        outcomes.push({ path, error: msg });
      }
    }
    void qc.invalidateQueries({ queryKey: ["worktree-safety"] });
    void qc.invalidateQueries({ queryKey: ["worktrees"] });
    return outcomes;
  };
}

/// Clear a repository's stale worktree registrations (#793).
///
/// INVALIDATES rather than patching the cache, and here that is not even
/// a choice between two honest options. `git worktree prune` is
/// repo-wide and git decides what it clears, so the only way to know
/// which rows went is to ask again -- filtering the cache by what we
/// hoped it would do would leave a row on screen that no longer exists,
/// or remove one that does.
///
/// Both keys, like the unlock above: `worktrees` holds the listing the
/// pruned registrations appear in, and `worktree-safety` holds the
/// verdicts computed over it.
export function usePruneWorktrees() {
  const qc = useQueryClient();
  return (repoPath: string) =>
    pruneWorktrees(repoPath).then((cleared) => {
      void qc.invalidateQueries({ queryKey: ["worktree-safety"] });
      void qc.invalidateQueries({ queryKey: ["worktrees"] });
      return cleared;
    });
}

/// A local-store failure: a full disk, a locked database.
///
/// Its own channel, deliberately. It used to share `poll-error`, which
/// `prs-updated` clears -- and `persist_and_emit` emits the error then
/// unconditionally emits `prs-updated`, so the banner was destroyed
/// microseconds after it appeared. A store failure also describes a
/// condition a later successful poll did not fix, so nothing clears it
/// but the user.
export function useStoreError(): { message: string | null; dismiss: () => void } {
  const [msg, setMsg] = useState<string | null>(null);
  useEffect(() => {
    let unlisten: UnlistenFn | undefined;
    let cancelled = false;
    listen<string>("store-error", (e) => setMsg(e.payload)).then(
      (fn) => {
        if (cancelled) safeUnlisten(fn);
        else unlisten = fn;
      },
      () => {},
    );
    return () => {
      cancelled = true;
      safeUnlisten(unlisten);
    };
  }, []);
  return { message: msg, dismiss: () => setMsg(null) };
}

/// --- Docker -------------------------------------------------------

/// Whether Docker can be talked to. Polled slowly: the daemon starting
/// or stopping is the kind of thing a user does, so the view should
/// notice without them reloading.
export function useDockerState() {
  return useQuery({
    queryKey: ["docker-state"],
    queryFn: dockerState,
    refetchInterval: 15_000,
    staleTime: 5_000,
  });
}

/// The image list, with provenance. Only fetched when Docker is up --
/// asking a stopped daemon just produces an error the view already
/// explains better.
export function useDockerImages(enabled: boolean) {
  return useQuery({
    queryKey: ["docker-images"],
    queryFn: dockerImages,
    enabled,
    staleTime: 10_000,
  });
}

/// Build history. Failed builds are kept: a failing build is usually
/// what the user came to investigate.
export function useDockerBuilds(enabled: boolean) {
  return useQuery({
    queryKey: ["docker-builds"],
    queryFn: dockerBuilds,
    enabled,
    staleTime: 10_000,
  });
}


export function useDockerDiskUsage(enabled: boolean) {
  return useQuery({
    queryKey: ["docker-disk"],
    queryFn: dockerDiskUsage,
    enabled,
    staleTime: 10_000,
  });
}

export function useDockerVolumes(enabled: boolean) {
  return useQuery({
    queryKey: ["docker-volumes"],
    queryFn: dockerDanglingVolumes,
    enabled,
    staleTime: 10_000,
  });
}

/// Remove images, dropping the successful ones from the cache.
///
/// Filtered rather than invalidated, for the same reason worktree
/// removal is: re-resolving provenance means git calls per tag, and
/// removing an image cannot change any other image's standing.
export function useRemoveImages() {
  const qc = useQueryClient();
  return (ids: string[]) =>
    dockerRemoveImages(ids).then((outcomes) => {
      const gone = new Set(outcomes.filter((o) => o.error === null).map((o) => o.id));
      qc.setQueryData<DockerImage[]>(["docker-images"], (old) =>
        old?.filter((i) => !gone.has(i.id)),
      );
      void qc.invalidateQueries({ queryKey: ["docker-disk"] });
      return outcomes;
    });
}

export function useRemoveVolume() {
  const qc = useQueryClient();
  return (name: string) =>
    dockerRemoveVolume(name).then(() => {
      void qc.invalidateQueries({ queryKey: ["docker-volumes"] });
      void qc.invalidateQueries({ queryKey: ["docker-disk"] });
    });
}

export function usePruneCache() {
  const qc = useQueryClient();
  return (until?: string) =>
    dockerPruneCache(until).then((freed) => {
      void qc.invalidateQueries({ queryKey: ["docker-disk"] });
      return freed;
    });
}

/// The scans a change of scan roots makes stale, refetched in order: the
/// sizes are of the members the scans find, so they follow the scans.
/// `refetchQueries` does not reject by default; each query records its
/// own failure.
async function rescanAfterRootsChange(qc: QueryClient): Promise<void> {
  await Promise.all(["worktrees", "artifacts", "venvs", "disk-inventory", "cached-scan"].map((key) => qc.refetchQueries({ queryKey: [key], type: "active" }, { cancelRefetch: false })));
  await Promise.all(["worktree-sizes", "artifact-sizes", "venv-sizes"].map((key) => qc.refetchQueries({ queryKey: [key], type: "active" }, { cancelRefetch: false })));
}

/// Directories scanned for git checkouts, and a way to change them.
///
/// The mutation can FAIL -- a path that is not a directory is rejected by
/// the backend -- so this surfaces the error rather than swallowing it,
/// unlike the interval setting which only clamps.
export function useWorktreeDirs() {
  const qc = useQueryClient();
  const query = useQuery({
    queryKey: ["worktree-dirs"],
    queryFn: getWorktreeDirs,
    staleTime: Infinity,
  });
  const exclusionsQuery = useQuery({
    queryKey: ["discovery-exclusions"],
    queryFn: getDiscoveryExclusions,
    staleTime: Infinity,
  });
  /// `rescan: false` when the caller is about to save the scan roots too
  /// (#1957): `set` below refetches the scan, and rescanning here first
  /// made one Save walk every root twice, in sequence, with Save
  /// disabled throughout.
  const setExclusions = async (paths: string[], opts: { rescan?: boolean } = {}) => {
    const applied = await setDiscoveryExclusions(paths);
    diskRefreshes.get(qc)?.delete("worktrees");
    await Promise.all([
      qc.cancelQueries({ queryKey: ["worktrees"] }),
      qc.cancelQueries({ queryKey: ["cached-scan", "worktrees"] }),
    ]);
    // The saved-scan key carries the exclusions (#1962), so writing the
    // new set moves `useCachedScan` to a new entry and the old scope's
    // row cannot be read under it. Still marked stale, so a return to an
    // earlier scope asks the backend rather than trusting this session.
    qc.setQueryData(["discovery-exclusions"], applied);
    await qc.invalidateQueries({ queryKey: ["cached-scan"], refetchType: "none" });
    if (opts.rescan === false) {
      // Stale, not refetched: the caller's next step rescans.
      await qc.invalidateQueries({ queryKey: ["worktrees"], refetchType: "none" });
    } else {
      // Reset now, rescan in the background: the setting is saved once
      // `setDiscoveryExclusions` resolved, and awaiting the walk kept
      // Settings' Save pending for the whole scan.
      void qc.resetQueries({ queryKey: ["worktrees"] });
    }
    return applied;
  };
  const set = (dirs: string[]) =>
    setWorktreeDirs(dirs).then(async (applied) => {
      diskRefreshes.get(qc)?.clear();
      // `cached-scan` too: its key carries the roots (#1962), so a new
      // set is a new entry anyway, but a return to an earlier set must
      // ask the backend again rather than trust a `staleTime: Infinity`
      // answer from before the change.
      const keys = ["worktrees", "artifacts", "worktree-sizes", "artifact-sizes", "venvs", "venv-sizes", "disk-inventory", "cached-scan"];
      await Promise.all(keys.map((key) => qc.cancelQueries({ queryKey: [key] })));
      await Promise.all(keys.map((key) => qc.invalidateQueries({ queryKey: [key], refetchType: "none" })));
      qc.setQueryData(["worktree-dirs"], applied);
      // The rescan runs in the BACKGROUND. The setting is persisted once
      // `setWorktreeDirs` resolves; awaiting every active scan here (the
      // venv walk alone has measured 9 s) and then every size after it
      // held Settings' Save pending, with no feedback, for 10 s and more.
      // Each query carries its own pending and error state, which is
      // where a slow or failed rescan belongs -- not on the Save.
      void rescanAfterRootsChange(qc);
      return applied;
    });
  // `dirs` is `undefined` until the setting has been READ (#1995): pending
  // and failed are not "configured as empty", and `?? []` let every
  // consumer render a failed read as "no folders to scan". `[]` now only
  // ever means the saved setting is empty. `dirsError` and `retryDirs`
  // are the failure's reason and remedy, as for the exclusions beside it.
  return { dirs: query.data, dirsError: query.error, retryDirs: query.refetch, set, exclusions: exclusionsQuery.data ?? [], setExclusions, exclusionsError: exclusionsQuery.error, exclusionsReady: exclusionsQuery.isSuccess, retryExclusions: exclusionsQuery.refetch, isLoading: query.isLoading, isError: query.isError };
}

/// The poll interval setting, and a way to change it.
///
/// The value is authoritative on the Rust side, which owns the running
/// loop -- the mutation returns what was actually applied after clamping,
/// so the UI can never show a value the backend rejected.
export function usePollInterval() {
  const qc = useQueryClient();
  const query = useQuery({
    queryKey: ["poll-interval"],
    queryFn: getPollInterval,
    staleTime: Infinity,
  });
  const set = (secs: number) =>
    setPollInterval(secs).then((applied) => {
      qc.setQueryData(["poll-interval"], applied);
      return applied;
    });
  return { seconds: query.data, set };
}

/// Interface preferences.
/// Whether a background task has panicked since launch (#1144).
///
/// POLLED rather than pushed, and that is not a shortcut: a panic has no
/// event to emit, because the task that would have emitted it is the one
/// that died. Thirty seconds is chosen against what it competes with --
/// the badge is already stale by the time this matters, so arriving a
/// few seconds later costs nothing, and a tighter interval would spend a
/// command round-trip per tick to learn a bool that almost never changes.
///
/// `staleTime: 0` so a remount re-asks. The answer is monotonic within a
/// process (nothing clears the flag), but a relaunch clears it, and a
/// cached `true` surviving into a healthy process would be the mirror of
/// the defect this fixes.
/// Whether the background loops are still doing their job (#1145).
///
/// Polled on the same 30 s cadence as `useBackgroundPanicked` beside it
/// and for the same reason: it is two atomics on the Rust side, and the
/// user should learn the sampler has stopped within a cycle rather than
/// on the next relaunch.
///
/// Returns the raw list rather than a boolean, unlike the panic hook:
/// the notice names WHICH loop failed and why, and a boolean would make
/// that impossible.
///
/// `background-degraded` re-reads it at once (#1937). The backend emits it
/// the moment a loop crosses the failure threshold, and for a long time
/// nothing listened, so the notice waited up to 30 s for news already
/// sent. The poll stays: a STALLED loop cannot announce itself -- it is
/// the thing that is stuck -- so only the poll ever sees a stall.
export function useBackgroundHealth() {
  const qc = useQueryClient();
  useEffect(() => {
    let unlisten: UnlistenFn | undefined;
    let cancelled = false;
    listen("background-degraded", () => {
      void qc.invalidateQueries({ queryKey: ["background-health"] });
    }).then(
      (fn) => {
        if (cancelled) safeUnlisten(fn);
        else unlisten = fn;
      },
      () => {},
    );
    return () => {
      cancelled = true;
      safeUnlisten(unlisten);
    };
  }, [qc]);
  return useQuery<TaskHealth[]>({
    queryKey: ["background-health"],
    queryFn: backgroundHealth,
    refetchInterval: 30_000,
    staleTime: 0,
  });
}

export function useBackgroundPanicked(): boolean {
  const query = useQuery({
    queryKey: ["background-panicked"],
    queryFn: backgroundPanicked,
    refetchInterval: 30_000,
    staleTime: 0,
  });
  // `undefined` while it is in flight renders as healthy, deliberately:
  // "not asked yet" must not paint the alarming state, which is the
  // Pending-vs-Unknown rule pointed the other way.
  return query.data === true;
}

// Product publication follows successful writes, not merely requested writes.
// One high-water mark per client: failures require no retained request history.
const uiPrefsSuccessfulWrites = new WeakMap<QueryClient, number>();
export function useUiPrefs() {
  const qc = useQueryClient();
  const query = useQuery({
    queryKey: ["ui-prefs"],
    queryFn: getUiPrefs,
    staleTime: Infinity,
  });
  const set = (prefs: UiPrefs) => {
    const serial = beginCaptureWrite(qc);
    return setUiPrefs(prefs, true).then(capture => {
      acceptCaptureWrite(qc, serial, IS_MOBILE_BUILD ? null : capture);
      invalidateSourceMeasurements(qc);
      if (serial > (uiPrefsSuccessfulWrites.get(qc) ?? 0)) {
        uiPrefsSuccessfulWrites.set(qc, serial);
        qc.setQueryData(["ui-prefs"], prefs);
      }
    });
  };
  return { prefs: query.data, set };
}

/// Whether the app starts at login.
///
/// No optimistic seed: this one can genuinely FAIL -- registering a
/// launch agent touches the filesystem -- so the checkbox should reflect
/// what the OS actually did, not what was asked for.
export function useAutostart() {
  const qc = useQueryClient();
  const query = useQuery({
    queryKey: ["autostart"],
    queryFn: getAutostart,
    staleTime: Infinity,
  });
  const set = (enabled: boolean) =>
    setAutostart(enabled).then(() =>
      qc.invalidateQueries({ queryKey: ["autostart"] }),
    );
  return { enabled: query.data ?? false, set };
}

/// Whether phones can connect right now.
///
/// Asked of the listener rather than stored, like autostart: the two
/// differ when the port could not be bound at startup, and the box
/// should say what is true. Refetched after EVERY attempt, failed or
/// not -- a start that bound the port but could not save the setting
/// is still a running listener, and the box must show it.
export function useRemoteEnabled() {
  const qc = useQueryClient();
  const query = useQuery({
    queryKey: ["remote-enabled"],
    queryFn: getRemoteEnabled,
    staleTime: Infinity,
  });
  const set = (enabled: boolean) =>
    setRemoteEnabled(enabled).finally(() =>
      qc.invalidateQueries({ queryKey: ["remote-enabled"] }),
    );
  return { enabled: query.data ?? false, set };
}

// ---------------------------------------------------------------------
// The Claude Code hook installer (#915).
// Rust side: src-tauri/src/claude/install.rs
// ---------------------------------------------------------------------

/// Whether the hooks are in `~/.claude/settings.json`, plus the three
/// actions that change that.
///
/// # Why there is no `staleTime: Infinity` here
///
/// Every other settings query in this file caches forever, because it reads a
/// value only this app writes. This one reads a file that OTHER things edit:
/// the user's editor, another tool's installer, a `git checkout` of their
/// dotfiles. A cached "installed" is wrong the moment any of those happens,
/// which is the same staleness argument the schema makes for liveness -- and
/// the issue states it as a rule: never infer "installed" from "we wrote the
/// file", read it back.
///
/// So it refetches when the settings dialog is focused, and every action
/// invalidates rather than writing an optimistic value. An optimistic
/// "installed" would be precisely the lie the feature is built to avoid: it
/// would show a green tick for a write that Claude Code will silently ignore.
/// Every hook matcher in the file, ours and foreign (#1127).
///
/// Its own query rather than a field on `useClaudeHooks`: the panel
/// renders the inventory in a collapsible section, so a user who never
/// opens it should not pay for the read on every focus. Same staleTime
/// as the status it sits beneath, because they read the same file and
/// disagreeing about its age would be worse than either value.
export function useClaudeHookInventory(enabled: boolean) {
  return useQuery({
    queryKey: ["claude-hooks-inventory"],
    queryFn: claudeHooksInventory,
    enabled,
    staleTime: 5_000,
    refetchOnWindowFocus: true,
  });
}

/// What Claude Code actually reads for a repository (#1130).
///
/// Enabled by the caller rather than always: this reads three files, and
/// the panel that shows it is collapsed by default.
export function useClaudeEffectiveSettings(repoPath: string | undefined, enabled: boolean) {
  return useQuery<ClaudeEffectiveSettings>({
    queryKey: ["claude-effective-settings", repoPath],
    queryFn: () => claudeEffectiveSettings(repoPath as string),
    enabled: enabled && Boolean(repoPath),
    staleTime: 5_000,
    refetchOnWindowFocus: true,
    retry: false,
  });
}

/// Silently-broken agent configuration across every scanned repository
/// (#1217).
///
/// `enabled` because the panel is collapsed by default, and this one is
/// the most expensive read on the page: it parses three settings files
/// and walks a CLAUDE.md tree per repository, across every checkout the
/// app scans. A user who never opens the section should not pay for it.
///
/// `retry: false` for #846's reason: a failure here means the sweep did
/// not run, and the honest rendering of that is the error, not three
/// silent retries that end in an empty list a reader would take for
/// "nothing is wrong".
///
/// `staleTime: Infinity` and no refetch on focus: the answer changes when
/// someone edits a config file, not while they look at the page, and a
/// 38-repository sweep on every window focus would be a real cost for a
/// figure that has not moved. The panel offers an explicit re-check.
export function useClaudeConfigHealth(enabled: boolean) {
  return useQuery<ClaudeConfigHealth>({
    queryKey: ["claude-config-health"],
    queryFn: claudeConfigHealth,
    enabled,
    staleTime: Infinity,
    refetchOnWindowFocus: false,
    retry: false,
  });
}

/// Every MCP server configured on this machine, and which scope defines
/// it (#1216).
///
/// `staleTime: Infinity` and no focus refetch, unlike the settings hook
/// above. `~/.claude.json` is rewritten every few seconds by Claude
/// Code, so refetching on focus would re-read a file whose MCP
/// configuration almost never changes -- the churn is in the transcript
/// history this ignores. A user who added a server refreshes.
///
/// `retry: false`: a refusal is an ANSWER here, carrying the path and
/// the parse position, and retrying would delay showing it while
/// producing the same one.
export function useClaudeMcpServers(enabled = true) {
  return useQuery<ClaudeMcpInventory>({
    queryKey: ["claude-mcp-servers"],
    queryFn: () => claudeMcpServers(),
    enabled,
    staleTime: Infinity,
    retry: false,
  });
}

/// What version of each external tool this machine has (#1154).
///
/// `staleTime: Infinity`: the answer changes when a user installs
/// something, which is not during a session. Refetching on focus would
/// spawn four processes for a figure that has not moved.
/// The end of the diagnostic log (#1147).
///
/// `enabled` because the panel is collapsed by default: reading the tail
/// costs a file read and a payload over the phone's transport, and a
/// user who has not opened the panel should not pay for either.
///
/// NOT polled. `staleTime: 0` with a manual `refetch` instead, because
/// the interesting moment is "something just went wrong, show me" -- a
/// background poll would spend the read on every user who leaves the
/// page open and never looks at it. The panel offers a Refresh button.
///
/// `retry: false`: a log that does not exist yet is the normal state of
/// a fresh install, and retrying an absence three times just delays the
/// panel saying so.
export function useLogTail(enabled: boolean, maxBytes?: number) {
  return useQuery<LogTail>({
    queryKey: ["log-tail", maxBytes ?? null],
    queryFn: () => readLogTail(maxBytes),
    enabled,
    staleTime: 0,
    retry: false,
  });
}

export function useToolVersions() {
  return useQuery<ToolReport[]>({
    queryKey: ["tool-versions"],
    queryFn: toolVersions,
    staleTime: Infinity,
    retry: false,
  });
}

export function useClaudeHooks() {
  const qc = useQueryClient();
  const query = useQuery({
    queryKey: ["claude-hooks-status"],
    queryFn: claudeHooksStatus,
    // Short rather than Infinity, and refetched on focus: see above.
    staleTime: 5_000,
    refetchOnWindowFocus: true,
  });
  // `invalidateQueries` and NOT `setQueryData`: the result of an install is
  // what the FILE says afterwards, not what we asked for.
  const reread = () => qc.invalidateQueries({ queryKey: ["claude-hooks-status"] });
  return {
    status: query.data,
    /// Distinct from `status === undefined` after an error: a caller must be
    /// able to tell "still loading" from "the call itself failed".
    isLoading: query.isLoading,
    error: query.error,
    install: () => claudeInstallHooks().finally(reread),
    reinstall: () => claudeReinstallHooks().finally(reread),
    uninstall: () => claudeUninstallHooks().finally(reread),
    /// Re-read the file, with nothing written (#961).
    ///
    /// Exported because the `cannot_tell` arm's own message ends "Fix the
    /// JSON by hand, then install" -- and Install is `disabled` in exactly
    /// that state, deliberately and correctly. So the instruction named a
    /// control that does not exist: every caller of `reread` was a
    /// `.finally` on one of the three buttons that are disabled or hidden
    /// there, leaving `refetchOnWindowFocus` as the only re-check. That is
    /// invisible, undiscoverable, and will not fire at all for a user who
    /// never leaves the window.
    ///
    /// The SAME function the three writes use, not a second read path: the
    /// answer to "did my hand-edit take" must be the same answer an
    /// install would have computed, or the button lies in a subtler way
    /// than having no button did.
    reread,
  };
}

// ---------------------------------------------------------------------
// Phone pairing. Rust side: src-tauri/src/remote/pairing.rs
// ---------------------------------------------------------------------

/// Settings > Paired devices.
export function usePairedDevices() {
  return useQuery({
    queryKey: ["paired-devices"],
    queryFn: listPairedDevices,
    staleTime: 30_000,
  });
}

/// Settings > Pair a phone. Turns the listener on first when it is
/// off: a QR code for a port nothing is bound to would send the phone
/// to "connection refused" with no way to tell why. The box on the same
/// panel is refreshed so it shows the switch that just flipped.
///
/// A refused start rejects BEFORE minting -- there is no point issuing
/// a token the phone cannot present.
export function useIssuePairingToken() {
  const qc = useQueryClient();
  return async (): Promise<PairingQrPayload> => {
    if (!(await getRemoteEnabled())) {
      try {
        await setRemoteEnabled(true);
      } finally {
        await qc.invalidateQueries({ queryKey: ["remote-enabled"] });
      }
    }
    return issuePairingToken();
  };
}

/// Answer a `pairing-request`. Rejects with the Rust side's message
/// when the name is already taken and `replaceExisting` was not given;
/// the request stays pending, so the caller asks and answers again.
export function useRespondToPairing() {
  const qc = useQueryClient();
  return async (requestId: number, approve: boolean, replaceExisting?: boolean) => {
    await respondToPairing(requestId, approve, replaceExisting);
    if (approve) await qc.invalidateQueries({ queryKey: ["paired-devices"] });
  };
}

/// Revoke one phone. The list is refreshed whichever way the call
/// ends: a revoke that failed half-way still changed what is stored.
export function useRevokePairedDevice() {
  const qc = useQueryClient();
  return async (id: number) => {
    try {
      await revokePairedDevice(id);
    } finally {
      await qc.invalidateQueries({ queryKey: ["paired-devices"] });
    }
  };
}

/// Set what one phone may read of the session transcripts (#1488). The
/// list is refreshed whichever way the call ends, so the checkboxes show
/// what is stored rather than what was clicked.
export function useSetPairedDeviceAccess() {
  const qc = useQueryClient();
  return async (id: number, transcriptsAllowed: boolean, revealAllowed: boolean) => {
    try {
      await setPairedDeviceAccess(id, transcriptsAllowed, revealAllowed);
    } finally {
      await qc.invalidateQueries({ queryKey: ["paired-devices"] });
    }
  };
}

/// The phone waiting on the user's decision, or null.
///
/// A queue rather than "latest wins": two phones scanning in quick
/// succession must each get a decision, and swapping the modal's
/// contents while the user is comparing fingerprints is exactly the
/// confusion the modal exists to prevent. `dismiss` moves to the next.
export function usePairingRequest(): { request: PairingRequest | null; dismiss: () => void } {
  const [queue, setQueue] = useState<PairingRequest[]>([]);

  useEffect(() => {
    let unlisten: UnlistenFn | undefined;
    let cancelled = false;
    listen<PairingRequest>("pairing-request", (e) => {
      // One entry per request id. A duplicate delivery would otherwise
      // re-show a request already answered, with a dialog whose Approve
      // can only fail -- seen in dev, where StrictMode's double-mount
      // met a listener that had not really been unlistened.
      setQueue((q) =>
        q.some((r) => r.request_id === e.payload.request_id) ? q : [...q, e.payload],
      );
    }).then(
      (fn) => {
        if (cancelled) safeUnlisten(fn);
        else unlisten = fn;
      },
      () => {},
    );
    return () => {
      cancelled = true;
      if (unlisten) safeUnlisten(unlisten);
    };
  }, []);

  return {
    request: queue[0] ?? null,
    dismiss: () => setQueue((q) => q.slice(1)),
  };
}

/// How far a bulk worktree removal has got, or null when idle.
///
/// The button previously showed a single boolean for what can be ~30
/// seconds of sequential deletion, so a long batch was
/// indistinguishable from a hang. The Rust side emits a frame after
/// EACH removal -- including failures, or a batch where several fail
/// appears to stall. Only the counts are read here; which rows went is
/// `useRemoveWorktrees`' business.
export function useRemovalProgress(): { done: number; total: number } | null {
  const [progress, setProgress] = useState<{ done: number; total: number } | null>(null);

  useEffect(() => {
    let unlisten: UnlistenFn | undefined;
    let cancelled = false;
    listen<WorktreeRemovalFrame>("worktree-removal-progress", (e) => {
      const { done, total } = e.payload;
      // Clears on the last one rather than leaving "106 of 106" on
      // screen after the work is over.
      setProgress(done >= total ? null : { done, total });
    }).then(
      (fn) => {
        if (cancelled) safeUnlisten(fn);
        else unlisten = fn;
      },
      () => {},
    );
    return () => {
      cancelled = true;
      safeUnlisten(unlisten);
    };
  }, []);

  return progress;
}

/// How far a background package-update run has got, or null when none
/// is running.
///
/// The same shape as `useRemovalProgress`, and for the same reason: a
/// run is one package-manager invocation per package, so a selection of
/// 122 sits for minutes. `apply_updates_in_background` returns
/// immediately, and until #626 the ONLY event it ever emitted was the
/// terminal one -- so the wizard closed and nothing said anything until
/// the whole run finished.
///
/// It matters most on the phone. A desktop user can leave the window
/// open; a phone that has been backgrounded holds no event stream at
/// all (`src-mobile/src/background.rs` is explicit that a suspended app
/// gets no `/v1/events`), so what it can show is what arrives while it
/// is in the foreground.
export function useUpdateProgress(): { done: number; total: number } | null {
  const [progress, setProgress] = useState<{ done: number; total: number } | null>(null);

  useEffect(() => {
    let unlisten: UnlistenFn | undefined;
    let cancelled = false;
    listen<[number, number]>("update-run-progress", (e) => {
      const [done, total] = e.payload;
      // Cleared on the last one rather than leaving "47 of 47" up after
      // the work is over; `update-run-done` carries the outcome.
      setProgress(done >= total ? null : { done, total });
    }).then(
      (fn) => {
        if (cancelled) safeUnlisten(fn);
        else unlisten = fn;
      },
      () => {},
    );
    return () => {
      cancelled = true;
      safeUnlisten(unlisten);
    };
  }, []);

  return progress;
}

/// What one worktree is holding, fetched on demand.
///
/// `enabled` so it costs nothing until a row is actually opened:
/// several git calls per worktree, and there can be hundreds of rows.
/// A long `staleTime` because the answer only changes when the branch
/// does, and the row is already keyed by path.
export function useAssessment(
  repoPath: string | null,
  worktreePath: string | null,
  branch: string | null,
) {
  return useQuery({
    // The BRANCH is part of the key (#1957): the answer is about what the
    // branch holds, so after a checkout the old branch's assessment must
    // not be served for the five minutes below.
    queryKey: ["assessment", repoPath, worktreePath, branch],
    queryFn: () => assessWorktree(repoPath!, worktreePath!, branch!),
    enabled: repoPath !== null && worktreePath !== null && branch !== null,
    staleTime: 5 * 60 * 1000,
  });
}

/// Which desktop notifications the user wants.
///
/// Seeds optimistically on write, like `usePollInterval`: the Rust side
/// is the source of truth, but a checkbox that waits for a round-trip to
/// tick feels broken.
export function useNotifyPrefs() {
  const qc = useQueryClient();
  const query = useQuery({
    queryKey: ["notify-prefs"],
    queryFn: getNotifyPrefs,
    staleTime: Infinity,
  });
  const set = (prefs: NotifyPrefs) =>
    setNotifyPrefs(prefs).then(() => {
      qc.setQueryData(["notify-prefs"], prefs);
    });
  return { prefs: query.data, set };
}

/// PRs awaiting the user's review.
///
/// The app previously queried only `author:@me`, so it could say nothing
/// about the queue the user is the bottleneck for -- the largest gap for a
/// daily driver. Same 60s staleness as the authored list.
export function useReviewing(enabled = true) {
  const qc = useQueryClient();
  const source = useSourceRefresh("reviewing");
  const fetchReviewing = useCallback(() => refreshWithState(qc, "reviewing"), [qc]);

  // The cached list, read from SQLite and never from GitHub. Its own
  // query so it resolves in milliseconds while the live one runs --
  // folding the cache into the live queryFn instead would let a cached
  // result satisfy `staleTime` and leave the list permanently stale.
  //
  // The cache is still worth having even now that the live query is
  // fast: it paints in milliseconds where a network round-trip cannot.
  //
  // CORRECTION to what this comment used to say. It claimed "the live
  // query cannot be made meaningfully faster -- a bare 25-item search
  // already costs 6.2s". That measurement was WRONG, and it sat here as
  // a reason not to try. A bare 25-item search costs ~0.7s; the 6.2s was
  // the FIELDS, and specifically `mergeStateStatus` at ~154ms per pull
  // request. #328 pages at 25 concurrently now, which measured 62 pull
  // requests in ~7s against ~21s-then-truncate.
  const cached = useQuery({
    queryKey: ["reviewing-cached"],
    queryFn: () => readRetained(qc, "reviewing"),
    enabled,
    // Read once per mount. The live query is what keeps the view
    // current; re-reading the cache would only ever show older data.
    staleTime: Infinity,
    gcTime: Infinity,
  });

  const live = useQuery({
    queryKey: ["reviewing"],
    queryFn: fetchReviewing,
    // Only the view that RENDERS these pull requests fetches them. It
    // used to run on every view -- including Docker and Worktrees, which
    // show none -- purely so a sidebar badge could display its length.
    // That is a 100-node query for a number, and on a slow account it
    // failed there too.
    enabled,
    staleTime: 60_000,
    // The phone may select GitHub while the desktop poller selects GitLab.
    // Keep the visible review queue live without polling hidden views.
    refetchInterval: IS_MOBILE_BUILD ? 60_000 : false,
    // On the desktop, focus already wakes the poll loop, whose receipt
    // reaches this view through `useSourceRefresh`. A second refresh from
    // here raced that tick for the same queue (#1933).
    refetchOnWindowFocus: IS_MOBILE_BUILD ? "always" : false,
    // The backend already bounds its own attempts; a client retry
    // multiplied `get_reviewing` calls behind it (#1929). The view
    // offers an explicit retry instead.
    retry: false,
  });

  // Live data the moment it exists; the cache only until then. Note
  // `live.data` is checked rather than `live.isSuccess`, so a refetch
  // still in flight keeps showing the previous LIVE list rather than
  // falling back to a staler cached one.
  //
  // The cache now arrives as `{prs, stale_secs}` rather than a bare
  // array (#742). It used to age itself out by returning NOTHING, which
  // reached here as `[]` -- and `[] ?? x` is `[]`, so an aged-out cache
  // beat the loading state and the view rendered a confident "nothing
  // awaits your review" until the live fetch landed. On the account
  // that reported this, that was seventeen seconds.
  const data = source.prs ?? live.data ?? cached.data?.prs;

  // Only meaningful while the CACHE is what is on screen: once live data
  // arrives it is current by definition, whatever the disk said.
  const staleSecs = source.staleSecs ?? (live.data === undefined ? (cached.data?.stale_secs ?? null) : null);

  // Provider status and command transport outcomes are reconciled separately;
  // TanStack's last promise completion cannot replace a newer publication.
  //
  // With NOTHING to show, the live query's own rejection is the answer
  // (#1929). Several of `refreshWithState`'s throws -- a changed pairing,
  // session or account, or no snapshot at all -- never reach `source.error`,
  // and without this the view had no data, no error and no loading state,
  // and `reviewing = []` rendered as a confident empty queue.
  // Display prose either way: the wire marker never reaches the screen.
  const errorText = source.error ?? (data === undefined && live.error ? live.error : null);
  const classified = errorText === null ? null : commandError(errorText);
  const error = classified === null ? null : new Error(classified.message);
  const isError = error !== null;
  const status = isError ? "error" as const
    : data === undefined ? "pending" as const : "success" as const;
  return {
    ...live,
    data,
    error,
    isError,
    /// Whether the error is Headstate DECLINING to send the request
    /// rather than a request that failed (#1994). `error` has the marker
    /// stripped, so this is the only place a caller can still tell "we
    /// did not ask" from "they did not answer" (#1050).
    notAsked: isError && (source.phase === "not_asked" || classified?.kind === "not-asked"),
    /// Whether GitHub REFUSED the token this request was sent with
    /// (#2008). Read here for the same reason as `notAsked`: once the
    /// marker is stripped, nothing downstream can tell that a retry
    /// would send the same refused credential.
    tokenRejected: isError && classified?.kind === "expired-token",
    isSuccess: status === "success",
    isPending: status === "pending",
    status,
    // Loading only when there is genuinely nothing to show. With a warm
    // cache the panel paints immediately, which is the whole point --
    // the reported complaint was an empty view for over a minute.
    isLoading: !isError && data === undefined && (live.isLoading || cached.isLoading),
    // True while the live query runs, INCLUDING when the cache is
    // already painted. This drives the "refreshing" indicator, which is
    // the other half of the complaint: "no indication that it is
    // blocked".
    isRefreshing: live.isFetching,
    /// Whether what is on screen came from disk rather than GitHub.
    isFromCache: source.fetchedAt !== undefined || (live.data === undefined && cached.data !== undefined),
    /// How old the shown rows are, when they are too old to present as
    /// current. `null` means either fresh or live -- no marker needed.
    staleSecs,
    savedOwner: source.savedOwner,
  };
}


/// How many pull requests await the user's review.
///
/// The badge's own query, so it does not depend on the list being
/// fetched. MEASURED: 1 rate-limit point and ~0.9s, against 6 and ~4s
/// for the list it replaces here.
///
/// Re-counted whenever the review list's accepted rows change (#1930):
/// a poll, an approval or a native receipt all land there, and the badge
/// used to keep its old number until a focus change or remount -- beside
/// a list that already disagreed with it. Unchanged polls keep the same
/// row identity (`replaceEqualDeep`), so this costs nothing when nothing
/// moved.
export function useReviewingCount(enabled = true) {
  const qc = useQueryClient();
  const rows = useSourceRefresh("reviewing").prs;
  const seen = useRef(rows);
  useEffect(() => {
    if (rows === seen.current) return;
    seen.current = rows;
    if (rows !== undefined) void qc.invalidateQueries({ queryKey: REVIEWING_COUNT_KEY });
  }, [qc, rows]);
  return useQuery({
    queryKey: REVIEWING_COUNT_KEY,
    queryFn: REVIEWING_COUNT_FN,
    enabled,
    staleTime: 60_000,
  });
}

/// How many fields GitHub refused on the last poll, or 0.
///
/// Advisory, like `useTruncation`. GitHub answered with usable data and
/// a complaint that it could not compute all of it; the list is real but
/// short, and saying so beats either hiding it or -- as v3.2.5 did --
/// discarding the data and showing nothing.
export function useIncomplete(): number {
  const [refused, setRefused] = useState(0);

  useEffect(() => {
    let unlisten: UnlistenFn | undefined;
    let cancelled = false;
    listen<number>("prs-incomplete", (e) => setRefused(e.payload)).then(
      (fn) => {
        if (cancelled) safeUnlisten(fn);
        else unlisten = fn;
      },
      // Same tolerance as truncation: an advisory notice must not break
      // the page when the event bridge is absent.
      () => {},
    );
    return () => {
      cancelled = true;
      safeUnlisten(unlisten);
    };
  }, []);

  return refused;
}

/// How many pull requests the review list is MISSING: `0` once complete,
/// `null` when completeness cannot be established, `undefined` unchecked.
///
/// The 100 -> 50 fallback returns a short list and everything
/// downstream presented it as complete. The v3.5.3 diagnostic log
/// caught the consequence on a real machine: 50 pull requests shown
/// against a count of 62, with twelve gone and nothing to say so. That
/// is almost certainly the "numbers are off" report -- the sidebar
/// badge and the panel come from different queries, and only one of
/// them got truncated.
///
/// Advisory, like `useTruncation` and `useIncomplete`: the pull
/// requests that arrived are real, so the list is shown and annotated
/// rather than replaced with an error.
///
/// `undefined` until a receipt or event reports -- not yet checked, so no
/// claim either way. It used to start at `0`, which means "nothing
/// missing", and presented an unchecked list as a confirmed census until
/// the first event (#1964). `useTruncation` already had it right.
export function useReviewShortfall(): number | null | undefined {
  const receipt = useSourceRefresh("reviewing");
  const [short, setShort] = useState<number | null>();

  useEffect(() => {
    let unlisten: UnlistenFn | undefined;
    let cancelled = false;
    listen<number | null>("reviewing-short", (e) => setShort(e.payload)).then(
      (fn) => {
        if (cancelled) safeUnlisten(fn);
        else unlisten = fn;
      },
      // Same tolerance as the other advisories: a notice must not break
      // the page when the event bridge is absent.
      () => {},
    );
    return () => {
      cancelled = true;
      safeUnlisten(unlisten);
    };
  }, []);

  const fromReceipt = receiptAdvisory(receipt, "missing");
  return fromReceipt === undefined ? short : fromReceipt;
}

/// GitHub's true open-PR count, when it exceeds what the poll fetched.
///
/// `undefined` until the first poll reports; `null` when completeness cannot
/// be established, GitHub's count while short, and `0` once complete. The zero
/// matters: the loop emits on every tick so a recovered poll can take the notice
/// back, and holding the last non-zero value left "showing 8 of 29" over
/// a complete list until relaunch (#745).
export function useTruncation(): number | null | undefined {
  const receipt = useSourceRefresh("authored");
  const [total, setTotal] = useState<number | null>();

  useEffect(() => {
    let unlisten: UnlistenFn | undefined;
    let cancelled = false;
    // Tolerate a host without Tauri's event bridge (tests that do not opt
    // into mocked events, and any non-Tauri render). Truncation is an
    // advisory notice; failing to subscribe must not break the page.
    listen<number | null>("prs-truncated", (e) => setTotal(e.payload)).then(
      (fn) => {
        if (cancelled) safeUnlisten(fn);
        else unlisten = fn;
      },
      () => {},
    );
    return () => {
      cancelled = true;
      safeUnlisten(unlisten);
    };
  }, []);

  const fromReceipt = receiptAdvisory(receipt, "total");
  return fromReceipt === undefined ? total : fromReceipt;
}

/// Branches for one repository, fetched only when it is selected.
///
/// Measured at ~9s on a 675-branch repository, most of it the patch-id
/// comparison that finds squash merges. Scanning every repository up
/// front is not an option, and `staleTime` is deliberately short: the
/// answer is about deletability, and a stale "safe to delete" is the
/// one wrong answer that costs work.
export function useBranches(repoPath: string | undefined) {
  return useQuery({
    queryKey: ["branches", repoPath],
    queryFn: () => listBranches(repoPath!),
    enabled: !!repoPath,
    // 10 seconds, deliberately, and not to be lengthened. This page
    // decides whether a branch is safe to DELETE, and a stale "yes" is
    // the expensive mistake. Streaming (#657) changes what the page can
    // show DURING a scan; it does not change how long an answer stays
    // trusted after one.
    staleTime: 10_000,
  });
}

/// What a running branch scan has reported so far.
///
/// `total` is `null` until the scan says how many branches it is about
/// to classify. Once it has, `classified` climbing towards `total` is
/// the page's evidence that the stream is alive — and a `classified`
/// that stops short of `total` is the page's evidence that it is not.
export interface BranchScanState {
  /// Every row, in final order, verdicts filling in as they arrive.
  branches: Branch[];
  /// How many the scan said it would classify, or `null` before it did.
  total: number | null;
  /// How many verdicts have arrived.
  classified: number;
}

const IDLE_SCAN: BranchScanState = { branches: [], total: null, classified: 0 };

/// Branch rows as the desktop classifies them, for the cold visit.
///
/// # Why this exists next to `useBranches` rather than inside it
///
/// `useBranches` is the AUTHORITY: its resolved value is the completed
/// scan, and it is what the delete controls read. This hook is a view
/// of the same work in flight. Keeping them separate is what stops
/// streamed data becoming the basis of a deletion — the frames land
/// here, never in the query cache, so `delete_local`'s re-check against
/// an uncached `scan` remains the only thing a deletion is gated on.
///
/// The cold visit is the case it exists for. #682's cache fixed the
/// repeat visit and structurally cannot fix the first one: there is
/// nothing to serve. The desktop already does this work per branch and
/// in parallel, so every verdict is complete the moment its thread
/// finishes; before this they simply all waited for the slowest.
///
/// Frames for another repository are dropped. The event is app-global
/// and a scan is per-repository, so without the check a page that
/// switched repositories mid-scan would fold the old one's verdicts
/// into the new one's rows.
export function useBranchScan(repoPath: string | undefined): BranchScanState {
  // The repository is held IN the state, not merely in the effect's
  // dependency list. A new repository must start from nothing, and
  // resetting from inside the effect would be a synchronous `setState`
  // during an effect -- a cascading render, and one that paints the
  // previous repository's rows for a frame first. Held here, the reset
  // is a comparison during render instead.
  const [held, setState] = useState<BranchScanState & { repo?: string }>(IDLE_SCAN);
  const state = held.repo === repoPath ? held : IDLE_SCAN;

  useEffect(() => {
    if (!repoPath) return;

    let unlisten: UnlistenFn | undefined;
    let cancelled = false;
    listen<BranchScanFrame>("branch-scan-progress", (e) => {
      const f = e.payload;
      if (f.repo !== repoPath) return;
      setState((was) => {
        // Frames for the repository we are no longer showing cannot
        // reach here (the guard above), but a frame arriving while the
        // held state still describes the PREVIOUS one must build on
        // nothing rather than on those rows.
        const prev = was.repo === repoPath ? was : IDLE_SCAN;
        if (f.kind === "listed") {
          // A fresh listing REPLACES rather than merges: it is the
          // start of a new scan, and carrying verdicts over from the
          // previous one would show answers computed against refs that
          // have since moved.
          return { repo: repoPath, branches: f.branches, total: f.total, classified: 0 };
        }
        const byName = new Map(f.verdicts);
        // Counted from the rows actually updated, not from
        // `verdicts.length`. A frame that arrives before its listing —
        // or names a branch the listing did not — must not advance a
        // count the user reads as "this many rows are answered".
        let landed = 0;
        const branches = prev.branches.map((b) => {
          const d = byName.get(b.name);
          if (d === undefined || b.deletable.kind !== "pending") return b;
          landed += 1;
          return { ...b, deletable: d };
        });
        return { ...prev, repo: repoPath, branches, classified: prev.classified + landed };
      });
    }).then(
      (fn) => {
        if (cancelled) safeUnlisten(fn);
        else unlisten = fn;
      },
      () => {},
    );
    return () => {
      cancelled = true;
      safeUnlisten(unlisten);
      unlisten = undefined;
    };
  }, [repoPath]);

  // Narrowed on the way out: `repo` is bookkeeping for the reset above,
  // not something a caller should read or compare against.
  return useMemo(
    () => ({
      branches: state.branches,
      total: state.total,
      classified: state.classified,
    }),
    [state.branches, state.total, state.classified],
  );
}

/// What a running branch deletion has reported so far, or `null` when
/// none is running.
///
/// The phase is the point. A deletion re-checks every branch against a
/// fresh scan before touching anything, and that scan is the slow half
/// — so a single counter would report 0 of 562 throughout the part
/// that takes the minutes (#724). `checking` and `deleting` are
/// separate states so the page can say which wait the user is in.
export type BranchDeleteState =
  | { phase: "checking"; done: number; total: number }
  | { phase: "deleting"; done: number; total: number; failed: number };

/// How far a bulk branch deletion has got, or `null` when idle.
///
/// # Why this is not `useRemovalProgress` with different words
///
/// The worktree removal is N sequential deletions and one counter
/// describes it honestly. A branch deletion is not: it opens with a
/// full uncached scan of the repository — the safety gate, ~64ms per
/// branch — and only then starts deleting. Reported as one number that
/// gate would hold the count at zero for minutes, which is exactly the
/// "ran for ten minutes with no progress" that was reported. Two
/// phases, because there are two.
///
/// Never inferred from whether frames are still arriving: a dead run
/// stops sending too, so traffic cannot distinguish a stall from an
/// ending. This clears when the deleting phase reaches its total, and
/// the caller clears it on settle — the promise resolving is the only
/// thing that actually proves the run is over.
///
/// Frames for another repository are dropped, the same reason
/// `useBranchScan` drops them: the event is app-global, the work is
/// per-repository.
export function useBranchDeleteProgress(
  repoPath: string | undefined,
): BranchDeleteState | null {
  const [state, setState] = useState<(BranchDeleteState & { repo?: string }) | null>(null);

  useEffect(() => {
    if (!repoPath) return;

    let unlisten: UnlistenFn | undefined;
    let cancelled = false;
    listen<BranchDeleteFrame>("branch-delete-progress", (e) => {
      const f = e.payload;
      if (f.repo !== repoPath) return;
      if (f.kind === "checking") {
        setState({ repo: repoPath, phase: "checking", done: f.done, total: f.total });
        return;
      }
      // Cleared on the last one rather than leaving "562 of 562" up
      // after the work is over — the same rule `useRemovalProgress`
      // follows. The failure count is not lost with it: the outcomes
      // arrive with the promise and are reported per branch.
      setState(
        f.done >= f.total
          ? null
          : {
              repo: repoPath,
              phase: "deleting",
              done: f.done,
              total: f.total,
              failed: f.failed,
            },
      );
    }).then(
      (fn) => {
        if (cancelled) safeUnlisten(fn);
        else unlisten = fn;
      },
      () => {},
    );
    return () => {
      cancelled = true;
      safeUnlisten(unlisten);
      unlisten = undefined;
    };
  }, [repoPath]);

  // A frame that arrived for the previous repository must not describe
  // this one. Compared during render rather than reset in an effect,
  // which would paint the stale phase for a frame first.
  const live = state !== null && state.repo === repoPath ? state : null;

  // Narrowed on the way out: `repo` is bookkeeping for the reset above,
  // not something a caller should read or compare against — the same
  // shape `useBranchScan` returns.
  return useMemo(() => {
    if (live === null) return null;
    return live.phase === "checking"
      ? { phase: "checking" as const, done: live.done, total: live.total }
      : {
          phase: "deleting" as const,
          done: live.done,
          total: live.total,
          failed: live.failed,
        };
  }, [live]);
}

/// Surface the outcome of a background update run.
///
/// The run continues regardless of what is on screen (#495), so the
/// result has to find the user rather than the other way round. A
/// pull request that actually exists gets a toast whose action opens
/// it in My pull requests; a run that stopped at the worktree says so
/// without claiming one is coming.
/// Report a finished run, however it was learned about.
///
/// Shared by the `update-run-done` listener and by the resume read that
/// asks how a run ended after a suspension -- the two describe the same
/// event and must say the same thing. A phone that slept through a run
/// gets this from `update_run_state` instead of from the stream it was
/// not holding.
function reportRunOutcome(
  d: UpdateRunDone,
  qc: QueryClient,
  setView: (v: View) => void,
  selectPr: (pr: { repo: string; number: number }) => void,
): void {
  // Refresh whatever the run changed, whichever way it ended.
  void qc.invalidateQueries({ queryKey: ["packages"] });
  void qc.invalidateQueries({ queryKey: ["worktrees"] });

  // Stopped by the user: neither a success nor a failure, and saying
  // either would be wrong. The packages that landed before the stop
  // really did land, and the worktree holding them still exists.
  if (d.cancelled) {
    toast.info("Update run stopped", {
      description:
        d.applied === 0
          ? "Nothing had been applied yet."
          : `${d.applied} package${d.applied === 1 ? "" : "s"} were applied before it stopped, in ${d.branch ?? "the worktree"}.`,
    });
    return;
  }

  if (d.url !== null) {
    const pr = prFromUrl(d.url);
    toast.success("Package update pull request is ready", {
      description:
        d.failed === 0
          ? `${d.applied} package${d.applied === 1 ? "" : "s"} updated.`
          : `${d.applied} updated, ${d.failed} could not be.`,
      // Only offered when the URL parses. A button that silently
      // does nothing is worse than no button.
      action: pr
        ? {
            label: "Open",
            onClick: () => {
              setView("my-prs");
              selectPr(pr);
            },
          }
        : undefined,
    });
    return;
  }

  // No pull request. Never phrased as though one is on its way.
  toast.warning("Updates applied, but no pull request was opened", {
    description: d.error ?? undefined,
  });
}

export function useUpdateRunOutcome(): void {
  const setView = useFilters((s) => s.setView);
  const selectPr = useFilters((s) => s.selectPr);
  const qc = useQueryClient();

  useEffect(() => {
    let unlisten: UnlistenFn | undefined;
    let cancelled = false;
    // GUARDED. `listen` reaches into the Tauri runtime and throws
    // outside it, and this hook runs at the app level rather than
    // behind a view -- so without this every App test would have to
    // mock it, which is a mock that exists only to stop a crash.
    let started: Promise<UnlistenFn>;
    try {
      started = listen<UpdateRunDone>("update-run-done", (e) => {
        reportRunOutcome(e.payload, qc, setView, selectPr);
      });
    } catch {
      return;
    }
    started.then(
      (fn) => {
        if (cancelled) safeUnlisten(fn);
        else unlisten = fn;
      },
      () => {},
    );
    return () => {
      cancelled = true;
      if (unlisten) safeUnlisten(unlisten);
    };
  }, [setView, selectPr, qc]);
}

/// Stop a background update run.
///
/// It stops after the package it is on, so this resolving means "asked
/// to stop", not "stopped". The terminal `update-run-done` -- carrying
/// `cancelled: true` -- is what says it actually has.
export function useCancelUpdateRun(): (repoPath: string) => Promise<void> {
  return useCallback((repoPath: string) => cancelUpdateRun(repoPath), []);
}

/// Catch up on a run that ended while nobody was listening.
///
/// `useUpdateRunOutcome` hears the terminal event -- if the app is
/// there to hear it. A phone is often not: `src-mobile/src/background.rs`
/// is explicit that a suspended app holds no `/v1/events` stream, so a
/// run started and then backgrounded delivers its progress and its
/// outcome to nobody. Without this a phone could start a run and never
/// learn how it ended, which is most of why #626 held the action back
/// from the phone in the first place.
///
/// Asks on mount and on every return to the foreground, for the repo
/// currently selected. Reports a finished run once: `seen` keeps a
/// second foreground from re-toasting an outcome already shown, which
/// on a phone would otherwise fire on every app switch.
export function useUpdateRunResume(repoPath: string | undefined): void {
  const setView = useFilters((s) => s.setView);
  const selectPr = useFilters((s) => s.selectPr);
  const qc = useQueryClient();

  useEffect(() => {
    if (repoPath === undefined || repoPath === "") return;
    let live = true;
    // Outcomes already reported, so returning to the foreground twice
    // does not announce the same run twice. Keyed by branch and counts
    // rather than identity: the registry holds one outcome per repo,
    // and a NEW run in the same repo has different ones.
    let seen: string | null = null;

    const ask = () => {
      updateRunState(repoPath).then(
        (state) => {
          if (!live || state === null || state.state !== "done") return;
          const key = `${state.outcome.branch ?? ""}:${state.outcome.applied}:${state.outcome.failed}:${String(state.outcome.cancelled)}`;
          if (seen === key) return;
          seen = key;
          reportRunOutcome(state.outcome, qc, setView, selectPr);
        },
        // A desktop that predates the command, or no runtime at all.
        // The live event is the primary path; this is the backstop.
        () => {},
      );
    };

    ask();
    const onVisible = () => {
      if (document.visibilityState === "visible") ask();
    };
    document.addEventListener("visibilitychange", onVisible);
    return () => {
      live = false;
      document.removeEventListener("visibilitychange", onVisible);
    };
  }, [repoPath, qc, setView, selectPr]);
}

/// `owner/repo` and number from a pull request URL.
///
/// Returns null rather than guessing: the toast's action is only
/// offered when this parses, so a URL shape we do not recognise costs
/// a button rather than producing one that goes nowhere.
export function prFromUrl(url: string): { repo: string; number: number } | null {
  const m = /github\.com\/([^/]+\/[^/]+)\/pull\/(\d+)/.exec(url);
  if (!m) return null;
  const number = Number(m[2]);
  return Number.isFinite(number) ? { repo: m[1], number } : null;
}

/// How often the System Health view re-reads the current sample.
///
/// Five seconds, not one: what this drives is load averages and memory
/// pressure, neither of which changes meaningfully faster, and each
/// call does real work on a blocking thread reading the kernel.
const HEALTH_POLL_MS = 5_000;

/// The machine's health right now, polled only while the view is open.
///
/// `enabled` is the whole point of the signature. This is the one query
/// in the app that would otherwise keep sampling the CPU for a page
/// nobody is looking at, which the issue explicitly rules out. A
/// disabled query has its `refetchInterval` suspended by TanStack, so
/// passing `false` genuinely stops the timer rather than merely
/// discarding the result.
///
/// `refetchIntervalInBackground` is left at its default of false on
/// purpose: a minimised window stops polling too, and the Rust
/// collector's own once-a-minute sampler is what keeps the history
/// complete while nobody is watching.
export function useSystemHealth(enabled: boolean) {
  return useQuery<HealthSample>({
    queryKey: ["system-health"],
    queryFn: systemHealth,
    enabled,
    refetchInterval: enabled ? HEALTH_POLL_MS : false,
    // Just under the poll interval, so a remount within one tick paints
    // from cache instead of firing an extra sample.
    staleTime: HEALTH_POLL_MS - 1_000,
  });
}

/// The last 24 hours, for the charts.
///
/// Refetched far more slowly than the live sample: the series gains at
/// most one point a minute, so anything faster re-fetches 120 samples
/// to draw the identical line. On the phone that payload crosses the
/// LAN, which is the cost #661 was about.
export function useSystemHealthHistory(enabled: boolean) {
  return useQuery<HealthSample[]>({
    queryKey: ["system-health-history"],
    queryFn: systemHealthHistory,
    enabled,
    refetchInterval: enabled ? 60_000 : false,
    staleTime: 30_000,
  });
}

/// Every health condition true right now, for the page to show (#864).
///
/// The CPU runaway rules had no path to a screen before this hook: they
/// were evaluated on every poll and by `health_alerts`, and nothing in
/// the frontend called that command, so a 12-process runaway that ran
/// 8.5 hours produced no visible output. A rule that evaluates into
/// nothing is indistinguishable from no rule.
///
/// Cadenced with `useSystemHealthHistory` rather than the live sample
/// because it is DERIVED from that same stored series: the rules read
/// history, so asking faster than the series grows re-derives an
/// identical answer. The one exception is the aggregate CPU rule's
/// process-table read, which is why this is a command rather than
/// client-side arithmetic over the samples the charts already have.
export function useHealthAlerts(enabled: boolean) {
  return useQuery<AlertReport[]>({
    queryKey: ["health-alerts"],
    queryFn: healthAlerts,
    enabled,
    refetchInterval: enabled ? 60_000 : false,
    staleTime: 30_000,
  });
}

/// What is using this machine, polled with the rest of the view.
///
/// Read by the System Health CPU and Memory detail pages, which show the
/// machine's top processes. Named `footprint` after the "What Headstate
/// is costing" panel it once fed; #795 removed that panel and the
/// command kept its name -- see `systemFootprint` in `api/tauri.ts`.
///
/// Shares `HEALTH_POLL_MS` with `useSystemHealth` deliberately. The two
/// answer halves of one question -- "is the machine busy" and "what is
/// making it busy" -- and a reader compares them directly: the CPU page
/// puts a percentage above the process list that explains it. On
/// different cadences that pair would describe two different instants,
/// so a process could appear at 400% beside a CPU figure taken before it
/// started.
///
/// Safe on that cadence because the Rust side is a kernel read of the
/// already-open process table: no subprocess, no directory walk. No
/// disk-sizing hook shares this timer and none may -- `size_worktrees`
/// and its three siblings take seconds to tens of seconds, and the whole
/// point of #661 is that a slow command on a timer is the failure. They
/// are driven from explicit actions on the Worktrees, Artifacts and
/// Docker pages instead.
///
/// `enabled` for the same reason as its two neighbours: a disabled
/// query has its `refetchInterval` suspended by TanStack, so passing
/// `false` genuinely stops the timer rather than discarding results.
export function useSystemFootprint(enabled: boolean) {
  return useQuery<Footprint>({
    queryKey: ["system-footprint"],
    queryFn: systemFootprint,
    enabled,
    refetchInterval: enabled ? HEALTH_POLL_MS : false,
    staleTime: HEALTH_POLL_MS - 1_000,
  });
}

/// How long ONE per-process network reading takes, on macOS.
///
/// Not a guess and not a timeout: `nettop` samples for a full interval
/// before it prints anything, and `-L 1` waits that interval out.
/// Measured at 5.06-5.25s across every flag combination that might have
/// shortened it (`-s 1`, `-d`), against 0.08s of CPU -- it is a sleep,
/// not work.
///
/// Exported for the view, which needs it to tell the user how long the
/// wait will be. A page that says "about five seconds" while the code
/// believes something else is a page that will eventually lie, so the
/// number the UI quotes and the number this cadence is built on are one
/// constant.
export const NET_PROCESSES_SAMPLE_MS = 5_000;

/// How often the Network page re-reads which processes are using the
/// network (#718).
///
/// # Not `HEALTH_POLL_MS`, and this is the whole design decision
///
/// The shared health poll is five seconds. One reading here takes ~5.1
/// seconds, so on that timer every call would OUTLIVE the interval that
/// spawned it: `nettop` processes would overlap continuously and the
/// machine would permanently host one or more of them for as long as
/// the app was open. That is #661's rule -- a slow command on a shared
/// timer is the failure -- met in its worst available form, so this
/// reading gets its own command and its own cadence.
///
/// # Why fifteen seconds
///
/// It has to be comfortably more than one reading takes, so at most one
/// `nettop` is ever alive: 15s leaves ~10s of quiet between readings,
/// which absorbs a slow machine without the two ever overlapping. And
/// it cannot be much longer, because the rates on this panel come from
/// DIFFERENCING consecutive readings -- a 60s cadence would average
/// every burst over a minute and show a link that spiked as a link that
/// hummed.
///
/// The duty cycle that buys: about a third of wall-clock time with a
/// `nettop` running, but at 0.08s of CPU per reading it is ~0.5% of one
/// core -- and only while somebody is looking at this one page.
///
/// # `enabled` is what makes that acceptable
///
/// This is the most expensive reading in the app that is on any timer
/// at all, so the timer must not exist unless the page is open. The
/// Network detail component is the only caller and passes `true` only
/// while it is mounted; TanStack genuinely suspends the
/// `refetchInterval` of a disabled query rather than merely discarding
/// its results, so navigating away stops the subprocess rather than
/// hiding it.
///
/// `refetchIntervalInBackground` stays at its default of false: a
/// minimised window must not keep spawning these, and unlike the health
/// sampler there is no history being filled in the meantime, so nothing
/// is lost by stopping.
export const NET_PROCESSES_POLL_MS = 15_000;

/// Which processes are using the network, on the Network page's own
/// cadence (#718).
///
/// # The two honesty problems this hook's shape exists to serve
///
/// 1. **The first reading takes ~5 seconds to arrive.** `isPending` is
///    therefore a five-second state, not a flicker, and the view is
///    required to explain it rather than spin. `NET_PROCESSES_SAMPLE_MS`
///    is exported so it can quote the real number.
/// 2. **One reading is not a rate.** The counts are cumulative since
///    each process started, so a rate needs two readings differenced --
///    putting the first rate ~20s after the page opens (one 5s reading,
///    a 15s cadence, a second 5s reading). The view says so.
///
/// `keepPreviousData` is deliberately NOT used, and `staleTime` is set
/// so a remount inside one cadence paints from cache instead of firing
/// another five-second subprocess.
export function useNetworkProcesses(enabled: boolean) {
  return useQuery<NetProcess[]>({
    queryKey: ["system-network-processes"],
    queryFn: systemNetworkProcesses,
    enabled,
    refetchInterval: enabled ? NET_PROCESSES_POLL_MS : false,
    // Just under the cadence, for the same reason as the health poll --
    // and it matters more here, because the extra call it prevents is
    // a five-second subprocess rather than a kernel read.
    staleTime: NET_PROCESSES_POLL_MS - 1_000,
    // One reading is expensive enough that retrying a failure three
    // times would cost fifteen seconds of subprocesses to reach the
    // same error message. The cadence itself is the retry.
    retry: false,
  });
}
