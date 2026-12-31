import { observationLabel } from "@/lib/rowObservation";
import { useGitLabViewer } from "../api/authAvailability";
import { memo, useEffect, useMemo, useState } from "react";
import { useQuery } from "@tanstack/react-query";
import type { PullRequest } from "../types/pr";
import type { MergeRequest } from "../types/gitlab";
import type { PrIdentity } from "../types/identity";
import type { SourceCoverage } from "../api/tauri";
import type { SourceSelection } from "../store/sourceSelection";
import { useSourceSelection } from "../store/sourceSelection";
import { prIdentity, prKey } from "../lib/prIdentity";
import { current } from "../lib/ariaCurrent";
import { PrRow } from "./PrRow";
import { NoTicketMarker } from "./jira/NoTicket";
import { ViewSwitcher } from "./ViewSwitcher";
import { ExternalLink } from "./ExternalLink";
import { PrDetailNavigation } from "./PrDetailNavigation";
import { relativeSeconds } from "../lib/time";
import { signInRemedy, type NotAskedRemedy } from "../lib/notAskedRemedy";
import { IS_MOBILE_BUILD } from "../lib/target";
import { useFilters, useActiveFilters, type View } from "../store/filters";
import { deriveStacked } from "../lib/derive";
import { gitlabParents } from "../lib/gitlabFilters";
import { combinedRows, sourceRepoKey, type Row } from "../lib/sourceRows";
import { FilterBar } from "./FilterBar";
import { BulkBar } from "./BulkBar";
import { useRowCursor } from "../lib/useRowCursor";
import { useNow } from "../lib/readyAge";
import { useStableHandlers } from "../lib/useStableHandlers";
import { GitLabDetail } from "./GitLabDetail";
import { GitLabBulkActions } from "./GitLabBulkActions";
import { getGitLabDetail } from "../api/tauri";
import { useGitLabAuthCheck } from "../api/gitlabAuth";
import { GitLabAuthRemedy } from "./GitLabAuthRemedy";
import { gitlabHostLine } from "../lib/gitlabAuthRemedy";

function coverageMessage(provider: string, coverage: SourceCoverage | null, count: number): string | null {
  if (coverage === null || coverage === "unknown") return `${provider} could not confirm whether this list is complete.`;
  if (typeof coverage === "object") {
    const total = coverage.partial.total;
    return total !== null && total > count
      ? `${provider}: refreshed ${count} of ${total}; the rest were not confirmed.`
      : `${provider}: this list is partial; more rows may be open.`;
  }
  return null;
}

/// `known` is whether every selected source has answered (#2134): with no
/// rows and a source still loading or failed, "0 shown" would read as none.
export function SourceRepoSidebar({ github, gitlab, selection, known = true, viewCounts }: { github: PullRequest[]; gitlab: MergeRequest[]; selection: SourceSelection; known?: boolean; viewCounts?: Partial<Record<View, number>> }) {
  const repoKey = useSourceSelection((s) => s.repoKey);
  const storeRepoKey = useSourceSelection((s) => s.setRepoKey);
  const setRepoKey = (key: string | null) => {
    useFilters.getState().setFilter("repo", undefined);
    storeRepoKey(key);
  };
  const rows: Row[] = [
    ...(selection === "gitlab" ? [] : github.map((value): Row => ({ kind: "github", value }))),
    ...gitlab.map((value): Row => ({ kind: "gitlab", value })),
  ];
  const repos = new Map<string, { label: string; count: number }>();
  for (const { value } of rows) {
    const key = sourceRepoKey(value);
    const label = `${value.source?.provider === "gitlab" ? "GitLab" : "GitHub"} · ${value.source?.host ?? "github.com"} · ${value.repo}`;
    const prior = repos.get(key);
    repos.set(key, { label, count: (prior?.count ?? 0) + 1 });
  }
  return (
    <nav className="flex w-64 shrink-0 flex-col border-r border-[#30363d] p-3">
      <ViewSwitcher counts={viewCounts} />
      <div className="min-h-0 flex-1 overflow-y-auto">
        <button type="button" onClick={() => setRepoKey(null)} aria-current={current(repoKey === null)} className="flex w-full justify-between rounded px-3 py-2 text-sm hover:bg-[#161b22]">
          <span>All repositories</span><span>{rows.length === 0 && !known ? "—" : `${rows.length} shown`}</span>
        </button>
        {[...repos].sort((a, b) => b[1].count - a[1].count).map(([key, repo]) => (
          <button type="button" key={key} onClick={() => setRepoKey(key)} aria-current={current(repoKey === key)} className="flex w-full justify-between gap-2 rounded px-3 py-2 text-left text-sm hover:bg-[#161b22]">
            <span className="truncate">{repo.label}</span><span>{repo.count} shown</span>
          </button>
        ))}
      </div>
    </nav>
  );
}

