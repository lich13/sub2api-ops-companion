// @vitest-environment jsdom
import { BridgeError } from "./bridgeError";
import { act } from "react";
import { createRoot } from "react-dom/client";
import { beforeEach, afterEach, it, expect, vi } from "vitest";
import TestDialog, {
  nextBeijingMinute,
  appointmentTimestamp,
  nextCycleAppointment,
} from "./TestDialog";
import { api, command } from "./bridge";
import { getOperations, setOperations } from "./accountOperations";
import type { Account, UsageSummary, UsageWindow } from "./types";
vi.mock("./bridge", () => ({ api: vi.fn(), command: vi.fn() }));
Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });
let container: HTMLDivElement, root: ReturnType<typeof createRoot>;
const account: Account = {
  id: 42,
  name: "Fixture",
  priority: 1,
  platform: "anthropic",
  type: "apikey",
  status: "active",
  schedulable: true,
  available: true,
  group_ids: [],
  blockers: [],
  version: "a".repeat(64),
  operation_versions: { test: "b".repeat(64) },
  last_success_at: null,
  last_error_at: null,
  last_error_id: null,
  last_error_code: null,
  last_error_status: null,
  error_message: "",
  success_after_error: false,
};
const models = [
  { id: "claude-custom-model", display_name: "Claude custom", type: "model" },
  { id: "upstream-extra", display_name: "Upstream extra", type: "model" },
];
beforeEach(() => {
  vi.useFakeTimers();
  vi.setSystemTime(new Date("2030-01-02T01:30:00Z"));
  vi.clearAllMocks();
  localStorage.clear();
  setOperations([]);
  container = document.createElement("div");
  document.body.append(container);
  root = createRoot(container);
  vi.mocked(command).mockResolvedValue(undefined as never);
  vi.mocked(api).mockImplementation(async (method, path, body) => {
    const fields = body as Record<string, unknown> | undefined;
    if (path.endsWith("/models?purpose=model_test")) return models as never;
    if (path === "/account-operations") return { items: [] } as never;
    if (method === "POST" && path === "/accounts/42/operations")
      return {
        id: "c".repeat(32),
        account_id: 42,
        action: "test",
        status: "queued",
        requested: fields?.payload,
        scheduled_at: fields?.scheduled_at,
      } as never;
    if (path.endsWith("/cancel"))
      return {
        id: "c".repeat(32),
        account_id: 42,
        action: "test",
        status: "cancelled",
        requested: {},
      } as never;
    throw new Error(path);
  });
});
afterEach(async () => {
  await act(async () => root.unmount());
  container.remove();
  vi.useRealTimers();
  vi.unstubAllGlobals();
});
async function change(
  element: HTMLInputElement | HTMLSelectElement,
  value: string,
) {
  await act(async () => {
    Object.getOwnPropertyDescriptor(
      element instanceof HTMLSelectElement
        ? HTMLSelectElement.prototype
        : HTMLInputElement.prototype,
      "value",
    )!.set!.call(element, value);
    element.dispatchEvent(new Event("input", { bubbles: true }));
    element.dispatchEvent(new Event("change", { bubbles: true }));
  });
}
function controlledReaders() {
  const readers: Reader[] = [];
  class Reader {
    static LOADING = 1;
    readyState = 0;
    result: string | null = null;
    onload: (() => void) | null = null;
    onerror: (() => void) | null = null;
    onabort: (() => void) | null = null;
    readAsDataURL() {
      this.readyState = 1;
      readers.push(this);
    }
    abort = vi.fn(() => {
      this.readyState = 2;
      this.onabort?.();
    });
    complete(value: string) {
      this.result = value;
      this.readyState = 2;
      this.onload?.();
    }
  }
  vi.stubGlobal("FileReader", Reader);
  return readers;
}
function modeSelect() {
  return [...container.querySelectorAll("select")].find((select) =>
    [...select.options].some(
      (option) => option.value === "text" || option.value === "compact",
    ),
  )!;
}
function startButton() {
  return [...container.querySelectorAll("button")].find(
    (button) => button.textContent === "开始测试",
  )!;
}
async function mediaDialog(platform = "grok") {
  const previous = vi.mocked(api).getMockImplementation()!;
  vi.mocked(api).mockImplementation((method, path, body) => {
    if (path.endsWith("/models?purpose=model_test"))
      return Promise.resolve([
        {
          id:
            platform === "openai" ? "gpt-image-fixture" : "grok-imagine-image",
          type: "model",
        },
      ] as never);
    if (method === "POST" && path === "/accounts/42/operations")
      return Promise.resolve({
        id: "c".repeat(32),
        account_id: 42,
        action: "test",
        status: "completed",
        requested: {},
        result: { success: true },
      } as never);
    return previous(method, path, body);
  });
  const close = vi.fn();
  await act(async () =>
    root.render(
      <TestDialog account={{ ...account, platform }} online close={close} />,
    ),
  );
  if (platform === "openai")
    await change(
      container.querySelector<HTMLSelectElement>('[aria-label="测试模型"]')!,
      "gpt-image-fixture",
    );
  else await change(modeSelect(), "image");
  return close;
}
async function chooseMedia(name: string) {
  const input =
    container.querySelector<HTMLInputElement>('input[type="file"]')!;
  Object.defineProperty(input, "files", {
    configurable: true,
    value: [new File(["fixture"], name, { type: "image/png" })],
  });
  await act(async () =>
    input.dispatchEvent(new Event("change", { bubbles: true })),
  );
}
it("submits only the newest selected image even when an aborted reader finishes last", async () => {
  const readers = controlledReaders();
  await mediaDialog();
  await chooseMedia("old.png");
  expect(startButton().disabled).toBe(true);
  await act(async () => startButton().click());
  expect(
    vi.mocked(api).mock.calls.filter(([method]) => method === "POST"),
  ).toHaveLength(0);
  await chooseMedia("new.png");
  expect(readers[0].abort).toHaveBeenCalledOnce();
  await act(async () => {
    readers[1].complete("data:image/png;base64,bmV3");
    readers[0].complete("data:image/png;base64,b2xk");
    readers[0].onerror?.();
  });
  expect(container.textContent).toContain("new.png");
  expect(container.textContent).not.toContain("old.png");
  expect(startButton().disabled).toBe(false);
  await act(async () => startButton().click());
  expect(api).toHaveBeenCalledWith(
    "POST",
    "/accounts/42/operations",
    expect.objectContaining({
      payload: expect.objectContaining({
        image_data_url: "data:image/png;base64,bmV3",
      }),
    }),
  );
});
it.each(["mode", "model", "close", "unmount"])(
  "invalidates pending media on %s changes",
  async (kind) => {
    const readers = controlledReaders();
    const close = await mediaDialog(kind === "model" ? "openai" : "grok");
    await chooseMedia("stale.png");
    if (kind === "mode") await change(modeSelect(), "stt");
    else if (kind === "model")
      await change(
        container.querySelector<HTMLSelectElement>('[aria-label="测试模型"]')!,
        "",
      );
    else if (kind === "close")
      await act(async () =>
        container
          .querySelector<HTMLButtonElement>('[title="关闭测试"]')!
          .click(),
      );
    else await act(async () => root.render(null));
    expect(readers[0].abort).toHaveBeenCalledOnce();
    if (kind === "close") expect(close).toHaveBeenCalledOnce();
    await act(async () => {
      readers[0].complete("data:image/png;base64,b2xk");
      readers[0].onerror?.();
    });
    expect(container.textContent).not.toContain("stale.png");
    expect(container.textContent).not.toContain("素材读取失败");
  },
);
it("reports a read failure and requires a successful replacement before submitting", async () => {
  const readers = controlledReaders();
  await mediaDialog();
  await chooseMedia("failed.png");
  await act(async () => readers[0].onerror?.());
  expect(container.textContent).toContain("素材读取失败，请重新选择文件");
  expect(startButton().disabled).toBe(true);
  await chooseMedia("retry.png");
  await act(async () => readers[1].complete("data:image/png;base64,bmV3"));
  expect(container.textContent).not.toContain("素材读取失败");
  expect(startButton().disabled).toBe(false);
});
it("uses the complete upstream directory and submits one connection test at a Beijing minute, then cancels it", async () => {
  await act(async () =>
    root.render(<TestDialog account={account} online close={() => {}} />),
  );
  const model = container.querySelector<HTMLSelectElement>(
    '[aria-label="测试模型"]',
  )!;
  expect([...model.options].map((option) => option.value)).toEqual([
    "",
    ...models.map((model) => model.id),
  ]);
  await change(
    container.querySelector<HTMLSelectElement>('[aria-label="执行方式"]')!,
    "scheduled",
  );
  await change(model, "upstream-extra");
  const date = container.querySelector<HTMLInputElement>(
    '[aria-label="预约时间"]',
  )!;
  expect(date.type).toBe("datetime-local");
  expect(date.step).toBe("1");
  const submit = () =>
    [...container.querySelectorAll("button")].find(
      (button) => button.textContent === "预约测试",
    )!;
  expect(date.value).toBe("2030-01-02T09:31");
  await change(date, "2030-01-02T09:30");
  expect(submit().disabled).toBe(false);
  await act(async () => submit().click());
  expect(container.textContent).toContain("预约时间须晚于当前北京时间");
  expect(
    vi.mocked(api).mock.calls.filter(([method]) => method === "POST"),
  ).toHaveLength(0);
  await change(date, "2030-01-02T09:31");
  expect(submit().disabled).toBe(false);
  await act(async () => submit().click());
  expect(api).toHaveBeenCalledWith(
    "POST",
    "/accounts/42/operations",
    expect.objectContaining({
      action: "test",
      scheduled_at: "2030-01-02T01:31:00.000Z",
      payload: {
        confirmed: true,
        mode: "default",
        model_id: "upstream-extra",
        prompt: "",
      },
    }),
  );
  expect(container.querySelector(".test-schedules")?.textContent).toContain(
    "upstream-extra",
  );
  await act(async () =>
    container
      .querySelector<HTMLButtonElement>('[aria-label^="取消预约"]')!
      .click(),
  );
  expect(container.querySelector(".test-schedules")).toBeNull();
});

