import type { RepoUpdateScheduleStatus } from "@/api/tauri";
import { summarise } from "@/lib/updateAll";

/// Reading the scheduled Update All's status (#2108).
///
/// "Not yet run" is its own sentence, never "Updated 0": no reading was
/// taken, which is not a reading of zero. A record that could not be read
/// says so and why, rather than passing for "not yet run".

/// What the inputs advertise. The desktop refuses anything outside these and
/// says so; `updateSchedule.test.ts` reads `repos/schedule.rs` and fails if
/// the two drift.
export const MINUTES_BOUNDS = { min: 5, max: 1440 } as const;
export const HOURS_BOUNDS = { min: 1, max: 168 } as const;

const timeOf = (ms: number) =>
  new Date(ms).toLocaleTimeString([], { hour: "numeric", minute: "2-digit" });

/// "14:00" when it is today, otherwise with the day, so "Next: tomorrow 09:00"
/// is not read as this morning.
function when(ms: number, now: number): string {
  const day = (t: number) => new Date(t).setHours(0, 0, 0, 0);
  const days = Math.round((day(ms) - day(now)) / 86_400_000);
  if (days === 0) return `today ${timeOf(ms)}`;
  if (days === 1) return `tomorrow ${timeOf(ms)}`;
  return `${new Date(ms).toLocaleDateString([], { month: "short", day: "numeric" })} ${timeOf(ms)}`;
}

/// The last automatic run, or null while the schedule is off.
export function describeLast(status: RepoUpdateScheduleStatus, now: number): string | null {
  if (status.schedule.kind === "off") return null;
  const last = status.last;
  switch (last.state) {
    case "notYetRun":
      return "Last automatic run: not yet run";
    case "unreadable":
      return `Last automatic run: could not be read (${last.reason})`;
    case "ran": {
      const at = when(last.finishedMs, now);
      return last.outcome.state === "done"
        ? `Last automatic run: ${at} — ${summarise(last.outcome.report)}`
        : `Last automatic run: ${at} — did not finish: ${last.outcome.reason}`;
    }
  }
}

/// When the next run is due, or null while the schedule is off. A time in
/// the past is waiting for a busy slot or the next re-check: due now.
export function describeNext(status: RepoUpdateScheduleStatus, now: number): string | null {
  if (status.schedule.kind === "off" || status.nextDueMs === null) return null;
  if (status.nextDueMs > now) {
    // A daily time is a wall-clock time; with no known zone it is UTC, and
    // the displayed local time would otherwise look like a wrong hour.
    const note =
      status.zoneUnknown && status.schedule.kind === "daily"
        ? " (this computer's time zone is unknown: the daily time is read as UTC)"
        : "";
    return `Next: ${when(status.nextDueMs, now)}${note}`;
  }
  // Due, and the run that would satisfy it is going: not "due now", which
  // would read as stuck for the whole of a long run.
  return status.running ? "Next: after the current run" : "Next: due now";
}
