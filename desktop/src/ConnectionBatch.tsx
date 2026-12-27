import { useEffectEvent } from "react";
import { useEffect, useRef, useState } from "react";
import { LoaderCircle, RefreshCw, Square, X } from "lucide-react";
import { api, command } from "./bridge";
import { errorMessage as message, ignoredFailure } from "./bridgeError";
import { serverCapabilities } from "./capabilities";
import {
  clientId,
  getOperations,
  operationTerminal,
  sameOperation,
  setOperations,
  type Operation,
  type OperationBatch,
} from "./accountOperations";
import type { Account } from "./types";
import { nextAdaptiveDelay, statusActive } from "./pollBackoff";
import { useDocumentVisible } from "./useDocumentVisible";
import "./connection-batch.css";

type Submission = {
  action: "test";
  payload: { confirmed: true };
  accounts: { account_id: number; expected_version: string }[];
  request_id: string;
  client_id: string;
};
type Saved = { batchId?: string; request?: Submission; visible?: boolean };
const running = (batch: OperationBatch | null) =>
  batch?.items.some((j) => statusActive(j.status)) ?? false;
function storageName(scope: string) {
  let hash = 14695981039346656037n;
  for (const ch of scope)
    hash = BigInt.asUintN(
      64,
      (hash ^ BigInt(ch.codePointAt(0)!)) * 1099511628211n,
    );
  return `sub2ops-connection-batch-${hash.toString(16)}`;
}
function readSaved(key: string): Saved {
  try {
    const value = JSON.parse(localStorage.getItem(key) || "{}") as Saved;
    if (value.batchId && /^[a-f0-9]{32}$/.test(value.batchId))
      return { batchId: value.batchId, visible: value.visible !== false };
    const req = value.request;
    if (
      req?.action === "test" &&
      req.payload?.confirmed === true &&
      /^[A-Za-z0-9-]{16,64}$/.test(req.request_id) &&
      /^[A-Za-z0-9-]{16,64}$/.test(req.client_id) &&
      Array.isArray(req.accounts) &&
      req.accounts.length > 0 &&
      req.accounts.length <= 1000 &&
      req.accounts.every(
        (a) =>
          Number.isSafeInteger(a.account_id) &&
          a.account_id > 0 &&
          /^[a-f0-9]{64}$/.test(a.expected_version),
      )
    )
      return { request: req, visible: value.visible !== false };
  } catch {
    /* An unreadable preference never starts an operation. */
  }
  return {};
}
function remember(key: string, saved: Saved) {
  try {
    localStorage.setItem(key, JSON.stringify(saved));
  } catch {
    /* Best-effort persistence when storage quota is full. */
  }
}
function publish(batch: OperationBatch) {
  const ids = new Set(batch.items.map((item) => item.id));
  setOperations([
    ...batch.items,
    ...getOperations().filter((row) => !ids.has(row.id)),
  ]);
}

