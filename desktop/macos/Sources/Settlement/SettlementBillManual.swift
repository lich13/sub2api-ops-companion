import SwiftUI

/// 人工补计: where a period's bill comes from, the rate per account for local requests the bill
/// does not cover, and the ambiguous requests to include.
struct SettlementManualBilling: Equatable {
    static let upstream = "upstream"
    static let localOnly = "local_only"

    private(set) var source: String
    /// Entered text per account id; blank means 不补计.
    private(set) var rates: [Int: String]
    private(set) var selected: Set<Int>
    /// Accounts the saved basis bills manually, needed while the ambiguous rows are not loaded.
    private let savedAccounts: Set<Int>

    init(_ basis: SettlementManualBasis? = nil) {
        source = basis?.source ?? Self.upstream
        rates = Dictionary(basis?.rates.map { ($0.account_id, $0.rate) } ?? [], uniquingKeysWith: { _, last in last })
        selected = Set(basis?.ambiguous_usage_ids ?? [])
        savedAccounts = Set(basis?.rates.map(\.account_id) ?? [])
    }

    func rate(_ accountId: Int) -> String {
        (rates[accountId] ?? "").trimmingCharacters(in: .whitespacesAndNewlines)
    }

    private var activeRates: [SettlementManualBasis.Rate] {
        rates.keys.sorted().compactMap { id in
            let value = rate(id)
            return value.isEmpty ? nil : SettlementManualBasis.Rate(account_id: id, rate: value)
        }
    }

    var isValid: Bool { activeRates.allSatisfy { SettlementFormat.isRate($0.rate) } }

    /// The `manual_basis` field in a fixed order, so equal choices compare equal.
    /// Nil when the bill alone decides: upstream source and no account with a rate.
    var basis: SettlementManualBasis? {
        let rates = activeRates
        guard source == Self.localOnly || !rates.isEmpty else { return nil }
        return SettlementManualBasis(source: source, rates: rates, ambiguous_usage_ids: selected.sorted())
    }

    mutating func setSource(_ next: String) {
        source = next
        selected = []
    }

    /// Clearing a rate also drops that account's ambiguous requests, which can only be included with a rate.
    mutating func setRate(_ accountId: Int, _ value: String, ambiguous: [SettlementLocalUnmatched]) {
        rates[accountId] = value
        guard rate(accountId).isEmpty else { return }
        if !ambiguous.isEmpty {
            selected.subtract(ambiguous.filter { $0.account_id == accountId }.map(\.usage_id))
        } else if savedAccounts.contains(accountId) {
            selected = []
        }
    }

    mutating func toggle(_ usageId: Int) {
        if selected.remove(usageId) == nil { selected.insert(usageId) }
    }

    mutating func selectAll(_ ambiguous: [SettlementLocalUnmatched]) {
        selected.formUnion(selectable(ambiguous))
    }

    mutating func clearSelection() { selected = [] }

    func selectable(_ ambiguous: [SettlementLocalUnmatched]) -> [Int] {
        ambiguous.filter { !rate($0.account_id).isEmpty }.map(\.usage_id)
    }
}

struct SettlementManualBillingEditor: View {
    var model: SettlementGroupBillModel
    var disabled: Bool

    var body: some View {
        let manual = model.manual
        VStack(alignment: .leading, spacing: 12) {
            SettlementCycleField("账单来源") {
                LinearSelect(
                    label: Self.sourceLabel(manual.source),
                    accessibilityTitle: "账单来源",
                    expandWidth: true,
                    disabled: disabled,
                    entries: [SettlementManualBilling.upstream, SettlementManualBilling.localOnly].map { source in
                        LinearMenuEntry(id: source, title: Self.sourceLabel(source), checked: source == manual.source) {
                            model.setManualSource(source)
                        }
                    }
                )
            }
            SettlementCycleField("补计倍率") {
                VStack(alignment: .leading, spacing: 8) {
                    ForEach(model.cycles) { cycle in
                        rateRow(cycle)
                    }
                }
            }
            if !manual.isValid {
                SettlementCycleNotice("倍率须为非负数，最多六位小数", tone: .error)
            }
            if !model.ambiguous.isEmpty {
                ambiguousRows
            }
        }
    }

