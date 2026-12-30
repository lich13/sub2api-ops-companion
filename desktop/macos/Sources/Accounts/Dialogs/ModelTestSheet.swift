import SwiftUI

/// Matches `ModelTestDialog` in `desktop/src/ModelTestDialog.tsx`.
public struct ModelTestSheet: View {
    public let account: Account
    @Bindable public var store: AppStore
    public let onClose: () -> Void

    @State private var lifecycle = DialogTaskLifecycle()
    @State private var sampleCount: Int = 1
    @State private var concurrency: Int = 1
    @State private var tokenizerProbe: Bool = false
    @State private var selectedModel: String = ""
    @State private var userSelectedModel: Bool = false
    @State private var confirmDiscard: Bool = false

    private var models: [ModelOption] { lifecycle.models }
    private var loadingModels: Bool { lifecycle.loadingModels }
    private var modelError: String { lifecycle.modelError }

    @State private var verdictMode: String = "strict"
    @State private var degradedTarget: String = DefaultModelId.legacyDegraded.rawValue
    @State private var savedVerdictMode: String = "strict"
    @State private var savedDegradedTarget: String = DefaultModelId.legacyDegraded.rawValue
    @State private var policyVersion: String = ""
    @State private var policyLoading: Bool = true
    @State private var policySaving: Bool = false
    @State private var policyError: String = ""
    @State private var bankModels: [BankModel] = []
    @FocusState private var degradedFocused: Bool

    @State private var job: ModelTestJob? = nil
    @State private var submitting: Bool = false
    /// The job a stop was requested for, until the server has answered.
    @State private var cancellingId: String? = nil
    @State private var error: String = ""

    nonisolated public static func canStartTest(
        online: Bool,
        loadingModels: Bool,
        isRunning: Bool,
        policyLoading: Bool,
        policySaving: Bool,
        policyVersion: String,
        policyDirty: Bool,
        policyError: String,
        selectedModel: String,
        models: [ModelOption]
    ) -> Bool {
        online
            && !loadingModels
            && !isRunning
            && !policyLoading
            && !policySaving
            && !policyVersion.isEmpty
            && !policyDirty
            && policyError.isEmpty
            && !selectedModel.isEmpty
            && models.contains(where: { $0.id == selectedModel })
    }

    public init(account: Account, store: AppStore, onClose: @escaping () -> Void) {
        self.account = account
        self.store = store
        self.onClose = onClose
    }

    /// No more groups can be sampled at once than there are.
    nonisolated static func effectiveConcurrency(_ chosen: Int, sampleCount: Int) -> Int {
        min(chosen, sampleCount)
    }

    /// The bank's models a degraded target can name: a name with a slash stands for several that cannot be told apart.
    nonisolated static func degradedCandidates(_ models: [BankModel]) -> [BankModel] {
        models.filter { !$0.name.contains("/") }
    }

    private var effectiveConcurrency: Int {
        Self.effectiveConcurrency(concurrency, sampleCount: sampleCount)
    }

    nonisolated static func verdictModeTitle(_ mode: String) -> String {
        mode == "relaxed" ? "宽松模式 · 仅匹配指定降智模型" : "严格模式 · 家族与版本层级"
    }

    private var preferenceKey: String {
        "\(store.state.preferences.base_url):\(account.id)"
    }

    private var isRunning: Bool {
        submitting || (job != nil && job?.isTerminal == false)
    }

    private var policyDirty: Bool {
        verdictMode != savedVerdictMode
            || (verdictMode == "relaxed" && degradedTarget.trimmingCharacters(in: .whitespacesAndNewlines) != savedDegradedTarget)
    }

    /// Matches the default selection in `desktop/src/ModelTestDialog.tsx`: a running task's model,
    /// then the account's `model_override`, then the latest task's model, then the first directory entry.
    /// A model outside the directory stays selected and is reported as unavailable.
    nonisolated public static func resolveSelectedModel(
        models: [ModelOption],
        policyModelId: String?,
        latestRequestedModel: String?,
        latestRunning: Bool = false,
        currentSelected: String = "",
        userSelected: Bool = false
    ) -> String {
        if userSelected, !currentSelected.isEmpty {
            return currentSelected
        }
        let latest = latestRequestedModel ?? ""
        if latestRunning, !latest.isEmpty {
            return latest
        }
        for candidate in [policyModelId ?? "", latest, currentSelected] where !candidate.isEmpty {
            return candidate
        }
        return models.first?.id ?? ""
    }

