import { memo, useMemo } from "react";
import { ChevronDown } from "./Icons";
import { consumption, date, money, pendingShare } from "./format";
import { Status } from "./ui";
import type { Account, Overview, Vendor, VendorPeriod } from "./types";

export type GroupAction = "create" | "edit" | "add" | "renew";

export function expandVendorSelection(ids: number[], periods: VendorPeriod[]) {
  const selected = new Set(ids);
  for (const p of periods) {
    const members = p.members?.map((c) => c.id) || p.member_ids || [];
    if (members.some((id) => selected.has(id))) {
      for (const id of members) selected.add(id);
    }
  }
  return [...selected].sort((a, b) => a - b);
}

export function currentPeriod(v: Vendor) {
  return (
    v.periods.find((p) => p.status === "open" && !p.end) ||
    v.periods.find((p) => p.status === "open")
  );
}

export function groupCandidates(accounts: Account[]) {
  return accounts.filter(
    (a) =>
      a.kind === "unconfigured" &&
      !a.deleted &&
      !a.vendor_id &&
      a.cycle?.status !== "open",
  );
}

export function visibleVendorGroups(
  vendors: Vendor[],
  accounts: Account[],
  query: string,
  filter: string,
) {
  const q = query.trim().toLowerCase();
  const accountById = q ? new Map(accounts.map((a) => [a.id, a])) : null;
  return vendors
    .filter(
      (v) =>
        !v.archived_at &&
        (filter === "all" ||
          filter === "paid" ||
          (filter === "open" && currentPeriod(v))),
    )
    .flatMap((vendor) => {
      const period = currentPeriod(vendor);
      const last = period || vendor.periods[0];
      const members = (
        vendor.current_members ||
        last?.members?.map((c) => ({
          account_id: c.account_id,
          name: c.current_name || c.name,
          account_deleted: c.account_deleted,
          renewal_excluded: false,
        })) ||
        []
      ).filter((m) => !m.account_deleted);
      if (
        q &&
        !`${vendor.name} ${members
          .map((m) => accountById!.get(m.account_id)?.name || m.name)
          .join(" ")}`
          .toLowerCase()
          .includes(q)
      ) {
        return [];
      }
      return [{ vendor, period, last, members }];
    });
}

