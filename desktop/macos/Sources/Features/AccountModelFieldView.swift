import SwiftUI

/// Matches `AccountModelField` in `desktop/src/AccountModelField.tsx` (2-column grid: model input + refresh | source account select).
public struct AccountModelFieldView: View {
    public let label: String
    public let value: String
    public let accounts: [Account]
    public let online: Bool
    public let connectionKey: String
    public let onChange: @MainActor (String) -> Void

    @State private var textValue: String
    @State private var selectedAccountId: Int = 0
    @State private var models: [ModelOption] = []
    @State private var loading: Bool = false
    @State private var errorText: String = ""
    @State private var lastConnectionKey: String = ""
    @State private var pickerOpen: Bool = false
    @State private var pickerQuery: String = ""
    @State private var pickerButtonHovered: Bool = false

    public init(
        label: String,
        value: String,
        accounts: [Account],
        online: Bool,
        connectionKey: String,
        onChange: @escaping @MainActor (String) -> Void
    ) {
        self.label = label
        self.value = value
        self.accounts = accounts
        self.online = online
        self.connectionKey = connectionKey
        self.onChange = onChange
        self._textValue = State(initialValue: value)
    }

    private var candidateAccounts: [Account] {
        accounts.filter { !$0.name.isEmpty }
    }

    private var selectedAccountName: String {
        guard let found = candidateAccounts.first(where: { $0.id == selectedAccountId }) else {
            return "选择账号"
        }
        return "\(found.name) · \(PlatformMeta.priorityName(found.platform)) #\(found.id)"
    }

    private var filteredModels: [ModelOption] {
        let q = pickerQuery.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        guard !q.isEmpty else { return models }
        return models.filter { "\($0.id) \($0.titleText)".lowercased().contains(q) }
    }

    public var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            HStack(alignment: .top, spacing: 18) {
                VStack(alignment: .leading, spacing: 6) {
                    Text(label)
                        .font(DS.fontCompactMedium)
                        .foregroundStyle(DS.muted)

                    HStack(spacing: 6) {
                        LinearTextField(
                            text: $textValue,
                            prompt: "输入或选择模型 ID",
                            height: DS.controlHeight
                        )
                        .onChange(of: value) { _, next in
                            if textValue != next { textValue = next }
                        }
                        .onChange(of: textValue) { _, next in
                            if next != value { onChange(next) }
                        }

                        if !models.isEmpty {
                            Button {
                                pickerQuery = ""
                                pickerOpen.toggle()
                            } label: {
                                HStack(spacing: 5) {
                                    Text("候选 (\(models.count))")
                                        .font(DS.fontCompact)
                                        .monospacedDigit()
                                        .foregroundStyle(DS.ink)
                                    Image(systemName: "chevron.down")
                                        .font(DS.iconFont(10, weight: .semibold))
                                        .foregroundStyle(DS.muted)
                                }
                                .padding(.horizontal, 10)
                                .frame(height: DS.controlHeight)
                                .background(pickerButtonHovered ? DS.hover : DS.surface)
                                .overlay(RoundedRectangle(cornerRadius: DS.cornerRadius).strokeBorder(pickerButtonHovered ? DS.lineStrong : DS.line, lineWidth: 1))
                                .clipShape(RoundedRectangle(cornerRadius: DS.cornerRadius))
                                .contentShape(Rectangle())
                            }
                            .buttonStyle(.linearPlain)
                            .onHover { pickerButtonHovered = $0 }
                            .accessibilityLabel("\(label)候选")
                            .popover(isPresented: $pickerOpen, arrowEdge: .bottom) {
                                VStack(alignment: .leading, spacing: 8) {
                                    LinearSearchField(
                                        text: $pickerQuery,
                                        prompt: "搜索模型 ID 或名称",
                                        height: 28,
                                        compactFont: true,
                                        onSubmit: {
                                            if let first = filteredModels.first {
                                                onChange(first.id)
                                                pickerOpen = false
                                            }
                                        }
                                    )
                                    ScrollView {
                                        VStack(alignment: .leading, spacing: 2) {
                                            if filteredModels.isEmpty {
                                                Text("无匹配模型")
                                                    .font(DS.fontCompact)
                                                    .foregroundStyle(DS.muted)
                                                    .padding(6)
                                            } else {
                                                ForEach(filteredModels) { item in
                                                    AccountModelCandidateRow(
                                                        item: item,
                                                        isSelected: item.id == textValue
                                                    ) {
                                                        onChange(item.id)
                                                        pickerOpen = false
                                                    }
                                                }
                                            }
                                        }
                                    }
                                    .frame(maxHeight: 240)
                                }
                                .padding(10)
                                .frame(width: 320)
                                .background(DS.surface)
                                .onExitCommand {
                                    guard !ResponderRestorer.shouldSuppressActiveEscape() else { return }
                                    pickerOpen = false
                                }
                            }
                        }

                        LinearIconButton(
                            systemName: "arrow.clockwise",
                            label: "刷新模型列表",
                            size: 13,
                            boxSize: DS.controlHeight,
                            bordered: true,
                            disabled: !online || loading || selectedAccountId == 0
                        ) {
                            Task { await loadModels(accountId: selectedAccountId, refresh: true) }
                        }
                    }
                }
                .frame(maxWidth: .infinity, alignment: .leading)

                VStack(alignment: .leading, spacing: 6) {
                    Text("来源账号")
                        .font(DS.fontCompactMedium)
                        .foregroundStyle(DS.muted)

                    LinearSelect(
                        label: selectedAccountName,
                        accessibilityTitle: "\(label)来源账号",
                        height: DS.controlHeight,
                        expandWidth: true,
                        mutedLabel: selectedAccountId == 0,
                        disabled: !online || candidateAccounts.isEmpty,
                        entries: [
                            LinearMenuEntry(id: "0", title: "选择账号", checked: selectedAccountId == 0) {
                                selectedAccountId = 0
                                models = []
                                errorText = ""
                            },
                        ] + candidateAccounts.map { acc in
                            LinearMenuEntry(id: "\(acc.id)", title: "\(acc.name) · \(PlatformMeta.priorityName(acc.platform)) #\(acc.id)", checked: selectedAccountId == acc.id) {
                                if selectedAccountId != acc.id {
                                    models = []
                                    errorText = ""
                                    pickerOpen = false
                                }
                                selectedAccountId = acc.id
                            }
                        }
                    )
                }
                .frame(maxWidth: .infinity, alignment: .leading)
            }

