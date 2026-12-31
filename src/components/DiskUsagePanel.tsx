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
import { Button } from "./ui/button";

function recordedScope(configuration: string): string {
    try {
        const parsed: unknown = JSON.parse(configuration);
        if (!Array.isArray(parsed) || !Array.isArray(parsed[0]) || !parsed[0].every(p => typeof p === "string")) return "Scope unavailable for this older observation.";
        const settings = parsed[1] as { external_roots?: string[]; additional_locations?: boolean } | null;
        return `Repository folders: ${parsed[0].join(", ") || "none"}. External folders: ${settings?.external_roots?.join(", ") || "none"}. Additional locations: ${settings?.additional_locations ? "included" : "excluded"}.`;
    } catch { return "Scope unavailable for this older observation."; }
}
/// Explanation, as against the figures it explains.
const MUTED = "text-xs leading-relaxed text-[#8b949e]";
const HEADING = "text-sm font-semibold text-[#e6edf3]";
const SELECT = "tap-target rounded border border-[#30363d] bg-[#161b22] px-2 py-1 text-sm text-[#e6edf3]";
const DISCLOSURE = "cursor-pointer select-none py-1";

function Measurement({ observation: o, unit, onReveal }: {
    observation: DiskObservation;
    unit: "GiB" | "GB";
    onReveal: (path: string) => void;
}) {
    return (
        <div className="space-y-4 border-t border-[#30363d] pt-4">
            <div className="space-y-1">
                <h3 className={HEADING}>{o.volume.label} {o.volume.mount} · {o.volume.scope}</h3>
                <p>{o.volume.used === null ? "Used space unavailable" : `${size(o.volume.used, unit)} used`} · {size(o.volume.capacity, unit)} capacity · {size(o.volume.available, unit)} available</p>
                <p>{o.measured === null ? "Measured allocation unavailable" : `${o.allocation_complete === false ? "At least " : ""}${size(o.measured, unit)} measured allocation`}{o.status !== "complete" ? " · Partial coverage; measured amounts are lower bounds." : ""}</p>
                {o.known_allocated != null && !o.allocation_complete && <p>At least {size(o.known_allocated, unit)} known allocated; allocation for some files is unavailable.</p>}
                <p>{o.remainder === null ? "Unexplained amount unavailable" : BigInt(o.remainder) < 0n ? `${size((-BigInt(o.remainder)).toString(), unit)} over reported usage` : `${size(o.remainder, unit)} unexplained`}</p>
                {o.volume.limitation && <p>{o.volume.limitation}</p>}
                <p className={MUTED}>{o.accounting_note}</p>
                <p className={MUTED}>Observed {time(o.started_at)} to {time(o.finished_at)}. {o.approximate ? "Approximate: files may change during measurement." : ""}</p>
                <p className={MUTED}>Recorded scan scope: {recordedScope(o.configuration)}</p>
                <p className={MUTED}>Folder amounts are exclusive contributions to this scan. Overlapping paths and hard links are counted once; filesystem metadata, snapshots and shared storage may remain unexplained.</p>
            </div>
            <div>
                {o.categories.map(category => (
                    <details key={category.name}>
                        <summary className={DISCLOSURE}>{category.name}</summary>
                        <div className="space-y-2 pb-2 pl-4">
                            <p>{category.allocated === null && category.known_allocated != null ? `At least ${size(category.known_allocated, unit)} known allocated` : `${size(category.allocated, unit)} allocated`}; {size(category.logical, unit)} logical. {percent(category.allocated, o.volume.used) !== null ? `${percent(category.allocated, o.volume.used)} of reported used space` : "Percentage unavailable"}</p>
                            {o.locations.filter(l => category.locations.includes(l.id)).map(location => (
                                <div key={location.id} className="space-y-1 rounded border border-[#30363d] p-2">
                                    <p className="break-all font-mono text-xs">{location.path}</p>
                                    {location.aliases.length > 0 && <p className={MUTED}>Also known as: {location.aliases.join(", ")}</p>}
                                    <p>{location.allocated === null && location.known_allocated != null ? `At least ${size(location.known_allocated, unit)} known allocated` : `${size(location.allocated, unit)} allocated`} · {size(location.logical, unit)} logical · Reclaimable: {size(location.reclaimable, unit)}</p>
                                    <p className={MUTED}>{location.complete ? "Measured" : "Partially measured"}{location.active ? "; recently written" : ""}. Review required.</p>
                                    <p className={MUTED}>{location.evidence.join("; ")}</p>
                                    <p className={MUTED}>{location.owners.length ? `Associated locations: ${location.owners.join(", ")}` : "Ownership unknown"}</p>
                                    {!IS_MOBILE_BUILD && <Button variant="outline" size="xs" onClick={() => onReveal(location.path)}>Reveal</Button>}
                                </div>
                            ))}
                        </div>
                    </details>
                ))}
                <details open={o.coverage.length > 0}>
                    <summary className={DISCLOSURE}>Coverage and exclusions</summary>
                    <div className="space-y-1 pb-2 pl-4">
                        {o.coverage.length ? o.coverage.map((c, i) => <p key={`${c.path}:${i}`} className={MUTED}>{c.path}: {c.reason}{c.affects_completeness !== false ? ". Unmeasured size is unknown." : " (Excluded by scan policy.)"}</p>) : <p className={MUTED}>No recorded omissions within selected locations.</p>}
                    </div>
                </details>
            </div>
            <div className="space-y-1">
                <h3 className={HEADING}>Growth</h3>
                {o.comparison.reason && <p>{o.comparison.reason}</p>}
                {o.comparison.baseline_at !== null && <p className={MUTED}>Change since {time(o.comparison.baseline_at)} to {time(o.finished_at)}</p>}
                {o.comparison.changes.map(c => <p key={c.location_id}>{c.path}: {c.kind ? `${c.kind}: ` : ""}{c.bytes !== null && BigInt(c.bytes) > 0n ? "+" : ""}{size(c.bytes, unit)}{c.reason ? ` — ${c.reason}` : ""}</p>)}
            </div>
            {o.history_error && <p role="alert">Current measurement available; history was not saved: {o.history_error}</p>}
        </div>
    );
}

