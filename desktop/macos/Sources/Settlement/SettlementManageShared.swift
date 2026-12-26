import SwiftUI

// Pieces shared by the blocks of the 管理 tab.

/// Search and status filter above a manage list.
struct SettlementManageToolbar: View {
    @Binding var query: String
    let prompt: String
    @Binding var filter: String
    let filters: [(value: String, label: String)]
    let summary: String

    var body: some View {
        HStack(spacing: 8) {
            LinearSearchField(
                text: $query,
                prompt: prompt,
                height: DS.controlHeightCompact,
                width: 240,
                compactFont: true
            )
            LinearSelect(
                selection: $filter,
                options: filters,
                accessibilityTitle: "状态筛选",
                height: DS.controlHeightCompact,
                width: 132,
                compactFont: true
            )
            Spacer(minLength: 8)
            Text(summary)
                .font(DS.fontCompactMedium)
                .monospacedDigit()
                .foregroundStyle(DS.muted)
        }
    }

    /// Case-insensitive match of a trimmed query against the searchable text of a row.
    nonisolated static func matches(_ text: String, query: String) -> Bool {
        let needle = query.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        return needle.isEmpty || text.lowercased().contains(needle)
    }
}

/// Bordered list whose rows are separated by hairlines, with an optional table header.
struct SettlementManageList<Item: Identifiable, Header: View, Row: View>: View {
    let items: [Item]
    let emptyText: String
    private let header: Header
    private let row: (Item) -> Row

    init(
        items: [Item],
        emptyText: String,
        @ViewBuilder header: () -> Header = { EmptyView() },
        @ViewBuilder row: @escaping (Item) -> Row
    ) {
        self.items = items
        self.emptyText = emptyText
        self.header = header()
        self.row = row
    }

    var body: some View {
        VStack(spacing: 0) {
            if Header.self != EmptyView.self {
                header
                    .font(DS.fontTableHeader)
                    .foregroundStyle(DS.muted)
                    .padding(.horizontal, 14)
                    .frame(height: DS.tableHeaderHeight)
                    .background(DS.surfaceSubtle)
                Rectangle().fill(DS.line).frame(height: 1)
            }
            if items.isEmpty {
                LinearEmptyState(icon: "doc.text", message: emptyText)
            } else {
                LazyVStack(spacing: 0) {
                    ForEach(items) { item in
                        SettlementManageRow(isLast: item.id == items.last?.id) { row(item) }
                    }
                }
            }
        }
        .linearSurface(.flat, radius: DS.cardRadius, background: DS.surface)
    }
}

private struct SettlementManageRow<Content: View>: View {
    let isLast: Bool
    @ViewBuilder let content: Content
    @State private var hovered = false

    var body: some View {
        content
            .padding(.horizontal, 14)
            .padding(.vertical, 11)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(hovered ? DS.rowHover : DS.clear)
            .onHover { hovered = $0 }
            .overlay(alignment: .bottom) {
                if !isLast {
                    Rectangle().fill(DS.hairline).frame(height: 0.5)
                }
            }
    }
}

struct SettlementManageFact: Equatable, Sendable {
    var label: String
    var value: String
    var warns = false
}

/// Label and value pairs that wrap onto as many lines as they need.
struct SettlementManageFacts: View {
    let facts: [SettlementManageFact]

