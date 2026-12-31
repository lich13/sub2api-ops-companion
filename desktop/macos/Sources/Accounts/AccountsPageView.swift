import SwiftUI

/// A batch-test submission kept until the server confirms it, so the same `request_id` can be resent.
public struct ConnectionBatchSubmission: Codable, Equatable, Sendable {
    public struct Target: Codable, Equatable, Sendable {
        public var account_id: Int
        public var expected_version: String

        public init(account_id: Int, expected_version: String) {
            self.account_id = account_id
            self.expected_version = expected_version
        }
    }

    public var action: String
    public var accounts: [Target]
    public var request_id: String

    public init(accounts: [Target], request_id: String) {
        self.action = "test"
        self.accounts = accounts
        self.request_id = request_id
    }
}

/// Per-instance batch-test state persisted across restarts (`ConnectionBatch.tsx` `Saved`).
public struct SavedConnectionBatch: Codable, Equatable, Sendable {
    public var batchId: String?
    public var request: ConnectionBatchSubmission?
    public var visible: Bool?

    public init(batchId: String? = nil, request: ConnectionBatchSubmission? = nil, visible: Bool? = nil) {
        self.batchId = batchId
        self.request = request
        self.visible = visible
    }
}

@MainActor
@Observable
public final class AccountsPageSession {
    public private(set) var connectionKey: String = ""
    public private(set) var quotaSeq: UInt64 = 0
    public var selectedIds: Set<Int> = []
    public var connectionBatch: OperationBatch? = nil
    public private(set) var connectionBatchScope: String? = nil
    public private(set) var connectionBatchId: String? = nil
    public private(set) var connectionBatchSubmission: ConnectionBatchSubmission? = nil
    public private(set) var connectionBatchVisible: Bool = true
    public private(set) var connectionBatchError: String = ""
    public private(set) var connectionBatchStarting: Bool = false
    public private(set) var connectionBatchReadSeq: UInt64 = 0
    public private(set) var recoverBusy: Bool = false
    public private(set) var quotaJob: QuotaRefreshHeader? = nil
    public private(set) var quotaStarting: Bool = false
    public private(set) var quotaQueryError: String = ""

    private var syncedQuotaOnlineKey: String? = nil
    private var dismissedQuotaJobKey: String? = nil
    private var connectionBatchStorageKey: String = ""
    private var connectionBatchRestoring: Bool = false
    private var connectionBatchGeneration: UInt64 = 0
    @ObservationIgnored private let defaults: UserDefaults
    @ObservationIgnored nonisolated(unsafe) private var quotaPollTask: Task<Void, Never>?
    @ObservationIgnored nonisolated(unsafe) private var quotaDismissTask: Task<Void, Never>?

    deinit {
        quotaPollTask?.cancel()
        quotaDismissTask?.cancel()
    }

    public init(defaults: UserDefaults = .standard) {
        self.defaults = defaults
    }

    private static func quotaJobIdentity(_ job: QuotaRefreshHeader?) -> String? {
        guard let job, job.status != "idle", (job.total ?? 0) > 0 else { return nil }
        return "\(job.id ?? "")|\(job.started_at ?? "")|\(job.total ?? 0)"
    }

    public var visibleQuotaJob: QuotaRefreshHeader? {
        guard let job = quotaJob,
              let key = Self.quotaJobIdentity(job),
              key != dismissedQuotaJobKey
        else { return nil }
        return job
    }

    public func dismissQuotaBar() {
        quotaDismissTask?.cancel()
        quotaDismissTask = nil
        dismissedQuotaJobKey = Self.quotaJobIdentity(quotaJob)
    }

    private func scheduleQuotaAutoDismissIfFinished(
        _ job: QuotaRefreshHeader,
        capturedQuotaSeq: UInt64,
        delayMs: Int
    ) {
        quotaDismissTask?.cancel()
        quotaDismissTask = nil
        let active = job.status == "running" || job.status == "queued"
        guard !active, let targetKey = Self.quotaJobIdentity(job) else {
            dismissedQuotaJobKey = nil
            return
        }
        dismissedQuotaJobKey = nil
        // A batch with accounts left incomplete stays visible until dismissed (`AccountControls.tsx`).
        guard QuotaRefreshBarView.failures(in: job).isEmpty else { return }
        guard delayMs > 0 else {
            dismissedQuotaJobKey = targetKey
            return
        }
        quotaDismissTask = Task { @MainActor [weak self] in
            try? await Task.sleep(for: .milliseconds(delayMs))
            guard let self,
                  !Task.isCancelled,
                  self.quotaSeq == capturedQuotaSeq,
                  Self.quotaJobIdentity(self.quotaJob) == targetKey
            else { return }
            self.quotaDismissTask = nil
            self.dismissedQuotaJobKey = targetKey
        }
    }

    /// Usage from a refresh batch is applied once, when this page sees it finish (`applyBatchResult` in `AccountControls.tsx`).
    private static func applyFinishedBatch(
        _ job: QuotaRefreshHeader,
        store: AppStore,
        nativeUsage: NativeUsageReader?
    ) {
        guard job.status != "idle", job.status != "running", job.status != "queued" else { return }
        nativeUsage?.startedQuotaBatch = nil
        nativeUsage?.applyQuotaBatch(job, accounts: store.accounts, accountById: store.accountById)
    }

    public var isServerQuotaJobActive: Bool {
        guard let status = quotaJob?.status else { return false }
        return status == "running" || status == "queued"
    }

    public func isQuotaRefreshDisabled(online: Bool) -> Bool {
        !online || quotaStarting || (isServerQuotaJobActive && quotaQueryError.isEmpty)
    }

    public func bindConnection(_ key: String, liveAccountIds: Set<Int>? = nil) {
        connectionKey = key
        if let liveAccountIds {
            selectedIds = selectedIds.intersection(liveAccountIds)
        }
    }

    /// Whether the state of the last batch has been read for this connection.
    var quotaSynced: Bool { syncedQuotaOnlineKey == connectionKey }

