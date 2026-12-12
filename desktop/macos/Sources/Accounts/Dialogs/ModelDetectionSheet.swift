import SwiftUI
import os

/// Matches `desktop/src/ModelDetectionDialog.tsx` (`schedule_mode: "smart" | "fixed"`, `last_automatic_started_at`, API-key `model_override`).
public struct ModelDetectionSheet: View {
    private static let logger = Logger(subsystem: DS.logSubsystem, category: "ModelDetectionSheet")
    public let account: Account
    @Bindable public var store: AppStore
    public let onClose: () -> Void

    private static let statusLabels: [String: String] = [
        "disabled": "未启用定时检测",
        "waiting": "等待下次检测",
        "paused": "已暂停",
        "queued": "已排队",
        "running": "检测中",
        "handling": "正在处置",
        "completed": "已完成",
        "failed": "失败",
        "cancelled": "已取消",
        "interrupted": "已中断",
        "needs_confirmation": "需确认",
    ]

    private static let notificationLabels: [String: String] = [
        "queued": "待推送",
        "retry": "待重试",
        "delivered": "已推送",
        "suppressed": "已取消",
        "failed": "投递失败",
    ]

    @State private var enabled: Bool = false
    @State private var scheduleMode: String = "smart"
    @State private var fixedIntervalText: String = "60"
    @State private var smartMinIntervalText: String = "5"
    @State private var modelOverride: String = ""
    @State private var globalModelId: String = ""
    /// Version of the reply the draft was read from (its model ID is `loadedModelId`); `nil` until the first read.
    @State private var draftVersion: String? = nil
    @State private var loadedModelId: String = ""
    @State private var serverModelId: String = ""
    @State private var candidateModels: [ModelOption] = []
    @State private var modelsReady: Bool = false
    @State private var loadingModels: Bool = false
    @State private var serverState: ModelDetectionReply?
    @State private var loading: Bool = true
    @State private var saving: Bool = false
    @State private var error: String = ""
    @State private var loadSeq: UInt64 = 0
    @State private var confirmDiscard: Bool = false

    public init(account: Account, store: AppStore, onClose: @escaping () -> Void) {
        self.account = account
        self.store = store
        self.onClose = onClose
    }

    private var isKeyAccount: Bool {
        account.type == "apikey"
    }

    private var isSmartMode: Bool {
        scheduleMode == "smart"
    }

    private var parsedFixedMinutes: Int? {
        guard let v = Int(fixedIntervalText.trimmingCharacters(in: .whitespacesAndNewlines)), v >= 1 else { return nil }
        return v
    }

    private var parsedSmartMinutes: Int? {
        guard let v = Int(smartMinIntervalText.trimmingCharacters(in: .whitespacesAndNewlines)), (5...30).contains(v) else { return nil }
        return v
    }

    private var invalidInterval: Bool {
        isSmartMode ? (parsedSmartMinutes == nil) : (parsedFixedMinutes == nil)
    }

    private var isDirty: Bool {
        guard let raw = serverState else { return false }
        return enabled != raw.enabled
            || scheduleMode != raw.schedule_mode.rawValue
            || fixedIntervalText != String(raw.interval_minutes)
            || smartMinIntervalText != String(raw.min_interval_minutes)
            || (isKeyAccount && modelOverride != (raw.model_override ?? ""))
    }

    private var effectiveSelectedModel: String {
        if isKeyAccount {
            return modelOverride.isEmpty ? globalModelId : modelOverride
        }
        return serverModelId.isEmpty ? globalModelId : serverModelId
    }

    private var modelAvailable: Bool {
        !effectiveSelectedModel.isEmpty && candidateModels.contains(where: { $0.id == effectiveSelectedModel })
    }

    private var modelChangedExternally: Bool {
        draftVersion != nil && serverState != nil && loadedModelId != serverModelId
    }

    public enum DraftUpdate: Equatable, Sendable {
        /// Take every field and the version from the new reply.
        case replaceAll
        /// Keep the edited fields but adopt the new reply's version and model.
        case adoptVersion
        /// Leave the draft, including its version, untouched.
        case keep
    }

