import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { HomeCapabilities, HomeCategory, HomeRead, HomeScan, HomeStatus } from "../types/disk";
import { PROTECTED_CONSENT_SENTENCE, PROTECTED_CONSENT_VERSION } from "./homeScanConsent";

const api = vi.hoisted(() => ({
    homeCapabilities: vi.fn(), saveHomeSettings: vi.fn(), startHomeScan: vi.fn(),
    cancelHomeScan: vi.fn(), homeStatus: vi.fn(), homeResult: vi.fn(),
}));
vi.mock("../api/diskInventory", () => api);
const reveal = vi.hoisted(() => vi.fn());
vi.mock("../api/tauri", () => ({ claudeRevealPath: reveal }));
const clip = vi.hoisted(() => ({ copyText: vi.fn() }));
vi.mock("@/lib/clipboard", () => clip);
const toasts = vi.hoisted(() => ({ success: vi.fn(), error: vi.fn() }));
vi.mock("sonner", () => ({ toast: toasts }));
const target = vi.hoisted(() => ({ mobile: false }));
vi.mock("@/lib/target", () => ({ get IS_MOBILE_BUILD() { return target.mobile; } }));
const prefs = vi.hoisted(() => ({ hidden: [] as string[] }));
vi.mock("@/api/hooks", () => ({ useUiPrefs: () => ({ prefs: { hidden_views: prefs.hidden } }) }));
import { useFilters } from "@/store/filters";
import { DiskHomeScan } from "./DiskHomeScan";

const gib = 1073741824n;
const b = (n: number) => (BigInt(n) * gib).toString();
function category(over: Partial<HomeCategory> & { id: string; name: string }): HomeCategory {
    return {
        safety: "review-first", allocated: b(10), state: "complete", paths: [{ path: `/home/u/${over.id}`, allocated: b(10), state: "complete", items: 3, modified: 1700000000, shares_hard_links: false, rest_of_folder: false }],
        paths_total: 1, facts: [], guidance: { text: "Clean it.", commands: [], link_view: null }, ...over,
    };
}
function scan(over: Partial<HomeScan> = {}): HomeScan {
    return {
        schema_version: 1, id: "s1", platform: "macos", home: "/home/u",
        volume: { id: "vol", identity_stable: true, mount: "/", label: "Disk", scope: "volume", capacity: b(500), used: b(200), available: b(300), method: "m", limitation: null },
        used_at_start: b(200), method: "home-allocated-v3",
        configuration: { inventory_configuration: "c", pruned: [], unresolved_protected: [], protected_opted_in: false, overlap: false, home_canonical: "/home/u", pruned_canonical: [], inventory_checked: null, inventory_missing: [] },
        started_at: 1700000000, finished_at: 1700000100, status: "complete", stop_reason: null, visited: 1000, vanished: 0,
        measured: b(60), measured_complete: true,
        categories: [
            category({ id: "simulators", name: "Simulators and device support", allocated: b(41), guidance: { text: "Remove simulators in Xcode. `xcrun simctl delete unavailable` deletes every simulator whose runtime is no longer installed, with the apps and data inside it.", commands: [], link_view: null } }),
            category({ id: "developer-caches", name: "Developer caches", safety: "rebuildable", allocated: b(12), paths_total: 2, guidance: { text: "Each tool's own command clears its cache.", commands: [{ text: "brew cleanup", removes: "Old versions", recreated_by: "Homebrew", source: "https://docs.brew.sh" }], link_view: null } }),
        ],
        other_folders: { rows: [{ path: "/home/u/proj/deep", allocated: b(3), state: "complete", items: 0, modified: null, shares_hard_links: false, rest_of_folder: false }], over_threshold: 1, over_threshold_exact: true, rest: "0" },
        large_files: { rows: [{ path: "/home/u/big.iso", allocated: b(4), state: "complete", items: 0, modified: null, shares_hard_links: false, rest_of_folder: false }], over_threshold: 1, over_threshold_exact: true, rest: "0" },
        below_threshold: "0", managed: [], not_measured: [], not_measured_total: null, not_measured_incomplete: null, links_skipped: 0,
        thresholds: { large_file: b(1), other_folder: b(1), large_files_top: 50, other_folders_top: 25 }, save_error: null, ...over,
    };
}
const read = (over: Partial<HomeRead> = {}): HomeRead => ({ scan: scan(), reconciliation: null, interrupted: null, running_elsewhere: false, managed_inventory: [], unreadable: 0, volume_changed: false, last_complete_at: null, ...over });
const status = (over: Partial<HomeStatus> = {}): HomeStatus => ({ run_id: null, running: false, phase: null, visited: 0, current_path: null, found: null, resumable: false, error: null, error_kind: null, ...over });
const caps = (over: Partial<HomeCapabilities> = {}): HomeCapabilities => ({ platform: "macos", supported: true, unsupported_reason: null, protected_folders: [], opt_in_available: true, consent_version: PROTECTED_CONSENT_VERSION, settings: { protected_consent: 0 }, ...over });

beforeEach(() => {
    vi.clearAllMocks();
    target.mobile = false;
    prefs.hidden = [];
    api.homeCapabilities.mockResolvedValue(caps());
    api.homeResult.mockResolvedValue(read());
    api.homeStatus.mockResolvedValue(status());
    api.saveHomeSettings.mockResolvedValue(undefined);
    clip.copyText.mockResolvedValue(null);
    reveal.mockResolvedValue("");
});
afterEach(cleanup);
async function show() {
    await act(async () => { render(<DiskHomeScan unit="GiB" />); });
}
const card = () => screen.getByTestId("disk-scan-card");
/// The button that opens and closes a row or a section.
const header = (el: HTMLElement) => el.querySelector("button[aria-expanded]") as HTMLButtonElement;
const open = (el: HTMLElement) => { fireEvent.click(header(el)); return el; };
const about = () => open(screen.getByTestId("disk-scan-about"));

describe("home scan: first run and loading", () => {
    it("never starts a scan on mount and says none has run", async () => {
        api.homeResult.mockResolvedValue(read({ scan: null }));
        await show();
        expect(screen.getByText("No home scan yet.")).toBeTruthy();
        expect(screen.getByRole("button", { name: "Scan home folder" })).toBeTruthy();
        expect(api.startHomeScan).not.toHaveBeenCalled();
    });
    it("shows a skeleton, not 'no scan yet', while the saved result is being read", async () => {
        api.homeResult.mockReturnValue(new Promise(() => {}));
        await show();
        expect(card().querySelector("[aria-busy='true']")).toBeTruthy();
        expect(screen.getByText("Loading the last scan")).toBeTruthy();
        expect(screen.queryByText("No home scan yet.")).toBeNull();
    });
    it("says why the saved result could not be read instead of 'no scan yet'", async () => {
        api.homeResult.mockRejectedValue(new Error("desktop unreachable"));
        await show();
        expect(screen.getByRole("alert").textContent).toContain("Could not read the last scan: desktop unreachable");
        expect(screen.queryByText("No home scan yet.")).toBeNull();
    });
    it("says so on a platform without the scan and offers no button", async () => {
        api.homeCapabilities.mockResolvedValue(caps({ supported: false, unsupported_reason: "Home scan is not available on this platform." }));
        api.homeResult.mockResolvedValue(read({ scan: null }));
        await show();
        expect(screen.getByText("Home scan is not available on this platform.")).toBeTruthy();
        expect(screen.queryByRole("button", { name: "Scan home folder" })).toBeNull();
    });
});

describe("home scan: running", () => {
    it("shows progress in a status region, offers cancel, and disables start", async () => {
        api.homeStatus.mockResolvedValue(status({ running: true, run_id: "r1", visited: 412300, current_path: "/home/u/Library", found: b(63) }));
        await show();
        const progress = screen.getByTestId("disk-scan-progress");
        expect(progress.getAttribute("role")).toBe("status");
        expect(progress.textContent).toContain("entries checked");
        expect(screen.getByRole("button", { name: "Cancel scan" })).toBeTruthy();
        expect(screen.queryByRole("button", { name: "Scan home folder" })).toBeNull();
        await act(async () => { fireEvent.click(screen.getByRole("button", { name: "Cancel scan" })); });
        expect(api.cancelHomeScan).toHaveBeenCalledWith("r1");
    });
    it("polls status once a second while running and stops when it finishes", async () => {
        vi.useFakeTimers();
        try {
            api.homeStatus.mockResolvedValueOnce(status({ running: true, run_id: "r1" })).mockResolvedValue(status());
            await show();
            expect(api.homeStatus).toHaveBeenCalledTimes(1);
            await act(async () => { await vi.advanceTimersByTimeAsync(1000); });
            expect(api.homeStatus).toHaveBeenCalledTimes(2);
            await act(async () => { await vi.advanceTimersByTimeAsync(10000); });
            expect(api.homeStatus).toHaveBeenCalledTimes(2);
        } finally { vi.useRealTimers(); }
    });
    it("keeps the previous result, labelled, until the new scan has rows", async () => {
        await show();
        expect(screen.getByText("Developer caches")).toBeTruthy();
        const empty = scan({ id: "new", categories: [], other_folders: { rows: [], over_threshold: 0, over_threshold_exact: false, rest: "0" }, large_files: { rows: [], over_threshold: 0, over_threshold_exact: false, rest: "0" }, measured: "0", measured_complete: false, status: "partial" });
        api.startHomeScan.mockResolvedValue(status({ running: true, run_id: "r2" }));
        api.homeStatus.mockResolvedValue(status({ running: true, run_id: "r2" }));
        api.homeResult.mockResolvedValue(read({ scan: empty }));
        await act(async () => { fireEvent.click(screen.getByRole("button", { name: "Scan again" })); });
        expect(screen.getByText(/Previous scan from/)).toBeTruthy();
        expect(screen.getByText(/A new scan is running\./)).toBeTruthy();
        expect(screen.getByText("Developer caches")).toBeTruthy();
    });
    it("shows an info line, and keeps start enabled, when another window may be scanning", async () => {
        api.homeResult.mockResolvedValue(read({ running_elsewhere: true }));
        await show();
        expect(screen.getByText("Another Headstate window may be scanning.")).toBeTruthy();
        expect((screen.getByRole("button", { name: "Scan again" }) as HTMLButtonElement).disabled).toBe(false);
    });
});

