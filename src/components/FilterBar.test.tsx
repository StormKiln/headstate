import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it } from "vitest";
import { PR_FIXTURES } from "@/fixtures/prs";
import { useFilters } from "@/store/filters";
import { FilterBar } from "./FilterBar";

afterEach(() => {
  cleanup();
  useFilters.getState().reset();
});

describe("FilterBar", () => {
  it("lists every label present across the given PRs", () => {
    render(<FilterBar prs={PR_FIXTURES} />);
    fireEvent.click(screen.getByText("Label"));
    expect(screen.getByText("enhancement")).toBeDefined();
    expect(screen.getByText("bug")).toBeDefined();
    expect(screen.getByText("dependencies")).toBeDefined();
  });

  it("adds a label to includeLabels via the filter store, not local state", () => {
    render(<FilterBar prs={PR_FIXTURES} />);
    fireEvent.click(screen.getByText("Label"));
    fireEvent.click(screen.getByText("bug"));
    expect(useFilters.getState().filtersByView[useFilters.getState().view].includeLabels).toEqual(["bug"]);
  });

  it("adds a label to excludeLabels independently of includeLabels", () => {
    render(<FilterBar prs={PR_FIXTURES} />);
    fireEvent.click(screen.getByText("Exclude label"));
    fireEvent.click(screen.getByText("dependencies"));
    expect(useFilters.getState().filtersByView[useFilters.getState().view].excludeLabels).toEqual(["dependencies"]);
    expect(useFilters.getState().filtersByView[useFilters.getState().view].includeLabels ?? []).toEqual([]);
  });

  it("toggling the same label twice removes it again", () => {
    render(<FilterBar prs={PR_FIXTURES} />);
    fireEvent.click(screen.getByText("Label"));
    fireEvent.click(screen.getByText("bug"));
    fireEvent.click(screen.getByText("bug"));
    expect(useFilters.getState().filtersByView[useFilters.getState().view].includeLabels).toEqual([]);
  });

  it("setting a review filter writes through the store", () => {
    render(<FilterBar prs={PR_FIXTURES} />);
    fireEvent.click(screen.getByText(/^Reviews/));
    fireEvent.click(screen.getByText("Approved"));
    expect(useFilters.getState().filtersByView[useFilters.getState().view].review).toBe("approved");
  });

  it("selecting a sort option writes through the store", () => {
    render(<FilterBar prs={PR_FIXTURES} />);
    fireEvent.click(screen.getByText(/^Sort/));
    fireEvent.click(screen.getByText("Oldest"));
    expect(useFilters.getState().filtersByView[useFilters.getState().view].sort).toBe("oldest");
  });

  it("toggles draftsOnly", () => {
    render(<FilterBar prs={PR_FIXTURES} />);
    fireEvent.click(screen.getByText("Drafts only"));
    expect(useFilters.getState().filtersByView[useFilters.getState().view].draftsOnly).toBe(true);
  });

  it("Clear filters resets the whole filter set", () => {
    useFilters.getState().setFilter("includeLabels", ["bug"]);
    useFilters.getState().setFilter("review", "approved");
    render(<FilterBar prs={PR_FIXTURES} />);
    fireEvent.click(screen.getByText("Clear filters"));
    expect(useFilters.getState().filtersByView[useFilters.getState().view]).toEqual({});
  });

  /// It was always there, wrapping onto a second row with nothing to clear
  /// (#2139).
  it("offers Clear filters only when there is something to clear", () => {
    const { setFilter } = useFilters.getState();
    render(<FilterBar prs={PR_FIXTURES} />);
    const clear = () => screen.queryByRole("button", { name: "Clear filters" });
    expect(clear()).toBeNull();
    // A repository is where you are, and Newest is the default order.
    act(() => { setFilter("repo", "octocat/hello-world"); setFilter("sort", "newest"); });
    expect(clear()).toBeNull();
    act(() => setFilter("sort", "oldest"));
    expect(clear()).not.toBeNull();
    act(() => { setFilter("sort", undefined); setFilter("query", "parser"); });
    fireEvent.click(clear()!);
    expect(clear()).toBeNull();
    // Focus has somewhere to be once the button is gone.
    expect(document.activeElement?.textContent).toBe("Dense");
    act(() => setFilter("repo", undefined));
  });

  it("reflects existing store state rather than owning its own copy", () => {
    useFilters.getState().setFilter("includeLabels", ["bug"]);
    render(<FilterBar prs={PR_FIXTURES} />);
    expect(screen.getByText("Label (1)")).toBeDefined();
  });
});
