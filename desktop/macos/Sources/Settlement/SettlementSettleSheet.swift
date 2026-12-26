import SwiftUI

/// 结算预览: end time, live allocation, everything that still blocks settling, what happens to
/// the accounts afterwards, and the confirmation step before 出单.
struct SettlementSettleSheet: View {
    @Bindable var store: AppStore
    var settlement: SettlementStore
    var dismiss: () -> Void
    @State private var model: SettlementSettleModel

    init(
        cycleIds: [Int],
        expenseIds: [Int],
        store: AppStore,
        settlement: SettlementStore,
        dismiss: @escaping () -> Void
    ) {
        self.store = store
        self.settlement = settlement
        self.dismiss = dismiss
        self._model = State(initialValue: SettlementSettleModel(
            cycleIds: cycleIds,
            expenseIds: expenseIds,
            settlement: settlement
        ))
    }

    /// Everything in the dialog is locked while offline or while a settlement is being sent.
    private var locked: Bool { model.busy || !store.state.online }

    var body: some View {
        let scope = model.scope
        ZStack {
            SettlementCycleSheet(
                title: "结算预览 · \(model.itemCount) 项",
                width: 760,
                maxHeight: 600,
                busy: model.busy || model.panelBusy,
                dirty: model.touched || model.hasBillDraft || model.isRetrying,
                onClose: dismiss
            ) {
                status(scope)
                if !scope.ids.isEmpty { endField }
                ForEach(model.starts.keys.sorted(), id: \.self) { id in
                    if let start = model.starts[id] { startPanel(start, name: scope.cycle(id)?.name ?? "") }
                }
                ForEach(scope.groups) { group in
                    if let bill = model.groupBills[group.id] {
                        VStack(alignment: .leading, spacing: 10) {
                            SettlementGroupBillPanel(model: bill, disabled: locked) { model.panelConfirmed() }
                            groupOptions(group, scope: scope)
                        }
                    }
                }
                ForEach(scope.independent) { cycle in
                    if let bill = model.cycleBills[cycle.id] {
                        SettlementCycleBillPanel(model: bill, disabled: locked) { model.panelConfirmed() }
                    }
                }
                ForEach(model.auto.lastPreview?.cycles ?? [], id: \.cycle.id) { calculation in
                    cycleBlock(calculation, scope: scope)
                }
                ForEach(model.auto.lastPreview?.expenses ?? []) { expense in
                    block { SettlementAllocationView(source: .expense(expense), updating: model.auto.loading) }
                }
            } footer: {
                footer(scope)
            }
            if let confirmation = model.activeConfirmation {
                SettlementSettleConfirmation(
                    confirmation: confirmation,
                    end: model.end,
                    creditor: { settlement.userName($0) },
                    onCancel: model.cancelConfirmation,
                    onConfirm: { Task { finish(await model.confirmSettlement()) } }
                )
            }
        }
        .onChange(of: model.request, initial: true) { model.sync() }
        .onDisappear { model.close() }
    }

    private func finish(_ message: String?) {
        guard let message else { return }
        store.showToast(message)
        dismiss()
    }

    // MARK: - Top

    @ViewBuilder
    private func status(_ scope: SettlementSettleScope) -> some View {
        if !model.auto.error.isEmpty {
            HStack(spacing: 10) {
                SettlementCycleNotice(model.auto.error, tone: .error)
                Button("重试") { model.auto.refresh() }
                    .buttonStyle(LinearButtonStyle(variant: .secondary, compact: true))
                    .disabled(locked || model.cutoff == nil)
            }
        } else if model.auto.loading {
            HStack(spacing: 7) {
                ProgressView().controlSize(.small)
                Text("正在核算分摊…").font(DS.fontCompact).foregroundStyle(DS.muted)
            }
        }
        let blockers = SettlementSettleGate.blockers(model.auto.preview) { cycle in
            scope.cycle(cycle.id)?.name ?? cycle.name
        }
        if !blockers.isEmpty {
            VStack(alignment: .leading, spacing: 6) {
                Text("暂不能出单").font(DS.fontCompactSemibold).foregroundStyle(DS.ink)
                ForEach(blockers, id: \.self) { SettlementCycleNotice($0, tone: .warning) }
            }
            .padding(12)
            .frame(maxWidth: .infinity, alignment: .leading)
            .linearSurface(.flat, radius: DS.panelRadius, background: DS.warnBg)
        }
    }

