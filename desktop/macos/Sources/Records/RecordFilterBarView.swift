import SwiftUI

public struct RecordOptionPickerView: View {
    public enum Kind: String, Sendable {
        case users
        case accounts
        case api_keys

        public var label: String {
            switch self {
            case .users: return "用户"
            case .accounts: return "账户"
            case .api_keys: return "API 密钥"
            }
        }
    }

    public let kind: Kind
    public let active: Bool
    public let selected: RecordOption?
    public var userId: Int? = nil
    /// Names the instance the options are read from.
    public var connectionKey: String = ""
    /// Read while the list is open only, so the button does not follow the accounts.
    public var localOptions: () -> [RecordOption] = { [] }
    public var onOpenChange: (Bool) -> Void
    public let onSelect: (RecordOption?) -> Void

    @State private var isOpen: Bool = false
    @State private var query: String = ""
    @State private var directory = RecordOptionDirectory()
    @State private var contentHeight: CGFloat = 240
    @State private var buttonHovered: Bool = false

    public init(
        kind: Kind,
        active: Bool,
        selected: RecordOption?,
        userId: Int? = nil,
        connectionKey: String = "",
        localOptions: @escaping () -> [RecordOption] = { [] },
        onOpenChange: @escaping (Bool) -> Void = { _ in },
        onSelect: @escaping (RecordOption?) -> Void
    ) {
        self.kind = kind
        self.active = active
        self.selected = selected
        self.userId = userId
        self.connectionKey = connectionKey
        self.localOptions = localOptions
        self.onOpenChange = onOpenChange
        self.onSelect = onSelect
    }

    private var buttonTitle: String {
        if let selected {
            return "\(selected.name ?? selected.email ?? kind.label) #\(selected.id)"
        }
        return "全部\(kind.label)"
    }

    private var parsedPositiveId: Int? {
        let trimmed = query.trimmingCharacters(in: .whitespacesAndNewlines)
        let digits = trimmed.hasPrefix("#") ? String(trimmed.dropFirst()) : trimmed
        guard !digits.isEmpty, digits.first != "0", digits.allSatisfy(\.isNumber), let id = Int(digits), id > 0 else {
            return nil
        }
        return id
    }

    private var displayedItems: [RecordOption] {
        if kind == .accounts {
            let needle = query.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
            let idMatch = parsedPositiveId
            return localOptions().filter { opt in
                guard !opt.deleted else { return false }
                if needle.isEmpty { return true }
                if let idMatch, opt.id == idMatch { return true }
                return (opt.name ?? "").lowercased().contains(needle)
            }
        }
        return directory.items
    }

    /// The options of an earlier search stay to look at while the current one is on its way.
    private var selectableItems: [RecordOption] { directory.outdated ? [] : displayedItems }

    private var directIdOption: RecordOption? {
        guard let id = parsedPositiveId else { return nil }
        guard !selectableItems.contains(where: { $0.id == id }) else { return nil }
        return RecordOption(id: id, name: nil, status: nil, platform: nil, deleted: false)
    }