it("rounds the default minute across midnight, accepts seconds and rejects invalid calendar times", () => {
  expect(nextBeijingMinute(Date.parse("2030-01-02T15:59:59Z"))).toBe(
    "2030-01-03T00:00",
  );
  expect(nextBeijingMinute(Date.parse("2030-01-02T01:30:00Z"))).toBe(
    "2030-01-02T09:31",
  );
  expect(appointmentTimestamp("2030-01-03T00:00")).toBe(
    Date.parse("2030-01-02T16:00:00Z"),
  );
  expect(appointmentTimestamp("2030-01-02T10:01:22")).toBe(
    Date.parse("2030-01-02T02:01:22Z"),
  );
  for (const value of [
    "",
    "broken",
    "2030-02-30T10:00",
    "2030-01-02T10:01:60",
    "2030-01-02T10:01:22.123",
  ])
    expect(Number.isNaN(appointmentTimestamp(value))).toBe(true);
});

const windowAt = (label: string, reset_at: string | null): UsageWindow => ({
  key: label,
  label,
  reset_at,
  used_percent: label === "5h" ? 100 : 16,
  status: "known",
  source: "upstream_snapshot",
  observed_at: null,
});
const cycleUsage = (): UsageSummary => ({
  branch: "openai_oauth",
  native_read: true,
  windows: [
    windowAt("7d", "2030-01-09T01:16:35Z"),
    windowAt("5h", "2030-01-02T01:46:35Z"),
  ],
  actions: ["query_usage"],
  today: null,
  reset_credits: null,
});
it("fills the nearest refreshed cycle plus three seconds without submitting until confirmed", async () => {
  const previous = vi.mocked(api).getMockImplementation()!;
  vi.mocked(api).mockImplementation((method, path, body) =>
    path === "/accounts/42/usage"
      ? Promise.resolve(cycleUsage() as never)
      : previous(method, path, body),
  );
  await act(async () =>
    root.render(
      <TestDialog
        account={{
          ...account,
          type: "oauth",
          usage: {
            ...cycleUsage(),
            windows: [windowAt("5h", "2030-01-02T01:40:00Z")],
          },
        }}
        online
        close={() => {}}
      />,
    ),
  );
  await change(
    container.querySelector<HTMLSelectElement>('[aria-label="执行方式"]')!,
    "scheduled",
  );
  await act(async () =>
    [...container.querySelectorAll("button")]
      .find((button) => button.textContent === "最近周期 +3 秒")!
      .click(),
  );
  expect(api).toHaveBeenCalledWith("GET", "/accounts/42/usage");
  expect(
    appointmentTimestamp(
      container.querySelector<HTMLInputElement>('[aria-label="预约时间"]')!
        .value,
    ),
  ).toBe(Date.parse("2030-01-02T01:46:38Z"));
  expect(
    vi.mocked(api).mock.calls.filter(([method]) => method === "POST"),
  ).toHaveLength(0);
  await act(async () =>
    [...container.querySelectorAll("button")]
      .find((button) => button.textContent === "预约测试")!
      .click(),
  );
  expect(api).toHaveBeenCalledWith(
    "POST",
    "/accounts/42/operations",
    expect.objectContaining({ scheduled_at: "2030-01-02T01:46:38.000Z" }),
  );
});
it("chooses an upcoming API Key plan, ignoring expired, invalid and inactive cycles", () => {
  const usage = {
    ...cycleUsage(),
    windows: [
      windowAt("old", "2030-01-01T00:00:00Z"),
      windowAt("unknown", "invalid"),
    ],
    key_quota: {
      state: "ok",
      plans: [{ reset_at: "2030-01-02T03:00:00Z" }],
      subscriptions: [
        {
          active: false,
          expires_at: null,
          plans: [{ reset_at: "2030-01-02T01:31:00Z" }],
        },
        {
          active: true,
          expires_at: "2030-01-01T00:00:00Z",
          plans: [{ reset_at: "2030-01-02T01:32:00Z" }],
        },
        {
          active: true,
          expires_at: null,
          plans: [{ reset_at: "2030-01-02T02:00:59Z" }],
        },
      ],
    },
  } as UsageSummary;
  expect(nextCycleAppointment(usage)).toBe(Date.parse("2030-01-02T02:01:02Z"));
  expect(
    nextCycleAppointment({
      ...cycleUsage(),
      windows: [windowAt("unknown", null)],
    }),
  ).toBeNull();
  expect(
    nextCycleAppointment({
      ...usage,
      windows: [
        { ...windowAt("failed", "2030-01-02T01:31:00Z"), status: "error" },
      ],
      key_quota: { ...usage.key_quota!, state: "error", stale: true },
    }),
  ).toBeNull();
  expect(
    nextCycleAppointment({
      ...cycleUsage(),
      windows: [windowAt("5h", "2030-01-02T15:59:59Z")],
    }),
  ).toBe(Date.parse("2030-01-02T16:00:02Z"));
});
it("retains the edited appointment when cycle time is unavailable or its read fails", async () => {
  const previous = vi.mocked(api).getMockImplementation()!;
  let fail = false;
  vi.mocked(api).mockImplementation((method, path, body) =>
    path === "/accounts/42/usage"
      ? fail
        ? Promise.reject(new Error("fixture read failed"))
        : Promise.resolve({ ...cycleUsage(), windows: [] } as never)
      : previous(method, path, body),
  );
  await act(async () =>
    root.render(
      <TestDialog
        account={{ ...account, usage: cycleUsage() }}
        online
        close={() => {}}
      />,
    ),
  );
  await change(
    container.querySelector<HTMLSelectElement>('[aria-label="执行方式"]')!,
    "scheduled",
  );
  const date = container.querySelector<HTMLInputElement>(
    '[aria-label="预约时间"]',
  )!;
  await change(date, "2030-01-02T12:00:05");
  const fill = () =>
    [...container.querySelectorAll("button")].find(
      (button) => button.textContent === "最近周期 +3 秒",
    )!;
  await act(async () => fill().click());
  expect(container.textContent).toContain("暂无可用的周期重置时间");
  expect(appointmentTimestamp(date.value)).toBe(
    Date.parse("2030-01-02T04:00:05Z"),
  );
  fail = true;
  await act(async () => fill().click());
  expect(container.textContent).toContain("周期时间读取失败");
  expect(appointmentTimestamp(date.value)).toBe(
    Date.parse("2030-01-02T04:00:05Z"),
  );
});
it("submits the default model during a slow directory load only once and retains the selection", async () => {
  let directory!: (value: never) => void, finish!: (value: never) => void;
  const previous = vi.mocked(api).getMockImplementation()!;
  vi.mocked(api).mockImplementation((method, path, body) => {
    if (path.endsWith("/models?purpose=model_test"))
      return new Promise((resolve) => {
        directory = resolve;
      });
    if (method === "POST")
      return new Promise((resolve) => {
        finish = resolve;
      });
    return previous(method, path, body);
  });
  await act(async () =>
    root.render(<TestDialog account={account} online close={() => {}} />),
  );
  await change(
    container.querySelector<HTMLSelectElement>('[aria-label="执行方式"]')!,
    "scheduled",
  );
  const submit = [...container.querySelectorAll("button")].find(
    (button) => button.textContent === "预约测试",
  )!;
  expect(submit.disabled).toBe(false);
  await act(async () => {
    submit.click();
    submit.click();
  });
  expect(
    vi.mocked(api).mock.calls.filter(([method]) => method === "POST"),
  ).toHaveLength(1);
  expect(api).toHaveBeenCalledWith(
    "POST",
    "/accounts/42/operations",
    expect.objectContaining({
      payload: expect.objectContaining({ model_id: "" }),
    }),
  );
  expect(container.textContent).toContain("正在提交预约");
  await act(async () => directory(models as never));
  expect(
    container.querySelector<HTMLSelectElement>('[aria-label="测试模型"]')!
      .value,
  ).toBe("");
  await act(async () =>
    finish({
      id: "c".repeat(32),
      account_id: 42,
      action: "test",
      status: "queued",
      requested: {},
    } as never),
  );
});
it("keeps edits while open, recalculates on reopen and explains an empty or stale time", async () => {
  await act(async () =>
    root.render(<TestDialog account={account} online close={() => {}} />),
  );
  const execution = container.querySelector<HTMLSelectElement>(
    '[aria-label="执行方式"]',
  )!;
  await change(execution, "scheduled");
  await change(
    container.querySelector<HTMLInputElement>('[aria-label="预约时间"]')!,
    "2030-01-02T12:00",
  );
  await change(execution, "now");
  await change(execution, "scheduled");
  expect(
    container.querySelector<HTMLInputElement>('[aria-label="预约时间"]')!.value,
  ).toBe("2030-01-02T12:00");
  await change(
    container.querySelector<HTMLInputElement>('[aria-label="预约时间"]')!,
    "",
  );
  await act(async () =>
    [...container.querySelectorAll("button")]
      .find((button) => button.textContent === "预约测试")!
      .click(),
  );
  expect(container.textContent).toContain("请填写预约时间");
  await act(async () => root.render(null));
  vi.setSystemTime(new Date("2030-01-02T02:40:12Z"));
  await act(async () =>
    root.render(<TestDialog account={account} online close={() => {}} />),
  );
  await change(
    container.querySelector<HTMLSelectElement>('[aria-label="执行方式"]')!,
    "scheduled",
  );
  expect(
    container.querySelector<HTMLInputElement>('[aria-label="预约时间"]')!.value,
  ).toBe("2030-01-02T10:41");
  vi.setSystemTime(new Date("2030-01-02T02:42:00Z"));
  await act(async () =>
    [...container.querySelectorAll("button")]
      .find((button) => button.textContent === "预约测试")!
      .click(),
  );
  expect(container.textContent).toContain("预约时间须晚于当前北京时间");
});
it("explains a failed directory while allowing the default model and shows offline state", async () => {
  const previous = vi.mocked(api).getMockImplementation()!;
  vi.mocked(api).mockImplementation((method, path, body) =>
    path.endsWith("/models?purpose=model_test")
      ? Promise.reject(new Error("fixture"))
      : previous(method, path, body),
  );
  await act(async () =>
    root.render(<TestDialog account={account} online close={() => {}} />),
  );
  expect(container.textContent).toContain("模型列表读取失败");
  await change(
    container.querySelector<HTMLSelectElement>('[aria-label="执行方式"]')!,
    "scheduled",
  );
  expect(
    [...container.querySelectorAll("button")].find(
      (button) => button.textContent === "预约测试",
    )!.disabled,
  ).toBe(false);
  await act(async () =>
    root.render(
      <TestDialog account={account} online={false} close={() => {}} />,
    ),
  );
  expect(container.textContent).toContain("当前离线");
  expect(
    [...container.querySelectorAll("button")].find(
      (button) => button.textContent === "预约测试",
    )!.disabled,
  ).toBe(true);
});

