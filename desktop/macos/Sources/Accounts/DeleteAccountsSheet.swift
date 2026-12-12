import SwiftUI

public struct DeleteAccountsSheet: View {
    public let accounts: [Account]
    @Bindable public var store: AppStore
    public let onDeleted: (Set<Int>) -> Void
    public let onClose: () -> Void

    struct ProgressRow: Equatable {
        enum Status: Equatable { case waiting, running, deleted, failed }
        var status: Status
        var message: String
    }

    @State private var busy: Bool = false
    @State private var done: Bool = false
    @State private var error: String = ""
    @State private var progress: [Int: ProgressRow] = [:]
    @State private var deletedIds: Set<Int> = []
    @State private var pendingRequest = PendingBatchRequest()

    public init(
        accounts: [Account],
        store: AppStore,
        onDeleted: @escaping (Set<Int>) -> Void,
        onClose: @escaping () -> Void
    ) {
        self.accounts = accounts
        self.store = store
        self.onDeleted = onDeleted
        self.onClose = onClose
    }

    private var affectedChildrenCount: Int {
        let parentIds = Set(accounts.map(\.id))
        return store.accounts.filter { acc in
            guard let pid = acc.parent_account_id else { return false }
            return parentIds.contains(pid) && !parentIds.contains(acc.id)
        }.count
    }

    private var started: Bool { busy || done }

    static func childrenByParent(of accounts: [Account], in all: [Account]) -> [Int: [Int]] {
        let parentIds = Set(accounts.map(\.id))
        var map: [Int: [Int]] = [:]
        for child in all {
            guard let pid = child.parent_account_id, parentIds.contains(pid) else { continue }
            map[pid, default: []].append(child.id)
        }
        return map
    }

    /// Per-account progress of a delete batch. Only a completed job whose result says `deleted`
    /// counts; a deleted parent also removes the children it took with it.
    static func progress(
        accounts: [Account],
        batch: OperationBatch,
        childrenByParent: [Int: [Int]]
    ) -> (rows: [Int: ProgressRow], deleted: Set<Int>) {
        let jobs = Dictionary(batch.items.map { ($0.account_id, $0) }, uniquingKeysWith: { _, last in last })
        var rows: [Int: ProgressRow] = [:]
        var deleted = Set<Int>()
        for acc in accounts {
            let job = jobs[acc.id]
            if let job, job.status == "completed", job.result?.deleted == true {
                deleted.insert(acc.id)
                deleted.formUnion(childrenByParent[acc.id] ?? [])
                deleted.formUnion(job.child_account_ids ?? [])
                rows[acc.id] = ProgressRow(status: .deleted, message: "已删除")
                continue
            }
            let terminal = job.map { OperationStore.isTerminal($0.status) } ?? false
            let status: ProgressRow.Status = terminal ? .failed : (job?.status == "queued" ? .waiting : .running)
            let message: String
            if let reason = job?.reason, !reason.isEmpty {
                message = reason
            } else if terminal {
                message = "删除未完成"
            } else if job?.status == "queued" {
                message = "已排队"
            } else if job?.status == "checking" {
                message = "正在核对"
            } else {
                message = "删除中"
            }
            rows[acc.id] = ProgressRow(status: status, message: message)
        }
        return (rows, deleted)
    }

