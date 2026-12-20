import { useFilters, type View } from "@/store/filters";
import { useUiPrefs } from "@/api/hooks";

/// The pages that can remove things. One list for the signpost and for the
/// home scan's "Already handled by Headstate" links, so the two never name a
/// different set. Virtualenvs are a section of the Artifacts page, not a
/// view of their own, so there is no fourth entry.
export const RECLAIM_TARGETS: ReadonlyArray<{ view: View; label: string; what: string }> = [
  { view: "worktrees", label: "Worktrees", what: "agent worktrees and their build output" },
  { view: "artifacts", label: "Artifacts", what: "build directories and Poetry virtualenvs" },
  { view: "docker", label: "Docker", what: "images, volumes and build cache" },
];

/// The targets the reader's view settings leave visible, and how to go there.
export function useReclaimTargets() {
  const setView = useFilters((f) => f.setView);
  const { prefs } = useUiPrefs();
  const hidden = new Set(prefs?.hidden_views ?? []);
  return {
    setView,
    isHidden: (view: string) => hidden.has(view as View),
    offered: RECLAIM_TARGETS.filter((t) => !hidden.has(t.view)),
  };
}
