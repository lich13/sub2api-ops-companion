import { useEffectEvent } from "react";
import { createPortal } from "react-dom";
import { api } from "./bridge";
import { bridgeFailure, ignoredFailure } from "./bridgeError";
import { serverCapabilities } from "./capabilities";
import { accountOperation } from "./accountOperations";
import { useEffect, useRef, useState } from "react";
import { LoaderCircle, RefreshCw, RotateCw } from "lucide-react";
import KeyQuotaView from "./KeyQuota";
import { Sheet } from "./Sheet";
import {
  useKeyQuotaSettings,
  KeyQuotaSettingsDialog,
} from "./KeyQuotaSettings";
import { readNativeUsage } from "./nativeUsage";
import { useEveryMinute } from "./useDocumentVisible";
import {
  fullTime,
  type Account,
  type AccountKeyQuota,
  type UsageAction,
  type UsageStats,
  type UsageSummary,
  type UsageWindow,
  type QuotaBatch,
} from "./types";

export const usageRefreshEvent = "sub2ops-usage-refreshed";

type UsageRefreshSubscriber = (scope: string, value: UsageSummary) => void;
const usageRefreshSubscribers = new Map<number, Set<UsageRefreshSubscriber>>();
let usageRefreshListenerAttached = false;

function dispatchSharedUsageRefresh(event: Event) {
  const detail = (
    event as CustomEvent<{
      connectionKey: string;
      batch: QuotaBatch;
      usageByAccount?: ReadonlyMap<number, UsageSummary>;
    }>
  ).detail;
  if (!detail) return;
  const { connectionKey: scope, batch, usageByAccount } = detail;
  if (usageByAccount) {
    for (const [accountId, value] of usageByAccount) {
      const subs = usageRefreshSubscribers.get(accountId);
      if (subs) for (const fn of subs) fn(scope, value);
    }
    return;
  }
  for (const item of batch?.items ?? []) {
    if (!item.usage) continue;
    const subs = usageRefreshSubscribers.get(item.account_id);
    if (subs) for (const fn of subs) fn(scope, item.usage);
  }
}

function subscribeUsageRefresh(
  accountId: number,
  fn: UsageRefreshSubscriber,
): () => void {
  if (!usageRefreshListenerAttached) {
    document.addEventListener(usageRefreshEvent, dispatchSharedUsageRefresh);
    usageRefreshListenerAttached = true;
  }
  let subs = usageRefreshSubscribers.get(accountId);
  if (!subs) {
    subs = new Set();
    usageRefreshSubscribers.set(accountId, subs);
  }
  subs.add(fn);
  return () => {
    const currentSubs = usageRefreshSubscribers.get(accountId);
    if (currentSubs) {
      currentSubs.delete(fn);
      if (currentSubs.size === 0) usageRefreshSubscribers.delete(accountId);
    }
    if (usageRefreshSubscribers.size === 0 && usageRefreshListenerAttached) {
      document.removeEventListener(
        usageRefreshEvent,
        dispatchSharedUsageRefresh,
      );
      usageRefreshListenerAttached = false;
    }
  };
}

const usageFreshMs = 60_000;
type UsageRead = { identity: string; at: number; value: UsageSummary };
/**
 * The last successful read of each account. It outlives the cell, so returning
 * to the page or to the foreground shows it and asks again only after a minute.
 */
const usageReads = new Map<number, UsageRead>();
/** A refresh of all accounts makes every earlier read out of date. */
export function expireUsageReads() {
  for (const read of usageReads.values()) read.at = 0;
}
/** Drops the reads of other connections and of accounts that are gone. */
export function pruneUsageReads(
  connectionKey: string,
  accounts: ReadonlyMap<number, Account>,
) {
  for (const [id, read] of usageReads)
    if (!accounts.has(id) || !read.identity.startsWith(`${connectionKey}:`))
      usageReads.delete(id);
}
const usageIdentity = (
  connectionKey: string,
  account: Account,
  parent?: Account,
) =>
  `${connectionKey}:${account.id}:${account.operation_versions.usage}:${parent?.operation_versions.usage ?? ""}`;
/**
 * What a query of an OpenAI or Grok account found is in every later snapshot
 * too, so its receipt only stands in until a snapshot has readings as recent.
 * The server stamps both; native readings are not compared.
 */