it.each(["scheduled", "cycle"])(
  "closes only after the server accepts a %s appointment",
  async (execution) => {
    const close = vi.fn();
    const current = { ...account, platform: "openai", type: "oauth" };
    await act(async () =>
      root.render(<TestDialog account={current} online close={close} />),
    );
    await change(
      container.querySelector<HTMLSelectElement>('[aria-label="执行方式"]')!,
      execution,
    );
    await act(async () =>
      [...container.querySelectorAll("button")]
        .find((button) => button.textContent === "预约测试")!
        .click(),
    );
    expect(close).toHaveBeenCalledTimes(1);
    const body = vi
      .mocked(api)
      .mock.calls.find(
        ([method, path]) => method === "POST" && path.endsWith("/operations"),
      )![2] as Record<string, unknown>;
    if (execution === "cycle") {
      expect(body.repeat).toBe("quota_cycle");
      expect(body.scheduled_at).toBeUndefined();
      expect(body.payload).toMatchObject({ mode: "default", model_id: "" });
    } else expect(body.repeat).toBeUndefined();
  },
);

it.each(["rejected", "needs_confirmation"])(
  "keeps the appointment dialog open when submission is %s",
  async (status) => {
    const close = vi.fn(),
      previous = vi.mocked(api).getMockImplementation()!;
    vi.mocked(api).mockImplementation((method, path, body) =>
      method === "POST"
        ? status === "rejected"
          ? Promise.reject(new Error("fixture submission failed"))
          : Promise.resolve({
              id: "c".repeat(32),
              status,
              reason: "fixture confirmation required",
              requested: {},
            } as never)
        : previous(method, path, body),
    );
    await act(async () =>
      root.render(<TestDialog account={account} online close={close} />),
    );
    await change(
      container.querySelector<HTMLSelectElement>('[aria-label="执行方式"]')!,
      "scheduled",
    );
    await act(async () =>
      [...container.querySelectorAll("button")]
        .find((button) => button.textContent === "预约测试")!
        .click(),
    );
    expect(close).not.toHaveBeenCalled();
    expect(container.querySelector('[role="alert"]')?.textContent).toContain(
      "fixture",
    );
  },
);

