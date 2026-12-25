import { useEffect, useRef } from "react";
import { useDiskHomeScan, hasRows } from "../api/useDiskHomeScan";
import { IS_MOBILE_BUILD } from "@/lib/target";
import { size, threshold, time, unlisted, unmeasured, type DiskUnit } from "../lib/diskFormat";
import { DiskScanResults } from "./DiskScanResults";
import { PROTECTED_CONSENT_SENTENCE, PROTECTED_CONSENT_VERSION } from "./homeScanConsent";
import type { HomeReconciliation, HomeScan } from "../types/disk";

const VANISHED_SHOWN = 100;
const MUTED = "text-[#8b949e]";
/// The one thing to do next. The others are an outline.
const MAIN = "tap-target rounded bg-[#238636] px-3 py-1.5 text-sm font-medium text-white hover:bg-[#1a7f37] disabled:opacity-50";
const ALERT = "break-words rounded-md border border-[#da3633]/50 bg-[#da3633]/10 px-3 py-2";
const PRIMARY = "tap-target rounded border border-[#30363d] px-3 py-1 text-sm text-[#58a6ff] hover:bg-[#21262d] disabled:opacity-60";

/// "60.0 GiB measured", and how much of it no row shows. Nothing is said about
/// the second part when it is zero or not known.
function measuredText(scan: HomeScan, unit: DiskUnit): string {
  const rest = unlisted(scan, unit);
  const measured = `${scan.measured_complete ? "" : "At least "}${size(scan.measured, unit)} measured`;
  return rest === null || rest.zero ? measured : `${measured}; ${rest.amount} not listed in any row`;
}

function statusLine(scan: HomeScan, unit: DiskUnit, missing: string | null): string {
  if (scan.status === "complete") {
    return `Scan finished. ${measuredText(scan, unit)}${!scan.measured_complete && missing ? `; ${missing} not measured` : ""}.`;
  }
  switch (scan.status) {
    case "canceled":
      return "Scan cancelled. Showing what was measured.";
    case "paused":
      return "Scan stopped at its time limit. Showing what was measured.";
    case "interrupted":
      return "A previous scan was interrupted. Showing what it measured.";
    default:
      return scan.stop_reason === "memory-limit"
        ? "Scan stopped at its memory limit. Showing what was measured."
        : "Scan did not finish. Showing what was measured.";
  }
}

/// Only for a figure: a reason why there is none is under "About these numbers".
function Unexplained({ r, value, unit }: { r: HomeReconciliation; value: string; unit: DiskUnit }) {
  const negative = BigInt(value) < 0n;
  return (
    <div data-testid="disk-scan-reconciliation" className="space-y-1">
      <p>
        {negative ? `${size((-BigInt(value)).toString(), unit)} over reported usage` : `${size(value, unit)} unexplained`} after both scans.
        {r.drift !== null ? ` Disk usage changed by ${size(r.drift, unit)} between the two scans.` : ""}
      </p>
      <p className={`text-xs leading-relaxed ${MUTED}`}>{r.note}</p>
      {r.inventory_finished_at !== null && <p className={`text-xs ${MUTED}`}>Disk usage inventory {time(r.inventory_finished_at)}</p>}
    </div>
  );
}

