import SwiftUI

/// 账号成本 › 账号费用, upper section: account groups (`settlement.vendors`) with their members'
/// figures from `settlement.overview`, plus the dialogs in `SettlementGroupDialogs`.
/// `settlement.vendors` is the summary view; read `GET vendors` without `view` for every period.
/// Web reference: `VendorGroups.tsx` and `VendorManager.tsx`.
public struct SettlementAccountGroupsView: View {
    @Bindable public var store: AppStore
    public var settlement: SettlementStore
    /// False while the block is hidden behind another tab or page, or the connection is offline.
    public var active: Bool

    @State private var query: String = ""
    @State private var openOnly: Bool = false
    @State private var expanded: Set<Int> = []
    /// Open periods picked for 批量结算; a renewed group has a new period and starts unpicked.
    @State private var selected: Set<Int> = []

    /// Shared reads this block shows; the page shell re-reads them while the block is visible.
    public nonisolated static let resources: Set<SettlementStore.Resource> = [.overview, .vendors, .accountState]

    public init(store: AppStore, settlement: SettlementStore, active: Bool) {
        self.store = store
        self.settlement = settlement
        self.active = active
    }

    public var body: some View {
        // The account table below reads the same resources and shows their progress and errors for both.
        if settlement.hasLoaded(Self.resources) {
            let accounts = settlement.overview?.accounts ?? []
            let items = SettlementGroupRules.items(
                vendors: settlement.vendors,
                accounts: accounts,
                query: query,
                openOnly: openOnly
            )
            let selectable = items.filter { SettlementGroupRules.settleBlock($0.period) == nil }
            VStack(alignment: .leading, spacing: 10) {
                toolbar(selectable: selectable)
                if items.isEmpty {
                    Text(settlement.vendors.contains { $0.archived_at == nil } ? "没有匹配的账号组" : "暂无账号组")
                        .font(DS.fontCompact)
                        .foregroundStyle(DS.muted)
                } else {
                    VStack(spacing: 0) {
                        ForEach(Array(items.enumerated()), id: \.element.id) { index, item in
                            group(item, accounts: accounts)
                            if index < items.count - 1 {
                                Rectangle().fill(DS.line).frame(height: 1)
                            }
                        }
                    }
                    .linearSurface(.card)
                }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
        }
    }

    // MARK: - Toolbar

    private func toolbar(selectable: [SettlementGroupItem]) -> some View {
        let picked = selectable.filter { isSelected($0) }
        return HStack(spacing: 8) {
            Text("账号组")
                .font(DS.fontSectionTitle)
                .foregroundStyle(DS.ink)
            LinearSearchField(
                text: $query,
                prompt: "搜索账号组",
                height: DS.controlHeightCompact,
                width: 180,
                compactFont: true
            )
            LinearSelect(
                label: openOnly ? "进行中" : "全部账号组",
                accessibilityTitle: "账号组筛选",
                height: DS.controlHeightCompact,
                compactFont: true,
                entries: [
                    LinearMenuEntry(id: "all", title: "全部账号组", checked: !openOnly) { openOnly = false },
                    LinearMenuEntry(id: "open", title: "进行中", checked: openOnly) { openOnly = true },
                ]
            )
            Spacer(minLength: 8)
            if picked.isEmpty {
                if selectable.count > 1 {
                    Button("全选") { selected.formUnion(selectable.compactMap { $0.period?.id }) }
                        .buttonStyle(LinearButtonStyle(variant: .ghost, compact: true))
                }
            } else {
                Button("清空") { selected = [] }
                    .buttonStyle(LinearButtonStyle(variant: .ghost, compact: true))
                Button("批量结算（\(picked.count) 组）") { settle(picked.flatMap(\.cycleIds)) }
                    .buttonStyle(LinearButtonStyle(variant: .primary, compact: true))
                    .disabled(!active)
            }
            Button("新建账号组") { manage(nil, .create) }
                .buttonStyle(LinearButtonStyle(variant: .secondary, compact: true))
                .disabled(!active)
        }
    }

    // MARK: - Group

    private func group(_ item: SettlementGroupItem, accounts: [SettlementAccount]) -> some View {
        let isExpanded = expanded.contains(item.id)
        let settleBlock = SettlementGroupRules.settleBlock(item.period)
        return VStack(alignment: .leading, spacing: 0) {
            HStack(spacing: 10) {
                LinearCheckbox(
                    isChecked: settleBlock == nil && isSelected(item),
                    accessibilityTitle: "选择账号组 \(item.vendor.name)",
                    disabled: settleBlock != nil
                ) {
                    guard let id = item.period?.id else { return }
                    if selected.remove(id) == nil { selected.insert(id) }
                }
                .help(settleBlock ?? "选择账号组 \(item.vendor.name)")
                Button {
                    if expanded.remove(item.id) == nil { expanded.insert(item.id) }
                } label: {
                    summary(item, isExpanded: isExpanded)
                }
                .buttonStyle(.linearPlain)
                .accessibilityLabel("\(isExpanded ? "收起" : "展开")账号组 \(item.vendor.name)")
                primaryAction(item)
                LinearMenuIconTrigger(
                    label: "\(item.vendor.name) 更多操作",
                    boxSize: DS.controlHeightCompact,
                    disabled: !active,
                    entries: menu(item)
                )
            }
            .padding(.horizontal, 14)
            .padding(.vertical, 10)

            if let warning = SettlementGroupRules.warning(item, accounts: accounts) {
                HStack(spacing: 5) {
                    Image(systemName: "exclamationmark.triangle").font(DS.iconFont(11, weight: .medium))
                    Text(warning).font(DS.fontCompact)
                }
                .foregroundStyle(DS.warn)
                .padding(.horizontal, 14)
                .padding(.bottom, 10)
            }

            if isExpanded {
                details(item, accounts: accounts)
            }
        }
    }

    private func isSelected(_ item: SettlementGroupItem) -> Bool {
        item.period.map { selected.contains($0.id) } ?? false
    }

    private func summary(_ item: SettlementGroupItem, isExpanded: Bool) -> some View {
        HStack(spacing: 10) {
            Image(systemName: isExpanded ? "chevron.down" : "chevron.right")
                .font(DS.iconFont(10, weight: .semibold))
                .foregroundStyle(DS.muted)
                .frame(width: 12)
            VStack(alignment: .leading, spacing: 3) {
                HStack(spacing: 8) {
                    Text(item.vendor.name)
                        .font(DS.fontBodySemibold)
                        .foregroundStyle(DS.ink)
                        .lineLimit(1)
                    if let period = item.period {
                        if period.isStartConfirmed {
                            SettlementStatusLabel("open")
                        } else {
                            SettlementStatusLabel("pending", label: "起点待确认")
                        }
                    } else {
                        SettlementStatusLabel("settled", label: "待续费")
                    }
                }
                Text(subtitle(item))
                    .font(DS.fontCompact)
                    .monospacedDigit()
                    .foregroundStyle(DS.muted)
                    .lineLimit(1)
            }
            Spacer(minLength: 8)
            VStack(alignment: .trailing, spacing: 3) {
                Text(SettlementFormat.money(item.last?.cost_fen ?? item.vendor.cost_fen))
                    .font(DS.fontBodySemibold)
                    .monospacedDigit()
                    .foregroundStyle(DS.ink)
                Text("\(item.period == nil ? "上期" : "当期")总成本 · \(creditor(item))")
                    .font(DS.fontCompact)
                    .foregroundStyle(DS.muted)
                    .lineLimit(1)
            }
        }
    }

    private func subtitle(_ item: SettlementGroupItem) -> String {
        let count = "\(item.members.count) 个账号"
        guard let period = item.period else { return "\(count) · 已结算／待续费" }
        let start = SettlementFormat.time(period.start)
        return period.end == nil ? "\(count) · \(start) 起" : "\(count) · \(start) — \(SettlementFormat.time(period.end))"
    }

    private func creditor(_ item: SettlementGroupItem) -> String {
        item.last?.creditor_name ?? item.vendor.creditor_name ?? SettlementFormat.placeholder
    }

    /// The next step of the group: confirm its start, settle it, or renew it.
    @ViewBuilder
    private func primaryAction(_ item: SettlementGroupItem) -> some View {
        if let period = item.period, SettlementGroupRules.startConfirmBlock(period) == nil {
            Button("确认起点") {
                SettlementGroupDialogs.present(.confirmStart(periodId: period.id), vendorId: item.id, store: store, settlement: settlement)
            }
            .buttonStyle(LinearButtonStyle(variant: .secondary, compact: true))
            .disabled(!active)
        } else if item.period != nil {
            let block = SettlementGroupRules.settleBlock(item.period)
            Button("整组结算") { settle(item.cycleIds) }
                .buttonStyle(LinearButtonStyle(variant: .secondary, compact: true))
                .disabled(!active || block != nil)
                .help(block ?? "整组结算")
        } else {
            let block = SettlementGroupRules.renewBlock(item.vendor)
            Button("整组续费") { manage(item.id, .renew) }
                .buttonStyle(LinearButtonStyle(variant: .secondary, compact: true))
                .disabled(!active || block != nil)
                .help(block ?? "整组续费")
        }
    }

    private func menu(_ item: SettlementGroupItem) -> [LinearMenuEntry] {
        // A menu has no tooltips, so an unavailable entry carries its reason.
        func entry(_ id: String, _ title: String, block: String?, action: @escaping @MainActor @Sendable () -> Void) -> LinearMenuEntry {
            LinearMenuEntry(id: id, title: block.map { "\(title)（\($0)）" } ?? title, disabled: block != nil, action: action)
        }
        var entries = [
            LinearMenuEntry(id: "manage", title: "管理账号组") { manage(item.id, .manage) },
            entry("add", "添加账号", block: SettlementGroupRules.addBlock(item.vendor)) { manage(item.id, .addMembers) },
        ]
        if let period = item.period {
            entries.append(entry("edit", "修改组成本", block: SettlementGroupRules.editBlock(item.vendor, period: period)) {
                manage(item.id, .edit)
            })
            entries.append(entry("bill", "上游账单 / 补计", block: SettlementGroupRules.billBlock(period)) {
                SettlementGroupDialogs.present(.bill(periodId: period.id), vendorId: item.id, store: store, settlement: settlement)
            })
        }
        return entries
    }

    private func manage(_ vendorId: Int?, _ action: SettlementGroupDialogs.Action) {
        SettlementGroupDialogs.presentManager(vendorId: vendorId, action: action, store: store, settlement: settlement)
    }

    private func settle(_ cycleIds: [Int]) {
        SettlementCycleDialogs.presentSettle(cycleIds: cycleIds.sorted(), store: store, settlement: settlement)
    }

    // MARK: - Members

    private func details(_ item: SettlementGroupItem, accounts: [SettlementAccount]) -> some View {
        let rows = SettlementGroupRules.memberRows(item, accounts: accounts, totals: settlement.overview?.vendor_totals)
        return VStack(alignment: .leading, spacing: 0) {
            if let basis = SettlementGroupRules.basis(item, accounts: accounts) {
                HStack(spacing: 14) {
                    fact("分摊依据", SettlementGroupRules.basisLabel(basis.basis))
                    fact("上游账单", item.period.map(SettlementGroupRules.hasSavedBasis) == true ? "已设账单依据" : "未导入")
                    if let end = basis.bill_end { fact("账单截止", SettlementFormat.time(end)) }
                }
                .padding(.horizontal, 14)
                .padding(.vertical, 8)
            }
            memberHeader(open: item.period != nil)
            if rows.isEmpty {
                Text("无存续成员")
                    .font(DS.fontCompact)
                    .foregroundStyle(DS.muted)
                    .padding(.horizontal, 14)
                    .padding(.vertical, 10)
            }
            ForEach(rows) { row in
                Rectangle().fill(DS.hairline).frame(height: 1)
                memberRow(row)
            }
        }
        .background(DS.surfaceSubtle)
        .overlay(alignment: .top) { Rectangle().fill(DS.hairline).frame(height: 1) }
    }

    private func fact(_ label: String, _ value: String) -> some View {
        HStack(spacing: 4) {
            Text(label).font(DS.fontCompact).foregroundStyle(DS.muted)
            Text(value).font(DS.fontCompactMedium).monospacedDigit().foregroundStyle(DS.ink)
        }
        .lineLimit(1)
    }

    private func memberColumns<Name: View, Cost: View, Personal: View, Consumption: View, Multiplier: View, Detail: View>(
        name: Name, cost: Cost, personal: Personal, consumption: Consumption, multiplier: Multiplier, detail: Detail
    ) -> some View {
        HStack(spacing: 10) {
            name.frame(maxWidth: .infinity, alignment: .leading)
            cost.frame(width: 116, alignment: .trailing)
            personal.frame(width: 84, alignment: .trailing)
            consumption.frame(width: 88, alignment: .trailing)
            multiplier.frame(width: 70, alignment: .trailing)
            detail.frame(width: 44, alignment: .trailing)
        }
        .lineLimit(1)
        .padding(.horizontal, 14)
    }

    private func memberHeader(open: Bool) -> some View {
        memberColumns(
            name: Text("账号"),
            cost: Text(open ? "账号预计成本" : "账号成本"),
            personal: Text("个人预计分摊"),
            consumption: Text("原始消费"),
            multiplier: Text(open ? "预估倍率" : "结算倍率"),
            detail: Text("")
        )
        .font(DS.fontTableHeader)
        .foregroundStyle(DS.muted)
        .frame(height: 28)
    }

    private func memberRow(_ row: SettlementGroupMemberRow) -> some View {
        memberColumns(
            name: Text(row.name).font(DS.fontCompactMedium).foregroundStyle(DS.ink).help(row.name),
            cost: Text(row.cost).font(DS.fontCompactMedium).foregroundStyle(DS.ink),
            personal: Text(row.personal).foregroundStyle(DS.ink),
            consumption: Text(row.consumption).foregroundStyle(DS.muted),
            multiplier: Text(row.multiplier).foregroundStyle(DS.muted),
            detail: detailButton(row)
        )
        .font(DS.fontCompact)
        .monospacedDigit()
        .frame(height: 34)
    }

    @ViewBuilder
    private func detailButton(_ row: SettlementGroupMemberRow) -> some View {
        if let cycleId = row.cycleId {
            Button("明细") {
                SettlementCycleDialogs.presentDetail(cycleId: cycleId, store: store, settlement: settlement)
            }
            .buttonStyle(LinearButtonStyle(variant: .ghost, compact: true))
            .disabled(!active)
            .accessibilityLabel("\(row.name) 周期明细")
        }
    }
}

/// Dialogs of this block that other blocks open. Signatures are the contract; bodies belong here.
@MainActor
public enum SettlementGroupDialogs {
    public enum Action: String, Sendable {
        case create
        case edit
        case addMembers
        case renew
        /// 整组管理: the group with every period, from which each operation can be started.
        case manage
    }

