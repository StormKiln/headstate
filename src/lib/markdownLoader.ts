import type { ComponentType } from "react";

export type MarkdownRendererType = ComponentType<{ children: string }>;

let renderer: MarkdownRendererType | null = null;
let loading: Promise<void> | null = null;

/// Load the Markdown renderer, once. Never rejects.
///
/// A view that is about to show Markdown calls this while its own data is
/// still loading, so the text is formatted the first time it is drawn.
///
/// A load that failed is forgotten, so the next Markdown to mount asks
/// again; what is already on screen stays readable as plain text.
export function loadMarkdown(): Promise<void> {
  loading ??= import("@/components/MarkdownRenderer").then(
    (m) => {
      renderer = m.MarkdownRenderer;
    },
    (error: unknown) => {
      loading = null;
      console.error("Could not load the Markdown renderer", error);
    },
  );
  return loading;
}

/// The renderer, or null until it has loaded.
export function loadedMarkdown(): MarkdownRendererType | null {
  return renderer;
}
