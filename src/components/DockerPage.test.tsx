import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { DockerBuild, DockerImage, DockerState } from "@/types/pr";
import { stubViewport } from "@/test-utils";

const state = vi.hoisted(() => ({
  docker: { kind: "running" } as DockerState | undefined,
  /// The engine-state query itself (#2134): undefined `docker` is pending
  /// unless this carries a rejection.
  dockerError: null as string | null,
  imagesLoading: false,
  images: [] as DockerImage[],
  imagesFailed: false,
  /// A good read came before the failed one, so its rows are still held.
  imagesKept: false,
  diskFailed: false,
  volumes: [] as { name: string; size_bytes: number }[] | undefined,
  volumesFailed: false,
  builds: [] as DockerBuild[],
  /// #963: whether the build-history call REJECTED, as opposed to
  /// answering with nothing. The two share the same `[]` and mean
  /// opposite things.
  buildsFailed: false,
}));

const refetchStateFn = vi.hoisted(() => vi.fn());
const refetchVolumesFn = vi.hoisted(() => vi.fn());
type Outcome = { id: string; error: string | null };
const removeImagesFn = vi.hoisted(() =>
  vi.fn<(ids: string[]) => Promise<Outcome[]>>((ids) =>
    Promise.resolve(ids.map((id) => ({ id, error: null }))),
  ),
);
const pruneFn = vi.hoisted(() => vi.fn(() => Promise.resolve(4_654_000_000)));
const removeVolumeFn = vi.hoisted(() => vi.fn(() => Promise.resolve()));

vi.mock("../api/hooks", () => ({
  useDockerState: () => ({
    data: state.docker,
    isError: state.dockerError !== null,
    error: state.dockerError,
    errorUpdateCount: state.dockerError === null ? 0 : 1,
    refetch: refetchStateFn,
  }),
  // The image row joins to builds on the commit (#326). Empty is the
  // ordinary case -- a project tagging by version rather than by commit
  // matches nothing here.
  useDockerBuilds: () => ({ data: state.builds ?? [], isError: state.buildsFailed }),
  useDockerImages: (enabled: boolean) => ({
    // What the real hook hands back: disabled until the engine is known to
    // run, and no data while loading or after a rejection.
    data: enabled && !state.imagesLoading && (!state.imagesFailed || state.imagesKept) ? state.images : undefined,
    isLoading: enabled && state.imagesLoading,
    isError: state.imagesFailed,
    error: "permission denied while trying to connect to the Docker daemon socket",
    refetch: vi.fn(),
  }),
  useDockerDiskUsage: () => ({
    isError: state.diskFailed,
    data: {
      images_bytes: 17_350_000_000,
      images_reclaimable_bytes: 2_194_000_000,
      build_cache_bytes: 4_654_000_000,
      volumes_bytes: 4_735_000_000,
      volumes_reclaimable_bytes: 4_735_000_000,
    },
  }),
  useDockerVolumes: () => ({
    data: state.volumes,
    isError: state.volumesFailed,
    error: "volume listing timed out",
    refetch: refetchVolumesFn,
  }),
  useRemoveImages: () => removeImagesFn,
  useRemoveVolume: () => removeVolumeFn,
  usePruneCache: () => pruneFn,
}));

const restartFn = vi.hoisted(() => vi.fn(() => Promise.resolve()));
const startFn = vi.hoisted(() => vi.fn(() => Promise.resolve()));
const containersFn = vi.hoisted(() => vi.fn(() => Promise.resolve<string[]>([])));
vi.mock("../api/tauri", () => ({
  dockerRestart: restartFn,
  dockerStart: startFn,
  dockerRunningContainers: containersFn,
}));

const toastSuccess = vi.hoisted(() => vi.fn());
const toastError = vi.hoisted(() => vi.fn());
vi.mock("sonner", () => ({ toast: { success: toastSuccess, error: toastError } }));

import { DockerPage } from "./DockerPage";

const img = (over: Partial<DockerImage> = {}): DockerImage => ({
  id: "abc123",
  repository: "registry/app",
  tags: ["13901886"],
  created: "2026-08-21T21:39:15-04:00",
  size_bytes: 1_330_000_000,
  origin: {
    repo_path: "/code/app",
    context: null,
    commit: "13901886",
    subject: "add retry to the client",
    merged: true,
    source: "tag_resolution",
  },
  in_use: false,
  superseded: true,
  has_siblings: true,
  ...over,
});