            if !errorText.isEmpty {
                Text(errorText)
                    .font(DS.fontResetTime)
                    .foregroundStyle(DS.bad)
            }
        }
        .task(id: "\(connectionKey):\(online):\(selectedAccountId)") {
            if lastConnectionKey != connectionKey {
                lastConnectionKey = connectionKey
                selectedAccountId = 0
                models = []
                errorText = ""
                pickerOpen = false
                pickerQuery = ""
            }
            ModelDirectoryStore.shared.bindConnection(connectionKey)
            guard online, selectedAccountId > 0 else { return }
            await loadModels(accountId: selectedAccountId, refresh: false)
        }
        .onChange(of: candidateAccounts.map(\.id)) { _, ids in
            guard selectedAccountId != 0, !ids.contains(selectedAccountId) else { return }
            selectedAccountId = 0
            models = []
            errorText = ""
            pickerOpen = false
        }
    }

    private func loadModels(accountId: Int, refresh: Bool) async {
        guard online, accountId > 0 else { return }
        let capturedKey = lastConnectionKey.isEmpty ? connectionKey : lastConnectionKey
        loading = true
        errorText = ""
        defer {
            if lastConnectionKey == capturedKey { loading = false }
        }
        do {
            let list = try await ModelDirectoryStore.shared.readModels(accountId: accountId, refresh: refresh)
            guard !Task.isCancelled, lastConnectionKey == capturedKey, selectedAccountId == accountId else { return }
            models = list
        } catch {
            guard !Task.isCancelled, lastConnectionKey == capturedKey, selectedAccountId == accountId else { return }
            if ModelDirectoryStore.isRevoked(error) {
                models = []
                errorText = "所选账号认证已失效，请切换其他账号或直接输入模型 ID"
            } else {
                errorText = error.localizedDescription
            }
        }
    }
}

private struct AccountModelCandidateRow: View {
    let item: ModelOption
    let isSelected: Bool
    let action: () -> Void
    @State private var hovered: Bool = false

    var body: some View {
        let display = item.titleText
        Button(action: action) {
            HStack(spacing: 6) {
                VStack(alignment: .leading, spacing: 1) {
                    Text(verbatim: item.id)
                        .font(DS.fontMono11)
                        .foregroundStyle(DS.ink)
                        .lineLimit(1)
                    if display != item.id {
                        Text(display)
                            .font(DS.fontResetTime)
                            .foregroundStyle(DS.muted)
                            .lineLimit(1)
                    }
                }
                Spacer()
                if isSelected {
                    Image(systemName: "checkmark")
                        .font(DS.iconFont(11, weight: .semibold))
                        .foregroundStyle(DS.accent)
                }
            }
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
