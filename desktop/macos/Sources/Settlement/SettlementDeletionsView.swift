import SwiftUI

/// 管理 › 账号删除: unfinished deletion jobs (`settlement.deletions`, `isActive`) with 重试删除 and 取消删除
/// (`POST accountDeletionRetry` / `accountDeletionCancel`, body `{version}`).
/// Web reference: `DeletionsList` in `ManageView.tsx`.
public struct SettlementDeletionsView: View {
    @Bindable public var store: AppStore
    public var settlement: SettlementStore
    /// False while the block is hidden behind another tab or page, or the connection is offline.
    public var active: Bool

    /// Shared reads this block shows; the page shell re-reads them while the block is visible.
    public nonisolated static let resources: Set<SettlementStore.Resource> = [.deletions]

    /// The server works through its jobs on its own; this is the only settlement data read on a timer.
    var pollInterval: Duration = .seconds(10)

    public init(store: AppStore, settlement: SettlementStore, active: Bool) {
        self.store = store
        self.settlement = settlement
        self.active = active
    }

    // MARK: - Rules

    enum Action: String, CaseIterable, Sendable {
        case retry
        case cancel

        var label: String { self == .retry ? "重试删除" : "取消删除" }
    }

    nonisolated static func actions(for job: SettlementDeletionJob) -> [Action] {
        switch job.status {
        case "failed": return [.retry, .cancel]
        case "queued": return [.cancel]
        default: return []
        }
    }

    /// True while the server still changes a job by itself; a failed job waits for the admin.
    nonisolated static func inProgress(_ jobs: [SettlementDeletionJob]) -> Bool {
        jobs.contains { ["queued", "running", "verify"].contains($0.status) }
    }

    /// Nil once the job no longer offers the action.
    nonisolated static func request(
        _ action: Action,
        jobId: Int,
        in jobs: [SettlementDeletionJob]
    ) -> SettlementConfirmRequest? {
        guard let job = jobs.first(where: { $0.id == jobId }), actions(for: job).contains(action) else { return nil }
        let retry = action == .retry
        return SettlementConfirmRequest(
            message: retry
                ? "重新删除账号「\(job.account_name)」？删除后无法恢复。"
                : "取消删除账号「\(job.account_name)」？账号将保留。",
            facts: [
                SettlementFact(label: "账号编号", value: "#\(job.account_id)"),
                SettlementFact(label: "当前状态", value: SettlementFormat.deletionLabel(job.status)),
            ],
            path: retry ? SettlementPath.accountDeletionRetry(job.id) : SettlementPath.accountDeletionCancel(job.id),
            body: ["version": .int(Int64(job.version))]
        )
    }

    // MARK: - Body

    public var body: some View {
        let polling = active && store.state.foreground != false && Self.inProgress(settlement.deletions)
        SettlementResourceView(settlement: settlement, resources: Self.resources, active: active) {
            SettlementList(items: settlement.deletions.filter(\.isActive), emptyText: "暂无待处理删除") { job in
                row(job)
            }
        }
        .task(id: polling) {
            guard polling else { return }
            while true {
                do { try await Task.sleep(for: pollInterval) } catch { return }
                await settlement.refresh(Self.resources)
            }
        }
    }

    private func row(_ job: SettlementDeletionJob) -> some View {
        HStack(spacing: SettlementLayout.columnSpacing) {
            VStack(alignment: .leading, spacing: 4) {
                HStack(spacing: 6) {
                    Text(verbatim: job.account_name)
                        .font(DS.fontBodySemibold)
                        .foregroundStyle(DS.ink)
                        .lineLimit(1)
                    Text("#\(job.account_id)")
                        .font(DS.fontPriorityMeta)
                        .monospacedDigit()
                        .foregroundStyle(DS.muted)
                }
                SettlementStatusLabel(job.status, label: SettlementFormat.deletionLabel(job.status))
                if let error = job.error, !error.isEmpty { SettlementNotice(error, tone: .error) }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            Text(SettlementFormat.time(job.updated_at))
                .font(DS.fontCompact)
                .monospacedDigit()
                .foregroundStyle(DS.muted)
            HStack(spacing: SettlementLayout.actionSpacing) {
                ForEach(Self.actions(for: job), id: \.self) { action in
                    Button(action.label) { confirm(action, job: job) }
                        .buttonStyle(LinearButtonStyle(variant: .secondary, compact: true))
                        .disabled(!active)
                }
            }
            .frame(width: 154, alignment: .trailing)
        }
    }

    private func confirm(_ action: Action, job: SettlementDeletionJob) {
        let settlement = settlement
        SettlementModal.present(store: store) { dismiss in
            SettlementConfirmSheet(
                store: store,
                settlement: settlement,
                title: action.label,
                confirmLabel: action.label,
                dismissLabel: "返回",
                destructive: action == .retry,
                refreshing: Self.resources,
                doneMessage: action == .retry ? "已重新加入删除队列" : "已取消删除任务",
                request: { Self.request(action, jobId: job.id, in: settlement.deletions) },
                onClose: dismiss
            )
        }
    }
}
