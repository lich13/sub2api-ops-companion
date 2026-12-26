import SwiftUI

/// 订单明细 and 对冲明细. The record is read when the dialog opens; a failed read is retried in place.
/// Web reference: `DetailDialog` in `DetailDialogs.tsx`, `NettingDetails` in `Netting.tsx`.
struct SettlementOrdersDetailSheet: View {
    enum Subject: Equatable, Sendable {
        case order(Int)
        /// Pending orders of two users.
        case balance(Int, Int)
        case payment(Int)
    }

    private enum Record {
        case order(SettlementOrderDetail)
        case netting(SettlementNetBalance)
    }

    let settlement: SettlementStore
    let subject: Subject
    let onClose: () -> Void

    @State private var record: Record?
    @State private var errorText = ""
    @State private var attempt = 0

    private var title: String {
        if case .order = subject { return "订单明细" }
        return "对冲明细"
    }

    /// `订单 #12[ · 合并单 #3]`
    nonisolated static func reference(_ order: SettlementOrder) -> String {
        "订单 #\(order.id)" + (order.batch_id.map { " · 合并单 #\($0)" } ?? "")
    }

    var body: some View {
        SettlementSheet(title: title, width: 680, closeLabel: "关闭", onClose: onClose) {
            switch record {
            case .order(let detail): orderDetail(detail)
            case .netting(let value): nettingDetail(value)
            case nil:
                SettlementReadState(error: errorText, loading: errorText.isEmpty, retry: { attempt += 1 })
            }
        }
        .task(id: attempt) { await load() }
    }

    private func load() async {
        errorText = ""
        do {
            switch subject {
            case .order(let id):
                record = .order(try await settlement.api.get(SettlementPath.order(id)))
            case .balance(let userA, let userB):
                record = .netting(try await settlement.api.get(SettlementPath.nettingBalance(userA, userB)))
            case .payment(let id):
                record = .netting(try await settlement.api.get(SettlementPath.nettingPayment(id)))
            }
        } catch {
            errorText = error.localizedDescription
        }
    }

    // MARK: - Order

    @ViewBuilder
    private func orderDetail(_ detail: SettlementOrderDetail) -> some View {
        let order = detail.order
        SettlementAmountHeader(
            title: "\(order.payer_name) → \(order.creditor_name)",
            detail: Self.reference(order),
            amount: SettlementFormat.money(order.amount_fen),
            status: order.status
        )
        Rectangle().fill(DS.hairline).frame(height: 1)
        SettlementSnapshotView(source: detail.snapshot, drift: detail.drift)
        if let submitted = order.submitted_at {
            SettlementNotice("付款时间 \(SettlementFormat.time(submitted))", tone: .hint)
        }
        if let paid = order.paid_at {
            SettlementNotice("结清时间 \(SettlementFormat.time(paid))", tone: .hint)
        }
    }

    // MARK: - Netting

    @ViewBuilder
    private func nettingDetail(_ value: SettlementNetBalance) -> some View {
        let totals = SettlementOrdersView.totals(value)
        VStack(spacing: 8) {
            ForEach(Array(totals.enumerated()), id: \.offset) { index, fact in
                let isResult = index == totals.count - 1
                if isResult { Rectangle().fill(DS.hairline).frame(height: 1) }
                SettlementFactRow(fact.label, fact.value, total: isResult)
            }
        }
        nettingOrders(of: value.user_a, name: value.name_a, in: value)
        nettingOrders(of: value.user_b, name: value.name_b, in: value)
        if let settled = value.created_at {
            SettlementNotice("结清时间 \(SettlementFormat.time(settled))", tone: .hint)
        }
        if let reference = value.reference, !reference.isEmpty {
            SettlementNotice("凭证编号：\(reference)", tone: .hint)
        }
        if let note = value.note, !note.isEmpty {
            SettlementNotice("备注：\(note)", tone: .hint)
        }
    }

    private func nettingOrders(of userId: Int, name: String, in value: SettlementNetBalance) -> some View {
        let orders = (value.orders ?? []).filter { $0.payer_id == userId }
        return VStack(alignment: .leading, spacing: 8) {
            Text(verbatim: "\(name) 的原始订单")
                .font(DS.fontCompactSemibold)
                .foregroundStyle(DS.ink)
            if orders.isEmpty { SettlementNotice("无待抵扣订单", tone: .hint) }
            ForEach(orders) { order in
                HStack(spacing: 12) {
                    Text(verbatim: order.account_name)
                        .foregroundStyle(DS.ink)
                        .lineLimit(1)
                    Text(Self.reference(order)).foregroundStyle(DS.muted)
                    Spacer(minLength: 8)
                    Text(SettlementFormat.money(order.amount_fen)).foregroundStyle(DS.ink)
                }
                .font(DS.fontCompact)
                .monospacedDigit()
            }
        }
    }
}
