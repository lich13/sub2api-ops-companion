import AppKit
import SwiftUI

public struct LinearModalCard<BodyContent: View, FooterContent: View>: View {
    public let title: String
    public var subtitle: String?
    public var width: CGFloat
    public var closeDisabled: Bool
    public let onClose: () -> Void
    private let bodyContent: BodyContent
    private let footerContent: FooterContent

    public init(
        title: String,
        subtitle: String? = nil,
        width: CGFloat = 540,
        closeDisabled: Bool = false,
        onClose: @escaping () -> Void,
        @ViewBuilder content: () -> BodyContent,
        @ViewBuilder footer: () -> FooterContent
    ) {
        self.title = title
        self.subtitle = subtitle
        self.width = width
        self.closeDisabled = closeDisabled
        self.onClose = onClose
        self.bodyContent = content()
        self.footerContent = footer()
    }

    public var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            HStack(alignment: .top, spacing: 12) {
                VStack(alignment: .leading, spacing: 4) {
                    Text(title)
                        .font(DS.fontDialogTitle)
                        .foregroundStyle(DS.ink)
                    if let subtitle, !subtitle.isEmpty {
                        Text(subtitle)
                            .font(DS.fontCompactMedium)
                            .monospacedDigit()
                            .foregroundStyle(DS.muted)
                            .lineLimit(1)
                    }
                }
                Spacer(minLength: 8)
                LinearIconButton(
                    systemName: "xmark",
                    label: "关闭\(title)",
                    size: 13,
                    boxSize: 28,
                    disabled: closeDisabled,
                    action: onClose
                )
            }
            .padding(.horizontal, 20)
            .padding(.vertical, 16)

            Rectangle().fill(DS.hairline).frame(height: 1)

            VStack(alignment: .leading, spacing: 14) {
                bodyContent
            }
            .padding(.horizontal, 20)
            .padding(.vertical, 18)

            Rectangle().fill(DS.hairline).frame(height: 1)

            HStack(spacing: 8) {
                footerContent
            }
            .padding(.horizontal, 20)
            .padding(.vertical, 14)
        }
        .frame(width: width)
        .linearSurface(.modal, radius: DS.modalRadius, background: DS.surface)
    }
}

// MARK: - LinearBoundedScrollView (Shrinks-to-fit short modal content; scrolls smoothly above maxHeight)

private struct BoundedVerticalLayout: Layout {
    let maxHeight: CGFloat

    func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) -> CGSize {
        guard let first = subviews.first else { return .zero }
        let cappedHeight = min(proposal.height ?? maxHeight, maxHeight)
        let subSize = first.sizeThatFits(ProposedViewSize(width: proposal.width, height: cappedHeight))
        return CGSize(width: subSize.width, height: min(subSize.height, cappedHeight))
    }

    func placeSubviews(in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) {
        guard let first = subviews.first else { return }
        first.place(
            at: bounds.origin,
            anchor: .topLeading,
            proposal: ProposedViewSize(width: bounds.width, height: bounds.height)
        )
    }
}

@MainActor
private final class OverlayScrollerProbeNSView: NSView {
    override func viewDidMoveToWindow() {
        super.viewDidMoveToWindow()
        guard window != nil else { return }
        DispatchQueue.main.async { [weak self] in
            MainActor.assumeIsolated { self?.applyOverlayScroller() }
        }
    }

    private func applyOverlayScroller() {
        var cursor: NSView? = superview
        while let current = cursor {
            if let scrollView = current as? NSScrollView {
                if scrollView.scrollerStyle != .overlay {
                    scrollView.scrollerStyle = .overlay
                }
                break
            }
            cursor = current.superview
        }
    }
}

private struct OverlayScrollerInjector: NSViewRepresentable {
    func makeNSView(context: Context) -> NSView {
        OverlayScrollerProbeNSView(frame: .zero)
    }

    func updateNSView(_ nsView: NSView, context: Context) {}
}

