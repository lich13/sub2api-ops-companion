import { memo, useMemo } from "react";
import { date, money } from "./format";
import { Empty, FormError, SkeletonList, SkeletonTable, Status } from "./ui";
import type { Cycle, DeletionJob } from "./types";

const deletionLabels: Record<string, string> = {
  queued: "等待删除",
  running: "删除中",
  verify: "等待核验",
  failed: "删除未完成",
};

const deletionStatusTone: Record<string, string> = {
  queued: "pending",
  running: "open",
  verify: "warning",
  failed: "warning",
};

export const ManageCyclesTable = memo(function ManageCyclesTable({
  cycles,
  loading = false,
  query = "",
  filter = "all",
  archivedVendorIds,
  onDetail,
  onManageVendor,
  onEditCycle,
  onSettle,
  onVoid,
  onVoidVendor,
}: {
  cycles: Cycle[];
  loading?: boolean;
  query?: string;
  filter?: string;
  archivedVendorIds?: Set<number>;
  onDetail: (cycleId: number) => void;
  onManageVendor: (vendorId?: number) => void;
  onEditCycle: (cycle: Cycle) => void;
  onSettle: (ids: number[]) => void;
  onVoid: (cycle: Cycle) => void;
  onVoidVendor?: (cycle: Cycle) => void;
}) {
  const filteredCycles = useMemo(() => {
    const q = query.trim().toLowerCase();
    return cycles.filter((c) => {
      if (filter !== "all" && c.status !== filter) return false;
      if (
        q &&
        !`${c.name} ${c.vendor_period_name || ""} ${c.creditor_name || ""} ${c.id}`
          .toLowerCase()
          .includes(q)
      ) {
        return false;
      }
      return true;
    });
  }, [cycles, query, filter]);

  if (loading && !cycles.length) {
    return <SkeletonTable rows={4} />;
  }

  return (
    <div className="table-shell">
      <table className="history-table">
        <thead>
          <tr>
            <th>账号 / 周期</th>
            <th className="numeric">成本</th>
            <th>垫付人</th>
            <th>状态</th>
            <th className="action-cell">操作</th>
          </tr>
        </thead>
        <tbody>
          {filteredCycles.map((c) => {
            const vendorArchived =
              c.vendor_id != null && archivedVendorIds?.has(c.vendor_id);
            return (
              <tr key={c.id}>
                <td data-label="账号">
                  <strong>{c.name}</strong>
                  <small>
                    {c.vendor_period_name ? `${c.vendor_period_name} · ` : ""}
                    {date(c.start)} — {date(c.end)}
                  </small>
                </td>
                <td data-label="成本" className="numeric amount">
                  {c.cost_kind === "estimated" && (
                    <span className="cost-kind">历史待确认成本</span>
                  )}
                  {c.allocation_pending ? "待账单拆分" : money(c.cost_fen)}
                </td>
                <td data-label="垫付人">{c.creditor_name || "—"}</td>
                <td data-label="状态">
                  <Status value={c.status} />
                  {c.status === "open" && !c.start_confirmed && (
                    <small className="warning-text">起点未确认</small>
                  )}
                  {!!c.start_locked && (
                    <small className="locked-start">起点已锁定</small>
                  )}
                  {!!c.drift && (
                    <small className="warning-text">消费记录有差异</small>
                  )}
                </td>
                <td className="action-cell">
                  <button
                    className="text-button"
                    onClick={() => onDetail(c.id)}
                  >
                    明细
                  </button>
                  {c.vendor_period_id ? (
                    <>
                      {!vendorArchived && (
                        <button
                          className="text-button"
                          onClick={() =>
                            onManageVendor(c.vendor_id ?? undefined)
                          }
                        >
                          整组管理
                        </button>
                      )}
                      {c.status === "open" && (
                        <button
                          className="text-button primary-text"
                          onClick={() => onSettle([c.id])}
                        >
                          整组结算
                        </button>
                      )}
                      {c.status === "settled" &&
                        c.vendor_period_version != null &&
                        onVoidVendor && (
                          <button
                            className="text-button danger"
                            onClick={() => onVoidVendor(c)}
                          >
                            整组作废
                          </button>
                        )}
                    </>
                  ) : c.status === "open" ? (
                    <>
                      <button
                        className="text-button"
                        onClick={() => onEditCycle(c)}
                      >
                        修改
                      </button>
                      <button
                        className="text-button primary-text"
                        onClick={() => onSettle([c.id])}
                      >
                        结算
                      </button>
                    </>
                  ) : (
                    <button
                      className="text-button danger"
                      onClick={() => onVoid(c)}
                    >
                      作废
                    </button>
                  )}
                </td>
              </tr>
            );
          })}
        </tbody>
      </table>
      {!filteredCycles.length && <Empty text="暂无周期" />}
    </div>
  );
});

export const DeletionsList = memo(function DeletionsList({
  deletions,
  loading = false,
  busy,
  onRetry,
  onCancel,
}: {
  deletions: DeletionJob[];
  loading?: boolean;
  busy: boolean;
  onRetry: (job: DeletionJob) => void;
  onCancel: (job: DeletionJob) => void;
}) {
  const active = useMemo(
    () => deletions.filter((j) => !["done", "cancelled"].includes(j.status)),
    [deletions],
  );
  if (loading && !deletions.length) {
    return <SkeletonList rows={3} />;
  }
  return (
    <div className="deletion-list">
      {active.map((job) => (
        <div className="deletion-row" key={job.id}>
          <div>
            <strong>{job.account_name}</strong>
            <div className="deletion-badge-row">
              <Status
                value={deletionStatusTone[job.status] || job.status}
                label={deletionLabels[job.status] || job.status}
              />
            </div>
            <FormError error={job.error || ""} />
          </div>
          <span className="muted">{date(job.updated_at)}</span>
          <div className="row-actions">
            {job.status === "failed" && (
              <button
                className="text-button"
                disabled={busy}
                onClick={() => onRetry(job)}
              >
                重试删除
              </button>
            )}
            {["failed", "queued"].includes(job.status) && (
              <button
                className="text-button"
                disabled={busy}
                onClick={() => onCancel(job)}
              >
                取消删除
              </button>
            )}
          </div>
        </div>
      ))}
      {!active.length && <Empty text="暂无待处理删除" />}
    </div>
  );
});
