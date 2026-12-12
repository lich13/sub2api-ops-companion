import SwiftUI

extension TemplatesHeader {
    var orderList: [String] { template_order ?? [] }
    var metaMap: [String: TemplateMetaEntry] { template_meta ?? [:] }
}

struct AccountTemplateTargetPreview: Decodable, Sendable {
    var account: AccountEntry?

    struct AccountEntry: Decodable, Sendable, Equatable {
        var id: Int
        var eligible: Bool
        var passthrough: Bool
        var version: String
        var config: ModelProfileReply
        var reason: String?
    }
}

struct TemplateDraft: Sendable, Equatable {
    var name: String
    var profile: ModelProfileReply
}

public struct AccountTemplatesSheet: View {
    @Bindable public var store: AppStore
    public let targetAccount: Account?
    /// Set when opened from the batch toolbar; the template then applies to every one of them.
    public let targetAccounts: [Account]?
    public let onClose: () -> Void

    @State var saved: TemplatesHeader?
    @State var drafts: [String: TemplateDraft] = [:]
    @State var creating: TemplateDraft?
    @State var deleteId: String?
    @State var selectedTemplateId: String = ""
    @State var selectedAccountId: Int = 0
    @State var previews: [Int: AccountTemplateTargetPreview.AccountEntry] = [:]
    @State var previewErrors: [Int: String] = [:]
    @State var previewSeq: UInt64 = 0
    @State var batch: OperationBatch?
    @State var batchError: String = ""
    @State var pendingRequest = PendingBatchRequest()
    @State var busy: Bool = false
    @State var error: String = ""
    @State private var confirmDiscard: Bool = false

    public init(
        store: AppStore,
        targetAccount: Account?,
        targetAccounts: [Account]? = nil,
        onClose: @escaping () -> Void
    ) {
        self.store = store
        self.targetAccount = targetAccount
        self.targetAccounts = targetAccounts
        self.onClose = onClose
        let eligible = store.accounts.filter { $0.platform == "openai" && ["oauth", "apikey"].contains($0.type) }
        let seedId = targetAccount?.id ?? targetAccounts?.first?.id ?? eligible.first?.id ?? 0
        self._selectedAccountId = State(initialValue: seedId)
    }

    private var eligibleAccounts: [Account] {
        store.accounts.filter { $0.platform == "openai" && ["oauth", "apikey"].contains($0.type) }
    }

    var targetIds: [Int] {
        Self.targetIds(targetAccounts: targetAccounts, selectedAccountId: selectedAccountId)
    }

    private func targetName(_ id: Int) -> String {
        store.accountById[id]?.name
            ?? targetAccounts?.first(where: { $0.id == id })?.name
            ?? targetAccount?.name
            ?? "账号"
    }

    private func isDirty(_ id: String) -> Bool {
        guard let saved,
              let draft = drafts[id],
              let meta = saved.metaMap[id],
              let orig = saved.templates[id]
        else { return false }
        return draft.name != meta.name || draft.profile != orig
    }

    private var dirtyAny: Bool {
        creating != nil || drafts.keys.contains(where: isDirty)
    }

    private var isBatchRunning: Bool {
        Self.isRunning(batch)
    }

    var readyToApply: Bool {
        Self.isReady(targetIds: targetIds, previews: previews)
    }

    private var followKey: String {
        "\(store.connectionKey):\(batch?.batch_id ?? ""):\(store.state.online):\(batchError.isEmpty)"
    }

    private var failure: String {
        if !error.isEmpty { return error }
        return targetIds.lazy.compactMap { previewErrors[$0] }.first ?? ""
    }

