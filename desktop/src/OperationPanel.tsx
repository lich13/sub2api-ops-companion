import { useEffect, useRef, useState, useSyncExternalStore } from "react";
import { ListChecks, X } from "lucide-react";
import { api, command } from "./bridge";
import { errorMessage } from "./bridgeError";
import {
  isCleanEscape,
  useBackdropDismiss,
  useDialogFocus,
} from "./dialogFocus";
import { fullTime, type Account } from "./types";
import { useBackAction } from "./mobile";
import { useDocumentVisible } from "./useDocumentVisible";
import {
  getOperationBadgeSummary,
  getOperations,
  getPendingAccountOperations,
  markOperationsSynced,
  subscribeOperations,
  setOperations,
  operationEpoch,
  submitOperation,
  publishOperation,
  repeating,
  type Operation,
} from "./accountOperations";

const emptyOperations: Operation[] = [];
const getEmptyOperations = () => emptyOperations;

const states: Record<string, string> = {
  queued: "已排队",
  running: "执行中",
  checking: "核对中",
  completed: "已完成",
  needs_confirmation: "需确认",
  failed: "失败",
  cancelled: "已取消",
  superseded: "已替代",
};
const labels: Record<string, string> = {
  concurrency: "并发",
  load_factor: "负载因子",
  model_config: "模型配置",
  proxy: "选择代理",
  sync_models: "同步上游模型",
  priority: "优先级",
  groups: "分组",
  recover: "恢复状态",
  usage: "额度操作",
  reset_quota: "使用重置卡",
  delete: "删除账号",
  test: "连接测试",
  schedulable: "调度",
  degradation_mark: "降智标记",
  model_test: "模型测试",
  account_template: "应用模板",
};
function describe(value: Record<string, unknown>) {
  const names: Record<string, string> = {
    priority: "优先级",
    group_ids: "目标分组",
    scope_group_ids: "编辑分组",
    schedulable: "调度",
    marked: "降智标记",
    model_id: "模型",
    concurrency: "并发",
    status: "账号状态",
    name: "名称",
    type: "类型",
    action: "操作",
  };
  if (Array.isArray(value.whitelist) && Array.isArray(value.mappings))
    return (
      [
        ...value.whitelist.map(String),
        ...value.mappings.map((rule) => {
          const row = rule as { source: string; target: string };
          return `${row.source} → ${row.target}`;
        }),
      ].join("、") || "不限制模型"
    );
  if ("proxy_id" in value)
    return value.proxy_id == null ? "不使用代理" : `代理 #${value.proxy_id}`;
  if ("load_factor" in value) return `负载因子：${value.load_factor ?? "自动"}`;
  return (
    Object.entries(value)
      .filter(([key]) => key in names)
      .map(
        ([key, v]) =>
          `${names[key]}：${typeof v === "boolean" ? (v ? "开启" : "关闭") : Array.isArray(v) ? v.map((id) => "#" + id).join("、") || "无" : String(v)}`,
      )
      .join("；") || "核对账号状态"
  );
}
export function AccountOperationStatus({ id }: { id: number }) {
  const active = useSyncExternalStore(subscribeOperations, () =>
    getPendingAccountOperations(id),
  );
  if (!active.length) return null;
  return (
    <span className="operation-account-status">
      {active.some(
        (job) =>
          job.status === "needs_confirmation" ||
          job.repeat_state === "needs_confirmation",
      )
        ? "操作需确认"
        : `${active.length} 项待办`}
    </span>
  );
}
export default function AccountOperations({
  accounts,
  online,
  connectionKey,
  active = true,
  report,
  modelTest,
  template,
  priorities,
}: {
  accounts: Account[];
  online: boolean;
  connectionKey: string;
  active?: boolean;
  report: (error: unknown) => void;
  modelTest: (account: Account) => void;
  template: (account: Account) => void;
  priorities: () => void;
}) {
  const [open, setOpen] = useState(false),
    [error, setError] = useState("");
  const badge = useSyncExternalStore(
    subscribeOperations,
    getOperationBadgeSummary,
  );
  const jobs = useSyncExternalStore(
    subscribeOperations,
    open ? getOperations : getEmptyOperations,
  );
  const visible = useDocumentVisible();
  const [batchId, setBatchId] = useState<string | null>(null),
    [batchItems, setBatchItems] = useState<Operation[]>([]),
    [busyIds, setBusyIds] = useState<Set<string>>(() => new Set());
  const inFlight = useRef(new Set<string>());
  const dialogRef = useRef<HTMLElement>(null);
  useDialogFocus(dialogRef, open);
  const backdrop = useBackdropDismiss(() => setOpen(false));
  useBackAction(open, () => (batchId ? setBatchId(null) : setOpen(false)));
  useEffect(() => {
    setOpen(false);
    setError("");
    setBatchId(null);
    setBatchItems([]);
    inFlight.current.clear();
    setBusyIds(new Set());
  }, [connectionKey]);
  useEffect(() => {
    if (!online || !visible || (!open && !active)) return;
    let alive = true,
      timer: ReturnType<typeof setTimeout>;
    const epoch = operationEpoch();
    const read = async () => {
      try {
        const next = await api<{ items: Operation[] }>(
          "GET",
          open && batchId
            ? `/account-operations?batch_id=${batchId}`
            : "/account-operations",
        );
        if (alive && epoch === operationEpoch()) {
          if (open && batchId) {
            setBatchItems(next.items);
            const ids = new Set(next.items.map((item) => item.id));
            setOperations([
              ...next.items,
              ...getOperations().filter((item) => !ids.has(item.id)),
            ]);
          } else {
            setOperations(next.items);
            markOperationsSynced();
          }
          setError("");
        }
      } catch (e) {
        if (alive && epoch === operationEpoch()) setError(errorMessage(e));
      }
      if (alive)
        timer = setTimeout(
          () => void read(),
          open ||
            getOperations().some(
              (j) =>
                ["queued", "running", "checking"].includes(j.status) ||
                j.repeat_state === "active",
            )
            ? 2000
            : 10000,
        );
    };
    void read();
    return () => {
      alive = false;
      clearTimeout(timer);
    };
  }, [online, connectionKey, open, batchId, active, visible]);
  function beginJobAction(id: string): boolean {
    if (inFlight.current.has(id)) return false;
    inFlight.current.add(id);
    setBusyIds(new Set(inFlight.current));
    return true;
  }
  function endJobAction(id: string) {
    if (!inFlight.current.delete(id)) return;
    setBusyIds(new Set(inFlight.current));
  }
  async function cancel(job: Operation) {
    if (!beginJobAction(job.id)) return;
    const epoch = operationEpoch();
    try {
      const next = await api<Operation>(
        "POST",
        `/account-operations/${job.id}/cancel`,
        {},
      );
      if (epoch !== operationEpoch()) return;
      publishOperation(next);
      setBatchItems((items) => items.map((j) => (j.id === next.id ? next : j)));
    } catch (e) {
      if (epoch === operationEpoch()) report(e);
    } finally {
      endJobAction(job.id);
    }
  }
  async function retry(job: Operation) {
    const epoch = operationEpoch();
    if (job.action === "priority") {
      setOpen(false);
      priorities();
      return;
    }
    const account = accounts.find((a) => a.id === job.account_id);
    if (!account) return report("账号已删除或无法读取");
    if (job.action === "account_template") {
      setOpen(false);
      template(account);
      return;
    }
    if (job.action === "model_test") {
      setOpen(false);
      modelTest(account);
      return;
    }
    if (!beginJobAction(job.id)) return;
    try {
      if (job.repeat) {
        const stopped = await api<Operation>(
          "POST",
          `/account-operations/${job.id}/cancel`,
          {},
        );
        if (epoch !== operationEpoch()) return;
        publishOperation(stopped);
      }
      await submitOperation(
        account,
        job.action,
        job.requested,
        undefined,
        undefined,
        job.repeat,
      );
      await command("refresh");
    } catch (e) {
      report(e);
    } finally {
      endJobAction(job.id);
    }
  }
  return (
    <>
      {(badge.hasJobs || error) && (
        <button
          className="icon-button operation-entry"
          aria-label={`操作待办 ${badge.pendingCount}`}
          onClick={() => setOpen(true)}
        >
          <ListChecks size={18} />
          {badge.pendingCount > 0 && <span>{badge.pendingCount}</span>}
        </button>
      )}
      {open && (
        <div className="modal-backdrop" {...backdrop}>
          <section
            ref={dialogRef}
            className="operation-dialog"
            role="dialog"
            aria-label="操作待办"
            aria-modal="true"
            tabIndex={-1}
            onClick={(e) => e.stopPropagation()}
            onKeyDown={(e) => {
              if (isCleanEscape(e)) {
                e.preventDefault();
                e.stopPropagation();
                if (batchId) setBatchId(null);
                else setOpen(false);
              }
            }}
          >
            <header>
              <h2>操作待办</h2>
              <button
                className="icon-button"
                aria-label="关闭待办"
                onClick={() => setOpen(false)}
              >
                <X size={18} />
              </button>
            </header>
            {batchId && (
              <button onClick={() => setBatchId(null)}>返回全部待办</button>
            )}
            {error && (
              <p className="bad-text" role="alert">
                {error}
              </p>
            )}
            <div className="operation-list">
              {(batchId ? batchItems : jobs).map((job) => (
                <article key={job.id}>
                  <div>
                    <strong>
                      {job.account_name} <span>#{job.account_id}</span>
                    </strong>
                    <span>
                      {job.repeat
                        ? "持续预约测试"
                        : labels[job.action] || job.action}{" "}
                      ·{" "}
                      {job.repeat_state === "needs_confirmation"
                        ? "需确认"
                        : job.repeat_state === "stopped"
                          ? "已停止"
                          : job.repeat_state === "active" &&
                              job.status === "completed"
                            ? "准备下一次预约"
                            : states[job.status] || job.status}
                    </span>
                  </div>
                  {(job.repeat_reason || job.reason) && (
                    <p
                      className={
                        job.repeat_state === "needs_confirmation" ||
                        job.status === "needs_confirmation" ||
                        job.status === "failed"
                          ? "bad-text"
                          : "muted"
                      }
                    >
                      {job.repeat_reason || job.reason}
                    </p>
                  )}
                  {job.scheduled_at && (
                    <time>{fullTime(job.scheduled_at)}</time>
                  )}
                  {job.attempt_count != null && (
                    <p className="muted">
                      已尝试 {job.attempt_count} 次
                      {job.next_retry_at
                        ? ` · 下次重试 ${fullTime(job.next_retry_at)}`
                        : ""}
                    </p>
                  )}
                  {!batchId && job.batch_id && (
                    <button
                      onClick={() => {
                        setBatchItems([]);
                        setBatchId(job.batch_id!);
                      }}
                    >
                      查看整批
                    </button>
                  )}
                  {(job.status === "needs_confirmation" ||
                    job.repeat_state === "needs_confirmation") && (
                    <>
                      <dl>
                        <div>
                          <dt>请求</dt>
                          <dd>{describe(job.requested)}</dd>
                        </div>
                        {job.current && (
                          <div>
                            <dt>当前</dt>
                            <dd>{describe(job.current)}</dd>
                          </div>
                        )}
                      </dl>
                      <button
                        disabled={!online || busyIds.has(job.id)}
                        onClick={() => void retry(job)}
                      >
                        {job.repeat
                          ? "重新预约"
                          : job.action === "priority"
                            ? "进入优先级页核对"
                            : job.action === "account_template"
                              ? "重新预览模板"
                              : "确认后重新提交"}
                      </button>
                    </>
                  )}
                  {repeating(job) ? (
                    <button
                      disabled={!online || busyIds.has(job.id)}
                      onClick={() => void cancel(job)}
                    >
                      停止连续预约
                    </button>
                  ) : !(
                      job.status !== "queued" &&
                      job.action === "test" &&
                      (job.batch_id || job.scheduled_at) &&
                      job.started_at
                    ) &&
                    (["queued", "needs_confirmation"].includes(job.status) ||
                      (job.status === "running" &&
                        ["test", "model_test"].includes(job.action))) ? (
                    <button
                      disabled={!online || busyIds.has(job.id)}
                      onClick={() => void cancel(job)}
                    >
                      取消
                    </button>
                  ) : null}
                </article>
              ))}
            </div>
          </section>
        </div>
      )}
    </>
  );
}
