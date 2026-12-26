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
} from "../format";
import {
  labelOf,
  upstreamFallbackMessage,
  upstreamStatusNames,
  upstreamWeighted,
} from "../labels";
import type {
  Calculation,
  ExpenseCalculation,
  Share,
  UpstreamSummary,
} from "../types";
import { Fact, Facts } from "./Facts";

function isExpense(
  value: Calculation | ExpenseCalculation,
): value is ExpenseCalculation {
  return "source_type" in value && value.source_type === "fixed_expense";
}

/** Joins the parts that are present, as in `3 条 · $1.20`. */
const parts = (...values: (string | false | null | undefined)[]) =>
  values.filter(Boolean).join(" · ");

/** Marks attributed amounts the split could not use. */
const unapplied = (upstream: UpstreamSummary) =>
  upstream.attributed_applied === false ? "（未采用）" : "";

function UpstreamFacts({ value }: { value: UpstreamSummary }) {
  const local = value.basis === "local";
  const fallback = local ? null : upstreamFallbackMessage(value);
  return (
    <>
      <Facts>
        <Fact label="分摊依据">
          {local
            ? "本地消费比例（已手动切换）"
            : fallback
              ? "本地消费比例"
              : value.label}
        </Fact>
        {!local && value.status && (
          <Fact
            label="上游状态"
            warning={value.status !== "ok" && value.status !== "partial"}
          >
            {labelOf(upstreamStatusNames, value.status)}
          </Fact>
        )}
        {value.covered_until && (
          <Fact label="上游覆盖至">{date(value.covered_until)}</Fact>
        )}
        {value.ratio != null && (
          <Fact label="上游平均倍率">{ratio(value.ratio)}</Fact>
        )}
        {value.matched_count != null && (
          <Fact label="已匹配">
            {parts(
              `${value.matched_count} 条`,
              value.matched_local_amount != null &&
                `本地 ${usd(value.matched_local_amount)}`,
            )}
            {value.matched_upstream_amount != null &&
              ` → ${value.label} ${usd(value.matched_upstream_amount)}`}
          </Fact>
        )}
        {!!value.unmatched_local_count && (
          <Fact label="未匹配本地（按平均倍率估算）">
            {parts(
              `${value.unmatched_local_count} 条`,
              value.unmatched_local_amount != null &&
                usd(value.unmatched_local_amount),
            )}
          </Fact>
        )}
        {!!value.attributed_count && (
          <Fact label="推定归属">
            {parts(
              `${value.attributed_count} 条`,
              value.attributed_amount != null && usd(value.attributed_amount),
            )}
            {unapplied(value)}
            {!!value.context_count &&
              `，其中按上下文 ${parts(
                `${value.context_count} 条`,
                value.context_amount != null && usd(value.context_amount),
              )}`}
          </Fact>
        )}
        {!!value.upstream_only_count && (
          <Fact label="仅在上游（不计入）">
            {parts(
              `${value.upstream_only_count} 条`,
              value.upstream_only_amount != null &&
                usd(value.upstream_only_amount),
            )}
          </Fact>
        )}
        {!!value.own_request_count && (
          <Fact label="Sub2Ops 检测（不计入）">
            {parts(
              `${value.own_request_count} 条`,
              value.own_request_amount != null && usd(value.own_request_amount),
            )}
          </Fact>
        )}
        {!!value.daily_matched_count && (
          <Fact label="按日倍率">{value.daily_matched_count} 笔</Fact>
        )}
        {!!value.tool_count && (
          <Fact label="工具调用（计入发起人）">
            {parts(
              `${value.tool_count} 笔`,
              value.tool_amount != null && usd(value.tool_amount),
            )}
          </Fact>
        )}
        {value.refund_amount != null && Number(value.refund_amount) > 0 && (
          <Fact label="上游退款">{usd(value.refund_amount)}</Fact>
        )}
      </Facts>
      {fallback && <p className="settle-notice">{fallback}</p>}
      {value.kind === "new_api" && value.auth === "api_key" && !local && (
        <p className="settle-notice">此来源只取得消耗记录，未含退款</p>
      )}
    </>
  );
}

function BillFacts({
  bill,
  cost,
  billed,
}: {
  bill: NonNullable<Calculation["bill"]>;
  cost: number;
  billed: number;
}) {
  const matchedOnly = bill.allocation_mode === "matched_only";
  return (
    <Facts>
      <Fact label="分摊依据">{matchedOnly ? "精准匹配" : "上游扣费分摊"}</Fact>
      <Fact label="上游总扣费">
        {bill.manual_summary?.source === "local_only"
          ? "未提供"
          : money(bill.upstream_total_fen ?? cost)}
      </Fact>
      {bill.manual_summary && (
        <Fact label="手动补计">{billedMoney(bill.manual_summary.amount)}</Fact>
      )}
      <Fact label="本次计费">{money(billed)}</Fact>
      {bill.matched_count != null && (
        <Fact label="已匹配">{bill.matched_count} 条</Fact>
      )}
      <Fact label={matchedOnly ? "未匹配不计费" : "未匹配"}>
        {bill.unmatched_count} 条 · {billedMoney(bill.unmatched_amount)}
      </Fact>
    </Facts>
  );
}

