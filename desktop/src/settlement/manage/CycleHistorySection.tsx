import { useMemo } from "react";
import { useSettlement } from "../context";
import { money } from "../format";
import type { Cycle } from "../types";
import { Empty, Loading, Status } from "../ui";
import { DetailButton, Range } from "./shared";

/** Open cycles are ticked for a combined settlement; an account group is ticked as a whole. */
function CycleRow({ cycle: c }: { cycle: Cycle }) {
  const settlement = useSettlement();
  const { history, selected, archivedVendorIds, online, busy } = settlement;
  const open = c.status === "open";
  const grouped = c.vendor_period_id != null;
  const checked = open && selected.includes(c.id);
  const blocked = !online || busy;
  const title = (
    <>
      <strong>{c.name}</strong>
      <small>
        {c.vendor_period_name ? `账号组「${c.vendor_period_name}」 · ` : ""}
        垫付人 {c.creditor_name || "—"}
      </small>
    </>
  );
  return (
    <article className={`manage-row${checked ? " selected" : ""}`}>
      <header>
        {open ? (
          <label className="manage-title">
            <input
              type="checkbox"
              checked={checked}
              aria-label={
                grouped
                  ? `选择账号组「${c.vendor_period_name || c.name}」`
                  : `选择周期「${c.name}」`
              }
              onChange={() => {
                if (!grouped) settlement.toggle(c.id);
                else
                  settlement.toggleGroup(
                    history
                      .filter(
                        (x) =>
                          x.status === "open" &&
                          x.vendor_period_id === c.vendor_period_id,
                      )
                      .map((x) => x.id),
                  );
              }}
            />
            {title}
          </label>
        ) : (
          <div className="manage-title">{title}</div>
        )}
        <div className="manage-amount">
          <strong>
            {c.allocation_pending ? "待账单拆分" : money(c.cost_fen)}
          </strong>
          <Status value={c.status} />
        </div>
      </header>
      <p className="manage-note">
        <Range start={c.start} end={c.end} />
      </p>
      {c.cost_kind === "estimated" && (
        <p className="manage-note warn">历史待确认成本</p>
      )}
      {open && !c.start_confirmed && (
        <p className="manage-note warn">起点未确认</p>
      )}
      {!!c.start_locked && <p className="manage-note">起点已锁定</p>}
      {!!c.drift && <p className="manage-note warn">消费记录有差异</p>}
      <div className="manage-actions">
        <DetailButton open={() => settlement.showCycle(c.id)} />
        {grouped &&
          !(c.vendor_id != null && archivedVendorIds.has(c.vendor_id)) && (
            <button
              type="button"
              disabled={blocked}
              onClick={() => settlement.manageVendor(c.vendor_id ?? undefined)}
            >
              整组管理
            </button>
          )}
        {open && !grouped && (
          <button
            type="button"
            disabled={blocked}
            onClick={() => settlement.editCycle(undefined, c)}
          >
            修改
          </button>
        )}
        {open && (
          <button
            type="button"
            disabled={blocked}
            onClick={() => settlement.beginSettlement([c.id])}
          >
            {grouped ? "整组结算" : "结算"}
          </button>
        )}
        {c.status === "settled" &&
          (!grouped || c.vendor_period_version != null) && (
            <button
              type="button"
              className="danger-text"
              disabled={blocked}
              onClick={() =>
                grouped
                  ? settlement.voidVendorPeriod(c)
                  : settlement.voidCycle(c)
              }
            >
              {grouped ? "整组作废" : "作废"}
            </button>
          )}
      </div>
    </article>
  );
}

/** 管理 › 周期：全部周期的历史，可改周期、结算、作废。 */
export function CycleHistorySection() {
  const {
    history,
    historyLoaded,
    query,
    filter,
    selected,
    online,
    busy,
    beginSettlement,
    clearSelection,
  } = useSettlement();
  const cycles = useMemo(() => {
    const q = query.trim().toLowerCase();
    return history.filter(
      (c) =>
        (filter === "all" || c.status === filter) &&
        `${c.name} ${c.vendor_period_name || ""} ${c.creditor_name || ""} ${c.id}`
          .toLowerCase()
          .includes(q),
    );
  }, [history, query, filter]);
  // A cycle settled elsewhere since it was ticked no longer counts.
  const chosen = history.flatMap((c) =>
    c.status === "open" && selected.includes(c.id) ? [c.id] : [],
  );
  if (!historyLoaded) return online ? <Loading /> : null;
  return (
    <>
      {cycles.length ? (
        <section className="manage-list" aria-label="周期">
          {cycles.map((c) => (
            <CycleRow cycle={c} key={c.id} />
          ))}
        </section>
      ) : (
        <Empty text="暂无周期" />
      )}
      {chosen.length > 0 && (
        <div className="manage-selection" role="group" aria-label="已选周期">
          <span>已选 {chosen.length} 个周期</span>
          <button type="button" onClick={clearSelection}>
            清空
          </button>
          <button
            type="button"
            className="primary"
            disabled={!online || busy}
            onClick={() => beginSettlement(chosen)}
          >
            批量结算
          </button>
        </div>
      )}
    </>
  );
}
