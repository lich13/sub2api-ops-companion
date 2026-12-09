import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
  accountOperation,
  bindOperationConnection,
  followAccountBatch,
  followOperation,
  getOperations,
  operationsChangeSoon,
  setOperations,
  submitAccountBatch,
  submitOperation,
  type Operation,
  type OperationBatch,
} from "./accountOperations";
import { api } from "./bridge";
import type { Account } from "./types";
vi.mock("./bridge", () => ({
  api: vi.fn(),
  command: vi.fn().mockResolvedValue(undefined),
}));
const account: Account = {
  id: 421,
  name: "Key",
  priority: 1,
  platform: "openai",
  type: "apikey",
  status: "active",
  schedulable: true,
  available: true,
  group_ids: [],
  blockers: [],
  version: "v".repeat(64),
  operation_versions: { priority: "p".repeat(64) },
  last_success_at: null,
  last_error_at: null,
  last_error_id: null,
  last_error_code: null,
  last_error_status: null,
  error_message: "",
  success_after_error: false,
  usage_windows: [],
};
const job: Operation = {
  id: "a".repeat(32),
  account_id: 421,
  account_name: "Key",
  action: "priority",
  status: "queued",
  requested: { priority: 4 },
};
beforeEach(() => {
  vi.clearAllMocks();
  setOperations([]);
  bindOperationConnection(crypto.randomUUID());
});
afterEach(() => vi.useRealTimers());
describe("durable operations", () => {
  it("keeps a stable in-memory client ID when access to browser storage is denied", async () => {
    vi.resetModules();
    const { clientId } = await import("./accountOperations");
    const descriptor = Object.getOwnPropertyDescriptor(
      globalThis,
      "localStorage",
    );
    Object.defineProperty(globalThis, "localStorage", {
      configurable: true,
      get() {
        throw new DOMException("fixture storage denied", "SecurityError");
      },
    });
    try {
      const first = clientId();
      expect(first).toMatch(/^[0-9a-f-]{36}$/);
      expect(clientId()).toBe(first);
    } finally {
      if (descriptor)
        Object.defineProperty(globalThis, "localStorage", descriptor);
      else Reflect.deleteProperty(globalThis, "localStorage");
    }
  });

  it("submits delete and group changes as one idempotent account batch", async () => {
    const batch: OperationBatch = {
      batch_id: "b".repeat(32),
      pending: 0,
      items: [
        {
          ...job,
          batch_id: "b".repeat(32),
          action: "delete",
          status: "completed",
          requested: {},
        },
      ],
    };
    vi.mocked(api).mockResolvedValue(batch);
    const requestId = "request-delete-1";
    await submitAccountBatch(
      "delete",
      [{ account_id: 421, expected_version: account.version, payload: {} }],
      requestId,
    );
    expect(api).toHaveBeenCalledExactlyOnceWith(
      "POST",
      "/account-operations/batch",
      {
        action: "delete",
        payload: { confirmed: true },
        accounts: [
          { account_id: 421, expected_version: account.version, payload: {} },
        ],
        request_id: requestId,
        client_id: expect.any(String),
      },
    );
    expect(getOperations()).toEqual(batch.items);

    vi.mocked(api).mockResolvedValue({
      ...batch,
      items: [
        {
          ...batch.items[0],
          action: "groups",
          requested: { scope_group_ids: [1, 2], group_ids: [2] },
        },
      ],
    });
    await submitAccountBatch(
      "groups",
      [
        {
          account_id: 421,
          expected_version: account.version,
          payload: { scope_group_ids: [1, 2], group_ids: [2] },
        },
      ],
      "request-groups-1",
    );
    expect(api).toHaveBeenLastCalledWith("POST", "/account-operations/batch", {
      action: "groups",
      payload: {},
      accounts: [
        {
          account_id: 421,
          expected_version: account.version,
          payload: { scope_group_ids: [1, 2], group_ids: [2] },
        },
      ],
      request_id: "request-groups-1",
      client_id: expect.any(String),
    });
  });

  it("polls a nonterminal account batch and keeps the terminal result in operations", async () => {
    vi.useFakeTimers();
    const initial: OperationBatch = {
      batch_id: "c".repeat(32),
      pending: 1,
      items: [
        {
          ...job,
          batch_id: "c".repeat(32),
          status: "queued",
          action: "groups",
        },
      ],
    };
    const completed: OperationBatch = {
      ...initial,
      pending: 0,
      items: [
        {
          ...initial.items[0],
          status: "completed",
          reason: "",
          result: { verified: true },
        },
      ],
    };
    vi.mocked(api).mockResolvedValue(completed);
    const updates: OperationBatch[] = [];
    const followed = followAccountBatch(initial, (value) =>
      updates.push(value),
    );
    await vi.advanceTimersByTimeAsync(0);
    await vi.advanceTimersByTimeAsync(1000);
    await followed;
    expect(api).toHaveBeenCalledExactlyOnceWith(
      "GET",
      "/account-operations?batch_id=" + initial.batch_id,
    );
    expect(updates.map((value) => value.items[0].status)).toEqual([
      "queued",
      "completed",
    ]);
    expect(getOperations()[0].status).toBe("completed");
  });

  it("submits field version and shows queued request without treating it as a conflict", async () => {
    vi.mocked(api).mockResolvedValue(job);
    const result = await submitOperation(account, "priority", { priority: 4 });
    expect(result.status).toBe("queued");
    expect(api).toHaveBeenCalledWith(
      "POST",
      "/accounts/421/operations",
      expect.objectContaining({
        expected_version: "p".repeat(64),
        payload: { priority: 4 },
        request_id: expect.any(String),
      }),
    );
    expect(getOperations()).toHaveLength(1);
  });
  it("keeps real conflict for confirmation", async () => {
    vi.mocked(api).mockResolvedValue({
      ...job,
      status: "needs_confirmation",
      reason: "优先级已变化",
      current: { priority: 6 },
    });
    await expect(
      accountOperation(account, "priority", { priority: 4 }),
    ).rejects.toThrow("优先级已变化");
    expect(getOperations()[0].requested.priority).toBe(4);
    expect(getOperations()[0].current?.priority).toBe(6);
  });
  it("discards old connection responses without cancelling durable request", async () => {
    vi.useFakeTimers();
    let finish: (value: unknown) => void = () => {};
    vi.mocked(api).mockImplementation(
      () =>
        new Promise((resolve) => {
          finish = resolve;
        }),
    );
    const pending = followOperation(job).catch((e: Error) => e.message);
    await vi.advanceTimersByTimeAsync(500);
    bindOperationConnection("next");
    finish({ ...job, status: "completed", result: { verified: true } });
    expect(await pending).toContain("连接已切换");
    expect(getOperations()).toEqual([]);
    expect(api).toHaveBeenCalledTimes(1);
  });
  it("indexes pending operations per account with stable slice references and caches account models per connection", async () => {
    const { getPendingAccountOperations, setOperations } =
      await import("./accountOperations");
    const { bindAccountModelsConnection, readAccountModels } =
      await import("./accountModels");
    const { BridgeError } = await import("./bridgeError");

    setOperations([{ ...job, id: "op-1", account_id: 421, status: "running" }]);
    const list421 = getPendingAccountOperations(421);
    const empty999 = getPendingAccountOperations(999);
    expect(list421).toHaveLength(1);
    expect(empty999).toHaveLength(0);

    // Updating another account keeps account 421's array reference identical (`===`)
    setOperations([
      { ...job, id: "op-1", account_id: 421, status: "running" },
      { ...job, id: "op-2", account_id: 777, status: "queued" },
    ]);
    expect(getPendingAccountOperations(421)).toBe(list421);
    expect(getPendingAccountOperations(999)).toBe(empty999);

    const cleanup = bindAccountModelsConnection(
      "https://a.example.invalid:true:1",
    );
    vi.mocked(api).mockResolvedValueOnce([
      { id: "gpt-5.4", display_name: "GPT-5.4" },
    ]);
    const first = await readAccountModels(421, false);
    const second = await readAccountModels(421, false);
    expect(second).toBe(first);
    expect(api).toHaveBeenCalledTimes(1);

    vi.mocked(api).mockRejectedValueOnce(
      new BridgeError({ code: "model_directory_revoked", message: "授权失效" }),
    );
    await expect(readAccountModels(421, true)).rejects.toThrow("授权失效");

    vi.mocked(api).mockResolvedValueOnce([
      { id: "gpt-5.4-mini", display_name: "Mini" },
    ]);
    const reloaded = await readAccountModels(421, false);
    expect(reloaded[0].id).toBe("gpt-5.4-mini");
    cleanup();
  });
});

