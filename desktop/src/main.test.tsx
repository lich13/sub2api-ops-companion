import { BridgeError } from "./bridgeError";
// @vitest-environment jsdom
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { api, command, subscribe } from "./bridge";
import { getOperations, type OperationBatch } from "./accountOperations";
import App, { lazyWithPreload } from "./main";
import type { Account, OpsError, ViewState } from "./types";

vi.mock("./bridge", () => ({
  api: vi.fn(),
  command: vi.fn(),
  subscribe: vi.fn(),
  preview: true,
}));

Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });

let container: HTMLDivElement;
let root: Root;

const account = (id = 1, lastErrorId: number | null = null): Account => ({
  id,
  name: `账号 ${id}`,
  priority: id,
  platform: "openai",
  type: "oauth",
  status: "active",
  schedulable: true,
  available: true,
  group_ids: [],
  blockers: [],
  version: "a".repeat(64),
  operation_versions: {},
  last_success_at: null,
  last_error_at: lastErrorId ? "2026-10-01T03:00:00Z" : null,
  last_error_id: lastErrorId,
  last_error_code: lastErrorId ? "upstream_error" : null,
  last_error_status: lastErrorId ? 503 : null,
  error_message: "",
  success_after_error: false,
});

const error = (id: number, name: string): OpsError => ({
  id,
  account_id: 1,
  account_name: name,
  group_id: null,
  group_name: "",
  created_at: "2026-10-01T03:00:00Z",
  model: "gpt-6-sol",
  requested_model: "gpt-6-sol",
  upstream_model: "gpt-6-sol",
  status_code: 503,
  upstream_status_code: 503,
  provider_error_code: "overloaded",
  message: "服务暂时不可用",
  request_id: `request-${id}`,
  resolved: false,
});

const state = (): ViewState => ({
  foreground: true,
  connected: true,
  online: true,
  error: "",
  preferences: {
    base_url: "https://fixture.invalid",
  },
  snapshot: {
    observed_at: "2026-10-01T03:00:00Z",
    accounts: [account(1, 10)],
    groups: [],
    errors: [],
    recoveries: [],
  },
});

const nav = (label: string) =>
  [...container.querySelectorAll<HTMLButtonElement>(".bottom-nav button")].find(
    (button) => button.textContent?.trim().startsWith(label),
  )!;

const eventTab = (label: string) =>
  [
    ...container.querySelectorAll<HTMLButtonElement>(
      '.events-view [role="tab"]',
    ),
  ].find((button) => button.textContent === label)!;

const eventNames = () =>
  [...container.querySelectorAll(".error-row strong")].map(
    (node) => node.textContent,
  );

function deferred<T>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>((done) => {
    resolve = done;
  });
  return { promise, resolve };
}

function recordPage() {
  return {
    items: [],
    next_cursor: null,
    latest_id: null,
    observed_at: "2026-10-01T03:00:00Z",
    summary: { actual_cost: "0" },
  };
}

beforeEach(() => {
  vi.clearAllMocks();
  localStorage.removeItem("sub2ops-account-sort");
  container = document.createElement("div");
  document.body.append(container);
  root = createRoot(container);
  vi.mocked(subscribe).mockResolvedValue(() => {});
  vi.mocked(command).mockImplementation(
    async (...[name]: Parameters<typeof command>) => {
      if (name === "get_state") return state() as never;
      return undefined as never;
    },
  );
  vi.mocked(api).mockImplementation(async (_method, path) => {
    if (path.startsWith("/usage-records")) return recordPage() as never;
    if (path.startsWith("/errors?category=") || path === "/recoveries")
      return { items: [], next_cursor: null } as never;
    if (path === "/account-priorities?schema=2")
      return {
        platforms: [],
        active_task: null,
      } as never;
    if (path === "/quota-refresh")
      return { status: "idle", items: [], total: 0, completed: 0 } as never;
    throw new Error(`Unexpected fixture request: ${path}`);
  });
});

afterEach(async () => {
  await act(async () => root.unmount());
  localStorage.removeItem("sub2ops-account-sort");
  container.remove();
});

