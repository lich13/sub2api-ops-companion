import SwiftUI

/// 账单导入: upload a bill CSV for a cycle or an account-group period, preview the match,
/// add manual billing for local requests the bill does not cover, export the unmatched rows
/// and confirm. Embedded by the settle dialog (`SettlementCycleDialogs.presentSettle`) and by
/// the account-group dialogs; it is not a tab of its own.
///
/// Requests: `POST cycleBillPreviews` / `vendorPeriodBillPreviews` with
/// `{version, end, allocation_mode, csv, file_name}` or `{…, import_id}` (`SettlementFilePanels.pickCSV`),
/// `POST cycleBillConfirm` / `vendorPeriodBillConfirm` with `{version, preview_id}`,
/// `settlement.api.file(cycleUnmatchedExport / vendorPeriodUnmatchedExport)`.
/// Web reference: the bill panel in `SettleForm.tsx`, `VendorBillPanel.tsx` and `ManualBilling.tsx`.
public struct SettlementBillImportView: View {
    public enum Target: Sendable, Equatable {
        case cycle(SettlementCycle)
        case vendorPeriod(SettlementVendorPeriod)
    }

    @Bindable public var store: AppStore
    public var settlement: SettlementStore
    public var target: Target
    /// End of the period being settled, as a UTC instant.
    public var end: String
    /// Called after a bill was confirmed, once the affected resources were re-read.
    public var onConfirmed: @MainActor () -> Void

    public init(
        store: AppStore,
        settlement: SettlementStore,
        target: Target,
        end: String,
        onConfirmed: @escaping @MainActor () -> Void
    ) {
        self.store = store
        self.settlement = settlement
        self.target = target
        self.end = end
        self.onConfirmed = onConfirmed
    }

    public var body: some View {
        SettlementPlaceholder("账单导入")
    }
}
