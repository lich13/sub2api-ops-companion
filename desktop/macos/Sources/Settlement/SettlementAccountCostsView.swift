import SwiftUI

/// 账号成本 › 账号费用: the account cost table (`settlement.overview`) with search and the
/// 全部账号/进行中/待配置/免费资源 filter, plus the dialogs in `SettlementCycleDialogs`.
/// Accounts that belong to an account group are shown by `SettlementAccountGroupsView` above this table.
/// Web reference: `AccountsView.tsx`, `CycleForm.tsx`, `StartConfirmation.tsx`, `SettleForm.tsx`, `DetailDialogs.tsx`.
public struct SettlementAccountCostsView: View {
    @Bindable public var store: AppStore
    public var settlement: SettlementStore
    /// False while the block is hidden behind another tab or page, or the connection is offline.
    public var active: Bool

    @State private var query = ""
    @State private var filter = SettlementAccountCosts.Filter.all
    /// Cycle ids ticked for 批量结算. Only those still settleable count.
    @State private var ticked: Set<Int> = []
    @State private var viewportWidth: CGFloat = 1000

    /// Shared reads this block shows; the page shell re-reads them while the block is visible.
    public nonisolated static let resources: Set<SettlementStore.Resource> = [.overview, .vendors, .accountState]

    /// Every column fits the default main window without scrolling.
    private let nameWidth: CGFloat = 200
    private let actionWidth: CGFloat = 240
    /// 成本 / 垫付人 / 我的分摊 / 周期消费 / 上游 / 状态.
    private let columnWidths: [CGFloat] = [82, 60, 104, 76, 112, 96]
    private let columnSpacing: CGFloat = 10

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
            let independent = SettlementAccountCosts.rows(accounts, query: "", filter: .all)
            let rows = SettlementAccountCosts.rows(accounts, query: query, filter: filter)
            VStack(alignment: .leading, spacing: 10) {
                ForEach(alerts, id: \.self) { SettlementNotice($0, tone: .error) }
                toolbar(
                    selected: SettlementAccountCosts.settleableCycleIds(independent).filter(ticked.contains),
                    visible: SettlementAccountCosts.settleableCycleIds(rows)
                )
                table(rows)
                    .onGeometryChange(for: CGFloat.self) { $0.size.width } action: { viewportWidth = $0 }
                    .linearSurface(.flat, radius: DS.panelRadius, background: DS.surface)
            }
        }
    }

    private var alerts: [String] {
        SettlementAccountCosts.alerts(overview: settlement.overview, state: settlement.accountState)
    }

    // MARK: - Toolbar

    private func toolbar(selected: [Int], visible: [Int]) -> some View {
        HStack(spacing: 8) {
            LinearSearchField(
                text: $query,
                prompt: "搜索账号",
                height: DS.controlHeightCompact,
                width: 240,
                compactFont: true
            )
            LinearSelect(
                label: filter.label,
                accessibilityTitle: "状态筛选",
                height: DS.controlHeightCompact,
                width: 120,
                compactFont: true,
                entries: SettlementAccountCosts.Filter.allCases.map { option in
                    LinearMenuEntry(id: option.rawValue, title: option.label, checked: option == filter) {
                        filter = option
                    }
                }
            )
            Spacer(minLength: 8)
            if !visible.allSatisfy(ticked.contains) {
                Button("全选") { ticked.formUnion(visible) }
                    .buttonStyle(LinearButtonStyle(variant: .ghost, compact: true))
            }
            if !selected.isEmpty {
                Button("清空") { ticked = [] }
                    .buttonStyle(LinearButtonStyle(variant: .ghost, compact: true))
                Button("批量结算 (\(selected.count))") {
                    SettlementCycleDialogs.presentSettle(cycleIds: selected, store: store, settlement: settlement)
                }
                .buttonStyle(LinearButtonStyle(variant: .primary, compact: true))
                .disabled(!active)
            }
        }
    }

    // MARK: - Table

    private var middleWidth: CGFloat {
        let content = columnWidths.reduce(0, +) + columnSpacing * CGFloat(columnWidths.count - 1) + 20
        return max(content, viewportWidth - nameWidth - actionWidth - 2)
    }

    /// Spare width goes to the columns, so the table never ends in a gap.
    private func width(_ column: Int) -> CGFloat {
        let content = columnWidths.reduce(0, +)
        let spare = middleWidth - 20 - columnSpacing * CGFloat(columnWidths.count - 1) - content
        return columnWidths[column] + (spare * columnWidths[column] / content).rounded(.down)
    }

    @ViewBuilder
    private func table(_ rows: [SettlementAccount]) -> some View {
        if rows.isEmpty {
            let hasGroups = settlement.vendors.contains { $0.archived_at == nil }
            LinearEmptyState(
                icon: "tray",
                message: SettlementAccountCosts.emptyMessage(
                    filtered: !query.trimmingCharacters(in: .whitespaces).isEmpty || filter != .all,
                    hasGroups: hasGroups
                )
            )
        } else {
            // The columns are separate stacks, so each row takes its height from the same function.
            HStack(alignment: .top, spacing: 0) {
                column(rows, width: nameWidth) { nameHeader(rows) } cell: { nameCell($0) }
                Rectangle().fill(DS.line).frame(width: 1)
                ScrollView(.horizontal, showsIndicators: false) {
                    column(rows, width: middleWidth) { middleHeader } cell: { middleCells($0) }
                }
                .focusEffectDisabled()
                Rectangle().fill(DS.line).frame(width: 1)
                column(rows, width: actionWidth) { header("操作", width: actionWidth - 20) } cell: { actionCell($0) }
            }
        }
    }

    private func column<Header: View, Cell: View>(
        _ rows: [SettlementAccount],
        width: CGFloat,
        @ViewBuilder header: () -> Header,
        cell: @escaping (SettlementAccount) -> Cell
    ) -> some View {
        VStack(spacing: 0) {
            header()
                .padding(.horizontal, 10)
                .frame(width: width, height: DS.tableHeaderHeight, alignment: .leading)
                .background(DS.surfaceSubtle)
            ForEach(rows) { account in
                Rectangle().fill(DS.hairline).frame(height: 1)
                cell(account)
                    .padding(.horizontal, 10)
                    .frame(width: width, height: SettlementAccountCosts.rowHeight(account), alignment: .leading)
                    .background(isTicked(account) ? DS.accentBg : DS.surface)
            }
        }
        .frame(width: width)
    }

    private func isTicked(_ account: SettlementAccount) -> Bool {
        SettlementAccountCosts.isSettleable(account) && account.cycle.map { ticked.contains($0.id) } == true
    }

    private func header(_ title: String, width: CGFloat, alignment: Alignment = .leading) -> some View {
        Text(title)
            .font(DS.fontTableHeader)
            .foregroundStyle(DS.muted)
            .frame(width: width, alignment: alignment)
    }

    private func nameHeader(_ rows: [SettlementAccount]) -> some View {
        let visible = SettlementAccountCosts.settleableCycleIds(rows)
        let allTicked = !visible.isEmpty && visible.allSatisfy(ticked.contains)
        return HStack(spacing: 8) {
            LinearCheckbox(
                isChecked: allTicked,
                accessibilityTitle: "全选当前可结算项",
                disabled: visible.isEmpty
            ) {
                if allTicked { ticked.subtract(visible) } else { ticked.formUnion(visible) }
            }
            .frame(width: 18, alignment: .leading)
            header("账号 / 周期", width: nameWidth - 46)
        }
    }

    private var middleHeader: some View {
        HStack(spacing: columnSpacing) {
            header("成本", width: width(0), alignment: .trailing)
            header("垫付人", width: width(1))
            header("我的分摊", width: width(2), alignment: .trailing)
            header("周期消费", width: width(3), alignment: .trailing)
            header("上游", width: width(4))
            header("状态", width: width(5))
        }
    }

    private func nameCell(_ account: SettlementAccount) -> some View {
        HStack(spacing: 8) {
            SwiftUI.Group {
                if SettlementAccountCosts.isSettleable(account), let cycle = account.cycle {
                    LinearCheckbox(isChecked: ticked.contains(cycle.id), accessibilityTitle: "选择 \(account.name)") {
                        if ticked.remove(cycle.id) == nil { ticked.insert(cycle.id) }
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

    private func middleCells(_ account: SettlementAccount) -> some View {
        let usable = account.kind == "paid" && account.cycle != nil
        return HStack(spacing: columnSpacing) {
            cell(
                SettlementAccountCosts.costText(account),
                detail: usable && account.cycle?.cost_kind == "estimated" ? "待重新配置" : nil,
                warning: true,
                width: width(0),
                trailing: true
            )
            cell(usable ? account.creditor_name ?? SettlementFormat.placeholder : SettlementFormat.placeholder, width: width(1))
            cell(
                SettlementAccountCosts.ownAmount(account, syncError: settlement.overview?.sync_error),
                detail: SettlementAccountCosts.ownDetail(account),
                width: width(2),
                trailing: true
            )
            cell(
                usable ? SettlementFormat.consumption(account.total_consumption) : SettlementFormat.placeholder,
                detail: usable ? account.record_count.map { "\($0) 条" } : nil,
                width: width(3),
                trailing: true
            )
            upstreamCell(SettlementAccountCosts.upstream(account))
            statusCell(SettlementAccountCosts.status(account), detail: account.data_error ?? account.start_warning)
        }
    }

    private func upstreamCell(_ upstream: SettlementAccountCosts.Upstream?) -> some View {
        cell(
            upstream?.title ?? SettlementFormat.placeholder,
            detail: upstream?.detail,
            warning: upstream?.warning ?? false,
            width: width(4)
        )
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
        .frame(width: width(5), alignment: .leading)
    }

    private func actionCell(_ account: SettlementAccount) -> some View {
        let actions = SettlementAccountCosts.actions(account)
        return HStack(spacing: 2) {
            if actions.confirmStart, let cycle = account.cycle {
                action("确认起点", account) {
                    SettlementCycleDialogs.presentStart(
                        cycle: cycle,
                        startLower: account.start_lower,
                        store: store,
                        settlement: settlement
                    )
                }
            }
            if actions.upgrade {
                action("升级付费", account) { edit(account) }
            }
            if let configure = actions.configure {
                action(configure, account) { edit(account) }
            }
            if actions.settle, let cycle = account.cycle {
                action("结算", account, prominent: true) {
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

    private func edit(_ account: SettlementAccount) {
        SettlementCycleDialogs.presentCycleForm(
            accountId: account.id,
            cycle: SettlementAccountCosts.isOpen(account) ? account.cycle : nil,
            store: store,
            settlement: settlement
        )
    }

    private func action(
        _ title: String,
        _ account: SettlementAccount,
        prominent: Bool = false,
        _ run: @escaping () -> Void
    ) -> some View {
        Button(title, action: run)
            .buttonStyle(LinearButtonStyle(variant: prominent ? .secondary : .ghost, compact: true))
            .disabled(!active)
            .accessibilityLabel("\(account.name) \(title)")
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
            settlement: settlement
        ) { dismiss in
            SettlementCycleFormSheet(
                accountId: accountId,
                cycle: cycle,
                store: store,
                settlement: settlement,
                dismiss: dismiss
            )
        }
    }

    /// 预览与出单: `POST previews` then `POST settlements`, with 起点确认 (`cycleStartCandidate`,
    /// `cycleStartConfirm`) and, per target, an embedded `SettlementBillImportView`.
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
        SettlementModal.present(store: store) { dismiss in
            SettlementStartSheet(
                cycle: cycle,
                startLower: startLower,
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
                    value: "\(SettlementFormat.time(cycle.start)) — \(SettlementFormat.time(cycle.end))"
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
