import SwiftUI

enum DetectionLogLabels {
    static let statuses: [String: String] = [
        "completed": "已完成", "failed": "失败", "cancelled": "已停止",
        "interrupted": "已中断", "needs_confirmation": "待确认",
    ]
    static let triggers: [String: String] = [
        "scheduled": "定时检测", "recheck": "降智复查", "error": "错误触发",
        "slow": "慢首字", "recovery": "额度恢复验证", "credit": "用卡恢复验证",
    ]
    static let notices: [String: String] = [
        "pending": "待推送", "queued": "待推送", "retry": "待重试",
        "delivered": "已推送", "suppressed": "已取消", "failed": "投递失败",
    ]

    static func verdict(_ summary: DetectionLogSummary) -> String {
        switch summary.outcome {
        case "unavailable" where summary.classification == nil && !summary.analysis_available:
            return "历史详情不可用"
        case "normal", "degraded", "aggregate_degraded", "unavailable":
            return ModelTestWording.verdict(outcome: summary.outcome, predictionName: summary.prediction_name)
        default:
            return statuses[summary.outcome] ?? "待核对"
        }
    }

    static func marks(_ summary: DetectionLogSummary) -> [String] {
        ModelTestWording.marks(
            sampleCount: summary.sample_count,
            hasReport: summary.analysis_available,
            bankVersion: summary.bank_version
        )
    }

    /// The conclusion's own basis, or that of what was done about it.
    static func basis(_ summary: DetectionLogSummary) -> String? {
        ModelTestWording.basis(summary.classification?.basis, groups: summary.classification?.group_indexes)
            ?? [summary.disposition, summary.recovery].lazy
                .compactMap { ModelTestWording.basis($0?.basis, groups: $0?.group_indexes) }.first
    }

    static func prediction(_ summary: DetectionLogSummary) -> String {
        [summary.prediction_name ?? "", summary.prediction].first { !$0.isEmpty } ?? "—"
    }

    /// Whether the first group is worth telling apart from all of them together.
    static func showsFirstGroup(_ summary: DetectionLogSummary) -> Bool {
        summary.sample_count != 1 && !summary.first_prediction.isEmpty
    }
}

public struct DetectionLogsTableView: View {
    public let online: Bool
    public let connectionKey: String
    public var active: Bool
    public var onSelectLog: ((DetectionLog) -> Void)?

    @State private var feed = DetectionLogStore()
    @State private var fallbackSelectedRow: DetectionLog? = nil
    @State private var viewportWidth: CGFloat = 1100

    public init(online: Bool, connectionKey: String, active: Bool = true, onSelectLog: ((DetectionLog) -> Void)? = nil) {
        self.online = online
        self.connectionKey = connectionKey
        self.active = active
        self.onSelectLog = onSelectLog
    }

    public var body: some View {
        ZStack {
            VStack(alignment: .leading, spacing: 10) {
                HStack {
                    Text("\(feed.items.count) 条记录")
                        .font(DS.fontCompact)
                        .monospacedDigit()
                        .foregroundStyle(DS.muted)
                    Spacer()
                    Button("刷新记录") {
                        Task { await feed.load(replace: true, online: online) }
                    }
                    .buttonStyle(LinearButtonStyle(variant: .secondary, compact: true))
                    .disabled(!online || feed.loading)
                }

                if !feed.error.isEmpty {
                    HStack(spacing: 8) {
                        Text(feed.error)
                            .font(DS.fontCompact)
                            .foregroundStyle(DS.bad)
                        Button("重试") {
                            Task { await feed.load(replace: true, online: online) }
                        }
                        .buttonStyle(LinearButtonStyle(variant: .secondary, compact: true))
                    }
                }

                ScrollView(.horizontal, showsIndicators: false) {
                    VStack(spacing: 0) {
                        headerRow
                        Rectangle().fill(DS.line).frame(height: 1)
                        if feed.items.isEmpty {
                            LinearEmptyState(
                                icon: feed.error.isEmpty ? "doc.plaintext" : "exclamationmark.triangle",
                                message: feed.loading ? "正在读取…" : (feed.error.isEmpty ? "暂无自动检测记录" : "记录暂不可用")
                            )
                        } else {
                            ForEach(Array(feed.items.enumerated()), id: \.element.job_id) { idx, row in
                                DetectionLogRowView(row: row, extraWidth: extraWidth) {
                                    if let onSelectLog {
                                        onSelectLog(row)
                                    } else {
                                        fallbackSelectedRow = row
                                    }
                                }
                                if idx < feed.items.count - 1 {
                                    Rectangle().fill(DS.hairline).frame(height: 0.5)
                                }
                            }
                        }
                    }
                    .frame(minWidth: max(1041, viewportWidth), maxWidth: .infinity, alignment: .leading)
                }
                .focusEffectDisabled()
                .onGeometryChange(for: CGFloat.self) { $0.size.width } action: { viewportWidth = $0 }
                .linearSurface(.flat, radius: DS.cardRadius, background: DS.surface)

                if feed.cursor != nil {
                    Button(feed.loading ? "加载中…" : "加载更早记录") {
                        Task { await feed.load(replace: false, online: online) }
                    }
                    .buttonStyle(LinearButtonStyle(variant: .secondary, compact: true))
                    .disabled(!online || feed.loading)
                }
            }

            if let selectedRow = fallbackSelectedRow {
                DetectionLogDetailModal(row: selectedRow, online: online) {
                    self.fallbackSelectedRow = nil
                }
            }
        }
        .task(id: "\(connectionKey):\(online):\(active)") {
            feed.bind(connectionKey: connectionKey)
            guard active else { return }
            await feed.load(replace: true, online: online)
        }
    }

