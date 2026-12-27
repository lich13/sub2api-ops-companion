// @vitest-environment jsdom
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import sharedYaml from "../../tests/contracts/structured-config.json";
import Sub2ApiConfig, { type ConfigDocument } from "./Sub2ApiConfig";
import { structuredText, structuredValue } from "./sub2apiStructuredYaml";
import { configPreview } from "./sub2apiConfigPreview";
import { api, command } from "./bridge";
vi.mock("./bridge", () => ({ api: vi.fn(), command: vi.fn() }));
const numberField = vi.hoisted(() => vi.fn());
vi.mock("./NumberFieldInput", async (original) => {
  const actual = await original<typeof import("./NumberFieldInput")>();
  numberField.mockImplementation(actual.NumberFieldInput);
  return { ...actual, NumberFieldInput: numberField };
});
Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });
let container: HTMLDivElement, root: Root, fixture: ConfigDocument;
const button = (text: string) =>
  [...container.querySelectorAll<HTMLButtonElement>("button")].find(
    (b) => b.textContent === text,
  )!;
const input = (path: string) =>
  container.querySelector<HTMLInputElement>(`[aria-label="${path}"]`)!;
async function fill(el: HTMLInputElement, value: string) {
  await act(async () => {
    Object.getOwnPropertyDescriptor(
      HTMLInputElement.prototype,
      "value",
    )!.set!.call(el, value);
    el.dispatchEvent(new Event("input", { bubbles: true }));
  });
}
async function select(label: string, value: string) {
  await act(async () => {
    const el = container.querySelector<HTMLSelectElement>(
      `[aria-label="${label}"]`,
    )!;
    el.value = value;
    el.dispatchEvent(new Event("change", { bubbles: true }));
  });
}
async function yaml(path: string, value: string) {
  await act(async () => {
    const el = container.querySelector<HTMLTextAreaElement>(
      `textarea[aria-label="${path}"]`,
    )!;
    Object.getOwnPropertyDescriptor(
      HTMLTextAreaElement.prototype,
      "value",
    )!.set!.call(el, value);
    el.dispatchEvent(new Event("input", { bubbles: true }));
  });
}
const changesSent = () =>
  (
    vi.mocked(api).mock.calls.find((c) => c[1].endsWith("/validate"))?.[2] as
      { changes?: unknown } | undefined
  )?.changes;
