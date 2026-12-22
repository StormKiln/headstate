import { useRef, useState, type ReactNode, type Ref } from "react";
import { ChevronRight } from "lucide-react";
import { toast } from "sonner";
import { claudeRevealPath } from "../api/tauri";
import { copyText } from "@/lib/clipboard";
import { IS_MOBILE_BUILD } from "@/lib/target";
import { scanShare, scanSize, threshold, time, unlisted, unmeasured, type DiskUnit } from "../lib/diskFormat";
import { fileName, parentOf, rankedRows, shortPath, type RankedRow } from "../lib/diskRanking";
import { RECLAIM_TARGETS, useReclaimTargets } from "./reclaimTargets";
import type { HomeCategory, HomeManagedRow, HomePathRow, HomeRanked, HomeScan } from "../types/disk";

const SAFETY: Record<HomeCategory["safety"], string> = {
  rebuildable: "Rebuildable",
  "review-first": "Review first",
  "not-reclaimable": "Not reclaimable here",
};
const MUTED = "text-[#8b949e]";
const BUTTON = "tap-target rounded border border-[#30363d] px-2 py-1 text-xs text-[#58a6ff] hover:bg-[#21262d]";
const CHIP = "shrink-0 rounded bg-[#30363d] px-1.5 py-0.5 text-xs text-[#b1bac4]";
const BOX = "overflow-hidden rounded-md border border-[#30363d]";
/// Inside a box that clips, so the focus ring is drawn inside the row.
const HEADER = "tap-target w-full hover:bg-[#21262d] focus-visible:-outline-offset-2";
const LINK = "tap-target text-xs text-[#58a6ff] underline";
/// Breaks a path at a space or a slash when it can, inside a word when it must.
const WRAP = "[overflow-wrap:anywhere]";
const FIRST_ROWS = 20;

function Chevron({ open }: { open: boolean }) {
  return (
    <ChevronRight
      className={`h-3.5 w-3.5 shrink-0 text-[#8b949e] transition-transform motion-reduce:transition-none ${open ? "rotate-90" : ""}`}
      aria-hidden="true"
    />
  );
}

/// `Section`'s look, controlled: a jump link opens it from outside.
function Disclosure({ open, onToggle, header, children, testid, buttonRef }: { open: boolean; onToggle: () => void; header: ReactNode; children: ReactNode; testid: string; buttonRef?: Ref<HTMLButtonElement> }) {
  return (
    <div className={BOX} data-testid={testid}>
      <h4>
        <button ref={buttonRef} type="button" aria-expanded={open} onClick={onToggle} className={`${HEADER} flex items-center gap-2 px-3 py-2 text-left text-sm font-semibold text-[#e6edf3]`}>
          <Chevron open={open} />
          <span className="min-w-0 break-words">{header}</span>
        </button>
      </h4>
      {open ? <div className="border-t border-[#30363d]">{children}</div> : null}
    </div>
  );
}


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
  return <span className="tabular-nums">{atLeast ? "At least " : ""}{scanSize(value, unit, atLeast === true)}</span>;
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

function stateText(state: HomePathRow["state"]): string {
  return state === "measuring" ? "Measuring…" : state === "partial" ? "Partly measured" : "Measured in full";
}

function Metadata({ row, share }: { row: HomePathRow; share?: string | null }) {
  return (
    <div className={`text-xs ${MUTED}`}>
      {stateText(row.state)}
      {share ? ` · ${share} of reported used space` : ""}
      {row.items > 0 ? ` · ${row.items.toLocaleString()} ${row.items === 1 ? "item" : "items"}` : ""}
      {row.shares_hard_links ? " · Shares files with other folders" : ""}
      {row.modified !== null ? ` · Modified ${time(row.modified)}` : ""}
    </div>
  );
}