    public func syncQuotaRefresh(
        online: Bool,
        connectionKey key: String,
        store: AppStore,
        nativeUsage: NativeUsageReader? = nil,
        retryDelayMs: Int = 800,
        autoDismissDelayMs: Int = 2500
    ) async {
        bindConnection(key, liveAccountIds: Set(store.accounts.map(\.id)))
        guard online else {
            quotaSeq &+= 1
            quotaPollTask?.cancel()
            quotaPollTask = nil
            quotaDismissTask?.cancel()
            quotaDismissTask = nil
            quotaStarting = false
            syncedQuotaOnlineKey = nil
            return
        }
        guard !quotaStarting, quotaPollTask == nil, syncedQuotaOnlineKey != key else { return }
        quotaSeq &+= 1
        let capturedQuotaSeq = quotaSeq
        let capturedKey = key
        let wasActive = isServerQuotaJobActive
        do {
            let initial: QuotaRefreshHeader = try await RustBridge.shared.api("GET", "/quota-refresh")
            guard !Task.isCancelled,
                  quotaSeq == capturedQuotaSeq,
                  connectionKey == capturedKey,
                  store.connectionKey == capturedKey
            else { return }
            syncedQuotaOnlineKey = capturedKey
            quotaQueryError = ""
            quotaJob = initial
            // Started here and finished while no page was following it.
            let finishedAway = nativeUsage?.startedQuotaBatch.map { $0 == initial.id } ?? false
            if initial.status == "running" || initial.status == "queued" {
                quotaDismissTask?.cancel()
                quotaDismissTask = nil
                dismissedQuotaJobKey = nil
                startQuotaPolling(
                    capturedQuotaSeq: capturedQuotaSeq,
                    capturedKey: capturedKey,
                    store: store,
                    nativeUsage: nativeUsage,
                    retryDelayMs: retryDelayMs,
                    autoDismissDelayMs: autoDismissDelayMs
                )
            } else if wasActive || finishedAway {
                Self.applyFinishedBatch(initial, store: store, nativeUsage: nativeUsage)
                scheduleQuotaAutoDismissIfFinished(
                    initial,
                    capturedQuotaSeq: capturedQuotaSeq,
                    delayMs: autoDismissDelayMs
                )
                store.refresh()
            } else {
                // A batch finished before this page saw it is history: neither applied nor shown unless it left failures.
                nativeUsage?.startedQuotaBatch = nil
                quotaDismissTask?.cancel()
                quotaDismissTask = nil
                dismissedQuotaJobKey = QuotaRefreshBarView.failures(in: initial).isEmpty
                    ? Self.quotaJobIdentity(initial)
                    : nil
            }
        } catch is CancellationError {
            return
        } catch {
            guard !Task.isCancelled,
                  quotaSeq == capturedQuotaSeq,
                  connectionKey == capturedKey,
                  store.connectionKey == capturedKey
            else { return }
            quotaQueryError = error.localizedDescription
        }
    }

    public func triggerQuotaRefresh(
        store: AppStore,
        nativeUsage: NativeUsageReader? = nil,
        retryDelayMs: Int = 800,
        autoDismissDelayMs: Int = 2500
    ) async {
        bindConnection(store.connectionKey, liveAccountIds: Set(store.accounts.map(\.id)))
        guard store.state.online, !quotaStarting else { return }
        quotaSeq &+= 1
        let capturedQuotaSeq = quotaSeq
        let capturedKey = store.connectionKey
        quotaPollTask?.cancel()
        quotaPollTask = nil
        quotaDismissTask?.cancel()
        quotaDismissTask = nil
        dismissedQuotaJobKey = nil
        quotaStarting = true
        quotaQueryError = ""
        defer {
            if quotaSeq == capturedQuotaSeq {
                quotaStarting = false
            }
        }
        do {
            let started: QuotaRefreshHeader = try await RustBridge.shared.api("POST", "/quota-refresh", body: .object([:]))
            if store.connectionKey == capturedKey {
                nativeUsage?.startedQuotaBatch = started.id
            }
            guard quotaSeq == capturedQuotaSeq,
                  connectionKey == capturedKey,
                  store.connectionKey == capturedKey
            else { return }
            syncedQuotaOnlineKey = capturedKey
            quotaQueryError = ""
            quotaJob = started
            let coveredIds = Set(started.items.compactMap(\.account_id))
            let supplementary = store.accounts.filter {
                $0.usage?.native_read == true && !coveredIds.contains($0.id) && $0.type != "oauth"
            }
            if !supplementary.isEmpty {
                nativeUsage?.refreshAll(accounts: supplementary, accountById: store.accountById)
            }
            if started.status == "running" || started.status == "queued" {
                dismissedQuotaJobKey = nil
                startQuotaPolling(
                    capturedQuotaSeq: capturedQuotaSeq,
                    capturedKey: capturedKey,
                    store: store,
                    nativeUsage: nativeUsage,
                    retryDelayMs: retryDelayMs,
                    autoDismissDelayMs: autoDismissDelayMs
                )
            } else {
                Self.applyFinishedBatch(started, store: store, nativeUsage: nativeUsage)
                scheduleQuotaAutoDismissIfFinished(
                    started,
                    capturedQuotaSeq: capturedQuotaSeq,
                    delayMs: autoDismissDelayMs
                )
                store.refresh()
            }
        } catch {
            guard quotaSeq == capturedQuotaSeq,
                  connectionKey == capturedKey,
                  store.connectionKey == capturedKey
            else { return }
            quotaQueryError = error.localizedDescription
            if isServerQuotaJobActive && store.state.online {
                startQuotaPolling(
                    capturedQuotaSeq: capturedQuotaSeq,
                    capturedKey: capturedKey,
                    store: store,
                    nativeUsage: nativeUsage,
                    retryDelayMs: retryDelayMs,
                    autoDismissDelayMs: autoDismissDelayMs,
                    initialFailures: 1
                )
            }
            store.report(error)
        }
    }

    private func startQuotaPolling(
        capturedQuotaSeq: UInt64,
        capturedKey: String,
        store: AppStore,
        nativeUsage: NativeUsageReader? = nil,
        retryDelayMs: Int,
        autoDismissDelayMs: Int,
        initialFailures: Int = 0
    ) {
        quotaPollTask?.cancel()
        // The loop only holds the session between awaits: leaving the page releases it, `deinit` cancels
        // this task, and a later session is the only one following (and applying) the batch.
        quotaPollTask = Task { @MainActor [weak self] in
            defer {
                if let self, self.quotaSeq == capturedQuotaSeq {
                    self.quotaPollTask = nil
                    if !store.state.online && self.isServerQuotaJobActive {
                        self.syncedQuotaOnlineKey = nil
                    }
                }
            }
            var failures = initialFailures
            while self?.keepsPollingQuota(capturedQuotaSeq: capturedQuotaSeq, capturedKey: capturedKey, store: store) == true {
                let baseDelay = max(1, retryDelayMs)
                let delay = failures == 0
                    ? baseDelay
                    : min(10_000, baseDelay * (1 << min(failures, 4)))
                try? await Task.sleep(for: .milliseconds(delay))
                guard store.state.online,
                      self?.isCurrentQuotaPoll(capturedQuotaSeq: capturedQuotaSeq, capturedKey: capturedKey, store: store) == true
                else { return }
                let result: Result<QuotaRefreshHeader, Error>
                do {
                    result = .success(try await RustBridge.shared.api("GET", "/quota-refresh"))
                } catch is CancellationError {
                    return
                } catch {
                    result = .failure(error)
                }
                guard let session = self,
                      session.isCurrentQuotaPoll(capturedQuotaSeq: capturedQuotaSeq, capturedKey: capturedKey, store: store)
                else { return }
                switch result {
                case .success(let polled):
                    failures = 0
                    session.quotaQueryError = ""
                    session.quotaJob = polled
                    if polled.status != "running" && polled.status != "queued" {
                        AccountsPageSession.applyFinishedBatch(polled, store: store, nativeUsage: nativeUsage)
                        session.scheduleQuotaAutoDismissIfFinished(
                            polled,
                            capturedQuotaSeq: capturedQuotaSeq,
                            delayMs: autoDismissDelayMs
                        )
                        store.refresh()
                        return
                    }
                    session.dismissedQuotaJobKey = nil
                case .failure(let error):
                    let firstFailure = (failures == 0)
                    failures += 1
                    session.quotaQueryError = error.localizedDescription
                    if firstFailure {
                        store.report(error)
                    }
                }
            }
        }
    }

