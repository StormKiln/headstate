import { beforeEach, describe, expect, it, vi } from "vitest";
import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import type { ReactNode } from "react";
import { settle } from "@/test/settle";
import { usePrDrafts } from "../store/prDrafts";
import { GitLabViewerProvider } from "../api/authAvailability";
import type { GitLabCapabilities, GitLabDetail as Detail, GitLabReceipt } from "../types/gitlabActions";
import type { MergeRequest } from "../types/gitlab";
import { GitLabSummary } from "./SourceQueue";
import { GitLabDetail } from "./GitLabDetail";
import { GitLabBulkActions } from "./GitLabBulkActions";
import { getGitLabActionCapabilities, getGitLabDetail, gitLabAction } from "../api/tauri";

vi.mock("../api/tauri", async (original) => ({ ...await original<Record<string, unknown>>(), getGitLabActionCapabilities: vi.fn(), getGitLabDetail: vi.fn(), gitLabAction: vi.fn() }));
const toastError = vi.hoisted(() => vi.fn());
vi.mock("sonner", () => ({ toast: { success: vi.fn(), error: toastError } }));
const openUrl = vi.hoisted(() => vi.fn(() => Promise.resolve()));
vi.mock("@tauri-apps/plugin-opener", () => ({ openUrl }));

const identity = { source: { provider: "gitlab" as const, host: "gitlab.com" }, repo: "group/subgroup/project", number: 7 };
const capabilities: GitLabCapabilities = {
  identity, head_oid: "head-7", actions: [{ action: "close", allowed: true, reason: null }, { action: "comment", allowed: true, reason: null }, { action: "merge", allowed: false, reason: "Not mergeable" }],
  discussions: [], discussions_complete: true,
};
const detail: Detail = {
  core: { identity, id: 77, title: "A change", url: "https://gitlab.com/group/subgroup/project/-/merge_requests/7", state: "opened", is_draft: true, body: null, author: "person", head_ref: "topic", head_oid: "head-7", base_ref: "main", detailed_merge_status: "draft_status", blocking_discussions_resolved: null },
  pipelines: { pipelines: { state: "available", value: { items: [], total: 0, coverage: "complete" } }, current_head_jobs: null },
  approvals: { state: "unavailable", issue: "forbidden" }, approval_rules: { state: "unavailable", issue: "forbidden" },
  comments: { state: "available", value: { items: [], total: 0, coverage: "complete" } },
  discussions: { state: "available", value: { discussions: { items: [], total: 0, coverage: "complete" }, unresolved_resolvable: 0 } },
};

function wrap(children: ReactNode) {
  return render(<QueryClientProvider client={new QueryClient({ defaultOptions: { queries: { retry: false }, mutations: { retry: false } } })}>{children}</QueryClientProvider>);
}

beforeEach(() => {
  vi.resetAllMocks();
  // Drafts and unconfirmed writes outlive the page by design (#2148).
  usePrDrafts.setState(usePrDrafts.getInitialState());
  vi.mocked(getGitLabActionCapabilities).mockResolvedValue(capabilities);
  vi.mocked(getGitLabDetail).mockResolvedValue(detail);
  vi.mocked(gitLabAction).mockResolvedValue({ identity, action: "close", outcome: "verified", message: "GitLab action verified." });
});

