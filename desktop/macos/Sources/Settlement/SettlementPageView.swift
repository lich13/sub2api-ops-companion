import SwiftUI

/// Shell of the settlement page: the admin view of the settlement web client (`main.tsx`),
/// without the member tabs. Each tab body lives in its own file.
public struct SettlementPageView: View {
    @Bindable public var store: AppStore

    public enum Tab: String, CaseIterable, Sendable {
        case costs
        case manage

        public var label: String {
            switch self {
            case .costs: return "账号成本"
            case .manage: return "管理"
            }
        }
    }

    public enum CostTab: String, CaseIterable, Sendable {
        case accounts
        case expenses

        public var label: String {
            switch self {
            case .accounts: return "账号费用"
            case .expenses: return "固定费用"
            }
        }
    }

    public enum ManageTab: String, CaseIterable, Sendable {
        case cycles
        case orders
        case audit
        case deletions
        case status

        public var label: String {
            switch self {
            case .cycles: return "周期"
            case .orders: return "全部订单"
            case .audit: return "操作记录"
            case .deletions: return "账号删除"
            case .status: return "运行状态"
            }
        }
    }

    /// False while the page is retained but hidden behind another top-level page.
    public var isActive: Bool
    public var horizontalPadding: CGFloat
    @State private var settlement = SettlementStore()
    @State private var tab: Tab
    @State private var costTab: CostTab
    @State private var manageTab: ManageTab
    @State private var visitedTabs: Set<Tab>
    @State private var visitedCostTabs: Set<CostTab>
    @State private var visitedManageTabs: Set<ManageTab>

    public init(
        store: AppStore,
        initialTab: Tab = .costs,
        initialCostTab: CostTab = .accounts,
        initialManageTab: ManageTab = .cycles,
        isActive: Bool = true,
        horizontalPadding: CGFloat = 20
    ) {
        self.store = store
        self.isActive = isActive
        self.horizontalPadding = horizontalPadding
        self._tab = State(initialValue: initialTab)
        self._costTab = State(initialValue: initialCostTab)
        self._manageTab = State(initialValue: initialManageTab)
        self._visitedTabs = State(initialValue: [initialTab])
        self._visitedCostTabs = State(initialValue: [initialCostTab])
        self._visitedManageTabs = State(initialValue: [initialManageTab])
    }

    /// What the header refresh re-reads for a tab selection. 操作记录 pages on its own.
    public nonisolated static func resources(
        tab: Tab,
        costTab: CostTab,
        manageTab: ManageTab
    ) -> Set<SettlementStore.Resource> {
        switch tab {
        case .costs:
            switch costTab {
            case .accounts:
                return SettlementAccountCostsView.resources.union(SettlementAccountGroupsView.resources)
            case .expenses:
                return SettlementExpensesView.resources
            }
        case .manage:
            switch manageTab {
            case .cycles: return SettlementCyclesView.resources
            case .orders: return SettlementOrdersView.resources
            case .audit: return []
            case .deletions: return SettlementDeletionsView.resources
            case .status: return SettlementOperationStatusView.resources
            }
        }
    }

    private var live: Bool { isActive && store.state.online }

