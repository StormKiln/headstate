/** Formatting shared by the disk panel and the home scan results. */
import type { HomeScan } from "../types/disk";

export type DiskUnit = "GiB" | "GB";

export function size(value: string | null, unit: DiskUnit): string {
    if (value === null)
        return "Unknown";
    const bytes = BigInt(value);
    const base = unit === "GiB" ? 1073741824n : 1000000000n;
    const tenth = (bytes < 0n ? -bytes : bytes) * 10n / base;
    return `${bytes < 0n ? "-" : ""}${tenth / 10n}.${tenth % 10n} ${unit}`;
}
export function percent(part: string | null, total: string | null) {
    if (part === null || total === null || BigInt(total) <= 0n)
        return null;
    const tenth = BigInt(part) * 1000n / BigInt(total);
    return `${tenth / 10n}.${tenth % 10n}%`;
}
/// Whether a size above zero reads "0.0" once it is rounded.
const roundsToZero = (value: string, unit: DiskUnit) => BigInt(value) > 0n && size(value, unit).startsWith("0.0 ");
/// A size in the home scan, which never shows bytes that are there as "0.0".
/// `partial` gives them exactly: "at least < 0.1 GiB" would say nothing.
export function scanSize(value: string, unit: DiskUnit, partial: boolean): string {
    if (!roundsToZero(value, unit))
        return size(value, unit);
    return partial ? `${BigInt(value).toLocaleString()} bytes` : `< 0.1 ${unit}`;
}
/// The same for its share of the used space. A partly measured folder has no
/// known upper limit, so there "< 0.1%" could be false: `null`, no share.
export function scanShare(value: string | null, used: string | null, partial: boolean): string | null {
    const share = percent(value, used);
    if (share !== "0.0%" || value === null || BigInt(value) === 0n)
        return share;
    return partial ? null : "< 0.1%";
}
export function time(stamp: number) {
    return new Date(stamp * 1000).toLocaleString();
}
/// How many folders a scan did not measure. The list is capped, so its length
/// is only a floor when it was cut and no count was saved with it.
export function unmeasured(scan: HomeScan): { listed: number; total: number; incomplete: number; atLeast: boolean } {
    const listed = scan.not_measured.filter((n) => n.path !== "" || n.kind !== "limit");
    return {
        listed: listed.length,
        total: scan.not_measured_total ?? listed.length,
        incomplete: scan.not_measured_incomplete ?? listed.filter((n) => n.affects_completeness).length,
        atLeast: scan.not_measured_total === null && listed.length < scan.not_measured.length,
    };
}
/// What was measured but is in no row: small folders and files, and the rows
/// that fell off a capped list. Both places that show it use this, so they
/// cannot disagree. `null` when the result does not carry a part of it: a
/// missing figure is not zero.
export function unlisted(scan: HomeScan, unit: DiskUnit): { zero: boolean; amount: string } | null {
    const parts: (string | null | undefined)[] = [scan.below_threshold, scan.other_folders.rest, scan.large_files.rest];
    let bytes = 0n;
    for (const part of parts) {
        if (part == null)
            return null;
        bytes += BigInt(part);
    }
    const shown = size(bytes.toString(), unit);
    const tiny = bytes > 0n && shown.startsWith("0.0 ");
    const amount = scan.measured_complete
        ? tiny ? `less than 0.1 ${unit}` : shown
        : `at least ${tiny ? `${bytes.toLocaleString()} bytes` : shown}`;
    return { zero: bytes === 0n, amount };
}
/// "1.0 GiB" reads "1 GiB" in a threshold.
export const threshold = (value: string, unit: DiskUnit) => size(value, unit).replace(".0 ", " ");
