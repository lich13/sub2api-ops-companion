import SwiftUI

/// 管理 › 全部订单: orders (`settlement.orders`) with search and status filter, 标记已结清
/// (`POST orderActions`), order detail (`GET order`), and netting (`settlement.netBalances`,
/// `settlement.netPayments`, `POST nettingPayments`).
/// Web reference: the `manageTab === "orders"` branch of `main.tsx` and `Netting.tsx`.
public struct SettlementOrdersView: View {
    @Bindable public var store: AppStore
    public var settlement: SettlementStore
    /// False while the block is hidden behind another tab or page, or the connection is offline.
    public var active: Bool

    /// Shared reads this block shows; the page shell re-reads them while the block is visible.
    public nonisolated static let resources: Set<SettlementStore.Resource> = [.orders, .netting]

    public init(store: AppStore, settlement: SettlementStore, active: Bool) {
        self.store = store
        self.settlement = settlement
        self.active = active
    }

    public var body: some View {
        SettlementResourceView(settlement: settlement, resources: Self.resources, active: active) {
            SettlementPlaceholder("全部订单")
        }
    }
}
