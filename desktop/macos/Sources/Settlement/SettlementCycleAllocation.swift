import SwiftUI

/// Texts of an allocation, matching `Allocation`, `UpstreamFacts` and `AllocationRows` in the web client's `ui.tsx`.
enum SettlementAllocationText {
    private nonisolated static func decimal(_ raw: String?) -> Decimal? {
        raw.flatMap { Decimal(string: $0, locale: Locale(identifier: "en_US_POSIX")) }
    }

    private nonisolated static func isPositive(_ count: Int?) -> Bool { (count ?? 0) > 0 }

    /// Upstream records drive the split only without a bill and outside a group.
    nonisolated static func upstream(of calculation: SettlementCalculation) -> SettlementUpstreamSummary? {
        calculation.bill == nil && calculation.vendor_period == nil ? calculation.upstream : nil
    }

    nonisolated static func amount(_ calculation: SettlementCalculation) -> String {
        if calculation.allocation_pending == true { return "待账单拆分" }
        return SettlementFormat.money(calculation.bill?.billable_cost_fen ?? calculation.cycle.cost_fen)
    }

    nonisolated static func usageFacts(_ calculation: SettlementCalculation) -> [SettlementFact] {
        [
            SettlementFact(label: "周期总消费", value: SettlementFormat.consumption(calculation.total_consumption)),
            SettlementFact(label: "调用", value: calculation.record_count.formatted(.number.locale(Locale(identifier: "en_US")))),
            SettlementFact(
                label: calculation.display?.settled == true ? "结算倍率" : "预估倍率",
                value: calculation.display?.cost_multiplier.map { "\($0)×" } ?? SettlementFormat.placeholder,
                help: "本次计费（元）÷ 周期原始总消费"
            ),
        ]
    }

    nonisolated static func expenseFacts(_ calculation: SettlementExpenseCalculation) -> [SettlementFact] {
        [
            SettlementFact(label: "垫付人", value: calculation.creditor_name ?? SettlementFormat.placeholder),
            SettlementFact(
                label: "分摊方式",
                value: SettlementExpenseRules.modeLabel(calculation.expense.allocation_mode)
            ),
        ]
    }

    /// The bill frozen into the calculation. Members of a group share one bill, shown in the group panel instead.
    nonisolated static func billFacts(_ calculation: SettlementCalculation) -> [SettlementFact] {
        guard let bill = calculation.bill, calculation.vendor_period == nil else { return [] }
        let matchedOnly = bill.allocation_mode == "matched_only"
        var facts = [SettlementFact(label: "分摊方式", value: matchedOnly ? "精准匹配" : "上游扣费分摊")]
        if let file = bill.file_name, !file.isEmpty { facts.append(SettlementFact(label: "账单文件", value: file)) }
        facts.append(SettlementFact(
            label: "上游总扣费",
            value: bill.manual_summary?.source == SettlementManualBilling.localOnly
                ? "未提供"
                : SettlementFormat.money(bill.upstream_total_fen ?? calculation.cycle.cost_fen)
        ))
        if let manual = bill.manual_summary {
            facts.append(SettlementFact(label: "手动补计", value: SettlementFormat.billedMoney(manual.amount)))
        }
        facts.append(SettlementFact(label: "本次计费", value: amount(calculation)))
        if let count = bill.matched_count { facts.append(SettlementFact(label: "已匹配", value: "\(count) 条")) }
        if let count = bill.unmatched_count {
            facts.append(SettlementFact(
                label: matchedOnly ? "未匹配不计费" : "未匹配",
                value: "\(count) 条 · \(SettlementFormat.billedMoney(bill.unmatched_amount))"
            ))
        }
        return facts
    }

    /// Set when upstream records exist but none of them could carry the split.
    nonisolated static func upstreamFallback(_ value: SettlementUpstreamSummary) -> String? {
        guard value.basis != "local" else { return nil }
        switch value.status {
        case "no_match": return "上游无覆盖，按本地消费比例分摊"
        case "zero_upstream": return "上游命中记录扣费合计为 0，按本地消费比例分摊"
        default: return nil
        }
    }

    /// Marks attributed amounts the split could not use.
    private nonisolated static func unapplied(_ value: SettlementUpstreamSummary) -> String {
        value.attributed_applied == false ? "（未采用）" : ""
    }

