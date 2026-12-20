import { describe, expect, it } from "vitest";
import type { RepoUpdateScheduleStatus, UpdateAllReport } from "@/api/tauri";
import scheduleRs from "../../src-tauri/src/repos/schedule.rs?raw";
import { describeLast, describeNext, HOURS_BOUNDS, MINUTES_BOUNDS } from "./updateSchedule";

const NOW = new Date(2026, 11, 18, 12, 0, 0).getTime();
const HOUR = 3_600_000;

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

const status = (over: Partial<RepoUpdateScheduleStatus> = {}): RepoUpdateScheduleStatus => ({
  schedule: { kind: "hours", every: 1 },
  sinceMs: NOW - HOUR,
  last: { state: "notYetRun" },
  nextDueMs: NOW + HOUR,
  nextIsRetry: false,
  running: false,
  zoneUnknown: false,
  ...over,
});

describe("describeLast", () => {
  it("says nothing while the schedule is off", () => {
    expect(describeLast(status({ schedule: { kind: "off" }, nextDueMs: null }), NOW)).toBeNull();
  });

  it("says not yet run, never a count of zero", () => {
    const text = describeLast(status(), NOW)!;
    expect(text).toBe("Last automatic run: not yet run");
    expect(text).not.toMatch(/0|updated/i);
  });

  it("states why a record could not be read instead of calling it not yet run", () => {
    const text = describeLast(status({ last: { state: "unreadable", reason: "bad json" } }), NOW)!;
    expect(text).toContain("could not be read (bad json)");
    expect(text).not.toContain("not yet run");
  });

  it("reuses the run summary for a finished run", () => {
    const text = describeLast(
      status({
        last: { state: "ran", startedMs: NOW - HOUR, finishedMs: NOW - HOUR + 5_000, outcome: { state: "done", report: report() }, consecutiveFailed: 0 },
      }),
      NOW,
    )!;
    expect(text).toMatch(/^Last automatic run: today .+ — Updated 1 · 1 already level · 1 skipped$/);
  });

  it("names the reason a run did not finish", () => {
    const text = describeLast(
      status({
        last: { state: "ran", startedMs: NOW - HOUR, finishedMs: NOW - HOUR, outcome: { state: "failed", reason: "no scan roots", report: null }, consecutiveFailed: 1 },
      }),
      NOW,
    )!;
    expect(text).toContain("did not finish: no scan roots");
  });
});

describe("a run the desktop made but could not store", () => {
  const unrecorded = (): RepoUpdateScheduleStatus["last"] => ({
    state: "unrecorded",
    run: { startedMs: NOW - HOUR, finishedMs: NOW - HOUR + 5_000, outcome: { state: "done", report: report() }, consecutiveFailed: 0 },
    reason: "database is locked",
  });

  it("is shown, with its summary, and said not to be saved", () => {
    const text = describeLast(status({ last: unrecorded() }), NOW)!;
    expect(text).toMatch(
      /^Last automatic run: today .+ — Updated 1 · 1 already level · 1 skipped \(not saved: database is locked\)$/,
    );
  });
});

describe("the bounds the inputs advertise", () => {
  const rust = (name: string) => Number(new RegExp(`pub const ${name}: u32 = (\\d+);`).exec(scheduleRs)?.[1]);

  it("are the desktop's own", () => {
    expect(MINUTES_BOUNDS).toEqual({ min: rust("MIN_MINUTES"), max: rust("MAX_MINUTES") });
    expect(HOURS_BOUNDS).toEqual({ min: rust("MIN_HOURS"), max: rust("MAX_HOURS") });
  });
});

describe("describeNext", () => {
  it("calls an early retry a retry, with why, not the next run", () => {
    const text = describeNext(status({ nextDueMs: NOW + 15 * 60_000, nextIsRetry: true }), NOW)!;
    expect(text).toMatch(/^Next: retry today .+ \(the last run reached no remote\)$/);
    expect(describeNext(status({ nextIsRetry: false }), NOW)).toMatch(/^Next: today /);
  });

  it("qualifies a daily time when the zone is unknown, and only then", () => {
    const daily = { kind: "daily", at: "09:00" } as const;
    expect(describeNext(status({ schedule: daily, zoneUnknown: true }), NOW)).toMatch(
      /time zone is unknown: the daily time is read as UTC/,
    );
    expect(describeNext(status({ schedule: daily }), NOW)).not.toMatch(/unknown/);
    // An interval does not depend on the zone.
    expect(describeNext(status({ zoneUnknown: true }), NOW)).not.toMatch(/unknown/);
  });

  it("does not say due now while a run is going; it says what it is waiting for", () => {
    expect(describeNext(status({ nextDueMs: NOW - 1_000, running: true }), NOW)).toBe(
      "Next: after the current run",
    );
  });

  it("says nothing while off", () => {
    expect(describeNext(status({ schedule: { kind: "off" }, nextDueMs: null }), NOW)).toBeNull();
  });

  it("says due now when the time has passed", () => {
    expect(describeNext(status({ nextDueMs: NOW - 1_000 }), NOW)).toBe("Next: due now");
  });

  it("says today or tomorrow with the time", () => {
    expect(describeNext(status({ nextDueMs: NOW + HOUR }), NOW)).toMatch(/^Next: today /);
    expect(describeNext(status({ nextDueMs: NOW + 24 * HOUR }), NOW)).toMatch(/^Next: tomorrow /);
  });
});
