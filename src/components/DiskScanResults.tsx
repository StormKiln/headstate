import { useState } from "react";
import { toast } from "sonner";
import { claudeRevealPath } from "../api/tauri";
import { copyText } from "@/lib/clipboard";
import { IS_MOBILE_BUILD } from "@/lib/target";
import { percent, size, threshold, time, unmeasured, type DiskUnit } from "../lib/diskFormat";
import { RECLAIM_TARGETS, useReclaimTargets } from "./reclaimTargets";
import type { HomeCategory, HomeManagedRow, HomePathRow, HomeRanked, HomeScan } from "../types/disk";

const SAFETY: Record<HomeCategory["safety"], string> = {
  rebuildable: "Rebuildable",
  "review-first": "Review first",
  "not-reclaimable": "Not reclaimable here",
};
const MUTED = "text-[#8b949e]";
const BUTTON = "tap-target rounded border border-[#30363d] px-2 py-1 text-xs text-[#58a6ff] hover:bg-[#21262d]";


function NotMeasured({ children }: { children?: React.ReactNode }) {
  return (
    <span className={MUTED}>
      Not measured{children ? <span className="ml-1">{children}</span> : null}
    </span>
  );
}

/// A size that is undecided renders "Not measured", never a number.
function Size({ value, unit, atLeast }: { value: string | null; unit: DiskUnit; atLeast?: boolean }) {
  if (value === null) return <NotMeasured />;
  return <span className="tabular-nums">{atLeast ? "At least " : ""}{size(value, unit)}</span>;
}

function CopyTextButton({ text, label, name, done }: { text: string; label: string; name: string; done: string }) {
  return (
    <button
      type="button"
      className={BUTTON}
      aria-label={name}
      data-testid={label === "Copy command" ? "disk-scan-copy-command" : "disk-scan-copy-path"}
      onClick={() => {
        void copyText(text).then((failure) => {
          if (failure === null) toast.success(done);
          else toast.error("Could not copy. Select the text and copy it yourself.");
        });
      }}
    >
      {label}
    </button>
  );
}

function RevealButton({ path, onError }: { path: string; onError: (message: string | null) => void }) {
  if (IS_MOBILE_BUILD) return null;
  return (
    <button
      type="button"
      className={BUTTON}
      aria-label={`Reveal ${path}`}
      data-testid="disk-scan-reveal"
      onClick={() => {
        onError(null);
        void claudeRevealPath(path).catch((e: unknown) => onError(String(e)));
      }}
    >
      Reveal
    </button>
  );
}

function PathActions({ path, onError }: { path: string; onError: (message: string | null) => void }) {
  return (
    <span className="flex flex-wrap gap-2">
      <RevealButton path={path} onError={onError} />
      <CopyTextButton text={path} label="Copy path" name={`Copy path ${path}`} done="Path copied" />
    </span>
  );
}

function PathLine({ row, unit, used, onError }: { row: HomePathRow; unit: DiskUnit; used: string | null; onError: (m: string | null) => void }) {
  const share = row.allocated === null ? null : percent(row.allocated, used);
  return (
    <div className="flex flex-col gap-1 py-1">
      <div className="flex flex-wrap items-baseline justify-between gap-2">
        <span className="break-all text-sm">{row.rest_of_folder ? `${row.path} (rest of this folder)` : row.path}</span>
        <Size value={row.allocated} unit={unit} atLeast={row.state !== "complete"} />
      </div>
      <div className={`text-xs ${MUTED}`}>
        {row.state === "measuring" ? "Measuring…" : row.state === "partial" ? "Partly measured" : "Measured in full"}
        {share ? ` · ${share} of reported used space` : ""}
        {row.items > 0 ? ` · ${row.items.toLocaleString()} ${row.items === 1 ? "item" : "items"}` : ""}
        {row.shares_hard_links ? " · Shares files with other folders" : ""}
        {row.modified !== null ? ` · Modified ${time(row.modified)}` : ""}
      </div>
      <PathActions path={row.path} onError={onError} />
    </div>
  );
}

function Guidance({ category }: { category: HomeCategory }) {
  const { guidance } = category;
  return (
    <details className="mt-1">
      <summary className="tap-target cursor-pointer text-xs text-[#58a6ff]">How to clean up</summary>
      <div className="mt-1 space-y-2 text-sm">
        {category.facts.map((fact) => (
          <p key={fact}>{fact}</p>
        ))}
        <p>{guidance.text}</p>
        {guidance.commands.map((command) => (
          <div key={command.text} className="flex flex-wrap items-center gap-2">
            <code className="select-all break-all rounded bg-[#30363d] px-1.5 py-0.5 text-xs">{command.text}</code>
            <CopyTextButton text={command.text} label="Copy command" name={`Copy command ${command.text}`} done="Command copied" />
            <span className={`text-xs ${MUTED}`}>Removes: {command.removes}. Recreated by: {command.recreated_by}.</span>
          </div>
        ))}
      </div>
    </details>
  );
}

