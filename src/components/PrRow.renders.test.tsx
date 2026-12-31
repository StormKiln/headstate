import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { useState, type ReactNode } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { useFilters } from "@/store/filters";
import type { PullRequest } from "@/types/pr";
import { PR_FIXTURES } from "../fixtures/prs";

/// Every row renders exactly one kebab and the kebab reads no store of its
/// own, so its render count is the row's (#2142).
const rendered = vi.hoisted(() => ({ rows: [] as number[] }));
vi.mock("@/components/PrKebab", () => ({
  PrKebab: ({ pr }: { pr: PullRequest }) => {
    rendered.rows.push(pr.number);
    return null;
  },
}));

const { PrList } = await import("./PrList");
const { SourceQueue } = await import("./SourceQueue");

const PRS: PullRequest[] = Array.from({ length: 12 }, (_, i) => ({
  ...PR_FIXTURES[0],
  id: `PR_${i}`,
  number: 100 + i,
  title: `Row ${i}`,
}));

/// A host that can re-render without changing anything, with the inline
/// handler every real caller writes.
function Host({ children }: { children: () => ReactNode }) {
  const [, tick] = useState(0);
  return (
    <>
      <button type="button" onClick={() => tick((n) => n + 1)}>Render the parent</button>
      {children()}
    </>
  );
}

function show(ui: () => ReactNode) {
  const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  render(
    <QueryClientProvider client={qc}>
      <Host>{ui}</Host>
    </QueryClientProvider>,
  );
  rendered.rows = [];
}

const opened: number[] = [];
const LISTS: [string, () => ReactNode][] = [
  ["PrList", () => <PrList prs={PRS} selectable onOpen={(pr) => opened.push(pr.number)} />],
  [
    "SourceQueue",
    () => (
      <SourceQueue
        selection="both" github={PRS} gitlab={[]} githubLoading={false} gitlabLoading={false}
        githubError={null} gitlabError={null} githubCoverage="complete" gitlabCoverage="complete"
        githubStaleSecs={null} gitlabStaleSecs={null} canWriteGitHub
        onOpen={(id) => opened.push(id.number)} onRefreshGitHub={() => {}} onRefreshGitLab={() => {}}
      />
    ),
  ],
];

beforeEach(() => {
  opened.length = 0;
  useFilters.setState({ checked: [], anchor: null, cursor: null, selectedPr: null, density: "comfortable" });
});
afterEach(() => {
  cleanup();
  vi.useRealTimers();
});

describe.each(LISTS)("%s renders only the rows that changed (#2142)", (_name, ui) => {
  it("moving the cursor renders the row it leaves and the row it reaches", () => {
    show(ui);
    act(() => useFilters.getState().setCursor(3));
    expect(rendered.rows).toHaveLength(1);
    rendered.rows = [];
    act(() => useFilters.getState().setCursor(4));
    expect(rendered.rows).toHaveLength(2);
  });

  it("ticking one box renders one row", () => {
    show(ui);
    fireEvent.click(screen.getByRole("checkbox", { name: "Select #105" }));
    expect(rendered.rows).toEqual([105]);
    expect(useFilters.getState().checked).toHaveLength(1);
  });

  it("a parent render that changes no pull request renders no row", () => {
    show(ui);
    fireEvent.click(screen.getByText("Render the parent"));
    expect(rendered.rows).toEqual([]);
  });

  it("still opens the row that was clicked, and shift-click still ranges", () => {
    show(ui);
    fireEvent.click(screen.getByText("Row 7"));
    expect(opened).toEqual([107]);
    fireEvent.click(screen.getByRole("checkbox", { name: "Select #102" }));
    fireEvent.click(screen.getByRole("checkbox", { name: "Select #105" }), { shiftKey: true });
    expect(useFilters.getState().checked).toHaveLength(4);
  });

  /// The trap: a memoised row keeps the age it was first drawn with.
  it("the ages still advance while nothing else changes", () => {
    vi.useFakeTimers();
    vi.setSystemTime(new Date(new Date(PRS[0].updated_at).getTime() + 5 * 60_000));
    show(ui);
    expect(screen.getAllByText(/updated 5 minutes ago/)).toHaveLength(PRS.length);
    act(() => void vi.advanceTimersByTime(2 * 60_000));
    expect(screen.getAllByText(/updated 7 minutes ago/)).toHaveLength(PRS.length);
  });
});