beforeEach(() => {
  state.docker = { kind: "running" };
  state.images = [];
  state.dockerError = null;
  state.imagesLoading = false;
  state.imagesFailed = false;
  state.imagesKept = false;
  refetchStateFn.mockClear();
  state.diskFailed = false;
  state.volumes = [];
  state.volumesFailed = false;
  refetchVolumesFn.mockClear();
  state.builds = [];
  // #963. Leaked, this replaces every cache-health assertion on the page
  // with the "could not read" note.
  state.buildsFailed = false;
  removeImagesFn.mockClear();
  pruneFn.mockClear();
  removeVolumeFn.mockClear();
  restartFn.mockClear();
  containersFn.mockClear();
  toastSuccess.mockClear();
  toastError.mockClear();
});

/// #2134: `data` alone was read from the engine query, so while it was
/// pending or failed the image query never ran and the page said "Images 0 /
/// No images." The mock above always had a state, which is why nothing saw it.
describe("DockerPage before the engine has answered", () => {
  const noZero = () => {
    expect(screen.queryByText("No images.")).toBeNull();
    expect(screen.queryByText("0")).toBeNull();
  };

  it("says it is checking while the engine state is pending", () => {
    state.docker = undefined;
    render(<DockerPage />);
    expect(screen.getByRole("status").textContent).toContain("Checking Docker");
    noZero();
  });

  it("reports a failed check with its reason and a working retry", () => {
    state.docker = undefined;
    state.dockerError = "the desktop did not answer";
    render(<DockerPage />);
    expect(screen.getByRole("alert").textContent).toContain("the desktop did not answer");
    noZero();
    fireEvent.click(screen.getByRole("button", { name: /try again/i }));
    expect(refetchStateFn).toHaveBeenCalledTimes(1);
  });

  it("keeps the last answer when a later check fails", () => {
    state.dockerError = "timed out";
    state.images = [img()];
    render(<DockerPage />);
    expect(screen.queryByText("Could not check Docker")).toBeNull();
    expect(screen.getByRole("button", { name: /registry\/app:13901886/ })).toBeTruthy();
  });

  it("shows no count while images are loading or could not be read", () => {
    state.imagesLoading = true;
    const { unmount } = render(<DockerPage />);
    expect(screen.getByText("Reading images…")).toBeTruthy();
    noZero();
    unmount();
    state.imagesLoading = false;
    state.imagesFailed = true;
    render(<DockerPage />);
    expect(screen.getByText("Could not read Docker images")).toBeTruthy();
    noZero();
  });

  /// #2149: the bulk removal was offered beside "Could not read Docker
  /// images", from rows the page was no longer showing.
  it("keeps an earlier read's rows after a failed refresh, and removes nothing from them", () => {
    state.images = [img()];
    const { rerender } = render(<DockerPage />);
    // Open when the refresh fails: the confirmation closes with it.
    fireEvent.click(screen.getByRole("button", { name: /remove 1 stale image/i }));
    expect(screen.getByRole("dialog")).toBeTruthy();
    state.imagesFailed = true;
    state.imagesKept = true;
    rerender(<DockerPage />);
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(screen.getByRole("alert").textContent).toContain("Could not read Docker images");
    expect(screen.getByText(/from an earlier read/)).toBeTruthy();
    expect(screen.getByRole("button", { name: /registry\/app:13901886/ })).toBeTruthy();
    expect(screen.queryByRole("button", { name: /stale image/i })).toBeNull();
    expect(screen.getByRole<HTMLButtonElement>("button", { name: "Remove" }).disabled).toBe(true);
    // Reading again brings the offer back, not the confirmation.
    state.imagesFailed = false;
    rerender(<DockerPage />);
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(screen.getByRole("button", { name: /remove 1 stale image/i })).toBeTruthy();
  });

  it("does not read an earlier empty answer as the current one", () => {
    state.imagesFailed = true;
    state.imagesKept = true;
    render(<DockerPage />);
    expect(screen.getByRole("alert")).toBeTruthy();
    expect(screen.getByText("An earlier read found no images.")).toBeTruthy();
    noZero();
  });

  it("still counts a measured empty list as 0", () => {
    render(<DockerPage />);
    expect(screen.getByText("0")).toBeTruthy();
    expect(screen.getByText("No images.")).toBeTruthy();
  });
});

