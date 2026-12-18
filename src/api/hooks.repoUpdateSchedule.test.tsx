import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { act, renderHook, waitFor } from "@testing-library/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import type { ReactNode } from "react";

const invoke = vi.hoisted(() => vi.fn());
vi.mock("@tauri-apps/api/core", () => ({ invoke }));
vi.mock("@tauri-apps/api/event", () => ({ listen: vi.fn(() => Promise.resolve(() => {})) }));

import { useRepoUpdateSchedule } from "./hooks";

const status = {
  schedule: { kind: "hours", every: 1 },
  sinceMs: 0,
  last: { state: "notYetRun" },
  nextDueMs: 1,
  nextIsRetry: false,
  running: false,
  zoneUnknown: false,
};

const wrapper = ({ children }: { children: ReactNode }) => (
  <QueryClientProvider client={new QueryClient({ defaultOptions: { queries: { retry: false } } })}>
    {children}
  </QueryClientProvider>
);

describe("useRepoUpdateSchedule", () => {
  beforeEach(() => {
    vi.useFakeTimers();
    invoke.mockReset();
  });
  afterEach(() => vi.useRealTimers());

  /// A transient lock on the desktop's settings must not leave "could not
  /// read" on the page for as long as it stays open: no event comes while
  /// the schedule is off, so the read itself has to come round again.
  it("reads again after a failed first read, without an event or a remount", async () => {
    invoke.mockRejectedValueOnce("settings are locked").mockResolvedValue(status);
    const { result } = renderHook(() => useRepoUpdateSchedule(), { wrapper });

    await act(async () => {
      await vi.advanceTimersByTimeAsync(10);
    });
    expect(result.current.data).toBeUndefined();
    expect(result.current.error).toBeTruthy();

    await act(async () => {
      await vi.advanceTimersByTimeAsync(60_000);
    });
    expect(result.current.data?.schedule).toEqual({ kind: "hours", every: 1 });
    expect(result.current.error).toBeNull();
  });

  /// Each save runs off the desktop's main thread, so two in flight can
  /// land in either order. A later one must not be overwritten by an
  /// earlier one that happened to finish last.
  it("two saves land in the order they were made, so the later value is the one stored", async () => {
    vi.useRealTimers();
    let stored: unknown = null;
    const pending: Array<() => void> = [];
    invoke.mockImplementation((cmd: string, args?: { schedule: unknown }) => {
      // A read returns what the desktop holds, like the real one.
      if (cmd !== "set_repo_update_schedule") return Promise.resolve({ ...status, schedule: stored ?? status.schedule });
      return new Promise((resolve) => {
        pending.push(() => {
          stored = args!.schedule;
          resolve({ ...status, schedule: args!.schedule });
        });
      });
    });
    const { result } = renderHook(() => useRepoUpdateSchedule(), { wrapper });
    await waitFor(() => expect(result.current.data).toBeTruthy());

    let first!: Promise<unknown>;
    let second!: Promise<unknown>;
    act(() => {
      first = result.current.set({ kind: "hours", every: 1 });
      second = result.current.set({ kind: "hours", every: 12 });
    });
    // Whatever is in flight, the newest finishes first: out of order
    // whenever both were sent at once.
    for (let i = 0; i < 10 && (pending.length > 0 || stored === null || i < 3); i++) {
      await act(async () => {
        await Promise.resolve();
      });
      pending.pop()?.();
    }
    await act(async () => {
      await Promise.all([first, second]);
    });
    expect(stored).toEqual({ kind: "hours", every: 12 });
    await waitFor(() => expect(result.current.data?.schedule).toEqual({ kind: "hours", every: 12 }));
  });

  it("a save that fails does not stop the next one", async () => {
    vi.useRealTimers();
    invoke.mockImplementation((cmd: string, args?: { schedule: unknown }) =>
      cmd !== "set_repo_update_schedule"
        ? Promise.resolve(status)
        : (args!.schedule as { every: number }).every === 2
          ? Promise.reject("hours must be between 1 and 168")
          : Promise.resolve({ ...status, schedule: args!.schedule }),
    );
    const { result } = renderHook(() => useRepoUpdateSchedule(), { wrapper });
    await waitFor(() => expect(result.current.data).toBeTruthy());
    let first!: Promise<unknown>;
    let second!: Promise<unknown>;
    act(() => {
      first = result.current.set({ kind: "hours", every: 2 });
      second = result.current.set({ kind: "hours", every: 3 });
    });
    await act(async () => {
      await expect(first).rejects.toBe("hours must be between 1 and 168");
      await second;
    });
    await waitFor(() => expect(result.current.data?.schedule).toEqual({ kind: "hours", every: 3 }));
  });

  /// A save whose answer never comes (a phone link that dropped mid-call)
  /// must not hold every later save behind it for as long as the page is
  /// open. It is reported as unanswered, not as refused: it may still land.
  it("a save that is never answered gives up after a bound, says so, and lets the next one through", async () => {
    // The re-read the give-up asks for is still in flight, holding the value
    // from before, when the next save lands.
    const reads: Array<() => void> = [];
    let firstRead = true;
    invoke.mockImplementation((cmd: string, args?: { schedule: unknown }) => {
      if (cmd !== "set_repo_update_schedule") {
        if (firstRead) {
          firstRead = false;
          return Promise.resolve(status);
        }
        return new Promise((resolve) => reads.push(() => resolve(status)));
      }
      return (args!.schedule as { every: number }).every === 2
        ? new Promise(() => {})
        : Promise.resolve({ ...status, schedule: args!.schedule });
    });
    const { result } = renderHook(() => useRepoUpdateSchedule(), { wrapper });
    await act(async () => {
      await vi.advanceTimersByTimeAsync(10);
    });
    let first!: Promise<unknown>;
    let second!: Promise<unknown>;
    act(() => {
      first = result.current.set({ kind: "hours", every: 2 });
      second = result.current.set({ kind: "hours", every: 3 });
    });
    const firstOutcome = first.then(
      () => "saved",
      (e: unknown) => (e instanceof Error ? e.message : String(e)),
    );
    await act(async () => {
      await vi.advanceTimersByTimeAsync(29_000);
    });
    expect(invoke.mock.calls.filter(([cmd]) => cmd === "set_repo_update_schedule")).toHaveLength(1);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(1_000);
    });
    expect(await firstOutcome).toBe(
      "The desktop did not answer within 30 seconds; the change may or may not have been saved",
    );
    await act(async () => {
      await second;
      await vi.advanceTimersByTimeAsync(10);
    });
    expect(reads.length).toBeGreaterThan(0);
    await act(async () => {
      for (const read of reads) read();
      await vi.advanceTimersByTimeAsync(10);
    });
    expect(result.current.data?.schedule).toEqual({ kind: "hours", every: 3 });
  });
});
