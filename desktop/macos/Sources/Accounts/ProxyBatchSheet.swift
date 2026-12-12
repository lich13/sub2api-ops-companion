import SwiftUI

/// Matches `desktop/src/ProxyBatchDialog.tsx` (reads `/accounts/{id}/settings`, previews per-account diff & capabilities, submits `settings[id].versions.proxy`).
public struct ProxyBatchSheet: View {
    public let accounts: [Account]
    @Bindable public var store: AppStore
    public let onClose: () -> Void

    private struct AccountProxyPreview: Sendable {
        var proxyId: Int?
        var editable: Bool
        var reason: String
        var expectedVersion: String
    }

    @State private var hasChosenTarget: Bool = false
    @State private var selectedProxyId: Int? = nil
    @State private var proxies: [ProxyOptionItem] = []
    @State private var proxyLoadError: String = ""
    @State private var previews: [Int: AccountProxyPreview] = [:]
    @State private var accountErrors: [Int: String] = [:]
    @State private var batch: OperationBatch? = nil
    @State private var loading: Bool = true
    @State private var busy: Bool = false
    @State private var error: String = ""
    @State private var refreshNonce: Int = 0
    @State private var confirmDiscard: Bool = false
    @State private var pendingRequest = PendingBatchRequest()

    public init(accounts: [Account], store: AppStore, onClose: @escaping () -> Void) {
        self.accounts = accounts
        self.store = store
        self.onClose = onClose
    }

    private var editableAccounts: [Account] {
        accounts.filter { previews[$0.id]?.editable == true }
    }

    private var isBatchPending: Bool {
        batch?.items.contains { ["queued", "running", "checking"].contains($0.status) } ?? false
    }

    private var isDirty: Bool {
        hasChosenTarget && batch == nil
    }

    /// Clearing the proxy is always allowed; a proxy target must be active.
    static func targetValid(chosen: Bool, proxyId: Int?, proxies: [ProxyOptionItem]) -> Bool {
        guard chosen else { return false }
        guard let proxyId else { return true }
        return proxies.first(where: { $0.id == proxyId }).map(ProxyOptionsPickerView.isSelectable) ?? false
    }

    /// Every account whose settings were read is sent; the server reports the ones it cannot change.
    static func submitContent(
        proxyId: Int?,
        accounts: [Account],
        expectedVersions: [Int: String],
        clientId: String
    ) -> JSONValue {
        .object([
            "action": .string("proxy"),
            "payload": .object(["proxy_id": proxyId.map { .int(Int64($0)) } ?? .null]),
            "client_id": .string(clientId),
            "accounts": .array(accounts.compactMap { acc in
                expectedVersions[acc.id].map { version in
                    .object([
                        "account_id": .int(Int64(acc.id)),
                        "expected_version": .string(version),
                    ])
                }
            }),
        ])
    }

