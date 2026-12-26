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

    @State private var query: String = ""

    /// Shared reads this block shows; the page shell re-reads them while the block is visible.
    public nonisolated static let resources: Set<SettlementStore.Resource> = [.expenses]

    public init(store: AppStore, settlement: SettlementStore, active: Bool) {
        self.store = store
        self.settlement = settlement
        self.active = active
    }

    public var body: some View {
        SettlementResourceView(settlement: settlement, resources: Self.resources, active: active) {
            let items = SettlementExpenseRules.filter(settlement.expenses, query: query)
            HStack(spacing: 8) {
                LinearSearchField(
                    text: $query,
                    prompt: "搜索固定费用",
                    height: DS.controlHeightCompact,
                    width: 240,
                    compactFont: true
                )
                Spacer(minLength: 8)
                Button("新增固定费用") {
                    SettlementExpenseDialogs.presentForm(nil, store: store, settlement: settlement)
                }
                .buttonStyle(LinearButtonStyle(variant: .primary, compact: true))
                .disabled(!active)
            }

            if items.isEmpty {
                LinearEmptyState(
                    icon: "doc.text",
                    message: settlement.expenses.isEmpty ? "暂无固定费用" : "没有匹配的固定费用"
                )
            } else {
                VStack(spacing: 0) {
                    ForEach(Array(items.enumerated()), id: \.element.id) { index, item in
                        row(item)
                        if index < items.count - 1 {
                            Rectangle().fill(DS.hairline).frame(height: 1)
                        }
                    }
                }
                .linearSurface(.card)
            }
        }
    }

    private func row(_ item: SettlementExpenseCalculation) -> some View {
        let expense = item.expense
        let actions = SettlementExpenseRules.actions(item)
        return HStack(spacing: 12) {
            VStack(alignment: .leading, spacing: 3) {
                Text(expense.name)
                    .font(DS.fontBodySemibold)
                    .foregroundStyle(DS.ink)
                    .lineLimit(1)
                    .help(expense.name)
                Text(
                    "\(expense.incurred_on) · 垫付人 \(item.creditor_name ?? SettlementFormat.placeholder) · "
                        + "\(item.allocations.count) 人参与 · \(SettlementExpenseRules.modeLabel(expense.allocation_mode))"
                )
                .font(DS.fontCompact)
                .monospacedDigit()
                .foregroundStyle(DS.muted)
                .lineLimit(1)
            }
            .frame(maxWidth: .infinity, alignment: .leading)

            Text(SettlementFormat.money(expense.cost_fen))
                .font(DS.fontBodySemibold)
                .monospacedDigit()
                .foregroundStyle(DS.ink)
                .frame(minWidth: 90, alignment: .trailing)

            SettlementStatusLabel(expense.status ?? "open")
                .frame(width: 70, alignment: .leading)

            HStack(spacing: 2) {
                ForEach(actions, id: \.self) { action in
                    button(action, item: item)
                }
            }
            .frame(width: 150, alignment: .trailing)
        }
        .padding(.horizontal, 14)
        .padding(.vertical, 10)
    }

    @ViewBuilder
    private func button(_ action: SettlementExpenseRules.Action, item: SettlementExpenseCalculation) -> some View {
        switch action {
        case .detail:
            Button("明细") { SettlementExpenseDialogs.presentDetail(item, store: store) }
                .buttonStyle(LinearButtonStyle(variant: .ghost, compact: true))
        case .edit:
            Button("修改") { SettlementExpenseDialogs.presentForm(item, store: store, settlement: settlement) }
                .buttonStyle(LinearButtonStyle(variant: .ghost, compact: true))
                .disabled(!active)
        case .settle:
            Button("结算") {
                SettlementCycleDialogs.presentSettle(
                    cycleIds: [],
                    expenseIds: [item.expense.id],
                    store: store,
                    settlement: settlement
                )
            }
            .buttonStyle(LinearButtonStyle(variant: .secondary, compact: true))
            .disabled(!active)
        case .void:
            Button("作废重算") { SettlementExpenseDialogs.presentVoid(item, store: store, settlement: settlement) }
                .buttonStyle(LinearButtonStyle(variant: .ghost, compact: true))
                .disabled(!active)
        }
    }
}
