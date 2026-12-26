import type { Calculation, Cycle } from "../types";
import { Placeholder } from "../ui";

/**
 * 单个账号周期的账单导入：选 CSV、预览、确认，以及未匹配记录导出。
 * 确认后调用 `onConfirmed`；有未确认的草稿时用 `onDraftChange` 告知结算面板。
 */
export function CycleBillPanel({
  cycle,
}: {
  cycle: Cycle;
  /** The settlement preview of this cycle, once there is one. */
  calculation?: Calculation;
  /** The cutoff the bill is matched up to. */
  end: string;
  onConfirmed: () => Promise<void>;
  onDraftChange?: (dirty: boolean) => void;
}) {
  return <Placeholder title="账单导入">{cycle.name}</Placeholder>;
}
