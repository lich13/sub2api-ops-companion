// @vitest-environment jsdom
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { api, command, subscribe } from "./bridge";
import { DeleteAccountsDialog, ResetCreditsDialog } from "./AccountManagement";
import { RecoverSelectedButton } from "./AccountRecoveryButton";
import { bindOperationConnection } from "./accountOperations";
import { RecoveryHistory } from "./RecoveryHistory";
import App from "./main";
import type {
  Account,
  Config,
  ConfigSection,
  Recovery,
  UsageAction,
  ViewState,
} from "./types";

vi.mock("./bridge", () => ({
  api: vi.fn(),
  command: vi.fn(),
  subscribe: vi.fn(),
  preview: true,
}));
Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });
let container: HTMLDivElement, root: Root;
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
const button = (text: string) =>
  [...container.querySelectorAll("button")].find(
    (b) => b.textContent === text,
  )!;
const account = (id: number): Account => ({
  id,
  name: `Account ${id}`,
  priority: id,
  platform: id > 3 ? "grok" : "openai",
  type: "apikey",
  status: "active",
  schedulable: false,
  available: false,
  blockers: [],
  version: "a".repeat(64),
  operation_versions: {},
  group_ids: [],
  last_success_at: null,
  last_error_at: null,
  last_error_id: null,
  last_error_code: null,
  last_error_status: null,
  error_message: "",
  success_after_error: false,
});
const cardAccount = (
  id: number,
  available: number,
  actions: UsageAction[] = ["query_reset_credits", "reset_quota"],
): Account => ({
  ...account(id),
  platform: "openai",
  type: "oauth",
  operation_versions: { reset_quota: `reset-${id}` },
  usage: {
    branch: "openai_oauth",
    today: null,
    actions,
    windows: [
      {
        key: "codex_7d",
        label: "7d",
        used_percent: 100,
        reset_at: null,
        observed_at: null,
        status: "known",
        source: "fixture",
      },
    ],
    reset_credits: { available, expires_at: [], observed_at: null },
  },
});
async function openAutoResetSettings(
  save: (body: unknown) => Promise<ConfigSection>,
) {
  const state: ViewState = {
    connected: true,
    online: true,
    foreground: true,
    error: "",
    preferences: {
      base_url: "https://settings.invalid",
    },
    snapshot: {
      observed_at: "2026-09-30T04:00:00Z",
      accounts: [],
      groups: [],
      errors: [],
      recoveries: [],
    },
  };
  const config: Config = {
    oauth: {
      revision: "oauth-r1",
      oauth_recovery_monitor_enabled: true,
      oauth_auto_reset_credit_enabled: false,
      oauth_daily_test_enabled: false,
      oauth_daily_test_time: "09:00",
      oauth_usage_refresh_concurrency: 3,
      oauth_recovery_test_concurrency: 2,
      oauth_recovery_test_model_id: "fixture-model",
      model_detection_model_id: "gpt-6-luna",
    },
    bark: { revision: "bark-r1", enabled: false },
  };
  let receive = (_state: ViewState) => {};
  vi.mocked(subscribe).mockImplementation(async (callback) => {
    receive = callback;
    return () => {};
  });
  vi.mocked(command).mockImplementation(
    async (...[name]: Parameters<typeof command>) => {
      if (name !== "get_state") throw new Error(`Unexpected command: ${name}`);
      return state as never;
    },
  );
  vi.mocked(api).mockImplementation(async (method, path, body) => {
    if (method === "GET" && path === "/quota-refresh")
      return { status: "idle", items: [], total: 0, completed: 0 } as never;
    if (method === "GET" && path === "/config") return config as never;
    if (method === "PUT" && path === "/config/oauth") {
      const saved = await save(body);
      config.oauth = saved;
      return saved as never;
    }
    throw new Error(`Unexpected API: ${method} ${path}`);
  });
  await act(async () => root.render(<App />));
  await act(async () => button("功能").click());
  await act(async () => {
    await vi.dynamicImportSettled();
  });
  const toggle = () =>
    container.querySelector<HTMLButtonElement>(
      '[role="switch"][aria-label="7d 100% 且 429 时自动用卡"]',
    )!;
  const form = () => toggle().closest("form")!;
  const saveButton = () =>
    [...form().querySelectorAll<HTMLButtonElement>("button")].find(
      (node) => node.textContent === "保存",
    )!;
  return { config, state, receive, toggle, saveButton, form };
}

