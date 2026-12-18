import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { act, renderHook } from "@testing-library/react";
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
  running: false,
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
});