    public var body: some View {
        ZStack {
            LinearModalCard(
                title: "账号模板",
                subtitle: targetAccount.map { "\($0.name) #\($0.id)" },
                width: 720,
                closeDisabled: busy,
                onClose: { requestClose(fromEscape: false) }
            ) {
                if saved == nil {
                    HStack(spacing: 8) {
                        if busy { ProgressView().controlSize(.small) }
                        Text(error.isEmpty ? "正在读取模板…" : error)
                            .font(DS.fontCompact)
                            .foregroundStyle(error.isEmpty ? DS.muted : DS.bad)
                        if !error.isEmpty {
                            Spacer()
                            Button("重新读取") {
                                Task { await reloadAll() }
                            }
                            .buttonStyle(LinearButtonStyle(variant: .secondary, compact: true))
                        }
                    }
                    .padding(.vertical, 18)
                } else if let saved {
                    LinearBoundedScrollView(maxHeight: 470) {
                        VStack(alignment: .leading, spacing: 14) {
                            LazyVGrid(
                                columns: [GridItem(.flexible(), spacing: 12), GridItem(.flexible(), spacing: 12)],
                                alignment: .leading,
                                spacing: 12
                            ) {
                                ForEach(saved.orderList, id: \.self) { id in
                                    if drafts[id] != nil {
                                        templateCard(id: id, saved: saved)
                                    }
                                }
                                if creating != nil {
                                    creatingCard
                                }
                            }

                            HStack(spacing: 8) {
                                Button("放弃修改") {
                                    resetDrafts(from: saved)
                                    creating = nil
                                    deleteId = nil
                                    error = ""
                                }
                                .buttonStyle(LinearButtonStyle(variant: .secondary, compact: true))
                                .disabled(!dirtyAny || busy || !store.state.online)

                                Button {
                                    creating = TemplateDraft(name: "", profile: .empty)
                                } label: {
                                    Label("新增模板", systemImage: "plus")
                                }
                                .buttonStyle(LinearButtonStyle(variant: .secondary, compact: true))
                                .disabled(busy || !store.state.online || saved.orderList.count >= 32 || creating != nil)

                                Spacer()
                            }

                            Rectangle().fill(DS.line).frame(height: 1)

                            applySection(saved: saved)
                        }
                    }
                }

                let alertMsg = failure
                if !alertMsg.isEmpty && saved != nil {
                    HStack(spacing: 8) {
                        Text(alertMsg)
                            .font(DS.fontCompact)
                            .foregroundStyle(DS.bad)
                        Spacer()
                        Button("重新读取") {
                            Task { await reloadAll() }
                        }
                        .buttonStyle(LinearButtonStyle(variant: .secondary, compact: true))
                        .disabled(busy || !store.state.online)
                    }
                }
            } footer: {
                Spacer()
                Button("关闭") {
                    requestClose(fromEscape: false)
                }
                .buttonStyle(LinearButtonStyle(variant: .secondary))
                .disabled(busy)
            }
            if confirmDiscard {
                LinearDiscardConfirmOverlay(
                    onKeep: { confirmDiscard = false },
                    onDiscard: onClose
                )
            }
        }
        .sub2opsDialogFocus(
            canBackdropDismiss: !busy && !dirtyAny && deleteId == nil && !confirmDiscard,
            onBackdrop: { requestClose(fromEscape: false) },
            onEscape: { requestClose(fromEscape: true) }
        )
        .task(id: "\(store.connectionKey):\(store.state.online)") {
            guard store.state.online else { return }
            await readTemplates()
        }
        .task(id: "\(store.connectionKey):\(store.state.online):\(targetIds)") {
            guard store.state.online else { return }
            await readAccountPreviews()
        }
        .task(id: followKey) {
            await followBatch()
        }
    }

