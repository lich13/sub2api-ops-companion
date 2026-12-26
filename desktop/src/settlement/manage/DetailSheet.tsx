import type { DetailState } from "../context";
import { Allocation } from "../settle/Allocation";
import { SettlementSheet } from "../SettlementSheet";
import { Placeholder } from "../ui";

function detailTitle(detail: DetailState) {
  if ("netting" in detail) return "对冲明细";
  if (detail.order) return "订单明细";
  return "source_type" in detail.snapshot ? "固定费用明细" : "周期明细";
}

/** 周期、订单、固定费用或对冲的明细。 */
export function DetailSheet({
  detail,
  close,
}: {
  detail: DetailState;
  close: () => void;
}) {
  const title = detailTitle(detail);
  return (
    <SettlementSheet title={title} close={close}>
      {"netting" in detail ? (
        <Placeholder title={title}>
          {detail.netting.orders.length} 张订单
        </Placeholder>
      ) : (
        <Allocation value={detail.snapshot} />
      )}
    </SettlementSheet>
  );
}
