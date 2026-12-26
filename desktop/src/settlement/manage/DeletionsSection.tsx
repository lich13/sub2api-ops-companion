import { useSettlement } from "../context";
import { Loading, Placeholder } from "../ui";

/** 管理 › 账号删除：结算后待删除账号的任务，可重试或取消。 */
export function DeletionsSection() {
  const { deletions, deletionsLoaded } = useSettlement();
  if (!deletionsLoaded) return <Loading />;
  return (
    <Placeholder title="账号删除">{deletions.length} 个删除任务</Placeholder>
  );
}