    private func templateCard(id: String, saved: TemplatesHeader) -> some View {
        let currentDraft = drafts[id] ?? TemplateDraft(name: "", profile: .empty)
        let dirty = isDirty(id)
        return VStack(alignment: .leading, spacing: 8) {
            HStack(spacing: 6) {
                TrimmedEntryField(
                    value: currentDraft.name,
                    prompt: "模板名称",
                    font: DS.fontCompactSemibold,
                    horizontalPadding: 8,
                    height: 30,
                    cornerRadius: DS.insetRadius,
                    trimWhitespace: false,
                    disabled: busy || !store.state.online
                ) { next in
                    var updated = drafts[id] ?? currentDraft
                    updated.name = next
                    drafts[id] = updated
                }

                LinearIconButton(
                    systemName: "square.and.arrow.down",
                    label: "保存\(currentDraft.name)模板",
                    size: 13,
                    boxSize: 28,
                    bordered: true,
                    disabled: busy || !store.state.online || (!dirty && saved.configured)
                ) {
                    Task { await mutateTemplate(method: "PUT", id: id) }
                }

                LinearIconButton(
                    systemName: "trash",
                    label: "删除\(currentDraft.name)模板",
                    size: 13,
                    boxSize: 28,
                    bordered: true,
                    destructive: true,
                    disabled: busy || !store.state.online
                ) {
                    deleteId = id
                }
            }

            if deleteId == id {
                HStack(spacing: 8) {
                    Text("删除“\(currentDraft.name)”？")
                        .font(DS.fontCompact)
                        .foregroundStyle(DS.bad)
                    Spacer()
                    Button("确认删除") {
                        Task { await mutateTemplate(method: "DELETE", id: id) }
                    }
                    .buttonStyle(LinearButtonStyle(variant: .danger, compact: true))
                    .disabled(busy || !store.state.online)
                    Button("取消") { deleteId = nil }
                        .buttonStyle(LinearButtonStyle(variant: .secondary, compact: true))
                        .disabled(busy)
                }
                .padding(8)
                .background(DS.badBg)
                .clipShape(RoundedRectangle(cornerRadius: DS.insetRadius))
            }

            profileFieldsEditor(
                profile: currentDraft.profile,
                labelPrefix: currentDraft.name
            ) { nextProfile in
                var updated = drafts[id] ?? currentDraft
                updated.profile = nextProfile
                drafts[id] = updated
            }
        }
        .padding(12)
        .frame(maxWidth: .infinity, alignment: .topLeading)
        .background(DS.surfaceSubtle)
        .overlay(RoundedRectangle(cornerRadius: DS.panelRadius).strokeBorder(selectedTemplateId == id ? DS.accent : DS.line, lineWidth: 1))
        .clipShape(RoundedRectangle(cornerRadius: DS.panelRadius))
    }

    private var creatingCard: some View {
        let currentDraft = creating ?? TemplateDraft(name: "", profile: .empty)
        return VStack(alignment: .leading, spacing: 8) {
            HStack(spacing: 6) {
                TrimmedEntryField(
                    value: currentDraft.name,
                    prompt: "新模板名称",
                    font: DS.fontCompactSemibold,
                    horizontalPadding: 8,
                    height: 30,
                    cornerRadius: DS.insetRadius,
                    borderColor: DS.accent,
                    trimWhitespace: false,
                    disabled: busy || !store.state.online
                ) { next in
                    var updated = creating ?? currentDraft
                    updated.name = next
                    creating = updated
                }

                LinearIconButton(
                    systemName: "checkmark",
                    label: "保存新模板",
                    size: 13,
                    boxSize: 28,
                    bordered: true,
                    disabled: busy || !store.state.online
                ) {
                    Task { await mutateTemplate(method: "POST", id: nil) }
                }

                LinearIconButton(
                    systemName: "xmark",
                    label: "取消新增模板",
                    size: 13,
                    boxSize: 28,
                    bordered: true,
                    disabled: busy
                ) {
                    creating = nil
                }
            }

            profileFieldsEditor(
                profile: currentDraft.profile,
                labelPrefix: currentDraft.name.isEmpty ? "新模板" : currentDraft.name
            ) { nextProfile in
                var updated = creating ?? currentDraft
                updated.profile = nextProfile
                creating = updated
            }
        }
        .padding(12)
        .frame(maxWidth: .infinity, alignment: .topLeading)
        .background(DS.surfaceSubtle)
        .overlay(RoundedRectangle(cornerRadius: DS.panelRadius).strokeBorder(DS.accent, lineWidth: 1))
        .clipShape(RoundedRectangle(cornerRadius: DS.panelRadius))
    }