describe("main page surface ownership", () => {
  it.each([
    ["success after error", "2026-10-01T04:05:06Z", 10, true, "10-01 12:05:06"],
    [
      "success before error",
      "2026-10-01T02:00:00Z",
      10,
      false,
      "10-01 10:00:00",
    ],
    [
      "success at error time",
      "2026-10-01T03:00:00Z",
      10,
      false,
      "10-01 11:00:00",
    ],
    ["no error", "2026-10-01T04:05:06Z", null, false, "10-01 12:05:06"],
    ["no successful call", null, 10, false, "暂无记录"],
    ["empty history", null, null, false, "暂无记录"],
    ["invalid success time", "invalid", 10, false, "时间未知"],
  ] as const)(
    "shows the last successful call for %s",
    async (_label, success, errorId, recovered, expected) => {
      const initial = state();
      initial.snapshot!.accounts = [
        {
          ...account(1, errorId),
          last_success_at: success,
          success_after_error: recovered,
        },
      ];
      vi.mocked(command).mockImplementation(
        async (...[name]: Parameters<typeof command>) =>
          name === "get_state" ? (initial as never) : (undefined as never),
      );
      await act(async () => root.render(<App />));

      const summary = container.querySelector<HTMLElement>(
        ".mobile-account .account-last-success",
      )!;
      expect(summary.textContent).toBe(`最后成功${expected}`);
      expect(
        summary.querySelector("time")!.classList.contains("good-text"),
      ).toBe(recovered);
      const errorButton = container.querySelector(
        ".mobile-account .mobile-error",
      );
      expect(!!errorButton).toBe(errorId !== null);
      expect(
        errorButton?.textContent?.includes("之后已有成功调用") ?? false,
      ).toBe(recovered);
    },
  );

  it("keeps the error detail action separate from the last successful call", async () => {
    const original = vi.mocked(api).getMockImplementation()!;
    vi.mocked(api).mockImplementation(async (method, path, body) =>
      path === "/errors/10"
        ? (error(10, "Fixture account") as never)
        : original(method, path, body),
    );
    await act(async () => root.render(<App />));
    await act(async () =>
      container
        .querySelector<HTMLButtonElement>(".mobile-account .mobile-error")!
        .click(),
    );
    expect(
      vi
        .mocked(api)
        .mock.calls.some(
          ([method, path]) => method === "GET" && path === "/errors/10",
        ),
    ).toBe(true);
    expect(container.querySelector(".drawer")).not.toBeNull();
    expect(container.querySelector(".account-last-success button")).toBeNull();
  });

  it("keeps five mobile navigation items and enters priority management from the accounts page", async () => {
    await act(async () => root.render(<App />));
    expect(
      [
        ...container.querySelectorAll<HTMLButtonElement>(".bottom-nav button"),
      ].map((button) => button.textContent?.trim()),
    ).toEqual(["账号", "记录", "事件", "功能", "设置"]);
    const priorityEntry = [
      ...container.querySelectorAll<HTMLButtonElement>(
        ".mobile-group-entry button",
      ),
    ].find((button) => button.textContent?.includes("优先级管理"))!;
    await act(async () => priorityEntry.click());
    expect(container.querySelector(".priority-manager")).not.toBeNull();
  });

  it("enters the settlement page from the accounts page only while the server offers it", async () => {
    let push!: (next: ViewState) => void;
    vi.mocked(subscribe).mockImplementation(async (callback) => {
      push = callback;
      return () => {};
    });
    const entries = () =>
      [
        ...container.querySelectorAll<HTMLButtonElement>(
          ".mobile-group-entry button",
        ),
      ].map((button) => button.textContent?.trim());
    const surface = () =>
      container.querySelector<HTMLElement>('[data-page="settlement"]');

    await act(async () => root.render(<App />));
    expect(entries()).toEqual(["分组管理", "优先级管理"]);

    await act(async () => push({ ...state(), settlement: true }));
    expect(entries()).toEqual(["分组管理", "优先级管理", "结算中心"]);
    await act(async () =>
      container
        .querySelector<HTMLButtonElement>(
          ".mobile-group-entry button:last-child",
        )!
        .click(),
    );
    await act(async () => vi.dynamicImportSettled());
    expect(surface()?.hidden).toBe(false);
    expect(surface()?.querySelector(".settlement-center")).not.toBeNull();
    expect(container.querySelectorAll(".bottom-nav button").length).toBe(5);
    expect(nav("账号").getAttribute("aria-current")).toBe("page");

    await act(async () =>
      container
        .querySelector<HTMLButtonElement>(
          '.settlement-center [aria-label="返回账号"]',
        )!
        .click(),
    );
    expect(surface()?.hidden).toBe(true);
    await act(async () =>
      container
        .querySelector<HTMLButtonElement>(
          ".mobile-group-entry button:last-child",
        )!
        .click(),
    );
    // Hidden, the page is left alone; shown again, it has the latest state.
    await act(async () =>
      container
        .querySelector<HTMLButtonElement>(
          '.settlement-center [aria-label="返回账号"]',
        )!
        .click(),
    );
    await act(async () =>
      push({ ...state(), settlement: true, online: false }),
    );
    expect(surface()?.textContent).not.toContain("当前离线");
    await act(async () =>
      container
        .querySelector<HTMLButtonElement>(
          ".mobile-group-entry button:last-child",
        )!
        .click(),
    );
    expect(surface()?.textContent).toContain("当前离线");

    await act(async () => push(state()));
    expect(surface()).toBeNull();
    expect(entries()).toEqual(["分组管理", "优先级管理"]);
  });

  it("unmounts records and events surfaces across repeated navigation", async () => {
    await act(async () => root.render(<App />));

    await act(async () => nav("记录").click());
    expect(container.querySelectorAll('[data-page="records"]').length).toBe(1);
    expect(container.querySelectorAll(".records-view").length).toBe(1);
    expect(container.querySelectorAll(".events-view").length).toBe(0);

    await act(async () => nav("事件").click());
    expect(container.querySelectorAll('[data-page="events"]').length).toBe(1);
    expect(container.querySelectorAll(".records-view").length).toBe(0);
    expect(container.querySelectorAll(".events-view").length).toBe(1);

    await act(async () => nav("账号").click());
    expect(container.querySelectorAll(".records-view").length).toBe(0);
    expect(container.querySelectorAll(".events-view").length).toBe(0);

    await act(async () => nav("记录").click());
    expect(container.querySelectorAll(".records-view").length).toBe(1);
  });

  it("drops a late event page response after leaving and re-entering the page", async () => {
    let firstResolve!: (value: unknown) => void;
    let secondResolve!: (value: unknown) => void;
    let errorsCalls = 0;
    vi.mocked(api).mockImplementation(async (_method, path) => {
      if (path.startsWith("/usage-records")) return recordPage() as never;
      if (path === "/quota-refresh")
        return { status: "idle", items: [], total: 0, completed: 0 } as never;
      if (path === "/errors?category=degradation") {
        errorsCalls += 1;
        return new Promise((resolve) => {
          if (errorsCalls === 1) firstResolve = resolve;
          else secondResolve = resolve;
        });
      }
      throw new Error(`Unexpected fixture request: ${path}`);
    });

    await act(async () => root.render(<App />));
    await act(async () => nav("事件").click());
    await act(async () => nav("账号").click());
    await act(async () => nav("事件").click());

    await act(async () =>
      firstResolve({ items: [error(11, "旧响应")], next_cursor: null }),
    );
    expect(container.textContent).not.toContain("旧响应");

    await act(async () =>
      secondResolve({ items: [error(12, "新响应")], next_cursor: null }),
    );
    expect(container.textContent).toContain("新响应");
    expect(container.textContent).not.toContain("旧响应");
  });

  it("closes a detail request when the page changes", async () => {
    let resolveDetail!: (value: unknown) => void;
    vi.mocked(api).mockImplementation(async (_method, path) => {
      if (path.startsWith("/usage-records")) return recordPage() as never;
      if (path === "/quota-refresh")
        return { status: "idle", items: [], total: 0, completed: 0 } as never;
      if (path === "/errors?category=degradation")
        return { items: [error(21, "详情账号")], next_cursor: null } as never;
      if (path === "/errors/21?category=degradation")
        return new Promise((resolve) => {
          resolveDetail = resolve;
        });
      throw new Error(`Unexpected fixture request: ${path}`);
    });

    await act(async () => root.render(<App />));
    await act(async () => nav("事件").click());
    await act(async () =>
      container.querySelector<HTMLButtonElement>(".error-row")!.click(),
    );
    await act(async () => nav("账号").click());
    await act(async () => resolveDetail(error(21, "旧详情")));
    expect(container.querySelector(".drawer")).toBeNull();
  });

  it("keeps full history while distinguishing current and resolved errors", async () => {
    const current = error(31, "当前错误账号");
    const resolved = { ...error(30, "历史错误账号"), resolved: true };
    vi.mocked(api).mockImplementation(async (_method, path) => {
      if (path.startsWith("/usage-records")) return recordPage() as never;
      if (path === "/quota-refresh")
        return { status: "idle", items: [], total: 0, completed: 0 } as never;
      if (path === "/errors?category=degradation")
        return { items: [resolved, current], next_cursor: null } as never;
      throw new Error(`Unexpected fixture request: ${path}`);
    });
    const initial = state();
    initial.snapshot!.accounts = [account(1, 31)];
    await act(async () => {
      vi.mocked(command).mockImplementation(
        async (...[name]: Parameters<typeof command>) =>
          name === "get_state" ? (initial as never) : (undefined as never),
      );
      root.render(<App />);
    });
    await act(async () => nav("事件").click());
    expect(container.querySelectorAll(".error-row")).toHaveLength(2);
    expect(
      [...container.querySelectorAll(".error-state")].map(
        (node) => node.textContent,
      ),
    ).toEqual(["当前", "已解决"]);
  });
});