public struct LinearBoundedScrollView<Content: View>: View {
    public let maxHeight: CGFloat
    private let content: Content

    public init(maxHeight: CGFloat, @ViewBuilder content: () -> Content) {
        self.maxHeight = maxHeight
        self.content = content()
    }

    public var body: some View {
        BoundedVerticalLayout(maxHeight: maxHeight) {
            ViewThatFits(in: .vertical) {
                content
                    .fixedSize(horizontal: false, vertical: true)
                ScrollView {
                    content
                        .background(OverlayScrollerInjector())
                }
            }
        }
    }
}

// MARK: - LinearRetainedTabSlot (Keeps visited tabs mounted to preserve form drafts & pagination without inflating inactive layout)

private struct RetainedTabVisibilityLayout: Layout {
    let isActive: Bool

    func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) -> CGSize {
        guard isActive, let first = subviews.first else { return .zero }
        return first.sizeThatFits(proposal)
    }

    func placeSubviews(in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) {
        guard let first = subviews.first else { return }
        if isActive {
            first.place(
                at: bounds.origin,
                anchor: .topLeading,
                proposal: ProposedViewSize(width: bounds.width, height: bounds.height)
            )
        } else {
            first.place(
                at: bounds.origin,
                anchor: .topLeading,
                proposal: ProposedViewSize(width: max(bounds.width, proposal.width ?? 0), height: 0)
            )
        }
    }
}

public struct LinearRetainedTabSlot<Content: View>: View {
    public let isActive: Bool
    private let content: Content

    public init(isActive: Bool, @ViewBuilder content: () -> Content) {
        self.isActive = isActive
        self.content = content()
    }

    public var body: some View {
        RetainedTabVisibilityLayout(isActive: isActive) {
            content
        }
        .clipped()
        .opacity(isActive ? 1 : 0)
        .allowsHitTesting(isActive)
        .accessibilityHidden(!isActive)
    }
}

// MARK: - TrimmedEntryField (@State-backed text field avoiding Swift 6.1 Binding(get:set:) IRGen crash)

public struct TrimmedEntryField: View {
    public let value: String
    public let prompt: String
    public var font: Font
    public var horizontalPadding: CGFloat
    public var height: CGFloat
    public var cornerRadius: CGFloat
    public var borderColor: Color
    public var trimWhitespace: Bool
    public var disabled: Bool
    public let onCommit: (String) -> Void

    @State var text: String = ""
    @FocusState private var focused: Bool
    @State private var hovered: Bool = false

    public init(
        value: String,
        prompt: String,
        font: Font = DS.fontCompact,
        horizontalPadding: CGFloat = 10,
        height: CGFloat = DS.controlHeightCompact,
        cornerRadius: CGFloat = DS.cornerRadius,
        borderColor: Color = DS.line,
        trimWhitespace: Bool = true,
        disabled: Bool = false,
        onCommit: @escaping (String) -> Void
    ) {
        self.value = value
        self.prompt = prompt
        self.font = font
        self.horizontalPadding = horizontalPadding
        self.height = height
        self.cornerRadius = cornerRadius
        self.borderColor = borderColor
        self.trimWhitespace = trimWhitespace
        self.disabled = disabled
        self.onCommit = onCommit
    }

    private func normalized(_ raw: String) -> String {
        trimWhitespace ? raw.trimmingCharacters(in: .whitespacesAndNewlines) : raw
    }