describe("DockerPage on a phone", () => {
  afterEach(() => stubViewport(null));

  it("stacks each image row: name and Remove first, then state, age and size", () => {
    stubViewport(390);
    state.images = [img()];
    render(<DockerPage />);
    const name = screen.getByRole("button", { name: /registry\/app:13901886/ });
    const remove = screen.getByRole("button", { name: /^remove$/i });
    const size = within(name.closest(".border-b") as HTMLElement).getByText(/GB$/);
    // Name beside its action; the facts on their own line beneath.
    expect(remove.parentElement).toBe(name.parentElement);
    expect(size.parentElement).not.toBe(name.parentElement);
    expect(name.parentElement?.parentElement?.className).toContain("flex-col");
    // Still expandable, still removable.
    fireEvent.click(name);
    expect(screen.getByText("Image ID")).toBeTruthy();
    fireEvent.click(remove);
    expect(screen.getByRole("dialog")).toBeTruthy();
  });

  it("keeps the desktop image row on one line", () => {
    stubViewport(1400);
    state.images = [img()];
    render(<DockerPage />);
    const name = screen.getByRole("button", { name: /registry\/app:13901886/ });
    const remove = screen.getByRole("button", { name: /^remove$/i });
    const size = within(name.closest(".border-b") as HTMLElement).getByText(/GB$/);
    expect(remove.parentElement).toBe(name.parentElement);
    expect(size.parentElement).toBe(name.parentElement);
    expect(name.parentElement?.className).not.toContain("flex-col");
  });
});

