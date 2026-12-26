import SwiftUI

/// 管理 › 周期: every cycle (`settlement.history`) with search and the 全部周期/进行中/已结算 filter.
/// Row actions open dialogs owned by other blocks: `SettlementCycleDialogs` and `SettlementGroupDialogs`.
/// Web reference: `ManageCyclesTable` in `ManageView.tsx`.
public struct SettlementCyclesView: View {
    @Bindable public var store: AppStore
    public var settlement: SettlementStore
    /// False while the block is hidden behind another tab or page, or the connection is offline.
    public var active: Bool

    /// Shared reads this block shows; the page shell re-reads them while the block is visible.
    public nonisolated static let resources: Set<SettlementStore.Resource> = [.history, .vendors]

    @State private var query = ""
    @State private var filter = "all"

    private static let costWidth: CGFloat = 92
    private static let creditorWidth: CGFloat = 72
    private static let statusWidth: CGFloat = 88
    private static let actionWidth: CGFloat = 176

    public init(store: AppStore, settlement: SettlementStore, active: Bool) {
        self.store = store
        self.settlement = settlement
        self.active = active
    }

    // MARK: - Rules

    enum Action: String, CaseIterable, Sendable {
        case detail
        case manageGroup
        case settleGroup
        case voidGroup
        case edit
        case settle
        case void

        var label: String {
            switch self {
            case .detail: return "明细"
            case .manageGroup: return "整组管理"
            case .settleGroup: return "整组结算"
            case .voidGroup: return "整组作废"
            case .edit: return "修改"
            case .settle: return "结算"
            case .void: return "作废"
            }
        }
    }

    /// A member of an account group is managed, settled and voided with its whole group.
    nonisolated static func actions(for cycle: SettlementCycle, archivedVendorIds: Set<Int>) -> [Action] {
        guard cycle.vendor_period_id != nil else {
            switch cycle.status {
            case "open": return [.detail, .edit, .settle]
            case "settled": return [.detail, .void]
            default: return [.detail]
            }
        }
        var actions: [Action] = [.detail]
        if let vendorId = cycle.vendor_id, !archivedVendorIds.contains(vendorId) {
            actions.append(.manageGroup)
        }
        if cycle.status == "open" { actions.append(.settleGroup) }
        if cycle.status == "settled", cycle.vendor_period_version != nil { actions.append(.voidGroup) }
        return actions
    }

    nonisolated static func filtered(_ cycles: [SettlementCycle], query: String, filter: String) -> [SettlementCycle] {
        cycles.filter { cycle in
            (filter == "all" || cycle.status == filter)
                && SettlementManageToolbar.matches(
                    "\(cycle.name) \(cycle.vendor_period_name ?? "") \(cycle.creditor_name ?? "") \(cycle.id)",
                    query: query
                )
        }
    }

    /// The cycles settled together with this one: all open members of its account group period.
    nonisolated static func settleIds(for cycle: SettlementCycle, in cycles: [SettlementCycle]) -> [Int] {
        guard let periodId = cycle.vendor_period_id else { return [cycle.id] }
        let members = cycles.filter { $0.vendor_period_id == periodId && $0.status == "open" }.map(\.id)
        return Set(members + [cycle.id]).sorted()
    }

    /// The group list is read separately and may already carry a newer version of the period.
    nonisolated static func periodVersion(for cycle: SettlementCycle, vendors: [SettlementVendor]) -> Int? {
        vendors.lazy.flatMap(\.periods).first { $0.id == cycle.vendor_period_id }?.version
            ?? cycle.vendor_period_version
    }

    /// `[组名 · ]开始 — 结束`; each timestamp stays on one line when the text wraps.
    nonisolated static func periodText(_ cycle: SettlementCycle) -> String {
        let start = SettlementFormat.time(cycle.start).replacingOccurrences(of: " ", with: "\u{A0}")
        let end = SettlementFormat.time(cycle.end).replacingOccurrences(of: " ", with: "\u{A0}")
        let period = "\(start)\u{A0}— \(end)"
        return cycle.vendor_period_name.map { "\($0) · \(period)" } ?? period
    }

    // MARK: - Body

    public var body: some View {
        SettlementResourceView(settlement: settlement, resources: Self.resources, active: active) {
            let cycles = settlement.history?.cycles ?? []
            let rows = Self.filtered(cycles, query: query, filter: filter)
            let archived = Set(settlement.vendors.filter { $0.archived_at != nil }.map(\.id))
            VStack(alignment: .leading, spacing: 12) {
                SettlementManageToolbar(
                    query: $query,
                    prompt: "搜索周期或账号",
                    filter: $filter,
                    filters: [("all", "全部周期"), ("open", "进行中"), ("settled", "已结算")],
                    summary: "\(rows.count) 个周期"
                )
                SettlementManageList(items: rows, emptyText: "暂无周期") {
                    header
                } row: { cycle in
                    row(cycle, actions: Self.actions(for: cycle, archivedVendorIds: archived))
                }
            }
        }
    }

