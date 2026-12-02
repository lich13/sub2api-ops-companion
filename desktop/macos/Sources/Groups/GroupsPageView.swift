import SwiftUI

public struct GroupsPageView: View {
    @Bindable public var store: AppStore

    @State private var selectedPlatform: String = "openai"
    @State private var leftGroupOverride: Int? = nil
    @State private var rightGroupOverride: Int? = nil
    @State private var query: String = ""
    @State private var draftsByPlatform: [String: [Int: GroupDraftEntry]] = [:]
    @State private var historyByPlatform: [String: [[Int: GroupDraftEntry]]] = [:]
    @State private var saving: Bool = false
    @State private var expandedDraftList: Bool = false
    @State private var statusMessage: String = ""
    @State private var hoveredZone: GroupMembershipZone? = nil
    @State private var poolDropTargeted: Bool = false

    public init(store: AppStore) {
        self.store = store
    }

    private func platformDrafts(_ platform: String) -> [Int: GroupDraftEntry] {
        draftsByPlatform[platform] ?? [:]
    }

    private func platformHistory(_ platform: String) -> [[Int: GroupDraftEntry]] {
        historyByPlatform[platform] ?? []
    }

    private var totalDraftCount: Int {
        draftsByPlatform.values.reduce(0) { $0 + $1.count }
    }

    private func computePlatforms() -> [String] {
        let all = store.accounts.map(\.platform) + store.groups.compactMap(\.platform)
        return PlatformMeta.sortPlatforms(all)
    }

    private func computePair(availableGroups: [Group]) -> [Int] {
        guard !availableGroups.isEmpty else { return [] }
        if availableGroups.count == 1 {
            return [availableGroups[0].id]
        }
        let first = leftGroupOverride.flatMap { id in availableGroups.contains(where: { $0.id == id }) ? id : nil }
            ?? availableGroups[0].id
        let second = rightGroupOverride.flatMap { id in (id != first && availableGroups.contains(where: { $0.id == id })) ? id : nil }
            ?? availableGroups.first(where: { $0.id != first })?.id
        if let second {
            return [first, second]
        }
        return [first]
    }

    private func computeCandidates(platform: String) -> [Account] {
        store.accounts
            .filter { $0.platform == platform }
            .sorted { a, b in
                let cmp = a.name.localizedStandardCompare(b.name)
                if cmp != .orderedSame { return cmp == .orderedAscending }
                return a.id < b.id
            }
    }

    private func buildGroupById() -> [Int: Group] {
        Dictionary(store.groups.map { ($0.id, $0) }, uniquingKeysWith: { _, last in last })
    }

    private func sortedPendingDrafts(for platform: String) -> [GroupDraftEntry] {
        platformDrafts(platform).values.sorted { $0.id < $1.id }
    }

    private func conflictDrafts(pending: [GroupDraftEntry], groupById: [Int: Group]) -> [GroupDraftEntry] {
        pending.filter {
            GroupDraftLogic.hasConflict(draft: $0, accountById: store.accountById, groupById: groupById)
        }
    }

    private func memberships(for account: Account, drafts: [Int: GroupDraftEntry]) -> [Int] {
        drafts[account.id]?.target ?? account.group_ids
    }

    private func matchesQuery(_ account: Account) -> Bool {
        let q = query.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        guard !q.isEmpty else { return true }
        return "\(account.name) #\(account.id)".lowercased().contains(q)
    }

    private func groupName(_ id: Int, groupById: [Int: Group]) -> String {
        groupById[id]?.name ?? "#\(id)"
    }

    private struct PartitionedCandidates {
        var leftItems: [Account] = []
        var bothItems: [Account] = []
        var rightItems: [Account] = []
        var unassigned: [Account] = []
        var otherGroups: [Account] = []
        var leftTotal: Int = 0
        var rightTotal: Int = 0
    }