it("offers continuous appointments only for OpenAI OAuth and prevents a second active series", async () => {
  await act(async () =>
    root.render(<TestDialog account={account} online close={() => {}} />),
  );
  expect(container.querySelector('option[value="cycle"]')).toBeNull();
  await act(async () =>
    root.render(
      <TestDialog
        account={{ ...account, platform: "openai", type: "oauth" }}
        online
        close={() => {}}
      />,
    ),
  );
  await change(
    container.querySelector<HTMLSelectElement>('[aria-label="执行方式"]')!,
    "cycle",
  );
  await act(async () =>
    setOperations([
      {
        id: "c".repeat(32),
        account_id: 42,
        account_name: "Fixture",
        action: "test",
        status: "running",
        requested: {},
        repeat: "quota_cycle",
        repeat_state: "active",
        repeat_series_id: "c".repeat(32),
      },
    ]),
  );
  expect(
    [...container.querySelectorAll("button")].find(
      (button) => button.textContent === "预约测试",
    )!.disabled,
  ).toBe(true);
  expect(container.querySelector('[aria-label="停止连续预约"]')).not.toBeNull();
});

it("keeps the selected connection model during refresh and failure, then drops revoked candidates", async () => {
  await act(async () =>
    root.render(<TestDialog account={account} online close={() => {}} />),
  );
  const select = container.querySelector<HTMLSelectElement>(
    '[aria-label="测试模型"]',
  )!;
  await change(select, models[0].id);
  const original = vi.mocked(api).getMockImplementation()!;
  let error: Error = new Error("目录暂不可用");
  vi.mocked(api).mockImplementation((method, path, body) =>
    path.endsWith("refresh=true")
      ? Promise.reject(error)
      : original(method, path, body),
  );
  await act(async () =>
    container
      .querySelector<HTMLButtonElement>('[aria-label="刷新模型列表"]')!
      .click(),
  );
  expect(api).toHaveBeenCalledWith(
    "GET",
    "/accounts/42/models?purpose=model_test&refresh=true",
  );
  expect(select.value).toBe(models[0].id);
  expect(select.textContent).not.toContain("当前不可用");
  expect(container.textContent).toContain(error.message);
  error = new BridgeError({
    code: "auth_rejected",
    status: 403,
    message: "上游授权失效",
  });
  await act(async () =>
    container
      .querySelector<HTMLButtonElement>('[aria-label="刷新模型列表"]')!
      .click(),
  );
  expect(select.value).toBe(models[0].id);
  expect(select.textContent).toContain("当前不可用");
  expect(select.options).toHaveLength(2);
});

