import { useSettlement } from "../context";
import { Loading, Placeholder } from "../ui";

/** 管理 › 周期：全部周期的历史，可改周期、结算、作废。 */
export function CycleHistorySection() {
  const { history, historyLoaded } = useSettlement();
  if (!historyLoaded) return <Loading />;
  return <Placeholder title="周期">{history.length} 个周期</Placeholder>;
}
