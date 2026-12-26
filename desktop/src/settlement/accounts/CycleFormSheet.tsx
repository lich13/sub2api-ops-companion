import { SettlementSheet } from "../SettlementSheet";
import type { Account, Catalog, Cycle } from "../types";
import { Placeholder } from "../ui";

/** 开周期、改周期，或把免费／待配置账号改为付费。保存后调用 `done`。 */
export function CycleFormSheet({
  account,
  cycle,
  upgrade = false,
  close,
}: {
  account?: Account;
  cycle?: Cycle;
  upgrade?: boolean;
  catalog: Catalog;
  done: () => void;
  close: () => void;
}) {
  const title = upgrade ? "配置为付费" : cycle ? "修改周期" : "新增付费周期";
  return (
    <SettlementSheet
      title={title}
      eyebrow={account?.name ?? cycle?.name}
      close={close}
    >
      <Placeholder title={title} />
    </SettlementSheet>
  );
}
