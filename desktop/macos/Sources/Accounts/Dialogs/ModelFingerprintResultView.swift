import SwiftUI

/// Matches the result area of `desktop/src/ModelTestDialog.tsx` and `desktop/src/ModelFingerprintResult.tsx`.
public struct ModelFingerprintResultView: View {
    public let job: ModelTestJob

    public init(job: ModelTestJob) {
        self.job = job
    }

    /// Engine, planned groups and verdict mode the task ran with.
    public static func sourceLine(_ job: ModelTestJob) -> String {
        let verdict = job.verdict_mode == "relaxed"
            ? "宽松模式 · \(job.degraded_model_id ?? DefaultModelId.legacyDegraded.rawValue)"
            : "严格模式"
        return "\(ModelTestEngine.name(for: job.engine)) · \(job.planned_groups ?? 3) 组 · \(verdict)"
    }

    /// Relaxed-mode verdict for finished non-LM Detector tasks.
    public static func relaxedVerdict(_ job: ModelTestJob) -> String? {
        guard job.verdict_mode == "relaxed", job.engine != "lm_detector", job.isTerminal,
              let outcome = job.classification?.outcome
        else { return nil }
        switch outcome {
        case "degraded": return "判定降智"
        case "normal": return "未命中降智模型"
        default: return "无法判定"
        }
    }

    public static func fingerprintLabel(_ report: ModelFingerprintReport?) -> String {
        switch report?.decision {
        case "not_model": return "序列异常，无法分析"
        case "unscorable": return "有效样本不足，无法分析"
        default:
            if let name = report?.prediction_name, !name.isEmpty { return name }
            return "等待分析"
        }
    }

    public static func fingerprintQualifier(_ report: ModelFingerprintReport?) -> String {
        let base = report?.decision == "partial"
            ? "初步结果"
            : ((report?.results ?? []).isEmpty ? "" : "汇总结果")
        return base + (report?.merged_class == true ? " · 合并类别，无法区分" : "")
    }

    public static func returnedModelsText(_ job: ModelTestJob) -> String {
        let models = job.returned_models ?? []
        return models.isEmpty ? "—" : models.joined(separator: "、")
    }

    public static func confidenceText(_ value: Double?) -> String {
        value.map { String(format: "%.2f%%", $0 * 100.0) } ?? "—"
    }

    public static func scoreText(_ value: Double?) -> String {
        value.map { String(format: "%.3f", $0) } ?? "—"
    }

    public static func diagnosticsSummary(_ diag: ModelTestGroupDiagnostics) -> String {
        let proto = diag.response_protocol ?? diag.protocol ?? "—"
        let http = diag.http_status.map(String.init) ?? "—"
        let contentType = diag.content_type.flatMap { $0.isEmpty ? nil : $0 } ?? "—"
        let firstType = diag.first_event_type.flatMap { $0.isEmpty ? nil : $0 } ?? "—"
        let firstMs = diag.first_event_ms.map { String(format: "%.2fs", $0 / 1000.0) } ?? "—"
        let lastType = diag.last_event_type.flatMap { $0.isEmpty ? nil : $0 } ?? "—"
        let out = diag.output_tokens.map(String.init) ?? "—"
        let maxOut = diag.max_output_tokens.map { " / \($0)" } ?? ""
        let reasoning = diag.reasoning_tokens.map(String.init) ?? "—"
        let bytes = diag.bytes ?? 0
        let end = diag.end_reason.flatMap { $0.isEmpty ? nil : $0 } ?? "—"
        return "\(proto) · HTTP \(http) · \(contentType) · 首事件 \(firstType) · \(firstMs) · 末事件 \(lastType)"
            + " · 输出 Token \(out)\(maxOut) · 思考 Token \(reasoning) · 接收 \(bytes) bytes · 结束 \(end)"
    }

    public var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            HStack(spacing: 8) {
                StatusDot(statusTone)
                Text(headlineText)
                    .font(DS.fontCompactSemibold)
                    .foregroundStyle(DS.ink)
                Spacer()
                if let attempts = job.attempts {
                    Text("\(attempts) 次请求")
                        .font(DS.fontResetTime)
                        .monospacedDigit()
                        .foregroundStyle(DS.muted)
                }
                if let stamp = job.completed_at ?? job.started_at ?? job.queued_at {
                    Text(BeijingTime.fullTime(stamp))
                        .font(DS.fontResetTime)
                        .monospacedDigit()
                        .foregroundStyle(DS.muted)
                }
            }