    private func profileFieldsEditor(
        profile: ModelProfileReply,
        labelPrefix: String,
        onUpdate: @escaping (ModelProfileReply) -> Void
    ) -> some View {
        let itemCount = profile.whitelist.count + profile.mappings.count
        return VStack(alignment: .leading, spacing: 8) {
            Text(itemCount == 0 ? "不限制模型" : "\(itemCount) 项策略")
                .font(DS.fontResetTime)
                .monospacedDigit()
                .foregroundStyle(DS.muted)

            HStack {
                Text("白名单")
                    .font(DS.fontCompactSemibold)
                    .foregroundStyle(DS.ink)
                Spacer()
                Button("+ 添加") {
                    var next = profile
                    next.appendWhitelist([""])
                    onUpdate(next)
                }
                .buttonStyle(LinearButtonStyle(variant: .ghost, compact: true))
                .disabled(busy || !store.state.online)
            }

            ForEach(Array(profile.whitelist.enumerated()), id: \.offset) { idx, current in
                HStack(spacing: 4) {
                    TrimmedEntryField(
                        value: current,
                        prompt: "\(labelPrefix)白名单 \(idx + 1)",
                        font: DS.fontCompact,
                        horizontalPadding: 7,
                        height: 28,
                        cornerRadius: DS.insetRadius,
                        disabled: busy || !store.state.online
                    ) { trimmed in
                        var next = profile
                        next.setWhitelist(at: idx, trimmed)
                        onUpdate(next)
                    }

                    LinearIconButton(systemName: "xmark", label: "删除白名单 \(idx + 1)", size: 11, boxSize: 24, disabled: busy) {
                        var next = profile
                        next.removeWhitelist(at: idx)
                        onUpdate(next)
                    }
                }
            }

            HStack {
                Text("模型映射")
                    .font(DS.fontCompactSemibold)
                    .foregroundStyle(DS.ink)
                Spacer()
                Button("+ 添加") {
                    var next = profile
                    next.appendMapping()
                    onUpdate(next)
                }
                .buttonStyle(LinearButtonStyle(variant: .ghost, compact: true))
                .disabled(busy || !store.state.online)
            }

            ForEach(Array(profile.mappings.enumerated()), id: \.offset) { idx, rule in
                HStack(spacing: 4) {
                    TrimmedEntryField(
                        value: rule.source,
                        prompt: "请求模型",
                        font: DS.fontCompact,
                        horizontalPadding: 6,
                        height: 28,
                        cornerRadius: DS.insetRadius,
                        disabled: busy || !store.state.online
                    ) { trimmed in
                        var next = profile
                        next.setMappingSource(at: idx, trimmed)
                        onUpdate(next)
                    }

                    Image(systemName: "arrow.right")
                        .font(DS.iconFont(10))
                        .foregroundStyle(DS.muted)

                    TrimmedEntryField(
                        value: rule.target,
                        prompt: "转发模型",
                        font: DS.fontCompact,
                        horizontalPadding: 6,
                        height: 28,
                        cornerRadius: DS.insetRadius,
                        disabled: busy || !store.state.online
                    ) { trimmed in
                        var next = profile
                        next.setMappingTarget(at: idx, trimmed)
                        onUpdate(next)
                    }

                    LinearIconButton(systemName: "xmark", label: "删除映射 \(idx + 1)", size: 11, boxSize: 24, disabled: busy) {
                        var next = profile
                        next.removeMapping(at: idx)
                        onUpdate(next)
                    }
                }
            }
        }
    }