    public var body: some View {
        LinearModalCard(
            title: done ? "删除结果" : (busy ? "正在删除账号" : "删除 \(accounts.count) 个账号？"),
            width: 480,
            closeDisabled: busy,
            onClose: onClose
        ) {
            if !started {
                Text("删除后无法撤销。\(affectedChildrenCount > 0 ? "母账号关联的 \(affectedChildrenCount) 个子账号也会被删除。" : "")")
                    .font(DS.fontCompact)
                    .foregroundStyle(DS.muted)
            }

            LinearBoundedScrollView(maxHeight: 260) {
                VStack(spacing: 0) {
                    ForEach(Array(accounts.enumerated()), id: \.element.id) { idx, acc in
                        accountRow(acc)
                            .padding(.vertical, 8)
                        if idx < accounts.count - 1 {
                            Rectangle().fill(DS.line).frame(height: 1)
                        }
                    }
                }
            }

            if done {
                let deletedCount = accounts.filter { progress[$0.id]?.status == .deleted }.count
                let failedCount = accounts.filter { progress[$0.id]?.status == .failed }.count
                Text("\(deletedCount) 个已删除，\(failedCount) 个失败")
                    .font(DS.fontCompactMedium)
                    .monospacedDigit()
                    .foregroundStyle(DS.ink)
            }

            if !error.isEmpty {
                Text(error)
                    .font(DS.fontCompact)
                    .foregroundStyle(DS.bad)
            }
        } footer: {
            Spacer()
            Button(started ? "关闭" : "取消", action: onClose)
                .buttonStyle(LinearButtonStyle(variant: .secondary))
                .disabled(busy)
            if !done {
                Button(busy ? "删除中…" : "确认删除") {
                    Task { await confirmDelete() }
                }
                .buttonStyle(LinearButtonStyle(variant: .solidDanger))
                .disabled(!store.state.online || busy)
            }
        }
        .sub2opsDialogFocus(canBackdropDismiss: !busy) {
            if !busy { onClose() }
        }
    }

    private func accountRow(_ acc: Account) -> some View {
        let row = started ? progress[acc.id] : nil
        return HStack(spacing: 10) {
            if let row, row.status == .deleted || row.status == .failed {
                StatusDot(row.status == .deleted ? .good : .bad)
            }
            Text(acc.name)
                .font(DS.fontCompactSemibold)
                .foregroundStyle(DS.ink)
                .lineLimit(1)
            Text("#\(acc.id)")
                .font(DS.fontPriorityMeta)
                .monospacedDigit()
                .foregroundStyle(DS.muted)
            Spacer(minLength: 8)
            if started {
                HStack(spacing: 4) {
                    if row?.status == .running {
                        ProgressView().controlSize(.mini)
                    }
                    Text(row?.message ?? "等待中")
                        .font(DS.fontPriorityMeta)
                        .foregroundStyle(
                            row?.status == .failed ? DS.bad : (row?.status == .deleted ? DS.good : DS.muted)
                        )
                        .lineLimit(2)
                }
            }
        }
    }

    private func confirmDelete() async {
        guard store.state.online, !busy, !done else { return }
        let capturedKey = store.connectionKey
        let children = Self.childrenByParent(of: accounts, in: store.accounts)
        let targets: [[String: JSONValue]] = accounts.map { acc in
            [
                "account_id": .int(Int64(acc.id)),
                "expected_version": .string(acc.operation_versions["delete"] ?? acc.version),
                "payload": .object([:]),
            ]
        }
        // The same targets retry under the same request ID, so a lost reply cannot delete twice.
        let requestId = pendingRequest.requestId(for: .array(targets.map(JSONValue.object)))
        busy = true
        error = ""
        progress = [:]
        var accepted = false
        defer {
            if store.connectionKey == capturedKey {
                busy = false
            }
        }
        do {
            let initial = try await store.operations.submitBatch(
                action: "delete",
                accounts: targets,
                requestId: requestId
            )
            accepted = true
            let final = try await store.operations.followBatch(initial: initial) { updated in
                guard store.connectionKey == capturedKey else { return }
                let next = Self.progress(accounts: accounts, batch: updated, childrenByParent: children)
                progress = next.rows
                if !next.deleted.isEmpty, next.deleted != deletedIds {
                    deletedIds = next.deleted
                    onDeleted(next.deleted)
                }
            }
            guard store.connectionKey == capturedKey else { return }
            progress = Self.progress(accounts: accounts, batch: final, childrenByParent: children).rows
            done = true
            store.refresh()
            if accounts.allSatisfy({ progress[$0.id]?.status == .deleted }) {
                store.showToast("已删除 \(accounts.count) 个账号")
                onClose()
            }
        } catch {
            guard store.connectionKey == capturedKey else { return }
            progress = [:]
            self.error = "\(error.localizedDescription)。\(accepted ? "任务已保留，可在账号待办查看。" : "重试将复用本次请求。")"
        }
    }
}
