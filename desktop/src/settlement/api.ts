import { api as request } from "../bridge";
import { bridgeFailure } from "../bridgeError";
import { costInput } from "./format";
import type { Cycle, SettlementFile } from "./types";

export type Method = "GET" | "POST" | "PATCH" | "PUT";

const PREFIX = "/settlement";
// Keys of writes whose outcome is unknown, by request signature. Repeating the
// same write sends the same key, so the server replays instead of applying twice.
const pending = new Map<string, string>();

/** HTTP status of a settlement failure; undefined when no reply arrived. */
export function failureStatus(error: unknown) {
  return bridgeFailure(error)?.status;
}

/**
 * Whether a failed write may still have been applied; repeating it unchanged is
 * then safe. That includes a lost or unreadable reply to a write that succeeded,
 * and 429: the limit is checked before an earlier attempt can be replayed.
 */
export function outcomeUnknown(error: unknown) {
  const status = failureStatus(error);
  return (
    status === undefined || status < 400 || status === 429 || status >= 500
  );
}

/**
 * Calls the settlement API through the desktop bridge. The path is the
 * settlement one (`/overview`, `/orders?scope=all`); note the argument order
 * differs from the bridge `api(method, path)`.
 */
export async function api<T = unknown>(
  path: string,
  method: Method = "GET",
  body?: unknown,
): Promise<T> {
  if (method === "GET") return request<T>("GET", PREFIX + path);
  const payload = body ?? {};
  const signature = `${method}:${path}:${JSON.stringify(payload)}`;
  const key = pending.get(signature) ?? crypto.randomUUID();
  pending.set(signature, key);
  try {
    const result = await request<T>(method, PREFIX + path, payload, key);
    pending.delete(signature);
    return result;
  } catch (error) {
    if (!outcomeUnknown(error)) pending.delete(signature);
    throw error;
  }
}

/** Appends the non-empty parameters as a query string. */
export function withQuery(
  path: string,
  params: Record<string, string | number | null | undefined>,
) {
  const query = new URLSearchParams();
  for (const [name, value] of Object.entries(params)) {
    if (value !== null && value !== undefined && value !== "")
      query.set(name, String(value));
  }
  const search = query.toString();
  return search ? `${path}?${search}` : path;
}

export function apiFile(path: string) {
  return request<SettlementFile>("GET", PREFIX + path);
}

/** Audit export for the same filters as the `/audit` list. */
export function auditExportPath(
  filters: Record<string, string | null | undefined>,
) {
  return withQuery("/audit-export", filters);
}

/** Unmatched bill rows of a bill preview, for one cycle or one account-group period. */
export function unmatchedExportPath(
  owner: "cycle" | "vendor-period",
  id: number,
  previewId: string,
) {
  return `/${owner === "cycle" ? "cycles" : "vendor-periods"}/${id}/bill-previews/${previewId}/unmatched-export`;
}

/** "manual" drops a CSV bill or switches an upstream-feed cycle to local consumption; "upstream_feed" restores the upstream basis. */
export type CycleCostSource = "manual" | "upstream_feed";

export function setCycleCostSource(cycle: Cycle, costSource: CycleCostSource) {
  return api(`/cycles/${cycle.id}`, "PATCH", {
    account_id: cycle.account_id,
    version: cycle.version,
    name: cycle.name,
    cost: costInput(cycle.cost_fen),
    creditor_id: cycle.creditor_id,
    start: cycle.start,
    start_mode: cycle.start_mode || "exact",
    cost_kind: "exact",
    cost_source: costSource,
  });
}
