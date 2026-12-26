import SwiftUI

/// 管理 › 周期: every cycle (`settlement.history`) with search and the 全部周期/进行中/已结算 filter.
/// Row actions open dialogs owned by other blocks: `SettlementCycleDialogs` and `SettlementGroupDialogs`.
/// Web reference: `ManageCyclesTable` in `ManageView.tsx`.
public struct SettlementCyclesView: View {
    @Bindable public var store: AppStore
    public var settlement: SettlementStore
    /// False while the block is hidden behind another tab or page, or the connection is offline.
    public var active: Bool

    /// Shared reads this block shows; the page shell re-reads them while the block is visible.
    public nonisolated static let resources: Set<SettlementStore.Resource> = [.history, .vendors]

    public init(store: AppStore, settlement: SettlementStore, active: Bool) {
        self.store = store
        self.settlement = settlement
        self.active = active
    }

    public var body: some View {
        SettlementResourceView(settlement: settlement, resources: Self.resources, active: active) {
            SettlementPlaceholder("周期")
        }
    }
}
