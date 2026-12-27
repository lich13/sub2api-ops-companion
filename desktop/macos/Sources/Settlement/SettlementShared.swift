import AppKit
import SwiftUI
import UniformTypeIdentifiers

// Pieces shared by every block of the settlement page. Dialog pieces are in `SettlementDialogs.swift`.

// MARK: - Reads

/// Frame shared by the settlement blocks: keeps the last good data on failure with the error
/// and 重试 in place, and stands in for the content until the first read succeeds.
/// `SettlementPageView` reads the resources of the visible tab; blocks only declare them.
public struct SettlementResourceView<Content: View>: View {
    public var settlement: SettlementStore
    public var resources: Set<SettlementStore.Resource>
    /// False while the block is retained behind another tab or page, or the connection is offline.
    public var active: Bool
    private let content: Content

    public init(
        settlement: SettlementStore,
        resources: Set<SettlementStore.Resource>,
        active: Bool,
        @ViewBuilder content: () -> Content
    ) {
        self.settlement = settlement
        self.resources = resources
        self.active = active
        self.content = content()
    }

    public var body: some View {
        let error = settlement.error(resources)
        let loading = settlement.isLoading(resources)
        let refresh = { _ = Task { await settlement.refresh(resources) } }
        VStack(alignment: .leading, spacing: 12) {
            if settlement.hasLoaded(resources) {
                if !error.isEmpty {
                    SettlementRetryNotice(error, disabled: !active || loading, retry: refresh)
                }
                content
            } else {
                SettlementReadState(error: error, loading: loading, retry: active ? refresh : nil)
            }
        }
        .frame(maxWidth: .infinity, alignment: .topLeading)
    }
}

/// Stands in for content that has not been read: its progress, or the error with 重试.
struct SettlementReadState: View {
    let error: String
    var loading = false
    let retry: (() -> Void)?

    var body: some View {
        let failed = !error.isEmpty && !loading
        LinearEmptyState(
            icon: failed ? "exclamationmark.triangle" : "doc.text.magnifyingglass",
            message: loading ? "正在读取…" : (failed ? error : "暂无数据"),
            tone: failed ? DS.bad : DS.muted,
            retryLabel: failed && retry != nil ? "重试" : nil,
            onRetry: retry
        )
    }
}

// MARK: - Messages

/// A one-paragraph message; errors and warnings carry an icon besides their color.
struct SettlementNotice: View {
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
            Text(verbatim: text)
                .font(DS.fontCompact)
                .monospacedDigit()
                .textSelection(.enabled)
                .fixedSize(horizontal: false, vertical: true)
        }
        .foregroundStyle(tone == .error ? DS.bad : (tone == .warning ? DS.warn : DS.muted))
        .accessibilityElement(children: .combine)
    }
}

/// A failed read next to figures that are still shown.
struct SettlementRetryNotice: View {
    private let error: String
    private let disabled: Bool
    private let retry: () -> Void

    init(_ error: String, disabled: Bool, retry: @escaping () -> Void) {
        self.error = error
        self.disabled = disabled
        self.retry = retry
    }

    var body: some View {
        HStack(spacing: 8) {
            SettlementNotice(error, tone: .error)
            Button("重试", action: retry)
                .buttonStyle(LinearButtonStyle(variant: .secondary, compact: true))
                .disabled(disabled)
        }
    }
}

/// Status of an order, cycle, account, deletion or upstream as icon plus text; the tone only
/// reinforces the label. `symbol` and `tone` are for states that are not settlement statuses.
public struct SettlementStatusLabel: View {
    private let label: String
    private let symbol: String
    private let color: Color

    public init(_ status: String, label: String? = nil, symbol: String? = nil, tone: Color? = nil) {
        self.label = label ?? SettlementFormat.statusLabel(status)
        self.symbol = symbol ?? SettlementFormat.statusSymbol(status)
        self.color = tone ?? Self.tone(status)
    }

    /// Statuses that still wait on someone are warm, finished ones green, the rest neutral.
    public nonisolated static func tone(_ status: String) -> Color {
        switch status {
        case "paid", "settled": return DS.good
        case "pending", "submitted", "verify", "failed": return DS.warn
        default: return DS.muted
        }
    }

    public var body: some View {
        HStack(alignment: .firstTextBaseline, spacing: 4) {
            Image(systemName: symbol).font(DS.iconFont(10, weight: .semibold))
            Text(label).font(DS.fontCompactMedium)
        }
        .foregroundStyle(color)
        .accessibilityElement(children: .combine)
    }
}

// MARK: - Facts

struct SettlementFact: Equatable, Sendable {
    var label: String
    var value: String
    var warns = false
    var help: String?
}

/// Label and value pairs that wrap onto as many lines as they need.
struct SettlementFactsView: View {
    let facts: [SettlementFact]

