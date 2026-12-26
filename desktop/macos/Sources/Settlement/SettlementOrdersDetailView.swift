import SwiftUI

/// 订单明细 and 对冲明细. The record is read when the dialog opens; a failed read is retried in place.
/// Web reference: `DetailDialog` in `DetailDialogs.tsx`, `NettingDetails` in `Netting.tsx`, `Allocation` in `ui.tsx`.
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
        LinearModalCard(title: title, width: 620, onClose: onClose) {
            switch record {
            case .order(let detail):
                LinearBoundedScrollView(maxHeight: 480) { orderDetail(detail) }
            case .netting(let value):
                LinearBoundedScrollView(maxHeight: 480) { nettingDetail(value) }
            case nil:
                LinearEmptyState(
                    icon: errorText.isEmpty ? "doc.text.magnifyingglass" : "exclamationmark.triangle",
                    message: errorText.isEmpty ? "正在读取…" : errorText,
                    tone: errorText.isEmpty ? DS.muted : DS.bad,
                    retryLabel: errorText.isEmpty ? nil : "重试",
                    onRetry: { attempt += 1 }
                )
            }
        } footer: {
            Spacer()
            Button("关闭", action: onClose)
                .buttonStyle(LinearButtonStyle(variant: .secondary))
        }
        .sub2opsDialogFocus(onEscape: onClose)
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

    private func orderDetail(_ detail: SettlementOrderDetail) -> some View {
        let order = detail.order
        return VStack(alignment: .leading, spacing: 14) {
            if detail.drift {
                SettlementManageNotice(text: "结算后消费记录发生变化，原订单金额已保留", tone: DS.warn)
            }
            HStack(alignment: .center) {
                VStack(alignment: .leading, spacing: 3) {
                    Text(verbatim: "\(order.payer_name) → \(order.creditor_name)")
                        .font(DS.fontBodyMedium)
                        .foregroundStyle(DS.ink)
                    Text(Self.reference(order))
                        .font(DS.fontPriorityMeta)
                        .monospacedDigit()
                        .foregroundStyle(DS.muted)
                }
                Spacer(minLength: 12)
                VStack(alignment: .trailing, spacing: 3) {
                    Text(SettlementFormat.money(order.amount_fen))
                        .font(DS.fontStatValue)
                        .monospacedDigit()
                        .foregroundStyle(DS.ink)
                    SettlementStatusLabel(order.status)
                }
            }
            SettlementOrderAllocation(source: detail.snapshot)
            VStack(alignment: .leading, spacing: 4) {
                if case .cycle(let calculation) = detail.snapshot, calculation.cycle.isStartLocked {
                    footnote("付费起点已锁定 · \(SettlementFormat.time(calculation.cycle.start))")
                }
                if let submitted = order.submitted_at {
                    footnote("付款时间 \(SettlementFormat.time(submitted))")
                }
                if let paid = order.paid_at {
                    footnote("结清时间 \(SettlementFormat.time(paid))")
                }
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    private func footnote(_ text: String) -> some View {
        Text(verbatim: text)
            .font(DS.fontCompact)
            .monospacedDigit()
            .foregroundStyle(DS.muted)
            .textSelection(.enabled)
            .fixedSize(horizontal: false, vertical: true)
    }

    // MARK: - Netting

    private func nettingDetail(_ value: SettlementNetBalance) -> some View {
        let totals = SettlementOrdersView.totals(value)
        return VStack(alignment: .leading, spacing: 14) {
            VStack(spacing: 7) {
                ForEach(Array(totals.enumerated()), id: \.offset) { index, fact in
                    let isResult = index == totals.count - 1
                    if isResult { Rectangle().fill(DS.hairline).frame(height: 1) }
                    HStack(spacing: 12) {
                        Text(verbatim: fact.label).foregroundStyle(isResult ? DS.ink : DS.muted)
                        Spacer(minLength: 8)
                        Text(fact.value).monospacedDigit().foregroundStyle(DS.ink)
                    }
                    .font(isResult ? DS.fontBodySemibold : DS.fontBody)
                }
            }
            nettingOrders(of: value.user_a, name: value.name_a, in: value)
            nettingOrders(of: value.user_b, name: value.name_b, in: value)
            VStack(alignment: .leading, spacing: 4) {
                if let settled = value.created_at { footnote("结清时间 \(SettlementFormat.time(settled))") }
                if let reference = value.reference, !reference.isEmpty { footnote("凭证编号：\(reference)") }
                if let note = value.note, !note.isEmpty { footnote("备注：\(note)") }
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    private func nettingOrders(of userId: Int, name: String, in value: SettlementNetBalance) -> some View {
        let orders = (value.orders ?? []).filter { $0.payer_id == userId }
        return VStack(alignment: .leading, spacing: 7) {
            Text(verbatim: "\(name) 的原始订单")
                .font(DS.fontCompactSemibold)
                .foregroundStyle(DS.ink)
            if orders.isEmpty { footnote("无待抵扣订单") }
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

/// How the cycle or expense behind an order was split, from the snapshot frozen with the settlement.
struct SettlementOrderAllocation: View {
    let source: SettlementAllocationSource

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            HStack(alignment: .firstTextBaseline, spacing: 12) {
                VStack(alignment: .leading, spacing: 3) {
                    Text(verbatim: name)
                        .font(DS.fontBodySemibold)
                        .foregroundStyle(DS.ink)
                    Text(period)
                        .font(DS.fontCompact)
                        .monospacedDigit()
                        .foregroundStyle(DS.muted)
                }
                Spacer(minLength: 8)
                Text(amount)
                    .font(DS.fontBodySemibold)
                    .monospacedDigit()
                    .foregroundStyle(DS.ink)
            }
            if case .cycle(let calculation) = source {
                SettlementManageFacts(facts: Self.cycleFacts(calculation))
                let bill = Self.billFacts(calculation)
                if !bill.isEmpty { SettlementManageFacts(facts: bill) }
            }
            if let upstream {
                SettlementManageFacts(facts: Self.upstreamFacts(upstream))
                ForEach(Self.upstreamNotes(upstream), id: \.self) { note in
                    Text(note)
                        .font(DS.fontCompact)
                        .foregroundStyle(DS.muted)
                        .fixedSize(horizontal: false, vertical: true)
                }
            }
            let shares = Self.visibleShares(source.allocations, upstream: upstream)
            if !shares.isEmpty {
                Rectangle().fill(DS.hairline).frame(height: 1)
                ForEach(shares) { share in shareRow(share) }
            }
        }
        .padding(14)
        .linearSurface(.flat, radius: DS.panelRadius, background: DS.surfaceSubtle)
    }

    private var name: String {
        switch source {
        case .cycle(let value): return value.cycle.name
        case .expense(let value): return value.expense.name
        }
    }

    private var period: String {
        switch source {
        case .cycle(let value):
            return "\(SettlementFormat.time(value.cycle.start)) — \(SettlementFormat.time(value.end))"
        case .expense(let value):
            return value.expense.incurred_on
        }
    }

    private var amount: String {
        switch source {
        case .cycle(let value): return Self.amount(value)
        case .expense(let value): return SettlementFormat.money(value.expense.cost_fen)
        }
    }

    private var upstream: SettlementUpstreamSummary? {
        guard case .cycle(let value) = source else { return nil }
        return Self.upstream(value)
    }

    private func shareRow(_ share: SettlementShare) -> some View {
        HStack(alignment: .firstTextBaseline, spacing: 12) {
            VStack(alignment: .leading, spacing: 2) {
                HStack(spacing: 6) {
                    Text(verbatim: share.user_name ?? "用户 #\(share.user_id)").foregroundStyle(DS.ink)
                    if share.self_covered {
                        Text("自行承担").font(DS.fontPriorityMeta).foregroundStyle(DS.muted)
                    }
                }
                if let detail = Self.shareDetail(share, upstream: upstream) {
                    Text(verbatim: detail)
                        .font(DS.fontPriorityMeta)
                        .foregroundStyle(DS.muted)
                        .fixedSize(horizontal: false, vertical: true)
                }
            }
            Spacer(minLength: 8)
            Text(SettlementFormat.sharePercent(share))
                .foregroundStyle(DS.muted)
                .frame(width: 64, alignment: .trailing)
            Text(SettlementFormat.shareMoney(share))
                .fontWeight(.semibold)
                .foregroundStyle(DS.ink)
                .frame(width: 96, alignment: .trailing)
        }
        .font(DS.fontCompact)
        .monospacedDigit()
    }

    // MARK: - Rules

    private nonisolated static func decimal(_ raw: String?) -> Decimal {
        raw.flatMap { Decimal(string: $0, locale: Locale(identifier: "en_US_POSIX")) } ?? 0
    }

    nonisolated static func amount(_ value: SettlementCalculation) -> String {
        value.allocation_pending == true
            ? "待账单拆分"
            : SettlementFormat.money(value.bill?.billable_cost_fen ?? value.cycle.cost_fen)
    }

    /// Upstream figures describe the split only when no bill and no account group decided it.
    nonisolated static func upstream(_ value: SettlementCalculation) -> SettlementUpstreamSummary? {
        value.bill == nil && value.vendor_period == nil ? value.upstream : nil
    }

    nonisolated static func cycleFacts(_ value: SettlementCalculation) -> [SettlementManageFact] {
        [
            SettlementManageFact(label: "周期总消费", value: SettlementFormat.consumption(value.total_consumption)),
            SettlementManageFact(
                label: "调用",
                value: value.record_count.formatted(.number.locale(Locale(identifier: "en_US")))
            ),
            SettlementManageFact(
                label: value.display?.settled == true ? "结算倍率" : "预估倍率",
                value: value.display?.cost_multiplier.map { "\($0)×" } ?? SettlementFormat.placeholder
            ),
        ]
    }

    /// Figures of an imported bill; empty when the cycle had none or belongs to an account group.
    nonisolated static func billFacts(_ value: SettlementCalculation) -> [SettlementManageFact] {
        guard let bill = value.bill, value.vendor_period == nil else { return [] }
        let matchedOnly = bill.allocation_mode == "matched_only"
        var facts = [
            SettlementManageFact(label: "分摊方式", value: matchedOnly ? "精准匹配" : "上游扣费分摊"),
            SettlementManageFact(
                label: "上游总扣费",
                value: bill.manual_summary?.source == "local_only"
                    ? "未提供"
                    : SettlementFormat.money(bill.upstream_total_fen ?? value.cycle.cost_fen)
            ),
        ]
        if let manual = bill.manual_summary {
            facts.append(SettlementManageFact(label: "手动补计", value: SettlementFormat.billedMoney(manual.amount)))
        }
        facts.append(SettlementManageFact(label: "本次计费", value: amount(value)))
        facts.append(SettlementManageFact(label: "已匹配", value: "\(bill.matched_count ?? 0) 条"))
        facts.append(SettlementManageFact(
            label: matchedOnly ? "未匹配不计费" : "未匹配",
            value: "\(bill.unmatched_count ?? 0) 条 · \(SettlementFormat.billedMoney(bill.unmatched_amount))"
        ))
        return facts
    }

    nonisolated static func upstreamFacts(_ value: SettlementUpstreamSummary) -> [SettlementManageFact] {
        let local = value.basis == "local"
        var facts: [SettlementManageFact] = []
        func add(_ label: String, _ text: String, warns: Bool = false) {
            facts.append(SettlementManageFact(label: label, value: text, warns: warns))
        }
        func counted(_ count: Int, _ amount: String?) -> String {
            "\(count) 条" + (amount.map { " · \(SettlementFormat.usd($0))" } ?? "")
        }
        add(
            "分摊依据",
            local ? "本地消费比例（已手动切换）" : (fallbackNote(value) == nil ? value.label : "本地消费比例")
        )
        if !local, let status = value.status {
            add("上游状态", SettlementFormat.upstreamStatusLabel(status), warns: status != "ok" && status != "partial")
        }
        if let until = value.covered_until { add("上游覆盖至", SettlementFormat.time(until)) }
        if let ratio = value.ratio { add("上游平均倍率", SettlementFormat.ratio(ratio)) }
        if let count = value.matched_count {
            add(
                "已匹配",
                "\(count) 条"
                    + (value.matched_local_amount.map { " · 本地 \(SettlementFormat.usd($0))" } ?? "")
                    + (value.matched_upstream_amount.map { " → \(value.label) \(SettlementFormat.usd($0))" } ?? "")
            )
        }
        if let count = value.unmatched_local_count, count > 0 {
            add("未匹配本地（按平均倍率估算）", counted(count, value.unmatched_local_amount))
        }
        if let count = value.upstream_only_count, count > 0 {
            add("仅在上游（不计入）", counted(count, value.upstream_only_amount))
        }
        if let count = value.daily_matched_count, count > 0 { add("按日倍率", "\(count) 笔") }
        if let count = value.tool_count, count > 0 {
            add("工具调用", "\(count) 笔\(value.tool_amount.map { "，\(SettlementFormat.usd($0))" } ?? "")（计入发起人）")
        }
        if decimal(value.refund_amount) > 0 { add("上游退款", SettlementFormat.usd(value.refund_amount)) }
        return facts
    }

    nonisolated static func upstreamNotes(_ value: SettlementUpstreamSummary) -> [String] {
        guard value.basis != "local" else { return [] }
        var notes = [fallbackNote(value)].compactMap { $0 }
        if value.kind == "new_api", value.auth == "api_key" { notes.append("此来源只取得消耗记录，未含退款") }
        return notes
    }

    /// Set when upstream records could not weight the split, which then followed local consumption.
    private nonisolated static func fallbackNote(_ value: SettlementUpstreamSummary) -> String? {
        switch value.status {
        case "no_match": return "上游无覆盖，按本地消费比例分摊"
        case "zero_upstream": return "上游命中记录扣费合计为 0，按本地消费比例分摊"
        default: return nil
        }
    }

    /// Hides users without a part, except those whose consumption was fully refunded upstream.
    nonisolated static func visibleShares(
        _ shares: [SettlementShare],
        upstream: SettlementUpstreamSummary?
    ) -> [SettlementShare] {
        shares.filter {
            $0.isPending || $0.amount_fen != 0 || decimal($0.share) != 0
                || (upstream != nil && decimal($0.consumption) > 0)
        }
    }

    /// Local and upstream amounts behind one share; nil unless upstream records weighted the split.
    nonisolated static func shareDetail(_ share: SettlementShare, upstream: SettlementUpstreamSummary?) -> String? {
        guard let upstream, upstream.basis == "auto", fallbackNote(upstream) == nil,
              share.upstream_amount != nil || share.estimated_amount != nil
        else { return nil }
        let local = decimal(share.consumption)
        let tool = decimal(share.tool_amount)
        let toolCount = share.tool_count ?? 0
        var text = "本地 \(SettlementFormat.usd(share.consumption))"
        if let amount = share.upstream_amount {
            text += " · \(upstream.label) \(SettlementFormat.usd(amount))"
            if toolCount > 0 || tool > 0 {
                text += "（含工具调用" + (toolCount > 0 ? " \(toolCount) 笔" : "")
                    + (share.tool_amount.map { " \(SettlementFormat.usd($0))" } ?? "") + "）"
            }
        }
        if decimal(share.estimated_amount) != 0 {
            text += " · 估算 \(SettlementFormat.usd(share.estimated_amount))"
        }
        if local > 0, !share.isPending {
            // Tool-call fees are part of the upstream amount but not of the token multiplier.
            let weight = decimal(share.upstream_amount) + decimal(share.estimated_amount) - tool
            text += " · 等效倍率 \(SettlementFormat.ratio("\(weight / local)"))"
        }
        return text
    }
}
