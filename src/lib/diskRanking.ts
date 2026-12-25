/** The home scan's one ranked list, and how its paths are shown. */
import type { HomeCategory, HomePathRow, HomeScan } from "../types/disk";

/// `key` names the thing, not its place, so state kept by it survives a new order.
export type RankedRow =
    | { kind: "category"; key: string; category: HomeCategory }
    | { kind: "folder" | "file"; key: string; path: HomePathRow };

const bytesOf = (row: RankedRow) => (row.kind === "category" ? row.category.allocated : row.path.allocated);
const nameOf = (row: RankedRow) => (row.kind === "category" ? row.category.name : row.path.path);

function compare(a: RankedRow, b: RankedRow): number {
    const [x, y] = [bytesOf(a), bytesOf(b)];
    if (x !== y) {
        // Undecided is not zero: it has no place among the sizes, so it is last.
        if (x === null)
            return 1;
        if (y === null)
            return -1;
        // As numbers: as text, "9" is larger than "10".
        const [m, n] = [BigInt(x), BigInt(y)];
        if (m !== n)
            return m > n ? -1 : 1;
    }
    const [p, q] = [nameOf(a), nameOf(b)];
    return p < q ? -1 : p > q ? 1 : 0;
}

/// Categories, folders and files, largest first. No bytes are in two of them.
/// A partly measured row is placed by the least it is known to hold.
export function rankedRows(scan: HomeScan): RankedRow[] {
    return [
        ...scan.categories.map((category): RankedRow => ({ kind: "category", key: `cat:${category.id}`, category })),
        ...scan.other_folders.rows.map((path): RankedRow => ({ kind: "folder", key: `folder:${path.path}`, path })),
        ...scan.large_files.rows.map((path): RankedRow => ({ kind: "file", key: `file:${path.path}`, path })),
    ].sort(compare);
}

/// A backslash separates folders on Windows only; elsewhere it can be in a name.
const isSeparator = (c: string | undefined, scan: HomeScan) => c === "/" || (c === "\\" && scan.platform === "windows");

/// `~/…` for a path in the home folder. For display only: an action, and the
/// name it is announced by, use the full path.
export function shortPath(path: string, scan: HomeScan): string {
    const { home } = scan;
    return home !== "" && path.startsWith(home) && isSeparator(path[home.length], scan) ? `~${path.slice(home.length)}` : path;
}

function lastSeparator(path: string, scan: HomeScan): number {
    let at = path.length - 1;
    while (at >= 0 && !isSeparator(path[at], scan))
        at -= 1;
    return at;
}
export const fileName = (path: string, scan: HomeScan) => path.slice(lastSeparator(path, scan) + 1);
/// The folder a file is in; the root keeps its separator.
export function parentOf(path: string, scan: HomeScan): string {
    const at = lastSeparator(path, scan);
    const parent = path.slice(0, Math.max(at, 0));
    return parent === "" || parent.endsWith(":") ? path.slice(0, at + 1) : parent;
}