    private var extraWidth: CGFloat {
        max(0, viewportWidth - 1041)
    }

    private var headerRow: some View {
        HStack(spacing: 7) {
            colHead("结果时间", width: 96)
            colHead("账号", width: 112 + round(extraWidth * 0.25))
            colHead("模型", width: 100 + round(extraWidth * 0.20))
            colHead("触发", width: 104)
            colHead("执行", width: 58)
            colHead("结论", width: 106)
            colHead("预测模型", width: 116 + round(extraWidth * 0.30))
            colHead("置信度", width: 80)
            colHead("处置／恢复", width: 106 + round(extraWidth * 0.25))
            colHead("通知", width: 76)
            Spacer(minLength: 0)
        }
        .padding(.horizontal, 12)
        .frame(height: DS.tableHeaderHeight)
        .background(DS.surfaceSubtle)
    }

    private func colHead(_ title: String, width: CGFloat) -> some View {
        Text(title)
            .font(DS.fontTableHeader)
            .foregroundStyle(DS.muted)
            .frame(width: width, alignment: .leading)
    }
}

private struct DetectionLogRowView: View {
    let row: DetectionLog
    let extraWidth: CGFloat
    let onTap: () -> Void
    @State private var isHovered: Bool = false

    private enum BadgeTone { case good, warn, bad, neutral }

