import { render, screen } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import { WORKTREE_FACETS, WorktreeFilterBar } from "./WorktreeFilterBar";
import { DIRTY_MERGED_FACET, safetyReason, worktreeReason } from "@/lib/worktrees";
import type { Safety, Worktree } from "@/types/pr";

/// Every verdict `Safety` can carry, as the type declares them.
///
/// Written out rather than derived: the point is to fail when the union
/// gains a member, and a list derived from the union could not.
const ALL_KINDS = [
  "safe",
  "main_checkout",
  "dirty",
  "unpushed",
  "never_pushed",
  "merged_upstream_deleted",
  "merged_no_upstream",
  "detached_merged",
  "merged_as_pr",
  "unmerged",
  "locked",
  "prunable",
  "orphaned",
  "empty",
  "in_progress",
  "unknown",
] as const;

describe("the worktree facet list", () => {
  it("offers only verdicts that Safety actually carries", () => {
    // A facet for a verdict that does not exist is a button that can
    // only ever empty the list.
    // `dirty_merged` is the one deliberate exception (#2114): a subset of
    // `dirty`, not a verdict, selected through `worktreeFacets`.
    for (const f of WORKTREE_FACETS) {
      if (f.kind === DIRTY_MERGED_FACET) continue;
      expect(ALL_KINDS, f.kind).toContain(f.kind);
    }
  });

  it("never offers the main checkout as a facet", () => {
    // It is the repository, never a removal candidate, and
    // `matchesWorktreeFilters` exempts it from every filter -- so the
    // button could not narrow anything.
    expect(WORKTREE_FACETS.map((f) => f.kind)).not.toContain("main_checkout");
  });

  it("names each facet distinctly", () => {
    // Two buttons reading the same word filter to different rows, and
    // nothing on screen would say which is which.
    const labels = WORKTREE_FACETS.map((f) => f.label);
    expect(new Set(labels).size).toBe(labels.length);
  });

  it("lists each kind at most once", () => {
    const kinds = WORKTREE_FACETS.map((f) => f.kind);
    expect(new Set(kinds).size).toBe(kinds.length);
  });

  it("agrees with what the row says about the same verdict", () => {
    // A facet named one thing filtering to rows described as another is
    // how a user concludes the filter is broken. Checked loosely -- the
    // row's sentence is prose and the facet is a word -- but a facet
    // whose word appears nowhere in the verdict's own description is
    // worth flagging.
    const checked: [string, Safety][] = [
      ["safe", { kind: "safe" }],
      ["dirty", { kind: "dirty", detail: 2 }],
      ["unpushed", { kind: "unpushed", detail: 1 }],
      ["never_pushed", { kind: "never_pushed" }],
      ["merged_no_upstream", { kind: "merged_no_upstream" }],
      ["unmerged", { kind: "unmerged" }],
      ["merged_as_pr", { kind: "merged_as_pr", detail: 7 }],
    ];
    for (const [kind, safety] of checked) {
      const facet = WORKTREE_FACETS.find((f) => f.kind === kind);
      expect(facet, kind).toBeTruthy();
      const word = facet!.label.split(" ")[0].toLowerCase();
      expect(safetyReason(safety).toLowerCase(), kind).toContain(word);
    }
  });
});

/// "Merged, uncommitted" (#2114): counted and worded like the others.
describe("the Merged, uncommitted facet", () => {
  const row = (over: Partial<Worktree>): Worktree => ({
    path: "/code/proj-a",
    branch: "feature",
    head: "abc",
    size_bytes: 1,
    safety: { kind: "dirty", detail: 1 },
    is_main: false,
    merged_at: null,
    upstream: null,
    last_commit: null,
    ...over,
  });
  const mergedDirty = row({
    dirty_underlying: { kind: "merged_as_pr", detail: 7 },
    dirty_paths: ["a.md"],
    dirty_paths_total: 1,
  });

  it("is offered once, after Uncommitted, and distinct from every other label", () => {
    const kinds = WORKTREE_FACETS.map((f) => f.kind);
    expect(kinds.indexOf(DIRTY_MERGED_FACET)).toBe(kinds.indexOf("dirty") + 1);
    expect(WORKTREE_FACETS.find((f) => f.kind === DIRTY_MERGED_FACET)?.label).toBe(
      "Merged, uncommitted",
    );
  });

  it("agrees with what the row says: both words appear in the reason", () => {
    const reason = worktreeReason(mergedDirty).toLowerCase();
    expect(reason).toContain("merged");
    expect(reason).toContain("uncommitted");
  });

  it("counts the dirty rows that merged, and the plain Uncommitted facet counts them too", () => {
    const rows = [
      mergedDirty,
      row({ path: "/code/proj-b", dirty_underlying: { kind: "unmerged" }, dirty_paths: ["b"] }),
      row({ path: "/code/proj-c", dirty_underlying: null }),
    ];
    render(<WorktreeFilterBar rows={rows} occupiedCount={0} />);
    expect(screen.getByRole("button", { name: "Merged, uncommitted (1)" })).toBeTruthy();
    expect(screen.getByRole("button", { name: "Uncommitted (3)" })).toBeTruthy();
  });

  it("is not offered when no row qualifies", () => {
    render(
      <WorktreeFilterBar
        rows={[row({ dirty_underlying: { kind: "unmerged" }, dirty_paths: ["b"] })]}
        occupiedCount={0}
      />,
    );
    expect(screen.queryByRole("button", { name: /merged, uncommitted/i })).toBeNull();
  });
});
