import SwiftUI

/// 账号成本 › 账号费用: account groups (`SettlementAccountGroupsView`) above the table of accounts
/// outside groups. Search, the 全部账号/进行中/待配置/免费资源 filter and 批量结算 act on both.
/// Web reference: the `tab === "accounts"` branch of `main.tsx`, `AccountsView.tsx`, `VendorGroups.tsx`.
public struct SettlementAccountCostsView: View {
    @Bindable public var store: AppStore
    public var settlement: SettlementStore
    /// False while the block is hidden behind another tab or page, or the connection is offline.
    public var active: Bool

    @State private var query = ""
    @State private var filter = SettlementAccountCosts.Filter.all
    /// Cycle ids ticked for 批量结算. Only those still settleable count.
    @State private var ticked: Set<Int> = []

    /// Shared reads this block shows; the page shell re-reads them while the block is visible.
    public nonisolated static let resources: Set<SettlementStore.Resource> = [.overview, .vendors, .accountState]

    /// Every column fits the default main window without scrolling.
    private let nameWidth: CGFloat = 204
    private let actionWidth: CGFloat = 244

    public init(store: AppStore, settlement: SettlementStore, active: Bool) {
        self.store = store
        self.settlement = settlement
        self.active = active
    }

    public var body: some View {
        SettlementResourceView(settlement: settlement, resources: Self.resources, active: active) {
            let accounts = SettlementAccountCosts.accounts(
                overview: settlement.overview,
                state: settlement.accountState
            )
            let allGroups = SettlementGroupRules.items(vendors: settlement.vendors, accounts: accounts)
            let allRows = SettlementAccountCosts.rows(accounts, query: "", filter: .all)
            let groups = isFiltered ? SettlementGroupRules.items(
                vendors: settlement.vendors, accounts: accounts, query: query, filter: filter
            ) : allGroups
            let rows = isFiltered ? SettlementAccountCosts.rows(allRows, query: query, filter: filter) : allRows
            let selectable = Set(SettlementAccountCosts.selectable(groups: groups, rows: rows))
            // Hidden by the search or the filter, a ticked item stays ticked.
            let selected = SettlementAccountCosts.selection(ticked, groups: allGroups, rows: allRows)
            VStack(alignment: .leading, spacing: 12) {
                ForEach(alerts, id: \.self) { SettlementNotice($0, tone: .error) }
                toolbar(selected: selected, selectable: selectable)
                if !groups.isEmpty {
                    SettlementAccountGroupsView(
                        store: store,
                        settlement: settlement,
                        active: active,
                        items: groups,
                        accounts: accounts,
                        selected: selected,
                        onToggle: toggle
                    )
                }
                if rows.isEmpty {
                    // Groups that match the search leave nothing to explain.
                    if groups.isEmpty || !isFiltered { emptyTable }
                } else {
                    table(rows, selected: selected, selectable: selectable)
                        .linearSurface(.flat, radius: DS.cardRadius, background: DS.surface)
                }
            }
        }
    }

    private var alerts: [String] {
        SettlementAccountCosts.alerts(overview: settlement.overview, state: settlement.accountState)
    }

    private var isFiltered: Bool {
        filter != .all || !query.trimmingCharacters(in: .whitespaces).isEmpty
    }

    private var emptyTable: some View {
        LinearEmptyState(
            icon: "tray",
            message: SettlementAccountCosts.emptyMessage(
                filtered: isFiltered,
                hasGroups: settlement.vendors.contains { $0.archived_at == nil }
            )
        )
        .linearSurface(.flat, radius: DS.cardRadius, background: DS.surface)
    }

    // MARK: - Toolbar and selection

    private func toolbar(selected: Set<Int>, selectable: Set<Int>) -> some View {
        SettlementToolbar(
            query: $query,
            prompt: "搜索账号或账号组",
            filter: Binding(get: { filter.rawValue }, set: { filter = .init(rawValue: $0) ?? .all }),
            filters: SettlementAccountCosts.Filter.allCases.map { ($0.rawValue, $0.label) }
        ) {
            if !selectable.isSubset(of: selected) {
                Button("全选") { ticked = selected.union(selectable) }
                    .buttonStyle(LinearButtonStyle(variant: .ghost, compact: true))
            }
            if !selected.isEmpty {
                Button("清空") { ticked = [] }
                    .buttonStyle(LinearButtonStyle(variant: .ghost, compact: true))
                Button("批量结算 (\(selected.count))") {
                    SettlementCycleDialogs.presentSettle(
                        cycleIds: selected.sorted(), store: store, settlement: settlement
                    )
                }
                .buttonStyle(LinearButtonStyle(variant: .primary, compact: true))
                .disabled(!active)
            }
            Button("新建账号组") {
                SettlementGroupDialogs.presentManager(
                    vendorId: nil, action: .create, store: store, settlement: settlement
                )
            }
            .buttonStyle(LinearButtonStyle(variant: .secondary, compact: true))
            .disabled(!active)
        }
    }

