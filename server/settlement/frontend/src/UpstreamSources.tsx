import { date, ratio } from "./format";
import type { UpstreamCompanion, UpstreamSource } from "./types";

const kindNames: Record<string, string> = {
  new_api: "上游实扣",
  sub2api_rate: "倍率估算",
};
const authNames: Record<string, string> = {
  access_token: "访问令牌",
  api_key: "API Key",
};
// Only new-api sources read a consumption log, whose scope depends on the credential.
const newApiAuthNames: Record<string, string> = {
  access_token: "访问令牌（含退款）",
  api_key: "API Key（仅消耗、最近 1000 笔）",
};
const discoveryNames: Record<string, string> = {
  ok: "已识别",
  unsupported: "不支持",
  error: "错误",
  pending: "待识别",
  disabled: "已停用",
};

function label(names: Record<string, string>, value: string | null | undefined) {
  return value ? (names[value] ?? value) : "—";
}

function CompanionStatus({ value }: { value: UpstreamCompanion }) {
  if (!value.enabled) {
    return <p className="upstream-companion">未连接 Sub2Ops（未设置）</p>;
  }
  if (value.last_error_code) {
    return (
      <p className="upstream-companion is-warning">
        读取 Sub2Ops 失败：{value.last_error_code}
      </p>
    );
  }
  if (!value.last_success_at) {
    return <p className="upstream-companion">Sub2Ops 已设置，尚未读取</p>;
  }
  return (
    <p className="upstream-companion">
      Sub2Ops 已连接，{value.accounts ?? "—"} 个 API Key 账号，最后读取{" "}
      {date(value.last_success_at)}
    </p>
  );
}

/** Read-only: sources and their credentials are discovered from Sub2API and Sub2Ops by the backend. */
export function UpstreamSources({
  sources,
  companion,
}: {
  sources: UpstreamSource[];
  companion?: UpstreamCompanion | null;
}) {
  return (
    <div className="upstream-sources" aria-label="上游来源">
      <div className="upstream-sources-head">
        <span>上游来源</span>
        <small>来源自动从 Sub2API 与 Sub2Ops 读取，无需手动设置</small>
      </div>
      {companion && <CompanionStatus value={companion} />}
      {!sources.length && <span>尚未识别到上游来源</span>}
      {sources.map((s) => (
        <div key={s.account_id}>
          <strong>{s.account_name || `账号 #${s.account_id}`}</strong>
          <span className={s.discovery === "ok" ? undefined : "is-warning"}>
            识别 <b>{label(discoveryNames, s.discovery)}</b>
            {s.discovery_error && `（${s.discovery_error}）`}
          </span>
          <span>
            类型 <b>{label(kindNames, s.kind)}</b>
          </span>
          <span>
            凭据{" "}
            <b>
              {label(s.kind === "new_api" ? newApiAuthNames : authNames, s.auth)}
            </b>
          </span>
          {s.origin && (
            <span>
              地址 <b>{s.origin}</b>
            </span>
          )}
          {s.kind && (
            <>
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
                <>
                  <span>
                    最新倍率{" "}
                    <b>{s.latest_rate != null ? ratio(s.latest_rate) : "—"}</b>
                  </span>
                  <span>
                    每日倍率 <b>{s.daily_days != null ? `${s.daily_days} 天` : "—"}</b>
                  </span>
                </>
              ) : (
                <span>
                  最新记录{" "}
                  <b>{s.latest_record_at ? date(s.latest_record_at) : "—"}</b>
                </span>
              )}
            </>
          )}
          {s.last_error_code && (
            <span className="is-warning">
              错误 <b>{s.last_error_code}</b>
            </span>
          )}
          {s.checked_at && (
            <span>
              识别于 <b>{date(s.checked_at)}</b>
            </span>
          )}
        </div>
      ))}
    </div>
  );
}