describe("GitLab actions", () => {
  it("routes the exact provider/host/project/IID and displayed head after confirmation", async () => {
    wrap(<GitLabDetail identity={identity} />);
    fireEvent.click(await screen.findByRole("button", { name: "Close MR" }));
    expect(gitLabAction).not.toHaveBeenCalled();
    fireEvent.click(screen.getByRole("button", { name: "Confirm" }));
    await waitFor(() => expect(gitLabAction).toHaveBeenCalledExactlyOnceWith({ identity, action: "close", expected_head: "head-7", body: undefined, discussion_id: undefined }));
    expect(await screen.findByText("Close MR: GitLab action verified.")).toBeTruthy();
    expect(screen.queryByRole("button", { name: "Merge MR" })).toBeNull();
  });

  it.each([new Error("headstate:not-asked cooldown"), "headstate:not-asked cooldown"])("keeps a definitely unasked action distinct from uncertain dispatch: %s", async error => {
    vi.mocked(gitLabAction).mockRejectedValue(error);
    wrap(<GitLabDetail identity={identity} />);
    fireEvent.click(await screen.findByRole("button", { name: "Close MR" }));
    fireEvent.click(screen.getByRole("button", { name: "Confirm" }));
    await screen.findByRole("alert");
    expect((screen.getByRole("button", { name: "Close MR" }) as HTMLButtonElement).disabled).toBe(false);
    expect(gitLabAction).toHaveBeenCalledTimes(1);
  });

  it("shows an unverified write without success or automatic retry", async () => {
    vi.mocked(gitLabAction).mockResolvedValue({ identity, action: "close", outcome: "unverified", message: "The action may have applied. Refresh before trying again." });
    wrap(<GitLabDetail identity={identity} />);
    fireEvent.click(await screen.findByRole("button", { name: "Close MR" }));
    fireEvent.click(screen.getByRole("button", { name: "Confirm" }));
    expect((await screen.findByRole("alert")).textContent).toContain("may have applied");
    expect(gitLabAction).toHaveBeenCalledTimes(1);
    expect((screen.getByRole("button", { name: "Close MR" }) as HTMLButtonElement).disabled).toBe(true);
    fireEvent.click(screen.getByRole("button", { name: "Close MR" }));
    expect(gitLabAction).toHaveBeenCalledTimes(1);
    expect(screen.queryByText("Close MR: GitLab action verified.")).toBeNull();
  });

  /// #2147: the outcome was held in the page, so leaving it said nothing.
  it.each<[string, () => Promise<GitLabReceipt>, string | null]>([
    ["rejected", () => Promise.reject("the host did not answer"), "Could not confirm “Close MR” on group/subgroup/project!7"],
    ["declined", () => Promise.reject("headstate:not-asked cooldown"), "Did not send “Close MR” on group/subgroup/project!7"],
    ["unverified", () => Promise.resolve({ identity, action: "close", outcome: "unverified", message: "May have applied." }), "Could not confirm “Close MR” on group/subgroup/project!7"],
    ["verified", () => Promise.resolve({ identity, action: "close", outcome: "verified", message: "Done." }), null],
  ])("after leaving, a %s action is said only when it did not succeed", async (_, answer, title) => {
    let go!: () => void;
    const gate = new Promise<void>((ok) => { go = ok; });
    vi.mocked(gitLabAction).mockImplementation(() => gate.then(answer));
    const page = wrap(<GitLabDetail identity={identity} />);
    fireEvent.click(await screen.findByRole("button", { name: "Close MR" }));
    fireEvent.click(screen.getByRole("button", { name: "Confirm" }));
    page.unmount();
    go();
    await settle();
    if (title === null) expect(toastError).not.toHaveBeenCalled();
    else expect(toastError).toHaveBeenCalledExactlyOnceWith(title, { description: expect.any(String) });
  });

  it("suppresses writes when permission and detail heads or hosts disagree", async () => {
    vi.mocked(getGitLabActionCapabilities).mockResolvedValue({ ...capabilities, identity: { ...identity, source: { provider: "gitlab", host: "other.example" } } });
    const view = wrap(<GitLabDetail identity={identity} />);
    await screen.findByText(/Action permissions and MR head/);
    expect(screen.queryByRole("button", { name: "Close MR" })).toBeNull();
    view.unmount();
    vi.mocked(getGitLabActionCapabilities).mockResolvedValue({ ...capabilities, head_oid: "new-head" });
    wrap(<GitLabDetail identity={identity} />);
    await screen.findByText(/Action permissions and MR head/);
    expect(screen.queryByRole("button", { name: "Close MR" })).toBeNull();
  });

  it("keeps missing approval and CI measurements explicit", async () => {
    wrap(<GitLabDetail identity={identity} />);
    expect(await screen.findByText("Approvals unavailable (forbidden).")).toBeTruthy();
    expect(screen.getByText("No pipelines returned. CI success has not been established.")).toBeTruthy();
    expect(screen.getByText("Current-head jobs were not checked.")).toBeTruthy();
  });

  it("suppresses system-note replies while retaining permitted discussion replies", async () => {
    const system = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const discussion = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
    vi.mocked(getGitLabActionCapabilities).mockResolvedValue({
      ...capabilities,
      actions: [...capabilities.actions, { action: "reply", allowed: true, reason: null }],
      discussions: [
        { id: system, can_reply: false, can_resolve: false, resolved: false },
        { id: discussion, can_reply: true, can_resolve: false, resolved: false },
      ],
    });
    vi.mocked(getGitLabDetail).mockResolvedValue({
      ...detail,
      discussions: { state: "available", value: { unresolved_resolvable: 0, discussions: {
        total: 2, coverage: "complete", items: [system, discussion].map((id, index) => ({
          id, individual_note: index === 0,
          notes: [{ comment: { id: index + 1, author: "person", body: index === 0 ? "Changed title" : "Review note", created_at: null, system: index === 0 }, kind: null, resolvable: false, resolved: false }],
        })),
      } } },
    });
    wrap(<GitLabDetail identity={identity} />);
    await screen.findByText("Changed title");
    expect(screen.getAllByLabelText("Discussion reply")).toHaveLength(1);
    fireEvent.change(screen.getByLabelText("Discussion reply"), { target: { value: "Thanks" } });
    fireEvent.click(screen.getByRole("button", { name: "Reply" }));
    fireEvent.click(screen.getByRole("button", { name: "Confirm" }));
    await waitFor(() => expect(gitLabAction).toHaveBeenCalledExactlyOnceWith({ identity, action: "reply", expected_head: "head-7", body: "Thanks", discussion_id: discussion }));
  });

  it("reports an uncertain CI retry without claiming success", async () => {
    vi.mocked(getGitLabActionCapabilities).mockResolvedValue({ ...capabilities, actions: [{ action: "retry_ci", allowed: true, reason: null }] });
    vi.mocked(gitLabAction).mockResolvedValue({ identity, action: "retry_ci", outcome: "unverified", message: "The GitLab action could not be verified. Refresh before trying again." });
    wrap(<GitLabDetail identity={identity} />);
    fireEvent.click(await screen.findByRole("button", { name: "Retry failed CI" }));
    fireEvent.click(screen.getByRole("button", { name: "Confirm" }));
    expect((await screen.findByRole("alert")).textContent).toContain("Retry failed CI: The GitLab action could not be verified.");
    expect(gitLabAction).toHaveBeenCalledTimes(1);
    expect(screen.queryByText(/action verified\./)).toBeNull();
  });

  it("retains per-identity bulk results and clears uncertain writes rather than retrying them", async () => {
    const other = { ...identity, number: 8 };
    const rows = [{ ...identity, head_oid: "head-7" }, { ...other, head_oid: "head-8" }] as MergeRequest[];
    vi.mocked(getGitLabActionCapabilities).mockImplementation(async (requested) => ({ ...capabilities, identity: requested, head_oid: `head-${requested.number}` }));
    vi.mocked(gitLabAction).mockImplementation(async (request) => ({ identity: request.identity, action: request.action, outcome: request.identity.number === 7 ? "verified" : "unverified", message: "receipt" }));
    const settled = vi.fn();
    wrap(<GitLabBulkActions rows={rows} onSettled={settled} onBusy={vi.fn()} />);
    fireEvent.click(await screen.findByRole("button", { name: "Close MRs" }));
    fireEvent.click(screen.getByRole("button", { name: "Confirm" }));
    await waitFor(() => expect(settled).toHaveBeenCalledTimes(1));
    expect(gitLabAction).toHaveBeenNthCalledWith(1, { identity, action: "close", expected_head: "head-7" });
    expect(gitLabAction).toHaveBeenNthCalledWith(2, { identity: other, action: "close", expected_head: "head-8" });
    expect(screen.getByText(/!7: verified/)).toBeTruthy();
    expect(screen.getByText(/!8: could not verify/)).toBeTruthy();
    expect(gitLabAction).toHaveBeenCalledTimes(2);
  });

  it("offers no bulk action when one permission read fails", async () => {
    vi.mocked(getGitLabActionCapabilities).mockRejectedValue("Forbidden");
    wrap(<GitLabBulkActions rows={[{ ...identity, head_oid: "head-7" }] as MergeRequest[]} onSettled={vi.fn()} onBusy={vi.fn()} />);
    await screen.findByText(/Permissions and selected MR heads/);
    expect(screen.queryByRole("button", { name: "Close MRs" })).toBeNull();
    expect(gitLabAction).not.toHaveBeenCalled();
  });
});