    private func handleClose() {
        lifecycle.close()
        onClose()
    }

    private func requestDismiss(blockRunning: Bool) {
        switch LinearModalDismissPolicy.resolve(
            busy: policySaving || submitting || (blockRunning && isRunning),
            confirmDiscard: confirmDiscard,
            isDirty: policyDirty
        ) {
        case .ignore:
            return
        case .cancelConfirmOverlay:
            confirmDiscard = false
        case .showConfirmOverlay:
            confirmDiscard = true
        case .close:
            handleClose()
        }
    }

    public var body: some View {
        ZStack {
            LinearModalCard(
                title: "模型测试",
                subtitle: "\(account.name) #\((account.id))",
                width: 620,
                closeDisabled: policySaving || submitting,
                onClose: { requestDismiss(blockRunning: false) }
            ) {
            LinearBoundedScrollView(maxHeight: 460) {
                VStack(alignment: .leading, spacing: 14) {
                    // Row 1: Model selector + Refresh button
                    VStack(alignment: .leading, spacing: 6) {
                        Text("模型")
                            .font(DS.fontBody)
                            .foregroundStyle(DS.muted)

                        HStack(spacing: 8) {
                            LinearSelect(
                                label: selectedModelLabel,
                                accessibilityTitle: "测试模型",
                                height: DS.controlHeightField,
                                expandWidth: true,
                                disabled: loadingModels || models.isEmpty || isRunning || !store.state.online,
                                entries: models.map { item in
                                    LinearMenuEntry(
                                        id: item.id,
                                        title: item.titleText,
                                        checked: selectedModel == item.id
                                    ) {
                                        selectedModel = item.id
                                        userSelectedModel = true
                                    }
                                }
                            )

                            LinearIconButton(
                                systemName: "arrow.clockwise",
                                label: "刷新模型列表",
                                size: 14,
                                boxSize: DS.controlHeightField,
                                bordered: true,
                                disabled: loadingModels || isRunning || !store.state.online
                            ) {
                                Task { await loadModels(refresh: true) }
                            }
                        }

                        if !modelError.isEmpty {
                            HStack(spacing: 6) {
                                Text(modelError)
                                    .font(DS.fontCompact)
                                    .foregroundStyle(DS.bad)
                                Button("重试") {
                                    Task { await loadModels(refresh: true) }
                                }
                                .font(DS.fontCompactMedium)
                                .foregroundStyle(DS.accent)
                                .buttonStyle(.linearPlain)
                            }
                        } else if !loadingModels && models.isEmpty {
                            Text("暂无可用模型")
                                .font(DS.fontCompact)
                                .foregroundStyle(DS.muted)
                        }
                        if selectedModelUnavailable {
                            Text("所选模型不在当前账号上游模型目录中。")
                                .font(DS.fontCompact)
                                .foregroundStyle(DS.bad)
                        }
                    }

                    // Row 2: Samples | Concurrency
                    HStack(alignment: .top, spacing: 12) {
                        VStack(alignment: .leading, spacing: 6) {
                            Text("采样组数")
                                .font(DS.fontBody)
                                .foregroundStyle(DS.muted)
                            LinearSelect(
                                label: ModelTestWording.sampleCount(sampleCount),
                                accessibilityTitle: "采样组数",
                                height: DS.controlHeightField,
                                expandWidth: true,
                                disabled: isRunning || !store.state.online,
                                entries: [1, 3].map { count in
                                    LinearMenuEntry(
                                        id: "\(count)",
                                        title: ModelTestWording.sampleCount(count),
                                        checked: sampleCount == count
                                    ) {
                                        sampleCount = count
                                    }
                                }
                            )
                        }
                        .frame(maxWidth: .infinity)

                        VStack(alignment: .leading, spacing: 6) {
                            Text("并发")
                                .font(DS.fontBody)
                                .foregroundStyle(DS.muted)
                            LinearSelect(
                                label: "\(effectiveConcurrency)",
                                accessibilityTitle: "并发数",
                                height: DS.controlHeightField,
                                expandWidth: true,
                                disabled: isRunning || !store.state.online,
                                entries: (1...sampleCount).map { c in
                                    LinearMenuEntry(id: "\(c)", title: "\(c)", checked: effectiveConcurrency == c) {
                                        concurrency = c
                                        Task { await store.updatePreferences(modelTestConcurrency: c) }
                                    }
                                }
                            )
                        }
                        .frame(maxWidth: .infinity)
                    }

                    LinearCheckbox(
                        isChecked: tokenizerProbe,
                        label: "附加分词器探测",
                        disabled: isRunning
                    ) {
                        tokenizerProbe.toggle()
                    }

                    // Row 3: Verdict Mode & Degraded Target (equal-width 2-column grid per DESIGN.md line 61)
                    HStack(alignment: .top, spacing: 12) {
                        VStack(alignment: .leading, spacing: 6) {
                            Text("判定模式")
                                .font(DS.fontBody)
                                .foregroundStyle(DS.muted)
                            LinearSelect(
                                label: Self.verdictModeTitle(verdictMode),
                                accessibilityTitle: "判定模式",
                                height: DS.controlHeightField,
                                expandWidth: true,
                                disabled: isRunning || policyLoading || policySaving || !store.state.online,
                                entries: [
                                    LinearMenuEntry(id: "strict", title: Self.verdictModeTitle("strict"), checked: verdictMode == "strict") {
                                        verdictMode = "strict"
                                        Task { await savePolicy() }
                                    },
                                    LinearMenuEntry(id: "relaxed", title: Self.verdictModeTitle("relaxed"), checked: verdictMode == "relaxed") {
                                        verdictMode = "relaxed"
                                        Task { await savePolicy() }
                                    },
                                ]
                            )
                        }
                        .frame(maxWidth: .infinity)

                        if verdictMode == "relaxed" {
                            VStack(alignment: .leading, spacing: 6) {
                                Text("降智模型")
                                    .font(DS.fontBody)
                                    .foregroundStyle(DS.muted)
                                HStack(spacing: 6) {
                                    LinearTextField(
                                        text: $degradedTarget,
                                        prompt: DefaultModelId.legacyDegraded.rawValue,
                                        height: DS.controlHeightField,
                                        disabled: isRunning || policyLoading || policySaving || !store.state.online,
                                        onSubmit: {
                                            Task { await savePolicy() }
                                        }
                                    )
                                    .focused($degradedFocused)
                                    .onChange(of: degradedFocused) { _, focused in
                                        if !focused && policyDirty {
                                            Task { await savePolicy() }
                                        }
                                    }

                                    let candidates = Self.degradedCandidates(bankModels)
                                    if !candidates.isEmpty {
                                        LinearMenuIconTrigger(
                                            systemName: "chevron.down",
                                            label: "从指纹库选择降智模型",
                                            boxSize: DS.controlHeightField,
                                            bordered: true,
                                            disabled: isRunning || policyLoading || policySaving || !store.state.online,
                                            entries: candidates.map { model in
                                                LinearMenuEntry(
                                                    id: model.id,
                                                    title: model.name == model.id ? model.id : "\(model.name)（\(model.id)）",
                                                    checked: degradedTarget.trimmingCharacters(in: .whitespacesAndNewlines) == model.id
                                                ) {
                                                    degradedTarget = model.id
                                                    Task { await savePolicy() }
                                                }
                                            }
                                        )
                                    }
                                }
                            }
                            .frame(maxWidth: .infinity)
                        } else {
                            DS.clear.frame(maxWidth: .infinity, maxHeight: 1)
                        }
                    }

                    if policySaving {
                        Text("正在保存判定规则")
                            .font(DS.fontBody)
                            .foregroundStyle(DS.muted)
                    } else if !policyError.isEmpty {
                        HStack(spacing: 6) {
                            Text(policyError)
                                .font(DS.fontBody)
                                .foregroundStyle(DS.bad)
                            Button("重试") {
                                Task {
                                    if policyVersion.isEmpty && !policyDirty {
                                        _ = await loadDetectionPolicy(capturedDialogSeq: lifecycle.dialogSeq)
                                    } else {
                                        await savePolicy(refreshVersion: true)
                                    }
                                }
                            }
                            .font(DS.fontBodyMedium)
                            .foregroundStyle(DS.accent)
                            .buttonStyle(.linearPlain)
                            .disabled(policySaving || !store.state.online)
                        }
                    }

                    if let job {
                        ModelFingerprintResultView(job: job)
                    }

                    FingerprintBankStatusView(
                        online: store.state.online,
                        connectionKey: store.connectionKey,
                        startsOpen: false
                    ) { status in
                        bankModels = status.models ?? []
                    }

                    if !error.isEmpty {
                        Text(error)
                            .font(DS.fontCompact)
                            .foregroundStyle(DS.bad)
                    }
                }
            }
        } footer: {
            Spacer()
            if let currentJob = job, currentJob.can_retry == true, currentJob.isTerminal {
                Button("重试失败组") {
                    Task { await retryFailedGroups(currentJob.id) }
                }
                .buttonStyle(LinearButtonStyle(variant: .secondary))
                .disabled(submitting || policySaving || !store.state.online)
            }
            if let currentJob = job, currentJob.status == "needs_confirmation" {
                Button(cancellingId == currentJob.id ? "取消中…" : "取消任务") {
                    Task { await cancelJob(currentJob.id) }
                }
                .buttonStyle(LinearButtonStyle(variant: .secondary))
                .disabled(submitting || cancellingId == currentJob.id || !store.state.online)
            }
            if let currentJob = job, !currentJob.isTerminal {
                Button {
                    Task { await cancelJob(currentJob.id) }
                } label: {
                    HStack(spacing: 5) {
                        Image(systemName: "stop")
                            .font(DS.iconFont(11, weight: .semibold))
                        Text(cancellingId == currentJob.id ? "停止中…" : "停止")
                    }
                }
                .buttonStyle(LinearButtonStyle(variant: .danger))
                .disabled(submitting || cancellingId == currentJob.id || !store.state.online)
            } else {
                Button {
                    Task { await startTest() }
                } label: {
                    HStack(spacing: 6) {
                        Image(systemName: job != nil ? "arrow.counterclockwise" : "play")
                            .font(DS.iconFont(11, weight: .semibold))
                        Text(submitting ? "测试中…" : (job != nil ? "重新测试" : "开始测试"))
                    }
                }
                .buttonStyle(LinearButtonStyle(variant: .primary))
                .disabled(
                    !Self.canStartTest(
                        online: store.state.online,
                        loadingModels: loadingModels,
                        isRunning: isRunning,
                        policyLoading: policyLoading,
                        policySaving: policySaving,
                        policyVersion: policyVersion,
                        policyDirty: policyDirty,
                        policyError: policyError,
                        selectedModel: selectedModel,
                        models: models
                    )
                )
            }
            }

            if confirmDiscard {
                LinearDiscardConfirmOverlay(
                    onKeep: { confirmDiscard = false },
                    onDiscard: handleClose
                )
            }
        }
        .sub2opsDialogFocus(
            canBackdropDismiss: !isRunning && !policySaving && !policyDirty && !confirmDiscard,
            onBackdrop: { requestDismiss(blockRunning: true) },
            onEscape: { requestDismiss(blockRunning: true) }
        )
        .onChange(of: store.connectionKey) { _, next in
            if lifecycle.boundConnectionKey != next {
                lifecycle.close()
                submitting = false
            }
        }
        .onDisappear {
            lifecycle.close()
        }
        // Also after a reconnection: the task's polling ended with the connection, and what was read
        // before it may have changed.
        .task(id: store.state.online) {
            if lifecycle.boundConnectionKey.isEmpty {
                lifecycle.open(connectionKey: store.connectionKey)
                initializeFromPreferences()
            }
            await loadInitialData()
        }
    }

