import { useSettlement } from "../context";
import { Loading, Placeholder } from "../ui";

/** 账号成本 › 固定费用：列表，及其编辑、结算、作废入口。 */
export function FixedExpensesSection() {
  const { filteredExpenses, expensesLoaded } = useSettlement();
  if (!expensesLoaded) return <Loading />;
  return (
    <Placeholder title="固定费用">
      {filteredExpenses.length} 笔固定费用
    </Placeholder>
  );
}
