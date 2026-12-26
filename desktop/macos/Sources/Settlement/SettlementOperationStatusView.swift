import SwiftUI

/// 管理 › 运行状态: sync health, account check, pending deletions, full reconciliation and the
/// upstream sources with the Sub2Ops companion (`settlement.status`).
/// Web reference: `OperationStatus` in `Operations.tsx` and `UpstreamSources.tsx`.
public struct SettlementOperationStatusView: View {
    @Bindable public var store: AppStore
    public var settlement: SettlementStore
    /// False while the block is hidden behind another tab or page, or the connection is offline.
    public var active: Bool

    /// Shared reads this block shows; the page shell re-reads them while the block is visible.
    public nonisolated static let resources: Set<SettlementStore.Resource> = [.status]

    public init(store: AppStore, settlement: SettlementStore, active: Bool) {
        self.store = store
        self.settlement = settlement
        self.active = active
    }

    public var body: some View {
        SettlementResourceView(settlement: settlement, resources: Self.resources, active: active) {
            SettlementPlaceholder("运行状态")
        }
    }
}
