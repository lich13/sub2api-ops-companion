import SwiftUI

/// Texts of an allocation, matching `Allocation`, `UpstreamFacts` and `AllocationRows` in the web client's `ui.tsx`.
enum SettlementAllocationText {
    struct Fact: Equatable, Identifiable, Sendable {
        var label: String
        var value: String
        var warning = false
        var help: String?

        var id: String { label }
    }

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

    nonisolated static func usageFacts(_ calculation: SettlementCalculation) -> [Fact] {
        [
            Fact(label: "周期总消费", value: SettlementFormat.consumption(calculation.total_consumption)),
            Fact(label: "调用", value: calculation.record_count.formatted(.number.locale(Locale(identifier: "en_US")))),
            Fact(
                label: calculation.display?.settled == true ? "结算倍率" : "预估倍率",
                value: calculation.display?.cost_multiplier.map { "\($0)×" } ?? SettlementFormat.placeholder,
                help: "本次计费（元）÷ 周期原始总消费"
            ),
        ]
    }

    /// The bill frozen into the calculation. Members of a group share one bill, shown in the group panel instead.
    nonisolated static func billFacts(_ calculation: SettlementCalculation) -> [Fact] {
        guard let bill = calculation.bill, calculation.vendor_period == nil else { return [] }
        let matchedOnly = bill.allocation_mode == "matched_only"
        var facts = [Fact(label: "计费依据", value: matchedOnly ? "精准匹配" : "上游扣费分摊")]
        if let file = bill.file_name, !file.isEmpty { facts.append(Fact(label: "账单文件", value: file)) }
        facts.append(Fact(
            label: "上游总扣费",
            value: bill.manual_summary?.source == SettlementManualBilling.localOnly
                ? "未提供"
                : SettlementFormat.money(bill.upstream_total_fen ?? calculation.cycle.cost_fen)
        ))
        if let manual = bill.manual_summary {
            facts.append(Fact(label: "手动补计", value: SettlementFormat.billedMoney(manual.amount)))
        }
        facts.append(Fact(label: "本次计费", value: amount(calculation)))
        if let count = bill.matched_count { facts.append(Fact(label: "已匹配", value: "\(count) 条")) }
        if let count = bill.unmatched_count {
            facts.append(Fact(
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

    nonisolated static func upstreamFacts(_ value: SettlementUpstreamSummary) -> [Fact] {
        let local = value.basis == "local"
        var facts = [Fact(
            label: "分摊依据",
            value: local
                ? "本地消费比例（已手动切换）"
                : (upstreamFallback(value) == nil ? value.label : "本地消费比例")
        )]
        if !local, let status = value.status {
            facts.append(Fact(
                label: "上游状态",
                value: SettlementFormat.upstreamStatusLabel(status),
                warning: status != "ok" && status != "partial"
            ))
        }
        if let until = value.covered_until {
            facts.append(Fact(label: "上游覆盖至", value: SettlementFormat.time(until)))
        }
        if let ratio = value.ratio {
            facts.append(Fact(
                label: "上游平均倍率",
                value: SettlementFormat.ratio(ratio),
                help: "已匹配上游金额 ÷ 对应本地原始消费"
            ))
        }
        if let count = value.matched_count {
            facts.append(Fact(
                label: "已匹配",
                value: "\(count) 条"
                    + (value.matched_local_amount.map { " · 本地 \(SettlementFormat.usd($0))" } ?? "")
                    + (value.matched_upstream_amount.map { " → \(value.label) \(SettlementFormat.usd($0))" } ?? "")
            ))
        }
        if let count = value.unmatched_local_count, count > 0 {
            facts.append(Fact(
                label: "未匹配本地（按平均倍率估算）",
                value: "\(count) 条" + (value.unmatched_local_amount.map { " · \(SettlementFormat.usd($0))" } ?? "")
            ))
        }
        if let count = value.upstream_only_count, count > 0 {
            facts.append(Fact(
                label: "仅在上游（不计入）",
                value: "\(count) 条" + (value.upstream_only_amount.map { " · \(SettlementFormat.usd($0))" } ?? "")
            ))
        }
        if let count = value.daily_matched_count, count > 0 {
            facts.append(Fact(label: "按日倍率", value: "\(count) 笔"))
        }
        if let count = value.tool_count, count > 0 {
            facts.append(Fact(
                label: "工具调用",
                value: "\(count) 笔" + (value.tool_amount.map { "，\(SettlementFormat.usd($0))" } ?? "") + "（计入发起人）",
                help: "上游工具调用费已含在上游实扣中，由发起请求的使用者承担"
            ))
        }
        if let refund = value.refund_amount, let amount = decimal(refund), amount > 0 {
            facts.append(Fact(label: "上游退款", value: SettlementFormat.usd(refund)))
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
                || (upstream != nil && (decimal(share.consumption) ?? 0) > 0)
        }
    }

    /// 本地 → 上游 → 等效倍率 of one user, only where upstream amounts weighted the split.
    nonisolated static func shareDetail(_ share: SettlementShare, upstream: SettlementUpstreamSummary?) -> String? {
        guard let upstream, upstream.basis == "auto", upstreamFallback(upstream) == nil,
              share.upstream_amount != nil || share.estimated_amount != nil
        else { return nil }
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
        if let local = decimal(share.consumption), local > 0, !share.isPending {
            // Tool-call fees are part of the upstream amount but not of the token multiplier.
            let weight = (decimal(share.upstream_amount) ?? 0) + (decimal(share.estimated_amount) ?? 0) - tool
            text += " · 等效倍率 \(SettlementFormat.ratio("\(weight / local)"))"
        }
        return text
    }
}

struct SettlementFactsView: View {
    var facts: [SettlementAllocationText.Fact]

    var body: some View {
        FlowLayout(horizontalSpacing: 16, verticalSpacing: 6) {
            ForEach(facts) { fact in
                HStack(spacing: 5) {
                    Text(fact.label).foregroundStyle(DS.muted)
                    Text(fact.value)
                        .fontWeight(.medium)
                        .monospacedDigit()
                        .foregroundStyle(fact.warning ? DS.warn : DS.ink)
                }
                .font(DS.fontCompact)
                .lineLimit(1)
                .help(fact.help ?? "")
            }
        }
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
                header(
                    title: name ?? calculation.cycle.name,
                    period: "\(SettlementFormat.time(calculation.cycle.start)) — \(SettlementFormat.time(calculation.end))",
                    amount: SettlementAllocationText.amount(calculation)
                )
                SettlementFactsView(facts: SettlementAllocationText.usageFacts(calculation))
                let bill = SettlementAllocationText.billFacts(calculation)
                if !bill.isEmpty { SettlementFactsView(facts: bill) }
                if let upstream {
                    SettlementFactsView(facts: SettlementAllocationText.upstreamFacts(upstream))
                    ForEach(SettlementAllocationText.upstreamNotices(upstream), id: \.self) {
                        SettlementCycleNotice($0, tone: .hint)
                    }
                }
                SettlementSharesView(shares: calculation.allocations, upstream: upstream)
            case .expense(let calculation):
                header(
                    title: calculation.expense.name,
                    period: calculation.expense.incurred_on,
                    amount: SettlementFormat.money(calculation.expense.cost_fen)
                )
                SettlementSharesView(shares: calculation.allocations, upstream: nil)
            }
        }
        .opacity(updating ? 0.55 : 1)
    }

    private func header(title: String, period: String, amount: String) -> some View {
        HStack(alignment: .firstTextBaseline, spacing: 12) {
            VStack(alignment: .leading, spacing: 3) {
                Text(title).font(DS.fontCardHeading).foregroundStyle(DS.ink)
                Text(period).font(DS.fontCompact).monospacedDigit().foregroundStyle(DS.muted)
            }
            .lineLimit(1)
            Spacer(minLength: 8)
            Text(amount).font(DS.fontCardHeading).monospacedDigit().foregroundStyle(DS.ink)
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

/// 周期明细: live figures of an open cycle, the stored snapshot of a settled one.
struct SettlementCycleDetailSheet: View {
    @Bindable var store: AppStore
    var cycleId: Int
    var settlement: SettlementStore
    var dismiss: () -> Void
    @State private var calculation: SettlementCalculation?
    @State private var loading = true
    @State private var error = ""

    var body: some View {
        SettlementCycleSheet(title: "周期明细", width: 680, onClose: dismiss) {
            if let calculation {
                if calculation.hasDrift {
                    SettlementCycleNotice("结算后消费记录发生变化，原订单金额已保留", tone: .warning)
                }
                SettlementAllocationView(
                    source: .cycle(calculation),
                    name: calculation.display?.settled == false
                        ? settlement.accountName(calculation.cycle.account_id)
                        : nil,
                    updating: loading
                )
                if calculation.display?.settled != true {
                    ForEach(Self.warnings(calculation), id: \.self) { SettlementCycleNotice($0, tone: .warning) }
                }
                if calculation.cycle.isStartLocked {
                    Text("付费起点已锁定 · \(SettlementFormat.time(calculation.cycle.start))")
                        .font(DS.fontCompact)
                        .monospacedDigit()
                        .foregroundStyle(DS.muted)
                }
            } else if loading {
                LinearEmptyState(icon: "doc.text.magnifyingglass", message: "正在读取…")
            } else {
                LinearEmptyState(
                    icon: "exclamationmark.triangle",
                    message: error,
                    retryLabel: "重试",
                    onRetry: { Task { await load() } }
                )
            }
        } footer: {
            Spacer()
            Button("关闭", action: dismiss)
                .buttonStyle(LinearButtonStyle(variant: .secondary))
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

/// 作废: reopens a settled cycle. The server refuses once any of its orders was reported or paid.
struct SettlementCycleVoidSheet: View {
    @Bindable var store: AppStore
    var cycle: SettlementCycle
    var settlement: SettlementStore
    var dismiss: () -> Void
    @State private var busy = false
    @State private var error = ""
    /// After a conflict the shown settlement is no longer the current one.
    @State private var outdated = false

    var body: some View {
        SettlementCycleSheet(title: "作废", subtitle: cycle.name, width: 460, busy: busy, onClose: dismiss) {
            Text("作废「\(cycle.name)」本次结算，并恢复为待重算周期")
                .font(DS.fontBody)
                .foregroundStyle(DS.ink)
                .fixedSize(horizontal: false, vertical: true)
            SettlementFactsView(facts: [
                .init(label: "周期", value: "\(SettlementFormat.time(cycle.start)) — \(SettlementFormat.time(cycle.end))"),
                .init(label: "成本", value: SettlementFormat.money(cycle.billable_cost_fen ?? cycle.cost_fen)),
            ])
            if !error.isEmpty { SettlementCycleNotice(error, tone: .error) }
        } footer: {
            Spacer()
            Button("取消", action: dismiss)
                .buttonStyle(LinearButtonStyle(variant: .secondary))
                .disabled(busy)
            Button(busy ? "处理中…" : "作废") { Task { await submit() } }
                .buttonStyle(LinearButtonStyle(variant: .solidDanger))
                .disabled(busy || outdated || !store.state.online)
        }
    }

    private func submit() async {
        guard !busy, let settlementId = cycle.settlement_id else { return }
        busy = true
        error = ""
        defer { busy = false }
        do {
            try await settlement.mutateVoid(
                .post,
                SettlementPath.settlementVoid(settlementId),
                body: .object([:]),
                refreshing: settlement.ledgerResources
            )
            store.showToast("已作废")
            dismiss()
        } catch {
            self.error = error.localizedDescription
            if SettlementStore.isConflict(error) {
                outdated = true
                self.error += "（数据已更新，请关闭后重新核对）"
            }
        }
    }
}
