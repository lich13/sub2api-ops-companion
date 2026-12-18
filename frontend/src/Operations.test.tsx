// @vitest-environment jsdom

import { act, type ReactNode } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { setCsrf } from "./api";
import { AuditLog, OperationStatus } from "./Operations";
import {
  deferred,
  flush,
  jsonResponse as response,
  renderWithDialog,
  setInputValue,
  setSelectValue,
} from "./test-utils";

const dom = renderWithDialog();

function sourceRows() {
  return Array.from(
    dom.host!.querySelectorAll<HTMLElement>(".upstream-sources > div:not(.upstream-sources-head)"),
  );
}

async function mount(element: ReactNode) {
  await dom.render(element);
  await flush();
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

  it("lists each upstream source with coverage, last success, latest rate or record, and error code", async () => {
    vi.stubGlobal(
      "fetch",
      vi.fn<typeof fetch>(async () =>
        response({
          last_sync: "2026-12-18T00:00:00.000Z",
          sync_error: null,
          accounts: { checked_at: "2026-12-18T00:00:00.000Z", error: null },
          pending_deletions: 0,
          checkpoint: null,
          upstream_sources: [
            {
              account_id: 468,
              kind: "new_api",
              covered_from: "2026-12-16T03:07:50.000Z",
              covered_until: "2026-12-18T00:00:00.000Z",
              last_attempt_at: "2026-12-18T00:00:30.000Z",
              last_success_at: "2026-12-18T00:00:30.000Z",
              last_error_code: null,
              latest_rate: null,
              latest_record_at: "2026-12-17T23:59:58.000Z",
            },
            {
              account_id: 452,
              kind: "sub2api_rate",
              covered_from: null,
              covered_until: null,
              last_attempt_at: "2026-12-18T00:01:00.000Z",
              last_success_at: null,
              last_error_code: "http_502",
              latest_rate: "0.06",
              latest_record_at: null,
            },
          ],
        }),
      ),
    );

    await mount(<OperationStatus />);
    const rows = sourceRows();
    expect(rows).toHaveLength(2);
    expect(rows[0].textContent).toContain("账号 #468 · new-api · 上游实扣");
    expect(rows[0].textContent).toContain("最新记录");
    expect(rows[0].textContent).not.toContain("尚未成功");
    expect(rows[0].querySelector(".is-warning")).toBeNull();
    expect(rows[1].textContent).toContain("账号 #452 · Sub2API · 倍率估算");
    expect(rows[1].textContent).toContain("覆盖 尚未覆盖");
    expect(rows[1].textContent).toContain("最后成功 尚未成功");
    expect(rows[1].textContent).toContain("最新倍率 0.06×");
    expect(rows[1].querySelector(".is-warning")?.textContent).toContain("错误 http_502");
    expect(dom.host!.querySelector('[role="alert"]')).toBeNull();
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

const sourceAccounts = [
  { id: 468, name: "Apizn", deleted: false },
  { id: 452, name: "Zacard", deleted: false },
  { id: 500, name: "Removed parent", deleted: true },
];

function statusWith(sources: unknown[]) {
  return {
    last_sync: null,
    sync_error: null,
    accounts: { checked_at: null, error: null },
    pending_deletions: 0,
    checkpoint: null,
    upstream_sources: sources,
  };
}

function source(overrides: Record<string, unknown> = {}) {
  return {
    account_id: 452,
    account_name: "Zacard",
    kind: "sub2api_rate",
    base_url: "https://rate.example.invalid",
    has_credential: true,
    token_name: null,
    user_id: null,
    enabled: true,
    version: 3,
    updated_at: "2026-12-18T00:00:00.000Z",
    covered_from: null,
    covered_until: null,
    last_attempt_at: null,
    last_success_at: null,
    last_error_code: null,
    latest_rate: "0.06",
    latest_record_at: null,
    ...overrides,
  };
}

function openDialog() {
  const found = dom.host!.querySelector<HTMLElement>("dialog[open]");
  if (!found) throw new Error("dialog not open");
  return found;
}

function buttonIn(root: Element, text: string) {
  const found = Array.from(root.querySelectorAll<HTMLButtonElement>("button"))
    .find(value => value.textContent?.trim() === text);
  if (!found) throw new Error(`button not found: ${text}`);
  return found;
}

function fieldIn(root: Element, text: string) {
  const label = Array.from(root.querySelectorAll("label"))
    .find(value => value.textContent?.includes(text));
  const field = label?.querySelector<HTMLInputElement>("input") ?? label?.querySelector<HTMLSelectElement>("select");
  if (!field) throw new Error(`field not found: ${text}`);
  return field;
}

async function press(element: HTMLElement) {
  await act(async () => {
    element.click();
    await Promise.resolve();
  });
  await flush();
}

function requests(fetcher: { mock: { calls: Parameters<typeof fetch>[] } }, method: string) {
  return fetcher.mock.calls
    .filter(([, init]) => init?.method === method)
    .map(([input, init]) => ({
      path: String(input),
      headers: init?.headers as Record<string, string>,
      body: JSON.parse(String(init?.body)),
    }));
}

describe("Upstream source management", () => {
  afterEach(() => setCsrf(""));

  it("adds a new-api source for an unconfigured parent account and shows the saved row", async () => {
    setCsrf("csrf-fixture", 9);
    const fetcher = vi.fn<typeof fetch>(async (input, init) => {
      const path = String(input);
      if (path.endsWith("/operations/status")) return response(statusWith([source()]));
      if (path.endsWith("/upstream-sources/468") && init?.method === "PUT") {
        return response(source({
          account_id: 468,
          account_name: "Apizn",
          kind: "new_api",
          base_url: "https://ai.example.invalid",
          token_name: "team",
          user_id: "42",
          version: 1,
          latest_rate: null,
        }));
      }
      return response({});
    });
    vi.stubGlobal("fetch", fetcher);

    await mount(<OperationStatus accounts={sourceAccounts} loadAccounts={vi.fn()} />);
    expect(sourceRows()).toHaveLength(1);
    await press(buttonIn(dom.host!, "新增来源"));

    const dialog = openDialog();
    const account = fieldIn(dialog, "母账号") as HTMLSelectElement;
    expect(Array.from(account.options).map(option => option.textContent)).toEqual(["Apizn"]);
    const secret = fieldIn(dialog, "访问令牌") as HTMLInputElement;
    expect(secret.type).toBe("password");
    expect(secret.getAttribute("autocomplete")).toBe("off");
    expect(secret.placeholder).toBe("选填");
    expect(dialog.textContent).toContain("不填时不自动抓取，仅供管理员用命令导入 CSV");
    expect(dialog.textContent).toContain("旧版 new-api 需要");

    setInputValue(fieldIn(dialog, "上游地址") as HTMLInputElement, "https://ai.example.invalid");
    setInputValue(secret, "tok-fixture-secret");
    setInputValue(fieldIn(dialog, "令牌名称") as HTMLInputElement, "team");
    setInputValue(fieldIn(dialog, "用户 ID") as HTMLInputElement, "42");
    await press(buttonIn(dialog, "保存"));

    const [put] = requests(fetcher, "PUT");
    expect(put.path).toBe("/settlement/api/v1/upstream-sources/468");
    expect(put.body).toEqual({
      version: null,
      kind: "new_api",
      base_url: "https://ai.example.invalid",
      credential: "tok-fixture-secret",
      token_name: "team",
      user_id: "42",
      enabled: true,
    });
    expect(put.headers["X-CSRF-Token"]).toBe("csrf-fixture");
    expect(put.headers["Idempotency-Key"]).toBeTruthy();
    expect(dom.host!.querySelector("dialog")).toBeNull();
    expect(sourceRows().map(row => row.querySelector("strong")?.textContent)).toEqual([
      "Zacard · Sub2API · 倍率估算",
      "Apizn · new-api · 上游实扣",
    ]);
    expect(dom.host!.textContent).not.toContain("tok-fixture-secret");
    expect(JSON.stringify({ ...window.localStorage })).not.toContain("tok-fixture-secret");
    expect(window.location.href).not.toContain("tok-fixture-secret");
  });

  it("edits a source without resending a blank credential and marks it disabled", async () => {
    const fetcher = vi.fn<typeof fetch>(async (input, init) => {
      const path = String(input);
      if (path.endsWith("/operations/status")) {
        return response(statusWith([
          source({ account_id: 468, account_name: "Apizn", kind: "new_api", base_url: "https://ai.example.invalid", token_name: "team", user_id: null, version: 3 }),
          source({ has_credential: false }),
        ]));
      }
      if (init?.method === "PUT") {
        const body = JSON.parse(String(init.body));
        return response(source({ account_id: 468, account_name: "Apizn", ...body, has_credential: true, version: 4 }));
      }
      return response({});
    });
    vi.stubGlobal("fetch", fetcher);

    await mount(<OperationStatus accounts={sourceAccounts} />);
    const [apizn, zacard] = sourceRows();

    await press(buttonIn(zacard, "编辑"));
    expect((fieldIn(openDialog(), "sk 密钥") as HTMLInputElement).placeholder).toBe("未设置");
    await press(buttonIn(openDialog(), "取消"));

    await press(buttonIn(apizn, "编辑"));
    const dialog = openDialog();
    expect((fieldIn(dialog, "母账号") as HTMLInputElement).value).toBe("Apizn");
    expect((fieldIn(dialog, "访问令牌") as HTMLInputElement).placeholder).toBe("已设置，留空不修改");
    expect((fieldIn(dialog, "令牌名称") as HTMLInputElement).value).toBe("team");
    setInputValue(fieldIn(dialog, "上游地址") as HTMLInputElement, "https://ai.example.invalid/v1");
    await press(fieldIn(dialog, "启用"));
    expect(dialog.textContent).toContain("停用后不再抓取");
    await press(buttonIn(dialog, "保存"));

    const [put] = requests(fetcher, "PUT");
    expect(put.path).toBe("/settlement/api/v1/upstream-sources/468");
    expect(put.body).toEqual({
      version: 3,
      kind: "new_api",
      base_url: "https://ai.example.invalid/v1",
      token_name: "team",
      user_id: null,
      enabled: false,
    });
    expect(put.body).not.toHaveProperty("credential");
    expect(sourceRows()[0].textContent).toContain("已停用");
    expect(sourceRows()[0].textContent).toContain("https://ai.example.invalid/v1");
  });

  it("asks for confirmation before deleting and then removes the row", async () => {
    const fetcher = vi.fn<typeof fetch>(async (input) => {
      if (String(input).endsWith("/operations/status")) return response(statusWith([source()]));
      return response({});
    });
    vi.stubGlobal("fetch", fetcher);

    await mount(<OperationStatus accounts={sourceAccounts} />);
    await press(buttonIn(sourceRows()[0], "删除"));
    const dialog = openDialog();
    expect(dialog.textContent).toContain("确定删除「Zacard」的上游来源？");
    expect(dialog.textContent).toContain("已抓取的记录保留，相关周期改回本地消费比例");
    expect(requests(fetcher, "DELETE")).toHaveLength(0);

    await press(buttonIn(dialog, "取消"));
    expect(dom.host!.querySelector("dialog")).toBeNull();
    expect(requests(fetcher, "DELETE")).toHaveLength(0);

    await press(buttonIn(sourceRows()[0], "删除"));
    await press(buttonIn(openDialog(), "确认删除"));
    const [del] = requests(fetcher, "DELETE");
    expect(del.path).toBe("/settlement/api/v1/upstream-sources/452");
    expect(del.body).toEqual({ version: 3 });
    expect(sourceRows()).toHaveLength(0);
    expect(dom.host!.textContent).toContain("尚未配置上游来源");
  });

  it("shows a refresh hint on a version conflict, reloads the list, and clears the typed credential", async () => {
    let statusCalls = 0;
    const fetcher = vi.fn<typeof fetch>(async (input, init) => {
      if (String(input).endsWith("/operations/status")) {
        statusCalls += 1;
        return response(statusWith([source({ version: statusCalls === 1 ? 3 : 5 })]));
      }
      if (init?.method === "PUT") return response({ detail: "上游来源版本已变化" }, 409);
      return response({});
    });
    vi.stubGlobal("fetch", fetcher);

    await mount(<OperationStatus accounts={sourceAccounts} />);
    await press(buttonIn(sourceRows()[0], "编辑"));
    const dialog = openDialog();
    const secret = fieldIn(dialog, "sk 密钥") as HTMLInputElement;
    setInputValue(secret, "sk-fixture-secret");
    await press(buttonIn(dialog, "保存"));

    expect(requests(fetcher, "PUT")[0].body).toMatchObject({ version: 3, credential: "sk-fixture-secret" });
    expect(dialog.querySelector('[role="alert"]')?.textContent).toContain("上游来源已被修改，列表已刷新，请关闭后重新编辑");
    expect(secret.value).toBe("");
    expect(statusCalls).toBe(2);
    expect(dom.host!.querySelector("dialog[open]")).not.toBeNull();
  });

  it("requires a new credential when the upstream origin changes but not for a path-only change", async () => {
    const fetcher = vi.fn<typeof fetch>(async (input, init) => {
      if (String(input).endsWith("/operations/status")) {
        return response(statusWith([source({ account_id: 468, account_name: "Apizn", kind: "new_api", base_url: "https://ai.example.invalid" })]));
      }
      if (init?.method === "PUT") {
        return response(source({ account_id: 468, account_name: "Apizn", kind: "new_api", ...JSON.parse(String(init.body)), version: 4 }));
      }
      return response({});
    });
    vi.stubGlobal("fetch", fetcher);

    await mount(<OperationStatus accounts={sourceAccounts} />);
    await press(buttonIn(sourceRows()[0], "编辑"));
    let dialog = openDialog();
    const baseUrl = fieldIn(dialog, "上游地址") as HTMLInputElement;
    const secret = fieldIn(dialog, "访问令牌") as HTMLInputElement;

    for (const moved of ["https://other.example.invalid", "https://ai.example.invalid:8443", "http://ai.example.invalid"]) {
      setInputValue(baseUrl, moved);
      expect(dialog.textContent).toContain("更换上游地址需要重新填写令牌");
      expect(secret.placeholder).toBe("必填");
    }
    setInputValue(baseUrl, "https://other.example.invalid/api");
    await press(buttonIn(dialog, "保存"));
    expect(dialog.querySelector('[role="alert"]')?.textContent).toContain("更换上游地址需要重新填写令牌");
    expect(requests(fetcher, "PUT")).toHaveLength(0);

    setInputValue(secret, "tok-moved");
    await press(buttonIn(dialog, "保存"));
    expect(requests(fetcher, "PUT")[0].body).toMatchObject({ base_url: "https://other.example.invalid/api", credential: "tok-moved", version: 3 });

    await press(buttonIn(sourceRows()[0], "编辑"));
    dialog = openDialog();
    setInputValue(fieldIn(dialog, "上游地址") as HTMLInputElement, "https://other.example.invalid/v2/");
    expect(dialog.textContent).not.toContain("更换上游地址需要重新填写令牌");
    expect((fieldIn(dialog, "访问令牌") as HTMLInputElement).placeholder).toBe("已设置，留空不修改");
    await press(buttonIn(dialog, "保存"));
    const second = requests(fetcher, "PUT")[1].body;
    expect(second).toMatchObject({ base_url: "https://other.example.invalid/v2/", version: 4 });
    expect(second).not.toHaveProperty("credential");
  });

  it("renders a source reset to a new generation with empty coverage after saving", async () => {
    const fetcher = vi.fn<typeof fetch>(async (input, init) => {
      if (String(input).endsWith("/operations/status")) {
        return response(statusWith([source({
          account_id: 468,
          account_name: "Apizn",
          kind: "new_api",
          base_url: "https://ai.example.invalid",
          generation: 1,
          covered_from: "2026-12-16T03:07:50.000Z",
          covered_until: "2026-12-18T00:00:00.000Z",
          last_success_at: "2026-12-18T00:00:30.000Z",
          latest_record_at: "2026-12-17T23:59:58.000Z",
        })]));
      }
      if (init?.method === "PUT") {
        return response(source({
          account_id: 468,
          account_name: "Apizn",
          kind: "new_api",
          base_url: "https://other.example.invalid",
          generation: 2,
          version: 4,
          covered_from: null,
          covered_until: null,
          last_attempt_at: null,
          last_success_at: null,
          last_error_code: null,
          latest_rate: null,
          latest_record_at: null,
        }));
      }
      return response({});
    });
    vi.stubGlobal("fetch", fetcher);

    await mount(<OperationStatus accounts={sourceAccounts} />);
    expect(sourceRows()[0].textContent).not.toContain("尚未覆盖");
    await press(buttonIn(sourceRows()[0], "编辑"));
    const dialog = openDialog();
    setInputValue(fieldIn(dialog, "上游地址") as HTMLInputElement, "https://other.example.invalid");
    setInputValue(fieldIn(dialog, "访问令牌") as HTMLInputElement, "tok-next");
    await press(buttonIn(dialog, "保存"));

    const row = sourceRows()[0].textContent ?? "";
    expect(row).toContain("覆盖 尚未覆盖");
    expect(row).toContain("最后成功 尚未成功");
    expect(row).toContain("最新记录 —");
    for (const broken of ["Invalid Date", "NaN", "undefined", "null", "进行中"]) {
      expect(row).not.toContain(broken);
    }
  });

  it("requires https and an sk key for new sub2api sources before sending anything", async () => {
    const fetcher = vi.fn<typeof fetch>(async (input, init) => {
      if (String(input).endsWith("/operations/status")) return response(statusWith([]));
      if (init?.method === "PUT") return response(source({ account_id: 468, account_name: "Apizn" }));
      return response({});
    });
    vi.stubGlobal("fetch", fetcher);

    await mount(<OperationStatus accounts={sourceAccounts} />);
    expect(dom.host!.textContent).toContain("尚未配置上游来源");
    await press(buttonIn(dom.host!, "新增来源"));
    const dialog = openDialog();
    expect(Array.from((fieldIn(dialog, "母账号") as HTMLSelectElement).options).map(option => option.textContent))
      .toEqual(["Apizn", "Zacard"]);
    setSelectValue(fieldIn(dialog, "类型") as HTMLSelectElement, "sub2api_rate");
    await flush();
    expect((fieldIn(dialog, "sk 密钥") as HTMLInputElement).placeholder).toBe("必填");
    expect(dialog.textContent).not.toContain("令牌名称");

    setInputValue(fieldIn(dialog, "上游地址") as HTMLInputElement, "http://rate.example.invalid");
    await press(buttonIn(dialog, "保存"));
    expect(dialog.querySelector('[role="alert"]')?.textContent).toContain("上游地址必须以 https:// 开头");

    setInputValue(fieldIn(dialog, "上游地址") as HTMLInputElement, "https://rate.example.invalid");
    await press(buttonIn(dialog, "保存"));
    expect(dialog.querySelector('[role="alert"]')?.textContent).toContain("Sub2API 来源必须填写 sk 密钥");
    expect(requests(fetcher, "PUT")).toHaveLength(0);

    setInputValue(fieldIn(dialog, "sk 密钥") as HTMLInputElement, "sk-fixture");
    await press(buttonIn(dialog, "保存"));
    expect(requests(fetcher, "PUT")[0]).toMatchObject({
      path: "/settlement/api/v1/upstream-sources/468",
      body: { version: null, kind: "sub2api_rate", credential: "sk-fixture", token_name: null, user_id: null, enabled: true },
    });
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

  it("labels upstream source audit actions in Chinese and filters by them", async () => {
    const fetcher = vi.fn<typeof fetch>(async (input) => {
      const path = String(input);
      if (path.includes("action=upstream_source_deleted")) {
        return response({ items: [audit(2, "upstream_source_deleted", "removed")], next_before: null });
      }
      return response({
        items: [audit(1, "upstream_source_saved", "saved"), audit(2, "upstream_source_deleted", "removed")],
        next_before: null,
      });
    });
    vi.stubGlobal("fetch", fetcher);

    await mount(<AuditLog />);
    const titles = () => Array.from(dom.host!.querySelectorAll(".audit-list strong")).map(el => el.textContent);
    expect(titles()).toEqual(["保存上游来源", "删除上游来源"]);
    expect(dom.host!.textContent).not.toContain("upstream_source_saved");

    const select = dom.host!.querySelector<HTMLSelectElement>("select")!;
    const options = Array.from(select.options).map(opt => [opt.value, opt.textContent]);
    expect(options).toContainEqual(["upstream_source_saved", "保存上游来源"]);
    expect(options).toContainEqual(["upstream_source_deleted", "删除上游来源"]);
    setSelectValue(select, "upstream_source_deleted");
    await flush();
    expect(String(fetcher.mock.calls.at(-1)?.[0])).toBe("/settlement/api/v1/audit?action=upstream_source_deleted");
    expect(titles()).toEqual(["删除上游来源"]);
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