beforeEach(() => {
  fixture = structuredClone(
    configPreview("/sub2api-config", {}) as ConfigDocument,
  );
  vi.mocked(api).mockImplementation(async (_method, path) => {
    if (path === "/sub2api-system/version")
      return { version: "0.2.19" } as never;
    if (path === "/sub2api-system/check-updates?force=true")
      return {
        current_version: "0.2.19",
        latest_version: "0.2.19",
        has_update: false,
        build_type: "release",
      } as never;
    if (path === "/sub2api-config") return fixture as never;
    if (path.endsWith("/validate")) return { valid: true, errors: [] } as never;
    if (path.endsWith("/apply"))
      return { status: "restarting", message: "正在重启" } as never;
    if (path.endsWith("/operation"))
      return { status: "restored", message: "已恢复上次配置" } as never;
    throw new Error(path);
  });
  container = document.createElement("div");
  document.body.append(container);
  root = createRoot(container);
});
afterEach(async () => {
  await act(async () => root.unmount());
  container.remove();
  vi.clearAllMocks();
});
it("shows only supported editable fields and removes unknown and environment sections", async () => {
  await act(async () => root.render(<Sub2ApiConfig active online />));
  expect(container.textContent).toContain(`运行 ${fixture.version}`);
  expect(input("server.port")).toBeNull();
  expect(container.textContent).not.toContain("SERVER_PORT");
  expect(container.textContent).not.toContain("未识别或失效字段");
  expect(container.querySelector('option[value="environment"]')).toBeNull();
  for (const path of [
    "jwt.expire_hour",
    "jwt.refresh_window_minutes",
    "rate_limit.requests_per_minute",
  ]) {
    await fill(input("搜索配置字段"), path);
    expect(container.querySelectorAll(".config-field")).toHaveLength(0);
  }
  await fill(input("搜索配置字段"), "log.level");
  expect(input("log.level").disabled).toBe(false);
});
it("keeps edits across tab changes and preserves draft after automatic restoration", async () => {
  await act(async () => root.render(<Sub2ApiConfig active online />));
  await fill(input("搜索配置字段"), "load_batch_cache_ttl_ms");
  await fill(input("gateway.scheduling.load_batch_cache_ttl_ms"), "300");
  await act(async () => root.render(<Sub2ApiConfig active={false} online />));
  await act(async () => root.render(<Sub2ApiConfig active online />));
  expect(input("gateway.scheduling.load_batch_cache_ttl_ms").value).toBe("300");
  await act(async () => button("应用并重启").click());
  expect(container.querySelector('[role="dialog"]')?.textContent).toContain(
    "300",
  );
  await act(async () => button("确认应用并重启").click());
  expect(container.textContent).toContain("已恢复上次配置");
  expect(input("gateway.scheduling.load_batch_cache_ttl_ms").value).toBe("300");
  expect(
    vi.mocked(api).mock.calls.find((c) => c[1].endsWith("/apply"))?.[2],
  ).toMatchObject({
    changes: [
      {
        path: "gateway.scheduling.load_batch_cache_ttl_ms",
        remove: false,
        value: 300,
      },
    ],
  });
});
it("keeps existing fields editable with a version notice", async () => {
  fixture.version = "0.2.20";
  fixture.reason = "运行版本与配置说明不同；已有字段仍可编辑";
  await act(async () => root.render(<Sub2ApiConfig active online />));
  expect(container.textContent).toContain(fixture.reason);
  await fill(input("搜索配置字段"), "max_same_account_retries_gemini");
  const field = input("gateway.max_same_account_retries_gemini");
  expect(field.disabled).toBe(false);
  await fill(field, "5");
  await act(async () => button("检查配置").click());
  expect(changesSent()).toEqual([
    {
      path: "gateway.max_same_account_retries_gemini",
      remove: false,
      value: 5,
    },
  ]);
  expect(button("应用并重启").disabled).toBe(false);
});
it("refreshes runtime identity on reopening and stops stale drafts", async () => {
  await act(async () => root.render(<Sub2ApiConfig active online />));
  await fill(input("搜索配置字段"), "load_batch_cache_ttl_ms");
  await fill(input("gateway.scheduling.load_batch_cache_ttl_ms"), "300");
  await act(async () => root.render(<Sub2ApiConfig active={false} online />));
  fixture = { ...fixture, runtime_revision: "b".repeat(64) };
  await act(async () => root.render(<Sub2ApiConfig active online />));
  expect(container.textContent).toContain("文件或运行进程已变更");
  expect(input("gateway.scheduling.load_batch_cache_ttl_ms").value).toBe("300");
  expect(button("应用并重启").disabled).toBe(true);
});
it("leaves the fields open during a reread and renders only the changed one", async () => {
  const original = vi.mocked(api).getMockImplementation()!;
  let answer: ((value: ConfigDocument) => void) | undefined;
  await act(async () => root.render(<Sub2ApiConfig active online />));
  vi.mocked(api).mockImplementation((...args) =>
    args[1] === "/sub2api-config"
      ? (new Promise<ConfigDocument>((resolve) => {
          answer = resolve;
        }) as never)
      : original(...args),
  );
  const reopen = async () => {
    await act(async () => root.render(<Sub2ApiConfig active={false} online />));
    await act(async () => root.render(<Sub2ApiConfig active online />));
  };
  const path = "gateway.scheduling.load_batch_cache_ttl_ms";
  await fill(input("搜索配置字段"), "gateway.scheduling");
  numberField.mockClear();

  await reopen();
  const changed = structuredClone(fixture);
  changed.values[path] = {
    ...changed.values[path],
    configured: true,
    yaml: 450,
    effective: 450,
  };
  changed.revision = "c".repeat(64);
  await act(async () => answer!(changed));
  expect(input(path).value).toBe("450");
  expect(
    container.querySelectorAll(".config-field input").length,
  ).toBeGreaterThan(1);
  expect(
    new Set(numberField.mock.calls.map(([props]) => props["aria-label"])),
  ).toEqual(new Set([path]));

  await reopen();
  expect(input(path).disabled).toBe(false);
  await fill(input(path), "300");
  expect(button("检查配置").disabled).toBe(true);
  expect(button("应用并重启").disabled).toBe(true);
  await act(async () => answer!(structuredClone(changed)));
  expect(input(path).value).toBe("300");
  expect(button("应用并重启").disabled).toBe(false);
});
it("locates field validation errors and keeps the draft", async () => {
  const original = vi.mocked(api).getMockImplementation()!;
  vi.mocked(api).mockImplementation(async (...args) =>
    args[1].endsWith("/validate")
      ? ({
          valid: false,
          errors: [
            {
              path: "gateway.scheduling.load_batch_cache_ttl_ms",
              message: "必须大于 0",
            },
          ],
        } as never)
      : original(...args),
  );
  await act(async () => root.render(<Sub2ApiConfig active online />));
  await fill(input("搜索配置字段"), "load_batch_cache_ttl_ms");
  await fill(input("gateway.scheduling.load_batch_cache_ttl_ms"), "-1");
  await act(async () => button("应用并重启").click());
  expect(container.textContent).toContain("必须大于 0");
  expect(container.querySelector('[role="dialog"]')).toBeNull();
  expect(input("gateway.scheduling.load_batch_cache_ttl_ms").value).toBe("-1");
});
it("can recover an ongoing operation after reopening while the upstream is offline", async () => {
  const original = vi.mocked(api).getMockImplementation()!;
  let reads = 0;
  vi.mocked(api).mockImplementation(async (...args) =>
    args[1].endsWith("/operation")
      ? ({
          status: ++reads === 1 ? "restarting" : "restored",
          message: reads === 1 ? "正在重启" : "已恢复上次配置",
        } as never)
      : original(...args),
  );
  await act(async () => root.render(<Sub2ApiConfig active online={false} />));
  expect(reads).toBe(2);
  expect(container.textContent).toContain("已恢复上次配置");
});

