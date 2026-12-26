import { CycleBillPanel } from "../bill/CycleBillPanel";
import { VendorBillPanel } from "../bill/VendorBillPanel";
import { SettlementSheet } from "../SettlementSheet";
import type { Catalog, Cycle, VendorPeriod } from "../types";
import { Placeholder } from "../ui";

/**
 * 结算预览与出单：选中的周期（含整组账号组）或固定费用。
 * 账单导入的 `CycleBillPanel`、`VendorBillPanel` 挂在这里。出单后调用 `done`。
 */
export function SettleSheet({
  ids,
  expenseIds,
  cycles,
  vendorPeriods,
  close,
}: {
  /** Cycle IDs, already expanded to whole account groups. */
  ids: number[];
  expenseIds: number[];
  /** Changes when a fixed expense being settled is edited elsewhere. */
  expenseRevision: string;
  /** The cycles behind `ids`, in their newest known version. */
  cycles: Cycle[];
  vendorPeriods: VendorPeriod[];
  archivedVendorIds: Set<number>;
  catalog: Catalog;
  done: (message?: string) => void;
  close: () => void;
}) {
  const cutoff = new Date().toISOString();
  const periods = vendorPeriods.filter((p) =>
    cycles.some((c) => c.vendor_period_id === p.id),
  );
  return (
    <SettlementSheet title="结算" close={close}>
      <Placeholder title="结算预览与出单">
        {ids.length} 个周期 · {expenseIds.length} 笔固定费用
      </Placeholder>
      {periods.map((period) => (
        <VendorBillPanel
          key={period.id}
          period={period}
          cycles={cycles.filter((c) => c.vendor_period_id === period.id)}
          end={period.end || cutoff}
          onConfirmed={async () => {}}
        />
      ))}
      {cycles
        .filter((c) => c.vendor_period_id == null)
        .map((cycle) => (
          <CycleBillPanel
            key={cycle.id}
            cycle={cycle}
            end={cycle.end || cutoff}
            onConfirmed={async () => {}}
          />
        ))}
    </SettlementSheet>
  );
}
