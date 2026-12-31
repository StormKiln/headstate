import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { settle } from "@/test/settle";
import { useFilters } from "./store/filters";
import { ORPHAN_FILTER } from "./lib/worktrees";
import type { Worktree, WorktreeRepo } from "./types/pr";

/// #2132, at the APP level: the defect was which sidebar the shell gives
/// the Branches view, which neither sidebar's own test can see.

const asked = vi.hoisted(() => vi.fn<(repo: string | undefined) => void>());

const worktree = (over: Partial<Worktree>): Worktree =>
  ({
    path: "/code/x", branch: "main", head: "abc", size_bytes: null, is_main: true,
    safety: { kind: "main_checkout" }, merged_at: null, upstream: null, last_commit: null,
    ...over,
  }) as Worktree;
const repo = (name: string, worktrees: Worktree[], over: Partial<WorktreeRepo> = {}): WorktreeRepo => ({
  identity: null, name, path: `/code/${name}`, worktrees, ...over,
});
const REPOS = [
  repo("only-main", [worktree({ path: "/code/only-main" })]),
  repo("with-extra", [
    worktree({ path: "/code/with-extra" }),
    worktree({ path: "/code/with-extra/.wt/a", is_main: false, branch: "a", safety: { kind: "safe" } }),
  ]),
  repo("mirror", [], { bare: true }),
  repo("lost", [worktree({ path: "/code/lost", is_main: false, safety: { kind: "orphaned" } })]),
];

vi.mock("./api/tauri", async (orig) => ({
  ...(await orig<Record<string, unknown>>()),
  setSourceSelection: () => Promise.resolve(),
}));
vi.mock("./api/hooks", async (orig) => ({
  ...(await orig<Record<string, unknown>>()),
  usePullRequests: () => ({ data: [], isLoading: false, isError: false, error: null, refetch: vi.fn() }),
  useReviewing: () => ({ data: [], isLoading: false }),
  usePollError: () => null,
  useRefreshRequested: () => undefined,
  useViewCadence: () => undefined,
  useWorktreeDirs: () => ({ dirs: ["/code"], set: () => Promise.resolve([]) }),
  useWorktrees: () => ({
    data: REPOS, unreadable: [], isLoading: false, isError: false, error: null, refetch: vi.fn(),
  }),
  useBranches: (path: string | undefined) => {
    asked(path);
    return { data: path ? [] : undefined, isLoading: false, error: null, dataUpdatedAt: 1 };
  },
}));

const { default: App } = await import("./App");

async function openBranches(selected?: string) {
  useFilters.getState().setView("branches");
  useFilters.getState().setFilter("repo", selected);
  render(
    <QueryClientProvider client={new QueryClient({ defaultOptions: { queries: { retry: false } } })}>
      <App />
    </QueryClientProvider>,
  );
  await settle();
}

describe("App — Branches", () => {
  afterEach(() => {
    cleanup();
    asked.mockClear();
    useFilters.getState().setFilter("repo", undefined);
    useFilters.getState().setView("my-prs");
  });

  it("lists a repository with only a main checkout, and reads its branches when selected", async () => {
    await openBranches();
    const row = screen.getByRole("button", { name: "only-main" });
    await act(async () => { fireEvent.click(row); });
    expect(asked).toHaveBeenLastCalledWith("/code/only-main");
    expect(screen.getByRole("button", { name: "only-main" }).getAttribute("aria-current")).toBe("true");
    expect(screen.queryByText(/select a repository/i)).toBeNull();
  });

  /// A bare repository has branches though it has no files; an orphan's
  /// repository is gone, so it has neither.
  it("keeps a bare repository selectable and disables an orphan with its reason", async () => {
    await openBranches();
    expect((screen.getByRole("button", { name: "mirror" }) as HTMLButtonElement).disabled).toBe(false);
    const orphan = screen.getByRole("button", { name: /^lost/ }) as HTMLButtonElement;
    expect(orphan.disabled).toBe(true);
    expect(orphan.textContent).toContain("its repository is gone");
  });

  /// The old sidebar's Orphaned row stored a sentinel in this view's
  /// filter, and the filter persists across launches.
  it("reads a stored Orphaned selection as nothing selected, never as a path", async () => {
    await openBranches(ORPHAN_FILTER);
    expect(screen.getByText(/select a repository to see its branches/i)).toBeTruthy();
    expect(asked).not.toHaveBeenCalledWith(ORPHAN_FILTER);
  });
});
