// @vitest-environment jsdom

import { act, type ReactNode } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { AuditLog, OperationStatus } from "./Operations";
import {
  deferred,
  flush,
  jsonResponse as response,
  renderWithDialog,
  setInputValue,
  setSelectValue,
} from "./test-utils";
import type { UpstreamCompanion, UpstreamSource } from "./types";

const dom = renderWithDialog();

function sourceRows() {
  return Array.from(
    dom.host!.querySelectorAll<HTMLElement>(".upstream-sources > div:not(.upstream-sources-head)"),
  );
}

/** Warning-coloured texts of one row. */
const warnings = (row: number) =>
  Array.from(sourceRows()[row].querySelectorAll(".is-warning"), (el) => el.textContent);

async function mount(element: ReactNode) {
  await dom.render(element);
  await flush();
}

const source = (overrides: Partial<UpstreamSource>): UpstreamSource => ({
  account_id: 1,
  account_name: null,
  kind: null,
  auth: null,
  discovery: "idle",
  discovery_error: null,
  origin: null,
  generation: null,
  covered_from: null,
  covered_until: null,
  covered_all: false,
  last_success_at: null,
  last_error_code: null,
  latest_rate: null,
  latest_record_at: null,
  refunds_available: false,
  daily_days: null,
  checked_at: null,
  ...overrides,
});

async function mountSources(sources: UpstreamSource[], companion?: UpstreamCompanion) {
  vi.stubGlobal(
    "fetch",
    vi.fn<typeof fetch>(async () =>
      response({
        last_sync: null,
        sync_error: null,
        accounts: { checked_at: null, error: null },
        pending_deletions: 0,
        checkpoint: null,
        upstream_sources: sources,
        upstream_companion: companion,
      }),
    ),
  );
  await mount(<OperationStatus />);
}

function audit(id: number, action: string, marker: string) {
  return {
    id,
    actor_name: "Fixture Admin",
    action,
    entity_id: id * 10,
    created_at: "2026-10-01T00:00:00.000Z",
    payload: { marker },
  };
}

beforeEach(() => {
  Object.defineProperty(document, "visibilityState", {
    configurable: true,
    value: "visible",
  });
});

afterEach(() => {
  Reflect.deleteProperty(document, "visibilityState");
});