    public var body: some View {
        let stroke = focused ? DS.accent : (hovered && !disabled ? DS.lineStrong : borderColor)
        TextField(text: $text, prompt: Text(verbatim: prompt).foregroundStyle(DS.placeholder)) { EmptyView() }
            .labelsHidden()
            .textFieldStyle(.plain)
            .font(font)
            .monospacedDigit()
            .foregroundStyle(DS.ink)
            .focused($focused)
            .disabled(disabled)
            .padding(.horizontal, horizontalPadding)
            .frame(height: height)
            .background(DS.surface)
            .clipShape(RoundedRectangle(cornerRadius: cornerRadius))
            .overlay(RoundedRectangle(cornerRadius: cornerRadius).strokeBorder(stroke, lineWidth: 1))
            .overlay(
                RoundedRectangle(cornerRadius: cornerRadius + 1.5)
                    .strokeBorder(focused ? DS.focusRing : DS.clear, lineWidth: 2.5)
                    .padding(-1.5)
            )
            .linearDisabledOpacity(disabled ? 0.55 : 1.0)
            .onHover { hovered = $0 }
            .onAppear { text = value }
            .onChange(of: value) { _, next in
                if normalized(text) != next {
                    text = next
                }
            }
            .onChange(of: text) { _, raw in
                let next = normalized(raw)
                if next != value {
                    onCommit(next)
                }
            }
    }
}

// MARK: - Unified LinearTextField / LinearSecureField / LinearTextEditor

public struct LinearTextField: View {
    @Binding public var text: String
    public let prompt: String
    public var font: Font
    public var height: CGFloat
    public var invalid: Bool
    public var disabled: Bool
    public var onSubmit: (() -> Void)?

    @FocusState private var focused: Bool
    @State private var hovered: Bool = false

    public init(
        text: Binding<String>,
        prompt: String,
        font: Font = DS.fontBody,
        height: CGFloat = DS.controlHeight,
        invalid: Bool = false,
        disabled: Bool = false,
        onSubmit: (() -> Void)? = nil
    ) {
        self._text = text
        self.prompt = prompt
        self.font = font
        self.height = height
        self.invalid = invalid
        self.disabled = disabled
        self.onSubmit = onSubmit
    }

    public var body: some View {
        let stroke = invalid ? DS.bad : (focused ? DS.accent : (hovered && !disabled ? DS.lineStrong : DS.line))
        TextField(text: $text, prompt: Text(verbatim: prompt).foregroundStyle(DS.placeholder)) {
            Text(verbatim: prompt)
        }
        .labelsHidden()
        .textFieldStyle(.plain)
        .font(font)
        .monospacedDigit()
        .foregroundStyle(DS.ink)
        .focused($focused)
        .disabled(disabled)
        .onSubmit { onSubmit?() }
        .padding(.horizontal, 10)
        .frame(height: height)
        .background(DS.surface)
        .clipShape(RoundedRectangle(cornerRadius: DS.cornerRadius))
        .overlay(RoundedRectangle(cornerRadius: DS.cornerRadius).strokeBorder(stroke, lineWidth: 1))
        .overlay(
            RoundedRectangle(cornerRadius: DS.cornerRadius + 1.5)
                .strokeBorder(focused ? (invalid ? DS.bad.opacity(0.24) : DS.focusRing) : DS.clear, lineWidth: 2.5)
                .padding(-1.5)
        )
        .linearDisabledOpacity(disabled ? 0.55 : 1.0)
        .onHover { hovered = $0 }
        .accessibilityLabel(prompt)
    }
}

public struct LinearSecureField: View {
    @Binding public var text: String
    public let prompt: String
    public var font: Font
    public var height: CGFloat
    public var invalid: Bool
    public var disabled: Bool
    public var onSubmit: (() -> Void)?

    @FocusState private var focused: Bool
    @State private var hovered: Bool = false

    public init(
        text: Binding<String>,
        prompt: String,
        font: Font = DS.fontBody,
        height: CGFloat = DS.controlHeight,
        invalid: Bool = false,
        disabled: Bool = false,
        onSubmit: (() -> Void)? = nil
    ) {
        self._text = text
        self.prompt = prompt
        self.font = font
        self.height = height
        self.invalid = invalid
        self.disabled = disabled
        self.onSubmit = onSubmit
    }

