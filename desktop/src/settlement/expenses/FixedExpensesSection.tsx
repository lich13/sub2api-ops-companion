import { useSettlement } from "../context";
import { money, shareMoney, sharePercent } from "../format";
import { labelOf } from "../labels";
import type { ExpenseCalculation } from "../types";
import { Empty, Loading, Status } from "../ui";
import "./expenses.css";

const modeNames = { equal: "等额", custom: "自定义比例" };

function ExpenseCard({ item }: { item: ExpenseCalculation }) {
  const { me, online, showExpense, editExpense, settleExpense, voidExpense } =
    useSettlement();
  const { expense, allocations } = item;
  const status = expense.status || "open";
  const mine = allocations.find((a) => a.user_id === me.id);
  return (
    <article className="expense-card" aria-label={expense.name}>
      <header>
        <strong>{expense.name}</strong>
        <Status value={status} />
      </header>
      <b className="expense-amount">{money(expense.cost_fen)}</b>
      <dl>
        <div>
          <dt>日期</dt>
          <dd>{expense.incurred_on}</dd>
        </div>
        <div>
          <dt>垫付人</dt>
          <dd>{item.creditor_name || "—"}</dd>
        </div>
        <div>
          <dt>{allocations.length} 人参与</dt>
          <dd>{labelOf(modeNames, expense.allocation_mode)}</dd>
        </div>
        <div>
          <dt>我的分摊</dt>
          <dd>{mine ? `${sharePercent(mine)} · ${shareMoney(mine)}` : "—"}</dd>
        </div>
      </dl>
      <div className="settlement-actions">
        <button type="button" onClick={() => showExpense(item)}>
          明细
        </button>
        {status === "settled" && (
          <button
            type="button"
            disabled={!online}
            onClick={() => voidExpense(item)}
          >
            作废重算
          </button>
        )}
        {status === "open" && (
          <>
            <button
              type="button"
              disabled={!online}
              onClick={() => editExpense(item)}
            >
              修改
            </button>
            <button
              type="button"
              className="primary"
              disabled={!online || item.can_settle === false}
              onClick={() => settleExpense(expense.id)}
            >
              结算
            </button>
          </>
        )}
      </div>
    </article>
  );
}

/** 账号成本 › 固定费用：列表，及其编辑、结算、作废入口。 */
export function FixedExpensesSection() {
  const { expenses, filteredExpenses, expensesLoaded } = useSettlement();
  if (!expensesLoaded) return <Loading />;
  if (!filteredExpenses.length)
    return (
      <Empty text={expenses.length ? "没有匹配的固定费用" : "暂无固定费用"} />
    );
  return (
    <div className="expense-list">
      {filteredExpenses.map((item) => (
        <ExpenseCard key={item.expense.id} item={item} />
      ))}
    </div>
  );
}