it("keeps automatic card use as a draft and saves only that toggle with the current revision", async () => {
  const save = vi.fn<(body: unknown) => Promise<ConfigSection>>();
  let resolve!: (value: ConfigSection) => void;
  save.mockImplementationOnce(
    () =>
      new Promise((done) => {
        resolve = done;
      }),
  );
  const settings = await openAutoResetSettings(save);
  const original = { ...settings.config.oauth };
  expect(settings.toggle().getAttribute("aria-checked")).toBe("false");
  expect(settings.saveButton().disabled).toBe(true);
  await act(async () => settings.toggle().click());
  expect(settings.toggle().getAttribute("aria-checked")).toBe("true");
  expect(settings.config.oauth.oauth_auto_reset_credit_enabled).toBe(false);
  expect(save).not.toHaveBeenCalled();
  await act(async () =>
    settings.receive({
      ...settings.state,
      snapshot: {
        ...settings.state.snapshot!,
        observed_at: "2026-09-30T04:00:10Z",
      },
    }),
  );
  expect(settings.toggle().getAttribute("aria-checked")).toBe("true");
  await act(async () => settings.saveButton().click());
  expect(save).toHaveBeenCalledExactlyOnceWith({
    expected_revision: "oauth-r1",
    changes: { oauth_auto_reset_credit_enabled: true },
  });
  expect(settings.saveButton().disabled).toBe(true);
  expect(settings.form().querySelector("fieldset")?.disabled).toBe(true);
  await act(async () =>
    resolve({
      ...original,
      revision: "oauth-r2",
      oauth_auto_reset_credit_enabled: true,
    }),
  );
  expect(settings.saveButton().disabled).toBe(true);
  expect(container.textContent).toContain("设置已保存");

  save.mockResolvedValueOnce({
    ...original,
    revision: "oauth-r3",
    oauth_auto_reset_credit_enabled: false,
  });
  await act(async () => settings.toggle().click());
  await act(async () => settings.saveButton().click());
  expect(save).toHaveBeenLastCalledWith({
    expected_revision: "oauth-r2",
    changes: { oauth_auto_reset_credit_enabled: false },
  });
  expect(settings.toggle().getAttribute("aria-checked")).toBe("false");
  expect(
    vi
      .mocked(api)
      .mock.calls.filter(([method]) => method !== "GET")
      .map(([method, path]) => [method, path]),
  ).toEqual([
    ["PUT", "/config/oauth"],
    ["PUT", "/config/oauth"],
  ]);
});

it("preserves the automatic card-use draft after a failed save and retries without account actions", async () => {
  const save = vi
    .fn<(body: unknown) => Promise<ConfigSection>>()
    .mockRejectedValueOnce(new Error("配置保存失败"));
  const settings = await openAutoResetSettings(save);
  await act(async () => settings.toggle().click());
  await act(async () => settings.saveButton().click());
  expect(settings.toggle().getAttribute("aria-checked")).toBe("true");
  expect(settings.config.oauth.oauth_auto_reset_credit_enabled).toBe(false);
  expect(settings.saveButton().disabled).toBe(false);
  expect(container.textContent).toContain("配置保存失败");
  save.mockResolvedValueOnce({
    ...settings.config.oauth,
    revision: "oauth-r2",
    oauth_auto_reset_credit_enabled: true,
  });
  await act(async () => settings.saveButton().click());
  expect(save).toHaveBeenCalledTimes(2);
  expect(save.mock.calls[0]).toEqual(save.mock.calls[1]);
  expect(settings.saveButton().disabled).toBe(true);
  expect(settings.config.oauth.oauth_auto_reset_credit_enabled).toBe(true);
  expect(
    vi
      .mocked(api)
      .mock.calls.filter(([method]) => method !== "GET")
      .map(([, path]) => path),
  ).toEqual(["/config/oauth", "/config/oauth"]);
});

