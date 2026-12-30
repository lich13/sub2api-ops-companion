import SwiftUI

public struct EventsPageView: View {
    @Bindable public var store: AppStore

    public enum Tab: String, CaseIterable, Sendable {
        case degradation
        case other
        case recoveries
        case logs

        public var label: String {
            switch self {
            case .degradation: return "降智错误"
            case .other: return "其他错误"
            case .recoveries: return "恢复历史"
            case .logs: return "日志"
            }
        }
    }

    public var horizontalPadding: CGFloat
    @State private var selectedTab: Tab
    @State private var visitedTabs: Set<Tab>

    public init(store: AppStore, initialTab: Tab = .degradation, horizontalPadding: CGFloat = 24) {
        self.store = store
        self.horizontalPadding = horizontalPadding
        self._selectedTab = State(initialValue: initialTab)
        self._visitedTabs = State(initialValue: [initialTab])
    }

    public var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            VStack(alignment: .leading, spacing: 14) {
                HStack(alignment: .firstTextBaseline, spacing: 12) {
                    Text("事件")
                        .font(DS.fontPageTitle)
                        .foregroundStyle(DS.ink)

                    Spacer()

                    ObservedHeaderLabel(clock: store.observedClock)
                }

                LinearUnderlineTabs(
                    items: Tab.allCases.map { LinearTabItem(id: $0, label: $0.label) },
                    selection: selectedTab,
                    onSelect: { next in
                        visitedTabs.insert(next)
                        selectedTab = next
                    }
                )
            }
            .padding(.horizontal, horizontalPadding)
            .padding(.top, 18)

            ZStack(alignment: .topLeading) {
                if visitedTabs.contains(.degradation) {
                    LinearRetainedTabSlot(isActive: selectedTab == .degradation) {
                        scrollablePanel {
                            EventErrorListView(store: store, feed: store.eventFeeds.degradation, category: .degradation, emptyLabel: "暂无降智相关错误")
                        }
                    }
                }
                if visitedTabs.contains(.other) {
                    LinearRetainedTabSlot(isActive: selectedTab == .other) {
                        scrollablePanel {
                            EventErrorListView(store: store, feed: store.eventFeeds.other, category: .other, emptyLabel: "暂无其他上游错误")
                        }
                    }
                }
                if visitedTabs.contains(.recoveries) {
                    LinearRetainedTabSlot(isActive: selectedTab == .recoveries) {
                        tablePanel {
                            RecoveryHistoryView(
                                feed: store.eventFeeds.recoveries,
                                online: store.state.online,
                                connectionKey: store.connectionKey,
                                initialItems: store.recoveries,
                                active: selectedTab == .recoveries,
                                accountIds: Set(store.accountById.keys)
                            )
                        }
                    }
                }
                if visitedTabs.contains(.logs) {
                    LinearRetainedTabSlot(isActive: selectedTab == .logs) {
                        tablePanel {
                            DetectionLogsTableView(
                                feed: store.eventFeeds.logs,
                                online: store.state.online,
                                connectionKey: store.connectionKey,
                                active: selectedTab == .logs,
                                onSelectLog: { store.selectedDetectionLog = $0 }
                            )
                        }
                    }
                }
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
        // Like the web feeds, a tab reloads from the top each time it becomes active again.
        .task(id: "\(store.connectionKey):\(selectedTab.rawValue):\(store.state.online)") {
            switch selectedTab {
            case .degradation:
                await store.eventFeeds.degradation.load(replace: true, online: store.state.online)
            case .other:
                await store.eventFeeds.other.load(replace: true, online: store.state.online)
            case .recoveries, .logs:
                break
            }
        }
    }

    private func scrollablePanel<Content: View>(@ViewBuilder _ content: () -> Content) -> some View {
        ScrollView {
            content()
                .padding(.horizontal, horizontalPadding)
                .padding(.bottom, 28)
                .frame(maxWidth: .infinity, alignment: .leading)
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
    }

    /// For the tabs whose table scrolls on its own: a scroll view around it would have it build every row.
    private func tablePanel<Content: View>(@ViewBuilder _ content: () -> Content) -> some View {
        content()
            .padding(.horizontal, horizontalPadding)
            .padding(.bottom, 16)
            .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
    }
}

private struct EventErrorListView: View {
    let store: AppStore
    let feed: ErrorFeedStore
    let category: ErrorCategoryKey
    let emptyLabel: String

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            HStack {
                Text("\(feed.items.count) 条记录")
                    .font(DS.fontCompact)
                    .monospacedDigit()
                    .foregroundStyle(DS.muted)
                Spacer()
                Button("刷新记录") {
                    Task { await feed.load(replace: true, online: store.state.online) }
                }
                .buttonStyle(LinearButtonStyle(variant: .secondary, compact: true))
                .disabled(!store.state.online || feed.loading)
            }