export function useConnectionBatch({
  connectionKey,
  storageKey,
  online,
  active,
}: {
  connectionKey: string;
  storageKey: string;
  online: boolean;
  active: boolean;
}) {
  const key = storageName(storageKey);
  const [view, setView] = useState<{
    scope: string;
    batch: OperationBatch | null;
  }>({ scope: connectionKey, batch: null });
  const [batchId, setBatchId] = useState<string | null>(null),
    [starting, setStarting] = useState(false),
    [stopping, setStopping] = useState(false);
  const [error, setError] = useState(""),
    [refresh, setRefresh] = useState(0);
  const [visible, setVisible] = useState(true);
  const pageVisible = useDocumentVisible();
  const focusTarget = useRef<string | null>(null);
  const deadline = useRef<{ id: string; at: number } | null>(null);
  const restoring = useRef(false);
  const generation = useRef(0),
    revision = useRef(0),
    guard = useRef(false),
    submission = useRef<Submission | null>(null);
  const batch = view.scope === connectionKey ? view.batch : null;
  const terminalId =
    batch?.items.length &&
    batch.items.every((item) => operationTerminal.has(item.status))
      ? batch.batch_id
      : null;
  useEffect(() => {
    generation.current = generation.current + 1;
    revision.current = revision.current + 1;
    guard.current = false;
    focusTarget.current = null;
    deadline.current = null;
    const saved = readSaved(key);
    submission.current = saved.request ?? null;
    restoring.current = !!saved.batchId;
    setVisible(!!saved.request || !saved.batchId);
    setView({ scope: connectionKey, batch: null });
    setBatchId(saved.batchId ?? null);
    setStarting(false);
    setStopping(false);
    setError(saved.request ? "上次提交结果未确认，请恢复提交结果" : "");
    return () => {
      generation.current = generation.current + 1;
      revision.current = revision.current + 1;
    };
  }, [connectionKey, key]);
  useEffect(() => {
    if (focusTarget.current)
      document
        .getElementById(focusTarget.current)
        ?.focus({ preventScroll: true });
    focusTarget.current = null;
  }, [visible]);

  useEffect(() => {
    if (
      !online ||
      !active ||
      !batchId ||
      terminalId === batchId ||
      view.scope !== connectionKey
    )
      return;
    let alive = true,
      step = 0,
      prevBatch: OperationBatch | null = null,
      timer: ReturnType<typeof setTimeout> | undefined;
    const token = generation.current;
    async function read() {
      const version = revision.current;
      const isVisible =
        typeof document === "undefined" ||
        document.visibilityState !== "hidden";
      const longPoll =
        !restoring.current &&
        isVisible &&
        serverCapabilities().operation_long_poll;
      const startedAt = Date.now();
      try {
        const next = await api<OperationBatch>(
          "GET",
          `/account-operations?batch_id=${batchId}${longPoll ? "&wait_ms=1500" : ""}`,
        );
        if (
          !alive ||
          token !== generation.current ||
          version !== revision.current
        )
          return;
        if (restoring.current) {
          restoring.current = false;
          setVisible(running(next) && readSaved(key).visible !== false);
          if (!running(next))
            remember(key, { batchId: next.batch_id, visible: false });
        }
        const progressed =
          !prevBatch ||
          next.pending !== prevBatch.pending ||
          next.items.length !== prevBatch.items.length ||
          next.items.some(
            (item, idx) => !sameOperation(item, prevBatch!.items[idx]),
          );
        prevBatch = next;
        setView({ scope: connectionKey, batch: next });
        publish(next);
        setError("");
        if (running(next)) {
          if (longPoll) {
            if (progressed) step = 0;
            const fastIdle = !progressed && Date.now() - startedAt < 50;
            timer = setTimeout(
              () => void read(),
              fastIdle ? nextAdaptiveDelay(step++) : 0,
            );
          } else {
            timer = setTimeout(() => void read(), nextAdaptiveDelay(step++));
          }
        } else void command("refresh");
      } catch (e) {
        if (
          alive &&
          token === generation.current &&
          version === revision.current &&
          // Cut off by going to the background; `active` reads it again.
          !ignoredFailure(e)
        ) {
          setError(message(e));
          setVisible(true);
        }
      }
    }
    void read();
    return () => {
      alive = false;
      clearTimeout(timer);
    };
  }, [
    connectionKey,
    batchId,
    terminalId,
    online,
    active,
    refresh,
    view.scope,
    key,
  ]);

  async function send(request: Submission, show: boolean) {
    if (!online || guard.current) return;
    guard.current = true;
    setStarting(true);
    setError("");
    const token = generation.current;
    revision.current = revision.current + 1;
    try {
      remember(key, { request, visible: show });
      submission.current = request;
      const next = await api<OperationBatch>(
        "POST",
        "/account-operations/batch",
        request,
      );
      if (token !== generation.current) return;
      remember(key, { batchId: next.batch_id, visible: show });
      submission.current = null;
      setView({ scope: connectionKey, batch: next });
      setBatchId(next.batch_id);
      publish(next);
    } catch (e) {
      if (token === generation.current) setError(message(e));
    } finally {
      if (token === generation.current) {
        guard.current = false;
        setStarting(false);
      }
    }
  }
  async function start(accounts: Account[]) {
    if (
      !online ||
      guard.current ||
      running(batch) ||
      (batchId && !batch) ||
      submission.current ||
      !accounts.length
    )
      return;
    deadline.current = null;
    restoring.current = false;
    setVisible(true);
    if (accounts.length > 1000) {
      setError("每批最多测试 1000 个账号");
      return;
    }
    const request: Submission = {
      action: "test",
      payload: { confirmed: true },
      accounts: accounts.map((account) => ({
        account_id: account.id,
        expected_version: account.operation_versions.test,
      })),
      request_id: crypto.randomUUID(),
      client_id: clientId(),
    };
    await send(request, true);
  }
  async function retry() {
    if (submission.current) await send(submission.current, visible);
    else setRefresh((value) => value + 1);
  }
  function close(automatic = false) {
    if (
      !automatic ||
      document
        .getElementById("connection-batch-results")
        ?.contains(document.activeElement)
    )
      focusTarget.current = "connection-batch-start";
    setVisible(false);
    remember(key, {
      ...(submission.current
        ? { request: submission.current }
        : batchId
          ? { batchId }
          : {}),
      visible: false,
    });
  }
  const closeAfterDelay = useEffectEvent(close);
  useEffect(() => {
    if (!terminalId || !visible || starting || submission.current || error)
      return;
    if (deadline.current?.id !== terminalId)
      deadline.current = { id: terminalId, at: Date.now() + 3000 };
    const token = generation.current;
    const expire = () => {
      if (
        token === generation.current &&
        deadline.current?.id === terminalId &&
        Date.now() >= deadline.current.at
      )
        closeAfterDelay(true);
    };
    const timer = setTimeout(
      expire,
      Math.max(0, deadline.current.at - Date.now()),
    );
    window.addEventListener("focus", expire);
    expire();
    return () => {
      clearTimeout(timer);
      window.removeEventListener("focus", expire);
    };
  }, [
    connectionKey,
    terminalId,
    visible,
    active,
    starting,
    error,
    pageVisible,
  ]);
  async function stop() {
    if (!online || !batchId || stopping) return;
    const token = generation.current;
    revision.current = revision.current + 1;
    setStopping(true);
    setError("");
    try {
      const next = await api<OperationBatch>(
        "POST",
        `/account-operations/batches/${batchId}/cancel`,
        {},
      );
      if (token !== generation.current) return;
      setView({ scope: connectionKey, batch: next });
      publish(next);
    } catch (e) {
      if (token === generation.current) setError(message(e));
    } finally {
      if (token === generation.current) {
        setStopping(false);
        setRefresh((value) => value + 1);
      }
    }
  }
  return {
    batch,
    starting,
    stopping,
    error,
    online,
    visible,
    hasResult:
      !!batchId || !!submission.current || !!batch || starting || !!error,
    busy:
      starting ||
      running(batch) ||
      !!(batchId && !batch) ||
      !!submission.current,
    recoverSubmission: !!submission.current,
    start,
    stop,
    retry,
    close: () => close(),
  };
}
type ConnectionBatchControl = ReturnType<typeof useConnectionBatch>;