    private var selectedModelLabel: String {
        if let found = models.first(where: { $0.id == selectedModel }) {
            return found.titleText
        }
        if selectedModel.isEmpty {
            return loadingModels ? "正在读取模型…" : "暂无可用模型"
        }
        return !loadingModels && modelError.isEmpty && store.state.online ? "\(selectedModel)（当前不可用）" : selectedModel
    }

    private var selectedModelUnavailable: Bool {
        !loadingModels && store.state.online && modelError.isEmpty && !selectedModel.isEmpty
            && !models.contains(where: { $0.id == selectedModel })
    }

    private func initializeFromPreferences() {
        let savedConc = store.state.preferences.model_test_concurrency ?? 1
        concurrency = [1, 2, 3].contains(savedConc) ? savedConc : 1
        sampleCount = store.state.preferences.model_test_preferences?[preferenceKey]?.sample_count == 3 ? 3 : 1
    }

    private func persistPreference() {
        var map = store.state.preferences.model_test_preferences ?? [:]
        map[preferenceKey] = ModelTestPreference(sample_count: sampleCount)
        Task { await store.updatePreferences(modelTestPreferences: map) }
    }

    @discardableResult
    private func loadModels(refresh: Bool) async -> [ModelOption]? {
        guard let list = await lifecycle.loadModels(
            accountId: account.id,
            refresh: refresh,
            online: store.state.online,
            connectionKey: store.connectionKey
        ) else { return nil }
        if selectedModel.isEmpty {
            selectedModel = list.first?.id ?? ""
        }
        return list
    }

