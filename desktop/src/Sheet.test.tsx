// @vitest-environment jsdom
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { handleBack } from "./mobile";
import { Sheet } from "./Sheet";

Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });

let container: HTMLDivElement;
let root: Root;
const onEscape = vi.fn(),
  onBack = vi.fn(),
  onBackdrop = vi.fn(),
  fallback = vi.fn();

beforeEach(() => {
  vi.clearAllMocks();
  container = document.createElement("div");
  document.body.append(container);
  root = createRoot(container);
});
afterEach(async () => {
  await act(async () => root.unmount());
  container.remove();
});

async function mount(locked: boolean) {
  await act(async () =>
    root.render(
      <Sheet
        label="示例"
        className="example-sheet"
        locked={locked}
        onEscape={onEscape}
        onBack={onBack}
        onBackdrop={onBackdrop}
      >
        <button>内容</button>
      </Sheet>,
    ),
  );
}

async function closeEveryWay() {
  const escape = new KeyboardEvent("keydown", {
    key: "Escape",
    bubbles: true,
    cancelable: true,
  });
  await act(async () => {
    container.querySelector("button")!.dispatchEvent(escape);
    handleBack(fallback);
    container
      .querySelector(".modal-backdrop")!
      .dispatchEvent(new MouseEvent("click", { bubbles: true }));
  });
  return escape;
}

it("routes Escape, Back and a backdrop press to their own handlers", async () => {
  await mount(false);
  expect(document.activeElement).toBe(container.querySelector("button"));
  const escape = await closeEveryWay();
  expect(escape.defaultPrevented).toBe(true);
  expect(onEscape).toHaveBeenCalledOnce();
  expect(onBack).toHaveBeenCalledOnce();
  expect(onBackdrop).toHaveBeenCalledOnce();
  expect(fallback).not.toHaveBeenCalled();

  await act(async () => container.querySelector("button")!.click());
  expect(onBackdrop).toHaveBeenCalledOnce();
});

it("ignores every way out while locked and still keeps Back away from the page", async () => {
  await mount(true);
  const escape = await closeEveryWay();
  expect(escape.defaultPrevented).toBe(true);
  expect(onEscape).not.toHaveBeenCalled();
  expect(onBack).not.toHaveBeenCalled();
  expect(onBackdrop).not.toHaveBeenCalled();
  expect(fallback).not.toHaveBeenCalled();
});
