import type { Cycle, VendorPeriod } from "../types";
import { Placeholder } from "../ui";

/**
 * 账号组周期的账单导入：起点、CSV 预览与确认、人工补计、未匹配记录导出。
 * 确认后调用 `onConfirmed`；有未确认的草稿时用 `onDraftChange` 告知结算面板。
 */
export function VendorBillPanel({
  period,
  cycles,
}: {
  period: VendorPeriod;
  /** The member cycles of this period. */
  cycles: Cycle[];
  /** The cutoff the bill is matched up to. */
  end: string;
  onConfirmed: () => Promise<void>;
  onDraftChange?: (dirty: boolean) => void;
}) {
  return (
    <Placeholder title="账号组账单导入">
      {period.name} · {cycles.length} 个账号
    </Placeholder>
  );
}