    /// Matches `read(replaceDraft)` in `desktop/src/ModelDetectionDialog.tsx`: only an explicit
    /// re-read replaces an existing draft, and a failed directory read keeps the edits.
    public static func draftUpdate(hasDraft: Bool, replaceDraft: Bool, directoryLoaded: Bool) -> DraftUpdate {
        if !hasDraft || (replaceDraft && directoryLoaded) { return .replaceAll }
        return replaceDraft ? .adoptVersion : .keep
    }

    /// The recheck recovery only describes the current detection generation.
    public static func currentRecovery(_ reply: ModelDetectionReply?) -> DetectionRecovery? {
        guard let recovery = reply?.recheck_recovery, recovery.generation == reply?.generation else { return nil }
        return recovery
    }

    public static func recoveryText(_ recovery: DetectionRecovery) -> String {
        if recovery.status == "completed" && recovery.mark_cleared {
            return "已取消降智标记 · 调度保持不变"
        }
        if let reason = recovery.reason, !reason.isEmpty { return reason }
        return "正在核对标记"
    }

    public static func notificationLabel(_ reply: ModelDetectionReply?) -> String? {
        let notification = currentRecovery(reply) != nil ? reply?.recovery_notification : reply?.disposition_notification
        guard let status = notification?.status else { return nil }
        return notificationLabels[status] ?? "—"
    }

    private var lastDetectionDisplay: String {
        if let started = serverState?.last_automatic_started_at {
            return started.isEmpty ? "时间未知" : BeijingTime.fullTime(started)
        }
        if serverState?.last_result != nil {
            return "时间未知"
        }
        return "暂无记录"
    }

    private var isRunningJob: Bool {
        ["queued", "running", "retrying", "handling"].contains(serverState?.status ?? "")
    }

    private func requestDismiss(fromEscape: Bool = false) {
        switch LinearModalDismissPolicy.resolve(
            busy: saving,
            confirmDiscard: confirmDiscard,
            isDirty: isDirty
        ) {
        case .ignore:
            return
        case .cancelConfirmOverlay:
            confirmDiscard = false
        case .showConfirmOverlay:
            confirmDiscard = true
        case .close:
            onClose()
        }
    }

