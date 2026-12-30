import SwiftUI

// Pieces shared by the dialogs of the settlement page.

/// Opens the dialogs of the page. Closing goes through the modal token, so a dialog that
/// finishes late cannot close another one that replaced it.
@MainActor
enum SettlementModal {
    static func present<Content: View>(
        store: AppStore,
        @ViewBuilder content: (_ dismiss: @escaping () -> Void) -> Content
    ) {
        let backdropGuard = ModalBackdropGuard()
        store.presentWindowModal(onBackdrop: { backdropGuard.attemptDismiss(defaultClose: {}) }) {
            let token = store.windowModalToken
            content { store.dismissWindowModal(matching: token) }
                .environment(\.modalBackdropGuard, backdropGuard)
                // A dialog opened from another one starts with state of its own.
                .id(token)
        }
    }

    /// Like `present`, but shows the content only once the shared data it reads has arrived and no
    /// earlier write is still being re-read. `content` runs then, so it should look its record up again;
    /// `refusal` says why that record cannot be opened any more, if so.
    static func present<Content: View>(
        _ title: String,
        needs resources: Set<SettlementStore.Resource>,
        store: AppStore,
        settlement: SettlementStore,
        refusal: @escaping () -> String? = { nil },
        @ViewBuilder content: @escaping (_ dismiss: @escaping () -> Void) -> Content
    ) {
        present(store: store) { dismiss in
            SettlementModalGate(
                title: title, resources: resources, settlement: settlement, refusal: refusal, dismiss: dismiss
            ) {
                content(dismiss)
            }
        }
    }
}

/// Stand-in of a dialog whose shared data is not read yet, or older than the last write.
private struct SettlementModalGate<Content: View>: View {
    var title: String
    var resources: Set<SettlementStore.Resource>
    var settlement: SettlementStore
    var refusal: () -> String?
    var dismiss: () -> Void
    @ViewBuilder var content: () -> Content
    /// Once shown, the content stays: its own write starts the next re-read just before it closes.
    @State private var shown = false

    var body: some View {
        let ready = settlement.hasLoaded(resources) && settlement.openRereads == 0
        let refused = !shown && ready ? refusal() : nil
        if let refused {
            SettlementSheet(title: title, width: 440, closeLabel: "关闭", onClose: dismiss) {
                SettlementNotice(refused, tone: .warning)
            }
        } else if shown || ready {
            content().onAppear { shown = true }
        } else {
            SettlementSheet(title: title, width: 440, closeLabel: "关闭", onClose: dismiss) {
                SettlementReadState(
                    error: settlement.error(resources),
                    loading: settlement.isLoading(resources) || settlement.openRereads > 0,
                    retry: { Task { await settlement.loadIfNeeded(resources) } }
                )
            }
            .task { await settlement.loadIfNeeded(resources) }
        }
    }
}

/// Dialog frame: a scrolling body, the error pinned under it, a busy lock and the shared
/// discard confirmation in front of every way to close it.
struct SettlementSheet<Content: View, Note: View, Actions: View>: View {
    var title: String
    var subtitle: String?
    var width: CGFloat
    var maxHeight: CGFloat
    var busy: Bool
    var dirty: Bool
    var error: String
    var closeLabel: String
    var onBack: (() -> Void)?
    var onClose: () -> Void
    private let content: Content
    private let note: Note
    private let actions: Actions
    /// The way out that waits for the discard confirmation.
    @State private var pendingExit: (() -> Void)?
    @State private var contentHeight: CGFloat?

    /// `onBack` leads to the step this one was opened from; the close button and Escape take it.
    /// `note` sits at the leading end of the footer, `actions` after the close button.
    init(
        title: String,
        subtitle: String? = nil,
        width: CGFloat,
        maxHeight: CGFloat = 560,
        busy: Bool = false,
        dirty: Bool = false,
        error: String = "",
        closeLabel: String = "取消",
        onBack: (() -> Void)? = nil,
        onClose: @escaping () -> Void,
        @ViewBuilder content: () -> Content,
        @ViewBuilder note: () -> Note = { EmptyView() },
        @ViewBuilder actions: () -> Actions = { EmptyView() }
    ) {
        self.title = title
        self.subtitle = subtitle
        self.width = width
        self.maxHeight = maxHeight
        self.busy = busy
        self.dirty = dirty
        self.error = error
        self.closeLabel = closeLabel
        self.onBack = onBack
        self.onClose = onClose
        self.content = content()
        self.note = note()
        self.actions = actions()
    }

