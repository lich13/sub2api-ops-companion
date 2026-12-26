import SwiftUI

/// 管理 › 操作记录: the audit log with action and time filters, 加载更多 and CSV export.
/// It pages on its own (`GET audit?action&from&to&before`, `SettlementAuditPage.next_before`;
/// `CursorFeedStore` fits) and exports through `settlement.api.file(SettlementPath.auditExport)`
/// and `SettlementFilePanels.save`.
/// Web reference: `AuditLog` in `Operations.tsx`.
public struct SettlementAuditView: View {
    @Bindable public var store: AppStore
    public var settlement: SettlementStore
    /// False while the block is hidden behind another tab or page, or the connection is offline.
    public var active: Bool

    public init(store: AppStore, settlement: SettlementStore, active: Bool) {
        self.store = store
        self.settlement = settlement
        self.active = active
    }

    public var body: some View {
        SettlementPlaceholder("操作记录")
    }
}
