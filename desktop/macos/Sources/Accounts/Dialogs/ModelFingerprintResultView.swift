import SwiftUI

/// Matches the result area of `desktop/src/ModelTestDialog.tsx` and `desktop/src/ModelFingerprintResult.tsx`.
public struct ModelFingerprintResultView: View {
    public let job: ModelTestJob
    @State private var openGroups: Set<Int> = []

    public init(job: ModelTestJob) {
        self.job = job
    }

    struct Fact: Identifiable, Equatable {
        let label: String
        let value: String
        var note = ""
        var mono = false
        var id: String { label }
    }

    /// A strict test from before conclusions were kept has none; one that ended by marking the account
    /// had found it degraded.
    nonisolated static func outcome(_ job: ModelTestJob) -> String? {
        job.classification?.outcome ?? (job.completion_reason == "automatic_degradation" ? "degraded" : nil)
    }

    nonisolated static func verdict(_ job: ModelTestJob) -> String {
        guard job.isTerminal else { return "检测中" }
        let outcome = outcome(job)
        if outcome == nil, job.status == "completed" { return "历史记录未保存结论" }
        return ModelTestWording.verdict(outcome: outcome, predictionName: job.report?.prediction_name)
    }

    nonisolated static func marks(_ job: ModelTestJob) -> [String] {
        ModelTestWording.marks(
            sampleCount: job.planned_groups,
            hasReport: job.report != nil,
            bankVersion: job.report?.bank_version ?? job.bank_version
        )
    }

    /// Why a test ended before all its groups were sampled.
    nonisolated static func earlyEnd(_ job: ModelTestJob) -> String? {
        switch job.completion_reason {
        case "confidence_99": return "匹配度达到 99%，提前完成"
        case "automatic_degradation" where job.groups?.contains { $0.status == "skipped" } == true:
            return "首组命中降智规则，提前完成"
        default: return nil
        }
    }

    nonisolated static func facts(_ job: ModelTestJob) -> [Fact] {
        let report = job.report
        let valid = report?.used_outputs ?? job.valid_groups ?? 0
        let short = job.isTerminal && report != nil && valid < ModelTestWording.plannedGroups(job.planned_groups)
        var facts = [
            Fact(
                label: "采样",
                value: ModelTestWording.samples(valid: valid, planned: job.planned_groups),
                note: short ? "样本不足，置信度低" : ""
            ),
            Fact(label: "判定模式", value: ModelTestWording.verdictMode(job.verdict_mode, degradedModel: job.degraded_model_id)),
        ]
        if job.isTerminal, let basis = basis(job) {
            facts.append(Fact(label: "判定依据", value: basis))
        }
        if let report {
            facts.append(Fact(label: "预测模型", value: predictionText(report)))
            facts.append(Fact(label: "置信度", value: ModelTestWording.percent(report.probability)))
        }
        if let requested = job.requested_model, !requested.isEmpty {
            facts.append(Fact(label: "请求模型", value: requested, mono: true))
            if let forwarded = job.forwarded_model, !forwarded.isEmpty, forwarded != requested {
                facts.append(Fact(label: "转发模型", value: forwarded, mono: true))
            }
            facts.append(Fact(label: "返回模型", value: returnedModelsText(job), mono: true))
        }
        if let duration = job.duration_ms, duration > 0 {
            facts.append(Fact(label: "耗时", value: seconds(duration)))
        }
        if let queued = job.queued_at {
            facts.append(Fact(label: "排队时间", value: BeijingTime.fullTime(queued)))
        }
        if let started = job.started_at {
            facts.append(Fact(label: "开始时间", value: BeijingTime.fullTime(started)))
        }
        if let bank = job.bank_version ?? report?.bank_version, !bank.revision.isEmpty {
            facts.append(Fact(label: "本轮指纹库", value: ModelTestWording.bankVersion(bank)))
        }
        return facts
    }

    nonisolated static func groupFacts(_ group: ModelTestGroupStatus) -> [Fact] {
        var facts: [Fact] = []
        if let decision = ModelTestWording.decision(group.report?.decision) {
            facts.append(Fact(label: "评分状态", value: decision))
        }
        if let sample = group.report?.diagnostics?.first {
            facts.append(Fact(label: "有效整数", value: "\(sample.parsed_numbers) / 至少 \(sample.minimum_numbers)"))
        }
        if let expected = group.expected {
            facts.append(Fact(label: "目标整数", value: "\(expected)"))
        }
        facts.append(Fact(label: "已派发", value: "\(group.attempts ?? 0) 次"))
        facts.append(Fact(label: "首字", value: seconds(group.ttft_ms)))
        return facts
    }

