import { useSettlement } from "../context";
import { Placeholder } from "../ui";

/** 管理 › 运行状态：同步与核对状态、上游来源，自行读取 `/operations/status`。 */
export function OperationStatusSection() {
  const { enabled } = useSettlement();
  return (
    <Placeholder title="运行状态与上游来源">
      {enabled ? "尚未实现" : "已暂停读取"}
    </Placeholder>
  );
}