    nonisolated static func upstreamFacts(_ value: SettlementUpstreamSummary) -> [SettlementFact] {
        let local = value.basis == "local"
        var facts = [SettlementFact(
            label: "分摊依据",
            value: local
                ? "本地消费比例（已手动切换）"
                : (upstreamFallback(value) == nil ? value.label : "本地消费比例")
        )]
        if !local, let status = value.status {
            facts.append(SettlementFact(
                label: "上游状态",
                value: SettlementFormat.upstreamStatusLabel(status),
                warns: status != "ok" && status != "partial"
            ))
        }
        if let until = value.covered_until {
            facts.append(SettlementFact(label: "上游覆盖至", value: SettlementFormat.time(until)))
        }
        if let ratio = value.ratio {
            facts.append(SettlementFact(
                label: "上游平均倍率",
                value: SettlementFormat.ratio(ratio),
                help: "已匹配上游金额 ÷ 对应本地原始消费"
            ))
        }
        if let count = value.matched_count {
            facts.append(SettlementFact(
                label: "已匹配",
                value: "\(count) 条"
                    + (value.matched_local_amount.map { " · 本地 \(SettlementFormat.usd($0))" } ?? "")
                    + (value.matched_upstream_amount.map { " → \(value.label) \(SettlementFormat.usd($0))" } ?? "")
            ))
        }
        if let count = value.unmatched_local_count, count > 0 {
            facts.append(SettlementFact(
                label: "未匹配本地（按平均倍率估算）",
                value: "\(count) 条" + (value.unmatched_local_amount.map { " · \(SettlementFormat.usd($0))" } ?? "")
            ))
        }
        if let count = value.attributed_count, count > 0 {
            var text = "\(count) 条"
                + (value.attributed_amount.map { " · \(SettlementFormat.usd($0))" } ?? "")
                + unapplied(value)
            if let count = value.context_count, count > 0 {
                text += "，其中按上下文 \(count) 条"
                    + (value.context_amount.map { " · \(SettlementFormat.usd($0))" } ?? "")
            }
            facts.append(SettlementFact(
                label: "推定归属",
                value: text,
                help: "本地没有成功记录但上游已计费的请求：按上游请求 ID 对应失败请求的发起人，或按上下文长度接上同一位使用者的对话"
            ))
        }
        if let count = value.upstream_only_count, count > 0 {
            facts.append(SettlementFact(
                label: "仅在上游（不计入）",
                value: "\(count) 条" + (value.upstream_only_amount.map { " · \(SettlementFormat.usd($0))" } ?? "")
            ))
        }
        if let count = value.own_request_count, count > 0 {
            facts.append(SettlementFact(
                label: "Sub2Ops 检测（不计入）",
                value: "\(count) 条" + (value.own_request_amount.map { " · \(SettlementFormat.usd($0))" } ?? ""),
                help: "Sub2Ops 模型测试自己发出的请求，不属于任何使用者"
            ))
        }
        if let count = value.daily_matched_count, count > 0 {
            facts.append(SettlementFact(label: "按日倍率", value: "\(count) 笔"))
        }
        if let count = value.tool_count, count > 0 {
            facts.append(SettlementFact(
                label: "工具调用",
                value: "\(count) 笔" + (value.tool_amount.map { "，\(SettlementFormat.usd($0))" } ?? "") + "（计入发起人）",
                help: "上游工具调用费已含在上游实扣中，由发起请求的使用者承担"
            ))
        }
        if let refund = value.refund_amount, let amount = decimal(refund), amount > 0 {
            facts.append(SettlementFact(label: "上游退款", value: SettlementFormat.usd(refund)))
        }
        return facts
    }

    nonisolated static func upstreamNotices(_ value: SettlementUpstreamSummary) -> [String] {
        var notices = [upstreamFallback(value)].compactMap { $0 }
        if value.kind == "new_api", value.auth == "api_key", value.basis != "local" {
            notices.append("此来源只取得消耗记录，未含退款")
        }
        return notices
    }

    /// Users with nothing to pay are left out, except where that is a result worth seeing: a pending
    /// share, or usage that upstream charged nothing for.
    nonisolated static func visibleShares(
        _ shares: [SettlementShare],
        upstream: SettlementUpstreamSummary?
    ) -> [SettlementShare] {
        shares.filter { share in
            share.isPending || share.amount_fen != 0 || decimal(share.share) != 0
                || (upstream != nil
                    && ((decimal(share.consumption) ?? 0) > 0 || (decimal(share.attributed_amount) ?? 0) > 0))
        }
    }

