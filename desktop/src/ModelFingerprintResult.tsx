import { ChevronRight } from "lucide-react";
import {
  basisName,
  decisionNames,
  inCompatibleMode,
  plannedGroups,
  verdictModeName,
  verdictName,
  verdictTone,
  type FingerprintReport,
  type ModelTestResult,
} from "./modelTestTypes";

const confidence = (value?: number | null) =>
  value == null ? "—" : `${(value * 100).toFixed(2)}%`;
const seconds = (ms?: number | null) =>
  ms == null ? "—" : `${(ms / 1000).toFixed(1)}s`;
const prediction = (report?: FingerprintReport | null) =>
  report?.prediction_name || report?.prediction || "—";

/** What the job came to, by its verdict where it kept one. Jobs of earlier versions kept none. */
function conclusion(job: ModelTestResult, running: boolean) {
  const outcome =
    job.classification?.outcome ??
    (job.completion_reason === "automatic_degradation" ? "degraded" : null);
  if (running) return { text: "检测中", tone: "neutral" };
  if (!outcome && job.status === "completed")
    return { text: "历史记录未保存结论", tone: "neutral" };
  return {
    text: verdictName(outcome, job.report),
    tone: verdictTone(outcome),
  };
}

export function ModelFingerprintResult({
  job,
  running,
}: {
  job: ModelTestResult;
  running: boolean;
}) {
  const { report, classification } = job,
    candidates = report?.results ?? [];
  const planned = plannedGroups(job.planned_groups),
    used = report?.used_outputs ?? job.valid_groups ?? 0;
  const verdict = conclusion(job, running),
    evidence = classification?.basis
      ? classification
      : job.automatic_disposition,
    basis = basisName(evidence?.basis, evidence?.group_indexes);
  return (
    <div className="lm-fingerprint-result">
      <dl>
        <div>
          <dt>结论</dt>
          <dd>
            <span className={`detection-badge is-${verdict.tone}`}>
              {verdict.text}
            </span>
            {report && planned === 1 && <span className="muted">初步判断</span>}
            {inCompatibleMode(job.bank_version) && (
              <span className="muted">兼容模式</span>
            )}
          </dd>
        </div>
        {!running &&
          classification?.outcome === "unavailable" &&
          classification.reason && (
            <div>
              <dt>原因</dt>
              <dd>{classification.reason}</dd>
            </div>
          )}
        <div>
          <dt>采样</dt>
          <dd>
            {used} / {planned} 组有效
            {!running && report && used < planned && (
              <span className="muted">样本不足，置信度低</span>
            )}
          </dd>
        </div>
        <div>
          <dt>判定模式</dt>
          <dd>{verdictModeName(job)}</dd>
        </div>
        <div>
          <dt>请求模型</dt>
          <dd>{job.requested_model}</dd>
        </div>
        <div>
          <dt>转发模型</dt>
          <dd>{job.forwarded_model || "—"}</dd>
        </div>
        <div>
          <dt>返回模型</dt>
          <dd>{job.returned_models.join("、") || "—"}</dd>
        </div>
        <div>
          <dt>耗时</dt>
          <dd>{seconds(job.duration_ms || null)}</dd>
        </div>
        {basis && (
          <div>
            <dt>判定依据</dt>
            <dd>{basis}</dd>
          </div>
        )}
        {report && (
          <>
            <div>
              <dt>预测模型</dt>
              <dd>
                {report.decision === "not_model"
                  ? "序列异常，无法分析"
                  : report.decision === "unscorable"
                    ? "有效样本不足，无法分析"
                    : prediction(report)}
                {report.merged_class && (
                  <span className="muted">合并类别，无法区分</span>
                )}
              </dd>
            </div>
            <div>
              <dt>置信度</dt>
              <dd>{confidence(report.probability)}</dd>
            </div>
          </>
        )}
      </dl>
      {!!candidates.length && (
        <div className="lm-candidates" role="table" aria-label="模型候选排名">
          <div role="row" className="lm-candidate-heading">
            <span role="columnheader">候选模型</span>
            <span role="columnheader">评分</span>
            <span role="columnheader">置信度</span>
          </div>
          {candidates.slice(0, 5).map((candidate, index) => (
            <div role="row" key={candidate.model}>
              <span role="cell">
                <small>{index + 1}</small>
                {candidate.display_name || candidate.model}
              </span>
              <span role="cell">
                {candidate.score == null ? "—" : candidate.score.toFixed(3)}
              </span>
              <span role="cell">{confidence(candidate.probability)}</span>
            </div>
          ))}
        </div>
      )}
    </div>
  );
}

