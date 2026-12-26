import {
  ArrowUpRight,
  CircleAlert,
  CircleCheck,
  Clock3,
  ReceiptText,
  X,
} from "./Icons";
import {
  billedMoney,
  consumption,
  date,
  money,
  pendingShare,
  ratio,
  shareMoney,
  sharePercent,
  usd,
} from "./format";
import type {
  Calculation,
  ExpenseCalculation,
  Share,
  UpstreamStatus,
  UpstreamSummary,
} from "./types";

const statusName: Record<string, string> = {
  pending: "待付款",
  submitted: "待管理员处理",
  paid: "已结清",
  void: "已作废",
  open: "进行中",
  settled: "已结算",
};
const statusIcons: Record<string, typeof Clock3> = {
  pending: Clock3,
  submitted: ArrowUpRight,
  paid: CircleCheck,
  void: X,
  open: Clock3,
  settled: CircleCheck,
};

export function Status({ value, label }: { value: string; label?: string }) {
  const Icon = statusIcons[value] || Clock3;
  return (
    <span className={"status " + value}>
      <Icon size={12} />
      {label || statusName[value] || value}
    </span>
  );
}

export function Empty({ text }: { text: string }) {
  return (
    <div className="empty">
      <ReceiptText size={30} strokeWidth={1.3} />
      <span>{text}</span>
    </div>
  );
}

export function FormError({ error }: { error: string }) {
  return error ? (
    <div className="form-error" role="alert">
      <CircleAlert size={16} />
      {error}
    </div>
  ) : null;
}

export function SkeletonTable({ rows = 4 }: { rows?: number }) {
  return (
    <div className="skeleton-shell" role="status" aria-label="正在加载">
      {Array.from({ length: rows }, (_, i) => (
        <div className="skeleton-row" key={i}>
          <span className="skeleton-bar w-lg" />
          <span className="skeleton-bar w-sm" />
          <span className="skeleton-bar w-md" />
          <span className="skeleton-bar w-sm" />
        </div>
      ))}
    </div>
  );
}

export function SkeletonCards({ count = 2 }: { count?: number }) {
  return (
    <div className="skeleton-grid" role="status" aria-label="正在加载">
      {Array.from({ length: count }, (_, i) => (
        <div className="skeleton-card" key={i}>
          <span className="skeleton-bar w-md" />
          <span className="skeleton-bar w-lg" />
          <span className="skeleton-bar w-sm" />
        </div>
      ))}
    </div>
  );
}

export function SkeletonList({ rows = 3 }: { rows?: number }) {
  return (
    <div className="skeleton-shell" role="status" aria-label="正在加载">
      {Array.from({ length: rows }, (_, i) => (
        <div className="skeleton-row" key={i}>
          <span className="skeleton-bar w-lg" />
          <span className="skeleton-bar w-sm" />
        </div>
      ))}
    </div>
  );
}