it("edits default values directly and removes an unchanged draft without writing defaults", async () => {
  await act(async () => root.render(<Sub2ApiConfig active online />));
  expect(input("server.host").disabled).toBe(false);
  expect(button("应用并重启").disabled).toBe(true);
  await fill(input("server.host"), "127.0.0.1");
  await act(async () => button("检查配置").click());
  expect(changesSent()).toEqual([
    { path: "server.host", remove: false, value: "127.0.0.1" },
  ]);
  await fill(input("server.host"), "0.0.0.0");
  expect(button("应用并重启").disabled).toBe(true);
  expect(container.querySelectorAll(".config-field.changed")).toHaveLength(0);
});

it("supports explicit defaults and restoring YAML without turning an unset list into an empty list", async () => {
  await act(async () => root.render(<Sub2ApiConfig active online />));
  await fill(input("搜索配置字段"), "server.host");
  await act(async () =>
    container
      .querySelector<HTMLElement>(".config-field-details summary")!
      .click(),
  );
  await act(async () => button("写入默认值").click());
  await act(async () => button("检查配置").click());
  expect(changesSent()).toEqual([
    { path: "server.host", remove: false, value: "0.0.0.0" },
  ]);
  await act(async () => button("恢复默认").click());
  expect(button("应用并重启").disabled).toBe(true);
  await fill(input("搜索配置字段"), "server.trusted_proxies");
  expect(input("server.trusted_proxies").value).toBe("");
  await yaml("server.trusted_proxies", "[]");
  expect(button("应用并重启").disabled).toBe(false);
  await act(async () => button("撤销全部").click());
  await fill(input("搜索配置字段"), "log.level");
  await act(async () => button("恢复默认").click());
  vi.mocked(api).mockClear();
  await act(async () => button("应用并重启").click());
  expect(changesSent()).toEqual([{ path: "log.level", remove: true }]);
  expect(container.querySelector('[role="dialog"]')?.textContent).toContain(
    "删除 YAML 项",
  );
});

it("shows global matches and lets a group narrow them without losing the original group", async () => {
  await act(async () => root.render(<Sub2ApiConfig active online />));
  await fill(input("搜索配置字段"), ".port");
  for (const path of ["database.port", "redis.port"])
    expect(input(path)).not.toBeNull();
  await select("选择配置分组", "database");
  expect(input("database.port")).not.toBeNull();
  expect(input("server.port")).toBeNull();
  await fill(input("搜索配置字段"), "");
  expect(input("server.host")).not.toBeNull();
});

it("collects changed fields from multiple groups and preserves their values", async () => {
  await act(async () => root.render(<Sub2ApiConfig active online />));
  await fill(input("server.host"), "127.0.0.1");
  await fill(input("搜索配置字段"), "log.level");
  await select("log.level", "warn");
  await act(async () => button("2 项修改").click());
  expect(input("server.host").value).toBe("127.0.0.1");
  expect(input("log.level").value).toBe("warn");
  expect(container.querySelectorAll(".config-field")).toHaveLength(2);
});

it("searches internal fields and opens their parent explanation", async () => {
  const child = fixture.catalog.fields.find((f) => f.internal)!;
  const parent = fixture.catalog.fields.find(
    (f) => !f.internal && child.path.startsWith(f.path),
  )!;
  await act(async () => root.render(<Sub2ApiConfig active online />));
  await fill(input("搜索配置字段"), child.path);
  expect(input(parent.path)).not.toBeNull();
  expect(
    container.querySelector<HTMLDetailsElement>(".config-field-details")!.open,
  ).toBe(true);
  expect(container.textContent).toContain(child.description);
});

