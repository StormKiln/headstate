import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { DiskObservation } from "../types/disk";
const api = vi.hoisted(() => ({ diskStatus: vi.fn(), diskHistory: vi.fn(), diskSettings: vi.fn(), saveDiskSettings: vi.fn(), startDiskScan: vi.fn(), cancelDiskScan: vi.fn(), homeCapabilities: vi.fn(), saveHomeSettings: vi.fn(), startHomeScan: vi.fn(), cancelHomeScan: vi.fn(), homeStatus: vi.fn(), homeResult: vi.fn() }));
vi.mock("../api/diskInventory", () => api);
const dirs = vi.hoisted(() => ({ current: { dirs: ["/fixture/projects"] } as Record<string, unknown> }));
vi.mock("../api/hooks", () => ({ useWorktreeDirs: () => dirs.current, useUiPrefs: () => ({ prefs: { hidden_views: [] } }) }));
vi.mock("../api/tauri", () => ({ claudeRevealPath: vi.fn() }));
import { DiskUsagePanel } from "./DiskUsagePanel";
const gib = 1073741824n;
const bytes = (n: number) => (BigInt(n) * gib).toString();
const sample = (): DiskObservation => ({ id: "one", volume: { id: "volume", identity_stable: true, mount: "/fixture", label: "Fixture volume", scope: "filesystem", capacity: bytes(200), used: bytes(100), available: bytes(100), method: "fixture", limitation: null }, method: "fixture", configuration: "one", started_at: 100, finished_at: 110, status: "complete", visited: 3, locations: [{ id: "target", identity_stable: true, path: "/fixture/output", aliases: [], owners: ["/fixture/project"], category: "Cargo output", evidence: ["Cargo signatures; manifest unavailable"], logical: bytes(80), allocated: bytes(70), reclaimable: null, complete: true, active: false, review_only: true }], categories: [{ name: "Cargo output", allocated: bytes(70), logical: bytes(80), locations: ["target"] }], coverage: [{ path: "/fixture/private", reason: "Permission denied; size unknown" }], measured: bytes(70), remainder: bytes(30), accounting_note: "The remainder is an accounting difference, not space known to be disposable.", approximate: true, comparison: { baseline_at: null, reason: "No baseline", changes: [] }, history_error: null });
beforeEach(() => { vi.clearAllMocks(); api.diskStatus.mockResolvedValue({ run_id: null, running: false, visited: 0, current_path: null, observations: [sample()], error: null }); api.diskHistory.mockResolvedValue({ observations: [], unreadable: 0 }); api.diskSettings.mockResolvedValue({ external_roots: [], additional_locations: false }); api.homeCapabilities.mockResolvedValue({ platform: "linux", supported: true, unsupported_reason: null, protected_folders: [], opt_in_available: false, consent_version: 1, settings: { protected_consent: 0 } }); api.homeStatus.mockResolvedValue({ run_id: null, running: false, phase: null, visited: 0, current_path: null, found: null, resumable: false, error: null, error_kind: null }); api.homeResult.mockResolvedValue({ scan: null, reconciliation: null, interrupted: null, running_elsewhere: false, managed_inventory: [], unreadable: 0, volume_changed: false }); });
afterEach(cleanup);
async function show() { await act(async () => { render(<DiskUsagePanel />); }); fireEvent.click(screen.getByText("Disk usage")); await act(async () => { }); }
describe("disk reconciliation", () => {
    it("renders scoped totals, remainder, coverage and review-only contributors", async () => { await show(); expect(screen.getByText(/100\.0 GiB used/)).toBeTruthy(); expect(screen.getByText("30.0 GiB unexplained")).toBeTruthy(); expect(screen.getByText(/70.0% of reported used space/)).toBeTruthy(); expect(screen.getByText(/Permission denied/)).toBeTruthy(); expect(screen.getByText("No baseline")).toBeTruthy(); fireEvent.click(screen.getByText("Cargo output")); expect(screen.getByText("/fixture/output")).toBeTruthy(); expect(screen.queryByRole("button", { name: /remove|delete/i })).toBeNull(); });
    it("exposes a negative difference instead of clamping to zero", async () => { const o = sample(); o.remainder = bytes(-5); o.accounting_note = "Measured allocation exceeds reported usage."; api.diskStatus.mockResolvedValue({ running: false, observations: [o] }); await show(); expect(screen.getByText(/5.0 GiB over reported usage/)).toBeTruthy(); });
    it("does not invent growth or zero for unavailable measurements", async () => { const o = sample(); o.remainder = null; o.measured = null; o.volume.used = null; o.comparison.reason = "Scan locations or exclusions changed"; api.diskStatus.mockResolvedValue({ running: false, observations: [o] }); await show(); expect(screen.getByText(/Used space unavailable/)).toBeTruthy(); expect(screen.getByText("Unexplained amount unavailable")).toBeTruthy(); expect(screen.getByText("Scan locations or exclusions changed")).toBeTruthy(); });
    it("shows comparable change with its observation interval", async () => { const o = sample(); o.comparison = { baseline_at: 10, reason: null, changes: [{ location_id: "target", path: "/fixture/output", bytes: bytes(4) }] }; api.diskStatus.mockResolvedValue({ running: false, observations: [o] }); await show(); expect(screen.getByText(/\+4.0 GiB/)).toBeTruthy(); expect(screen.getByText(/Change since/)).toBeTruthy(); });
});
describe("unreadable saved history (#1963)", () => {
    it("says saved measurements were left out instead of claiming there are none", async () => {
        api.diskStatus.mockResolvedValue({ run_id: null, running: false, visited: 0, current_path: null, observations: [], error: null });
        api.diskHistory.mockResolvedValue({ observations: [], unreadable: 2 });
        await show();
        expect(screen.getByText("2 saved measurements could not be read and are not shown.")).toBeTruthy();
        expect(screen.queryByText(/No disk measurement yet/)).toBeNull();
    });
    it("still shows the readable history beside the count", async () => {
        api.diskStatus.mockResolvedValue({ run_id: null, running: false, visited: 0, current_path: null, observations: [], error: null });
        api.diskHistory.mockResolvedValue({ observations: [sample()], unreadable: 1 });
        await show();
        expect(screen.getByText("30.0 GiB unexplained")).toBeTruthy();
        expect(screen.getByText("1 saved measurement could not be read and is not shown.")).toBeTruthy();
    });
});
describe("disk measurement lifecycle", () => {
    it("does not fetch or poll while the panel is closed", async () => {
        vi.useFakeTimers();
        try {
            render(<DiskUsagePanel />);
            await act(async () => { await vi.advanceTimersByTimeAsync(60000); });
            expect(api.diskStatus).not.toHaveBeenCalled();
            expect(api.diskHistory).not.toHaveBeenCalled();
            api.diskStatus.mockResolvedValue({ run_id: "run", running: true, visited: 4, current_path: null, observations: [sample()], error: null });
            await act(async () => { fireEvent.click(screen.getByText("Disk usage")); });
            expect(api.diskStatus).toHaveBeenCalledTimes(1);
            fireEvent.click(screen.getByText("Disk usage"));
            await act(async () => { await vi.advanceTimersByTimeAsync(60000); });
            expect(api.diskStatus).toHaveBeenCalledTimes(1);
        }
        finally {
            vi.useRealTimers();
        }
    });
    it("retains the previous useful measurement while a new run starts", async () => {
        await show();
        api.startDiskScan.mockResolvedValue({ run_id: "new", running: true, visited: 0, current_path: null, observations: [], error: null });
        api.diskStatus.mockResolvedValue({ run_id: "new", running: true, visited: 0, current_path: null, observations: [], error: null });
        await act(async () => { fireEvent.click(screen.getByRole("button", { name: "Measure disk usage" })); });
        expect(screen.getByText("30.0 GiB unexplained")).toBeTruthy();
        await act(async () => { fireEvent.click(screen.getByRole("button", { name: "Cancel scan" })); });
        expect(api.cancelDiskScan).toHaveBeenCalledWith("new");
    });
    it("stops polling after an unsupported backend response and preserves the error", async () => {
        vi.useFakeTimers();
        try {
            api.diskStatus.mockRejectedValue(new Error("Unsupported command"));
            await show();
            await act(async () => { await vi.advanceTimersByTimeAsync(60000); });
            expect(api.diskStatus).toHaveBeenCalledTimes(1);
            expect(screen.getByText(/Unsupported command/)).toBeTruthy();
        }
        finally {
            vi.useRealTimers();
        }
    });
});