it("keeps a state event that arrived before an older get_state reply", async () => {
  const stale = deferred<ViewState>();
  let receive!: (value: ViewState) => void;
  vi.mocked(subscribe).mockImplementation(async (callback) => {
    receive = callback;
    return () => {};
  });
  vi.mocked(command).mockImplementation(
    async (...[name]: Parameters<typeof command>) =>
      name === "get_state" ? (stale.promise as never) : (undefined as never),
  );
  await act(async () => root.render(<App />));
  await act(async () => receive(state()));
  await act(async () =>
    stale.resolve({ ...state(), initializing: true, snapshot: null }),
  );
  expect(container.querySelector(".mobile-account")?.textContent).toContain(
    "账号 1",
  );
});

it("restarts the toast timer when the same message is reported again", async () => {
  vi.useFakeTimers();
  try {
    vi.mocked(command).mockImplementation(
      async (...[name]: Parameters<typeof command>) => {
        if (name === "get_state") return state() as never;
        if (name === "refresh") throw new Error("刷新失败");
        return undefined as never;
      },
    );
    await act(async () => root.render(<App />));
    const fail = () =>
      act(async () => {
        window.dispatchEvent(new Event("online"));
      });
    const wait = (ms: number) =>
      act(async () => {
        await vi.advanceTimersByTimeAsync(ms);
      });
    await fail();
    expect(container.querySelector(".toast")?.textContent).toBe("刷新失败");
    await wait(4000);
    await fail();
    await wait(4000);
    expect(container.querySelector(".toast")?.textContent).toBe("刷新失败");
    await wait(2000);
    expect(container.querySelector(".toast")).toBeNull();
  } finally {
    vi.useRealTimers();
  }
});

describe("categorized event history", () => {
  it("switches all four tabs and paginates each error category without duplicate IDs or snapshot rows", async () => {
    const initial = state();
    initial.snapshot!.errors = [error(999, "仅快照错误")];
    vi.mocked(command).mockImplementation(
      async (...[name]: Parameters<typeof command>) =>
        name === "get_state" ? (initial as never) : (undefined as never),
    );
    const original = vi.mocked(api).getMockImplementation()!;
    const pages: Record<
      string,
      { items: OpsError[]; next_cursor: number | null }
    > = {
      "/errors?category=degradation": {
        items: [error(12, "降智最新"), error(11, "降智分页边界")],
        next_cursor: 11,
      },
      "/errors?category=degradation&before_id=11": {
        items: [error(11, "降智边界更新"), error(10, "降智更早")],
        next_cursor: null,
      },
      "/errors?category=other": {
        items: [error(12, "其他最新"), error(8, "其他分页边界")],
        next_cursor: 8,
      },
      "/errors?category=other&before_id=8": {
        items: [error(8, "其他边界更新"), error(7, "其他更早")],
        next_cursor: null,
      },
    };
    vi.mocked(api).mockImplementation(async (method, path, body) => {
      if (pages[path]) return pages[path] as never;
      if (path === "/detection-logs?limit=50")
        return { items: [], next_cursor: null } as never;
      if (path === "/recoveries")
        return {
          items: [
            {
              id: 1,
              account_id: 1,
              account_name: "恢复记录账号",
              model_id: "fixture-model",
              test_completed_at: null,
              recovered_at: null,
              legacy: true,
            },
          ],
          next_cursor: null,
        } as never;
      return original(method, path, body);
    });
    await act(async () => root.render(<App />));
    await act(async () => nav("事件").click());
    expect(
      [...container.querySelectorAll('.events-view [role="tab"]')].map(
        (node) => node.textContent,
      ),
    ).toEqual(["降智错误", "其他错误", "恢复历史", "日志"]);
    expect(eventNames()).toEqual(["降智最新", "降智分页边界"]);
    expect(container.textContent).not.toContain("仅快照错误");
    expect(
      vi
        .mocked(api)
        .mock.calls.filter(([, path]) => path.startsWith("/errors?"))
        .map(([, path]) => path),
    ).toEqual(["/errors?category=degradation"]);

    await act(async () =>
      container
        .querySelector<HTMLButtonElement>("#degradation-panel .load-more")!
        .click(),
    );
    expect(eventNames()).toEqual(["降智最新", "降智边界更新", "降智更早"]);
    expect(container.querySelector("#degradation-panel .load-more")).toBeNull();
    await act(async () => eventTab("其他错误").click());
    expect(eventTab("其他错误").getAttribute("aria-selected")).toBe("true");
    expect(eventNames()).toEqual(["其他最新", "其他分页边界"]);
    await act(async () =>
      container
        .querySelector<HTMLButtonElement>("#other-panel .load-more")!
        .click(),
    );
    expect(eventNames()).toEqual(["其他最新", "其他边界更新", "其他更早"]);

    await act(async () => eventTab("恢复历史").click());
    expect(
      container.querySelector("#recoveries-panel")?.hasAttribute("hidden"),
    ).toBe(false);
    expect(container.querySelector("#recoveries-panel")?.textContent).toContain(
      "恢复记录账号",
    );
    expect(eventNames()).toEqual([]);
    expect(
      vi
        .mocked(api)
        .mock.calls.filter(([, path]) => path.startsWith("/errors?"))
        .map(([, path]) => path),
    ).toEqual([
      "/errors?category=degradation",
      "/errors?category=degradation&before_id=11",
      "/errors?category=other",
      "/errors?category=other&before_id=8",
    ]);
    await act(async () => eventTab("日志").click());
    expect(container.querySelector("#logs-panel")?.hasAttribute("hidden")).toBe(
      false,
    );
    expect(container.querySelector("#logs-panel")?.textContent).toContain(
      "暂无自动检测记录",
    );
    expect(vi.mocked(api).mock.calls).toContainEqual([
      "GET",
      "/detection-logs?limit=50",
    ]);
    await act(async () => eventTab("降智错误").click());
    expect(eventNames()).toEqual(["降智最新", "降智分页边界"]);
    expect(
      container.querySelector("#recoveries-panel")?.hasAttribute("hidden"),
    ).toBe(true);
  });

  it("discards a late category response and a late detail after switching tabs", async () => {
    const oldPage = deferred<{
      items: OpsError[];
      next_cursor: number | null;
    }>();
    const oldDetail = deferred<OpsError>();
    let degradationReads = 0;
    const original = vi.mocked(api).getMockImplementation()!;
    vi.mocked(api).mockImplementation(async (method, path, body) => {
      if (path === "/errors?category=degradation") {
        degradationReads += 1;
        return (
          degradationReads === 1
            ? oldPage.promise
            : { items: [error(61, "降智新代次")], next_cursor: null }
        ) as never;
      }
      if (path === "/errors?category=other")
        return {
          items: [error(61, "其他分类同 ID")],
          next_cursor: null,
        } as never;
      if (path === "/errors/61?category=other")
        return oldDetail.promise as never;
      return original(method, path, body);
    });
    await act(async () => root.render(<App />));
    await act(async () => nav("事件").click());
    await act(async () => eventTab("其他错误").click());
    expect(eventNames()).toEqual(["其他分类同 ID"]);
    await act(async () =>
      oldPage.resolve({ items: [error(61, "迟到降智旧页")], next_cursor: 60 }),
    );
    expect(eventNames()).toEqual(["其他分类同 ID"]);
    await act(async () =>
      container.querySelector<HTMLButtonElement>(".error-row")!.click(),
    );
    expect(vi.mocked(api).mock.calls).toContainEqual([
      "GET",
      "/errors/61?category=other",
    ]);
    await act(async () => eventTab("降智错误").click());
    await act(async () => oldDetail.resolve(error(61, "迟到其他详情")));
    expect(eventNames()).toEqual(["降智新代次"]);
    expect(container.querySelector(".drawer")).toBeNull();
    expect(container.textContent).not.toContain("迟到其他详情");
    expect(container.querySelector("#degradation-panel .load-more")).toBeNull();
  });

  it("clears both categories on connection changes and ignores an old connection's pagination response", async () => {
    const initial = state();
    let receive!: (value: ViewState) => void;
    vi.mocked(subscribe).mockImplementation(async (callback) => {
      receive = callback;
      return () => {};
    });
    const oldMore = deferred<{
      items: OpsError[];
      next_cursor: number | null;
    }>();
    const fresh = deferred<{ items: OpsError[]; next_cursor: number | null }>();
    let connection = 0;
    const original = vi.mocked(api).getMockImplementation()!;
    vi.mocked(api).mockImplementation(async (method, path, body) => {
      if (path === "/errors?category=degradation")
        return (
          connection
            ? fresh.promise
            : { items: [error(31, "旧连接降智")], next_cursor: 31 }
        ) as never;
      if (path === "/errors?category=degradation&before_id=31")
        return oldMore.promise as never;
      if (path === "/errors?category=other")
        return {
          items: [error(31, connection ? "新连接其他" : "旧连接其他")],
          next_cursor: null,
        } as never;
      return original(method, path, body);
    });
    await act(async () => root.render(<App />));
    await act(async () => nav("事件").click());
    await act(async () => eventTab("其他错误").click());
    expect(eventNames()).toEqual(["旧连接其他"]);
    await act(async () => eventTab("降智错误").click());
    await act(async () =>
      container
        .querySelector<HTMLButtonElement>("#degradation-panel .load-more")!
        .click(),
    );
    await act(async () => {
      connection = 1;
      receive({ ...initial, connection_revision: 1 });
    });
    expect(eventNames()).toEqual([]);
    expect(container.querySelector("#degradation-panel .load-more")).toBeNull();
    await act(async () =>
      oldMore.resolve({
        items: [error(30, "迟到旧连接分页")],
        next_cursor: 29,
      }),
    );
    expect(eventNames()).toEqual([]);
    await act(async () =>
      fresh.resolve({ items: [error(31, "新连接降智")], next_cursor: null }),
    );
    expect(eventNames()).toEqual(["新连接降智"]);
    await act(async () => eventTab("其他错误").click());
    expect(eventNames()).toEqual(["新连接其他"]);
    expect(container.textContent).not.toContain("旧连接");
  });
});