describe("home scan: stopped, partial and failed", () => {
    it("cancelled: says so, labels totals 'At least', and lists what was not reached", async () => {
        api.homeResult.mockResolvedValue(read({ scan: scan({ status: "canceled", stop_reason: "canceled", measured_complete: false, not_measured: [{ path: "/home/u/later", kind: "not-reached", reason: "Not reached before the scan stopped.", affects_completeness: true }] }) }));
        await show();
        expect(screen.getByText("Scan cancelled. Showing what was measured.")).toBeTruthy();
        expect(screen.getByText(/At least 60\.0 GiB measured/)).toBeTruthy();
        expect(within(screen.getByTestId("disk-scan-not-measured")).getByText("~/later")).toBeTruthy();
        expect(screen.getByRole("button", { name: "Scan again" })).toBeTruthy();
    });
    it("time limit: not an error, and Continue is offered when a continuation is held", async () => {
        api.homeResult.mockResolvedValue(read({ scan: scan({ status: "paused", stop_reason: "time-budget", measured_complete: false }) }));
        api.homeStatus.mockResolvedValue(status({ resumable: true }));
        await show();
        expect(screen.getByText("Scan stopped at its time limit. Showing what was measured.")).toBeTruthy();
        expect(screen.getByRole("button", { name: "Continue scan" })).toBeTruthy();
        expect(screen.queryByRole("alert")).toBeNull();
    });
    it("a saved paused scan after a restart offers Scan again, not Continue", async () => {
        api.homeResult.mockResolvedValue(read({ scan: scan({ status: "paused", stop_reason: "time-budget", measured_complete: false }) }));
        await show();
        expect(screen.queryByRole("button", { name: "Continue scan" })).toBeNull();
        expect(screen.getByRole("button", { name: "Scan again" })).toBeTruthy();
    });
    it("interrupted: shows what the lost run measured and says it was interrupted", async () => {
        api.homeResult.mockResolvedValue(read({ scan: null, interrupted: scan({ status: "interrupted", stop_reason: "interrupted", measured_complete: false }) }));
        await show();
        expect(screen.getByText(/interrupted/i)).toBeTruthy();
        expect(screen.getByText("Developer caches")).toBeTruthy();
    });
    it("a failed run says it failed, with the reason, and offers exactly one retry", async () => {
        api.homeStatus.mockResolvedValue(status({ error: "disk unreadable", error_kind: "failed" }));
        api.homeResult.mockResolvedValue(read({ scan: null }));
        await show();
        expect(screen.getByRole("alert").textContent).toContain("Home scan failed: disk unreadable");
        expect(screen.queryByText(/could not start/)).toBeNull();
        expect(screen.getAllByRole("button", { name: /Try again|Scan home folder|Scan again/ })).toHaveLength(1);
        expect(screen.getByRole("button", { name: "Try again" })).toBeTruthy();
    });
    it("start refused is shown with its reason", async () => {
        api.homeResult.mockResolvedValue(read({ scan: null }));
        api.startHomeScan.mockRejectedValue(new Error("The home folder is not known."));
        await show();
        await act(async () => { fireEvent.click(screen.getByRole("button", { name: "Scan home folder" })); });
        expect(screen.getByRole("alert").textContent).toContain("The home folder is not known.");
    });
    it("empty: a finished scan with nothing over the threshold says so", async () => {
        api.homeResult.mockResolvedValue(read({ scan: scan({ categories: [], other_folders: { rows: [], over_threshold: 0, over_threshold_exact: true, rest: "0" }, large_files: { rows: [], over_threshold: 0, over_threshold_exact: true, rest: "0" }, measured: b(2), below_threshold: b(2) }) }));
        await show();
        expect(screen.getByText("No folder or file over 1 GiB found in the measured part of your home folder.")).toBeTruthy();
    });
    it("nothing measured at all is a failure, never 'empty'", async () => {
        api.homeResult.mockResolvedValue(read({ scan: scan({ categories: [], other_folders: { rows: [], over_threshold: 0, over_threshold_exact: false, rest: "0" }, large_files: { rows: [], over_threshold: 0, over_threshold_exact: false, rest: "0" }, measured: "0", below_threshold: "0", status: "partial", measured_complete: false }) }));
        await show();
        expect(screen.getByRole("alert").textContent).toContain("Nothing could be measured");
        expect(screen.queryByText(/No folder or file over/)).toBeNull();
    });
    it("tells the reader when a saved result could not be read, and when it is from another volume", async () => {
        api.homeResult.mockResolvedValue(read({ unreadable: 2, volume_changed: true }));
        await show();
        expect(screen.getByText("2 saved scan results could not be read and are not shown.")).toBeTruthy();
        expect(screen.getByText("This result is from a different disk than your home folder is on now.")).toBeTruthy();
    });
});

