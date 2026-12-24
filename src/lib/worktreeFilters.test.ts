import { describe, expect, it } from "vitest";
import {
  canDiscard,
  DIRTY_MERGED_FACET,
  dirtyPathsTruncated,
  hasDirectoryEntry,
  isMergedUnderEdits,
  isSafe,
  matchesWorktreeFilters,
  safetyReason,
  worktreeFacets,
  worktreeFiltersActive,
  worktreeReason,
} from "./worktrees";
import type { Worktree } from "../types/pr";

const wt = (over: Partial<Worktree> = {}): Worktree => ({
  path: "/code/proj/.worktrees/feature-a",
  branch: "feature/a",
  head: "abc",
  size_bytes: 1024,
  safety: { kind: "safe" },
  is_main: false,
  merged_at: null,
  upstream: null,
  last_commit: null,
  ...over,
});

const none = () => false;
const all = () => true;

describe("matchesWorktreeFilters", () => {
  it("keeps everything when no filter is set", () => {
    expect(matchesWorktreeFilters(wt(), {}, none)).toBe(true);
  });

  it("treats an EMPTY facet set as everything, not as nothing", () => {
    // What a user gets by unticking the last box. An empty list there
    // would read as "this repository has no worktrees" -- the confident
    // wrong answer #846 keeps having to remove.
    expect(matchesWorktreeFilters(wt(), { safety: [] }, none)).toBe(true);
  });

  it("narrows to the chosen verdicts", () => {
    expect(matchesWorktreeFilters(wt({ safety: { kind: "safe" } }), { safety: ["safe"] }, none)).toBe(true);
    expect(
      matchesWorktreeFilters(wt({ safety: { kind: "dirty", detail: 3 } }), { safety: ["safe"] }, none),
    ).toBe(false);
  });

  it("matches a verdict by KIND, whatever its payload", () => {
    // A user filtering for "dirty" wants all of them, not one file
    // count -- the verdicts carry payloads and a facet is a category.
    for (const detail of [1, 7, 400]) {
      expect(
        matchesWorktreeFilters(wt({ safety: { kind: "dirty", detail } }), { safety: ["dirty"] }, none),
      ).toBe(true);
    }
  });

  it("accepts any of several chosen verdicts", () => {
    const f = { safety: ["dirty", "unpushed"] };
    expect(matchesWorktreeFilters(wt({ safety: { kind: "unpushed", detail: 2 } }), f, none)).toBe(true);
    expect(matchesWorktreeFilters(wt({ safety: { kind: "safe" } }), f, none)).toBe(false);
  });

  it("never filters out the main checkout", () => {
    // It is the repository, not a removal candidate, and every count on
    // the page is stated relative to it. Hiding it would make the page
    // describe a repository it is not showing.
    const main = wt({ is_main: true, safety: { kind: "main_checkout" } });
    expect(matchesWorktreeFilters(main, { safety: ["dirty"] }, none)).toBe(true);
    expect(matchesWorktreeFilters(main, { worktreeQuery: "zzzz" }, none)).toBe(true);
    expect(matchesWorktreeFilters(main, { occupiedOnly: true }, none)).toBe(true);
  });

  it("matches the query against the path", () => {
    expect(matchesWorktreeFilters(wt(), { worktreeQuery: "feature-a" }, none)).toBe(true);
    expect(matchesWorktreeFilters(wt(), { worktreeQuery: "nothing" }, none)).toBe(false);
  });

  it("matches the query against the branch too", () => {
    // A user knows one or the other -- the directory they made it under
    // or the branch they have open -- and which is not predictable.
    expect(
      matchesWorktreeFilters(wt({ path: "/x/y", branch: "fix/login" }), { worktreeQuery: "login" }, none),
    ).toBe(true);
  });

  it("ignores case and surrounding whitespace in the query", () => {
    expect(matchesWorktreeFilters(wt(), { worktreeQuery: "  FEATURE-A " }, none)).toBe(true);
  });

  it("treats a whitespace-only query as no query", () => {
    // Otherwise clearing a search box by selecting-all and typing a
    // space empties the page.
    expect(matchesWorktreeFilters(wt(), { worktreeQuery: "   " }, none)).toBe(true);
  });

  it("narrows to occupied worktrees when asked", () => {
    expect(matchesWorktreeFilters(wt(), { occupiedOnly: true }, all)).toBe(true);
    expect(matchesWorktreeFilters(wt(), { occupiedOnly: true }, none)).toBe(false);
  });

  it("applies every filter together", () => {
    const w = wt({ safety: { kind: "dirty", detail: 2 }, path: "/code/proj/alpha" });
    expect(
      matchesWorktreeFilters(w, { safety: ["dirty"], worktreeQuery: "alpha", occupiedOnly: true }, all),
    ).toBe(true);
    // Any one of them failing is enough to exclude it.
    expect(
      matchesWorktreeFilters(w, { safety: ["dirty"], worktreeQuery: "alpha", occupiedOnly: true }, none),
    ).toBe(false);
    expect(
      matchesWorktreeFilters(w, { safety: ["safe"], worktreeQuery: "alpha", occupiedOnly: true }, all),
    ).toBe(false);
  });
});

