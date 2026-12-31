import { useMeasurementsEnabled } from "./api/clientMeasurements";
import { JiraProvider } from "./components/jira/JiraContext";
import { useNoTicketIndex } from "./components/jira/useJiraValue";
import { filterNoTicket } from "./lib/jira/noTicket";
import { capabilityOff } from "./components/viewMenu";
import { JiraSidebar } from "./components/jira/JiraSidebar";
import { JiraPage } from "./components/jira/JiraPage";
import { GoToTicketDialog, GoToTicketEntry } from "./components/jira/GoToTicketDialog";
import { useGoToTicket } from "./store/goToTicket";
import { useSettingsMenu } from "./api/settingsMenu";
import { useFollowJiraLinks } from "./api/jira";
import { ReviewMeasurementProvider } from "./api/reviewMeasurement";
import { connectNotificationNavigation } from "./lib/notificationNavigation";
import { listen } from "./api/transport";
import { takeNotificationPr } from "./api/tauri";
import type { PullRequest } from "./types/pr";
import { useGitLabInvalidation } from "./api/gitlabInvalidation";
import { prIdentity, prKey } from "./lib/prIdentity";
import { emit } from "@tauri-apps/api/event";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { Menu } from "lucide-react";
import { lazy, Suspense, useEffect, useRef, useState } from "react";
import { useQuery } from "@tanstack/react-query";
import {
  usePullRequests,
  useRefreshFromGesture,
  useRefreshRequested,
  useReviewing,
  useReviewingCount,
  useViewCadence,
  useTruncation,
  useIncomplete,
  useReviewShortfall,
  usePollError,
  useUpdateRunOutcome,
  useUpdateRunResume,
  useUiPrefs,
} from "./api/hooks";
import { useReviewingDiag } from "./api/diag";
import { useScrollReset } from "./lib/scrollReset";
import { FilterBar } from "./components/FilterBar";
import { NudgeWizard } from "./components/NudgeWizard";
import { PrioritiesStrip } from "./components/PrioritiesStrip";
import { ReadyStrip } from "./components/ReadyStrip";
import { CourtStrip } from "./components/CourtStrip";
import { PrDetailView } from "./components/PrDetailView";
import { PrDetailNavigation } from "./components/PrDetailNavigation";
import { BulkBar } from "./components/BulkBar";
import { PrList } from "./components/PrList";
import { ReviewChips } from "./components/ReviewChips";
import { TriageChips } from "./components/TriageChips";
import { WorktreeSidebar } from "./components/WorktreeSidebar";
import { ArtifactsPage } from "./components/ArtifactsPage";
import { ArtifactSidebar } from "./components/ArtifactSidebar";
import { PackagesPage } from "./components/PackagesPage";
import { ClaudeMdPage } from "./components/ClaudeMdPage";
import { ClaudeCodePage } from "./components/ClaudeCodePage";
import { ClaudeCodeSidebar } from "./components/ClaudeCodeSidebar";
import { RepoPickerSidebar } from "./components/RepoPickerSidebar";
import { noBranchesReason, notBrowsableReason } from "./lib/repoOverview";
import { RepositoriesPage } from "./components/RepositoriesPage";
import { DockerPage } from "./components/DockerPage";
import { DockerSidebar } from "./components/DockerSidebar";
import { BranchesPage } from "./components/BranchesPage";
import { WorktreesPage } from "./components/WorktreesPage";
import { QueryError } from "./components/QueryError";
import { errorMessage } from "@/lib/queryErrorMessage";
import { commandError } from "./lib/errorKind";
import { sourceBanner } from "./lib/notAskedRemedy";
import { ViewErrorBoundary } from "./components/ViewErrorBoundary";
import { RepoSidebar } from "./components/RepoSidebar";
import { StatusBar } from "./components/StatusBar";
import { SystemHealthSidebar } from "./components/SystemHealthSidebar";
import { ConnectionBanner } from "./components/ConnectionBanner";
import { StaleRibbon } from "./components/StaleRibbon";
import { SessionNotifications } from "./components/SessionNotifications";
import { IS_DESKTOP_BUILD, IS_MOBILE_BUILD } from "./lib/target";
import { usePullToRefresh } from "./lib/usePullToRefresh";
import { useStickyHeaderOffset } from "./lib/useStickyHeaderOffset";
import { PullIndicator } from "./components/PullIndicator";
import { Sheet, SheetContent, SheetTitle } from "./components/ui/sheet";
import { applyFilters, hasActiveFilters, sortPrs } from "./lib/derive";
import { shortcutFor } from "./lib/shortcuts";
import { activeRowCursor, nextCursor, type RowCursorTarget } from "./lib/rowCursor";
import { useIsMobile } from "./lib/useIsMobile";
import { relativeSeconds } from "./lib/time";
import { useGitHubAuthAvailable, useGitLabViewer } from "./api/authAvailability";
import { setSourceSelection } from "./api/tauri";
import { useGitLabQueue } from "./api/gitlabQueues";
import { getGitLabHost } from "./api/gitlabHost";
import { usePhoneGitHubRefresh, useSourceRefresh } from "./api/sourceRefreshHooks";
import { useSourceSelection } from "./store/sourceSelection";
import { GitLabSummary, SourceQueue, SourceRepoSidebar } from "./components/SourceQueue";
import { MOBILE_HIDDEN_VIEWS, useActiveFilters, useFilters, viewLabel } from "./store/filters";

const SystemHealthPage = lazy(() =>
  import("./components/SystemHealthPage").then((m) => ({
    default: m.SystemHealthPage,
  })),
);
/// The THIRD chart-carrying route (#921), and the reason the comment above
/// says "two" no longer holds.
///
/// `ClaudeOverviewPage` reaches `recharts` through `stats/SessionsChart` ->
/// `ui/chart`, so it belongs behind the same boundary for the same measured
/// reason: the launch chunk is 31% smaller with the charting library off
/// it, and the median time to React's first commit ~8ms faster.
///
/// The trap #921 names, restated because it is what makes this line easy to
/// get wrong: `App.lazy.test.tsx` reads `App.tsx?raw` and checks the SOURCE
/// SHAPE of this table, so a new charting route omitted from its `it.each`
/// list passes here while regressing the bundle, until
/// `scripts/check-launch-size.py` measures the build in CI (#2143). The
/// entry was added in the same change as this line, and the claim was
/// verified on the build output rather than inferred: `VITE_TARGET=mobile
/// yarn build`, then `grep -c recharts` over each chunk.
///
/// Note that the SESSIONS page (#917) is deliberately NOT lazy while this
/// one is. They are different destinations behind one view id, and the
/// split is the point: the page you open to get work back after a crash
/// must not wait on a chunk fetch, and the page you open to look at charts
/// can.
const ClaudeOverviewPage = lazy(() =>
  import("./components/ClaudeOverviewPage").then((m) => ({
    default: m.ClaudeOverviewPage,
  })),
);
/// The FOURTH chart-carrying route (#1075).
///
/// `ClaudePluginsPage` reaches `recharts` through `stats/PluginCallsChart`
/// -> `ui/chart`, the same path the three above reach it by, so it belongs
/// behind the same boundary for the same reason. Its entry in
/// `App.lazy.test.tsx`'s `LAZY_ROUTES` was added in the same change as this
/// line -- that table is the only gate, for the reason stated above.
const ClaudePluginsPage = lazy(() =>
  import("./components/ClaudePluginsPage").then((m) => ({
    default: m.ClaudePluginsPage,
  })),
);