describe("OperationStatus", () => {
  it("shows pending state, surfaces a failed refresh, and clears the error after recovery", async () => {
    const initial = deferred<Response>();
    let calls = 0;
    const fetcher = vi.fn<typeof fetch>(async () => {
      calls += 1;
      if (calls === 1) return initial.promise;
      if (calls === 2) return response({ detail: "fixture status unavailable" }, 503);
      return response({
        last_sync: "2026-10-02T00:00:00.000Z",
        sync_error: null,
        accounts: { checked_at: "2026-10-02T00:01:00.000Z", error: null },
        pending_deletions: 0,
        checkpoint: null,
      });
    });
    vi.stubGlobal("fetch", fetcher);

    await mount(<OperationStatus />);
    expect(dom.host!.textContent).toContain("尚未同步");
    expect(dom.host!.textContent).toContain("—");

    await act(async () => {
      initial.resolve(response({
        last_sync: "2026-10-01T00:00:00.000Z",
        sync_error: null,
        accounts: { checked_at: "2026-10-01T00:01:00.000Z", error: null },
        pending_deletions: 2,
        checkpoint: { mode: "full", watermark: 4, last_reconciled: "2026-10-01T00:02:00.000Z" },
      }));
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(dom.host!.textContent).toContain("2");
    expect(dom.host!.textContent).toContain("全量对账");

    await act(async () => {
      document.dispatchEvent(new Event("visibilitychange"));
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(dom.host!.querySelector('[role="alert"]')?.textContent).toContain("fixture status unavailable");

    await act(async () => {
      document.dispatchEvent(new Event("visibilitychange"));
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(dom.host!.querySelector('[role="alert"]')).toBeNull();
    expect(fetcher).toHaveBeenCalledTimes(3);
  });

  it("renders both consumption and account sync errors without dropping either or duplicating identical messages", async () => {
    let calls = 0;
    vi.stubGlobal(
      "fetch",
      vi.fn<typeof fetch>(async () => {
        calls += 1;
        return response({
          last_sync: null,
          sync_error: "消费同步异常",
          accounts: {
            checked_at: null,
            error: calls === 1 ? "账号同步受阻" : "消费同步异常",
          },
          pending_deletions: 0,
          checkpoint: null,
        });
      }),
    );

    await mount(<OperationStatus />);
    expect(
      Array.from(dom.host!.querySelectorAll('[role="alert"]')).map((el) =>
        el.textContent?.trim(),
      ),
    ).toEqual(["消费同步异常", "账号同步受阻"]);

    await act(async () => {
      document.dispatchEvent(new Event("visibilitychange"));
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(
      Array.from(dom.host!.querySelectorAll('[role="alert"]')).map((el) =>
        el.textContent?.trim(),
      ),
    ).toEqual(["消费同步异常"]);
  });

  it("groups upstream sources by use, read-only and with Chinese labels", async () => {
    await mountSources([
      source({
        account_id: 468,
        account_name: "Apizn",
        kind: "new_api",
        auth: "access_token",
        discovery: "ok",
        origin: "https://ai.example.invalid",
        generation: 2,
        covered_from: "2026-12-16T03:07:50.000Z",
        covered_until: "2026-12-18T00:00:00.000Z",
        last_success_at: "2026-12-18T00:00:30.000Z",
        latest_record_at: "2026-12-17T23:59:58.000Z",
        refunds_available: true,
        checked_at: "2026-12-18T00:00:10.000Z",
      }),
      source({
        account_id: 452,
        account_name: "Zacard",
        kind: "sub2api_rate",
        auth: "api_key",
        discovery: "pending",
        generation: 1,
        last_error_code: "daily:http_5xx",
        latest_rate: "0.06",
        daily_days: 14,
      }),
      source({
        account_id: 471,
        account_name: "Key only",
        kind: "new_api",
        auth: "api_key",
        discovery: "ok",
        discovery_error: "token_rejected:denied",
        covered_until: "2026-12-18T00:00:00.000Z",
        covered_all: true,
      }),
      source({ account_id: 501, discovery: "error", discovery_error: "brand_new_code" }),
      source({ account_id: 500, account_name: "Other", discovery: "unsupported" }),
      source({ account_id: 503, account_name: "Gone", discovery: "disabled", discovery_error: "not_listed" }),
      source({ account_id: 504, account_name: "Login" }),
    ]);
    const section = dom.host!.querySelector(".upstream-sources")!;
    expect(section.querySelector(".upstream-sources-head")?.textContent).toContain(
      "来源由 Sub2Ops 自动识别，无需手动设置",
    );
    const rows = sourceRows().map((row) => row.textContent ?? "");
    expect(rows).toHaveLength(4);
    for (const text of [
      "Apizn",
      "状态 已识别",
      "类型 上游实扣",
      "凭据 访问令牌（含退款）",
      "地址 https://ai.example.invalid",
      "覆盖 2026/12/16 11:07:50 — 2026/12/18 08:00:00",
      "最新记录",
    ]) {
      expect(rows[0]).toContain(text);
    }
    expect(rows[0]).not.toContain("最新倍率");
    expect(sourceRows()[0].querySelector(".is-warning")).toBeNull();
    for (const text of [
      "状态 尚无数据",
      "类型 倍率估算",
      "凭据 API Key",
      "覆盖 尚未覆盖",
      "最后成功 尚未成功",
      "最新倍率 0.06×",
      "每日倍率 14 天",
    ]) {
      expect(rows[1]).toContain(text);
    }
    expect(rows[1]).not.toContain("仅消耗");
    expect(warnings(1)).toEqual(["读取错误 每日汇总：上游服务错误 5xx"]);
    expect(rows[2]).toContain("凭据 API Key（仅消耗、最近 1000 笔）");
    expect(rows[2]).toContain("覆盖 全部历史 — 2026/12/18 08:00:00");
    expect(warnings(2)).toEqual([
      "状态 已识别（访问令牌被拒绝（无效或无权限），已改用 API Key）",
    ]);
    // A code this page does not know is shown as it is.
    expect(rows[3]).toBe("账号 #501状态 识别失败（brand_new_code）");
    expect(warnings(3)).toHaveLength(1);

    const unused = section.querySelector<HTMLDetailsElement>("details.upstream-unused")!;
    expect(unused.open).toBe(false);
    expect(unused.querySelector("summary")?.textContent).toBe("未启用 · 3 个");
    expect(Array.from(unused.querySelectorAll("div"), (row) => row.textContent)).toEqual([
      "Other不支持",
      "Gone已停用 · 账号已删除或缺少可用的地址与密钥",
      "Login暂无来源",
    ]);
    expect(unused.querySelector(".is-warning")).toBeNull();

    for (const broken of ["undefined", "null", "NaN", "Invalid Date", "1970"]) {
      expect(section.textContent).not.toContain(broken);
    }
    expect(section.querySelectorAll("button, input, select")).toHaveLength(0);
    expect(dom.host!.querySelector('[role="alert"]')).toBeNull();
  });

  it("says when no source is in use, with or without unused ones", async () => {
    await mountSources([]);
    const section = dom.host!.querySelector(".upstream-sources")!;
    expect(section.textContent).toContain("没有使用中的上游来源");
    expect(section.querySelector("details")).toBeNull();
    expect(section.querySelector(".upstream-companion")).toBeNull();
    await dom.render(null);
    await mountSources([source({})]);
    expect(dom.host!.querySelector(".upstream-sources")!.textContent).toContain(
      "没有使用中的上游来源",
    );
    expect(dom.host!.querySelector(".upstream-unused summary")?.textContent).toBe("未启用 · 1 个");
  });

  it.each([
    ["is off", { enabled: false }, "未启用自动识别", false],
    [
      "failed",
      { last_attempt_at: "2026-12-18T00:05:00.000Z", last_success_at: "2026-12-18T00:00:00.000Z", last_error_code: "quota_config", accounts: 4 },
      "最近一次自动识别失败：已保存的访问令牌无法读取（2026/12/18 08:05:00）",
      true,
    ],
    [
      "succeeded",
      { last_attempt_at: "2026-12-18T00:05:00.000Z", last_success_at: "2026-12-18T00:05:00.000Z", accounts: 4 },
      "最近一次自动识别 2026/12/18 08:05:00 · 4 个 API Key 账号",
      false,
    ],
    ["has not run yet", {}, "尚未自动识别", false],
  ])("shows the latest discovery round when it %s", async (_name, round, expected, warning) => {
    await mountSources([], {
      enabled: true,
      last_attempt_at: null,
      last_success_at: null,
      last_error_code: null,
      accounts: null,
      ...round,
    });
    const line = dom.host!.querySelector<HTMLElement>(".upstream-sources .upstream-companion")!;
    expect(line.textContent).toBe(expected);
    expect(line.classList.contains("is-warning")).toBe(warning);
    // The status line sits above the source rows, right after the heading.
    expect(line.previousElementSibling?.classList.contains("upstream-sources-head")).toBe(true);
  });

  it("omits the upstream section when the status has no sources", async () => {
    vi.stubGlobal(
      "fetch",
      vi.fn<typeof fetch>(async () =>
        response({
          last_sync: null,
          sync_error: null,
          accounts: { checked_at: null, error: null },
          pending_deletions: 0,
          checkpoint: null,
        }),
      ),
    );

    await mount(<OperationStatus />);
    expect(dom.host!.querySelector(".upstream-sources")).toBeNull();
  });
});

describe("AuditLog", () => {
  it("ignores a stale page response after a filter starts a newer request", async () => {
    const oldPage = deferred<Response>();
    const fetcher = vi.fn<typeof fetch>(input => {
      const path = String(input);
      if (path.endsWith("/audit")) return oldPage.promise;
      if (path.includes("/audit?action=settle")) {
        return Promise.resolve(response({ items: [audit(2, "settle", "new result")], next_before: null }));
      }
      return Promise.resolve(response({ items: [], next_before: null }));
    });
    vi.stubGlobal("fetch", fetcher);

    await mount(<AuditLog />);
    expect(fetcher).toHaveBeenCalledTimes(1);

    const select = dom.host!.querySelector<HTMLSelectElement>("select")!;
    setSelectValue(select, "settle");
    await flush();
    expect(dom.host!.textContent).toContain("new result");

    await act(async () => {
      oldPage.resolve(response({ items: [audit(1, "create_cycle", "stale result")], next_before: null }));
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(dom.host!.textContent).toContain("new result");
    expect(dom.host!.textContent).not.toContain("stale result");
    expect(dom.host!.querySelector(".audit-list details > summary > svg")).not.toBeNull();
  });

  it("uses Beijing date filters for listing and export, then reports an export error", async () => {
    const fetcher = vi.fn<typeof fetch>(async input => {
      const path = String(input);
      if (path.includes("/audit.csv?")) return response({ detail: "fixture export rejected" }, 413);
      return response({ items: [], next_before: null });
    });
    vi.stubGlobal("fetch", fetcher);

    await mount(<AuditLog />);
    await flush();
    expect(dom.host!.querySelector(".audit-list")).toBeNull();
    expect(dom.host!.textContent).toContain("暂无操作记录");

    const select = dom.host!.querySelector<HTMLSelectElement>("select")!;
    setSelectValue(select, "settle");
    const inputs = dom.host!.querySelectorAll<HTMLInputElement>('input[type="datetime-local"]');
    setInputValue(inputs[0], "2026-10-01T00:00");
    setInputValue(inputs[1], "2026-10-02T00:00");
    await flush();

    const filteredPaths = fetcher.mock.calls
      .map(call => String(call[0]))
      .filter(path => path.includes("/audit?action=settle&from="));
    const filteredPath = filteredPaths[filteredPaths.length - 1];
    expect(filteredPath).toBeDefined();
    expect(filteredPath).toContain("from=2026-09-30T16%3A00%3A00.000Z");
    expect(filteredPath).toContain("to=2026-10-01T16%3A00%3A00.000Z");

    const exportButton = Array.from(dom.host!.querySelectorAll("button"))
      .find(button => button.textContent?.trim() === "导出 CSV") as HTMLButtonElement;
    await act(async () => {
      exportButton.click();
      await Promise.resolve();
      await Promise.resolve();
    });
    await flush();

    const exportPath = fetcher.mock.calls
      .map(call => String(call[0]))
      .find(path => path.includes("/audit.csv?"));
    expect(exportPath).toContain("action=settle");
    expect(exportPath).toContain("from=2026-09-30T16%3A00%3A00.000Z");
    expect(exportPath).toContain("to=2026-10-01T16%3A00%3A00.000Z");
    expect(dom.host!.querySelector('[role="alert"]')?.textContent).toContain("fixture export rejected");
  });

  it("hides retired actions from filter options while translating historical audit rows", async () => {
    const retired = [
      ["reset_estimated", "撤销旧待确认成本配置"],
      ["confirm_local_billing", "确认本地计费依据"],
      ["merge", "合并订单"],
      ["submit", "付款方结清"],
      ["confirm", "管理员标记结清"],
      ["reject", "退回付款"],
      ["split", "拆分订单"],
      ["upstream_source_saved", "保存上游来源"],
      ["upstream_source_deleted", "删除上游来源"],
    ] as const;
    vi.stubGlobal(
      "fetch",
      vi.fn<typeof fetch>(async () =>
        response({
          items: retired.map(([key], idx) => audit(idx + 1, key, `hist-${key}`)),
          next_before: null,
        }),
      ),
    );

    await mount(<AuditLog />);
    const optionValues = Array.from(
      dom.host!.querySelectorAll<HTMLOptionElement>("select option"),
    ).map((opt) => opt.value);
    expect(optionValues).toContain("settle");
    expect(optionValues).toContain("confirm_vendor_bill");
    for (const [key, label] of retired) {
      expect(optionValues).not.toContain(key);
      expect(dom.host!.textContent).toContain(label);
    }
  });

  it("names the App beside the administrator for entries made there", async () => {
    vi.stubGlobal(
      "fetch",
      vi.fn<typeof fetch>(async () =>
        response({
          items: [
            { ...audit(2, "settle", "from the App"), payload: { via: "app" } },
            audit(1, "settle", "from the web"),
          ],
          next_before: null,
        }),
      ),
    );

    await mount(<AuditLog />);
    expect(
      Array.from(dom.host!.querySelectorAll(".audit-list strong + span"), (el) => el.textContent),
    ).toEqual(["Fixture Admin · 经 App", "Fixture Admin"]);
  });

  it("builds clean pagination query strings without stray ?& when unfiltered", async () => {
    const fetcher = vi.fn<typeof fetch>(async (input) => {
      const path = String(input);
      if (path.includes("before=10")) {
        return response({ items: [audit(9, "settle", "page 2")], next_before: null });
      }
      return response({ items: [audit(10, "settle", "page 1")], next_before: 10 });
    });
    vi.stubGlobal("fetch", fetcher);

    await mount(<AuditLog />);
    expect(String(fetcher.mock.calls[0][0])).toBe("/settlement/api/v1/audit");

    const more = Array.from(dom.host!.querySelectorAll<HTMLButtonElement>("button"))
      .find((b) => b.textContent?.trim() === "加载更多")!;
    await act(async () => {
      more.click();
      await Promise.resolve();
      await Promise.resolve();
    });
    await flush();

    const page2Path = String(fetcher.mock.calls[1][0]);
    expect(page2Path).toBe("/settlement/api/v1/audit?before=10");
    expect(page2Path).not.toContain("?&");
    expect(dom.host!.textContent).toContain("page 2");
  });
});