    private var header: some View {
        HStack(spacing: 12) {
            Text("账号 / 周期").frame(maxWidth: .infinity, alignment: .leading)
            Text("成本").frame(width: Self.costWidth, alignment: .trailing)
            Text("垫付人").frame(width: Self.creditorWidth, alignment: .leading)
            Text("状态").frame(width: Self.statusWidth, alignment: .leading)
            Text("操作").frame(width: Self.actionWidth, alignment: .leading)
        }
    }

    private func row(_ cycle: SettlementCycle, actions: [Action]) -> some View {
        HStack(alignment: .center, spacing: 12) {
            VStack(alignment: .leading, spacing: 3) {
                Text(verbatim: cycle.name)
                    .font(DS.fontBodySemibold)
                    .foregroundStyle(DS.ink)
                    .lineLimit(1)
                    .help(cycle.name)
                Text(verbatim: Self.periodText(cycle))
                    .font(DS.fontPriorityMeta)
                    .monospacedDigit()
                    .foregroundStyle(DS.muted)
                    .fixedSize(horizontal: false, vertical: true)
            }
            .frame(maxWidth: .infinity, alignment: .leading)

            VStack(alignment: .trailing, spacing: 2) {
                if cycle.cost_kind == "estimated" {
                    Text("历史待确认成本")
                        .font(DS.fontPriorityMeta)
                        .foregroundStyle(DS.warn)
                }
                Text(cycle.allocation_pending == true ? "待账单拆分" : SettlementFormat.money(cycle.cost_fen))
                    .font(DS.fontBodyMedium)
                    .monospacedDigit()
                    .foregroundStyle(DS.ink)
            }
            .frame(width: Self.costWidth, alignment: .trailing)

            Text(verbatim: cycle.creditor_name ?? SettlementFormat.placeholder)
                .font(DS.fontCompact)
                .foregroundStyle(DS.ink)
                .lineLimit(2)
                .frame(width: Self.creditorWidth, alignment: .leading)

            VStack(alignment: .leading, spacing: 2) {
                SettlementStatusLabel(cycle.status)
                if cycle.status == "open", !cycle.isStartConfirmed {
                    note("起点未确认", tone: DS.warn)
                }
                if cycle.isStartLocked {
                    note("起点已锁定", tone: DS.muted)
                }
                if cycle.hasDrift {
                    note("消费记录有差异", tone: DS.warn)
                }
            }
            .frame(width: Self.statusWidth, alignment: .leading)

            HStack(spacing: 2) {
                ForEach(actions, id: \.self) { action in
                    Button(action.label) { perform(action, on: cycle) }
                        .buttonStyle(LinearButtonStyle(variant: Self.variant(action), compact: true))
                        .disabled(!active)
                }
            }
            .frame(width: Self.actionWidth, alignment: .leading)
        }
    }

    private func note(_ text: String, tone: Color) -> some View {
        Text(text).font(DS.fontPriorityMeta).foregroundStyle(tone)
    }

    private static func variant(_ action: Action) -> LinearButtonStyle.Variant {
        switch action {
        case .settle, .settleGroup: return .selectedGhost
        case .void, .voidGroup: return .danger
        case .detail, .manageGroup, .edit: return .ghost
        }
    }

    private func perform(_ action: Action, on cycle: SettlementCycle) {
        switch action {
        case .detail:
            SettlementCycleDialogs.presentDetail(cycleId: cycle.id, store: store, settlement: settlement)
        case .edit:
            SettlementCycleDialogs.presentCycleForm(
                accountId: cycle.account_id,
                cycle: cycle,
                store: store,
                settlement: settlement
            )
        case .settle, .settleGroup:
            SettlementCycleDialogs.presentSettle(
                cycleIds: Self.settleIds(for: cycle, in: settlement.history?.cycles ?? []),
                store: store,
                settlement: settlement
            )
        case .void:
            SettlementCycleDialogs.presentVoid(cycle: cycle, store: store, settlement: settlement)
        case .manageGroup:
            SettlementGroupDialogs.presentManager(
                vendorId: cycle.vendor_id,
                action: .manage,
                store: store,
                settlement: settlement
            )
        case .voidGroup:
            guard let periodId = cycle.vendor_period_id,
                  let version = Self.periodVersion(for: cycle, vendors: settlement.vendors)
            else { return }
            SettlementGroupDialogs.presentVoid(
                periodId: periodId,
                version: version,
                store: store,
                settlement: settlement
            )
        }
    }
}
