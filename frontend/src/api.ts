import { costInput, errorMessage } from "./format";
import type { Cycle, UpstreamKind, UpstreamSource } from "./types";

export {
  APP_VERSION,
  amountPattern,
  billedMoney,
  consumption,
  costInput,
  date,
  errorMessage,
  formatVersion,
  fromInput,
  inputDate,
  isAbortError,
  money,
  percentPattern,
  ratePattern,
} from "./format";

let csrf = "";
let currentUser: number | undefined;
// Idempotency keys of writes whose response was lost (network error or 5xx), reused on retry.
// Entries for requests carrying secrets are keyed by a SHA-256 digest and expire.
const pending = new Map<string, { key: string; expires: number | null }>();
const SECRET_KEY_TTL_MS = 10 * 60_000;
const INVALID_JSON = Symbol("invalid-json");
const MAX_CSV_BYTES = 10 * 1024 * 1024;

export class ApiError extends Error {
  constructor(
    message: string,
    public status: number,
  ) {
    super(message);
  }
}

export function setCsrf(value: string, userId?: number) {
  if (!value || (userId !== undefined && userId !== currentUser)) {
    pending.clear();
  }
  csrf = value;
  currentUser = userId;
}

async function digest(value: string) {
  const subtle = globalThis.crypto?.subtle;
  if (!subtle) return "";
  const hash = await subtle.digest("SHA-256", new TextEncoder().encode(value));
  return (
    "sha256:" +
    Array.from(new Uint8Array(hash), (b) => b.toString(16).padStart(2, "0")).join(
      "",
    )
  );
}

/**
 * `secret: true` marks a body that carries a credential: its retry key is tracked
 * only by an irreversible digest, expires, and is skipped when hashing is unavailable.
 */
export async function api<T = unknown>(
  path: string,
  method = "GET",
  body?: unknown,
  signal?: AbortSignal,
  options: { secret?: boolean } = {},
): Promise<T> {
  const isRead = method === "GET";
  const serialized = body !== undefined ? JSON.stringify(body) : undefined;
  let signature = "";
  let key = "";
  if (!isRead) {
    const raw = `${currentUser ?? ""}:${method}:${path}:${serialized ?? ""}`;
    signature = options.secret ? await digest(raw) : raw;
    const now = Date.now();
    for (const [sig, entry] of pending) {
      if (entry.expires !== null && entry.expires <= now) pending.delete(sig);
    }
    key = (signature && pending.get(signature)?.key) || crypto.randomUUID();
    if (signature) {
      pending.set(signature, {
        key,
        expires: options.secret ? now + SECRET_KEY_TTL_MS : null,
      });
    }
  }
  const response = await fetch("/settlement/api/v1" + path, {
    method,
    credentials: "same-origin",
    cache: "no-store",
    ...(signal ? { signal } : {}),
    headers: {
      ...(isRead && serialized === undefined
        ? {}
        : { "Content-Type": "application/json" }),
      ...(currentUser ? { "X-Settlement-User": String(currentUser) } : {}),
      ...(isRead ? {} : { "X-CSRF-Token": csrf, "Idempotency-Key": key }),
    },
    ...(serialized !== undefined ? { body: serialized } : {}),
  });
  const data = await response.json().catch(() => INVALID_JSON);
  if (signature && response.status < 500) pending.delete(signature);
  if (!response.ok) {
    if (response.status === 401)
      window.dispatchEvent(new Event("settlement:expired"));
    const detail =
      data !== INVALID_JSON && data && typeof data.detail === "string"
        ? data.detail
        : response.status >= 500
          ? "服务暂时不可用，请稍后重试"
          : "输入格式不正确，请检查金额和时间";
    throw new ApiError(detail, response.status);
  }
  if (data === INVALID_JSON) {
    throw new ApiError("服务器返回格式异常，请稍后重试", response.status);
  }
  return data as T;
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

/** Omitting credential keeps the stored token/key; version is null when creating. */
export type UpstreamSourceInput = {
  version: number | null;
  kind: UpstreamKind;
  base_url: string;
  credential?: string;
  token_name: string | null;
  user_id: string | null;
  enabled: boolean;
};

export function saveUpstreamSource(
  accountId: number,
  input: UpstreamSourceInput,
) {
  return api<UpstreamSource>(
    `/upstream-sources/${accountId}`,
    "PUT",
    input,
    undefined,
    { secret: input.credential !== undefined },
  );
}

export function deleteUpstreamSource(accountId: number, version: number) {
  return api(`/upstream-sources/${accountId}`, "DELETE", { version });
}

export async function downloadCsv(
  path: string,
  filename: string,
  signal?: AbortSignal,
) {
  const response = await fetch("/settlement/api/v1" + path, {
    credentials: "same-origin",
    cache: "no-store",
    ...(signal ? { signal } : {}),
    headers: currentUser ? { "X-Settlement-User": String(currentUser) } : {},
  });
  if (!response.ok) {
    if (response.status === 401)
      window.dispatchEvent(new Event("settlement:expired"));
    const data = await response.json().catch(() => null);
    throw new ApiError(
      data && typeof data.detail === "string" ? data.detail : "导出失败，请重试",
      response.status,
    );
  }
  const url = URL.createObjectURL(await response.blob());
  const link = document.createElement("a");
  link.href = url;
  link.download = filename;
  document.body.append(link);
  link.click();
  link.remove();
  setTimeout(() => URL.revokeObjectURL(url), 1000);
}

export type CsvFileResult =
  | { readonly status: "empty" }
  | { readonly status: "too_large"; readonly error: string }
  | { readonly status: "stale" }
  | { readonly status: "ok"; readonly name: string; readonly content: string };

export async function readCsvFile(
  file: File | undefined,
  counter: { current: number },
  onReset?: () => void,
): Promise<CsvFileResult> {
  const token = ++counter.current;
  onReset?.();
  if (!file) return { status: "empty" };
  if (file.size > MAX_CSV_BYTES) {
    return { status: "too_large", error: "CSV 不能超过 10 MB" };
  }
  const content = await file.text();
  if (token !== counter.current) return { status: "stale" };
  return { status: "ok", name: file.name, content };
}

export async function exportUnmatchedCsv(
  path: string,
  filename: string,
  versionRef: { current: number },
  setBusy: (busy: boolean) => void,
  setError: (error: string) => void,
) {
  const token = versionRef.current;
  setBusy(true);
  setError("");
  try {
    await downloadCsv(path, filename);
  } catch (e) {
    if (token === versionRef.current) setError(errorMessage(e));
  } finally {
    if (token === versionRef.current) setBusy(false);
  }
}
