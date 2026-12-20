import { render, screen } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import { BackgroundHealthNotice, BackgroundTaskStates } from "./BackgroundHealthNotice";
import type { TaskHealth } from "@/api/tauri";

const NOW = 1_700_000_000_000;

const task = (over: Partial<TaskHealth> = {}): TaskHealth => ({
  task: "health-sampler",
  consecutive_failures: 0,
  total_failures: 0,
  last_error: null,
  last_success_ms: NOW - 60_000,
  last_tick_ms: NOW - 60_000,
  stalled: false,
  degraded: false,
  ...over,
});

describe("BackgroundHealthNotice", () => {
  it("renders nothing while the loops are working", () => {
    // A permanent "the sampler is fine" line is the kind of caveat
    // nobody reads, which makes the one that matters invisible too.
    const { container } = render(<BackgroundHealthNotice tasks={[task()]} now={NOW} />);
    expect(container.textContent).toBe("");
  });

  it("renders nothing before the query answers", () => {
    // "Not asked yet" must not paint the alarming state.
    const { container } = render(<BackgroundHealthNotice tasks={undefined} now={NOW} />);
    expect(container.textContent).toBe("");
  });

  it("stays silent on a single failure", () => {
    // One blip is weather. The threshold lives in Rust so this and any
    // future notifier cannot disagree about what counts -- this asserts
    // the component honours `degraded` rather than the raw count.
    render(
      <BackgroundHealthNotice
        tasks={[task({ consecutive_failures: 1, degraded: false, last_error: "blip" })]}
        now={NOW}
      />,
    );
    expect(screen.queryByRole("alert")).toBeNull();
  });

  it("says the app was RUNNING, which is the whole point", () => {
    // THE correction. The page otherwise tells the user a gap means the
    // app was closed -- the reassuring reading of two identical-looking
    // states (#1042's shape).
    render(
      <BackgroundHealthNotice
        tasks={[
          task({ consecutive_failures: 12, degraded: true, last_error: "disk full" }),
        ]}
        now={NOW}
      />,
    );
    expect(screen.getByText(/The app has been running/)).toBeTruthy();
    expect(screen.getByText(/missing data rather than time the app was closed/)).toBeTruthy();
  });

  it("names the loop and quotes the reason verbatim", () => {
    // Without the reason the user knows only that something is wrong,
    // which is where they were before this existed.
    render(
      <BackgroundHealthNotice
        tasks={[task({ degraded: true, consecutive_failures: 3, last_error: "database is locked" })]}
        now={NOW}
      />,
    );
    expect(screen.getByText(/The health sampler has failed 3 times in a row/)).toBeTruthy();
    expect(screen.getByText("database is locked")).toBeTruthy();
  });

  it("distinguishes never-succeeded from a stale success", () => {
    // `null` with a non-zero failure count is a third state (#1042):
    // not working, not unstarted, but never once succeeded. Rendering
    // it as a time would be a confident wrong answer.
    render(
      <BackgroundHealthNotice
        tasks={[task({ degraded: true, consecutive_failures: 5, last_success_ms: null })]}
        now={NOW}
      />,
    );
    expect(screen.getByText(/has not succeeded once since the app started/)).toBeTruthy();
  });

  it("says how long ago a stale success was", () => {
    render(
      <BackgroundHealthNotice
        tasks={[
          task({ degraded: true, consecutive_failures: 5, last_success_ms: NOW - 2 * 3_600_000 }),
        ]}
        now={NOW}
      />,
    );
    expect(screen.getByText(/Last succeeded 2 hours ago/)).toBeTruthy();
  });

  it("uses the Claude loop's own consequence, not the chart's", () => {
    // The sampler's failure means a gap in the chart; the live pass's
    // means stale session history. One sentence for both would be wrong
    // for whichever it was not written about.
    render(
      <BackgroundHealthNotice
        tasks={[task({ task: "claude-live", degraded: true, consecutive_failures: 4 })]}
        now={NOW}
      />,
    );
    expect(screen.getByText(/The Claude Code session reader/)).toBeTruthy();
    expect(screen.getByText(/Session history and crash detection/)).toBeTruthy();
    expect(screen.queryByText(/gap in the chart/)).toBeNull();
  });

  it("reports both loops when both are broken", () => {
    render(
      <BackgroundHealthNotice
        tasks={[
          task({ degraded: true, consecutive_failures: 2 }),
          task({ task: "claude-live", degraded: true, consecutive_failures: 9 }),
        ]}
        now={NOW}
      />,
    );
    expect(screen.getByText(/The health sampler/)).toBeTruthy();
    expect(screen.getByText(/The Claude Code session reader/)).toBeTruthy();
  });
  it("describes index failure without claiming session history stopped", () => {
    render(<BackgroundHealthNotice tasks={[task({ task: "claude-index", degraded: true, consecutive_failures: 2 })]} now={NOW} />);
    expect(screen.getByText(/The transcript search index/)).toBeTruthy();
    expect(screen.getByText(/Transcript search results may be incomplete/)).toBeTruthy();
    expect(screen.queryByText(/Session history and crash detection/)).toBeNull();
  });


  // #1937: a loop stuck on an await has failed zero times. "Failed 0
  // times in a row" would read as fine, so a stall says it stopped.
  it("says a stalled loop has stopped, not that it failed zero times", () => {
    render(
      <BackgroundHealthNotice
        tasks={[
          task({
            task: "github-poll",
            stalled: true,
            degraded: true,
            last_tick_ms: NOW - 20 * 60_000,
          }),
        ]}
        now={NOW}
      />,
    );
    expect(screen.getByText(/GitHub pull request polling has stopped/)).toBeTruthy();
    expect(screen.getByText(/since 20 minutes ago/)).toBeTruthy();
    expect(screen.queryByText(/failed 0 times/)).toBeNull();
    expect(screen.getByText(/tray badge may be out of date/)).toBeTruthy();
  });

  it.each([
    ["github-poll", /GitHub pull request polling has failed/],
    ["github-continuation", /Loading the rest of a long GitHub queue has failed/],
    ["gitlab-poll", /GitLab merge request polling has failed/],
    ["claude-activity", /Live Claude Code session activity has failed/],
  ])("names the %s loop in words", (name, text) => {
    render(
      <BackgroundHealthNotice
        tasks={[task({ task: name, consecutive_failures: 3, degraded: true, last_error: "boom" })]}
        now={NOW}
      />,
    );
    expect(screen.getByText(text)).toBeTruthy();
  });
});

