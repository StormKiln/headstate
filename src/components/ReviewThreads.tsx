import { usePrFindExpanded } from "./prFindContext";
import { commentKeys } from "../lib/commentIdentity";
import { useEffect, useRef, useState } from "react";
import { ChevronRight, MessageSquare } from "lucide-react";
import { toast } from "sonner";
import { actionFailure } from "@/lib/notAskedRemedy";
import { IS_MOBILE_BUILD } from "@/lib/target";
import type { ReviewThread } from "@/types/pr";
import { Markdown } from "./Markdown";
import { relativeTime } from "@/lib/time";
import { threadDraftKey, usePrDrafts } from "@/store/prDrafts";
import { useReplyToThread, useResolveThread, useUnresolveThread } from "@/api/hooks";

/// Whether a thread still wants an answer.
///
/// The SAME rule the unresolved count uses (`map.rs`'s `unresolved_threads`
/// excludes both). Restated here rather than re-derived loosely, because
/// the header renders that count directly above this list: if the two ever
/// disagree, the header contradicts the section beneath it.
///
/// Outdated is excluded because a force-push moved the code out from under
/// the thread -- the comment is stranded, and nagging about it is what the
/// count already declined to do.
function isActionable(t: ReviewThread): boolean {
  return !t.is_resolved && !t.is_outdated;
}

/// Where a thread hangs, as a label.
///
/// `line` is null exactly when the anchor is gone, so the path stands
/// alone rather than reading `src/poll.rs:null`.
function location(t: ReviewThread): string {
  return t.line === null ? t.path : `${t.path}:${t.line}`;
}

/// The review conversations on a pull request.
///
/// A separate section from Comments because these are a different GitHub
/// object: inline threads anchored to a file and line, and the only ones
/// that can be resolved. Merging them into the comment list would imply a
/// Resolve button on comments that have no such concept.
export function ReviewThreads({ account, threads, total, repo, number, actionsDisabled = false }: {
  /// Scopes unsent replies to the signed-in account. See `prDraftKey`.
  account: number;
  threads: ReviewThread[];
  /// GitHub's own count, which `threads` can be short of. See
  /// `PrDetail.review_threads_total`.
  total: number;
  repo: string;
  number: number;
  actionsDisabled?: boolean;
}) {
  if (threads.length === 0) return null;

  // Actionable first. These are why the section exists; a resolved thread
  // is history, and history should not push the open question below the
  // fold.
  const actionable = threads.filter(isActionable);
  const settled = threads.filter((t) => !isActionable(t));

  // `>` rather than a subtraction against a possibly-larger length: the
  // two numbers can come from slightly different moments (a thread
  // resolved between GitHub computing the total and serialising the
  // nodes), so the total can legitimately be the smaller one and that is
  // not a shortfall. The same care `checks_total` takes.
  const truncated = total > threads.length;

  return (
    <section className="overflow-hidden rounded-md border border-[#30363d]">
      <h2 className="flex items-center gap-2 border-b border-[#30363d] bg-[#0d1117] px-3 py-2 text-sm font-semibold text-[#e6edf3]">
        <MessageSquare className="h-4 w-4 shrink-0 text-[#8b949e]" aria-hidden="true" />
        Conversations
        {/* The fetched count and the true one, because claiming "100" on a
            pull request with 150 threads is the lie #802 is about. Only
            when they differ -- "7 of 7" is noise. */}
        <span className="font-normal text-[#8b949e]">
          {truncated ? `${threads.length} of ${total}` : threads.length}
        </span>
      </h2>
      <div className="flex flex-col gap-2 p-3">
        {[...actionable, ...settled].map((t) => (
          <ThreadCard
            key={JSON.stringify([repo.toLowerCase(), number, t.id])}
            account={account}
            thread={t}
            repo={repo}
            number={number}
            forceOpen={truncated && !isActionable(t)}
            actionsDisabled={actionsDisabled}
          />
        ))}
        {/* HONEST TRUNCATION, the same shape as the Checks panel's
            "Showing 300 of 412 checks" and the PR list's "showing 100 of
            137". This is the whole point of #802: the window was 20 with
            no count, so a pull request with 25 threads rendered 20 and
            looked finished, and an unresolved blocking comment could sit
            in the gap. The window is now 100 (the connection maximum, and
            free) and, when even that is not enough, it says so.

            Amber rather than grey -- the colour the capped check notice
            uses -- because an unseen conversation can block a merge,
            which is a different weight of fact from the "see the rest on
            GitHub" that tails a long comment list. */}
        {truncated ? (
          <p className="text-xs text-[#d29922]">
            Showing {threads.length} of {total} conversations. An unresolved one could be among
            the rest — see them on GitHub.
          </p>
        ) : null}
      </div>
    </section>
  );
}