it("lets users exclude additional locations again without starting a scan", async () => {
  api.diskSettings.mockResolvedValue({external_roots:["/fixture/builds"],additional_locations:true});
  await show();
  await act(async()=>{fireEvent.click(screen.getByRole("button",{name:"Exclude additional locations from future scans"}));});
  expect(api.saveDiskSettings).toHaveBeenCalledWith({external_roots:["/fixture/builds"],additional_locations:false});
  expect(api.startDiskScan).not.toHaveBeenCalled();
});

it("keeps comparable growth and known allocation visible in a partial observation", async () => {
 const o=sample(); o.status="partial"; o.measured=null; o.known_allocated=bytes(60); o.allocation_complete=false;
 o.configuration=JSON.stringify([["/fixture/projects"],{external_roots:["/fixture/cache"],additional_locations:true}]);
 o.comparison={baseline_at:50,reason:"Some locations are incomparable",changes:[{location_id:"target",path:"/fixture/output",kind:"persistent",bytes:bytes(3),reason:null}]};
 api.diskStatus.mockResolvedValue({running:false,resumable:true,observations:[o]});
 await show();
 expect(screen.getByText(/At least 60.0 GiB known allocated/)).toBeTruthy();
 expect(screen.getByText(/Some locations are incomparable/)).toBeTruthy();
 expect(screen.getByText(/persistent: \+3.0 GiB/)).toBeTruthy();
 expect(screen.getByText(/Recorded scan scope:.*fixture\/cache/)).toBeTruthy();
 expect(screen.getByRole("button",{name:"Continue disk measurement"})).toBeTruthy();
});