    var body: some View {
        ZStack {
            LinearModalCard(
                title: title,
                subtitle: subtitle,
                width: width,
                closeDisabled: busy,
                onClose: { leave(by: onClose) }
            ) {
                // `LinearBoundedScrollView` swaps view identity once its content outgrows it, which would
                // drop focus while these forms grow, so the body stays one scroll view of measured height.
                ScrollView {
                    VStack(alignment: .leading, spacing: 14) { content }
                        // Keeps focus rings inside the clip of the scrolling body.
                        .padding(2)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .onGeometryChange(for: CGFloat.self) { $0.size.height } action: { contentHeight = $0 }
                }
                .frame(maxHeight: min(contentHeight ?? maxHeight, maxHeight))
                if !error.isEmpty { SettlementNotice(error, tone: .error) }
            } footer: {
                note
                Spacer(minLength: 0)
                Button(onBack == nil ? closeLabel : "返回") { leave(by: onBack ?? onClose) }
                    .buttonStyle(LinearButtonStyle(variant: .secondary))
                    .disabled(busy)
                actions
            }
            if let pendingExit {
                LinearDiscardConfirmOverlay(
                    onKeep: { self.pendingExit = nil },
                    onDiscard: {
                        self.pendingExit = nil
                        pendingExit()
                    }
                )
            }
        }
        .sub2opsDialogFocus(
            canBackdropDismiss: !busy && !dirty,
            onBackdrop: { leave(by: onClose) },
            onEscape: { leave(by: onBack ?? onClose) }
        )
    }

    private func leave(by exit: @escaping () -> Void) {
        switch LinearModalDismissPolicy.resolve(busy: busy, confirmDiscard: pendingExit != nil, isDirty: dirty) {
        case .ignore: return
        case .cancelConfirmOverlay: pendingExit = nil
        case .showConfirmOverlay: pendingExit = exit
        case .close: exit()
        }
    }
}

// MARK: - Fields

struct SettlementField<Content: View>: View {
    private let title: String
    private let content: Content

    init(_ title: String, @ViewBuilder content: () -> Content) {
        self.title = title
        self.content = content()
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 5) {
            Text(title).font(DS.fontCompactMedium).foregroundStyle(DS.muted)
            content
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }
}

/// 垫付人 choice. The creditor on record stays selectable as 历史用户 after leaving the catalog.
struct SettlementCreditorSelect: View {
    var selection: Int
    var users: [SettlementNamedRef]
    var recordedId: Int?
    var recordedName: String?
    var disabled = false
    var onSelect: @MainActor @Sendable (Int) -> Void

    var body: some View {
        let options = Self.options(users: users, recordedId: recordedId, recordedName: recordedName)
        let current = options.first { $0.id == selection }?.name
        LinearSelect(
            label: current ?? "请选择垫付人",
            accessibilityTitle: "垫付人",
            expandWidth: true,
            mutedLabel: current == nil,
            disabled: disabled,
            entries: options.map { user in
                LinearMenuEntry(id: "\(user.id)", title: user.name, checked: user.id == selection) {
                    onSelect(user.id)
                }
            }
        )
    }

    nonisolated static func options(
        users: [SettlementNamedRef],
        recordedId: Int?,
        recordedName: String?
    ) -> [SettlementNamedRef] {
        guard let recordedId, !users.contains(where: { $0.id == recordedId }) else { return users }
        return [SettlementNamedRef(id: recordedId, name: "\(recordedName ?? "用户 #\(recordedId)")（历史用户）")] + users
    }
}

/// Bounded checkbox list under its title, the number of picked rows, 全选 and 清空.
struct SettlementPicker<Search: View, Rows: View>: View {
    private let title: String
    private let picked: Int
    private let allPicked: Bool
    private let height: CGFloat
    private let onPickAll: () -> Void
    private let onClear: () -> Void
    private let search: Search
    private let rows: Rows

    /// `height` is what the rows need; the list scrolls once that exceeds its limit.
    init(
        _ title: String,
        picked: Int,
        allPicked: Bool,
        height: CGFloat,
        onPickAll: @escaping () -> Void,
        onClear: @escaping () -> Void,
        @ViewBuilder search: () -> Search = { EmptyView() },
        @ViewBuilder rows: () -> Rows
    ) {
        self.title = title
        self.picked = picked
        self.allPicked = allPicked
        self.height = height
        self.onPickAll = onPickAll
        self.onClear = onClear
        self.search = search()
        self.rows = rows()
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 5) {
            HStack(spacing: 4) {
                Text("\(title) · 已选 \(picked)")
                    .font(DS.fontCompactMedium)
                    .foregroundStyle(DS.muted)
                Spacer()
                Button("全选", action: onPickAll)
                    .buttonStyle(LinearButtonStyle(variant: .ghost, compact: true))
                    .disabled(allPicked)
                Button("清空", action: onClear)
                    .buttonStyle(LinearButtonStyle(variant: .ghost, compact: true))
                    .disabled(picked == 0)
            }
            search
            if height > 0 {
                ScrollView {
                    VStack(alignment: .leading, spacing: 0) { rows }
                        .padding(.horizontal, 10)
                        .padding(.vertical, 4)
                }
                .frame(height: min(height + 8, 188))
                .linearSurface(.flat, radius: DS.cornerRadius, background: DS.surface)
            }
        }
    }
}

/// Title row that folds the block under it, with an optional second line.
struct SettlementDisclosureHeader: View {
    var title: String
    var detail: String?
    var expanded: Bool
    var action: () -> Void

