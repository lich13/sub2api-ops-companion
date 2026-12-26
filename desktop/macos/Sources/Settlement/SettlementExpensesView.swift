import SwiftUI

/// 账号成本 › 固定费用: fixed expenses (`settlement.expenses`) with search, the create/edit form
/// (`POST expenses`, `PATCH expense`; users from `.catalog`) and 出单 through
/// `SettlementCycleDialogs.presentSettle(cycleIds: [], expenseIds:)`.
/// Web reference: `ExpensesList.tsx` and `ExpenseForm.tsx`.
public struct SettlementExpensesView: View {
    @Bindable public var store: AppStore
    public var settlement: SettlementStore
    /// False while the block is hidden behind another tab or page, or the connection is offline.
    public var active: Bool

    /// Shared reads this block shows; the page shell re-reads them while the block is visible.
    public nonisolated static let resources: Set<SettlementStore.Resource> = [.expenses]

    public init(store: AppStore, settlement: SettlementStore, active: Bool) {
        self.store = store
        self.settlement = settlement
        self.active = active
    }

    public var body: some View {
        SettlementResourceView(settlement: settlement, resources: Self.resources, active: active) {
            SettlementPlaceholder("固定费用")
        }
    }
}