it("submits one confirmed deletion batch, reports individual results, and removes affected children", async () => {
  const selected = [1, 2, 3, 4, 5].map((id) => ({
    ...account(id),
    operation_versions: { delete: `delete-version-${id}` },
  }));
  const batchId = "d".repeat(32);
  const items = selected.map((a, index) => ({
    id: `job-${a.id}`,
    batch_id: batchId,
    account_id: a.id,
    account_name: a.name,
    action: "delete",
    status: index === 1 ? "failed" : "completed",
    reason: index === 1 ? "删除未确认" : "",
    requested: {},
    ...(index === 1 ? {} : { result: { deleted: true, verified: true } }),
  }));
  vi.mocked(api).mockResolvedValue({
    batch_id: batchId,
    items,
    pending: 0,
  } as never);
  const removed = vi.fn(),
    finished = vi.fn();
  const child = { ...account(6), parent_account_id: 1 };
  await act(async () =>
    root.render(
      <DeleteAccountsDialog
        accounts={selected}
        allAccounts={[...selected, child]}
        online
        removed={removed}
        finished={finished}
        close={vi.fn()}
      />,
    ),
  );
  expect(container.textContent).toContain("删除 5 个账号");
  expect(container.textContent).not.toContain("回退托管");
  expect(container.textContent).toContain("母账号关联的 1 个账号也会被删除");
  expect(api).not.toHaveBeenCalled();
  await act(async () => button("确认删除").click());
  expect(api).toHaveBeenCalledExactlyOnceWith(
    "POST",
    "/account-operations/batch",
    {
      action: "delete",
      payload: { confirmed: true },
      accounts: selected.map((a) => ({
        account_id: a.id,
        expected_version: `delete-version-${a.id}`,
        payload: {},
      })),
      request_id: expect.any(String),
      client_id: expect.any(String),
    },
  );
  expect(removed.mock.calls.flat()).toEqual([1, 6, 3, 4, 5]);
  expect(
    finished.mock.calls[0][0]
      .filter((r: { status: string }) => r.status === "failed")
      .map((r: { id: number }) => r.id),
  ).toEqual([2]);
  expect(container.textContent).toContain("4 个已删除，1 个失败");
  expect(container.textContent).toContain("删除未确认");
  expect(api).toHaveBeenCalledTimes(1);
});

it("does not poll a deletion batch after the dialog is removed", async () => {
  let resolveBatch!: (value: unknown) => void;
  vi.mocked(api).mockImplementation(
    () =>
      new Promise((resolve) => {
        resolveBatch = resolve;
      }),
  );
  await act(async () =>
    root.render(
      <DeleteAccountsDialog
        accounts={[1, 2, 3, 4].map((id) => ({
          ...account(id),
          operation_versions: { delete: `delete-version-${id}` },
        }))}
        online
        removed={vi.fn()}
        finished={vi.fn()}
        close={vi.fn()}
      />,
    ),
  );
  await act(async () => button("确认删除").click());
  expect(api).toHaveBeenCalledExactlyOnceWith(
    "POST",
    "/account-operations/batch",
    expect.objectContaining({ action: "delete" }),
  );
  await act(async () => root.render(<div />));
  await act(async () =>
    resolveBatch({ batch_id: "e".repeat(32), items: [], pending: 0 }),
  );
  expect(api).toHaveBeenCalledTimes(1);
});