    public var body: some View {
        let activeJobId = serverState?.job_id ?? ""
        let rawStatus = serverState?.status ?? (enabled ? "waiting" : "disabled")

        ZStack {
            LinearModalCard(
                title: "定时检测",
                subtitle: "\(account.name) #\(account.id)",
                width: 520,
                closeDisabled: saving,
                onClose: { requestDismiss() }
            ) {
            if loading && serverState == nil {
                HStack(spacing: 8) {
                    ProgressView().controlSize(.small)
                    Text("正在读取检测设置…")
                        .font(DS.fontCompact)
                        .foregroundStyle(DS.muted)
                }
                .padding(.vertical, 16)
            } else {
                HStack {
                    Text("启用定时检测")
                        .font(DS.fontBodyMedium)
                        .foregroundStyle(DS.ink)
                    Spacer()
                    LinearSwitch(isOn: enabled, disabled: !store.state.online || saving, label: "启用定时检测") {
                        enabled.toggle()
                    }
                }
                .padding(12)
                .linearSurface(.flat, radius: DS.cornerRadius, background: DS.surfaceSubtle)

                HStack(alignment: .top, spacing: 12) {
                    VStack(alignment: .leading, spacing: 6) {
                        Text("检测模式")
                            .font(DS.fontCompactMedium)
                            .foregroundStyle(DS.muted)
                        LinearSelect(
                            selection: $scheduleMode,
                            options: [
                                ("smart", "智能"),
                                ("fixed", "固定"),
                            ],
                            accessibilityTitle: "检测模式",
                            height: DS.controlHeight,
                            expandWidth: true,
                            disabled: saving || !store.state.online
                        )
                    }
                    .frame(maxWidth: .infinity)

                    VStack(alignment: .leading, spacing: 6) {
                        Text(isSmartMode ? "最小间隔（分钟）" : "检测间隔（分钟）")
                            .font(DS.fontCompactMedium)
                            .foregroundStyle(DS.muted)
                        if isSmartMode {
                            LinearTextField(
                                text: $smartMinIntervalText,
                                prompt: "5–30",
                                height: DS.controlHeight,
                                invalid: invalidInterval,
                                disabled: saving || !store.state.online
                            )
                        } else {
                            LinearTextField(
                                text: $fixedIntervalText,
                                prompt: "≥ 1",
                                height: DS.controlHeight,
                                invalid: invalidInterval,
                                disabled: saving || !store.state.online
                            )
                        }
                    }
                    .frame(maxWidth: .infinity)
                }

                if isKeyAccount {
                    let defaultOptionLabel = account.platform == "openai"
                        ? "跟随全局（\(globalModelId.isEmpty ? "默认" : globalModelId)）"
                        : "请选择检测模型"
                    let currentLabel: String = {
                        if modelOverride.isEmpty { return defaultOptionLabel }
                        if let found = candidateModels.first(where: { $0.id == modelOverride }) {
                            return found.titleText
                        }
                        return "\(modelOverride)（当前不可用）"
                    }()

                    VStack(alignment: .leading, spacing: 6) {
                        Text("检测模型")
                            .font(DS.fontCompactMedium)
                            .foregroundStyle(DS.muted)
                        HStack(spacing: 8) {
                            LinearSelect(
                                label: currentLabel,
                                accessibilityTitle: "检测模型",
                                height: DS.controlHeight,
                                expandWidth: true,
                                disabled: saving || !store.state.online || !modelsReady,
                                entries: [
                                    LinearMenuEntry(id: "__default__", title: defaultOptionLabel, checked: modelOverride.isEmpty) {
                                        modelOverride = ""
                                    },
                                ] + (candidateModels.isEmpty ? [] : [.separator()]) + candidateModels.map { item in
                                    LinearMenuEntry(
                                        id: item.id,
                                        title: item.titleText,
                                        checked: modelOverride == item.id
                                    ) {
                                        modelOverride = item.id
                                    }
                                }
                            )

                            LinearIconButton(
                                systemName: "arrow.clockwise",
                                label: "刷新模型列表",
                                size: 13,
                                boxSize: DS.controlHeight,
                                bordered: true,
                                disabled: !store.state.online || loadingModels || saving
                            ) {
                                Task { await readAll(replaceDraft: false, refreshDirectory: true) }
                            }
                        }
                    }
                }

                if modelChangedExternally {
                    Text("自动检测模型已变化，请重新读取后保存；当前草稿已保留。")
                        .font(DS.fontCompact)
                        .foregroundStyle(DS.bad)
                } else if modelsReady && !loadingModels && store.state.online && error.isEmpty && !modelAvailable {
                    Text(effectiveSelectedModel.isEmpty ? "请先选择该账号的检测模型。" : "所选模型不在当前账号上游模型目录中。")
                        .font(DS.fontCompact)
                        .foregroundStyle(DS.bad)
                }

                VStack(alignment: .leading, spacing: 6) {
                    Rectangle().fill(DS.line).frame(height: 1).padding(.bottom, 4)
                    metaLine("状态", Self.statusLabels[rawStatus] ?? "等待核对")
                    let eng = ModelTestEngine.name(for: serverState?.engine)
                    let samples = serverState?.sample_count ?? 3
                    metaLine("检测源", "\(eng) · \(samples) 组")
                    metaLine("上次检测（开始）", lastDetectionDisplay)
                    if serverState?.schedule_mode == .smart {
                        let reqCount = serverState?.recent_request_count
                        metaLine("最近一小时调用", reqCount.map { "\($0) 次" } ?? "暂不可用")
                        let eff = serverState?.effective_interval_minutes
                        let effText = eff.map { "\($0) 分钟" } ?? (reqCount == 0 ? "无调用，已暂停" : "等待调用统计")
                        metaLine("当前周期", effText)
                    }
                    metaLine("下次执行", BeijingTime.fullTime(serverState?.next_at))
                    if let reason = serverState?.reason, !reason.isEmpty {
                        metaLine("原因", reason)
                    }
                    if let cool = serverState?.next_allowed_at,
                       let d = BeijingTime.parseISO(cool), d > Date()
                    {
                        metaLine("冷却至", BeijingTime.fullTime(cool))
                    }
                    if let recovery = Self.currentRecovery(serverState) {
                        metaLine("复查结果", Self.recoveryText(recovery))
                    } else if let disp = serverState?.disposition {
                        let m = disp.marked ? "标记已保存" : "标记待保存"
                        let sv = disp.schedule_verified ? "停调度已确认" : "停调度待确认"
                        metaLine("处置", "\(m) · \(sv)")
                    }
                    if let label = Self.notificationLabel(serverState) {
                        metaLine("结果通知", label)
                    }
                    let lastPred = serverState?.last_result?.report?.prediction_name
                        ?? (serverState?.last_result?.status.flatMap { Self.statusLabels[$0] })
                        ?? "—"
                    metaLine("最近结果", lastPred)
                }

                if !activeJobId.isEmpty {
                    HStack(spacing: 8) {
                        Button("查看任务") {
                            store.accountModal = .modelTest(account)
                        }
                        .buttonStyle(LinearButtonStyle(variant: .secondary, compact: true))
                        if ["queued", "running", "retrying"].contains(rawStatus) {
                            Button("取消任务") {
                                Task { await cancelActiveJob(activeJobId) }
                            }
                            .buttonStyle(LinearButtonStyle(variant: .secondary, compact: true))
                            .disabled(saving || !store.state.online)
                        }
                        Spacer()
                    }
                }
            }

            if !error.isEmpty {
                HStack(spacing: 8) {
                    Text(error)
                        .font(DS.fontCompact)
                        .foregroundStyle(DS.bad)
                    Button("重试") {
                        Task { await readAll(replaceDraft: false, refreshDirectory: false) }
                    }
                    .font(DS.fontCompactMedium)
                    .foregroundStyle(DS.accent)
                    .buttonStyle(.linearPlain)
                }
            }
        } footer: {
            Button("重新读取") {
                Task { await readAll(replaceDraft: true, refreshDirectory: false) }
            }
            .buttonStyle(LinearButtonStyle(variant: .secondary))
            .disabled(saving || loading || !store.state.online)

            Spacer()

            Button("关闭") { requestDismiss() }
                .buttonStyle(LinearButtonStyle(variant: .secondary))
                .disabled(saving)

            let blockedByModel = enabled && (!modelsReady || !modelAvailable || !error.isEmpty)
            Button(saving ? "保存中…" : "保存") {
                Task { await save() }
            }
            .buttonStyle(LinearButtonStyle(variant: .primary))
            .disabled(!store.state.online || loading || loadingModels || saving || invalidInterval || modelChangedExternally || blockedByModel)
            }

            if confirmDiscard {
                LinearDiscardConfirmOverlay(
                    onKeep: { confirmDiscard = false },
                    onDiscard: onClose
                )
            }
        }
        .sub2opsDialogFocus(
            canBackdropDismiss: !saving && !isRunningJob && !isDirty && !confirmDiscard,
            onBackdrop: {
                if confirmDiscard {
                    confirmDiscard = false
                } else if !isRunningJob {
                    requestDismiss()
                }
            },
            onEscape: { requestDismiss(fromEscape: true) }
        )
        .task(id: "\(store.connectionKey):\(account.id):\(store.state.online)") {
            guard store.state.online else {
                loading = false
                return
            }
            await readAll(replaceDraft: false, refreshDirectory: false)
            var hadPollError = false
            while !Task.isCancelled && store.state.online {
                let isActive = ["queued", "running", "retrying", "handling"].contains(serverState?.status ?? "")
                try? await Task.sleep(for: .seconds(isActive ? 2 : 10))
                guard !Task.isCancelled, store.state.online, !saving else { continue }
                do {
                    let latest: ModelDetectionReply = try await RustBridge.shared.api("GET", "/accounts/\(account.id)/model-detection")
                    serverState = latest
                    serverModelId = latest.model_id
                    if hadPollError {
                        hadPollError = false
                        error = ""
                    }
                } catch {
                    if !Task.isCancelled && (error as? RustBridgeError)?.ignored != true {
                        hadPollError = true
                        Self.logger.warning("Model detection poll failed: \(error.localizedDescription, privacy: .public)")
                        self.error = error.localizedDescription
                    }
                }
            }
        }
    }