function CategoryRow({ category, rank, unit, used, onError }: { category: HomeCategory; rank: number; unit: DiskUnit; used: string | null; onError: (m: string | null) => void }) {
  const share = category.allocated === null ? null : percent(category.allocated, used);
  const partial = category.state !== "complete";
  return (
    <li
      className="rounded-md border border-[#30363d] bg-[#161b22] p-3"
      data-testid="disk-scan-category"
      data-category={category.id}
      data-safety={category.safety}
    >
      <div className="flex flex-wrap items-baseline justify-between gap-2">
        <span className="flex items-baseline gap-2">
          <span aria-hidden="true" className={MUTED}>{rank}</span>
          <span className="text-sm font-semibold text-[#e6edf3]">{category.name}</span>
          <span className="rounded bg-[#30363d] px-1.5 py-0.5 text-xs text-[#b1bac4]">{SAFETY[category.safety]}</span>
        </span>
        <Size value={category.allocated} unit={unit} atLeast={partial} />
      </div>
      <div className={`text-xs ${MUTED}`}>
        {category.paths_total} {category.paths_total === 1 ? "folder" : "folders"}
        {share ? ` · ${share} of reported used space` : ""}
        {category.state === "measuring" ? " · Measuring…" : category.state === "partial" ? " · Partly measured" : " · Measured in full"}
      </div>
      {category.paths.length === 1 ? (
        <PathLine row={category.paths[0]} unit={unit} used={used} onError={onError} />
      ) : (
        <details className="mt-1">
          <summary className="tap-target cursor-pointer text-xs text-[#58a6ff]">
            {category.paths.length < category.paths_total ? `Show folders (${category.paths.length} of ${category.paths_total})` : "Show folders"}
          </summary>
          {category.paths.map((row) => (
            <PathLine key={row.path} row={row} unit={unit} used={used} onError={onError} />
          ))}
        </details>
      )}
      <Guidance category={category} />
    </li>
  );
}

function RankedGroup({ title, testid, ranked, thresholdValue, unit, used, onError }: { title: string; testid: string; ranked: HomeRanked; thresholdValue: string; unit: DiskUnit; used: string | null; onError: (m: string | null) => void }) {
  if (ranked.rows.length === 0) return null;
  const limit = threshold(thresholdValue, unit);
  const shown = ranked.rows.length;
  const heading = !ranked.over_threshold_exact
    ? `${title} — at least ${ranked.over_threshold} over ${limit}, largest ${shown} shown`
    : shown < ranked.over_threshold
      ? `${title} — ${shown} of ${ranked.over_threshold} over ${limit}`
      : `${title} — ${shown} over ${limit}`;
  return (
    <details open data-testid={testid}>
      <summary className="tap-target cursor-pointer text-sm font-semibold text-[#e6edf3]">{heading}</summary>
      <ol className="mt-1 space-y-1">
        {ranked.rows.map((row) => (
          <li key={row.path} className="rounded-md border border-[#30363d] bg-[#161b22] px-3 py-1">
            <PathLine row={row} unit={unit} used={used} onError={onError} />
          </li>
        ))}
      </ol>
    </details>
  );
}

/// What was measured but is in no row above: small folders and files, and the
/// rows that fell off a capped list. Without it that space has no trace.
function NotListed({ scan, unit }: { scan: HomeScan; unit: DiskUnit }) {
  const bytes = [scan.below_threshold, scan.other_folders.rest, scan.large_files.rest].reduce((sum, n) => sum + BigInt(n), 0n);
  const shown = size(bytes.toString(), unit);
  const tiny = bytes > 0n && shown.startsWith("0.0 ");
  const amount = scan.measured_complete
    ? tiny ? `Less than 0.1 ${unit}` : shown
    : `At least ${tiny ? `${bytes.toLocaleString()} bytes` : shown}`;
  return <p data-testid="disk-scan-not-listed" className={MUTED}>{amount} in folders and files not listed above.</p>;
}