describe("DockerPage", () => {
  // Docker being off is NORMAL, unlike git. An empty image list would
  // say "your machine is clean" when the truth is we could not ask --
  // the distinction #190 and #191 established for polling.
  it("says Docker is not running rather than showing an empty list", () => {
    state.docker = { kind: "not_running" };
    render(<DockerPage />);
    expect(screen.getByText(/docker is not running/i)).toBeTruthy();
    expect(screen.queryByText(/no images/i)).toBeNull();
    expect(screen.getByRole("button", { name: /start docker/i })).toBeTruthy();
  });

  // A missing binary is a different problem with a different fix, and
  // offering "Start Docker" for it would send the user in circles.
  it("distinguishes not-installed from not-running", () => {
    state.docker = { kind: "not_installed" };
    render(<DockerPage />);
    expect(screen.getByText(/was not found/i)).toBeTruthy();
    expect(screen.queryByRole("button", { name: /start docker/i })).toBeNull();
  });

  it("shows the commit subject, which is what makes a hex tag mean something", () => {
    state.images = [img()];
    render(<DockerPage />);
    expect(screen.getByText(/add retry to the client/)).toBeTruthy();
  });

  // An image a container holds must never be offered: docker rmi would
  // refuse it anyway, and offering-then-failing is worse than not
  // offering.
  it("never offers to remove an image in use", () => {
    state.images = [img({ in_use: true })];
    render(<DockerPage />);
    const btn = screen.getByRole("button", { name: /^remove$/i }) as HTMLButtonElement;
    expect(btn.disabled).toBe(true);
  });

  it("offers bulk removal only for provably dead images", () => {
    state.images = [
      img({ id: "dead1" }),
      img({ id: "dead2" }),
      // Superseded but its branch is still open -- may still be wanted.
      img({ id: "live", origin: { ...img().origin!, merged: false } }),
      img({ id: "current", superseded: false }),
    ];
    render(<DockerPage />);
    expect(screen.getByRole("button", { name: /remove 2 stale images/i })).toBeTruthy();
  });

  /// The reported gap: "just showing the hash makes it hard to tell
  /// what it is from and if I should remove it". An untagged image is
  /// exactly the one that cannot be identified, and it is what
  /// accumulates from repeated rebuilds.
  it("names an untagged image by its repository, not a bare hash", () => {
    state.images = [img({ tags: [], repository: "registry/app", id: "deadbeef1234" })];
    render(<DockerPage />);
    expect(screen.getByText(/registry\/app@deadbeef1234/)).toBeTruthy();
  });

  it("shows the full identity and provenance when a row is expanded", () => {
    state.images = [
      img({ tags: [], id: "deadbeef1234", repository: "registry/app" }),
    ];
    render(<DockerPage />);
    // Collapsed: the long fields are absent, so the row stays one line.
    expect(screen.queryByText("Built from")).toBeNull();

    fireEvent.click(screen.getByRole("button", { expanded: false }));
    expect(screen.getByText("Image ID")).toBeTruthy();
    expect(screen.getByText("Built from")).toBeTruthy();
    // The commit line, which only the expanded detail renders.
    expect(screen.getByText(/13901886 — add retry to the client/)).toBeTruthy();
  });

  /// "unknown" alone reads as a missing feature. Saying WHY there is
  /// nothing to show is the difference between a gap and a fact.
  it("explains why an unattributed image has no provenance", () => {
    state.images = [img({ origin: null })];
    render(<DockerPage />);
    fireEvent.click(screen.getByRole("button", { expanded: false }));
    expect(screen.getByText(/could not be traced to a commit/i)).toBeTruthy();
  });

  /// The reported gap: "there needs to be a button to remove all
  /// superseded images". One existed, but it required the branch to
  /// have MERGED, so on a real machine it under-counted badly -- most
  /// superseded images have no branch attribution at all.
  /// Measured on a real machine: 18 stale against 19 superseded. Two
  /// buttons one apart in count, doing near-identical things, is why
  /// this was reported as "missing" -- it rendered and was invisible.
  /// One entry point now, with the wider set as an opt-in.
  it("offers the wider set inside the confirmation, not as a second button", () => {
    state.images = [
      img({ id: "dead" }),
      img({ id: "unattributed", origin: null }),
      img({ id: "live", origin: { ...img().origin!, merged: false } }),
    ];
    render(<DockerPage />);
    // No competing button on the page.
    expect(screen.queryByRole("button", { name: /remove all .* superseded/i })).toBeNull();

    fireEvent.click(screen.getByRole("button", { name: /remove 1 stale image/i }));
    const dialog = screen.getByRole("dialog");
    // The opt-in names the DIFFERENCE, so the choice has a reason.
    expect(within(dialog).getByText(/Also remove 2 superseded images/i)).toBeTruthy();
  });

  it("stays with the conservative set unless the opt-in is ticked", async () => {
    state.images = [
      img({ id: "dead" }),
      img({ id: "unattributed", origin: null }),
      img({ id: "held", in_use: null }),
    ];
    render(<DockerPage />);
    fireEvent.click(screen.getByRole("button", { name: /remove 1 stale image/i }));
    const dialog = screen.getByRole("dialog");
    fireEvent.click(within(dialog).getByRole("button", { name: /remove 1 image/i }));
    await waitFor(() => expect(removeImagesFn).toHaveBeenCalled());
    expect(removeImagesFn.mock.calls[0][0]).toEqual(["dead"]);
  });

  it("widens the removal when the opt-in is ticked", async () => {
    state.images = [
      img({ id: "dead" }),
      img({ id: "unattributed", origin: null }),
      // `in_use: null` means "we could not ask" and is excluded from
      // BOTH sets, ticked or not.
      img({ id: "held", in_use: null }),
    ];
    render(<DockerPage />);
    fireEvent.click(screen.getByRole("button", { name: /remove 1 stale image/i }));
    const dialog = screen.getByRole("dialog");
    fireEvent.click(within(dialog).getByRole("checkbox"));
    fireEvent.click(within(dialog).getByRole("button", { name: /remove 2 images/i }));
    await waitFor(() => expect(removeImagesFn).toHaveBeenCalled());
    expect(removeImagesFn.mock.calls[0][0]).toEqual(["dead", "unattributed"]);
  });

  /// #852: the dialog's words have to be true of the set it is confirming.
  ///
  /// Title and reassurance keyed off `bulkOpen`, which is assigned
  /// `"stale"` at its ONLY call site -- so the `"superseded"` arm of both
  /// was dead code, while `bulkSet` followed the checkbox. Ticking the
  /// opt-in widened the set and left the title reading "stale" with the
  /// reassurance claiming "its branch has merged": false for exactly the
  /// images the checkbox added.
  it("stops claiming the branch merged once the opt-in widens the set", () => {
    state.images = [
      img({ id: "dead" }),
      img({ id: "unattributed", origin: null }),
      img({ id: "live", origin: { ...img().origin!, merged: false } }),
    ];
    render(<DockerPage />);
    fireEvent.click(screen.getByRole("button", { name: /remove 1 stale image/i }));
    const dialog = screen.getByRole("dialog");
    // Before: the narrow set, and the reassurance is true of it.
    expect(within(dialog).getByText(/its branch has merged/i)).toBeTruthy();

    fireEvent.click(within(dialog).getByRole("checkbox"));
    // After: the wide set, and the merged claim is GONE -- the sentence
    // beneath the checkbox says some branches are still open, so the
    // reassurance above it contradicted the page's own words.
    expect(within(dialog).queryByText(/its branch has merged/i)).toBeNull();
    expect(within(dialog).getByText(/branches that are still open/i)).toBeTruthy();
  });

  /// And the TITLE, which named the narrow set over a list of the wide one.
  it("renames the title for the set it is actually removing", () => {
    state.images = [
      img({ id: "dead" }),
      img({ id: "unattributed", origin: null }),
      img({ id: "live", origin: { ...img().origin!, merged: false } }),
    ];
    render(<DockerPage />);
    fireEvent.click(screen.getByRole("button", { name: /remove 1 stale image/i }));
    const dialog = screen.getByRole("dialog");
    // Read off the title ELEMENT, not by text matching: the heading is
    // built from several JSX expressions (count, word, plural), so
    // `getByText` with a whole-phrase regex never matches a single node.
    const title = () =>
      (dialog.querySelector('[data-slot="dialog-title"]') as HTMLElement).textContent ?? "";
    expect(title()).toMatch(/remove 1 stale image\?/i);

    fireEvent.click(within(dialog).getByRole("checkbox"));
    // 3, not 1: all three fixtures are superseded and provably unused,
    // while only `dead` also has a merged branch. The jump from 1 to 3 is
    // the whole point -- the title used to say "1 stale" over a list of
    // three.
    expect(title()).toMatch(/remove 3 superseded images\?/i);
    expect(title()).not.toMatch(/stale/i);
  });

  /// Silence when the wide set adds nothing -- an opt-in that widens by
  /// zero is a checkbox that does nothing.
  it("hides the opt-in when it would cover no more", () => {
    state.images = [img({ id: "dead1" }), img({ id: "dead2" })];
    render(<DockerPage />);
    fireEvent.click(screen.getByRole("button", { name: /remove 2 stale images/i }));
    expect(within(screen.getByRole("dialog")).queryByRole("checkbox")).toBeNull();
  });

  it("lists every image in the bulk confirmation, not just a count", () => {
    state.images = [img({ id: "a", tags: ["aaa1111"] }), img({ id: "b", tags: ["bbb2222"] })];
    render(<DockerPage />);
    fireEvent.click(screen.getByRole("button", { name: /remove 2 stale images/i }));
    const dialog = screen.getByRole("dialog");
    expect(within(dialog).getByText(/aaa1111/)).toBeTruthy();
    expect(within(dialog).getByText(/bbb2222/)).toBeTruthy();
    expect(removeImagesFn).not.toHaveBeenCalled();
  });

  it("submits only the stale images", async () => {
    state.images = [
      img({ id: "dead" }),
      img({ id: "live", origin: { ...img().origin!, merged: false } }),
      img({ id: "held", in_use: true }),
    ];
    render(<DockerPage />);
    fireEvent.click(screen.getByRole("button", { name: /remove 1 stale image/i }));
    fireEvent.click(
      within(screen.getByRole("dialog")).getByRole("button", { name: /remove 1 image/i }),
    );
    await waitFor(() => expect(removeImagesFn).toHaveBeenCalled());
    expect(removeImagesFn.mock.calls[0][0]).toEqual(["dead"]);
  });

  // Partial failure is normal: docker rmi refuses an image whose layers
  // another image depends on.
  it("reports partial failure rather than a bare success", async () => {
    state.images = [img({ id: "a" }), img({ id: "b" })];
    removeImagesFn.mockResolvedValueOnce([
      { id: "a", error: null },
      { id: "b", error: "image is being used by stopped container xyz" },
    ]);
    render(<DockerPage />);
    fireEvent.click(screen.getByRole("button", { name: /remove 2 stale images/i }));
    fireEvent.click(
      within(screen.getByRole("dialog")).getByRole("button", { name: /remove 2 images/i }),
    );
    await waitFor(() => expect(toastError).toHaveBeenCalled());
    expect(toastSuccess).not.toHaveBeenCalled();
    expect((toastError.mock.calls[0] as [string])[0]).toMatch(/1 of 2/);
  });

  // Restarting kills every running container, and the user may have a
  // database up they would otherwise notice the hard way.
  it("names the containers a restart would stop", async () => {
    containersFn.mockResolvedValueOnce(["postgres-dev", "redis-dev"]);
    render(<DockerPage />);
    fireEvent.click(screen.getByRole("button", { name: /restart docker/i }));
    await screen.findByRole("dialog");
    expect(screen.getByText(/postgres-dev, redis-dev/)).toBeTruthy();
    expect(restartFn).not.toHaveBeenCalled();
  });

  it("restarts only after confirmation", async () => {
    render(<DockerPage />);
    fireEvent.click(screen.getByRole("button", { name: /restart docker/i }));
    await screen.findByRole("dialog");
    fireEvent.click(
      within(screen.getByRole("dialog")).getByRole("button", { name: /^restart$/i }),
    );
    await waitFor(() => expect(restartFn).toHaveBeenCalled());
  });

  // Images are only part of the waste: on a real machine 17.35GB of
  // images sat beside 4.65GB of cache and a 4.74GB volume.
  it("surfaces build cache and volumes, not only images", () => {
    render(<DockerPage />);
    expect(screen.getByText(/build cache/i)).toBeTruthy();
    expect(screen.getByText(/volumes/i)).toBeTruthy();
  });

  it("reports what a prune actually freed", async () => {
    render(<DockerPage />);
    fireEvent.click(screen.getByRole("button", { name: /clear…/i }));
    // Through the confirmation now (#852): `reclaim.rs` says "this is a
    // trade the user must make knowingly", and a bare link fired it on
    // click.
    fireEvent.click(screen.getByRole("button", { name: /clear the older cache/i }));
    await waitFor(() => expect(toastSuccess).toHaveBeenCalled());
    expect((toastSuccess.mock.calls[0] as [string])[0]).toMatch(/4\.7 GB|4\.65 GB/);
  });

  /// #852: the cache prune must ASK.
  ///
  /// This page asserts the invariant it was breaking -- "Every other
  /// destructive path on this page already uses Dialog" -- while the cache
  /// prune fired `prune("168h")` from a bare text link. The negative
  /// assertion is the defect.
  it("prunes nothing on the link's own click", () => {
    render(<DockerPage />);
    fireEvent.click(screen.getByRole("button", { name: /clear…/i }));
    expect(pruneFn).not.toHaveBeenCalled();
    expect(screen.getByRole("dialog")).toBeTruthy();
  });

  /// Carries the measurement `reclaim.rs` asks for: "real build durations
  /// went 7m8s -> 1m20s -> 56.9s as the cache warmed". A number the user
  /// can weigh is what separates a knowing trade from a click.
  it("names the cost and the scope before clearing", () => {
    render(<DockerPage />);
    fireEvent.click(screen.getByRole("button", { name: /clear…/i }));
    const dialog = screen.getByRole("dialog");
    // The SCOPE: "clear" beside a total invites reading it as "clear all
    // of that", and the call deliberately keeps the last week.
    expect(within(dialog).getByText(/last 7 days are kept/i)).toBeTruthy();
    expect(within(dialog).getByText(/7m08s to 1m20s to 56\.9s/i)).toBeTruthy();
    // And says nothing is LOST, because nothing is -- overstating a
    // recoverable cost is how users learn to discount the dialogs that
    // describe unrecoverable ones.
    expect(within(dialog).getByText(/nothing is lost/i)).toBeTruthy();
  });

  it("prunes nothing when the confirmation is cancelled", () => {
    render(<DockerPage />);
    fireEvent.click(screen.getByRole("button", { name: /clear…/i }));
    fireEvent.click(screen.getByRole("button", { name: /^cancel$/i }));
    expect(pruneFn).not.toHaveBeenCalled();
  });

  // On a disk-cleanup tool, "No images." reads as "your machine is
  // clean" when the truth is "we could not ask".
  it("reports a failed listing rather than an empty one", () => {
    state.imagesFailed = true;
    render(<DockerPage />);
    expect(screen.queryByText(/no images/i)).toBeNull();
    expect(screen.getByText(/could not read docker images/i)).toBeTruthy();
    expect(screen.getByText(/permission denied/i)).toBeTruthy();
  });

  // The panel leads the page and is the argument for the feature
  // existing; vanishing silently is a wrong answer by omission.
  it("says so when disk usage cannot be read, rather than vanishing", () => {
    state.diskFailed = true;
    render(<DockerPage />);
    expect(screen.getByText(/could not read docker disk usage/i)).toBeTruthy();
  });

  // A failed `docker ps` used to read as "nothing is in use", un-gating
  // removal on images a running container holds.
  it("refuses removal when it cannot tell whether an image is in use", () => {
    state.images = [img({ in_use: null })];
    render(<DockerPage />);
    const btn = screen.getByRole("button", { name: /^remove$/i }) as HTMLButtonElement;
    expect(btn.disabled).toBe(true);
    expect(screen.getByText(/cannot tell if it is in use/i)).toBeTruthy();
  });

  it("keeps an unknown-use image out of the bulk set", () => {
    state.images = [img({ id: "known", in_use: false }), img({ id: "unknown", in_use: null })];
    render(<DockerPage />);
    expect(screen.getByRole("button", { name: /remove 1 stale image/i })).toBeTruthy();
  });

  // Unknown carries the real message and used to be rendered as "not
  // running" with a Start button that cannot help.
  //
  // The detail here is deliberately NOT a permission error: this case is
  // about Unknown carrying its own prose, and using the permission text
  // would have made the assertion pass through the `/permission denied/i`
  // regex #1230 removed rather than through the detail itself.
  it("shows the real reason when Docker cannot be reached", () => {
    state.docker = {
      kind: "unknown",
      detail: "docker did not respond within 20s",
    } as DockerState;
    render(<DockerPage />);
    expect(screen.getByText(/could not talk to docker/i)).toBeTruthy();
    expect(screen.getByText(/did not respond within 20s/i)).toBeTruthy();
    expect(screen.queryByRole("button", { name: /start docker/i })).toBeNull();
  });

  /// The actionable remedy for the most common Linux Docker failure,
  /// reached through the VARIANT rather than through the prose (#1230).
  ///
  /// `DockerState::PermissionDenied` already existed and `cli.rs`
  /// already produced it; the page nonetheless ran `/permission
  /// denied/i` over `Unknown`'s detail to re-derive it. That is the
  /// #1202 defect exactly: a type that exists, is discarded, and is
  /// guessed back from the sentence.
  it("names the docker group fix for the permission-denied state", () => {
    state.docker = { kind: "permission_denied" } as DockerState;
    render(<DockerPage />);
    expect(screen.getByText(/refused the connection/i)).toBeTruthy();
    expect(screen.getByText(/usermod -aG docker/)).toBeTruthy();
    // Starting Docker is not the fix, and offering it sends the user in
    // circles: the daemon is already up, it just will not talk to them.
    expect(screen.queryByRole("button", { name: /start docker/i })).toBeNull();
  });

  /// The sabotage, kept as an assertion: the SAME prose under `Unknown`
  /// must not claim a permission diagnosis.
  ///
  /// This is what makes the test above load-bearing rather than merely
  /// passing. Restore the regex and this fails -- which is the point,
  /// because `Unknown` means the classifier did not recognise the
  /// failure, and printing the docker-group remedy anyway asserts a
  /// cause nobody established. `cli.rs` is the one place that decides,
  /// and it requires the message to name docker too; the regex did not.
  it("does not claim a permission diagnosis for the same prose under unknown", () => {
    state.docker = {
      kind: "unknown",
      detail: "permission denied while trying to connect to the Docker daemon socket",
    } as DockerState;
    render(<DockerPage />);
    // The detail itself still shows, verbatim -- that is Unknown's job.
    expect(screen.getByText(/permission denied while trying to connect/i)).toBeTruthy();
    // But the remedy is the permission-denied STATE's, and this is not it.
    expect(screen.queryByText(/usermod -aG docker/)).toBeNull();
  });

  /// #326: the Builds page was retired, so its one glanceable number
  /// moved beside the cache it describes.
  it("shows cache health next to the build cache it describes", () => {
    state.builds = [
      {
        reference: "r1",
        name: "api",
        status: "completed",
        started: "2026-08-28T00:00:00Z",
        duration_secs: 30,
        total_steps: 10,
        cached_steps: 7,
        context: null,
        revision: null,
      },
    ] as never;
    render(<DockerPage />);
    expect(screen.getByText("70% cached")).toBeTruthy();
  });

  /// A machine that has never built anything has no health to report,
  /// and a confident "0% cached" would be a wrong answer rather than an
  /// absent one.
  it("omits cache health when nothing has been built", () => {
    state.builds = [] as never;
    render(<DockerPage />);
    expect(screen.queryByText(/% cached/)).toBeNull();
    // ...and says nothing about a failure, because there was none. The
    // empty-history arm and the error arm must not be the same arm (#963).
    expect(screen.queryByText(/could not read the build history/i)).toBeNull();
  });

  /// #963. `const { data: builds = [] } = useDockerBuilds(up)` discarded
  /// `isError` entirely -- the literal `= []` shape of #846. `docker buildx
  /// history ls` fails for ordinary reasons on somebody else's machine (the
  /// `buildx` PLUGIN absent or too old, the history feature disabled, a
  /// permission wall on the socket, the 20s ceiling in `docker/cli.rs`), and
  /// the empty array was then read as a measurement: two prop doc comments
  /// asserted "Empty is ordinary".
  ///
  /// So the cache-health figure -- "the number the Builds page existed to
  /// show" -- silently vanished with no explanation, inviting the reader to
  /// treat the last number they saw as still true.
  it("says a failed build history could not be read rather than showing nothing", () => {
    state.images = [img()];
    state.builds = [] as never;
    state.buildsFailed = true;
    render(<DockerPage />);

    // The cache-health SLOT says what happened...
    expect(screen.getByText(/could not read the build history/i)).toBeTruthy();
    // ...and carries no figure, rather than a confident one over no data.
    expect(screen.queryByText(/% cached/)).toBeNull();
    // The images list still renders: one failed query must not take the
    // page with it, which is the whole reason this is a slot rather than
    // an early return.
    expect(screen.getByText("registry/app:13901886")).toBeTruthy();
    // And the disk figures beside it are untouched.
    expect(screen.getByText("Build cache")).toBeTruthy();
  });

  /// The same distinction one level down: an expanded image row showed no
  /// build provenance at all on a rejected history, indistinguishable from
  /// an image that genuinely has none (#963).
  it("says so on an expanded row when the build history could not be read", () => {
    state.images = [img()];
    state.builds = [] as never;
    state.buildsFailed = true;
    render(<DockerPage />);

    fireEvent.click(screen.getByText("registry/app:13901886"));
    expect(screen.getByText(/build history could not be read/i)).toBeTruthy();
  });
});