describe("operationsChangeSoon", () => {
  const now = Date.parse("2026-10-01T00:00:00Z");
  const at = (seconds: number) => new Date(now + seconds * 1000).toISOString();
  it.each<[string, Partial<Operation>, boolean]>([
    ["running work", { status: "running" }, true],
    ["checking work", { status: "checking" }, true],
    ["queued work with no due time", { status: "queued" }, true],
    ["a reservation due in 15 seconds", { scheduled_at: at(15) }, true],
    [
      "an overdue retry of a later reservation",
      { scheduled_at: at(600), next_retry_at: at(-1) },
      true,
    ],
    [
      "a cycle preparing its next run",
      { status: "completed", repeat: "quota_cycle", repeat_state: "active" },
      true,
    ],
    ["a reservation due in 16 seconds", { scheduled_at: at(16) }, false],
    [
      "a cycle waiting for a far-off run",
      { scheduled_at: at(3600), repeat: "quota_cycle", repeat_state: "active" },
      false,
    ],
    [
      "a retry scheduled two minutes out",
      { scheduled_at: at(-60), next_retry_at: at(120) },
      false,
    ],
    ["work awaiting confirmation", { status: "needs_confirmation" }, false],
    ["finished work", { status: "completed" }, false],
  ])("%s", (_label, fields, expected) => {
    expect(operationsChangeSoon([{ ...job, ...fields }], now)).toBe(expected);
  });
});
