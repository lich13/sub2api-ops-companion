import { ChevronDown } from "lucide-react";
import { useMemo, useState } from "react";
import { billedMoney, consumption, date } from "../format";
import type { ManualBilling } from "../manualBilling";
import type { LocalUnmatched, ManualBasis, ManualSummary } from "../types";
import { FormError } from "../ui";

const PAGE = 50;
export const RATE_ERROR = "倍率须为非负数，最多六位小数";

/** 人工补计：账单来源、各账号倍率，以及要纳入补计的歧义请求。 */
export function ManualBillingEditor({
  manual,
  accounts,
  summary,
  ambiguous,
  disabled,
  changed,
  onSourceChange,
}: {
  manual: ManualBilling;
  accounts: { account_id: number; name: string }[];
  summary?: ManualSummary;
  ambiguous: LocalUnmatched[];
  disabled: boolean;
  /** Anything the preview depends on was edited. */
  changed: () => void;
  onSourceChange: () => void;
}) {
  const summaries = useMemo(
    () => new Map((summary?.accounts || []).map((s) => [s.account_id, s])),
    [summary],
  );
  const usageIds = useMemo(() => {
    const map = new Map<number, number[]>();
    for (const { account_id, usage_id } of ambiguous) {
      const list = map.get(account_id);
      if (list) list.push(usage_id);
      else map.set(account_id, [usage_id]);
    }
    return map;
  }, [ambiguous]);
  return (
    <div className="manual-billing">
      <label className="settlement-field">
        <span>账单来源</span>
        <select
          disabled={disabled}
          value={manual.source}
          onChange={(e) => {
            manual.sourceChange(e.target.value as ManualBasis["source"]);
            onSourceChange();
            changed();
          }}
        >
          <option value="upstream">使用上游账单</option>
          <option value="local_only">仅用本地记录</option>
        </select>
      </label>
      {accounts.map(({ account_id, name }) => {
        const counted = summaries.get(account_id);
        return (
          <div className="manual-rate" key={account_id}>
            <label>
              <span>{name}</span>
              <input
                aria-label={`${name} 补计倍率`}
                disabled={disabled}
                inputMode="decimal"
                autoComplete="off"
                placeholder="不补计"
                value={manual.rates[account_id] || ""}
                onChange={(e) => {
                  manual.rateChange(
                    account_id,
                    e.target.value,
                    ambiguous.length
                      ? usageIds.get(account_id) || []
                      : undefined,
                  );
                  changed();
                }}
              />
            </label>
            {counted && (
              <small>
                {counted.request_count} 条 · 原始消费{" "}
                {consumption(counted.local_amount)} · 补计{" "}
                {billedMoney(counted.amount)} · 排除 {counted.excluded_count} 条
              </small>
            )}
          </div>
        );
      })}
      <FormError error={manual.valid ? "" : RATE_ERROR} />
      {ambiguous.length > 0 && (
        <AmbiguousRequests
          manual={manual}
          accounts={accounts}
          requests={ambiguous}
          disabled={disabled}
          changed={changed}
        />
      )}
    </div>
  );
}

function AmbiguousRequests({
  manual,
  accounts,
  requests,
  disabled,
  changed,
}: {
  manual: ManualBilling;
  accounts: { account_id: number; name: string }[];
  requests: LocalUnmatched[];
  disabled: boolean;
  changed: () => void;
}) {
  // A large bill can have tens of thousands of these: draw a page at a time, and start over for a new list.
  const [shown, setShown] = useState({ requests, limit: PAGE });
  const limit = shown.requests === requests ? shown.limit : PAGE;
  const selected = useMemo(() => new Set(manual.selected), [manual.selected]);
  const names = useMemo(
    () => new Map(accounts.map((a) => [a.account_id, a.name])),
    [accounts],
  );
  const { rates } = manual;
  const selectable = useMemo(
    () =>
      requests
        .filter((r) => rates[r.account_id]?.trim())
        .map((r) => r.usage_id),
    [requests, rates],
  );
  const allSelected =
    selectable.length > 0 && selectable.every((id) => selected.has(id));
  return (
    <details className="manual-ambiguous">
      <summary>
        <span>
          <strong>歧义请求 · {requests.length} 条</strong>
          <small>勾选需纳入补计的请求，已选 {manual.selected.length} 条</small>
        </span>
        <ChevronDown size={18} />
      </summary>
      <div className="settlement-actions">
        <button
          type="button"
          disabled={disabled || !selectable.length || allSelected}
          onClick={() => {
            manual.setSelectedIds([...manual.selected, ...selectable]);
            changed();
          }}
        >
          全选
        </button>
        <button
          type="button"
          disabled={disabled || !manual.selected.length}
          onClick={() => {
            manual.setSelectedIds([]);
            changed();
          }}
        >
          清空
        </button>
      </div>
      {requests.slice(0, limit).map((r) => (
        <label className="settle-check manual-request" key={r.usage_id}>
          <input
            type="checkbox"
            aria-label={`补计请求 ${r.usage_id}`}
            disabled={disabled || !rates[r.account_id]?.trim()}
            checked={selected.has(r.usage_id)}
            onChange={(e) => {
              manual.select(r.usage_id, e.target.checked);
              changed();
            }}
          />
          <span>
            {names.get(r.account_id) ?? `账号 #${r.account_id}`}
            <small>
              {date(r.created_at)} · {r.model || "模型未记录"}
            </small>
            <small>原始消费 {consumption(r.local_amount)} · 匹配歧义</small>
          </span>
        </label>
      ))}
      {limit < requests.length && (
        <button
          type="button"
          onClick={() => setShown({ requests, limit: limit + PAGE })}
        >
          显示更多（还有 {requests.length - limit} 条）
        </button>
      )}
    </details>
  );
}