describe("home scan: results", () => {
    it("ranks categories biggest first with text safety classes, sizes and shares", async () => {
        await show();
        const rows = screen.getAllByTestId("disk-scan-category");
        expect(rows.map(r => r.getAttribute("data-category"))).toEqual(["simulators", "developer-caches"]);
        expect(rows[0].getAttribute("data-safety")).toBe("review-first");
        expect(within(rows[0]).getByText("Review first")).toBeTruthy();
        expect(within(rows[0]).getByText("41.0 GiB")).toBeTruthy();
        expect(within(rows[0]).getByText(/20\.5% of reported used space/)).toBeTruthy();
        expect(within(rows[1]).getByText("Rebuildable")).toBeTruthy();
        expect(screen.getByText("Scan finished. 60.0 GiB measured.")).toBeTruthy();
    });
    it("a category or row with no decided size reads 'Not measured', never a number", async () => {
        api.homeResult.mockResolvedValue(read({ scan: scan({ status: "partial", measured_complete: false, categories: [category({ id: "logs", name: "Logs", allocated: null, state: "partial", paths: [{ path: "/home/u/Library/Logs", allocated: null, state: "partial", items: 0, modified: null, shares_hard_links: false, rest_of_folder: false }] })] }) }));
        await show();
        const row = screen.getByTestId("disk-scan-category");
        expect(within(row).getAllByText("Not measured").length).toBeGreaterThan(0);
        expect(row.textContent).not.toMatch(/\d+\.\d GiB/);
    });
    it("a category still being measured says Measuring, not zero", async () => {
        api.homeStatus.mockResolvedValue(status({ running: true, run_id: "r" }));
        api.homeResult.mockResolvedValue(read({ scan: scan({ status: "partial", measured_complete: false, categories: [category({ id: "logs", name: "Logs", allocated: b(1), state: "measuring" })] }) }));
        await show();
        expect(within(screen.getByTestId("disk-scan-category")).getByText(/Measuring/)).toBeTruthy();
    });
    it("lists other folders and large files with their qualified counts", async () => {
        api.homeResult.mockResolvedValue(read({ scan: scan({ other_folders: { rows: [{ path: "/home/u/x", allocated: b(3), state: "complete", items: 0, modified: null, shares_hard_links: false, rest_of_folder: false }], over_threshold: 61, over_threshold_exact: true, rest: b(2) }, large_files: { rows: [{ path: "/home/u/big.iso", allocated: b(4), state: "complete", items: 0, modified: 1700000000, shares_hard_links: false, rest_of_folder: false }], over_threshold: 63, over_threshold_exact: false, rest: "0" } }) }));
        await show();
        const folders = "Only the largest 1 of 61 folders over 1 GiB are listed. Smaller ones can be missing from this order.";
        const files = "Only the largest 1 of at least 63 files over 1 GiB are listed. Smaller ones can be missing from this order.";
        const capped = () => screen.queryAllByTestId("disk-scan-capped").map(e => e.textContent);
        expect(capped()).toEqual([folders, files]);
        for (const [chip, notes] of [["folders", [folders]], ["files", [files]], ["categories", []], ["rebuildable", []]] as const) {
            fireEvent.click(screen.getByTestId(`disk-scan-filter-${chip}`));
            expect(capped()).toEqual(notes);
        }
        cleanup();
        api.homeResult.mockResolvedValue(read());
        await show();
        expect(capped()).toEqual([]);
    });
    it("the Rebuildable filter is a pressed toggle with counts and a message when nothing matches", async () => {
        await show();
        const toggle = screen.getByTestId("disk-scan-filter-rebuildable");
        expect(toggle.getAttribute("aria-pressed")).toBe("false");
        expect(toggle.textContent).toBe("Rebuildable 1");
        expect(screen.getByTestId("disk-scan-filter-categories").textContent).toBe("Categories 2");
        fireEvent.click(toggle);
        expect(toggle.getAttribute("aria-pressed")).toBe("true");
        expect(screen.getAllByTestId("disk-scan-category")).toHaveLength(1);
        expect(screen.queryByTestId("disk-scan-folder")).toBeNull();
        expect(screen.queryByTestId("disk-scan-file")).toBeNull();
        cleanup();
        api.homeResult.mockResolvedValue(read({ scan: scan({ categories: [category({ id: "logs", name: "Logs" })] }) }));
        await show();
        fireEvent.click(screen.getByTestId("disk-scan-filter-rebuildable"));
        expect(screen.getByText("Nothing rebuildable over 1 GiB.")).toBeTruthy();
    });
    it("reveals and copies a path with names that start with the visible label", async () => {
        await show();
        const row = open(screen.getAllByTestId("disk-scan-category")[0]);
        await act(async () => { fireEvent.click(within(row).getByRole("button", { name: "Reveal /home/u/simulators" })); });
        expect(reveal).toHaveBeenCalledWith("/home/u/simulators");
        await act(async () => { fireEvent.click(within(row).getByRole("button", { name: "Copy path /home/u/simulators" })); });
        expect(clip.copyText).toHaveBeenCalledWith("/home/u/simulators");
        expect(toasts.success).toHaveBeenCalledWith("Path copied");
    });
    it("a failed copy says so", async () => {
        clip.copyText.mockResolvedValue("This window has no clipboard access.");
        await show();
        open(screen.getAllByTestId("disk-scan-category")[0]);
        await act(async () => { fireEvent.click(screen.getAllByRole("button", { name: /^Copy path/ })[0]); });
        expect(toasts.error).toHaveBeenCalledWith("Could not copy. Select the text and copy it yourself.");
    });
    it("a copyable command appears only where the tool recreates the data, and simulators have no Copy", async () => {
        await show();
        const sims = screen.getAllByTestId("disk-scan-category")[0];
        open(sims);
        expect(within(sims).getByText("How to clean up")).toBeTruthy();
        expect(within(sims).getByText(/with the apps and data inside it/)).toBeTruthy();
        expect(within(sims).queryByRole("button", { name: /Copy command/ })).toBeNull();
        const caches = screen.getAllByTestId("disk-scan-category")[1];
        open(caches);
        await act(async () => { fireEvent.click(within(caches).getByRole("button", { name: "Copy command brew cleanup" })); });
        expect(clip.copyText).toHaveBeenCalledWith("brew cleanup");
        expect(screen.getAllByText(/Headstate does not remove files or run these commands/)).toHaveLength(1);
    });
    it("shows the standing sentence once", async () => {
        await show();
        expect(screen.getAllByText(/Sizes are the space each folder occupies/)).toHaveLength(1);
    });
});

describe("home scan: not measured, managed, reconciliation", () => {
    it("lists not-measured items with reasons and no sizes, open when completeness is affected", async () => {
        api.homeResult.mockResolvedValue(read({ scan: scan({ measured_complete: false, not_measured: [
            { path: "/home/u/Desktop", kind: "protected", reason: "macOS protects this folder; Headstate does not open it.", affects_completeness: false },
            { path: "/home/u/locked", kind: "denied", reason: "Permission denied.", affects_completeness: true },
        ] }) }));
        await show();
        const group = screen.getByTestId("disk-scan-not-measured");
        expect(header(group).getAttribute("aria-expanded")).toBe("true");
        expect(within(group).getByText("~/locked")).toBeTruthy();
        expect(within(group).getByText(/Permission denied\./)).toBeTruthy();
        fireEvent.click(within(group).getByRole("button", { name: "1 more that does not change the totals" }));
        expect(within(group).getByText("~/Desktop")).toBeTruthy();
        expect(within(group).getByText(/macOS protects this folder/)).toBeTruthy();
        expect(group.textContent).not.toMatch(/\d+\.\d GiB/);
    });
    it("names the opt-in as the next step for protected folders when it is off", async () => {
        api.homeResult.mockResolvedValue(read({ scan: scan({ not_measured: [{ path: "/home/u/Documents", kind: "protected", reason: "macOS protects this folder; Headstate does not open it.", affects_completeness: false }] }) }));
        await show();
        open(screen.getByTestId("disk-scan-not-measured"));
        expect(screen.getByText(/Turn on 'Include Desktop, Documents, Downloads and iCloud Drive' and scan again\./)).toBeTruthy();
    });
    it("groups what Headstate already handles, unranked, with links that honour hidden views", async () => {
        const managed = [
            { kind: "docker-vm", label: "Docker Desktop VM disk", paths: ["/x"], source: "home" as const, allocated: b(30), complete: true, view: "docker", reason: null },
            { kind: "inventory", label: "/home/u/repos", paths: ["/home/u/repos"], source: "inventory" as const, allocated: b(8), complete: true, view: "worktrees", reason: null },
        ];
        api.homeResult.mockResolvedValue(read({ scan: scan({ managed: [managed[0]] }), managed_inventory: [managed[1]] }));
        prefs.hidden = ["docker"];
        await show();
        const group = screen.getByTestId("disk-scan-managed");
        expect(group.textContent).toContain("Already handled by Headstate");
        open(group);
        expect(within(group).getByText("Hidden in your view settings")).toBeTruthy();
        await act(async () => { fireEvent.click(within(group).getByRole("button", { name: /Worktrees/ })); });
        expect(useFilters.getState().view).toBe("worktrees");
        expect(screen.queryAllByTestId("disk-scan-category").some(r => r.textContent?.includes("Docker"))).toBe(false);
    });
    it("shows the combined unexplained figure with both times and the drift, never clamped", async () => {
        api.homeResult.mockResolvedValue(read({ reconciliation: { volume_used: b(200), used_at: 1700000100, inventory_observation_id: "o", inventory_finished_at: 1700000000, inventory_measured: b(100), drift: b(1), unexplained: b(-3), includes_unmeasured: true, note: "Measured allocation exceeds reported usage. Includes folders that were not measured (listed below)." } }));
        await show();
        const line = screen.getByTestId("disk-scan-reconciliation");
        expect(line.textContent).toContain("3.0 GiB over reported usage");
        expect(line.textContent).toContain("Disk usage changed by 1.0 GiB between the two scans");
        expect(line.textContent).toContain("Disk usage inventory");
        const at = (stamp: number) => new Date(stamp * 1000).toLocaleString();
        expect(line.textContent).toContain(`Disk usage inventory ${at(1700000000)}`);
        expect(card().textContent).toContain(`Scanned ${at(1700000100)}`);
        expect(card().textContent?.split(at(1700000100))).toHaveLength(2);
        // The note carries it, so the card does not say it a second time.
        expect(card().textContent?.split("Includes folders that were not measured")).toHaveLength(2);
        about();
        expect(screen.getAllByTestId("disk-scan-reconciliation")).toHaveLength(1);
    });
    it("shows only the reason when the figures cannot be combined", async () => {
        api.homeResult.mockResolvedValue(read({ reconciliation: { volume_used: b(200), used_at: 1, inventory_observation_id: null, inventory_finished_at: null, inventory_measured: null, drift: null, unexplained: null, includes_unmeasured: true, note: "The disk usage inventory was taken with different folders; rescan it to combine totals." } }));
        await show();
        expect(screen.queryByTestId("disk-scan-reconciliation")).toBeNull();
        about();
        expect(screen.getByTestId("disk-scan-reconciliation").textContent).toContain("different folders");
        expect(card().textContent).not.toContain("Includes folders that were not measured");
        expect(screen.getByTestId("disk-scan-reconciliation").textContent).not.toContain("unexplained");
    });
    it("shows the vanished line from 100 items and not at 99", async () => {
        api.homeResult.mockResolvedValue(read({ scan: scan({ vanished: 99 }) }));
        await show();
        expect(screen.queryByText(/were removed while the scan ran/)).toBeNull();
        cleanup();
        api.homeResult.mockResolvedValue(read({ scan: scan({ vanished: 100 }) }));
        await show();
        expect(screen.getByText("100 items were removed while the scan ran.")).toBeTruthy();
    });
});

