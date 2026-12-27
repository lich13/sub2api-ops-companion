import Foundation

public enum GroupMembershipZone: String, CaseIterable, Sendable, Equatable {
    case left
    case both
    case right
    case none
}

public struct GroupDraftEntry: Sendable, Equatable, Identifiable {
    public var id: Int
    public var name: String
    public var version: String
    public var original: [Int]
    public var target: [Int]
    public var scope: [Int]

    public init(id: Int, name: String, version: String, original: [Int], target: [Int], scope: [Int]) {
        self.id = id
        self.name = name
        self.version = version
        self.original = original
        self.target = target
        self.scope = scope
    }
}

public struct GroupBatchProgress: Sendable, Equatable {
    public var drafts: [Int: GroupDraftEntry]
    public var completedCount: Int
    public var allCompleted: Bool
    public var message: String
}

public enum GroupDraftLogic {
    /// Accounts by name in Chinese collation, then by ID.
    public static func sortCandidates(_ accounts: [Account]) -> [Account] {
        let locale = Locale(identifier: "zh-CN")
        return accounts.sorted { a, b in
            let cmp = a.name.compare(b.name, locale: locale)
            if cmp != .orderedSame { return cmp == .orderedAscending }
            return a.id < b.id
        }
    }

    /// Drops the drafts whose saves are verified (unless they were edited since) and words the progress.
    @MainActor
    public static func batchProgress(
        drafts: [Int: GroupDraftEntry],
        submitted: [GroupDraftEntry],
        batch: OperationBatch
    ) -> GroupBatchProgress {
        let completed = batch.items.filter { $0.status == "completed" && $0.result?.verified == true }
        let submittedById = Dictionary(submitted.map { ($0.id, $0) }, uniquingKeysWith: { _, last in last })
        var next = drafts
        for job in completed {
            if let current = next[job.account_id], current == submittedById[job.account_id] {
                next.removeValue(forKey: job.account_id)
            }
        }
        let failed = batch.items.filter { OperationStore.isTerminal($0.status) && $0.status != "completed" }
        let detail: String
        if !failed.isEmpty {
            detail = "；" + failed
                .map { "\($0.accountNameText)：\($0.reason ?? OperationStore.statusLabel($0.status))" }
                .joined(separator: "；")
        } else if batch.items.allSatisfy({ OperationStore.isTerminal($0.status) }) {
            detail = ""
        } else {
            detail = "；其余已排队"
        }
        return GroupBatchProgress(
            drafts: next,
            completedCount: completed.count,
            allCompleted: completed.count == batch.items.count,
            message: "已保存 \(completed.count) 个账号\(detail)"
        )
    }

    public static func sortedUnique(_ values: [Int]) -> [Int] {
        Array(Set(values)).sorted()
    }

    public static func sameIds(_ a: [Int], _ b: [Int]) -> Bool {
        sortedUnique(a) == sortedUnique(b)
    }

    public static func platformGroups(_ groups: [Group], platform: String) -> [Group] {
        groups
            .filter { $0.platform == platform }
            .sorted { a, b in
                let sa = a.sort_order ?? 0
                let sb = b.sort_order ?? 0
                if sa != sb { return sa < sb }
                return a.id < b.id
            }
    }

    public static func membershipZone(memberships: [Int], pair: [Int]) -> GroupMembershipZone {
        guard let first = pair.first else { return .none }
        let inLeft = memberships.contains(first)
        let inRight = pair.count > 1 && memberships.contains(pair[1])
        if inLeft && inRight { return .both }
        if inLeft { return .left }
        if inRight { return .right }
        return .none
    }

    public static func moveAccount(
        drafts: [Int: GroupDraftEntry],
        account: Account,
        pair: [Int],
        zone: GroupMembershipZone
    ) -> [Int: GroupDraftEntry] {
        guard !pair.isEmpty else { return drafts }
        let existing = drafts[account.id]
        let targetPair: [Int]
        switch zone {
        case .both: targetPair = pair
        case .left: targetPair = Array(pair.prefix(1))
        case .right: targetPair = pair.count > 1 ? [pair[1]] : []
        case .none: targetPair = []
        }
        let baseTarget = (existing?.target ?? account.group_ids).filter { !pair.contains($0) }
        let nextTarget = sortedUnique(baseTarget + targetPair)
        let original = existing?.original ?? sortedUnique(account.group_ids)
        var next = drafts
        if sameIds(original, nextTarget) {
            next.removeValue(forKey: account.id)
        } else {
            let ver = existing?.version ?? account.operation_versions["groups"] ?? account.version
            let scope = sortedUnique((existing?.scope ?? []) + pair)
            next[account.id] = GroupDraftEntry(
                id: account.id,
                name: account.name,
                version: ver,
                original: original,
                target: nextTarget,
                scope: scope
            )
        }
        return next
    }

    public static func hasConflict(
        draft: GroupDraftEntry,
        accountById: [Int: Account],
        groupById: [Int: Group]
    ) -> Bool {
        guard let account = accountById[draft.id] else { return true }
        let liveVer = account.operation_versions["groups"] ?? account.version
        if liveVer != draft.version { return true }
        return draft.scope.contains { gid in
            groupById[gid]?.platform != account.platform
        }
    }
}

/// A batch of group changes. Submitting the same content again finds the batch whose reply was lost;
/// once that batch has ended, a retry is a new one instead of the old result.
@MainActor
final class GroupBatchSubmission {
    private var request: IdempotentRequest?

    func run(
        _ operations: OperationStore,
        accounts: [[String: JSONValue]],
        onUpdate: @escaping @MainActor (OperationBatch) -> Void
    ) async throws {
        let current = IdempotentRequest.reusing(
            request,
            signature: IdempotentRequest.signature(of: .array(accounts.map(JSONValue.object)))
        )
        request = current
        let initial = try await operations.submitBatch(action: "groups", accounts: accounts, requestId: current.id)
        _ = try await operations.followBatch(initial: initial, onUpdate: onUpdate)
        request = nil
    }
}
