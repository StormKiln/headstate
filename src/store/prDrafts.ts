import { create } from "zustand";
import { prKey } from "../lib/prIdentity";
import type { PrIdentity } from "../types/identity";

/// Unsent pull request comments: one per pull request (#2141), and one per
/// conversation for a reply (#2148). GitHub and GitLab both keep theirs here.
///
/// The text used to live in the component, so going back to the list threw it
/// away. Held here it survives the page for the life of the app.
///
/// Every key names the account it was typed under, so changing account cannot
/// offer one person's words to be sent as another's (#2148).
///
/// In MEMORY only, never persisted: a comment can quote private code, and
/// writing it to disk is not something typing it asked for.
///
/// `sending` is beside the text because the two outlive the page together.
/// A draft restored while its own send is still running would otherwise sit
/// above an enabled button, which is #2133's duplicate by another route.
interface PrDraftStore {
  text: Record<string, string>;
  /// The action in flight, by the key it was sent under.
  sending: Record<string, string>;
  /// GitLab merge requests whose last write may have landed unseen, until
  /// the user says they looked (#2148). A restored draft without this would
  /// offer to post what may already be posted.
  unverified: Record<string, true>;
  setText: (key: string, text: string) => void;
  startSend: (key: string, action: string) => void;
  /// Settle a send of `sent`. The draft goes only when GitHub confirmed it
  /// and the text is still what was sent (#2133).
  endSend: (key: string, sent: string, posted: boolean) => void;
  /// `endSend` for GitLab, where one action at a time runs on the whole
  /// merge request while the text belongs to a comment or one discussion.
  settleGitLab: (mr: string, draft: string, sent: string | undefined, outcome: "posted" | "unsent" | "unverified") => void;
  setChecked: (mr: string) => void;
}

const without = <T,>(from: Record<string, T>, key: string): Record<string, T> =>
  Object.fromEntries(Object.entries(from).filter(([k]) => k !== key));

export const usePrDrafts = create<PrDraftStore>()((set) => ({
  text: {},
  sending: {},
  unverified: {},
  setText: (key, text) =>
    set((s) => ({ text: text === "" ? without(s.text, key) : { ...s.text, [key]: text } })),
  startSend: (key, action) => set((s) => ({ sending: { ...s.sending, [key]: action } })),
  endSend: (key, sent, posted) =>
    set((s) => ({
      sending: without(s.sending, key),
      text: posted && s.text[key] === sent ? without(s.text, key) : s.text,
    })),
  settleGitLab: (mr, draft, sent, outcome) =>
    set((s) => ({
      sending: without(s.sending, mr),
      unverified: outcome === "unverified" ? { ...s.unverified, [mr]: true } : without(s.unverified, mr),
      text: outcome === "posted" && sent !== undefined && s.text[draft] === sent ? without(s.text, draft) : s.text,
    })),
  setChecked: (mr) => set((s) => ({ unverified: without(s.unverified, mr) })),
}));

/// The key a GitHub pull request's draft is held under. Lower-cased as
/// `PrDetailView`'s own identity is: GitHub names are case-insensitive, and
/// a link can spell one differently from the list. `account` is the
/// generation from `useReviewAccountGeneration`, which that page is keyed on.
export function prDraftKey(account: number, repo: string, number: number): string {
  return JSON.stringify([account, prKey({ repo: repo.toLowerCase(), number })]);
}

/// The key a reply to a GitHub conversation is held under: its pull request
/// and the thread, so no draft can appear on another pull request.
export function threadDraftKey(account: number, repo: string, number: number, threadId: string): string {
  return JSON.stringify([prDraftKey(account, repo, number), threadId]);
}

/// The key a GitLab draft is held under: the merge request's own comment, or
/// the reply to one discussion on it. `viewer` is null while the account is
/// not verified, which is its own scope rather than anybody's.
export function gitLabDraftKey(viewer: string | null | undefined, identity: PrIdentity, discussion?: string): string {
  return JSON.stringify([viewer ?? null, prKey(identity), discussion ?? null]);
}