    /// Ticks or unticks the cycles of one account or of a whole group.
    private func toggle(_ cycleIds: [Int]) {
        if ticked.isDisjoint(with: cycleIds) { ticked.formUnion(cycleIds) } else { ticked.subtract(cycleIds) }
    }

    // MARK: - Table

    private func table(_ accounts: [SettlementAccount], selected: Set<Int>, selectable: Set<Int>) -> some View {
        // The columns are separate stacks, so each row takes its height from the same value.
        let rows = accounts.map { account in
            SettlementAccountRow(
                account: account,
                height: SettlementAccountCosts.rowHeight(account),
                selected: account.cycle.map { selected.contains($0.id) } ?? false
            )
        }
        let syncError = settlement.overview?.sync_error
        return GeometryReader { proxy in
            let columns = SettlementAccountColumns(available: proxy.size.width - nameWidth - actionWidth - 2)
            HStack(alignment: .top, spacing: 0) {
                column(rows, width: nameWidth, leading: SettlementLayout.rowInset) {
                    nameHeader(selected: selected, selectable: selectable)
                } cell: { row in
                    SettlementAccountNameCell(row: row) { toggle([$0]) }.equatable()
                }
                Rectangle().fill(DS.line).frame(width: 1)
                ScrollView(.horizontal, showsIndicators: false) {
                    column(rows, width: columns.total) {
                        middleHeader(columns)
                    } cell: { row in
                        SettlementAccountFigureCells(row: row, syncError: syncError, columns: columns).equatable()
                    }
                }
                .focusEffectDisabled()
                Rectangle().fill(DS.line).frame(width: 1)
                column(rows, width: actionWidth, trailing: SettlementLayout.rowInset) {
                    header("操作", width: 60)
                        .padding(.leading, SettlementLayout.actionTitleInset)
                } cell: { row in
                    SettlementAccountActionCell(row: row, active: active, store: store, settlement: settlement)
                        .equatable()
                }
            }
        }
        .frame(height: DS.tableHeaderHeight + rows.reduce(0) { $0 + 1 + $1.height })
    }

    private func column<Header: View, Cell: View>(
        _ rows: [SettlementAccountRow],
        width: CGFloat,
        leading: CGFloat = SettlementAccountColumns.inset,
        trailing: CGFloat = SettlementAccountColumns.inset,
        @ViewBuilder header: () -> Header,
        cell: @escaping (SettlementAccountRow) -> Cell
    ) -> some View {
        let insets = EdgeInsets(top: 0, leading: leading, bottom: 0, trailing: trailing)
        return VStack(spacing: 0) {
            header()
                .padding(insets)
                .frame(width: width, height: DS.tableHeaderHeight, alignment: .leading)
                .background(DS.surfaceSubtle)
            ForEach(rows) { row in
                Rectangle().fill(DS.hairline).frame(height: 1)
                cell(row)
                    .padding(insets)
                    .frame(width: width, height: row.height, alignment: .leading)
                    .background(row.selected ? DS.accentBg : DS.surface)
            }
        }
        .frame(width: width)
    }

    private func header(_ title: String, width: CGFloat, alignment: Alignment = .leading) -> some View {
        Text(title)
            .font(DS.fontTableHeader)
            .foregroundStyle(DS.muted)
            .frame(width: width, alignment: alignment)
    }

    private func nameHeader(selected: Set<Int>, selectable: Set<Int>) -> some View {
        let allTicked = !selectable.isEmpty && selectable.isSubset(of: selected)
        return HStack(spacing: 8) {
            LinearCheckbox(
                isChecked: allTicked,
                accessibilityTitle: "全选当前可结算项",
                disabled: selectable.isEmpty
            ) {
                ticked = allTicked ? selected.subtracting(selectable) : selected.union(selectable)
            }
            .frame(width: 18, alignment: .leading)
            header("账号 / 周期", width: nameWidth - 50)
        }
    }

