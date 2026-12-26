import { date, ratio } from "./format";
import { ChevronDown } from "./Icons";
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
  pending: "尚无数据",
  error: "识别失败",
  unsupported: "不支持",
  disabled: "已停用",
  idle: "暂无来源",
};
/** Error codes of the upstream reads, of discovery and of the credential listing. */
const errorNames: Record<string, string> = {
  timeout: "请求超时",
  network: "网络错误",
  http_401: "凭据无效 401",
  http_403: "无访问权限 403",
  http_404: "接口不存在 404",
  http_429: "请求过于频繁 429",
  http_4xx: "请求被拒绝 4xx",
  http_5xx: "上游服务错误 5xx",
  too_large: "响应内容过大",
  bad_json: "响应格式无效",
  bad_status: "上游状态信息无效",
  success_false: "上游返回失败",
  missing_request_id: "上游记录缺少请求标识",
  incomplete_pages: "分页记录不完整",
  window_too_large: "单个时间段的记录过多",
  credential_unreadable: "凭据无法读取",
  token_http_401: "访问令牌无效 401",
  token_http_403: "访问令牌无权限 403",
  token_denied: "访问令牌无效或无权限",
  denied: "无效或无权限",
  token_origin_changed: "上游地址已更换，访问令牌需更新",
  invalid_base_url: "上游地址无效",
  not_listed: "账号已删除或缺少可用的地址与密钥",
  database: "数据库不可用",
  quota_config: "已保存的访问令牌无法读取",
  stopped: "服务正在停止",
};

function label(names: Record<string, string>, value: string | null | undefined) {
  return value ? (names[value] ?? value) : "—";
}

/** An unknown code is shown as it is. */
export function upstreamError(code: string): string {
  if (code.startsWith("daily:"))
    return `每日汇总：${upstreamError(code.slice("daily:".length))}`;
  if (code.startsWith("token_rejected:"))
    return `访问令牌被拒绝（${upstreamError(code.slice("token_rejected:".length))}），已改用 API Key`;
  return errorNames[code] ?? code;
}

/** Sources that are read, or that should be but could not be identified. */
const inUse = (s: UpstreamSource) =>
  ["ok", "pending", "error"].includes(s.discovery);

const accountName = (s: UpstreamSource) =>
  s.account_name || `账号 #${s.account_id}`;

function coverage(s: UpstreamSource) {
  if (!s.covered_until) return "尚未覆盖";
  return `${s.covered_all ? "全部历史" : date(s.covered_from)} — ${date(s.covered_until)}`;
}

function DiscoveryRound({ value }: { value: UpstreamCompanion }) {
  const failed = value.enabled && value.last_error_code;
  let text = "尚未自动识别";
  if (!value.enabled) text = "未启用自动识别";
  else if (failed)
    text = `最近一次自动识别失败：${upstreamError(failed)}${value.last_attempt_at ? `（${date(value.last_attempt_at)}）` : ""}`;
  else if (value.last_success_at)
    text = `最近一次自动识别 ${date(value.last_success_at)} · ${value.accounts ?? "—"} 个 API Key 账号`;
  return (
    <p className={failed ? "upstream-companion is-warning" : "upstream-companion"}>
      {text}
    </p>
  );
}

/** Read-only: sources and their credentials are discovered by the backend. */
export function UpstreamSources({
  sources,
  companion,
}: {
  sources: UpstreamSource[];
  companion?: UpstreamCompanion | null;
}) {
  const used = sources.filter(inUse);
  const unused = sources.filter((s) => !inUse(s));
  return (
    <div className="upstream-sources" aria-label="上游来源">
      <div className="upstream-sources-head">
        <span>上游来源</span>
        <small>来源由 Sub2Ops 自动识别，无需手动设置</small>
      </div>
      {companion && <DiscoveryRound value={companion} />}
      {!used.length && <span>没有使用中的上游来源</span>}
      {used.map((s) => (
        <div key={s.account_id}>
          <strong>{accountName(s)}</strong>
          <span className={s.discovery_error ? "is-warning" : undefined}>
            状态 <b>{label(discoveryNames, s.discovery)}</b>
            {s.discovery_error && `（${upstreamError(s.discovery_error)}）`}
          </span>
          {s.kind && (
            <>
              <span>
                类型 <b>{label(kindNames, s.kind)}</b>
              </span>
              <span>
                凭据{" "}
                <b>
                  {label(
                    s.kind === "new_api" ? newApiAuthNames : authNames,
                    s.auth,
                  )}
                </b>
              </span>
            </>
          )}
          {s.origin && (
            <span>
              地址 <b>{s.origin}</b>
            </span>
          )}
          {s.kind && (
            <>
              <span>
                覆盖 <b>{coverage(s)}</b>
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
              读取错误 <b>{upstreamError(s.last_error_code)}</b>
            </span>
          )}
          {s.checked_at && (
            <span>
              识别于 <b>{date(s.checked_at)}</b>
            </span>
          )}
        </div>
      ))}
      {!!unused.length && (
        <details className="upstream-unused">
          <summary>
            未启用 · {unused.length} 个
            <ChevronDown size={16} />
          </summary>
          {unused.map((s) => (
            <div key={s.account_id}>
              <strong>{accountName(s)}</strong>
              <span>
                {label(discoveryNames, s.discovery)}
                {s.discovery_error && ` · ${upstreamError(s.discovery_error)}`}
              </span>
            </div>
          ))}
        </details>
      )}
    </div>
  );
}
