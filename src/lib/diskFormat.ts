/** Byte formatting shared by the disk panel and the home scan results. */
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
export function time(stamp: number) {
    return new Date(stamp * 1000).toLocaleString();
}
/// "1.0 GiB" reads "1 GiB" in a threshold.
export const threshold = (value: string, unit: DiskUnit) => size(value, unit).replace(".0 ", " ");
