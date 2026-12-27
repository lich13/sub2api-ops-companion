import { ChevronDown } from "lucide-react";
import { useId, useState } from "react";
import { useSettlement } from "../context";
import { consumption, date, money, pendingShare } from "../format";
import { labelOf } from "../labels";
import { Fact, Facts } from "../settle/Facts";
import type { Account, Overview } from "../types";
import { Status } from "../ui";
import type { VisibleVendorGroup } from "../vendors";
import "./groups.css";

const basisNames = {
  matched_upstream: "已匹配上游扣费",
  local_consumption: "本地消费",
  manual_supplement: "上游扣费与手动补计",
};

type Totals = NonNullable<Overview["vendor_totals"]>[number]["members"];

/** What a member account costs, and what of it falls on the administrator. */
function memberCosts(
  group: VisibleVendorGroup,
  member: VisibleVendorGroup["members"][number],
  account: Account | undefined,
  totals: Totals,
) {
  const { period, last } = group;
  const cycle = last?.members?.find((c) => c.account_id === member.account_id);
  // The account may already be in another cycle than the one shown here.
  const live = cycle && account?.cycle?.id === cycle.id ? account : undefined;
  const readable = !!live && !live.data_error;
  const own = totals.find((t) => t.cycle_id === cycle?.id);
  const pending =
    !!period &&
    (own?.allocation_pending ?? account?.allocation_pending ?? true);
  const mine = live?.mine;
  return {
    cycle,
    cost: !cycle
      ? "—"
      : !period
        ? money(cycle.cost_fen)
        : pending || !readable
          ? "—"
          : money(live.cycle!.cost_fen),
    share: member.renewal_excluded
      ? "已选择删除，不续费"
      : !cycle
        ? "下期生效"
        : pending
          ? "待账单拆分"
          : !readable
            ? "—"
            : own?.amount_fen == null && mine && pendingShare(mine)
              ? "待定"
              : money(own?.amount_fen ?? mine?.amount_fen ?? 0),
    consumption:
      live?.total_consumption != null
        ? consumption(live.total_consumption)
        : "—",
    multiplier: live?.display?.cost_multiplier
      ? `${live.display.cost_multiplier}×`
      : "—",
  };
}

