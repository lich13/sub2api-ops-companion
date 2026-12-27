// @vitest-environment jsdom
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { api, command, subscribe } from "./bridge";
import { BridgeError } from "./bridgeError";
import App from "./main";
import type { Account, Config, ConfigSection, ViewState } from "./types";

vi.mock("./bridge", () => ({
  api: vi.fn(),
  command: vi.fn(),
  subscribe: vi.fn(),
  preview: true,
}));
Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });

const account = (
  id: number,
  type: "oauth" | "apikey",
  platform = "openai",
): Account => ({
  id,
  name: `Fixture ${id}`,
  type,
  platform,
  priority: id,
  status: "active",
  schedulable: true,
  available: true,
  group_ids: [],
  blockers: [],
  version: "a".repeat(64),
  operation_versions: {},
  last_success_at: null,
  last_error_at: null,
  last_error_id: null,
  last_error_code: null,
  last_error_status: null,
  error_message: "",
  success_after_error: false,
});

let container: HTMLDivElement;
let root: Root;
let initial: ViewState;
let config: Config;
let receive: (value: ViewState) => void;

beforeEach(() => {
  vi.resetAllMocks();
  vi.mocked(subscribe).mockImplementation(async (callback) => {
    receive = callback;
    return () => {};
  });
  initial = {
    connected: true,
    online: true,
    foreground: true,
    error: "",
    preferences: {
      base_url: "https://example.invalid",
    },
    snapshot: {
      observed_at: "2026-10-08T00:00:00Z",
      accounts: [
        account(1, "oauth"),
        account(2, "oauth"),
        account(11, "apikey"),
        account(21, "apikey", "grok"),
      ],
      groups: [],
      errors: [],
      recoveries: [],
    },
  };
  config = {
    oauth: {
      revision: "oauth-r1",
      oauth_recovery_monitor_enabled: true,
      oauth_auto_reset_credit_enabled: false,
      oauth_early_reset_enabled: false,
      oauth_early_reset_interval_seconds: 60,
      oauth_daily_test_enabled: false,
      oauth_daily_test_time: "09:00",
      oauth_usage_refresh_concurrency: 3,
      connection_test_retry_interval_seconds: 10,
      connection_test_max_retries: 3,
      oauth_recovery_test_concurrency: 2,
      oauth_recovery_test_model_id: "fixture-model",
      model_detection_model_id: "gpt-6-luna",
      oauth_recovery_connection_account_ids: [1],
      oauth_recovery_model_account_ids: [2],
    },
    bark: { revision: "bark-r1", enabled: false },
  };
  vi.mocked(command).mockImplementation(
    async (...[name]: Parameters<typeof command>) =>
      name === "get_state" ? (initial as never) : (undefined as never),
  );
  vi.mocked(api).mockImplementation(async (method, path) => {
    if (method === "GET" && path === "/quota-refresh")
      return { status: "idle", items: [], total: 0, completed: 0 } as never;
    if (method === "GET" && path === "/config") return config as never;
    if (method === "GET" && path === "/proxy-management")
      return { items: [], page: 1, page_size: 20, total: 0, pages: 0 } as never;
    if (method === "GET" && path === "/sub2api-config")
      return { available: false, editable: false, reason: "fixture" } as never;
    throw new Error(`Unexpected fixture request: ${method} ${path}`);
  });
  container = document.createElement("div");
  document.body.append(container);
  root = createRoot(container);
});

afterEach(async () => {
  await act(async () => root.unmount());
  container.remove();
});

async function openFeatures() {
  await act(async () => root.render(<App />));
  const nav = [
    ...container.querySelectorAll<HTMLButtonElement>(".bottom-nav button"),
  ].find((button) => button.textContent === "功能")!;
  await act(async () => nav.click());
  await act(async () => {
    await vi.dynamicImportSettled();
  });
}

function form(title: string) {
  return [...container.querySelectorAll<HTMLFormElement>("form")].find(
    (node) => node.querySelector("h2")?.textContent === title,
  )!;
}