/// Memoised for the reason `PrRow` is (#2142). It shows no age, so it takes
/// no clock.
const GitLabRow = memo(function GitLabRow({ mr, parent, onOpen, opened, cursored }: { mr: MergeRequest; parent?: number; onOpen: (mr: MergeRequest) => void; opened: boolean; cursored: boolean }) {
  const density = useFilters(s => s.density);
  return (
    <div role="button" tabIndex={0} aria-current={current(opened)} onClick={() => onOpen(mr)} onKeyDown={(e) => { if (e.key === "Enter" || e.key === " ") { e.preventDefault(); onOpen(mr); } }} className={`cursor-pointer border-b border-[#30363d] px-4 ${density === "dense" ? "py-1.5" : "py-3"} hover:bg-[#161b22] ${cursored ? "ring-2 ring-inset ring-[#1f6feb]" : ""}`}>
      <div className="text-xs text-[#8b949e]">GitLab · {mr.source.host} · {mr.repo}</div>
      <div className="mt-1 font-semibold">{mr.title} {observationLabel(mr) && <span className="text-xs text-amber-400">{observationLabel(mr)}</span>} <span className="text-xs font-normal text-[#8b949e]">!{mr.number}</span> <NoTicketMarker row={mr} target={{ kind: "gitlab", identity: { source: mr.source, repo: mr.repo, number: mr.number }, viewer: mr.viewer ?? null, head: mr.head_oid }} /></div>
      <div className="mt-1 text-xs text-[#8b949e]">
        {mr.is_draft ? "Draft · " : ""}{mr.author} · {mr.head_ref} → {mr.base_ref}
        {mr.ci === null ? " · CI unknown" : ` · CI ${mr.ci}`}
        {mr.review === null ? " · Review unknown" : ` · Review ${mr.review.replaceAll("_", " ")}`}
      </div>
      <div className="mt-1 text-xs text-[#8b949e]">
        {parent === undefined ? null : `Targets branch of !${parent} · `}
        {mr.in_merge_queue === true ? "In merge train · " : ""}
        {mr.unresolved_threads != null ? `${mr.unresolved_threads}${mr.unresolved_threads_floor !== false ? "+" : ""} unresolved · ` : ""}
        {mr.reviewers?.length ? `Reviewers: ${mr.reviewers.join(", ")}` : ""}
      </div>
      {mr.labels?.length ? <div className="flex flex-wrap gap-1">{mr.labels.map(label => <span className="rounded border border-[#30363d] px-1 text-xs" key={label.name}>{label.name}</span>)}</div> : null}
      <ExternalLink href={mr.url} className="mt-1 inline-block text-xs text-[#4493f8] hover:underline">Open on GitLab</ExternalLink>
    </div>
  );
});

