import { date, money } from "../format";
import { SettlementSheet } from "../SettlementSheet";
import type { Catalog, Cycle, Preview } from "../types";
import type { Renewal, SettleGroup, SettlementPayload } from "./choices";
import { Fact, Facts } from "./Facts";
import { chargedFen, totalFen } from "./model";

const amount = (fen: number | null) =>
  fen == null ? "待账单拆分" : money(fen);

/** 出单前的最后一次确认：列出金额、续期和将被删除的账号。 */
export function SettleReview({
  payload,
  preview,
  cycles,
  groups,
  catalog,
  online,
  close,
  submit,
}: {
  payload: SettlementPayload;
  preview: Preview;
  cycles: Map<number, Cycle>;
  groups: SettleGroup[];
  catalog: Catalog;
  online: boolean;
  close: () => void;
  submit: () => void;
}) {
  const total = totalFen(preview);
  const count = preview.cycles.length + (preview.expenses?.length ?? 0);
  const ends = [...new Set(preview.cycles.map((c) => c.end))];
  const deleted = payload.delete_cycle_ids ?? [];
  const cycleName = (id: number) => {
    const cycle = cycles.get(id);
    const group = groups.find((g) => g.period.id === cycle?.vendor_period_id);
    const name = cycle?.name ?? `周期 #${id}`;
    return group ? `${group.period.name} · ${name}` : name;
  };
  // The creditor a cycle or group already has can have left the user list.
  const renewalText = (
    { cost, creditor_id }: Renewal,
    from?: { creditor_id: number; creditor_name?: string },
  ) => {
    const creditor =
      catalog.users.find((u) => u.id === creditor_id)?.name ??
      (from?.creditor_id === creditor_id ? from.creditor_name : undefined) ??
      `用户 #${creditor_id}`;
    return `${money(Math.round(Number(cost) * 100))} · ${creditor}垫付`;
  };
  const renewals = [
    ...payload.renewals.map((r) => ({
      key: `cycle-${r.cycle_id}`,
      name: cycleName(r.cycle_id),
      text: renewalText(r, cycles.get(r.cycle_id)),
    })),
    ...(payload.vendor_renewals ?? []).map((r) => {
      const period = groups.find((g) => g.period.id === r.period_id)?.period;
      return {
        key: `group-${r.period_id}`,
        name: period?.name ?? `账号组 #${r.period_id}`,
        text: renewalText(r, period),
      };
    }),
  ];
  return (
    <SettlementSheet title="确认出单" close={close}>
      <Facts>
        {ends.length > 0 && (
          <Fact label="截止时间">
            {ends.map((end) => date(end)).join("、")}
          </Fact>
        )}
        {preview.cycles.map((calculation) => (
          <Fact
            key={`cycle-${calculation.cycle.id}`}
            label={cycleName(calculation.cycle.id)}
          >
            {amount(chargedFen(calculation))}
          </Fact>
        ))}
        {preview.expenses?.map(({ expense }) => (
          <Fact key={`expense-${expense.id}`} label={expense.name}>
            {money(expense.cost_fen)}
          </Fact>
        ))}
      </Facts>
      <div className="settle-total">
        <span>本次合计 · {count} 项</span>
        <strong>{total == null ? "含待拆分项" : money(total)}</strong>
      </div>
      {renewals.length > 0 && (
        <>
          <h3>出单后续期</h3>
          <Facts>
            {renewals.map((r) => (
              <Fact key={r.key} label={r.name}>
                {r.text}
              </Fact>
            ))}
          </Facts>
        </>
      )}
      {deleted.length > 0 && (
        <div className="settle-deletions danger-text" role="alert">
          <strong>
            出单后从 Sub2API 永久删除 {deleted.length} 个账号，无法恢复
          </strong>
          <ul>
            {deleted.map((id) => (
              <li key={id}>{cycleName(id)}</li>
            ))}
          </ul>
        </div>
      )}
      <footer>
        <button type="button" onClick={close}>
          返回
        </button>
        <button
          type="button"
          className={deleted.length ? "danger-button" : "primary"}
          disabled={!online}
          onClick={submit}
        >
          {deleted.length ? "确认出单并删除账号" : "确认出单"}
        </button>
      </footer>
    </SettlementSheet>
  );
}
