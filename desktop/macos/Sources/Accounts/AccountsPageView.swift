import SwiftUI

@MainActor
@Observable
public final class AccountsPageSession {
    public private(set) var connectionKey: String = ""
    public private(set) var epoch: UInt64 = 0
    public private(set) var quotaSeq: UInt64 = 0
    public var selectedIds: Set<Int> = []
    public var connectionBatch: OperationBatch? = nil
    public var batchBusy: Bool = false
    public private(set) var quotaJob: QuotaRefreshHeader? = nil
    public private(set) var quotaStarting: Bool = false
    public private(set) var quotaQueryError: String = ""

    private var syncedQuotaOnlineKey: String? = nil
    private var dismissedQuotaJobKey: String? = nil
    @ObservationIgnored nonisolated(unsafe) private var quotaPollTask: Task<Void, Never>?
    @ObservationIgnored nonisolated(unsafe) private var quotaDismissTask: Task<Void, Never>?

    deinit {
        quotaPollTask?.cancel()
        quotaDismissTask?.cancel()
    }

    public init() {}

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
        capturedEpoch: UInt64,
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
        guard delayMs > 0 else {
            dismissedQuotaJobKey = targetKey
            return
        }
        quotaDismissTask = Task { @MainActor [weak self] in
            try? await Task.sleep(for: .milliseconds(delayMs))
            guard let self,
                  !Task.isCancelled,
                  self.epoch == capturedEpoch,
                  self.quotaSeq == capturedQuotaSeq,
                  Self.quotaJobIdentity(self.quotaJob) == targetKey
            else { return }
            self.quotaDismissTask = nil
            self.dismissedQuotaJobKey = targetKey
        }
    }

    public var isServerQuotaJobActive: Bool {
        guard let status = quotaJob?.status else { return false }
        return status == "running" || status == "queued"
    }

    public func isQuotaRefreshDisabled(online: Bool) -> Bool {
        !online || quotaStarting || (isServerQuotaJobActive && quotaQueryError.isEmpty)
    }

    public func bindConnection(_ key: String, liveAccountIds: Set<Int>? = nil) {
        if connectionKey != key {
            quotaPollTask?.cancel()
            quotaPollTask = nil
            quotaDismissTask?.cancel()
            quotaDismissTask = nil
            connectionKey = key
            epoch &+= 1
            quotaSeq &+= 1
            selectedIds.removeAll()
            connectionBatch = nil
            batchBusy = false
            quotaJob = nil
            dismissedQuotaJobKey = nil
            quotaStarting = false
            quotaQueryError = ""
            syncedQuotaOnlineKey = nil
        }
        if let liveAccountIds {
            selectedIds = selectedIds.intersection(liveAccountIds)
        }
    }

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
        let capturedEpoch = epoch
        let capturedQuotaSeq = quotaSeq
        let capturedKey = key
        let wasActive = isServerQuotaJobActive
        do {
            let initial: QuotaRefreshHeader = try await RustBridge.shared.api("GET", "/quota-refresh")
            guard !Task.isCancelled,
                  epoch == capturedEpoch,
                  quotaSeq == capturedQuotaSeq,
                  connectionKey == capturedKey,
                  store.connectionKey == capturedKey
            else { return }
            syncedQuotaOnlineKey = capturedKey
            quotaQueryError = ""
            quotaJob = initial
            nativeUsage?.applyQuotaBatch(initial, accounts: store.accounts, accountById: store.accountById)
            if initial.status == "running" || initial.status == "queued" {
                quotaDismissTask?.cancel()
                quotaDismissTask = nil
                dismissedQuotaJobKey = nil
                startQuotaPolling(
                    capturedEpoch: capturedEpoch,
                    capturedQuotaSeq: capturedQuotaSeq,
                    capturedKey: capturedKey,
                    store: store,
                    nativeUsage: nativeUsage,
                    retryDelayMs: retryDelayMs,
                    autoDismissDelayMs: autoDismissDelayMs
                )
            } else if wasActive {
                scheduleQuotaAutoDismissIfFinished(
                    initial,
                    capturedEpoch: capturedEpoch,
                    capturedQuotaSeq: capturedQuotaSeq,
                    delayMs: autoDismissDelayMs
                )
                store.refresh()
            } else {
                quotaDismissTask?.cancel()
                quotaDismissTask = nil
                dismissedQuotaJobKey = Self.quotaJobIdentity(initial)
            }
        } catch is CancellationError {
            return
        } catch {
            guard !Task.isCancelled,
                  epoch == capturedEpoch,
                  quotaSeq == capturedQuotaSeq,
                  connectionKey == capturedKey,
                  store.connectionKey == capturedKey
            else { return }
            syncedQuotaOnlineKey = capturedKey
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
        let capturedEpoch = epoch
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
            if epoch == capturedEpoch && quotaSeq == capturedQuotaSeq {
                quotaStarting = false
            }
        }
        do {
            let started: QuotaRefreshHeader = try await RustBridge.shared.api("POST", "/quota-refresh", body: .object([:]))
            guard epoch == capturedEpoch,
                  quotaSeq == capturedQuotaSeq,
                  connectionKey == capturedKey,
                  store.connectionKey == capturedKey
            else { return }
            syncedQuotaOnlineKey = capturedKey
            quotaQueryError = ""
            quotaJob = started
            nativeUsage?.applyQuotaBatch(started, accounts: store.accounts, accountById: store.accountById)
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
                    capturedEpoch: capturedEpoch,
                    capturedQuotaSeq: capturedQuotaSeq,
                    capturedKey: capturedKey,
                    store: store,
                    nativeUsage: nativeUsage,
                    retryDelayMs: retryDelayMs,
                    autoDismissDelayMs: autoDismissDelayMs
                )
            } else {
                scheduleQuotaAutoDismissIfFinished(
                    started,
                    capturedEpoch: capturedEpoch,
                    capturedQuotaSeq: capturedQuotaSeq,
                    delayMs: autoDismissDelayMs
                )
                store.refresh()
            }
        } catch {
            guard epoch == capturedEpoch,
                  quotaSeq == capturedQuotaSeq,
                  connectionKey == capturedKey,
                  store.connectionKey == capturedKey
            else { return }
            quotaQueryError = error.localizedDescription
            if isServerQuotaJobActive && store.state.online {
                startQuotaPolling(
                    capturedEpoch: capturedEpoch,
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
        capturedEpoch: UInt64,
        capturedQuotaSeq: UInt64,
        capturedKey: String,
        store: AppStore,
        nativeUsage: NativeUsageReader? = nil,
        retryDelayMs: Int,
        autoDismissDelayMs: Int,
        initialFailures: Int = 0
    ) {
        quotaPollTask?.cancel()
        quotaPollTask = Task { @MainActor [weak self] in
            guard let self else { return }
            defer {
                if self.epoch == capturedEpoch && self.quotaSeq == capturedQuotaSeq {
                    self.quotaPollTask = nil
                    if !store.state.online && self.isServerQuotaJobActive {
                        self.syncedQuotaOnlineKey = nil
                    }
                }
            }
            var failures = initialFailures
            while !Task.isCancelled
                && self.epoch == capturedEpoch
                && self.quotaSeq == capturedQuotaSeq
                && self.connectionKey == capturedKey
                && store.connectionKey == capturedKey
                && store.state.online
                && self.isServerQuotaJobActive
            {
                let baseDelay = max(1, retryDelayMs)
                let delay = failures == 0
                    ? baseDelay
                    : min(10_000, baseDelay * (1 << min(failures, 4)))
                try? await Task.sleep(for: .milliseconds(delay))
                guard !Task.isCancelled,
                      self.epoch == capturedEpoch,
                      self.quotaSeq == capturedQuotaSeq,
                      self.connectionKey == capturedKey,
                      store.connectionKey == capturedKey,
                      store.state.online
                else { return }
                do {
                    let polled: QuotaRefreshHeader = try await RustBridge.shared.api("GET", "/quota-refresh")
                    guard !Task.isCancelled,
                          self.epoch == capturedEpoch,
                          self.quotaSeq == capturedQuotaSeq,
                          self.connectionKey == capturedKey,
                          store.connectionKey == capturedKey
                    else { return }
                    failures = 0
                    self.quotaQueryError = ""
                    self.quotaJob = polled
                    nativeUsage?.applyQuotaBatch(polled, accounts: store.accounts, accountById: store.accountById)
                    if polled.status != "running" && polled.status != "queued" {
                        self.scheduleQuotaAutoDismissIfFinished(
                            polled,
                            capturedEpoch: capturedEpoch,
                            capturedQuotaSeq: capturedQuotaSeq,
                            delayMs: autoDismissDelayMs
                        )
                        store.refresh()
                        return
                    } else {
                        self.dismissedQuotaJobKey = nil
                    }
                } catch is CancellationError {
                    return
                } catch {
                    guard !Task.isCancelled,
                          self.epoch == capturedEpoch,
                          self.quotaSeq == capturedQuotaSeq,
                          self.connectionKey == capturedKey,
                          store.connectionKey == capturedKey
                    else { return }
                    let firstFailure = (failures == 0)
                    failures += 1
                    self.quotaQueryError = error.localizedDescription
                    if firstFailure {
                        store.report(error)
                    }
                }
            }
        }
    }

    public func startBatchConnectionTest(_ targets: [Account], store: AppStore) async {
        bindConnection(store.connectionKey, liveAccountIds: Set(store.accounts.map(\.id)))
        guard store.state.online, !targets.isEmpty, !batchBusy else { return }
        let capturedEpoch = epoch
        let capturedKey = store.connectionKey
        batchBusy = true
        defer {
            if epoch == capturedEpoch && connectionKey == capturedKey {
                batchBusy = false
            }
        }
        let items: [[String: JSONValue]] = targets.map { acc in
            [
                "account_id": .int(Int64(acc.id)),
                "expected_version": .string(acc.operation_versions["test"] ?? acc.version),
            ]
        }
        do {
            let initial = try await store.operations.submitBatch(
                action: "test",
                accounts: items,
                requestId: UUID().uuidString.lowercased()
            )
            guard epoch == capturedEpoch, connectionKey == capturedKey, store.connectionKey == capturedKey else { return }
            connectionBatch = initial
            _ = try await store.operations.followBatch(initial: initial) { [weak self] updated in
                guard let self,
                      self.epoch == capturedEpoch,
                      self.connectionKey == capturedKey,
                      store.connectionKey == capturedKey
                else { return }
                self.connectionBatch = updated
            }
            guard epoch == capturedEpoch, connectionKey == capturedKey, store.connectionKey == capturedKey else { return }
            store.refresh()
        } catch {
            guard epoch == capturedEpoch, connectionKey == capturedKey, store.connectionKey == capturedKey else { return }
            store.report(error)
        }
    }

    public func runBatchRecover(_ targets: [Account], store: AppStore) async {
        bindConnection(store.connectionKey, liveAccountIds: Set(store.accounts.map(\.id)))
        guard store.state.online, !targets.isEmpty, !batchBusy else { return }
        let capturedEpoch = epoch
        let capturedKey = store.connectionKey
        batchBusy = true
        defer {
            if epoch == capturedEpoch && connectionKey == capturedKey {
                batchBusy = false
            }
        }
        let items: [[String: JSONValue]] = targets.map { acc in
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
            guard epoch == capturedEpoch, connectionKey == capturedKey, store.connectionKey == capturedKey else { return }
            let ok = final.items.filter { $0.status == "completed" }.count
            store.refresh()
            store.showToast("已恢复 \(ok)/\(final.items.count) 个账号状态")
        } catch {
            guard epoch == capturedEpoch, connectionKey == capturedKey, store.connectionKey == capturedKey else { return }
            store.report(error)
        }
    }
}

public struct AccountsPageView: View {
    @Bindable public var store: AppStore
    public var viewportWidth: CGFloat?

    @State private var session = AccountsPageSession()
    @State private var sortStore = AccountSortStore()
    @State private var nativeUsage = NativeUsageReader()
    @State private var query: String = ""
    @State private var groupFilter: String = ""
    @State private var platformFilter: String = ""
    @State private var typeFilter: String = ""
    @State private var statusFilter: String = ""
    @State private var nameExpanded: Bool = UserDefaults.standard.bool(forKey: "sub2ops-account-name-expanded")
    @State private var measuredWidth: CGFloat = 1085
    @State private var filterCache = AccountFilterCache()

    public init(store: AppStore, viewportWidth: CGFloat? = nil) {
        self.store = store
        self.viewportWidth = viewportWidth
    }

    private var availableWidth: CGFloat {
        viewportWidth ?? measuredWidth
    }

    private var filteredSortedAccounts: [Account] {
        filterCache.resolve(
            accounts: store.accounts,
            connectionKey: store.connectionKey,
            snapshotRevision: store.state.snapshot_revision ?? 0,
            accountsRevision: store.accountsRevision,
            nativeUsageRevision: nativeUsage.revision,
            query: query,
            group: groupFilter,
            platform: platformFilter,
            status: statusFilter,
            type: typeFilter,
            sortStore: sortStore
        )
    }

    private var cachedFacets: AccountFilterCache.Facets {
        filterCache.resolveFacets(
            accounts: store.accounts,
            connectionKey: store.connectionKey,
            snapshotRevision: store.state.snapshot_revision ?? 0,
            accountsRevision: store.accountsRevision
        )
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
                    busy: session.batchBusy,
                    onBatchTest: { Task { await session.startBatchConnectionTest(selectedAccounts, store: store) } },
                    onBatchRecover: { Task { await session.runBatchRecover(selectedAccounts.filter { $0.recoverable == true }, store: store) } },
                    onBatchCredits: { store.accountModal = .batchCredits(selectedAccounts) },
                    onBatchProxy: { store.accountModal = .batchProxy(selectedAccounts) },
                    onBatchDelete: { store.accountModal = .deleteAccounts(selectedAccounts) },
                    onClear: { session.selectedIds.removeAll() }
                )
            }

            ConnectionBatchBanner(
                batch: session.connectionKey == store.connectionKey ? session.connectionBatch : nil,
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
                onDismiss: { session.connectionBatch = nil }
            )

            QuotaRefreshBarView(
                job: session.connectionKey == store.connectionKey ? session.visibleQuotaJob : nil,
                onDismiss: { session.dismissQuotaBar() }
            )

            accountsTable(rows: visibleAccounts)
                .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
        .background(LinearWidthObserver { if viewportWidth == nil { measuredWidth = $0 } })
        .onChange(of: store.connectionKey) { _, next in
            session.bindConnection(next, liveAccountIds: Set(store.accounts.map(\.id)))
        }
        .onChange(of: store.deletedAccountToken) { _, _ in
            session.selectedIds.subtract(store.lastDeletedAccountIds)
        }
        .onChange(of: "\(query)|\(groupFilter)|\(platformFilter)|\(typeFilter)|\(statusFilter)") { _, _ in
            session.selectedIds.removeAll()
        }
        .task(id: "\(store.connectionKey):\(store.state.snapshot_revision ?? 0):\(store.state.online)") {
            session.bindConnection(store.connectionKey, liveAccountIds: Set(store.accounts.map(\.id)))
            nativeUsage.bindConnection(store.connectionKey)
            nativeUsage.enqueueIfNeeded(
                accounts: store.accounts,
                accountById: store.accountById,
                online: store.state.online
            )
            await session.syncQuotaRefresh(
                online: store.state.online,
                connectionKey: store.connectionKey,
                store: store,
                nativeUsage: nativeUsage
            )
        }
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

    public struct TableColumnMetrics {
        // Mirrors responsive.css `.accounts-table` col widths (border-box, 7px cell padding):
        // select 30, name 128/240, priority 120, status 128, usage 262, error 122, schedule 72, actions auto (≥110).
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
        let pendingCountByAccount = store.operations.pendingCountByAccount
        let metrics = TableColumnMetrics(containerWidth: max(320, availableWidth), nameExpanded: nameExpanded)
        let needsHorizontalScroll = metrics.totalWidth > availableWidth + 0.5
        let online = store.state.online
        let busyScheduleId = store.busyScheduleAccountId
        let lastRowId = rows.last?.id

        let tableContent = VStack(spacing: 0) {
            HStack(spacing: metrics.gap) {
                LinearCheckbox(
                    isChecked: allSelected,
                    accessibilityTitle: "全选当前筛选结果",
                    disabled: rows.isEmpty
                ) {
                    session.bindConnection(store.connectionKey, liveAccountIds: Set(store.accounts.map(\.id)))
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
                            Text(sortStore.option.ascending ? "↑" : "↓")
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
                                checked: isBound && session.selectedIds.contains(account.id),
                                pendingCount: pendingCountByAccount[account.id] ?? 0,
                                online: online,
                                scheduleBusy: busyScheduleId == account.id,
                                nameExpanded: nameExpanded,
                                metrics: metrics,
                                store: store,
                                nativeUsage: nativeUsage
                            ) {
                                session.bindConnection(store.connectionKey, liveAccountIds: Set(store.accounts.map(\.id)))
                                if session.selectedIds.contains(account.id) {
                                    session.selectedIds.remove(account.id)
                                } else {
                                    session.selectedIds.insert(account.id)
                                }
                            }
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

    private var lastConnectionKey: String = ""
    private var lastSnapshotRevision: UInt64 = 0
    private var lastAccountsRevision: UInt64 = .max
    private var lastNativeUsageRevision: UInt64 = .max
    private var lastQuery: String = ""
    private var lastGroup: String = ""
    private var lastPlatform: String = ""
    private var lastStatus: String = ""
    private var lastType: String = ""
    private var lastSortOption: AccountSortOption?
    private var cachedResult: [Account] = []

    private var facetConnectionKey: String = ""
    private var facetSnapshotRevision: UInt64 = 0
    private var facetAccountsRevision: UInt64 = .max
    private var cachedFacets = Facets()

    func resolveFacets(
        accounts: [Account],
        connectionKey: String,
        snapshotRevision: UInt64,
        accountsRevision: UInt64
    ) -> Facets {
        if facetConnectionKey == connectionKey,
           facetSnapshotRevision == snapshotRevision,
           facetAccountsRevision == accountsRevision
        {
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
        facetConnectionKey = connectionKey
        facetSnapshotRevision = snapshotRevision
        facetAccountsRevision = accountsRevision
        cachedFacets = resolved
        return resolved
    }

    func resolve(
        accounts: [Account],
        connectionKey: String,
        snapshotRevision: UInt64,
        accountsRevision: UInt64,
        nativeUsageRevision: UInt64,
        query: String,
        group: String,
        platform: String,
        status: String,
        type: String,
        sortStore: AccountSortStore
    ) -> [Account] {
        let opt = sortStore.option
        if lastConnectionKey == connectionKey,
           lastSnapshotRevision == snapshotRevision,
           lastAccountsRevision == accountsRevision,
           lastNativeUsageRevision == nativeUsageRevision,
           lastSortOption == opt,
           lastQuery == query,
           lastGroup == group,
           lastPlatform == platform,
           lastStatus == status,
           lastType == type
        {
            return cachedResult
        }
        let filtered = AccountFilterSort.filter(
            accounts,
            query: query,
            group: group,
            platform: platform,
            status: status,
            type: type
        )
        let sorted = sortStore.sort(filtered)
        lastConnectionKey = connectionKey
        lastSnapshotRevision = snapshotRevision
        lastAccountsRevision = accountsRevision
        lastNativeUsageRevision = nativeUsageRevision
        lastQuery = query
        lastGroup = group
        lastPlatform = platform
        lastStatus = status
        lastType = type
        lastSortOption = opt
        cachedResult = sorted
        return sorted
    }
}

private struct AccountTableRowView: View {
    let account: Account
    let checked: Bool
    let pendingCount: Int
    let online: Bool
    let scheduleBusy: Bool
    let nameExpanded: Bool
    let metrics: AccountsPageView.TableColumnMetrics
    let store: AppStore
    let nativeUsage: NativeUsageReader
    let onToggleSelected: () -> Void

    @State private var isHovered: Bool = false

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
                if pendingCount > 0 {
                    Button {
                        store.operations.isOpen = true
                    } label: {
                        Text("\(pendingCount) 项任务进行中")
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
                isOn: account.schedulable,
                disabled: !online || scheduleBusy,
                label: "\(account.name) 允许调度"
            ) {
                Task { await store.toggleSchedulable(account) }
            }
            .frame(width: metrics.scheduleW, alignment: .center)

            AccountActionsView(
                account: account,
                totalWidth: metrics.actionsW,
                disabled: !online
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
                        Text(verbatim: account.last_error_code?.isEmpty == false ? account.last_error_code! : "HTTP \(account.last_error_status ?? 500)")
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

            if let okAt = account.last_success_at, !okAt.isEmpty {
                let recoveredAfterErr = account.isSuccessAfterError
                VStack(alignment: .leading, spacing: 2) {
                    Text("最后成功")
                        .font(DS.fontResetTime)
                        .foregroundStyle(recoveredAfterErr ? DS.good : DS.muted)
                    Text(BeijingTime.fullTime(okAt))
                        .font(DS.fontResetTime)
                        .monospacedDigit()
                        .foregroundStyle(recoveredAfterErr ? DS.good : DS.muted)
                }
                .padding(.top, 2)
                .help(recoveredAfterErr ? "最近报错后已有成功调用" : "最后成功调用时间")
            }
        }
    }
}