describe("external folders live in Settings", () => {
  it("shows the saved folders and points to Settings instead of an edit box", async () => {
    const { useSettingsDialog } = await import("@/store/settingsDialog");
    api.diskSettings.mockResolvedValue({ external_roots: ["/fixture/cache"], additional_locations: false });
    await show();
    expect(screen.queryByRole("textbox")).toBeNull();
    expect(screen.queryByRole("button", { name: "Save locations" })).toBeNull();
    expect(screen.getByText(/External build and cache folders: \/fixture\/cache\./)).toBeTruthy();
    act(() => { fireEvent.click(screen.getByRole("button", { name: "Change in Settings" })); });
    expect(useSettingsDialog.getState().section).toBe("cleanup");
    // Closing Settings re-reads, so the scope shown is the saved one.
    api.diskSettings.mockResolvedValue({ external_roots: ["/fixture/other"], additional_locations: false });
    await act(async () => { useSettingsDialog.getState().close(); });
    expect(screen.getByText(/External build and cache folders: \/fixture\/other\./)).toBeTruthy();
  });
  it("re-reads before scanning additional locations, so a stale list cannot overwrite Settings", async () => {
    await show();
    // Saved in Settings after the panel read its copy.
    api.diskSettings.mockResolvedValue({ external_roots: ["/fixture/new"], additional_locations: false });
    api.startDiskScan.mockResolvedValue({ run_id: null, running: false, visited: 0, current_path: null, observations: [], error: null });
    await act(async () => { fireEvent.click(screen.getByRole("button", { name: "Scan additional build locations" })); });
    expect(api.saveDiskSettings).toHaveBeenCalledWith({ external_roots: ["/fixture/new"], additional_locations: true });
  });
});