/// One folder of a category. `alone` leaves out the size the category shows.
function PathLine({ row, scan, unit, alone, onError }: { row: HomePathRow; scan: HomeScan; unit: DiskUnit; alone: boolean; onError: (m: string | null) => void }) {
  const share = scanShare(row.allocated, scan.volume.used, row.state !== "complete");
  const path = shortPath(row.path, scan);
  return (
    <div className="flex flex-col gap-1 py-2">
      <div className="flex items-baseline justify-between gap-2">
        <span className={`min-w-0 text-sm ${WRAP}`} title={row.path}>{row.rest_of_folder ? `${path} (rest of this folder)` : path}</span>
        {alone ? null : <span className="shrink-0"><Size value={row.allocated} unit={unit} atLeast={row.state !== "complete"} /></span>}
      </div>
      <Metadata row={row} share={alone ? null : share} />
      <PathActions path={row.path} onError={onError} />
    </div>
  );
}

function Guidance({ category }: { category: HomeCategory }) {
  const { guidance } = category;
  return (
    <div className="space-y-2 text-sm leading-relaxed text-[#c9d1d9]">
      <h5 className="text-xs font-semibold text-[#e6edf3]">How to clean up</h5>
      {category.facts.map((fact) => (
        <p key={fact}>{fact}</p>
      ))}
      <p>{guidance.text}</p>
      {guidance.commands.map((command) => (
        <div key={command.text} className="flex flex-wrap items-center gap-2">
          <code className="select-all break-all rounded bg-[#30363d] px-1.5 py-0.5 text-xs">{command.text}</code>
          <CopyTextButton text={command.text} label="Copy command" name={`Copy command ${command.text}`} done="Command copied" />
          <span className={`basis-full text-xs ${MUTED}`}>Removes: {command.removes}. Recreated by: {command.recreated_by}.</span>
        </div>
      ))}
    </div>
  );
}

/// What an open row adds. An action that fails says so here, beside it.
function RowBody({ row, scan, unit }: { row: RankedRow; scan: HomeScan; unit: DiskUnit }) {
  const [revealError, setRevealError] = useState<string | null>(null);
  return (
    <div className="space-y-3 bg-[#0d1117] px-2 pb-3 pt-2 sm:pl-11 sm:pr-3">
      {row.kind === "category" ? (
        <>
          <Guidance category={row.category} />
          <div className="divide-y divide-[#30363d]">
            {row.category.paths.map((path) => (
              <PathLine key={path.path} row={path} scan={scan} unit={unit} alone={row.category.paths_total === 1} onError={setRevealError} />
            ))}
          </div>
          {row.category.paths.length < row.category.paths_total && (
            <p className="text-xs text-[#c9d1d9]">{row.category.paths.length} of {row.category.paths_total} folders shown</p>
          )}
        </>
      ) : (
        <>
          <p className={`text-xs ${WRAP}`}>{row.path.path}</p>
          <Metadata row={row.path} />
          <PathActions path={row.path.path} onError={setRevealError} />
        </>
      )}
      {revealError && <p role="alert" className="text-sm">{revealError}</p>}
    </div>
  );
}

function describe(row: RankedRow, scan: HomeScan): { name: string; kind: string } {
  if (row.kind === "category") return { name: row.category.name, kind: `Category · ${row.category.paths_total} ${row.category.paths_total === 1 ? "folder" : "folders"}` };
  if (row.kind === "file") return { name: fileName(row.path.path, scan), kind: `File in ${shortPath(parentOf(row.path.path, scan), scan)}` };
  return { name: shortPath(row.path.path, scan), kind: row.path.rest_of_folder ? "Rest of this folder" : "Folder" };
}

