import { useId, useState } from "react";
import type { UpdateAllReport, RepoUpdateOutcome } from "@/api/tauri";
import { summarise } from "@/lib/updateAll";

/// What the run did, per repository (#1014).
///
/// Never one aggregate. The summary line distinguishes could-not from
/// did-not, and the rows beneath it name the repositories so the user
/// knows where to go -- which is the reason paths are in the RESULT and
/// not in the progress events.
export function UpdateAllReportPanel({ report }: { report: UpdateAllReport }) {
  // Failures first, then skips. Already-level and updated rows carry no
  // action, and listing 21 of them above the 3 that need attention would
  // bury the only part worth reading. The counts for those two live in
  // the summary line, which is where a total belongs.
  const needsAttention = report.outcomes.filter((o) => o.result.state === "failed");
  const skipped = report.outcomes.filter((o) => o.result.state === "skipped");
  const notAttempted = report.outcomes.filter((o) => o.result.state === "notAttempted");

  return (
    <div className="mt-2 rounded-md border border-[#30363d] px-3 py-2">
      <p role="status" className="text-sm text-[#e6edf3]">
        {summarise(report)}
      </p>
      {needsAttention.length > 0 ? (
        <OutcomeList title="Could not be reached" detailLabel="failed repositories" outcomes={needsAttention} />
      ) : null}
      {skipped.length > 0 ? <OutcomeList title="Skipped" outcomes={skipped} /> : null}
      {notAttempted.length > 0 ? (
        <OutcomeList title="Not attempted" outcomes={notAttempted} />
      ) : null}
    </div>
  );
}

/// One group of outcomes, each carrying git's own message.
///
/// The message survives to the screen rather than being replaced by a
/// category label: "could not update" says nothing, while git's refusal
/// usually names the host, the permission or the ref. The category is
/// ADDITIONAL -- it is this list's heading -- never a replacement.
function OutcomeList({ title, detailLabel = title.toLowerCase() + " repositories", outcomes }: {
  title: string;
  detailLabel?: string;
  outcomes: RepoUpdateOutcome[];
}) {
  const [expanded, setExpanded] = useState(false);
  const [page, setPage] = useState(0);
  const id = useId();
  const large = outcomes.length > 3;
  const pageSize = 50;
  const current = Math.min(page, Math.ceil(outcomes.length / pageSize) - 1);
  const start = current * pageSize;
  return (
    <div className="mt-2">
      <h3 className="text-xs font-semibold text-[#8b949e]">{title}</h3>
      {large && <button type="button" aria-expanded={expanded} aria-controls={id}
        className="text-xs underline" onClick={() => { setExpanded(!expanded); setPage(0); }}>
        {expanded ? "Hide" : "Show"} {detailLabel} ({outcomes.length})
      </button>}
      {(!large || expanded) && <div id={id}>
        <ul tabIndex={0} aria-label={title} className="mt-1 max-h-48 space-y-1 overflow-y-auto">
          {outcomes.slice(start, start + pageSize).map((o) => (
            <li key={o.path} className="break-all text-xs text-[#8b949e]">
              <span className="font-mono text-[#e6edf3]">{o.path}</span>{" — "}{reasonOf(o)}
            </li>
          ))}
        </ul>
        {outcomes.length > pageSize && <div className="mt-2 flex gap-2 text-xs">
          <span aria-live="polite">{start + 1}–{Math.min(start + pageSize, outcomes.length)} of {outcomes.length}</span>
          <button type="button" disabled={current === 0} onClick={() => setPage(current - 1)}>Previous</button>
          <button type="button" disabled={start + pageSize >= outcomes.length} onClick={() => setPage(current + 1)}>Next</button>
        </div>}
      </div>}
    </div>
  );
}

/// Git's own words, or this app's own refusal, whichever the outcome
/// carries. Never a generic category string.
function reasonOf(o: RepoUpdateOutcome): string {
  switch (o.result.state) {
    case "failed":
      return o.result.error;
    case "skipped":
      return o.result.reason;
    case "notAttempted":
      return "the run ended before reaching it";
    case "updated":
      return o.result.message;
    case "alreadyLevel":
      return "already level";
  }
}