it("closes on Escape pressed inside the dialog but not on a backdrop press while a test runs", async () => {
  const close = vi.fn();
  const previous = vi.mocked(api).getMockImplementation()!;
  vi.mocked(api).mockImplementation((method, path, body) =>
    method === "POST" && path === "/accounts/42/operations"
      ? new Promise(() => {})
      : previous(method, path, body),
  );
  await act(async () =>
    root.render(<TestDialog account={account} online close={close} />),
  );
  await act(async () => startButton().click());
  await act(async () =>
    container
      .querySelector(".modal-backdrop")!
      .dispatchEvent(new MouseEvent("click", { bubbles: true })),
  );
  expect(close).not.toHaveBeenCalled();
  await act(async () =>
    container
      .querySelector("select")!
      .dispatchEvent(
        new KeyboardEvent("keydown", { key: "Escape", bubbles: true }),
      ),
  );
  expect(close).toHaveBeenCalledOnce();
});

it("cancels an in-flight submission as soon as its job ID arrives without reusing stale IDs", async () => {
  const previous = vi.mocked(api).getMockImplementation()!;
  let run = 0;
  let resolveSecondSubmit!: (value: never) => void;
  vi.mocked(api).mockImplementation((method, path, body) => {
    if (method === "POST" && path === "/accounts/42/operations") {
      run += 1;
      if (run === 1) {
        return Promise.resolve({
          id: "1".repeat(32),
          account_id: 42,
          account_name: "Fixture",
          action: "test",
          status: "completed",
          requested: {},
          events: [{ type: "test_complete", success: true }],
        } as never);
      }
      return new Promise((resolve) => {
        resolveSecondSubmit = resolve;
      });
    }
    if (
      method === "POST" &&
      path === `/account-operations/${"2".repeat(32)}/cancel`
    ) {
      return Promise.resolve({
        id: "2".repeat(32),
        account_id: 42,
        account_name: "Fixture",
        action: "test",
        status: "cancelled",
        requested: {},
      } as never);
    }
    return previous(method, path, body);
  });

  await act(async () =>
    root.render(<TestDialog account={account} online close={() => {}} />),
  );
  // First run finishes normally and populates operationId internally before finally resets it.
  await act(async () => startButton().click());
  expect(container.textContent).toContain("测试通过");

  // Second run starts; click Cancel BEFORE submitOperation resolves.
  await act(async () => startButton().click());
  const cancelBtn = [...container.querySelectorAll("button")].find(
    (button) => button.textContent === "取消",
  )!;
  await act(async () => cancelBtn.click());
  // Must NOT cancel stale job 1!
  expect(
    vi.mocked(api).mock.calls.some(([, path]) => path.includes("1".repeat(32))),
  ).toBe(false);

  // Now submitOperation resolves with job 2 -> must immediately cancel job 2 and skip followOperation.
  await act(async () =>
    resolveSecondSubmit({
      id: "2".repeat(32),
      account_id: 42,
      account_name: "Fixture",
      action: "test",
      status: "queued",
      requested: {},
    } as never),
  );

  expect(api).toHaveBeenCalledWith(
    "POST",
    `/account-operations/${"2".repeat(32)}/cancel`,
    {},
  );
  expect(
    vi
      .mocked(api)
      .mock.calls.some(
        ([method, path]) => method === "GET" && path.includes("2".repeat(32)),
      ),
  ).toBe(false);
  expect(getOperations()[0]).toMatchObject({
    id: "2".repeat(32),
    status: "cancelled",
  });
  expect(container.textContent).toContain("已取消，未重放请求");
});