export function GitLabSummary({ identity, mr, onBack }: { identity: PrIdentity; mr?: MergeRequest; onBack: () => void }) {
  // Closing removes the MR from the open queue. Share the detail query with
  // GitLabDetail so its title and link survive that queue change and follow
  // the authoritative readback after reopen.
  const viewer = useGitLabViewer();
  const detail = useQuery({ queryKey: ["gitlab-detail", prKey(identity), viewer], queryFn: async () => { const result = await getGitLabDetail(identity); if (viewer !== undefined && result.viewer !== viewer) throw new Error("GitLab account changed. Refresh account status."); return result; }, enabled: viewer !== null, staleTime: 60_000, retry: false });
  const core = detail.data?.core;
  const title = core?.title ?? mr?.title;
  const url = core?.url ?? mr?.url ?? `https://${identity.source?.host ?? "gitlab.com"}/${identity.repo.split("/").map(encodeURIComponent).join("/")}/-/merge_requests/${identity.number}`;
  return (
    <div className="rounded-md border border-[#30363d] bg-[#161b22] p-4 [&_button]:min-h-11 sm:[&_button]:min-h-0">
      <PrDetailNavigation provider="GitLab" repo={identity.repo} number={identity.number} href={url} onBack={onBack} />
      <div className="text-xs text-[#8b949e]">GitLab · {identity.source?.host} · {identity.repo} !{identity.number}</div>
      {title ? <>
        <h2 className="mt-1 text-lg font-semibold">{title}</h2>
        <p className="mt-2 text-sm text-[#8b949e]">{core?.author ?? mr?.author ?? "Unknown author"} · {core?.head_ref ?? mr?.head_ref} → {core?.base_ref ?? mr?.base_ref}{(core?.is_draft ?? mr?.is_draft) ? " · Draft" : ""}</p>
      </> : null}
      {/* The open queue may omit a selected MR after a close or partial poll.
          Identity keeps detail, drafts and action receipts mounted until Back. */}
      <GitLabDetail key={`${prKey(identity)}:${viewer}`} identity={identity} />
    </div>
  );
}