describe("BackgroundTaskStates (#2036)", () => {
  it("says nothing while every loop runs on its own cadence", () => {
    const { container } = render(<BackgroundTaskStates tasks={[task(), task({ task: "jira-refresh" })]} />);
    expect(container.textContent).toBe("");
  });

  it("says a loop told to wait is retrying, not stuck", () => {
    render(<BackgroundTaskStates tasks={[task({ task: "jira-refresh", retry_at_ms: NOW + 120_000 })]} />);
    expect(screen.getByText(/^Jira status refresh is retrying: it was asked to wait, and will try again at /)).toBeTruthy();
  });

  it("says Jira's refresh is off when parked, but not every unconfigured source", () => {
    render(
      <BackgroundTaskStates
        tasks={[task({ task: "jira-refresh", parked: true }), task({ task: "gitlab-poll", parked: true })]}
      />,
    );
    expect(screen.getByText("Jira status refresh is off: it is switched off in Settings.")).toBeTruthy();
    expect(screen.queryByText(/GitLab/)).toBeNull();
  });

  it("names the scheduled repository update, and says where it is switched off (#2108)", () => {
    render(
      <BackgroundTaskStates
        tasks={[task({ task: "repo-update-schedule", parked: true })]}
      />,
    );
    expect(
      screen.getByText("Scheduled repository updates is off: it is switched off on the Repositories page."),
    ).toBeTruthy();
  });

  it("explains a degraded scheduled update in terms of default branches (#2108)", () => {
    render(
      <BackgroundHealthNotice
        tasks={[task({ task: "repo-update-schedule", consecutive_failures: 2, degraded: true, last_error: "offline" })]}
        now={NOW}
      />,
    );
    expect(screen.getByText("Scheduled repository updates has failed 2 times in a row.")).toBeTruthy();
    expect(screen.getByText(/Default branches may be behind their remotes\./)).toBeTruthy();
  });

  it("names the Jira refresh in a degraded notice", () => {
    render(
      <BackgroundHealthNotice
        tasks={[task({ task: "jira-refresh", consecutive_failures: 2, degraded: true, last_error: "acli is not signed in" })]}
        now={NOW}
      />,
    );
    expect(screen.getByText("Jira status refresh has failed 2 times in a row.")).toBeTruthy();
    expect(screen.getByText(/Jira statuses may be out of date\./)).toBeTruthy();
  });
});