    /// 新建/编辑/添加成员/续期/管理: `POST vendors`, `PATCH vendorPeriod`, `POST vendorMembers`,
    /// `POST vendorRenew`, `POST vendorArchive`, `POST vendorPeriodStartConfirm`.
    /// An action the group does not allow right now opens the overview with the reason.
    public static func presentManager(
        vendorId: Int?,
        action: Action,
        store: AppStore,
        settlement: SettlementStore
    ) {
        present(entry(vendorId: vendorId, action: action), vendorId: vendorId, store: store, settlement: settlement)
    }

    /// 整组作废 a settled period (`POST vendorPeriodVoid`, body `{version}`).
    public static func presentVoid(
        periodId: Int,
        version: Int,
        store: AppStore,
        settlement: SettlementStore
    ) {
        present(.void(periodId: periodId), vendorId: nil, version: version, store: store, settlement: settlement)
    }

    nonisolated static func entry(vendorId: Int?, action: Action) -> SettlementGroupManagerSheet.Step {
        switch action {
        case .create: return .form(.create, vendorId: nil)
        case .manage: return .overview
        case .edit, .addMembers, .renew: return vendorId == nil ? .overview : .form(action, vendorId: vendorId)
        }
    }

    static func present(
        _ step: SettlementGroupManagerSheet.Step,
        vendorId: Int?,
        version: Int? = nil,
        store: AppStore,
        settlement: SettlementStore
    ) {
        let backdropGuard = ModalBackdropGuard()
        store.presentWindowModal(onBackdrop: { backdropGuard.attemptDismiss(defaultClose: {}) }) {
            // A late reply must not close a dialog that was opened after this one.
            let token = store.windowModalToken
            SettlementGroupManagerSheet(
                store: store,
                settlement: settlement,
                vendorId: vendorId,
                entry: step,
                shownVersion: version,
                onClose: { store.dismissWindowModal(matching: token) }
            )
            .environment(\.modalBackdropGuard, backdropGuard)
            .id(token)
        }
    }
}
