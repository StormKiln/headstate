import { beforeEach, describe, expect, it, vi } from "vitest";
import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import type { RepoUpdateScheduleStatus, UpdateAllReport } from "@/api/tauri";

const useRepoUpdateSchedule = vi.hoisted(() => vi.fn());
const useUpdateAllRepositories = vi.hoisted(() => vi.fn());
const useCancelUpdateAll = vi.hoisted(() => vi.fn());
const useUpdateAllProgress = vi.hoisted(() => vi.fn());
const useUpdateAllState = vi.hoisted(() => vi.fn());
vi.mock("@/api/hooks", () => ({
  useRepoUpdateSchedule,
  useUpdateAllRepositories,
  useCancelUpdateAll,
  useUpdateAllProgress,
  useUpdateAllState,
}));
vi.mock("sonner", () => ({ toast: { error: vi.fn() } }));

import { UpdateScheduleControl } from "./UpdateScheduleControl";
import { UpdateAllButton } from "./UpdateAllButton";

const off = (): RepoUpdateScheduleStatus => ({
  schedule: { kind: "off" },
  sinceMs: 0,
  last: { state: "notYetRun" },
  nextDueMs: null,
  nextIsRetry: false,
  running: false,
  zoneUnknown: false,
});

const report = (): UpdateAllReport => ({
  outcomes: [
    { path: "/a", result: { state: "updated", message: "m" } },
    { path: "/b", result: { state: "alreadyLevel" } },
    { path: "/c", result: { state: "skipped", reason: "dirty" } },
  ],
  cancelled: false,
  timedOut: false,
  unreadable: [],
});

const hook = (data: RepoUpdateScheduleStatus | undefined, set = vi.fn().mockResolvedValue(off())) =>
  useRepoUpdateSchedule.mockReturnValue({ data, error: null, set });

beforeEach(() => {
  useRepoUpdateSchedule.mockReset();
  useUpdateAllRepositories.mockReset();
  useUpdateAllProgress.mockReset();
  useUpdateAllState.mockReset();
  useCancelUpdateAll.mockReset();
  useUpdateAllRepositories.mockReturnValue(vi.fn());
  useUpdateAllProgress.mockReturnValue(null);
  useCancelUpdateAll.mockReturnValue(vi.fn());
  useUpdateAllState.mockReturnValue({ data: null, refetch: vi.fn().mockResolvedValue(null) });
});