function GroupCard({
  group,
  accounts,
  calculated,
}: {
  group: VisibleVendorGroup;
  accounts: Map<number, Account>;
  /** The accounts that carry the calculation behind the open period. */
  calculated: Account[];
}) {
  const {
    online,
    overview,
    selected,
    toggleGroup,
    beginSettlement,
    manageVendor,
    showCycle,
  } = useSettlement();
  const [expanded, setExpanded] = useState(false);
  const bodyId = useId();
  const { vendor, period, last, members } = group;
  const cycleIds = period?.members?.map((c) => c.id) ?? [];
  const totals =
    overview.vendor_totals?.find((t) => t.id === period?.id)?.members ?? [];
  const basis = calculated[0]?.vendor_period;
  const warning = calculated
    .map((a) => a.data_error || a.cost_warning)
    .find(Boolean);
  return (
    <article className="group-card" aria-label={vendor.name}>
      <header>
        {period && (
          <label className="group-check">
            <input
              type="checkbox"
              aria-label={`选择账号组 ${vendor.name}`}
              disabled={!cycleIds.length}
              checked={
                cycleIds.length > 0 &&
                cycleIds.every((id) => selected.includes(id))
              }
              onChange={() => toggleGroup(cycleIds)}
            />
          </label>
        )}
        <button
          type="button"
          className="group-toggle"
          aria-expanded={expanded}
          aria-controls={bodyId}
          onClick={() => setExpanded((open) => !open)}
        >
          <span className="group-title">
            <strong>{vendor.name}</strong>
            {!period ? (
              <Status value="settled" label="待续费" />
            ) : period.start_confirmed ? (
              <Status value="open" />
            ) : (
              <Status value="pending" label="起点待确认" />
            )}
          </span>
          <ChevronDown size={18} />
        </button>
      </header>
      <div className="group-summary">
        <div>
          <small>{period ? "当期总成本" : "上期总成本"}</small>
          <b>{money(last?.cost_fen ?? vendor.cost_fen)}</b>
        </div>
        <div>
          <small>垫付人</small>
          <span>{last?.creditor_name || vendor.creditor_name || "—"}</span>
        </div>
      </div>
      <small>
        {members.length} 个账号
        {period ? ` · ${date(period.start)} 起` : " · 已结算／待续费"}
      </small>
      {warning && <p className="group-warning">{warning}</p>}
      <div id={bodyId} hidden={!expanded} className="group-body">
        {basis && (
          <Facts>
            <Fact label="分摊依据">{labelOf(basisNames, basis.basis)}</Fact>
            {basis.bill_end && (
              <Fact label="账单截止">{date(basis.bill_end)}</Fact>
            )}
          </Facts>
        )}
        {members.map((m) => {
          const account = accounts.get(m.account_id);
          const { cycle, ...costs } = memberCosts(group, m, account, totals);
          const name = account?.name || m.name;
          return (
            <section
              className="group-member"
              key={m.account_id}
              aria-label={name}
            >
              <header>
                <strong>{name}</strong>
                {cycle && (
                  <button
                    type="button"
                    aria-label={`${name}明细`}
                    onClick={() => void showCycle(cycle.id)}
                  >
                    明细
                  </button>
                )}
              </header>
              <dl>
                <div>
                  <dt>{period ? "账号预计成本" : "账号成本"}</dt>
                  <dd>{costs.cost}</dd>
                </div>
                <div>
                  <dt>{period ? "个人预计分摊" : "个人分摊"}</dt>
                  <dd>{costs.share}</dd>
                </div>
                <div>
                  <dt>原始消费</dt>
                  <dd>{costs.consumption}</dd>
                </div>
                <div>
                  <dt>{period ? "预估倍率" : "结算倍率"}</dt>
                  <dd>{costs.multiplier}</dd>
                </div>
              </dl>
            </section>
          );
        })}
        <div className="settlement-actions">
          <button type="button" onClick={() => manageVendor(vendor.id)}>
            管理账号组
          </button>
          {last && (
            <button
              type="button"
              disabled={!online}
              onClick={() => manageVendor(vendor.id, "add")}
            >
              添加账号
            </button>
          )}
          {period && (
            <button
              type="button"
              disabled={!online}
              onClick={() => manageVendor(vendor.id, "edit")}
            >
              修改组成本
            </button>
          )}
          {period ? (
            <button
              type="button"
              className="primary"
              disabled={!online || !cycleIds.length}
              onClick={() => beginSettlement(cycleIds)}
            >
              整组结算
            </button>
          ) : (
            last && (
              <button
                type="button"
                className="primary"
                disabled={!online}
                onClick={() => manageVendor(vendor.id, "renew")}
              >
                整组续费
              </button>
            )
          )}
        </div>
      </div>
    </article>
  );
}

/** 账号成本 › 账号费用：排在账号列表之前的账号组，及其成员周期。 */
export function VendorGroupsSection() {
  const { overview, visibleVendors } = useSettlement();
  if (!visibleVendors.length) return null;
  const accounts = new Map(overview.accounts.map((a) => [a.id, a]));
  const byPeriod = new Map<number, Account[]>();
  for (const a of overview.accounts) {
    if (!a.vendor_period) continue;
    const list = byPeriod.get(a.vendor_period.id);
    if (list) list.push(a);
    else byPeriod.set(a.vendor_period.id, [a]);
  }
  return (
    <div className="group-list">
      {visibleVendors.map((group) => (
        <GroupCard
          key={group.vendor.id}
          group={group}
          accounts={accounts}
          calculated={(group.period && byPeriod.get(group.period.id)) || []}
        />
      ))}
    </div>
  );
}