it("retains invalid YAML through navigation and blocks validation until corrected", async () => {
  await act(async () => root.render(<Sub2ApiConfig active online />));
  await fill(input("搜索配置字段"), "server.trusted_proxies");
  await yaml("server.trusted_proxies", "[unterminated");
  await fill(input("搜索配置字段"), "log.level");
  await fill(input("搜索配置字段"), "server.trusted_proxies");
  expect(input("server.trusted_proxies").value).toBe("[unterminated");
  await act(async () => button("应用并重启").click());
  expect(
    vi.mocked(api).mock.calls.some((c) => c[1].endsWith("/validate")),
  ).toBe(false);
  expect(container.querySelector('[role="dialog"]')).toBeNull();
  expect(document.activeElement).toBe(input("server.trusted_proxies"));
  await yaml("server.trusted_proxies", "- 127.0.0.1");
  await act(async () => button("检查配置").click());
  expect(changesSent()).toEqual([
    { path: "server.trusted_proxies", remove: false, value: ["127.0.0.1"] },
  ]);
});

it("focuses validation failures even when another group is visible", async () => {
  const original = vi.mocked(api).getMockImplementation()!;
  vi.mocked(api).mockImplementation(async (...args) =>
    args[1].endsWith("/validate")
      ? ({
          valid: false,
          errors: [{ path: "server.host", message: "地址无效" }],
        } as never)
      : original(...args),
  );
  await act(async () => root.render(<Sub2ApiConfig active online />));
  await fill(input("server.host"), "invalid");
  await fill(input("搜索配置字段"), "log.level");
  await act(async () => button("检查配置").click());
  expect(document.activeElement).toBe(input("server.host"));
  expect(input("server.host").getAttribute("aria-invalid")).toBe("true");
  expect(
    container.querySelector(".config-field-errors")?.textContent,
  ).toContain("地址无效");
});

it("keeps editable entries reachable with filtered counts and no empty groups", async () => {
  await act(async () => root.render(<Sub2ApiConfig active online />));
  const seen = new Set<string>();
  const internal = new Set<string>();
  const editable = fixture.catalog.fields.filter(
    (f) =>
      !f.internal &&
      f.status === "supported" &&
      f.editable &&
      fixture.values[f.path]?.editable,
  );
  for (const group of fixture.catalog.groups) {
    if (!editable.some((f) => f.group === group.id)) {
      expect(
        container.querySelector(
          `.config-mobile-group option[value="${group.id}"]`,
        ),
      ).toBeNull();
      continue;
    }
    await select("选择配置分组", group.id);
    for (const element of container.querySelectorAll<HTMLElement>(
      "[data-config-path]",
    ))
      seen.add(element.dataset.configPath!);
    for (const element of container.querySelectorAll(".config-child > code"))
      internal.add(element.textContent!);
    const expected = editable.filter((f) => f.group === group.id);
    expect(
      container.querySelector(
        `.config-mobile-group option[value="${group.id}"]`,
      )?.textContent,
    ).toContain(`（${expected.length}）`);
    expect(container.querySelectorAll(".config-field")).toHaveLength(
      expected.length,
    );
  }
  expect([...seen].sort()).toEqual(editable.map((f) => f.path).sort());
  expect([...internal].sort()).toEqual(
    fixture.catalog.fields
      .filter(
        (f) =>
          f.internal &&
          f.status === "internal" &&
          editable.some(
            (parent) =>
              f.path.startsWith(`${parent.path}.`) ||
              f.path.startsWith(`${parent.path}[`),
          ),
      )
      .map((f) => f.path)
      .sort(),
  );
});

it("uses boolean controls without creating a draft when returned to the default", async () => {
  await act(async () => root.render(<Sub2ApiConfig active online />));
  await fill(input("搜索配置字段"), "server.enable_server_timing");
  const toggle = input("server.enable_server_timing");
  expect(toggle.getAttribute("role")).toBe("switch");
  await act(async () => toggle.click());
  expect(toggle.getAttribute("aria-checked")).toBe("true");
  await act(async () => toggle.click());
  expect(button("应用并重启").disabled).toBe(true);
});

it("clears confirmed successful changes but retains drafts while offline", async () => {
  const original = vi.mocked(api).getMockImplementation()!;
  let applied = false;
  vi.mocked(api).mockImplementation(async (...args) => {
    if (args[1].endsWith("/operation"))
      return {
        status: applied ? "succeeded" : "idle",
        message: applied ? "配置已应用" : "",
      } as never;
    if (args[1].endsWith("/apply")) {
      applied = true;
      fixture.values["server.host"] = {
        ...fixture.values["server.host"],
        configured: true,
        yaml: "127.0.0.1",
        effective: "127.0.0.1",
        source: "yaml",
      };
    }
    return original(...args);
  });
  await act(async () => root.render(<Sub2ApiConfig active online />));
  await fill(input("server.host"), "127.0.0.1");
  await act(async () => root.render(<Sub2ApiConfig active online={false} />));
  expect(input("server.host").value).toBe("127.0.0.1");
  expect(button("应用并重启").disabled).toBe(true);
  expect(container.textContent).toContain("连接已断开");
  await act(async () => root.render(<Sub2ApiConfig active online />));
  await act(async () => button("应用并重启").click());
  await act(async () => button("确认应用并重启").click());
  expect(container.querySelectorAll(".config-field.changed")).toHaveLength(0);
  expect(input("server.host").value).toBe("127.0.0.1");
  expect(container.textContent).toContain("配置已应用");
});