it("shows the server reason for queued, checking, and running batch jobs", async () => {
  vi.useFakeTimers();
  const selected = [1, 2, 3].map((id) => ({
    ...account(id),
    operation_versions: { delete: `delete-version-${id}` },
  }));
  const batchId = "h".repeat(32);
  vi.mocked(api).mockResolvedValue({
    batch_id: batchId,
    pending: 3,
    items: selected.map((a, index) => ({
      id: `${index + 1}`.repeat(32),
      batch_id: batchId,
      account_id: a.id,
      account_name: a.name,
      action: "delete",
      status: (["queued", "checking", "running"] as const)[index],
      reason: ["等待账号空闲", "正在核对删除结果", "删除任务执行中"][index],
      requested: {},
    })),
  } as never);
  await act(async () =>
    root.render(
      <DeleteAccountsDialog
        accounts={selected}
        online
        removed={vi.fn()}
        finished={vi.fn()}
        close={vi.fn()}
      />,
    ),
  );
  await act(async () => button("确认删除").click());
  expect(container.textContent).toContain("等待账号空闲");
  expect(container.textContent).toContain("正在核对删除结果");
  expect(container.textContent).toContain("删除任务执行中");
  expect(container.textContent).not.toContain("删除中等待账号空闲");
  await act(async () => root.render(<div />));
});

it("filters already loaded recoveries again after deletion and a late page response", async () => {
  const records = [1, 2, 3].map((id): Recovery => ({
    id,
    account_id: id,
    account_name: `History ${id}`,
    model_id: "model",
    test_completed_at: null,
    recovered_at: null,
    legacy: true,
  }));
  vi.mocked(api).mockResolvedValue({ items: records.slice(1), next_cursor: 2 });
  const render = (ids: number[]) =>
    root.render(
      <RecoveryHistory
        accounts={ids.map(account)}
        latest={[records[2]]}
        online
        report={vi.fn()}
      />,
    );
  await act(async () => render([1, 2, 3]));
  expect(container.textContent).toContain("History 3");
  await act(async () => render([1, 2]));
  expect(container.textContent).not.toContain("History 3");
  vi.mocked(api).mockResolvedValue({
    items: [records[0], records[2]],
    next_cursor: null,
  });
  await act(async () => button("加载更早恢复记录").click());
  expect(container.textContent).toContain("History 1");
  expect(container.textContent).not.toContain("History 3");
});

it("selects current filters, preserves live selections on polling and clears on filter or connection changes", async () => {
  let receive: (state: ViewState) => void = () => {};
  const state: ViewState = {
    connected: true,
    online: true,
    error: "",
    preferences: {
      base_url: "https://qa.invalid",
    },
    snapshot: {
      observed_at: "2026-09-26T00:00:00Z",
      accounts: [1, 2, 4].map(account),
      groups: [],
      errors: [],
      recoveries: [],
    },
  };
  vi.mocked(subscribe).mockImplementation(async (cb) => {
    receive = cb;
    return () => {};
  });
  vi.mocked(command).mockResolvedValue(state);
  vi.mocked(api).mockResolvedValue({
    status: "idle",
    items: [],
    next_cursor: null,
  });
  await act(async () => root.render(<App />));
  await act(async () =>
    (
      container.querySelector(
        '[aria-label="全选当前筛选账号"]',
      ) as HTMLInputElement
    ).click(),
  );
  expect(container.textContent).toContain("已选 3 个账号");
  await act(async () =>
    receive({
      ...state,
      snapshot: { ...state.snapshot!, accounts: [1, 4].map(account) },
    }),
  );
  expect(container.textContent).toContain("已选 2 个账号");
  const filter = container.querySelector(
    '[aria-label="平台筛选"]',
  ) as HTMLSelectElement;
  await act(async () => {
    filter.value = "grok";
    filter.dispatchEvent(new Event("change", { bubbles: true }));
  });
  expect(container.querySelector(".selection-bar")).toBeNull();
  await act(async () =>
    (
      container.querySelector(
        '[aria-label="全选当前筛选账号"]',
      ) as HTMLInputElement
    ).click(),
  );
  expect(container.textContent).toContain("已选 1 个账号");
  await act(async () => receive({ ...state, connection_revision: 1 }));
  expect(container.querySelector(".selection-bar")).toBeNull();
  await act(async () => button("事件").click());
  expect(container.querySelector("#degradation-panel")).not.toBeNull();
  await act(async () => button("恢复历史").click());
  expect(container.querySelector("#degradation-panel")).toBeNull();
  expect(
    container.querySelector("#recoveries-panel")?.hasAttribute("hidden"),
  ).toBe(false);
  await act(async () => button("降智错误").click());
  expect(container.querySelector("#degradation-panel")).not.toBeNull();
  expect(
    container.querySelector("#recoveries-panel")?.hasAttribute("hidden"),
  ).toBe(true);
});