    var body: some View {
        Button(action: onTap) {
            HStack(alignment: .center, spacing: 7) {
                Text(BeijingTime.fullTime(row.created_at))
                    .font(DS.fontResetTime)
                    .monospacedDigit()
                    .foregroundStyle(DS.muted)
                    .frame(width: 96, alignment: .leading)

                VStack(alignment: .leading, spacing: 2) {
                    Text(row.account_name.isEmpty ? "账号 #\(row.account_id)" : row.account_name)
                        .font(DS.fontCompactSemibold)
                        .foregroundStyle(DS.ink)
                        .lineLimit(1)
                    Text("#\(row.account_id)")
                        .font(DS.fontPriorityMeta).monospacedDigit()
                        .foregroundStyle(DS.muted)
                }
                .frame(width: 112 + round(extraWidth * 0.25), alignment: .leading)

                Text(verbatim: row.model_id)
                    .font(DS.fontPriorityMeta).monospacedDigit()
                    .foregroundStyle(DS.ink)
                    .lineLimit(1)
                    .frame(width: 100 + round(extraWidth * 0.20), alignment: .leading)

                let triggerSummary = row.triggers.map { DetectionLogLabels.triggers[$0] ?? "自动检测" }.joined(separator: "、")
                VStack(alignment: .leading, spacing: 2) {
                    Text(triggerSummary.isEmpty ? "自动检测" : triggerSummary)
                        .font(DS.fontCompact)
                        .foregroundStyle(DS.ink)
                        .lineLimit(1)
                    Text("\(ModelTestWording.plannedGroups(row.summary.sample_count)) 组")
                        .font(DS.fontResetTime)
                        .monospacedDigit()
                        .foregroundStyle(DS.muted)
                }
                .frame(width: 104, alignment: .leading)

                badge(
                    DetectionLogLabels.statuses[row.status] ?? "待核对",
                    tone: row.status == "failed" ? .bad : ((row.status == "completed" || row.status == "cancelled") ? .neutral : .warn)
                )
                    .frame(width: 58, alignment: .leading)

                VStack(alignment: .leading, spacing: 2) {
                    badge(DetectionLogLabels.verdict(row.summary), tone: outcomeTone(row))
                    let marks = DetectionLogLabels.marks(row.summary)
                    if !marks.isEmpty {
                        Text(marks.joined(separator: " · "))
                            .font(DS.fontUsageStat)
                            .foregroundStyle(DS.muted)
                    }
                }
                .frame(width: 106, alignment: .leading)

                let showsFirstGroup = DetectionLogLabels.showsFirstGroup(row.summary)
                let prediction = DetectionLogLabels.prediction(row.summary)
                let confidence = ModelTestWording.percent(row.summary.probability)
                VStack(alignment: .leading, spacing: 2) {
                    if showsFirstGroup {
                        Text(verbatim: "首组 \(row.summary.first_prediction)")
                    }
                    Text(verbatim: showsFirstGroup ? "汇总 \(prediction)" : prediction)
                }
                .font(DS.fontResetTime)
                .foregroundStyle(DS.ink)
                .lineLimit(1)
                .frame(width: 116 + round(extraWidth * 0.30), alignment: .leading)

                VStack(alignment: .leading, spacing: 2) {
                    if showsFirstGroup {
                        Text("首组 \(ModelTestWording.percent(row.summary.first_probability))")
                    }
                    Text(showsFirstGroup ? "汇总 \(confidence)" : confidence)
                }
                .font(DS.fontResetTime)
                .monospacedDigit()
                .foregroundStyle(DS.ink)
                .frame(width: 80, alignment: .leading)

                receiptsCell(row)
                    .frame(width: 106 + round(extraWidth * 0.25), alignment: .leading)

                if let n = row.notification {
                    VStack(alignment: .leading, spacing: 2) {
                        badge(
                            DetectionLogLabels.notices[n.status] ?? "待核对",
                            tone: n.status == "failed" ? .bad : ((n.status == "delivered" || n.status == "suppressed") ? .neutral : .warn)
                        )
                        if n.merged {
                            Text("合并用卡通知")
                                .font(DS.fontUsageStat)
                                .foregroundStyle(DS.muted)
                        }
                    }
                    .frame(width: 76, alignment: .leading)
                } else {
                    Text("无通知记录")
                        .font(DS.fontResetTime)
                        .foregroundStyle(DS.muted)
                        .frame(width: 76, alignment: .leading)
                }
                Spacer(minLength: 0)
            }
            .padding(.horizontal, 12)
            .padding(.vertical, 9)
            .background(isHovered ? DS.rowHover : DS.clear)
            .contentShape(Rectangle())
        }
        .buttonStyle(.linearPlain)
        .onHover { isHovered = $0 }
    }

    private func badge(_ text: String, tone: BadgeTone) -> some View {
        let fg: Color = switch tone {
        case .good: DS.good
        case .warn: DS.warn
        case .bad: DS.bad
        case .neutral: DS.muted
        }
        let bg: Color = switch tone {
        case .good: DS.goodBg
        case .warn: DS.warnBg
        case .bad: DS.badBg
        case .neutral: DS.surfaceSubtle
        }
        return Text(text)
            .font(DS.fontResetTimeSemibold)
            .foregroundStyle(fg)
            .padding(.horizontal, 6)
            .padding(.vertical, 2)
            .background(bg)
            .clipShape(RoundedRectangle(cornerRadius: DS.badgeRadius))
    }

    private func outcomeTone(_ row: DetectionLog) -> BadgeTone {
        switch row.summary.outcome {
        case "normal": return .good
        case "degraded", "aggregate_degraded", "failed": return .bad
        case "cancelled": return .neutral
        default: return .warn
        }
    }

    private func pendingTone(_ status: String?) -> BadgeTone {
        if status == "failed" { return .bad }
        if status == "cancelled" { return .neutral }
        return .warn
    }