    private static func sourceLabel(_ source: String) -> String {
        switch source {
        case SettlementManualBilling.upstream: return "使用上游账单"
        case SettlementManualBilling.localOnly: return "仅用本地记录"
        default: return source
        }
    }

    private func rateRow(_ cycle: SettlementCycle) -> some View {
        let accountId = cycle.account_id
        let summary = model.preview?.manual_summary?.accounts.first { $0.account_id == accountId }
        return VStack(alignment: .leading, spacing: 4) {
            HStack(spacing: 10) {
                Text(cycle.name)
                    .font(DS.fontBody)
                    .foregroundStyle(DS.ink)
                    .lineLimit(1)
                    .help(cycle.name)
                Spacer(minLength: 8)
                TrimmedEntryField(
                    value: model.manual.rate(accountId),
                    prompt: "不补计",
                    font: DS.fontBody,
                    height: DS.controlHeightCompact,
                    disabled: disabled
                ) { model.setManualRate(accountId, $0) }
                    .frame(width: 140)
                    .accessibilityLabel("\(cycle.name) 补计倍率")
            }
            if let summary {
                Text(
                    "\(summary.request_count) 条 · 原始消费 \(SettlementFormat.consumption(summary.local_amount))"
                        + " · 补计 \(SettlementFormat.billedMoney(summary.amount)) · 排除 \(summary.excluded_count) 条"
                )
                .font(DS.fontCompact)
                .monospacedDigit()
                .foregroundStyle(DS.muted)
            }
        }
    }

    @ViewBuilder
    private var ambiguousRows: some View {
        let manual = model.manual
        let selectable = manual.selectable(model.ambiguous)
        VStack(alignment: .leading, spacing: 8) {
            SettlementDisclosureHeader(
                title: "歧义请求 · \(model.ambiguous.count) 条",
                expanded: model.ambiguousExpanded
            ) { model.ambiguousExpanded.toggle() }
            if model.ambiguousExpanded {
                HStack(spacing: 6) {
                    Text("勾选需纳入补计的请求").font(DS.fontCompact).foregroundStyle(DS.muted)
                    Spacer()
                    Button("全选") { model.selectAllAmbiguous() }
                        .buttonStyle(LinearButtonStyle(variant: .ghost, compact: true))
                        .disabled(disabled || selectable.isEmpty || manual.selected.isSuperset(of: selectable))
                    Button("清空") { model.clearAmbiguous() }
                        .buttonStyle(LinearButtonStyle(variant: .ghost, compact: true))
                        .disabled(disabled || manual.selected.isEmpty)
                }
                ForEach(model.ambiguous.prefix(model.ambiguousLimit)) { row in
                    HStack(alignment: .top, spacing: 8) {
                        LinearCheckbox(
                            isChecked: manual.selected.contains(row.usage_id),
                            accessibilityTitle: "补计请求 \(row.usage_id)",
                            disabled: disabled || manual.rate(row.account_id).isEmpty
                        ) { model.toggleAmbiguous(row.usage_id) }
                        VStack(alignment: .leading, spacing: 2) {
                            Text(model.cycles.first { $0.account_id == row.account_id }?.name ?? "账号 #\(row.account_id)")
                                .font(DS.fontCompactMedium)
                                .foregroundStyle(DS.ink)
                            Text("\(SettlementFormat.time(row.created_at)) · \(row.model.isEmpty ? "模型未记录" : row.model)")
                            Text("原始消费 \(SettlementFormat.consumption(row.local_amount)) · 匹配歧义")
                        }
                        .font(DS.fontCompact)
                        .monospacedDigit()
                        .foregroundStyle(DS.muted)
                    }
                }
                if model.ambiguousLimit < model.ambiguous.count {
                    Button("显示更多") { model.ambiguousLimit += SettlementGroupBillModel.ambiguousPage }
                        .buttonStyle(LinearButtonStyle(variant: .ghost, compact: true))
                }
            }
        }
    }
}
