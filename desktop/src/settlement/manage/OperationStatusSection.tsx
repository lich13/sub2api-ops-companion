import { ChevronDown } from "lucide-react";
import { useEffect, useState } from "react";
import { errorMessage, ignoredFailure } from "../../bridgeError";
import { api } from "../api";
import { useSettlement } from "../context";
import { date, ratio } from "../format";
import { labelOf, upstreamDiscoveryNames, upstreamKindNames } from "../labels";
import type {
  OperationStatus,
  UpstreamCompanion,
  UpstreamSource,
} from "../types";
import { FormError, Loading } from "../ui";
import { StateBadge } from "./shared";
import {
  discoveryRound,
  sourceAuth,
  sourceCoverage,
  sourceInUse,
  upstreamError,
} from "./upstream";

const POLL_MS = 15_000;

/** 管理 › 运行状态：同步与核对状态、上游来源，自行读取 `/operations/status`。 */
export function OperationStatusSection() {
  const { enabled, reloadCount } = useSettlement();
  const [status, setStatus] = useState<OperationStatus | null>(null);
  const [error, setError] = useState("");
  const [attempt, setAttempt] = useState(0);
  useEffect(() => {
    if (!enabled) return;
    let active = true;
    let inFlight = false;
    async function load() {
      if (inFlight) return;
      inFlight = true;
      try {
        const value = await api<OperationStatus>("/operations/status");
        if (!active) return;
        setStatus(value);
        setError("");
      } catch (e) {
        if (active && !ignoredFailure(e)) setError(errorMessage(e));
      } finally {
        inFlight = false;
      }
    }
    void load();
    const timer = setInterval(() => void load(), POLL_MS);
    return () => {
      active = false;
      clearInterval(timer);
    };
  }, [enabled, reloadCount, attempt]);

  const failure = (
    <FormError
      error={error}
      retry={enabled ? () => setAttempt((n) => n + 1) : undefined}
    />
  );
  if (!status) return enabled && !error ? <Loading /> : failure;

  const { accounts, checkpoint } = status;
  // The two checks can fail for the same reason; it is said once.
  const alerts = new Set(
    [status.sync_error, accounts.error].filter((text) => !!text),
  );
  return (
    <>
      {failure}
      <section className="manage-list manage-panel" aria-label="同步状态">
        <dl className="manage-facts">
          <dt>消费同步</dt>
          <dd className={status.sync_error ? "bad" : undefined}>
            {status.sync_error
              ? "同步异常"
              : status.last_sync
                ? date(status.last_sync)
                : "尚未同步"}
          </dd>
          <dt>账号核对</dt>
          <dd className={accounts.error ? "bad" : undefined}>
            {accounts.error
              ? "核对异常"
              : accounts.checked_at
                ? date(accounts.checked_at)
                : "尚未核对"}
          </dd>
          <dt>待处理删除</dt>
          <dd>{status.pending_deletions}</dd>
          {checkpoint && (
            <>
              <dt>全量对账</dt>
              <dd>
                {checkpoint.last_reconciled
                  ? date(checkpoint.last_reconciled)
                  : "尚未对账"}
              </dd>
            </>
          )}
        </dl>
      </section>
      {[...alerts].map((text) => (
        <FormError error={text!} key={text} />
      ))}
      {status.upstream_sources && (
        <UpstreamSources
          sources={status.upstream_sources}
          companion={status.upstream_companion}
        />
      )}
    </>
  );
}

const sourceName = (s: UpstreamSource) =>
  s.account_name || `账号 #${s.account_id}`;

/** Read-only: the server discovers sources and their credentials by itself. */
function UpstreamSources({
  sources,
  companion,
}: {
  sources: UpstreamSource[];
  companion?: UpstreamCompanion | null;
}) {
  const used = sources.filter(sourceInUse);
  const idle = sources.filter((s) => !sourceInUse(s));
  return (
    <>
      <div className="manage-sources-heading">
        <h2>上游来源</h2>
        {companion && (
          <p
            className={`manage-note${companion.enabled && companion.last_error_code ? " warn" : ""}`}
          >
            {discoveryRound(companion)}
          </p>
        )}
      </div>
      {used.length > 0 ? (
        <section className="manage-list" aria-label="使用中的上游来源">
          {used.map((s) => (
            <SourceRow source={s} key={s.account_id} />
          ))}
        </section>
      ) : (
        <p className="manage-note">
          {sources.length ? "没有使用中的上游来源" : "尚未识别到上游来源"}
        </p>
      )}
      {idle.length > 0 && (
        <details className="manage-fold">
          <summary>
            未启用 · {idle.length} 个
            <ChevronDown size={16} />
          </summary>
          <div className="manage-list">
            {idle.map((s) => (
              <article className="manage-row" key={s.account_id}>
                <div className="manage-title">
                  <strong>{sourceName(s)}</strong>
                  <small>
                    {labelOf(upstreamDiscoveryNames, s.discovery)}
                    {s.discovery_error &&
                      ` · ${upstreamError(s.discovery_error)}`}
                  </small>
                </div>
              </article>
            ))}
          </div>
        </details>
      )}
    </>
  );
}

function SourceRow({ source: s }: { source: UpstreamSource }) {
  return (
    <article className="manage-row">
      <header>
        <div className="manage-title">
          <strong>{sourceName(s)}</strong>
        </div>
        <StateBadge
          value={s.discovery}
          label={upstreamDiscoveryNames[s.discovery]}
        />
      </header>
      {s.discovery_error && (
        <p className="manage-note warn">
          识别：{upstreamError(s.discovery_error)}
        </p>
      )}
      {s.last_error_code && (
        <p className="manage-note warn">
          读取：{upstreamError(s.last_error_code)}
        </p>
      )}
      <dl className="manage-facts">
        <dt>类型</dt>
        <dd>{labelOf(upstreamKindNames, s.kind)}</dd>
        <dt>凭据</dt>
        <dd>{sourceAuth(s)}</dd>
        {s.origin && (
          <>
            <dt>地址</dt>
            <dd>{s.origin}</dd>
          </>
        )}
        {s.kind && (
          <>
            <dt>覆盖</dt>
            <dd>{sourceCoverage(s)}</dd>
            <dt>最后成功</dt>
            <dd>{s.last_success_at ? date(s.last_success_at) : "尚未成功"}</dd>
          </>
        )}
        {s.kind === "sub2api_rate" && (
          <>
            <dt>最新倍率</dt>
            <dd>{s.latest_rate != null ? ratio(s.latest_rate) : "—"}</dd>
            <dt>每日倍率</dt>
            <dd>{s.daily_days != null ? `${s.daily_days} 天` : "—"}</dd>
          </>
        )}
        {s.kind && s.kind !== "sub2api_rate" && (
          <>
            <dt>最新记录</dt>
            <dd>{s.latest_record_at ? date(s.latest_record_at) : "—"}</dd>
          </>
        )}
        {s.checked_at && (
          <>
            <dt>识别于</dt>
            <dd>{date(s.checked_at)}</dd>
          </>
        )}
      </dl>
    </article>
  );
}