it("keeps batch actions adjacent and requires confirmation before deleting selected accounts", async () => {
  let receive: (state: ViewState) => void = () => {};
  const state: ViewState = {
    connected: true,
    online: true,
    error: "",
    preferences: {
      base_url: "https://qa.invalid",
    },
    snapshot: {
      observed_at: "2026-09-26T00:00:00Z",
      accounts: [account(1), account(2)],
      groups: [],
      errors: [],
      recoveries: [],
    },
  };
  vi.mocked(subscribe).mockImplementation(async (cb) => {
    receive = cb;
    return () => {};
  });
  vi.mocked(command).mockResolvedValue(state);
  vi.mocked(api).mockResolvedValue({
    status: "idle",
    items: [],
    next_cursor: null,
  });

  await act(async () => root.render(<App />));

  expect(container.querySelector(".selection-bar")).toBeNull();
  await act(async () =>
    container
      .querySelector<HTMLInputElement>('[aria-label="选择 Account 1"]')!
      .click(),
  );

  const selectionBar = container.querySelector<HTMLElement>(".selection-bar")!;
  const summary =
    selectionBar.querySelector<HTMLElement>(".selection-summary")!;
  const actions =
    selectionBar.querySelector<HTMLElement>(".selection-actions")!;
  const actionButtons = Array.from(
    actions.querySelectorAll<HTMLButtonElement>("button"),
  );
  const selectProxy = actionButtons.find(
    (element) => element.textContent?.trim() === "选择代理",
  )!;
  const applyTemplate = actionButtons.find(
    (element) => element.textContent?.trim() === "应用模板",
  )!;
  const deleteSelected = actionButtons.find(
    (element) => element.textContent?.trim() === "删除所选",
  )!;

  expect(summary.textContent).toContain("已选 1 个账号");
  expect(actionButtons.map((element) => element.textContent?.trim())).toEqual([
    "测试连接",
    "恢复状态",
    "使用重置卡",
    "选择代理",
    "应用模板",
    "删除所选",
  ]);
  expect(button("使用重置卡").disabled).toBe(true);
  expect(summary.textContent).toContain("已选 1 个账号");
  expect(
    summary.compareDocumentPosition(actions) & Node.DOCUMENT_POSITION_FOLLOWING,
  ).not.toBe(0);
  expect(actions.contains(applyTemplate)).toBe(true);
  expect(actions.contains(deleteSelected)).toBe(true);
  expect(selectProxy.nextElementSibling).toBe(applyTemplate);
  expect(applyTemplate.nextElementSibling).toBe(deleteSelected);
  expect(selectProxy.disabled).toBe(false);
  expect(applyTemplate.disabled).toBe(false);
  expect(deleteSelected.disabled).toBe(false);

  await act(async () => receive({ ...state, online: false }));
  expect(selectProxy.disabled).toBe(true);
  expect(applyTemplate.disabled).toBe(true);
  expect(deleteSelected.disabled).toBe(true);
  await act(async () => receive(state));
  const accountCheckbox = container.querySelector<HTMLInputElement>(
    '[aria-label="选择 Account 1"]',
  )!;
  if (!accountCheckbox.checked) await act(async () => accountCheckbox.click());
  expect(summary.textContent).toContain("已选 1 个账号");
  expect(selectProxy.disabled).toBe(false);
  expect(deleteSelected.disabled).toBe(false);

  await act(async () => deleteSelected.click());
  const dialog = container.querySelector<HTMLElement>(
    '[role="dialog"][aria-labelledby="delete-title"]',
  )!;
  expect(dialog.textContent).toContain("删除 1 个账号？");
  expect(dialog.textContent).toContain("Account 1");
  expect(
    vi.mocked(api).mock.calls.filter(([method]) => method === "DELETE"),
  ).toHaveLength(0);

  await act(async () => button("取消").click());
  expect(
    container.querySelector('[aria-labelledby="delete-title"]'),
  ).toBeNull();
  expect(
    vi.mocked(api).mock.calls.filter(([method]) => method === "DELETE"),
  ).toHaveLength(0);
});

