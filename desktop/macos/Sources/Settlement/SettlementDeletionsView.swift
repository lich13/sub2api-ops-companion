import SwiftUI

/// 管理 › 账号删除: unfinished deletion jobs (`settlement.deletions`, `isActive`) with 重试删除 and 取消删除
/// (`POST accountDeletionRetry` / `accountDeletionCancel`, body `{version}`).
/// Web reference: `DeletionsList` in `ManageView.tsx`.
public struct SettlementDeletionsView: View {
    @Bindable public var store: AppStore
    public var settlement: SettlementStore
    /// False while the block is hidden behind another tab or page, or the connection is offline.
    public var active: Bool

    /// Shared reads this block shows; the page shell re-reads them while the block is visible.
    public nonisolated static let resources: Set<SettlementStore.Resource> = [.deletions]

    public init(store: AppStore, settlement: SettlementStore, active: Bool) {
        self.store = store
        self.settlement = settlement
        self.active = active
    }

    public var body: some View {
        SettlementResourceView(settlement: settlement, resources: Self.resources, active: active) {
            SettlementPlaceholder("账号删除")
        }
    }
}