    private func isCurrentQuotaPoll(capturedQuotaSeq: UInt64, capturedKey: String, store: AppStore) -> Bool {
        !Task.isCancelled
            && quotaSeq == capturedQuotaSeq
            && connectionKey == capturedKey
            && store.connectionKey == capturedKey
    }

    private func keepsPollingQuota(capturedQuotaSeq: UInt64, capturedKey: String, store: AppStore) -> Bool {
        isCurrentQuotaPoll(capturedQuotaSeq: capturedQuotaSeq, capturedKey: capturedKey, store: store)
            && store.state.online
            && isServerQuotaJobActive
    }

    // MARK: Batch connection test (`ConnectionBatch.tsx`)

    public nonisolated static let connectionBatchLimit = 1000

    /// Blocks only 测试连接, as in `main.tsx`; the other batch actions stay available.
    public var connectionBatchBusy: Bool {
        connectionBatchStarting
            || Self.isBatchRunning(connectionBatch)
            || (connectionBatchId != nil && connectionBatch == nil)
            || connectionBatchSubmission != nil
    }

    /// The batch the banner may show; submission and read states are rendered separately.
    public func bannerBatch(for key: String) -> OperationBatch? {
        guard connectionBatchScope == key,
              connectionBatchVisible,
              !connectionBatchStarting,
              connectionBatchSubmission == nil
        else { return nil }
        return connectionBatch
    }

    /// Text for the submission / read row, or nil when the banner alone covers the state.
    public var connectionBatchStatusText: String? {
        guard connectionBatchVisible else { return nil }
        if !connectionBatchError.isEmpty { return connectionBatchError }
        if connectionBatchStarting { return "正在提交" }
        if connectionBatchSubmission != nil { return "提交结果待确认" }
        if connectionBatchId != nil && connectionBatch == nil { return "等待读取结果" }
        return nil
    }

    public var connectionBatchRetryLabel: String? {
        guard !connectionBatchError.isEmpty else { return nil }
        if connectionBatchSubmission != nil { return "恢复提交结果" }
        return connectionBatchId != nil ? "重新读取" : nil
    }

    /// Closing stays blocked while a submission or a retryable read is unresolved.
    public var canDismissConnectionBatch: Bool {
        !connectionBatchStarting
            && connectionBatchSubmission == nil
            && (connectionBatchError.isEmpty || connectionBatchId == nil)
    }

    public nonisolated static func isBatchRunning(_ batch: OperationBatch?) -> Bool {
        batch?.items.contains { ["queued", "running", "checking"].contains($0.status) } ?? false
    }

    /// Same FNV-1a key as `storageName` in `ConnectionBatch.tsx`, scoped to the instance address.
    public nonisolated static func connectionBatchStorageKey(baseURL: String) -> String {
        var hash: UInt64 = 14_695_981_039_346_656_037
        for scalar in baseURL.unicodeScalars {
            hash = (hash ^ UInt64(scalar.value)) &* 1_099_511_628_211
        }
        return "sub2ops-connection-batch-\(String(hash, radix: 16))"
    }