export const VendorGroups = memo(function VendorGroups({
  vendors,
  accounts,
  admin,
  query,
  filter,
  groups,
  onSettle,
  onManage,
  onDetail,
  totals,
  selected = [],
  onToggle,
}: {
  vendors: Vendor[];
  accounts: Account[];
  admin: boolean;
  query: string;
  filter: string;
  groups?: ReturnType<typeof visibleVendorGroups>;
  onSettle: (ids: number[]) => void;
  onManage: (id: number, action?: Exclude<GroupAction, "create">) => void;
  onDetail: (id: number) => void;
  totals?: Overview["vendor_totals"];
  selected?: number[];
  onToggle?: (ids: number[]) => void;
}) {
  const visible = useMemo(
    () => groups ?? visibleVendorGroups(vendors, accounts, query, filter),
    [groups, vendors, accounts, query, filter],
  );
  const accountById = useMemo(
    () => new Map(accounts.map((a) => [a.id, a])),
    [accounts],
  );
  const selectedSet = useMemo(() => new Set(selected), [selected]);
  const totalsByPeriod = useMemo(
    () =>
      new Map(
        (totals || []).map((t) => [
          t.id,
          new Map(t.members.map((m) => [m.cycle_id, m])),
        ]),
      ),
    [totals],
  );
  return (
    <div className="vendor-groups">
      {visible.map(({ vendor: v, period: p, last, members }) => {
        const cycleByAccount = new Map(
          (last?.members || []).map((c) => [c.account_id, c]),
        );
        const periodTotals = p ? totalsByPeriod.get(p.id) : undefined;
        return (
          <details className="vendor-group" key={v.id}>
            <summary>
              {admin && onToggle && p && (
                <label
                  className="vendor-check-wrap"
                  onClick={(e) => e.stopPropagation()}
                >
                  <input
                    type="checkbox"
                    aria-label={`选择账号组 ${v.name}`}
                    checked={
                      !!p.members?.length &&
                      p.members.every((c) => selectedSet.has(c.id))
                    }
                    onChange={() => onToggle(p.members?.map((c) => c.id) || [])}
                  />
                </label>
              )}
              <div className="vendor-heading">
                <div className="vendor-title-row">
                  <strong>{v.name}</strong>
                  {p ? (
                    p.start_confirmed ? (
                      <Status value="open" />
                    ) : (
                      <Status value="warning" label="起点待确认" />
                    )
                  ) : (
                    <Status value="settled" label="待续费" />
                  )}
                </div>
                <small>
                  {members.length} 个账号
                  {p ? ` · ${date(p.start)} 起` : " · 已结算／待续费"}
                </small>
              </div>
              <div className="vendor-total">
                <small>{p ? "当期总成本" : "上期总成本"}</small>
                <b className="amount">{money(last?.cost_fen ?? v.cost_fen)}</b>
              </div>
              <span className="vendor-creditor">
                {last?.creditor_name || v.creditor_name || "—"}
              </span>
              <ChevronDown size={16} />
            </summary>
            <div className="vendor-members">
              {members.map((m) => {
                const c = cycleByAccount.get(m.account_id);
                const a = accountById.get(m.account_id);
                const personal = c ? periodTotals?.get(c.id) : undefined;
                const pending =
                  !!p &&
                  (personal?.allocation_pending ??
                    a?.allocation_pending ??
                    true);
                const matchedCycle = c && a?.cycle?.id === c.id;
                const share = m.renewal_excluded
                  ? "已选择删除，不续费"
                  : !c
                    ? "下期生效"
                    : pending
                      ? "待账单拆分"
                      : !matchedCycle || a?.data_error
                        ? "—"
                        : personal?.amount_fen == null &&
                            a?.mine &&
                            pendingShare(a.mine)
                          ? "待定"
                          : money(
                              personal?.amount_fen ?? a?.mine?.amount_fen ?? 0,
                            );
                const multiplier = matchedCycle
                  ? a?.display?.cost_multiplier
                  : null;
                return (
                  <div key={m.account_id}>
                    <div>
                      <strong>{a?.name || m.name}</strong>
                      <small>
                        {p ? "个人预计分摊" : "个人分摊"} ·{" "}
                        <span className="amount">{share}</span>
                      </small>
                    </div>
                    <div className="vendor-member-stats">
                      <small>原始消费</small>
                      <span className="amount">
                        {matchedCycle && a?.total_consumption != null
                          ? consumption(a.total_consumption)
                          : "—"}
                      </span>
                    </div>
                    <div className="vendor-member-stats">
                      <small>{p ? "预估倍率" : "结算倍率"}</small>
                      <span className="amount">
                        {multiplier ? `${multiplier}×` : "—"}
                      </span>
                    </div>
                    {c ? (
                      <button
                        className="text-button"
                        onClick={() => onDetail(c.id)}
                      >
                        明细
                      </button>
                    ) : (
                      <span />
                    )}
                  </div>
                );
              })}
            </div>
            {admin && (
              <div className="row-actions vendor-actions">
                <button
                  className="text-button"
                  onClick={() => onManage(v.id)}
                >
                  管理账号组
                </button>
                {!!last && (
                  <button
                    className="text-button"
                    onClick={() => onManage(v.id, "add")}
                  >
                    添加账号
                  </button>
                )}
                {p ? (
                  <>
                    <button
                      className="text-button"
                      onClick={() => onManage(v.id, "edit")}
                    >
                      修改组成本
                    </button>
                    <button
                      className="text-button primary-text"
                      onClick={() =>
                        onSettle(p.members?.map((c) => c.id) || [])
                      }
                    >
                      整组结算
                    </button>
                  </>
                ) : (
                  !!last && (
                    <button
                      className="text-button primary-text"
                      onClick={() => onManage(v.id, "renew")}
                    >
                      整组续费
                    </button>
                  )
                )}
              </div>
            )}
          </details>
        );
      })}
    </div>
  );
});
