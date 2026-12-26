import { SettlementSheet } from "../SettlementSheet";
import type { Catalog, ExpenseCalculation } from "../types";
import { Placeholder } from "../ui";

/** 新增或修改固定费用。保存后调用 `done`。 */
export function ExpenseFormSheet({
  expense,
  close,
}: {
  expense?: ExpenseCalculation;
  catalog: Catalog;
  done: () => void;
  close: () => void;
}) {
  const title = expense ? "修改固定费用" : "新增固定费用";
  return (
    <SettlementSheet
      title={title}
      eyebrow={expense?.expense.name}
      close={close}
    >
      <Placeholder title={title} />
    </SettlementSheet>
  );
}
