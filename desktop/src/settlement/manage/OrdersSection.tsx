import { ChevronDown } from "lucide-react";
import { useMemo } from "react";
import { api } from "../api";
import { useSettlement } from "../context";
import { date, money } from "../format";
import type { NetBalance, Order } from "../types";
import { Empty, Loading, Status } from "../ui";
import { DetailButton, orderNumber, person } from "./shared";

const parties = (o: Order) => `${o.payer_name} → ${o.creditor_name}`;

/** 管理 › 全部订单：对冲余额、转账记录与历史订单。 */
export function OrdersSection() {
  const {
    me,
    orders,
    balances,
    payments,
    ordersLoaded,
    query,
    filter,
    online,
    busy,
    confirm,
    showNetting,
    showOrder,
  } = useSettlement();
  const { pending, history, legacy, raw } = useMemo(() => {
    const q = query.trim().toLowerCase();
    const matches = (text: string) => text.toLowerCase().includes(q);
    const raw = orders.filter(
      (o) =>
        (filter === "all" || filter === o.status) &&
        matches(`${o.account_name} ${o.payer_name} ${o.creditor_name} ${o.id}`),
    );
    return {
      raw,
      pending:
        filter === "all" || filter === "pending"
          ? balances.filter((b) => matches(`${b.name_a} ${b.name_b}`))
          : [],
      history:
        filter === "all" || filter === "paid"
          ? payments.filter((p) => matches(`${p.name_a} ${p.name_b} ${p.id}`))
          : [],
      // Orders from before netting: settled, void or still waiting for the administrator.
      legacy: raw.filter(
        (o) => !o.netting_payment_id && o.status !== "pending",
      ),
    };
  }, [orders, balances, payments, query, filter]);

  if (!ordersLoaded) return online ? <Loading /> : null;

  function settleBalance(b: NetBalance) {
    confirm({
      text: b.amount_fen
        ? `${person(b, b.payer_id)} 向 ${person(b, b.creditor_id)} 转账 ${money(b.amount_fen)}，结清双方 ${b.order_count} 张订单`
        : `确认 ${b.name_a} 与 ${b.name_b} 的 ${b.order_count} 张订单相互抵消，无需转账`,
      payment: true,
      action: (memo) =>
        api("/netting/payments", "POST", {
          user_a: b.user_a,
          user_b: b.user_b,
          digest: b.digest,
          ...memo,
        }),
    });
  }
  /** The server settles a merged batch as a whole, whichever of its orders is named. */
  function settleLegacy(o: Order) {
    const batch = o.batch_id
      ? orders.filter((row) => row.batch_id === o.batch_id)
      : [o];
    const total = batch.reduce((sum, row) => sum + row.amount_fen, 0);
    confirm({
      text: `标记 ${[...new Set(batch.map(parties))].join("、")} 的 ${batch.length} 张历史待处理订单已结清 ${money(total)}`,
      action: () =>
        api(`/orders/${o.id}/actions`, "POST", {
          action: "mark_paid",
          version: o.version,
        }),
    });
  }

  return (
    <>
      {pending.length + history.length + legacy.length > 0 ? (
        <section className="manage-list" aria-label="账单">
          {pending.map((b) => (
            <article className="manage-row" key={`${b.user_a}:${b.user_b}`}>
              <header>
                <div className="manage-title">
                  <strong>
                    {b.name_a} 与 {b.name_b}
                  </strong>
                  <small>
                    {b.order_count} 张订单
                    {b.offset_fen > 0 && ` · 已抵扣 ${money(b.offset_fen)}`}
                  </small>
                  {b.amount_fen > 0 && (
                    <small>
                      {person(b, b.payer_id)} 应付 {person(b, b.creditor_id)}
                    </small>
                  )}
                </div>
                <div className="manage-amount">
                  <strong>
                    {b.amount_fen ? money(b.amount_fen) : "无需付款"}
                  </strong>
                  <Status
                    value="pending"
                    label={b.amount_fen ? "净应付" : "待对冲"}
                  />
                </div>
              </header>
              <div className="manage-actions">
                <DetailButton open={() => showNetting(b)} />
                <button
                  type="button"
                  className="primary"
                  disabled={!online || busy}
                  onClick={() => settleBalance(b)}
                >
                  {!b.amount_fen
                    ? "确认对冲"
                    : me.id === b.payer_id
                      ? "确认转账"
                      : "标记已结清"}
                </button>
              </div>
            </article>
          ))}
          {history.map((p) => (
            <article className="manage-row" key={`payment:${p.id}`}>
              <header>
                <div className="manage-title">
                  <strong>
                    {p.amount_fen
                      ? `${person(p, p.payer_id)} → ${person(p, p.creditor_id)}`
                      : `${p.name_a} 与 ${p.name_b}`}
                  </strong>
                  <small>
                    {p.amount_fen ? "转账结清" : "对冲结清"} ·{" "}
                    <time>{date(p.created_at)}</time>
                  </small>
                </div>
                <div className="manage-amount">
                  <strong>
                    {p.amount_fen ? money(p.amount_fen) : "无需付款"}
                  </strong>
                  <Status value="paid" />
                </div>
              </header>
              <div className="manage-actions">
                <DetailButton
                  open={() => showNetting(p)}
                  label={`明细 · ${p.order_count} 张订单`}
                />
              </div>
            </article>
          ))}
          {legacy.map((o) => (
            <article className="manage-row" key={`order:${o.id}`}>
              <header>
                <div className="manage-title">
                  <strong>{o.account_name}</strong>
                  <small>{parties(o)}</small>
                  <small>{orderNumber(o)}</small>
                </div>
                <div className="manage-amount">
                  <strong>{money(o.amount_fen)}</strong>
                  <Status value={o.status} />
                </div>
              </header>
              <div className="manage-actions">
                <DetailButton open={() => showOrder(o.id)} />
                {o.status === "submitted" && (
                  <button
                    type="button"
                    className="primary"
                    disabled={!online || busy}
                    onClick={() => settleLegacy(o)}
                  >
                    标记已结清
                  </button>
                )}
              </div>
            </article>
          ))}
        </section>
      ) : (
        <Empty text="暂无账单" />
      )}
      <details className="manage-fold">
        <summary>
          原始订单 · {raw.length} 张
          <ChevronDown size={16} />
        </summary>
        <div className="manage-list">
          {raw.map((o) => (
            <button
              type="button"
              className="manage-order"
              key={o.id}
              disabled={!online}
              onClick={() => void showOrder(o.id)}
            >
              <span className="manage-title">
                <strong>{o.account_name}</strong>
                <small>{parties(o)}</small>
                <small>{orderNumber(o)}</small>
              </span>
              <span className="manage-amount">
                <strong>{money(o.amount_fen)}</strong>
                <Status value={o.status} />
              </span>
            </button>
          ))}
        </div>
      </details>
    </>
  );
}