    private func partitionCandidates(
        candidates: [Account],
        pair: [Int],
        validGroupIds: Set<Int>,
        drafts: [Int: GroupDraftEntry]
    ) -> PartitionedCandidates {
        var out = PartitionedCandidates()
        for acc in candidates {
            let mem = memberships(for: acc, drafts: drafts)
            let zone = GroupDraftLogic.membershipZone(memberships: mem, pair: pair)
            switch zone {
            case .left:
                out.leftItems.append(acc)
                out.leftTotal += 1
            case .both:
                out.bothItems.append(acc)
                out.leftTotal += 1
                out.rightTotal += 1
            case .right:
                out.rightItems.append(acc)
                out.rightTotal += 1
            case .none:
                if mem.contains(where: { validGroupIds.contains($0) }) {
                    out.otherGroups.append(acc)
                } else {
                    out.unassigned.append(acc)
                }
            }
        }
        return out
    }

    public var body: some View {
        let allPlatforms = computePlatforms()
        let activePlatform = allPlatforms.contains(selectedPlatform) ? selectedPlatform : (allPlatforms.first ?? "openai")
        let activeDrafts = platformDrafts(activePlatform)
        let availableGroups = GroupDraftLogic.platformGroups(store.groups, platform: activePlatform)
        let activePair = computePair(availableGroups: availableGroups)
        let gMap = buildGroupById()
        let partitioned = partitionCandidates(
            candidates: computeCandidates(platform: activePlatform),
            pair: activePair,
            validGroupIds: Set(gMap.keys),
            drafts: activeDrafts
        )
        let pending = activeDrafts.isEmpty ? [] : sortedPendingDrafts(for: activePlatform)
        return VStack(alignment: .leading, spacing: 18) {
            toolbar(platforms: allPlatforms, activePlatform: activePlatform)

            if availableGroups.isEmpty {
                LinearEmptyState(icon: "square.3.layers.3d", message: "此平台没有分组")
            } else {
                vennHeading(availableGroups: availableGroups, pair: activePair, partitioned: partitioned, groupById: gMap)
                vennMap(platform: activePlatform, pair: activePair, partitioned: partitioned, groupById: gMap, drafts: activeDrafts)
            }

            poolSection(platform: activePlatform, partitioned: partitioned, pair: activePair, groupById: gMap, drafts: activeDrafts)

            if !pending.isEmpty {
                draftFooterPanel(platform: activePlatform, pending: pending, groupById: gMap)
            }

            if !statusMessage.isEmpty {
                HStack {
                    Text(statusMessage)
                        .font(DS.fontCompact)
                        .foregroundStyle(DS.accent)
                    Spacer()
                    LinearIconButton(systemName: "xmark", label: "关闭分组提示", size: 11, boxSize: 24) {
                        statusMessage = ""
                    }
                }
            }
        }
        .onChange(of: totalDraftCount) { _, next in
            store.groupChangesCount = next
        }
        .onChange(of: saving) { _, next in
            store.groupSavingBusy = next
        }
        .onChange(of: store.connectionKey) { _, _ in
            draftsByPlatform = [:]
            historyByPlatform = [:]
            statusMessage = ""
            expandedDraftList = false
            leftGroupOverride = nil
            rightGroupOverride = nil
        }
        .onChange(of: store.accounts) { _, live in
            let liveIds = Set(live.map(\.id))
            var invalidated = false
            for platform in Array(draftsByPlatform.keys) {
                if let map = draftsByPlatform[platform], map.keys.contains(where: { !liveIds.contains($0) }) {
                    let filtered = map.filter { liveIds.contains($0.key) }
                    if filtered.isEmpty {
                        draftsByPlatform.removeValue(forKey: platform)
                    } else {
                        draftsByPlatform[platform] = filtered
                    }
                    if let stack = historyByPlatform[platform] {
                        historyByPlatform[platform] = stack.map { snap in snap.filter { liveIds.contains($0.key) } }
                    }
                    invalidated = true
                }
            }
            if invalidated {
                statusMessage = "已删除账号的分组草稿已失效"
            }
        }
    }