            Text(Self.sourceLine(job))
                .font(DS.fontResetTime)
                .foregroundStyle(DS.muted)

            if let verdict = Self.relaxedVerdict(job) {
                Text(verdict)
                    .font(DS.fontCompactSemibold)
                    .foregroundStyle(job.classification?.outcome == "degraded" ? DS.bad : DS.ink)
            }

            if job.engine == "lm_detector" {
                HStack(spacing: 8) {
                    Text(verbatim: Self.fingerprintLabel(job.report))
                        .font(DS.fontCompactSemibold)
                        .foregroundStyle(DS.ink)
                    let qualifier = Self.fingerprintQualifier(job.report)
                    if !qualifier.isEmpty {
                        Text(qualifier)
                            .font(DS.fontResetTime)
                            .foregroundStyle(DS.muted)
                    }
                }
            }

            HStack(spacing: 12) {
                if let pred = job.report?.prediction_name ?? job.report?.prediction, !pred.isEmpty {
                    metricPill("指纹推测", value: pred)
                }
                if let prob = job.report?.probability {
                    let digits = job.engine == "lm_detector" ? 2 : 1
                    metricPill("匹配度", value: String(format: "%.\(digits)f%%", prob * 100.0))
                }
                metricPill(
                    "有效组数",
                    value: "\(job.report?.used_outputs ?? job.valid_groups ?? 0)/\(job.planned_groups ?? 3)"
                )
                if let duration = job.duration_ms, duration > 0 {
                    metricPill("耗时", value: String(format: "%.1fs", duration / 1000.0))
                }
            }

            if let req = job.requested_model, !req.isEmpty {
                HStack(spacing: 12) {
                    metricPill("请求模型", value: req, mono: true)
                    if let fwd = job.forwarded_model, !fwd.isEmpty, fwd != job.requested_model {
                        metricPill("转发模型", value: fwd, mono: true)
                    }
                    metricPill("返回模型", value: Self.returnedModelsText(job), mono: true)
                }
            }

            if job.queued_at != nil || job.started_at != nil {
                HStack(spacing: 12) {
                    if let queued = job.queued_at {
                        metricPill("排队时间", value: BeijingTime.fullTime(queued))
                    }
                    if let started = job.started_at {
                        metricPill("开始时间", value: BeijingTime.fullTime(started))
                    }
                }
            }

            if let reason = job.classification?.reason, !reason.isEmpty {
                Text(reason)
                    .font(DS.fontResetTime)
                    .foregroundStyle(DS.warn)
            }

            if let candidates = job.report?.results, !candidates.isEmpty {
                candidateTable(candidates)
            }

            if let groups = job.groups, !groups.isEmpty {
                VStack(alignment: .leading, spacing: 5) {
                    Text("各组采样与预测")
                        .font(DS.fontResetTimeSemibold)
                        .foregroundStyle(DS.muted)
                    ForEach(groups) { g in
                        VStack(alignment: .leading, spacing: 3) {
                            HStack(spacing: 8) {
                                Text("第 \(g.index) 组")
                                    .font(DS.fontResetTimeSemibold)
                                    .monospacedDigit()
                                    .foregroundStyle(DS.ink)
                                Text(groupLabel(g.status))
                                    .font(DS.fontResetTime)
                                    .foregroundStyle(g.status == "failed" ? DS.bad : DS.muted)
                                if let att = g.attempts {
                                    Text("\(att) 次")
                                        .font(DS.fontResetTime)
                                        .monospacedDigit()
                                        .foregroundStyle(DS.muted)
                                }
                                Text("首字 \(g.ttft_ms.map { String(format: "%.1fs", $0 / 1000.0) } ?? "—")")
                                    .font(DS.fontResetTime)
                                    .monospacedDigit()
                                    .foregroundStyle(DS.muted)
                                Text("耗时 \(g.duration_ms.map { String(format: "%.1fs", $0 / 1000.0) } ?? "—")")
                                    .font(DS.fontResetTime)
                                    .monospacedDigit()
                                    .foregroundStyle(DS.muted)
                                if let gReport = g.report {
                                    let gPred = gReport.prediction_name ?? gReport.prediction ?? "无排名"
                                    let merged = gReport.merged_class == true ? " · 合并类别，无法区分" : ""
                                    Text(verbatim: (gPred.isEmpty ? "无排名" : gPred) + merged)
                                        .font(DS.fontResetTimeSemibold)
                                        .foregroundStyle(DS.ink)
                                        .lineLimit(1)
                                }
                                Spacer(minLength: 0)
                            }
                            if let diag = g.diagnostics {
                                Text(Self.diagnosticsSummary(diag))
                                    .font(DS.fontUsageStat)
                                    .monospacedDigit()
                                    .foregroundStyle(DS.muted)
                                    .fixedSize(horizontal: false, vertical: true)
                                    .textSelection(.enabled)
                            }
                            if let gErr = g.error, !gErr.isEmpty {
                                Text(verbatim: gErr)
                                    .font(DS.fontResetTime)
                                    .foregroundStyle(DS.bad)
                            }
                        }
                        .padding(.horizontal, 8)
                        .padding(.vertical, 5)
                        .linearSurface(.flat, radius: DS.badgeRadius, background: DS.surface)
                    }
                }
            }