describe("home scan: the macOS opt-in", () => {
    it("shows the checkbox with the consent sentence, and sends the consent version", async () => {
        await show();
        const box = screen.getByRole("checkbox", { name: "Include Desktop, Documents, Downloads and iCloud Drive" }) as HTMLInputElement;
        expect(box.checked).toBe(false);
        expect(screen.getByText(PROTECTED_CONSENT_SENTENCE, { exact: false })).toBeTruthy();
        await act(async () => { fireEvent.click(box); });
        expect(api.saveHomeSettings).toHaveBeenCalledWith({ protected_consent: PROTECTED_CONSENT_VERSION });
        await act(async () => { fireEvent.click(box); });
        expect(api.saveHomeSettings).toHaveBeenLastCalledWith({ protected_consent: 0 });
    });
    it("is checked only when the stored consent is the current version", async () => {
        api.homeCapabilities.mockResolvedValue(caps({ settings: { protected_consent: PROTECTED_CONSENT_VERSION } }));
        await show();
        expect((screen.getByRole("checkbox") as HTMLInputElement).checked).toBe(true);
        cleanup();
        api.homeCapabilities.mockResolvedValue(caps({ settings: { protected_consent: PROTECTED_CONSENT_VERSION + 1 } }));
        await show();
        expect((screen.getByRole("checkbox") as HTMLInputElement).checked).toBe(false);
    });
    it("is disabled while a scan runs and absent where it is not available", async () => {
        api.homeStatus.mockResolvedValue(status({ running: true, run_id: "r" }));
        await show();
        expect((screen.getByRole("checkbox") as HTMLInputElement).disabled).toBe(true);
        cleanup();
        api.homeStatus.mockResolvedValue(status());
        api.homeCapabilities.mockResolvedValue(caps({ opt_in_available: false, platform: "linux" }));
        await show();
        expect(screen.queryByRole("checkbox")).toBeNull();
    });
    it("a refused consent is shown, and the box is not left checked", async () => {
        api.saveHomeSettings.mockRejectedValue(new Error("Protected folders cannot be included in this version."));
        await show();
        await act(async () => { fireEvent.click(screen.getByRole("checkbox")); });
        expect(screen.getByRole("alert").textContent).toContain("Protected folders cannot be included");
        expect((screen.getByRole("checkbox") as HTMLInputElement).checked).toBe(false);
    });
});

describe("home scan: the phone", () => {
    it("is read-only: no start, cancel, reveal or opt-in, and says where to scan", async () => {
        target.mobile = true;
        await show();
        expect(screen.queryByRole("button", { name: /Scan home folder|Scan again|Cancel scan|Continue scan/ })).toBeNull();
        expect(screen.queryByRole("button", { name: /^Reveal/ })).toBeNull();
        expect(screen.queryByRole("checkbox")).toBeNull();
        expect(screen.getByText("Start or stop the home scan on the desktop.")).toBeTruthy();
        expect(screen.getAllByTestId("disk-scan-category").length).toBe(2);
        open(screen.getAllByTestId("disk-scan-category")[0]);
        expect(screen.queryByRole("button", { name: /^Reveal/ })).toBeNull();
        expect(screen.getByRole("button", { name: /^Copy path/ })).toBeTruthy();
        expect(api.homeCapabilities).not.toHaveBeenCalled();
    });
    it("shows why it could not read the last scan, not 'no scan yet'", async () => {
        target.mobile = true;
        api.homeResult.mockRejectedValue(new Error("paired desktop is offline"));
        await show();
        expect(screen.getByRole("alert").textContent).toContain("Could not read the last scan from your desktop: paired desktop is offline");
        expect(screen.queryByText("No home scan yet.")).toBeNull();
    });
});

describe("home scan: starting", () => {
    it("starts only when asked, then shows the run", async () => {
        api.homeResult.mockResolvedValue(read({ scan: null }));
        api.startHomeScan.mockResolvedValue(status({ running: true, run_id: "r9" }));
        api.homeStatus.mockResolvedValueOnce(status()).mockResolvedValue(status({ running: true, run_id: "r9" }));
        await show();
        await act(async () => { fireEvent.click(screen.getByRole("button", { name: "Scan home folder" })); });
        expect(api.startHomeScan).toHaveBeenCalledTimes(1);
        expect(screen.getByRole("button", { name: "Cancel scan" })).toBeTruthy();
    });
});

describe("home scan: what is said while it runs", () => {
    it("does not say the scan did not finish, or when it was 'scanned', while it is still running", async () => {
        api.homeStatus.mockResolvedValue(status({ running: true, run_id: "r", visited: 5000, found: b(9) }));
        api.homeResult.mockResolvedValue(read({ scan: scan({ id: "r", status: "partial", measured_complete: false, finished_at: 1700000999 }) }));
        await show();
        expect(screen.getByText("Developer caches")).toBeTruthy();
        expect(screen.queryByText(/did not finish/)).toBeNull();
        expect(screen.queryByText(/Scanned /)).toBeNull();
        expect(screen.queryByText(/measured\. \d+ folders? not measured/)).toBeNull();
        expect(screen.getByTestId("disk-scan-progress")).toBeTruthy();
    });
    describe("a scan that stops moving while the macOS prompt is up", () => {
        const waiting = () => screen.queryByTestId("disk-scan-waiting");
        const tick = async (times: number, visited: (i: number) => number, phase = "walking") => {
            for (let i = 1; i <= times; i++) {
                api.homeStatus.mockResolvedValue(status({ running: true, run_id: "r1", phase, visited: visited(i) }));
                await act(async () => { await vi.advanceTimersByTimeAsync(1000); });
            }
        };
        const start = async (consent: number) => {
            api.homeCapabilities.mockResolvedValue(caps({ settings: { protected_consent: consent } }));
            api.homeStatus.mockResolvedValue(status({ running: true, run_id: "r1", visited: 100 }));
            await show();
        };
        it("says it may be waiting for a macOS prompt after several seconds with no progress, when opted in", async () => {
            vi.useFakeTimers();
            try {
                await start(PROTECTED_CONSENT_VERSION);
                await tick(3, () => 100);
                expect(waiting()).toBeNull();
                await tick(4, () => 100);
                expect(waiting()?.textContent).toContain("macOS is asking for permission");
            } finally { vi.useRealTimers(); }
        });
        it("is not shown while the scan is queued behind other scans, because the walker is not what is stuck", async () => {
            vi.useFakeTimers();
            try {
                await start(PROTECTED_CONSENT_VERSION);
                await tick(8, () => 100, "queued");
                expect(waiting()).toBeNull();
                await tick(8, () => 100, "walking");
                expect(waiting()).not.toBeNull();
                await tick(1, () => 100, "queued");
                expect(waiting()).toBeNull();
            } finally { vi.useRealTimers(); }
        });
        it("goes away when the count moves again", async () => {
            vi.useFakeTimers();
            try {
                await start(PROTECTED_CONSENT_VERSION);
                await tick(7, () => 100);
                expect(waiting()).not.toBeNull();
                await tick(1, () => 101);
                expect(waiting()).toBeNull();
            } finally { vi.useRealTimers(); }
        });
        it("is not shown while the count keeps moving", async () => {
            vi.useFakeTimers();
            try {
                await start(PROTECTED_CONSENT_VERSION);
                await tick(8, (i) => 100 + i);
                expect(waiting()).toBeNull();
            } finally { vi.useRealTimers(); }
        });
        it("is shown on macOS with the opt-in off too, since any macOS prompt can pause the walk", async () => {
            vi.useFakeTimers();
            try {
                await start(0);
                await tick(8, () => 100);
                expect(waiting()).not.toBeNull();
            } finally { vi.useRealTimers(); }
        });
        it("is not shown on a platform with no macOS prompts", async () => {
            vi.useFakeTimers();
            try {
                api.homeCapabilities.mockResolvedValue(caps({ platform: "linux", opt_in_available: false }));
                api.homeStatus.mockResolvedValue(status({ running: true, run_id: "r1", visited: 100 }));
                await show();
                await tick(8, () => 100);
                expect(waiting()).toBeNull();
            } finally { vi.useRealTimers(); }
        });
    });
    it("announces progress coarsely, and the announcement changes as the count grows", async () => {
        api.homeStatus.mockResolvedValue(status({ running: true, run_id: "r", visited: 250000 }));
        await show();
        const sr = () => screen.getByTestId("disk-scan-progress").querySelector(".sr-only")?.textContent;
        expect(sr()).toBe("Still scanning: 200,000 entries checked.");
        cleanup();
        api.homeStatus.mockResolvedValue(status({ running: true, run_id: "r", visited: 1250000 }));
        await show();
        expect(sr()).toBe("Still scanning: 1,200,000 entries checked.");
        cleanup();
        api.homeStatus.mockResolvedValue(status({ running: true, run_id: "r", visited: 900 }));
        await show();
        expect(sr()).toBe("Scanning your home folder.");
    });
});

