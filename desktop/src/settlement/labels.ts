import type { UpstreamStatus, UpstreamSummary } from "./types";

/** Cycle and order statuses. */
export const statusNames: Record<string, string> = {
  pending: "待付款",
  submitted: "待管理员处理",
  paid: "已结清",
  void: "已作废",
  open: "进行中",
  settled: "已结算",
};

export const deletionStatusNames: Record<string, string> = {
  queued: "等待删除",
  running: "删除中",
  verify: "等待核验",
  failed: "删除未完成",
};

/** Audit actions the server still records, in the order the filter lists them. */
export const auditFilterActions: [string, string][] = [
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

/** Every audit action, including ones only found in older records. */
export const auditActionNames: Record<string, string> = {
  ...Object.fromEntries(auditFilterActions),
  reset_estimated: "撤销旧待确认成本配置",
  confirm_local_billing: "确认本地计费依据",
  merge: "合并订单",
  submit: "付款方结清",
  confirm: "管理员标记结清",
  reject: "退回付款",
  split: "拆分订单",
  upstream_source_saved: "保存上游来源",
  upstream_source_deleted: "删除上游来源",
};

export const upstreamKindNames: Record<string, string> = {
  new_api: "上游实扣",
  sub2api_rate: "倍率估算",
};
export const upstreamAuthNames: Record<string, string> = {
  access_token: "访问令牌",
  api_key: "API Key",
};
/** Only new-api sources read a consumption log, whose scope depends on the credential. */
export const newApiAuthNames: Record<string, string> = {
  access_token: "访问令牌（含退款）",
  api_key: "API Key（仅消耗、最近 1000 笔）",
};
export const upstreamDiscoveryNames: Record<string, string> = {
  ok: "已识别",
  unsupported: "不支持",
  error: "错误",
  pending: "待识别",
  disabled: "已停用",
  idle: "未启用",
};

/** The name for a value, the value itself when it has none, or a dash when absent. */
export function labelOf(
  names: Record<string, string>,
  value: string | null | undefined,
) {
  return value ? (names[value] ?? value) : "—";
}

export const upstreamStatusNames: Record<UpstreamStatus, string> = {
  ok: "已全部匹配",
  partial: "部分按平均倍率估算",
  backfilling: "正在回补上游记录",
  stale: "上游记录未覆盖到截止时间",
  no_match: "上游无覆盖",
  zero_upstream: "上游扣费合计为 0",
  blocked: "上游记录不可用",
};
const upstreamBlockingText = {
  backfilling: "正在回补上游记录，完成前不能出单，请稍后重新抓取并核算",
  stale: "上游记录尚未覆盖到截止时间，请重新抓取并核算",
  blocked: "上游记录无法用于分摊，暂不能出单",
} as const;
const upstreamFallbackText = {
  no_match: "上游无覆盖，按本地消费比例分摊",
  zero_upstream: "上游命中记录扣费合计为 0，按本地消费比例分摊",
} as const;

/** Statuses where the backend refuses to settle until upstream records are re-fetched. */
export function upstreamBlockingMessage(upstream?: UpstreamSummary | null) {
  const status = upstream?.status;
  return status === "backfilling" || status === "stale" || status === "blocked"
    ? upstreamBlockingText[status]
    : null;
}

/** Statuses where the allocation falls back to local consumption shares. */
export function upstreamFallbackMessage(upstream?: UpstreamSummary | null) {
  const status = upstream?.status;
  return status === "no_match" || status === "zero_upstream"
    ? upstreamFallbackText[status]
    : null;
}

/** Whether shares were weighted by upstream charges rather than local consumption. */
export function upstreamWeighted(upstream: UpstreamSummary) {
  return (
    upstream.basis === "auto" &&
    upstream.status !== "no_match" &&
    upstream.status !== "zero_upstream"
  );
}