/// #2148: GitLab comments and replies were lost on leaving the page.
describe("unsent GitLab text", () => {
  const discussion = "a".repeat(40);
  const KINDS = [["MR comment", "Post comment"], ["Discussion reply", "Reply"]] as const;
  const box = (label: string) => screen.findByLabelText<HTMLTextAreaElement>(label);
  const open = (number = 7) => {
    const id = { ...identity, number };
    vi.mocked(getGitLabActionCapabilities).mockResolvedValue({
      ...capabilities, identity: id,
      actions: [...capabilities.actions, { action: "reply", allowed: true, reason: null }],
      discussions: [{ id: discussion, can_reply: true, can_resolve: false, resolved: false }],
    });
    vi.mocked(getGitLabDetail).mockResolvedValue({
      ...detail, core: { ...detail.core, identity: id },
      discussions: { state: "available", value: { unresolved_resolvable: 0, discussions: { total: 1, coverage: "complete", items: [
        { id: discussion, notes: [{ comment: { id: 1, author: "person", body: "Review note", created_at: null, system: false }, kind: null, resolvable: false, resolved: false }] },
      ] } } },
    } as unknown as Detail);
    return wrap(<GitLabDetail identity={id} />);
  };
  const send = async (button: string) => {
    await waitFor(() => expect(screen.getByRole<HTMLButtonElement>("button", { name: button }).disabled).toBe(false));
    fireEvent.click(screen.getByRole("button", { name: button }));
    fireEvent.click(screen.getByRole("button", { name: "Confirm" }));
    await settle();
  };

  it.each(KINDS)("%s survives leaving, and stays off another merge request", async (label) => {
    const first = open();
    fireEvent.change(await box(label), { target: { value: "half a thought" } });
    first.unmount();
    const other = open(8);
    expect((await box(label)).value).toBe("");
    other.unmount();
    open();
    expect((await box(label)).value).toBe("half a thought");
    // The two boxes of one merge request do not share a draft.
    const twin = KINDS.find(([l]) => l !== label)![0];
    expect((await box(twin)).value).toBe("");
  });

  it.each(KINDS)("%s is not shown to another account", async (label) => {
    const as = (viewer: string) => {
      vi.mocked(getGitLabDetail).mockImplementation(async () => ({ ...held, viewer }));
      vi.mocked(getGitLabActionCapabilities).mockImplementation(async () => ({ ...caps, viewer }));
      return wrap(<GitLabViewerProvider viewer={viewer}><GitLabDetail identity={identity} /></GitLabViewerProvider>);
    };
    open().unmount();
    const held = await getGitLabDetail(identity);
    const caps = await getGitLabActionCapabilities(identity);
    const first = as("alice");
    fireEvent.change(await box(label), { target: { value: "written as alice" } });
    first.unmount();
    const second = as("bob");
    expect((await box(label)).value).toBe("");
    second.unmount();
    as("alice");
    expect((await box(label)).value).toBe("written as alice");
  });

  it.each(KINDS)("%s clears once verified, and only then", async (label, button) => {
    vi.mocked(gitLabAction).mockRejectedValueOnce("headstate:not-asked cooldown");
    open();
    fireEvent.change(await box(label), { target: { value: "looks good" } });
    await send(button);
    expect((await box(label)).value).toBe("looks good");
    await send(button);
    expect((await box(label)).value).toBe("");
  });

  it.each(KINDS)("%s reopened mid-send cannot be posted again, then clears", async (label, button) => {
    let land!: () => void;
    vi.mocked(gitLabAction).mockReturnValueOnce(new Promise((ok) => {
      land = () => ok({ identity, action: "comment", outcome: "verified", message: "Done." });
    }));
    const first = open();
    fireEvent.change(await box(label), { target: { value: "looks good" } });
    await send(button);
    first.unmount();
    open();
    expect((await box(label)).value).toBe("looks good");
    await settle();
    expect(screen.getByRole<HTMLButtonElement>("button", { name: button }).disabled).toBe(true);
    land();
    await settle();
    expect((await box(label)).value).toBe("");
  });

  /// A write that may have landed still blocks the next one after a return.
  it("stays blocked after leaving while a write is unconfirmed", async () => {
    vi.mocked(gitLabAction).mockRejectedValueOnce("the host did not answer");
    const first = open();
    fireEvent.change(await box("Discussion reply"), { target: { value: "looks good" } });
    await send("Reply");
    first.unmount();
    open();
    expect((await box("Discussion reply")).value).toBe("looks good");
    await settle();
    expect(screen.getByRole<HTMLButtonElement>("button", { name: "Reply" }).disabled).toBe(true);
    fireEvent.click(screen.getByRole("button", { name: /I checked GitLab/ }));
    await settle();
    expect(screen.getByRole<HTMLButtonElement>("button", { name: "Reply" }).disabled).toBe(false);
  });
});