it("recovers only eligible selected accounts, guards repeated clicks, and reports partial outcomes", async () => {
  bindOperationConnection("recover-selected-fixture");
  let resolve!: (value: unknown) => void;
  vi.mocked(api).mockReturnValue(
    new Promise((done) => {
      resolve = done;
    }),
  );
  const report = vi.fn();
  const accounts = [1, 2, 3, 4, 5].map((id) => ({
    ...account(id),
    recoverable: id !== 5,
    operation_versions: { recover: `recover-${id}` },
  }));
  await act(async () =>
    root.render(
      <RecoverSelectedButton accounts={accounts} online report={report} />,
    ),
  );
  await act(async () => {
    button("恢复状态").click();
    button("恢复状态").click();
  });
  expect(button("恢复状态").disabled).toBe(true);
  expect(api).toHaveBeenCalledExactlyOnceWith(
    "POST",
    "/account-operations/batch",
    expect.objectContaining({
      action: "recover",
      payload: {},
      accounts: [1, 2, 3, 4].map((id) => ({
        account_id: id,
        expected_version: `recover-${id}`,
      })),
    }),
  );
  await act(async () =>
    resolve({
      batch_id: "b".repeat(32),
      pending: 1,
      items: [
        {
          id: "1",
          account_id: 1,
          status: "completed",
          result: { verified: true },
        },
        {
          id: "2",
          account_id: 2,
          status: "completed",
          result: { verified: true, unchanged: true },
        },
        { id: "3", account_id: 3, status: "failed" },
        { id: "4", account_id: 4, status: "needs_confirmation" },
      ],
    }),
  );
  expect(report).toHaveBeenCalledExactlyOnceWith(
    "已恢复 1 个 · 无需恢复 2 个 · 失败 1 个 · 待核对 1 个",
  );
  expect(button("恢复状态").disabled).toBe(false);
  await act(async () =>
    root.render(
      <RecoverSelectedButton accounts={[accounts[4]]} online report={report} />,
    ),
  );
  expect(button("恢复状态").disabled).toBe(true);
  await act(async () =>
    root.render(
      <RecoverSelectedButton
        accounts={accounts}
        online={false}
        report={report}
      />,
    ),
  );
  expect(button("恢复状态").disabled).toBe(true);
});

it("submits a failed recovery again as a new batch, and an unanswered one under the same ID", async () => {
  bindOperationConnection("recover-again-fixture");
  const ids: string[] = [];
  vi.mocked(api).mockImplementation(async (_method, _path, body) => {
    ids.push((body as { request_id: string }).request_id);
    if (ids.length === 1) throw new Error("回复丢失");
    return {
      batch_id: "d".repeat(32),
      pending: 0,
      items: [{ id: "1", account_id: 1, status: "failed" }],
    } as never;
  });
  const accounts = [
    {
      ...account(1),
      recoverable: true,
      operation_versions: { recover: "fixture-version" },
    },
  ];
  await act(async () =>
    root.render(
      <RecoverSelectedButton accounts={accounts} online report={vi.fn()} />,
    ),
  );
  for (let i = 0; i < 3; i++) await act(async () => button("恢复状态").click());
  expect(ids).toHaveLength(3);
  expect(ids[1]).toBe(ids[0]);
  expect(ids[2]).not.toBe(ids[0]);
});

