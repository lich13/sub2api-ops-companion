import AppKit
import SwiftUI
import UniformTypeIdentifiers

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
        VStack(alignment: .leading, spacing: 10) {
            if !error.isEmpty {
                HStack(spacing: 8) {
                    Text(error)
                        .font(DS.fontCompact)
                        .foregroundStyle(DS.bad)
                    Button("重试") {
                        Task { await settlement.refresh(resources) }
                    }
                    .buttonStyle(LinearButtonStyle(variant: .secondary, compact: true))
                    .disabled(!active || loading)
                }
            }
            if settlement.hasLoaded(resources) {
                content
            } else {
                LinearEmptyState(
                    icon: error.isEmpty ? "doc.text.magnifyingglass" : "exclamationmark.triangle",
                    message: loading ? "正在读取…" : (error.isEmpty ? "暂无数据" : "数据暂不可用")
                )
            }
        }
        .frame(maxWidth: .infinity, alignment: .topLeading)
    }
}

/// Order, cycle and deletion status as icon plus text; the tone only reinforces the label.
public struct SettlementStatusLabel: View {
    public var status: String
    public var label: String?

    public init(_ status: String, label: String? = nil) {
        self.status = status
        self.label = label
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
        HStack(spacing: 4) {
            Image(systemName: SettlementFormat.statusSymbol(status))
                .font(DS.iconFont(10, weight: .semibold))
            Text(label ?? SettlementFormat.statusLabel(status))
                .font(DS.fontCompactMedium)
        }
        .foregroundStyle(Self.tone(status))
        .accessibilityElement(children: .combine)
    }
}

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

    /// Picks a bill CSV and returns its name and the `csv` request field; nil when the user cancels.
    public static func pickCSV() throws -> (fileName: String, csv: String)? {
        let panel = NSOpenPanel()
        panel.allowedContentTypes = [.commaSeparatedText]
        panel.allowsMultipleSelection = false
        guard panel.runModal() == .OK, let url = panel.url else { return nil }
        let csv = try SettlementAPI.csvField(try Data(contentsOf: url))
        return (url.lastPathComponent, csv)
    }
}

/// Stand-in for a block or dialog that has not been built yet.
public struct SettlementPlaceholder: View {
    public var name: String

    public init(_ name: String) {
        self.name = name
    }

    public var body: some View {
        LinearEmptyState(icon: "square.dashed", message: "\(name)（待接入）")
    }

    /// Opens a window modal that only names the dialog, so callers can already wire their buttons.
    @MainActor
    public static func presentModal(_ title: String, store: AppStore) {
        _ = store.presentWindowModal(onBackdrop: { store.dismissWindowModal() }) {
            LinearModalCard(title: title, onClose: { store.dismissWindowModal() }) {
                SettlementPlaceholder(title)
            } footer: {
                Button("关闭") { store.dismissWindowModal() }
                    .buttonStyle(LinearButtonStyle(variant: .secondary))
            }
        }
    }
}
