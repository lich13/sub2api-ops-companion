// @vitest-environment jsdom
import { act } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, expect, it, vi } from "vitest";
import { onBackButtonPress } from "@tauri-apps/api/app";
import { api, command, subscribe } from "./bridge";
import App from "./main";
import type { ViewState } from "./types";

vi.mock("./bridge", () => ({
  api: vi.fn(),
  command: vi.fn(),
  subscribe: vi.fn(),
  preview: false,
}));
vi.mock("@tauri-apps/api/app", () => ({
  onBackButtonPress: vi.fn(),
  getVersion: vi.fn(async () => "0.0.0"),
}));
vi.mock("@tauri-apps/api/event", () => ({
  listen: vi.fn(async () => () => {}),
}));
Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });

afterEach(() => {
  Reflect.deleteProperty(window, "__TAURI_INTERNALS__");
});

it("registers Back once: it closes the open sheet, then returns to the accounts page, then leaves the app", async () => {
  Object.assign(window, { __TAURI_INTERNALS__: {} });
  const unregister = vi.fn(async () => {});
  vi.mocked(onBackButtonPress).mockResolvedValue({ unregister } as never);
  vi.mocked(subscribe).mockResolvedValue(() => {});
  vi.mocked(command).mockImplementation(
    async (...[name]: Parameters<typeof command>) =>
      (name === "get_state"
        ? ({
            foreground: true,
            connected: true,
            online: true,
            error: "",
            preferences: { base_url: "https://fixture.invalid" },
            snapshot: {
              observed_at: "2026-10-01T03:00:00Z",
              accounts: [],
              groups: [],
              errors: [],
              recoveries: [],
            },
          } satisfies ViewState)
        : undefined) as never,
  );
  vi.mocked(api).mockImplementation(
    async (_method, path) =>
      (path === "/quota-refresh"
        ? { status: "idle", items: [], total: 0, completed: 0 }
        : { items: [], next_cursor: null }) as never,
  );
  const container = document.createElement("div");
  document.body.append(container);
  const root = createRoot(container);
  await act(async () => root.render(<App />));
  const title = () =>
    container.querySelector(".breadcrumb strong")?.textContent;
  const click = async (selector: string, text: string) =>
    act(async () =>
      [...container.querySelectorAll<HTMLButtonElement>(selector)]
        .find((button) => button.textContent?.trim() === text)!
        .click(),
    );
  const back = async () =>
    act(async () => vi.mocked(onBackButtonPress).mock.calls[0][0]({} as never));
  const left = () =>
    vi.mocked(command).mock.calls.filter(([name]) => name === "background");

  await click(".bottom-nav button", "事件");
  await click(".bottom-nav button", "账号");
  await click(".account-toolbar button", "分组动态");
  expect(container.querySelector(".mobile-groups-surface")).not.toBeNull();
  await back();
  expect(container.querySelector(".mobile-groups-surface")).toBeNull();
  expect(left()).toHaveLength(0);

  await click(".bottom-nav button", "事件");
  expect(title()).toBe("事件");
  await back();
  expect(title()).toBe("账号");
  expect(left()).toHaveLength(0);
  await back();
  expect(left()).toHaveLength(1);

  expect(onBackButtonPress).toHaveBeenCalledOnce();
  expect(unregister).not.toHaveBeenCalled();
  await act(async () => root.unmount());
  container.remove();
  expect(unregister).toHaveBeenCalledOnce();
});
