import { api } from "../api";
import { useSettlement } from "../context";
import { date } from "../format";
import { deletionStatusNames } from "../labels";
import type { DeletionJob } from "../types";
import { Empty, FormError, Loading } from "../ui";
import { StateBadge } from "./shared";

/** 管理 › 账号删除：结算后待删除账号的任务，可重试或取消。 */
export function DeletionsSection() {
  const { deletions, deletionsLoaded, online, busy, confirm } = useSettlement();
  if (!deletionsLoaded) return online ? <Loading /> : null;
  const jobs = deletions.filter(
    (job) => !["done", "cancelled"].includes(job.status),
  );
  if (!jobs.length) return <Empty text="暂无待处理删除" />;

  const ask = (job: DeletionJob, action: "retry" | "cancel", text: string) =>
    confirm({
      text,
      action: () =>
        api(`/account-deletions/${job.id}/${action}`, "POST", {
          version: job.version,
        }),
      message: action === "retry" ? "已重新加入删除队列" : "已取消删除任务",
    });
  return (
    <section className="manage-list" aria-label="账号删除">
      {jobs.map((job) => (
        <article className="manage-row" key={job.id}>
          <header>
            <div className="manage-title">
              <strong>{job.account_name}</strong>
              <small>
                账号 #{job.account_id} · <time>{date(job.updated_at)}</time>
              </small>
            </div>
            <StateBadge
              value={job.status}
              label={deletionStatusNames[job.status]}
            />
          </header>
          <FormError error={job.error || ""} />
          {["failed", "queued"].includes(job.status) && (
            <div className="manage-actions">
              <button
                type="button"
                disabled={!online || busy}
                onClick={() =>
                  ask(
                    job,
                    "cancel",
                    `取消删除账号「${job.account_name}」（#${job.account_id}）？账号将保留。`,
                  )
                }
              >
                取消删除
              </button>
              {job.status === "failed" && (
                <button
                  type="button"
                  className="danger-text"
                  disabled={!online || busy}
                  onClick={() =>
                    ask(
                      job,
                      "retry",
                      `重新删除账号「${job.account_name}」（#${job.account_id}）？删除后无法恢复。`,
                    )
                  }
                >
                  重试删除
                </button>
              )}
            </div>
          )}
        </article>
      ))}
    </section>
  );
}
