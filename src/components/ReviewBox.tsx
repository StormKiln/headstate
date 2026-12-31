import type { ReviewVerdictName } from "../api/tauri";
import { usePrDrafts } from "../store/prDrafts";

/// Approve, request changes, or comment on a pull request.
///
/// The to-review queue was read-only by construction, so the single most
/// common action a reviewer takes -- approving -- meant leaving the app.
/// This is the first write Headstate makes to a pull request the user
/// does NOT own.
///
/// Presentational: the caller owns the mutation, so this component can be
/// tested without a Tauri IPC mock and the detail view keeps one place
/// where writes happen.
export function ReviewBox({
  draftKey,
  onSubmit,
  busy,
  viewer,
  author,
  latestReviews,
  approveWontCount = null,
  approveCaveat = null,
  commentDisabled = false,
  reviewDisabled = false,
}: {
  /// Which pull request's draft this box edits, from `prDraftKey` (#2141).
  draftKey: string;
  /// Send a verdict. Resolves `true` only when GitHub confirmed it, and
  /// anything else leaves the text alone (#2133): a refusal, or a send
  /// that was never made.
  onSubmit: (verdict: ReviewVerdictName, body: string) => Promise<boolean>;
  /// Which verdict is in flight, or null. All three disable together:
  /// they are alternatives, not a queue.
  busy: ReviewVerdictName | null;
  /// The authenticated login, or undefined if it could not be fetched.
  viewer: string | undefined;
  author: string;
  /// Every reviewer's latest verdict, used to find the viewer's own.
  latestReviews?: { author: string; state: string }[];
  /// The base branch requires the latest push to be approved by someone
  /// else, and the viewer pushed it (#1451). The sentence to show. Approve
  /// stays ENABLED: GitHub records the approval, it just does not count
  /// toward merging, and the reviewer may still want it on record.
  approveWontCount?: string | null;
  /// The same rule with the pusher unknown: a qualifier, Approve stays.
  approveCaveat?: string | null;
  commentDisabled?: boolean;
  reviewDisabled?: boolean;
}) {
  // Read here rather than passed down, so a keystroke re-renders this box
  // and not the whole pull request.
  const body = usePrDrafts((s) => s.text[draftKey] ?? "");
  // This draft's own send, which can outlive the page it was made from.
  const sending = usePrDrafts((s) => s.sending[draftKey] ?? null);
  const { setText, startSend, endSend } = usePrDrafts.getState();
  const inFlight = busy ?? sending;

  // Posted text leaves the box (#2133). Left in it, it read as unsent and
  // the still-enabled button posted a public duplicate.
  //
  // `endSend` compares with what was SENT, `ReviewThreads`' rule: text
  // typed while the request was in flight is a new comment, not the one
  // that posted. It writes to the store, so a send confirmed after the
  // user went back to the list still clears its draft (#2141).
  const submit = (verdict: ReviewVerdictName) => {
    const sent = body;
    startSend(draftKey, verdict);
    void onSubmit(verdict, sent).then(
      (posted) => endSend(draftKey, sent, posted),
      () => endSend(draftKey, sent, false),
    );
  };

  // What the VIEWER already decided, which is why the button can say
  // "Approved" rather than resetting to "Approve" and leaving the user
  // unable to tell whether their click did anything.
  //
  // Note DISMISSED is deliberately not treated as an approval: GitHub
  // dismisses a review when the branch changes under it, and showing
  // "Approved" then would state something false about the current code.
  const mine =
    viewer === undefined
      ? undefined
      : latestReviews?.find((r) => r.author === viewer)?.state;
  const alreadyApproved = mine === "APPROVED";

  // GitHub refuses self-approval outright, so offering the button and
  // surfacing a GraphQL refusal after the click is strictly worse than
  // saying so up front.
  //
  // Note the direction of the unknown case: `viewer` undefined means the
  // login could not be fetched, and "we could not ask" is not "it is
  // yours". Hiding approve on an unknown viewer would silently remove the
  // main action of this component; leaving it lets GitHub have the final
  // word, which it does anyway.
  const isOwn = viewer !== undefined && viewer === author;

  // GitHub rejects REQUEST_CHANGES and COMMENT without body text. Checked
  // here so the user sees a disabled button rather than a refusal after a
  // round-trip.
  const hasBody = body.trim().length > 0;

  const verdicts: { name: ReviewVerdictName; label: string; enabled: boolean }[] = [
    // Approving twice is not an error on GitHub's side, but offering it
    // as though nothing had happened is the reported confusion. Once
    // the viewer's approval is on record the button states it.
    {
      name: "approve",
      label: alreadyApproved ? "Approved" : "Approve",
      enabled: !alreadyApproved && !reviewDisabled,
    },
    { name: "request_changes", label: "Request changes", enabled: hasBody && !reviewDisabled },
    { name: "comment", label: "Comment", enabled: hasBody && !commentDisabled },
  ];

  return (
    <div className="rounded-md border border-[#30363d] p-3">
      <textarea
        value={body}
        onChange={(e) => setText(draftKey, e.target.value)}
        placeholder={
          isOwn
            ? "Comment on your pull request…"
            : "Leave a comment (required to request changes)…"
        }
        rows={3}
        className="w-full resize-y rounded border border-[#30363d] bg-[#0d1117] px-2 py-1.5 text-sm text-[#e6edf3] placeholder:text-[#8b949e]"
      />
      <div className="mt-2 flex flex-wrap items-center gap-2">
        {verdicts
          .filter((v) => !(isOwn && v.name === "approve"))
          .map((v) => (
            <button
              key={v.name}
              type="button"
              disabled={!v.enabled || inFlight !== null}
              onClick={() => submit(v.name)}
              title={v.name === "approve" && approveWontCount ? approveWontCount : undefined}
              className={`rounded px-3 py-1.5 text-sm ${
                v.name === "approve"
                  ? "bg-[#238636] font-medium text-white hover:bg-[#1a7f37] disabled:opacity-50"
                  : "border border-[#30363d] text-[#e6edf3] hover:bg-[#161b22] disabled:opacity-50"
              }`}
            >
              {inFlight === v.name ? "Working…" : v.label}
            </button>
          ))}
        {isOwn ? (
          <span className="text-xs text-[#8b949e]">
            GitHub does not allow approving your own pull request.
          </span>
        ) : approveWontCount ? (
          // Prominent, and shown before AND after approving: the approval
          // is recorded either way, so the one thing the reviewer must not
          // take from "Approved" is that the merge is now unblocked.
          <span role="status" className="text-sm font-medium text-[#d29922]">
            {approveWontCount}
          </span>
        ) : approveCaveat ? (
          <span className="text-xs text-[#8b949e]">{approveCaveat}</span>
        ) : null}
        {/* The other half of "did my click work": a verdict that is not
            an approval still deserves saying out loud, since the button
            row alone cannot express it. */}
        {mine === "CHANGES_REQUESTED" ? (
          <span className="text-xs text-[#d29922]">You requested changes.</span>
        ) : mine === "DISMISSED" ? (
          <span className="text-xs text-[#8b949e]">
            Your review was dismissed — the branch changed since you left it.
          </span>
        ) : null}
      </div>
    </div>
  );
}