    public var body: some View {
        let stroke = invalid ? DS.bad : (focused ? DS.accent : (hovered && !disabled ? DS.lineStrong : DS.line))
        SecureField(text: $text, prompt: Text(verbatim: prompt).foregroundStyle(DS.placeholder)) {
            Text(verbatim: prompt)
        }
        .labelsHidden()
        .textFieldStyle(.plain)
        .font(font)
        .foregroundStyle(DS.ink)
        .focused($focused)
        .disabled(disabled)
        .onSubmit { onSubmit?() }
        .padding(.horizontal, 10)
        .frame(height: height)
        .background(DS.surface)
        .clipShape(RoundedRectangle(cornerRadius: DS.cornerRadius))
        .overlay(RoundedRectangle(cornerRadius: DS.cornerRadius).strokeBorder(stroke, lineWidth: 1))
        .overlay(
            RoundedRectangle(cornerRadius: DS.cornerRadius + 1.5)
                .strokeBorder(focused ? (invalid ? DS.bad.opacity(0.24) : DS.focusRing) : DS.clear, lineWidth: 2.5)
                .padding(-1.5)
        )
        .linearDisabledOpacity(disabled ? 0.55 : 1.0)
        .onHover { hovered = $0 }
        .accessibilityLabel(prompt)
    }
}

public struct LinearTextEditor: View {
    @Binding public var text: String
    public var prompt: String
    public var font: Font
    public var minHeight: CGFloat
    public var maxHeight: CGFloat?
    public var disabled: Bool

    @FocusState private var focused: Bool
    @State private var hovered: Bool = false

    public init(
        text: Binding<String>,
        prompt: String = "",
        font: Font = DS.fontMono12,
        minHeight: CGFloat = 96,
        maxHeight: CGFloat? = nil,
        disabled: Bool = false
    ) {
        self._text = text
        self.prompt = prompt
        self.font = font
        self.minHeight = minHeight
        self.maxHeight = maxHeight
        self.disabled = disabled
    }

    public var body: some View {
        let stroke = focused ? DS.accent : (hovered && !disabled ? DS.lineStrong : DS.line)
        ZStack(alignment: .topLeading) {
            TextEditor(text: $text)
                .font(font)
                .foregroundStyle(DS.ink)
                .scrollContentBackground(.hidden)
                .focused($focused)
                .disabled(disabled)
                .padding(.horizontal, 6)
                .padding(.vertical, 6)
            if text.isEmpty && !prompt.isEmpty {
                Text(verbatim: prompt)
                    .font(font)
                    .foregroundStyle(DS.placeholder)
                    .padding(.horizontal, 11)
                    .padding(.vertical, 8)
                    .allowsHitTesting(false)
            }
        }
        .frame(minHeight: minHeight, maxHeight: maxHeight)
        .background(DS.surface)
        .clipShape(RoundedRectangle(cornerRadius: DS.cornerRadius))
        .overlay(RoundedRectangle(cornerRadius: DS.cornerRadius).strokeBorder(stroke, lineWidth: 1))
        .overlay(
            RoundedRectangle(cornerRadius: DS.cornerRadius + 1.5)
                .strokeBorder(focused ? DS.focusRing : DS.clear, lineWidth: 2.5)
                .padding(-1.5)
        )
        .linearDisabledOpacity(disabled ? 0.55 : 1.0)
        .onHover { hovered = $0 }
    }
}

// MARK: - LinearDiscardConfirmOverlay (Unified Scrim + Elevated Confirmation Card)

public enum ModalDismissResolution: Equatable, Sendable {
    case ignore
    case cancelConfirmOverlay
    case showConfirmOverlay
    case close
}

public enum LinearModalDismissPolicy {
    public static func resolve(
        busy: Bool,
        confirmDiscard: Bool,
        isDirty: Bool
    ) -> ModalDismissResolution {
        if confirmDiscard {
            return busy ? .ignore : .cancelConfirmOverlay
        }
        guard !busy else { return .ignore }
        return isDirty ? .showConfirmOverlay : .close
    }
}

