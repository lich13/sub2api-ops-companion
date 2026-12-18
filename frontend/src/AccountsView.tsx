import { memo, useMemo } from "react";
import { ChevronRight, CircleAlert, Edit3 } from "./Icons";
import { date, money, pendingShare, shareMoney } from "./format";
import { Empty, Status } from "./ui";
import type { Account, Cycle } from "./types";

export const AccountsTable = memo(function AccountsTable({
  accounts,
  isAdmin,
  syncError,
  hasActiveVendors,
  selected,
  selectableCycleIds,
  allVisibleSelected,
  onToggleAll,
  onToggle,
  onConfirmStart,
  onUpgrade,
  onEditCycle,
  onSettle,
  onDetail,
}: {
  accounts: Account[];
  isAdmin: boolean;
  syncError: string | null;
  hasActiveVendors: boolean;
  selected: number[];
  selectableCycleIds: number[];
  allVisibleSelected: boolean;
  onToggleAll: () => void;
  onToggle: (id: number) => void;
  onConfirmStart: (cycle: Cycle) => void;
  onUpgrade: (account: Account) => void;
  onEditCycle: (account: Account, cycle?: Cycle) => void;
  onSettle: (ids: number[]) => void;
  onDetail: (cycleId: number) => void;
}) {
  const selectedSet = useMemo(() => new Set(selected), [selected]);
  return (
    <div className="table-shell">
      <table className="accounts-table">
        <thead>
          <tr>
            {isAdmin && (
              <th className="check-cell">
                <input
                  type="checkbox"
                  aria-label="全选当前可结算项"
                  disabled={!selectableCycleIds.length}
                  checked={allVisibleSelected}
                  onChange={onToggleAll}
                />
              </th>
            )}
            <th>账号 / 周期</th>
            <th className="numeric">成本</th>
            <th>垫付人</th>
            <th className="numeric">我的占比</th>
            <th className="numeric">预计分摊</th>
            <th>状态</th>
            <th className="action-cell">操作</th>
          </tr>
        </thead>
        <tbody>
          {accounts.map((a) => (
            <tr
              key={a.id}
              className={a.kind !== "paid" ? "compact-account" : undefined}
            >
              {isAdmin && (
                <td className="check-cell">
                  {a.kind === "paid" && a.cycle?.status === "open" && (
                    <input
                      aria-label={`选择 ${a.name}`}
                      type="checkbox"
                      checked={!!a.cycle && selectedSet.has(a.cycle.id)}
                      onChange={() => a.cycle && onToggle(a.cycle.id)}
                    />
                  )}
                </td>
              )}
              <td data-label="账号" className="account-name">
                <div className="account-title">
                  <div>
                    <strong>{a.name}</strong>
                    <small>
                      {a.kind === "free"
                        ? "免费资源"
                        : a.kind === "paid" && a.cycle
                          ? `${!a.start_confirmed && a.start_mode === "date_estimate" ? "约 " + date(a.start_lower) + " — " + date(a.start_upper) : !a.start_confirmed && a.start_mode === "minute_estimate" ? "约 " + date(a.start_lower, "minute") : date(a.cycle.start)}${a.cycle.end ? " — " + date(a.cycle.end) : " 起"}`
                          : a.platform || "—"}
                    </small>
                    {a.deleted && (
                      <small className="warning-text">
                        主站已删除 · 待结清本期
                      </small>
                    )}
                  </div>
                </div>
              </td>
              <td data-label="成本" className="numeric amount">
                {a.kind === "paid" && a.cycle ? (
                  <>
                    {a.cycle.cost_kind === "estimated" && (
                      <span className="cost-kind">待重新配置</span>
                    )}
                    {a.allocation_pending ? "待账单拆分" : money(a.cycle.cost_fen)}
                  </>
                ) : (
                  "—"
                )}
              </td>
              <td data-label="垫付人">
                {a.kind !== "paid" ? "—" : a.creditor_name || "—"}
              </td>
              <td data-label="我的占比" className="numeric">
                {a.kind !== "paid" ||
                !a.cycle ||
                a.data_error ||
                a.allocation_pending ? (
                  "—"
                ) : a.mine && pendingShare(a.mine) ? (
                  "待定"
                ) : (
                  <div className="share-meter">
                    <span>
                      {(Number(a.mine?.share || 0) * 100).toFixed(2)}%
                    </span>
                    <div>
                      <i
                        style={{
                          width: `${Math.min(100, Number(a.mine?.share || 0) * 100)}%`,
                        }}
                      />
                    </div>
                  </div>
                )}
              </td>
              <td data-label="预计分摊" className="numeric">
                <strong className="amount">
                  {a.allocation_pending
                    ? "待账单拆分"
                    : a.kind !== "paid" ||
                        !a.cycle ||
                        a.data_error ||
                        (syncError && a.cycle.status === "open")
                      ? "—"
                      : a.mine
                        ? shareMoney(a.mine)
                        : money(0)}
                </strong>
                {a.mine?.self_covered && a.kind === "paid" && (
                  <small>自行承担</small>
                )}
              </td>
              <td data-label="状态">
                {a.kind === "unconfigured" ? (
                  <span className="status">待配置</span>
                ) : a.kind === "free" ? (
                  <span className="status">免费</span>
                ) : a.data_error ? (
                  <span className="status warning">
                    <CircleAlert size={12} />
                    记录不完整
                  </span>
                ) : a.start_warning ? (
                  <span className="status warning">
                    <CircleAlert size={12} />
                    起点未确认
                  </span>
                ) : a.cost_warning ? (
                  <span className="status warning">
                    <CircleAlert size={12} />
                    {a.cost_warning}
                  </span>
                ) : a.drift ? (
                  <span className="status warning">
                    <CircleAlert size={12} />
                    记录有差异
                  </span>
                ) : (
                  <Status value={a.cycle?.status || "open"} />
                )}
              </td>
              <td className="action-cell">
                {isAdmin && (
                  <div className="row-actions">
                    {a.cycle?.status === "open" && !a.start_confirmed && (
                      <button
                        className="text-button"
                        onClick={() => onConfirmStart(a.cycle!)}
                      >
                        确认起点
                      </button>
                    )}
                    {a.kind === "free" ? (
                      <button
                        className="text-button primary-text"
                        onClick={() => onUpgrade(a)}
                      >
                        升级付费
                      </button>
                    ) : !a.deleted || a.cycle?.status === "open" ? (
                      <button
                        className="text-button"
                        onClick={() =>
                          onEditCycle(
                            a,
                            a.cycle?.status === "open" ? a.cycle : undefined,
                          )
                        }
                      >
                        {a.cycle?.status === "open" ? (
                          <>
                            <Edit3 size={13} />
                            修改成本
                          </>
                        ) : a.kind === "unconfigured" ? (
                          "配置"
                        ) : (
                          "新周期"
                        )}
                      </button>
                    ) : null}
                    {a.kind === "paid" && a.cycle?.status === "open" && (
                      <button
                        className="text-button primary-text"
                        onClick={() => onSettle([a.cycle!.id])}
                      >
                        结算
                      </button>
                    )}
                  </div>
                )}
                {a.cycle && (
                  <button
                    className="icon-button"
                    aria-label={`${a.name} 周期明细`}
                    onClick={() => onDetail(a.cycle!.id)}
                  >
                    <ChevronRight size={17} />
                  </button>
                )}
              </td>
            </tr>
          ))}
        </tbody>
      </table>
      {!accounts.length && (
        <Empty text={hasActiveVendors ? "暂无独立账号" : "暂无账号成本"} />
      )}
    </div>
  );
});
