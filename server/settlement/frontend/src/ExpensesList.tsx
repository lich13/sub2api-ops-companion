import { memo } from "react";
import { Edit3 } from "./Icons";
import { money, shareMoney, sharePercent } from "./format";
import { Empty, SkeletonList, Status } from "./ui";
import type { ExpenseCalculation } from "./types";

export const ExpensesList = memo(function ExpensesList({
  items,
  actorId,
  isAdmin,
  loading = false,
  onDetail,
  onVoid,
  onEdit,
  onSettle,
}: {
  items: ExpenseCalculation[];
  actorId: number;
  isAdmin: boolean;
  loading?: boolean;
  onDetail: (item: ExpenseCalculation) => void;
  onVoid: (item: ExpenseCalculation) => void;
  onEdit: (item: ExpenseCalculation) => void;
  onSettle: (expenseId: number) => void;
}) {
  if (loading && !items.length) {
    return <SkeletonList rows={3} />;
  }
  return (
    <div className="expense-list">
      {items.map((item) => {
        const expense = item.expense;
        const mine = item.allocations.find((a) => a.user_id === actorId);
        return (
          <article className="expense-row" key={expense.id}>
            <div className="expense-main">
              <div className="expense-title">
                <strong>{expense.name}</strong>
                <span>{expense.incurred_on}</span>
              </div>
              <div className="expense-amount">
                <strong>{money(expense.cost_fen)}</strong>
                <Status value={expense.status || "open"} />
              </div>
            </div>
            <div className="expense-meta">
              <span>
                垫付人 <b>{item.creditor_name || "—"}</b>
              </span>
              <span>
                {isAdmin ? `${item.allocations.length} 人参与` : "我的分摊"}{" "}
                <b>
                  {mine
                    ? `${sharePercent(mine)} · ${shareMoney(mine)}`
                    : "—"}
                </b>
              </span>
            </div>
            <div className="expense-actions">
              <button className="text-button" onClick={() => onDetail(item)}>
                明细
              </button>
              {isAdmin && expense.status === "settled" && (
                <button className="text-button" onClick={() => onVoid(item)}>
                  作废重算
                </button>
              )}
              {isAdmin && expense.status === "open" && (
                <>
                  <button className="text-button" onClick={() => onEdit(item)}>
                    <Edit3 size={13} />
                    修改
                  </button>
                  <button
                    className="text-button primary-text"
                    onClick={() => onSettle(expense.id)}
                  >
                    结算
                  </button>
                </>
              )}
            </div>
          </article>
        );
      })}
      {!items.length && <Empty text="暂无固定费用" />}
    </div>
  );
});

export default ExpensesList;