/// #2157: only `data` was read, so a failure looked like having no volumes.
describe("a failed volumes read", () => {
  it("is said with a retry when nothing was read before", () => {
    state.volumes = undefined;
    state.volumesFailed = true;
    render(<DockerPage />);
    const alert = screen.getByRole("alert");
    expect(alert.textContent).toContain("Could not read Docker volumes");
    expect(alert.textContent).toContain("volume listing timed out");
    expect(screen.queryByText(/earlier read/)).toBeNull();
    fireEvent.click(within(alert).getByRole("button", { name: /try again/i }));
    expect(refetchVolumesFn).toHaveBeenCalledOnce();
  });

  it("keeps the earlier rows, says so, and removes nothing from them", () => {
    state.volumes = [{ name: "orphan-vol", size_bytes: 1_000_000 }];
    const { rerender } = render(<DockerPage />);
    // Open when the refresh fails: the confirmation closes for good.
    fireEvent.click(screen.getByRole("button", { name: "Remove" }));
    expect(screen.getByText("Delete this volume?")).toBeTruthy();
    state.volumesFailed = true;
    rerender(<DockerPage />);
    expect(screen.queryByText("Delete this volume?")).toBeNull();
    expect(screen.getByRole("alert").textContent).toContain("Could not read Docker volumes");
    expect(screen.getByText("orphan-vol")).toBeTruthy();
    expect(screen.getByText(/volumes below are from an earlier read/)).toBeTruthy();
    expect(screen.getByRole<HTMLButtonElement>("button", { name: "Remove" }).disabled).toBe(true);
    state.volumesFailed = false;
    rerender(<DockerPage />);
    expect(screen.queryByText("Delete this volume?")).toBeNull();
    expect(screen.getByRole<HTMLButtonElement>("button", { name: "Remove" }).disabled).toBe(false);
  });
});