it("keeps a failed application draft and displays the full failure", async () => {
  const original = vi.mocked(api).getMockImplementation()!;
  let applied = false;
  const failure = `恢复失败\n${"fixture failure details ".repeat(30)}`;
  vi.mocked(api).mockImplementation(async (...args) => {
    if (args[1].endsWith("/apply")) {
      applied = true;
      fixture = { ...fixture, runtime_revision: "e".repeat(64) };
      return { status: "restarting", message: "正在重启服务" } as never;
    }
    if (args[1].endsWith("/operation"))
      return {
        status: applied ? "failed" : "idle",
        message: applied ? failure : "",
      } as never;
    return original(...args);
  });
  await act(async () => root.render(<Sub2ApiConfig active online />));
  await fill(input("server.host"), "127.0.0.1");
  await act(async () => button("应用并重启").click());
  await act(async () => button("确认应用并重启").click());
  expect(container.textContent).toContain(failure);
  expect(input("server.host").value).toBe("127.0.0.1");
  expect(container.querySelectorAll(".config-field.changed")).toHaveLength(1);
  expect(button("应用并重启").disabled).toBe(false);
});

it("keeps secret values hidden in the editor and confirmation until explicitly revealed", async () => {
  const path = "jwt.secret";
  fixture.values[path] = {
    ...fixture.values[path],
    configured: true,
    yaml: "fixture-secret",
    effective: "fixture-secret",
    source: "yaml",
    editable: true,
  };
  await act(async () => root.render(<Sub2ApiConfig active online />));
  await fill(input("搜索配置字段"), path);
  expect(input(path).type).toBe("password");
  expect(container.textContent).not.toContain("fixture-secret");
  await act(async () =>
    container
      .querySelector<HTMLButtonElement>('[aria-label="显示字段值"]')!
      .click(),
  );
  expect(input(path).type).toBe("text");
  await fill(input(path), "fixture-new-secret");
  await act(async () => button("应用并重启").click());
  const dialog = container.querySelector('[role="dialog"]')!;
  expect(dialog.textContent).not.toContain("fixture-secret");
  expect(dialog.textContent).not.toContain("fixture-new-secret");
  expect(dialog.textContent).toContain("替换为新值（已遮蔽）");
});

it("shows unavailable and empty states with a way back to the fields", async () => {
  const read = vi.mocked(api).getMockImplementation()!;
  vi.mocked(api).mockImplementation(async (...args) =>
    args[1] === "/sub2api-config"
      ? ({
          available: false,
          editable: false,
          reason: "运行版本无法确认",
        } as never)
      : read(...args),
  );
  await act(async () => root.render(<Sub2ApiConfig active online />));
  expect(container.textContent).toContain("运行版本无法确认");
  expect(container.querySelectorAll(".config-field")).toHaveLength(0);
  vi.mocked(api).mockImplementation(read);
  await act(async () => button("刷新").click());
  await fill(input("搜索配置字段"), "fixture-no-match");
  expect(container.textContent).toContain("没有匹配的配置字段");
  await act(async () => button("清除搜索与筛选").click());
  expect(input("server.host")).not.toBeNull();
});

it.each([false, true])(
  "refreshes the parent runtime after a version change while protecting existing drafts (%s)",
  async (hasDraft) => {
    await act(async () => root.render(<Sub2ApiConfig active online />));
    expect(api).not.toHaveBeenCalledWith("GET", "/sub2api-system/version");
    await fill(input("搜索配置字段"), "load_batch_cache_ttl_ms");
    if (hasDraft)
      await fill(input("gateway.scheduling.load_batch_cache_ttl_ms"), "300");
    fixture = {
      ...fixture,
      version: "0.2.21",
      commit: "fixture-new-commit",
      runtime_revision: "c".repeat(64),
    };
    const original = vi.mocked(api).getMockImplementation()!;
    vi.mocked(api).mockImplementation(async (...args) =>
      args[1].includes("/check-updates")
        ? ({
            current_version: "0.2.21",
            latest_version: "0.2.21",
            has_update: false,
            cached: false,
            build_type: "release",
          } as never)
        : original(...args),
    );
    await act(async () => button("检查更新").click());
    expect(
      vi
        .mocked(api)
        .mock.calls.filter(([, path]) => path === "/sub2api-config"),
    ).toHaveLength(2);
    expect(container.textContent).toContain("运行 0.2.21");
    if (hasDraft) {
      expect(input("gateway.scheduling.load_batch_cache_ttl_ms").value).toBe(
        "300",
      );
      expect(container.textContent).toContain("文件或运行进程已变更");
      expect(button("应用并重启").disabled).toBe(true);
    } else {
      await fill(input("gateway.scheduling.load_batch_cache_ttl_ms"), "300");
      await act(async () => button("应用并重启").click());
      expect(
        vi
          .mocked(api)
          .mock.calls.find(([, path]) => path.endsWith("/validate"))?.[2],
      ).toMatchObject({ runtime_revision: "c".repeat(64) });
    }
  },
);