    private func toolbar(platforms: [String], activePlatform: String) -> some View {
        HStack(spacing: 10) {
            LinearSegmentedTabs(
                items: platforms.map { pid in
                    LinearTabItem(id: pid, label: PlatformMeta.priorityName(pid))
                },
                selection: activePlatform,
                disabled: saving,
                onSelect: { pid in
                    selectedPlatform = pid
                    leftGroupOverride = nil
                    rightGroupOverride = nil
                    query = ""
                    expandedDraftList = false
                }
            )

            Spacer(minLength: 12)

            LinearSearchField(
                text: $query,
                prompt: "搜索名称或账号 ID",
                height: DS.controlHeightCompact,
                width: 256,
                compactFont: true
            )

            LinearIconButton(
                systemName: "arrow.clockwise",
                label: "刷新分组",
                size: 13,
                boxSize: DS.controlHeightCompact,
                bordered: true,
                disabled: !store.state.online || saving
            ) {
                store.refresh()
            }
        }
    }

    private func vennHeading(availableGroups: [Group], pair: [Int], partitioned: PartitionedCandidates, groupById: [Int: Group]) -> some View {
        HStack(alignment: .center, spacing: 16) {
            if let first = pair.first {
                groupHeaderColumn(id: first, count: partitioned.leftTotal, isRight: false, groupById: groupById)
            }

            if pair.count > 1 {
                HStack(spacing: 6) {
                    if availableGroups.count > 2 {
                        LinearSelect(
                            label: groupName(pair[0], groupById: groupById),
                            accessibilityTitle: "左侧分组",
                            height: 28,
                            compactFont: true,
                            disabled: saving,
                            entries: availableGroups.map { g in
                                LinearMenuEntry(id: "\(g.id)", title: "\(g.name) #\(g.id)", checked: g.id == pair[0]) {
                                    if g.id == pair[1] {
                                        rightGroupOverride = pair[0]
                                    }
                                    leftGroupOverride = g.id
                                }
                            }
                        )
                        Text("×")
                            .font(DS.fontCompact)
                            .foregroundStyle(DS.muted)
                        LinearSelect(
                            label: groupName(pair[1], groupById: groupById),
                            accessibilityTitle: "右侧分组",
                            height: 28,
                            compactFont: true,
                            disabled: saving,
                            entries: availableGroups.map { g in
                                LinearMenuEntry(id: "\(g.id)", title: "\(g.name) #\(g.id)", checked: g.id == pair[1]) {
                                    if g.id == pair[0] {
                                        leftGroupOverride = pair[1]
                                    }
                                    rightGroupOverride = g.id
                                }
                            }
                        )
                    }
                }
                .frame(maxWidth: .infinity)

                groupHeaderColumn(id: pair[1], count: partitioned.rightTotal, isRight: true, groupById: groupById)
            }
        }
        .padding(.horizontal, 4)
    }

    private func groupHeaderColumn(id: Int, count: Int, isRight: Bool, groupById: [Int: Group]) -> some View {
        HStack(spacing: 10) {
            RoundedRectangle(cornerRadius: 4)
                .fill(isRight ? DS.groupTeal : DS.accent)
                .frame(width: 8, height: 28)
            HStack(alignment: .firstTextBaseline, spacing: 6) {
                Text(groupName(id, groupById: groupById))
                    .font(DS.fontDialogTitle)
                    .foregroundStyle(DS.ink)
                    .lineLimit(1)
                Text("#\(id)")
                    .font(DS.fontPriorityMeta).monospacedDigit()
                    .foregroundStyle(DS.muted)
            }
            Spacer(minLength: 8)
            Text("\(count)")
                .font(DS.fontStatValue)
                .monospacedDigit()
                .foregroundStyle(DS.muted)
        }
        .frame(maxWidth: .infinity)
    }