const upstreamStatusText: Record<UpstreamStatus, string> = {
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

function upstreamWeighted(upstream: UpstreamSummary) {
  return (
    upstream.basis === "auto" &&
    upstream.status !== "no_match" &&
    upstream.status !== "zero_upstream"
  );
}

function UpstreamFacts({ value }: { value: UpstreamSummary }) {
  const local = value.basis === "local";
  const fallback =
    value.status === "no_match" || value.status === "zero_upstream"
      ? upstreamFallbackText[value.status]
      : null;
  const warn =
    value.status !== null && value.status !== "ok" && value.status !== "partial";
  return (
    <>
      <div className="detail-facts upstream-facts">
        <span>
          分摊依据{" "}
          <b>
            {local
              ? "本地消费比例（已手动切换）"
              : fallback
                ? "本地消费比例"
                : value.label}
          </b>
        </span>
        {!local && value.status && (
          <span>
            上游状态{" "}
            <b className={warn ? "is-warning" : undefined}>
              {upstreamStatusText[value.status] ?? value.status}
            </b>
          </span>
        )}
        {value.covered_until && (
          <span>
            上游覆盖至 <b>{date(value.covered_until)}</b>
          </span>
        )}
        {value.ratio != null && (
          <span title="已匹配上游金额 ÷ 对应本地原始消费">
            上游平均倍率 <b>{ratio(value.ratio)}</b>
          </span>
        )}
        {value.matched_count != null && (
          <span>
            已匹配{" "}
            <b>
              {value.matched_count} 条
              {value.matched_local_amount != null &&
                ` · 本地 ${usd(value.matched_local_amount)}`}
              {value.matched_upstream_amount != null &&
                ` → ${value.label} ${usd(value.matched_upstream_amount)}`}
            </b>
          </span>
        )}
        {!!value.unmatched_local_count && (
          <span>
            未匹配本地（按平均倍率估算）{" "}
            <b>
              {value.unmatched_local_count} 条
              {value.unmatched_local_amount != null &&
                ` · ${usd(value.unmatched_local_amount)}`}
            </b>
          </span>
        )}
        {!!value.attributed_count && (
          <span title="本地没有成功记录但上游已计费的请求：按上游请求 ID 对应失败请求的发起人，或按上下文长度接上同一位使用者的对话">
            推定归属{" "}
            <b>
              {value.attributed_count} 条
              {value.attributed_amount != null &&
                ` · ${usd(value.attributed_amount)}`}
              {value.attributed_applied === false && "（未采用）"}
              {!!value.context_count &&
                `，其中按上下文 ${value.context_count} 条`}
              {!!value.context_count &&
                value.context_amount != null &&
                ` · ${usd(value.context_amount)}`}
            </b>
          </span>
        )}
        {!!value.upstream_only_count && (
          <span>
            仅在上游（不计入）{" "}
            <b>
              {value.upstream_only_count} 条
              {value.upstream_only_amount != null &&
                ` · ${usd(value.upstream_only_amount)}`}
            </b>
          </span>
        )}
        {!!value.own_request_count && (
          <span title="Sub2Ops 模型测试自己发出的请求，不属于任何使用者">
            Sub2Ops 检测（不计入）{" "}
            <b>
              {value.own_request_count} 条
              {value.own_request_amount != null &&
                ` · ${usd(value.own_request_amount)}`}
            </b>
          </span>
        )}
        {!!value.daily_matched_count && value.daily_matched_count > 0 && (
          <span>
            按日倍率 <b>{value.daily_matched_count} 笔</b>
          </span>
        )}
        {!!value.tool_count && value.tool_count > 0 && (
          <span title="上游工具调用费已含在上游实扣中，由发起请求的使用者承担">
            工具调用{" "}
            <b>
              {value.tool_count} 笔
              {value.tool_amount != null && `，${usd(value.tool_amount)}`}
              （计入发起人）
            </b>
          </span>
        )}
        {value.refund_amount != null && Number(value.refund_amount) > 0 && (
          <span>
            上游退款 <b>{usd(value.refund_amount)}</b>
          </span>
        )}
      </div>
      {fallback && !local && <p className="upstream-notice">{fallback}</p>}
      {value.kind === "new_api" && value.auth === "api_key" && !local && (
        <p className="upstream-notice">此来源只取得消耗记录，未含退款</p>
      )}
    </>
  );
}

function isExpenseCalculation(
  value: Calculation | ExpenseCalculation,
): value is ExpenseCalculation {
  return "source_type" in value && value.source_type === "fixed_expense";
}

export function Allocation({
  value,
  busy = false,
}: {
  value: Calculation | ExpenseCalculation;
  busy?: boolean;
}) {
  const expense = isExpenseCalculation(value) ? value : null;
  const calc = expense ? null : (value as Calculation);
  const title = expense ? expense.expense.name : calc!.cycle.name;
  const amount = expense
    ? expense.expense.cost_fen
    : (calc!.bill?.billable_cost_fen ?? calc!.cycle.cost_fen);
  const period = expense
    ? expense.expense.incurred_on
    : `${date(calc!.cycle.start)} — ${date(calc!.end)}`;
  const upstream =
    calc && !calc.bill && !calc.vendor_period ? calc.upstream : undefined;
  return (
    <section
      className={"allocation" + (busy ? " is-updating" : "")}
      aria-busy={busy || undefined}
    >
      <div className="allocation-head">
        <div>
          <strong>{title}</strong>
          <span>{period}</span>
        </div>
        <strong className="amount">
          {calc?.allocation_pending ? "待账单拆分" : money(amount)}
        </strong>
      </div>
      {calc && (
        <div className="detail-facts">
          <span>
            周期总消费 <b>{consumption(calc.total_consumption)}</b>
          </span>
          <span>
            调用 <b>{calc.record_count.toLocaleString()}</b>
          </span>
          <span title="本次计费（元）÷ 周期原始总消费">
            {calc.display?.settled ? "结算倍率" : "预估倍率"}{" "}
            <b>
              {calc.display?.cost_multiplier != null
                ? `${calc.display.cost_multiplier}×`
                : "—"}
            </b>
          </span>
        </div>
      )}
      {calc?.bill && !calc.vendor_period && (
        <div className="detail-facts">
          <span>
            {calc.bill.allocation_mode === "matched_only"
              ? "精准匹配"
              : "上游扣费分摊"}
          </span>
          <span>
            上游总扣费{" "}
            <b>
              {calc.bill.manual_summary?.source === "local_only"
                ? "未提供"
                : money(
                    calc.bill.upstream_total_fen ?? calc.cycle.cost_fen,
                  )}
            </b>
          </span>
          {calc.bill.manual_summary && (
            <span>
              手动补计 <b>{billedMoney(calc.bill.manual_summary.amount)}</b>
            </span>
          )}
          <span>
            本次计费 <b>{money(amount)}</b>
          </span>
          <span>
            已匹配 <b>{calc.bill.matched_count} 条</b>
          </span>
          <span>
            {calc.bill.allocation_mode === "matched_only"
              ? "未匹配不计费"
              : "未匹配"}{" "}
            <b>
              {calc.bill.unmatched_count} 条 ·{" "}
              {billedMoney(calc.bill.unmatched_amount)}
            </b>
          </span>
        </div>
      )}
      {upstream && <UpstreamFacts value={upstream} />}
      <AllocationRows allocations={value.allocations} upstream={upstream} />
    </section>
  );
}

function attributedText(share: Share, upstream: UpstreamSummary) {
  return Number(share.attributed_amount) > 0
    ? `推定归属 ${usd(share.attributed_amount!)}${upstream.attributed_applied === false ? "（未采用）" : ""}`
    : null;
}

function UpstreamRowDetail({
  share,
  upstream,
}: {
  share: Share;
  upstream: UpstreamSummary;
}) {
  if (share.upstream_amount == null && share.estimated_amount == null) {
    return null;
  }
  const local = Number(share.consumption);
  const tool = Number(share.tool_amount ?? 0);
  const toolCount = share.tool_count ?? 0;
  const attributed = attributedText(share, upstream);
  // Tool-call fees are included in upstream_amount but are not part of the token multiplier.
  const weight =
    Number(share.upstream_amount ?? 0) +
    Number(share.estimated_amount ?? 0) -
    tool;
  return (
    <small className="upstream-detail">
      本地 {usd(share.consumption)}
      {share.upstream_amount != null &&
        ` · ${upstream.label} ${usd(share.upstream_amount)}`}
      {share.upstream_amount != null &&
        (toolCount > 0 || tool > 0) &&
        `（含工具调用${toolCount > 0 ? ` ${toolCount} 笔` : ""}${share.tool_amount != null ? ` ${usd(share.tool_amount)}` : ""}）`}
      {share.estimated_amount != null &&
        Number(share.estimated_amount) !== 0 &&
        ` · 估算 ${usd(share.estimated_amount)}`}
      {attributed && ` · ${attributed}`}
      {local > 0 &&
        !pendingShare(share) &&
        ` · 等效倍率 ${ratio(weight / local)}`}
    </small>
  );
}

export function AllocationRows({
  allocations,
  upstream,
}: {
  allocations?: Share[];
  upstream?: UpstreamSummary;
}) {
  // With an upstream basis, a consumer can owe nothing (e.g. fully refunded upstream); keep that row visible.
  const visible = (allocations || []).filter(
    (a) =>
      pendingShare(a) ||
      a.amount_fen !== 0 ||
      Number(a.share) !== 0 ||
      (!!upstream &&
        (Number(a.consumption) > 0 || Number(a.attributed_amount) > 0)),
  );
  if (!visible.length) return null;
  const detail = upstream && upstreamWeighted(upstream) ? upstream : undefined;
  return (
    <div className="allocation-list">
      {visible.map((a) => (
        <div key={a.user_id}>
          <span>
            {a.user_name}
            {a.self_covered && <small className="self">自行承担</small>}
            {detail ? (
              <UpstreamRowDetail share={a} upstream={detail} />
            ) : (
              upstream &&
              attributedText(a, upstream) && (
                <small className="upstream-detail">
                  {attributedText(a, upstream)}
                </small>
              )
            )}
          </span>
          <span>{sharePercent(a)}</span>
          <b className="amount">{shareMoney(a)}</b>
        </div>
      ))}
    </div>
  );
}