function ListRow({ row, rank, scan, unit, open, onToggle }: { row: RankedRow; rank: number; scan: HomeScan; unit: DiskUnit; open: boolean; onToggle: () => void }) {
  const { allocated, state } = row.kind === "category" ? row.category : row.path;
  const { name, kind } = describe(row, scan);
  const share = scanShare(allocated, scan.volume.used, state !== "complete");
  const facts = [kind, share ? `${share} of reported used space` : null, state === "complete" ? null : stateText(state)];
  const safety = row.kind === "category" ? row.category.safety : null;
  return (
    <li data-testid={`disk-scan-${row.kind}`} data-category={row.kind === "category" ? row.category.id : undefined} data-safety={safety ?? undefined}>
      <button type="button" aria-expanded={open} onClick={onToggle} className={`${HEADER} flex items-start gap-2 px-2 py-2.5 text-left sm:px-3`}>
        <span className="flex h-5 items-center"><Chevron open={open} /></span>
        <span aria-hidden="true" className={`hidden w-6 shrink-0 text-xs leading-5 sm:block ${MUTED}`}>{rank}</span>
        {/* One column on a phone, name over size over facts, so the name has the
            width. From `sm` the size is at the right. */}
        <span className="flex min-w-0 flex-1 flex-col sm:grid sm:grid-cols-[minmax(0,1fr)_auto] sm:gap-x-2">
          <span className="flex flex-wrap items-baseline gap-x-2">
            <span className={`min-w-0 text-sm font-medium ${WRAP}`}>{name}</span>
            {safety && <span className={CHIP}>{SAFETY[safety]}</span>}
          </span>{" "}
          <span className={`order-last text-xs sm:order-none sm:col-start-1 sm:row-start-2 ${WRAP} ${MUTED}`}>{facts.filter(Boolean).join(" · ")}</span>{" "}
          <span className="text-sm font-semibold sm:col-start-2 sm:row-start-1"><Size value={allocated} unit={unit} atLeast={state !== "complete"} /></span>
        </span>
      </button>
      {open ? <RowBody row={row} scan={scan} unit={unit} /> : null}
    </li>
  );
}

/// A capped list says so: its smaller rows can be missing from the order.
function Capped({ ranked, noun, limit }: { ranked: HomeRanked; noun: string; limit: string }) {
  const shown = ranked.rows.length;
  if (ranked.over_threshold === 0 || (shown >= ranked.over_threshold && ranked.over_threshold_exact)) return null;
  return (
    <p data-testid="disk-scan-capped" className="px-3 py-2 text-xs text-[#c9d1d9]">
      Only the largest {shown} of {ranked.over_threshold_exact ? "" : "at least "}{ranked.over_threshold} {noun} over {limit} are listed. Smaller ones can be missing from this order.
    </p>
  );
}

type Filter = "all" | "categories" | "folders" | "files" | "rebuildable";
const FILTERS: ReadonlyArray<{ id: Filter; label: string; has: (row: RankedRow) => boolean }> = [
  { id: "all", label: "All", has: () => true },
  { id: "categories", label: "Categories", has: (r) => r.kind === "category" },
  { id: "folders", label: "Folders", has: (r) => r.kind === "folder" },
  { id: "files", label: "Files", has: (r) => r.kind === "file" },
  { id: "rebuildable", label: "Rebuildable", has: (r) => r.kind === "category" && r.category.safety === "rebuildable" },
];

