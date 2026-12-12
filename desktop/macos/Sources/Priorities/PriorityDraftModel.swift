import Foundation

public typealias PriorityAccount = PriorityAccountReply
public typealias PriorityTask = PriorityTaskReply
public typealias PriorityPlatformGroup = PriorityPlatformReply
public typealias PriorityViewEnvelope = PriorityOverviewReply

extension PriorityAccountReply: Identifiable {
    public init(
        id: Int,
        name: String,
        platform: String,
        priority: Int,
        type: String = "oauth",
        version: String = "",
        editable: Bool = true,
        reason: String = "",
        status: String = "active",
        schedulable: Bool = true
    ) {
        self.init(
            id: id,
            name: name,
            platform: platform,
            type: type,
            priority: priority,
            version: version,
            editable: editable,
            reason: reason,
            status: status,
            schedulable: schedulable
        )
    }
}

extension PriorityTaskReply: Identifiable {
    public var isPending: Bool {
        ["queued", "running", "checking"].contains(status)
    }
}

extension PriorityPlatformReply: Identifiable {
    public var id: String { platform }

    public init(
        platform: String,
        items: [PriorityAccountReply],
        version: String = "",
        last_task: PriorityTaskReply? = nil,
        parallelism: Int? = 1
    ) {
        self.init(
            platform: platform,
            parallelism: parallelism,
            version: version,
            items: items,
            last_task: last_task
        )
    }
}

extension PriorityOverviewReply {
    public init(platforms: [PriorityPlatformReply]) {
        self.init(platforms: platforms, active_task: nil)
    }

    /// Records a task reply as its platform's latest task, and as the active task while it is pending.
    public func updatingTask(_ task: PriorityTaskReply) -> PriorityOverviewReply {
        let active: PriorityTaskReply? = task.isPending ? task : (active_task?.id == task.id ? nil : active_task)
        return PriorityOverviewReply(
            platforms: platforms.map { group in
                guard group.platform == task.platform else { return group }
                return PriorityPlatformReply(
                    platform: group.platform,
                    parallelism: group.parallelism,
                    version: group.version,
                    items: group.items,
                    last_task: task
                )
            },
            active_task: active
        )
    }

    /// The task that was pending before this read and has finished since, if any.
    public func finishedTask(previous: PriorityTaskReply?) -> PriorityTaskReply? {
        guard let previous, previous.isPending,
              let finished = platforms.first(where: { $0.last_task?.id == previous.id })?.last_task,
              !finished.isPending
        else { return nil }
        return finished
    }
}

public struct PriorityReprepareResult: Sendable, Equatable {
    public var draft: PriorityPlatformDraft?
    public var notice: String
}

public struct PrioritySlot: Codable, Sendable, Equatable {
    public var priority: Int
    public var id: Int?

    public init(priority: Int, id: Int?) {
        self.priority = priority
        self.id = id
    }
}

public struct PriorityPlatformDraft: Sendable, Equatable {
    public var ids: [Int]
    public var version: String
    public var accounts: [PriorityAccount]
    public var parallelism: Int
    public var slots: [PrioritySlot]?

    public init(ids: [Int], version: String, accounts: [PriorityAccount], parallelism: Int = 1, slots: [PrioritySlot]? = nil) {
        self.ids = ids
        self.version = version
        self.accounts = accounts
        self.parallelism = parallelism
        self.slots = slots
    }
}

public enum PriorityDraftLogic {
    public static func samePriorityAccounts(ids: [Int], accounts: [PriorityAccount]) -> Bool {
        let unique = Set(ids)
        return ids.count == accounts.count && unique.count == ids.count && accounts.allSatisfy { unique.contains($0.id) }
    }

    public static func movePriority(ids: [Int], id: Int, target: Int) -> [Int] {
        var next = ids.filter { $0 != id }
        guard next.count == ids.count - 1, target >= 0, target <= next.count else { return ids }
        next.insert(id, at: target)
        return next
    }