    var body: some View {
        Button(action: action) {
            HStack(spacing: 8) {
                VStack(alignment: .leading, spacing: 2) {
                    Text(title)
                        .font(DS.fontBodySemibold)
                        .foregroundStyle(DS.ink)
                    if let detail {
                        Text(detail)
                            .font(DS.fontCompact)
                            .monospacedDigit()
                            .foregroundStyle(DS.muted)
                    }
                }
                .lineLimit(1)
                Spacer(minLength: 8)
                Image(systemName: expanded ? "chevron.up" : "chevron.down")
                    .font(DS.iconFont(11, weight: .semibold))
                    .foregroundStyle(DS.muted)
            }
        }
        .buttonStyle(.linearPlain)
        .accessibilityValue(expanded ? "已展开" : "已收起")
    }
}

// MARK: - Confirmation

/// What a confirmation shows and sends.
struct SettlementConfirmRequest: Equatable {
    var message: String
    var facts: [SettlementFact]
    var path: String
    var body: [String: JSONValue]
}

/// The question of a confirmation above the figures of what it acts on.
struct SettlementConfirmMessage: View {
    var message: String
    var facts: [SettlementFact]

    var body: some View {
        Text(verbatim: message)
            .font(DS.fontBodyMedium)
            .foregroundStyle(DS.ink)
            .fixedSize(horizontal: false, vertical: true)
        if !facts.isEmpty {
            VStack(alignment: .leading, spacing: 6) {
                ForEach(Array(facts.enumerated()), id: \.offset) { _, fact in
                    SettlementFactRow(fact.label, fact.value)
                }
            }
            .padding(12)
            .linearSurface(.flat, radius: DS.panelRadius, background: DS.surfaceSubtle)
        }
    }
}

/// Confirms one write on an order, a deletion job or a settled record.
///
/// `request` is evaluated on every render, so the re-read after a conflict replaces the figures
/// in place and the next confirmation sends the version or digest that is on screen. It returns
/// nil once the record no longer waits for this action.
struct SettlementConfirmSheet: View {
    let store: AppStore
    let settlement: SettlementStore
    let title: String
    let confirmLabel: String
    var dismissLabel = "取消"
    var destructive = false
    /// Adds the optional note and transfer reference of a netting payment.
    var collectsMemo = false
    let refreshing: Set<SettlementStore.Resource>
    let doneMessage: String
    let request: @MainActor () -> SettlementConfirmRequest?
    let onClose: () -> Void

    @State private var note = ""
    @State private var reference = ""
    @State private var busy = false
    @State private var errorText = ""
    @State private var conflicted = false

    /// Limits of the server, counted in characters as it counts them.
    nonisolated static func memoError(note: String, reference: String) -> String? {
        if note.unicodeScalars.count > 500 { return "备注不能超过 500 个字符" }
        if reference.unicodeScalars.count > 128 { return "转账凭证编号不能超过 128 个字符" }
        return nil
    }

    /// The request body with the memo fields that were filled in.
    nonisolated static func body(_ base: [String: JSONValue], note: String, reference: String) -> JSONValue {
        var body = base
        if !note.isEmpty { body["note"] = .string(note) }
        if !reference.isEmpty { body["reference"] = .string(reference) }
        return .object(body)
    }

    var body: some View {
        let current = request()
        let memoError = Self.memoError(note: note, reference: reference)
        SettlementSheet(
            title: title,
            width: 460,
            busy: busy,
            dirty: !note.isEmpty || !reference.isEmpty,
            error: memoError ?? errorText,
            closeLabel: dismissLabel,
            onClose: onClose
        ) {
            if let current {
                SettlementConfirmMessage(message: current.message, facts: current.facts)
            } else {
                Text("该项已处理或已变化，无需再确认")
                    .font(DS.fontBody)
                    .foregroundStyle(DS.muted)
            }
            if collectsMemo { memoFields }
            if conflicted, current != nil {
                SettlementNotice("数据已更新，请核对后再确认", tone: .warning)
            }
        } actions: {
            Button(busy ? "处理中…" : confirmLabel) {
                guard let current else { return }
                Task { await submit(current) }
            }
            .buttonStyle(LinearButtonStyle(variant: destructive ? .solidDanger : .primary))
            .disabled(busy || current == nil || memoError != nil || !store.state.online)
        }
    }

    @ViewBuilder
    private var memoFields: some View {
        SettlementField("备注（选填）") {
            LinearTextEditor(text: $note, font: DS.fontBody, minHeight: 60, maxHeight: 60, disabled: busy)
                .accessibilityLabel("备注（选填）")
        }
        SettlementField("转账凭证编号（选填）") {
            LinearTextField(text: $reference, prompt: "", disabled: busy)
                .accessibilityLabel("转账凭证编号（选填）")
        }
    }

    private func submit(_ current: SettlementConfirmRequest) async {
        guard !busy else { return }
        let connection = store.connectionKey
        busy = true
        errorText = ""
        conflicted = false
        defer { busy = false }
        do {
            try await settlement.mutateVoid(
                .post,
                current.path,
                body: Self.body(current.body, note: note, reference: reference),
                refreshing: refreshing
            )
            guard store.connectionKey == connection else { return }
            onClose()
            store.showToast(doneMessage)
        } catch {
            errorText = error.localizedDescription
            conflicted = SettlementStore.isConflict(error)
        }
    }
}