    private func loadDetectionPolicy(capturedDialogSeq: UInt64) async -> ModelDetectionReply? {
        policyLoading = true
        if !policyDirty { policyError = "" }
        defer {
            if lifecycle.isDialogActive(dialogSeq: capturedDialogSeq, connectionKey: store.connectionKey) {
                policyLoading = false
            }
        }
        do {
            let policy: ModelDetectionReply = try await RustBridge.shared.api("GET", "/accounts/\(account.id)/model-detection")
            guard !Task.isCancelled,
                  lifecycle.isDialogActive(dialogSeq: capturedDialogSeq, connectionKey: store.connectionKey)
            else { return nil }
            let loadedMode = policy.verdict_mode ?? "strict"
            let loadedTarget = policy.degraded_model_id ?? DefaultModelId.legacyDegraded.rawValue
            // A rule that is not saved yet stays, with the error that offers to save it again.
            if !policyDirty {
                verdictMode = loadedMode
                degradedTarget = loadedTarget
            }
            policyVersion = policy.version
            savedVerdictMode = loadedMode
            savedDegradedTarget = loadedTarget
            return policy
        } catch {
            if !Task.isCancelled,
               lifecycle.isDialogActive(dialogSeq: capturedDialogSeq, connectionKey: store.connectionKey)
            {
                policyError = error.localizedDescription
            }
            return nil
        }
    }

