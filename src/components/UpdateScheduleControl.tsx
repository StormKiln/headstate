import { useEffect, useId, useRef, useState } from "react";
import { useRepoUpdateSchedule } from "@/api/hooks";
import type { RepoUpdateSchedule } from "@/api/tauri";
import { describeLast, describeNext, HOURS_BOUNDS, lastReport, MINUTES_BOUNDS } from "@/lib/updateSchedule";
import { HelpButton } from "./HelpButton";
import { UpdateAllReportPanel } from "./UpdateAllReportPanel";

type Kind = RepoUpdateSchedule["kind"];

const DEFAULTS: Record<Exclude<Kind, "off">, RepoUpdateSchedule> = {
  minutes: { kind: "minutes", every: 30 },
  hours: { kind: "hours", every: 1 },
  daily: { kind: "daily", at: "09:00" },
};

/// Update All on a schedule (#2108): Off, every N minutes, every N hours,
/// or daily at a time.
///
/// It sits under the button because it is the same action, run for you.
/// The desktop owns the schedule and runs it with the window closed; this
/// only sets it and says what it last did and when it is next due. A
/// value out of range is refused by the desktop with its own message,
/// shown as it came -- the inputs carry the same bounds, but the desktop
/// is the authority and nothing here clamps what was typed.
///
/// The interval is saved when it is committed (Enter, or leaving the
/// field), not per keystroke: the prefix of a number being typed is not a
/// setting, and each save re-stamps when the schedule was set. A debounce
/// was not used because a pause mid-number would still save the prefix.
export function UpdateScheduleControl() {
  const { data, error: readError, set } = useRepoUpdateSchedule();
  const selectId = useId();
  const [draft, setDraft] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [details, setDetails] = useState(false);
  // The text last sent, so the blur after an Enter does not send it again.
  const committed = useRef<string | null>(null);
  // Moved on by every save and every edit. A save's answer may touch the
  // field or the error only while it is still the newest: an earlier save
  // lands after later edits, and its result is about a value since replaced.
  const generation = useRef(0);
  // The clock the status line is read against, moved on twice a minute so
  // "Next: due now" is not frozen at the moment of the last render.
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    const t = setInterval(() => setNow(Date.now()), 30_000);
    return () => clearInterval(t);
  }, []);

  // Not read yet is a skeleton, and could not be read is a failure: a
  // control defaulting to Off in either case would be a claim about a
  // setting nobody has read.
  if (!data) {
    return readError ? (
      <p role="alert" className="mt-2 text-xs text-[#f85149]">
        Could not read the update schedule: {readError instanceof Error ? readError.message : String(readError)}
      </p>
    ) : (
      <div
        aria-busy="true"
        aria-label="Loading the update schedule"
        className="mt-2 h-6 w-64 animate-pulse rounded bg-[#21262d]"
      />
    );
  }
  const schedule = data.schedule;

  const save = (next: RepoUpdateSchedule) => {
    const mine = ++generation.current;
    setError(null);
    set(next).then(
      () => {
        if (mine === generation.current) setDraft(null);
      },
      (e: unknown) => {
        if (mine === generation.current) setError(e instanceof Error ? e.message : String(e));
      },
    );
  };

  const changeKind = (kind: Kind) => {
    setDraft(null);
    save(kind === "off" ? { kind: "off" } : DEFAULTS[kind]);
  };

  const interval = schedule.kind === "minutes" || schedule.kind === "hours" ? schedule : null;
  const bounds = interval?.kind === "minutes" ? MINUTES_BOUNDS : HOURS_BOUNDS;

  const changeEvery = (text: string) => {
    generation.current++;
    committed.current = null;
    setError(null);
    setDraft(text);
  };

  const commitEvery = () => {
    if (!interval || draft === null || draft === committed.current) return;
    const text = draft.trim();
    if (text === String(interval.every)) {
      setDraft(null);
      return;
    }
    committed.current = draft;
    if (!/^\d+$/.test(text)) {
      setError(`${interval.kind} must be a whole number from ${bounds.min} to ${bounds.max}`);
      return;
    }
    save({ kind: interval.kind, every: Number(text) });
  };

  const last = describeLast(data, now);
  const next = describeNext(data, now);
  const line = [last, next].filter(Boolean).join(" · ");
  const report = lastReport(data);

  return (
    <div className="mt-2 text-xs text-[#8b949e]">
      <div className="flex flex-wrap items-center gap-2">
        <label htmlFor={selectId}>Update automatically</label>
        <select
          id={selectId}
          value={schedule.kind}
          onChange={(e) => changeKind(e.target.value as Kind)}
          className="rounded-md border border-[#30363d] bg-transparent px-2 py-1 text-[#e6edf3]"
        >
          <option value="off">Off</option>
          <option value="minutes">Every N minutes</option>
          <option value="hours">Every N hours</option>
          <option value="daily">Daily at</option>
        </select>
        {interval ? (
          <input
            type="number"
            aria-label={interval.kind === "minutes" ? "Minutes between updates" : "Hours between updates"}
            min={bounds.min}
            max={bounds.max}
            value={draft ?? String(interval.every)}
            onChange={(e) => changeEvery(e.target.value)}
            onBlur={commitEvery}
            onKeyDown={(e) => {
              if (e.key === "Enter") commitEvery();
            }}
            className="w-20 rounded-md border border-[#30363d] bg-transparent px-2 py-1 text-[#e6edf3]"
          />
        ) : null}
        {schedule.kind === "daily" ? (
          <input
            type="time"
            aria-label="Time of day"
            value={schedule.at}
            onChange={(e) => {
              if (e.target.value) save({ kind: "daily", at: e.target.value });
            }}
            className="rounded-md border border-[#30363d] bg-transparent px-2 py-1 text-[#e6edf3]"
          />
        ) : null}
        <HelpButton topic="update-schedule" />
      </div>
      {error ? (
        <p role="alert" className="mt-1 text-[#f85149]">
          {error}
        </p>
      ) : null}
      <p aria-live="polite" className="mt-1">
        {line}
        {report ? (
          <>
            {" "}
            <button
              type="button"
              aria-expanded={details}
              className="underline"
              onClick={() => setDetails(!details)}
            >
              Details
            </button>
          </>
        ) : null}
      </p>
      {details && report ? <UpdateAllReportPanel report={report} /> : null}
    </div>
  );
}
