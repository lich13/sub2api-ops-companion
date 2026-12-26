import { useSettlement } from "../context";
import { Placeholder } from "../ui";

/** 账号成本 › 账号费用：不在账号组内的账号，及其周期、起点确认与结算入口。 */
export function AccountCostSection() {
  const { filteredAccounts, selected } = useSettlement();
  return (
    <Placeholder title="账号费用">
      {filteredAccounts.length} 个账号 · 已选 {selected.length} 个周期
    </Placeholder>
  );
}