    private func middleHeader(_ columns: SettlementAccountColumns) -> some View {
        HStack(spacing: SettlementLayout.columnSpacing) {
            header("成本", width: columns.cost, alignment: .trailing)
            header("垫付人", width: columns.creditor)
            header("我的分摊", width: columns.own, alignment: .trailing)
            header("周期消费", width: columns.consumption, alignment: .trailing)
            header("上游", width: columns.upstream)
            header("状态", width: columns.status)
        }
    }
}

/// One account of the table, with what its three cells share.
struct SettlementAccountRow: Equatable, Identifiable, Sendable {
    let account: SettlementAccount
    let height: CGFloat
    let selected: Bool

    var id: Int { account.id }
}

/// Widths of the figure columns. Spare width goes to them, so the table never ends in a gap.
struct SettlementAccountColumns: Equatable, Sendable {
    /// Cell edge next to a column line.
    static let inset: CGFloat = 10
    /// 成本 / 垫付人 / 我的分摊 / 周期消费 / 上游 / 状态.
    private static let base: [CGFloat] = [82, 60, 100, 76, 112, 96]

    let total: CGFloat
    private let widths: [CGFloat]

    init(available: CGFloat) {
        let content = Self.base.reduce(0, +)
        let edges = Self.inset * 2 + SettlementLayout.columnSpacing * CGFloat(Self.base.count - 1)
        total = max(content + edges, available)
        let spare = total - edges - content
        widths = Self.base.map { $0 + (spare * $0 / content).rounded(.down) }
    }

    var cost: CGFloat { widths[0] }
    var creditor: CGFloat { widths[1] }
    var own: CGFloat { widths[2] }
    var consumption: CGFloat { widths[3] }
    var upstream: CGFloat { widths[4] }
    var status: CGFloat { widths[5] }
}

// The cells compare only what they show, so a read or a tick redraws the rows it changed.

private struct SettlementAccountNameCell: View, Equatable {
    let row: SettlementAccountRow
    let toggle: (Int) -> Void

    nonisolated static func == (a: Self, b: Self) -> Bool { a.row == b.row }

    var body: some View {
        let account = row.account
        HStack(spacing: 8) {
            SwiftUI.Group {
                if SettlementAccountCosts.isSettleable(account), let cycle = account.cycle {
                    LinearCheckbox(isChecked: row.selected, accessibilityTitle: "选择 \(account.name)") {
                        toggle(cycle.id)
                    }
                } else {
                    DS.clear.frame(height: 1)
                }
            }
            .frame(width: 18, alignment: .leading)
            VStack(alignment: .leading, spacing: 2) {
                Text(account.name)
                    .font(DS.fontBodySemibold)
                    .foregroundStyle(DS.ink)
                    .lineLimit(1)
                    .help("\(account.name) · #\(account.id)")
                Text(SettlementAccountCosts.periodText(account))
                    .monospacedDigit()
                    .foregroundStyle(DS.muted)
                if account.deleted {
                    Text("主站已删除 · 待结清本期").foregroundStyle(DS.warn).lineLimit(1)
                }
            }
            .font(DS.fontPriorityMeta)
        }
    }
}

private struct SettlementAccountFigureCells: View, Equatable {
    let row: SettlementAccountRow
    let syncError: String?
    let columns: SettlementAccountColumns

    nonisolated static func == (a: Self, b: Self) -> Bool {
        a.row == b.row && a.syncError == b.syncError && a.columns == b.columns
    }

    var body: some View {
        let account = row.account
        let usable = account.kind == "paid" && account.cycle != nil
        let upstream = SettlementAccountCosts.upstream(account)
        HStack(spacing: SettlementLayout.columnSpacing) {
            cell(
                SettlementAccountCosts.costText(account),
                detail: usable && account.cycle?.cost_kind == "estimated" ? "待重新配置" : nil,
                warning: true,
                width: columns.cost,
                trailing: true
            )
            cell(
                usable ? account.creditor_name ?? SettlementFormat.placeholder : SettlementFormat.placeholder,
                width: columns.creditor
            )
            cell(
                SettlementAccountCosts.ownAmount(account, syncError: syncError),
                detail: SettlementAccountCosts.ownDetail(account),
                width: columns.own,
                trailing: true
            )
            cell(
                usable ? SettlementFormat.consumption(account.total_consumption) : SettlementFormat.placeholder,
                detail: usable ? account.record_count.map { "\($0) 条" } : nil,
                width: columns.consumption,
                trailing: true
            )
            cell(
                upstream?.title ?? SettlementFormat.placeholder,
                detail: upstream?.detail,
                warning: upstream?.warning ?? false,
                width: columns.upstream
            )
            statusCell(SettlementAccountCosts.status(account), detail: account.data_error ?? account.start_warning)
        }
    }