/** 一个周期或一笔固定费用的分摊：标题、金额、计费依据与各人份额。 */
export function Allocation({
  value,
  busy = false,
}: {
  value: Calculation | ExpenseCalculation;
  /** A newer preview is loading; the shown one is about to be replaced. */
  busy?: boolean;
}) {
  const expense = isExpense(value) ? value.expense : null;
  const cycle = isExpense(value) ? null : value;
  const amount = expense
    ? expense.cost_fen
    : (cycle!.bill?.billable_cost_fen ?? cycle!.cycle.cost_fen);
  // A group bill covers every member; its panel shows it once for the whole group.
  const own = cycle && !cycle.vendor_period ? cycle : null;
  const upstream = own && !own.bill ? own.upstream : undefined;
  return (
    <section
      className={busy ? "allocation is-updating" : "allocation"}
      aria-busy={busy || undefined}
    >
      <header className="allocation-head">
        <div>
          <strong>{expense ? expense.name : cycle!.cycle.name}</strong>
          <small>
            {expense ? (
              expense.incurred_on
            ) : (
              <>
                <time>{date(cycle!.cycle.start)}</time> —{" "}
                <time>{date(cycle!.end)}</time>
              </>
            )}
          </small>
        </div>
        <strong className="allocation-amount">
          {cycle?.allocation_pending ? "待账单拆分" : money(amount)}
        </strong>
      </header>
      {cycle && (
        <Facts>
          <Fact label="周期总消费">{consumption(cycle.total_consumption)}</Fact>
          <Fact label="调用">{cycle.record_count.toLocaleString("zh-CN")}</Fact>
          <Fact label={cycle.display?.settled ? "结算倍率" : "预估倍率"}>
            {cycle.display?.cost_multiplier != null
              ? `${cycle.display.cost_multiplier}×`
              : "—"}
          </Fact>
        </Facts>
      )}
      <AllocationRows allocations={value.allocations} upstream={upstream} />
      {own?.bill && (
        <BillFacts bill={own.bill} cost={own.cycle.cost_fen} billed={amount} />
      )}
      {upstream && <UpstreamFacts value={upstream} />}
    </section>
  );
}

/** 本地没有成功记录但上游已计费、推定由这位使用者发起的请求。 */
const attributedDetail = (share: Share, upstream: UpstreamSummary) =>
  Number(share.attributed_amount ?? 0) > 0 &&
  `推定归属 ${usd(share.attributed_amount!)}${unapplied(upstream)}`;

/** What this person's share is weighted by, when upstream charges decide it. */
function upstreamDetail(share: Share, upstream: UpstreamSummary) {
  if (!upstreamWeighted(upstream)) return attributedDetail(share, upstream);
  const { upstream_amount, estimated_amount, tool_amount } = share;
  if (upstream_amount == null && estimated_amount == null) return null;
  const local = Number(share.consumption);
  const tool = Number(tool_amount ?? 0);
  const count = share.tool_count ?? 0;
  const toolNote =
    count > 0 || tool > 0
      ? `（含工具调用${count > 0 ? ` ${count} 笔` : ""}${tool_amount != null ? ` ${usd(tool_amount)}` : ""}）`
      : "";
  // Tool-call fees are part of upstream_amount but not of the token multiplier.
  const weight =
    Number(upstream_amount ?? 0) + Number(estimated_amount ?? 0) - tool;
  return parts(
    `本地 ${usd(share.consumption)}`,
    upstream_amount != null &&
      `${upstream.label} ${usd(upstream_amount)}${toolNote}`,
    Number(estimated_amount ?? 0) !== 0 && `估算 ${usd(estimated_amount!)}`,
    attributedDetail(share, upstream),
    local > 0 && !pendingShare(share) && `等效倍率 ${ratio(weight / local)}`,
  );
}

/** 各人份额的列表；有上游依据时带每人的上游明细。 */
export function AllocationRows({
  allocations = [],
  upstream,
}: {
  allocations?: Share[];
  upstream?: UpstreamSummary;
}) {
  // With an upstream basis someone can owe nothing (e.g. fully refunded); keep that row visible.
  const visible = allocations.filter(
    (share) =>
      pendingShare(share) ||
      share.amount_fen !== 0 ||
      Number(share.share) !== 0 ||
      (!!upstream &&
        (Number(share.consumption) > 0 || Number(share.attributed_amount) > 0)),
  );
  if (!visible.length) return null;
  return (
    <ul className="allocation-rows">
      {visible.map((share) => {
        const detail = upstream && upstreamDetail(share, upstream);
        return (
          <li key={share.user_id}>
            <div>
              <span>
                {share.user_name}
                {share.self_covered && <small>自行承担</small>}
              </span>
              <span>{sharePercent(share)}</span>
              <b>{shareMoney(share)}</b>
            </div>
            {detail && <small>{detail}</small>}
          </li>
        );
      })}
    </ul>
  );
}