export function SourceQueue({
  selection, github, gitlab, githubLoading, gitlabLoading, githubError, gitlabError,
  githubCoverage, gitlabCoverage, onOpen, onRefreshGitHub, onRefreshGitLab,
  githubStaleSecs, gitlabStaleSecs,
  canWriteGitHub, githubNotAsked = null, githubRemedy = githubNotAsked ?? "retry",
  gitlabAuthBlocked = false,
}: {
  selection: SourceSelection;
  github: PullRequest[];
  gitlab: MergeRequest[] | undefined;
  githubLoading: boolean;
  gitlabLoading: boolean;
  githubError: string | null;
  /// Set when `githubError` is Headstate DECLINING the request rather
  /// than a failed one (#2005), naming what can clear it (#2004). The
  /// line is then a status, and it offers "Retry" only where asking
  /// again can work.
  githubNotAsked?: NotAskedRemedy | null;
  /// What `githubError`'s line offers, whether or not the request was
  /// sent (`sourceBanner`'s `remedy`). A sent request GitHub refused the
  /// token for is still a failure -- an alert -- but its retry would
  /// send the same refused token, so it offers sign-in instead (#2008).
  githubRemedy?: NotAskedRemedy;
  gitlabError: string | null;
  /// `gitlabError` is a request never sent because the sign-in is not
  /// verified. The queue's own refresh cannot change that; the sign-in
  /// check's remedy can.
  gitlabAuthBlocked?: boolean;
  githubCoverage: SourceCoverage | null;
  gitlabCoverage: SourceCoverage | null;
  githubStaleSecs: number | null;
  gitlabStaleSecs: number | null | "unknown";
  canWriteGitHub: boolean;
  onOpen: (identity: PrIdentity) => void;
  onRefreshGitHub: () => void;
  onRefreshGitLab: () => void;
}) {
  const repoKey = useSourceSelection((s) => s.repoKey);
  const query = useSourceSelection((s) => s.query);
  const filters = useActiveFilters();
  const checked = useFilters((s) => s.checked);
  const setChecked = useFilters((s) => s.setChecked);
  const [gitlabSelected, setGitlabSelected] = useState<Set<string>>(() => new Set());
  const [bulkBusy, setBulkBusy] = useState(false);
  const selectedPr = useFilters((s) => s.selectedPr);
  const cursor = useFilters((s) => s.cursor);
  const setCursor = useFilters((s) => s.setCursor);
  const gitlabAuthCheck = useGitLabAuthCheck();
  const gitlabAuth = gitlabAuthCheck?.data;
  const rows = useMemo(() => combinedRows(github, gitlab ?? [], selection, repoKey, query, filters), [github, gitlab, selection, repoKey, query, filters]);
  const githubRows = rows.flatMap(row => row.kind === "github" ? [row.value] : []);
  const stacked = deriveStacked(githubRows);
  const gitlabStacked = gitlabParents(rows.flatMap(row => row.kind === "gitlab" ? [row.value] : []));
  const visibleKeys = githubRows.map(prKey);
  const selectRange = (from: string, to: string) => {
    const a = visibleKeys.indexOf(from), b = visibleKeys.indexOf(to);
    if (a >= 0 && b >= 0) setChecked([...new Set([...checked, ...visibleKeys.slice(Math.min(a, b), Math.max(a, b) + 1)])]);
  };
  // The rows are memoised, so what they are passed has to keep its
  // identity, and their ages advance only when `now` does (#2142).
  const handlers = useStableHandlers({
    open: (row: PullRequest | MergeRequest) => onOpen(prIdentity(row)),
    range: selectRange,
  });
  const now = useNow(60_000);
  useRowCursor({
    toggle: (index) => {
      const row = rows[index];
      if (!row) return;
      const key = prKey(row.value);
      if (row.kind === "github" && canWriteGitHub) setChecked(checked.includes(key) ? checked.filter(k => k !== key) : [...checked, key]);
      if (row.kind === "gitlab" && !bulkBusy) setGitlabSelected(previous => { const next = new Set(previous); if (next.has(key)) next.delete(key); else if (next.size < 10) next.add(key); return next; });
    },
    rows: () => rows.length,
    open: (index) => {
      const row = rows[index];
      if (row) onOpen(prIdentity(row.value));
    },
  });
  useEffect(() => {
    if (cursor !== null && cursor >= rows.length) setCursor(rows.length > 0 ? rows.length - 1 : null);
  }, [cursor, rows.length, setCursor]);
  const sources = [
    ...(selection === "gitlab" ? [] : [{ name: "GitHub", rows: (githubLoading || githubError) && github.length === 0 ? undefined : github.filter((row) => row.observation?.state !== "retained").length, loading: githubLoading, error: githubError, coverage: githubCoverage, staleSecs: githubStaleSecs, retry: onRefreshGitHub, notAsked: githubNotAsked, remedy: githubRemedy, auth: false }]),
    // GitLab keeps its retry for every failure, a refused credential
    // included: glab reads its credential on each request, so after
    // `glab auth login` -- which the error itself names -- a retry works.
    { name: "GitLab", rows: gitlab?.filter((row) => row.observation?.state !== "retained").length, loading: gitlabLoading, error: gitlabError, coverage: gitlabCoverage, staleSecs: gitlabStaleSecs, retry: onRefreshGitLab, notAsked: null, remedy: "retry" as NotAskedRemedy, auth: gitlabAuthBlocked },
  ];
  return <div className="space-y-3">
    <p className="text-xs text-[#8b949e]">{gitlabHostLine(gitlabAuth?.host, gitlabAuth?.configured)}</p>
    {sources.map((source) => <div key={source.name}>
      {source.error ? <div role={source.notAsked || source.auth ? "status" : "alert"} className="rounded-md border border-[#d29922]/40 bg-[#d29922]/10 px-4 py-2 text-sm text-[#d29922]">
        {source.name}: {source.error}{source.remedy === "sign-in" ? `. ${signInRemedy(IS_MOBILE_BUILD)}` : ""}{source.rows !== undefined ? " Saved rows remain visible." : ""}
        {source.auth ? (gitlabAuthCheck ? <GitLabAuthRemedy auth={gitlabAuthCheck} /> : null) : source.remedy === "retry" ? <button type="button" onClick={source.retry} className="ml-2 underline">Retry</button> : null}
      </div> : source.loading && source.rows === undefined ? <p role="status" className="text-sm text-[#8b949e]">Loading {source.name}…</p> : null}
      {source.rows !== undefined && source.coverage !== "complete" ? <p role="status" className="mt-1 text-xs text-[#d29922]">{coverageMessage(source.name, source.coverage, source.rows)}</p> : null}
      {source.rows !== undefined && source.staleSecs !== null ? <p role="status" className="mt-1 text-xs text-[#d29922]">{source.staleSecs === "unknown" ? `${source.name} saved list age could not be confirmed.` : `${source.name} is showing a saved list from ${relativeSeconds(source.staleSecs)}.`}</p> : null}
    </div>)}
    <FilterBar prs={[...github, ...(gitlab ?? []).map(row => ({ labels: row.labels ?? [] }))]} />
    {selection === "both" && canWriteGitHub ? <BulkBar prs={github} /> : null}
    <GitLabBulkActions rows={(gitlab ?? []).filter(row => gitlabSelected.has(prKey(row)))} onBusy={setBulkBusy} onSettled={() => { setGitlabSelected(new Set()); }} />
    <div className="rounded-md border border-[#30363d]">
      <div className="border-b border-[#30363d] bg-[#161b22] px-4 py-3 text-sm font-semibold">{canWriteGitHub && githubRows.length > 0 ? <label className="mr-3"><input aria-label="Select all GitHub requests" type="checkbox" checked={visibleKeys.every(key => checked.includes(key))} onChange={e => setChecked(e.target.checked ? [...new Set([...checked, ...visibleKeys])] : checked.filter(key => !visibleKeys.includes(key)))} /> GitHub</label> : null}{rows.length} shown</div>
      {rows.length === 0 ? <p className="px-4 py-10 text-center text-sm text-[#8b949e]">
        {sources.some((s) => s.rows === undefined)
          ? sources.some((s) => s.error) ? "Some sources could not be checked. No requests are available to show." : "Waiting for a source to answer…"
          : query || repoKey ? "No requests match this search or repository." : "No open requests were returned by the selected sources."}
      </p> : rows.map((row, index) => row.kind === "github"
        ? <PrRow key={prKey(row.value)} pr={row.value} now={now} onOpen={handlers.open} opened={selectedPr !== null && prKey(selectedPr) === prKey(row.value)} cursored={cursor === index} canWrite={canWriteGitHub} selectable={canWriteGitHub} onRange={handlers.range} stackedOn={stacked.get(row.value.id)} showSource />
        : <div key={prKey(row.value)} className="flex items-start">
          <input type="checkbox" className="ml-3 mt-4" aria-label={`Select GitLab ${row.value.source.host} ${row.value.repo} !${row.value.number}`} checked={gitlabSelected.has(prKey(row.value))} disabled={bulkBusy || (!gitlabSelected.has(prKey(row.value)) && gitlabSelected.size >= 10)} onChange={(event) => setGitlabSelected((previous) => { const next = new Set(previous); if (event.target.checked) next.add(prKey(row.value)); else next.delete(prKey(row.value)); return next; })} />
          <div className="min-w-0 flex-1"><GitLabRow mr={row.value} parent={gitlabStacked.get(prKey(row.value))} onOpen={handlers.open} opened={selectedPr !== null && prKey(selectedPr) === prKey(row.value)} cursored={cursor === index} /></div>
        </div>)}
    </div>
  </div>;
}