it("ignores late recovery results after changing connections", async () => {
  bindOperationConnection("recover-old-connection");
  let resolve!: (value: unknown) => void;
  vi.mocked(api).mockReturnValue(
    new Promise((done) => {
      resolve = done;
    }),
  );
  const report = vi.fn(),
    accounts = [
      {
        ...account(1),
        recoverable: true,
        operation_versions: { recover: "fixture-version" },
      },
    ];
  await act(async () =>
    root.render(
      <RecoverSelectedButton
        key="old"
        accounts={accounts}
        online
        report={report}
      />,
    ),
  );
  await act(async () => button("恢复状态").click());
  bindOperationConnection("recover-new-connection");
  await act(async () =>
    root.render(
      <RecoverSelectedButton
        key="new"
        accounts={accounts}
        online
        report={report}
      />,
    ),
  );
  await act(async () =>
    resolve({
      batch_id: "c".repeat(32),
      pending: 0,
      items: [
        {
          id: "1",
          account_id: 1,
          status: "completed",
          result: { verified: true },
        },
      ],
    }),
  );
  expect(report).not.toHaveBeenCalled();
  expect(button("恢复状态").disabled).toBe(false);
});

it("offers batch reset cards only for a selection holding one and spends nothing before confirmation", async () => {
  const state: ViewState = {
    connected: true,
    online: true,
    error: "",
    preferences: {
      base_url: "https://qa.invalid",
    },
    snapshot: {
      observed_at: "2026-09-26T00:00:00Z",
      accounts: [cardAccount(1, 1), account(2)],
      groups: [],
      errors: [],
      recoveries: [],
    },
  };
  vi.mocked(subscribe).mockImplementation(async () => () => {});
  vi.mocked(command).mockResolvedValue(state);
  vi.mocked(api).mockResolvedValue({
    status: "idle",
    items: [],
    next_cursor: null,
  });
  await act(async () => root.render(<App />));
  const select = (name: string) =>
    act(async () =>
      container
        .querySelector<HTMLInputElement>(`[aria-label="选择 ${name}"]`)!
        .click(),
    );
  const posts = () =>
    vi.mocked(api).mock.calls.filter(([method]) => method === "POST");

  await select("Account 2");
  expect(button("使用重置卡").disabled).toBe(true);
  await select("Account 1");
  expect(button("使用重置卡").disabled).toBe(false);
  await act(async () => button("使用重置卡").click());
  const dialog = container.querySelector<HTMLElement>(
    '[role="dialog"][aria-labelledby="reset-credits-title"]',
  )!;
  expect(dialog.textContent).toContain("对 1 个账号使用重置卡？");
  expect(dialog.textContent).toContain("已跳过 1 个没有可用重置卡的账号");
  expect(posts()).toHaveLength(0);

  await act(async () => button("取消").click());
  expect(
    container.querySelector('[aria-labelledby="reset-credits-title"]'),
  ).toBeNull();
  expect(posts()).toHaveLength(0);
});