    private func loadLatestJob(capturedDialogSeq: UInt64, capturedKey: String) async -> ModelTestJob? {
        if let job, !job.isTerminal {
            startPollingJob(id: job.id, connectionKey: capturedKey)
            return job
        }
        do {
            let latest: ModelTestJob? = try await RustBridge.shared.api("GET", "/accounts/\(account.id)/model-tests/latest")
            guard !Task.isCancelled,
                  lifecycle.isDialogActive(dialogSeq: capturedDialogSeq, connectionKey: store.connectionKey)
            else { return nil }
            // One was started here in the meantime.
            guard !isRunning else { return job }
            if let latest {
                job = latest
                if !latest.isTerminal {
                    startPollingJob(id: latest.id, connectionKey: capturedKey)
                }
            }
            return latest
        } catch {
            if !Task.isCancelled,
               lifecycle.isDialogActive(dialogSeq: capturedDialogSeq, connectionKey: store.connectionKey)
            {
                self.error = error.localizedDescription
            }
            return nil
        }
    }

    private func loadInitialData() async {
        guard lifecycle.isOpen else { return }
        let capturedKey = store.connectionKey
        let capturedDialogSeq = lifecycle.dialogSeq
        guard store.state.online else {
            policyLoading = false
            return
        }
        error = ""
        async let modelsFetch = loadModels(refresh: false)
        async let policyFetch = loadDetectionPolicy(capturedDialogSeq: capturedDialogSeq)
        async let latestFetch = loadLatestJob(capturedDialogSeq: capturedDialogSeq, capturedKey: capturedKey)
        let (loadedModels, policy, latest) = await (modelsFetch, policyFetch, latestFetch)
        guard !Task.isCancelled,
              lifecycle.isDialogActive(dialogSeq: capturedDialogSeq, connectionKey: store.connectionKey)
        else { return }
        guard !userSelectedModel, !submitting else { return }
        let latestRunning = latest.map { !$0.isTerminal } ?? false
        selectedModel = Self.resolveSelectedModel(
            models: loadedModels ?? models,
            policyModelId: policy?.model_override,
            latestRequestedModel: latest?.requested_model,
            latestRunning: latestRunning,
            currentSelected: selectedModel
        )
        if let latest, latestRunning {
            sampleCount = latest.planned_groups == 3 ? 3 : 1
            concurrency = latest.concurrency ?? 1
        }
    }