    private func cell(
        _ text: String,
        detail: String? = nil,
        warning: Bool = false,
        width: CGFloat,
        trailing: Bool = false
    ) -> some View {
        VStack(alignment: trailing ? .trailing : .leading, spacing: 2) {
            Text(text)
                .font(trailing ? DS.fontBodyMedium : DS.fontCompact)
                .foregroundStyle(text == SettlementFormat.placeholder ? DS.muted : DS.ink)
                .lineLimit(1)
                .help(text)
            if let detail {
                Text(detail)
                    .font(DS.fontPriorityMeta)
                    .foregroundStyle(warning ? DS.warn : DS.muted)
                    .lineLimit(trailing ? 1 : 2)
                    .help(detail)
            }
        }
        .monospacedDigit()
        .frame(width: width, alignment: trailing ? .trailing : .leading)
    }

    private func statusCell(_ status: SettlementAccountCosts.Status, detail: String?) -> some View {
        SettlementStatusLabel(
            status.status,
            label: status.label,
            symbol: status.symbol,
            tone: status.warning ? DS.warn : nil
        )
        .lineLimit(3)
        .help(detail ?? status.label)
        .frame(width: columns.status, alignment: .leading)
    }
}

private struct SettlementAccountActionCell: View, Equatable {
    let row: SettlementAccountRow
    let active: Bool
    let store: AppStore
    let settlement: SettlementStore

    nonisolated static func == (a: Self, b: Self) -> Bool { a.row == b.row && a.active == b.active }

    var body: some View {
        let account = row.account
        let actions = SettlementAccountCosts.actions(account)
        HStack(spacing: SettlementLayout.actionSpacing) {
            if actions.confirmStart, let cycle = account.cycle {
                action("确认起点") {
                    SettlementCycleDialogs.presentStart(
                        cycle: cycle,
                        startLower: account.start_lower,
                        store: store,
                        settlement: settlement
                    )
                }
            }
            if actions.upgrade {
                action("升级付费") { edit() }
            }
            if let configure = actions.configure {
                action(configure) { edit() }
            }
            if actions.settle, let cycle = account.cycle {
                action("结算", prominent: true) {
                    SettlementCycleDialogs.presentSettle(cycleIds: [cycle.id], store: store, settlement: settlement)
                }
            }
            Spacer(minLength: 0)
            if actions.detail, let cycle = account.cycle {
                LinearIconButton(
                    systemName: "chevron.right",
                    label: "\(account.name) 周期明细",
                    size: 11,
                    boxSize: 26,
                    disabled: !active
                ) {
                    SettlementCycleDialogs.presentDetail(cycleId: cycle.id, store: store, settlement: settlement)
                }
            }
        }
    }

    private func edit() {
        let account = row.account
        SettlementCycleDialogs.presentCycleForm(
            accountId: account.id,
            cycle: SettlementAccountCosts.isOpen(account) ? account.cycle : nil,
            store: store,
            settlement: settlement
        )
    }

    private func action(_ title: String, prominent: Bool = false, _ run: @escaping () -> Void) -> some View {
        Button(title, action: run)
            .buttonStyle(LinearButtonStyle(variant: prominent ? .secondary : .ghost, compact: true))
            .disabled(!active)
            .accessibilityLabel("\(row.account.name) \(title)")
    }
}

/// Dialogs of this block that other blocks open. Signatures are the contract; bodies belong here.
@MainActor
public enum SettlementCycleDialogs {
    /// 开周期 (`cycle == nil`) or 修改周期: `POST cycles` / `PATCH cycle`, 免费/付费 via
    /// `PUT accountFree` / `POST accountUpgradePaid`. Reads `.catalog` for users and accounts.
    public static func presentCycleForm(
        accountId: Int,
        cycle: SettlementCycle?,
        store: AppStore,
        settlement: SettlementStore
    ) {
        SettlementModal.present(
            cycle == nil ? "开周期" : "修改周期",
            needs: [.catalog, .overview, .accountState],
            store: store,
            settlement: settlement,
            refusal: { cycle.flatMap { settlement.closedRefusal($0) } }
        ) { dismiss in
            // The row may be older than the last write, which can have opened the cycle it lacks.
            let account = settlement.overview?.accounts.first { $0.id == accountId }
            let opened = account.flatMap { SettlementAccountCosts.isOpen($0) ? $0.cycle : nil }
            SettlementCycleFormSheet(
                accountId: accountId,
                cycle: cycle.map { settlement.currentCycle($0.id) ?? $0 } ?? opened,
                store: store,
                settlement: settlement,
                dismiss: dismiss
            )
        }
    }

