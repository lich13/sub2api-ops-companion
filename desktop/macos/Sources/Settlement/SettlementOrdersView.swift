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

    @State private var query = ""
    @State private var filter = "all"
    @State private var rawExpanded = false

    public init(store: AppStore, settlement: SettlementStore, active: Bool) {
        self.store = store
        self.settlement = settlement
        self.active = active
    }

    // MARK: - Rules

    /// One row of the bill list, in display order.
    enum Entry: Equatable, Identifiable, Sendable {
        /// Pending orders of two users, netted against each other.
        case balance(SettlementNetBalance)
        /// A recorded netting payment.
        case payment(SettlementNetBalance)
        /// An order from before netting: settled, void, or still waiting for the admin.
        case order(SettlementOrder)

        var id: String {
            switch self {
            case .balance(let value): return "balance:\(value.user_a):\(value.user_b)"
            case .payment(let value): return "payment:\(value.id ?? 0)"
            case .order(let value): return "order:\(value.id)"
            }
        }
    }

    nonisolated static func entries(
        balances: [SettlementNetBalance],
        payments: [SettlementNetBalance],
        orders: [SettlementOrder],
        query: String,
        filter: String
    ) -> [Entry] {
        func matches(_ text: String) -> Bool { SettlementManageToolbar.matches(text, query: query) }
        var entries: [Entry] = []
        if filter == "all" || filter == "pending" {
            entries += balances.filter { matches("\($0.name_a) \($0.name_b)") }.map(Entry.balance)
        }
        if filter == "all" || filter == "paid" {
            entries += payments.filter { matches("\($0.name_a) \($0.name_b) \($0.id ?? 0)") }.map(Entry.payment)
        }
        entries += filteredOrders(orders, query: query, filter: filter)
            .filter { $0.netting_payment_id == nil && $0.status != "pending" }
            .map(Entry.order)
        return entries
    }

    nonisolated static func filteredOrders(
        _ orders: [SettlementOrder],
        query: String,
        filter: String
    ) -> [SettlementOrder] {
        orders.filter { order in
            (filter == "all" || order.status == filter)
                && SettlementManageToolbar.matches(
                    "\(order.account_name) \(order.payer_name) \(order.creditor_name) \(order.id)",
                    query: query
                )
        }
    }

    /// `付款人 → 垫付人` of the net amount, or both names when nothing is left to pay.
    nonisolated static func parties(_ value: SettlementNetBalance) -> String {
        guard value.amount_fen != 0 else { return "\(value.name_a) 与 \(value.name_b)" }
        return "\(name(value.payer_id, in: value)) → \(name(value.creditor_id, in: value))"
    }

    private nonisolated static func name(_ userId: Int?, in value: SettlementNetBalance) -> String {
        userId == value.user_a ? value.name_a : value.name_b
    }

    /// Settles every pending order between two users for the netted amount shown.
    nonisolated static func paymentRequest(_ value: SettlementNetBalance) -> SettlementManageRequest {
        let message = value.amount_fen == 0
            ? "确认 \(value.name_a) 与 \(value.name_b) 的 \(value.order_count) 张订单相互抵消，无需转账"
            : "\(name(value.payer_id, in: value)) 向 \(name(value.creditor_id, in: value)) 转账 "
                + "\(SettlementFormat.money(value.amount_fen))，结清双方 \(value.order_count) 张订单"
        return SettlementManageRequest(
            message: message,
            facts: totals(value) + [SettlementManageFact(label: "订单", value: "\(value.order_count) 张")],
            path: SettlementPath.nettingPayments,
            body: [
                "user_a": .int(Int64(value.user_a)),
                "user_b": .int(Int64(value.user_b)),
                "digest": .string(value.digest),
            ]
        )
    }

    /// What each side owes, the offset and the amount left to pay.
    nonisolated static func totals(_ value: SettlementNetBalance) -> [SettlementManageFact] {
        [
            SettlementManageFact(
                label: "\(value.name_a) 应付 \(value.name_b)",
                value: SettlementFormat.money(value.a_to_b_fen)
            ),
            SettlementManageFact(
                label: "\(value.name_b) 应付 \(value.name_a)",
                value: SettlementFormat.money(value.b_to_a_fen)
            ),
            SettlementManageFact(label: "相互抵扣", value: SettlementFormat.money(value.offset_fen)),
            SettlementManageFact(
                label: value.amount_fen == 0 ? "无需付款" : parties(value),
                value: SettlementFormat.money(value.amount_fen)
            ),
        ]
    }

    /// Only an order the payer reported as paid waits for the admin; pending ones are settled by netting.
    nonisolated static func canMarkPaid(_ order: SettlementOrder) -> Bool {
        order.status == "submitted"
    }

    /// Marks an order as settled together with the orders merged into the same batch.
    /// Nil once the order no longer waits for it.
    nonisolated static func markPaidRequest(orderId: Int, in orders: [SettlementOrder]) -> SettlementManageRequest? {
        guard let order = orders.first(where: { $0.id == orderId }), canMarkPaid(order) else { return nil }
        let group = order.batch_id == nil ? [order] : orders.filter { $0.batch_id == order.batch_id }
        let total = group.reduce(0) { $0 + $1.amount_fen }
        return SettlementManageRequest(
            message: "标记 \(group.count) 张历史待处理订单已结清 \(SettlementFormat.money(total))",
            facts: group.map {
                SettlementManageFact(
                    label: "\($0.payer_name) → \($0.creditor_name) · \($0.account_name) · 订单 #\($0.id)",
                    value: SettlementFormat.money($0.amount_fen)
                )
            },
            path: SettlementPath.orderActions(order.id),
            body: ["action": .string("mark_paid"), "version": .int(Int64(order.version))]
        )
    }

    // MARK: - Body

    public var body: some View {
        SettlementResourceView(settlement: settlement, resources: Self.resources, active: active) {
            let entries = Self.entries(
                balances: settlement.netBalances,
                payments: settlement.netPayments,
                orders: settlement.orders,
                query: query,
                filter: filter
            )
            let raw = Self.filteredOrders(settlement.orders, query: query, filter: filter)
            VStack(alignment: .leading, spacing: 12) {
                SettlementManageToolbar(
                    query: $query,
                    prompt: "搜索订单、账号或用户",
                    filter: $filter,
                    filters: [("all", "全部状态")] + ["pending", "submitted", "paid", "void"].map {
                        ($0, SettlementFormat.statusLabel($0))
                    },
                    summary: "\(entries.count) 笔账单"
                )
                SettlementManageList(items: entries, emptyText: "暂无账单") { entryRow($0) }
                rawOrders(raw)
            }
        }
    }

    @ViewBuilder
    private func entryRow(_ entry: Entry) -> some View {
        switch entry {
        case .balance(let value):
            billRow(
                title: "\(value.name_a) 与 \(value.name_b)",
                subtitle: "\(value.order_count) 张订单"
                    + (value.offset_fen > 0 ? " · 已抵扣 \(SettlementFormat.money(value.offset_fen))" : ""),
                amount: Self.netAmount(value),
                status: SettlementStatusLabel("pending", label: value.amount_fen == 0 ? "待对冲" : "净应付")
            ) {
                detailButton("明细") { .balance(value.user_a, value.user_b) }
                Button(value.amount_fen == 0 ? "确认对冲" : "标记已结清") { confirmPayment(value) }
                    .buttonStyle(LinearButtonStyle(variant: .primary, compact: true))
                    .disabled(!active)
            }
        case .payment(let value):
            billRow(
                title: Self.parties(value),
                subtitle: "\(value.amount_fen == 0 ? "对冲结清" : "转账结清") · \(SettlementFormat.time(value.created_at))",
                amount: Self.netAmount(value),
                status: SettlementStatusLabel("paid")
            ) {
                detailButton("明细 · \(value.order_count) 张订单") { .payment(value.id ?? 0) }
            }
        case .order(let order):
            billRow(
                title: order.account_name,
                subtitle: "\(order.payer_name) → \(order.creditor_name)",
                amount: SettlementFormat.money(order.amount_fen),
                status: SettlementStatusLabel(order.status)
            ) {
                detailButton("明细") { .order(order.id) }
                if Self.canMarkPaid(order) {
                    Button("标记已结清") { confirmMarkPaid(order) }
                        .buttonStyle(LinearButtonStyle(variant: .primary, compact: true))
                        .disabled(!active)
                }
            }
        }
    }

    private static func netAmount(_ value: SettlementNetBalance) -> String {
        value.amount_fen == 0 ? "无需付款" : SettlementFormat.money(value.amount_fen)
    }

    private func billRow<Actions: View>(
        title: String,
        subtitle: String,
        amount: String,
        status: SettlementStatusLabel,
        @ViewBuilder actions: () -> Actions
    ) -> some View {
        HStack(spacing: 14) {
            VStack(alignment: .leading, spacing: 3) {
                Text(verbatim: title)
                    .font(DS.fontBodySemibold)
                    .foregroundStyle(DS.ink)
                    .lineLimit(1)
                    .help(title)
                Text(verbatim: subtitle)
                    .font(DS.fontCompact)
                    .monospacedDigit()
                    .foregroundStyle(DS.muted)
                    .lineLimit(1)
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            VStack(alignment: .trailing, spacing: 3) {
                Text(amount)
                    .font(DS.fontBodySemibold)
                    .monospacedDigit()
                    .foregroundStyle(DS.ink)
                status
            }
            HStack(spacing: 6) { actions() }
                .frame(width: 168, alignment: .trailing)
        }
    }

    private func detailButton(
        _ title: String,
        subject: @escaping () -> SettlementOrdersDetailSheet.Subject
    ) -> some View {
        Button(title) { presentDetail(subject()) }
            .buttonStyle(LinearButtonStyle(variant: .ghost, compact: true))
            .disabled(!active)
    }

    /// Every order behind the list above, also the ones already netted.
    private func rawOrders(_ orders: [SettlementOrder]) -> some View {
        VStack(alignment: .leading, spacing: 8) {
            Button {
                rawExpanded.toggle()
            } label: {
                HStack(spacing: 5) {
                    Text("原始订单 · \(orders.count) 张")
                        .font(DS.fontCompactSemibold)
                        .monospacedDigit()
                        .foregroundStyle(DS.ink)
                    Image(systemName: rawExpanded ? "chevron.down" : "chevron.right")
                        .font(DS.iconFont(10, weight: .semibold))
                        .foregroundStyle(DS.muted)
                }
                .frame(height: DS.controlHeightDense)
            }
            .buttonStyle(.linearPlain)
            .accessibilityValue(rawExpanded ? "已展开" : "已折叠")

            if rawExpanded {
                SettlementManageList(items: orders, emptyText: "暂无账单") { order in
                    Button { presentDetail(.order(order.id)) } label: { rawOrderRow(order) }
                        .buttonStyle(.linearPlain)
                        .disabled(!active)
                        .accessibilityLabel("订单 #\(order.id) 明细")
                }
            }
        }
    }

    private func rawOrderRow(_ order: SettlementOrder) -> some View {
        HStack(spacing: 14) {
            VStack(alignment: .leading, spacing: 2) {
                Text(verbatim: order.account_name)
                    .font(DS.fontCompactSemibold)
                    .foregroundStyle(DS.ink)
                    .lineLimit(1)
                Text(verbatim: "\(order.payer_name) → \(order.creditor_name)")
                    .font(DS.fontCompact)
                    .foregroundStyle(DS.muted)
                    .lineLimit(1)
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            Text(SettlementOrdersDetailSheet.reference(order))
                .font(DS.fontPriorityMeta)
                .monospacedDigit()
                .foregroundStyle(DS.muted)
            SettlementStatusLabel(order.status)
                .frame(width: 108, alignment: .leading)
            Text(SettlementFormat.money(order.amount_fen))
                .font(DS.fontCompactSemibold)
                .monospacedDigit()
                .foregroundStyle(DS.ink)
                .frame(width: 100, alignment: .trailing)
        }
    }

    // MARK: - Dialogs

    private func presentDetail(_ subject: SettlementOrdersDetailSheet.Subject) {
        SettlementManageConfirmSheet.present(store: store) { dismiss in
            SettlementOrdersDetailSheet(settlement: settlement, subject: subject, onClose: dismiss)
        }
    }

    private func confirmPayment(_ value: SettlementNetBalance) {
        let settlement = settlement
        SettlementManageConfirmSheet.present(store: store) { dismiss in
            SettlementManageConfirmSheet(
                store: store,
                settlement: settlement,
                title: value.amount_fen == 0 ? "确认对冲" : "标记已结清",
                confirmLabel: "确认",
                collectsMemo: true,
                refreshing: Self.resources,
                doneMessage: "已结清",
                request: {
                    settlement.netBalances
                        .first { $0.user_a == value.user_a && $0.user_b == value.user_b }
                        .map(Self.paymentRequest)
                },
                onClose: dismiss
            )
        }
    }

    private func confirmMarkPaid(_ order: SettlementOrder) {
        let settlement = settlement
        SettlementManageConfirmSheet.present(store: store) { dismiss in
            SettlementManageConfirmSheet(
                store: store,
                settlement: settlement,
                title: "标记已结清",
                confirmLabel: "确认",
                refreshing: Self.resources,
                doneMessage: "已结清",
                request: { Self.markPaidRequest(orderId: order.id, in: settlement.orders) },
                onClose: dismiss
            )
        }
    }
}
