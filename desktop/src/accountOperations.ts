import { BridgeError } from "./bridgeError";
import { api, command } from "./bridge";
import { serverCapabilities } from "./capabilities";
import { nextAdaptiveDelay } from "./pollBackoff";
import type {
  BatchHeader,
  OperationCurrentFields,
  OperationHeader,
  OperationReceipt,
  OperationRequestFields,
} from "./protocol";
import type { Account, DegradationMark, TestEvent } from "./types";

export type Operation = Omit<
  OperationHeader,
  | "account_name"
  | "next_retry_at"
  | "repeat"
  | "repeat_state"
  | "requested"
  | "current"
  | "result"
  | "events"
> & {
  account_name: string;
  next_retry_at?: string | null;
  repeat?: "quota_cycle";
  repeat_state?: "active" | "continued" | "stopped" | "needs_confirmation";
  requested: Omit<OperationRequestFields, "proxy_id"> & {
    proxy_id?: number | null;
  } & Record<string, unknown>;
  current?: OperationCurrentFields & Record<string, unknown>;
  result?: Omit<OperationReceipt, "degradation_mark"> & {
    degradation_mark?: DegradationMark;
  } & Record<string, unknown>;
  events?: TestEvent[];
};
export type OperationBatch = Omit<BatchHeader, "items"> & {
  items: Operation[];
};
export const operationTerminal = new Set([
  "completed",
  "failed",
  "cancelled",
  "superseded",
  "needs_confirmation",
]);
export const repeating = (job: Operation) =>
  job.repeat === "quota_cycle" &&
  ["active", "needs_confirmation"].includes(job.repeat_state ?? "");
export const operationPending = (job: Operation) =>
  !operationTerminal.has(job.status) ||
  job.status === "needs_confirmation" ||
  repeating(job);
const dueAt = (job: Operation) => {
  const retry = Date.parse(job.next_retry_at ?? "");
  return Number.isFinite(retry) ? retry : Date.parse(job.scheduled_at ?? "");
};
/**
 * Whether the list can change without user action in the next few seconds.
 * Same classes as the server's ActiveScanSummary: running or checking work,
 * queued work with no due time, a cycle preparing its next run, or a due time
 * at most 15 seconds away. Far-off reservations do not count.
 */
export function operationsChangeSoon(
  jobs: readonly Operation[],
  now = Date.now(),
) {
  return jobs.some((job) => {
    if (job.status === "running" || job.status === "checking") return true;
    if (job.status === "completed") return job.repeat_state === "active";
    if (job.status !== "queued") return false;
    const due = dueAt(job);
    return !Number.isFinite(due) || due - now <= 15_000;
  });
}
export function publishOperation(job: Operation) {
  setOperations([
    job,
    ...getOperations().filter(
      (row) =>
        row.id !== job.id &&
        (!job.repeat_series_id ||
          row.repeat_series_id !== job.repeat_series_id),
    ),
  ]);
}
const listeners = new Set<() => void>();
let rows: Operation[] = [],
  epoch = 0,
  connection = "",
  operationsSynced = false,
  memoryClientId = "";