    /// 预览与出单: `POST previews` then `POST settlements`, with 起点确认 (`cycleStartCandidate`,
    /// `cycleStartConfirm`) and, per target, its bill panel.
    public static func presentSettle(
        cycleIds: [Int],
        expenseIds: [Int] = [],
        store: AppStore,
        settlement: SettlementStore
    ) {
        var needs: Set<SettlementStore.Resource> = [.catalog, .overview, .vendors, .accountState]
        if !expenseIds.isEmpty { needs.insert(.expenses) }
        SettlementModal.present("结算预览", needs: needs, store: store, settlement: settlement) { dismiss in
            SettlementSettleSheet(
                cycleIds: cycleIds,
                expenseIds: expenseIds,
                store: store,
                settlement: settlement,
                dismiss: dismiss
            )
        }
    }

    /// 确认周期起点 of an open cycle from its candidate usage or a custom time.
    static func presentStart(
        cycle: SettlementCycle,
        startLower: String?,
        store: AppStore,
        settlement: SettlementStore
    ) {
        SettlementModal.present(
            "确认起点",
            needs: [.overview],
            store: store,
            settlement: settlement,
            refusal: { settlement.closedRefusal(cycle) }
        ) { dismiss in
            let account = settlement.overview?.accounts.first { $0.cycle?.id == cycle.id }
            SettlementStartSheet(
                cycle: settlement.currentCycle(cycle.id) ?? cycle,
                startLower: account.map(\.start_lower) ?? startLower,
                store: store,
                settlement: settlement,
                dismiss: dismiss
            )
        }
    }

    /// 分摊明细 of one cycle (`GET cycle`).
    public static func presentDetail(cycleId: Int, store: AppStore, settlement: SettlementStore) {
        SettlementModal.present(store: store) { dismiss in
            SettlementCycleDetailSheet(cycleId: cycleId, settlement: settlement, dismiss: dismiss)
        }
    }

    /// 作废 a settled cycle (`POST settlementVoid`). The server voids a cycle of an account group
    /// only together with its whole period.
    public static func presentVoid(cycle: SettlementCycle, store: AppStore, settlement: SettlementStore) {
        if let periodId = cycle.vendor_period_id {
            let period = settlement.vendors.lazy.flatMap(\.periods).first { $0.id == periodId }
            if let version = period?.version ?? cycle.vendor_period_version {
                SettlementGroupDialogs.presentVoid(
                    periodId: periodId,
                    version: version,
                    store: store,
                    settlement: settlement
                )
                return
            }
        }
        SettlementModal.present(store: store) { dismiss in
            SettlementConfirmSheet(
                store: store,
                settlement: settlement,
                title: "作废结算",
                confirmLabel: "确认作废",
                destructive: true,
                refreshing: settlement.ledgerResources,
                doneMessage: "已作废",
                request: { voidRequest(settlement.currentCycle(cycle.id) ?? cycle) },
                onClose: dismiss
            )
        }
    }

    /// Reopens a settled cycle; nil once it is no longer settled. The server refuses after any
    /// of its orders was reported or paid.
    nonisolated static func voidRequest(_ cycle: SettlementCycle) -> SettlementConfirmRequest? {
        guard cycle.status == "settled", let settlementId = cycle.settlement_id else { return nil }
        return SettlementConfirmRequest(
            message: "作废「\(cycle.name)」本次结算，并恢复为待重算周期",
            facts: [
                SettlementFact(
                    label: "周期",
                    value: SettlementFormat.period(cycle.start, cycle.end)
                ),
                SettlementFact(
                    label: "成本",
                    value: SettlementFormat.money(cycle.billable_cost_fen ?? cycle.cost_fen)
                ),
            ],
            path: SettlementPath.settlementVoid(settlementId),
            body: [:]
        )
    }
}
