import { memo, useMemo } from "react";
import { fullTime, type Account, type Recovery } from "./types";
import { useCursorFeed } from "./useCursorFeed";

const EMPTY_ACCOUNTS: Account[] = [];

export const RecoveryHistory = memo(function RecoveryHistory({
  latest,
  accounts = EMPTY_ACCOUNTS,
  accountNameById: externalAccountNameById,
  online,
  active = true,
  connectionKey = "",
  report,
}: {
  latest: Recovery[];
  accounts?: Account[];
  accountNameById?: ReadonlyMap<number, string>;
  online: boolean;
  active?: boolean;
  connectionKey?: string;
  report: (e: unknown) => void;
}) {
  const feed = useCursorFeed<Recovery, number>({
    active,
    online,
    connectionKey,
    path: (before) =>
      before === null ? "/recoveries" : `/recoveries?before_id=${before}`,
    keyOf: (item) => item.id,
    onError: report,
  });
  const accountNameById = useMemo(
    () =>
      externalAccountNameById ?? new Map(accounts.map((a) => [a.id, a.name])),
    [externalAccountNameById, accounts],
  );
  const items = useMemo(
    () =>
      [
        ...new Map(
          [...feed.items, ...latest]
            .filter((i) => accountNameById.has(i.account_id))
            .map((i) => [i.id, i]),
        ).values(),
      ].sort((a, b) => b.id - a.id),
    [feed.items, latest, accountNameById],
  );
  return (
    <>
      <div className="section-heading">
        <span>{items.length} 条记录</span>
        <button
          className="text-button"
          disabled={!online || feed.loading}
          onClick={() => void feed.refresh()}
        >
          刷新记录
        </button>
      </div>
      <div className="table-wrap recovery-table">
        <table>
          <thead>
            <tr>
              <th>账号</th>
              <th>恢复类型</th>
              <th>验证方式</th>
              <th>测试模型</th>
              <th className="recovery-attempts">尝试次数</th>
              <th>用卡时间</th>
              <th>测试完成时间</th>
              <th>结果 / 恢复时间</th>
            </tr>
          </thead>
          <tbody>
            {items.map((r) => {
              const scheduled = r.kind === "connection_test";
              const card =
                r.kind === "reset_credit" &&
                !r.legacy &&
                r.reset_credit &&
                ["connection", "model"].includes(
                  r.reset_credit.verification_method,
                ) &&
                [
                  r.reset_credit.completed_at,
                  r.test_completed_at,
                  r.recovered_at,
                ].every((time) => !!time && Number.isFinite(Date.parse(time)))
                  ? r.reset_credit
                  : undefined;
              return (
                <tr key={r.id}>
                  <td data-label="账号">
                    {r.account_name || accountNameById.get(r.account_id)}
                  </td>
                  <td data-label="恢复类型">
                    {scheduled ? "预约测试" : card ? "用卡恢复" : "额度恢复"}
                  </td>
                  <td data-label="验证方式">
                    {scheduled
                      ? "测试连接"
                      : card
                        ? card.verification_method === "model"
                          ? "模型测试"
                          : "测试连接"
                        : "—"}
                  </td>
                  <td data-label="测试模型">{r.model_id || "未知"}</td>
                  <td data-label="尝试次数" className="recovery-attempts">
                    {r.attempt_count ?? "—"}
                  </td>
                  <td data-label="用卡时间">
                    <time>{card ? fullTime(card.completed_at) : "—"}</time>
                  </td>
                  <td data-label="测试完成时间">
                    <time>
                      {r.test_completed_at
                        ? fullTime(r.test_completed_at)
                        : "时间未知"}
                    </time>
                  </td>
                  <td data-label="结果 / 恢复时间">
                    <time>
                      {scheduled
                        ? ({
                            completed: "已完成",
                            failed: "失败",
                            cancelled: "已取消",
                            interrupted: "已中断",
                            needs_confirmation: "需确认",
                          }[r.result_status ?? ""] ?? "已记录")
                        : r.recovered_at
                          ? fullTime(r.recovered_at)
                          : "时间未知"}
                    </time>
                  </td>
                </tr>
              );
            })}
          </tbody>
        </table>
        {!items.length && <div className="quiet">暂无恢复记录</div>}
      </div>
      {feed.cursor != null && (
        <button
          className="load-more"
          disabled={feed.loading || !online}
          onClick={() => void feed.loadMore()}
        >
          加载更早恢复记录
        </button>
      )}
    </>
  );
});

export default RecoveryHistory;