    private func startPollingJob(id: String, connectionKey: String) {
        lifecycle.startTask(jobId: id, connectionKey: connectionKey) { capturedGen in
            await pollJob(id: id, capturedGen: capturedGen, capturedKey: connectionKey)
        }
    }

    private func savePolicy(refreshVersion: Bool = false) async {
        guard store.state.online, !policySaving, lifecycle.isOpen else { return }
        let capturedDialogSeq = lifecycle.dialogSeq
        policySaving = true
        policyError = ""
        defer {
            if lifecycle.isDialogActive(dialogSeq: capturedDialogSeq, connectionKey: store.connectionKey) {
                policySaving = false
            }
        }
        do {
            if refreshVersion || policyVersion.isEmpty {
                let cur: ModelDetectionReply = try await RustBridge.shared.api("GET", "/accounts/\(account.id)/model-detection")
                guard lifecycle.isDialogActive(dialogSeq: capturedDialogSeq, connectionKey: store.connectionKey) else { return }
                policyVersion = cur.version
            }
            let trimmedTarget = degradedTarget.trimmingCharacters(in: .whitespacesAndNewlines)
            var body: [String: JSONValue] = [
                "expected_version": .string(policyVersion),
                "verdict_mode": .string(verdictMode),
            ]
            if verdictMode == "relaxed" {
                body["degraded_model_id"] = .string(trimmedTarget)
            }
            let updated: ModelDetectionReply = try await RustBridge.shared.api(
                "PUT",
                "/accounts/\(account.id)/model-detection",
                body: .object(body)
            )
            guard lifecycle.isDialogActive(dialogSeq: capturedDialogSeq, connectionKey: store.connectionKey) else { return }
            policyVersion = updated.version
            savedVerdictMode = updated.verdict_mode ?? verdictMode
            savedDegradedTarget = updated.degraded_model_id ?? trimmedTarget
        } catch {
            guard lifecycle.isDialogActive(dialogSeq: capturedDialogSeq, connectionKey: store.connectionKey) else { return }
            policyError = error.localizedDescription
        }
    }

    private func retryFailedGroups(_ id: String) async {
        guard store.state.online, !submitting, !policySaving, lifecycle.isOpen else { return }
        let capturedKey = store.connectionKey
        let capturedGen = lifecycle.generation
        submitting = true
        error = ""
        do {
            let next: ModelTestJob = try await RustBridge.shared.api(
                "POST",
                "/model-tests/\(id)/retry",
                body: .object(["request_id": .string(UUID().uuidString.lowercased())])
            )
            guard lifecycle.canContinue(generation: capturedGen, connectionKey: store.connectionKey) else {
                submitting = false
                return
            }
            submitting = false
            job = next
            if !next.isTerminal {
                startPollingJob(id: next.id, connectionKey: capturedKey)
            } else {
                store.refresh()
            }
        } catch {
            submitting = false
            if lifecycle.canContinue(generation: capturedGen, connectionKey: store.connectionKey) {
                self.error = error.localizedDescription
            }
        }
    }