/// What fills a lazy view's frame while its chunk arrives.
///
/// Deliberately NOT a spinner, and deliberately not the stats skeleton
/// either. A spinner on a local webview flashes for a frame and reads as
/// jank; the stats skeleton is chart-shaped, so showing it for a chunk
/// fetch would claim a layout that the System Health page does not have.
///
/// An empty frame of the right height is what is left: the page's own
/// loading states take over the instant its module evaluates, and they
/// are the ones that know what shape the content is.
function ViewLoading() {
  return <div className="min-h-40" aria-busy="true" />;
}

/// The assembled app shell. `AuthGate` already wraps this component once in
/// `main.tsx` -- it is not repeated here, so there is exactly one
/// `get_auth_state` query and one `usePollError` subscription (and
/// therefore one error banner) per window.
export default function App() {
  useEffect(() => {
    if (!IS_DESKTOP_BUILD) return;
    let disposed = false;
    const controller = new AbortController();
    let stop: (() => void) | undefined;
    void connectNotificationNavigation(
      (wake) => listen("notification-pr-pending", wake),
      takeNotificationPr,
      controller.signal,
    ).then((disconnect) => { if (disposed) disconnect(); else stop = disconnect; }).catch((error: unknown) => console.error("Could not listen for notification clicks", error));
    return () => { disposed = true; controller.abort(); stop?.(); };
  }, []);
  useGitLabInvalidation();
  useSettingsMenu();
  const selection = useSourceSelection((s) => s.selection);
  const setSelection = useSourceSelection((s) => s.setSelection);
  const sourceRepoKey = useSourceSelection((s) => s.repoKey);
  const githubEnabled = selection !== "gitlab";
  const gitlabEnabled = selection !== "github";
  const gitlabHost = useQuery({
    queryKey: ["gitlab-host"], queryFn: getGitLabHost, retry: false,
    // A paired phone stays open while the desktop host setting changes.
    // Recheck it on the phone's queue cadence so its next requests use the
    // new host and the old host's rows disappear together.
    refetchInterval: IS_MOBILE_BUILD ? 60_000 : false,
    refetchOnWindowFocus: IS_MOBILE_BUILD ? "always" : true,
  });
  const [sourceSelectionError, setSourceSelectionError] = useState<string | null>(null);
  useEffect(() => {
    if (!IS_DESKTOP_BUILD) return;
    void setSourceSelection(selection).then(
      () => setSourceSelectionError(null),
      (error: unknown) => setSourceSelectionError(error instanceof Error ? error.message : String(error)),
    );
  }, [selection]);
  usePhoneGitHubRefresh(githubEnabled);
  const githubAuthAvailable = useGitHubAuthAvailable();
  const gitlabViewer = useGitLabViewer();
  const previousGitLabViewer = useRef(gitlabViewer);
  useEffect(() => {
    if (previousGitLabViewer.current !== gitlabViewer) {
      const hadVerifiedViewer = previousGitLabViewer.current != null;
      previousGitLabViewer.current = gitlabViewer;
      if (hadVerifiedViewer && useFilters.getState().selectedPr?.source?.provider === "gitlab") useFilters.getState().selectPr(null);
      useSourceSelection.getState().setRepoKey(null);
    }
  }, [gitlabViewer]);
  const {
    data: prs = [],
    // The same field without the default: absent is not empty (#2134).
    data: authoredRows,
    staleSecs: authoredStaleSecs,
    savedOwner: authoredSavedOwner,
    isLoading,
    isError,
    error,
    refetch,
    dataUpdatedAt,
  } = usePullRequests(githubEnabled);
  const filters = useActiveFilters();
  // Field by field, never the whole store: the shell re-rendered for every
  // cursor move and every ticked row (#2142).
  const storedView = useFilters((s) => s.view);
  const selectedPr = useFilters((s) => s.selectedPr);
  const selectPr = useFilters((s) => s.selectPr);
  const clearChecked = useFilters((s) => s.clearChecked);
  const applyPreset = useFilters((s) => s.applyPreset);
  // Which of the Claude Code view's two pages is showing. Read here
  // rather than inside a page because the SPLIT is the route: sessions
  // and overview get different wrappers and only one of them is lazy.
  const claudePage = useFilters((s) => s.claudePage);
  const isMobile = useIsMobile();
  const { prefs } = useUiPrefs();
  const measurementEnabled = useMeasurementsEnabled();
  // A switched-off capability has no page behind it, so the shell moves
  // off it -- the same rule `ViewSwitcher` applies to the menu.
  const view =
    (IS_MOBILE_BUILD && MOBILE_HIDDEN_VIEWS.has(storedView)) ||
    capabilityOff(storedView, prefs)
      ? "my-prs"
      : storedView;
  // The sidebar is a sheet on the phone, opened from a button in the
  // header. Any navigation closes it: the point of picking a repo is
  // to look at it, and a sheet still covering the list would hide the
  // very thing that was picked. "Open" is therefore recorded AGAINST
  // the place it was opened from, so moving anywhere else makes it
  // closed by derivation rather than by an effect that runs a render
  // late.
  //
  // `panel` is gone from this key with the axis itself (#852). It had been
  // contributing a constant since #326 removed the Builds page -- nothing
  // ever set anything but `"list"` -- so every value of this key carried
  // the same literal, and dropping it changes no behaviour. Kept in mind
  // rather than silently: this key's job is to name every axis that
  // changes WHERE you are, so a reader should know why one of them left.
  const navKey = JSON.stringify([view, filters.repo, selection, sourceRepoKey]);
  const [navOpenedAt, setNavOpenedAt] = useState<string | null>(null);
  const navOpen = navOpenedAt === navKey;
  const setNavOpen = (open: boolean) => setNavOpenedAt(open ? navKey : null);
  // The main panel is the scroll container for every view, so the reset
  // hangs off it rather than off each page.
  const mainRef = useRef<HTMLElement>(null);
  // The app header is `sticky top-0` INSIDE that same scroll container,
  // so every other sticky in it has to be offset by the header's height
  // or it pins underneath and is painted over (#1278).
  const appHeaderRef = useRef<HTMLElement>(null);
  // Pull-to-refresh, mobile build only. The desktop has `r` and the
  // tray's "Refresh now"; a phone has neither, and the poll loop that
  // would otherwise correct a stale list runs on the DESKTOP. Guarded
  // on the build rather than the viewport: a narrow desktop window
  // still has the keyboard, and attaching touch handlers to its scroll
  // container would be the same category error #598 fixed.
  //
  // `refreshNow()` directly, for the same reason `useRefreshRequested`
  // does it: invalidating `["prs"]` re-reads the SQLite snapshot the
  // poll loop just wrote, so the user would see the rows they were
  // already looking at. Pull to refresh has to mean "ask GitHub now".
  const refreshGitHubFromGesture = useRefreshFromGesture();
  const gitlabAuthored = useGitLabQueue("authored", gitlabEnabled && !!gitlabHost.data, gitlabHost.data ?? "");
  const gitlabReviewing = useGitLabQueue("reviewing", gitlabEnabled && !!gitlabHost.data, gitlabHost.data ?? "");
  const refreshFromGesture = async () => {
    await Promise.all([
      ...(githubEnabled ? [refreshGitHubFromGesture()] : []),
      ...(gitlabEnabled ? [gitlabAuthored.refresh(), gitlabReviewing.refresh()] : []),
    ]);
  };
  const pull = usePullToRefresh(mainRef, refreshFromGesture, IS_MOBILE_BUILD);
  // Publishes the app header's measured height onto `<main>` as
  // `--app-header-h`, which is what the stickies below it use as `top`.
  useStickyHeaderOffset(mainRef, appHeaderRef);
  // Every axis that changes WHAT is rendered, and nothing that merely
  // changes the data within it. A poll tick refreshing the same list
  // must not scroll the user away from what they are reading.
  // `panel` dropped here too (#852), and for the same reason as `navKey`
  // above: it had been a constant in this string since #326, so it could
  // never have been one of the axes this key exists to watch.
  useScrollReset(
    mainRef,
    `${view}|${filters.repo ?? ""}|${selectedPr ? prKey(selectedPr) : ""}`,
  );

  // The tray's "Refresh now" menu item only emits `refresh-requested`; this
  // is what actually makes it do anything (see the hook's own comment).
  useRefreshRequested(githubEnabled);
  useViewCadence(view);
  const truncatedTotal = useTruncation();
  const refusedFields = useIncomplete();
  const reviewShortfall = useReviewShortfall();
  // At the APP level, not in the wizard: the run outlives the modal
  // that started it, and the user is expected to be elsewhere by the
  // time it finishes (#495).
  useUpdateRunOutcome();
  // And the catch-up for a run whose outcome arrived while the app
  // was not listening -- which on a phone is any run it slept
  // through, since a suspended app holds no event stream.
  useUpdateRunResume(filters.repo);
  const pollError = usePollError();
  // The LIST only where it is rendered. The badge below uses a count
  // query instead, so Docker and Worktrees no longer fetch 100 pull
  // requests to display a number.
  // `isLoading` is taken from the query that feeds the CURRENT view.
  // Only the authored query's was used, and it has already resolved by
  // the time anyone reaches To review -- so switching there showed an
  // empty list with no indication anything was happening, for as long
  // as the request took.
  const reviewingQuery = useReviewing(view === "to-review" && githubEnabled);
  const {
    data: reviewing = [],
    isLoading: reviewingLoading,
    isError: reviewingError,
    error: reviewingErr,
    refetch: refetchReviewing,
    isRefreshing: reviewingRefreshing,
    isFromCache: reviewingFromCache,
    staleSecs: reviewingStaleSecs,
    savedOwner: reviewingSavedOwner,
    notAsked: reviewingNotAsked,
    tokenRejected: reviewingTokenRejected,
  } = reviewingQuery;
  // DIAGNOSTIC LOGGING (Settings > diagnostic log).
  useReviewingDiag({
    enabled: view === "to-review",
    status: reviewingQuery.status,
    fetchStatus: reviewingQuery.fetchStatus,
    count: reviewingQuery.data?.length,
  });
  const { data: reviewingCount = 0 } = useReviewingCount(githubEnabled);

  // The app had no keyboard affordances at all. These three need no
  // backend change: `refresh-requested` already exists and the window
  // already hides to the tray on close.

  // Splash dismissal deliberately does NOT live here. `App` only mounts
  // when auth succeeds, so dismissing on `isSuccess` left every
  // unauthenticated machine showing the splash forever -- see AuthGate,
  // which owns it now and lifts it on any settled auth result.

  // Sorting was moved out of PrList in M3 -- it renders exactly the order
  // it's handed, so the sort dropdown in FilterBar is inert unless this
  // call site applies it.
  // The list the active view operates on. Everything downstream --
  // sidebar counts, filters, the strip -- reads this rather than `prs`,
  // so the two views share every component instead of duplicating them.
  const source = view === "to-review" ? reviewing : prs;
  const gitlabQueue = view === "to-review" ? gitlabReviewing : gitlabAuthored;
  // The desktop indexes Jira keys from the pull request lists it stores
  // (#2035); a new list means the index may have moved.
  useFollowJiraLinks(prefs?.jira_enabled ?? false, dataUpdatedAt);
  const authoredReceipt = useSourceRefresh("authored");
  const reviewingReceipt = useSourceRefresh("reviewing");
  const githubReceipt = view === "to-review" ? reviewingReceipt : authoredReceipt;
  // The authored list's rejection, classified (#1994). `usePullRequests`
  // hands back the raw rejection, so its wire marker is read and stripped
  // here; `useReviewing` already did both for its own list.
  const authoredErrorText = errorMessage(error);
  const authoredError = authoredErrorText === undefined ? undefined : commandError(authoredErrorText);
  const authoredNotAsked = isError && (authoredReceipt.phase === "not_asked" || authoredError?.kind === "not-asked");
  // GitHub refused the token (#2008): a retry would send it again, so the
  // panels and the banner offer sign-in instead of "Try again".
  const authoredTokenRejected = isError && authoredError?.kind === "expired-token";
  // The Both/GitLab banner's GitHub line, classified (#2005). It passed
  // the authored error and `pollError` through raw, so a declined request
  // read "Could not refresh GitHub" -- or showed the wire marker itself.
  // Each list answers with its own error and its own verdicts.
  const githubBanner = view === "to-review"
    ? (reviewingError ? sourceBanner(errorMessage(reviewingErr), reviewingNotAsked, reviewingTokenRejected) : null)
    : isError ? sourceBanner(authoredErrorText, authoredNotAsked)
    : pollError !== null ? sourceBanner(pollError, false) : null;
  // Whether the GitHub list on screen was MEASURED (#2134). Loading or
  // failed, it is an empty array all the same, and the strip and sidebar
  // read that as "Nothing blocked on you" and "All repositories 0". A poll
  // failure over an empty list counts too, as it does for `unreachable`.
  const githubKnown = view === "to-review"
    ? reviewingQuery.data !== undefined && !reviewingError && !(reviewingReceipt.phase === "failed" && reviewing.length === 0)
    : authoredRows !== undefined && !isError && !(pollError !== null && prs.length === 0);
  const githubCoverage = githubReceipt.coverage ?? "unknown";
  // "No ticket" (#2046) needs the Jira index, so it is applied here rather
  // than in `applyFilters`, to My PRs only, and only while Settings › Jira
  // offers it. Pull requests the index has not read yet are left out and
  // counted, never shown as having no ticket.
  const noTicketIx = useNoTicketIndex(prefs);
  const filtered = applyFilters(source, filters);
  const noTicket = view === "my-prs" && noTicketIx !== null && filters.noTicketOnly === true ? filterNoTicket(filtered, noTicketIx) : null;
  const visible = sortPrs(noTicket ? noTicket.shown : filtered, filters.sort);

  // A cursor past the end of a newly-filtered list points at nothing.
  // Clamping here rather than in the key handler means it is correct for
  // rendering too, not just for the next key press.
  //
  // Subscribes to whether it IS past the end, not to where it is, so
  // `j`/`k` does not re-render the shell (#2142).
  const cursorPastEnd = useFilters((s) => s.cursor !== null && s.cursor >= visible.length);
  const setCursor = useFilters((s) => s.setCursor);
  useEffect(() => {
    // Only while My PRs owns the cursor (#953). Another view's list is
    // a different length, and clamping its cursor against `visible` --
    // which is the PR list whatever view is on screen -- would drag a
    // sessions cursor down to the number of pull requests, or to `null`
    // when there are none. The owning view does its own clamping;
    // `nextCursor` is the shared rule.
    if (selection !== "github" || activeRowCursor() !== null) return;
    if (cursorPastEnd) {
      setCursor(visible.length > 0 ? visible.length - 1 : null);
    }
  }, [cursorPastEnd, visible.length, setCursor, selection]);

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      const action = shortcutFor(e);
      if (!action) return;
      e.preventDefault();
      if (action === "onRefresh") {
        void emit("refresh-requested", null);
      } else if (action === "onHide") {
        // Desktop only. `core:window:*` is not in the phone's
        // capabilities, so this rejects there -- unhandled, because
        // `void` drops it -- and "hide to the tray" is meaningless on a
        // platform with no tray. Guarded on the build target rather
        // than the viewport: a narrow desktop window still has a tray.
        //
        // The other shortcuts are left bound. A phone has no hardware
        // keyboard, but an iPad with one reaches them, and j/k/Enter/x
        // all do something sensible there -- it is only this branch
        // that cannot work.
        if (IS_DESKTOP_BUILD) void getCurrentWindow().hide();
      } else if (action === "onGoToTicket") {
        // From any view (#2040). The dialog itself says when Jira is not
        // ready, rather than the keys silently doing nothing.
        useGoToTicket.getState().setOpen(true);
      } else if (action === "onFocusSearch") {
        // The VISIBLE search box, not the document's first (#953).
        //
        // This was a bare `querySelector('input[type="search"]')`, a
        // global first-match. It worked on the sessions page only by
        // coincidence -- that page happens to have exactly one -- and
        // nothing asserted it, so a second search input anywhere would
        // have silently stolen `/` from whichever page came later in the
        // DOM.
        //
        // `offsetParent` is the test rather than a view lookup, because
        // the hidden inputs here are hidden by CSS: the phone's two-pane
        // views keep the list mounted under a `hidden` class so scrolling
        // back keeps its position, and Settings' sections are all
        // rendered with only one unhidden. An element inside any of those
        // has a null `offsetParent`, which is exactly "not on screen".
        //
        // Falls back to the first match when nothing is visible, so the
        // behaviour is never worse than it was.
        const boxes = [...document.querySelectorAll<HTMLInputElement>('input[type="search"]')];
        const el = boxes.find((b) => b.offsetParent !== null) ?? boxes[0];
        el?.focus();
        el?.select();
      } else {
        // The list the cursor walks, decided HERE rather than baked in
        // (#953).
        //
        // This branch used to read `visible` -- a `PullRequest[]` -- and
        // index into it with `selectPr` and a `repo#number` key, which is
        // why `j`/`k`/`Enter`/`x` worked on exactly one list of ten and
        // silently moved a PR cursor behind the other nine.
        //
        // A view that has claimed the cursor answers first; My PRs is the
        // fallback and is expressed in the same vocabulary, so there is
        // one code path rather than a special case for the original list.
        // `activeRowCursor()` is CALLED here, at keypress time, not
        // captured at mount -- the constraint #953 states explicitly,
        // and the same one the `visible` dependency below encodes.
        const registered = activeRowCursor();
        const target: RowCursorTarget = registered ?? (selection === "github" ? {
          rows: () => visible.length,
          open: (i) => {
            const pr = visible[i];
            if (pr) selectPr(prIdentity(pr));
          },
          toggle: (i) => {
            const pr = visible[i];
            if (pr) useFilters.getState().toggleChecked(prKey(pr));
          },
        } : { rows: () => 0, open: () => {} });
        const rows = target.rows();
        if (rows === 0) return;
        const { cursor, setCursor } = useFilters.getState();
        if (action === "onNext" || action === "onPrev") {
          // Clamped, not wrapped: wrapping from the bottom back to the
          // top silently moves the eye across the whole screen. The rule
          // lives in `nextCursor` now, so it is stated once and tested
          // without a DOM.
          setCursor(nextCursor(cursor, rows, action === "onNext" ? "next" : "prev"));
        } else if (cursor !== null && cursor < rows) {
          if (action === "onOpen") {
            target.open(cursor);
          } else if (action === "onToggleSelect") {
            // Optional by design: a list with no bulk action leaves
            // `toggle` out and `x` does nothing there, rather than the
            // view inventing a selection it cannot act on.
            target.toggle?.(cursor);
          }
        }
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
    // `visible` is a real dependency, not noise: the handler indexes
    // into it, so a listener bound to a stale list would move the
    // cursor through rows that are no longer on screen. Re-binding one
    // window listener per filter change is cheap; a wrong cursor is not.
  }, [selectPr, visible, selection]);

  // The priorities strip is scoped to the selected repo, matching the page
  // it sits on: on `octocat/hello-world` you want that repo's blocked PRs,
  // not a list dominated by nine other repos you are not looking at. The
  // dashboard is the whole-account view, so its strip spans every repo.
  //
  // Note this scopes by REPO only, not by the rest of the filters. Something
  // blocked on you stays blocked whether or not you happen to be filtering
  // by label, so a label filter must not hide it -- but a repo selection is
  // a change of page, and the strip should follow.
  const matchesRepository = (pr: PullRequest) => (!filters.repo || pr.repo === filters.repo) &&
    (!sourceRepoKey || JSON.stringify([pr.source?.provider ?? "github", pr.source?.host ?? "github.com", pr.repo]) === sourceRepoKey);
  const scopedForStrip = source.filter(matchesRepository);

  // Scoped the SAME WAY as `scopedForStrip`. The court strip counts
  // both lists together, so passing a repo-scoped authored list beside
  // an account-wide review queue produced a sentence with two different
  // scopes in it: "36 needs you · 18 waiting on others · of 13 open",
  // where 36 and 18 spanned every repo and 13 was one repo. That reads
  // as an arithmetic bug because it is one.
  const scopedReviewing = reviewing.filter(matchesRepository);

  // `repo` is navigation, not a filter (see the store's `reset`), so it
  // does not count -- an empty repo page should still explain itself.

  // FilterBar still sees the *unfiltered* `prs`: its label menu should offer
  // every label present across all open PRs, not shrink to only the labels
  // that survive whatever filter is already active, which would make some
  // combinations unreachable.
  const sidebar =
    view === "system-health" ? (
      // The ONLY view with no repository axis: it describes the
      // machine, so there is nothing for a repo list to pick between.
      // Rendering one of the repo sidebars here would show a column of
      // repositories whose every row is inert, or -- on a machine with
      // no scanned checkouts -- an empty picker under a heading, which
      // reads as a page that failed to load.
      //
      // What the column holds instead is the machine's own classes
      // (#687): CPU, Memory, Disk, Network, Power. Navigation within
      // the thing the view is about, which is what every other sidebar
      // in the app holds -- and the natural occupant of a column that
      // was previously the view switcher alone.
      <SystemHealthSidebar viewCounts={{ "to-review": reviewingCount }} />
    ) : view === "claude-code" ? (
      // NOT one of the repository sidebars, and not a fall-through
      // either. A Claude Code session is not scoped to a repository:
      // 665 distinct working directories over 1,461 sessions, mostly
      // deleted agent worktrees, 83% of them no longer on disk. A repo
      // picker here would be a column of inert rows -- the same
      // reasoning the `system-health` branch above states.
      //
      // What it holds instead is the view's own two pages, exactly as
      // `SystemHealthSidebar` holds the machine's classes.
      <ClaudeCodeSidebar viewCounts={{ "to-review": reviewingCount }} />
    ) : view === "packages" || view === "claude-md" || view === "repositories" || view === "branches" ? (
      // The SAME list, not a second one (#1030). `RepoPickerSidebar` is
      // already "a plain repository list, for views whose only axis is
      // 'which repo'", and the browser's only axis is which repo -- the
      // position INSIDE it is store state (#1034), not a second sidebar
      // concern.
      //
      // A copy would be a second set of the five empty arms, and #854 is
      // the shipped evidence that a second consumer of this data gets
      // them wrong: `RepoPickerSidebar` ITSELF was the missed consumer
      // when #846 fixed this defect on four surfaces. Copying it to bolt
      // a file tree on would recreate that bug with the new copy as the
      // one that drifts -- and it would re-ship #846 with a component
      // whose empty copy is a diagnosis naming the user's settings.
      //
      // Branches uses it too (#2132). It had `WorktreeSidebar`, which lists
      // only repositories with a removable worktree, so one with just a
      // main checkout had no row and its branches could not be reached.
      //
      // `allLabel` for the Repositories view ALONE (#1043). All of these
      // views render something when no repository is selected, but only
      // this one renders a page there -- the All Repositories overview,
      // which answers "which of my repositories is behind its remote"
      // before any repository is chosen. The others render a
      // one-line prompt, and a permanently selected row leading to a
      // prompt would announce an empty view as somewhere the user is.
      //
      // The label matches the overview's own visible heading exactly.
      // Two spellings of one destination is how a sidebar and the page it
      // leads to start disagreeing.
      <RepoPickerSidebar
        reviewingCount={reviewingCount}
        allLabel={view === "repositories" ? "All Repositories" : undefined}
        unavailable={
          view === "repositories" ? notBrowsableReason : view === "branches" ? noBranchesReason : undefined
        }
      />
    ) : view === "artifacts" ? (
      <ArtifactSidebar reviewingCount={reviewingCount} />
    ) : view === "jira" ? (
      <JiraSidebar viewCounts={{ "to-review": reviewingCount }} />
    ) : view === "docker" ? (
      <DockerSidebar viewCounts={{ "to-review": reviewingCount }} />
    ) : view === "worktrees" ? (
      <WorktreeSidebar viewCounts={{ "to-review": reviewingCount }} />
    ) : (
      // My PRs, and any future view that falls through. The repo rows
      // are a live filter here -- this is the view they were always
      // about.
      selection === "github" ? <RepoSidebar prs={source} known={githubKnown} viewCounts={{ "to-review": reviewingCount }} />
        : <SourceRepoSidebar github={source} gitlab={gitlabQueue.rows ?? []} selection={selection} known={(selection === "gitlab" || githubKnown) && gitlabQueue.rows != null && !gitlabQueue.error} viewCounts={{ "to-review": reviewingCount }} />
    );

  const githubOverview = <>
            {/* Only for My PRs: the strip means "blocked on YOU as
                author", and someone else's red CI is not yours to fix. The
                review view gets its own attention rule below. */}
            {/* Answers "is anything on fire?" before the filter
                toolbar does anything. `PrioritiesStrip` still follows
                with the WHY for each blocked pull request -- this says
                whether to look at all, that says what to look at. */}
            {view === "my-prs" ? (
              <CourtStrip
                authored={scopedForStrip}
                reviewing={scopedReviewing}
                availability={{
                  authored: {
                    status: authoredReceipt.error || isError || pollError ? "failed" : (authoredReceipt.prs === undefined || authoredReceipt.phase === "fetching" || authoredReceipt.phase === "retrying") ? "pending" : "available",
                    coverage: authoredReceipt.coverage ?? null,
                    retained: authoredReceipt.fetchedAt !== undefined || !!authoredReceipt.staleSecs,
                  },
                  reviewing: {
                    status: reviewingReceipt.error || reviewingError ? "failed" : (reviewingReceipt.prs === undefined || reviewingReceipt.phase === "fetching" || reviewingReceipt.phase === "retrying") ? "pending" : "available",
                    coverage: reviewingReceipt.coverage ?? null,
                    retained: reviewingReceipt.fetchedAt !== undefined || !!reviewingReceipt.staleSecs,
                  },
                }}
                onSelect={(court) =>
                  applyPreset(
                    court === "mine"
                      ? { needsAttentionOnly: true }
                      : { awaitingReviewOnly: true },
                  )
                }
              />
            ) : null}
            {view === "my-prs" ? (
              <PrioritiesStrip
                prs={scopedForStrip}
                known={githubKnown}
                onOpen={(pr) => selectPr(prIdentity(pr))}
              />
            ) : null}
            {/* The review queue's counterpart to the attention strip:
                what a reviewer can pick up right now. Scoped to the
                sidebar selection for the same reason -- on one
                repository you want that repository's work, not a list
                dominated by nine others. */}
            {view === "to-review" ? (
              <ReadyStrip
                prs={scopedForStrip}
                availability={{
                  status: reviewingQuery.data === undefined
                    ? (reviewingError ? "failed" : "pending")
                    : "available",
                  coverage: githubReceipt.coverage ?? null,
                }}
                onOpen={(pr) => selectPr(prIdentity(pr))}
              />
            ) : null}
            {/* Counts come from the same predicates the chips apply, so a
                chip can never open a list that disagrees with its number.
                Scoped to the sidebar selection like the strip above. */}
            {view === "my-prs" ? <TriageChips prs={scopedForStrip} /> : null}
            {view === "to-review" ? <ReviewChips prs={scopedForStrip} /> : null}
            {/* GitHub answered with usable data and a complaint that it
                could not compute all of it. The list is real but short,
                and saying so beats hiding it -- or, as v3.2.5 did,
                discarding the data and showing nothing at all. */}
            {refusedFields > 0 ? (
              <p className="mb-3 rounded-md border border-[#d29922]/40 bg-[#d29922]/5 px-4 py-2 text-xs text-[#d29922]">
                GitHub could not compute {refusedFields} field
                {refusedFields === 1 ? "" : "s"} on the last refresh, so some pull
                requests may be missing details or absent. It usually recovers on
                the next one.
              </p>
            ) : null}
            {/* The 100 -> 50 fallback returns a SHORT list, and this is
                the only thing that says so. Without it the panel shows
                50 pull requests under a sidebar badge reading 62, with
                nothing to explain the gap -- which is what "the numbers
                are off" was describing. */}
            {(view === "to-review" && reviewShortfall === null) ||
            (view === "my-prs" && truncatedTotal === null) ? (
              <p className="mb-3 rounded-md border border-[#d29922]/40 bg-[#d29922]/5 px-4 py-2 text-xs text-[#d29922]">
                GitHub could not confirm whether this list is complete.
              </p>
            ) : null}
            {view === "to-review" && (reviewShortfall ?? 0) > 0 ? (
              <p className="mb-3 rounded-md border border-[#d29922]/40 bg-[#d29922]/5 px-4 py-2 text-xs text-[#d29922]">
                {reviewShortfall} pull request{reviewShortfall === 1 ? " is" : "s are"}{" "}
                missing from this list — GitHub could not answer the full query, so
                it was retried for fewer. Refreshing usually returns the rest.
              </p>
            ) : null}
            {/* The other half of the reported complaint: "no indication
                that it is blocked". The list now paints from the cache
                immediately, so without this the user would be looking
                at stale data with nothing to say it was being
                refreshed. */}
            {view === "to-review" && reviewingRefreshing && reviewingFromCache ? (
              // Amber, and it names the age, when the snapshot is past
              // the freshness window (#742). Such a snapshot used to be
              // thrown away, which reached the view as an empty list --
              // "nothing awaits your review", stated confidently, for
              // as long as the live fetch took. Showing the old rows
              // and saying how old they are beats asserting there are
              // none. Inside the window it stays the quiet grey note:
              // a snapshot seconds old needs no warning.
              <p
                className={
                  reviewingStaleSecs === null
                    ? "mb-3 rounded-md border border-[#30363d] bg-[#161b22] px-4 py-2 text-xs text-[#8b949e]"
                    : "mb-3 rounded-md border border-[#d29922]/30 bg-[#d29922]/10 px-4 py-2 text-xs text-[#d29922]"
                }
              >
                {reviewingStaleSecs === null
                  ? "Showing the last saved list — checking GitHub for changes…"
                  : `Showing a saved list from ${relativeSeconds(reviewingStaleSecs)} — checking GitHub for changes…`}
              </p>
            ) : null}
            {view === "to-review" && reviewingError && reviewing.length > 0 ? (
              <QueryError
                // The same split as the empty-state panel below (#1994).
                title={reviewingNotAsked ? "Review requests were not re-checked" : "Could not refresh the pull requests awaiting your review"}
                message={errorMessage(reviewingErr)}
                // The action follows the reason (#2004): "Try again" only
                // where asking again can work.
                notAsked={reviewingNotAsked}
                tokenRejected={reviewingTokenRejected}
                onRetry={() => void refetchReviewing()}
              />
            ) : null}
  </>;

  return (
    // `h-full`, not `h-dvh` (#1583): the shell fills what holds it --
    // `#root`, or the row `AuthGate` leaves under its banners -- so
    // nothing above it can push the status bar past the window's edge.
    // `index.css` sizes `html`, `body` and `#root` to the viewport and
    // stops the document itself from scrolling.
    <ReviewMeasurementProvider enabled={IS_MOBILE_BUILD ? measurementEnabled : prefs?.diagnostic_logging === true}
      snapshot={githubReceipt} selected={!!filters.repo || !!sourceRepoKey}
      receipt={reviewingQuery.data === reviewingReceipt.prs ? reviewingReceipt.measurementReceipt : undefined}>
    <JiraProvider prefs={prefs}>
    <div className="flex h-full flex-col bg-[#0d1117] text-[#e6edf3] px-safe">
      {/* Above everything, including the header: it says which
          desktop the whole screen is describing. Renders nothing on
          the desktop itself. */}
      <ConnectionBanner github={{ list: view === "to-review" ? "reviewing" : "authored", receipt: githubReceipt }} updatedAt={dataUpdatedAt} githubAuthAvailable={githubAuthAvailable} selection={selection} gitlab={gitlabQueue} />
      {sourceSelectionError ? <p role="alert" className="border-b border-[#d29922]/40 bg-[#d29922]/10 px-4 py-2 text-sm text-[#d29922]">The source choice could not be saved: {sourceSelectionError}</p> : null}
      {/* Below the banner and above everything else: the banner says
          which desktop, this says the rows underneath may be old. The
          banner alone was not enough -- it is one line that scrolls out
          of mind, and `ConnectionBanner` was the only component in the
          app reading the connection state at all. */}
      <StaleRibbon />
      {/* Go to ticket (#2040): one dialog for every view, opened by
          Cmd/Ctrl+J or the header's button. */}
      <GoToTicketDialog />
      {/* #1486: a tapped session notification opens its transcript, and
          other sessions' transitions toast while the app is open. The
          companion's own commands, so the phone build only. */}
      {IS_MOBILE_BUILD && <SessionNotifications />}
      <div className="flex min-h-0 flex-1">
      {isMobile ? (
        // The same sidebar component, in a sheet. Its own `w-64` and
        // right border are for sitting beside the list; here it fills
        // the sheet instead. Overridden from outside rather than by a
        // prop on five sidebars, so the desktop render of each is
        // byte-for-byte what it was.
        <Sheet open={navOpen} onOpenChange={setNavOpen}>
          <SheetContent
            side="left"
            showCloseButton={false}
            className="w-72 gap-0 border-[#30363d] bg-[#0d1117] p-0 text-[#e6edf3] [&>nav]:min-h-0 [&>nav]:w-full [&>nav]:flex-1 [&>nav]:border-r-0"
          >
            <SheetTitle className="sr-only">Navigation</SheetTitle>
            {sidebar}
          </SheetContent>
        </Sheet>
      ) : (
        sidebar
      )}
      <main ref={mainRef} className="relative flex-1 overflow-auto">
        {/* Absolutely positioned inside the scroll container, so it
            needs the container to be a positioning context. Renders
            nothing at rest. */}
        <PullIndicator state={pull} />
        {/* NO safe-area padding here, deliberately. `ConnectionBanner`
            is above this and already carries `pt-safe`, so it is what
            clears the status bar; adding the inset again here applied it
            TWICE and left a notch-height gap between the banner and the
            header -- about a tenth of the screen on an iPhone.

            The inset belongs to whatever is top-most, and on the phone
            that is always the banner: it renders for every state
            including "unpaired", and returns null only on the desktop,
            where the inset is zero anyway. */}
        {/* `ref` so its height can be measured and published as
            `--app-header-h`. This header is sticky INSIDE `<main>`, so
            anything else that pins in this container has to clear it --
            see `useStickyHeaderOffset` (#1278). */}
        <header
          ref={appHeaderRef}
          className="sticky top-0 z-20 flex items-center gap-2 border-b border-[#30363d] bg-[#0d1117] px-4 py-3"
        >
          {isMobile ? (
            <button
              type="button"
              onClick={() => setNavOpen(true)}
              aria-label="Open navigation"
              className="tap-target -ml-1 flex items-center justify-center rounded hover:bg-[#161b22]"
            >
              <Menu className="h-4 w-4" aria-hidden="true" />
            </button>
          ) : null}
          {/* All top-level views share the sidebar's view switcher. */}
          {/* One shared label table (`viewLabel`), not a ternary chain
              here and another one elsewhere: the header and the view
              boundary must name the same page the same way, and two
              copies drift. The table is total over `View`, so a new view
              is a compile error rather than a page silently headed
              "Pull requests" -- which is what the chain's default arm
              did. */}
          <h1 className="text-sm font-semibold">{viewLabel(view)}</h1>
          {(view === "my-prs" || view === "to-review") ? (
            <label className="ml-3 flex items-center gap-2 text-xs text-[#8b949e]">
              {/* Visible on the desktop only: a phone's header has no room
                  for it (#2071), and the select's aria-label names it. */}
              {isMobile ? null : "Source"}
              <select
                aria-label="Source"
                value={selection}
                onChange={(event) => {
                  setSelection(event.target.value as "github" | "gitlab" | "both");
                  selectPr(null);
                  clearChecked();
                }}
                className="rounded border border-[#30363d] bg-[#161b22] px-2 py-1 text-sm text-[#e6edf3]"
              >
                <option value="github">GitHub</option>
                <option value="gitlab">GitLab</option>
                <option value="both">Both</option>
              </select>
            </label>
          ) : null}
          <div className="ml-auto flex items-center gap-2">
            <GoToTicketEntry compact={isMobile} />
            {/* The wizard only understands GitHub pull requests and the
                GitHub repository filter. A GitLab or Both list can retain
                cached GitHub rows, but must not offer those hidden rows
                as a review request for the selected source. */}
            {view === "my-prs" && selection !== "gitlab" && !authoredSavedOwner ? (
              // scopedRepo skips the wizard's "which repositories?" step:
              // selecting a repo in the sidebar already answers it.
              <NudgeWizard prs={source} scopedRepo={filters.repo} compact={isMobile} />
            ) : null}
          </div>
        </header>
        {/* Contains a render throw to THIS view (#1146). Outside the
            header and the sidebar on purpose: those are what the user
            steers with, and a throw in one chart should not take away
            the means to navigate to a working page.

            Keyed by `view` so switching away from a broken view clears
            the error rather than pinning it -- without the key, picking
            another page would keep showing the dead one's panel,
            because the boundary's error state survives a re-render.

            The root boundary in `main.tsx` still sits above everything
            and keeps its heavier remedy; this one never reloads. */}
        <ViewErrorBoundary
          key={view}
          view={viewLabel(view)}
          // Passed down rather than read in the boundary: it is a class
          // component and cannot call a hook, and `App` already has
          // prefs. `undefined` while the query is in flight, which the
          // report states as "not known" rather than as "off" (#1042).
          diagnostics={prefs?.diagnostic_logging}
        >

        {/* Local-state views never render a PR detail: a pull request
            selected earlier in My PRs would otherwise take over the
            page, and none of Worktrees, Branches or System health has
            any notion of a selected PR to go back to. System health
            least of all -- it is about the machine, and nothing on it
            can be reached from a pull request. */}
        {selectedPr &&
        view !== "worktrees" &&
        view !== "branches" &&
        view !== "claude-code" &&
        view !== "system-health" ? (
          <div className="p-4">
            {selectedPr.source?.provider === "gitlab" ? <GitLabSummary
              identity={selectedPr}
              mr={[...(gitlabAuthored.rows ?? []), ...(gitlabReviewing.rows ?? [])].find((mr) => prKey(mr) === prKey(selectedPr))}
              onBack={() => selectPr(null)}
            /> : (view === "to-review" ? reviewingSavedOwner : authoredSavedOwner) ? <div>
              <PrDetailNavigation provider="GitHub" repo={selectedPr.repo} number={selectedPr.number}
                href={`https://github.com/${selectedPr.repo}/pull/${selectedPr.number}`} onBack={() => selectPr(null)} />
              <p>Saved snapshot for {view === "to-review" ? reviewingSavedOwner : authoredSavedOwner}. Refresh from the paired desktop to verify the current account before opening details or taking actions.</p>
            </div> : <PrDetailView
              repo={selectedPr.repo}
              number={selectedPr.number}
              onBack={() => selectPr(null)}
            />}
          </div>
        ) : view === "claude-md" ? (
          <ClaudeMdPage />
        ) : view === "claude-code" ? (
          // This branch is what makes #916's registered view id a real
          // route: until it existed, `claude-code` fell through to My PRs
          // by the documented fall-through at the end of this chain, so
          // the switcher offered a destination that rendered the pull
          // request list.
          //
          // BOTH pages are routed here now. #921 landed the overview
          // alone and said so, because `ClaudeCodeSidebar` already
          // offered both rows and picking "Sessions" fell back to the
          // overview until #917 arrived. It has: this is that change, so
          // the placeholder is retired and the sidebar's two rows now
          // reach two different pages.
          //
          // The split is on `claudePage`, not on a second view id. One
          // view with two destinations is what `ClaudePage` and the
          // sidebar were built around, and a second entry in `ALL_VIEWS`
          // would make the persisted `view` and the sidebar's selection
          // two sources of truth for one position.
          //
          // They are wrapped differently ON PURPOSE, which is why this is
          // not one shared wrapper with a swapped child:
          //
          // Sessions owns its own padding -- its banners sit flush with
          // the pane beneath them, and on the phone it mounts the session
          // list itself (#939), which sits flush with its own search box.
          // It is also NOT lazy. #838's boundary is for the views that
          // pull in a charting library; this one imports nothing heavier
          // than `lucide-react` icons the launch chunk already has, and
          // `ClaudeCodeSidebar` imports `ClaudeSessionColumn` from it on
          // every Claude Code render anyway, so a lazy boundary here would
          // split a chunk the sidebar has already fetched.
          claudePage === "sessions" ? (
            <ClaudeCodePage />
          ) : claudePage === "plugins" ? (
            // Its own arm rather than a second fall-through. The overview
            // is the `else`, so a page added to `ClaudePage` and to
            // `CLAUDE_PAGES` but not here compiles cleanly, highlights
            // its own sidebar row, and renders the overview -- a
            // navigation that silently goes nowhere. #1038 is the same
            // defect one layer up: a component and its host landed in
            // different PRs and nothing rendered the component.
            //
            // The page owns its own padding, so no wrapper here.
            // `Suspense` because it reaches `recharts` through
            // `stats/PluginCallsChart`.
            <Suspense fallback={<ViewLoading />}>
              <ClaudePluginsPage />
            </Suspense>
          ) : (
            <div className="p-4">
              {/* Suspense because the page is a lazy chunk: it reaches
                  `recharts` through `stats/SessionsChart`, and #838's
                  boundary is the route. INSIDE the padded wrapper so the
                  frame it reserves is the same box the page will occupy --
                  outside it the fallback would be unpadded and the content
                  would shift sideways as the chunk landed. */}
              <Suspense fallback={<ViewLoading />}>
                <ClaudeOverviewPage />
              </Suspense>
            </div>
          )
        ) : view === "packages" ? (
          <PackagesPage />
        ) : view === "artifacts" ? (
          // No `p-4` wrapper: ArtifactsPage owns its own padding, since
          // its header row has to sit flush with the list beneath it.
          <ArtifactsPage />
        ) : view === "jira" ? (
          <div className="p-4">
            <JiraPage />
          </div>
        ) : view === "docker" ? (
          <div className="p-4">
            <DockerPage />
          </div>
        ) : view === "worktrees" ? (
          <div className="p-4">
            <WorktreesPage />
          </div>
        ) : view === "branches" ? (
          <div className="p-4">
            <BranchesPage />
          </div>
        ) : view === "repositories" ? (
          // A real route rather than the documented fall-through at the
          // end of this chain (#1023). #916's lesson, stated on the
          // `claude-code` branch above: a registered view id with no arm
          // here is a switcher entry that silently renders the pull
          // request list.
          //
          // NOT lazy. #838's boundary is for the views that pull in a
          // charting library; this page imports nothing heavier than
          // `lucide-react` icons the launch chunk already has, so a lazy
          // boundary would split a chunk for no weight.
          <div className="p-4">
            <RepositoriesPage />
          </div>
        ) : view === "system-health" ? (
          // No `FilterBar` and no strips, deliberately. Every control in
          // that bar narrows a list of pull requests, and this page has
          // none: rendering it here would put a search box, a sort menu
          // and two label pickers above a description of the CPU.
          <div className="p-4">
            {/* Suspense because the page is now a lazy chunk (#838). The
                boundary is INSIDE the padded wrapper so the frame it
                reserves is the same box the page will occupy -- outside
                it, the fallback would be unpadded and the content would
                shift sideways as the chunk landed. */}
            <Suspense fallback={<ViewLoading />}>
              <SystemHealthPage />
            </Suspense>
          </div>
        ) : selection !== "github" ? (
          <div className="p-4">
            {selection === "both" ? githubOverview : null}
            {(view === "my-prs" ? authoredSavedOwner : reviewingSavedOwner) ? <p role="status">Saved snapshot for {view === "my-prs" ? authoredSavedOwner : reviewingSavedOwner} from the paired desktop. Current account unverified; read-only.</p> : null}
            <SourceQueue
              selection={selection}
              github={source}
              gitlab={gitlabQueue.rows}
              githubLoading={view === "to-review" ? reviewingLoading : isLoading}
              gitlabLoading={gitlabHost.isPending || (gitlabHost.isSuccess && gitlabQueue.loading)}
              githubError={githubBanner?.message ?? null}
              githubNotAsked={githubBanner?.notAsked ?? null}
              githubRemedy={githubBanner?.remedy}
              gitlabError={gitlabHost.isError ? "Could not read the configured GitLab host. Check the desktop connection or Settings." : gitlabQueue.error}
              githubCoverage={githubCoverage}
              gitlabCoverage={gitlabQueue.coverage}
              githubStaleSecs={view === "to-review" ? reviewingStaleSecs : authoredStaleSecs}
              gitlabStaleSecs={gitlabQueue.staleSecs}
              canWriteGitHub={view === "my-prs" && !authoredSavedOwner}
              onOpen={selectPr}
              onRefreshGitHub={() => void (view === "to-review" ? refetchReviewing() : refreshGitHubFromGesture())}
              gitlabAuthBlocked={!gitlabHost.isError && gitlabQueue.authBlocked}
              onRefreshGitLab={() => { if (gitlabHost.isError) void gitlabHost.refetch(); else void gitlabQueue.refresh(); }}
            />
          </div>
        ) : (
          <div className="p-4">
            {githubOverview}
            {(view === "my-prs" ? authoredSavedOwner : reviewingSavedOwner) ? <p role="status" className="mb-3 text-xs text-[#d29922]">Saved snapshot for {view === "my-prs" ? authoredSavedOwner : reviewingSavedOwner} from the paired desktop. Current account unverified; read-only.</p> : null}
            {view === "my-prs" && authoredStaleSecs != null ? <p className="mb-3 text-xs text-[#d29922]">Showing a saved list from {relativeSeconds(authoredStaleSecs)}.</p> : null}
            <FilterBar prs={source} />
            {noTicket && noTicket.pending > 0 ? (
              <p role="status" className="mb-3 text-xs text-[#8b949e]">
                {noTicket.pending} more not checked for a ticket yet, so not shown.
              </p>
            ) : null}
            {/* Fed the UNFILTERED list on purpose: selection is keyed by
                repo#number, so narrowing a filter after selecting must
                not shrink the batch out from under the user. */}
            {view === "my-prs" && !authoredSavedOwner ? <BulkBar prs={source} /> : null}
            {(view === "to-review" ? reviewingLoading : isLoading) ? (
              // While the first poll (~3s) is in flight there are no rows
              // yet, and an empty PrList would misreport that as "no pull
              // requests match these filters" when no filters are even
              // active. Gating on isLoading keeps a cold start visibly
              // loading instead of falsely claiming zero matches. (Since
              // #2000, `get_cached` no longer answers "never polled" with
              // `[]` -- it rejects with a reason, and `[]` means a measured
              // empty list -- so this guards the in-flight read itself.)
              <div className="rounded-md border border-[#30363d] px-4 py-12 text-center text-sm text-[#8b949e]">
                Loading pull requests…
              </div>
            ) : (view === "to-review" ? reviewingError && reviewing.length === 0 : isError) ? (
              // The same reasoning one step further. A REJECTED query also
              // leaves `prs` at its `[]` default, so without this branch the
              // list renders "0 Open -- no pull requests match these
              // filters": a confident answer to a question the app could not
              // answer. `poll-error` does not cover this -- that banner is
              // emitted by the background loop, and a failure here means the
              // foreground fetch itself never produced data.
              <QueryError
                // "We did not ask" is not "they did not answer" (#1050,
                // #1994). A request Headstate declined to send is
                // unchecked, so it is not titled as a failed load; the
                // message line beneath says why it was not asked.
                title={
                  view === "to-review"
                    ? reviewingNotAsked
                      ? "Review requests were not checked"
                      : "Could not load the pull requests awaiting your review"
                    : authoredNotAsked
                      ? "Your pull requests were not checked"
                      : "Could not load your pull requests"
                }
                // The failing query's OWN error and retry. Reporting the
                // authored query's here would show a stale message and
                // a retry that refetches the wrong list.
                message={view === "to-review" ? errorMessage(reviewingErr) : authoredError?.message}
                // Declined requests get the action their reason allows
                // (#2004): a retry for a budget refusal, sign-in for no
                // credential -- never a retry that will be refused again.
                notAsked={view === "to-review" ? reviewingNotAsked : authoredNotAsked}
                // A refused token gets sign-in, not a retry that would
                // send it again (#2008).
                tokenRejected={view === "to-review" ? reviewingTokenRejected : authoredTokenRejected}
                onRetry={() =>
                  void (view === "to-review" ? refetchReviewing() : refetch())
                }
              />
            ) : (
              <PrList
                prs={visible}
                hasFilters={hasActiveFilters(filters)}
                total={view === "my-prs" ? (truncatedTotal ?? undefined) : undefined}
                // `source`, not `visible`: the truncation marker compares
                // against GitHub's unfiltered count, so the number beside
                // it has to be unfiltered too (#745).
                fetched={source.length}
                onOpen={(pr) => selectPr(prIdentity(pr))}
                canWrite={view === "my-prs" && !authoredSavedOwner}
                selectable={view === "my-prs" && !authoredSavedOwner}
                // A poll failure with a SUCCESSFUL but empty cache read
                // is the fresh-install case: `isError` above covers a
                // rejected query, and this covers "the query returned
                // the empty snapshot because no poll has ever landed".
                // Each view answers for its own list: `pollError` is the
                // authored list's, so To Review reads its own receipt
                // (#1934). Only a settled failure counts -- retrying and
                // not-asked are not "could not reach".
                unreachable={(view === "to-review" ? reviewingReceipt.phase === "failed" : pollError !== null) && source.length === 0}
                list={view === "to-review" ? "reviewing" : "authored"}
              />
            )}
          </div>
        )}
        </ViewErrorBoundary>
      </main>
      </div>
      {/* Pinned below both the sidebar and the list, so it reads as the
          window's status rather than the list's. */}
      <StatusBar github={{ list: view === "to-review" ? "reviewing" : "authored", receipt: githubReceipt }} updatedAt={dataUpdatedAt} githubAuthAvailable={githubAuthAvailable} selection={selection} gitlab={gitlabQueue} />
    </div>
    </JiraProvider>
    </ReviewMeasurementProvider>
  );
}