            if !feed.error.isEmpty {
                HStack(spacing: 8) {
                    Text(feed.error)
                        .font(DS.fontCompact)
                        .foregroundStyle(DS.bad)
                    Button("重试") {
                        Task { await feed.load(replace: true, online: store.state.online) }
                    }
                    .buttonStyle(LinearButtonStyle(variant: .secondary, compact: true))
                }
            }

            if feed.items.isEmpty {
                LinearEmptyState(
                    icon: "checkmark.shield",
                    message: feed.loading ? "正在读取错误列表…" : emptyLabel
                )
                .linearSurface(.flat, radius: DS.cardRadius, background: DS.surface)
            } else {
                LazyVStack(spacing: 0) {
                    ForEach(Array(feed.items.enumerated()), id: \.element.recordId) { idx, err in
                        EventErrorRowView(err: err, account: err.account_id.flatMap { store.accountById[$0] }) {
                            if let errId = err.id {
                                store.openErrorDetail(id: errId, category: category.rawValue)
                            }
                        }
                        .equatable()
                        if idx < feed.items.count - 1 {
                            Rectangle().fill(DS.hairline).frame(height: 0.5)
                        }
                    }
                }
                .linearSurface(.flat, radius: DS.cardRadius, background: DS.surface)
            }

            if feed.cursor != nil {
                Button(feed.loading ? "加载中…" : "加载更早错误") {
                    Task { await feed.load(replace: false, online: store.state.online) }
                }
                .buttonStyle(LinearButtonStyle(variant: .secondary, compact: true))
                .disabled(!store.state.online || feed.loading)
            }
        }
    }
}

private struct EventErrorRowView: View, Equatable {
    let err: OpsError
    let account: Account?
    let onTap: () -> Void
    @State private var isHovered: Bool = false

    nonisolated static func == (a: Self, b: Self) -> Bool {
        a.err == b.err && a.account == b.account
    }

    var body: some View {
        let isWarnCode = err.upstream_status_code == 429
        let stateLabel = err.eventStateLabel(account: account)
        let isCurrent = stateLabel == "当前"

        Button(action: onTap) {
            HStack(alignment: .center, spacing: 14) {
                Text(err.statusCodeLabel)
                    .font(DS.fontCompactSemibold)
                    .monospacedDigit()
                    .foregroundStyle(isWarnCode ? DS.warn : DS.bad)
                    .frame(minWidth: 38, minHeight: 30)
                    .padding(.horizontal, 4)
                    .background(isWarnCode ? DS.warnBg : DS.badBg)
                    .clipShape(RoundedRectangle(cornerRadius: DS.insetRadius))

                VStack(alignment: .leading, spacing: 4) {
                    Text(err.accountTitle)
                        .font(DS.fontBodySemibold)
                        .foregroundStyle(DS.ink)
                        .lineLimit(1)

                    HStack(spacing: 6) {
                        Text(stateLabel)
                            .font(DS.fontResetTimeSemibold)
                            .foregroundStyle(isCurrent ? DS.warn : DS.muted)

                        Text(verbatim: "\(err.eventModelLabel) · \(err.eventSummary)")
                            .font(DS.fontCompact)
                            .foregroundStyle(DS.muted)
                            .lineLimit(1)
                    }
                }
                .frame(maxWidth: .infinity, alignment: .leading)

                HStack(spacing: 8) {
                    Text(BeijingTime.fullTime(err.created_at))
                        .font(DS.fontCompact)
                        .monospacedDigit()
                        .foregroundStyle(DS.muted)
                    Image(systemName: "chevron.right")
                        .font(DS.iconFont(11, weight: .semibold))
                        .foregroundStyle(DS.muted)
                }
            }
            .padding(.horizontal, 16)
            .padding(.vertical, 14)
            .background(isHovered ? DS.rowHover : DS.clear)
            .contentShape(Rectangle())
        }
        .buttonStyle(.linearPlain)
        .onHover { isHovered = $0 }
    }
}
