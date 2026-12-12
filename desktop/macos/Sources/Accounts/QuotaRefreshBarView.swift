import SwiftUI

public struct QuotaRefreshBarView: View {
    public let job: QuotaRefreshHeader?
    public var onDismiss: (() -> Void)?

    @State private var failuresExpanded: Bool = false

    public init(job: QuotaRefreshHeader?, onDismiss: (() -> Void)? = nil) {
        self.job = job
        self.onDismiss = onDismiss
    }

    /// Accounts the batch left incomplete (`AccountControls.tsx`).
    public static func failures(in job: QuotaRefreshHeader?) -> [QuotaRefreshEntry] {
        job?.items.filter { $0.status == "failed" || $0.status == "partial" } ?? []
    }

    static func failureReason(_ entry: QuotaRefreshEntry) -> String {
        let name = entry.account_name?.isEmpty == false
            ? entry.account_name!
            : entry.account_id.map { "账号 #\($0)" } ?? "未知账号"
        let reason = entry.error?.isEmpty == false ? entry.error! : "部分窗口查询失败"
        return "\(name)：\(reason)"
    }

    public var body: some View {
        let total = job?.total ?? 0
        let completed = job?.completed ?? 0
        if let job, job.status != "idle", total > 0 {
            let active = job.status == "running" || job.status == "queued"
            let failures = Self.failures(in: job)
            let ratio = min(1.0, max(0.0, Double(completed) / Double(max(1, total))))
            VStack(alignment: .leading, spacing: 6) {
                HStack(spacing: 10) {
                    if active {
                        ProgressView().controlSize(.small)
                    } else {
                        StatusDot(job.status == "completed" && failures.isEmpty ? .good : .warning)
                    }
                    Text(active ? "正在刷新全部用量" : "用量刷新已完成")
                        .font(DS.fontCompactMedium)
                        .foregroundStyle(DS.ink)

                    ZStack(alignment: .leading) {
                        Capsule()
                            .fill(DS.usageTrackBg)
                            .frame(width: 120, height: 6)
                        Capsule()
                            .fill(DS.accent)
                            .frame(width: ratio > 0 ? max(3, 120 * CGFloat(ratio)) : 0, height: 6)
                    }

                    Text("\(completed) / \(total)")
                        .font(DS.fontCompact)
                        .monospacedDigit()
                        .foregroundStyle(DS.muted)

                    if !failures.isEmpty {
                        Button {
                            failuresExpanded.toggle()
                        } label: {
                            HStack(spacing: 4) {
                                Text("\(failures.count) 个账号未完整更新")
                                    .font(DS.fontCompactMedium)
                                    .monospacedDigit()
                                    .foregroundStyle(DS.warn)
                                Image(systemName: failuresExpanded ? "chevron.down" : "chevron.right")
                                    .font(DS.iconFont(9, weight: .semibold))
                                    .foregroundStyle(DS.warn)
                            }
                            .contentShape(Rectangle())
                        }
                        .buttonStyle(.linearPlain)
                    }

                    Spacer()
                    if let doneAt = job.completed_at, !doneAt.isEmpty {
                        Text(BeijingTime.fullTime(doneAt))
                            .font(DS.fontResetTime)
                            .monospacedDigit()
                            .foregroundStyle(DS.muted)
                    }
                    if !active, let onDismiss {
                        LinearIconButton(systemName: "xmark", label: "收起刷新状态", size: 11, boxSize: 24, action: onDismiss)
                    }
                }

                if failuresExpanded && !failures.isEmpty {
                    VStack(alignment: .leading, spacing: 3) {
                        ForEach(Array(failures.enumerated()), id: \.offset) { _, entry in
                            Text(Self.failureReason(entry))
                                .font(DS.fontResetTime)
                                .foregroundStyle(DS.muted)
                                .lineLimit(2)
                                .textSelection(.enabled)
                        }
                    }
                    .padding(.leading, 22)
                }
            }
            .padding(.horizontal, 12)
            .padding(.vertical, 8)
            .linearSurface(.flat, radius: DS.cornerRadius, background: DS.surface)
        }
    }
}