    @ViewBuilder
    private func receiptsCell(_ row: DetectionLog) -> some View {
        let s = row.summary
        let verifying = row.triggers.contains(where: { $0 == "recovery" || $0 == "credit" }) || s.verification != nil
        VStack(alignment: .leading, spacing: 3) {
            if let disp = s.disposition {
                badge(
                    disp.marked == true ? "标记已保存" : "标记待核对",
                    tone: disp.marked == true ? .bad : pendingTone(disp.status)
                )
                badge(
                    disp.schedule_verified == true ? "停调度已确认" : "停调度待核对",
                    tone: disp.schedule_verified == true ? .bad : pendingTone(disp.status)
                )
            }
            if let rec = s.recovery {
                badge(
                    rec.mark_cleared == true ? "已取消降智标记" : "取消标记待核对",
                    tone: rec.mark_cleared == true ? .good : pendingTone(rec.status)
                )
            }
            if verifying {
                let verLabel = s.verification?.status == "passed"
                    ? "模型验证通过"
                    : (s.verification?.status == "failed" ? "模型验证失败" : "模型验证待核对")
                badge(
                    verLabel,
                    tone: s.verification?.status == "passed" ? .good : pendingTone(s.verification?.status)
                )
            }
            if let rest = s.restoration {
                badge(
                    rest.status == "restored" ? "已恢复调度" : "恢复调度待核对",
                    tone: rest.status == "restored" ? .good : pendingTone(rest.status)
                )
            }
            if s.disposition == nil && s.recovery == nil && !verifying && s.restoration == nil {
                Text("—")
                    .font(DS.fontResetTime)
                    .foregroundStyle(DS.muted)
            }
        }
    }
}

/// Only the parts of `/model-tests/:id` the log detail shows, as `DetectionLogs.tsx` reads them,
/// so an unrelated field of the full job does not hide the group list.
struct DetectionLogJobGroups: Decodable, Sendable {
    struct Group: Decodable, Sendable, Identifiable {
        let index: Int
        let status: String
        let duration_ms: Double?
        var id: Int { index }
    }

    let id: String
    let groups: [Group]?

    /// The job's groups, or an empty list and the reason the detail could not be read.
    @MainActor
    static func load(jobId: String) async -> (groups: [Group], note: String) {
        do {
            let job: DetectionLogJobGroups = try await RustBridge.shared.api("GET", "/model-tests/\(jobId)")
            guard job.id == jobId else { throw RustBridgeError("任务详情不匹配") }
            return (job.groups ?? [], "")
        } catch {
            let detail = error.localizedDescription
            return ([], detail.isEmpty ? "任务详情暂不可用，已保留结果摘要。" : "任务详情暂不可用，已保留结果摘要（\(detail)）")
        }
    }
}

public struct DetectionLogDetailModal: View {
    public let row: DetectionLog
    public let online: Bool
    public let onClose: () -> Void

    @State private var groups: [DetectionLogJobGroups.Group] = []
    @State private var loading: Bool = false
    @State private var note: String = ""

    public init(row: DetectionLog, online: Bool, onClose: @escaping () -> Void) {
        self.row = row
        self.online = online
        self.onClose = onClose
    }