    private func vennMap(
        platform: String,
        pair: [Int],
        partitioned: PartitionedCandidates,
        groupById: [Int: Group],
        drafts: [Int: GroupDraftEntry]
    ) -> some View {
        ZStack {
            GeometryReader { geo in
                let outlineW = pair.count > 1 ? geo.size.width * (2.0 / 3.0) : geo.size.width
                ZStack(alignment: .leading) {
                    RoundedRectangle(cornerRadius: 28)
                        .fill(DS.groupLeftFill)
                        .overlay(
                            RoundedRectangle(cornerRadius: 28)
                                .strokeBorder(
                                    hoveredZone == .left || hoveredZone == .both ? DS.accent : DS.groupLeftBorder,
                                    lineWidth: hoveredZone == .left || hoveredZone == .both ? 1.5 : 1
                                )
                        )
                        .frame(width: outlineW)
                    if pair.count > 1 {
                        HStack {
                            Spacer()
                            RoundedRectangle(cornerRadius: 28)
                                .fill(DS.groupRightFill)
                                .overlay(
                                    RoundedRectangle(cornerRadius: 28)
                                        .strokeBorder(
                                            hoveredZone == .right || hoveredZone == .both ? DS.groupTeal : DS.groupRightBorder,
                                            lineWidth: hoveredZone == .right || hoveredZone == .both ? 1.5 : 1
                                        )
                                )
                                .frame(width: outlineW)
                        }
                    }
                }
            }

            if pair.count == 1 {
                zoneColumn(platform: platform, zone: .left, title: groupName(pair[0], groupById: groupById), items: partitioned.leftItems, accentTitle: false, pair: pair, groupById: groupById, drafts: drafts)
                    .padding(20)
            } else {
                HStack(alignment: .top, spacing: 16) {
                    zoneColumn(platform: platform, zone: .left, title: "仅 \(groupName(pair[0], groupById: groupById))", items: partitioned.leftItems, accentTitle: false, pair: pair, groupById: groupById, drafts: drafts)
                    zoneColumn(platform: platform, zone: .both, title: "两组共有", items: partitioned.bothItems, accentTitle: true, pair: pair, groupById: groupById, drafts: drafts)
                    zoneColumn(platform: platform, zone: .right, title: "仅 \(groupName(pair[1], groupById: groupById))", items: partitioned.rightItems, accentTitle: false, pair: pair, groupById: groupById, drafts: drafts)
                }
                .padding(20)
            }
        }
        .frame(minHeight: 240)
    }

    private func poolSection(
        platform: String,
        partitioned: PartitionedCandidates,
        pair: [Int],
        groupById: [Int: Group],
        drafts: [Int: GroupDraftEntry]
    ) -> some View {
        VStack(alignment: .leading, spacing: 14) {
            Rectangle().fill(DS.line).frame(height: 1)
            poolGrid(platform: platform, title: "待分组", items: partitioned.unassigned, pair: pair, groupById: groupById, drafts: drafts)
            if !partitioned.otherGroups.isEmpty {
                poolGrid(platform: platform, title: "其他分组", items: partitioned.otherGroups, pair: pair, groupById: groupById, drafts: drafts)
            }
        }
    }

    private func zoneColumn(
        platform: String,
        zone: GroupMembershipZone,
        title: String,
        items: [Account],
        accentTitle: Bool,
        pair: [Int],
        groupById: [Int: Group],
        drafts: [Int: GroupDraftEntry]
    ) -> some View {
        let visible = items.filter(matchesQuery)
        let isHover = hoveredZone == zone
        return VStack(alignment: .leading, spacing: 10) {
            HStack {
                Text(title)
                    .font(accentTitle ? DS.fontCompactSemibold : DS.fontCompactMedium)
                    .foregroundStyle(accentTitle ? DS.accent : DS.muted)
                Spacer()
                Text("\(items.count)")
                    .font(DS.fontCompact)
                    .monospacedDigit()
                    .foregroundStyle(DS.muted)
            }

            if visible.isEmpty {
                Text(query.isEmpty ? "暂无账号" : "无匹配账号")
                    .font(DS.fontCompact)
                    .foregroundStyle(DS.muted)
                    .frame(maxWidth: .infinity, alignment: .center)
                    .padding(.vertical, 36)
            } else {
                ForEach(visible) { acc in
                    accountCard(acc, platform: platform, pair: pair, groupById: groupById, drafts: drafts)
                }
            }
            Spacer(minLength: 0)
        }
        .padding(10)
        .frame(maxWidth: .infinity, alignment: .topLeading)
        .background(isHover ? DS.accentBg.opacity(0.65) : DS.clear)
        .overlay(
            RoundedRectangle(cornerRadius: 14)
                .strokeBorder(isHover ? DS.accent : DS.clear, style: StrokeStyle(lineWidth: 1.5, dash: [5, 4]))
        )
        .clipShape(RoundedRectangle(cornerRadius: 14))
        .dropDestination(for: String.self) { dropped, _ in
            guard let first = dropped.first, let id = Int(first) else { return false }
            move(accountId: id, platform: platform, to: zone)
            return true
        } isTargeted: { targeted in
            hoveredZone = targeted ? zone : (hoveredZone == zone ? nil : hoveredZone)
        }
    }

