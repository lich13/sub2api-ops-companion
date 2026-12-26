import SwiftUI

/// Opens the dialogs of the account cost block. Closing goes through the modal token, so a
/// dialog that finishes late cannot close another one that replaced it.
@MainActor
enum SettlementCycleModal {
    private final class Ticket {
        var token: UInt64 = 0
    }

    static func present<Content: View>(
        store: AppStore,
        @ViewBuilder content: (_ dismiss: @escaping () -> Void) -> Content
    ) {
        let backdropGuard = ModalBackdropGuard()
        let ticket = Ticket()
        let dismiss: () -> Void = { store.dismissWindowModal(matching: ticket.token) }
        ticket.token = store.presentWindowModal(onBackdrop: {
            backdropGuard.attemptDismiss(defaultClose: dismiss)
        }) {
            content(dismiss).environment(\.modalBackdropGuard, backdropGuard)
        }
    }

    /// Like `present`, but shows the content only once the shared data it reads has arrived.
    static func present<Content: View>(
        _ title: String,
        needs resources: Set<SettlementStore.Resource>,
        store: AppStore,
        settlement: SettlementStore,
        @ViewBuilder content: @escaping (_ dismiss: @escaping () -> Void) -> Content
    ) {
        present(store: store) { dismiss in
            SettlementCycleGate(title: title, resources: resources, settlement: settlement, dismiss: dismiss) {
                content(dismiss)
            }
        }
    }
}

/// 正在加载基础数据 / 基础数据加载失败 stand-in of a dialog whose shared data is not read yet.
struct SettlementCycleGate<Content: View>: View {
    var title: String
    var resources: Set<SettlementStore.Resource>
    var settlement: SettlementStore
    var dismiss: () -> Void
    @ViewBuilder var content: () -> Content

    var body: some View {
        if settlement.hasLoaded(resources) {
            content()
        } else {
            let error = settlement.error(resources)
            let loading = settlement.isLoading(resources)
            LinearModalCard(title: title, width: 440, onClose: dismiss) {
                LinearEmptyState(
                    icon: error.isEmpty || loading ? "doc.text.magnifyingglass" : "exclamationmark.triangle",
                    message: error.isEmpty || loading ? "正在加载基础数据" : "基础数据加载失败：\(error)"
                )
            } footer: {
                Spacer()
                Button("关闭", action: dismiss)
                    .buttonStyle(LinearButtonStyle(variant: .secondary))
                if !error.isEmpty {
                    Button("重试") { Task { await settlement.loadIfNeeded(resources) } }
                        .buttonStyle(LinearButtonStyle(variant: .primary))
                        .disabled(loading)
                }
            }
            .sub2opsDialogFocus(onEscape: dismiss)
            .task { await settlement.loadIfNeeded(resources) }
        }
    }
}

/// Dialog frame with a scrolling body, a busy lock and the shared discard confirmation.
struct SettlementCycleSheet<Content: View, Footer: View>: View {
    var title: String
    var subtitle: String?
    var width: CGFloat
    var maxHeight: CGFloat
    var busy: Bool
    var dirty: Bool
    var onClose: () -> Void
    private let content: Content
    private let footer: Footer
    @State private var confirmDiscard = false
    @State private var contentHeight: CGFloat?

    init(
        title: String,
        subtitle: String? = nil,
        width: CGFloat,
        maxHeight: CGFloat = 560,
        busy: Bool = false,
        dirty: Bool = false,
        onClose: @escaping () -> Void,
        @ViewBuilder content: () -> Content,
        @ViewBuilder footer: () -> Footer
    ) {
        self.title = title
        self.subtitle = subtitle
        self.width = width
        self.maxHeight = maxHeight
        self.busy = busy
        self.dirty = dirty
        self.onClose = onClose
        self.content = content()
        self.footer = footer()
    }

    var body: some View {
        ZStack {
            LinearModalCard(
                title: title,
                subtitle: subtitle,
                width: width,
                closeDisabled: busy,
                onClose: requestClose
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
            } footer: {
                footer
            }
            if confirmDiscard {
                LinearDiscardConfirmOverlay(onKeep: { confirmDiscard = false }, onDiscard: onClose)
            }
        }
        .sub2opsDialogFocus(
            canBackdropDismiss: !busy && !dirty,
            onBackdrop: requestClose,
            onEscape: requestClose
        )
    }

    private func requestClose() {
        switch LinearModalDismissPolicy.resolve(busy: busy, confirmDiscard: confirmDiscard, isDirty: dirty) {
        case .ignore: return
        case .cancelConfirmOverlay: confirmDiscard = false
        case .showConfirmOverlay: confirmDiscard = true
        case .close: onClose()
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

struct SettlementCycleField<Content: View>: View {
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

/// A one-paragraph message; errors and warnings carry an icon besides their color.
struct SettlementCycleNotice: View {
    enum Tone {
        case error
        case warning
        case hint
    }

    private let text: String
    private let tone: Tone

    init(_ text: String, tone: Tone) {
        self.text = text
        self.tone = tone
    }

    var body: some View {
        HStack(alignment: .firstTextBaseline, spacing: 5) {
            if tone != .hint {
                Image(systemName: "exclamationmark.triangle")
                    .font(DS.iconFont(11, weight: .medium))
            }
            Text(text)
                .font(DS.fontCompact)
                .textSelection(.enabled)
                .fixedSize(horizontal: false, vertical: true)
        }
        .foregroundStyle(tone == .error ? DS.bad : (tone == .warning ? DS.warn : DS.muted))
    }
}

/// 垫付人 choice. The creditor on record stays selectable as 历史用户 after leaving the catalog.
struct SettlementCreditorSelect: View {
    var selection: Int
    var users: [SettlementNamedRef]
    var recordedId: Int?
    var recordedName: String?
    var disabled: Bool
    var onSelect: @MainActor @Sendable (Int) -> Void

    var body: some View {
        let options = Self.options(users: users, recordedId: recordedId, recordedName: recordedName)
        LinearSelect(
            label: options.first { $0.id == selection }?.name ?? "请选择",
            accessibilityTitle: "垫付人",
            expandWidth: true,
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