    public var body: some View {
        ZStack {
            DS.backdrop.ignoresSafeArea().onTapGesture(perform: onClose)
            LinearModalCard(
                title: "自动检测日志",
                subtitle: "\(row.account_name) · #\(row.account_id)",
                width: 560,
                onClose: onClose
            ) {
                LinearBoundedScrollView(maxHeight: 460) {
                    VStack(alignment: .leading, spacing: 10) {
                        VStack(alignment: .leading, spacing: 6) {
                            fact("请求模型", row.model_id, mono: true)
                            let triggerText = row.triggers.map { DetectionLogLabels.triggers[$0] ?? "自动检测" }.joined(separator: "、")
                            fact("触发", triggerText.isEmpty ? "自动检测" : triggerText)
                            let summary = row.summary
                            fact("采样", summary.used_outputs == nil
                                ? "\(ModelTestWording.plannedGroups(summary.sample_count)) 组"
                                : ModelTestWording.samples(valid: summary.used_outputs, planned: summary.sample_count))
                            fact("判定模式", ModelTestWording.verdictMode(summary.verdict_mode, degradedModel: summary.degraded_model_id))
                            fact("执行状态", DetectionLogLabels.statuses[row.status] ?? "待核对")
                            fact("结论", ([DetectionLogLabels.verdict(summary)] + DetectionLogLabels.marks(summary)).joined(separator: " · "))
                            if let reason = summary.reason, !reason.isEmpty {
                                fact("说明", reason)
                            }
                            if let basis = DetectionLogLabels.basis(summary) {
                                fact("判定依据", basis)
                            }
                            if let decision = ModelTestWording.decision(summary.decision) {
                                fact("评分状态", decision)
                            }
                            fact("预测模型", DetectionLogLabels.prediction(summary))
                            fact("置信度", ModelTestWording.percent(summary.probability))
                            if let groups = summary.group_predictions, !groups.isEmpty {
                                ForEach(Array(groups.enumerated()), id: \.offset) { _, group in
                                    fact("第 \(group.index) 组", (group.prediction?.isEmpty == false) ? group.prediction! : "—")
                                }
                            } else if DetectionLogLabels.showsFirstGroup(summary) {
                                fact("首组预测", "\(summary.first_prediction) · \(ModelTestWording.percent(summary.first_probability))")
                            }
                            if let bank = summary.bank_version, !bank.revision.isEmpty {
                                fact("本轮指纹库", ModelTestWording.bankVersion(bank))
                            }
                            if let disp = row.summary.disposition {
                                let m = disp.marked == true ? "标记已保存" : "标记待核对"
                                let sv = disp.schedule_verified == true ? "停调度已确认" : "停调度待核对"
                                let r = disp.reason.isEmpty ? "" : " · \(disp.reason)"
                                fact("降智处置", "\(m) · \(sv)\(r)")
                            }
                            if let rec = row.summary.recovery {
                                let recText = rec.mark_cleared == true
                                    ? "已取消降智标记"
                                    : (rec.reason.isEmpty ? "恢复待核对" : rec.reason)
                                fact("复查恢复", recText)
                            }
                            if row.triggers.contains(where: { $0 == "recovery" || $0 == "credit" }) || row.summary.verification != nil {
                                let verText = row.summary.verification?.status == "passed"
                                    ? "模型验证通过"
                                    : ((row.summary.verification?.reason.isEmpty == false) ? row.summary.verification!.reason : "验证回执不可用")
                                fact("恢复验证", verText)
                            }
                            if let rest = row.summary.restoration {
                                let restText = rest.status == "restored" ? "已恢复调度" : "恢复待核对"
                                fact("调度恢复", "\(restText) · \(BeijingTime.fullTime(rest.completed_at))")
                            }
                            if let n = row.notification {
                                let noticeText = (DetectionLogLabels.notices[n.status] ?? "状态待核对") + (n.merged ? "（合并用卡通知）" : "")
                                fact("通知", noticeText)
                                if let delivered = n.delivered_at, !delivered.isEmpty {
                                    fact("推送时间", BeijingTime.fullTime(delivered))
                                }
                            } else {
                                fact("通知", "无通知记录")
                            }
                            fact("开始时间", BeijingTime.fullTime(row.started_at))
                            fact("结束时间", BeijingTime.fullTime(row.completed_at))
                            if !row.error.isEmpty {
                                fact("原因", row.error)
                            }
                        }
                        .padding(12)
                        .background(DS.surfaceSubtle)
                        .clipShape(RoundedRectangle(cornerRadius: DS.panelRadius))

                        if loading {
                            Text("正在读取任务详情")
                                .font(DS.fontCompact)
                                .foregroundStyle(DS.muted)
                        } else if !groups.isEmpty {
                            HStack(spacing: 8) {
                                ForEach(groups) { g in
                                    Text("第 \(g.index) 组：\(ModelTestWording.groupStatus(g.status))\(g.duration_ms.map { String(format: " · %.1f 秒", $0 / 1000.0) } ?? "")")
                                        .font(DS.fontResetTime)
                                        .monospacedDigit()
                                        .foregroundStyle(DS.ink)
                                        .padding(.horizontal, 8)
                                        .padding(.vertical, 4)
                                        .background(DS.surfaceSubtle)
                                        .clipShape(RoundedRectangle(cornerRadius: DS.insetRadius))
                                }
                            }
                        } else if !note.isEmpty {
                            Text(note)
                                .font(DS.fontResetTime)
                                .foregroundStyle(DS.muted)
                        } else {
                            Text("历史详情不可用")
                                .font(DS.fontResetTime)
                                .foregroundStyle(DS.muted)
                        }
                    }
                }
            } footer: {
                Spacer()
                Button("关闭", action: onClose)
                    .buttonStyle(LinearButtonStyle(variant: .secondary))
            }
            .sub2opsDialogFocus(onEscape: onClose)
            .task(id: "\(row.job_id):\(online)") {
                groups = []
                note = ""
                guard online else {
                    loading = false
                    return
                }
                loading = true
                defer { loading = false }
                let detail = await DetectionLogJobGroups.load(jobId: row.job_id)
                guard !Task.isCancelled else { return }
                groups = detail.groups
                note = detail.note
            }
        }
    }

    private func fact(_ key: String, _ value: String, mono: Bool = false) -> some View {
        HStack(alignment: .top) {
            Text(key)
                .font(DS.fontCompact)
                .foregroundStyle(DS.muted)
                .frame(width: 88, alignment: .leading)
            if mono && value != "—" {
                LinearInlineCode(value)
            } else {
                Text(verbatim: value)
                    .font(DS.fontCompactMedium)
                    .monospacedDigit()
                    .foregroundStyle(DS.ink)
            }
            Spacer()
        }
    }
}