    private func metaLine(_ label: String, _ value: String) -> some View {
        HStack(alignment: .firstTextBaseline) {
            Text(label)
                .font(DS.fontCompact)
                .foregroundStyle(DS.muted)
                .frame(width: 112, alignment: .leading)
            Text(value)
                .font(DS.fontCompact)
                .monospacedDigit()
                .foregroundStyle(DS.ink)
            Spacer()
        }
    }

    private func readAll(replaceDraft: Bool, refreshDirectory: Bool) async {
        guard store.state.online else { return }
        loadSeq &+= 1
        let capturedSeq = loadSeq
        let capturedKey = store.connectionKey
        let accountId = account.id
        ModelDirectoryStore.shared.bindConnection(capturedKey)
        if serverState == nil { loading = true }
        loadingModels = true
        error = ""
        defer {
            if loadSeq == capturedSeq && store.connectionKey == capturedKey {
                loading = false
                loadingModels = false
            }
        }

        async let detectionFetch: Result<ModelDetectionReply, Error> = {
            do {
                let raw: ModelDetectionReply = try await RustBridge.shared.api("GET", "/accounts/\(accountId)/model-detection")
                return .success(raw)
            } catch {
                return .failure(error)
            }
        }()
        async let modelsFetch: Result<[ModelOption], Error> = {
            do {
                let list = try await ModelDirectoryStore.shared.readModels(accountId: accountId, refresh: refreshDirectory)
                return .success(list)
            } catch {
                return .failure(error)
            }
        }()

        let (detResult, modResult) = await (detectionFetch, modelsFetch)
        guard !Task.isCancelled, loadSeq == capturedSeq, store.connectionKey == capturedKey else { return }

        switch detResult {
        case .success(let raw):
            serverState = raw
            globalModelId = raw.global_model_id
            serverModelId = raw.model_id
            let directoryLoaded = if case .success = modResult { true } else { false }
            switch Self.draftUpdate(hasDraft: draftVersion != nil, replaceDraft: replaceDraft, directoryLoaded: directoryLoaded) {
            case .replaceAll:
                enabled = raw.enabled
                scheduleMode = raw.schedule_mode.rawValue
                fixedIntervalText = String(raw.interval_minutes)
                smartMinIntervalText = String(raw.min_interval_minutes)
                modelOverride = raw.model_override ?? ""
                draftVersion = raw.version
                loadedModelId = raw.model_id
            case .adoptVersion:
                draftVersion = raw.version
                loadedModelId = raw.model_id
            case .keep:
                break
            }
        case .failure(let err):
            self.error = err.localizedDescription
            return
        }

        switch modResult {
        case .success(let list):
            candidateModels = list
            modelsReady = true
        case .failure(let err):
            if ModelDirectoryStore.isRevoked(err) {
                candidateModels = []
                modelsReady = false
            }
            self.error = err.localizedDescription
        }
    }