    /// 本地 → 上游 → 等效倍率 of one user where upstream amounts weighted the split, else only what
    /// was attributed to them.
    nonisolated static func shareDetail(_ share: SettlementShare, upstream: SettlementUpstreamSummary?) -> String? {
        guard let upstream else { return nil }
        let attributed = share.attributed_amount.flatMap { amount in
            (decimal(amount) ?? 0) > 0 ? "推定归属 \(SettlementFormat.usd(amount))\(unapplied(upstream))" : nil
        }
        guard upstream.basis == "auto", upstreamFallback(upstream) == nil else { return attributed }
        guard share.upstream_amount != nil || share.estimated_amount != nil else { return nil }
        let tool = decimal(share.tool_amount) ?? 0
        var text = "本地 \(SettlementFormat.usd(share.consumption))"
        if let amount = share.upstream_amount {
            text += " · \(upstream.label) \(SettlementFormat.usd(amount))"
            if isPositive(share.tool_count) || tool > 0 {
                text += "（含工具调用"
                    + (isPositive(share.tool_count) ? " \(share.tool_count ?? 0) 笔" : "")
                    + (share.tool_amount.map { " \(SettlementFormat.usd($0))" } ?? "") + "）"
            }
        }
        if let estimated = share.estimated_amount, decimal(estimated) != 0 {
            text += " · 估算 \(SettlementFormat.usd(estimated))"
        }
        if let attributed { text += " · \(attributed)" }
        if let local = decimal(share.consumption), local > 0, !share.isPending {
            // Tool-call fees are part of the upstream amount but not of the token multiplier.
            let weight = (decimal(share.upstream_amount) ?? 0) + (decimal(share.estimated_amount) ?? 0) - tool
            text += " · 等效倍率 \(SettlementFormat.ratio("\(weight / local)"))"
        }
        return text
    }
}

/// Cost of one cycle or expense and who pays how much of it.
struct SettlementAllocationView: View {
    var source: SettlementAllocationSource
    /// Overrides the stored cycle name, which may predate a rename.
    var name: String?
    /// Dimmed while newer figures are being read.
    var updating = false

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            switch source {
            case .cycle(let calculation):
                let upstream = SettlementAllocationText.upstream(of: calculation)
                SettlementAmountHeader(
                    title: name ?? calculation.cycle.name,
                    detail: SettlementFormat.period(calculation.cycle.start, calculation.end),
                    amount: SettlementAllocationText.amount(calculation)
                )
                SettlementFactsView(facts: SettlementAllocationText.usageFacts(calculation))
                let bill = SettlementAllocationText.billFacts(calculation)
                if !bill.isEmpty { SettlementFactsView(facts: bill) }
                if let upstream {
                    SettlementFactsView(facts: SettlementAllocationText.upstreamFacts(upstream))
                    ForEach(SettlementAllocationText.upstreamNotices(upstream), id: \.self) {
                        SettlementNotice($0, tone: .hint)
                    }
                }
                SettlementSharesView(shares: calculation.allocations, upstream: upstream)
            case .expense(let calculation):
                SettlementAmountHeader(
                    title: calculation.expense.name,
                    detail: calculation.expense.incurred_on,
                    amount: SettlementFormat.money(calculation.expense.cost_fen)
                )
                SettlementFactsView(facts: SettlementAllocationText.expenseFacts(calculation))
                SettlementSharesView(shares: calculation.allocations, upstream: nil)
            }
        }
        .opacity(updating ? 0.55 : 1)
    }
}

/// What a detail is about and its amount, with the status of an order under the amount.
struct SettlementAmountHeader: View {
    var title: String
    var detail: String
    var amount: String
    var status: String?

    var body: some View {
        HStack(alignment: .firstTextBaseline, spacing: 12) {
            VStack(alignment: .leading, spacing: 3) {
                Text(verbatim: title).font(DS.fontCardHeading).foregroundStyle(DS.ink)
                Text(verbatim: detail).font(DS.fontCompact).monospacedDigit().foregroundStyle(DS.muted)
            }
            .lineLimit(1)
            Spacer(minLength: 8)
            VStack(alignment: .trailing, spacing: 3) {
                Text(amount).font(DS.fontCardHeading).monospacedDigit().foregroundStyle(DS.ink)
                if let status { SettlementStatusLabel(status) }
            }
        }
    }
}

