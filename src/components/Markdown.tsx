import { useEffect, useState } from "react";
import { loadedMarkdown, loadMarkdown } from "@/lib/markdownLoader";

/// Markdown from GitHub, GitLab, a CLAUDE.md or a help topic, sanitised by
/// `MarkdownRenderer`.
///
/// The renderer is its own chunk (#2143): it carries an HTML parser that
/// `HelpButton`, on most pages, was putting in the launch bundle for help
/// text nobody had opened. Until it arrives this shows the source as plain
/// text -- a text node, so nothing in it can run.
///
/// Not `lazy` and `Suspense`: React holds a revealed fallback on screen for
/// 300ms, which would show raw Markdown for that long after a chunk that
/// takes a few.
///
/// Both forms carry `data-pr-find-text`. Find in pull request searches what
/// is on screen, and re-reads it when the formatted text replaces the plain
/// text (`PrFind`'s observer).
export function Markdown({ children }: { children: string }) {
  const [Rendered, setRendered] = useState(loadedMarkdown);
  useEffect(() => {
    if (Rendered) return;
    let live = true;
    void loadMarkdown().then(() => {
      if (live) setRendered(loadedMarkdown);
    });
    return () => {
      live = false;
    };
  }, [Rendered]);
  return Rendered ? (
    <Rendered>{children}</Rendered>
  ) : (
    <div
      data-pr-find-text
      className="whitespace-pre-wrap break-words text-sm leading-relaxed text-[#e6edf3]"
    >
      {children}
    </div>
  );
}