    /// Unreadable or out-of-contract data is dropped so it can never resend an operation.
    public nonisolated static func decodeSavedConnectionBatch(_ data: Data?) -> SavedConnectionBatch {
        guard let data, let value = try? JSONDecoder().decode(SavedConnectionBatch.self, from: data) else {
            return SavedConnectionBatch()
        }
        let visible = value.visible != false
        if let batchId = value.batchId, matches(batchId, #"^[a-f0-9]{32}$"#) {
            return SavedConnectionBatch(batchId: batchId, visible: visible)
        }
        if let request = value.request,
           request.action == "test",
           matches(request.request_id, #"^[A-Za-z0-9-]{16,64}$"#),
           (1...connectionBatchLimit).contains(request.accounts.count),
           request.accounts.allSatisfy({ $0.account_id > 0 && matches($0.expected_version, #"^[a-f0-9]{64}$"#) })
        {
            return SavedConnectionBatch(request: request, visible: visible)
        }
        return SavedConnectionBatch()
    }

    private nonisolated static func matches(_ value: String, _ pattern: String) -> Bool {
        value.range(of: pattern, options: .regularExpression) != nil
    }

    private func rememberConnectionBatch(visible: Bool) {
        let saved = connectionBatchSubmission.map { SavedConnectionBatch(request: $0, visible: visible) }
            ?? SavedConnectionBatch(batchId: connectionBatchId, visible: visible)
        if let data = try? JSONEncoder().encode(saved) {
            defaults.set(data, forKey: connectionBatchStorageKey)
        }
    }

    /// Loads the saved batch of the current instance; another connection never sees it.
    public func bindConnectionBatch(store: AppStore) {
        let scope = store.connectionKey
        guard connectionBatchScope != scope else { return }
        connectionBatchScope = scope
        connectionBatchGeneration &+= 1
        connectionBatchStorageKey = Self.connectionBatchStorageKey(baseURL: store.activeUrl)
        let saved = Self.decodeSavedConnectionBatch(defaults.data(forKey: connectionBatchStorageKey))
        connectionBatch = nil
        connectionBatchId = saved.batchId
        connectionBatchSubmission = saved.request
        connectionBatchRestoring = saved.batchId != nil
        connectionBatchVisible = saved.request != nil || saved.batchId == nil
        connectionBatchStarting = false
        connectionBatchError = saved.request != nil ? "上次提交结果未确认，请恢复提交结果" : ""
    }

    /// Reads and follows the saved batch; the page reruns it per connection, online state and `connectionBatchReadSeq`.
    public func syncConnectionBatch(store: AppStore) async {
        bindConnectionBatch(store: store)
        guard store.state.online, let batchId = connectionBatchId, connectionBatchSubmission == nil else { return }
        if let batch = connectionBatch, batch.batch_id == batchId, !Self.isBatchRunning(batch) { return }
        let generation = connectionBatchGeneration
        let current = { [weak self] in
            !Task.isCancelled && self?.connectionBatchGeneration == generation
        }
        do {
            var batch: OperationBatch
            if let known = connectionBatch, known.batch_id == batchId {
                batch = known
            } else {
                let reply: OperationListReply = try await RustBridge.shared.api(
                    "GET",
                    "/account-operations?batch_id=\(batchId)"
                )
                guard current() else { return }
                batch = OperationBatch(batch_id: batchId, items: reply.items, pending: reply.pending)
                let ids = Set(batch.items.map(\.id))
                store.operations.setOperations(batch.items + store.operations.rows.filter { !ids.contains($0.id) })
                if connectionBatchRestoring {
                    connectionBatchRestoring = false
                    let savedVisible = Self.decodeSavedConnectionBatch(defaults.data(forKey: connectionBatchStorageKey)).visible != false
                    connectionBatchVisible = Self.isBatchRunning(batch) && savedVisible
                    if !Self.isBatchRunning(batch) {
                        rememberConnectionBatch(visible: false)
                    }
                }
                connectionBatch = batch
                connectionBatchError = ""
            }
            guard Self.isBatchRunning(batch) else { return }
            batch = try await store.operations.followBatch(initial: batch) { [weak self] updated in
                guard let self, current() else { return }
                self.connectionBatch = updated
                self.connectionBatchError = ""
            }
            guard current() else { return }
            connectionBatch = batch
            store.refresh()
        } catch {
            guard current(), !(error is CancellationError), (error as? RustBridgeError)?.ignored != true else { return }
            if (error as? RustBridgeError)?.failure.status == 404 {
                // The server pruned this batch: forget it so a new test can start.
                defaults.removeObject(forKey: connectionBatchStorageKey)
                connectionBatch = nil
                connectionBatchId = nil
                connectionBatchSubmission = nil
                connectionBatchRestoring = false
                connectionBatchError = ""
                connectionBatchVisible = true
                return
            }
            connectionBatchError = error.localizedDescription
            connectionBatchVisible = true
        }
    }

    public func startBatchConnectionTest(_ targets: [Account], store: AppStore) async {
        bindConnection(store.connectionKey, liveAccountIds: Set(store.accounts.map(\.id)))
        bindConnectionBatch(store: store)
        guard store.state.online, !targets.isEmpty, !connectionBatchBusy else { return }
        connectionBatchVisible = true
        guard targets.count <= Self.connectionBatchLimit else {
            connectionBatchError = "每批最多测试 \(Self.connectionBatchLimit) 个账号"
            return
        }
        let submission = ConnectionBatchSubmission(
            accounts: targets.map {
                .init(account_id: $0.id, expected_version: $0.operation_versions["test"] ?? $0.version)
            },
            request_id: UUID().uuidString.lowercased()
        )
        await sendConnectionBatch(submission, visible: true, store: store)
    }

    private func sendConnectionBatch(_ submission: ConnectionBatchSubmission, visible: Bool, store: AppStore) async {
        guard store.state.online, !connectionBatchStarting else { return }
        let generation = connectionBatchGeneration
        connectionBatchStarting = true
        connectionBatchError = ""
        connectionBatchSubmission = submission
        rememberConnectionBatch(visible: visible)
        defer {
            if connectionBatchGeneration == generation {
                connectionBatchStarting = false
            }
        }
        do {
            let next = try await store.operations.submitBatch(
                action: "test",
                accounts: submission.accounts.map {
                    ["account_id": .int(Int64($0.account_id)), "expected_version": .string($0.expected_version)]
                },
                requestId: submission.request_id
            )
            guard connectionBatchGeneration == generation else { return }
            connectionBatchSubmission = nil
            connectionBatchRestoring = false
            connectionBatch = next
            connectionBatchId = next.batch_id
            rememberConnectionBatch(visible: visible)
            connectionBatchReadSeq &+= 1
        } catch {
            guard connectionBatchGeneration == generation else { return }
            connectionBatchError = error.localizedDescription
            connectionBatchVisible = true
        }
    }

    /// Resends an unconfirmed submission with its original `request_id`, otherwise rereads the batch.
    public func retryConnectionBatch(store: AppStore) async {
        guard store.state.online else { return }
        if let submission = connectionBatchSubmission {
            await sendConnectionBatch(submission, visible: connectionBatchVisible, store: store)
        } else {
            connectionBatchReadSeq &+= 1
        }
    }

    /// Hides the result until the next batch starts; the batch itself is kept.
    public func dismissConnectionBatch() {
        guard canDismissConnectionBatch else { return }
        connectionBatchVisible = false
        if connectionBatchId == nil {
            connectionBatchError = ""
        }
        rememberConnectionBatch(visible: false)
    }

    // MARK: Batch recover (`AccountRecoveryButton.tsx`)

    public nonisolated static func recoverSummary(_ items: [Operation], skipped: Int) -> String {
        let restored = items.filter {
            $0.status == "completed" && $0.result?.verified == true && $0.result?.unchanged != true
        }.count
        let unchanged = skipped + items.filter {
            $0.status == "completed" && $0.result?.verified == true && $0.result?.unchanged == true
        }.count
        let uncertain = items.filter { $0.status == "needs_confirmation" }.count
        let failed = items.count + skipped - restored - unchanged - uncertain
        return "已恢复 \(restored) 个 · 无需恢复 \(unchanged) 个 · 失败 \(failed) 个 · 待核对 \(uncertain) 个"
    }

    /// Submits only recoverable accounts; the rest of the selection counts as 无需恢复. Accounts a single
    /// 恢复状态 is already working on are left to it, and it finds the ones submitted here taken.
    public func runBatchRecover(_ selected: [Account], store: AppStore) async {
        bindConnection(store.connectionKey, liveAccountIds: Set(store.accounts.map(\.id)))
        let recoverable = selected.filter { $0.recoverable == true }
        let eligible = recoverable.filter { !store.busyRecoverAccountIds.contains($0.id) }
        guard store.state.online, !eligible.isEmpty, !recoverBusy else { return }
        let capturedKey = store.connectionKey
        let capturedEpoch = store.operations.epoch
        let skipped = selected.count - recoverable.count
        let taken = Set(eligible.map(\.id))
        recoverBusy = true
        store.busyRecoverAccountIds.formUnion(taken)
        defer {
            if connectionKey == capturedKey {
                recoverBusy = false
            }
            if store.operations.epoch == capturedEpoch {
                store.busyRecoverAccountIds.subtract(taken)
            }
        }
        let items: [[String: JSONValue]] = eligible.sorted { $0.id < $1.id }.map { acc in
            [
                "account_id": .int(Int64(acc.id)),
                "expected_version": .string(acc.operation_versions["recover"] ?? acc.version),
            ]
        }
        do {
            let initial = try await store.operations.submitBatch(
                action: "recover",
                accounts: items,
                requestId: UUID().uuidString.lowercased()
            )
            let final = try await store.operations.followBatch(initial: initial)
            guard connectionKey == capturedKey, store.connectionKey == capturedKey else { return }
            store.refresh()
            store.showToast(Self.recoverSummary(final.items, skipped: skipped))
        } catch {
            guard connectionKey == capturedKey, store.connectionKey == capturedKey else { return }
            store.report(error)
        }
    }
}

public struct AccountsPageView: View {
    @Bindable public var store: AppStore
    public var viewportWidth: CGFloat

    @State private var session = AccountsPageSession()
    @State private var sortStore = AccountSortStore()
    private var nativeUsage: NativeUsageReader { .shared }
    @State private var query: String = ""
    @State private var groupFilter: String = ""
    @State private var platformFilter: String = ""
    @State private var typeFilter: String = ""
    @State private var statusFilter: String = ""
    @State private var nameExpanded: Bool = UserDefaults.standard.bool(forKey: "sub2ops-account-name-expanded")
    @State private var filterCache = AccountFilterCache()

    public init(store: AppStore, viewportWidth: CGFloat) {
        self.store = store
        self.viewportWidth = viewportWidth
    }

    private var filteredSortedAccounts: [Account] {
        filterCache.resolve(
            accounts: store.accounts,
            key: AccountFilterCache.Key(
                accountsRevision: store.accountsRevision,
                sortOption: sortStore.option,
                query: query,
                group: groupFilter,
                platform: platformFilter,
                status: statusFilter,
                type: typeFilter
            ),
            sortStore: sortStore
        )
    }

    private var cachedFacets: AccountFilterCache.Facets {
        filterCache.resolveFacets(accounts: store.accounts, accountsRevision: store.accountsRevision)
    }

    private var availablePlatforms: [String] {
        cachedFacets.platforms
    }

    private var availableTypes: [String] {
        cachedFacets.types
    }

    public var body: some View {
        let visibleAccounts = filteredSortedAccounts
        let selectedAccounts: [Account] = session.connectionKey == store.connectionKey
            ? visibleAccounts.filter { session.selectedIds.contains($0.id) }
            : []

        VStack(alignment: .leading, spacing: 12) {
            primaryActionBar
            filterToolbar

            if !selectedAccounts.isEmpty {
                BatchToolbarView(
                    selectedAccounts: selectedAccounts,
                    online: store.state.online,
                    testBusy: session.connectionBatchBusy,
                    recoverBusy: session.recoverBusy || selectedAccounts.allSatisfy {
                        $0.recoverable != true || store.busyRecoverAccountIds.contains($0.id)
                    },
                    onBatchTest: { Task { await session.startBatchConnectionTest(selectedAccounts, store: store) } },
                    onBatchRecover: { Task { await session.runBatchRecover(selectedAccounts, store: store) } },
                    onBatchCredits: { store.accountModal = .batchCredits(selectedAccounts) },
                    onBatchProxy: { store.accountModal = .batchProxy(selectedAccounts) },
                    onBatchTemplate: { store.accountModal = .batchTemplates(selectedAccounts) },
                    onBatchDelete: { store.accountModal = .deleteAccounts(selectedAccounts) },
                    onClear: { session.selectedIds.removeAll() }
                )
            }

            connectionBatchStatusRow

            ConnectionBatchBanner(
                batch: session.bannerBatch(for: store.connectionKey),
                online: store.state.online,
                onOpenBatchDetails: { batchId in
                    store.operations.batchItems = []
                    store.operations.batchId = batchId
                    store.operations.isOpen = true
                },
                onCancelBatch: { batchId in
                    Task {
                        do {
                            let reply = try await store.operations.cancelBatch(batchId)
                            if session.connectionBatch?.batch_id == batchId {
                                session.connectionBatch = OperationBatch(
                                    batch_id: batchId,
                                    items: reply.items,
                                    pending: reply.pending
                                )
                            }
                            store.refresh()
                        } catch {
                            store.report(error)
                        }
                    }
                },
                onDismiss: {
                    session.dismissConnectionBatch()
                }
            )

            QuotaRefreshBarView(
                job: session.connectionKey == store.connectionKey ? session.visibleQuotaJob : nil,
                onDismiss: { session.dismissQuotaBar() }
            )

            accountsTable(rows: visibleAccounts)
                .minuteClock()
                .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
        .task(id: "\(store.connectionKey):\(store.state.online):\(session.connectionBatchReadSeq)") {
            await session.syncConnectionBatch(store: store)
        }
        .onChange(of: store.deletedAccountToken) { _, _ in
            session.selectedIds.subtract(store.lastDeletedAccountIds)
        }
        .onChange(of: "\(query)|\(groupFilter)|\(platformFilter)|\(typeFilter)|\(statusFilter)") { _, _ in
            session.selectedIds.removeAll()
        }
        .task(id: "\(store.connectionKey):\(store.snapshotRevision):\(store.state.online):\(isForeground)") {
            session.bindConnection(store.connectionKey, liveAccountIds: Set(store.accounts.map(\.id)))
            nativeUsage.bindConnection(store.connectionKey)
            nativeUsage.enqueueIfNeeded(
                accounts: store.accounts,
                accountById: store.accountById,
                online: store.state.online && isForeground,
                keyQuotaActive: isForeground
            )
        }
        // Not tied to the snapshot, whose next revision would cancel a slow first read.
        .task(id: "\(store.connectionKey):\(store.state.online):\(isForeground)") {
            while !Task.isCancelled {
                await session.syncQuotaRefresh(
                    online: store.state.online,
                    connectionKey: store.connectionKey,
                    store: store,
                    nativeUsage: nativeUsage
                )
                guard store.state.online, !session.quotaSynced else { return }
                try? await Task.sleep(for: .seconds(10))
            }
        }
        .task(id: "\(store.connectionKey):\(store.state.online):\(isForeground)") {
            await nativeUsage.driveWhileVisible(store: store) { store.accounts }
        }
        .onChange(of: nativeUsage.keyQuotaSettings.scheduleKey) { _, _ in
            nativeUsage.enqueueIfNeeded(
                accounts: store.accounts,
                accountById: store.accountById,
                online: store.state.online && isForeground,
                keyQuotaActive: isForeground
            )
        }
    }

    private var isForeground: Bool {
        store.state.foreground != false
    }

    private var primaryActionBar: some View {
        HStack(spacing: 8) {
            Button {
                store.accountModal = .addAccount
            } label: {
                HStack(spacing: 5) {
                    Image(systemName: "plus")
                        .font(DS.iconFont(12, weight: .semibold))
                    Text("添加账号")
                }
            }
            .buttonStyle(LinearButtonStyle(variant: .secondary, compact: true))
            .disabled(!store.state.online)

            if cachedFacets.hasApiKey {
                Button {
                    store.accountModal = .keyQuotaSettings(nil)
                } label: {
                    HStack(spacing: 5) {
                        Image(systemName: "slider.horizontal.3")
                            .font(DS.iconFont(12))
                        Text("余额刷新")
                    }
                }
                .buttonStyle(LinearButtonStyle(variant: .secondary, compact: true))
                .disabled(!store.state.online)

                if !nativeUsage.keyQuotaSettings.error.isEmpty {
                    HStack(spacing: 6) {
                        Text("余额设置读取失败")
                            .font(DS.fontCompact)
                            .foregroundStyle(DS.bad)
                        Button("重试") {
                            Task { await nativeUsage.loadKeyQuotaSettings() }
                        }
                        .buttonStyle(LinearButtonStyle(variant: .ghost, compact: true))
                    }
                    .help(nativeUsage.keyQuotaSettings.error)
                }
            }

            Button {
                Task { await session.triggerQuotaRefresh(store: store, nativeUsage: nativeUsage) }
            } label: {
                HStack(spacing: 5) {
                    Image(systemName: "arrow.clockwise")
                        .font(DS.iconFont(12))
                    Text("刷新全部用量")
                }
            }
            .buttonStyle(LinearButtonStyle(variant: .secondary, compact: true))
            .disabled(session.isQuotaRefreshDisabled(online: store.state.online))

            Spacer(minLength: 12)

            HStack(spacing: 8) {
                Text("排序")
                    .font(DS.fontCompact)
                    .foregroundStyle(DS.muted)

                let sortLabel: String = {
                    switch (sortStore.option.key, sortStore.option.ascending) {
                    case (.recent, false): return "最近调用"
                    case (.recent, true): return "最早调用"
                    case (.priority, true): return "优先级 ↑"
                    case (.priority, false): return "优先级 ↓"
                    }
                }()

                LinearSelect(
                    label: sortLabel,
                    accessibilityTitle: "账号排序",
                    height: DS.controlHeightCompact,
                    compactFont: true,
                    entries: [
                        LinearMenuEntry(
                            id: "recent:desc",
                            title: "最近调用",
                            checked: sortStore.option == AccountSortOption(key: .recent, ascending: false)
                        ) {
                            sortStore.option = AccountSortOption(key: .recent, ascending: false)
                        },
                        LinearMenuEntry(
                            id: "recent:asc",
                            title: "最早调用",
                            checked: sortStore.option == AccountSortOption(key: .recent, ascending: true)
                        ) {
                            sortStore.option = AccountSortOption(key: .recent, ascending: true)
                        },
                        LinearMenuEntry(
                            id: "priority:asc",
                            title: "优先级 ↑",
                            checked: sortStore.option == AccountSortOption(key: .priority, ascending: true)
                        ) {
                            sortStore.option = AccountSortOption(key: .priority, ascending: true)
                        },
                        LinearMenuEntry(
                            id: "priority:desc",
                            title: "优先级 ↓",
                            checked: sortStore.option == AccountSortOption(key: .priority, ascending: false)
                        ) {
                            sortStore.option = AccountSortOption(key: .priority, ascending: false)
                        },
                    ]
                )
            }

            Button("账号模板") {
                store.accountModal = .templates(nil)
            }
            .buttonStyle(LinearButtonStyle(variant: .secondary, compact: true))
            .disabled(!store.state.online)
        }
    }

    private var filterToolbar: some View {
        HStack(spacing: 8) {
            LinearSearchField(
                text: $query,
                prompt: "搜索名称或账号 ID",
                height: DS.controlHeightCompact,
                compactFont: true
            )

            LinearSelect(
                selection: $groupFilter,
                options: [("", "全部分组")] + store.groups.map { ("\($0.id)", $0.name) },
                accessibilityTitle: "分组筛选",
                height: DS.controlHeightCompact,
                compactFont: true
            )

            LinearSelect(
                selection: $platformFilter,
                options: [("", "全部平台")] + availablePlatforms.map { ($0, PlatformMeta.displayName($0)) },
                accessibilityTitle: "平台筛选",
                height: DS.controlHeightCompact,
                compactFont: true
            )

            LinearSelect(
                selection: $typeFilter,
                options: [("", "全部类型")] + availableTypes.map { ($0, PlatformMeta.typeLabel($0)) },
                accessibilityTitle: "认证类型筛选",
                height: DS.controlHeightCompact,
                compactFont: true
            )

            LinearSelect(
                selection: $statusFilter,
                options: [
                    ("", "全部状态"),
                    ("ready", "可调度"),
                    ("off", "调度关闭"),
                    ("error", "曾有错误"),
                ],
                accessibilityTitle: "状态筛选",
                height: DS.controlHeightCompact,
                compactFont: true
            )
        }
    }

    public struct TableColumnMetrics: Equatable, Sendable {
        public let selectW: CGFloat = 16
        public let nameW: CGFloat
        public let paramsW: CGFloat = 106
        public let statusW: CGFloat = 114
        public let usageW: CGFloat = 248
        public let errorW: CGFloat = 108
        public let scheduleW: CGFloat = 58
        public let actionsW: CGFloat
        public let gap: CGFloat = 14
        public let horizontalPad: CGFloat = 7
        public var separatorInset: CGFloat { gap / 2 }
        public let totalWidth: CGFloat

        public init(containerWidth: CGFloat, nameExpanded: Bool) {
            let nameBase: CGFloat = nameExpanded ? 226 : 114
            let minActions: CGFloat = 96
            let fixedCols = selectW + nameBase + paramsW + statusW + usageW + errorW + scheduleW + (gap * 7) + (horizontalPad * 2)
            let minTotal = fixedCols + minActions
            self.nameW = nameBase
            if containerWidth >= minTotal {
                self.actionsW = minActions + (containerWidth - minTotal)
                self.totalWidth = containerWidth
            } else {
                self.actionsW = minActions
                self.totalWidth = minTotal
            }
        }
    }

    private func accountsTable(rows: [Account]) -> some View {
        let isBound = session.connectionKey == store.connectionKey
        let allSelected = isBound && !rows.isEmpty && rows.allSatisfy { session.selectedIds.contains($0.id) }
        let pendingLabelByAccount = store.operations.pendingLabelByAccount
        let accountById = store.accountById
        let busyRecoverIds = store.busyRecoverAccountIds
        let metrics = TableColumnMetrics(containerWidth: max(320, viewportWidth), nameExpanded: nameExpanded)
        let needsHorizontalScroll = metrics.totalWidth > viewportWidth + 0.5
        let online = store.state.online
        let lastRowId = rows.last?.id

        let tableContent = VStack(spacing: 0) {
            HStack(spacing: metrics.gap) {
                LinearCheckbox(
                    isChecked: allSelected,
                    accessibilityTitle: "全选当前筛选结果",
                    disabled: rows.isEmpty
                ) {
                    if allSelected {
                        for r in rows { session.selectedIds.remove(r.id) }
                    } else {
                        for r in rows { session.selectedIds.insert(r.id) }
                    }
                }
                .frame(width: metrics.selectW, alignment: .center)

                Button {
                    nameExpanded.toggle()
                    UserDefaults.standard.set(nameExpanded, forKey: "sub2ops-account-name-expanded")
                } label: {
                    HStack(spacing: 4) {
                        Text("账号")
                            .font(DS.fontTableHeader)
                            .tracking(0.15)
                            .foregroundStyle(DS.muted)
                        Image(systemName: nameExpanded ? "chevron.left" : "chevron.right")
                            .font(DS.iconFont(9, weight: .semibold))
                            .foregroundStyle(DS.muted)
                    }
                    .frame(width: metrics.nameW, alignment: .leading)
                }
                .buttonStyle(.linearPlain)
                .help(nameExpanded ? "收起长账号名" : "展开完整账号名")

                Button {
                    sortStore.selectKey(.priority)
                } label: {
                    HStack(spacing: 3) {
                        Text("调度参数")
                        if sortStore.option.key == .priority {
                            Image(systemName: sortStore.option.ascending ? "arrow.up" : "arrow.down")
                                .font(DS.iconFont(9, weight: .semibold))
                                .accessibilityLabel(sortStore.option.ascending ? "升序" : "降序")
                        }
                    }
                    .font(DS.fontTableHeader)
                    .tracking(0.15)
                    .foregroundStyle(DS.muted)
                    .frame(width: metrics.paramsW, alignment: .leading)
                }
                .buttonStyle(.linearPlain)

                Text("当前状态")
                    .font(DS.fontTableHeader)
                    .tracking(0.15)
                    .foregroundStyle(DS.muted)
                    .frame(width: metrics.statusW, alignment: .leading)

                Text("用量窗口")
                    .font(DS.fontTableHeader)
                    .tracking(0.15)
                    .foregroundStyle(DS.muted)
                    .frame(width: metrics.usageW, alignment: .leading)

                Text("最近报错")
                    .font(DS.fontTableHeader)
                    .tracking(0.15)
                    .foregroundStyle(DS.muted)
                    .frame(width: metrics.errorW, alignment: .leading)

                Text("允许调度")
                    .font(DS.fontTableHeader)
                    .tracking(0.15)
                    .foregroundStyle(DS.muted)
                    .frame(width: metrics.scheduleW, alignment: .center)

                Text("操作")
                    .font(DS.fontTableHeader)
                    .tracking(0.15)
                    .foregroundStyle(DS.muted)
                    .frame(width: metrics.actionsW, height: DS.tableHeaderHeight, alignment: .leading)
            }
            .padding(.horizontal, metrics.horizontalPad)
            .frame(width: metrics.totalWidth, height: DS.tableHeaderHeight, alignment: .leading)
            .background(DS.surfaceSubtle)
            .overlay(alignment: .trailing) {
                HStack(spacing: 0) {
                    Rectangle().fill(DS.hairline).frame(width: 1)
                    DS.clear.frame(width: metrics.actionsW + metrics.horizontalPad + metrics.separatorInset - 1)
                }
            }

            Rectangle().fill(DS.hairline).frame(height: 1)

            if rows.isEmpty {
                LinearEmptyState(
                    icon: "person.2.slash",
                    message: store.accounts.isEmpty ? "当前实例暂无账号" : "无匹配当前筛选条件的账号"
                )
                Spacer(minLength: 0)
            } else {
                ScrollView(.vertical, showsIndicators: true) {
                    LazyVStack(spacing: 0) {
                        ForEach(rows) { account in
                            AccountTableRowView(
                                account: account,
                                parentUsageVersion: NativeUsageReader.parentUsageVersion(of: account, in: accountById),
                                checked: isBound && session.selectedIds.contains(account.id),
                                pendingLabel: pendingLabelByAccount[account.id],
                                online: online,
                                scheduleOn: store.shownSchedulable(account),
                                scheduleBusy: store.isScheduleBusy(account.id),
                                recoverBusy: busyRecoverIds.contains(account.id),
                                nameExpanded: nameExpanded,
                                metrics: metrics,
                                store: store,
                                nativeUsage: nativeUsage
                            ) {
                                if session.selectedIds.contains(account.id) {
                                    session.selectedIds.remove(account.id)
                                } else {
                                    session.selectedIds.insert(account.id)
                                }
                            }
                            .equatable()
                            if account.id != lastRowId {
                                Rectangle().fill(DS.hairline).frame(height: 1)
                            }
                        }
                    }
                    .frame(width: metrics.totalWidth, alignment: .topLeading)
                }
                .frame(width: metrics.totalWidth)
                .frame(maxHeight: .infinity, alignment: .topLeading)
            }
        }
        .frame(width: metrics.totalWidth)
        .frame(maxHeight: .infinity, alignment: .topLeading)

        return SwiftUI.Group {
            if needsHorizontalScroll {
                ScrollView(.horizontal, showsIndicators: true) {
                    tableContent
                }
            } else {
                tableContent
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
        .linearSurface(.card, radius: DS.cardRadius, background: DS.surface)
    }
}


@MainActor
private final class AccountFilterCache {
    struct Facets {
        var platforms: [String] = []
        var types: [String] = []
        var hasApiKey: Bool = false
    }

    struct Key: Equatable {
        var accountsRevision: UInt64
        var sortOption: AccountSortOption
        var query: String
        var group: String
        var platform: String
        var status: String
        var type: String
    }

    private var resultKey: Key?
    private var cachedResult: [Account] = []
    private var facetsRevision: UInt64?
    private var cachedFacets = Facets()

    func resolveFacets(accounts: [Account], accountsRevision: UInt64) -> Facets {
        if facetsRevision == accountsRevision {
            return cachedFacets
        }
        var platformList: [String] = []
        platformList.reserveCapacity(accounts.count)
        var typeSet = Set<String>()
        var hasApiKey = false
        for acc in accounts {
            platformList.append(acc.platform)
            typeSet.insert(acc.type)
            if acc.type == "apikey" {
                hasApiKey = true
            }
        }
        let resolved = Facets(
            platforms: PlatformMeta.sortPlatforms(platformList),
            types: typeSet.sorted(),
            hasApiKey: hasApiKey
        )
        facetsRevision = accountsRevision
        cachedFacets = resolved
        return resolved
    }

    func resolve(accounts: [Account], key: Key, sortStore: AccountSortStore) -> [Account] {
        if resultKey == key {
            return cachedResult
        }
        let filtered = AccountFilterSort.filter(
            accounts,
            query: key.query,
            group: key.group,
            platform: key.platform,
            status: key.status,
            type: key.type
        )
        let sorted = sortStore.sort(filtered)
        resultKey = key
        cachedResult = sorted
        return sorted
    }
}

/// Everything the row draws comes in as a value and is compared, so a snapshot recomputes only the rows it
/// changed. Readings of the account's own usage reach `UsageCellView` through its slot instead.
struct AccountTableRowView: View, Equatable {
    let account: Account
    let parentUsageVersion: String
    let checked: Bool
    let pendingLabel: String?
    let online: Bool
    let scheduleOn: Bool
    let scheduleBusy: Bool
    let recoverBusy: Bool
    let nameExpanded: Bool
    let metrics: AccountsPageView.TableColumnMetrics
    let store: AppStore
    let nativeUsage: NativeUsageReader
    let onToggleSelected: () -> Void

    @State private var isHovered: Bool = false

    nonisolated static func == (a: Self, b: Self) -> Bool {
        a.account == b.account && a.parentUsageVersion == b.parentUsageVersion && a.checked == b.checked
            && a.pendingLabel == b.pendingLabel && a.online == b.online && a.scheduleOn == b.scheduleOn
            && a.scheduleBusy == b.scheduleBusy && a.recoverBusy == b.recoverBusy
            && a.nameExpanded == b.nameExpanded && a.metrics == b.metrics
    }

    var body: some View {
        HStack(alignment: .center, spacing: metrics.gap) {
            LinearCheckbox(
                isChecked: checked,
                accessibilityTitle: "选择 \(account.name)",
                onToggle: onToggleSelected
            )
            .frame(width: metrics.selectW, alignment: .center)

            VStack(alignment: .leading, spacing: 3) {
                Text(account.name)
                    .font(DS.fontCompactSemibold)
                    .foregroundStyle(DS.ink)
                    .lineLimit(nameExpanded ? 4 : 1)
                    .truncationMode(.tail)
                    .help(account.name)
                Text("#\(account.id)")
                    .font(DS.fontResetTime)
                    .monospacedDigit()
                    .foregroundStyle(DS.muted)
                Text("\(PlatformMeta.displayName(account.platform)) · \(PlatformMeta.typeLabel(account.type))")
                    .font(DS.fontResetTime)
                    .foregroundStyle(DS.muted)
                    .lineLimit(1)
                DegradationBadgeView(account: account)
                if let pendingLabel {
                    Button {
                        store.operations.isOpen = true
                    } label: {
                        Text(pendingLabel)
                            .font(DS.fontResetTimeMedium)
                            .monospacedDigit()
                            .foregroundStyle(DS.accent)
                    }
                    .buttonStyle(.linearPlain)
                }
            }
            .frame(width: metrics.nameW, alignment: .leading)

            SchedulingParametersView(account: account, store: store)
                .frame(width: metrics.paramsW, alignment: .leading)

            AccountStatusView(account: account) { errId in
                store.openErrorDetail(id: errId)
            }
            .frame(width: metrics.statusW, alignment: .leading)

            UsageCellView(
                account: account,
                parentUsageVersion: parentUsageVersion,
                store: store,
                nativeUsage: nativeUsage,
                onOpenKeyQuotaSettings: { target in
                    store.accountModal = .keyQuotaSettings(target)
                }
            )
            .frame(width: metrics.usageW, alignment: .leading)

            errorCell
                .frame(width: metrics.errorW, alignment: .leading)

            LinearSwitch(
                isOn: scheduleOn,
                disabled: !online,
                busy: scheduleBusy,
                label: "\(account.name) 允许调度"
            ) {
                Task { await store.toggleSchedulable(account) }
            }
            .frame(width: metrics.scheduleW, alignment: .center)

            AccountActionsView(
                account: account,
                totalWidth: metrics.actionsW,
                disabled: !online,
                recoverBusy: recoverBusy
            ) { action in
                store.triggerAccountAction(action)
            }
            .frame(width: metrics.actionsW, alignment: .leading)
        }
        .padding(.horizontal, metrics.horizontalPad)
        .padding(.vertical, 10)
        .frame(width: metrics.totalWidth, alignment: .leading)
        .background(checked ? DS.accentBg.opacity(0.32) : (isHovered ? DS.rowHover : DS.surface))
        .overlay(alignment: .trailing) {
            HStack(spacing: 0) {
                Rectangle().fill(DS.hairline).frame(width: 1)
                DS.clear.frame(width: metrics.actionsW + metrics.horizontalPad + metrics.separatorInset - 1)
            }
        }
        .onHover { isHovered = $0 }
    }

    @ViewBuilder
    private var errorCell: some View {
        VStack(alignment: .leading, spacing: 4) {
            if let errId = account.last_error_id {
                Button {
                    store.openErrorDetail(id: errId)
                } label: {
                    VStack(alignment: .leading, spacing: 3) {
                        Text(verbatim: AccountsPageView.recentErrorLabel(account))
                            .font(DS.fontResetTimeMedium)
                            .foregroundStyle(DS.bad)
                            .lineLimit(2)
                            .multilineTextAlignment(.leading)
                        Text(account.last_error_at == nil ? "错误时间未知" : BeijingTime.fullTime(account.last_error_at))
                            .font(DS.fontResetTime)
                            .monospacedDigit()
                            .foregroundStyle(DS.muted)
                    }
                }
                .buttonStyle(.linearPlain)
            } else if !account.errorMessageText.isEmpty || account.last_error_status != nil {
                Text(account.last_error_at == nil ? "错误时间未知" : BeijingTime.fullTime(account.last_error_at))
                    .font(DS.fontCompactMedium)
                    .monospacedDigit()
                    .foregroundStyle(DS.ink)
            } else {
                Text("暂无记录")
                    .font(DS.fontCompact)
                    .foregroundStyle(DS.muted)
            }

            let recoveredAfterErr = account.isSuccessAfterError
            VStack(alignment: .leading, spacing: 2) {
                Text("最后成功")
                    .font(DS.fontResetTime)
                    .foregroundStyle(recoveredAfterErr ? DS.good : DS.muted)
                Text(BeijingTime.fullTime(account.last_success_at))
                    .font(DS.fontResetTime)
                    .monospacedDigit()
                    .foregroundStyle(recoveredAfterErr ? DS.good : DS.muted)
            }
            .padding(.top, 2)
            .help(recoveredAfterErr ? "最近报错后已有成功调用" : "最后成功调用时间")
        }
    }
}

extension AccountsPageView {
    @ViewBuilder
    private var connectionBatchStatusRow: some View {
        if session.connectionBatchScope == store.connectionKey, let text = session.connectionBatchStatusText {
            let failed = !session.connectionBatchError.isEmpty
            HStack(spacing: 10) {
                if failed {
                    StatusDot(.bad)
                } else {
                    ProgressView().controlSize(.small)
                }
                Text("测试连接")
                    .font(DS.fontCompactSemibold)
                    .foregroundStyle(DS.ink)
                Text(text)
                    .font(DS.fontCompactMedium)
                    .foregroundStyle(failed ? DS.bad : DS.muted)
                    .lineLimit(2)

                Spacer()

                if let retryLabel = session.connectionBatchRetryLabel {
                    Button(retryLabel) {
                        Task { await session.retryConnectionBatch(store: store) }
                    }
                    .buttonStyle(LinearButtonStyle(variant: .secondary, compact: true))
                    .disabled(!store.state.online || session.connectionBatchStarting)
                }

                if session.canDismissConnectionBatch {
                    LinearIconButton(systemName: "xmark", label: "收起测活状态", size: 11, boxSize: 24) {
                        session.dismissConnectionBatch()
                    }
                }
            }
            .padding(.horizontal, 12)
            .padding(.vertical, 8)
            .linearSurface(.flat, radius: DS.cornerRadius, background: DS.surface)
        }
    }

    public nonisolated static func recentErrorLabel(_ account: Account) -> String {
        if let code = account.last_error_code, !code.isEmpty { return code }
        if let status = account.last_error_status { return "HTTP \(status)" }
        return "上游错误"
    }
}