function saveButton(target: HTMLFormElement) {
  return [...target.querySelectorAll<HTMLButtonElement>("button")].find(
    (button) => button.textContent === "保存",
  )!;
}

const writes = () =>
  vi.mocked(api).mock.calls.filter(([method]) => method !== "GET");

describe("feature settings drafts", () => {
  it("keeps early reset independent, validates its interval and retains a failed save", async () => {
    config.oauth.oauth_recovery_monitor_enabled = false;
    await openFeatures();
    const target = form("恢复、测活与模型检测");
    const toggle = target.querySelector<HTMLButtonElement>(
      '[aria-label="提前重置检测"]',
    )!;
    const input = [...target.querySelectorAll("label.field")]
      .find((node) => node.textContent?.includes("检测间隔（秒）"))!
      .querySelector<HTMLInputElement>("input")!;
    expect(toggle.getAttribute("aria-checked")).toBe("false");
    expect(input.value).toBe("60");
    expect(input.disabled).toBe(true);
    expect(input.min).toBe("2");
    await act(async () => toggle.click());
    expect(input.disabled).toBe(false);
    const fill = async (value: string) =>
      act(async () => {
        Object.getOwnPropertyDescriptor(
          HTMLInputElement.prototype,
          "value",
        )!.set!.call(input, value);
        input.dispatchEvent(new Event("input", { bubbles: true }));
      });
    await fill("");
    expect(input.value).toBe("");
    await fill("1");
    expect(input.checkValidity()).toBe(false);
    await fill("2");
    expect(input.checkValidity()).toBe(true);
    const original = vi.mocked(api).getMockImplementation()!;
    vi.mocked(api).mockImplementation(async (method, path, body) => {
      if (method === "PUT" && path === "/config/oauth")
        throw new Error("fixture save failed");
      return original(method, path, body);
    });
    await act(async () => saveButton(target).click());
    expect(container.textContent).toContain("fixture save failed");
    expect(input.value).toBe("2");
    expect(toggle.getAttribute("aria-checked")).toBe("true");
    expect(saveButton(target).disabled).toBe(false);
    vi.mocked(api).mockImplementation(async (method, path, body) =>
      method === "PUT" && path === "/config/oauth"
        ? ({
            ...config.oauth,
            revision: "oauth-r2",
            oauth_early_reset_enabled: true,
            oauth_early_reset_interval_seconds: 2,
          } as never)
        : original(method, path, body),
    );
    await act(async () => saveButton(target).click());
    expect(writes().at(-1)).toEqual([
      "PUT",
      "/config/oauth",
      {
        expected_revision: "oauth-r1",
        changes: {
          oauth_early_reset_enabled: true,
          oauth_early_reset_interval_seconds: 2,
        },
      },
    ]);
    expect(saveButton(target).disabled).toBe(true);
  });

  it("saves shared retry controls including zero without exposing the retired batch cap", async () => {
    await openFeatures();
    const target = form("恢复、测活与模型检测");
    const field = (label: string) =>
      [...target.querySelectorAll("label.field")]
        .find((node) => node.textContent?.includes(label))!
        .querySelector<HTMLInputElement>("input")!;
    expect(target.textContent).not.toContain("单轮账号上限");
    expect(field("连接测试重试间隔").value).toBe("10");
    expect(field("连接测试最大重试次数").value).toBe("3");
    for (const [label, value] of [
      ["连接测试重试间隔", "7"],
      ["连接测试最大重试次数", "0"],
    ]) {
      await act(async () => {
        const input = field(label);
        Object.getOwnPropertyDescriptor(
          HTMLInputElement.prototype,
          "value",
        )!.set!.call(input, value);
        input.dispatchEvent(new Event("input", { bubbles: true }));
      });
    }
    const original = vi.mocked(api).getMockImplementation()!;
    vi.mocked(api).mockImplementation(async (method, path, body) =>
      method === "PUT" && path === "/config/oauth"
        ? ({
            ...config.oauth,
            revision: "oauth-r2",
            connection_test_retry_interval_seconds: 7,
            connection_test_max_retries: 0,
          } as never)
        : original(method, path, body),
    );
    await act(async () => saveButton(target).click());
    expect(writes()).toEqual([
      [
        "PUT",
        "/config/oauth",
        {
          expected_revision: "oauth-r1",
          changes: {
            connection_test_retry_interval_seconds: 7,
            connection_test_max_retries: 0,
          },
        },
      ],
    ]);
  });

  it("saves a platform's sample count only on submit", async () => {
    config.oauth.model_detection_platforms = {
      openai: { sample_count: 1 },
    };
    await openFeatures();
    const target = form("恢复、测活与模型检测");
    expect(target.textContent).not.toContain("检测源");
    for (const platform of ["Claude", "Grok", "DeepSeek"])
      expect(
        target.querySelector<HTMLSelectElement>(
          `[aria-label="${platform} 定时采样组数"]`,
        )!.value,
      ).toBe("1");
    const count = target.querySelector<HTMLSelectElement>(
      '[aria-label="OpenAI 定时采样组数"]',
    )!;
    expect(count.value).toBe("1");
    await act(async () => {
      count.value = "3";
      count.dispatchEvent(new Event("change", { bubbles: true }));
    });
    expect(writes()).toEqual([]);
    const original = vi.mocked(api).getMockImplementation()!;
    vi.mocked(api).mockImplementation(async (method, path, body) =>
      method === "PUT" && path === "/config/oauth"
        ? ({
            ...config.oauth,
            revision: "oauth-r2",
            model_detection_platforms: {
              openai: { sample_count: 3 },
            },
          } as never)
        : original(method, path, body),
    );
    await act(async () => saveButton(target).click());
    expect(writes()).toEqual([
      [
        "PUT",
        "/config/oauth",
        {
          expected_revision: "oauth-r1",
          changes: {
            model_detection_platforms: {
              openai: { sample_count: 3 },
            },
          },
        },
      ],
    ]);
  });
  it("keeps unsubmitted recovery fields across all three feature tabs", async () => {
    await openFeatures();
    const target = form("恢复、测活与模型检测");
    const model = [...target.querySelectorAll("label.field")]
      .find((n) => n.textContent?.includes("自动检测模型"))!
      .querySelector("input")!;
    await act(async () => {
      Object.getOwnPropertyDescriptor(
        HTMLInputElement.prototype,
        "value",
      )!.set!.call(model, "draft-model");
      model.dispatchEvent(new Event("input", { bubbles: true }));
    });
    for (const name of ["ip", "sub2api", "recovery"])
      await act(async () =>
        container
          .querySelector<HTMLButtonElement>(`#feature-tab-${name}`)!
          .click(),
      );
    expect(model.value).toBe("draft-model");
    expect(writes()).toEqual([]);
    expect(
      container
        .querySelector("#feature-panel-recovery")
        ?.hasAttribute("hidden"),
    ).toBe(false);
    expect(
      container.querySelector("#feature-panel-ip")?.hasAttribute("hidden"),
    ).toBe(true);
  });

  it("leaves hidden pages alone until they are shown again, with their drafts and the latest state", async () => {
    const page = (name: string) =>
      container.querySelector<HTMLElement>(`[data-page="${name}"]`)!;
    const visit = async (label: string) =>
      act(async () =>
        [...container.querySelectorAll<HTMLButtonElement>(".bottom-nav button")]
          .find((button) => button.textContent === label)!
          .click(),
      );
    await openFeatures();
    const draft = [...page("features").querySelectorAll("label.field")]
      .find((n) => n.textContent?.includes("自动检测模型"))!
      .querySelector("input")!;
    await act(async () => {
      Object.getOwnPropertyDescriptor(
        HTMLInputElement.prototype,
        "value",
      )!.set!.call(draft, "draft-model");
      draft.dispatchEvent(new Event("input", { bubbles: true }));
    });
    await visit("设置");
    await visit("账号");

    const next = structuredClone(initial);
    next.preferences.connections = [
      { name: "Added fixture", base_url: "https://added.example.invalid" },
    ];
    next.snapshot!.accounts[0].name = "Renamed fixture";
    await act(async () => receive(next));
    expect(container.querySelector(".table-wrap")?.textContent).toContain(
      "Renamed fixture",
    );
    expect(page("features").textContent).not.toContain("Renamed fixture");
    expect(page("settings").textContent).not.toContain("Added fixture");

    await visit("功能");
    expect(page("features").textContent).toContain("Renamed fixture");
    expect(draft.isConnected).toBe(true);
    expect(draft.value).toBe("draft-model");
    await visit("设置");
    expect(page("settings").textContent).toContain("Added fixture");
  });

  it("shows recovery settings without retired model-config tab or Key fallback controls", async () => {
    await openFeatures();
    expect(form("恢复、测活与模型检测")).toBeDefined();
    expect(container.querySelector("#feature-tab-models")).toBeNull();
    expect(container.textContent).not.toContain("模型配置");
    expect(container.textContent).not.toContain("Key 调度回退");
    expect(container.querySelector(".fallback-account")).toBeNull();
    expect(writes()).toEqual([]);
  });
  it("saves mutually exclusive recovery modes together without changing the automatic card-use setting", async () => {
    await openFeatures();
    const target = form("恢复、测活与模型检测");
    const columns = () => [
      ...target.querySelectorAll(".recovery-columns fieldset"),
    ];
    const input = (column: number, name: string) =>
      [...columns()[column].querySelectorAll("label")]
        .find((node) => node.textContent?.includes(name))!
        .querySelector<HTMLInputElement>('input[type="checkbox"]')!;
    expect(input(0, "Fixture 1").checked).toBe(true);
    expect(input(1, "Fixture 2").checked).toBe(true);
    await act(async () => input(1, "Fixture 1").click());
    expect(input(0, "Fixture 1").checked).toBe(false);
    expect(input(1, "Fixture 1").checked).toBe(true);
    expect(input(1, "Fixture 2").checked).toBe(true);
    expect(writes()).toEqual([]);
    expect(config.oauth.oauth_recovery_connection_account_ids).toEqual([1]);
    expect(config.oauth.oauth_recovery_model_account_ids).toEqual([2]);
    const original = vi.mocked(api).getMockImplementation()!;
    vi.mocked(api).mockImplementation(async (method, path, body) => {
      if (method === "PUT" && path === "/config/oauth")
        return {
          ...config.oauth,
          revision: "oauth-r2",
          oauth_recovery_connection_account_ids: [],
          oauth_recovery_model_account_ids: [2, 1],
        } as never;
      return original(method, path, body);
    });
    await act(async () => saveButton(target).click());
    expect(writes()).toEqual([
      [
        "PUT",
        "/config/oauth",
        {
          expected_revision: "oauth-r1",
          changes: {
            oauth_recovery_connection_account_ids: [],
            oauth_recovery_model_account_ids: [2, 1],
          },
        },
      ],
    ]);
    expect(
      target
        .querySelector('[aria-label="7d 100% 且 429 时自动用卡"]')
        ?.getAttribute("aria-checked"),
    ).toBe("false");
    expect(saveButton(target).disabled).toBe(true);
  });

  it("defaults and saves the global automatic detection model in feature settings", async () => {
    await openFeatures();
    const target = form("恢复、测活与模型检测");
    const field = [
      ...target.querySelectorAll<HTMLLabelElement>("label.field"),
    ].find((node) => node.textContent?.includes("自动检测模型"))!;
    const model = field.querySelector<HTMLInputElement>("input")!;
    expect(field.textContent).toContain("自动检测模型");
    expect(target.textContent).not.toContain(
      "当前 Companion 连接内统一使用此模型",
    );
    expect(model.value).toBe("gpt-6-luna");

    await act(async () => {
      Object.getOwnPropertyDescriptor(
        HTMLInputElement.prototype,
        "value",
      )!.set!.call(model, "fixture-model");
      model.dispatchEvent(new Event("input", { bubbles: true }));
    });
    expect(writes()).toEqual([]);
    expect(config.oauth.model_detection_model_id).toBe("gpt-6-luna");

    const original = vi.mocked(api).getMockImplementation()!;
    vi.mocked(api).mockImplementation(async (method, path, body) => {
      if (method === "PUT" && path === "/config/oauth")
        return {
          ...config.oauth,
          revision: "oauth-r2",
          model_detection_model_id: "fixture-model",
        } as never;
      return original(method, path, body);
    });
    await act(async () => saveButton(target).click());

    expect(writes()).toEqual([
      [
        "PUT",
        "/config/oauth",
        {
          expected_revision: "oauth-r1",
          changes: { model_detection_model_id: "fixture-model" },
        },
      ],
    ]);
    expect(config.oauth.model_detection_model_id).toBe("gpt-6-luna");
    expect(saveButton(target).disabled).toBe(true);
    expect(target.querySelector("fieldset")?.disabled).toBe(false);
  });
});