    public static func prioritySlots(accounts: [PriorityAccount], width: Int) -> [PrioritySlot] {
        let clamped = max(1, min(8, width))
        let ordered = accounts.sorted { a, b in
            if a.priority != b.priority { return a.priority < b.priority }
            return a.id < b.id
        }
        if clamped == 1 {
            return ordered.enumerated().map { idx, acc in PrioritySlot(priority: idx + 1, id: acc.id) }
        }
        var groupedKeys: [Int] = []
        var grouped: [Int: [Int]] = [:]
        for acc in ordered {
            if grouped[acc.priority] == nil { groupedKeys.append(acc.priority) }
            grouped[acc.priority, default: []].append(acc.id)
        }
        var slots: [PrioritySlot] = []
        for p in groupedKeys {
            let bucket = grouped[p] ?? []
            let count = max(clamped, bucket.count)
            for idx in 0..<count {
                slots.append(PrioritySlot(priority: p, id: idx < bucket.count ? bucket[idx] : nil))
            }
        }
        let nextP = (groupedKeys.max() ?? 0) + 1
        for _ in 0..<clamped {
            slots.append(PrioritySlot(priority: nextP, id: nil))
        }
        return slots
    }

    public static func movePrioritySlot(slots: [PrioritySlot], id: Int, target: Int, width: Int) -> [PrioritySlot] {
        let clamped = max(1, min(8, width))
        guard let source = slots.firstIndex(where: { $0.id == id }),
              target >= 0,
              target < slots.count,
              source != target
        else {
            return slots
        }
        var next = slots
        next[source].id = next[target].id
        next[target].id = id
        if let lastP = next.last?.priority,
           next.contains(where: { $0.priority == lastP && $0.id != nil })
        {
            for _ in 0..<clamped {
                next.append(PrioritySlot(priority: lastP + 1, id: nil))
            }
        }
        return next
    }

    /// Re-check after a conflict or a finished task: keep the target order (from the draft, else from the
    /// task's items) when the platform still has the same accounts; otherwise start from current values.
    public static func reprepare(
        previous: PriorityPlatformDraft?,
        group: PriorityPlatformGroup?,
        task: PriorityTask?
    ) -> PriorityReprepareResult {
        let target = previous?.ids ?? task?.items?.map(\.account_id)
        guard let target, let group, samePriorityAccounts(ids: target, accounts: group.items) else {
            return PriorityReprepareResult(
                draft: nil,
                notice: target == nil ? "已重新读取实际优先级，请核对后应用" : "账号集合已变化，已按当前优先级重新准备"
            )
        }
        let width = group.parallelism ?? 1
        var ids = target
        var slots: [PrioritySlot]?
        var targetById: [Int: Int]?
        if let previous {
            if max(1, min(8, previous.parallelism)) == max(1, min(8, width)) {
                slots = previous.slots
            } else if let previousSlots = previous.slots {
                // The tie width changed elsewhere: keep the draft's target order, laid out for the new width.
                ids = previousSlots.compactMap(\.id)
                targetById = Dictionary(
                    previousSlots.compactMap { slot in slot.id.map { ($0, slot.priority) } },
                    uniquingKeysWith: { first, _ in first }
                )
            } else {
                targetById = Dictionary(
                    previous.ids.enumerated().map { ($1, $0 + 1) },
                    uniquingKeysWith: { first, _ in first }
                )
            }
        } else if let items = task?.items {
            targetById = Dictionary(items.map { ($0.account_id, $0.target_priority) }, uniquingKeysWith: { _, last in last })
        }
        if slots == nil, width > 1, let targetById {
            let retargeted = group.items.map { acc in
                PriorityAccount(
                    id: acc.id,
                    name: acc.name,
                    platform: acc.platform,
                    type: acc.type,
                    priority: targetById[acc.id] ?? acc.priority,
                    version: acc.version,
                    editable: acc.editable,
                    reason: acc.reason,
                    status: acc.status,
                    schedulable: acc.schedulable
                )
            }
            let rebuilt = prioritySlots(accounts: retargeted, width: width)
            slots = rebuilt
            ids = rebuilt.compactMap(\.id)
        }
        return PriorityReprepareResult(
            draft: PriorityPlatformDraft(ids: ids, version: group.version, accounts: group.items, parallelism: width, slots: slots),
            notice: "已重新读取实际优先级，请核对后应用"
        )
    }

