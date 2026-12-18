import { useEffect, useRef, useState } from "react";
import { ChevronDown } from "./Icons";
import { Empty, FormError, SkeletonList } from "./ui";
import { Select } from "./Modal";
import { api, downloadCsv, errorMessage, isAbortError } from "./api";
import { date, fromInput, money, ratio } from "./format";
import type { UpstreamSource } from "./types";

const activeActions: [string, string][] = [
  ["add_vendor_members", "追加账号组成员"],
  ["renew_vendor", "整组续费"],
  ["save_vendor", "保存账号组默认设置"],
  ["archive_vendor", "归档账号组"],
  ["save_vendor_period", "保存账号组整组配置"],
  ["confirm_vendor_start", "确认账号组起点"],
  ["confirm_vendor_bill", "确认账号组账单依据"],
  ["settle_vendor", "账号组整组出单"],
  ["void_vendor", "账号组整组作废"],
  ["create_cycle", "创建周期"],
  ["edit_cycle", "修改成本与周期"],
  ["confirm_cycle_start", "确认周期起点"],
  ["mark_free", "标记免费"],
  ["upgrade_paid", "升级付费"],
  ["settle", "结算出单"],
  ["create_expense", "新增固定费用"],
  ["edit_expense", "修改固定费用"],
  ["settle_expense", "固定费用出单"],
  ["void_expense", "作废固定费用结算"],
  ["import_bill", "确认上游账单"],
  ["confirm_manual_basis", "确认补计依据"],
  ["bill_allocation", "确认账单分摊方式"],
  ["request_account_deletion", "结算后删除账号"],
  ["retry_account_deletion", "重试删除账号"],
  ["cancel_account_deletion", "取消删除账号"],
  ["account_deletion_done", "账号已删除"],
  ["account_deletion_failed", "账号删除未完成"],
  ["account_deletion_verify", "账号删除待核验"],
  ["mark_paid", "管理员标记结清"],
  ["netting_payment", "对冲结清"],
  ["void", "作废结算"],
];
const actions: Record<string, string> = {
  ...Object.fromEntries(activeActions),
  reset_estimated: "撤销旧待确认成本配置",
  confirm_local_billing: "确认本地计费依据",
  merge: "合并订单",
  submit: "付款方结清",
  confirm: "管理员标记结清",
  reject: "退回付款",
  split: "拆分订单",
};
type AuditPayload = {
  before?: { cost_fen?: number };
  after?: { cost_fen?: number };
  [key: string]: unknown;
};
type Audit = {
  id: number;
  actor_name: string;
  action: string;
  entity_id: number;
  created_at: string;
  payload: AuditPayload;
};
type AuditPage = { items: Audit[]; next_before: number | null };
type Status = {
  last_sync: string | null;
  sync_error: string | null;
  accounts: { checked_at: string | null; error: string | null };
  pending_deletions: number;
  checkpoint: null | {
    mode: string;
    watermark: number;
    last_reconciled: string;
  };
  upstream_sources?: UpstreamSource[];
};
const upstreamKinds: Record<string, string> = {
  new_api: "new-api · 上游实扣",
  sub2api_rate: "Sub2API · 倍率估算",
};

function UpstreamSources({ sources }: { sources: UpstreamSource[] }) {
  return (
    <div className="upstream-sources" aria-label="上游来源">
      {sources.map((s) => (
        <div key={s.account_id}>
          <strong>
            账号 #{s.account_id} · {upstreamKinds[s.kind] ?? s.kind}
          </strong>
          <span>
            覆盖{" "}
            <b>
              {s.covered_from
                ? `${date(s.covered_from)} — ${s.covered_until ? date(s.covered_until) : "—"}`
                : "尚未覆盖"}
            </b>
          </span>
          <span>
            最后成功{" "}
            <b>{s.last_success_at ? date(s.last_success_at) : "尚未成功"}</b>
          </span>
          {s.kind === "sub2api_rate" ? (
            <span>
              最新倍率{" "}
              <b>{s.latest_rate != null ? ratio(s.latest_rate) : "—"}</b>
            </span>
          ) : (
            <span>
              最新记录{" "}
              <b>{s.latest_record_at ? date(s.latest_record_at) : "—"}</b>
            </span>
          )}
          {s.last_error_code && (
            <span className="is-warning">
              错误 <b>{s.last_error_code}</b>
              {s.last_attempt_at && `（最后尝试 ${date(s.last_attempt_at)}）`}
            </span>
          )}
        </div>
      ))}
    </div>
  );
}