describe("worktreeFiltersActive", () => {
  it("is false when nothing is set", () => {
    expect(worktreeFiltersActive({})).toBe(false);
    expect(worktreeFiltersActive({ safety: [], worktreeQuery: "", occupiedOnly: false })).toBe(false);
  });

  it("is false for a whitespace-only query", () => {
    // It narrows nothing, so claiming the list is filtered would put a
    // caveat on a complete list.
    expect(worktreeFiltersActive({ worktreeQuery: "  " })).toBe(false);
  });

  it("is true for any active filter", () => {
    expect(worktreeFiltersActive({ safety: ["safe"] })).toBe(true);
    expect(worktreeFiltersActive({ worktreeQuery: "x" })).toBe(true);
    expect(worktreeFiltersActive({ occupiedOnly: true })).toBe(true);
  });
});

/// #2114: a dirty worktree whose branch merged.
describe("a dirty worktree over a merged branch", () => {
  const merged = (over: Partial<Worktree> = {}) =>
    wt({
      safety: { kind: "dirty", detail: 1 },
      dirty_underlying: { kind: "merged_as_pr", detail: 1375 },
      dirty_paths: ["docs/work/x/README.md"],
      dirty_paths_total: 1,
      ...over,
    });

  it("reads the merge, the count and the single path", () => {
    expect(worktreeReason(merged())).toBe(
      "merged as #1375 on GitHub · 1 uncommitted file (docs/work/x/README.md)",
    );
  });

  it("reads a count, not the paths, for more than one", () => {
    expect(
      worktreeReason(
        merged({ safety: { kind: "dirty", detail: 3 }, dirty_paths: ["a", "b", "c"], dirty_paths_total: 3 }),
      ),
    ).toBe("merged as #1375 on GitHub · 3 uncommitted files");
  });

  it("says how many items the dialog will list, not the plain status count", () => {
    // One untracked directory: Dirty(1) in plain status, three files in the list.
    const dir = merged({
      safety: { kind: "dirty", detail: 1 },
      dirty_paths: ["docs/a.md", "docs/b.md", "docs/c.md"],
      dirty_paths_total: 3,
    });
    expect(worktreeReason(dir)).toBe("merged as #1375 on GitHub · 3 uncommitted files");
    expect(dirtyPathsTruncated(dir)).toBe(false);
    expect(canDiscard(dir)).toBe(true);
  });

  it("reads the plain sentence when the expanded total was not computed", () => {
    const w = merged({ dirty_paths_total: null });
    expect(worktreeReason(w)).toBe("merged as #1375 on GitHub · 1 uncommitted file");
    expect(canDiscard(w)).toBe(false);
  });

  it("is not offered over an empty list, which a race can leave beside Dirty(n)", () => {
    const empty = merged({ dirty_paths: [], dirty_paths_total: 0 });
    expect(dirtyPathsTruncated(empty)).toBe(false);
    expect(canDiscard(empty)).toBe(false);
  });

  it("is not offered when the backend names a blocker", () => {
    expect(canDiscard(merged({ discard_blocker: "this worktree has submodules" }))).toBe(false);
    expect(canDiscard(merged({ discard_blocker: null }))).toBe(true);
  });

  it("names the evidence the clean row would, minus its safe-to-delete tail", () => {
    // The row is NOT safe to delete: it has edits. Every merged kind's own
    // reason ends in that tail or has none, and the tail must never reach
    // a dirty row.
    const kinds = [
      { kind: "safe" },
      { kind: "merged_upstream_deleted" },
      { kind: "merged_no_upstream" },
      { kind: "detached_merged", detail: "detached at v1.0.0" },
      { kind: "merged_as_pr", detail: 7 },
    ] as const;
    for (const under of kinds) {
      expect(isSafe(under), under.kind).toBe(true);
      const w = merged({ dirty_underlying: under });
      expect(worktreeReason(w), under.kind).not.toMatch(/safe to delete/);
      expect(worktreeReason(w), under.kind).toMatch(/^merged/);
      expect(worktreeReason(w), under.kind).toMatch(/1 uncommitted file/);
    }
  });

  it("leaves every other row exactly as safetyReason says", () => {
    const rows: Worktree[] = [
      wt({ safety: { kind: "dirty", detail: 2 }, dirty_underlying: { kind: "unmerged" } }),
      wt({ safety: { kind: "dirty", detail: 2 }, dirty_underlying: null }),
      wt({ safety: { kind: "dirty", detail: 2 } }),
      wt({ safety: { kind: "dirty", detail: 2 }, dirty_underlying: { kind: "empty" } }),
      wt({ safety: { kind: "safe" } }),
      wt({ safety: { kind: "unmerged" } }),
      // A clean row never reads a stale dirty_underlying.
      wt({ safety: { kind: "unmerged" }, dirty_underlying: { kind: "safe" } }),
    ];
    for (const w of rows) expect(worktreeReason(w)).toBe(safetyReason(w.safety));
  });

  it("is under both the Uncommitted facet and its own", () => {
    expect(worktreeFacets(merged())).toEqual(["dirty", DIRTY_MERGED_FACET]);
    expect(worktreeFacets(wt({ safety: { kind: "dirty", detail: 1 } }))).toEqual(["dirty"]);
    const f = { safety: [DIRTY_MERGED_FACET] };
    expect(matchesWorktreeFilters(merged(), f, none)).toBe(true);
    // Not an unmerged dirty row, not a clean merged one, not one whose
    // underlying was never computed.
    expect(
      matchesWorktreeFilters(merged({ dirty_underlying: { kind: "unmerged" } }), f, none),
    ).toBe(false);
    expect(matchesWorktreeFilters(merged({ dirty_underlying: null }), f, none)).toBe(false);
    expect(matchesWorktreeFilters(wt({ safety: { kind: "safe" } }), f, none)).toBe(false);
    // And the plain Uncommitted facet still takes it.
    expect(matchesWorktreeFilters(merged(), { safety: ["dirty"] }, none)).toBe(true);
  });

  it("is never removable on its own: the verdict that governs stays dirty", () => {
    expect(isSafe(merged().safety)).toBe(false);
    expect(isMergedUnderEdits(merged())).toBe(true);
  });

  it("is not merged when the lock sits beneath the edits", () => {
    const locked = {
      kind: "locked",
      detail: { reason: "held", age_days: 1, holder_running: null, underlying: { kind: "safe" } },
    } as const;
    expect(isMergedUnderEdits(merged({ dirty_underlying: locked }))).toBe(false);
    expect(canDiscard(merged({ dirty_underlying: locked }))).toBe(false);
  });

  it("is not offered over a submodule, a nested repository or an unreadable name", () => {
    const sub = { total: 1, dirty: 1, out_of_sync: 0 };
    expect(canDiscard(merged({ submodules: sub }))).toBe(false);
    expect(canDiscard(merged({ submodules: null }))).toBe(true);
    // A directory entry is a nested repository once untracked directories
    // are expanded: not a file, and not something a list of files covers.
    const nested = merged({ dirty_paths: ["scratch-clone/"], dirty_paths_total: 1 });
    expect(hasDirectoryEntry(nested)).toBe(true);
    expect(canDiscard(nested)).toBe(false);
    expect(canDiscard(merged({ dirty_paths: ["caf\uFFFD.md"] }))).toBe(false);
  });

  it("never words a directory entry as a file", () => {
    const nested = merged({ dirty_paths: ["scratch-clone/"], dirty_paths_total: 1 });
    expect(worktreeReason(nested)).toBe(
      "merged as #1375 on GitHub · 1 uncommitted item (scratch-clone/)",
    );
    expect(
      worktreeReason(
        merged({
          safety: { kind: "dirty", detail: 2 },
          dirty_paths: ["a.md", "scratch-clone/"],
          dirty_paths_total: 2,
        }),
      ),
    ).toBe("merged as #1375 on GitHub · 2 uncommitted items");
    // And a plain file entry still says file.
    expect(worktreeReason(merged())).toMatch(/1 uncommitted file \(/);
  });

  it("offers a discard only when every path is visible", () => {
    expect(canDiscard(merged())).toBe(true);
    // 63 edits, 50 listed: a sample, not something to confirm.
    const sample = merged({
      safety: { kind: "dirty", detail: 63 },
      dirty_paths: Array.from({ length: 50 }, (_, i) => `f${i}`),
      dirty_paths_total: 63,
    });
    expect(dirtyPathsTruncated(sample)).toBe(true);
    expect(canDiscard(sample)).toBe(false);
    // No list at all is not an empty list.
    expect(dirtyPathsTruncated(merged({ dirty_paths: null }))).toBe(true);
    expect(canDiscard(merged({ dirty_paths: undefined }))).toBe(false);
    // Not dirty, nothing to discard.
    expect(canDiscard(wt({ safety: { kind: "safe" } }))).toBe(false);
  });
});