public struct LinearDiscardConfirmOverlay: View {
    public let title: String
    public let message: String
    public var keepLabel: String
    public var discardLabel: String
    public let onKeep: () -> Void
    public let onDiscard: () -> Void

    public init(
        title: String = "放弃未保存修改？",
        message: String = "当前表单有未保存更改，关闭后会丢失。",
        keepLabel: String = "继续编辑",
        discardLabel: String = "放弃修改",
        onKeep: @escaping () -> Void,
        onDiscard: @escaping () -> Void
    ) {
        self.title = title
        self.message = message
        self.keepLabel = keepLabel
        self.discardLabel = discardLabel
        self.onKeep = onKeep
        self.onDiscard = onDiscard
    }

    public var body: some View {
        ZStack {
            DS.backdrop
                .onTapGesture(perform: onKeep)
            VStack(alignment: .leading, spacing: 14) {
                Text(title)
                    .font(DS.fontCardHeading)
                    .foregroundStyle(DS.ink)
                Text(message)
                    .font(DS.fontBody)
                    .foregroundStyle(DS.muted)
                    .fixedSize(horizontal: false, vertical: true)
                HStack(spacing: 8) {
                    Spacer(minLength: 0)
                    Button(keepLabel, action: onKeep)
                        .buttonStyle(LinearButtonStyle(variant: .secondary, compact: true))
                    Button(discardLabel, action: onDiscard)
                        .buttonStyle(LinearButtonStyle(variant: .solidDanger, compact: true))
                }
            }
            .padding(20)
            .frame(width: 340)
            .linearSurface(.modal, radius: DS.modalRadius, background: DS.surface)
        }
    }
}

// MARK: - LinearDrawer (Unified Right-Side Detail Drawer Container)

public struct LinearDrawer<HeaderContent: View, BodyContent: View>: View {
    public var width: CGFloat
    public let closeLabel: String
    public let onClose: () -> Void
    private let headerContent: HeaderContent
    private let bodyContent: BodyContent

    public init(
        width: CGFloat = 468,
        closeLabel: String = "关闭详情",
        onClose: @escaping () -> Void,
        @ViewBuilder header: () -> HeaderContent,
        @ViewBuilder content: () -> BodyContent
    ) {
        self.width = width
        self.closeLabel = closeLabel
        self.onClose = onClose
        self.headerContent = header()
        self.bodyContent = content()
    }

    public var body: some View {
        ZStack(alignment: .trailing) {
            DS.backdrop
                .ignoresSafeArea()
                .onTapGesture(perform: onClose)

            VStack(alignment: .leading, spacing: 0) {
                HStack(alignment: .center, spacing: 12) {
                    headerContent
                    Spacer(minLength: 8)
                    LinearIconButton(systemName: "xmark", label: closeLabel, size: 13, boxSize: 28, action: onClose)
                }
                .padding(.horizontal, 18)
                .frame(minHeight: 54)
                .padding(.vertical, 8)
                .background(DS.topbar)

                Rectangle().fill(DS.hairline).frame(height: 1)

                ScrollView {
                    bodyContent
                        .padding(18)
                }
            }
            .frame(width: width)
            .frame(maxHeight: .infinity)
            .background(DS.surface)
            .overlay(alignment: .leading) {
                Rectangle().fill(DS.line).frame(width: 1)
            }
            .shadow(color: DS.modalShadowColor, radius: 24, x: -8, y: 0)
            .sub2opsDialogFocus(onEscape: onClose)
        }
    }
}

// MARK: - FlowLayout (Native Wrapping Horizontal Layout for Group Tags / Checkboxes)

public struct FlowLayout: Layout {
    public var horizontalSpacing: CGFloat
    public var verticalSpacing: CGFloat