    private func requestDismiss() {
        switch LinearModalDismissPolicy.resolve(
            busy: busy,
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

    private func proxyLabel(_ id: Int?, chosen: Bool = true) -> String {
        guard chosen else { return "请选择代理" }
        guard let id else { return "不使用代理" }
        if let p = proxies.first(where: { $0.id == id }) {
            return "\(p.name) #\(p.id)"
        }
        return "代理 #\(id)"
    }

    public var body: some View {
        ZStack {
            LinearModalCard(
                title: "选择代理",
                subtitle: "已选择 \(accounts.count) 个账号",
                width: 540,
                closeDisabled: busy,
                onClose: requestDismiss
            ) {
            HStack {
                Text("母账号的代理变更同时影响继承其代理的子账号。")
                    .font(DS.fontCompact)
                    .foregroundStyle(DS.muted)
                Spacer()
                Button {
                    Task { await readPreviews() }
                } label: {
                    Label("刷新预览", systemImage: "arrow.clockwise")
                }
                .buttonStyle(LinearButtonStyle(variant: .secondary, compact: true))
                .disabled(!store.state.online || busy || loading || isBatchPending)
            }

            if loading {
                HStack(spacing: 8) {
                    ProgressView().controlSize(.small)
                    Text("正在读取账号代理配置…")
                        .font(DS.fontCompact)
                        .foregroundStyle(DS.muted)
                }
                .padding(.vertical, 14)
            } else {
                ProxyOptionsPickerView(
                    selectedProxyId: $selectedProxyId,
                    online: store.state.online,
                    connectionKey: "\(store.connectionKey):\(refreshNonce)",
                    hasSelection: hasChosenTarget,
                    preloadedProxies: proxies,
                    preloadedError: proxyLoadError,
                    onSelect: { _ in
                        hasChosenTarget = true
                    }
                )
                .disabled(busy || batch != nil)

                LinearBoundedScrollView(maxHeight: 200) {
                    VStack(spacing: 8) {
                        ForEach(accounts) { acc in
                            let prev = previews[acc.id]
                            let job = batch?.items.first(where: { $0.account_id == acc.id })

                            VStack(alignment: .leading, spacing: 4) {
                                HStack {
                                    Text("\(acc.name) #\(acc.id)")
                                        .font(DS.fontCompactSemibold)
                                        .monospacedDigit()
                                        .foregroundStyle(DS.ink)
                                        .lineLimit(1)
                                    Spacer()
                                    if let job {
                                        Text(OperationStore.statusLabel(job.status))
                                            .font(DS.fontPriorityMeta)
                                            .foregroundStyle(job.status == "failed" ? DS.bad : DS.muted)
                                    }
                                }

                                if let prev {
                                    let sameSuffix = (hasChosenTarget && prev.proxyId == selectedProxyId) ? " · 无变化" : ""
                                    Text("当前：\(proxyLabel(prev.proxyId))   目标：\(proxyLabel(selectedProxyId, chosen: hasChosenTarget))\(sameSuffix)")
                                        .font(DS.fontResetTime)
                                        .monospacedDigit()
                                        .foregroundStyle(DS.muted)
                                    if !prev.editable && !prev.reason.isEmpty {
                                        Text(prev.reason)
                                            .font(DS.fontResetTime)
                                            .foregroundStyle(DS.warn)
                                    }
                                } else {
                                    Text(accountErrors[acc.id] ?? "账号读取失败")
                                        .font(DS.fontResetTime)
                                        .foregroundStyle(DS.bad)
                                }

                                if let reason = job?.reason, !reason.isEmpty {
                                    Text(reason)
                                        .font(DS.fontResetTime)
                                        .foregroundStyle(job?.status == "failed" || job?.status == "needs_confirmation" ? DS.bad : DS.muted)
                                }
                                if let job, job.status == "queued" {
                                    Button("取消") {
                                        Task { await cancelQueued(job.id) }
                                    }
                                    .buttonStyle(LinearButtonStyle(variant: .secondary, compact: true))
                                    .disabled(!store.state.online)
                                }
                            }
                            .padding(10)
                            .frame(maxWidth: .infinity, alignment: .leading)
                            .linearSurface(.flat, radius: DS.insetRadius, background: DS.surfaceSubtle)
                        }
                    }
                }
            }

            if !error.isEmpty {
                Text(error)
                    .font(DS.fontCompact)
                    .foregroundStyle(DS.bad)
            }
        } footer: {
            Spacer()
            Button("关闭", action: requestDismiss)
                .buttonStyle(LinearButtonStyle(variant: .secondary))
                .disabled(busy)

            if batch != nil {
                if isBatchPending {
                    Button(busy ? "正在查询…" : "继续查询") {
                        Task { await resumeBatchFollow() }
                    }
                    .buttonStyle(LinearButtonStyle(variant: .primary))
                    .disabled(busy || !store.state.online)
                } else {
                    Button("重新预览") {
                        Task { await readPreviews() }
                    }
                    .buttonStyle(LinearButtonStyle(variant: .secondary))
                    .disabled(busy || !store.state.online)
                }
            } else {
                Button(busy ? "正在应用…" : "确认应用") {
                    Task { await submit() }
                }
                .buttonStyle(LinearButtonStyle(variant: .primary))
                .disabled(
                    !store.state.online || busy || loading
                        || !Self.targetValid(chosen: hasChosenTarget, proxyId: selectedProxyId, proxies: proxies)
                        || editableAccounts.isEmpty
                        || (!error.isEmpty && pendingRequest.requestId.isEmpty)
                        || !accountErrors.isEmpty
                )
            }
            }

            if confirmDiscard {
                LinearDiscardConfirmOverlay(
                    onKeep: { confirmDiscard = false },
                    onDiscard: onClose
                )
            }
        }
        .sub2opsDialogFocus(
            canBackdropDismiss: !busy && !isDirty && !confirmDiscard,
            onBackdrop: requestDismiss,
            onEscape: requestDismiss
        )
        .task(id: "\(store.connectionKey):\(accounts.map(\.id).description)") {
            await readPreviews()
        }
    }

    private func readPreviews() async {
        guard store.state.online else {
            loading = false
            return
        }
        let capturedKey = store.connectionKey
        let targetAccounts = accounts
        loading = true
        error = ""
        proxyLoadError = ""
        batch = nil
        previews = [:]
        accountErrors = [:]
        hasChosenTarget = false
        selectedProxyId = nil
        pendingRequest.reset()
        refreshNonce &+= 1
        let capturedNonce = refreshNonce
        defer {
            if store.connectionKey == capturedKey && refreshNonce == capturedNonce {
                loading = false
            }
        }

        async let proxiesFetch: Result<[ProxyOptionItem], Error> = {
            do {
                let list: [ProxyOptionItem] = try await RustBridge.shared.api("GET", "/proxies")
                return .success(list)
            } catch {
                return .failure(error)
            }
        }()
        async let previewsFetch: ([Int: AccountProxyPreview], [Int: String]) = Self.fetchAccountPreviews(accounts: targetAccounts)

        let (proxiesResult, (nextPreviews, nextErrors)) = await (proxiesFetch, previewsFetch)
        guard !Task.isCancelled, store.connectionKey == capturedKey, refreshNonce == capturedNonce else { return }

        switch proxiesResult {
        case .success(let list):
            proxies = list
            proxyLoadError = ""
        case .failure(let err):
            proxies = []
            proxyLoadError = err.localizedDescription
            self.error = "代理列表读取失败：\(err.localizedDescription)"
        }
        previews = nextPreviews
        accountErrors = nextErrors
    }

    private static func fetchAccountPreviews(
        accounts: [Account]
    ) async -> ([Int: AccountProxyPreview], [Int: String]) {
        var nextPreviews: [Int: AccountProxyPreview] = [:]
        var nextErrors: [Int: String] = [:]
        let maxConcurrent = 5
        await withTaskGroup(of: (Int, AccountProxyPreview?, String?).self) { group in
            var pending = accounts[...]
            func enqueueNext() {
                guard let acc = pending.popFirst() else { return }
                let accId = acc.id
                let fallbackVer = acc.operation_versions["proxy"] ?? acc.version
                group.addTask {
                    do {
                        let loaded: AccountSettingsReply = try await RustBridge.shared.api("GET", "/accounts/\(accId)/settings")
                        let cap = loaded.capabilities["proxy"]
                        let ver = loaded.versions["proxy"] ?? fallbackVer
                        return (
                            accId,
                            AccountProxyPreview(
                                proxyId: loaded.proxy_id,
                                editable: cap?.editable == true,
                                reason: cap?.reason ?? "",
                                expectedVersion: ver
                            ),
                            nil
                        )
                    } catch {
                        return (accId, nil, error.localizedDescription)
                    }
                }
            }
            for _ in 0..<min(maxConcurrent, accounts.count) {
                enqueueNext()
            }
            while let (accId, preview, errMsg) = await group.next() {
                if let preview {
                    nextPreviews[accId] = preview
                } else if let errMsg {
                    nextErrors[accId] = errMsg
                }
                enqueueNext()
            }
        }
        return (nextPreviews, nextErrors)
    }

    private func submit() async {
        guard store.state.online, !busy, !loading, !editableAccounts.isEmpty,
              Self.targetValid(chosen: hasChosenTarget, proxyId: selectedProxyId, proxies: proxies)
        else { return }
        busy = true
        error = ""
        defer { busy = false }
        let content = Self.submitContent(
            proxyId: selectedProxyId,
            accounts: accounts,
            expectedVersions: previews.mapValues(\.expectedVersion),
            clientId: store.operations.clientId()
        )
        let requestId = pendingRequest.requestId(for: content)
        let targets: [[String: JSONValue]] = (content["accounts"]?.arrayValue ?? []).compactMap(\.objectValue)
        do {
            let initial = try await store.operations.submitBatch(
                action: "proxy",
                accounts: targets,
                requestId: requestId,
                customPayload: content["payload"]?.objectValue
            )
            batch = initial
            let final = try await store.operations.followBatch(initial: initial) { updated in
                batch = updated
            }
            let okCount = final.items.filter { $0.status == "completed" }.count
            store.refresh()
            if !final.items.isEmpty && final.items.allSatisfy({ $0.status == "completed" }) {
                store.showToast("已更新 \(okCount) 个账号代理")
                onClose()
            }
        } catch {
            self.error = error.localizedDescription
            store.report(error)
        }
    }

    private func cancelQueued(_ jobId: String) async {
        let capturedKey = store.connectionKey
        do {
            let next = try await store.operations.cancelJobId(jobId)
            guard store.connectionKey == capturedKey, let current = batch else { return }
            batch = OperationBatch(
                batch_id: current.batch_id,
                items: current.items.map { $0.id == next.id ? next : $0 },
                pending: current.pending
            )
        } catch {
            guard store.connectionKey == capturedKey else { return }
            store.report(error)
        }
    }

    private func resumeBatchFollow() async {
        guard let current = batch, isBatchPending, store.state.online, !busy else { return }
        busy = true
        error = ""
        defer { busy = false }
        do {
            let final = try await store.operations.followBatch(initial: current) { updated in
                batch = updated
            }
            let okCount = final.items.filter { $0.status == "completed" }.count
            store.refresh()
            if !final.items.isEmpty && final.items.allSatisfy({ $0.status == "completed" }) {
                store.showToast("已更新 \(okCount) 个账号代理")
                onClose()
            }
        } catch {
            self.error = error.localizedDescription
            store.report(error)
        }
    }
}
