import { useEffectEvent } from "react";
import { useEffect, useId, useMemo, useRef, useState } from "react";
import {
  LoaderCircle,
  Play,
  RefreshCw,
  RotateCcw,
  Square,
  X,
} from "lucide-react";
import { api } from "./bridge";
import { errorMessage, ignoredFailure } from "./bridgeError";
import { nextAdaptiveDelay } from "./pollBackoff";
import { useDocumentVisible } from "./useDocumentVisible";
import {
  DefaultModelId,
  type BankModel,
  type ModelDetectionReply,
  type ModelOption,
} from "./protocol";
import { readAccountModels, modelDirectoryRevoked } from "./accountModels";
import type { Account } from "./types";
import FingerprintBankStatus from "./FingerprintBankStatus";
import "./dialogs.css";
import {
  ModelFingerprintResult,
  ModelTestGroups,
  TokenizerResult,
} from "./ModelFingerprintResult";
import {
  plannedGroups,
  sampleCounts,
  type ModelTestPreference,
  type ModelTestResult as Result,
  type VerdictMode,
} from "./modelTestTypes";
import { Sheet } from "./Sheet";
import { ConfirmDiscardDialog } from "./ConfirmDiscardDialog";

type Model = ModelOption & { type?: string };
type Policy = Omit<ModelDetectionReply, "verdict_mode" | "model_override"> & {
  verdict_mode?: VerdictMode;
  model_override?: string | null;
};
const defaultTarget: string = DefaultModelId.LegacyDegraded;
const terminal = new Set([
  "completed",
  "failed",
  "cancelled",
  "interrupted",
  "needs_confirmation",
]);