    private func poolGrid(
        platform: String,
        title: String,
        items: [Account],
        pair: [Int],
        groupById: [Int: Group],
        drafts: [Int: GroupDraftEntry]
    ) -> some View {
        let visible = items.filter(matchesQuery)
        let cols = [
            GridItem(.flexible(minimum: 220), spacing: 10),
            GridItem(.flexible(minimum: 220), spacing: 10),
            GridItem(.flexible(minimum: 220), spacing: 10),
        ]
        return VStack(alignment: .leading, spacing: 10) {
            HStack {
                Text(title)
                    .font(DS.fontSectionTitle)
                    .foregroundStyle(DS.ink)
                Spacer()
                Text("\(items.count)")
                    .font(DS.fontCompact)
                    .monospacedDigit()
                    .foregroundStyle(DS.muted)
            }
            if visible.isEmpty {
                Text(query.isEmpty ? "暂无账号" : "无匹配账号")
                    .font(DS.fontCompact)
                    .foregroundStyle(DS.muted)
                    .padding(.top, 2)
            } else {
                LazyVGrid(columns: cols, spacing: 10) {
                    ForEach(visible) { acc in
                        accountCard(acc, platform: platform, pair: pair, groupById: groupById, drafts: drafts)
                    }
                }
            }
        }
        .padding(8)
        .background(poolDropTargeted && title == "待分组" ? DS.accentBg.opacity(0.45) : DS.clear)
        .overlay(
            RoundedRectangle(cornerRadius: 10)
                .strokeBorder(
                    poolDropTargeted && title == "待分组" ? DS.accent : DS.clear,
                    style: StrokeStyle(lineWidth: 1.5, dash: [5, 4])
                )
        )
        .clipShape(RoundedRectangle(cornerRadius: 10))
        .dropDestination(for: String.self) { dropped, _ in
            guard let first = dropped.first, let id = Int(first) else { return false }
            move(accountId: id, platform: platform, to: .none)
            return true
        } isTargeted: { targeted in
            if title == "待分组" {
                poolDropTargeted = targeted
            }
        }
    }

    private func accountCard(
        _ account: Account,
        platform: String,
        pair: [Int],
        groupById: [Int: Group],
        drafts: [Int: GroupDraftEntry]
    ) -> some View {
        let dirty = drafts[account.id]
        let conflict = dirty.map {
            GroupDraftLogic.hasConflict(draft: $0, accountById: store.accountById, groupById: groupById)
        } ?? false

        var moveEntries: [LinearMenuEntry] = []
        if let first = pair.first {
            let firstName = groupName(first, groupById: groupById)
            moveEntries.append(
                LinearMenuEntry(
                    id: "left",
                    title: pair.count > 1 ? "移入 仅 \(firstName)" : "移入 \(firstName)"
                ) {
                    move(accountId: account.id, platform: platform, to: .left)
                }
            )
        }
        if pair.count > 1 {
            moveEntries.append(LinearMenuEntry(id: "both", title: "移入 两组共有") {
                move(accountId: account.id, platform: platform, to: .both)
            })
            moveEntries.append(LinearMenuEntry(id: "right", title: "移入 仅 \(groupName(pair[1], groupById: groupById))") {
                move(accountId: account.id, platform: platform, to: .right)
            })
        }
        moveEntries.append(.separator())
        moveEntries.append(LinearMenuEntry(id: "none", title: "移出当前组（待分组）") {
            move(accountId: account.id, platform: platform, to: .none)
        })

        return GroupAccountCardView(
            account: account,
            store: store,
            saving: saving,
            pairEmpty: pair.isEmpty,
            isDirty: dirty != nil,
            isConflict: conflict,
            moveEntries: moveEntries
        )
    }