/// Categories, folders and files in one order, largest first.
function RankedList({ scan, unit }: { scan: HomeScan; unit: DiskUnit }) {
  const [filter, setFilter] = useState<Filter>("all");
  const [all, setAll] = useState(false);
  // By key, so a new order while a scan runs leaves the same rows open.
  const [opened, setOpened] = useState<ReadonlySet<string>>(new Set());
  const [announced, setAnnounced] = useState("");
  const ranked = rankedRows(scan);
  const under = (id: Filter) => ranked.filter(FILTERS.find((f) => f.id === id)?.has ?? (() => true));
  const rows = under(filter);
  const shown = all ? rows : rows.slice(0, FIRST_ROWS);
  const folderLimit = threshold(scan.thresholds.other_folder, unit);
  const fileLimit = threshold(scan.thresholds.large_file, unit);
  const nothing: Record<Filter, string> = {
    all: "",
    categories: "No category is listed.",
    folders: `No folder over ${folderLimit} is listed.`,
    files: `No file over ${fileLimit} is listed.`,
    rebuildable: `Nothing rebuildable over ${fileLimit}.`,
  };
  const choose = (id: Filter) => {
    setFilter(id);
    const total = under(id).length;
    setAnnounced(!all && total > FIRST_ROWS ? `Showing ${FIRST_ROWS} of ${total} rows.` : `Showing ${total} ${total === 1 ? "row" : "rows"}.`);
  };
  const toggle = (key: string) =>
    setOpened((before) => {
      const next = new Set(before);
      if (!next.delete(key)) next.add(key);
      return next;
    });
  // With no row at all the card says so, and there is nothing to filter.
  if (ranked.length === 0) return <NotListed scan={scan} unit={unit} everyRow />;
  return (
    <>
      <div role="group" aria-label="Show" className="flex flex-wrap items-center gap-1">
        {FILTERS.map((f) => (
          <button
            key={f.id}
            type="button"
            aria-pressed={filter === f.id}
            data-testid={`disk-scan-filter-${f.id}`}
            onClick={() => choose(f.id)}
            className={`tap-target rounded-full border px-3 py-1 text-xs ${filter === f.id ? "border-[#1f6feb] bg-[#1f6feb]/15 text-[#58a6ff]" : "border-[#30363d] text-[#8b949e] hover:bg-[#21262d]"}`}
          >
            {f.label} {under(f.id).length}
          </button>
        ))}
      </div>
      <p role="status" className="sr-only" data-testid="disk-scan-filter-status">{announced}</p>
      {/* Beside the chips, not under the list: the filter outlives a new scan. */}
      {filter === "rebuildable" && (
        <p data-testid="disk-scan-filter-note" className="text-[#c9d1d9]">
          Folders ({scan.other_folders.rows.length}) and Files ({scan.large_files.rows.length}) are hidden: they are not rebuildable by name.
        </p>
      )}
      <div className={`${BOX} divide-y divide-[#30363d]`}>
        {rows.length === 0 ? (
          <p className="px-3 py-2.5">{nothing[filter]}</p>
        ) : (
          <ol aria-label="Disk space, largest first" data-testid="disk-scan-list" className="divide-y divide-[#30363d]">
            {shown.map((row, i) => (
              <ListRow key={row.key} row={row} rank={i + 1} scan={scan} unit={unit} open={opened.has(row.key)} onToggle={() => toggle(row.key)} />
            ))}
          </ol>
        )}
        {rows.length > FIRST_ROWS && (
          <button type="button" data-testid="disk-scan-show-all" onClick={() => setAll((v) => !v)} className={`${HEADER} px-3 py-2 text-center text-sm text-[#58a6ff]`}>
            {all ? `Show the largest ${FIRST_ROWS}` : `Show all ${rows.length}`}
          </button>
        )}
        {(filter === "all" || filter === "folders") && <Capped ranked={scan.other_folders} noun="folders" limit={folderLimit} />}
        {(filter === "all" || filter === "files") && <Capped ranked={scan.large_files} noun="files" limit={fileLimit} />}
        {filter !== "rebuildable" && <NotListed scan={scan} unit={unit} everyRow={shown.length === ranked.length} />}
      </div>
    </>
  );
}

/// The same figure as the summary line, where the list it completes ends. It
/// counts what is in no row, so "above" is true only with `everyRow` in view.
function NotListed({ scan, unit, everyRow }: { scan: HomeScan; unit: DiskUnit; everyRow: boolean }) {
  const rest = unlisted(scan, unit);
  if (rest === null) return null;
  const amount = rest.amount.charAt(0).toUpperCase() + rest.amount.slice(1);
  return (
    <p data-testid="disk-scan-not-listed" className="px-3 py-2 text-xs text-[#c9d1d9]">
      {amount} in folders and files not listed {everyRow ? "above" : "in any row"}.
    </p>
  );
}

