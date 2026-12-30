import SwiftUI

public typealias RecoveryFeedStore = CursorFeedStore<Recovery, Int>

public extension CursorFeedStore where Item == Recovery, Cursor == Int {
    /// Recoveries in server order; older pages append the rows not shown yet.
    convenience init() {
        self.init(
            fetch: { before in
                let suffix = before.map { "?before_id=\($0)" } ?? ""
                let res: CursorPage<Recovery, Int> = try await RustBridge.shared.api("GET", "/recoveries\(suffix)")
                return (res.items, res.next_cursor)
            },
            keepingOlderBy: { $0.recordId },
            merge: { shown, page in
                let existing = Set(shown.compactMap(\.id))
                return shown + page.filter { $0.id.map { !existing.contains($0) } ?? true }
            }
        )
    }
}

public struct RecoveryHistoryView: View {
    public let feed: RecoveryFeedStore
    public let online: Bool
    public let connectionKey: String
    public var initialItems: [Recovery]
    public var active: Bool
    /// IDs of the accounts still listed; like `RecoveryHistory.tsx`, rows of other accounts are hidden.
    public var accountIds: Set<Int>?

    public init(
        feed: RecoveryFeedStore,
        online: Bool,
        connectionKey: String,
        initialItems: [Recovery] = [],
        active: Bool = true,
        accountIds: Set<Int>? = nil
    ) {
        self.feed = feed
        self.online = online
        self.connectionKey = connectionKey
        self.initialItems = initialItems
        self.active = active
        self.accountIds = accountIds
    }

    /// The loaded history plus the snapshot's latest recoveries, newest first; a snapshot
    /// row replaces the loaded copy with the same id.
    nonisolated static func mergedItems(
        feed: [Recovery],
        latest: [Recovery],
        accountIds: Set<Int>? = nil
    ) -> [Recovery] {
        var byId: [Int: Recovery] = [:]
        for row in feed + latest {
            if let accountIds, !accountIds.contains(row.account_id ?? -1) { continue }
            byId[row.recordId] = row
        }
        return byId.values.sorted { $0.recordId > $1.recordId }
    }

    public var body: some View {
        let rows = Self.mergedItems(feed: feed.items, latest: initialItems, accountIds: accountIds)
        VStack(alignment: .leading, spacing: 10) {
            HStack {
                Text("\(rows.count) 条记录")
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
                    .disabled(!online || feed.loading)
                }
            }

            if rows.isEmpty {
                LinearEmptyState(
                    icon: "clock.arrow.circlepath",
                    message: feed.loading ? "正在读取恢复记录…" : "暂无自动恢复记录"
                )
                .linearSurface(.flat, radius: DS.cardRadius, background: DS.surface)
            } else {
                let lastRowId = rows.last?.recordId
                WideTable(minRowWidth: Self.minRowWidth) { metrics in
                    headerRow
                        .frame(width: metrics.rowWidth)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .background(DS.surfaceSubtle)
                    Rectangle().fill(DS.line).frame(height: 1)
                    WideTableRows(metrics: metrics) {
                        LazyVStack(spacing: 0) {
                            ForEach(rows, id: \.recordId) { row in
                                VStack(spacing: 0) {
                                    RecoveryHistoryRowView(row: row)
                                    if row.recordId != lastRowId {
                                        Rectangle().fill(DS.hairline).frame(height: 0.5)
                                    }
                                }
                            }
                        }
                    }
                }
                .linearSurface(.flat, radius: DS.cardRadius, background: DS.surface)
            }

            if feed.cursor != nil {
                Button(feed.loading ? "加载中…" : "加载更早记录") {
                    Task { await feed.load(replace: false, online: online) }
                }
                .buttonStyle(LinearButtonStyle(variant: .secondary, compact: true))
                .disabled(!online || feed.loading)
            }
        }
        .task(id: "\(connectionKey):\(online):\(active)") {
            guard active else { return }
            await feed.load(replace: true, online: online)
        }
    }

    /// What the columns below add up to with the account column at its narrowest.
    private static let minRowWidth: CGFloat = 1046

    private var headerRow: some View {
        HStack(spacing: 12) {
            Text("账号")
                .frame(minWidth: 180, maxWidth: .infinity, alignment: .leading)
            Text("恢复类型")
                .frame(width: 84, alignment: .leading)
            Text("验证方式")
                .frame(width: 84, alignment: .leading)
            Text("测试模型")
                .frame(width: 132, alignment: .leading)
            Text("尝试次数")
                .frame(width: 68, alignment: .trailing)
                .padding(.trailing, 14)
            Text("用卡时间")
                .frame(width: 124, alignment: .leading)
            Text("测试完成时间")
                .frame(width: 124, alignment: .leading)
            Text("结果 / 恢复时间")
                .frame(width: 124, alignment: .leading)
        }
        .font(DS.fontTableHeader)
        .foregroundStyle(DS.muted)
        .padding(.horizontal, 14)
        .frame(height: DS.tableHeaderHeight)
    }
}