    private func cancelActiveJob(_ jobId: String) async {
        guard !saving, store.state.online else { return }
        saving = true
        defer { saving = false }
        do {
            try await RustBridge.shared.apiVoid("POST", "/model-tests/\(jobId)/cancel", body: .object([:]))
            await readAll(replaceDraft: false, refreshDirectory: false)
        } catch {
            store.report(error)
        }
    }

    private func save() async {
        guard let serverState, let draftVersion else { return }
        let fixedMins = parsedFixedMinutes ?? (serverState.interval_minutes)
        let smartMins = parsedSmartMinutes ?? (serverState.min_interval_minutes)
        if isSmartMode && parsedSmartMinutes == nil {
            error = "智能模式最小间隔需为 5–30 分钟整数"
            return
        }
        if !isSmartMode && parsedFixedMinutes == nil {
            error = "固定模式检测间隔至少为 1 分钟整数"
            return
        }

        saving = true
        error = ""
        defer { saving = false }

        var body: [String: JSONValue] = [
            "expected_version": .string(draftVersion),
            "enabled": .bool(enabled),
            "schedule_mode": .string(isSmartMode ? "smart" : "fixed"),
            "interval_minutes": .int(Int64(max(1, fixedMins))),
            "min_interval_minutes": .int(Int64(min(30, max(5, smartMins)))),
        ]
        if isKeyAccount {
            let trimmedOverride = modelOverride.trimmingCharacters(in: .whitespacesAndNewlines)
            body["model_override"] = trimmedOverride.isEmpty ? .null : .string(trimmedOverride)
        }

        do {
            try await RustBridge.shared.apiVoid(
                "PUT",
                "/accounts/\(account.id)/model-detection",
                body: .object(body)
            )
            store.refresh()
            store.showToast("已保存 \(account.name) 定时检测设置")
            onClose()
        } catch {
            self.error = error.localizedDescription
            store.report(error)
        }
    }
}