it("keeps the native version panel available when the configuration host fails", async () => {
  const original = vi.mocked(api).getMockImplementation()!;
  vi.mocked(api).mockImplementation(async (...args) => {
    if (args[1] === "/sub2api-config")
      throw new Error("fixture host unavailable");
    return original(...args);
  });
  await act(async () => root.render(<Sub2ApiConfig active online />));
  expect(container.textContent).toContain("运行 —");
  expect(api).not.toHaveBeenCalledWith("GET", "/sub2api-system/version");
  expect(button("检查更新").disabled).toBe(false);
  await act(async () => button("检查更新").click());
  expect(container.textContent).toContain("运行 0.2.19");
});

it("round trips the shared structured configuration fixtures", () => {
  for (const sample of sharedYaml.valid) {
    expect(structuredValue(sample.text, sample.type)).toEqual({
      value: sample.value,
      error: "",
    });
    expect(
      structuredValue(structuredText(sample.value), sample.type).value,
    ).toEqual(sample.value);
  }
  for (const invalid of sharedYaml.invalid)
    expect(structuredValue(invalid, "array").error).toBeTruthy();
});

it("clears unconfigured empty numeric drafts and blocks empty configured non-nullable numbers", async () => {
  fixture.values["gateway.scheduling.load_batch_cache_ttl_ms"] = {
    configured: true,
    yaml: 300,
    effective: 300,
    source: "yaml",
    environment: null,
    editable: true,
  };
  await act(async () => root.render(<Sub2ApiConfig active online />));
  await fill(input("搜索配置字段"), "request_body_memory_budget_bytes");
  const unconfigured = input("gateway.request_body_memory_budget_bytes");
  await fill(unconfigured, "1073741824");
  expect(container.querySelectorAll(".config-field.changed")).toHaveLength(1);
  await fill(unconfigured, "");
  expect(container.querySelectorAll(".config-field.changed")).toHaveLength(0);
  expect(button("应用并重启").disabled).toBe(true);

  await fill(input("搜索配置字段"), "load_batch_cache_ttl_ms");
  const configured = input("gateway.scheduling.load_batch_cache_ttl_ms");
  await fill(configured, "");
  await act(async () => button("检查配置").click());
  expect(container.textContent).toContain("使用恢复默认移除配置或填写有效数值");
  expect(changesSent()).toBeUndefined();

  const targetField = fixture.catalog.fields.find(
    (f) => f.path === "gateway.scheduling.load_batch_cache_ttl_ms",
  )!;
  targetField.nullable = true;
  await act(async () => root.render(<Sub2ApiConfig active online />));
  await fill(input("搜索配置字段"), "load_batch_cache_ttl_ms");
  const nullableInt = input("gateway.scheduling.load_batch_cache_ttl_ms");
  await fill(nullableInt, "1.5");
  await act(async () => button("检查配置").click());
  expect(container.textContent).toContain("需要有效整数");
  expect(changesSent()).toBeUndefined();

  Object.defineProperty(nullableInt, "validity", {
    value: { badInput: true },
    configurable: true,
  });
  await fill(nullableInt, "");
  await act(async () => button("检查配置").click());
  expect(container.textContent).toContain("需要有效整数");
  expect(changesSent()).toBeUndefined();

  delete (nullableInt as { validity?: unknown }).validity;
  await fill(nullableInt, "250");
  await fill(nullableInt, "");
  await act(async () => button("检查配置").click());
  expect(changesSent()).toEqual([
    {
      path: "gateway.scheduling.load_batch_cache_ttl_ms",
      remove: false,
      value: null,
    },
  ]);
});

