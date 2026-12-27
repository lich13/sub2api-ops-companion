// @vitest-environment jsdom
import { act } from "react";
import { createRoot } from "react-dom/client";
import { expect, it, vi } from "vitest";
import type { ViewState } from "./types";

vi.mock("./bridge", () => ({ command: vi.fn() }));
import { command } from "./bridge";
import ConnectionView from "./ConnectionView";

it("shows why the settings are gone until an attempt reports its own failure", async () => {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  const box = document.createElement("div");
  const root = createRoot(box);
  const onError = vi.fn();
  const show = (connected: boolean) =>
    act(async () =>
      root.render(
        <ConnectionView
          state={
            {
              connected,
              error: "设置文件无法读取",
              preferences: { base_url: "", connections: [] },
            } as unknown as ViewState
          }
          onError={onError}
        />,
      ),
    );
  const notice = () => box.querySelector('[role="alert"]')?.textContent;

  await show(true);
  expect(notice()).toBeUndefined();
  await show(false);
  expect(notice()).toBe("设置文件无法读取");

  vi.mocked(command).mockRejectedValueOnce(new Error("连接暂时中断"));
  await act(async () => {
    box
      .querySelector("form")!
      .dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
  });
  expect(onError).toHaveBeenCalledOnce();
  expect(notice()).toBeUndefined();
  await act(async () => root.unmount());
});