const clientKey = "sub2ops-operation-client";
export function clientId() {
  if (memoryClientId) return memoryClientId;
  let storage: Storage | null = null;
  try {
    storage = globalThis.localStorage ?? null;
    const saved = storage?.getItem(clientKey);
    if (saved) {
      memoryClientId = saved;
      return saved;
    }
  } catch {
    /* Restricted or full WebView storage falls back to in-memory client ID. */
  }
  memoryClientId = crypto.randomUUID();
  try {
    storage?.setItem(clientKey, memoryClientId);
  } catch {
    /* Best-effort persistence. */
  }
  return memoryClientId;
}
function sameOperationSummary(a: Operation, b: Operation) {
  return (
    a === b ||
    (a.id === b.id &&
      a.account_id === b.account_id &&
      a.account_name === b.account_name &&
      a.action === b.action &&
      a.status === b.status &&
      a.batch_id === b.batch_id &&
      a.reason === b.reason &&
      a.started_at === b.started_at &&
      a.scheduled_at === b.scheduled_at &&
      a.attempt_count === b.attempt_count &&
      a.next_retry_at === b.next_retry_at &&
      a.repeat === b.repeat &&
      a.repeat_series_id === b.repeat_series_id &&
      a.repeat_state === b.repeat_state &&
      a.repeat_reason === b.repeat_reason &&
      a.next_operation_id === b.next_operation_id)
  );
}
export function sameOperation(a: Operation, b: Operation) {
  return sameOperationSummary(a, b) && a.next_event === b.next_event;
}
export function bindOperationConnection(key: string) {
  if (connection === key) return;
  connection = key;
  ++epoch;
  operationsSynced = false;
  setOperations([]);
}
export const hasOperationsSynced = () => operationsSynced;
export function markOperationsSynced() {
  operationsSynced = true;
}
export type OperationBadgeSummary = {
  readonly hasJobs: boolean;
  readonly pendingCount: number;
};
let badgeSummary: OperationBadgeSummary = { hasJobs: false, pendingCount: 0 };
const emptyPendingOperations: readonly Operation[] = [];
let pendingByAccount = new Map<number, Operation[]>();
function rebuildPendingIndex(items: Operation[]) {
  const nextMap = new Map<number, Operation[]>();
  let pendingCount = 0;
  for (const job of items) {
    if (!operationPending(job)) continue;
    pendingCount++;
    const list = nextMap.get(job.account_id);
    if (list) list.push(job);
    else nextMap.set(job.account_id, [job]);
  }
  for (const [accountId, nextList] of nextMap) {
    const prevList = pendingByAccount.get(accountId);
    if (
      prevList &&
      prevList.length === nextList.length &&
      prevList.every((item, idx) => sameOperationSummary(item, nextList[idx]))
    ) {
      nextMap.set(accountId, prevList);
    }
  }
  pendingByAccount = nextMap;
  const hasJobs = items.length > 0;
  if (
    badgeSummary.hasJobs !== hasJobs ||
    badgeSummary.pendingCount !== pendingCount
  ) {
    badgeSummary = { hasJobs, pendingCount };
  }
}
export const getOperations = () => rows;
export const getOperationBadgeSummary = () => badgeSummary;
export const getPendingAccountOperations = (
  accountId: number,
): readonly Operation[] =>
  pendingByAccount.get(accountId) ?? emptyPendingOperations;