it("tabs past unconfigured empty structured YAML fields cleanly without blocking unrelated saves", async () => {
  await act(async () => root.render(<Sub2ApiConfig active online />));
  await fill(input("搜索配置字段"), "server.trusted_proxies");
  const proxies = container.querySelector<HTMLTextAreaElement>(
    'textarea[aria-label="server.trusted_proxies"]',
  )!;
  await act(async () => {
    proxies.focus();
    proxies.blur();
  });
  expect(container.querySelectorAll(".config-field.changed")).toHaveLength(0);
  expect(proxies.getAttribute("aria-invalid")).toBe("false");

  // Typing whitespace into an untouched unconfigured structured field preserves raw input while focused, then cleans to "" on blur
  await act(async () => {
    proxies.focus();
  });
  await yaml("server.trusted_proxies", "   ");
  expect(proxies.value).toBe("   ");
  await act(async () => {
    proxies.blur();
  });
  expect(proxies.value).toBe("");
  expect(container.querySelectorAll(".config-field.changed")).toHaveLength(0);
  expect(proxies.getAttribute("aria-invalid")).toBe("false");

  // Replacing existing draft text with leading indentation preserves raw spaces while editing, and cleans on blur
  await act(async () => {
    proxies.focus();
  });
  await yaml("server.trusted_proxies", "- 10.0.0.1");
  expect(container.querySelectorAll(".config-field.changed")).toHaveLength(1);
  await yaml("server.trusted_proxies", "  ");
  expect(proxies.value).toBe("  ");
  await act(async () => {
    proxies.blur();
  });
  expect(proxies.value).toBe("");
  expect(container.querySelectorAll(".config-field.changed")).toHaveLength(0);
  expect(proxies.getAttribute("aria-invalid")).toBe("false");

  await fill(input("搜索配置字段"), "server.host");
  await fill(input("server.host"), "127.0.0.1");
  await act(async () => button("应用并重启").click());
  expect(changesSent()).toEqual([
    { path: "server.host", remove: false, value: "127.0.0.1" },
  ]);
  expect(container.querySelector('[role="dialog"]')).not.toBeNull();
});

it("deduplicates in-flight operation polling across visibilitychange events", async () => {
  vi.useFakeTimers();
  try {
    let resolveFirstPoll:
      ((op: { status: string; message: string }) => void) | null = null;
    let operationCalls = 0;
    const baseImpl = vi.mocked(api).getMockImplementation()!;
    vi.mocked(api).mockImplementation((method, path, body) => {
      if (path === "/sub2api-config/operation") {
        operationCalls += 1;
        if (operationCalls === 1) {
          return Promise.resolve({
            status: "restarting",
            message: "正在重启",
          } as never);
        }
        if (operationCalls === 2) {
          return new Promise((resolve) => {
            resolveFirstPoll = resolve as never;
          });
        }
        return Promise.resolve({
          status: "restarting",
          message: "仍在重启",
        } as never);
      }
      return baseImpl(method, path, body);
    });

    await act(async () => root.render(<Sub2ApiConfig active online />));
    // Initial statusLoaded check returned "restarting", activating the applying poll effect (call #2)
    expect(operationCalls).toBe(2);

    // Fire visibilitychange repeatedly while call #2 is still in flight
    await act(async () => {
      document.dispatchEvent(new Event("visibilitychange"));
      document.dispatchEvent(new Event("visibilitychange"));
    });
    expect(operationCalls).toBe(2);

    // Resolve call #2; exactly one 1500ms timer should be scheduled
    await act(async () => {
      resolveFirstPoll?.({ status: "restarting", message: "正在重启" });
    });
    expect(operationCalls).toBe(2);

    await act(async () => {
      await vi.advanceTimersByTimeAsync(1500);
    });
    expect(operationCalls).toBe(3);
  } finally {
    vi.useRealTimers();
  }
});

it("re-queries operation status on re-entry and drops stale idle replies after apply", async () => {
  const baseImpl = vi.mocked(api).getMockImplementation()!;
  let opReads = 0;
  let resolveStaleIdle:
    ((op: { status: string; message: string }) => void) | null = null;
  vi.mocked(api).mockImplementation((method, path, body) => {
    if (path === "/sub2api-config/operation") {
      opReads += 1;
      if (opReads === 1) {
        return Promise.resolve({ status: "idle", message: "" } as never);
      }
      if (opReads === 2) {
        return new Promise((resolve) => {
          resolveStaleIdle = resolve as never;
        });
      }
      return Promise.resolve({
        status: "restarting",
        message: "正在重启服务",
      } as never);
    }
    if (path === "/sub2api-config/apply") {
      return Promise.resolve({
        status: "restarting",
        message: "正在重启服务",
      } as never);
    }
    return baseImpl(method, path, body);
  });

  await act(async () => root.render(<Sub2ApiConfig active online />));
  expect(opReads).toBe(1);

  // Leave and re-enter: must re-query operation status (call #2, held in flight).
  await act(async () => root.render(<Sub2ApiConfig active={false} online />));
  await act(async () => root.render(<Sub2ApiConfig active online />));
  expect(opReads).toBe(2);

  // Submit an edit while call #2 (stale idle) is still in flight.
  await fill(input("server.host"), "127.0.0.1");
  await act(async () => button("应用并重启").click());
  await act(async () => button("确认应用并重启").click());
  expect(container.textContent).toContain("正在重启服务");

  // Now the late `idle` reply from call #2 arrives: must NOT overwrite the active operation!
  await act(async () => {
    resolveStaleIdle?.({ status: "idle", message: "" });
  });
  expect(container.textContent).toContain("正在重启服务");
});