export function OperationStatus() {
  const [status, setStatus] = useState<Status | null>(null);
  const [error, setError] = useState("");
  const inFlight = useRef(false);
  useEffect(() => {
    let active = true;
    const controller = new AbortController();
    async function load() {
      if (document.visibilityState === "hidden" || inFlight.current) return;
      inFlight.current = true;
      try {
        const value = await api<Status>(
          "/operations/status",
          "GET",
          undefined,
          controller.signal,
        );
        if (active) {
          setStatus((prev) =>
            prev && JSON.stringify(prev) === JSON.stringify(value)
              ? prev
              : value,
          );
          setError("");
        }
      } catch (e) {
        if (isAbortError(e)) return;
        if (active) setError(errorMessage(e));
      } finally {
        inFlight.current = false;
      }
    }
    void load();
    const timer = setInterval(() => void load(), 15_000);
    document.addEventListener("visibilitychange", load);
    return () => {
      active = false;
      controller.abort();
      clearInterval(timer);
      document.removeEventListener("visibilitychange", load);
    };
  }, []);
  const alerts = [
    ...new Set(
      [error, status?.sync_error, status?.accounts?.error].filter(
        (msg): msg is string => !!msg,
      ),
    ),
  ];
  return (
    <section className="operation-status" aria-label="同步状态">
      <div>
        <span>消费同步</span>
        <b>
          {status?.sync_error
            ? "同步异常"
            : status?.last_sync
              ? date(status.last_sync)
              : "尚未同步"}
        </b>
      </div>
      <div>
        <span>账号核对</span>
        <b>
          {status?.accounts?.error
            ? "核对异常"
            : status?.accounts?.checked_at
              ? date(status.accounts.checked_at)
              : "尚未核对"}
        </b>
      </div>
      <div>
        <span>待处理删除</span>
        <b>{status?.pending_deletions ?? "—"}</b>
      </div>
      {status?.checkpoint && (
        <div>
          <span>全量对账</span>
          <b>{date(status.checkpoint.last_reconciled)}</b>
        </div>
      )}
      {!!status?.upstream_sources?.length && (
        <UpstreamSources sources={status.upstream_sources} />
      )}
      {alerts.map((msg) => (
        <FormError key={msg} error={msg} />
      ))}
    </section>
  );
}

export function AuditLog() {
  const [action, setAction] = useState("");
  const [from, setFrom] = useState("");
  const [to, setTo] = useState("");
  const [page, setPage] = useState<AuditPage>({ items: [], next_before: null });
  const [loaded, setLoaded] = useState(false);
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
  const busyRef = useRef(false);
  const generation = useRef(0);
  const query = new URLSearchParams();
  if (action) query.set("action", action);
  let invalid = false;
  try {
    if (from) query.set("from", fromInput(from));
    if (to) query.set("to", fromInput(to));
    if (from && to && from >= to) invalid = true;
  } catch {
    invalid = true;
  }
  const search = query.toString();

  async function load(before?: number, signal?: AbortSignal) {
    if (before && busyRef.current) return;
    const ticket = ++generation.current;
    busyRef.current = true;
    setBusy(true);
    setError("");
    try {
      const params = new URLSearchParams(search);
      if (before) params.set("before", String(before));
      const qs = params.toString();
      const value = await api<AuditPage>(
        qs ? `/audit?${qs}` : "/audit",
        "GET",
        undefined,
        signal,
      );
      if (ticket === generation.current) {
        setPage((old) =>
          before ? { ...value, items: [...old.items, ...value.items] } : value,
        );
        setLoaded(true);
      }
    } catch (e) {
      if (isAbortError(e)) return;
      if (ticket === generation.current) setError(errorMessage(e));
    } finally {
      if (ticket === generation.current) {
        busyRef.current = false;
        setBusy(false);
      }
    }
  }

  useEffect(() => {
    setPage({ items: [], next_before: null });
    setLoaded(false);
    if (invalid) {
      setError("请检查起止时间");
      busyRef.current = false;
      setBusy(false);
      return;
    }
    const controller = new AbortController();
    void load(undefined, controller.signal);
    return () => {
      generation.current++;
      controller.abort();
    };
  }, [search, invalid]);

  async function download() {
    if (busyRef.current) return;
    busyRef.current = true;
    setBusy(true);
    setError("");
    try {
      await downloadCsv(
        search ? `/audit.csv?${search}` : "/audit.csv",
        "settlement-audit.csv",
      );
    } catch (e) {
      setError(errorMessage(e));
    } finally {
      busyRef.current = false;
      setBusy(false);
    }
  }

  return (
    <section aria-label="操作记录">
      <div className="audit-filters">
        <label>
          操作
          <Select value={action} onChange={(e) => setAction(e.target.value)}>
            <option value="">全部操作</option>
            {activeActions.map(([key, label]) => (
              <option key={key} value={key}>
                {label}
              </option>
            ))}
          </Select>
        </label>
        <label>
          开始时间
          <input
            type="datetime-local"
            value={from}
            onChange={(e) => setFrom(e.target.value)}
          />
        </label>
        <label>
          结束时间
          <input
            type="datetime-local"
            value={to}
            onChange={(e) => setTo(e.target.value)}
          />
        </label>
        <button className="button" disabled={busy || invalid} onClick={download}>
          导出 CSV
        </button>
      </div>
      <FormError error={error} />
      {busy && !loaded && !page.items.length ? (
        <SkeletonList rows={4} />
      ) : (
        !!page.items.length && (
          <div className="audit-list">
            {page.items.map((a) => (
              <div key={a.id}>
                <div>
                  <strong>{actions[a.action] || a.action}</strong>
                  <span>{a.actor_name}</span>
                  {a.action === "edit_cycle" &&
                    typeof a.payload.before?.cost_fen === "number" &&
                    typeof a.payload.after?.cost_fen === "number" && (
                      <b>
                        {money(a.payload.before.cost_fen)} →{" "}
                        {money(a.payload.after.cost_fen)}
                      </b>
                    )}
                  <details>
                    <summary>
                      记录内容
                      <ChevronDown size={16} />
                    </summary>
                    <pre>{JSON.stringify(a.payload, null, 2)}</pre>
                  </details>
                </div>
                <time>{date(a.created_at)}</time>
              </div>
            ))}
          </div>
        )
      )}
      {loaded && !page.items.length && !busy && !error && (
        <Empty text="暂无操作记录" />
      )}
      {page.next_before && (
        <button
          className="button audit-more"
          disabled={busy}
          onClick={() => void load(page.next_before!)}
        >
          加载更多
        </button>
      )}
      {busy && loaded && (
        <p className="muted" role="status">
          正在读取…
        </p>
      )}
    </section>
  );
}
