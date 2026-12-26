import SwiftUI

/// Dialogs of the fixed-expense list.
@MainActor
enum SettlementExpenseDialogs {
    static func presentForm(_ item: SettlementExpenseCalculation?, store: AppStore, settlement: SettlementStore) {
        present(store: store) { close in
            SettlementExpenseFormSheet(item: item, store: store, settlement: settlement, onClose: close)
        }
    }

    static func presentDetail(_ item: SettlementExpenseCalculation, store: AppStore) {
        present(store: store) { close in
            SettlementExpenseDetailSheet(item: item, onClose: close)
        }
    }

    static func presentVoid(_ item: SettlementExpenseCalculation, store: AppStore, settlement: SettlementStore) {
        present(store: store) { close in
            SettlementExpenseVoidSheet(item: item, store: store, settlement: settlement, onClose: close)
        }
    }

    private static func present<Content: View>(
        store: AppStore,
        @ViewBuilder content: (@escaping () -> Void) -> Content
    ) {
        let backdropGuard = ModalBackdropGuard()
        store.presentWindowModal(onBackdrop: { backdropGuard.attemptDismiss(defaultClose: {}) }) {
            // A late reply must not close a dialog that was opened after this one.
            let token = store.windowModalToken
            content { store.dismissWindowModal(matching: token) }
                .environment(\.modalBackdropGuard, backdropGuard)
                .id(token)
        }
    }
}

// MARK: - 新增 / 修改

struct SettlementExpenseFormSheet: View {
    let item: SettlementExpenseCalculation?
    @Bindable var store: AppStore
    let settlement: SettlementStore
    let onClose: () -> Void

    /// False until the user list has been read; the draft is empty before that.
    @State private var ready: Bool = false
    @State private var draft = SettlementExpenseDraft(users: [], today: "")
    @State private var baseline = SettlementExpenseDraft(users: [], today: "")
    /// The expense the draft was built from; replaced when the latest version is loaded after a conflict.
    @State private var source: SettlementExpenseCalculation?
    @State private var conflict: Bool = false
    @State private var busy: Bool = false
    @State private var errorText: String = ""
    @State private var confirmDiscard: Bool = false

    private var editing: Bool { item != nil }
    private var isDirty: Bool { draft != baseline }

    private func requestDismiss() {
        switch LinearModalDismissPolicy.resolve(busy: busy, confirmDiscard: confirmDiscard, isDirty: isDirty) {
        case .ignore: return
        case .cancelConfirmOverlay: confirmDiscard = false
        case .showConfirmOverlay: confirmDiscard = true
        case .close: onClose()
        }
    }

    var body: some View {
        let users = SettlementExpenseDraft.users(catalog: settlement.catalog?.users ?? [], editing: source)
        ZStack {
            LinearModalCard(
                title: editing ? "修改固定费用" : "新增固定费用",
                width: 500,
                closeDisabled: busy,
                onClose: requestDismiss
            ) {
                if ready {
                    form(users: users)
                        .disabled(busy)
                } else {
                    let error = settlement.error([.catalog])
                    LinearEmptyState(
                        icon: error.isEmpty ? "doc.text.magnifyingglass" : "exclamationmark.triangle",
                        message: error.isEmpty ? "正在读取…" : error,
                        retryLabel: error.isEmpty ? nil : "重试",
                        onRetry: { Task { await prepare() } }
                    )
                }
                if !errorText.isEmpty {
                    Text(errorText)
                        .font(DS.fontCompact)
                        .foregroundStyle(DS.bad)
                        .fixedSize(horizontal: false, vertical: true)
                }
            } footer: {
                Spacer()
                Button("取消", action: requestDismiss)
                    .buttonStyle(LinearButtonStyle(variant: .secondary))
                    .disabled(busy)
                if conflict {
                    Button("加载最新配置", action: loadLatest)
                        .buttonStyle(LinearButtonStyle(variant: .secondary))
                        .disabled(busy)
                }
                Button(busy ? "保存中…" : "保存") { Task { await submit() } }
                    .buttonStyle(LinearButtonStyle(variant: .primary))
                    .disabled(busy || !ready || !store.state.online)
            }

            if confirmDiscard {
                LinearDiscardConfirmOverlay(onKeep: { confirmDiscard = false }, onDiscard: onClose)
            }
        }
        .sub2opsDialogFocus(
            canBackdropDismiss: !busy && !isDirty && !confirmDiscard,
            onBackdrop: requestDismiss,
            onEscape: requestDismiss
        )
        .task { await prepare() }
    }

