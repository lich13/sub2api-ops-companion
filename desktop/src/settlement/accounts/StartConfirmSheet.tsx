import { SettlementSheet } from "../SettlementSheet";
import type { Cycle } from "../types";
import { Placeholder } from "../ui";

/** 确认估算出来的周期起点。确认后调用 `confirmed`。 */
export function StartConfirmSheet({
  cycle,
  close,
}: {
  cycle: Cycle;
  close: () => void;
  confirmed: () => Promise<void>;
}) {
  return (
    <SettlementSheet title="确认起点" eyebrow={cycle.name} close={close}>
      <Placeholder title="确认起点" />
    </SettlementSheet>
  );
}