    private func draftFooterPanel(platform: String, pending: [GroupDraftEntry], groupById: [Int: Group]) -> some View {
        let conflicts = conflictDrafts(pending: pending, groupById: groupById)
        let currentHistory = platformHistory(platform)
        return VStack(alignment: .leading, spacing: 10) {
            HStack {
                Button {
                    expandedDraftList.toggle()
                } label: {
                    HStack(spacing: 5) {
                        Text("\(pending.count) 个账号待应用")
                            .font(DS.fontCompactSemibold)
                            .monospacedDigit()
                            .foregroundStyle(DS.ink)
                        Image(systemName: expandedDraftList ? "chevron.down" : "chevron.right")
                            .font(DS.iconFont(10, weight: .semibold))
                            .foregroundStyle(DS.muted)
                    }
                }
                .buttonStyle(.linearPlain)

                Spacer()

                Button("撤销") {
                    if var stack = historyByPlatform[platform], let prev = stack.popLast() {
                        if prev.isEmpty {
                            draftsByPlatform.removeValue(forKey: platform)
                        } else {
                            draftsByPlatform[platform] = prev
                        }
                        historyByPlatform[platform] = stack
                        statusMessage = ""
                    }
                }
                .buttonStyle(LinearButtonStyle(variant: .secondary, compact: true))
                .disabled(saving || currentHistory.isEmpty)

                Button("放弃全部") {
                    draftsByPlatform.removeValue(forKey: platform)
                    historyByPlatform.removeValue(forKey: platform)
                    statusMessage = ""
                }
                .buttonStyle(LinearButtonStyle(variant: .secondary, compact: true))
                .disabled(saving)

                Button(saving ? "正在保存…" : "应用变更 \(pending.count)") {
                    Task { await applyDrafts(platform: platform) }
                }
                .buttonStyle(LinearButtonStyle(variant: .primary, compact: true))
                .disabled(!store.state.online || saving || !conflicts.isEmpty)
            }

            if expandedDraftList {
                Rectangle().fill(DS.line).frame(height: 1)
                ForEach(pending) { d in
                    let isConflict = GroupDraftLogic.hasConflict(draft: d, accountById: store.accountById, groupById: groupById)
                    let origNames = d.original.map { groupName($0, groupById: groupById) }.joined(separator: "、")
                    let targetNames = d.target.map { groupName($0, groupById: groupById) }.joined(separator: "、")
                    HStack(spacing: 8) {
                        Text("\(d.name) #\(d.id)")
                            .font(DS.fontCompactSemibold)
                            .monospacedDigit()
                            .foregroundStyle(DS.ink)
                        Text(origNames.isEmpty ? "待分组" : origNames)
                            .font(DS.fontCompact)
                            .foregroundStyle(DS.muted)
                        Image(systemName: "arrow.right")
                            .font(DS.iconFont(10))
                            .foregroundStyle(DS.muted)
                        Text(targetNames.isEmpty ? "待分组" : targetNames)
                            .font(DS.fontCompactMedium)
                            .foregroundStyle(DS.accent)
                        Spacer()
                        if isConflict {
                            Button("放弃冲突项") {
                                var map = draftsByPlatform[platform] ?? [:]
                                map.removeValue(forKey: d.id)
                                if map.isEmpty {
                                    draftsByPlatform.removeValue(forKey: platform)
                                } else {
                                    draftsByPlatform[platform] = map
                                }
                                historyByPlatform.removeValue(forKey: platform)
                            }
                            .buttonStyle(LinearButtonStyle(variant: .danger, compact: true))
                        }
                    }
                }
            }
        }
        .padding(14)
        .background(DS.surface)
        .overlay(RoundedRectangle(cornerRadius: 10).strokeBorder(DS.lineStrong, lineWidth: 1))
        .clipShape(RoundedRectangle(cornerRadius: 10))
    }

