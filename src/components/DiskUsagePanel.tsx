import { useWorktreeDirs } from "../api/hooks";
import { useEffect, useRef, useState } from "react";
import { ChevronRight } from "lucide-react";
import { useDiskInventory } from "../api/useDiskInventory";
import { claudeRevealPath } from "../api/tauri";
import { IS_MOBILE_BUILD } from "../lib/target";
import { useSettingsDialog } from "@/store/settingsDialog";
import { errorMessage } from "@/lib/queryErrorMessage";
import type { DiskObservation } from "../types/disk";
import { percent, size, time } from "../lib/diskFormat";
import { DiskHomeScan } from "./DiskHomeScan";
function recordedScope(configuration: string): string {
    try {
        const parsed: unknown = JSON.parse(configuration);
        if (!Array.isArray(parsed) || !Array.isArray(parsed[0]) || !parsed[0].every(p => typeof p === "string")) return "Scope unavailable for this older observation.";
        const settings = parsed[1] as { external_roots?: string[]; additional_locations?: boolean } | null;
        return `Repository folders: ${parsed[0].join(", ") || "none"}. External folders: ${settings?.external_roots?.join(", ") || "none"}. Additional locations: ${settings?.additional_locations ? "included" : "excluded"}.`;
    } catch { return "Scope unavailable for this older observation."; }
}
function Measurement({ observation: o, unit, onReveal }: {
    observation: DiskObservation;
    unit: "GiB" | "GB";
    onReveal: (path: string) => void;
}) {
    return <div className="space-y-3 break-words text-sm">
  <p>{o.volume.label} {o.volume.mount} · {o.volume.scope}</p>
  <p>{o.volume.used === null ? "Used space unavailable" : `${size(o.volume.used, unit)} used`} · {size(o.volume.capacity, unit)} capacity · {size(o.volume.available, unit)} available</p>
  <p className="break-all">Recorded scan scope: {recordedScope(o.configuration)}</p>
  <p>Observed {time(o.started_at)} to {time(o.finished_at)}. {o.approximate ? "Approximate: files may change during measurement." : ""}</p>
  {o.volume.limitation && <p>{o.volume.limitation}</p>}
  <p>{o.measured === null ? "Measured allocation unavailable" : `${o.allocation_complete === false ? "At least " : ""}${size(o.measured, unit)} measured allocation`} · {o.status !== "complete" ? "Partial coverage; measured amounts are lower bounds." : ""}</p>
  <p>{o.remainder === null ? "Unexplained amount unavailable" : BigInt(o.remainder) < 0n ? `${size((-BigInt(o.remainder)).toString(), unit)} over reported usage` : `${size(o.remainder, unit)} unexplained`}</p>
  <p>{o.accounting_note}</p>{o.known_allocated != null && !o.allocation_complete && <p>At least {size(o.known_allocated, unit)} known allocated; allocation for some files is unavailable.</p>}
  <p>Folder amounts are exclusive contributions to this scan. Overlapping paths and hard links are counted once; filesystem metadata, snapshots and shared storage may remain unexplained.</p>
  {o.categories.map(category => <details key={category.name}><summary>{category.name}</summary><p>{category.allocated === null && category.known_allocated != null ? `At least ${size(category.known_allocated, unit)} known allocated` : `${size(category.allocated, unit)} allocated`}; {size(category.logical, unit)} logical. {percent(category.allocated, o.volume.used) !== null ? `${percent(category.allocated, o.volume.used)} of reported used space` : "Percentage unavailable"}</p>
   {o.locations.filter(l => category.locations.includes(l.id)).map(location => <div key={location.id} className="my-2 rounded border p-2"><p className="break-all">{location.path}</p>{location.aliases.length > 0 && <p>Also known as: {location.aliases.join(", ")}</p>}<p>{location.allocated === null && location.known_allocated != null ? `At least ${size(location.known_allocated, unit)} known allocated` : `${size(location.allocated, unit)} allocated`} · {size(location.logical, unit)} logical · Reclaimable: {size(location.reclaimable, unit)}</p><p>{location.complete ? "Measured" : "Partially measured"}{location.active ? "; recently written" : ""}. Review required.</p><p>{location.evidence.join("; ")}</p><p>{location.owners.length ? `Associated locations: ${location.owners.join(", ")}` : "Ownership unknown"}</p>{!IS_MOBILE_BUILD && <button type="button" onClick={() => onReveal(location.path)}>Reveal</button>}</div>)}
  </details>)}
  <details open={o.coverage.length > 0}><summary>Coverage and exclusions</summary>{o.coverage.length ? o.coverage.map((c, i) => <p key={`${c.path}:${i}`}>{c.path}: {c.reason}{c.affects_completeness !== false ? ". Unmeasured size is unknown." : " (Excluded by scan policy.)"}</p>) : <p>No recorded omissions within selected locations.</p>}</details>
  <div><h3>Growth</h3>{<> {o.comparison.reason && <p>{o.comparison.reason}</p>}{o.comparison.baseline_at !== null && <p>Change since {time(o.comparison.baseline_at)} to {time(o.finished_at)}</p>}{o.comparison.changes.map(c => <p key={c.location_id}>{c.path}: {c.kind ? `${c.kind}: ` : ""}{c.bytes !== null && BigInt(c.bytes) > 0n ? "+" : ""}{size(c.bytes, unit)}{c.reason ? ` — ${c.reason}` : ""}</p>)}</>}</div>
  {o.history_error && <p role="alert">Current measurement available; history was not saved: {o.history_error}</p>}
 </div>;
}
export function DiskUsagePanel({ defaultOpen = false }: { defaultOpen?: boolean }) {
    const [open, setOpen] = useState(defaultOpen);
    // `dirs` is `undefined` while unread or unreadable (#1995).
    const { dirs, dirsError, retryDirs } = useWorktreeDirs();
    const dirsReason = errorMessage(dirsError);
    const { status, settings, error, busy, historyUnreadable, setAdditional, reloadSettings, start, cancel } = useDiskInventory(open);
    const [selected, setSelected] = useState<string | null>(null);
    const [unit, setUnit] = useState<"GiB" | "GB">("GiB");
    const openSettings = useSettingsDialog(s => s.open);
    // The external folders are edited in Settings: re-read them when it
    // closes, so the scope shown here is the one the next scan will use.
    const settingsOpen = useSettingsDialog(s => s.section !== null);
    const wasSettingsOpen = useRef(settingsOpen);
    useEffect(() => {
        const closed = wasSettingsOpen.current && !settingsOpen;
        wasSettingsOpen.current = settingsOpen;
        if (closed && open) reloadSettings();
    }, [settingsOpen, open, reloadSettings]);
    const [revealError, setRevealError] = useState<string | null>(null);
    const observations = status?.observations ?? [];
    const observation = observations.find(o => o.volume.id === selected) ?? observations[0];
    return <section className="m-4 rounded border border-border p-3"><button type="button" aria-expanded={open} onClick={() => setOpen(v => !v)} className="tap-target flex w-full items-center gap-2 text-left text-sm font-semibold text-[#e6edf3]"><ChevronRight className={`h-3.5 w-3.5 shrink-0 text-[#8b949e] transition-transform motion-reduce:transition-none ${open ? "rotate-90" : ""}`} aria-hidden="true" />Disk usage</button>{open && <div className="mt-3 space-y-3">
  <p>Measure selected locations and see what remains unexplained. Scans do not remove files.</p>
  <DiskHomeScan unit={unit} />
  <div className="break-all"><h3>Scan scope</h3><p>Repository folders: {dirsError ? "Unavailable" : dirs === undefined ? "Loading…" : dirs.length ? dirs.join(", ") : "None configured"}. Change these in Settings.</p>{dirsError ? <p role="alert">The saved repository folders could not be read{dirsReason ? `: ${dirsReason}` : ""}. <button type="button" onClick={() => void retryDirs()}>Retry reading folders</button></p> : null}<p>External folders are included only when saved in Settings → Cleanup. Additional locations include developer caches, toolchains, archives and temporary build folders when available; ownership may be unknown.</p><p>This inventory covers all selected folders, regardless of the sidebar filter. Worktree and artifact lists show logical sizes and overlap; do not add their totals to this inventory.</p></div>
  {error && <p role="alert">Disk measurement unavailable: {error}</p>}{status?.error && <p role="alert">{status.error}</p>}{revealError && <p role="alert">{revealError}</p>}
  {historyUnreadable > 0 && <p role="status">{historyUnreadable === 1 ? "1 saved measurement could not be read and is not shown." : `${historyUnreadable} saved measurements could not be read and are not shown.`}</p>}
  {!IS_MOBILE_BUILD && <><p className="break-all">External build and cache folders: {settings === null ? "Loading…" : settings.external_roots.length ? settings.external_roots.join(", ") : "None"}. <button type="button" className="underline" onClick={() => openSettings("cleanup")}>Change in Settings</button></p>
   <button type="button" disabled={busy || status?.running} onClick={() => void start()}>{status?.resumable ? "Continue disk measurement" : "Measure disk usage"}</button>{" "}<button type="button" disabled={busy || status?.running || !settings} onClick={() => void start(true)}>Scan additional build locations</button>{" "}
   {settings?.additional_locations && <button type="button" disabled={busy || status?.running} onClick={() => void setAdditional(false)}>Exclude additional locations from future scans</button>}
   {status?.running && <button type="button" disabled={busy} onClick={() => void cancel()}>Cancel scan</button>}</>}
  {IS_MOBILE_BUILD && <p>Start or stop disk measurements on the desktop.</p>}
  {status?.running && <p role="status">Scanning {status.phase ?? "locations"}: {status.visited} entries checked. {status.remaining ?? 0} queued. {status.current_path}</p>}
  <label>Units <select value={unit} onChange={e => setUnit(e.target.value as "GiB" | "GB")}><option>GiB</option><option>GB</option></select></label>
  {observations.length > 1 && <label>Storage scope <select value={observation?.volume.id} onChange={e => setSelected(e.target.value)}>{observations.map(o => <option key={o.volume.id} value={o.volume.id}>{o.volume.label} {o.volume.mount}</option>)}</select></label>}
  {observation ? <Measurement observation={observation} unit={unit} onReveal={path => { setRevealError(null); void claudeRevealPath(path).catch(e => setRevealError(String(e))); }}/> : !status?.running && !error && historyUnreadable === 0 ? <p>No disk measurement yet. Choose locations, then measure disk usage.</p> : null}
 </div>}</section>;
}