            if job.tokenizer_probe == true || job.tokenizer != nil {
                tokenizerSection
            }

            if let disp = job.automatic_disposition {
                Text(dispositionSummary(disp))
                    .font(DS.fontResetTime)
                    .foregroundStyle(disp.marked == true ? DS.bad : DS.ink)
            }

            if let err = job.error, !err.isEmpty {
                DiagnosticTextView(text: err)
            }
        }
        .padding(12)
        .linearSurface(.flat, radius: DS.cornerRadius, background: DS.surfaceSubtle)
    }

    private func candidateTable(_ candidates: [ModelFingerprintCandidateScore]) -> some View {
        Grid(alignment: .leading, horizontalSpacing: 10, verticalSpacing: 5) {
            GridRow {
                Text("候选模型")
                Color.clear.frame(height: 1)
                Text("排名分数")
                Text("置信度")
            }
            .font(DS.fontResetTimeSemibold)
            .foregroundStyle(DS.muted)
            ForEach(Array(candidates.prefix(5).enumerated()), id: \.offset) { index, cand in
                GridRow {
                    HStack(spacing: 6) {
                        Text("\(index + 1)")
                            .font(DS.fontUsageStat)
                            .monospacedDigit()
                            .foregroundStyle(DS.muted)
                        Text(verbatim: cand.display_name ?? cand.model)
                            .font(DS.fontCompact)
                            .foregroundStyle(DS.ink)
                            .lineLimit(1)
                    }
                    .frame(width: 180, alignment: .leading)
                    GeometryReader { geo in
                        ZStack(alignment: .leading) {
                            Capsule().fill(DS.line)
                            Capsule()
                                .fill(DS.accent)
                                .frame(width: geo.size.width * CGFloat(min(1, max(0, cand.probability ?? 0))))
                        }
                    }
                    .frame(height: 5)
                    Text(Self.scoreText(cand.score))
                        .font(DS.fontPriorityMeta)
                        .monospacedDigit()
                        .foregroundStyle(DS.muted)
                        .gridColumnAlignment(.trailing)
                    Text(Self.confidenceText(cand.probability))
                        .font(DS.fontPriorityMeta)
                        .monospacedDigit()
                        .foregroundStyle(DS.ink)
                        .gridColumnAlignment(.trailing)
                }
            }
        }
    }

    @ViewBuilder
    private var tokenizerSection: some View {
        let tok = job.tokenizer
        let report = tok?.report
        let statusText: String = switch tok?.status {
        case "running": "探测中"
        case "completed": "已完成"
        case "cancelled": "已停止"
        case "interrupted": "已中断"
        case "failed": "探测失败"
        default: (job.status == "running" || job.status == "queued") ? "等待数字采样完成" : "未执行"
        }
        let claimText: String = if tok?.baseline_drift == true {
            "基线漂移，无法确认一致性"
        } else {
            switch report?.claim?.status {
            case "consistent": "与请求模型一致"
            case "inconsistent": "与请求模型不一致"
            case "uncertain": "无法确认一致性"
            default: "请求模型暂无分词器参照"
            }
        }
        VStack(alignment: .leading, spacing: 6) {
            HStack(spacing: 8) {
                Text("分词器探测")
                    .font(DS.fontResetTimeSemibold)
                    .foregroundStyle(DS.ink)
                Text(statusText)
                    .font(DS.fontResetTime)
                    .foregroundStyle(tok?.status == "failed" ? DS.bad : DS.muted)
                Spacer()
            }
            HStack(spacing: 12) {
                metricPill("请求数", value: "\(tok?.requests ?? 0) / 22")
                if let report {
                    let candName = (report.kind == "unknown" ? "未知分词器" : report.name)
                        + (report.kind == "related" ? "（相近）" : "")
                    metricPill("候选", value: candName)
                    metricPill("一致性", value: claimText)
                }
            }
            if tok?.baseline_drift == true {
                Text("两次基线的输入 Token 用量不一致。")
                    .font(DS.fontResetTime)
                    .foregroundStyle(DS.bad)
            }
            if let tokErr = tok?.error, !tokErr.isEmpty {
                Text(verbatim: tokErr)
                    .font(DS.fontResetTime)
                    .foregroundStyle(DS.bad)
            }
            if let cands = report?.candidates, !cands.isEmpty {
                HStack(spacing: 8) {
                    ForEach(Array(cands.prefix(4).enumerated()), id: \.offset) { _, c in
                        Text(verbatim: "\(c.name) \(String(format: "%.2f%%", c.probability * 100.0))")
                            .font(DS.fontUsageStat)
                            .monospacedDigit()
                            .foregroundStyle(DS.muted)
                    }
                }
            }
        }
        .padding(8)
        .linearSurface(.flat, radius: DS.badgeRadius, background: DS.surface)
    }

    private func dispositionSummary(_ disp: ModelTestAutomaticDisposition) -> String {
        let basisText: String = switch disp.basis {
        case "sample_family":
            "第 \((disp.group_indexes ?? []).map(String.init).joined(separator: "、")) 组跨家族证据"
        case "aggregate":
            "最终汇总"
        default:
            "单组"
        }
        if disp.kind == "recheck" {
            return "\(basisText) · \(disp.reason ?? "")"
        }
        let markText = disp.marked == true ? "标记已保存" : "标记待核对"
        let schedText = disp.schedule_verified == true ? "停调度已确认" : "停调度未确认"
        let suffix = (disp.reason?.isEmpty == false) ? "：\(disp.reason!)" : ""
        return "\(basisText) · \(markText) · \(schedText)\(suffix)"
    }

    private var statusTone: StatusDot.Tone {
        if job.status != "completed" {
            return job.status == "failed" ? .bad : .warning
        }
        let outcome = job.classification?.outcome ?? ""
        if outcome == "degraded" || outcome == "aggregate_degraded" { return .bad }
        if outcome == "normal" { return .good }
        return .warning
    }

    private var headlineText: String {
        switch job.status {
        case "queued": return "已排队"
        case "needs_confirmation": return "账号已变化，需重新确认"
        case "cancelled": return "已停止"
        case "interrupted": return "服务重启后中断"
        case "failed": return "模型测试失败"
        case "running", "retrying":
            if job.phase == "tokenizer" {
                return "数字采样完成 · 分词器探测中"
            }
            return "\(job.completed_groups ?? 0)/\(job.planned_groups ?? 3) 组采样中"
        default:
            if job.completion_reason == "automatic_degradation" {
                return (job.engine == "lm_detector" || job.verdict_mode == "relaxed")
                    ? "检测完成 · 判定降智"
                    : "首组命中降智模型"
            }
            if job.completion_reason == "confidence_99" {
                return "已提前完成"
            }
            switch job.classification?.outcome {
            case "degraded", "aggregate_degraded": return "判定存在降智特征"
            case "normal": return "未确认降智（指纹正常）"
            case "unavailable": return "样本不足，暂无法判断"
            default: return "已完成"
            }
        }
    }

    private func groupLabel(_ raw: String) -> String {
        switch raw {
        case "completed": return "完成"
        case "running": return "等待响应"
        case "receiving": return "接收中"
        case "analyzing": return "分析中"
        case "retrying": return "等待重试"
        case "queued": return "等待"
        case "skipped": return "提前结束"
        case "failed": return "失败"
        case "cancelled": return "已停止"
        default: return raw
        }
    }

    private func metricPill(_ label: String, value: String, mono: Bool = false) -> some View {
        VStack(alignment: .leading, spacing: 2) {
            Text(label)
                .font(DS.fontUsageStat)
                .foregroundStyle(DS.muted)
            Text(verbatim: value)
                .font(mono ? DS.fontMono11 : DS.fontCompactSemibold)
                .monospacedDigit()
                .foregroundStyle(DS.ink)
                .lineLimit(1)
        }
    }
}