export function snapshotCaughtUp(
  snapshot: UsageSummary | undefined,
  receipt: UsageSummary,
): boolean {
  const newest = (usage?: UsageSummary) =>
    Math.max(
      0,
      ...[
        ...(usage?.windows ?? []).map((w) => w.observed_at),
        usage?.reset_credits?.observed_at,
      ].map((at) => Date.parse(at ?? "") || 0),
    );
  return newest(snapshot) >= newest(receipt);
}
function shownUsage(
  account: Account,
  identity: string,
  read: Omit<UsageRead, "at"> | null | undefined,
): UsageSummary | undefined {
  if (
    read?.identity !== identity ||
    (!read.value.native_read && snapshotCaughtUp(account.usage, read.value))
  )
    return account.usage;
  return {
    ...read.value,
    today:
      account.usage?.stats_status === "error"
        ? null
        : (account.usage?.today ?? read.value.today),
    stats_status:
      read.value.stats_status === "error"
        ? "error"
        : (account.usage?.stats_status ?? read.value.stats_status),
  };
}
/** The usage shown outside the cell of an account without a parent. */
export const latestUsageOf = (account: Account, connectionKey: string) =>
  shownUsage(
    account,
    usageIdentity(connectionKey, account),
    usageReads.get(account.id),
  );

/** Past its reset time, so what was read before says nothing about the period now running. */
export const hasReset = (w: UsageWindow, now: number) =>
  !!w.reset_at && Date.parse(w.reset_at) <= now;
/** Shown instead of 历史 for a reading the server calls stale. */
export function readingAge(
  observedAt: string | null | undefined,
  now: number,
): string {
  const observed = Date.parse(observedAt ?? "");
  if (!Number.isFinite(observed)) return "历史";
  const minutes = Math.max(1, Math.floor((now - observed) / 60_000));
  if (minutes < 60) return `${minutes} 分钟前`;
  if (minutes < 1440) return `${Math.floor(minutes / 60)} 小时前`;
  return `${Math.floor(minutes / 1440)} 天前`;
}
function windowStatus(w: UsageWindow, now: number): string {
  if (w.status === "error") return "异常";
  if (hasReset(w, now)) return "";
  return {
    known: "",
    unknown: "未知",
    stale: readingAge(w.observed_at, now),
  }[w.status];
}
const percentText = (percent: number) =>
  percent > 999 ? ">999%" : `${Math.round(percent)}%`;
export function windowTitle(w: UsageWindow, now: number): string {
  const reset = hasReset(w, now);
  return [
    reset && "已重置",
    windowStatus(w, now),
    `采集 ${fullTime(w.observed_at)}`,
    reset && w.used_percent != null && `原用量 ${percentText(w.used_percent)}`,
    w.reset_at && `重置 ${fullTime(w.reset_at)}`,
    w.key === "grok_24h" &&
      w.limit &&
      `24h Token 上限 ${compactNumber(w.limit)}`,
  ]
    .filter(Boolean)
    .join(" · ");
}