/// Column rules of `desktop/src/RecoveryHistory.tsx`.
enum RecoveryHistoryLabels {
    private static let scheduledResults = [
        "completed": "已完成",
        "failed": "失败",
        "cancelled": "已取消",
        "interrupted": "已中断",
        "needs_confirmation": "需确认",
    ]

    static func isScheduled(_ row: Recovery) -> Bool { row.kind == "connection_test" }

    /// The reset-credit receipt, only for a non-legacy card recovery whose receipt and times are complete.
    static func card(_ row: Recovery) -> RecoveryResetCreditRecord? {
        guard row.kind == "reset_credit", row.legacy != true, let card = row.reset_credit,
              ["connection", "model"].contains(card.verification_method),
              [card.completed_at, row.test_completed_at, row.recovered_at].allSatisfy({ BeijingTime.parseISO($0) != nil })
        else { return nil }
        return card
    }

    static func kind(_ row: Recovery) -> String {
        if isScheduled(row) { return "预约测试" }
        return card(row) == nil ? "额度恢复" : "用卡恢复"
    }

    static func verification(_ row: Recovery) -> String {
        if isScheduled(row) { return "测试连接" }
        guard let card = card(row) else { return "—" }
        return card.verification_method == "model" ? "模型测试" : "测试连接"
    }

    static func result(_ row: Recovery) -> String {
        if isScheduled(row) { return scheduledResults[row.result_status ?? ""] ?? "已记录" }
        guard let recovered = row.recovered_at, !recovered.isEmpty else { return "时间未知" }
        return BeijingTime.fullTime(recovered)
    }
}

private struct RecoveryHistoryRowView: View {
    let row: Recovery
    @State private var isHovered: Bool = false

    var body: some View {
        let kindLabel = RecoveryHistoryLabels.kind(row)
        let verificationLabel = RecoveryHistoryLabels.verification(row)

        let cardTime: String = {
            guard let completed = RecoveryHistoryLabels.card(row)?.completed_at else { return "—" }
            return BeijingTime.fullTime(completed)
        }()

        let testTime: String = {
            guard let completed = row.test_completed_at, !completed.isEmpty else { return "时间未知" }
            return BeijingTime.fullTime(completed)
        }()

        let resultOrRecovered = RecoveryHistoryLabels.result(row)

        HStack(alignment: .center, spacing: 12) {
            Text(row.accountNameText.isEmpty ? "账号 #\(row.account_id ?? 0)" : row.accountNameText)
                .font(DS.fontCompactMedium)
                .foregroundStyle(DS.ink)
                .lineLimit(2)
                .frame(minWidth: 180, maxWidth: .infinity, alignment: .leading)

            Text(kindLabel)
                .font(DS.fontCompact)
                .foregroundStyle(DS.ink)
                .frame(width: 84, alignment: .leading)

            Text(verificationLabel)
                .font(DS.fontCompact)
                .foregroundStyle(verificationLabel == "—" ? DS.muted : DS.ink)
                .frame(width: 84, alignment: .leading)

            Text(verbatim: row.modelIdText.isEmpty ? "未知" : row.modelIdText)
                .font(DS.fontCompact)
                .foregroundStyle(row.modelIdText.isEmpty ? DS.muted : DS.ink)
                .lineLimit(1)
                .frame(width: 132, alignment: .leading)

            Text(row.attempt_count.map(String.init) ?? "—")
                .font(DS.fontCompact)
                .monospacedDigit()
                .foregroundStyle(row.attempt_count == nil ? DS.muted : DS.ink)
                .frame(width: 68, alignment: .trailing)
                .padding(.trailing, 14)

            Text(cardTime)
                .font(DS.fontCompact)
                .monospacedDigit()
                .foregroundStyle(DS.muted)
                .frame(width: 124, alignment: .leading)

            Text(testTime)
                .font(DS.fontCompact)
                .monospacedDigit()
                .foregroundStyle(DS.muted)
                .frame(width: 124, alignment: .leading)

            Text(resultOrRecovered)
                .font(DS.fontCompact)
                .monospacedDigit()
                .foregroundStyle(DS.muted)
                .frame(width: 124, alignment: .leading)
        }
        .padding(.horizontal, 14)
        .padding(.vertical, 12)
        .background(isHovered ? DS.rowHover : DS.clear)
        .onHover { isHovered = $0 }
    }
}