/// #1995: the scan scope's folder setting could not be read. "Unavailable"
/// alone gave neither the reason nor a way out.
describe("an unread scan-folder setting (#1995)", () => {
  afterEach(() => { dirs.current = { dirs: ["/fixture/projects"] }; });
  it("says why and offers a retry", async () => {
    const retryDirs = vi.fn();
    dirs.current = { dirs: undefined, dirsError: new Error("scan-folders setting unreadable"), isError: true, retryDirs };
    await show();
    expect(screen.queryByText(/None configured/)).toBeNull();
    expect(screen.getByText(/could not be read: scan-folders setting unreadable/)).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: /retry reading folders/i }));
    expect(retryDirs).toHaveBeenCalled();
  });
  it("is loading, not 'None configured', while the read is in flight", async () => {
    dirs.current = { dirs: undefined, isLoading: true };
    await show();
    expect(screen.getByText(/Repository folders: Loading…/)).toBeTruthy();
    expect(screen.queryByText(/None configured/)).toBeNull();
  });
});

describe("home scan card in the panel", () => {
    it("is shown when the panel opens and never starts a scan by itself", async () => {
        await show();
        expect(screen.getByTestId("disk-scan-card")).toBeTruthy();
        expect(screen.getByText("No home scan yet.")).toBeTruthy();
        expect(api.startHomeScan).not.toHaveBeenCalled();
        expect(api.startDiskScan).not.toHaveBeenCalled();
    });
    it("does not read the home scan while the panel is closed", async () => {
        await act(async () => { render(<DiskUsagePanel />); });
        expect(api.homeResult).not.toHaveBeenCalled();
        expect(api.homeCapabilities).not.toHaveBeenCalled();
    });
});

/// #2135: the actions were unstyled text in one run with "Units GiB", and
/// `break-all` on the prose cut "archives" and "do not" mid-word.
describe("the panel reads as controls and prose (#2135)", () => {
    // Everything on at once: a failed folder read, additional locations, a
    // resumable run and a revealable location.
    async function everything(running: boolean) {
        const o = sample();
        o.volume.limitation = "Shared container";
        api.diskSettings.mockResolvedValue({ external_roots: ["/fixture/cache"], additional_locations: true });
        api.diskStatus.mockResolvedValue({ run_id: "run", running, resumable: true, visited: 4, current_path: "/fixture/projects/a", observations: [o], error: null });
        dirs.current = { dirs: undefined, dirsError: new Error("unreadable"), isError: true, retryDirs: vi.fn() };
        await show();
        const panel = screen.getByText("Scan scope").closest("section")!;
        // The home scan is a card of its own, with its own tests.
        screen.getByTestId("disk-scan-card").remove();
        return panel;
    }
    afterEach(() => { dirs.current = { dirs: ["/fixture/projects"] }; });

    it.each([false, true])("every action is the shared button (running: %s)", async (running) => {
        const panel = await everything(running);
        const actions = [...panel.querySelectorAll("button:not([aria-expanded])")];
        expect(actions.map(b => b.textContent)).toEqual([
            "Retry reading folders", "Change in Settings", "Continue disk measurement", "Scan additional build locations",
            "Exclude additional locations from future scans", ...(running ? ["Cancel scan"] : []), "Reveal",
        ]);
        expect(actions.filter(b => b.getAttribute("data-slot") !== "button")).toEqual([]);
    });

    it("breaks inside a word only where the text is a path and nothing else", async () => {
        const panel = await everything(true);
        const broken = [...panel.querySelectorAll('[class*="break-all"]')].map(e => e.textContent);
        expect(broken).toEqual(["/fixture/output"]);
    });
});