    private func applySection(saved: TemplatesHeader) -> some View {
        let selectedProfile = saved.templates[selectedTemplateId]
        let ids = targetIds
        let accountMenuLabel: String = {
            if targetAccounts != nil {
                return "已选择 \(ids.count) 个账号"
            }
            if let acc = eligibleAccounts.first(where: { $0.id == selectedAccountId }) ?? targetAccount {
                return "\(acc.name) #\(acc.id)"
            }
            return "选择 OpenAI OAuth 或 Key 账号"
        }()

        return VStack(alignment: .leading, spacing: 10) {
            HStack {
                Text("应用到账号")
                    .font(DS.fontCompactSemibold)
                    .foregroundStyle(DS.ink)
                Spacer()
                LinearIconButton(
                    systemName: "arrow.clockwise",
                    label: "刷新模板应用预览",
                    size: 12,
                    boxSize: 28,
                    bordered: true,
                    disabled: busy || !store.state.online || isBatchRunning
                ) {
                    pendingRequest.reset()
                    batch = nil
                    batchError = ""
                    Task { await reloadAll() }
                }
            }

            HStack(spacing: 8) {
                LinearSelect(
                    label: accountMenuLabel,
                    accessibilityTitle: "选择应用账号",
                    height: DS.controlHeightCompact,
                    expandWidth: true,
                    compactFont: true,
                    disabled: busy || !store.state.online || targetAccount != nil || targetAccounts != nil || isBatchRunning,
                    entries: [
                        LinearMenuEntry(id: "0", title: "选择 OpenAI OAuth 或 Key 账号", checked: selectedAccountId == 0) {
                            selectedAccountId = 0
                            batch = nil
                        },
                    ] + eligibleAccounts.map { acc in
                        LinearMenuEntry(id: "\(acc.id)", title: "\(acc.name) #\(acc.id)", checked: selectedAccountId == acc.id) {
                            selectedAccountId = acc.id
                            batch = nil
                        }
                    }
                )

                LinearSelect(
                    label: saved.metaMap[selectedTemplateId]?.name ?? "选择账号模板",
                    accessibilityTitle: "选择账号模板",
                    height: DS.controlHeightCompact,
                    width: 200,
                    compactFont: true,
                    disabled: busy || !store.state.online || isBatchRunning || saved.orderList.isEmpty,
                    entries: saved.orderList.map { tplId in
                        LinearMenuEntry(
                            id: tplId,
                            title: saved.metaMap[tplId]?.name ?? tplId,
                            checked: selectedTemplateId == tplId
                        ) {
                            selectedTemplateId = tplId
                            batch = nil
                        }
                    }
                )

                Button("应用模板") {
                    Task { await applySelectedTemplate(saved: saved) }
                }
                .buttonStyle(LinearButtonStyle(variant: .primary, compact: true))
                .disabled(
                    busy
                        || !store.state.online
                        || !readyToApply
                        || !saved.configured
                        || selectedProfile == nil
                        || isDirty(selectedTemplateId)
                        || isBatchRunning
                )
            }

            ForEach(ids, id: \.self) { id in
                targetPreviewRow(id: id, selectedProfile: selectedProfile)
            }

            if !batchError.isEmpty {
                HStack(spacing: 8) {
                    Text(batchError)
                        .font(DS.fontCompact)
                        .foregroundStyle(DS.bad)
                    Spacer()
                    Button("重试读取") {
                        Task { await readBatch() }
                    }
                    .buttonStyle(LinearButtonStyle(variant: .secondary, compact: true))
                    .disabled(busy || !store.state.online)
                }
            }
        }
    }

    private func targetPreviewRow(id: Int, selectedProfile: ModelProfileReply?) -> some View {
        let entry = previews[id]
        let job = batch?.items.first(where: { $0.account_id == id })
        return VStack(alignment: .leading, spacing: 4) {
            HStack {
                Text("\(targetName(id)) #\(id)")
                    .font(DS.fontCompactSemibold)
                    .monospacedDigit()
                    .foregroundStyle(DS.ink)
                Spacer()
                if let job {
                    Text(OperationStore.statusLabel(job.status))
                        .font(DS.fontPriorityMeta)
                        .foregroundStyle(job.status == "failed" ? DS.bad : DS.muted)
                }
            }
            if let entry {
                if let selectedProfile {
                    let unchanged = entry.config == selectedProfile ? "\n无变化" : ""
                    Text("当前：\(entry.config.policySummary)\n目标：\(selectedProfile.policySummary)\(unchanged)")
                        .font(DS.fontResetTime)
                        .foregroundStyle(DS.muted)
                }
                if !entry.eligible || entry.passthrough {
                    Text(entry.reason ?? (entry.passthrough ? "透传模式会绕过模型限制，不能自动修改。" : "此账号不支持独立应用模板。"))
                        .font(DS.fontResetTime)
                        .foregroundStyle(DS.bad)
                }
            } else {
                let failed = previewErrors[id]
                Text(failed ?? "读取中…")
                    .font(DS.fontResetTime)
                    .foregroundStyle(failed == nil ? DS.muted : DS.bad)
            }
            if let reason = job?.reason, !reason.isEmpty {
                Text(reason)
                    .font(DS.fontResetTime)
                    .foregroundStyle(job?.status == "failed" || job?.status == "needs_confirmation" ? DS.bad : DS.muted)
            }
        }
        .padding(10)
        .frame(maxWidth: .infinity, alignment: .leading)
        .linearSurface(.flat, radius: DS.insetRadius, background: DS.surfaceSubtle)
    }

    private func requestClose(fromEscape: Bool) {
        guard !busy else { return }
        if confirmDiscard {
            confirmDiscard = false
            return
        }
        if deleteId != nil {
            deleteId = nil
            return
        }
        if dirtyAny {
            confirmDiscard = true
            return
        }
        onClose()
    }

    func resetDrafts(from value: TemplatesHeader) {
        drafts = Self.draftsOf(value)
        if value.templates[selectedTemplateId] == nil {
            selectedTemplateId = value.orderList.first ?? ""
        }
    }
}