describe("home scan: Scan again is not Continue", () => {
    it("Scan again starts a fresh scan and Continue resumes", async () => {
        api.homeResult.mockResolvedValue(read({ scan: scan({ status: "paused", stop_reason: "time-budget", measured_complete: false }) }));
        api.homeStatus.mockResolvedValue(status({ resumable: true }));
        api.startHomeScan.mockResolvedValue(status({ running: true, run_id: "n" }));
        await show();
        await act(async () => { fireEvent.click(screen.getByRole("button", { name: "Continue scan" })); });
        expect(api.startHomeScan).toHaveBeenLastCalledWith(false);
        cleanup();
        api.homeStatus.mockResolvedValue(status({ resumable: true }));
        await show();
        await act(async () => { fireEvent.click(screen.getByRole("button", { name: "Scan again" })); });
        expect(api.startHomeScan).toHaveBeenLastCalledWith(true);
    });
});

describe("home scan: each failure says what failed", () => {
    it("a status read that fails is not 'could not start', and neither is it on the phone", async () => {
        api.homeStatus.mockRejectedValue(new Error("status unreachable"));
        await show();
        expect(screen.getByRole("alert").textContent).toContain("Could not read the scan status: status unreachable");
        expect(screen.queryByText(/could not start/)).toBeNull();
        cleanup();
        target.mobile = true;
        api.homeResult.mockRejectedValue(new Error("desktop offline"));
        api.homeStatus.mockRejectedValue(new Error("desktop offline"));
        await show();
        expect(screen.queryByText(/could not start/)).toBeNull();
        expect(screen.getAllByRole("alert").map(a => a.textContent).join(" ")).toContain("Could not read the scan status from your desktop: desktop offline");
        expect(screen.getAllByRole("alert").map(a => a.textContent).join(" ")).toContain("Could not read the last scan from your desktop: desktop offline");
    });
    it("a cancel that fails says it could not cancel", async () => {
        api.homeStatus.mockResolvedValue(status({ running: true, run_id: "r1" }));
        api.cancelHomeScan.mockRejectedValue(new Error("That scan is no longer current."));
        await show();
        await act(async () => { fireEvent.click(screen.getByRole("button", { name: "Cancel scan" })); });
        expect(screen.getByRole("alert").textContent).toContain("Could not cancel the scan: That scan is no longer current.");
        expect(screen.queryByText(/could not start/)).toBeNull();
    });
});

describe("home scan: counts are qualified", () => {
    it("shows item counts and says when a category lists only some of its folders", async () => {
        const many = category({ id: "developer-caches", name: "Developer caches", safety: "rebuildable", paths_total: 30, paths: Array.from({ length: 25 }, (_, i) => ({ path: `/home/u/c${i}`, allocated: b(1), state: "complete" as const, items: 7, modified: null, shares_hard_links: false, rest_of_folder: false })) });
        api.homeResult.mockResolvedValue(read({ scan: scan({ categories: [many] }) }));
        await show();
        open(screen.getByTestId("disk-scan-category"));
        expect(screen.getByText("25 of 30 folders shown")).toBeTruthy();
        expect(screen.getAllByText(/7 items/).length).toBeGreaterThan(0);
    });
    it("says '1 folder was not measured', and never '0 folders'", async () => {
        const none = { rows: [], over_threshold: 0, over_threshold_exact: true, rest: "0" };
        api.homeResult.mockResolvedValue(read({ scan: scan({ categories: [], other_folders: none, large_files: none, measured: b(2), measured_complete: false, not_measured: [{ path: "/x", kind: "denied", reason: "Permission denied.", affects_completeness: true }] }) }));
        await show();
        expect(screen.getByText(/At least this much is true; 1 folder was not measured\./)).toBeTruthy();
        cleanup();
        api.homeResult.mockResolvedValue(read({ scan: scan({ categories: [], other_folders: none, large_files: none, measured: b(2), measured_complete: false, not_measured: [] }) }));
        await show();
        expect(screen.queryByText(/0 folders/)).toBeNull();
    });
    it("keeps tool names as written when it says what a command removes", async () => {
        await show();
        const caches = screen.getAllByTestId("disk-scan-category")[1];
        open(caches);
        expect(within(caches).getByText(/Homebrew/)).toBeTruthy();
    });
});

describe("home scan: a partial run beside the last complete scan", () => {
    it("shows the cancelled run as current, labelled 'at least', with the last complete scan's date", async () => {
        api.homeResult.mockResolvedValue(read({ scan: scan({ status: "canceled", stop_reason: "canceled", measured_complete: false }), last_complete_at: 1700000000 }));
        await show();
        expect(screen.getByText("Scan cancelled. Showing what was measured.")).toBeTruthy();
        expect(screen.getByText(/At least 60\.0 GiB measured/)).toBeTruthy();
        expect(screen.getByText(`Last complete scan: ${new Date(1700000000 * 1000).toLocaleString()}.`)).toBeTruthy();
    });
    it("says nothing about an earlier scan when the shown one is complete or none exists", async () => {
        await show();
        expect(screen.queryByText(/Last complete scan/)).toBeNull();
        cleanup();
        api.homeResult.mockResolvedValue(read({ scan: scan({ status: "canceled", measured_complete: false }), last_complete_at: null }));
        await show();
        expect(screen.queryByText(/Last complete scan/)).toBeNull();
    });
});

describe("home scan: Try again and stale errors", () => {
    it("Try again with no saved scan starts a fresh run too", async () => {
        api.homeStatus.mockResolvedValue(status({ error: "disk unreadable", error_kind: "failed" }));
        api.homeResult.mockResolvedValue(read({ scan: null }));
        api.startHomeScan.mockResolvedValue(status({ running: true, run_id: "n" }));
        await show();
        await act(async () => { fireEvent.click(screen.getByRole("button", { name: "Try again" })); });
        expect(api.startHomeScan).toHaveBeenLastCalledWith(true);
    });
    it("a failed cancel is not still on screen after the next scan starts", async () => {
        api.homeStatus.mockResolvedValueOnce(status({ running: true, run_id: "r1" })).mockResolvedValue(status());
        api.cancelHomeScan.mockRejectedValue(new Error("That scan is no longer current."));
        api.startHomeScan.mockResolvedValue(status({ running: true, run_id: "r2" }));
        vi.useFakeTimers();
        try {
            await show();
            await act(async () => { fireEvent.click(screen.getByRole("button", { name: "Cancel scan" })); });
            expect(screen.getByRole("alert").textContent).toContain("Could not cancel the scan");
            await act(async () => { await vi.advanceTimersByTimeAsync(1000); });
            api.homeStatus.mockResolvedValue(status({ running: true, run_id: "r2" }));
            await act(async () => { fireEvent.click(screen.getByRole("button", { name: "Scan again" })); });
            expect(screen.queryByText(/Could not cancel the scan/)).toBeNull();
        } finally { vi.useRealTimers(); }
    });
});