function progress(control: ConnectionBatchControl) {
  if (control.starting) return "正在提交";
  if (control.recoverSubmission) return "提交结果待确认";
  if (!control.batch) return "等待读取结果";
  const items = control.batch.items;
  const unfinished = items.filter((j) => statusActive(j.status)).length;
  const passed = items.filter(
    (j) => j.status === "completed" && j.result?.success === true,
  ).length;
  return `${unfinished ? "已完成" : "已结束"} ${items.length - unfinished}/${items.length} · 通过 ${passed}`;
}

function status(job: Operation) {
  if (job.status === "completed")
    return job.result?.success === true ? "测试通过" : "测试失败";
  return (
    (
      {
        queued: "等待执行",
        running: "测试中",
        checking: "核对结果",
        needs_confirmation: "待核对",
        failed: "未执行",
        cancelled: "已停止",
        superseded: "已替代",
      } as Record<string, string>
    )[job.status] ?? "待核对"
  );
}
export function ConnectionBatchResults({
  control,
}: {
  control: ConnectionBatchControl;
}) {
  const { batch, starting, stopping, error, online } = control;
  if (!control.hasResult || !control.visible) return null;
  const items =
    starting || control.recoverSubmission ? [] : (batch?.items ?? []);
  const canStop = items.some(
    (j) => ["queued", "needs_confirmation"].includes(j.status) && !j.started_at,
  );
  return (
    <section
      id="connection-batch-results"
      tabIndex={-1}
      className="connection-batch"
      aria-label="批量测试连接"
    >
      <header>
        <strong>测试连接</strong>
        <span role="status">{progress(control)}</span>
        <div className="connection-batch-actions">
          {canStop && (
            <button
              disabled={!online || stopping}
              onClick={() => void control.stop()}
            >
              {stopping ? (
                <LoaderCircle size={12} className="spin" />
              ) : (
                <Square size={12} />
              )}
              停止未开始
            </button>
          )}
          <button
            disabled={starting || control.recoverSubmission || !!error}
            onClick={control.close}
          >
            <X size={12} />
            关闭结果
          </button>
        </div>
      </header>
      {error && (
        <div className="connection-batch-error" role="alert">
          <span>{error}</span>
          <button
            disabled={!online || starting}
            onClick={() => void control.retry()}
          >
            <RefreshCw size={12} />
            {control.recoverSubmission ? "恢复提交结果" : "重新读取"}
          </button>
        </div>
      )}
      {items.length > 0 && (
        <div className="connection-batch-scroll">
          <table role="table">
            <thead>
              <tr role="row">
                <th role="columnheader">账号</th>
                <th role="columnheader">结果</th>
                <th role="columnheader">模型</th>
                <th role="columnheader">耗时</th>
                <th role="columnheader">反馈</th>
              </tr>
            </thead>
            <tbody role="rowgroup">
              {items.map((job) => {
                const requested =
                  String(
                    job.result?.requested_model ?? job.requested.model_id ?? "",
                  ) || "原生默认";
                const actual =
                  typeof job.result?.actual_model === "string"
                    ? job.result.actual_model
                    : "";
                const duration = job.result?.duration_ms;
                return (
                  <tr key={job.id} role="row">
                    <td role="cell" title={job.account_name}>
                      {job.account_name}
                    </td>
                    <td
                      role="cell"
                      className={
                        job.result?.success === true
                          ? "good-text"
                          : ["failed", "needs_confirmation"].includes(
                                job.status,
                              ) || job.status === "completed"
                            ? "bad-text"
                            : ""
                      }
                    >
                      {job.status === "running" && (
                        <LoaderCircle size={12} className="spin" />
                      )}
                      {status(job)}
                    </td>
                    <td role="cell">
                      {requested}
                      {actual && actual !== requested ? (
                        <> → {actual}</>
                      ) : !actual && job.result ? (
                        <> → 未返回</>
                      ) : null}
                    </td>
                    <td role="cell">
                      {typeof duration === "number"
                        ? `${(duration / 1000).toFixed(2)} s`
                        : "—"}
                    </td>
                    <td role="cell">
                      {String(job.result?.error || job.reason || "—")}
                    </td>
                  </tr>
                );
              })}
            </tbody>
          </table>
        </div>
      )}
    </section>
  );
}