describe("removing a dangling volume", () => {
  /// `window.confirm` does not work in the Tauri webview: it returned
  /// falsy, the handler took its early return, and the click did nothing
  /// at all -- no removal, no error, no toast.
  ///
  /// Asserting the COMMAND is called is the point. A test that only
  /// checked the dialog opens would pass against the broken code too.
  it("calls the removal after the confirmation is accepted", async () => {
    state.volumes = [{ name: "orphan-vol", size_bytes: 1_000_000 }];
    render(<DockerPage />);

    fireEvent.click(screen.getByRole("button", { name: "Remove" }));
    // A real dialog, not a native one.
    expect(screen.getByText("Delete this volume?")).toBeTruthy();

    fireEvent.click(screen.getByRole("button", { name: "Delete" }));
    await waitFor(() => expect(removeVolumeFn).toHaveBeenCalledWith("orphan-vol"));
  });

  it("removes nothing when the confirmation is cancelled", () => {
    state.volumes = [{ name: "orphan-vol", size_bytes: 1_000_000 }];
    render(<DockerPage />);
    fireEvent.click(screen.getByRole("button", { name: "Remove" }));
    fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
    expect(removeVolumeFn).not.toHaveBeenCalled();
    expect(screen.queryByText("Delete this volume?")).toBeNull();
  });
});