interface Toggled {
  open: boolean;
  onToggle: () => void;
  buttonRef?: Ref<HTMLButtonElement>;
}

function ManagedGroup({ rows, unit, ...toggled }: { rows: HomeManagedRow[]; unit: DiskUnit } & Toggled) {
  const { setView, isHidden } = useReclaimTargets();
  if (rows.length === 0) return null;
  const known = rows.filter((r) => r.allocated !== null);
  const total = known.reduce((sum, r) => sum + BigInt(r.allocated ?? "0"), 0n).toString();
  const complete = known.length === rows.length && rows.every((r) => r.complete);
  const header = `Already handled by Headstate — ${known.length === 0 ? "not measured" : `${complete ? "" : "at least "}${scanSize(total, unit, !complete)}`}, not ranked`;
  return (
    <Disclosure {...toggled} testid="disk-scan-managed" header={header}>
      <ul className="divide-y divide-[#30363d]">
        {rows.map((row) => {
          const target = RECLAIM_TARGETS.find((t) => t.view === row.view);
          return (
            <li key={`${row.source}:${row.kind}:${row.label}`} className="flex flex-wrap items-baseline justify-between gap-2 px-3 py-2 text-sm">
              <span className="min-w-0 break-all">
                {row.label} <span className={CHIP}>Managed by Headstate</span>
              </span>
              <Size value={row.allocated} unit={unit} atLeast={!row.complete} />
              {row.reason ? <span className="w-full text-xs text-[#c9d1d9]">{row.reason}</span> : null}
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
    </Disclosure>
  );
}

function Unmeasured({ items, scan }: { items: HomeScan["not_measured"]; scan: HomeScan }) {
  return (
    <ul className="divide-y divide-[#30363d]">
      {items.map((n, i) => (
        <li key={`${n.path}:${i}`} className="px-3 py-2">
          {n.path ? <p className={`text-sm ${WRAP}`} title={n.path}>{shortPath(n.path, scan)}</p> : null}
          <p className="break-words text-xs text-[#c9d1d9]">{n.reason}</p>
        </li>
      ))}
    </ul>
  );
}

function NotMeasuredGroup({ scan, optInHint, ...toggled }: { scan: HomeScan; optInHint: boolean } & Toggled) {
  const [restOpen, setRestOpen] = useState(false);
  if (scan.not_measured.length === 0) return null;
  const { listed, total, incomplete, atLeast } = unmeasured(scan);
  // What makes a total partial comes first: the rest was skipped on purpose.
  const matters = scan.not_measured.filter((n) => n.affects_completeness);
  const rest = scan.not_measured.filter((n) => !n.affects_completeness);
  const cut = atLeast || listed < total;
  const header = `Not measured (${atLeast ? "at least " : ""}${listed < total ? `${listed} of ${total} listed` : total})`;
  return (
    <Disclosure {...toggled} testid="disk-scan-not-measured" header={header}>
      <div className="divide-y divide-[#30363d]">
        {incomplete > 0 && incomplete < total && (
          <p className="px-3 py-2 text-xs text-[#c9d1d9]">
            {atLeast ? "At least " : ""}{incomplete} {incomplete === 1 ? "leaves" : "leave"} totals partial.
          </p>
        )}
        <Unmeasured items={matters.length > 0 ? matters : rest} scan={scan} />
        {matters.length > 0 && rest.length > 0 && (
          <div>
            <button type="button" aria-expanded={restOpen} onClick={() => setRestOpen((v) => !v)} data-testid="disk-scan-not-measured-more" className={`${HEADER} flex items-center gap-2 px-3 py-2 text-left text-sm`}>
              <Chevron open={restOpen} />
              <span className="min-w-0">{rest.length} more {cut ? "listed " : ""}that {rest.length === 1 ? "does" : "do"} not change the totals</span>
            </button>
            {restOpen ? <div className="border-t border-[#30363d]"><Unmeasured items={rest} scan={scan} /></div> : null}
          </div>
        )}
        {optInHint ? <p className="px-3 py-2 text-sm">Turn on &apos;Include Desktop, Documents, Downloads and iCloud Drive&apos; and scan again.</p> : null}
      </div>
    </Disclosure>
  );
}

const LABELS: ReadonlyArray<[string, string]> = [
  ["Rebuildable", "Can be recreated by its tool."],
  ["Review first", "May hold files you made or need."],
  ["Managed by Headstate", "Headstate has a page for this."],
  ["Not reclaimable here", "Cannot be freed by deleting it."],
];

function About({ note, ...toggled }: { note: string | null } & Toggled) {
  return (
    <Disclosure {...toggled} testid="disk-scan-about" header="About these numbers">
      <div className="space-y-3 px-3 py-2 text-sm leading-relaxed text-[#c9d1d9]">
        <dl className="space-y-1">
          {LABELS.map(([label, meaning]) => (
            <div key={label}>
              <dt className="font-medium text-[#e6edf3]">{label}</dt>
              <dd>{meaning}</dd>
            </div>
          ))}
        </dl>
        {note !== null && <div data-testid="disk-scan-reconciliation"><p>{note}</p></div>}
      </div>
    </Disclosure>
  );
}

/// From the links under the headline down: the one ranked list, then what is
/// not in it. `note` says why the two scans' totals are not combined.
export function DiskScanResults({ scan, unit, managedInventory, optInHint, note }: { scan: HomeScan; unit: DiskUnit; managedInventory: HomeManagedRow[]; optInHint: boolean; note: string | null }) {
  const [managedOpen, setManagedOpen] = useState(false);
  const [aboutOpen, setAboutOpen] = useState(false);
  // `null` until the reader decides: open while something makes a total partial.
  const [unmeasuredChoice, setUnmeasuredChoice] = useState<boolean | null>(null);
  const unmeasuredOpen = unmeasuredChoice ?? scan.not_measured.some((n) => n.affects_completeness);
  const managedRef = useRef<HTMLButtonElement>(null);
  const unmeasuredRef = useRef<HTMLButtonElement>(null);
  const managed = [...scan.managed.filter((m) => m.source === "home"), ...managedInventory];
  return (
    <div className="space-y-4">
      {(scan.not_measured.length > 0 || managed.length > 0) && (
        <div className="flex flex-wrap gap-x-3">
          {scan.not_measured.length > 0 && (
            <button type="button" className={LINK} onClick={() => { setUnmeasuredChoice(true); unmeasuredRef.current?.focus(); }}>
              Show what was not measured
            </button>
          )}
          {managed.length > 0 && (
            <button type="button" className={LINK} onClick={() => { setManagedOpen(true); managedRef.current?.focus(); }}>
              Show what Headstate handles
            </button>
          )}
        </div>
      )}
      <p className={`text-xs leading-relaxed ${MUTED}`}>
        Sizes are the space each folder occupies, not the space you will get back. Cloned files and hard links shared elsewhere can free less. Headstate does not remove files or run these commands.
      </p>
      <RankedList scan={scan} unit={unit} />
      <div className="space-y-2">
        <ManagedGroup rows={managed} unit={unit} open={managedOpen} onToggle={() => setManagedOpen((v) => !v)} buttonRef={managedRef} />
        <NotMeasuredGroup scan={scan} optInHint={optInHint} open={unmeasuredOpen} onToggle={() => setUnmeasuredChoice(!unmeasuredOpen)} buttonRef={unmeasuredRef} />
        <About note={note} open={aboutOpen} onToggle={() => setAboutOpen((v) => !v)} />
      </div>
    </div>
  );
}
