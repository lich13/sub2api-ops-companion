import SwiftUI

/// Matches `ConnectionBatchResults` in `desktop/src/ConnectionBatch.tsx`.
public struct ConnectionBatchBanner: View {
    public let batch: OperationBatch?
    public var online: Bool
    public let onOpenBatchDetails: (String) -> Void
    public var onCancelBatch: ((String) -> Void)?
    public let onDismiss: () -> Void
    public var autoDismiss: Bool
    public var dismissDelay: Duration

    @State private var expanded: Bool = false

    public init(
        batch: OperationBatch?,
        online: Bool = true,
        onOpenBatchDetails: @escaping (String) -> Void,
        onCancelBatch: ((String) -> Void)? = nil,
        onDismiss: @escaping () -> Void,
        autoDismiss: Bool = true,
        dismissDelay: Duration = .seconds(3)
    ) {
        self.batch = batch
        self.online = online
        self.onOpenBatchDetails = onOpenBatchDetails
        self.onCancelBatch = onCancelBatch
        self.onDismiss = onDismiss
        self.autoDismiss = autoDismiss
        self.dismissDelay = dismissDelay
    }

    /// A completed job only counts as passed when the connection test itself succeeded.
    public static func isPassed(_ job: Operation) -> Bool {
        job.status == "completed" && job.result?.success == true
    }

    static func isActive(_ status: String) -> Bool {
        ["queued", "running", "checking"].contains(status)
    }

    public static func isFinished(_ batch: OperationBatch) -> Bool {
        !batch.items.isEmpty && batch.items.allSatisfy { OperationStore.isTerminal($0.status) }
    }

    public static func progressText(_ batch: OperationBatch) -> String {
        let unfinished = batch.items.filter { isActive($0.status) }.count
        let passed = batch.items.filter(isPassed).count
        let total = batch.items.count
        return "\(unfinished > 0 ? "已完成" : "已结束") \(total - unfinished)/\(total) · 通过 \(passed)"
    }

    public static func statusText(_ job: Operation) -> String {
        if job.status == "completed" {
            return isPassed(job) ? "测试通过" : "测试失败"
        }
        switch job.status {
        case "queued": return "等待执行"
        case "running": return "测试中"
        case "checking": return "核对结果"
        case "needs_confirmation": return "待核对"
        case "failed": return "未执行"
        case "cancelled": return "已停止"
        case "superseded": return "已替代"
        default: return "待核对"
        }
    }

    public static func modelText(_ job: Operation) -> String {
        let rawRequested = job.result?.requested_model ?? job.requested.model_id ?? ""
        let requested = rawRequested.isEmpty ? "原生默认" : rawRequested
        let actual = job.result?.actual_model ?? ""
        if !actual.isEmpty && actual != requested {
            return "\(requested) → \(actual)"
        }
        if actual.isEmpty && job.result != nil {
            return "\(requested) → 未返回"
        }
        return requested
    }

    public static func durationText(_ job: Operation) -> String {
        guard let ms = job.result?.duration_ms else { return "—" }
        return String(format: "%.2f s", Double(ms) / 1000.0)
    }

    public static func feedbackText(_ job: Operation) -> String {
        if let error = job.result?.error, !error.isEmpty { return error }
        if let reason = job.reason, !reason.isEmpty { return reason }
        return "—"
    }

    private static func resultColor(_ job: Operation) -> Color {
        if job.result?.success == true { return DS.good }
        if ["failed", "needs_confirmation", "completed"].contains(job.status) { return DS.bad }
        return DS.ink
    }

    public var body: some View {
        if let batch, !batch.items.isEmpty {
            let finished = Self.isFinished(batch)
            let allPassed = batch.items.allSatisfy(Self.isPassed)
            let canCancel = !finished && batch.items.contains {
                $0.action == "test"
                    && ($0.status == "queued" || $0.status == "needs_confirmation")
                    && ($0.started_at == nil || $0.started_at?.isEmpty == true)
            }
            VStack(alignment: .leading, spacing: 8) {
                HStack(spacing: 10) {
                    if !finished {
                        ProgressView().controlSize(.small)
                    } else {
                        StatusDot(allPassed ? .good : .warning)
                    }
                    Text("测试连接")
                        .font(DS.fontCompactSemibold)
                        .foregroundStyle(DS.ink)
                    Text(Self.progressText(batch))
                        .font(DS.fontCompactMedium)
                        .monospacedDigit()
                        .foregroundStyle(DS.muted)

                    Spacer()

                    if canCancel, let onCancelBatch {
                        Button("停止未开始") {
                            onCancelBatch(batch.batch_id)
                        }
                        .buttonStyle(LinearButtonStyle(variant: .danger, compact: true))
                        .disabled(!online)
                    }

                    Button("查看详情") {
                        onOpenBatchDetails(batch.batch_id)
                    }
                    .buttonStyle(LinearButtonStyle(variant: .secondary, compact: true))

                    LinearIconButton(
                        systemName: expanded ? "chevron.up" : "chevron.down",
                        label: expanded ? "收起逐项结果" : "展开逐项结果",
                        size: 11,
                        boxSize: 24
                    ) {
                        expanded.toggle()
                    }

                    LinearIconButton(systemName: "xmark", label: "关闭结果", size: 11, boxSize: 24, action: onDismiss)
                }

                if expanded {
                    itemList(batch.items)
                }
            }
            .padding(.horizontal, 12)
            .padding(.vertical, 8)
            .linearSurface(.flat, radius: DS.cornerRadius, background: DS.surface)
            .task(id: "\(batch.batch_id):\(finished):\(autoDismiss)") {
                guard finished && autoDismiss else { return }
                try? await Task.sleep(for: dismissDelay)
                guard !Task.isCancelled else { return }
                onDismiss()
            }
        }
    }

    private func itemList(_ items: [Operation]) -> some View {
        LinearBoundedScrollView(maxHeight: 220) {
            Grid(alignment: .leading, horizontalSpacing: 12, verticalSpacing: 6) {
                GridRow {
                    ForEach(["账号", "结果", "模型", "耗时", "反馈"], id: \.self) { title in
                        Text(title)
                            .font(DS.fontResetTimeSemibold)
                            .foregroundStyle(DS.muted)
                    }
                }
                ForEach(items) { job in
                    GridRow {
                        Text(verbatim: job.accountNameText)
                            .font(DS.fontCompact)
                            .foregroundStyle(DS.ink)
                            .lineLimit(1)
                            .help(job.accountNameText)
                        HStack(spacing: 4) {
                            if job.status == "running" {
                                ProgressView().controlSize(.mini)
                            }
                            Text(Self.statusText(job))
                                .font(DS.fontCompactMedium)
                                .foregroundStyle(Self.resultColor(job))
                        }
                        Text(verbatim: Self.modelText(job))
                            .font(DS.fontCompact)
                            .foregroundStyle(DS.ink)
                            .lineLimit(1)
                        Text(Self.durationText(job))
                            .font(DS.fontCompact)
                            .monospacedDigit()
                            .foregroundStyle(DS.muted)
                        Text(verbatim: Self.feedbackText(job))
                            .font(DS.fontCompact)
                            .foregroundStyle(DS.muted)
                            .lineLimit(2)
                            .textSelection(.enabled)
                    }
                }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
        }
    }
}
