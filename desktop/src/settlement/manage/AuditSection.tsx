import { ChevronDown } from "lucide-react";
import { useEffect, useMemo, useRef, useState } from "react";
import { errorMessage } from "../../bridgeError";
import { useCursorFeed } from "../../useCursorFeed";
import { api, auditExportPath, withQuery } from "../api";
import { useSettlement } from "../context";
import { exportCsv } from "../files";
import { date, fromInput, money } from "../format";
import { auditActionNames, auditFilterActions, labelOf } from "../labels";
import type { Audit, AuditPage } from "../types";
import { Empty, FormError, Loading } from "../ui";
import "./manage.css";

/** `/audit` parameters of the filter; null while a time is unreadable or the range is empty. */
function auditFilters(action: string, from: string, to: string) {
  try {
    if (from && to && from >= to) return null;
    return {
      action,
      from: from && fromInput(from),
      to: to && fromInput(to),
    };
  } catch {
    return null;
  }
}

/** 管理 › 操作记录：自行分页读取 `/audit`，并可导出 CSV。 */
export function AuditSection() {
  const { enabled, reloadCount, notify } = useSettlement();
  const [action, setAction] = useState("");
  const [from, setFrom] = useState("");
  const [to, setTo] = useState("");
  const filters = useMemo(
    () => auditFilters(action, from, to),
    [action, from, to],
  );
  const feed = useCursorFeed<Audit, number>({
    active: !!filters,
    online: enabled,
    // The page mounts anew for every connection.
    connectionKey: "settlement-audit",
    scopeKey: JSON.stringify(filters),
    path: (before) => withQuery("/audit", { ...filters, before }),
    keyOf: (item) => item.id,
    read: async (path) => {
      const page = await api<AuditPage>(path);
      return { items: page.items, next_cursor: page.next_before };
    },
  });
  // A failed read of older rows is reported below the list, beside its button.
  const [older, setOlder] = useState(false);
  const errorBelow = older && feed.items.length > 0;
  const { refresh } = feed;
  const seenReload = useRef(reloadCount);
  useEffect(() => {
    if (seenReload.current === reloadCount) return;
    seenReload.current = reloadCount;
    setOlder(false);
    void refresh();
  }, [reloadCount, refresh]);

  const [exporting, setExporting] = useState(false);
  const [exportError, setExportError] = useState("");
  const mounted = useRef(false);
  useEffect(() => {
    mounted.current = true;
    return () => {
      mounted.current = false;
    };
  }, []);
  async function download() {
    if (!filters) return;
    setExporting(true);
    setExportError("");
    try {
      if (await exportCsv(auditExportPath(filters), () => mounted.current))
        notify("操作记录已导出");
    } catch (e) {
      setExportError(errorMessage(e));
    } finally {
      setExporting(false);
    }
  }

  return (
    <>
      <div className="manage-filters">
        <select
          aria-label="操作"
          value={action}
          onChange={(e) => setAction(e.target.value)}
        >
          <option value="">全部操作</option>
          {auditFilterActions.map(([key, text]) => (
            <option key={key} value={key}>
              {text}
            </option>
          ))}
        </select>
        <button
          type="button"
          disabled={!enabled || exporting || !filters}
          onClick={() => void download()}
        >
          {exporting ? "导出中…" : "导出 CSV"}
        </button>
        <label className="settlement-field">
          <span>开始时间</span>
          <input
            type="datetime-local"
            value={from}
            onChange={(e) => setFrom(e.target.value)}
          />
        </label>
        <label className="settlement-field">
          <span>结束时间</span>
          <input
            type="datetime-local"
            value={to}
            onChange={(e) => setTo(e.target.value)}
          />
        </label>
      </div>
      <FormError error={exportError} />
      {!filters && <FormError error="请检查起止时间" />}
      {!errorBelow && (
        <FormError error={feed.error} retry={() => void feed.refresh()} />
      )}
      {feed.items.length > 0 ? (
        <section className="manage-list" aria-label="操作记录">
          {feed.items.map((a) => (
            <AuditRow item={a} key={a.id} />
          ))}
        </section>
      ) : feed.loading ? (
        <Loading />
      ) : (
        enabled && filters && !feed.error && <Empty text="暂无操作记录" />
      )}
      {errorBelow && <FormError error={feed.error} />}
      {feed.cursor !== null && (
        <button
          type="button"
          disabled={!enabled || feed.loading}
          onClick={() => {
            setOlder(true);
            void feed.loadMore();
          }}
        >
          {feed.loading ? "正在读取…" : "加载更多"}
        </button>
      )}
    </>
  );
}

function AuditRow({ item: a }: { item: Audit }) {
  const before = a.payload.before?.cost_fen;
  const after = a.payload.after?.cost_fen;
  return (
    <article className="manage-row">
      <header>
        <div className="manage-title">
          <strong>{labelOf(auditActionNames, a.action)}</strong>
          <small>
            {a.actor_name}
            {a.payload?.via === "app" && " · 经 App"} ·{" "}
            <time>{date(a.created_at)}</time>
          </small>
        </div>
      </header>
      {a.action === "edit_cycle" &&
        typeof before === "number" &&
        typeof after === "number" && (
          <b>
            {money(before)} → {money(after)}
          </b>
        )}
      <details className="manage-payload">
        <summary>
          记录内容
          <ChevronDown size={16} />
        </summary>
        <pre>{JSON.stringify(a.payload, null, 2)}</pre>
      </details>
    </article>
  );
}