    /// Why a row needs attention, preferring the live snapshot's state over the priority list's.
    public static func accountHint(_ account: PriorityAccount, live: Account?) -> String? {
        let schedulable = live?.schedulable ?? account.schedulable
        let status = live?.status ?? account.status
        guard !account.editable || !schedulable || status != "active" else { return nil }
        if !account.editable { return account.reason.isEmpty ? "不可编辑" : account.reason }
        if !schedulable { return "不可调度" }
        if let label = live?.blockers.first?.label, !label.isEmpty { return label }
        return PlatformMeta.accountStatusLabel(status)
    }

    public static func sortPlatforms(_ groups: [PriorityPlatformGroup]) -> [PriorityPlatformGroup] {
        let order = PlatformMeta.preferredOrder
        return groups.sorted { a, b in
            let ia = order.firstIndex(of: a.platform) ?? order.count
            let ib = order.firstIndex(of: b.platform) ?? order.count
            if ia != ib { return ia < ib }
            return a.platform < b.platform
        }
    }

    public static func canEditPlatform(
        online: Bool,
        hasView: Bool,
        loading: Bool,
        settingParallelism: String,
        query: String,
        conflict: Bool,
        submittingPlatform: String,
        activeTask: PriorityTask?,
        platform: String
    ) -> Bool {
        online
            && hasView
            && !loading
            && settingParallelism.isEmpty
            && query.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
            && !conflict
            && submittingPlatform != platform
            && !(activeTask?.isPending == true && activeTask?.platform == platform)
    }

    public static func applyMove(
        existing: PriorityPlatformDraft?,
        group: PriorityPlatformGroup,
        id: Int,
        targetIndex: Int,
        editing: Bool
    ) -> PriorityPlatformDraft? {
        guard editing else { return nil }
        let accounts = existing?.accounts ?? group.items
        let byId = Dictionary(uniqueKeysWithValues: accounts.map { ($0.id, $0) })
        guard byId[id]?.editable == true else { return nil }
        let width = max(1, min(8, existing?.parallelism ?? group.parallelism ?? 1))
        let currentSlots = existing?.slots ?? (width == 1 && existing != nil
            ? existing!.ids.enumerated().map { idx, item in PrioritySlot(priority: idx + 1, id: item) }
            : prioritySlots(accounts: accounts, width: width))
        let currentIds = currentSlots.compactMap(\.id)

        if width > 1 {
            let nextSlots = movePrioritySlot(slots: currentSlots, id: id, target: targetIndex, width: width)
            guard nextSlots != currentSlots else { return nil }
            let displacesLocked = nextSlots.contains { slot in
                guard let sid = slot.id, let acc = byId[sid] else { return false }
                return !acc.editable && acc.priority != slot.priority
            }
            guard !displacesLocked else { return nil }
            return PriorityPlatformDraft(
                ids: nextSlots.compactMap(\.id),
                version: existing?.version ?? group.version,
                accounts: accounts,
                parallelism: width,
                slots: nextSlots
            )
        } else {
            let nextIds = movePriority(ids: currentIds, id: id, target: targetIndex)
            guard nextIds != currentIds else { return nil }
            let displacesLocked = nextIds.enumerated().contains { idx, sid in
                guard let acc = byId[sid] else { return false }
                return !acc.editable && acc.priority != idx + 1
            }
            guard !displacesLocked else { return nil }
            return PriorityPlatformDraft(
                ids: nextIds,
                version: existing?.version ?? group.version,
                accounts: accounts,
                parallelism: 1
            )
        }
    }

    public static func shouldUseMultiColumn(platforms: [PriorityPlatformGroup], availableWidth: CGFloat) -> Bool {
        guard platforms.count > 1 && platforms.count <= 3 else { return false }
        let minNeeded = platforms.reduce(CGFloat(0)) { sum, grp in
            let w = max(1, grp.parallelism ?? 1)
            return sum + max(320, CGFloat(w) * 220 + 72)
        } + CGFloat(platforms.count - 1) * 12
        return availableWidth >= max(960, minNeeded)
    }
}