    @ViewBuilder
    private func form(users: [SettlementNamedRef]) -> some View {
        labeled("名称") {
            LinearTextField(text: $draft.name, prompt: "费用名称")
        }
        HStack(spacing: 10) {
            labeled("金额（元）") {
                LinearTextField(text: $draft.cost, prompt: "0.00")
            }
            labeled("日期") {
                LinearTextField(text: $draft.incurredOn, prompt: "YYYY-MM-DD")
            }
        }
        labeled("垫付人") {
            creditorSelect
        }
        participants(users)
        HStack(spacing: 10) {
            LinearSegmentedTabs(
                items: [
                    LinearTabItem(id: SettlementExpenseDraft.Mode.equal, label: "等额"),
                    LinearTabItem(id: SettlementExpenseDraft.Mode.custom, label: "自定义比例"),
                ],
                selection: draft.mode,
                onSelect: { draft.setMode($0, users: users) }
            )
            if draft.mode == .custom {
                let total = draft.totalHundredths
                Text(total.map { "合计 \(SettlementFormat.costInput($0))%" } ?? "请输入有效比例（最多两位小数）")
                    .font(DS.fontCompactMedium)
                    .monospacedDigit()
                    .foregroundStyle(total == 10_000 ? DS.good : DS.warn)
            }
        }
    }