struct SettlementSharesView: View {
    var shares: [SettlementShare]
    var upstream: SettlementUpstreamSummary?

    var body: some View {
        let rows = SettlementAllocationText.visibleShares(shares, upstream: upstream)
        if !rows.isEmpty {
            VStack(spacing: 0) {
                ForEach(Array(rows.enumerated()), id: \.element.id) { index, share in
                    if index > 0 { Rectangle().fill(DS.hairline).frame(height: 1) }
                    row(share)
                }
            }
            .linearSurface(.flat, radius: DS.insetRadius, background: DS.surfaceSubtle)
        }
    }

    private func row(_ share: SettlementShare) -> some View {
        HStack(alignment: .firstTextBaseline, spacing: 12) {
            VStack(alignment: .leading, spacing: 3) {
                HStack(spacing: 6) {
                    Text(share.user_name ?? "用户 #\(share.user_id)")
                        .font(DS.fontBody)
                        .foregroundStyle(DS.ink)
                    if share.self_covered {
                        Text("自行承担").font(DS.fontPriorityMeta).foregroundStyle(DS.muted)
                    }
                }
                if let detail = SettlementAllocationText.shareDetail(share, upstream: upstream) {
                    Text(detail)
                        .font(DS.fontPriorityMeta)
                        .monospacedDigit()
                        .foregroundStyle(DS.muted)
                        .fixedSize(horizontal: false, vertical: true)
                }
            }
            Spacer(minLength: 8)
            Text(SettlementFormat.sharePercent(share))
                .font(DS.fontCompact)
                .foregroundStyle(DS.muted)
                .frame(width: 64, alignment: .trailing)
            Text(SettlementFormat.shareMoney(share))
                .font(DS.fontBodySemibold)
                .foregroundStyle(DS.ink)
                .frame(width: 104, alignment: .trailing)
        }
        .monospacedDigit()
        .padding(.horizontal, 12)
        .padding(.vertical, 8)
    }
}

/// A stored or live split as the detail dialogs show it, with what happened to its cycle since.
struct SettlementSnapshotView: View {
    var source: SettlementAllocationSource
    var name: String?
    var updating = false
    var drift = false

    var body: some View {
        if drift { SettlementNotice("结算后消费记录发生变化，原订单金额已保留", tone: .warning) }
        SettlementAllocationView(source: source, name: name, updating: updating)
        if case .cycle(let calculation) = source, calculation.cycle.isStartLocked {
            SettlementNotice("付费起点已锁定 · \(SettlementFormat.time(calculation.cycle.start))", tone: .hint)
        }
    }
}

/// 周期明细: live figures of an open cycle, the stored snapshot of a settled one.
struct SettlementCycleDetailSheet: View {
    var cycleId: Int
    var settlement: SettlementStore
    var dismiss: () -> Void
    @State private var calculation: SettlementCalculation?
    @State private var loading = true
    @State private var error = ""

    var body: some View {
        SettlementSheet(title: "周期明细", width: 680, closeLabel: "关闭", onClose: dismiss) {
            if let calculation {
                SettlementSnapshotView(
                    source: .cycle(calculation),
                    name: calculation.display?.settled == false
                        ? settlement.accountName(calculation.cycle.account_id)
                        : nil,
                    updating: loading,
                    drift: calculation.hasDrift
                )
                if calculation.display?.settled != true {
                    ForEach(Self.warnings(calculation), id: \.self) { SettlementNotice($0, tone: .warning) }
                }
            } else {
                SettlementReadState(error: error, loading: loading, retry: { Task { await load() } })
            }
        }
        .task { await load() }
    }

    nonisolated static func warnings(_ calculation: SettlementCalculation) -> [String] {
        calculation.can_settle == false || calculation.coverage_warnings?.isEmpty == false
            ? SettlementSettleGate.reasons(calculation)
            : []
    }

    private func load() async {
        loading = true
        error = ""
        do {
            calculation = try await settlement.api.get(SettlementPath.cycle(cycleId))
        } catch {
            self.error = error.localizedDescription
        }
        loading = false
    }
}