    var body: some View {
        FlowLayout(horizontalSpacing: 16, verticalSpacing: 6) {
            ForEach(Array(facts.enumerated()), id: \.offset) { _, fact in
                HStack(spacing: 5) {
                    Text(verbatim: fact.label).foregroundStyle(DS.muted)
                    Text(verbatim: fact.value)
                        .fontWeight(.medium)
                        .monospacedDigit()
                        .foregroundStyle(fact.warns ? DS.warn : DS.ink)
                }
                .font(DS.fontCompact)
                .help(fact.help ?? "")
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }
}

/// One label and value line of a sum or a bill.
struct SettlementFactRow: View {
    private let label: String
    private let value: String
    private let total: Bool

    /// `total` marks the result of the lines above.
    init(_ label: String, _ value: String, total: Bool = false) {
        self.label = label
        self.value = value
        self.total = total
    }

    var body: some View {
        HStack(alignment: .firstTextBaseline, spacing: 12) {
            Text(verbatim: label)
                .foregroundStyle(total ? DS.ink : DS.muted)
                .fixedSize(horizontal: false, vertical: true)
            Spacer(minLength: 8)
            Text(verbatim: value)
                .foregroundStyle(DS.ink)
                .multilineTextAlignment(.trailing)
        }
        .font(total ? DS.fontCompactSemibold : DS.fontCompact)
        .monospacedDigit()
    }
}

// MARK: - Lists

/// Distances the rows of the page share.
enum SettlementLayout {
    /// Edge of a list or table to its content.
    static let rowInset: CGFloat = 14
    static let columnSpacing: CGFloat = 16
    static let actionSpacing: CGFloat = 4
    /// Inset of the title in a compact ghost button; 操作 starts above the first title, not above the button.
    static let actionTitleInset: CGFloat = 7
}

enum SettlementSearch {
    /// Case-insensitive match of a trimmed query against the searchable text of a row.
    nonisolated static func matches(_ text: String, query: String) -> Bool {
        let needle = query.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        return needle.isEmpty || text.lowercased().contains(needle)
    }
}

/// Search, an optional status filter, and the actions or the count of the list below.
struct SettlementToolbar<Trailing: View>: View {
    @Binding var query: String
    let prompt: String
    var filter: Binding<String>?
    var filters: [(value: String, label: String)] = []
    @ViewBuilder let trailing: Trailing

    var body: some View {
        HStack(spacing: 8) {
            LinearSearchField(
                text: $query,
                prompt: prompt,
                height: DS.controlHeightCompact,
                width: 240,
                compactFont: true
            )
            if let filter {
                LinearSelect(
                    selection: filter,
                    options: filters,
                    accessibilityTitle: "状态筛选",
                    height: DS.controlHeightCompact,
                    width: 132,
                    compactFont: true
                )
            }
            Spacer(minLength: 8)
            trailing
        }
    }
}

extension SettlementToolbar where Trailing == SettlementListCount {
    /// A list without actions of its own names how many rows are shown.
    init(
        query: Binding<String>,
        prompt: String,
        filter: Binding<String>,
        filters: [(value: String, label: String)],
        count: String
    ) {
        self.init(query: query, prompt: prompt, filter: filter, filters: filters) { SettlementListCount(text: count) }
    }
}

struct SettlementListCount: View {
    let text: String

    var body: some View {
        Text(text)
            .font(DS.fontCompactMedium)
            .monospacedDigit()
            .foregroundStyle(DS.muted)
    }
}

/// Bordered list whose rows are separated by hairlines, with an optional table header.
struct SettlementList<Item: Identifiable, Header: View, Row: View>: View {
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
                    .padding(.horizontal, SettlementLayout.rowInset)
                    .frame(height: DS.tableHeaderHeight)
                    .background(DS.surfaceSubtle)
                Rectangle().fill(DS.line).frame(height: 1)
            }
            if items.isEmpty {
                LinearEmptyState(icon: "doc.text", message: emptyText)
            } else {
                LazyVStack(spacing: 0) {
                    ForEach(items) { item in
                        SettlementListRow(isLast: item.id == items.last?.id) { row(item) }
                    }
                }
            }
        }
        .linearSurface(.flat, radius: DS.cardRadius, background: DS.surface)
    }
}

private struct SettlementListRow<Content: View>: View {
    let isLast: Bool
    @ViewBuilder let content: Content
    @State private var hovered = false

    var body: some View {
        content
            .padding(.horizontal, SettlementLayout.rowInset)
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

/// Text button that shows or hides what follows it.
struct SettlementDisclosureButton: View {
    let title: String
    @Binding var expanded: Bool

    var body: some View {
        Button { expanded.toggle() } label: {
            HStack(spacing: 5) {
                Text(title).font(DS.fontCompactMedium).monospacedDigit()
                Image(systemName: expanded ? "chevron.down" : "chevron.right")
                    .font(DS.iconFont(10, weight: .semibold))
            }
            .foregroundStyle(DS.muted)
        }
        .buttonStyle(.linearPlain)
        .accessibilityValue(expanded ? "已展开" : "已收起")
    }
}

// MARK: - Files

/// Save and open panels for the CSV exports and bill uploads.
@MainActor
public enum SettlementFilePanels {
    /// Asks where to save an export and writes it. Returns false when the user cancels.
    @discardableResult
    public static func save(_ file: SettlementFile) throws -> Bool {
        let panel = NSSavePanel()
        panel.allowedContentTypes = [.commaSeparatedText]
        panel.nameFieldStringValue = file.file_name
        guard panel.runModal() == .OK, let url = panel.url else { return false }
        try Data(file.content.utf8).write(to: url, options: .atomic)
        return true
    }

    /// Asks for a bill CSV; nil when the user cancels.
    public static func pickCSV() -> URL? {
        let panel = NSOpenPanel()
        panel.allowedContentTypes = [.commaSeparatedText]
        panel.allowsMultipleSelection = false
        return panel.runModal() == .OK ? panel.url : nil
    }

    /// The `csv` request field of a picked file, read and decoded off the main thread.
    public nonisolated static func readCSV(_ url: URL) async throws -> String {
        try SettlementAPI.csvField(try Data(contentsOf: url))
    }
}