    private func labeled<Content: View>(_ title: String, @ViewBuilder content: () -> Content) -> some View {
        VStack(alignment: .leading, spacing: 5) {
            Text(title).font(DS.fontCompactMedium).foregroundStyle(DS.muted)
            content()
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    private var creditorSelect: some View {
        let catalog = settlement.catalog?.users ?? []
        var options = catalog.map { (id: $0.id, name: $0.name) }
        // A creditor who is no longer an active user stays selectable on the expense that has them.
        if let source, !catalog.contains(where: { $0.id == source.expense.creditor_id }) {
            let name = source.creditor_name ?? "用户 #\(source.expense.creditor_id)"
            options.insert((id: source.expense.creditor_id, name: "\(name)（历史用户）"), at: 0)
        }
        let current = options.first { $0.id == draft.creditorId }?.name
        return LinearSelect(
            label: current ?? "请选择垫付人",
            accessibilityTitle: "垫付人",
            expandWidth: true,
            mutedLabel: current == nil,
            entries: options.map { option in
                LinearMenuEntry(id: "\(option.id)", title: option.name, checked: option.id == draft.creditorId) {
                    draft.creditorId = option.id
                }
            }
        )
    }

    private func participants(_ users: [SettlementNamedRef]) -> some View {
        VStack(alignment: .leading, spacing: 5) {
            HStack(spacing: 4) {
                Text("参与人 · 已选 \(draft.members.count)")
                    .font(DS.fontCompactMedium)
                    .foregroundStyle(DS.muted)
                Spacer()
                Button("全选") { draft.selectAll(users) }
                    .buttonStyle(LinearButtonStyle(variant: .ghost, compact: true))
                    .disabled(users.allSatisfy { draft.members[$0.id] != nil })
                Button("清空") { draft.members = [:] }
                    .buttonStyle(LinearButtonStyle(variant: .ghost, compact: true))
                    .disabled(draft.members.isEmpty)
            }
            ScrollView {
                VStack(spacing: 0) {
                    ForEach(users) { user in
                        participantRow(user)
                    }
                }
                .padding(.horizontal, 10)
                .padding(.vertical, 4)
            }
            .frame(height: min(CGFloat(max(users.count, 1)) * 34 + 8, 178))
            .linearSurface(.flat, radius: DS.cornerRadius, background: DS.surface)
        }
    }

    private func participantRow(_ user: SettlementNamedRef) -> some View {
        let percent = draft.members[user.id]
        return HStack(spacing: 6) {
            LinearCheckbox(isChecked: percent != nil, label: user.name) {
                draft.toggle(user.id)
            }
            Spacer(minLength: 8)
            if draft.mode == .custom, let percent {
                TrimmedEntryField(
                    value: percent,
                    prompt: "0.00",
                    height: 26,
                    borderColor: SettlementExpenseDraft.hundredths(percent) == nil ? DS.bad : DS.line
                ) { draft.members[user.id] = $0 }
                .accessibilityLabel("\(user.name)比例")
                .frame(width: 84)
                Text("%").font(DS.fontCompact).foregroundStyle(DS.muted)
            }
        }
        .frame(height: 34)
    }

    // MARK: Actions

    private func prepare() async {
        await settlement.refresh([.catalog])
        guard !ready, let users = settlement.catalog?.users else { return }
        let initial = item.map { SettlementExpenseDraft(expense: $0.expense) }
            ?? SettlementExpenseDraft(users: users, today: BeijingDateLogic.beijingDate())
        source = item
        draft = initial
        baseline = initial
        ready = true
    }

    private func loadLatest() {
        guard let source, let latest = settlement.expenses.first(where: { $0.id == source.id }),
              SettlementExpenseRules.actions(latest).contains(.edit)
        else {
            errorText = "费用已出单，不能修改"
            return
        }
        let next = SettlementExpenseDraft(expense: latest.expense)
        self.source = latest
        draft = next
        baseline = next
        conflict = false
        errorText = ""
    }

    private func submit() async {
        guard ready, !busy, store.state.online else { return }
        if let problem = draft.problem() {
            errorText = problem
            return
        }
        let connection = store.connectionKey
        busy = true
        errorText = ""
        defer { busy = false }
        do {
            try await settlement.mutateVoid(
                source == nil ? .post : .patch,
                source.map { SettlementPath.expense($0.id) } ?? SettlementPath.expenses,
                body: draft.body(version: source?.expense.version),
                refreshing: [.expenses]
            )
            guard store.connectionKey == connection else { return }
            store.showToast(source == nil ? "固定费用已新增" : "固定费用已修改")
            onClose()
        } catch {
            errorText = error.localizedDescription
            if source != nil, SettlementStore.isConflict(error) {
                conflict = true
                errorText += "。数据已更新，请加载最新配置后重试"
            }
        }
    }
}

// MARK: - 明细

struct SettlementExpenseDetailSheet: View {
    let item: SettlementExpenseCalculation
    let onClose: () -> Void

    var body: some View {
        let expense = item.expense
        LinearModalCard(title: "固定费用明细", width: 480, onClose: onClose) {
            HStack(alignment: .firstTextBaseline, spacing: 12) {
                VStack(alignment: .leading, spacing: 3) {
                    Text(expense.name)
                        .font(DS.fontSectionTitle)
                        .foregroundStyle(DS.ink)
                        .fixedSize(horizontal: false, vertical: true)
                    Text(expense.incurred_on)
                        .font(DS.fontCompact)
                        .monospacedDigit()
                        .foregroundStyle(DS.muted)
                }
                Spacer(minLength: 8)
                VStack(alignment: .trailing, spacing: 3) {
                    Text(SettlementFormat.money(expense.cost_fen))
                        .font(DS.fontSectionTitle)
                        .monospacedDigit()
                        .foregroundStyle(DS.ink)
                    SettlementStatusLabel(expense.status ?? "open")
                }
            }
            Text(
                "垫付人 \(item.creditor_name ?? SettlementFormat.placeholder) · "
                    + "分摊方式 \(SettlementExpenseRules.modeLabel(expense.allocation_mode)) · \(item.allocations.count) 人参与"
            )
            .font(DS.fontCompact)
            .foregroundStyle(DS.muted)

            LinearBoundedScrollView(maxHeight: 300) {
                VStack(spacing: 0) {
                    ForEach(Array(item.allocations.enumerated()), id: \.element.id) { index, share in
                        HStack(spacing: 8) {
                            Text(share.user_name ?? "用户 #\(share.user_id)")
                                .font(DS.fontBody)
                                .foregroundStyle(DS.ink)
                                .lineLimit(1)
                            if share.self_covered {
                                Text("自行承担").font(DS.fontPriorityMeta).foregroundStyle(DS.muted)
                            }
                            Spacer(minLength: 8)
                            Text(SettlementFormat.sharePercent(share))
                                .font(DS.fontCompact)
                                .monospacedDigit()
                                .foregroundStyle(DS.muted)
                            Text(SettlementFormat.shareMoney(share))
                                .font(DS.fontBodySemibold)
                                .monospacedDigit()
                                .foregroundStyle(DS.ink)
                                .frame(minWidth: 90, alignment: .trailing)
                        }
                        .padding(.vertical, 8)
                        if index < item.allocations.count - 1 {
                            Rectangle().fill(DS.hairline).frame(height: 1)
                        }
                    }
                }
            }
        } footer: {
            Spacer()
            Button("关闭", action: onClose)
                .buttonStyle(LinearButtonStyle(variant: .secondary))
        }
        .sub2opsDialogFocus(onBackdrop: onClose, onEscape: onClose)
    }
}

// MARK: - 作废

struct SettlementExpenseVoidSheet: View {
    let item: SettlementExpenseCalculation
    @Bindable var store: AppStore
    let settlement: SettlementStore
    let onClose: () -> Void

    @State private var busy: Bool = false
    @State private var errorText: String = ""

    /// The list entry as last read, so a conflict shows what the expense has become.
    private var current: SettlementExpenseCalculation {
        settlement.expenses.first { $0.id == item.id } ?? item
    }

    private func dismiss() {
        if !busy { onClose() }
    }

    var body: some View {
        let expense = current.expense
        let allowed = SettlementExpenseRules.actions(current).contains(.void)
        LinearModalCard(title: "作废重算", width: 440, closeDisabled: busy, onClose: dismiss) {
            Text("作废「\(expense.name)」本次结算？已报已付或结清的账目无法作废。")
                .font(DS.fontBody)
                .foregroundStyle(DS.ink)
                .fixedSize(horizontal: false, vertical: true)
            Text(
                "\(SettlementFormat.money(expense.cost_fen)) · 垫付人 \(current.creditor_name ?? SettlementFormat.placeholder) · "
                    + "\(current.allocations.count) 人参与 · \(SettlementFormat.statusLabel(expense.status ?? "open"))"
            )
            .font(DS.fontCompactMedium)
            .monospacedDigit()
            .foregroundStyle(DS.muted)
            if !errorText.isEmpty {
                Text(errorText)
                    .font(DS.fontCompact)
                    .foregroundStyle(DS.bad)
                    .fixedSize(horizontal: false, vertical: true)
            }
        } footer: {
            Spacer()
            Button("取消", action: dismiss)
                .buttonStyle(LinearButtonStyle(variant: .secondary))
                .disabled(busy)
            Button(busy ? "处理中…" : "确认作废") { Task { await submit() } }
                .buttonStyle(LinearButtonStyle(variant: .solidDanger))
                .disabled(busy || !allowed || !store.state.online)
        }
        .sub2opsDialogFocus(canBackdropDismiss: !busy, onBackdrop: dismiss, onEscape: dismiss)
    }

    private func submit() async {
        guard !busy, store.state.online, let settlementId = current.expense.settlement_id else { return }
        let connection = store.connectionKey
        busy = true
        errorText = ""
        defer { busy = false }
        do {
            try await settlement.mutateVoid(
                .post,
                SettlementPath.settlementVoid(settlementId),
                body: .object([:]),
                refreshing: SettlementExpenseRules.voidResources(loaded: settlement.loaded)
            )
            guard store.connectionKey == connection else { return }
            store.showToast("「\(item.expense.name)」已作废，可重新结算")
            onClose()
        } catch {
            errorText = error.localizedDescription
            if SettlementStore.isConflict(error) { errorText += "。数据已更新" }
        }
    }
}