it("selects source models independently, refreshes explicitly and keeps typed IDs", async () => {
  const original = vi.mocked(api).getMockImplementation()!;
  let resolveOld!: (value: unknown) => void;
  vi.mocked(api).mockImplementation(async (method, path, body) => {
    if (path === "/accounts/1/models?purpose=model_test")
      return new Promise((resolve) => {
        resolveOld = resolve;
      }) as never;
    if (path === "/accounts/2/models?purpose=model_test")
      return [{ id: "fixture-source-two" }] as never;
    if (path === "/accounts/2/models?purpose=model_test&refresh=true")
      return [{ id: "fixture-refreshed" }] as never;
    return original(method, path, body);
  });
  await openFeatures();
  const source = container.querySelector<HTMLSelectElement>(
    '[aria-label="测活模型来源账号"]',
  )!;
  const select = async (value: string) => {
    await act(async () => {
      source.value = value;
      source.dispatchEvent(new Event("change", { bubbles: true }));
    });
  };
  await select("1");
  await select("2");
  await act(async () => resolveOld([{ id: "fixture-obsolete" }]));
  expect(
    [...container.querySelectorAll("datalist option")].map((node) =>
      node.getAttribute("value"),
    ),
  ).toEqual(["fixture-source-two"]);
  expect(
    container.querySelector<HTMLInputElement>('[aria-label="测活模型"]')!.value,
  ).toBe("fixture-model");
  await act(async () =>
    container
      .querySelector<HTMLButtonElement>('[aria-label="刷新测活模型列表"]')!
      .click(),
  );
  expect(
    container.querySelector("datalist option")?.getAttribute("value"),
  ).toBe("fixture-refreshed");
  expect(writes()).toEqual([]);
  expect(container.textContent).not.toContain("次数不含首次执行");
  const autoSource = container.querySelector<HTMLSelectElement>(
    '[aria-label="自动检测模型来源账号"]',
  )!;
  expect(autoSource.value).toBe("");
  for (const [label, value] of [
    ["测活模型", "fixture-manual-recovery"],
    ["自动检测模型", "fixture-manual-detection"],
  ]) {
    await act(async () => {
      const input = container.querySelector<HTMLInputElement>(
        `[aria-label="${label}"]`,
      )!;
      Object.getOwnPropertyDescriptor(
        HTMLInputElement.prototype,
        "value",
      )!.set!.call(input, value);
      input.dispatchEvent(new Event("input", { bubbles: true }));
    });
  }
  const read = vi.mocked(api).getMockImplementation()!;
  vi.mocked(api).mockImplementation(async (method, path, body) =>
    method === "PUT" && path === "/config/oauth"
      ? ({
          ...config.oauth,
          revision: "oauth-r2",
          oauth_recovery_test_model_id: "fixture-manual-recovery",
          model_detection_model_id: "fixture-manual-detection",
        } as never)
      : read(method, path, body),
  );
  await act(async () => saveButton(form("恢复、测活与模型检测")).click());
  expect(writes()).toEqual([
    [
      "PUT",
      "/config/oauth",
      {
        expected_revision: "oauth-r1",
        changes: {
          oauth_recovery_test_model_id: "fixture-manual-recovery",
          model_detection_model_id: "fixture-manual-detection",
        },
      },
    ],
  ]);
});