export function DiskHomeScan({ unit }: { unit: DiskUnit }) {
  const h = useDiskHomeScan();
  const { capabilities, read, status } = h;
  const running = status?.running === true;
  const cancelRef = useRef<HTMLButtonElement>(null);
  const wasRunning = useRef(false);
  useEffect(() => {
    // Start becomes Cancel: keep keyboard focus where the action moved.
    if (running && !wasRunning.current && cancelRef.current && document.activeElement === document.body) cancelRef.current.focus();
    wasRunning.current = running;
  }, [running]);

  const shown = read?.scan ?? read?.interrupted ?? null;
  const live = running && !hasRows(shown) && h.previous !== null;
  const scan = live ? h.previous : shown;
  // A running scan is not the one these totals were combined with.
  const reconciliation = live ? null : (read?.reconciliation ?? null);
  const unexplained = reconciliation?.unexplained ?? null;
  const supported = IS_MOBILE_BUILD || capabilities?.supported !== false;
  const { incomplete, atLeast } = scan ? unmeasured(scan) : { incomplete: 0, atLeast: false };
  const missing = incomplete > 0 ? `${atLeast ? "at least " : ""}${incomplete} ${incomplete === 1 ? "folder" : "folders"}` : null;
  const optIn = !IS_MOBILE_BUILD && capabilities?.opt_in_available === true;
  const consented = capabilities?.settings.protected_consent === PROTECTED_CONSENT_VERSION;
  // What failed, in its own words: a run that failed, a start that was refused,
  // a cancel that did not go through, and a status that could not be read are four things.
  const failed = !running && status?.error ? `Home scan failed: ${status.error}.` : null;
  const startError = !IS_MOBILE_BUILD && h.startError ? `Home scan could not start: ${h.startError}` : null;
  const cancelError = h.cancelError ? `Could not cancel the scan: ${h.cancelError}` : null;
  const statusError = h.statusError ? `Could not read the scan status${IS_MOBILE_BUILD ? " from your desktop" : ""}: ${h.statusError}` : null;
  const retry = !running && status?.error_kind === "failed";
  const coarse = Math.floor((status?.visited ?? 0) / 100_000) * 100_000;

  return (
    <section data-testid="disk-scan-card" className="space-y-4 rounded-md border border-[#30363d] bg-[#161b22] p-3 text-sm sm:p-4 text-[#e6edf3]">
      <div className="flex flex-wrap items-start justify-between gap-2">
        <div className="min-w-0">
          <h3 className="text-base font-semibold">Where your disk space goes</h3>
          {scan !== null && !live && (
            <p className={`break-all text-xs ${MUTED}`}>
              Home folder · {scan.home} · {running ? `Started ${time(scan.started_at)}` : `Scanned ${time(scan.finished_at)}`}
            </p>
          )}
        </div>
        {!IS_MOBILE_BUILD && supported && (
          <div className="flex flex-wrap gap-2">
            {running ? (
              <button ref={cancelRef} type="button" className={PRIMARY} disabled={h.busy} data-testid="disk-scan-cancel" onClick={() => void h.cancel()}>
                Cancel scan
              </button>
            ) : (
              <>
                {scan !== null && status?.resumable && scan.status === "paused" && (
                  <button type="button" className={MAIN} disabled={h.busy} data-testid="disk-scan-continue" onClick={() => void h.start(false)}>
                    Continue scan
                  </button>
                )}
                {!(scan === null && read === undefined && !h.readError) && (
                  <button type="button" className={scan === null && !retry ? MAIN : PRIMARY} disabled={h.busy} data-testid="disk-scan-start" onClick={() => void h.start(scan !== null || retry)}>
                    {retry ? "Try again" : scan === null ? "Scan home folder" : "Scan again"}
                  </button>
                )}
              </>
            )}
          </div>
        )}
      </div>
      {IS_MOBILE_BUILD && <p>Start or stop the home scan on the desktop.</p>}
      {capabilities && !capabilities.supported && <p>{capabilities.unsupported_reason ?? "Home scan is not available on this platform."}</p>}
      {h.capabilitiesError && <p role="alert" className={ALERT}>Home scan availability could not be read: {h.capabilitiesError}</p>}

      {optIn && (
        <div>
          <label className="flex items-center gap-2">
            <input
              type="checkbox"
              checked={consented}
              disabled={running}
              aria-describedby="disk-scan-consent"
              data-testid="disk-scan-protected-toggle"
              onChange={(e) => void h.setProtected(e.target.checked)}
            />
            Include Desktop, Documents, Downloads and iCloud Drive
          </label>
          <p id="disk-scan-consent" className={`mt-1 pl-6 text-xs ${MUTED}`}>
            {PROTECTED_CONSENT_SENTENCE} Declining leaves that folder not measured.
          </p>
          {h.consentError && <p role="alert" className={ALERT}>{h.consentError}</p>}
        </div>
      )}

      {running && (
        <p role="status" data-testid="disk-scan-progress" className="break-all text-[#c9d1d9]">
          <span className="sr-only">{coarse > 0 ? `Still scanning: ${coarse.toLocaleString()} entries checked.` : "Scanning your home folder."}</span>
          <span aria-hidden="true">
            Scanning {status?.current_path ?? "your home folder"}: {status?.visited.toLocaleString() ?? 0} entries checked.
            {status?.found ? ` At least ${size(status.found, unit)} found so far.` : ""}
          </span>
        </p>
      )}
      {running && !IS_MOBILE_BUILD && capabilities?.platform === "macos" && h.stalled && (
        <p role="status" data-testid="disk-scan-waiting" className={`text-xs ${MUTED}`}>
          No progress for a few seconds. If macOS is asking for permission, the scan continues when you answer.
        </p>
      )}
      {failed && <p role="alert" className={ALERT}>{failed}</p>}
      {startError && <p role="alert" className={ALERT}>{startError}</p>}
      {cancelError && <p role="alert" className={ALERT}>{cancelError}</p>}
      {statusError && <p role="alert" className={ALERT}>{statusError}</p>}
      {read?.running_elsewhere && <p>Another Headstate window may be scanning.</p>}
      {read && read.unreadable > 0 && (
        <p role="status">{read.unreadable === 1 ? "1 saved scan result could not be read and is not shown." : `${read.unreadable} saved scan results could not be read and are not shown.`}</p>
      )}
      {read?.volume_changed && <p>This result is from a different disk than your home folder is on now.</p>}

      {read === undefined && !h.readError && (
        <div aria-busy="true" className="space-y-2">
          <p>Loading the last scan</p>
          {[0, 1, 2].map((i) => (
            <div key={i} className="h-10 rounded-md bg-[#21262d]" />
          ))}
        </div>
      )}
      {h.readError && (
        <p role="alert" className={ALERT}>
          {IS_MOBILE_BUILD ? `Could not read the last scan from your desktop: ${h.readError}` : `Could not read the last scan: ${h.readError}`}
        </p>
      )}
      {read !== undefined && scan === null && !running && !failed && (
        <div>
          <p>No home scan yet.</p>
          <p className={MUTED}>Reads folder sizes in your home folder. Nothing is removed.</p>
        </div>
      )}

      {scan !== null && (
        <>
          {live && (
            <p>
              Previous scan from {time(scan.finished_at)}. A new scan is running.
            </p>
          )}
          {!hasRows(scan) ? (
            running ? null : (
              <p role="alert" className={ALERT}>Nothing could be measured. {scan.not_measured[0]?.reason ?? "Scan again."}</p>
            )
          ) : (
            <>
              {/* While it runs, the progress line above is the one state line. */}
              {!live && !running && <p role="status" className="text-base font-semibold leading-relaxed" data-testid={scan.status === "complete" ? "disk-scan-summary" : undefined}>{statusLine(scan, unit, missing)}</p>}
              {!live && read?.last_complete_at != null && <p className={MUTED}>Last complete scan: {time(read.last_complete_at)}.</p>}
              {!live && !running && scan.status !== "complete" && (
                <p><span data-testid="disk-scan-summary">{measuredText({ ...scan, measured_complete: false }, unit)}.</span>{missing ? ` Not measured: ${missing}.` : ""}</p>
              )}
              {scan.categories.length === 0 && scan.other_folders.rows.length === 0 && scan.large_files.rows.length === 0 && (
                <p>
                  No folder or file over {threshold(scan.thresholds.large_file, unit)} found in the measured part of your home folder.
                  {scan.measured_complete || incomplete === 0 ? "" : ` At least this much is true; ${missing} ${incomplete === 1 ? "was" : "were"} not measured.`}
                </p>
              )}
              {scan.vanished >= VANISHED_SHOWN && <p className={MUTED}>{scan.vanished} items were removed while the scan ran.</p>}
              {reconciliation !== null && unexplained !== null && <Unexplained r={reconciliation} value={unexplained} unit={unit} />}
              <DiskScanResults
                scan={scan}
                unit={unit}
                managedInventory={read?.managed_inventory ?? []}
                note={reconciliation !== null && unexplained === null ? reconciliation.note : null}
                optInHint={optIn && !consented && scan.not_measured.some((n) => n.kind === "protected")}
              />
            </>
          )}
        </>
      )}
    </section>
  );
}
