import { useState } from "react";
import { useSettlement } from "../context";
import { date } from "../format";
import { SettlementSheet } from "../SettlementSheet";
import type { Cycle } from "../types";
import { StartConfirmation } from "./StartConfirmation";

/** 确认估算出来的周期起点。确认后调用 `confirmed`。 */
export function StartConfirmSheet({
  cycle,
  close,
  confirmed,
}: {
  cycle: Cycle;
  close: () => void;
  confirmed: () => Promise<void>;
}) {
  const { cycles } = useSettlement();
  const [state, setState] = useState({ busy: false, dirty: false });
  // Polling may have read a newer version since the sheet was opened.
  const latest = cycles.get(cycle.id) ?? cycle;
  return (
    <SettlementSheet
      title="确认起点"
      eyebrow={latest.name}
      busy={state.busy}
      dirty={state.dirty}
      close={close}
    >
      <p className="start-confirm-result">当前估算：{date(latest.start)}</p>
      <StartConfirmation
        cycle={latest}
        startLower={latest.start_lower}
        onConfirmed={confirmed}
        onStateChange={setState}
      />
    </SettlementSheet>
  );
}