describe("home scan: nothing measured goes missing", () => {
    const line = () => screen.getByTestId("disk-scan-not-listed").textContent;
    const ranked = (rest: string) => ({ ...scan().other_folders, rest });
    it("always shows the space no list holds, including rows that fell off a capped list", async () => {
        api.homeResult.mockResolvedValue(read({ scan: scan({ below_threshold: b(270) }) }));
        await show();
        expect(line()).toBe("270.0 GiB in folders and files not listed above.");
        cleanup();
        api.homeResult.mockResolvedValue(read({ scan: scan({ below_threshold: b(2), other_folders: ranked(b(3)), large_files: { ...scan().large_files, rest: b(4) } }) }));
        await show();
        expect(line()).toBe("9.0 GiB in folders and files not listed above.");
        cleanup();
        api.homeResult.mockResolvedValue(read());
        await show();
        expect(line()).toBe("0.0 GiB in folders and files not listed above.");
    });
    it("does not round a small amount down to nothing, and says 'at least' when the scan is incomplete", async () => {
        api.homeResult.mockResolvedValue(read({ scan: scan({ below_threshold: "40" }) }));
        await show();
        expect(line()).toBe("Less than 0.1 GiB in folders and files not listed above.");
        cleanup();
        api.homeResult.mockResolvedValue(read({ scan: scan({ below_threshold: b(2), measured_complete: false }) }));
        await show();
        expect(line()).toBe("At least 2.0 GiB in folders and files not listed above.");
        cleanup();
        api.homeResult.mockResolvedValue(read({ scan: scan({ below_threshold: "40", measured_complete: false }) }));
        await show();
        expect(line()).toBe("At least 40 bytes in folders and files not listed above.");
    });
    const summary = () => screen.getByTestId("disk-scan-summary").textContent;
    it("says beside the summary how much is in no row, and agrees with the line under the lists", async () => {
        for (const [over, top, bottom] of [
            [{ below_threshold: b(2), large_files: { ...scan().large_files, rest: b(1) } }, "Scan finished. 60.0 GiB measured; 3.0 GiB not listed in any row.", "3.0 GiB in"],
            [{ below_threshold: b(2), measured_complete: false }, "Scan finished. At least 60.0 GiB measured; at least 2.0 GiB not listed in any row.", "At least 2.0 GiB in"],
            [{ below_threshold: "40" }, "Scan finished. 60.0 GiB measured; less than 0.1 GiB not listed in any row.", "Less than 0.1 GiB in"],
            [{ below_threshold: "0" }, "Scan finished. 60.0 GiB measured.", "0.0 GiB in"],
            [{ below_threshold: b(2), status: "canceled" as const, measured_complete: false }, "At least 60.0 GiB measured; at least 2.0 GiB not listed in any row.", "At least 2.0 GiB in"],
        ] as const) {
            api.homeResult.mockResolvedValue(read({ scan: scan(over) }));
            await show();
            expect(summary()).toBe(top);
            expect(line()).toContain(bottom);
            cleanup();
        }
    });
    it("keeps the count of folders not measured after it", async () => {
        const denied = { path: "/home/u/l", kind: "denied", reason: "Permission denied.", affects_completeness: true };
        api.homeResult.mockResolvedValue(read({ scan: scan({ below_threshold: b(2), measured_complete: false, not_measured: [denied] }) }));
        await show();
        expect(summary()).toBe("Scan finished. At least 60.0 GiB measured; at least 2.0 GiB not listed in any row; 1 folder not measured.");
    });
    it("says nothing about it when the result does not carry the figure", async () => {
        for (const over of [{ below_threshold: undefined }, { other_folders: { ...scan().other_folders, rest: undefined } }]) {
            api.homeResult.mockResolvedValue(read({ scan: { ...scan(), ...over } as unknown as HomeScan }));
            await show();
            expect(summary()).toBe("Scan finished. 60.0 GiB measured.");
            expect(screen.queryByTestId("disk-scan-not-listed")).toBeNull();
            cleanup();
        }
    });
    it("a filter left on across a scan still shows the total, and says at the top what it hides", async () => {
        vi.useFakeTimers();
        try {
            const rest = { path: "/home/u/Movies", allocated: b(88), state: "complete" as const, items: 0, modified: null, shares_hard_links: false, rest_of_folder: true };
            const result = read({ scan: scan({ below_threshold: b(3), other_folders: { rows: [rest], over_threshold: 1, over_threshold_exact: true, rest: "0" } }) });
            api.homeResult.mockResolvedValue(result);
            await show();
            fireEvent.click(screen.getByTestId("disk-scan-filter-rebuildable"));
            api.startHomeScan.mockResolvedValue(status({ running: true, run_id: "r1" }));
            await act(async () => { fireEvent.click(screen.getByTestId("disk-scan-start")); });
            await act(async () => { await vi.advanceTimersByTimeAsync(1100); });
            expect(summary()).toContain("3.0 GiB not listed in any row");
            const note = screen.getByTestId("disk-scan-filter-note");
            expect(note.textContent).toBe("Folders (1) and Files (1) are hidden: they are not rebuildable by name.");
            const list = screen.getByRole("list", { name: "Disk space, largest first" });
            expect(note.compareDocumentPosition(list) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
            fireEvent.click(screen.getByTestId("disk-scan-filter-all"));
            expect(screen.getByTestId("disk-scan-folder").textContent).toContain("~/Movies Rest of this folder");
            expect(screen.queryByTestId("disk-scan-filter-note")).toBeNull();
        } finally { vi.useRealTimers(); }
    });
    it("is not shown while the filter hides the lists it refers to", async () => {
        await show();
        fireEvent.click(screen.getByTestId("disk-scan-filter-rebuildable"));
        expect(screen.queryByTestId("disk-scan-not-listed")).toBeNull();
    });
    it("shows on the phone too", async () => {
        target.mobile = true;
        api.homeResult.mockResolvedValue(read({ scan: scan({ below_threshold: b(270) }) }));
        await show();
        expect(line()).toContain("270.0 GiB");
    });
    it("names a remainder row as the rest of its folder and still copies the plain path", async () => {
        const row = { path: "/home/u/Movies", allocated: b(88), state: "complete" as const, items: 0, modified: null, shares_hard_links: false, rest_of_folder: true };
        api.homeResult.mockResolvedValue(read({ scan: scan({ other_folders: { rows: [row], over_threshold: 1, over_threshold_exact: true, rest: "0" } }) }));
        await show();
        const folder = open(screen.getByTestId("disk-scan-folder"));
        const group = within(folder);
        expect(group.getByText("~/Movies")).toBeTruthy();
        expect(group.getByText(/^Rest of this folder · /)).toBeTruthy();
        await act(async () => { fireEvent.click(group.getByRole("button", { name: "Copy path /home/u/Movies" })); });
        expect(clip.copyText).toHaveBeenCalledWith("/home/u/Movies");
    });
});

describe("home scan: how many folders were not measured", () => {
    const denied = (i: number) => ({ path: `/home/u/l${i}`, kind: "denied", reason: "Permission denied.", affects_completeness: true });
    it("uses the true count, not the length of the capped list", async () => {
        api.homeResult.mockResolvedValue(read({ scan: scan({ measured_complete: false, not_measured: [denied(1), denied(2)], not_measured_total: 5003, not_measured_incomplete: 5000 }) }));
        await show();
        expect(card().textContent).toContain("5000 folders not measured");
        expect(screen.getByTestId("disk-scan-not-measured").textContent).toContain("Not measured (2 of 5003 listed)");
    });
    it("counts the list for a result saved before the count was kept", async () => {
        api.homeResult.mockResolvedValue(read({ scan: scan({ measured_complete: false, not_measured: [denied(1), denied(2)] }) }));
        await show();
        expect(card().textContent).toContain("2 folders not measured");
        expect(screen.getByTestId("disk-scan-not-measured").textContent).toContain("Not measured (2)");
    });
    it("says 'at least' when that older list was cut at its limit", async () => {
        const list = [...Array.from({ length: 999 }, (_, i) => denied(i)), { path: "", kind: "limit", reason: "More than 999 folders were not measured; the rest are not listed.", affects_completeness: true }];
        api.homeResult.mockResolvedValue(read({ scan: scan({ measured_complete: false, not_measured: list }) }));
        await show();
        expect(card().textContent).toContain("at least 999 folders not measured");
        expect(screen.getByTestId("disk-scan-not-measured").textContent).toContain("Not measured (at least 999)");
    });
});

describe("home scan: a status read that fails while it runs", () => {
    it("is tried again, so the result still arrives", async () => {
        vi.useFakeTimers();
        try {
            api.homeStatus
                .mockResolvedValueOnce(status({ running: true, run_id: "r1" }))
                .mockRejectedValueOnce(new Error("relay dropped"))
                .mockResolvedValue(status());
            await show();
            const loads = api.homeResult.mock.calls.length;
            await act(async () => { await vi.advanceTimersByTimeAsync(1000); });
            expect(card().textContent).toContain("relay dropped");
            expect(api.homeStatus).toHaveBeenCalledTimes(2);
            await act(async () => { await vi.advanceTimersByTimeAsync(2000); });
            expect(api.homeStatus).toHaveBeenCalledTimes(2);
            await act(async () => { await vi.advanceTimersByTimeAsync(3000); });
            expect(api.homeStatus).toHaveBeenCalledTimes(3);
            expect(screen.queryByTestId("disk-scan-progress")).toBeNull();
            expect(card().textContent).not.toContain("relay dropped");
            expect(api.homeResult.mock.calls.length).toBeGreaterThan(loads);
        } finally { vi.useRealTimers(); }
    });
});

describe("home scan: one ranked list", () => {
    const row = (path: string, allocated: string | null, state: "complete" | "partial" | "measuring" = "complete") =>
        ({ path, allocated, state, items: 0, modified: null, shares_hard_links: false, rest_of_folder: false });
    const list = (...rows: ReturnType<typeof row>[]) => ({ rows, over_threshold: rows.length, over_threshold_exact: true, rest: "0" });
    const items = () => [...screen.getByTestId("disk-scan-list").children] as HTMLElement[];
    const names = () => items().map(li => li.querySelector(".font-medium")?.textContent);
    const sizes = () => items().map(li => header(li).querySelector(".font-semibold")?.textContent);
    const chip = (id: string) => screen.getByTestId(`disk-scan-filter-${id}`);
    const show30 = async (over: Partial<HomeScan> = {}) => {
        const folders = Array.from({ length: 30 }, (_, i) => row(`/home/u/d${String(i).padStart(2, "0")}`, b(60 - i)));
        api.homeResult.mockResolvedValue(read({ scan: scan({ categories: [], other_folders: list(...folders), large_files: list(), below_threshold: b(2), ...over }) }));
        await show();
    };

    it("orders categories, folders and files together: by number, then by name, with an undecided size last", async () => {
        api.homeResult.mockResolvedValue(read({ scan: scan({
            categories: [category({ id: "none", name: "Undecided", allocated: null, state: "partial" }), category({ id: "zed", name: "Zed", allocated: b(9) }), category({ id: "part", name: "Part", allocated: b(12), state: "partial" })],
            other_folders: list(row("/home/u/big", b(100)), row("/home/u/a", b(9))),
            large_files: list(row("/home/u/movies/film.mov", b(11))),
        }) }));
        await show();
        expect(names()).toEqual(["~/big", "Part", "film.mov", "~/a", "Zed", "Undecided"]);
        expect(sizes()).toEqual(["100.0 GiB", "At least 12.0 GiB", "11.0 GiB", "9.0 GiB", "9.0 GiB", "Not measured"]);
        expect(items().map(li => header(li).querySelector("[aria-hidden].w-6")?.textContent)).toEqual(["1", "2", "3", "4", "5", "6"]);
        expect(within(items()[1]).getByText(/Partly measured/)).toBeTruthy();
        expect(within(items()[2]).getByText(/^File in ~\/movies · /)).toBeTruthy();
        expect(items()[0].textContent).not.toContain("Measured in full");
    });
    it("counts what each chip shows, shows it, and says so after a change only", async () => {
        await show();
        const spoken = () => screen.getByTestId("disk-scan-filter-status").textContent;
        expect(["all", "categories", "folders", "files", "rebuildable"].map(id => chip(id).textContent)).toEqual(["All 4", "Categories 2", "Folders 1", "Files 1", "Rebuildable 1"]);
        expect(chip("all").getAttribute("aria-pressed")).toBe("true");
        expect(spoken()).toBe("");
        for (const [id, count] of [["categories", 2], ["folders", 1], ["files", 1], ["rebuildable", 1], ["all", 4]] as const) {
            chip(id).focus();
            fireEvent.click(chip(id));
            expect(items()).toHaveLength(count);
            expect(spoken()).toBe(`Showing ${count} ${count === 1 ? "row" : "rows"}.`);
            expect(document.activeElement).toBe(chip(id));
            expect(screen.getByRole("group", { name: "Show" }).querySelectorAll("[aria-pressed='true']")).toHaveLength(1);
        }
    });
    it("a chip with nothing under it stays, and says what is not there", async () => {
        api.homeResult.mockResolvedValue(read({ scan: scan({ other_folders: list(), large_files: list() }) }));
        await show();
        fireEvent.click(chip("folders"));
        expect(screen.getByText("No folder over 1 GiB is listed.")).toBeTruthy();
        fireEvent.click(chip("files"));
        expect(chip("files").textContent).toBe("Files 0");
        expect(screen.getByText("No file over 1 GiB is listed.")).toBeTruthy();
    });
    it("shows the largest 20 first, and never calls a hidden row unlisted", async () => {
        await show30();
        const unlisted = () => screen.getByTestId("disk-scan-not-listed").textContent;
        expect(items()).toHaveLength(20);
        expect(unlisted()).toBe("2.0 GiB in folders and files not listed in any row.");
        fireEvent.click(chip("folders"));
        expect(screen.getByTestId("disk-scan-filter-status").textContent).toBe("Showing 20 of 30 rows.");
        fireEvent.click(screen.getByRole("button", { name: "Show all 30" }));
        expect(items()).toHaveLength(30);
        expect(unlisted()).toBe("2.0 GiB in folders and files not listed above.");
        fireEvent.click(screen.getByRole("button", { name: "Show the largest 20" }));
        expect(items()).toHaveLength(20);
    });
    it("a chip that hides rows does not call them unlisted either", async () => {
        api.homeResult.mockResolvedValue(read({ scan: scan({ below_threshold: b(2) }) }));
        await show();
        fireEvent.click(chip("folders"));
        expect(screen.getByTestId("disk-scan-not-listed").textContent).toBe("2.0 GiB in folders and files not listed in any row.");
    });
    it("a rest-of-folder row is in the first 20 when it is large enough, and under Show all when not", async () => {
        const rest = (size: number) => ({ ...row("/home/u/Library", b(size)), rest_of_folder: true });
        const files = list(...Array.from({ length: 25 }, (_, i) => row(`/home/u/f${i}`, b(50 - i))));
        api.homeResult.mockResolvedValue(read({ scan: scan({ categories: [], other_folders: list(rest(45)), large_files: files }) }));
        await show();
        expect(screen.getByText(/^Rest of this folder/)).toBeTruthy();
        cleanup();
        api.homeResult.mockResolvedValue(read({ scan: scan({ categories: [], other_folders: list(rest(1)), large_files: files }) }));
        await show();
        expect(screen.queryByText(/^Rest of this folder/)).toBeNull();
        fireEvent.click(screen.getByRole("button", { name: "Show all 26" }));
        expect(screen.getByText(/^Rest of this folder/)).toBeTruthy();
    });
    it("every collapsible is a native button that says its state, and none is a bare triangle", async () => {
        api.homeResult.mockResolvedValue(read({ scan: scan({ not_measured: [{ path: "/home/u/x", kind: "protected", reason: "r", affects_completeness: false }] }), managed_inventory: [{ kind: "inventory", label: "/home/u/repos", paths: [], source: "inventory", allocated: b(8), complete: true, view: "worktrees", reason: null }] }));
        await show();
        expect(card().querySelector("details, summary")).toBeNull();
        const all = [...items(), ...["managed", "not-measured", "about"].map(id => screen.getByTestId(`disk-scan-${id}`))];
        expect(all).toHaveLength(7);
        for (const el of all) {
            const before = el.textContent?.length ?? 0;
            // A native button: Enter, Space and focus come from the browser.
            expect(header(el).tagName).toBe("BUTTON");
            expect(header(el).tabIndex).toBe(0);
            expect(header(el).querySelector("svg[aria-hidden='true']")).toBeTruthy();
            expect(header(el).hasAttribute("aria-label")).toBe(false);
            expect(header(el).getAttribute("aria-expanded")).toBe("false");
            header(el).focus();
            open(el);
            expect(header(el).getAttribute("aria-expanded")).toBe("true");
            expect(document.activeElement).toBe(header(el));
            expect(el.textContent?.length).toBeGreaterThan(before);
            expect(header(el).querySelector("button")).toBeNull();
            open(el);
            expect(header(el).getAttribute("aria-expanded")).toBe("false");
            expect(el.textContent?.length).toBe(before);
        }
    });
    it("a row stays open when a running scan puts it in another place", async () => {
        vi.useFakeTimers();
        try {
            const at = (x: number, y: number) => read({ scan: scan({ status: "partial", measured_complete: false, categories: [], large_files: list(), other_folders: list(row("/home/u/x", b(x)), row("/home/u/y", b(y))) }) });
            api.homeStatus.mockResolvedValue(status({ running: true, run_id: "r" }));
            api.homeResult.mockResolvedValue(at(5, 3));
            await show();
            open(items()[0]);
            api.homeResult.mockResolvedValue(at(5, 9));
            await act(async () => { await vi.advanceTimersByTimeAsync(5500); });
            expect(names()).toEqual(["~/y", "~/x"]);
            expect(items().map(li => header(li).getAttribute("aria-expanded"))).toEqual(["false", "true"]);
        } finally { vi.useRealTimers(); }
    });
    it("the links under the headline open their section and move focus to it", async () => {
        api.homeResult.mockResolvedValue(read({ scan: scan({ not_measured: [{ path: "/home/u/x", kind: "protected", reason: "Protected.", affects_completeness: false }] }), managed_inventory: [{ kind: "inventory", label: "/home/u/repos", paths: [], source: "inventory", allocated: b(8), complete: true, view: "worktrees", reason: null }] }));
        await show();
        for (const [name, id] of [["Show what was not measured", "not-measured"], ["Show what Headstate handles", "managed"]]) {
            const section = screen.getByTestId(`disk-scan-${id}`);
            const link = screen.getByRole("button", { name });
            // Pressed twice: a link opens, it never closes.
            for (let i = 0; i < 2; i++) {
                fireEvent.click(link);
                expect(header(section).getAttribute("aria-expanded")).toBe("true");
                expect(document.activeElement).toBe(header(section));
            }
        }
        cleanup();
        api.homeResult.mockResolvedValue(read());
        await show();
        expect(screen.queryByRole("button", { name: /^Show what/ })).toBeNull();
    });
    it("closing Not measured wins over opening it for an incomplete scan", async () => {
        api.homeResult.mockResolvedValue(read({ scan: scan({ measured_complete: false, not_measured: [{ path: "/home/u/x", kind: "denied", reason: "Permission denied.", affects_completeness: true }] }) }));
        await show();
        const group = open(screen.getByTestId("disk-scan-not-measured"));
        expect(header(group).getAttribute("aria-expanded")).toBe("false");
        expect(header(group).textContent).toBe("Not measured (1)");
    });
    it("shortens a home path for display only, and only at a folder boundary", async () => {
        api.homeResult.mockResolvedValue(read({ scan: scan({ categories: [], large_files: list(row("/top.iso", b(2))), other_folders: list(row("/home/u/a\\b", b(9)), row("/home/user2/c", b(8)), row("/home/u\\x", b(7))) }) }));
        await show();
        expect(names()).toEqual(["~/a\\b", "/home/user2/c", "/home/u\\x", "top.iso"]);
        expect(within(items()[3]).getByText(/^File in \/ · /)).toBeTruthy();
        const first = within(open(items()[0]));
        expect(first.getByText("/home/u/a\\b")).toBeTruthy();
        await act(async () => { fireEvent.click(first.getByRole("button", { name: "Reveal /home/u/a\\b" })); });
        expect(reveal).toHaveBeenCalledWith("/home/u/a\\b");
        await act(async () => { fireEvent.click(first.getByRole("button", { name: "Copy path /home/u/a\\b" })); });
        expect(clip.copyText).toHaveBeenCalledWith("/home/u/a\\b");
    });
    it("reads Windows paths with either separator", async () => {
        api.homeResult.mockResolvedValue(read({ scan: scan({ platform: "windows", home: "C:\\Users\\u", categories: [], other_folders: list(row("C:\\Users\\u\\AppData", b(9)), row("C:\\Users\\u2\\d", b(8))), large_files: list(row("C:\\Users\\u\\v\\disk.vhdx", b(7)), row("C:\\page.sys", b(6))) }) }));
        await show();
        expect(names()).toEqual(["~\\AppData", "C:\\Users\\u2\\d", "disk.vhdx", "page.sys"]);
        expect(items()[2].textContent).toContain("File in ~\\v · ");
        expect(items()[3].textContent).toContain("File in C:\\ · ");
    });
    it("a Reveal that fails says so in its own row", async () => {
        reveal.mockRejectedValue("That folder is gone.");
        await show();
        const [first, second] = items().map(open);
        await act(async () => { fireEvent.click(within(second).getAllByRole("button", { name: /^Reveal/ })[0]); });
        expect(within(second).getByRole("alert").textContent).toBe("That folder is gone.");
        expect(within(first).queryByRole("alert")).toBeNull();
    });
    it("gives the scan's time once, and the label meanings under About these numbers", async () => {
        await show();
        expect(card().textContent?.split(new Date(1700000100 * 1000).toLocaleString())).toHaveLength(2);
        expect(screen.queryByText("Can be recreated by its tool.")).toBeNull();
        for (const meaning of ["Can be recreated by its tool.", "May hold files you made or need.", "Headstate has a page for this.", "Cannot be freed by deleting it."]) {
            if (meaning.startsWith("Can be")) about();
            expect(screen.getByText(meaning)).toBeTruthy();
        }
    });
});

describe("home scan: what was not measured, in order of what it changes", () => {
    const skip = (i: number) => ({ path: `/home/u/skip${i}`, kind: "protected", reason: "macOS protects this folder.", affects_completeness: false });
    const denied = (i: number) => ({ path: `/home/u/denied${i}`, kind: "denied", reason: "Permission denied.", affects_completeness: true });
    const group = () => screen.getByTestId("disk-scan-not-measured");
    const more = () => within(group()).queryByTestId("disk-scan-not-measured-more");
    const paths = () => [...group().querySelectorAll("li [title]")].map(e => e.textContent);
    const showWith = async (over: Partial<HomeScan>) => {
        api.homeResult.mockResolvedValue(read({ scan: scan({ measured_complete: false, ...over }) }));
        await show();
    };
    it("lists first, and alone, what makes the totals partial, and says how many that is", async () => {
        await showWith({ not_measured: [skip(1), skip(2), denied(1), skip(3)], not_measured_total: 4, not_measured_incomplete: 1 });
        expect(header(group()).textContent).toBe("Not measured (4)");
        expect(group().textContent).toContain("1 leaves totals partial.");
        expect(paths()).toEqual(["~/denied1"]);
        expect(more()?.textContent).toBe("3 more that do not change the totals");
        expect(more()?.getAttribute("aria-expanded")).toBe("false");
        // The hint is about the hidden ones, so it must not be hidden with them.
        expect(within(group()).getByText(/^Turn on 'Include Desktop/)).toBeTruthy();
        fireEvent.click(more() as HTMLElement);
        expect(more()?.getAttribute("aria-expanded")).toBe("true");
        expect(paths()).toEqual(["~/denied1", "~/skip1", "~/skip2", "~/skip3"]);
        expect(group().querySelector("[title='/home/u/skip2']")).toBeTruthy();
    });
    it("lists all of them when they are all of one sort", async () => {
        await showWith({ measured_complete: true, not_measured: [skip(1), skip(2)] });
        open(group());
        expect(paths()).toEqual(["~/skip1", "~/skip2"]);
        expect(more()).toBeNull();
        expect(group().textContent).not.toContain("partial");
        cleanup();
        await showWith({ not_measured: [denied(1), denied(2)] });
        expect(paths()).toEqual(["~/denied1", "~/denied2"]);
        expect(more()).toBeNull();
        expect(group().textContent).not.toContain("partial");
    });
    it("does not pass a cut list off as all of them", async () => {
        await showWith({ not_measured: [denied(1), denied(2), skip(1)], not_measured_total: 900, not_measured_incomplete: 500 });
        expect(group().textContent).toContain("500 leave totals partial.");
        expect(more()?.textContent).toBe("1 more listed that does not change the totals");
        cleanup();
        // Saved before the counts were kept, and cut at its limit.
        await showWith({ not_measured: [denied(1), skip(1), { path: "", kind: "limit", reason: "The rest are not listed.", affects_completeness: true }] });
        expect(group().textContent).toContain("At least 1 leaves totals partial.");
        expect(group().textContent).toContain("The rest are not listed.");
        expect(more()?.textContent).toBe("1 more listed that does not change the totals");
    });
});

describe("home scan: a small size is not a zero", () => {
    const row = (path: string, allocated: string, state: "complete" | "partial" = "complete") => ({ path, allocated, state, items: 706, modified: null, shares_hard_links: false, rest_of_folder: false });
    it("in rows, category folders and what Headstate handles", async () => {
        const managed = { kind: "k", label: "Docker", paths: [], source: "home" as const, allocated: "5000", complete: true, view: null, reason: null };
        api.homeResult.mockResolvedValue(read({ scan: scan({
            categories: [category({ id: "caches", name: "Caches", paths_total: 4, paths: [row("/home/u/tiny", "4096"), row("/home/u/part", "4096", "partial"), row("/home/u/empty", "0"), row("/home/u/edge", (gib / 10n + 1n).toString())] })],
            other_folders: { rows: [row("/home/u/small", "7000")], over_threshold: 1, over_threshold_exact: true, rest: "0" },
            large_files: { rows: [], over_threshold: 0, over_threshold_exact: true, rest: "0" }, managed: [managed],
        }) }));
        await show();
        const small = screen.getByTestId("disk-scan-folder");
        expect(header(small).textContent).toContain("Folder · < 0.1% of reported used space");
        expect(header(small).textContent).toContain("< 0.1 GiB");
        const lines = within(open(screen.getByTestId("disk-scan-category")));
        const line = (path: string) => lines.getByTitle(path).parentElement?.parentElement?.textContent ?? "";
        expect(line("/home/u/tiny")).toMatch(/^~\/tiny< 0\.1 GiBMeasured in full · < 0\.1% of/);
        // How much more there is was not measured, so neither figure has an upper limit.
        expect(line("/home/u/part")).toMatch(/^~\/partAt least 4,096 bytesPartly measured · 706 items/);
        expect(line("/home/u/empty")).toMatch(/^~\/empty0\.0 GiBMeasured in full · 0\.0% of/);
        expect(line("/home/u/edge")).toMatch(/^~\/edge0\.1 GiB/);
        const handled = open(screen.getByTestId("disk-scan-managed"));
        expect(header(handled).textContent).toBe("Already handled by Headstate — < 0.1 GiB, not ranked");
        expect(handled.querySelector("li")?.textContent).toContain("< 0.1 GiB");
    });
});

describe("home scan: headings and guidance", () => {
    it("puts how to clean up before the folders, each section header under a heading", async () => {
        await show();
        const caches = open(screen.getAllByTestId("disk-scan-category")[1]);
        const guidance = within(caches).getByRole("heading", { level: 5, name: "How to clean up" });
        expect(guidance.compareDocumentPosition(within(caches).getByTitle("/home/u/developer-caches")) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
        expect(within(caches).getByText(/^Removes: Old versions\. Recreated by: Homebrew\.$/)).toBeTruthy();
        const heading = screen.getByRole("heading", { level: 4, name: "About these numbers" });
        expect(heading.querySelector("button[aria-expanded]")).toBeTruthy();
    });
});