/// The panel's own type is `text-sm` with `text-xs` muted explanation, and
/// every action is the shared `Button` (#2135): unstyled, the actions read
/// as body text in one run with "Units GiB".
///
/// `break-words` on the whole body, `break-all` only on an element that is
/// nothing but a path. A sentence that contains a path still breaks inside
/// it when it has to, but never inside "archives".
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
    return (
        <section className="m-4 rounded border border-border p-3">
            <button type="button" aria-expanded={open} onClick={() => setOpen(v => !v)} className="tap-target flex w-full items-center gap-2 text-left text-sm font-semibold text-[#e6edf3]">
                <ChevronRight className={`h-3.5 w-3.5 shrink-0 text-[#8b949e] transition-transform motion-reduce:transition-none ${open ? "rotate-90" : ""}`} aria-hidden="true" />
                Disk usage
            </button>
            {open && (
                <div className="mt-3 space-y-4 break-words text-sm text-[#e6edf3]">
                    <p className={MUTED}>Measure selected locations and see what remains unexplained. Scans do not remove files.</p>
                    <DiskHomeScan unit={unit} />
                    <div className="space-y-1">
                        <h3 className={HEADING}>Scan scope</h3>
                        <p>Repository folders: {dirsError ? "Unavailable" : dirs === undefined ? "Loading…" : dirs.length ? dirs.join(", ") : "None configured"}. Change these in Settings.</p>
                        {dirsError ? (
                            <div role="alert" className="flex flex-wrap items-center gap-2">
                                <p className="min-w-0">The saved repository folders could not be read{dirsReason ? `: ${dirsReason}` : ""}.</p>
                                <Button variant="outline" size="sm" className="tap-target" onClick={() => void retryDirs()}>Retry reading folders</Button>
                            </div>
                        ) : null}
                        {!IS_MOBILE_BUILD && (
                            <div className="flex flex-wrap items-center gap-2">
                                <p className="min-w-0">External build and cache folders: {settings === null ? "Loading…" : settings.external_roots.length ? settings.external_roots.join(", ") : "None"}.</p>
                                <Button variant="outline" size="xs" onClick={() => openSettings("cleanup")}>Change in Settings</Button>
                            </div>
                        )}
                        <p className={MUTED}>External folders are included only when saved in Settings → Cleanup. Additional locations include developer caches, toolchains, archives and temporary build folders when available; ownership may be unknown.</p>
                        <p className={MUTED}>This inventory covers all selected folders, regardless of the sidebar filter. Worktree and artifact lists show logical sizes and overlap; do not add their totals to this inventory.</p>
                    </div>
                    {error && <p role="alert">Disk measurement unavailable: {error}</p>}
                    {status?.error && <p role="alert">{status.error}</p>}
                    {revealError && <p role="alert">{revealError}</p>}
                    {historyUnreadable > 0 && <p role="status">{historyUnreadable === 1 ? "1 saved measurement could not be read and is not shown." : `${historyUnreadable} saved measurements could not be read and are not shown.`}</p>}
                    <div className="flex flex-wrap items-center gap-2">
                        {IS_MOBILE_BUILD ? <p>Start or stop disk measurements on the desktop.</p> : (
                            <>
                                <Button variant="outline" size="sm" disabled={busy || status?.running} onClick={() => void start()}>{status?.resumable ? "Continue disk measurement" : "Measure disk usage"}</Button>
                                <Button variant="outline" size="sm" disabled={busy || status?.running || !settings} onClick={() => void start(true)}>Scan additional build locations</Button>
                                {settings?.additional_locations && <Button variant="outline" size="sm" disabled={busy || status?.running} onClick={() => void setAdditional(false)}>Exclude additional locations from future scans</Button>}
                                {status?.running && <Button variant="outline" size="sm" disabled={busy} onClick={() => void cancel()}>Cancel scan</Button>}
                            </>
                        )}
                        <label className="ml-auto flex items-center gap-2 text-xs text-[#8b949e]">Units <select className={SELECT} value={unit} onChange={e => setUnit(e.target.value as "GiB" | "GB")}><option>GiB</option><option>GB</option></select></label>
                    </div>
                    {status?.running && <p role="status">Scanning {status.phase ?? "locations"}: {status.visited} entries checked. {status.remaining ?? 0} queued. {status.current_path}</p>}
                    {observations.length > 1 && <label className="flex flex-wrap items-center gap-2 text-xs text-[#8b949e]">Storage scope <select className={`${SELECT} max-w-full`} value={observation?.volume.id} onChange={e => setSelected(e.target.value)}>{observations.map(o => <option key={o.volume.id} value={o.volume.id}>{o.volume.label} {o.volume.mount}</option>)}</select></label>}
                    {observation ? <Measurement observation={observation} unit={unit} onReveal={path => { setRevealError(null); void claudeRevealPath(path).catch(e => setRevealError(String(e))); }} /> : !status?.running && !error && historyUnreadable === 0 ? <p>No disk measurement yet. Choose locations, then measure disk usage.</p> : null}
                </div>
            )}
        </section>
    );
}
