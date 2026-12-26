import { SettlementSheet } from "../SettlementSheet";
import type { Account, Catalog, Vendor } from "../types";
import type { GroupAction } from "../vendors";
import { Placeholder } from "../ui";

const titles: Record<GroupAction, string> = {
  create: "新建账号组",
  edit: "修改账号组",
  add: "追加账号",
  renew: "续期账号组",
};

/** 账号组的新建、修改、追加成员、续期与归档。写入后用 `refresh` 重新读取，失败时它会抛出。 */
export function VendorManagerSheet({
  initialVendorId,
  initialAction,
  vendors,
  close,
}: {
  initialVendorId?: number;
  initialAction?: GroupAction;
  /** With every period and its members, not the summary the account view shows. */
  vendors: Vendor[];
  accounts: Account[];
  catalog: Catalog;
  close: () => void;
  refresh: () => Promise<void>;
}) {
  const title = initialAction ? titles[initialAction] : "账号组";
  return (
    <SettlementSheet
      title={title}
      eyebrow={vendors.find((v) => v.id === initialVendorId)?.name}
      close={close}
    >
      <Placeholder title={title} />
    </SettlementSheet>
  );
}
