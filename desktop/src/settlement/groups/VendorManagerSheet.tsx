import { useCallback, useState } from "react";
import { api } from "../api";
import { useSettlement } from "../context";
import { date, money } from "../format";
import { SettlementSheet } from "../SettlementSheet";
import type { Account, Catalog, Vendor, VendorPeriod } from "../types";
import { Empty, FormError, Status } from "../ui";
import { currentPeriod, type GroupAction } from "../vendors";
import {
  createDraft,
  hasSavedBasis,
  vendorDraft,
  type DraftAction,
  type GroupDraft,
} from "./draft";
import { GroupFormSheet } from "./GroupFormSheet";
import "./groups.css";

type OpenForm = (
  vendor: Vendor,
  action: Exclude<DraftAction, "create">,
  period?: VendorPeriod,
) => void;

/** One period of the history, with what can still be done to it. */
function PeriodRow({
  vendor,
  period,
  open,
  close,
}: {
  vendor: Vendor;
  period: VendorPeriod;
  open: OpenForm;
  close: () => void;
}) {
  const { online, beginSettlement, voidVendorPeriod } = useSettlement();
  const members = period.members ?? [];
  const range = period.end
    ? `${date(period.start)} — ${date(period.end)}`
    : `${date(period.start)} 起`;
  const status = period.status || "open";
  return (
    <li className="group-period">
      <header>
        <b>{money(period.cost_fen)}</b>
        {status === "open" && !period.start_confirmed ? (
          <Status value="pending" label="起点待确认" />
        ) : (
          <Status value={status} />
        )}
      </header>
      <span>{range}</span>
      <small>
        垫付人 {period.creditor_name || "—"} · {members.length} 个账号
        {hasSavedBasis(period) ? " · 已设账单依据" : ""}
        {status === "open" && period.bill_end
          ? ` · 账单截止 ${date(period.bill_end)}`
          : ""}
      </small>
      {status === "open" && (
        <div className="settlement-actions">
          {!period.start_confirmed && (
            <button
              type="button"
              disabled={!online}
              onClick={() => open(vendor, "confirm-start", period)}
            >
              确认起点
            </button>
          )}
          <button
            type="button"
            disabled={!online}
            onClick={() => open(vendor, "edit", period)}
          >
            整组配置
          </button>
          <button
            type="button"
            className="primary"
            disabled={!online || !members.length}
            onClick={() => {
              close();
              beginSettlement(members.map((c) => c.id));
            }}
          >
            整组结算
          </button>
        </div>
      )}
      {status === "settled" && (
        <div className="settlement-actions">
          <button
            type="button"
            disabled={!online || !members.length}
            onClick={() => {
              // The page shows a refused void, so the manager gives way to it.
              close();
              voidVendorPeriod({
                ...members[0],
                vendor_period_id: period.id,
                vendor_period_version: period.version,
                vendor_period_name: `${period.name} · ${range} · ${money(period.cost_fen)}`,
              });
            }}
          >
            整组作废
          </button>
        </div>
      )}
    </li>
  );
}

/** 账号组的新建、修改、追加成员、续期与归档。写入后用 `refresh` 重新读取，失败时它会抛出。 */
export function VendorManagerSheet({
  initialVendorId,
  initialAction,
  vendors,
  accounts,
  catalog,
  close,
  refresh,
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
  const { online, confirm } = useSettlement();
  const creditor = catalog.users[0]?.id ?? 0;
  const [form, setForm] = useState<GroupDraft | null>(() => {
    if (initialAction === "create") return createDraft(creditor);
    const vendor = vendors.find(
      (v) => v.id === initialVendorId && !v.archived_at,
    );
    return initialAction && vendor
      ? vendorDraft(vendor, initialAction, creditor)
      : null;
  });
  const [notice, setNotice] = useState("");
  const leave = useCallback((reason: string) => {
    setNotice(reason);
    setForm(null);
  }, []);
  if (form)
    return (
      <GroupFormSheet
        opened={form}
        vendors={vendors}
        accounts={accounts}
        catalog={catalog}
        leave={leave}
        close={close}
        refresh={refresh}
      />
    );

  const open: OpenForm = (vendor, action, period) => {
    setNotice("");
    setForm(vendorDraft(vendor, action, creditor, period?.id));
  };
  function archive(vendor: Vendor) {
    const names = (vendor.current_members ?? [])
      .filter((m) => !m.account_deleted)
      .map((m) => m.name)
      .join("、");
    // The page shows a refused archive, so the manager gives way to it.
    close();
    confirm({
      text: `归档「${vendor.name}」？${names ? `${names} 将恢复为待配置，` : "无存续成员，"}${vendor.periods.length} 期历史账目保留。`,
      action: () =>
        api(`/vendors/${vendor.id}/archive`, "POST", {
          version: vendor.version,
        }),
    });
  }
  const active = vendors.filter(
    (v) => !v.archived_at && (!initialVendorId || v.id === initialVendorId),
  );
  return (
    <SettlementSheet title="账号组管理" close={close}>
      <FormError error={notice} />
      {active.map((v) => {
        const current = currentPeriod(v);
        const settled = v.periods.length > 0 && !current;
        return (
          <section className="group-manage" key={v.id} aria-label={v.name}>
            <h3>{v.name}</h3>
            <div className="settlement-actions">
              {v.periods.length > 0 && (
                <button
                  type="button"
                  disabled={!online}
                  onClick={() => open(v, "add")}
                >
                  添加账号
                </button>
              )}
              {!current && (
                <button
                  type="button"
                  disabled={!online}
                  onClick={() => archive(v)}
                >
                  归档
                </button>
              )}
              {settled && (
                <button
                  type="button"
                  className="primary"
                  disabled={!online}
                  onClick={() => open(v, "renew")}
                >
                  整组续费
                </button>
              )}
            </div>
            <ul>
              {v.periods.map((p) => (
                <PeriodRow
                  key={p.id}
                  vendor={v}
                  period={p}
                  open={open}
                  close={close}
                />
              ))}
            </ul>
          </section>
        );
      })}
      {!active.length && <Empty text="暂无可管理的账号组" />}
    </SettlementSheet>
  );
}