it("offers a retry when settings cannot be read and rereads them once back online", async () => {
  const read = vi.mocked(api).getMockImplementation()!;
  let reads = 0;
  vi.mocked(api).mockImplementation(async (method, path, body) => {
    if (method === "GET" && path === "/config" && reads++ < 2)
      throw new Error("配置读取失败");
    return read(method, path, body);
  });
  await openFeatures();
  const failure = () =>
    container.querySelector<HTMLElement>('[data-page="features"] > .bad-text');
  expect(failure()?.textContent).toContain("配置读取失败");
  expect(container.querySelector(".toast")).toBeNull();

  await act(async () => failure()!.querySelector("button")!.click());
  expect(reads).toBe(2);
  expect(failure()?.textContent).toContain("配置读取失败");

  await act(async () => receive({ ...initial, online: false }));
  await act(async () => receive({ ...initial, online: true }));
  await act(async () => {
    await vi.dynamicImportSettled();
  });
  expect(reads).toBe(3);
  expect(failure()).toBeNull();
  expect(form("恢复、测活与模型检测")).toBeTruthy();
});

it("rereads settings after a read was cut off by going to the background", async () => {
  const read = vi.mocked(api).getMockImplementation()!;
  let reads = 0;
  vi.mocked(api).mockImplementation(async (method, path, body) => {
    if (method === "GET" && path === "/config" && reads++ < 1)
      throw new BridgeError({ code: "background", message: "应用已进入后台" });
    return read(method, path, body);
  });
  await openFeatures();
  expect(
    container.querySelector('[data-page="features"] > .bad-text'),
  ).toBeNull();

  await act(async () => receive({ ...initial, foreground: false }));
  await act(async () => receive({ ...initial, foreground: true }));
  await act(async () => {
    await vi.dynamicImportSettled();
  });
  expect(reads).toBe(2);
  expect(form("恢复、测活与模型检测")).toBeTruthy();
});

