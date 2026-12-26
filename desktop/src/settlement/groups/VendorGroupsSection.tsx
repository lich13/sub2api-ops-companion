import { useSettlement } from "../context";
import { Placeholder } from "../ui";

/** 账号成本 › 账号费用：排在账号列表之前的账号组，及其成员周期。 */
export function VendorGroupsSection() {
  const { visibleVendors } = useSettlement();
  if (!visibleVendors.length) return null;
  return (
    <Placeholder title="账号组">{visibleVendors.length} 个账号组</Placeholder>
  );
}