describe("account sorting and Android connection settings", () => {
  it("defaults Android accounts to recent calls and keeps priority sorting", async () => {
    const initial = state();
    localStorage.setItem("sub2ops-account-sort", "invalid-sort");
    initial.snapshot!.accounts = [
      Object.assign(account(1), {
        last_called_at: null,
        last_success_at: "2026-10-06T00:00:00Z",
      }),
      Object.assign(account(2), { last_called_at: "2026-10-07T00:00:00Z" }),
      Object.assign(account(3), { last_called_at: "2026-10-05T00:00:00Z" }),
    ];
    vi.mocked(command).mockImplementation(
      async (...[name]: Parameters<typeof command>) =>
        name === "get_state" ? (initial as never) : (undefined as never),
    );
    await act(async () => root.render(<App />));
    const names = () =>
      [
        ...container.querySelectorAll<HTMLElement>(
          ".mobile-account .mobile-identity strong",
        ),
      ].map((node) => node.textContent);
    expect(names()).toEqual(["账号 2", "账号 1", "账号 3"]);
    const sort = container.querySelector<HTMLSelectElement>(
      'select[aria-label="账号排序"]',
    )!;
    expect(sort.value).toBe("recent:desc");
    expect([...sort.options].map((option) => option.value)).toEqual([
      "recent:desc",
      "recent:asc",
      "priority:asc",
      "priority:desc",
    ]);
    for (const value of [
      "recent:desc",
      "recent:asc",
      "priority:asc",
      "priority:desc",
    ]) {
      await act(async () => {
        sort.value = value;
        sort.dispatchEvent(new Event("change", { bubbles: true }));
      });
      expect(sort.value).toBe(value);
      expect(localStorage.getItem("sub2ops-account-sort")).toBe(value);
    }
    await act(async () => {
      sort.value = "priority:asc";
      sort.dispatchEvent(new Event("change", { bubbles: true }));
    });
    expect(names()).toEqual(["账号 1", "账号 2", "账号 3"]);
    expect(sort.value).toBe("priority:asc");
    expect(localStorage.getItem("sub2ops-account-sort")).toBe("priority:asc");

    await act(async () => {
      sort.value = "priority:desc";
      sort.dispatchEvent(new Event("change", { bubbles: true }));
      sort.value = "recent:asc";
      sort.dispatchEvent(new Event("change", { bubbles: true }));
    });
    expect(sort.value).toBe("recent:asc");
    expect(localStorage.getItem("sub2ops-account-sort")).toBe("recent:asc");
  });

  it("retains the saved sort across navigation, connection changes, and remount", async () => {
    const initial = state();
    let receive!: (value: ViewState) => void;
    vi.mocked(subscribe).mockImplementation(async (callback) => {
      receive = callback;
      return () => {};
    });
    initial.snapshot!.accounts = [
      Object.assign(account(1), { last_called_at: "2026-10-06T00:00:00Z" }),
      Object.assign(account(2), { last_called_at: "2026-10-07T00:00:00Z" }),
      Object.assign(account(3), { last_called_at: "2026-10-05T00:00:00Z" }),
    ];
    vi.mocked(command).mockImplementation(
      async (...[name]: Parameters<typeof command>) =>
        name === "get_state" ? (initial as never) : (undefined as never),
    );
    await act(async () => root.render(<App />));
    const sortSelect = container.querySelector<HTMLSelectElement>(
      'select[aria-label="账号排序"]',
    )!;
    expect(sortSelect.value).toBe("recent:desc");
    await act(async () => {
      sortSelect.value = "priority:desc";
      sortSelect.dispatchEvent(new Event("change", { bubbles: true }));
    });
    expect(sortSelect.value).toBe("priority:desc");
    expect(localStorage.getItem("sub2ops-account-sort")).toBe("priority:desc");
    await act(async () => nav("记录").click());
    await act(async () => nav("账号").click());
    expect(
      container.querySelector<HTMLSelectElement>(
        'select[aria-label="账号排序"]',
      )?.value,
    ).toBe("priority:desc");
    await act(async () => receive({ ...initial, connection_revision: 1 }));
    expect(
      container.querySelector<HTMLSelectElement>(
        'select[aria-label="账号排序"]',
      )?.value,
    ).toBe("priority:desc");

    for (const value of [
      "recent:desc",
      "recent:asc",
      "priority:asc",
      "priority:desc",
    ] as const) {
      await act(async () => root.unmount());
      root = createRoot(container);
      localStorage.setItem("sub2ops-account-sort", value);
      await act(async () => root.render(<App />));
      const mobileSort = container.querySelector<HTMLSelectElement>(
        'select[aria-label="账号排序"]',
      )!;
      expect(mobileSort.value).toBe(value);
      expect(localStorage.getItem("sub2ops-account-sort")).toBe(value);
    }
  });

  it("falls back to recent descending when localStorage cannot be read", async () => {
    const initial = state();
    vi.mocked(command).mockImplementation(
      async (...[name]: Parameters<typeof command>) =>
        name === "get_state" ? (initial as never) : (undefined as never),
    );
    const getItem = vi
      .spyOn(Storage.prototype, "getItem")
      .mockImplementation(() => {
        throw new Error("storage unavailable");
      });
    await act(async () => root.render(<App />));
    expect(
      container.querySelector<HTMLSelectElement>(
        'select[aria-label="账号排序"]',
      )?.value,
    ).toBe("recent:desc");
    getItem.mockRestore();
  });

  it("updates the selected sort even when localStorage rejects the write", async () => {
    const initial = state();
    vi.mocked(command).mockImplementation(
      async (...[name]: Parameters<typeof command>) =>
        name === "get_state" ? (initial as never) : (undefined as never),
    );
    const originalSetItem = Storage.prototype.setItem;
    const setItem = vi
      .spyOn(Storage.prototype, "setItem")
      .mockImplementation((key, value) => {
        if (key === "sub2ops-account-sort")
          throw new Error("storage unavailable");
        return originalSetItem.call(localStorage, key, value);
      });
    await act(async () => root.render(<App />));
    const sort = container.querySelector<HTMLSelectElement>(
      'select[aria-label="账号排序"]',
    )!;
    await act(async () => {
      sort.value = "priority:asc";
      sort.dispatchEvent(new Event("change", { bubbles: true }));
    });
    expect(sort.value).toBe("priority:asc");
    expect(setItem).toHaveBeenCalledWith(
      "sub2ops-account-sort",
      "priority:asc",
    );
    setItem.mockRestore();
  });

  it("shows Android in-app update card and distinct upstream diagnostics with manual retry", async () => {
    const initial = state();
    const diagnostics = [
      {
        state: "network_unreachable",
        endpoint: "verify",
        http_status: null,
        message: "无法连接 Sub2API 上游",
        retryable: true,
        checked_at: "2026-10-07T00:00:00Z",
      },
      {
        state: "route_not_found",
        endpoint: "verify",
        http_status: 404,
        message: "Sub2API 管理接口路径不存在",
        retryable: true,
        checked_at: "2026-10-07T00:01:00Z",
      },
      {
        state: "auth_rejected",
        endpoint: "verify",
        http_status: 403,
        message: "管理员 API Key 被上游拒绝，请重新连接",
        retryable: false,
        checked_at: "2026-10-07T00:02:00Z",
      },
    ];
    let statusReads = 0;
    vi.mocked(command).mockImplementation(
      async (...[name]: Parameters<typeof command>) =>
        name === "get_state" ? (initial as never) : (undefined as never),
    );
    vi.mocked(api).mockImplementation(async (_method, path) => {
      if (path === "/connection-status")
        return diagnostics[
          Math.min(statusReads++, diagnostics.length - 1)
        ] as never;
      if (path === "/config")
        return {
          bark: { revision: "fixture", enabled: false, device_key_set: false },
        } as never;
      if (path === "/account-operations") return { items: [] } as never;
      if (path === "/quota-refresh")
        return { status: "idle", items: [], total: 0, completed: 0 } as never;
      if (path.startsWith("/errors?category="))
        return { items: [], next_cursor: null } as never;
      throw new Error(`Unexpected fixture request: ${path}`);
    });
    await act(async () => root.render(<App />));
    const settings = [
      ...container.querySelectorAll<HTMLButtonElement>(".bottom-nav button"),
    ].find((button) => button.textContent?.includes("设置"))!;
    await act(async () => settings.click());
    await act(async () => {
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(container.textContent).toContain("检查更新");
    expect(container.textContent).toContain(diagnostics[0].message);

    const retry = () =>
      [...container.querySelectorAll<HTMLButtonElement>("button")].find(
        (button) =>
          /重试|重新检查|检查连接/.test(
            `${button.textContent} ${button.getAttribute("aria-label")} ${button.title}`,
          ),
      );
    for (const diagnostic of diagnostics.slice(1)) {
      const button = retry();
      expect(button).toBeTruthy();
      await act(async () => button!.click());
      await act(async () => {
        await Promise.resolve();
        await Promise.resolve();
      });
      expect(container.textContent).toContain(diagnostic.message);
    }
    expect(statusReads).toBe(3);
    const accounts = [
      ...container.querySelectorAll<HTMLButtonElement>(".bottom-nav button"),
    ].find((button) => button.textContent?.includes("账号"))!;
    await act(async () => accounts.click());
    expect(container.querySelector(".mobile-account")?.textContent).toContain(
      "账号 1",
    );
  });
});

it("returns to initial account filters, selection, disclosures and scroll while retaining saved display preferences", async () => {
  const initial = state();
  initial.snapshot!.accounts = [{ ...account(1), group_ids: [7] }, account(2)];
  initial.snapshot!.groups = [
    {
      id: 7,
      name: "Fixture group",
      platform: "openai",
      status: "active",
    } as never,
  ];
  vi.mocked(command).mockImplementation(
    async (...[name]: Parameters<typeof command>) =>
      name === "get_state" ? (initial as never) : (undefined as never),
  );
  await act(async () => root.render(<App />));
  const select = async (label: string, value: string) =>
    act(async () => {
      const input = container.querySelector<HTMLSelectElement>(
        `select[aria-label="${label}"]`,
      )!;
      input.value = value;
      input.dispatchEvent(new Event("change", { bubbles: true }));
    });
  const search = container.querySelector<HTMLInputElement>(
    '.filters input[placeholder="搜索名称或账号 ID"]',
  )!;
  await act(async () => {
    Object.getOwnPropertyDescriptor(
      HTMLInputElement.prototype,
      "value",
    )!.set!.call(search, "账号 1");
    search.dispatchEvent(new Event("input", { bubbles: true }));
  });
  for (const [label, value] of [
    ["分组筛选", "7"],
    ["平台筛选", "openai"],
    ["类型筛选", "oauth"],
    ["状态筛选", "ready"],
    ["账号排序", "priority:desc"],
  ])
    await select(label, value);
  await act(async () =>
    container
      .querySelector<HTMLInputElement>('[aria-label="全选当前筛选账号"]')!
      .click(),
  );
  const content = container.querySelector<HTMLElement>(".content")!;
  content.scrollTop = 240;
  content.scrollLeft = 60;
  expect(search.value).toBe("账号 1");
  await act(async () => nav("记录").click());
  expect(container.querySelector(".breadcrumb strong")?.textContent).toBe(
    "记录",
  );
  expect(
    container.querySelector('.filters input[placeholder="搜索名称或账号 ID"]'),
  ).toBeNull();
  await act(async () => nav("账号").click());
  expect(
    container.querySelector<HTMLInputElement>(
      '.filters input[placeholder="搜索名称或账号 ID"]',
    )?.value,
  ).toBe("");
  for (const label of ["分组筛选", "平台筛选", "类型筛选", "状态筛选"])
    expect(
      container.querySelector<HTMLSelectElement>(
        `select[aria-label="${label}"]`,
      )?.value,
    ).toBe("");
  expect(
    container.querySelector<HTMLInputElement>('[aria-label="全选当前筛选账号"]')
      ?.checked,
  ).toBe(false);
  expect(
    container.querySelector<HTMLSelectElement>('[aria-label="账号排序"]')
      ?.value,
  ).toBe("priority:desc");
  expect(content.scrollTop).toBe(0);
  expect(content.scrollLeft).toBe(0);
});

it("starts the account filters over when the connection changes", async () => {
  const initial = state();
  initial.snapshot!.accounts = [{ ...account(1), group_ids: [7] }, account(2)];
  initial.snapshot!.groups = [
    {
      id: 7,
      name: "Fixture group",
      platform: "openai",
      status: "active",
    } as never,
  ];
  let receive!: (value: ViewState) => void;
  vi.mocked(subscribe).mockImplementation(async (callback) => {
    receive = callback;
    return () => {};
  });
  vi.mocked(command).mockImplementation(
    async (...[name]: Parameters<typeof command>) =>
      name === "get_state" ? (initial as never) : (undefined as never),
  );
  await act(async () => root.render(<App />));
  const groupFilter = () =>
    container.querySelector<HTMLSelectElement>(
      'select[aria-label="分组筛选"]',
    )!;
  await act(async () => {
    groupFilter().value = "7";
    groupFilter().dispatchEvent(new Event("change", { bubbles: true }));
  });
  expect(container.querySelectorAll(".mobile-account")).toHaveLength(1);

  await act(async () => receive({ ...initial, connection_revision: 1 }));
  expect(groupFilter().value).toBe("");
  expect(container.querySelectorAll(".mobile-account")).toHaveLength(2);
});

it("reads the pending operations of the instance switched to while online", async () => {
  const initial = state();
  let receive!: (value: ViewState) => void;
  vi.mocked(subscribe).mockImplementation(async (callback) => {
    receive = callback;
    return () => {};
  });
  vi.mocked(command).mockImplementation(
    async (...[name]: Parameters<typeof command>) =>
      name === "get_state" ? (initial as never) : (undefined as never),
  );
  let switched = false;
  vi.mocked(api).mockImplementation(async (_method, path) => {
    if (path === "/account-operations")
      return {
        items: switched
          ? [
              {
                id: "operation-after-switch",
                account_id: 1,
                account_name: "账号 1",
                action: "account_template",
                status: "queued",
                requested: {},
              },
            ]
          : [],
      } as never;
    if (path.startsWith("/usage-records")) return recordPage() as never;
    return { items: [], next_cursor: null } as never;
  });
  await act(async () => root.render(<App />));
  expect(getOperations()).toEqual([]);

  switched = true;
  await act(async () => receive({ ...initial, connection_revision: 1 }));
  expect(getOperations().map((item) => item.id)).toEqual([
    "operation-after-switch",
  ]);
});

it("switches saved Sub2API instances, opens prefilled modal when credentials are missing, and guards active instance deletion", async () => {
  const initial = state();
  let publish!: (next: ViewState) => void;
  vi.mocked(subscribe).mockImplementation(async (notify) => {
    publish = notify;
    return () => {};
  });
  initial.preferences.connections = [
    { name: "主力节点", base_url: "https://fixture.invalid" },
    { name: "备用节点", base_url: "https://standby.example.invalid" },
    { name: "缺少凭据节点", base_url: "https://missing-key.example.invalid" },
  ];
  vi.mocked(command).mockImplementation(
    async (...[name, args]: Parameters<typeof command>) => {
      if (name === "get_state") return structuredClone(initial) as never;
      if (name === "connect") {
        const payload = args as {
          baseUrl: string;
          apiKey: string;
          name?: string;
        };
        if (
          payload.baseUrl === "https://missing-key.example.invalid" &&
          !payload.apiKey
        ) {
          throw new BridgeError({
            code: "missing_credentials",
            message: "请重新输入管理员凭据",
          });
        }
        initial.preferences.base_url = payload.baseUrl;
        publish({ ...initial, preferences: { ...initial.preferences } });
        return undefined as never;
      }
      if (name === "remove_connection") {
        const payload = args as { baseUrl: string };
        initial.preferences.connections =
          initial.preferences.connections?.filter(
            (item) => item.base_url !== payload.baseUrl,
          );
        publish({ ...initial, preferences: { ...initial.preferences } });
        return undefined as never;
      }
      return undefined as never;
    },
  );
  vi.mocked(api).mockImplementation(async (_method, path) => {
    if (path === "/connection-status") {
      return {
        state: "ok",
        endpoint: "verify",
        http_status: 200,
        message: "连接正常",
        retryable: false,
        checked_at: "2026-10-07T00:00:00Z",
      } as never;
    }
    if (path === "/config")
      return {
        bark: { revision: "fixture", enabled: false, device_key_set: false },
      } as never;
    if (path === "/account-operations") return { items: [] } as never;
    if (path === "/quota-refresh")
      return { status: "idle", items: [], total: 0, completed: 0 } as never;
    if (path.startsWith("/errors?category="))
      return { items: [], next_cursor: null } as never;
    return {} as never;
  });

  await act(async () => root.render(<App />));

  const switcher = container.querySelector<HTMLButtonElement>(
    ".instance-switcher-trigger",
  )!;
  expect(switcher.textContent).toContain("主力节点");
  await act(async () => switcher.click());

  const standbyOption = [
    ...container.querySelectorAll<HTMLButtonElement>(".instance-switcher-item"),
  ].find((btn) => btn.textContent?.includes("备用节点"))!;
  await act(async () => standbyOption.click());
  expect(command).toHaveBeenCalledWith("connect", {
    baseUrl: "https://standby.example.invalid",
    apiKey: "",
    name: "备用节点",
  });
  expect(
    container.querySelector(".instance-switcher-trigger")?.textContent,
  ).toContain("备用节点");

  await act(async () =>
    container
      .querySelector<HTMLButtonElement>(".instance-switcher-trigger")!
      .click(),
  );
  expect(
    container.querySelector('.instance-switcher-trigger[aria-expanded="true"]'),
  ).not.toBeNull();
  expect(
    container.querySelector(".instance-switcher .instance-switcher-menu"),
  ).not.toBeNull();
  const missingKeyOption = [
    ...container.querySelectorAll<HTMLButtonElement>(".instance-switcher-item"),
  ].find((btn) => btn.textContent?.includes("缺少凭据节点"))!;
  await act(async () => missingKeyOption.click());

  const modal = container.querySelector(".connection-modal");
  expect(modal).not.toBeNull();
  const modalInputs = [...modal!.querySelectorAll<HTMLInputElement>("input")];
  expect(
    modalInputs.some(
      (input) => input.value === "https://missing-key.example.invalid",
    ),
  ).toBe(true);
  expect(
    modal!.querySelector<HTMLInputElement>('input[type="password"]')?.required,
  ).toBe(true);
  expect(
    modal!.querySelector<HTMLButtonElement>("button.primary")?.textContent,
  ).toContain("验证并连接");
  const closeModal = modal!.querySelector<HTMLButtonElement>(
    'button[aria-label="关闭连接窗口"]',
  )!;
  await act(async () => closeModal.click());

  await act(async () => nav("设置").click());
  await act(async () => {
    await Promise.resolve();
    await Promise.resolve();
  });
  expect(
    container.querySelector(".instance-management-card > .settings-heading"),
  ).not.toBeNull();
  expect(
    container.querySelector(".instance-management-card > .section-heading"),
  ).toBeNull();
  const rows = [
    ...container.querySelectorAll<HTMLElement>(".saved-instance-row"),
  ];
  expect(rows.length).toBe(3);
  const activeRow = rows.find((row) => row.textContent?.includes("备用节点"))!;
  const renameBtn = [
    ...activeRow.querySelectorAll<HTMLButtonElement>("button"),
  ].find((btn) => btn.textContent?.includes("更新 Key / 重命名"))!;
  await act(async () => renameBtn.click());
  const editModal = container.querySelector(".connection-modal")!;
  expect(
    editModal.querySelector<HTMLInputElement>('input[type="password"]')
      ?.required,
  ).toBe(false);
  expect(
    editModal.querySelector<HTMLButtonElement>("button.primary")?.textContent,
  ).toContain("保存实例名称");
  await act(async () =>
    editModal
      .querySelector<HTMLButtonElement>('button[aria-label="关闭连接窗口"]')!
      .click(),
  );

  const activeDeleteBtn = [
    ...activeRow.querySelectorAll<HTMLButtonElement>("button"),
  ].find((btn) => btn.textContent?.includes("删除实例"))!;
  expect(activeDeleteBtn.disabled).toBe(true);

  const inactiveRow = rows.find((row) =>
    row.textContent?.includes("主力节点"),
  )!;
  const inactiveDeleteBtn = [
    ...inactiveRow.querySelectorAll<HTMLButtonElement>("button"),
  ].find((btn) => btn.textContent?.includes("删除实例"))!;
  expect(inactiveDeleteBtn.disabled).toBe(false);
  await act(async () => inactiveDeleteBtn.click());
  expect(command).not.toHaveBeenCalledWith(
    "remove_connection",
    expect.anything(),
  );
  const confirmDialog = container.querySelector('[aria-label="确认删除实例"]')!;
  expect(confirmDialog).not.toBeNull();
  const cancelBtn = [
    ...confirmDialog.querySelectorAll<HTMLButtonElement>("button"),
  ].find((btn) => btn.textContent?.includes("取消"))!;
  await act(async () => cancelBtn.click());
  expect(container.querySelector('[aria-label="确认删除实例"]')).toBeNull();
  expect(command).not.toHaveBeenCalledWith(
    "remove_connection",
    expect.anything(),
  );

  await act(async () => inactiveDeleteBtn.click());
  const confirmBtn = [
    ...container
      .querySelector('[aria-label="确认删除实例"]')!
      .querySelectorAll<HTMLButtonElement>("button"),
  ].find((btn) => btn.textContent?.includes("确认删除"))!;
  await act(async () => confirmBtn.click());
  expect(command).toHaveBeenCalledWith("remove_connection", {
    baseUrl: "https://fixture.invalid",
  });
  expect(container.querySelectorAll(".saved-instance-row").length).toBe(2);
});

describe("main account selection surface", () => {
  const selectionAccount = (id: number): Account => ({
    ...account(id),
    name: `选择测试账号 ${id}`,
    operation_versions: { test: "b".repeat(64) },
  });
  const selectionState = (): ViewState => ({
    ...state(),
    preferences: {
      base_url: "https://main-041.example.invalid",
    },
    snapshot: {
      observed_at: "2026-10-14T00:00:00Z",
      accounts: [selectionAccount(1), selectionAccount(2)],
      groups: [],
      errors: [],
      recoveries: [],
    },
  });
  const finishedBatch: OperationBatch = {
    batch_id: "a".repeat(32),
    pending: 0,
    items: [
      {
        id: "batch-041-operation-1",
        batch_id: "a".repeat(32),
        account_id: 1,
        account_name: selectionAccount(1).name,
        action: "test",
        requested: { confirmed: true, model_id: "fixture-model" },
        status: "completed",
        result: {
          requested_model: "fixture-model",
          actual_model: "fixture-model",
          success: true,
          duration_ms: 10,
          completed_at: "2026-10-14T00:00:01Z",
          error: "",
          uncertain: false,
        },
      },
    ],
  };
  const selectionBar = () =>
    container.querySelector<HTMLElement>(".selection-bar");

  async function renderSelectionApp(batchReply = finishedBatch) {
    localStorage.clear();
    const initial = selectionState();
    vi.mocked(command).mockImplementation(
      async (...[name]: Parameters<typeof command>) =>
        name === "get_state" ? (initial as never) : (undefined as never),
    );
    vi.mocked(api).mockImplementation(async (method, path) => {
      if (method === "POST" && path === "/account-operations/batch")
        return batchReply as never;
      if (
        method === "GET" &&
        path === `/account-operations?batch_id=${finishedBatch.batch_id}`
      )
        return batchReply as never;
      if (path.startsWith("/account-operations")) return batchReply as never;
      if (path.startsWith("/usage-records")) return recordPage() as never;
      if (path.startsWith("/errors?category=") || path === "/recoveries")
        return { items: [], next_cursor: null } as never;
      if (path === "/quota-refresh")
        return { status: "idle", items: [], total: 0, completed: 0 } as never;
      throw new Error(`Unexpected fixture request: ${method} ${path}`);
    });
    await act(async () => root.render(<App />));
    await act(async () => {
      await Promise.resolve();
      await Promise.resolve();
    });
  }

  it("returns focus to the busy test button when running results are closed", async () => {
    const running: OperationBatch = {
      ...finishedBatch,
      pending: 1,
      items: finishedBatch.items.map((j) => ({
        ...j,
        status: "running",
        result: undefined,
      })),
    };
    await renderSelectionApp(running);
    await act(async () =>
      container
        .querySelector<HTMLInputElement>(
          `[aria-label="选择 ${selectionAccount(1).name}"]`,
        )!
        .click(),
    );
    const start = container.querySelector<HTMLButtonElement>(
      "#connection-batch-start",
    )!;
    await act(async () => start.click());
    const close = [
      ...container.querySelectorAll<HTMLButtonElement>(
        ".connection-batch button",
      ),
    ].find((b) => b.textContent?.includes("关闭结果"))!;
    await act(async () => close.click());
    expect(document.activeElement).toBe(start);
    expect(start.getAttribute("aria-disabled")).toBe("true");
    await act(async () => start.click());
    expect(
      vi
        .mocked(api)
        .mock.calls.filter(
          ([method, path]) =>
            method === "POST" && path === "/account-operations/batch",
        ),
    ).toHaveLength(1);
  });

  it("closes batch results and restores focus to the test button without a separate entry", async () => {
    await renderSelectionApp();
    expect(selectionBar()).toBeNull();

    const accountCheckbox = container.querySelector<HTMLInputElement>(
      `[aria-label="选择 ${selectionAccount(1).name}"]`,
    )!;
    await act(async () => accountCheckbox.click());
    expect(selectionBar()?.textContent).toContain("已选 1 个账号");

    await act(async () =>
      [
        ...container.querySelectorAll<HTMLButtonElement>(
          ".selection-actions button",
        ),
      ]
        .find((button) => button.textContent?.includes("测试连接"))!
        .click(),
    );
    await act(async () => {
      await Promise.resolve();
      await Promise.resolve();
    });
    const resultsSelector = 'section[aria-label="批量测试连接"]';
    expect(container.querySelector(resultsSelector)?.textContent).toContain(
      "通过",
    );
    expect(
      container.querySelector('section[aria-label="批量测试连接摘要"]'),
    ).toBeNull();

    await act(async () =>
      container
        .querySelector<HTMLButtonElement>(`${resultsSelector} button`)!
        .click(),
    );
    expect(container.querySelector(resultsSelector)).toBeNull();
    expect(
      container.querySelector(
        '.account-toolbar button[aria-label="查看测活结果"]',
      ),
    ).toBeNull();
    expect(document.activeElement).toBe(
      container.querySelector("#connection-batch-start"),
    );
    await act(async () => accountCheckbox.click());
    expect(selectionBar()).toBeNull();
    expect(container.querySelector(resultsSelector)).toBeNull();
  });

  it("places mobile select-all in the sort row and hides the selection bar when no account is selected", async () => {
    await renderSelectionApp();

    const mobileSort = container.querySelector<HTMLElement>(".mobile-sort")!;
    const selectAll = mobileSort.querySelector<HTMLInputElement>(
      'input[aria-label="全选当前筛选账号"]',
    )!;
    expect(selectAll.closest(".mobile-sort")).toBe(mobileSort);
    expect(selectionBar()).toBeNull();

    await act(async () => selectAll.click());
    expect(selectionBar()?.textContent).toContain("已选 2 个账号");
    expect(
      selectionBar()?.querySelector('input[aria-label="全选当前筛选账号"]'),
    ).toBeNull();
    expect(selectAll.closest(".mobile-sort")).toBe(mobileSort);

    await act(async () => selectAll.click());
    expect(selectionBar()).toBeNull();
  });

  it("lazyWithPreload preserves component state across parent rerenders after module resolves", async () => {
    const { useState } = await import("react");
    function DraftSurface({ tick }: { tick: number }) {
      const [draft, setDraft] = useState("");
      return (
        <div data-tick={tick}>
          <input
            aria-label="草稿输入"
            value={draft}
            onChange={(e) => setDraft(e.target.value)}
          />
        </div>
      );
    }
    let resolveModule!: (mod: { default: typeof DraftSurface }) => void;
    const Wrapped = lazyWithPreload(
      () =>
        new Promise<{ default: typeof DraftSurface }>((resolve) => {
          resolveModule = resolve;
        }),
    );

    // Mount BEFORE module resolves (renders <Suspense><Lazy /></Suspense>)
    await act(async () => {
      root.render(<Wrapped tick={1} />);
    });
    expect(container.querySelector('input[aria-label="草稿输入"]')).toBeNull();

    // Resolve lazy module and type user draft
    await act(async () => {
      resolveModule({ default: DraftSurface });
    });
    const draftInput = container.querySelector<HTMLInputElement>(
      'input[aria-label="草稿输入"]',
    )!;
    await act(async () => {
      const setter = Object.getOwnPropertyDescriptor(
        HTMLInputElement.prototype,
        "value",
      )!.set!;
      setter.call(draftInput, "important-unsaved-draft");
      draftInput.dispatchEvent(new Event("input", { bubbles: true }));
      draftInput.dispatchEvent(new Event("change", { bubbles: true }));
    });
    expect(draftInput.value).toBe("important-unsaved-draft");

    // Re-render from parent AFTER Resolved: must keep the same fiber without remounting or clearing draft!
    await act(async () => {
      root.render(<Wrapped tick={2} />);
    });
    const afterRerender = container.querySelector<HTMLInputElement>(
      'input[aria-label="草稿输入"]',
    )!;
    expect(afterRerender).toBe(draftInput);
    expect(afterRerender.value).toBe("important-unsaved-draft");
  });

  it("lazyWithPreload shows a loading state only while the chunk is missing, and reads again after a failure", async () => {
    const loader = vi
      .fn<() => Promise<{ default: () => React.JSX.Element }>>()
      .mockRejectedValueOnce(new Error("fixture chunk failure"))
      .mockResolvedValue({ default: () => <p>页面内容</p> });
    const Wrapped = lazyWithPreload(loader, () => <p>正在读取</p>);
    await expect(Wrapped.preload()).rejects.toThrow("fixture chunk failure");

    act(() => root.render(<Wrapped />));
    expect(container.textContent).toBe("正在读取");
    await act(async () => {});
    expect(container.textContent).toBe("页面内容");
    expect(loader).toHaveBeenCalledTimes(2);

    act(() => root.render(null));
    act(() => root.render(<Wrapped />));
    expect(container.textContent).toBe("页面内容");
    expect(loader).toHaveBeenCalledTimes(2);
  });
});