    public var body: some View {
        Button {
            query = ""
            isOpen.toggle()
        } label: {
            HStack(spacing: 6) {
                Text(buttonTitle)
                    .font(DS.fontCompact)
                    .monospacedDigit()
                    .foregroundStyle(selected == nil ? DS.muted : DS.ink)
                    .lineLimit(1)
                Spacer(minLength: 4)
                Image(systemName: "chevron.down")
                    .font(DS.iconFont(10, weight: .semibold))
                    .foregroundStyle(DS.muted)
            }
            .padding(.horizontal, 9)
            .frame(minWidth: 74, maxWidth: 156)
            .frame(height: DS.controlHeightCompact)
            .background(buttonHovered && active ? DS.hover : DS.surface)
            .overlay(RoundedRectangle(cornerRadius: DS.cornerRadius).strokeBorder(buttonHovered && active ? DS.lineStrong : DS.line, lineWidth: 1))
            .clipShape(RoundedRectangle(cornerRadius: DS.cornerRadius))
            .contentShape(Rectangle())
        }
        .buttonStyle(.linearPlain)
        .disabled(!active)
        .onHover { buttonHovered = $0 }
        .accessibilityLabel("\(kind.label)筛选")
        .popover(isPresented: $isOpen, arrowEdge: .bottom) {
            VStack(alignment: .leading, spacing: 8) {
                LinearSearchField(
                    text: $query,
                    prompt: kind == .users ? "名称、邮箱或 #ID" : "名称或 #ID",
                    height: 28,
                    compactFont: true,
                    onSubmit: {
                        if let id = parsedPositiveId {
                            if let match = selectableItems.first(where: { $0.id == id }) {
                                onSelect(match)
                            } else {
                                onSelect(RecordOption(id: id, name: nil, status: nil, platform: nil, deleted: false))
                            }
                            isOpen = false
                        } else if selectableItems.count == 1 {
                            onSelect(selectableItems[0])
                            isOpen = false
                        }
                    }
                )

                ScrollView {
                    VStack(alignment: .leading, spacing: 2) {
                        optionButton(nil)
                        if let direct = directIdOption {
                            RecordOptionRowButton(
                                isSelected: selected?.id == direct.id,
                                action: {
                                    onSelect(direct)
                                    isOpen = false
                                }
                            ) {
                                HStack(spacing: 6) {
                                    Image(systemName: "number")
                                        .font(DS.iconFont(10, weight: .semibold))
                                        .foregroundStyle(DS.accent)
                                    Text("按 ID 筛选\(kind.label) #\(direct.id)")
                                        .font(DS.fontCompactMedium)
                                        .monospacedDigit()
                                        .foregroundStyle(DS.accent)
                                    Spacer()
                                }
                            }
                        }
                        ForEach(displayedItems) { opt in
                            optionButton(opt)
                        }
                        .disabled(directory.outdated)
                        .opacity(directory.outdated ? 0.45 : 1)
                        if directory.loading {
                            Text("正在读取…")
                                .font(DS.fontCompact)
                                .foregroundStyle(DS.muted)
                                .padding(6)
                        } else if displayedItems.isEmpty && directIdOption == nil && directory.error.isEmpty {
                            Text("无匹配项")
                                .font(DS.fontCompact)
                                .foregroundStyle(DS.muted)
                                .padding(6)
                        }
                        if !directory.error.isEmpty {
                            HStack {
                                Text(directory.error)
                                    .font(DS.fontCompact)
                                    .foregroundStyle(DS.bad)
                                Button("重试") {
                                    directory.loadMoreOrRetry()
                                }
                                .buttonStyle(LinearButtonStyle(variant: .secondary, compact: true))
                            }
                            .padding(6)
                        }
                        if directory.cursor != nil, !directory.loading && directory.error.isEmpty {
                            Button("加载更多") {
                                directory.loadMoreOrRetry()
                            }
                            .buttonStyle(LinearButtonStyle(variant: .secondary, compact: true))
                            .padding(.top, 4)
                        }
                    }
                    .fixedSize(horizontal: false, vertical: true)
                    .onGeometryChange(for: CGFloat.self) { $0.size.height } action: { contentHeight = $0 }
                }
                .frame(height: min(contentHeight, 240))
            }
            .padding(10)
            .fixedSize(horizontal: false, vertical: true)
            .frame(width: 328)
            .background(DS.surface)
            .onAppear {
                onOpenChange(true)
                search()
            }
            .onChange(of: query) { search() }
            .onChange(of: userId) { search() }
            .onChange(of: connectionKey) { search() }
            .onChange(of: active) {
                if directory.items.isEmpty || directory.outdated { search() }
            }
            .onDisappear {
                directory.stop()
                onOpenChange(false)
            }
            .onExitCommand {
                guard !ResponderRestorer.shouldSuppressActiveEscape() else { return }
                isOpen = false
            }
        }
    }

