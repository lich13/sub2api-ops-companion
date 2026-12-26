import { date } from "../format";
import { labelOf, newApiAuthNames, upstreamAuthNames } from "../labels";
import type { UpstreamCompanion, UpstreamSource } from "../types";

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
  token_http_401: "访问令牌无效 401",
  token_http_403: "访问令牌无权限 403",
  token_denied: "访问令牌无效或无权限",
  denied: "无效或无权限",
  too_large: "响应内容过大",
  bad_json: "响应格式无效",
  success_false: "上游返回失败",
  bad_status: "上游状态信息无效",
  missing_request_id: "上游记录缺少请求标识",
  window_too_large: "单个时间段的记录过多",
  incomplete_pages: "分页记录不完整",
  credential_unreadable: "凭据无法读取",
  token_origin_changed: "上游地址已更换，访问令牌需更新",
  invalid_base_url: "上游地址无效",
  not_listed: "账号已删除或缺少可用的地址与密钥",
  database: "数据库不可用",
  quota_config: "已保存的访问令牌无法读取",
  stopped: "服务正在停止",
};

/** An unknown code is shown as it is. */
export function upstreamError(code: string): string {
  if (code.startsWith("daily:"))
    return `每日汇总：${upstreamError(code.slice("daily:".length))}`;
  if (code.startsWith("token_rejected:"))
    return `访问令牌被拒绝（${upstreamError(code.slice("token_rejected:".length))}），已改用 API Key`;
  return errorNames[code] ?? code;
}

/** Sources that are read, or would be once identified; every other state is not in use. */
export const sourceInUse = (s: UpstreamSource) =>
  ["ok", "pending", "error"].includes(s.discovery);

export const sourceAuth = (s: UpstreamSource) =>
  labelOf(s.kind === "new_api" ? newApiAuthNames : upstreamAuthNames, s.auth);

export function sourceCoverage(s: UpstreamSource) {
  if (!s.covered_until) return "尚未覆盖";
  return `${s.covered_all ? "全部历史" : date(s.covered_from)} — ${date(s.covered_until)}`;
}

/** Outcome of the last round that read the account credentials and identified the upstreams. */
export function discoveryRound(value: UpstreamCompanion) {
  if (!value.enabled) return "自动识别未启用";
  if (value.last_error_code)
    return `最近一次自动识别失败：${upstreamError(value.last_error_code)}${value.last_attempt_at ? `（${date(value.last_attempt_at)}）` : ""}`;
  if (!value.last_success_at) return "尚未自动识别";
  return `最近一次自动识别 ${date(value.last_success_at)} · ${value.accounts ?? "—"} 个 API Key 账号`;
}