    public init(horizontalSpacing: CGFloat = 8, verticalSpacing: CGFloat = 8) {
        self.horizontalSpacing = horizontalSpacing
        self.verticalSpacing = verticalSpacing
    }

    public func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) -> CGSize {
        let maxWidth = proposal.width ?? .infinity
        var rowWidth: CGFloat = 0
        var rowHeight: CGFloat = 0
        var totalWidth: CGFloat = 0
        var totalHeight: CGFloat = 0

        for subview in subviews {
            let size = subview.sizeThatFits(.unspecified)
            if rowWidth > 0, rowWidth + horizontalSpacing + size.width > maxWidth {
                totalWidth = max(totalWidth, rowWidth)
                totalHeight += rowHeight + verticalSpacing
                rowWidth = size.width
                rowHeight = size.height
            } else {
                rowWidth = rowWidth == 0 ? size.width : rowWidth + horizontalSpacing + size.width
                rowHeight = max(rowHeight, size.height)
            }
        }
        totalWidth = max(totalWidth, rowWidth)
        totalHeight += rowHeight
        return CGSize(width: totalWidth, height: totalHeight)
    }

    public func placeSubviews(in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) {
        var x = bounds.minX
        var y = bounds.minY
        var rowHeight: CGFloat = 0

        for subview in subviews {
            let size = subview.sizeThatFits(.unspecified)
            if x > bounds.minX, x + size.width > bounds.maxX {
                x = bounds.minX
                y += rowHeight + verticalSpacing
                rowHeight = 0
            }
            subview.place(at: CGPoint(x: x, y: y), anchor: .topLeading, proposal: ProposedViewSize(size))
            x += size.width + horizontalSpacing
            rowHeight = max(rowHeight, size.height)
        }
    }
}

// MARK: - Synchronous Layout Width Observer & Window Drag Handle

@MainActor
private final class WidthReportingNSView: NSView {
    var preferScrollContentWidth: Bool = false
    var onWidth: (@MainActor (CGFloat) -> Void)?
    private var lastReported: CGFloat = -1

    override func layout() {
        super.layout()
        let scrollWidth = preferScrollContentWidth ? enclosingScrollView?.contentSize.width : nil
        let w = (scrollWidth ?? 0) > 0 ? scrollWidth! : bounds.width
        if w > 0, abs(w - lastReported) >= 0.5 {
            lastReported = w
            // State must not change inside an AppKit layout pass; report on the next main-queue turn.
            DispatchQueue.main.async { [weak self] in
                MainActor.assumeIsolated { self?.onWidth?(w) }
            }
        }
    }
}

public struct LinearWidthObserver: NSViewRepresentable {
    public let preferScrollContentWidth: Bool
    public let onWidth: @MainActor (CGFloat) -> Void

    public init(preferScrollContentWidth: Bool = false, onWidth: @escaping @MainActor (CGFloat) -> Void) {
        self.preferScrollContentWidth = preferScrollContentWidth
        self.onWidth = onWidth
    }

    public func makeNSView(context: Context) -> NSView {
        let view = WidthReportingNSView()
        view.preferScrollContentWidth = preferScrollContentWidth
        view.onWidth = onWidth
        return view
    }

    public func updateNSView(_ nsView: NSView, context: Context) {
        guard let view = nsView as? WidthReportingNSView else { return }
        view.preferScrollContentWidth = preferScrollContentWidth
        view.onWidth = onWidth
    }
}

@MainActor
private final class WindowDragNSView: NSView {
    override var mouseDownCanMoveWindow: Bool { true }

    override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }

    override func mouseDown(with event: NSEvent) {
        if event.clickCount == 2 {
            window?.performZoom(nil)
        } else {
            window?.performDrag(with: event)
        }
    }
}

public struct LinearWindowDragHandle: NSViewRepresentable {
    public init() {}

    public func makeNSView(context: Context) -> NSView {
        WindowDragNSView()
    }

    public func updateNSView(_ nsView: NSView, context: Context) {}
}