    private func optionButton(_ item: RecordOption?) -> some View {
        let isSelected = item?.id == selected?.id
        return RecordOptionRowButton(
            isSelected: isSelected,
            action: {
                onSelect(item)
                isOpen = false
            }
        ) {
            HStack(spacing: 6) {
                VStack(alignment: .leading, spacing: 1) {
                    if let item {
                        HStack(spacing: 4) {
                            Text(item.name ?? item.email ?? kind.label)
                                .font(DS.fontCompactMedium)
                                .foregroundStyle(DS.ink)
                                .lineLimit(1)
                            Text("#\(item.id)")
                                .font(DS.fontPriorityMeta).monospacedDigit()
                                .foregroundStyle(DS.muted)
                        }
                        if let uid = item.user_id {
                            Text("\(item.user_name ?? item.user_email ?? "用户") #\(uid)")
                                .font(DS.fontCompact)
                                .monospacedDigit()
                                .foregroundStyle(DS.muted)
                                .lineLimit(1)
                        } else if let email = item.email, !email.isEmpty {
                            Text(verbatim: email)
                                .font(DS.fontCompact)
                                .foregroundStyle(DS.muted)
                                .lineLimit(1)
                        }
                    } else {
                        Text("全部\(kind.label)")
                            .font(DS.fontCompactMedium)
                            .foregroundStyle(DS.ink)
                    }
                }
                Spacer()
                if let status = item?.status, !status.isEmpty, status != "active" {
                    Text(status == "error" ? "异常" : "停用")
                        .font(DS.fontCompact)
                        .foregroundStyle(status == "error" ? DS.bad : DS.muted)
                        .padding(.horizontal, 5)
                        .padding(.vertical, 2)
                        .background(status == "error" ? DS.badBg : DS.surfaceSubtle)
                        .clipShape(RoundedRectangle(cornerRadius: DS.badgeRadius))
                }
                if isSelected {
                    Image(systemName: "checkmark")
                        .font(DS.iconFont(11, weight: .semibold))
                        .foregroundStyle(DS.accent)
                }
            }
        }
    }

    private func search() {
        if active, kind != .accounts {
            directory.search(kind: kind, query: query, userId: userId, connectionKey: connectionKey)
        }
    }
}

private struct RecordOptionRowButton<Content: View>: View {
    let isSelected: Bool
    let action: () -> Void
    @ViewBuilder let content: () -> Content
    @State private var hovered: Bool = false

    var body: some View {
        Button(action: action) {
            content()
                .padding(.horizontal, 8)
                .padding(.vertical, 5)
                .background(isSelected ? DS.accentBg : (hovered ? DS.hover : DS.clear))
                .clipShape(RoundedRectangle(cornerRadius: DS.insetRadius))
                .contentShape(Rectangle())
        }
        .buttonStyle(.linearPlain)
        .onHover { hovered = $0 }
    }
}

@MainActor
@Observable
final class RecordOptionDirectory {
    private(set) var items: [RecordOption] = []
    private(set) var cursor: String?
    private(set) var loading = false
    private(set) var error = ""
    /// `items` were found by an earlier search; the first page of the current one replaces them.
    private(set) var outdated = false
    private var filters: [URLQueryItem] = []
    private var userId: Int?
    private var connectionKey = ""
    @ObservationIgnored nonisolated(unsafe) private var request: Task<Void, Never>?

    deinit {
        request?.cancel()
    }

    func stop() {
        request?.cancel()
        request = nil
        loading = false
    }

    func search(kind: RecordOptionPickerView.Kind, query: String, userId: Int?, connectionKey: String = "") {
        stop()
        // Nothing found for another user or on another instance can be picked here.
        if self.userId != userId || self.connectionKey != connectionKey { items = [] }
        self.userId = userId
        self.connectionKey = connectionKey
        cursor = nil
        var next: [URLQueryItem] = [.init(name: "kind", value: kind.rawValue), .init(name: "limit", value: "50")]
        let q = query.trimmingCharacters(in: .whitespacesAndNewlines)
        if !q.isEmpty { next.append(.init(name: "q", value: q)) }
        if kind == .api_keys, let userId { next.append(.init(name: "user_id", value: String(userId))) }
        outdated = !items.isEmpty && (outdated || next != filters)
        filters = next
        load(debounce: !q.isEmpty)
    }

    func loadMoreOrRetry() {
        guard !loading, cursor != nil || !error.isEmpty else { return }
        load(debounce: false)
    }

    private func load(debounce: Bool) {
        let next = cursor
        let query = RecordQuery.encode(filters + (next.map { [.init(name: "cursor", value: $0)] } ?? []))
        let path = "/usage-record-options?\(query)"
        loading = true
        error = ""
        request = Task { @MainActor [weak self] in
            guard let self else { return }
            do {
                if debounce { try await Task.sleep(for: .milliseconds(250)) }
                let page: RecordOptionPage = try await RustBridge.shared.api("GET", path)
                try Task.checkCancellation()
                let shown = next == nil ? [] : self.items
                var seen = Set(shown.map(\.id))
                self.items = shown + page.items.filter { !$0.deleted && seen.insert($0.id).inserted }
                self.cursor = page.next_cursor
                self.outdated = false
            } catch {
                guard !Task.isCancelled else { return }
                if (error as? RustBridgeError)?.ignored != true {
                    self.error = error.localizedDescription
                }
            }
            self.loading = false
        }
    }
}