function ThreadCard({ account, thread, repo, number, forceOpen = false, actionsDisabled = false }: {
  account: number;
  thread: ReviewThread;
  repo: string;
  number: number;
  /// Start open even when the thread is settled, because the LIST it sits
  /// in is incomplete. See the call site.
  forceOpen?: boolean;
  actionsDisabled?: boolean;
}) {
  const actionable = isActionable(thread);
  // Unresolved threads start OPEN: they are the ones needing an answer,
  // and hiding them behind a click is what the whole section exists to
  // stop. Settled ones collapse but stay listed, so a resolved discussion
  // remains findable.
  //
  // Only the INITIAL state, so a later toggle still wins: `forceOpen`
  // opens a card that the user can then close, rather than pinning it
  // open and taking the control away.
  const findExpanded = usePrFindExpanded();
  const [manualOpen, setOpen] = useState(actionable || forceOpen);
  const open = manualOpen || findExpanded;
  // Kept when the page is left, with its send (#2148): `ReviewBox`'s rule,
  // so a reply reopened mid-send cannot be posted twice.
  const draftKey = threadDraftKey(account, repo, number, thread.id);
  const reply = usePrDrafts((s) => s.text[draftKey] ?? "");
  const sending = usePrDrafts((s) => s.sending[draftKey] !== undefined);
  const { setText, startSend, endSend } = usePrDrafts.getState();
  const [acting, setBusy] = useState(false);
  const busy = acting || sending;
  const active = useRef(true);
  useEffect(() => { active.current = true; return () => { active.current = false; }; }, []);

  const resolve = useResolveThread();
  const unresolve = useUnresolveThread();
  const sendReply = useReplyToThread();

  const run = (p: Promise<void>, ok: string, bad: string, submitted?: string) => {
    setBusy(true);
    if (submitted !== undefined) startSend(draftKey, "reply");
    p.then(
      () => {
        // Before the `active` check: a reply confirmed after leaving is
        // posted all the same, and its draft has to go.
        if (submitted !== undefined) endSend(draftKey, submitted, true);
        // Silent after leaving: "Replied" over another pull request would
        // read as being about that one.
        if (!active.current) return;
        setBusy(false);
        toast.success(ok);
      },
      (e: unknown) => {
        // Always said, even after leaving (#2147): `bad` names the pull
        // request, and unsaid it looked as though it had worked.
        if (submitted !== undefined) endSend(draftKey, submitted, false);
        setBusy(false);
        // GitHub's own refusal is the useful part -- a generic message
        // hides which permission was missing.
        toast.error(bad, { description: actionFailure(typeof e === "string" ? e : undefined, IS_MOBILE_BUILD) });
      },
    );
  };

  const keys = commentKeys(thread.comments);
  return (
    <div className="overflow-hidden rounded-md border border-[#30363d]">
      <button
        type="button"
        onClick={() => setOpen((o) => !o)}
        aria-expanded={open}
        disabled={findExpanded}
        aria-description={findExpanded ? "Clear Find to collapse this content." : undefined}
        className="flex w-full items-center gap-2 px-3 py-2 text-left text-xs hover:bg-[#161b22]"
      >
        <ChevronRight
          className={`h-3.5 w-3.5 shrink-0 text-[#8b949e] transition-transform ${open ? "rotate-90" : ""}`}
          aria-hidden="true"
        />
        <span data-pr-find-text className="min-w-0 flex-1 truncate font-mono text-[#e6edf3]">
          {location(thread)}
        </span>
        {/* Outdated is its own state, never folded into resolved: the
            question may still be open, and only the anchor is gone. */}
        {thread.is_outdated ? (
          <span className="shrink-0 rounded-full border border-[#30363d] px-2 py-0.5 text-[#8b949e]">
            outdated
          </span>
        ) : null}
        <span
          className={`shrink-0 rounded-full px-2 py-0.5 ${
            thread.is_resolved
              ? "bg-[#238636]/15 text-[#3fb950]"
              : "bg-[#d29922]/15 text-[#d29922]"
          }`}
        >
          {thread.is_resolved ? "resolved" : "unresolved"}
        </span>
      </button>

      {open ? (
        <div className="border-t border-[#30363d] p-3">
          <div className="flex flex-col gap-3">
            {thread.comments.map((c, i) => (
              <div key={keys[i]}>
                <p data-pr-find-text className="mb-1 text-xs text-[#8b949e]">
                  {c.author} · {relativeTime(c.created_at)}
                </p>
                <Markdown>{c.body}</Markdown>
              </div>
            ))}
            {/* The query pages thread comments at 10, from the START --
                the opener is the remark the replies answer (#1453). So
                what is missing is the NEWEST replies, and the notice sits
                where they would be and says so: the last reply shown is
                not the latest. */}
            {thread.comment_count > thread.comments.length ? (
              <p className="text-xs text-[#8b949e]">
                Showing the first {thread.comments.length} of {thread.comment_count} — newer
                replies are on GitHub.
              </p>
            ) : null}
          </div>

          {/* Every control is gated on the viewer's OWN permission for
              this thread. Without the gate a reader without write access
              gets a Resolve button that 403s on click -- the button
              would be lying about what it can do. */}
          {thread.viewer_can_reply ? (
            <div className="mt-3">
              <label htmlFor={`reply-${thread.id}`} className="sr-only">
                Reply to the conversation on {location(thread)}
              </label>
              <textarea
                id={`reply-${thread.id}`}
                value={reply}
                onChange={(e) => setText(draftKey, e.target.value)}
                rows={2}
                placeholder="Reply…"
                className="w-full rounded border border-[#30363d] bg-[#0d1117] p-2 text-sm text-[#e6edf3] placeholder:text-[#8b949e]"
              />
            </div>
          ) : null}

          <div className="mt-2 flex items-center gap-2">
            {thread.viewer_can_reply ? (
              <button
                type="button"
                // Empty replies are refused by the command too; disabling
                // here means the button never looks available for an
                // action that cannot happen.
                disabled={actionsDisabled || busy || reply.trim() === ""}
                onClick={() =>
                  run(
                    sendReply(thread.id, repo, number, reply),
                    "Replied",
                    `Could not reply on ${repo}#${number}`,
                    reply,
                  )
                }
                className="rounded border border-[#30363d] px-2 py-1 text-xs text-[#e6edf3] hover:bg-[#161b22] disabled:opacity-50"
              >
                {busy ? "Working…" : "Reply"}
              </button>
            ) : null}

            {!thread.is_resolved && thread.viewer_can_resolve ? (
              <button
                type="button"
                disabled={actionsDisabled || busy}
                onClick={() =>
                  run(
                    resolve(thread.id, repo, number),
                    "Conversation resolved",
                    `Could not resolve the conversation on ${repo}#${number}`,
                  )
                }
                className="rounded border border-[#30363d] px-2 py-1 text-xs text-[#e6edf3] hover:bg-[#161b22] disabled:opacity-50"
              >
                Resolve conversation
              </button>
            ) : null}

            {/* Resolving is one click with no confirmation, so the undo
                belongs beside it rather than only on github.com. */}
            {thread.is_resolved && thread.viewer_can_unresolve ? (
              <button
                type="button"
                disabled={actionsDisabled || busy}
                onClick={() =>
                  run(
                    unresolve(thread.id, repo, number),
                    "Conversation reopened",
                    `Could not reopen the conversation on ${repo}#${number}`,
                  )
                }
                className="rounded border border-[#30363d] px-2 py-1 text-xs text-[#e6edf3] hover:bg-[#161b22] disabled:opacity-50"
              >
                Reopen
              </button>
            ) : null}
          </div>
        </div>
      ) : null}
    </div>
  );
}
