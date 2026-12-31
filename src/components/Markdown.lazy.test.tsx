import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { settle } from "@/test/settle";
import { PrFind } from "./PrFind";

/// The renderer is its own chunk (#2143). Every other suite preloads it;
/// this one is about the time before it arrives, and a load that fails.
vi.mock("@tauri-apps/plugin-opener", () => ({ openUrl: vi.fn() }));

let Markdown: typeof import("./Markdown").Markdown;
let release: () => void;
let fail: boolean;

beforeEach(async () => {
  fail = false;
  const gate = new Promise<void>((resolve) => { release = resolve; });
  vi.resetModules();
  vi.doMock("./MarkdownRenderer", async (original) => {
    await gate;
    if (fail) throw new Error("chunk missing");
    return original();
  });
  ({ Markdown } = await import("./Markdown"));
});
afterEach(() => {
  cleanup();
  vi.doUnmock("./MarkdownRenderer");
  vi.restoreAllMocks();
});

it("shows the source as text until the renderer arrives, then formats it", async () => {
  const view = render(<Markdown>{'Some **bold** text <img src="x">'}</Markdown>);
  expect(view.container.textContent).toBe('Some **bold** text <img src="x">');
  // A text node: nothing in an untrusted body may become an element.
  expect(view.container.querySelector("img, strong")).toBeNull();
  release();
  await settle();
  await screen.findByText("bold");
  expect(view.container.querySelector("strong")?.textContent).toBe("bold");
});

it("Find in pull request finds text formatted after the search was typed", async () => {
  render(<PrFind><Markdown>{"needle **phrase** and `needle` <!-- needle -->"}</Markdown></PrFind>);
  fireEvent.click(screen.getByRole("button", { name: "Find in pull request" }));
  const box = screen.getByRole("searchbox");
  // On screen now, markup and all.
  fireEvent.change(box, { target: { value: "needle" } });
  await screen.findByText("1 of 3");
  // Split by the markup, so only the formatted text has it.
  fireEvent.change(box, { target: { value: "needle phrase" } });
  await screen.findByText("0 matches");
  release();
  await screen.findByText("1 of 1");
  // And the comment the source showed is not on screen to be found.
  fireEvent.change(box, { target: { value: "needle" } });
  await screen.findByText("1 of 2");
});

it("keeps the text when the renderer cannot be loaded, and asks again next time", async () => {
  const logged = vi.spyOn(console, "error").mockImplementation(() => {});
  fail = true;
  const view = render(<Markdown>{"Some **bold** text"}</Markdown>);
  release();
  await vi.waitFor(() => expect(logged).toHaveBeenCalledWith("Could not load the Markdown renderer", expect.anything()));
  await act(async () => {});
  expect(view.container.textContent).toBe("Some **bold** text");

  fail = false;
  view.unmount();
  render(<Markdown>{"Some **bold** text"}</Markdown>);
  expect((await screen.findByText("bold")).tagName).toBe("STRONG");
});