const groupStatuses: Record<string, string> = {
  queued: "等待",
  running: "等待响应",
  receiving: "接收中",
  analyzing: "分析中",
  skipped: "提前结束",
  retrying: "等待重试",
  completed: "完成",
  failed: "失败",
  cancelled: "已停止",
};
export function ModelTestGroups({
  groups,
}: {
  groups: NonNullable<ModelTestResult["groups"]>;
}) {
  return (
    <div className="model-test-groups">
      <div className="model-test-group-head" aria-hidden="true">
        <span>分组</span>
        <span>状态</span>
        <span>预测模型</span>
        <span>置信度</span>
        <span>耗时</span>
      </div>
      {groups.map((group) => {
        const sample = group.report?.diagnostics?.[0];
        return (
          <details key={group.index} open={!!group.error}>
            <summary>
              <span>
                <ChevronRight size={14} aria-hidden="true" />第 {group.index} 组
              </span>
              <span>{groupStatuses[group.status] ?? group.status}</span>
              <span>{prediction(group.report)}</span>
              <span>{confidence(group.report?.probability)}</span>
              <span>{seconds(group.duration_ms)}</span>
            </summary>
            <div>
              <dl>
                {group.report?.decision && (
                  <div>
                    <dt>评分状态</dt>
                    <dd>{decisionNames[group.report.decision] ?? "—"}</dd>
                  </div>
                )}
                {sample && (
                  <div>
                    <dt>有效整数</dt>
                    <dd>
                      {sample.parsed_numbers} / 至少 {sample.minimum_numbers}
                    </dd>
                  </div>
                )}
                {group.expected != null && (
                  <div>
                    <dt>目标整数</dt>
                    <dd>{group.expected}</dd>
                  </div>
                )}
                <div>
                  <dt>已派发</dt>
                  <dd>{group.attempts} 次</dd>
                </div>
                <div>
                  <dt>首字</dt>
                  <dd>{seconds(group.ttft_ms)}</dd>
                </div>
              </dl>
              {group.error && <p className="bad-text">{group.error}</p>}
              {group.uncertain && (
                <p className="muted">上游结果未知，未自动重放。</p>
              )}
            </div>
          </details>
        );
      })}
    </div>
  );
}

export function TokenizerResult({ job }: { job: ModelTestResult }) {
  if (!job.tokenizer_probe) return null;
  const value = job.tokenizer,
    report = value?.report;
  const status =
    (
      {
        running: "探测中",
        completed: "已完成",
        cancelled: "已停止",
        interrupted: "已中断",
        failed: "探测失败",
      } as Record<string, string>
    )[value?.status ?? ""] ||
    (job.status === "running" || job.status === "queued"
      ? "等待数字采样完成"
      : "未执行");
  const claim = value?.baseline_drift
    ? "基线漂移，无法确认一致性"
    : (
        {
          consistent: "与请求模型一致",
          inconsistent: "与请求模型不一致",
          uncertain: "无法确认一致性",
        } as Record<string, string>
      )[report?.claim?.status ?? ""] || "请求模型暂无分词器参照";
  return (
    <section className="lm-tokenizer">
      <h3>
        分词器探测 <span>{status}</span>
      </h3>
      <dl>
        <div>
          <dt>请求数</dt>
          <dd>{value?.requests ?? 0} / 22</dd>
        </div>
        {report && (
          <>
            <div>
              <dt>候选</dt>
              <dd>
                {report.kind === "unknown" ? "未知分词器" : report.name}
                {report.kind === "related" ? "（相近）" : ""}
              </dd>
            </div>
            <div>
              <dt>一致性</dt>
              <dd>{claim}</dd>
            </div>
          </>
        )}
      </dl>
      {value?.baseline_drift && (
        <p className="bad-text">两次基线的输入 Token 用量不一致。</p>
      )}
      {value?.error && <p className="bad-text">{value.error}</p>}
      {!!report?.candidates.length && (
        <details>
          <summary>分词器候选</summary>
          <ul>
            {report.candidates.map((c) => (
              <li key={c.id}>
                <span>{c.name}</span>
                <span>{confidence(c.probability)}</span>
              </li>
            ))}
          </ul>
        </details>
      )}
    </section>
  );
}
