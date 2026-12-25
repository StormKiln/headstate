import { call } from "./transport";
import type { DiskHistory, DiskSettings, DiskStatus } from "../types/disk";
export const diskStatus = () => call<DiskStatus>("disk_inventory_status");
export const diskHistory = () => call<DiskHistory>("disk_inventory_history");
export const diskSettings = () => call<DiskSettings>("disk_inventory_settings");
export const saveDiskSettings = (settings: DiskSettings) => call<void>("set_disk_inventory_settings", { settings });
export const startDiskScan = () => call<DiskStatus>("start_disk_inventory");
export const cancelDiskScan = (runId: string) => call<void>("cancel_disk_inventory", { runId });
import type { HomeCapabilities, HomeRead, HomeStatus } from "../types/disk";
export const homeCapabilities = () => call<HomeCapabilities>("disk_home_scan_capabilities");
export const saveHomeSettings = (settings: { protected_consent: number }) => call<void>("set_disk_home_scan_settings", { settings });
/// `fresh` drops a held, paused walk and starts over; without it a paused scan resumes.
export const startHomeScan = (fresh = false) => call<HomeStatus>("start_disk_home_scan", { fresh });
export const cancelHomeScan = (runId: string) => call<void>("cancel_disk_home_scan", { runId });
export const homeStatus = () => call<HomeStatus>("disk_home_scan_status");
export const homeResult = () => call<HomeRead>("disk_home_scan_result");