    private var endField: some View {
        SettlementCycleField("结束时间（北京时间）") {
            HStack(spacing: 8) {
                TrimmedEntryField(
                    value: model.end,
                    prompt: "YYYY-MM-DD HH:mm:ss",
                    font: DS.fontBody,
                    height: DS.controlHeight,
                    disabled: locked,
                    onCommit: model.setEnd
                )
                .frame(width: 220)
                Button("现在") { model.setEnd(BeijingTime.formatBeijingDateTime(Date())) }
                    .buttonStyle(LinearButtonStyle(variant: .secondary))
                    .disabled(locked)
            }
        }
    }

    private func startPanel(_ start: SettlementStartModel, name: String) -> some View {
        block {
            VStack(alignment: .leading, spacing: 10) {
                Text("\(name) · 确认周期起点").font(DS.fontCardHeading).foregroundStyle(DS.ink)
                SettlementStartView(model: start, disabled: locked) { model.panelConfirmed() }
            }
        }
    }

    private func block<Content: View>(@ViewBuilder _ content: () -> Content) -> some View {
        content()
            .padding(12)
            .frame(maxWidth: .infinity, alignment: .leading)
            .linearSurface(.flat, radius: DS.panelRadius, background: DS.surface)
    }

    // MARK: - Items

    @ViewBuilder
    private func groupOptions(_ group: SettlementVendorPeriod, scope: SettlementSettleScope) -> some View {
        let live = scope.liveMembers(of: group.id)
        HStack(spacing: 18) {
            if scope.renewableGroups.contains(group.id) {
                LinearCheckbox(
                    isChecked: model.choices.groupRenewals[group.id] != nil,
                    label: "结算后整组续费",
                    disabled: locked
                ) {
                    model.edit { $0.setGroupRenewal(group, $0.groupRenewals[group.id] == nil, live: live) }
                }
            }
            if live.isEmpty {
                Text("组内账号主站均已删除").font(DS.fontCompact).foregroundStyle(DS.muted)
            } else {
                LinearCheckbox(
                    isChecked: model.choices.deletesWholeGroup(live),
                    label: "出单后删除整组账号",
                    disabled: locked
                ) {
                    model.edit { $0.setGroupDeletion(group, !$0.deletesWholeGroup(live), live: live) }
                }
            }
        }
        if scope.renewableGroups.contains(group.id), let renewal = model.choices.groupRenewals[group.id] {
            renewalFields(
                renewal,
                titles: ("下期组成本（元）", "下期统一垫付人"),
                recordedId: group.creditor_id,
                recordedName: group.creditor_name
            ) { next in model.edit { $0.groupRenewals[group.id] = next } }
        }
    }

    private func cycleBlock(_ calculation: SettlementCalculation, scope: SettlementSettleScope) -> some View {
        let cycle = scope.cycle(calculation.cycle.id) ?? calculation.cycle
        let upstreamBlock = SettlementSettleGate.upstreamBlock(calculation)
        return block {
            VStack(alignment: .leading, spacing: 12) {
                SettlementAllocationView(source: .cycle(calculation), name: cycle.name, updating: model.auto.loading)
                ForEach(Self.notices(calculation), id: \.self) { SettlementCycleNotice($0, tone: .warning) }
                if upstreamBlock != nil {
                    Button("重新抓取并核算") { model.auto.refresh() }
                        .buttonStyle(LinearButtonStyle(variant: .secondary, compact: true))
                        .disabled(locked || model.auto.loading)
                }
                cycleOptions(cycle, scope: scope)
            }
        }
    }