    public var body: some View {
        let visible = Self.resources(tab: tab, costTab: costTab, manageTab: manageTab)
        VStack(alignment: .leading, spacing: 14) {
            HStack(alignment: .firstTextBaseline, spacing: 12) {
                Text("结算")
                    .font(DS.fontPageTitle)
                    .foregroundStyle(DS.ink)
                Spacer()
                if !visible.isEmpty {
                    LinearIconButton(
                        systemName: "arrow.clockwise",
                        label: "刷新结算数据",
                        size: 13,
                        boxSize: DS.controlHeightCompact,
                        bordered: true,
                        disabled: !live || settlement.isLoading(visible)
                    ) {
                        Task { await settlement.refresh(visible) }
                    }
                }
            }
            .padding(.horizontal, horizontalPadding)
            .padding(.top, 18)

            LinearUnderlineTabs(
                items: Tab.allCases.map { LinearTabItem(id: $0, label: $0.label) },
                selection: tab,
                onSelect: { next in
                    store.dismissWindowModal()
                    visitedTabs.insert(next)
                    tab = next
                }
            )
            .padding(.horizontal, horizontalPadding)

            if !store.state.online {
                Text("连接已断开，显示已读取数据")
                    .font(DS.fontCompact)
                    .foregroundStyle(DS.warn)
                    .padding(.horizontal, horizontalPadding)
            }

            ZStack(alignment: .topLeading) {
                if visitedTabs.contains(.costs) {
                    LinearRetainedTabSlot(isActive: tab == .costs) {
                        costsTab
                    }
                }
                if visitedTabs.contains(.manage) {
                    LinearRetainedTabSlot(isActive: tab == .manage) {
                        manageTabBody
                    }
                }
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
        // Re-read whenever a tab comes into view or the connection comes back.
        .task(id: "\(live):\(tab):\(costTab):\(manageTab)") {
            guard live else { return }
            await settlement.refresh(visible)
        }
    }

    private var costsTab: some View {
        let shown = live && tab == .costs
        return VStack(alignment: .leading, spacing: 12) {
            LinearSegmentedTabs(
                items: CostTab.allCases.map { LinearTabItem(id: $0, label: $0.label) },
                selection: costTab,
                onSelect: { next in
                    store.dismissWindowModal()
                    visitedCostTabs.insert(next)
                    costTab = next
                }
            )
            .padding(.horizontal, horizontalPadding)

            ZStack(alignment: .topLeading) {
                if visitedCostTabs.contains(.accounts) {
                    LinearRetainedTabSlot(isActive: costTab == .accounts) {
                        scrollBody {
                            // As on the web, account groups sit above the accounts that are not in a group.
                            SettlementAccountGroupsView(
                                store: store,
                                settlement: settlement,
                                active: shown && costTab == .accounts
                            )
                            SettlementAccountCostsView(
                                store: store,
                                settlement: settlement,
                                active: shown && costTab == .accounts
                            )
                        }
                    }
                }
                if visitedCostTabs.contains(.expenses) {
                    LinearRetainedTabSlot(isActive: costTab == .expenses) {
                        scrollBody {
                            SettlementExpensesView(
                                store: store,
                                settlement: settlement,
                                active: shown && costTab == .expenses
                            )
                        }
                    }
                }
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
    }

    private var manageTabBody: some View {
        let shown = live && tab == .manage
        return VStack(alignment: .leading, spacing: 12) {
            LinearSegmentedTabs(
                items: ManageTab.allCases.map { LinearTabItem(id: $0, label: $0.label) },
                selection: manageTab,
                onSelect: { next in
                    store.dismissWindowModal()
                    visitedManageTabs.insert(next)
                    manageTab = next
                }
            )
            .padding(.horizontal, horizontalPadding)

            ZStack(alignment: .topLeading) {
                ForEach(ManageTab.allCases, id: \.self) { item in
                    if visitedManageTabs.contains(item) {
                        LinearRetainedTabSlot(isActive: manageTab == item) {
                            scrollBody {
                                manageBlock(item, active: shown && manageTab == item)
                            }
                        }
                    }
                }
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
    }

    @ViewBuilder
    private func manageBlock(_ item: ManageTab, active: Bool) -> some View {
        switch item {
        case .cycles: SettlementCyclesView(store: store, settlement: settlement, active: active)
        case .orders: SettlementOrdersView(store: store, settlement: settlement, active: active)
        case .audit: SettlementAuditView(store: store, settlement: settlement, active: active)
        case .deletions: SettlementDeletionsView(store: store, settlement: settlement, active: active)
        case .status: SettlementOperationStatusView(store: store, settlement: settlement, active: active)
        }
    }

    private func scrollBody<Content: View>(@ViewBuilder _ content: () -> Content) -> some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 16) {
                content()
            }
            .padding(.horizontal, horizontalPadding)
            .padding(.bottom, 28)
            .frame(maxWidth: .infinity, alignment: .leading)
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
    }
}