    private func startTest() async {
        guard store.state.online, !isRunning, lifecycle.isOpen else { return }
        let capturedKey = store.connectionKey
        let capturedGen = lifecycle.generation
        submitting = true
        error = ""
        var payload: [String: JSONValue] = [
            "model_id": .string(selectedModel.trimmingCharacters(in: .whitespacesAndNewlines)),
            "expected_version": .string(account.version),
            "sample_count": .int(Int64(sampleCount)),
            "concurrency": .int(Int64(effectiveConcurrency)),
            "tokenizer_probe": .bool(tokenizerProbe),
            "request_id": .string(UUID().uuidString.replacingOccurrences(of: "-", with: "").lowercased()),
        ]
        if let opVer = account.operation_versions["model_test"] {
            payload["expected_operation_version"] = .string(opVer)
        }
        do {
            let created: ModelTestJob = try await RustBridge.shared.api(
                "POST",
                "/accounts/\(account.id)/model-tests",
                body: .object(payload)
            )
            guard lifecycle.canContinue(generation: capturedGen, connectionKey: store.connectionKey) else {
                submitting = false
                return
            }
            submitting = false
            job = created
            persistPreference()
            if !created.isTerminal {
                startPollingJob(id: created.id, connectionKey: capturedKey)
            } else {
                store.refresh()
            }
        } catch {
            submitting = false
            if lifecycle.canContinue(generation: capturedGen, connectionKey: store.connectionKey) {
                self.error = error.localizedDescription
            }
        }
    }

    private func pollJob(id: String, capturedGen: UInt64, capturedKey: String) async {
        var failures = 0
        while !Task.isCancelled
            && store.state.online
            && lifecycle.canContinue(generation: capturedGen, connectionKey: store.connectionKey, jobId: id)
            && capturedKey == store.connectionKey
        {
            let delayMs = min(3000, 700 * max(1, 1 << min(failures, 2)))
            try? await Task.sleep(for: .milliseconds(delayMs))
            guard !Task.isCancelled,
                  store.state.online,
                  lifecycle.canContinue(generation: capturedGen, connectionKey: store.connectionKey, jobId: id),
                  capturedKey == store.connectionKey
            else { return }
            do {
                let updated: ModelTestJob = try await RustBridge.shared.api("GET", "/model-tests/\(id)")
                guard !Task.isCancelled,
                      lifecycle.canContinue(generation: capturedGen, connectionKey: store.connectionKey, jobId: id),
                      capturedKey == store.connectionKey
                else { return }
                failures = 0
                self.error = ""
                job = updated
                if updated.isTerminal {
                    store.refresh()
                    return
                }
            } catch is CancellationError {
                return
            } catch {
                guard !Task.isCancelled,
                      lifecycle.canContinue(generation: capturedGen, connectionKey: store.connectionKey, jobId: id),
                      capturedKey == store.connectionKey
                else { return }
                failures += 1
                self.error = error.localizedDescription
            }
        }
    }

    private func cancelJob(_ id: String) async {
        guard cancellingId != id else { return }
        cancellingId = id
        defer { if cancellingId == id { cancellingId = nil } }
        let capturedKey = store.connectionKey
        do {
            let updated: ModelTestJob = try await RustBridge.shared.api("POST", "/model-tests/\(id)/cancel", body: .object([:]))
            guard store.connectionKey == capturedKey else { return }
            if lifecycle.isOpen && lifecycle.boundConnectionKey == capturedKey {
                if lifecycle.activeJobId == nil || lifecycle.activeJobId == id {
                    job = updated
                }
                if updated.isTerminal {
                    lifecycle.stopTask(jobId: id, connectionKey: capturedKey)
                }
            }
            store.refresh()
        } catch {
            if lifecycle.isOpen && lifecycle.boundConnectionKey == capturedKey && store.connectionKey == capturedKey {
                self.error = error.localizedDescription
            }
        }
    }
}