    private func move(accountId: Int, platform: String, to zone: GroupMembershipZone) {
        guard store.state.online,
              !saving,
              let account = store.accountById[accountId],
              account.platform == platform
        else { return }
        let activePair = computePair(availableGroups: GroupDraftLogic.platformGroups(store.groups, platform: platform))
        let current = platformDrafts(platform)
        let next = GroupDraftLogic.moveAccount(drafts: current, account: account, pair: activePair, zone: zone)
        if next != current {
            historyByPlatform[platform, default: []].append(current)
            if next.isEmpty {
                draftsByPlatform.removeValue(forKey: platform)
            } else {
                draftsByPlatform[platform] = next
            }
            statusMessage = ""
        }
    }

    private func applyDrafts(platform: String) async {
        let currentDrafts = platformDrafts(platform)
        guard store.state.online, !saving, !currentDrafts.isEmpty else { return }
        let capturedKey = store.connectionKey
        let snapshotPending = sortedPendingDrafts(for: platform)
        if !conflictDrafts(pending: snapshotPending, groupById: buildGroupById()).isEmpty {
            statusMessage = "账号或分组已变化，请先处理冲突"
            expandedDraftList = true
            return
        }
        saving = true
        statusMessage = ""
        defer { saving = false }

        let targets: [[String: JSONValue]] = snapshotPending.map { d in
            [
                "account_id": .int(Int64(d.id)),
                "expected_version": .string(d.version),
                "payload": .object([
                    "scope_group_ids": .array(d.scope.map { .int(Int64($0)) }),
                    "group_ids": .array(d.target.filter { d.scope.contains($0) }.map { .int(Int64($0)) }),
                ]),
            ]
        }
        do {
            let initial = try await store.operations.submitBatch(
                action: "groups",
                accounts: targets,
                requestId: UUID().uuidString.lowercased()
            )
            let final = try await store.operations.followBatch(initial: initial)
            guard store.connectionKey == capturedKey else { return }
            let completed = final.items.filter { $0.status == "completed" && $0.result?.verified != false }
            var remaining = draftsByPlatform[platform] ?? [:]
            for job in completed {
                remaining.removeValue(forKey: job.account_id)
            }
            if remaining.isEmpty {
                draftsByPlatform.removeValue(forKey: platform)
            } else {
                draftsByPlatform[platform] = remaining
            }
            if !completed.isEmpty {
                historyByPlatform.removeValue(forKey: platform)
            }
            let failed = final.items.filter { OperationStore.isTerminal($0.status) && $0.status != "completed" }
            if failed.isEmpty {
                statusMessage = "已保存 \(completed.count) 个账号"
                expandedDraftList = false
            } else {
                statusMessage = "已保存 \(completed.count) 个账号；\(failed.map { "\($0.accountNameText)：\($0.reason ?? OperationStore.statusLabel($0.status))" }.joined(separator: "；"))"
            }
            store.refresh()
        } catch {
            if store.connectionKey == capturedKey {
                statusMessage = error.localizedDescription
            }
        }
    }
}

private struct GroupAccountCardView: View {
    let account: Account
    @Bindable var store: AppStore
    let saving: Bool
    let pairEmpty: Bool
    let isDirty: Bool
    let isConflict: Bool
    let moveEntries: [LinearMenuEntry]

    @State private var hovered: Bool = false

    private var statusHint: String? {
        if !account.schedulable { return "调度已关闭" }
        if !account.available { return account.blockers.first?.label ?? "不可调度" }
        return nil
    }