    /// Warnings of one item. An unconfirmed start already has its own panel above.
    nonisolated static func notices(_ calculation: SettlementCalculation) -> [String] {
        var notices: [String] = []
        if let warning = calculation.start_warning,
           calculation.isStartConfirmed || calculation.data_quality == "incomplete" {
            notices.append(warning)
        }
        if let warning = calculation.cost_warning ?? SettlementSettleGate.upstreamBlock(calculation) {
            notices.append(warning)
        }
        for warning in calculation.coverage_warnings ?? [] where !notices.contains(warning.warning) {
            notices.append(warning.warning)
        }
        return notices
    }

    @ViewBuilder
    private func cycleOptions(_ cycle: SettlementCycle, scope: SettlementSettleScope) -> some View {
        if cycle.isAccountDeleted {
            Text("主站已删除").font(DS.fontCompact).foregroundStyle(DS.muted)
        } else {
            HStack(spacing: 18) {
                if cycle.vendor_period_id == nil {
                    LinearCheckbox(
                        isChecked: model.choices.renewals[cycle.id] != nil,
                        label: "结算后续期",
                        disabled: locked
                    ) {
                        model.edit { $0.setRenewal(cycle, $0.renewals[cycle.id] == nil) }
                    }
                }
                LinearCheckbox(
                    isChecked: model.choices.deleteIds.contains(cycle.id),
                    label: "出单后删除账号",
                    accessibilityTitle: "出单后删除账号 \(cycle.name)",
                    disabled: locked
                ) {
                    let peers = cycle.vendor_period_id.map(scope.liveMembers) ?? []
                    model.edit { $0.setDeletion(cycle, !$0.deleteIds.contains(cycle.id), peers: peers) }
                }
            }
            if cycle.vendor_period_id == nil, let renewal = model.choices.renewals[cycle.id] {
                renewalFields(
                    renewal,
                    titles: ("新周期成本（元）", "垫付人"),
                    recordedId: cycle.creditor_id,
                    recordedName: cycle.creditor_name
                ) { next in model.edit { $0.renewals[cycle.id] = next } }
            }
        }
    }

    private func renewalFields(
        _ renewal: SettlementCycleRequests.Renewal,
        titles: (cost: String, creditor: String),
        recordedId: Int,
        recordedName: String?,
        onChange: @escaping @MainActor @Sendable (SettlementCycleRequests.Renewal) -> Void
    ) -> some View {
        HStack(alignment: .top, spacing: 12) {
            SettlementCycleField(titles.cost) {
                TrimmedEntryField(
                    value: renewal.cost,
                    prompt: "0.00",
                    font: DS.fontBody,
                    height: DS.controlHeight,
                    disabled: locked
                ) { onChange(.init(cost: $0, creditorId: renewal.creditorId)) }
            }
            SettlementCycleField(titles.creditor) {
                SettlementCreditorSelect(
                    selection: renewal.creditorId,
                    users: settlement.catalog?.users ?? [],
                    recordedId: recordedId,
                    recordedName: recordedName,
                    disabled: locked
                ) { onChange(.init(cost: renewal.cost, creditorId: $0)) }
            }
        }
    }

    // MARK: - Footer

    @ViewBuilder
    private func footer(_ scope: SettlementSettleScope) -> some View {
        let reason = model.blockReason
        VStack(alignment: .leading, spacing: 4) {
            if let total = SettlementSettleModel.total(model.auto.lastPreview), total.count > 1 {
                HStack(spacing: 8) {
                    Text("本次合计 · \(total.count) 项").foregroundStyle(DS.muted)
                    Text(total.pending ? "含待拆分项" : SettlementFormat.money(total.fen))
                        .fontWeight(.semibold)
                        .foregroundStyle(DS.ink)
                }
                .font(DS.fontBody)
                .monospacedDigit()
                .opacity(model.auto.loading ? 0.55 : 1)
            }
            if !model.error.isEmpty {
                SettlementCycleNotice(model.error, tone: .error)
            } else if let reason, !model.busy, !model.auto.loading {
                SettlementCycleNotice(reason, tone: .hint)
            }
        }
        Spacer(minLength: 8)
        Button("取消", action: dismiss)
            .buttonStyle(LinearButtonStyle(variant: .secondary))
            .disabled(model.busy || model.panelBusy)
        Button(model.busy ? "结算中…" : (model.isRetrying ? "重试结算" : "确认结算")) {
            Task { finish(await model.requestSettlement()) }
        }
        .buttonStyle(LinearButtonStyle(variant: .primary))
        .disabled(locked || reason != nil)
        .help(reason ?? "")
    }
}