it("uses reset cards one account at a time after confirmation and reports each outcome", async () => {
  bindOperationConnection("reset-cards-fixture");
  vi.mocked(command).mockResolvedValue(undefined as never);
  let finishFirst!: (job: unknown) => void;
  vi.mocked(api).mockImplementation(async (_method, path) => {
    if (path === "/accounts/1/operations")
      return new Promise((done) => {
        finishFirst = done;
      }) as never;
    if (path === "/accounts/2/operations")
      return {
        id: "job-2",
        account_id: 2,
        action: "reset_quota",
        status: "needs_confirmation",
        reason: "已派发请求的结果未确认，未重复执行",
      } as never;
    throw new Error("账号已变化，请刷新后重试");
  });
  const report = vi.fn();
  const accounts = [
    cardAccount(1, 1),
    cardAccount(2, 2),
    cardAccount(3, 1),
    cardAccount(4, 0),
    cardAccount(5, 1, ["query_reset_credits"]),
  ];
  await act(async () =>
    root.render(
      <ResetCreditsDialog
        accounts={accounts}
        online
        report={report}
        close={vi.fn()}
      />,
    ),
  );
  const dialog = container.querySelector<HTMLElement>(
    '[role="dialog"][aria-labelledby="reset-credits-title"]',
  )!;
  expect(dialog.textContent).toContain("对 3 个账号使用重置卡？");
  expect(dialog.textContent).toContain("已跳过 2 个没有可用重置卡的账号");
  expect(
    [...dialog.querySelectorAll(".delete-list strong")].map(
      (item) => item.textContent,
    ),
  ).toEqual(["Account 1", "Account 2", "Account 3"]);
  expect(dialog.textContent).toContain("#2 · 7d 100% · 可用 2 张");
  expect(api).not.toHaveBeenCalled();

  await act(async () => {
    button("确认使用").click();
    button("确认使用").click();
  });
  expect(api).toHaveBeenCalledExactlyOnceWith(
    "POST",
    "/accounts/1/operations",
    expect.objectContaining({
      action: "reset_quota",
      payload: { action: "reset_quota", confirmed: true },
      expected_version: "reset-1",
    }),
  );
  expect(report).not.toHaveBeenCalled();

  await act(async () =>
    finishFirst({
      id: "job-1",
      account_id: 1,
      action: "reset_quota",
      status: "completed",
      result: { message: "重置已执行" },
    }),
  );
  expect(
    vi.mocked(api).mock.calls.map(([method, path]) => `${method} ${path}`),
  ).toEqual([
    "POST /accounts/1/operations",
    "POST /accounts/2/operations",
    "POST /accounts/3/operations",
  ]);
  expect(
    vi
      .mocked(api)
      .mock.calls.map(
        ([, , body]) => (body as { expected_version: string }).expected_version,
      ),
  ).toEqual(["reset-1", "reset-2", "reset-3"]);
  expect(
    [...dialog.querySelectorAll(".delete-list li > span")].map(
      (item) => item.textContent,
    ),
  ).toEqual([
    "重置已执行",
    "待核对：已派发请求的结果未确认，未重复执行",
    "账号已变化，请刷新后重试",
  ]);
  expect(dialog.textContent).toContain("用卡结果");
  expect(dialog.textContent).toContain("1 个已重置，1 个失败，1 个待核对");
  expect(report).toHaveBeenCalledExactlyOnceWith(
    "已使用 1 张重置卡 · 失败 1 个 · 待核对 1 个 · 跳过 2 个",
  );
  expect(command).toHaveBeenCalledWith("refresh");
  expect(button("确认使用")).toBeUndefined();
});

it("stops before the next account once the reset dialog is closed", async () => {
  bindOperationConnection("reset-cards-close-fixture");
  vi.mocked(command).mockResolvedValue(undefined as never);
  let finishFirst!: (job: unknown) => void;
  vi.mocked(api).mockImplementation(
    () =>
      new Promise((done) => {
        finishFirst = done;
      }) as never,
  );
  const report = vi.fn(),
    close = vi.fn(() => root.render(<></>));
  await act(async () =>
    root.render(
      <ResetCreditsDialog
        accounts={[cardAccount(1, 1), cardAccount(2, 1)]}
        online
        report={report}
        close={close}
      />,
    ),
  );
  await act(async () => button("确认使用").click());
  await act(async () => button("关闭").click());
  expect(close).toHaveBeenCalledOnce();
  await act(async () =>
    finishFirst({
      id: "job-1",
      account_id: 1,
      action: "reset_quota",
      status: "completed",
      result: { message: "重置已执行" },
    }),
  );
  expect(api).toHaveBeenCalledTimes(1);
  expect(report).toHaveBeenCalledExactlyOnceWith(
    "已使用 1 张重置卡 · 失败 0 个 · 待核对 0 个 · 跳过 0 个 · 未执行 1 个",
  );
});
