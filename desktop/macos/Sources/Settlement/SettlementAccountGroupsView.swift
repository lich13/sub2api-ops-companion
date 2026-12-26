import SwiftUI

/// 账号成本 › 账号费用, upper section: account groups (`settlement.vendors`) with their members'
/// figures from `settlement.overview`, plus the dialogs in `SettlementGroupDialogs`.
/// `settlement.vendors` is the summary view; read `GET vendors` without `view` for every period.
/// Web reference: `VendorGroups.tsx` and `VendorManager.tsx`.
public struct SettlementAccountGroupsView: View {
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
            SettlementPlaceholder("账号组")
        }
    }
}

/// Dialogs of this block that other blocks open. Signatures are the contract; bodies belong here.
@MainActor
public enum SettlementGroupDialogs {
    public enum Action: String, Sendable {
        case create
        case edit
        case addMembers
        case renew
    }

    /// 新建/编辑/添加成员/续期: `POST vendors`, `PATCH vendorPeriod`, `POST vendorMembers`,
    /// `POST vendorRenew`, `POST vendorArchive`, `POST vendorPeriodStartConfirm`.
    public static func presentManager(
        vendorId: Int?,
        action: Action,
        store: AppStore,
        settlement: SettlementStore
    ) {
        SettlementPlaceholder.presentModal("账号组", store: store)
    }

    /// 整组作废 a settled period (`POST vendorPeriodVoid`, body `{version}`).
    public static func presentVoid(
        periodId: Int,
        version: Int,
        store: AppStore,
        settlement: SettlementStore
    ) {
        SettlementPlaceholder.presentModal("整组作废", store: store)
    }
}