it("keeps active apply polling alive across online and active transitions during host restart", async () => {
  vi.useFakeTimers();
  const baseImpl = vi.mocked(api).getMockImplementation()!;
  let opReads = 0;
  let resolveInFlightPoll:
    ((op: { status: string; message: string }) => void) | null = null;
  vi.mocked(api).mockImplementation((method, path, body) => {
    if (path === "/sub2api-config/operation") {
      opReads += 1;
      if (opReads === 1) {
        return Promise.resolve({ status: "idle", message: "" } as never);
      }
      if (opReads === 2) {
        return new Promise((resolve) => {
          resolveInFlightPoll = resolve as never;
        });
      }
      return Promise.resolve({
        status: "succeeded",
        message: "配置已应用并重启成功",
      } as never);
    }
    if (path === "/sub2api-config/apply") {
      return Promise.resolve({
        status: "restarting",
        message: "正在重启服务",
      } as never);
    }
    return baseImpl(method, path, body);
  });

  try {
    await act(async () => root.render(<Sub2ApiConfig active online />));
    expect(opReads).toBe(1);

    await fill(input("server.host"), "127.0.0.1");
    await act(async () => button("应用并重启").click());
    await act(async () => button("确认应用并重启").click());
    expect(opReads).toBe(2);
    expect(container.textContent).toContain("正在重启服务");

    // Host restarts so online flips true -> false -> true and user toggles tab while poll #2 is in flight.
    await act(async () => root.render(<Sub2ApiConfig active online={false} />));
    await act(async () =>
      root.render(<Sub2ApiConfig active={false} online={false} />),
    );
    await act(async () => root.render(<Sub2ApiConfig active online />));
    expect(opReads).toBe(2);

    // Resolve poll #2 as still restarting: must schedule the 1500ms follow-up poll rather than dying.
    await act(async () => {
      resolveInFlightPoll?.({ status: "restarting", message: "正在重启服务" });
    });
    await act(async () => {
      await vi.advanceTimersByTimeAsync(1500);
    });
    expect(opReads).toBe(3);
    expect(container.textContent).toContain("配置已应用并重启成功");
  } finally {
    vi.useRealTimers();
  }
});

it("preserves local draft and locks on revision conflict when an external operation discovered on re-entry succeeds", async () => {
  vi.useFakeTimers();
  const baseImpl = vi.mocked(api).getMockImplementation()!;
  let opReads = 0;
  vi.mocked(api).mockImplementation((method, path, body) => {
    if (path === "/sub2api-config/operation") {
      opReads += 1;
      if (opReads === 1) {
        return Promise.resolve({ status: "idle", message: "" } as never);
      }
      if (opReads === 2 || opReads === 3) {
        return Promise.resolve({
          status: "restarting",
          message: "另一窗口正在重启服务",
        } as never);
      }
      fixture = {
        ...fixture,
        revision: "c".repeat(64),
        runtime_revision: "d".repeat(64),
      };
      return Promise.resolve({
        status: "succeeded",
        message: "另一窗口配置已应用",
      } as never);
    }
    return baseImpl(method, path, body);
  });

  try {
    await act(async () => root.render(<Sub2ApiConfig active online />));
    await fill(input("server.host"), "127.0.0.1");
    expect(container.querySelectorAll(".config-field.changed")).toHaveLength(1);

    // Leave and re-enter: discovers external operation in restarting state (calls #2 and #3).
    await act(async () => root.render(<Sub2ApiConfig active={false} online />));
    await act(async () => root.render(<Sub2ApiConfig active online />));
    expect(opReads).toBe(3);
    expect(container.textContent).toContain("另一窗口正在重启服务");

    // External operation finishes with `succeeded` on next poll (#4): local draft must NOT be cleared,
    // and revision change must mark conflict.
    await act(async () => {
      await vi.advanceTimersByTimeAsync(1500);
    });
    expect(opReads).toBe(4);
    expect(input("server.host").value).toBe("127.0.0.1");
    expect(container.querySelectorAll(".config-field.changed")).toHaveLength(1);
    expect(container.textContent).toContain("文件或运行进程已变更");
    expect(button("应用并重启").disabled).toBe(true);
  } finally {
    vi.useRealTimers();
  }
});