/// Last look before 出单: how much, until when, what continues and which upstream accounts go.
struct SettlementSettleConfirmation: View {
    var confirmation: SettlementSettleModel.Confirmation
    var end: String
    var creditor: (Int) -> String
    var onCancel: () -> Void
    var onConfirm: () -> Void

    var body: some View {
        let plan = confirmation.plan
        ZStack {
            DS.backdrop
                .clipShape(RoundedRectangle(cornerRadius: DS.modalRadius))
                .onTapGesture(perform: onCancel)
            VStack(alignment: .leading, spacing: 14) {
                Text("确认出单？").font(DS.fontCardHeading).foregroundStyle(DS.ink)
                SettlementFactsView(facts: [
                    .init(label: "合计", value: SettlementFormat.money(confirmation.total.fen)),
                    .init(label: "项目", value: "\(confirmation.total.count) 项"),
                    .init(label: "截止", value: end),
                ])
                if !plan.renewals.isEmpty || !plan.groupRenewals.isEmpty {
                    names("结算后续期", Self.renewalLines(plan, creditor: creditor), tone: DS.ink)
                }
                if !plan.deletions.isEmpty {
                    names(
                        "将从主站删除 \(plan.deletions.count) 个账号，无法恢复",
                        plan.deletions.map { "\($0.name) · #\($0.account_id)" },
                        tone: DS.bad
                    )
                }
                HStack(spacing: 8) {
                    Spacer(minLength: 0)
                    Button("返回核对", action: onCancel)
                        .buttonStyle(LinearButtonStyle(variant: .secondary, compact: true))
                    Button(
                        plan.deletions.isEmpty ? "确认出单" : "出单并删除 \(plan.deletions.count) 个账号",
                        action: onConfirm
                    )
                    .buttonStyle(LinearButtonStyle(variant: plan.deletions.isEmpty ? .primary : .solidDanger, compact: true))
                }
            }
            .padding(20)
            .frame(width: 440)
            .linearSurface(.modal, radius: DS.modalRadius, background: DS.surface)
        }
    }

    nonisolated static func renewalLines(_ plan: SettlementSettlePlan, creditor: (Int) -> String) -> [String] {
        let cycles = plan.renewals.map { ($0.cycle.name, $0.renewal) }
        let groups = plan.groupRenewals.map { ("\($0.period.name)（\($0.remaining) 个账号）", $0.renewal) }
        return (groups + cycles).map { name, renewal in
            "\(name) · ¥\(renewal.cost) · 垫付人 \(creditor(renewal.creditorId))"
        }
    }

    private func names(_ title: String, _ lines: [String], tone: Color) -> some View {
        VStack(alignment: .leading, spacing: 6) {
            Text(title).font(DS.fontCompactSemibold).foregroundStyle(tone)
            LinearBoundedScrollView(maxHeight: 130) {
                VStack(alignment: .leading, spacing: 4) {
                    ForEach(Array(lines.enumerated()), id: \.offset) { _, line in
                        Text(line)
                            .font(DS.fontCompact)
                            .monospacedDigit()
                            .foregroundStyle(DS.ink)
                            .fixedSize(horizontal: false, vertical: true)
                    }
                }
                .frame(maxWidth: .infinity, alignment: .leading)
            }
        }
    }
}