export default function ModelTestDialog({
  account,
  online,
  close,
  report,
  concurrency = 1,
  saveConcurrency,
  preference,
  savePreference,
}: {
  account: Account;
  online: boolean;
  close: () => void;
  report: (error: unknown) => void;
  concurrency?: number;
  saveConcurrency?: (value: number) => void;
  preference?: ModelTestPreference;
  savePreference?: (value: ModelTestPreference) => void;
}) {
  const [samples, setSamples] = useState<1 | 3>(
    preference?.sample_count === 3 ? 3 : 1,
  );
  const [tokenizer, setTokenizer] = useState(false);
  const [slots, setSlots] = useState(
    [1, 2, 3].includes(concurrency) ? concurrency : 1,
  );
  const [models, setModels] = useState<Model[]>([]),
    [model, setModel] = useState("");
  const refreshDirectory = useRef(false);
  const selectionTouched = useRef(false),
    submitted = useRef(false);
  const scope = useRef(0),
    activeAccount = useRef(account.id);
  const [job, setJob] = useState<Result | null>(null),
    [loading, setLoading] = useState(true);
  const [defaultsLoading, setDefaultsLoading] = useState(true);
  const [policy, setPolicy] = useState<Policy | null>(null);
  const [mode, setMode] = useState<VerdictMode>("strict"),
    [target, setTarget] = useState(defaultTarget),
    [bankModels, setBankModels] = useState<BankModel[]>([]);
  const targetList = useId();
  const [policySaving, setPolicySaving] = useState(false),
    policyPending = useRef(false);
  const [policyError, setPolicyError] = useState("");
  const policyEdited = useRef(false);
  const policyDirty =
    mode !== (policy?.verdict_mode ?? "strict") ||
    (mode === "relaxed" &&
      target.trim() !== (policy?.degraded_model_id ?? defaultTarget));
  const [modelError, setModelError] = useState(""),
    [modelReload, setModelReload] = useState(0);
  const [busy, setBusy] = useState(false),
    [confirmDiscard, setConfirmDiscard] = useState(false),
    visible = useDocumentVisible(),
    generation = useRef(0),
    timer = useRef<ReturnType<typeof setTimeout> | undefined>(undefined);
  const reportRef = useRef(report);
  useEffect(() => {
    reportRef.current = report;
  }, [report]);
  const forceClose = () => {
    scope.current = scope.current + 1;
    generation.current = generation.current + 1;
    clearTimeout(timer.current);
    close();
  };
  const dismiss = () => {
    if (policyDirty) setConfirmDiscard(true);
    else forceClose();
  };
  const initializeSelection = useEffectEvent(() => {
    setSamples(preference?.sample_count === 3 ? 3 : 1);
  });
  useEffect(() => {
    scope.current = scope.current + 1;
    if (activeAccount.current !== account.id) {
      activeAccount.current = account.id;
      setModels([]);
      setModel("");
      setJob(null);
      setTokenizer(false);
      setPolicy(null);
      setMode("strict");
      setTarget(defaultTarget);
      setPolicyError("");
      policyEdited.current = false;
      initializeSelection();
      selectionTouched.current = false;
      submitted.current = false;
    }
    setBusy(false);
    setPolicySaving(false);
    policyPending.current = false;
    return () => {
      scope.current = scope.current + 1;
    };
  }, [account.id, online]);
  useEffect(() => {
    let alive = true;
    const current = scope.current;
    if (!online) {
      setLoading(false);
      return;
    }
    setLoading(true);
    setModelError("");
    const refresh = refreshDirectory.current;
    refreshDirectory.current = false;
    void readAccountModels<Model>(account.id, refresh)
      .then((items) => {
        if (!alive || current !== scope.current) return;
        setModels(items);
        setModel((old) => old || items[0]?.id || "");
      })
      .catch((e) => {
        if (alive && current === scope.current) {
          if (modelDirectoryRevoked(e)) setModels([]);
          setModelError(errorMessage(e) || "模型候选读取失败");
          reportRef.current(e);
        }
      })
      .finally(() => {
        if (alive && current === scope.current) setLoading(false);
      });
    return () => {
      alive = false;
    };
  }, [account.id, online, modelReload]);
  useEffect(() => {
    let alive = true;
    const current = scope.current;
    if (!online) return;
    setDefaultsLoading(true);
    void Promise.allSettled([
      api<Result | null>("GET", `/accounts/${account.id}/model-tests/latest`),
      api<Policy>("GET", `/accounts/${account.id}/model-detection`),
    ]).then(([latest, detection]) => {
      if (!alive || current !== scope.current) return;
      if (latest.status === "rejected" && !ignoredFailure(latest.reason)) {
        reportRef.current(latest.reason);
      }
      const value = latest.status === "fulfilled" ? latest.value : null;
      const preferred =
        detection.status === "fulfilled"
          ? detection.value?.model_override
          : null;
      if (detection.status === "fulfilled") {
        setPolicy(detection.value);
        if (!policyEdited.current) {
          setMode(detection.value.verdict_mode ?? "strict");
          setTarget(detection.value.degraded_model_id ?? defaultTarget);
          setPolicyError("");
        }
      } else {
        setPolicyError("判定规则读取失败，请重试");
      }
      if (!submitted.current) {
        if (value) setJob(value);
        if (!selectionTouched.current) {
          if (value && !terminal.has(value.status)) {
            setModel(value.requested_model);
            setSamples(plannedGroups(value.planned_groups) === 3 ? 3 : 1);
            setSlots(value.concurrency ?? 1);
          } else if (preferred) setModel(preferred);
          else if (value) setModel(value.requested_model);
        }
      }
      setDefaultsLoading(false);
    });
    return () => {
      alive = false;
    };
  }, [account.id, online]);
  const jobId = job?.id,
    jobStatus = job?.status;
  useEffect(() => {
    if (!jobId || !jobStatus || terminal.has(jobStatus) || !online || !visible)
      return;
    const current = ++generation.current;
    let step = 0;
    const poll = async () => {
      let done = false;
      try {
        const next = await api<Result>("GET", `/model-tests/${jobId}`);
        done = terminal.has(next.status);
        if (generation.current === current) setJob(next);
      } catch (e) {
        if (generation.current === current) reportRef.current(e);
      }
      if (!done && generation.current === current)
        timer.current = setTimeout(
          () => void poll(),
          nextAdaptiveDelay(step++),
        );
    };
    timer.current = setTimeout(() => void poll(), nextAdaptiveDelay(step++));
    return () => {
      generation.current = generation.current + 1;
      clearTimeout(timer.current);
    };
  }, [jobId, jobStatus, account.id, online, visible]);
  async function savePolicy(
    nextMode: VerdictMode,
    nextTarget: string,
    refresh = false,
  ) {
    if (policyPending.current || !online) return;
    const current = scope.current;
    policyPending.current = true;
    setPolicySaving(true);
    setPolicyError("");
    try {
      const saved =
        refresh || !policy
          ? await api<Policy>("GET", `/accounts/${account.id}/model-detection`)
          : policy;
      if (current !== scope.current) return;
      const next =
        !policy && !policyEdited.current
          ? saved
          : (saved.verdict_mode ?? "strict") === nextMode &&
              (nextMode === "strict" ||
                (saved.degraded_model_id ?? defaultTarget) ===
                  nextTarget.trim())
            ? saved
            : await api<Policy>(
                "PUT",
                `/accounts/${account.id}/model-detection`,
                {
                  expected_version: saved.version,
                  verdict_mode: nextMode,
                  ...(nextMode === "relaxed"
                    ? { degraded_model_id: nextTarget.trim() }
                    : {}),
                },
              );
      if (current === scope.current) {
        setPolicy(next);
        setMode(next.verdict_mode ?? "strict");
        setTarget(next.degraded_model_id ?? defaultTarget);
        policyEdited.current = false;
      }
    } catch (error) {
      if (current === scope.current)
        setPolicyError(errorMessage(error) || "判定规则保存失败，请重试");
    } finally {
      if (current === scope.current) {
        policyPending.current = false;
        setPolicySaving(false);
      }
    }
  }
  async function start() {
    if (
      busy ||
      defaultsLoading ||
      policyPending.current ||
      !policy ||
      policyDirty ||
      policyError ||
      !online ||
      !model ||
      !modelIds.has(model)
    )
      return;
    const current = scope.current;
    submitted.current = true;
    setBusy(true);
    try {
      const next = await api<Result>(
        "POST",
        `/accounts/${account.id}/model-tests`,
        {
          model_id: model,
          expected_version: account.version,
          expected_operation_version: account.operation_versions.model_test,
          concurrency: Math.min(slots, samples),
          sample_count: samples,
          tokenizer_probe: tokenizer,
          request_id: `${crypto.randomUUID().replaceAll("-", "").slice(0, 32)}`,
        },
      );
      if (current === scope.current) {
        setJob(next);
        savePreference?.({ sample_count: samples });
      }
    } catch (e) {
      if (current === scope.current) reportRef.current(e);
    } finally {
      if (current === scope.current) setBusy(false);
    }
  }
  async function cancel() {
    if (
      !job ||
      busy ||
      (terminal.has(job.status) && job.status !== "needs_confirmation")
    )
      return;
    const current = scope.current;
    setBusy(true);
    try {
      const next = await api<Result>(
        "POST",
        `/model-tests/${job.id}/cancel`,
        {},
      );
      if (current === scope.current) setJob(next);
    } catch (e) {
      if (current === scope.current) reportRef.current(e);
    } finally {
      if (current === scope.current) setBusy(false);
    }
  }
  async function retryFailed() {
    if (!job || busy || policyPending.current) return;
    const current = scope.current;
    setBusy(true);
    try {
      const next = await api<Result>("POST", `/model-tests/${job.id}/retry`, {
        request_id: crypto.randomUUID(),
      });
      if (current === scope.current) setJob(next);
    } catch (e) {
      if (current === scope.current) reportRef.current(e);
    } finally {
      if (current === scope.current) setBusy(false);
    }
  }
  const running = !!job && !terminal.has(job.status);
  const modelIds = useMemo(
    () => new Set(models.map((item) => item.id)),
    [models],
  );
  const available = modelIds.has(model);
  return (
    <>
      <Sheet
        label="模型测试"
        backdropClassName="modal-backdrop modal-backdrop--sheet"
        className="model-test-dialog"
        tabIndex={-1}
        inert={confirmDiscard}
        focusActive={!confirmDiscard}
        locked={policySaving || busy}
        onEscape={dismiss}
        onBack={() => {
          if (confirmDiscard) setConfirmDiscard(false);
          else dismiss();
        }}
        onBackdrop={() => {
          if (!policyDirty) forceClose();
        }}
      >
        <header>
          <div>
            <h2>模型测试</h2>
            <strong>
              {account.name} <span>#{account.id}</span>
            </strong>
          </div>
          <button
            className="icon-button"
            aria-label="关闭模型测试"
            disabled={policySaving || busy}
            onClick={dismiss}
          >
            <X size={18} />
          </button>
        </header>
        <div className="model-test-content">
          <div className="model-test-controls">
            <label className="model-test-model model-test-model-main">
              模型
              <span className="model-directory-control">
                <select
                  aria-label="测试模型"
                  value={model}
                  disabled={
                    loading || !models.length || running || busy || !online
                  }
                  onChange={(e) => {
                    selectionTouched.current = true;
                    setModel(e.target.value);
                  }}
                >
                  {model && !available && (
                    <option value={model}>
                      {model}
                      {!loading && !modelError && online
                        ? "（当前不可用）"
                        : ""}
                    </option>
                  )}
                  {models.map((item) => (
                    <option key={item.id} value={item.id}>
                      {item.display_name || item.id}
                    </option>
                  ))}
                </select>
                <button
                  type="button"
                  className="icon-button"
                  aria-label="刷新模型列表"
                  disabled={loading || running || busy || !online}
                  onClick={() => {
                    refreshDirectory.current = true;
                    setModelReload((value) => value + 1);
                  }}
                >
                  <RefreshCw
                    size={16}
                    className={loading ? "spin" : undefined}
                  />
                </button>
              </span>
              {modelError ? (
                <span className="bad-text" role="alert">
                  {modelError}{" "}
                  <button
                    type="button"
                    className="link-button"
                    onClick={() => {
                      refreshDirectory.current = true;
                      setModelError("");
                      setLoading(true);
                      setModelReload((value) => value + 1);
                    }}
                  >
                    重试
                  </button>
                </span>
              ) : !loading && !models.length ? (
                <span className="muted">暂无可用模型</span>
              ) : null}
              {!loading && online && !modelError && model && !available && (
                <span className="bad-text">
                  所选模型不在当前账号上游模型目录中。
                </span>
              )}
            </label>
            <label className="model-test-model">
              采样组数
              <select
                aria-label="采样组数"
                value={samples}
                disabled={running || busy || !online}
                onChange={(e) => setSamples(Number(e.target.value) as 1 | 3)}
              >
                {sampleCounts.map((option) => (
                  <option key={option.value} value={option.value}>
                    {option.label}
                  </option>
                ))}
              </select>
            </label>
            <label className="model-test-model">
              并发
              <select
                aria-label="测试并发"
                value={Math.min(slots, samples)}
                disabled={running || busy}
                onChange={(e) => {
                  const value = Number(e.target.value);
                  setSlots(value);
                  saveConcurrency?.(value);
                }}
              >
                {Array.from({ length: samples }, (_, i) => i + 1).map(
                  (value) => (
                    <option key={value} value={value}>
                      {value}
                    </option>
                  ),
                )}
              </select>
            </label>
          </div>
          <div className="model-test-policy">
            <label className="model-test-model">
              判定模式
              <select
                aria-label="判定模式"
                value={mode}
                disabled={
                  defaultsLoading || policySaving || busy || !online || !policy
                }
                onChange={(e) => {
                  const next = e.target.value as VerdictMode;
                  policyEdited.current = true;
                  setMode(next);
                  void savePolicy(next, target);
                }}
              >
                <option value="strict">严格模式 · 家族与版本层级</option>
                <option value="relaxed">宽松模式 · 仅匹配指定降智模型</option>
              </select>
            </label>
            {mode === "relaxed" && (
              <label className="model-test-model">
                降智模型
                <input
                  aria-label="降智模型"
                  list={targetList}
                  value={target}
                  placeholder={defaultTarget}
                  autoComplete="off"
                  disabled={defaultsLoading || policySaving || busy || !online}
                  onChange={(e) => {
                    policyEdited.current = true;
                    setTarget(e.target.value);
                  }}
                  onBlur={() => {
                    if (policyDirty) void savePolicy(mode, target);
                  }}
                  onKeyDown={(e) => {
                    if (e.key === "Enter" && !e.nativeEvent.isComposing) {
                      e.preventDefault();
                      void savePolicy(mode, target);
                    }
                  }}
                />
                <datalist id={targetList}>
                  {bankModels
                    .filter((item) => !item.name.includes("/"))
                    .map((item) => (
                      <option key={item.id} value={item.id}>
                        {item.name !== item.id ? item.name : undefined}
                      </option>
                    ))}
                </datalist>
              </label>
            )}
          </div>
          {policySaving && (
            <p className="model-test-policy-status" role="status">
              正在保存判定规则
            </p>
          )}
          {policyError && (
            <p className="bad-text model-test-policy-status" role="alert">
              {policyError}{" "}
              <button
                className="link-button"
                disabled={policySaving || !online}
                onClick={() => void savePolicy(mode, target, true)}
              >
                重试
              </button>
            </p>
          )}
          <div className="lm-probe-option">
            <label title="数字采样完成后执行，最多额外 22 次请求，每次最长 90 秒。">
              <input
                type="checkbox"
                checked={tokenizer}
                disabled={running || busy || !online}
                onChange={(e) => setTokenizer(e.target.checked)}
              />
              分词器探测
            </label>
          </div>
          {!online && (
            <p className="muted" role="status">
              连接离线，恢复连接后可继续操作。
            </p>
          )}
          {job && (
            <div className="model-test-result" aria-live="polite">
              <div className="model-test-status">
                {job.status === "running" || job.status === "retrying" ? (
                  <LoaderCircle size={16} className="spin" />
                ) : null}
                <span>
                  {job.status === "queued"
                    ? "已排队"
                    : job.status === "needs_confirmation"
                      ? "账号已变化，需重新确认"
                      : job.status === "completed"
                        ? job.completion_reason === "confidence_99"
                          ? "已提前完成"
                          : "已完成"
                        : job.status === "cancelled"
                          ? "已停止"
                          : job.status === "interrupted"
                            ? "服务重启后中断"
                            : job.status === "failed"
                              ? "测试失败"
                              : job.phase === "tokenizer"
                                ? "数字采样完成 · 分词器探测中"
                                : `${job.completed_groups}/${plannedGroups(job.planned_groups)} 组`}
                </span>
                <span>{job.attempts} 次请求</span>
              </div>
              <ModelFingerprintResult job={job} running={running} />
              {!!job.groups?.length && (
                <ModelTestGroups key={job.id} groups={job.groups} />
              )}
              <TokenizerResult job={job} />
              {job.groups?.some((group) => group.diagnostics) && (
                <details className="model-test-diagnostics">
                  <summary>请求诊断</summary>
                  {job.groups
                    .filter((group) => group.diagnostics)
                    .map((group) => (
                      <dl key={group.index}>
                        <div>
                          <dt>第 {group.index} 组</dt>
                          <dd>
                            {group.diagnostics?.response_protocol ||
                              group.diagnostics?.protocol ||
                              "—"}
                          </dd>
                        </div>
                        <div>
                          <dt>HTTP</dt>
                          <dd>
                            {group.diagnostics?.http_status ?? "—"} ·{" "}
                            {group.diagnostics?.content_type || "—"}
                          </dd>
                        </div>
                        <div>
                          <dt>首事件</dt>
                          <dd>
                            {group.diagnostics?.first_event_type || "—"} ·{" "}
                            {group.diagnostics?.first_event_ms == null
                              ? "—"
                              : `${(group.diagnostics.first_event_ms / 1000).toFixed(2)}s`}
                          </dd>
                        </div>
                        <div>
                          <dt>末事件</dt>
                          <dd>{group.diagnostics?.last_event_type || "—"}</dd>
                        </div>
                        <div>
                          <dt>输出 Token</dt>
                          <dd>
                            {group.diagnostics?.output_tokens ?? "—"}
                            {group.diagnostics?.max_output_tokens != null
                              ? ` / ${group.diagnostics.max_output_tokens}`
                              : ""}
                          </dd>
                        </div>
                        <div>
                          <dt>思考 Token</dt>
                          <dd>{group.diagnostics?.reasoning_tokens ?? "—"}</dd>
                        </div>
                        <div>
                          <dt>接收</dt>
                          <dd>{group.diagnostics?.bytes ?? 0} bytes</dd>
                        </div>
                        <div>
                          <dt>结束</dt>
                          <dd>{group.diagnostics?.end_reason || "—"}</dd>
                        </div>
                      </dl>
                    ))}
                </details>
              )}
              {job.automatic_disposition && (
                <p>
                  {job.automatic_disposition.kind === "recheck" ? (
                    job.automatic_disposition.reason
                  ) : (
                    <>
                      {job.automatic_disposition.marked
                        ? "标记已保存"
                        : "标记待核对"}{" "}
                      ·{" "}
                      {job.automatic_disposition.schedule_verified
                        ? "停调度已确认"
                        : "停调度未确认"}
                      {job.automatic_disposition.reason &&
                        `：${job.automatic_disposition.reason}`}
                    </>
                  )}
                </p>
              )}
              {job.error && <p className="bad-text">{job.error}</p>}
            </div>
          )}
          <FingerprintBankStatus
            online={online}
            taskVersion={job?.bank_version}
            onModels={setBankModels}
          />
        </div>
        <footer>
          {job?.can_retry && !running && (
            <button
              disabled={busy || policySaving || !online}
              onClick={() => void retryFailed()}
            >
              重试失败组
            </button>
          )}
          {job?.status === "needs_confirmation" && (
            <button disabled={busy || !online} onClick={() => void cancel()}>
              取消任务
            </button>
          )}
          {running ? (
            <button
              className="danger-text"
              disabled={busy || !online}
              onClick={() => void cancel()}
            >
              <Square size={15} />
              停止
            </button>
          ) : (
            <>
              <button
                disabled={
                  loading ||
                  defaultsLoading ||
                  policySaving ||
                  !policy ||
                  policyDirty ||
                  !!policyError ||
                  !models.length ||
                  busy ||
                  !model ||
                  !available ||
                  !online
                }
                onClick={() => void start()}
              >
                {busy ? (
                  <LoaderCircle size={15} className="spin" />
                ) : job ? (
                  <RotateCcw size={15} />
                ) : (
                  <Play size={15} />
                )}{" "}
                {job ? "重新测试" : "开始测试"}
              </button>
            </>
          )}
        </footer>
      </Sheet>
      <ConfirmDiscardDialog
        open={confirmDiscard}
        onCancel={() => setConfirmDiscard(false)}
        onConfirm={forceClose}
      />
    </>
  );
}