function ManagedGroup({ rows, unit }: { rows: HomeManagedRow[]; unit: DiskUnit }) {
  const { setView, isHidden } = useReclaimTargets();
  if (rows.length === 0) return null;
  const known = rows.filter((r) => r.allocated !== null);
  const total = known.reduce((sum, r) => sum + BigInt(r.allocated ?? "0"), 0n).toString();
  const complete = known.length === rows.length && rows.every((r) => r.complete);
  return (
    <details data-testid="disk-scan-managed">
      <summary className="tap-target cursor-pointer text-sm font-semibold text-[#e6edf3]">
        Already handled by Headstate — {known.length === 0 ? "not measured" : `${complete ? "" : "at least "}${size(total, unit)}`}, not ranked
      </summary>
      <ul className="mt-1 space-y-1">
        {rows.map((row) => {
          const target = RECLAIM_TARGETS.find((t) => t.view === row.view);
          return (
            <li key={`${row.source}:${row.kind}:${row.label}`} className="flex flex-wrap items-baseline justify-between gap-2 rounded-md border border-[#30363d] bg-[#161b22] px-3 py-2 text-sm">
              <span className="break-all">
                {row.label} <span className="rounded bg-[#30363d] px-1.5 py-0.5 text-xs text-[#b1bac4]">Managed by Headstate</span>
              </span>
              <Size value={row.allocated} unit={unit} atLeast={!row.complete} />
              {row.reason ? <span className={`w-full text-xs ${MUTED}`}>{row.reason}</span> : null}
              {target &&
                (isHidden(target.view) ? (
                  <span className={`text-xs ${MUTED}`}>Hidden in your view settings</span>
                ) : (
                  <button type="button" className={BUTTON} onClick={() => setView(target.view)}>
                    {target.label} →
                  </button>
                ))}
            </li>
          );
        })}
      </ul>
    </details>
  );
}

function NotMeasuredGroup({ scan, optInHint }: { scan: HomeScan; optInHint: boolean }) {
  if (scan.not_measured.length === 0) return null;
  const { listed, total, atLeast } = unmeasured(scan);
  const affects = scan.not_measured.some((n) => n.affects_completeness);
  return (
    <details open={affects} data-testid="disk-scan-not-measured">
      <summary className="tap-target cursor-pointer text-sm font-semibold text-[#e6edf3]">Not measured ({atLeast ? "at least " : ""}{listed < total ? `${listed} of ${total} listed` : total})</summary>
      <ul className="mt-1 space-y-1 text-sm">
        {scan.not_measured.map((n, i) => (
          <li key={`${n.path}:${i}`} className="break-all">
            {n.path ? `${n.path}: ` : ""}{n.reason}
          </li>
        ))}
        {optInHint ? <li>Turn on &apos;Include Desktop, Documents, Downloads and iCloud Drive&apos; and scan again.</li> : null}
      </ul>
    </details>
  );
}

/// Ranked categories, then the unranked groups, in the fixed order from ux.md.
export function DiskScanResults({ scan, unit, managedInventory, optInHint }: { scan: HomeScan; unit: DiskUnit; managedInventory: HomeManagedRow[]; optInHint: boolean }) {
  const [rebuildableOnly, setRebuildableOnly] = useState(false);
  const [revealError, setRevealError] = useState<string | null>(null);
  const used = scan.volume.used;
  const rebuildable = scan.categories.filter((c) => c.safety === "rebuildable");
  const categories = rebuildableOnly ? rebuildable : scan.categories;
  const limit = threshold(scan.thresholds.large_file, unit);
  return (
    <div className="space-y-3">
      {scan.categories.length > 0 && (
        <button
          type="button"
          className={BUTTON}
          aria-pressed={rebuildableOnly}
          data-testid="disk-scan-filter-rebuildable"
          onClick={() => setRebuildableOnly((v) => !v)}
        >
          Rebuildable only ({rebuildable.length} of {scan.categories.length})
        </button>
      )}
      {revealError && <p role="alert">{revealError}</p>}
      <details>
        <summary className="tap-target cursor-pointer text-xs text-[#58a6ff]">What the labels mean</summary>
        <dl className="mt-1 text-sm">
          <dt>Rebuildable</dt><dd>Can be recreated by its tool.</dd>
          <dt>Review first</dt><dd>May hold files you made or need.</dd>
          <dt>Managed by Headstate</dt><dd>Headstate has a page for this.</dd>
          <dt>Not reclaimable here</dt><dd>Cannot be freed by deleting it.</dd>
        </dl>
      </details>
      {categories.length > 0 ? (
        <ol aria-label="Disk space by category, largest first" className="space-y-2">
          {categories.map((c, i) => (
            <CategoryRow key={c.id} category={c} rank={i + 1} unit={unit} used={used} onError={setRevealError} />
          ))}
        </ol>
      ) : rebuildableOnly ? (
        <p>Nothing rebuildable over {limit}.</p>
      ) : null}
      {!rebuildableOnly && (
        <>
          <RankedGroup title="Other folders" testid="disk-scan-other-folders" ranked={scan.other_folders} thresholdValue={scan.thresholds.other_folder} unit={unit} used={used} onError={setRevealError} />
          <RankedGroup title="Large files" testid="disk-scan-large-files" ranked={scan.large_files} thresholdValue={scan.thresholds.large_file} unit={unit} used={used} onError={setRevealError} />
          <NotListed scan={scan} unit={unit} />
        </>
      )}
      {rebuildableOnly && <p className={`text-xs ${MUTED}`}>Other folders and Large files are not rebuildable by name.</p>}
      <ManagedGroup rows={[...scan.managed.filter((m) => m.source === "home"), ...managedInventory]} unit={unit} />
      <NotMeasuredGroup scan={scan} optInHint={optInHint} />
    </div>
  );
}
