import SwiftUI

/// 账号成本 › 账号费用: the account cost table (`settlement.overview`) with search and the
/// 全部账号/进行中/待配置/免费资源 filter, plus the dialogs in `SettlementCycleDialogs`.
/// Accounts that belong to an account group are shown by `SettlementAccountGroupsView` above this table.
/// Web reference: `AccountsView.tsx`, `CycleForm.tsx`, `StartConfirmation.tsx`, `SettleForm.tsx`, `DetailDialogs.tsx`.
public struct SettlementAccountCostsView: View {
    @Bindable public var store: AppStore
    public var settlement: SettlementStore
    /// False while the block is hidden behind another tab or page, or the connection is offline.
    public var active: Bool

    /// Shared reads this block shows; the page shell re-reads them while the block is visible.
    public nonisolated static let resources: Set<SettlementStore.Resource> = [.overview, .vendors, .accountState]

    public init(store: AppStore, settlement: SettlementStore, active: Bool) {
        self.store = store
        self.settlement = settlement
        self.active = active
    }

    public var body: some View {
        SettlementResourceView(settlement: settlement, resources: Self.resources, active: active) {
            SettlementPlaceholder("账号费用")
        }
    }
}

/// Dialogs of this block that other blocks open. Signatures are the contract; bodies belong here.
@MainActor
public enum SettlementCycleDialogs {
    /// 开周期 (`cycle == nil`) or 修改周期: `POST cycles` / `PATCH cycle`, 免费/付费 via
    /// `PUT accountFree` / `POST accountUpgradePaid`. Reads `.catalog` for users and accounts.
    public static func presentCycleForm(
        accountId: Int,
        cycle: SettlementCycle?,
        store: AppStore,
        settlement: SettlementStore
    ) {
        SettlementPlaceholder.presentModal(cycle == nil ? "开周期" : "修改周期", store: store)
    }

    /// 预览与出单: `POST previews` then `POST settlements`, with 起点确认 (`cycleStartCandidate`,
    /// `cycleStartConfirm`) and, per target, an embedded `SettlementBillImportView`.
    public static func presentSettle(
        cycleIds: [Int],
        expenseIds: [Int] = [],
        store: AppStore,
        settlement: SettlementStore
    ) {
        SettlementPlaceholder.presentModal("预览与出单", store: store)
    }

    /// 分摊明细 of one cycle (`GET cycle`).
    public static func presentDetail(cycleId: Int, store: AppStore, settlement: SettlementStore) {
        SettlementPlaceholder.presentModal("分摊明细", store: store)
    }

    /// 作废 a settled cycle (`POST settlementVoid`).
    public static func presentVoid(cycle: SettlementCycle, store: AppStore, settlement: SettlementStore) {
        SettlementPlaceholder.presentModal("作废", store: store)
    }
}