export function subscribeOperations(listener: () => void) {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}
export function setOperations(next: Operation[]) {
  if (next.length === 0) operationsSynced = false;
  if (
    rows.length === next.length &&
    rows.every((item, index) => sameOperation(item, next[index]))
  )
    return;
  rows = next;
  rebuildPendingIndex(next);
  listeners.forEach((listener) => listener());
}
export const operationEpoch = () => epoch;
export async function submitAccountBatch(
  action: "delete" | "groups" | "recover",
  accounts: {
    account_id: number;
    expected_version: string;
    payload?: Record<string, unknown>;
  }[],
  requestId: string,
): Promise<OperationBatch> {
  const current = epoch;
  const batch = await api<OperationBatch>("POST", "/account-operations/batch", {
    action,
    payload: action === "delete" ? { confirmed: true } : {},
    accounts,
    request_id: requestId,
    client_id: clientId(),
  });
  if (current !== epoch) throw BridgeError.changed();
  const batchIds = new Set(batch.items.map((j) => j.id));
  setOperations([...batch.items, ...rows.filter((r) => !batchIds.has(r.id))]);
  return batch;
}
export async function followAccountBatch(
  initial: OperationBatch,
  update: (batch: OperationBatch) => void,
  alive: () => boolean = () => true,
  isVisible: () => boolean = () => true,
): Promise<void> {
  const current = epoch;
  let batch = initial,
    step = 0;
  while (alive() && current === epoch) {
    update(batch);
    if (batch.items.every((j) => operationTerminal.has(j.status))) {
      void command("refresh");
      return;
    }
    const longPoll = isVisible() && serverCapabilities().operation_long_poll;
    if (!longPoll) {
      const baseDelay = nextAdaptiveDelay(step++);
      const delay = isVisible() ? baseDelay : Math.max(baseDelay, 2000);
      await new Promise((resolve) => setTimeout(resolve, delay));
      if (!alive() || current !== epoch) return;
      if (!isVisible()) continue;
    }
    const startedAt = Date.now();
    const next = await api<OperationBatch>(
      "GET",
      `/account-operations?batch_id=${batch.batch_id}${longPoll ? "&wait_ms=1500" : ""}`,
    );
    if (!alive() || current !== epoch) return;
    const progressed =
      next.pending !== batch.pending ||
      next.items.length !== batch.items.length ||
      next.items.some((item, idx) => !sameOperation(item, batch.items[idx]));
    batch = next;
    const nextIds = new Set(batch.items.map((j) => j.id));
    setOperations([...batch.items, ...rows.filter((r) => !nextIds.has(r.id))]);
    if (longPoll) {
      if (progressed) step = 0;
      else if (
        !batch.items.every((j) => operationTerminal.has(j.status)) &&
        Date.now() - startedAt < 50
      ) {
        const delay = nextAdaptiveDelay(step++);
        await new Promise((resolve) => setTimeout(resolve, delay));
      }
    }
  }
}
export async function submitOperation(
  account: Account,
  action: string,
  payload: Record<string, unknown>,
  expected?: string,
  scheduledAt?: string,
  repeat?: "quota_cycle",
): Promise<Operation> {
  const current = epoch;
  const version =
    expected ??
    (action === "degradation_mark"
      ? account.degradation_mark?.version
      : account.operation_versions[action]);
  if (!version) throw new Error("请刷新账号后重试");
  const job = await api<Operation>(
    "POST",
    `/accounts/${account.id}/operations`,
    {
      action,
      payload,
      expected_version: version,
      request_id: crypto.randomUUID(),
      client_id: clientId(),
      ...(scheduledAt ? { scheduled_at: scheduledAt } : {}),
      ...(repeat ? { repeat } : {}),
    },
  );
  if (current !== epoch) throw BridgeError.changed();
  publishOperation(job);
  return job;
}
export async function followOperation<T>(
  initial: Operation,
  onEvent?: (event: TestEvent) => void,
  onUpdate?: (job: Operation) => void,
  keepGoing: () => boolean = () => true,
): Promise<T> {
  const current = epoch;
  let job = initial,
    after = 0,
    step = 0;
  while (true) {
    if (current !== epoch) throw BridgeError.changed();
    if (!keepGoing()) throw BridgeError.changed();
    if (onEvent) {
      let textBatch = "";
      const flushText = () => {
        if (!textBatch) return;
        onEvent({ type: "content", text: textBatch });
        textBatch = "";
      };
      for (const event of job.events ?? []) {
        if (event.type === "content") textBatch += event.text ?? "";
        else {
          flushText();
          onEvent(event);
        }
      }
      flushText();
      after = job.next_event ?? after;
    }
    onUpdate?.(job);
    if (operationTerminal.has(job.status)) {
      // Drain all remaining connection-test events before presenting completion.
      if (onEvent && (job.events?.length ?? 0) === 100) {
        job = await api<Operation>(
          "GET",
          `/account-operations/${job.id}?after_event=${after}`,
        );
        continue;
      }
      if (job.status === "completed") return job.result as T;
      throw new Error(
        job.reason ||
          (
            {
              needs_confirmation: "请求已保留，请在待办中核对",
              cancelled: "已取消",
              superseded: "已由新请求替代",
            } as Record<string, string>
          )[job.status] ||
          "操作失败",
      );
    }
    onEvent?.({
      type: "status",
      text:
        job.status === "queued"
          ? job.reason || "已排队，等待执行"
          : job.status === "checking"
            ? "核对结果"
            : "测试中",
    });
    const longPoll = serverCapabilities().operation_long_poll;
    if (!longPoll) {
      const delay = nextAdaptiveDelay(step++);
      await new Promise((resolve) => setTimeout(resolve, delay));
      if (current !== epoch || !keepGoing()) throw BridgeError.changed();
    }
    const params = onEvent
      ? `?after_event=${after}${longPoll ? "&wait_ms=1500" : ""}`
      : longPoll
        ? "?wait_ms=1500"
        : "";
    const startedAt = Date.now();
    const next = await api<Operation>(
      "GET",
      `/account-operations/${job.id}${params}`,
    );
    if (current !== epoch || !keepGoing()) throw BridgeError.changed();
    const progressed =
      next.status !== job.status ||
      (next.next_event ?? 0) !== (job.next_event ?? 0) ||
      (next.events?.length ?? 0) > 0 ||
      next.started_at !== job.started_at ||
      next.attempt_count !== job.attempt_count;
    job = next;
    setOperations(
      rows.some((r) => r.id === job.id)
        ? rows.map((r) => (r.id === job.id ? job : r))
        : [job, ...rows],
    );
    if (longPoll) {
      if (progressed) step = 0;
      else if (
        !operationTerminal.has(job.status) &&
        Date.now() - startedAt < 50
      ) {
        const delay = nextAdaptiveDelay(step++);
        await new Promise((resolve) => setTimeout(resolve, delay));
      }
    }
  }
}
export async function accountOperation<T>(
  account: Account,
  action: string,
  payload: Record<string, unknown>,
  expected?: string,
  onUpdate?: (job: Operation) => void,
  keepGoing?: () => boolean,
  skipRefresh = false,
): Promise<T> {
  const job = await submitOperation(account, action, payload, expected);
  const result = await followOperation<T>(job, undefined, onUpdate, keepGoing);
  if (!skipRefresh) void command("refresh");
  return result;
}