it("keeps instance management and the IP and Sub2API tabs usable while settings cannot be read", async () => {
  const read = vi.mocked(api).getMockImplementation()!;
  vi.mocked(api).mockImplementation(async (method, path, body) => {
    if (method === "GET" && path === "/config") throw new Error("配置读取失败");
    if (method === "GET" && path === "/connection-status")
      return {
        state: "ok",
        endpoint: "verify",
        http_status: 200,
        message: "连接正常",
        retryable: false,
        checked_at: "2026-10-07T00:00:00Z",
      } as never;
    return read(method, path, body);
  });
  await openFeatures();
  expect(
    container.querySelector('[data-page="features"] > .bad-text')?.textContent,
  ).toContain("配置读取失败");
  expect(
    container.querySelector("#feature-panel-recovery")?.textContent,
  ).toContain("设置读取失败，重试后可编辑");
  await act(async () =>
    container.querySelector<HTMLButtonElement>("#feature-tab-ip")!.click(),
  );
  await act(async () => {
    await vi.dynamicImportSettled();
  });
  expect(
    container.querySelector("#feature-panel-ip")?.hasAttribute("hidden"),
  ).toBe(false);
  expect(
    container.querySelector("#feature-panel-ip")?.childElementCount,
  ).toBeGreaterThan(0);

  const settings = [
    ...container.querySelectorAll<HTMLButtonElement>(".bottom-nav button"),
  ].find((button) => button.textContent === "设置")!;
  await act(async () => settings.click());
  await act(async () => {
    await vi.dynamicImportSettled();
  });
  const page = container.querySelector('[data-page="settings"]')!;
  expect(page.querySelector(":scope > .bad-text")?.textContent).toContain(
    "配置读取失败",
  );
  expect(page.querySelector(".instance-management-card h2")?.textContent).toBe(
    "Sub2API 实例管理",
  );
  expect(page.textContent).toContain("断开连接并删除本机 Key");
  expect(page.textContent).toContain("设置读取失败，重试后可编辑");
});