function compactNumber(value: number): string {
  if (value >= 1e9) return `${(value / 1e9).toFixed(1).replace(/\.0$/, "")}B`;
  if (value >= 1e6) return `${(value / 1e6).toFixed(1).replace(/\.0$/, "")}M`;
  if (value >= 1e3) return `${(value / 1e3).toFixed(1).replace(/\.0$/, "")}K`;
  return String(value);
}
export function usageColor(value: number): string {
  return value >= 90 ? "red" : value >= 75 ? "amber" : "green";
}
function Stats({
  stats,
  estimated,
}: {
  stats: UsageStats;
  estimated?: number | null;
}) {
  return (
    <div className="usage-stats">
      <span title="请求数">{compactNumber(stats.requests)} req</span>
      <span title="Token（含缓存）">{compactNumber(stats.tokens)}</span>
      <span title="账号费用">A ${stats.cost.toFixed(2)}</span>
      <span title="用户费用">U ${stats.user_cost.toFixed(2)}</span>
      {estimated != null && <span>预计总费用 ${estimated.toFixed(2)}</span>}
    </div>
  );
}
const labels: Record<UsageAction, string> = {
  query_usage: "查询",
  query_reset_credits: "次数",
  reset_quota: "重置",
  probe_quota: "探测",
};
export default function UsageCell({
  account,
  parentAccount,
  online,
  refresh,
  report,
  active = true,
  connectionKey = "",
  keyQuotaFastRead,
}: {
  account: Account;
  parentAccount?: Account;
  online: boolean;
  refresh: () => Promise<unknown>;
  report: (message: unknown) => void;
  active?: boolean;
  connectionKey?: string;
  keyQuotaFastRead?: boolean;
}) {
  useEveryMinute();
  const now = Date.now();
  const quotaSettings = useKeyQuotaSettings();
  const [quotaDialog, setQuotaDialog] = useState(false),
    [quotaBusy, setQuotaBusy] = useState(false);
  const [busy, setBusy] = useState<UsageAction | null>(null);
  const running = useRef(false);
  const [confirm, setConfirm] = useState<{ action: UsageAction } | null>(null);
  const [native, setNative] = useState<Omit<UsageRead, "at"> | null>(
    () => usageReads.get(account.id) ?? null,
  );
  // The last attempt while this cell stays on screen, failed ones included.
  const lastRead = useRef({ identity: "", at: 0 });
  const request = useRef(0);
  const parent =
    account.type === "apikey" && account.parent_account_id
      ? parentAccount
      : undefined;
  const identity = usageIdentity(connectionKey, account, parent);
  const usage = shownUsage(account, identity, native);
  const latestUsage = useRef(usage);
  latestUsage.current = usage;
  const acceptNative = (value: UsageSummary, read = true) =>
    setNative((previous) => {
      if (
        previous?.identity === identity &&
        (value.status === "error" || value.status === "authorization_required")
      ) {
        value = {
          ...value,
          windows: value.windows.some((w) => w.source !== "configured_quota")
            ? value.windows
            : [
                ...value.windows,
                ...previous.value.windows
                  .filter((w) => w.source !== "configured_quota")
                  .map((w) => ({ ...w, status: "error" as const })),
              ],
          balances: value.balances?.length
            ? value.balances
            : previous.value.balances?.map((b) => ({
                ...b,
                status: "error" as const,
              })),
        };
      }
      latestUsage.current = value;
      if (read) usageReads.set(account.id, { identity, at: Date.now(), value });
      return { identity, value };
    });
  useEffect(
    () => () => {
      request.current = request.current + 1;
      lastRead.current = { identity: "", at: 0 };
    },
    [identity, online, active],
  );
  useEffect(
    () =>
      subscribeUsageRefresh(account.id, (scope, value) => {
        if (scope !== connectionKey) return;
        // Someone may have queried this Key again after the batch was through
        // with it.
        const shown = latestUsage.current?.key_quota?.checked_at ?? 0;
        if ((value.key_quota?.checked_at ?? shown) < shown) return;
        request.current = request.current + 1;
        lastRead.current = { identity, at: Date.now() };
        applyObservedUsage(value);
      }),
    [identity, connectionKey, account.id],
  );
  useEffect(() => {
    if (
      account.type === "apikey" ||
      !online ||
      !active ||
      !account.usage?.native_read ||
      running.current
    )
      return;
    if (
      [lastRead.current, usageReads.get(account.id)].some(
        (read) =>
          read?.identity === identity && Date.now() - read.at < usageFreshMs,
      )
    )
      return;
    lastRead.current = { identity, at: Date.now() };
    const token = ++request.current;
    void readNativeUsage(identity, account.id, () => request.current === token)
      .then((value) => {
        if (request.current === token) applyObservedUsage(value);
      })
      .catch((error: unknown) => {
        if (request.current !== token) return;
        // Cut off by going to the background; the return reads again.
        if (ignoredFailure(error)) return;
        applyObservedUsage(
          {
            ...account.usage!,
            status: "error",
            message: "用量读取失败，请重新查询",
            windows: account.usage!.windows.map((w) =>
              w.source === "configured_quota" ? w : { ...w, status: "error" },
            ),
          },
          false,
        );
      });
  }, [identity, account.usage, account.id, account.type, online, active]);
  const applyObservedUsage = useEffectEvent(acceptNative);
  useEffect(() => {
    if (
      account.type !== "apikey" ||
      !account.usage?.native_read ||
      !online ||
      !active ||
      !quotaSettings.visible ||
      !quotaSettings.ready ||
      quotaSettings.seconds === 0
    )
      return;
    let alive = true,
      timer: ReturnType<typeof setTimeout>;
    const interval = quotaSettings.seconds;
    const tick = async () => {
      const quota = latestUsage.current?.key_quota;
      const next = Math.max(
        quota?.checked_at ? quota.checked_at + interval : 0,
        quota?.retry_at ?? 0,
      );
      if (next > Date.now() / 1000 || running.current) {
        timer = setTimeout(
          () => void tick(),
          Math.min(
            2_147_483_647,
            Math.max(1000, (next - Date.now() / 1000) * 1000),
          ),
        );
        return;
      }
      const token = ++request.current;
      setQuotaBusy(true);
      try {
        const value = await readNativeUsage(
          identity,
          account.id,
          () => alive && request.current === token,
        );
        if (alive && request.current === token) applyObservedUsage(value);
      } catch {
        if (alive && request.current === token && latestUsage.current) {
          const previous = latestUsage.current;
          applyObservedUsage(
            {
              ...previous,
              key_quota: {
                plans: [],
                subscriptions: [],
                source: null,
                success_at: null,
                retry_at: null,
                next_refresh_at: null,
                key_status: null,
                expires_at: null,
                expires_at_unix: null,
                today: null,
                total_usage: null,
                ...previous.key_quota,
                state: "error",
                stale: !!previous.key_quota?.success_at,
                error: "余额读取失败，请重新查询",
                checked_at: Date.now() / 1000,
              },
            },
            false,
          );
        }
      } finally {
        if (alive) {
          setQuotaBusy(false);
          const q = latestUsage.current?.key_quota;
          timer = setTimeout(
            () => void tick(),
            Math.min(
              2_147_483_647,
              Math.max(
                1000,
                (Math.max(
                  q?.checked_at
                    ? q.checked_at + interval
                    : Date.now() / 1000 + interval,
                  q?.retry_at ?? 0,
                ) -
                  Date.now() / 1000) *
                  1000,
              ),
            ),
          );
        }
      }
    };
    void tick();
    return () => {
      alive = false;
      clearTimeout(timer);
      request.current = request.current + 1;
      setQuotaBusy(false);
    };
  }, [
    identity,
    account.id,
    account.type,
    account.usage?.native_read,
    online,
    active,
    quotaSettings.visible,
    quotaSettings.ready,
    quotaSettings.seconds,
    quotaSettings.revision,
  ]);
  const windows = usage?.windows ?? [];
  async function run(action: UsageAction, confirmed = false) {
    if (running.current || !online) return;
    if (!confirmed && (action === "reset_quota" || action === "probe_quota")) {
      setConfirm({ action });
      return;
    }
    running.current = true;
    setBusy(action);
    setConfirm(null);
    try {
      const token = ++request.current;
      const result = await accountOperation<{
        message: string;
        account?: Account;
      }>(account, action === "reset_quota" ? "reset_quota" : "usage", {
        action,
        confirmed,
      });
      if (request.current !== token) return;
      if (account.type === "apikey" && action === "query_usage") {
        const useFastRead =
          keyQuotaFastRead ?? serverCapabilities().key_quota_fast_read;
        let usedFast = false;
        if (useFastRead) {
          try {
            const fast = await api<AccountKeyQuota>(
              "GET",
              `/accounts/${account.id}/key-quota`,
            );
            if (request.current !== token) return;
            const base =
              result.account?.usage ?? latestUsage.current ?? account.usage;
            if (base) {
              acceptNative({
                ...base,
                key_quota: fast.key_quota ?? undefined,
              });
              usedFast = true;
            }
          } catch (fastError) {
            const status = bridgeFailure(fastError)?.status;
            if (status !== 404 && status !== 405) {
              throw fastError;
            }
          }
        }
        if (!usedFast) {
          const value = await api<UsageSummary>(
            "GET",
            `/accounts/${account.id}/usage`,
          );
          if (request.current !== token) return;
          acceptNative(value);
        }
      } else if (result.account?.usage) acceptNative(result.account.usage);
      report(result.message);
    } catch (error) {
      report(error);
      // Refresh is read-only after an uncertain write; never retry the action.
      await refresh().catch(report);
    } finally {
      running.current = false;
      setBusy(null);
    }
  }
  return (
    <div className="usage-cell">
      {account.type === "apikey" && (
        <KeyQuotaView
          quota={usage?.key_quota}
          busy={busy !== null}
          autoBusy={quotaBusy}
          online={online}
          refresh={() => void run("query_usage")}
          settings={() => setQuotaDialog(true)}
        />
      )}
      {quotaDialog && (
        <KeyQuotaSettingsDialog
          account={account}
          online={online}
          close={() => setQuotaDialog(false)}
          saved={() => {
            request.current = request.current + 1;
            latestUsage.current = account.usage;
            usageReads.delete(account.id);
            setNative(null);
            void run("query_usage");
          }}
        />
      )}
      {usage?.stats_status === "error" && (
        <span className="usage-unknown">统计暂不可用，请重试</span>
      )}
      {usage?.stats_status !== "error" &&
        (usage?.branch === "apikey" || usage?.today) &&
        (usage.today ? (
          <Stats stats={usage.today} />
        ) : (
          <span className="usage-unknown">今日统计未知</span>
        ))}
      {windows.map((w) => {
        const reset = hasReset(w, now);
        const percent = reset ? null : w.used_percent;
        const status = windowStatus(w, now);
        return (
          <div
            className={`usage-window ${w.status}`}
            key={w.key}
            title={windowTitle(w, now)}
          >
            {w.stats && (w.stats.requests > 0 || w.stats.tokens > 0) && (
              <Stats stats={w.stats} estimated={w.estimated_total_cost} />
            )}
            <div className="usage-progress">
              <span
                className={`usage-badge ${w.color ?? (w.label === "7d" ? "emerald" : "indigo")}`}
              >
                {w.label}
                {w.estimated && "（估算）"}
              </span>
              <div
                className="usage-track"
                role="progressbar"
                aria-label={`${w.label}用量`}
                aria-valuenow={percent ?? undefined}
                aria-valuemin={0}
                aria-valuemax={Math.max(100, percent ?? 100)}
              >
                {percent != null && (
                  <i
                    className={usageColor(percent)}
                    style={{ width: `${Math.min(100, percent)}%` }}
                  />
                )}
              </div>
              <span
                className={`usage-percent ${percent != null && percent >= 90 ? "red" : ""}`}
              >
                {reset
                  ? "已重置"
                  : percent == null
                    ? "—"
                    : percentText(percent)}
              </span>
              {w.reset_at && <time>{fullTime(w.reset_at)}</time>}
              {status && <span className="usage-state">{status}</span>}
            </div>
          </div>
        );
      })}
      {(usage?.prepaid_balance ?? 0) > 0 && (
        <span className="usage-prepaid">
          预付 ${usage!.prepaid_balance!.toFixed(2)}
        </span>
      )}
      {(usage?.monthly_limit ?? 0) > 0 && (
        <span className="usage-money">
          已用{" "}
          {usage?.monthly_used == null
            ? "未知"
            : `$${usage.monthly_used.toFixed(2)}`}{" "}
          / ${usage!.monthly_limit!.toFixed(2)}
        </span>
      )}
      {usage?.balances?.map((entry, i) => (
        <span
          className="usage-money"
          key={`${entry.currency}:${i}`}
          title={`采集 ${fullTime(entry.observed_at)}`}
        >
          余额 {entry.currency || "币种未提供"} {entry.balance.toFixed(2)}
          {entry.status &&
            entry.status !== "known" &&
            ` · ${{ stale: readingAge(entry.observed_at, now), error: "异常", unknown: "采集时间未知" }[entry.status]}`}
        </span>
      ))}
      {usage?.message && (
        <span
          className="usage-unknown"
          role={usage.status === "error" ? "status" : undefined}
        >
          {usage.message}
        </span>
      )}
      {!windows.length &&
        !usage?.message &&
        !usage?.today &&
        !usage?.balances?.length &&
        usage?.branch !== "apikey" &&
        !usage?.prepaid_balance && <span className="usage-unknown">未知</span>}
      {!!usage?.actions.length && (
        <div className="usage-actions">
          {usage.actions
            .filter(
              (action) => account.type !== "apikey" || action !== "query_usage",
            )
            .map((action) => (
              <button
                key={action}
                className={`usage-action ${action}`}
                disabled={
                  !online ||
                  busy !== null ||
                  // The reset is sent with the version of the snapshot, so that
                  // has to know about the credit too.
                  (action === "reset_quota" &&
                    !(
                      usage.reset_credits?.available &&
                      account.usage?.reset_credits?.available
                    ))
                }
                onClick={() => void run(action)}
              >
                {busy === action ? (
                  <LoaderCircle className="spin" size={11} />
                ) : action === "reset_quota" ? (
                  <RotateCw size={11} />
                ) : (
                  <RefreshCw size={11} />
                )}
                {labels[action]}
                {action === "query_reset_credits"
                  ? ` ${usage.reset_credits?.available ?? "—"}`
                  : ""}
              </button>
            ))}
        </div>
      )}
      {!!usage?.reset_credits?.expires_at.length && (
        <div
          className="usage-expiry"
          title={`次数采集 ${fullTime(usage.reset_credits.observed_at)}`}
        >
          {usage.reset_credits.expires_at.map((at) => (
            <span key={at}>到期 {fullTime(at)}</span>
          ))}
        </div>
      )}
      {account.recovery_monitor &&
        !["cancelled", "recovered"].includes(account.recovery_monitor.status) &&
        (!account.auto_reset_credit || !!account.auto_reset_credit.outcome) && (
          <details className="auto-reset-status">
            <summary>{account.recovery_monitor.label}</summary>
            {account.recovery_monitor.attempt_count != null && (
              <span>已尝试 {account.recovery_monitor.attempt_count} 次</span>
            )}
            {account.recovery_monitor.next_at && (
              <time>下次 {fullTime(account.recovery_monitor.next_at)}</time>
            )}
          </details>
        )}
      {account.auto_reset_credit &&
        (!["manual", "recovered", "closed"].includes(
          account.auto_reset_credit.stage,
        ) ||
          !!account.auto_reset_credit.outcome) && (
          <details className="auto-reset-status">
            <summary>
              {account.auto_reset_credit.outcome
                ? "最近用卡结果"
                : account.auto_reset_credit.label}
            </summary>
            {account.auto_reset_credit.outcome && (
              <span>{account.auto_reset_credit.label}</span>
            )}
            {!account.auto_reset_credit.outcome &&
              (account.auto_reset_credit.verification_deadline_at ||
                account.auto_reset_credit.consume_deadline_at) && (
                <time>
                  截止{" "}
                  {fullTime(
                    account.auto_reset_credit.verification_deadline_at ||
                      account.auto_reset_credit.consume_deadline_at ||
                      "",
                  )}
                </time>
              )}
            {account.auto_reset_credit.notification_status && (
              <span>
                {{
                  pending: "结果通知待发送",
                  delivered: "结果通知已发送",
                  failed: "通知发送失败",
                  suppressed: "Bark 已关闭",
                }[account.auto_reset_credit.notification_status] || ""}
              </span>
            )}
            {account.auto_reset_credit.evidence_source && (
              <span>
                依据：
                {account.auto_reset_credit.evidence_source ===
                "account_rate_limit"
                  ? "账号限流状态"
                  : "上游 429 记录"}
              </span>
            )}
            {account.auto_reset_credit.error && (
              <span role="status">{account.auto_reset_credit.error}</span>
            )}
            {account.auto_reset_credit.next_at && (
              <time>下次 {fullTime(account.auto_reset_credit.next_at)}</time>
            )}
            {account.auto_reset_credit.attempt_at && (
              <time>用卡 {fullTime(account.auto_reset_credit.attempt_at)}</time>
            )}
            {account.auto_reset_credit.test_completed_at && (
              <time>
                测活 {fullTime(account.auto_reset_credit.test_completed_at)}
              </time>
            )}
          </details>
        )}
      {confirm &&
        createPortal(
          <Sheet
            role="alertdialog"
            label={
              confirm.action === "reset_quota"
                ? "确认额度重置"
                : "确认 Grok 探测"
            }
            backdropClassName="modal-backdrop modal-backdrop--center"
            className="modal"
            onEscape={() => setConfirm(null)}
            onBack={() => setConfirm(null)}
            onBackdrop={() => setConfirm(null)}
          >
            <h2>
              {confirm.action === "reset_quota"
                ? "确认额度重置？"
                : "确认 Grok 探测？"}
            </h2>
            <p>
              {confirm.action === "reset_quota"
                ? `「${account.name}」将消耗一次重置次数，并执行 Sub2API 的额度重置。`
                : `「${account.name}」的探测可能发送模型请求并产生用量。`}
            </p>
            <footer>
              <button autoFocus onClick={() => setConfirm(null)}>
                取消
              </button>
              <button
                className="primary"
                disabled={!online}
                onClick={() => void run(confirm.action, true)}
              >
                确认{labels[confirm.action]}
              </button>
            </footer>
          </Sheet>,
          document.body,
        )}
    </div>
  );
}
