import { fireEvent, render, screen } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import { PR_FIXTURES, prWithState } from "@/fixtures/prs";
import { PrioritiesStrip } from "./PrioritiesStrip";

describe("PrioritiesStrip", () => {
  it("shows PRs with failing CI or conflicts", () => {
    render(<PrioritiesStrip prs={PR_FIXTURES} />);
    expect(screen.getByText(/Fix flaky timezone test/)).toBeDefined();
  });

  it("does not show healthy PRs", () => {
    render(<PrioritiesStrip prs={PR_FIXTURES} />);
    expect(screen.queryByText(/Add retry to the fetch client/)).toBeNull();
  });

  /// The strip is only worth looking at if it never cries wolf. A PR whose
  /// mergeability GitHub has not finished computing is not a conflict.
  it("does not show a PR whose merge state is still checking", () => {
    render(<PrioritiesStrip prs={PR_FIXTURES} />);
    expect(screen.queryByText(/Bump the parser dependency/)).toBeNull();
  });

  it("renders a quiet line when nothing needs attention", () => {
    render(<PrioritiesStrip prs={[PR_FIXTURES[0]]} />);
    expect(screen.getByText(/Nothing blocked/i)).toBeDefined();
  });

  /// #2134: an unread list is empty too, and is not an all-clear. What was
  /// read still shows: known blocked work stays blocked when a refresh fails.
  it("gives no all-clear for a list that was not read, and keeps what was", () => {
    const { container, rerender } = render(<PrioritiesStrip prs={[]} known={false} />);
    expect(container.textContent).toBe("");
    rerender(<PrioritiesStrip prs={PR_FIXTURES} known={false} />);
    expect(screen.getByText(/Fix flaky timezone test/)).toBeDefined();
  });

  /// Not hypothetical: two of the author's real open PRs were conflicted AND
  /// red at once. Reporting only the first reason means fixing the rebase,
  /// coming back, and only then learning CI is also failing.
  it("names both reasons when a PR is conflicted and red", () => {
    const both = prWithState("failure", "conflicted", "none");
    const { container } = render(<PrioritiesStrip prs={[both]} />);
    expect(container.textContent).toContain("merge conflicts and CI failing");
  });

  /// Every blocked pull request used to render, so five moved the search box
  /// halfway down the window and 100 filled it (#2139).
  it("shows five of twelve, says twelve, and offers the rest", () => {
    const twelve = Array.from({ length: 12 }, (_, i) =>
      prWithState("failure", "mergeable", "none", { id: `b${i}`, number: 500 + i, title: `Blocked ${i}` }),
    );
    const { container } = render(<PrioritiesStrip prs={twelve} />);
    const rows = () => container.querySelectorAll("li").length;
    expect(rows()).toBe(5);
    expect(container.textContent).toContain("Needs your attention (12)");
    const toggle = screen.getByRole("button", { name: "Show all 12" });
    expect(toggle.getAttribute("aria-expanded")).toBe("false");
    fireEvent.click(toggle);
    expect(rows()).toBe(12);
    fireEvent.click(screen.getByRole("button", { name: "Show the first 5" }));
    expect(rows()).toBe(5);
  });

  it("has no toggle when five are all of them", () => {
    const five = Array.from({ length: 5 }, (_, i) =>
      prWithState("failure", "mergeable", "none", { id: `c${i}`, number: 600 + i }),
    );
    const { container } = render(<PrioritiesStrip prs={five} />);
    expect(container.querySelectorAll("li")).toHaveLength(5);
    expect(screen.queryByRole("button", { name: /^Show/ })).toBeNull();
  });

  it("names only the applicable reason when a PR is merely red", () => {
    const redOnly = prWithState("failure", "mergeable", "none");
    const { container } = render(<PrioritiesStrip prs={[redOnly]} />);
    expect(container.textContent).toContain("CI failing");
    expect(container.textContent).not.toContain("merge conflicts");
  });
});