it("keeps the selected detail draft and action receipt after the open queue drops the MR", async () => {
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  const summary = (present: boolean) => <QueryClientProvider client={client}>
    <GitLabSummary identity={identity} mr={present ? { ...identity, title: "A change", url: detail.core.url } as MergeRequest : undefined} onBack={() => {}} />
  </QueryClientProvider>;
  const view = render(summary(true));
  const comment = await screen.findByLabelText("MR comment");
  fireEvent.change(comment, { target: { value: "Keep this unsent draft" } });
  view.rerender(summary(false));
  expect(screen.getByRole("heading", { name: "A change" })).toBeTruthy();
  expect(screen.getByText("Open on GitLab")).toBeTruthy();
  expect((screen.getByLabelText("MR comment") as HTMLTextAreaElement).value).toBe("Keep this unsent draft");
  fireEvent.click(screen.getByRole("button", { name: "Close MR" }));
  fireEvent.click(screen.getByRole("button", { name: "Confirm" }));
  expect(await screen.findByText("Close MR: GitLab action verified.")).toBeTruthy();
  view.rerender(summary(true));
  view.rerender(summary(false));
  expect(screen.getByText("Close MR: GitLab action verified.")).toBeTruthy();
  expect((screen.getByLabelText("MR comment") as HTMLTextAreaElement).value).toBe("Keep this unsent draft");
  expect(getGitLabDetail).toHaveBeenCalledWith(identity);
});


it.each(["loading", "failed"])("keeps GitLab browser navigation above %s details", async (state) => {
  const target = { ...identity, source: { provider: "gitlab" as const, host: "gitlab.example.com" } };
  if (state === "failed") vi.mocked(getGitLabDetail).mockRejectedValue(new Error("GitLab refresh delayed"));
  else vi.mocked(getGitLabDetail).mockImplementation(() => new Promise(() => {}));
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  render(<QueryClientProvider client={client}><GitLabSummary identity={target} onBack={() => {}} /></QueryClientProvider>);
  const notice = state === "failed" ? await screen.findByRole("alert") : screen.getByRole("status");
  const navigation = screen.getByRole("navigation", { name: "Merge request navigation" });
  const link = within(navigation).getByRole("link", { name: "Open on GitLab" });
  expect(link.compareDocumentPosition(notice) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
  expect(link.classList.contains("tap-target")).toBe(true);
  const requests = vi.mocked(getGitLabDetail).mock.calls.length;
  fireEvent.click(link);
  expect(openUrl).toHaveBeenCalledExactlyOnceWith("https://gitlab.example.com/group/subgroup/project/-/merge_requests/7");
  expect(getGitLabDetail).toHaveBeenCalledTimes(requests);
  client.clear();
});