    var body: some View {
        FlowLayout(horizontalSpacing: 16, verticalSpacing: 6) {
            ForEach(Array(facts.enumerated()), id: \.offset) { _, fact in
                HStack(spacing: 5) {
                    Text(fact.label).foregroundStyle(DS.muted)
                    Text(verbatim: fact.value).foregroundStyle(fact.warns ? DS.warn : DS.ink)
                }
                .font(DS.fontCompact)
                .monospacedDigit()
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }
}

/// An error or warning with its icon, so it does not rely on color alone.
struct SettlementManageNotice: View {
    let text: String
    var tone: Color = DS.bad

    var body: some View {
        HStack(alignment: .firstTextBaseline, spacing: 5) {
            Image(systemName: "exclamationmark.triangle")
                .font(DS.iconFont(11, weight: .medium))
            Text(verbatim: text)
                .font(DS.fontCompact)
                .textSelection(.enabled)
                .fixedSize(horizontal: false, vertical: true)
        }
        .foregroundStyle(tone)
        .accessibilityElement(children: .combine)
    }
}

// MARK: - Confirmation

/// What a confirmation shows and sends.
struct SettlementManageRequest: Equatable {
    var message: String
    var facts: [SettlementManageFact]
    var path: String
    var body: [String: JSONValue]
}

/// Confirms one write of the manage tab.
///
/// `request` is evaluated on every render, so the re-read after a conflict replaces the figures
/// in place and the next confirmation sends the version or digest that is on screen. It returns
/// nil once the record no longer waits for this action.
struct SettlementManageConfirmSheet: View {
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
    let request: @MainActor () -> SettlementManageRequest?
    let onClose: () -> Void

    @State private var note = ""
    @State private var reference = ""
    @State private var busy = false
    @State private var errorText = ""
    @State private var conflicted = false
    @State private var confirmDiscard = false

    static func present(
        store: AppStore,
        @ViewBuilder content: (_ dismiss: @escaping () -> Void) -> some View
    ) {
        let backdropGuard = ModalBackdropGuard()
        let dismiss = { store.dismissWindowModal() }
        store.presentWindowModal(onBackdrop: {
            backdropGuard.attemptDismiss(defaultClose: { store.dismissWindowModal() })
        }) {
            content(dismiss)
                .environment(\.modalBackdropGuard, backdropGuard)
        }
    }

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

    private var isDirty: Bool { !note.isEmpty || !reference.isEmpty }

    var body: some View {
        let current = request()
        let memoError = Self.memoError(note: note, reference: reference)
        ZStack {
            LinearModalCard(title: title, width: 460, closeDisabled: busy, onClose: requestDismiss) {
                if let current {
                    Text(verbatim: current.message)
                        .font(DS.fontBodyMedium)
                        .foregroundStyle(DS.ink)
                        .fixedSize(horizontal: false, vertical: true)
                    if !current.facts.isEmpty {
                        LinearBoundedScrollView(maxHeight: 220) { factRows(current.facts) }
                    }
                } else {
                    Text("该项已处理或已变化，无需再确认")
                        .font(DS.fontBody)
                        .foregroundStyle(DS.muted)
                }
                if collectsMemo { memoFields }
                if let memoError { SettlementManageNotice(text: memoError) }
                if !errorText.isEmpty { SettlementManageNotice(text: errorText) }
                if conflicted {
                    Text("数据已更新，请核对后再确认")
                        .font(DS.fontCompact)
                        .foregroundStyle(DS.warn)
                }
            } footer: {
                Spacer()
                Button(dismissLabel, action: requestDismiss)
                    .buttonStyle(LinearButtonStyle(variant: .secondary))
                    .disabled(busy)
                Button(busy ? "处理中…" : confirmLabel) {
                    guard let current else { return }
                    Task { await submit(current) }
                }
                .buttonStyle(LinearButtonStyle(variant: destructive ? .solidDanger : .primary))
                .disabled(busy || current == nil || memoError != nil || !store.state.online)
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
    }

    private func factRows(_ facts: [SettlementManageFact]) -> some View {
        VStack(alignment: .leading, spacing: 6) {
            ForEach(Array(facts.enumerated()), id: \.offset) { _, fact in
                HStack(alignment: .firstTextBaseline, spacing: 12) {
                    Text(verbatim: fact.label)
                        .foregroundStyle(DS.muted)
                        .fixedSize(horizontal: false, vertical: true)
                    Spacer(minLength: 8)
                    Text(verbatim: fact.value)
                        .foregroundStyle(DS.ink)
                        .monospacedDigit()
                        .multilineTextAlignment(.trailing)
                }
                .font(DS.fontCompact)
            }
        }
        .padding(12)
        .frame(maxWidth: .infinity, alignment: .leading)
        .linearSurface(.flat, radius: DS.panelRadius, background: DS.surfaceSubtle)
    }

    @ViewBuilder
    private var memoFields: some View {
        VStack(alignment: .leading, spacing: 5) {
            Text("备注（选填）").font(DS.fontCompactMedium).foregroundStyle(DS.muted)
            LinearTextEditor(text: $note, font: DS.fontBody, minHeight: 60, maxHeight: 60, disabled: busy)
                .accessibilityLabel("备注（选填）")
        }
        VStack(alignment: .leading, spacing: 5) {
            Text("转账凭证编号（选填）").font(DS.fontCompactMedium).foregroundStyle(DS.muted)
            LinearTextField(text: $reference, prompt: "", disabled: busy)
                .accessibilityLabel("转账凭证编号（选填）")
        }
    }

    private func requestDismiss() {
        switch LinearModalDismissPolicy.resolve(busy: busy, confirmDiscard: confirmDiscard, isDirty: isDirty) {
        case .ignore: return
        case .cancelConfirmOverlay: confirmDiscard = false
        case .showConfirmOverlay: confirmDiscard = true
        case .close: onClose()
        }
    }

    private func submit(_ current: SettlementManageRequest) async {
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