describe("UpdateScheduleControl", () => {
  it("shows a skeleton, not Off, until the desktop has answered", () => {
    hook(undefined);
    render(<UpdateScheduleControl />);
    expect(screen.getByLabelText("Loading the update schedule").getAttribute("aria-busy")).toBe("true");
    expect(screen.queryByLabelText("Update automatically")).toBeNull();
    expect(screen.queryByRole("alert")).toBeNull();
  });

  it("says the schedule could not be read, with the reason, rather than drawing nothing or Off", () => {
    useRepoUpdateSchedule.mockReturnValue({ data: undefined, error: new Error("settings unavailable"), set: vi.fn() });
    render(<UpdateScheduleControl />);
    expect(screen.getByRole("alert").textContent).toBe("Could not read the update schedule: settings unavailable");
    expect(screen.queryByLabelText("Update automatically")).toBeNull();
    expect(screen.queryByLabelText("Loading the update schedule")).toBeNull();
  });

  it("defaults to Off with no status line", () => {
    hook(off());
    render(<UpdateScheduleControl />);
    expect((screen.getByLabelText("Update automatically") as HTMLSelectElement).value).toBe("off");
    expect(screen.queryByText(/Last automatic run/)).toBeNull();
    expect(screen.queryByText(/Next:/)).toBeNull();
  });

  it("choosing every N hours, then 2, saves {hours, 2}", async () => {
    const set = vi.fn().mockResolvedValue(off());
    hook(off(), set);
    const { rerender } = render(<UpdateScheduleControl />);
    await act(async () => {
      fireEvent.change(screen.getByLabelText("Update automatically"), { target: { value: "hours" } });
    });
    expect(set).toHaveBeenLastCalledWith({ kind: "hours", every: 1 });

    hook({ ...off(), schedule: { kind: "hours", every: 1 } }, set);
    rerender(<UpdateScheduleControl />);
    const hours = screen.getByLabelText("Hours between updates");
    await act(async () => {
      fireEvent.change(hours, { target: { value: "2" } });
      fireEvent.blur(hours);
    });
    expect(set).toHaveBeenLastCalledWith({ kind: "hours", every: 2 });
  });

  it("saves a daily time", async () => {
    const set = vi.fn().mockResolvedValue(off());
    hook({ ...off(), schedule: { kind: "daily", at: "09:00" } }, set);
    render(<UpdateScheduleControl />);
    await act(async () => {
      fireEvent.change(screen.getByLabelText("Time of day"), { target: { value: "14:30" } });
    });
    expect(set).toHaveBeenCalledWith({ kind: "daily", at: "14:30" });
  });

  it("shows the desktop's refusal of an out-of-range value in an alert, keeping what was typed", async () => {
    const set = vi.fn().mockRejectedValue("minutes must be between 5 and 1440");
    hook({ ...off(), schedule: { kind: "minutes", every: 30 } }, set);
    render(<UpdateScheduleControl />);
    const input = screen.getByLabelText("Minutes between updates") as HTMLInputElement;
    await act(async () => {
      fireEvent.change(input, { target: { value: "2" } });
      fireEvent.blur(input);
    });
    expect(set).toHaveBeenCalledWith({ kind: "minutes", every: 2 });
    const alert = await screen.findByRole("alert");
    expect(alert.textContent).toBe("minutes must be between 5 and 1440");
    expect(input.value).toBe("2");
  });

  /// Saving per keystroke stored the prefix of what was being typed: "30"
  /// flashed the 5-minute refusal after the "3", and "12" briefly saved 1.
  it("typing 30 saves nothing and shows no refusal until the value is committed", async () => {
    const set = vi.fn().mockResolvedValue(off());
    hook({ ...off(), schedule: { kind: "minutes", every: 15 } }, set);
    render(<UpdateScheduleControl />);
    const input = screen.getByLabelText("Minutes between updates") as HTMLInputElement;
    await act(async () => {
      fireEvent.change(input, { target: { value: "3" } });
    });
    expect(set).not.toHaveBeenCalled();
    expect(screen.queryByRole("alert")).toBeNull();
    await act(async () => {
      fireEvent.change(input, { target: { value: "30" } });
    });
    expect(set).not.toHaveBeenCalled();
    expect(input.value).toBe("30");
    await act(async () => {
      fireEvent.blur(input);
    });
    expect(set).toHaveBeenCalledTimes(1);
    expect(set).toHaveBeenCalledWith({ kind: "minutes", every: 30 });
  });

  it("Enter commits once; the blur that follows does not save it again", async () => {
    const set = vi.fn().mockResolvedValue(off());
    hook({ ...off(), schedule: { kind: "hours", every: 1 } }, set);
    render(<UpdateScheduleControl />);
    const input = screen.getByLabelText("Hours between updates");
    await act(async () => {
      fireEvent.change(input, { target: { value: "1" } });
      fireEvent.change(input, { target: { value: "12" } });
    });
    expect(set).not.toHaveBeenCalled();
    await act(async () => {
      fireEvent.keyDown(input, { key: "Enter" });
      fireEvent.blur(input);
    });
    expect(set.mock.calls).toEqual([[{ kind: "hours", every: 12 }]]);
  });

  /// The saves land in order, but each one's answer arrives after later
  /// edits: an earlier save's refusal must not be shown over a later save
  /// that succeeded.
  it("a refusal of an earlier save is not shown once a later save was made", async () => {
    let refuse!: (reason: unknown) => void;
    const set = vi
      .fn()
      .mockImplementationOnce(() => new Promise((_resolve, reject) => (refuse = reject)))
      .mockResolvedValue(off());
    hook({ ...off(), schedule: { kind: "minutes", every: 30 } }, set);
    render(<UpdateScheduleControl />);
    const input = screen.getByLabelText("Minutes between updates");
    await act(async () => {
      fireEvent.change(input, { target: { value: "3" } });
      fireEvent.blur(input);
      fireEvent.change(screen.getByLabelText("Update automatically"), { target: { value: "hours" } });
    });
    expect(set.mock.calls).toEqual([[{ kind: "minutes", every: 3 }], [{ kind: "hours", every: 1 }]]);
    await act(async () => {
      refuse("minutes must be between 5 and 1440");
      await Promise.resolve();
    });
    expect(screen.queryByRole("alert")).toBeNull();
  });

  /// Over the phone link a save can take a moment: what is typed after
  /// pressing Enter must not be wiped when that save lands.
  it("typing after Enter is kept when the earlier save lands, and is saved on leaving", async () => {
    let land!: (value: unknown) => void;
    const set = vi
      .fn()
      .mockImplementationOnce(() => new Promise((resolve) => (land = resolve)))
      .mockResolvedValue(off());
    hook({ ...off(), schedule: { kind: "minutes", every: 15 } }, set);
    render(<UpdateScheduleControl />);
    const input = screen.getByLabelText("Minutes between updates") as HTMLInputElement;
    await act(async () => {
      fireEvent.change(input, { target: { value: "30" } });
      fireEvent.keyDown(input, { key: "Enter" });
      fireEvent.change(input, { target: { value: "300" } });
    });
    await act(async () => {
      land({ ...off(), schedule: { kind: "minutes", every: 30 } });
      await Promise.resolve();
    });
    expect(input.value).toBe("300");
    await act(async () => {
      fireEvent.blur(input);
    });
    expect(set.mock.calls).toEqual([[{ kind: "minutes", every: 30 }], [{ kind: "minutes", every: 300 }]]);
  });

  /// Every save re-stamps when the setting was made, which pushes the next
  /// run out: leaving the field unchanged must not do that.
  it("leaving the field without a change saves nothing", async () => {
    const set = vi.fn().mockResolvedValue(off());
    hook({ ...off(), schedule: { kind: "hours", every: 3 } }, set);
    render(<UpdateScheduleControl />);
    const input = screen.getByLabelText("Hours between updates");
    await act(async () => {
      fireEvent.focus(input);
      fireEvent.blur(input);
      fireEvent.change(input, { target: { value: "3" } });
      fireEvent.blur(input);
    });
    expect(set).not.toHaveBeenCalled();
  });

  it("an empty field is refused on commit with the range, and nothing is saved", async () => {
    const set = vi.fn().mockResolvedValue(off());
    hook({ ...off(), schedule: { kind: "minutes", every: 30 } }, set);
    render(<UpdateScheduleControl />);
    const input = screen.getByLabelText("Minutes between updates");
    await act(async () => {
      fireEvent.change(input, { target: { value: "" } });
    });
    expect(screen.queryByRole("alert")).toBeNull();
    await act(async () => {
      fireEvent.blur(input);
    });
    expect(set).not.toHaveBeenCalled();
    expect(screen.getByRole("alert").textContent).toBe("minutes must be a whole number from 5 to 1440");
  });

  it("says a run that could not be saved is not saved, and opens its report", () => {
    hook({
      ...off(),
      schedule: { kind: "hours", every: 1 },
      last: {
        state: "unrecorded",
        run: {
          startedMs: Date.now() - 60_000,
          finishedMs: Date.now() - 30_000,
          outcome: { state: "done", report: report() },
          consecutiveFailed: 0,
        },
        reason: "database is locked",
      },
      nextDueMs: Date.now() + 3_600_000,
    });
    render(<UpdateScheduleControl />);
    expect(screen.getByText(/\(not saved: database is locked\)/)).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "Details" }));
    expect(screen.getByText("Skipped")).toBeTruthy();
  });

  it("says not yet run and when next, never zero", () => {
    hook({
      ...off(),
      schedule: { kind: "hours", every: 1 },
      nextDueMs: Date.now() + 3_600_000,
    });
    render(<UpdateScheduleControl />);
    const text = screen.getByText(/Last automatic run/).textContent!;
    expect(text).toContain("Last automatic run: not yet run");
    expect(text).toContain("Next:");
    expect(text).not.toMatch(/Updated/);
  });

  it("shows a ran status with its summary and opens the report under Details", () => {
    hook({
      ...off(),
      schedule: { kind: "hours", every: 1 },
      last: {
        state: "ran",
        startedMs: Date.now() - 60_000,
        finishedMs: Date.now() - 30_000,
        outcome: { state: "done", report: report() },
        consecutiveFailed: 0,
      },
      nextDueMs: Date.now() + 3_600_000,
    });
    render(<UpdateScheduleControl />);
    expect(screen.getByText(/Updated 1 · 1 already level · 1 skipped/)).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "Details" }));
    expect(screen.getByText("Skipped")).toBeTruthy();
  });
});

describe("UpdateAllButton with a scheduled run (U1)", () => {
  it("shows a run it did not start, then its summary, with no click", async () => {
    hook(off());
    const refetch = vi.fn().mockResolvedValue(null);
    useUpdateAllState.mockReturnValue({
      data: { state: "running", run: 3, done: 1, total: 4, landed: ["/a"] },
      refetch,
    });
    const { rerender } = render(<UpdateAllButton count={4} />);
    expect(screen.getByText("Updating 1 of 4…")).toBeTruthy();
    expect(screen.getByRole("button", { name: "Stop" })).toBeTruthy();

    useUpdateAllState.mockReturnValue({
      data: { state: "done", run: 3, report: report() },
      refetch,
    });
    rerender(<UpdateAllButton count={4} />);
    await waitFor(() =>
      expect(screen.getByRole("status").textContent).toBe("Updated 1 · 1 already level · 1 skipped"),
    );
    expect(screen.queryByText(/Updating/)).toBeNull();
  });
});
