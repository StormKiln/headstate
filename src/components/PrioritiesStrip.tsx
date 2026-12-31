import { useState } from "react";
import { prKey } from "@/lib/prIdentity";
import { ExternalLink } from "./ExternalLink";
import { AlertTriangle } from "lucide-react";
import { HelpButton } from "./HelpButton";
import type { PullRequest } from "@/types/pr";
import { needsAttention } from "@/lib/derive";

/// Pinned above the list on every page. Contains only PRs blocked on the
/// author and nobody else: real merge conflicts, or failing CI.
///
/// `needsAttention` (Task 13) is the single source of truth for that
/// predicate -- it structurally excludes `merge === "checking"`, the same
/// rule enforced independently in `src-tauri/src/github/map.rs` and in
/// `PrRow`'s rendering. Re-deriving the condition here would risk a fifth,
/// diverging copy of a rule that must never drift.
///
/// The empty state is one quiet line, not a card: a strip that shouts when
/// nothing is wrong stops being read -- and then it fails on the day it
/// matters.
/// Every reason, not just the first. A ternary here would report only
/// "merge conflicts" for a PR that is also red -- so you would fix the
/// rebase, come back, and only then discover CI was failing too. Two of the
/// author's own open PRs were in exactly that state when this was written.
function blockedReasons(pr: PullRequest): string[] {
  const reasons: string[] = [];
  if (pr.merge === "conflicted") reasons.push("merge conflicts");
  if (pr.ci === "failure") reasons.push("CI failing");
  return reasons;
}

/// How many blocked pull requests show before "Show all" (#2139). The strip
/// is pinned above the list, so an unlimited one pushed the search box and
/// the list itself off the screen.
const FIRST = 5;

export function PrioritiesStrip({
  prs,
  known = true,
  onOpen,
}: {
  prs: PullRequest[];
  /// Whether `prs` was measured, as opposed to standing empty because the
  /// load is still running or failed (#2134). "Nothing blocked on you" is
  /// an all-clear, and an unread list cannot give one.
  known?: boolean;
  /// Open a pull request's detail view.
  ///
  /// Optional so a caller with nowhere to send the user does not get a
  /// row that LOOKS clickable and is not -- the entry falls back to a
  /// plain link in that case.
  onOpen?: (pr: PullRequest) => void;
}) {
  const blocked = prs.filter(needsAttention);
  const [showAll, setShowAll] = useState(false);

  if (blocked.length === 0) {
    if (!known) return null;
    return (
      <p className="px-4 py-2 text-xs text-[#8b949e]">Nothing blocked on you.</p>
    );
  }

  return (
    <section className="mb-4 rounded-md border border-[#f85149]/40 bg-[#f85149]/5">
      <h2 className="flex items-center gap-2 border-b border-[#f85149]/30 px-4 py-2 text-sm font-semibold text-[#ff7b72]">
        <AlertTriangle className="h-4 w-4" aria-hidden="true" />
        Needs your attention ({blocked.length})
        {/* The count is correct and the RULE behind it is invisible --
            which is what made "where are the missing 6?" a reasonable
            question rather than a misreading. */}
        <HelpButton topic="needs-attention" />
      </h2>
      <ul>
        {(showAll ? blocked : blocked.slice(0, FIRST)).map((pr) => (
          <li key={prKey(pr)} className="text-sm">
            {/* The panel exists to say "these need you right now", and
                it was the one surface you could not act from: its only
                interactive element was an external link to github.com.
                Opening the detail view matches what a row in the list
                below already does. */}
            {onOpen ? (
              <div
                role="button"
                tabIndex={0}
                onClick={() => onOpen(pr)}
                onKeyDown={(e) => {
                  if (e.key === "Enter" || e.key === " ") {
                    e.preventDefault();
                    onOpen(pr);
                  }
                }}
                className="cursor-pointer px-4 py-2 hover:bg-[#f85149]/10"
              >
                <span className="text-[#e6edf3]">{pr.title}</span>
                <span className="ml-2 text-xs text-[#b1bac4]">
                  {pr.repo}#{pr.number} — {blockedReasons(pr).join(" and ")}
                </span>
              </div>
            ) : (
              <div className="px-4 py-2">
                <ExternalLink
                  href={pr.url}
                  className="text-[#e6edf3] hover:text-[#4493f8]"
                >
                  {pr.title}
                </ExternalLink>
                <span className="ml-2 text-xs text-[#8b949e]">
                  {pr.repo}#{pr.number} — {blockedReasons(pr).join(" and ")}
                </span>
              </div>
            )}
          </li>
        ))}
      </ul>
      {/* The heading's count is always the whole number, so a short list
          never passes for all of it. */}
      {blocked.length > FIRST ? (
        <button
          type="button"
          aria-expanded={showAll}
          onClick={() => setShowAll((all) => !all)}
          className="tap-target w-full border-t border-[#f85149]/30 px-4 py-2 text-left text-xs text-[#ff7b72] hover:bg-[#f85149]/10"
        >
          {showAll ? `Show the first ${FIRST}` : `Show all ${blocked.length}`}
        </button>
      ) : null}
    </section>
  );
}