    var body: some View {
        HStack(alignment: .center, spacing: 8) {
            HStack(alignment: .center, spacing: 8) {
                GroupMoveHandle(
                    label: "移动 \(account.name)",
                    disabled: !store.state.online || saving || pairEmpty,
                    entries: moveEntries
                )

                VStack(alignment: .leading, spacing: 4) {
                    Text(account.name)
                        .font(DS.fontBodySemibold)
                        .foregroundStyle(DS.ink)
                        .lineLimit(2)
                        .fixedSize(horizontal: false, vertical: true)

                    HStack(spacing: 6) {
                        Text("#\(account.id)")
                            .font(DS.fontPriorityMeta).monospacedDigit()
                            .foregroundStyle(DS.muted)
                        Text(PlatformMeta.typeLabel(account.type))
                            .font(DS.fontResetTime)
                            .foregroundStyle(DS.muted)
                        DegradationBadgeView(account: account, compact: false)
                        if let statusHint {
                            Text(statusHint)
                                .font(DS.fontResetTime)
                                .foregroundStyle(DS.warn)
                                .lineLimit(1)
                        }
                        if isDirty {
                            Text(isConflict ? "冲突" : "待应用")
                                .font(DS.fontResetTimeSemibold)
                                .foregroundStyle(isConflict ? DS.bad : DS.accent)
                        }
                    }
                }
                .frame(maxWidth: .infinity, alignment: .leading)
            }
            .contentShape(Rectangle())
            .draggable("\(account.id)")

            HStack(alignment: .center, spacing: 6) {
                LinearSwitch(
                    isOn: account.schedulable,
                    disabled: !store.state.online || saving || store.busyScheduleAccountId == account.id,
                    label: "\(account.name) 调度"
                ) {
                    Task { await store.toggleSchedulable(account) }
                }

                AccountActionMenuView(account: account, disabled: !store.state.online || saving) { action in
                    store.triggerAccountAction(action)
                }
            }
        }
        .padding(.horizontal, 10)
        .padding(.vertical, 10)
        .background(hovered ? DS.hover : DS.surface)
        .overlay(
            RoundedRectangle(cornerRadius: 10)
                .strokeBorder(
                    isDirty ? (isConflict ? DS.bad : DS.accent) : (hovered ? DS.lineStrong : DS.line),
                    lineWidth: 1
                )
        )
        .clipShape(RoundedRectangle(cornerRadius: 10))
        .onHover { hovered = $0 }
    }
}

private struct GroupMoveHandle: View {
    let label: String
    let disabled: Bool
    let entries: [LinearMenuEntry]

    @State private var open: Bool = false
    @State private var hovered: Bool = false

    var body: some View {
        Button {
            guard !disabled else { return }
            open.toggle()
        } label: {
            SixDotGripIcon(color: hovered && !disabled ? DS.ink : DS.muted)
                .frame(width: 20, height: 26)
                .background(hovered && !disabled ? DS.hover : DS.clear)
                .clipShape(RoundedRectangle(cornerRadius: 5))
        }
        .buttonStyle(.linearPlain)
        .disabled(disabled)
        .onHover { hovered = $0 }
        .help("拖拽或点击调整分组")
        .accessibilityLabel(label)
        .popover(isPresented: $open, arrowEdge: .bottom) {
            VStack(alignment: .leading, spacing: 2) {
                ForEach(entries) { entry in
                    if entry.isSeparator {
                        Rectangle().fill(DS.line).frame(height: 1).padding(.vertical, 3)
                    } else {
                        Button {
                            open = false
                            entry.action()
                        } label: {
                            Text(entry.title)
                                .font(DS.fontCompact)
                                .foregroundStyle(DS.ink)
                                .padding(.horizontal, 10)
                                .padding(.vertical, 6)
                                .frame(width: 170, alignment: .leading)
                                .contentShape(Rectangle())
                        }
                        .buttonStyle(.linearPlain)
                    }
                }
            }
            .padding(6)
            .background(DS.surface)
        }
    }
}