    nonisolated private static func basis(_ job: ModelTestJob) -> String? {
        ModelTestWording.basis(job.classification?.basis, groups: job.classification?.group_indexes)
            ?? ModelTestWording.basis(job.automatic_disposition?.basis, groups: job.automatic_disposition?.group_indexes)
    }

    nonisolated static func predictionText(_ report: ModelFingerprintReport?) -> String {
        [report?.prediction_name, report?.prediction].compactMap { $0 }.first { !$0.isEmpty } ?? "—"
    }

    nonisolated static func seconds(_ milliseconds: Double?) -> String {
        milliseconds.map { String(format: "%.2f s", $0 / 1000.0) } ?? "—"
    }

    nonisolated public static func returnedModelsText(_ job: ModelTestJob) -> String {
        let models = job.returned_models ?? []
        return models.isEmpty ? "—" : models.joined(separator: "、")
    }

    nonisolated public static func scoreText(_ value: Double?) -> String {
        value.map { String(format: "%.3f", $0) } ?? "—"
    }

    nonisolated public static func diagnosticsSummary(_ diag: ModelTestGroupDiagnostics) -> String {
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
                Text(statusText)
                    .font(DS.fontCompactSemibold)
                    .monospacedDigit()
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

            HStack(alignment: .firstTextBaseline, spacing: 8) {
                factLabel("结论")
                Text(Self.verdict(job))
                    .font(DS.fontCompactSemibold)
                    .foregroundStyle(verdictColor)
                ForEach(Self.marks(job), id: \.self) { mark in
                    Text(mark)
                        .font(DS.fontCompact)
                        .foregroundStyle(DS.muted)
                }
                Spacer(minLength: 0)
            }

            if job.isTerminal, let reason = job.classification?.reason, !reason.isEmpty {
                Text(verbatim: reason)
                    .font(DS.fontCompact)
                    .foregroundStyle(DS.warn)
                    .fixedSize(horizontal: false, vertical: true)
            }

            factGrid(Self.facts(job))

            if let note = Self.earlyEnd(job) {
                Text(note)
                    .font(DS.fontCompact)
                    .foregroundStyle(DS.muted)
            }

            if let candidates = job.report?.results, !candidates.isEmpty {
                candidateTable(candidates)
            }

            if let groups = job.groups, !groups.isEmpty {
                VStack(alignment: .leading, spacing: 5) {
                    groupColumns(
                        name: "分组", status: "状态", prediction: "预测模型", confidence: "置信度", duration: "耗时",
                        statusColor: DS.muted, color: DS.muted, isOpen: nil
                    )
                    .padding(.horizontal, 8)
                    ForEach(groups) { group in
                        groupRow(group)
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

    private func factLabel(_ label: String) -> some View {
        Text(label)
            .font(DS.fontCompact)
            .foregroundStyle(DS.muted)
            .frame(width: 64, alignment: .leading)
    }

    private func factGrid(_ facts: [Fact]) -> some View {
        LazyVGrid(
            columns: [GridItem(.flexible(), spacing: 12, alignment: .topLeading), GridItem(.flexible(), alignment: .topLeading)],
            alignment: .leading,
            spacing: 6
        ) {
            ForEach(facts) { fact in
                HStack(alignment: .firstTextBaseline, spacing: 8) {
                    factLabel(fact.label)
                    VStack(alignment: .leading, spacing: 1) {
                        Text(verbatim: fact.value)
                            .font(fact.mono ? DS.fontMono11 : DS.fontCompact)
                            .monospacedDigit()
                            .foregroundStyle(DS.ink)
                            .textSelection(.enabled)
                        if !fact.note.isEmpty {
                            Text(fact.note)
                                .font(DS.fontResetTime)
                                .foregroundStyle(DS.warn)
                        }
                    }
                    .fixedSize(horizontal: false, vertical: true)
                    Spacer(minLength: 0)
                }
            }
        }
    }

    private func groupColumns(
        name: String, status: String, prediction: String, confidence: String, duration: String,
        statusColor: Color, color: Color, isOpen: Bool?
    ) -> some View {
        HStack(spacing: 8) {
            Image(systemName: isOpen == true ? "chevron.down" : "chevron.right")
                .font(DS.iconFont(9, weight: .semibold))
                .foregroundStyle(DS.muted)
                .frame(width: 10)
                .opacity(isOpen == nil ? 0 : 1)
            Text(name).foregroundStyle(color).frame(width: 52, alignment: .leading)
            Text(status).foregroundStyle(statusColor).frame(width: 60, alignment: .leading)
            Text(verbatim: prediction).foregroundStyle(color).lineLimit(1).frame(maxWidth: .infinity, alignment: .leading)
            Text(confidence).foregroundStyle(color).frame(width: 60, alignment: .trailing)
            Text(duration).foregroundStyle(color).frame(width: 60, alignment: .trailing)
        }
        .font(isOpen == nil ? DS.fontResetTimeSemibold : DS.fontCompact)
        .monospacedDigit()
    }

    private func groupRow(_ group: ModelTestGroupStatus) -> some View {
        let isOpen = openGroups.contains(group.index)
        return VStack(alignment: .leading, spacing: 8) {
            Button {
                openGroups.formSymmetricDifference([group.index])
            } label: {
                groupColumns(
                    name: "第 \(group.index) 组",
                    status: ModelTestWording.groupStatus(group.status),
                    prediction: Self.predictionText(group.report),
                    confidence: ModelTestWording.percent(group.report?.probability),
                    duration: Self.seconds(group.duration_ms),
                    statusColor: group.status == "failed" ? DS.bad : DS.muted,
                    color: DS.ink,
                    isOpen: isOpen
                )
                .contentShape(Rectangle())
            }
            .buttonStyle(.linearPlain)
            .accessibilityValue(isOpen ? "已展开" : "已收起")

            if isOpen {
                factGrid(Self.groupFacts(group))
                if let error = group.error, !error.isEmpty {
                    Text(verbatim: error)
                        .font(DS.fontCompact)
                        .foregroundStyle(DS.bad)
                        .fixedSize(horizontal: false, vertical: true)
                        .textSelection(.enabled)
                }
                if group.uncertain == true {
                    Text("上游结果未知，未自动重放。")
                        .font(DS.fontCompact)
                        .foregroundStyle(DS.muted)
                }
                if let diagnostics = group.diagnostics {
                    Text(Self.diagnosticsSummary(diagnostics))
                        .font(DS.fontResetTime)
                        .monospacedDigit()
                        .foregroundStyle(DS.muted)
                        .fixedSize(horizontal: false, vertical: true)
                        .textSelection(.enabled)
                }
            }
        }
        .padding(.horizontal, 8)
        .padding(.vertical, 6)
        .linearSurface(.flat, radius: DS.badgeRadius, background: DS.surface)
    }

    private func candidateTable(_ candidates: [ModelFingerprintCandidateScore]) -> some View {
        Grid(alignment: .leading, horizontalSpacing: 10, verticalSpacing: 5) {
            GridRow {
                Text("候选模型")
                Color.clear.frame(height: 1)
                Text("评分")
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
                    Text(ModelTestWording.percent(cand.probability))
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
        let basisText = ModelTestWording.basis(disp.basis, groups: disp.group_indexes).map { "\($0) · " } ?? ""
        if disp.kind == "recheck" {
            return basisText + (disp.reason ?? "")
        }
        let markText = disp.marked == true ? "标记已保存" : "标记待核对"
        let schedText = disp.schedule_verified == true ? "停调度已确认" : "停调度未确认"
        let suffix = (disp.reason?.isEmpty == false) ? "：\(disp.reason!)" : ""
        return "\(basisText)\(markText) · \(schedText)\(suffix)"
    }

    private var statusTone: StatusDot.Tone {
        if job.status == "failed" { return .bad }
        guard job.status == "completed" else { return .warning }
        switch Self.outcome(job) {
        case "degraded": return .bad
        case "normal": return .good
        default: return .warning
        }
    }

    private var verdictColor: Color {
        guard job.isTerminal else { return DS.muted }
        switch Self.outcome(job) {
        case "degraded": return DS.bad
        case "normal": return DS.good
        default: return DS.warn
        }
    }

    private var statusText: String {
        switch job.status {
        case "queued": return "排队中"
        case "needs_confirmation": return "账号已变化，需重新确认"
        case "completed": return "已完成"
        case "cancelled": return "已停止"
        case "interrupted": return "服务重启后中断"
        case "failed": return "模型测试失败"
        default:
            return job.phase == "tokenizer"
                ? "数字采样完成 · 分词器探测中"
                : "\(job.completed_groups ?? 0) / \(ModelTestWording.plannedGroups(job.planned_groups)) 组采样中"
        }
    }

    private func metricPill(_ label: String, value: String) -> some View {
        VStack(alignment: .leading, spacing: 2) {
            Text(label)
                .font(DS.fontUsageStat)
                .foregroundStyle(DS.muted)
            Text(verbatim: value)
                .font(DS.fontCompactSemibold)
                .monospacedDigit()
                .foregroundStyle(DS.ink)
                .lineLimit(1)
        }
    }
}
