import SwiftUI

/// Dialogs of the fixed-expense list.
@MainActor
enum SettlementExpenseDialogs {
    static func presentForm(_ item: SettlementExpenseCalculation?, store: AppStore, settlement: SettlementStore) {
        guard let item else {
            SettlementModal.present(store: store) { dismiss in
                SettlementExpenseFormSheet(item: nil, store: store, settlement: settlement, onClose: dismiss)
            }
            return
        }
        let latest = { settlement.expenses.first { $0.id == item.id } }
        SettlementModal.present(
            "修改固定费用",
            needs: [.expenses],
            store: store,
            settlement: settlement,
            refusal: {
                guard let latest = latest() else { return "该费用已不存在" }
                return SettlementExpenseRules.actions(latest).contains(.edit) ? nil : "费用已出单，不能修改"
            }
        ) { dismiss in
            SettlementExpenseFormSheet(
                item: latest() ?? item,
                store: store,
                settlement: settlement,
                onClose: dismiss
            )
        }
    }

    static func presentDetail(_ item: SettlementExpenseCalculation, store: AppStore) {
        SettlementModal.present(store: store) { dismiss in
            SettlementSheet(title: "固定费用明细", width: 680, closeLabel: "关闭", onClose: dismiss) {
                SettlementSnapshotView(source: .expense(item))
            }
        }
    }

    static func presentVoid(_ item: SettlementExpenseCalculation, store: AppStore, settlement: SettlementStore) {
        SettlementModal.present(store: store) { dismiss in
            SettlementConfirmSheet(
                store: store,
                settlement: settlement,
                title: "作废重算",
                confirmLabel: "确认作废",
                destructive: true,
                refreshing: SettlementExpenseRules.voidResources(loaded: settlement.loaded),
                doneMessage: "「\(item.expense.name)」已作废，可重新结算",
                request: { SettlementExpenseRules.voidRequest(expenseId: item.id, in: settlement.expenses) },
                onClose: dismiss
            )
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

    private var editing: Bool { item != nil }

    var body: some View {
        let users = SettlementExpenseDraft.users(catalog: settlement.catalog?.users ?? [], editing: source)
        SettlementSheet(
            title: editing ? "修改固定费用" : "新增固定费用",
            width: 500,
            busy: busy,
            dirty: draft != baseline,
            error: errorText,
            onClose: onClose
        ) {
            if ready {
                form(users: users).disabled(busy)
            } else {
                let error = settlement.error([.catalog])
                SettlementReadState(error: error, loading: error.isEmpty, retry: { Task { await prepare() } })
            }
        } actions: {
            if conflict {
                Button("加载最新配置", action: loadLatest)
                    .buttonStyle(LinearButtonStyle(variant: .secondary))
                    .disabled(busy)
            }
            Button(busy ? "保存中…" : "保存") { Task { await submit() } }
                .buttonStyle(LinearButtonStyle(variant: .primary))
                .disabled(busy || !ready || !store.state.online)
        }
        .task { await prepare() }
    }

    @ViewBuilder
    private func form(users: [SettlementNamedRef]) -> some View {
        SettlementField("名称") {
            LinearTextField(text: $draft.name, prompt: "费用名称")
        }
        HStack(alignment: .top, spacing: 12) {
            SettlementField("金额（元）") {
                LinearTextField(text: $draft.cost, prompt: "0.00")
            }
            SettlementField("日期") {
                LinearTextField(text: $draft.incurredOn, prompt: "YYYY-MM-DD")
            }
        }
        SettlementField("垫付人") {
            SettlementCreditorSelect(
                selection: draft.creditorId,
                users: settlement.catalog?.users ?? [],
                recordedId: source?.expense.creditor_id,
                recordedName: source?.creditor_name
            ) { draft.creditorId = $0 }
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

    private func participants(_ users: [SettlementNamedRef]) -> some View {
        SettlementPicker(
            "参与人",
            picked: draft.members.count,
            allPicked: users.allSatisfy { draft.members[$0.id] != nil },
            height: CGFloat(users.count) * 34,
            onPickAll: { draft.selectAll(users) },
            onClear: { draft.members = [:] }
        ) {
            ForEach(users) { participantRow($0) }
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
                refreshing: [.expenses],
                waitForRefresh: false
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
