import { act, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import { loadMarkdown } from "@/lib/markdownLoader";
import { toast } from "sonner";
import type { ReviewThread } from "@/types/pr";

vi.mock("sonner", () => ({ toast: { success: vi.fn(), error: vi.fn() } }));

const resolve = vi.fn(() => Promise.resolve());
const unresolve = vi.fn(() => Promise.resolve());
const reply = vi.fn(() => Promise.resolve());

vi.mock("../api/hooks", () => ({
  useResolveThread: () => resolve,
  useUnresolveThread: () => unresolve,
  useReplyToThread: () => reply,
}));

import { ReviewThreads } from "./ReviewThreads";
import { settle } from "@/test/settle";
import { usePrDrafts } from "@/store/prDrafts";

// Loaded, as it is by the time a reader opens anything (#2143).
beforeAll(loadMarkdown);

const thread = (over: Partial<ReviewThread> = {}): ReviewThread => ({
  id: "RT_1",
  is_resolved: false,
  is_outdated: false,
  path: "src/api/hooks.ts",
  line: 412,
  viewer_can_reply: true,
  viewer_can_resolve: true,
  viewer_can_unresolve: true,
  comments: [
    {
      author: "carol",
      created_at: "2026-08-20T10:00:00Z",
      author_is_bot: false,
      body: "This leaks the subscription",
    },
  ],
  comment_count: 1,
  ...over,
});

/// `total` defaults to "nothing missing", which is what every test that
/// is not about truncation means -- a default of 0 would instead make the
/// complete case the untested one.
const view = (threads: ReviewThread[], total = threads.length) =>
  render(<ReviewThreads account={0} threads={threads} total={total} repo="o/r" number={7} />);

beforeEach(() => {
  // Drafts outlive the page by design (#2148), so they outlive a test.
  usePrDrafts.setState(usePrDrafts.getInitialState());
  resolve.mockClear();
  unresolve.mockClear();
  reply.mockClear();
});
afterEach(() => {
  vi.clearAllMocks();
});

describe("ReviewThreads", () => {
  it("renders nothing when there are no conversations", () => {
    const { container } = view([]);
    expect(container.firstChild).toBeNull();
  });

  // The whole point of the section: an unresolved thread is what needs an
  // answer, so it must not be hidden behind a click.
  it("opens unresolved conversations and collapses settled ones", () => {
    view([thread(), thread({ id: "RT_2", is_resolved: true })]);
    const toggles = screen
      .getAllByRole("button")
      .filter((b) => b.getAttribute("aria-expanded") !== null);
    expect(toggles[0].getAttribute("aria-expanded")).toBe("true");
    expect(toggles[1].getAttribute("aria-expanded")).toBe("false");
  });

  it("puts actionable conversations before settled ones", () => {
    view([thread({ id: "RT_done", is_resolved: true, path: "a.ts" }), thread({ path: "b.ts" })]);
    const labels = screen
      .getAllByRole("button")
      .filter((b) => b.getAttribute("aria-expanded") !== null)
      .map((b) => b.textContent ?? "");
    expect(labels[0]).toContain("b.ts");
    expect(labels[1]).toContain("a.ts");
  });

  it("resolves a conversation by its thread id", async () => {
    view([thread()]);
    fireEvent.click(screen.getByRole("button", { name: "Resolve conversation" }));
    await settle();
    expect(resolve).toHaveBeenCalledWith("RT_1", "o/r", 7);
  });

  it("replies with the typed body", async () => {
    view([thread()]);
    fireEvent.change(screen.getByRole("textbox"), {
      target: { value: "good catch" },
    });
    fireEvent.click(screen.getByRole("button", { name: "Reply" }));
    await settle();
    expect(reply).toHaveBeenCalledWith("RT_1", "o/r", 7, "good catch");
  });

  // An empty reply posts a blank comment, which is never what the click
  // meant. The command refuses it too; this keeps the button from looking
  // available for something that cannot happen.
  it("will not send an empty reply", () => {
    view([thread()]);
    expect(
      screen.getByRole("button", { name: "Reply" }).hasAttribute("disabled"),
    ).toBe(true);
    fireEvent.change(screen.getByRole("textbox"), { target: { value: "   " } });
    expect(
      screen.getByRole("button", { name: "Reply" }).hasAttribute("disabled"),
    ).toBe(true);
  });

  // Every control is gated on the viewer's own permission: an ungated
  // button renders and then 403s, which is a button that lies.
  it("hides Resolve when the viewer may not resolve", () => {
    view([thread({ viewer_can_resolve: false })]);
    expect(screen.queryByRole("button", { name: "Resolve conversation" })).toBeNull();
  });

  it("hides the reply box when the viewer may not reply", () => {
    view([thread({ viewer_can_reply: false })]);
    expect(screen.queryByRole("textbox")).toBeNull();
    expect(screen.queryByRole("button", { name: "Reply" })).toBeNull();
  });

  it("offers Reopen only on a resolved thread the viewer may unresolve", async () => {
    view([thread({ is_resolved: true })]);
    fireEvent.click(
      screen.getAllByRole("button").filter((b) => b.getAttribute("aria-expanded"))[0],
    );
    fireEvent.click(screen.getByRole("button", { name: "Reopen" }));
    await settle();
    expect(unresolve).toHaveBeenCalledWith("RT_1", "o/r", 7);
  });

  it("hides Reopen when the viewer may not unresolve", () => {
    view([thread({ is_resolved: true, viewer_can_unresolve: false })]);
    expect(screen.queryByRole("button", { name: "Reopen" })).toBeNull();
  });

  // Outdated means the anchor line is gone, NOT that the question was
  // answered. Presenting it as resolved would tell the user something
  // untrue about work they still owe.
  it("marks an outdated thread as outdated and still unresolved", () => {
    view([thread({ is_outdated: true })]);
    expect(screen.getByText("outdated")).toBeTruthy();
    expect(screen.getByText("unresolved")).toBeTruthy();
  });

  /// An outdated thread is stranded, not answered: the code moved out
  /// from under it. It must sort and default with the SETTLED threads --
  /// the same rule `unresolved_threads` uses to leave it out of the
  /// count -- or the header says "0 unresolved" above a conversation
  /// presented as awaiting action.
  it("treats an outdated thread as settled, not as actionable", () => {
    view([
      thread({ id: "RT_old", is_outdated: true, path: "stale.ts" }),
      thread({ id: "RT_live", path: "live.ts" }),
    ]);
    const toggles = screen
      .getAllByRole("button")
      .filter((b) => b.getAttribute("aria-expanded") !== null);

    // The live thread sorts first and opens; the outdated one does not.
    expect(toggles[0].textContent).toContain("live.ts");
    expect(toggles[0].getAttribute("aria-expanded")).toBe("true");
    expect(toggles[1].textContent).toContain("stale.ts");
    expect(toggles[1].getAttribute("aria-expanded")).toBe("false");
  });

  // `line` is null exactly when the anchor is gone; "src/poll.rs:null"
  // points at a line that does not exist.
  it("shows the path alone when the line is gone", () => {
    view([thread({ is_outdated: true, line: null, path: "src/poll.rs" })]);
    expect(screen.getByText("src/poll.rs")).toBeTruthy();
    expect(screen.queryByText(/null/)).toBeNull();
  });

  /// #1453: the thread pages from its opener, so what is missing is the
  /// NEWEST replies -- and the notice has to say so, or the last reply
  /// shown reads as the latest.
  it("says when a thread has more comments than it shows, and that the newer ones are missing", () => {
    view([thread({ comment_count: 12 })]);
    expect(screen.getByText(/Showing the first 1 of 12 — newer replies are on GitHub/)).toBeTruthy();
  });

  /// #802: the defect was SILENCE, not the window. A list short of the
  /// real count must say so, because an unresolved blocking conversation
  /// can sit in the gap while the section looks finished.
  it("says when conversations are missing from the list", () => {
    view([thread(), thread({ id: "RT_2" })], 25);
    expect(screen.getByText(/Showing 2 of 25 conversations/)).toBeTruthy();
  });

  /// The complement, and the more important half: a complete list must
  /// not be annotated. A "showing 7 of 7" on every pull request trains
  /// the reader to ignore the line that matters.
  it("says nothing when every conversation arrived", () => {
    view([thread(), thread({ id: "RT_2" })]);
    expect(screen.queryByText(/Showing 2 of/)).toBeNull();
  });

  /// A total BELOW the length is possible -- the two numbers can come
  /// from slightly different moments -- and is not a shortfall. Subtract
  /// instead of comparing and this renders "Showing 2 of 1".
  it("says nothing when the total is smaller than what arrived", () => {
    view([thread(), thread({ id: "RT_2" })], 1);
    expect(screen.queryByText(/Showing/)).toBeNull();
  });

  /// The header counts what ARRIVED, and admits the total beside it only
  /// when the two differ -- the same rule as the notice.
  it("shows both counts in the header only when truncated", () => {
    const { unmount } = view([thread()], 9);
    expect(screen.getByText("1 of 9")).toBeTruthy();
    unmount();

    view([thread()]);
    expect(screen.queryByText(/1 of/)).toBeNull();
  });

  /// Settled threads normally collapse because they are history. When the
  /// list is truncated they open anyway: "resolved" is only known about
  /// the threads that arrived, so a wall of collapsed cards over a
  /// truncation notice is the reassuring-looking view #802 is about. Same
  /// reasoning as the Checks panel opening when capped (#790).
  it("opens settled conversations when the list is truncated", () => {
    view([thread({ id: "RT_done", is_resolved: true })], 40);
    const toggles = screen
      .getAllByRole("button")
      .filter((b) => b.getAttribute("aria-expanded") !== null);
    expect(toggles[0].getAttribute("aria-expanded")).toBe("true");
  });

  /// And the user can still close it: forcing the INITIAL state open must
  /// not pin it, or the truncation notice has taken a control away.
  it("lets a force-opened conversation still be collapsed", () => {
    view([thread({ id: "RT_done", is_resolved: true })], 40);
    const toggle = screen
      .getAllByRole("button")
      .filter((b) => b.getAttribute("aria-expanded") !== null)[0];
    fireEvent.click(toggle);
    expect(toggle.getAttribute("aria-expanded")).toBe("false");
  });
});


describe("background conversation continuity", () => {
  it.each(["is_resolved", "is_outdated"] as const)("preserves draft, focus and selection when %s moves the card and back", field => {
    const edited = thread({ path: "edited.ts" });
    const other = thread({ id: "RT_other", path: "other.ts" });
    const { rerender } = view([edited, other]);
    const box = screen.getByRole("textbox", { name: /edited.ts/ }) as HTMLTextAreaElement;
    fireEvent.change(box, { target: { value: "unsent background draft" } });
    box.focus(); box.setSelectionRange(3, 9, "backward");
    for (const changed of [{ ...edited, [field]: true }, edited]) {
      rerender(<ReviewThreads account={0} threads={[changed, other]} total={2} repo="o/r" number={7} />);
      const order = screen.getAllByRole("button").filter(button => button.hasAttribute("aria-expanded"));
      expect(order[0].textContent).toContain(changed[field] ? "other.ts" : "edited.ts");
      if (changed[field]) expect(screen.getByText(field === "is_resolved" ? "resolved" : "outdated")).toBeTruthy();
      expect(screen.getByRole("textbox", { name: /edited.ts/ })).toBe(box);
      expect(document.activeElement).toBe(box);
      expect(box.value).toBe("unsent background draft");
      expect([box.selectionStart, box.selectionEnd, box.selectionDirection]).toEqual([3, 9, "backward"]);
    }
  });
  it("isolates drafts on a real PR change", () => {
    const { rerender } = view([thread()]);
    fireEvent.change(screen.getByRole("textbox"), { target: { value: "private draft" } });
    rerender(<ReviewThreads account={0} threads={[thread()]} total={1} repo="o/r" number={8} />);
    expect((screen.getByRole("textbox") as HTMLTextAreaElement).value).toBe("");
  });
  it.each(["newer", "unchanged", "failure"])("handles pending reply completion with %s text", async mode => {
    let finish!: () => void, fail!: (error: Error) => void;
    reply.mockImplementationOnce(() => new Promise<void>((resolve, reject) => { finish = resolve; fail = reject; }));
    view([thread()]);
    const box = screen.getByRole("textbox") as HTMLTextAreaElement;
    fireEvent.change(box, { target: { value: "submitted" } });
    fireEvent.click(screen.getByRole("button", { name: "Reply" }));
    if (mode === "newer") fireEvent.change(box, { target: { value: "next draft" } });
    await act(async () => { if (mode === "failure") fail(new Error("offline")); else finish(); });
    expect(box.value).toBe(mode === "newer" ? "next draft" : mode === "failure" ? "submitted" : "");
  });
  it("does not erase an unsent reply on resolution", async () => {
    view([thread()]);
    const box = screen.getByRole("textbox") as HTMLTextAreaElement;
    fireEvent.change(box, { target: { value: "still composing" } });
    await act(async () => fireEvent.click(screen.getByRole("button", { name: "Resolve conversation" })));
    expect(box.value).toBe("still composing");
  });
});

it("preserves intentional closed disclosure and never takes focus from another conversation", () => {
  const first = thread({ path: "first.ts" }); const second = thread({ id: "RT_2", path: "second.ts" });
  const { rerender } = view([first, second]);
  const toggle = screen.getByRole("button", { name: /first.ts/ });
  fireEvent.click(toggle);
  const other = screen.getByRole("textbox", { name: /second.ts/ }); other.focus();
  rerender(<ReviewThreads account={0} threads={[{ ...first, is_resolved: true }, second]} total={2} repo="o/r" number={7} />);
  expect(screen.getByRole("button", { name: /first.ts/ })).toBe(toggle);
  expect(toggle.getAttribute("aria-expanded")).toBe("false");
  expect(document.activeElement).toBe(other);
});


/// #2148: an unsent reply was lost on leaving the page.
describe("an unsent reply", () => {
  const box = () => screen.getByRole<HTMLTextAreaElement>("textbox");
  const type = (value: string) => fireEvent.change(box(), { target: { value } });

  it("survives leaving, and stays off other conversations", () => {
    const first = view([thread()]);
    type("half a thought");
    first.unmount();
    const other = view([thread({ id: "RT_2" })]);
    expect(box().value).toBe("");
    other.unmount();
    view([thread()]);
    expect(box().value).toBe("half a thought");
  });

  it.each([[false, ""], [true, "good catch"]])("sent before leaving (refused: %s), is guarded in flight and reads %j after", async (refused, after) => {
    let settleSend!: () => void;
    reply.mockImplementationOnce(() => new Promise<void>((ok, no) => { settleSend = refused ? () => no("refused") : ok; }));
    const first = view([thread()]);
    type("good catch");
    fireEvent.click(screen.getByRole("button", { name: "Reply" }));
    first.unmount();
    view([thread()]);
    expect(box().value).toBe("good catch");
    expect(screen.getByRole<HTMLButtonElement>("button", { name: "Working…" }).disabled).toBe(true);
    await act(async () => { settleSend(); });
    expect(box().value).toBe(after);
    expect(reply).toHaveBeenCalledTimes(1);
  });
});

describe("retired conversation actions", () => {
  // A late success stays silent. A late failure is said, naming the pull
  // request it was for (#2147), and still changes nothing on the next page.
  it.each(["resolve", "reply", "reopen"])("reports a late %s only when it failed, and leaves the next detail alone", async action => {
    for (const fail of [false, true]) {
      vi.clearAllMocks();
      let finish!: () => void;
      let reject!: (error: unknown) => void;
      const pending = new Promise<void>((done, failed) => { finish = done; reject = failed; });
      const command = action === "resolve" ? resolve : action === "reply" ? reply : unresolve;
      command.mockImplementationOnce(() => pending);
      const first = view([thread({ is_resolved: action === "reopen" })]);
      if (action === "reopen") fireEvent.click(screen.getByRole("button", { expanded: false }));
      if (action === "reply") fireEvent.change(screen.getByRole("textbox"), { target: { value: "old draft" } });
      fireEvent.click(screen.getByRole("button", { name: action === "resolve" ? "Resolve conversation" : action === "reply" ? "Reply" : "Reopen" }));
      first.unmount();
      const next = view([thread({ id: "next-thread" })]);
      await act(async () => { if (fail) reject("old failure"); else finish(); });
      expect(toast.success).not.toHaveBeenCalled();
      if (fail) {
        expect(toast.error).toHaveBeenCalledExactlyOnceWith(
          expect.stringMatching(/^Could not .*o\/r#7$/),
          { description: "old failure" },
        );
      } else {
        expect(toast.error).not.toHaveBeenCalled();
      }
      expect((screen.getByRole("textbox") as HTMLTextAreaElement).value).toBe("");
      next.unmount();
    }
  });
});
