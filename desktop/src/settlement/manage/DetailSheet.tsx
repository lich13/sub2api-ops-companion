import { useSettlement, type DetailState } from "../context";
import { date, money } from "../format";
import { Allocation } from "../settle/Allocation";
import { SettlementSheet } from "../SettlementSheet";
import type { NetDetail } from "../types";
import { FormError, Status } from "../ui";
import { orderNumber, person } from "./shared";
import "./manage.css";

function detailTitle(detail: DetailState) {
  if ("netting" in detail) return "对冲明细";
  if (detail.order) return "订单明细";
  return "source_type" in detail.snapshot ? "固定费用明细" : "周期明细";
}

/** What each side owes, the offset, the transfer and the orders behind them. */
function NettingDetail({ value }: { value: NetDetail }) {
  return (
    <>
      <dl className="manage-totals">
        <div>
          <dt>
            {value.name_a} 应付 {value.name_b}
          </dt>
          <dd>{money(value.a_to_b_fen)}</dd>
        </div>
        <div>
          <dt>
            {value.name_b} 应付 {value.name_a}
          </dt>
          <dd>{money(value.b_to_a_fen)}</dd>
        </div>
        <div>
          <dt>相互抵扣</dt>
          <dd>{money(value.offset_fen)}</dd>
        </div>
        <div className="final">
          <dt>
            {value.amount_fen
              ? `${person(value, value.payer_id)} → ${person(value, value.creditor_id)}`
              : "无需付款"}
          </dt>
          <dd>{money(value.amount_fen)}</dd>
        </div>
      </dl>
      {[value.user_a, value.user_b].map((userId) => {
        const orders = value.orders.filter((o) => o.payer_id === userId);
        return (
          <section className="manage-direction" key={userId}>
            <h3>{person(value, userId)} 的原始订单</h3>
            {orders.length > 0 ? (
              <div className="manage-list">
                {orders.map((o) => (
                  <div className="manage-order" key={o.id}>
                    <div className="manage-title">
                      <strong>{o.account_name}</strong>
                      <small>{orderNumber(o)}</small>
                    </div>
                    <div className="manage-amount">
                      <strong>{money(o.amount_fen)}</strong>
                    </div>
                  </div>
                ))}
              </div>
            ) : (
              <p className="manage-note">无待抵扣订单</p>
            )}
          </section>
        );
      })}
      {value.created_at && (
        <p className="manage-note">结清时间 {date(value.created_at)}</p>
      )}
      {value.reference && (
        <p className="manage-note">凭证编号：{value.reference}</p>
      )}
      {value.note && <p className="manage-note">备注：{value.note}</p>}
    </>
  );
}

function SnapshotDetail({
  detail: { snapshot, order, drift },
}: {
  detail: Exclude<DetailState, { netting: NetDetail }>;
}) {
  const { accountView } = useSettlement();
  const cycle = "cycle" in snapshot ? snapshot.cycle : null;
  return (
    <>
      {drift && <FormError error="结算后消费记录发生变化，原订单金额已保留" />}
      {order && (
        <div className="manage-detail-order">
          <div className="manage-title">
            <strong>
              {order.payer_name} → {order.creditor_name}
            </strong>
            <small>{orderNumber(order)}</small>
          </div>
          <div className="manage-amount">
            <strong>{money(order.amount_fen)}</strong>
            <Status value={order.status} />
          </div>
        </div>
      )}
      <Allocation
        value={
          // An unsettled cycle goes by the current name of its account.
          "cycle" in snapshot && snapshot.display?.settled === false
            ? { ...snapshot, cycle: accountView.cycle(snapshot.cycle) }
            : snapshot
        }
      />
      {!!cycle?.start_locked && (
        <p className="manage-note">付费起点已锁定 · {date(cycle.start)}</p>
      )}
      {order?.submitted_at && (
        <p className="manage-note">付款时间 {date(order.submitted_at)}</p>
      )}
      {order?.paid_at && (
        <p className="manage-note">结清时间 {date(order.paid_at)}</p>
      )}
    </>
  );
}

/** 周期、订单、固定费用或对冲的明细。 */
export function DetailSheet({
  detail,
  close,
}: {
  detail: DetailState;
  close: () => void;
}) {
  return (
    <SettlementSheet title={detailTitle(detail)} close={close}>
      <div className="manage-detail">
        {"netting" in detail ? (
          <NettingDetail value={detail.netting} />
        ) : (
          <SnapshotDetail detail={detail} />
        )}
      </div>
    </SettlementSheet>
  );
}
