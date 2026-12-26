import Foundation
import OSLog
import Observation
import SwiftUI

public enum AppPage: String, CaseIterable, Sendable, Identifiable {
    case accounts
    case groups
    case priorities
    case records
    case events
    case features
    case settlement
    case settings

    public var id: String { rawValue }

    /// Pages offered in the sidebar. The settlement center only exists on servers that embed it.
    public static func visible(settlement: Bool) -> [AppPage] {
        allCases.filter { $0 != .settlement || settlement }
    }

    public var label: String {
        switch self {
        case .accounts: return "账号"
        case .groups: return "分组"
        case .priorities: return "优先级"
        case .records: return "记录"
        case .events: return "事件"
        case .features: return "功能"
        case .settlement: return "结算"
        case .settings: return "设置"
        }
    }

    public var symbolName: String {
        switch self {
        case .accounts: return "person.2"
        case .groups: return "square.3.layers.3d"
        case .priorities: return "list.number"
        case .records: return "list.bullet.rectangle"
        case .events: return "bell"
        case .features: return "slider.horizontal.3"
        case .settlement: return "yensign.circle"
        case .settings: return "gearshape"
        }
    }
}

public enum SwitcherAnchor: String, Sendable {
    case topbar
    case quick
}

public enum QuickTab: String, Sendable {
    case groups
    case errors
}

public struct ConnectionModalTarget: Identifiable, Sendable, Equatable {
    public let id = UUID()
    public var baseUrl: String
    public var name: String
    public var requireKey: Bool

    public init(baseUrl: String, name: String, requireKey: Bool = false) {
        self.baseUrl = baseUrl
        self.name = name
        self.requireKey = requireKey
    }
}

@MainActor
@Observable
public final class ObservedClock {
    public var raw: String = ""
    public init() {}
}

public struct ObservedHeaderLabel: View {
    public var clock: ObservedClock
    public var spacing: CGFloat

    public init(clock: ObservedClock, spacing: CGFloat = 5) {
        self.clock = clock
        self.spacing = spacing
    }

    public var body: some View {
        if !clock.raw.isEmpty {
            HStack(spacing: spacing) {
                Image(systemName: "clock")
                    .font(DS.iconFont(11))
                Text("更新于 \(BeijingTime.fullTime(clock.raw))")
                    .font(DS.fontPriorityMeta)
                    .monospacedDigit()
            }
            .foregroundStyle(DS.muted)
        }
    }
}

public struct QuickObservedFooterText: View {
    public var clock: ObservedClock
    public init(clock: ObservedClock) { self.clock = clock }

    public var body: some View {
        Text(BeijingTime.fullTime(clock.raw.isEmpty ? nil : clock.raw))
            .font(DS.fontPriorityMeta)
            .monospacedDigit()
            .foregroundStyle(DS.muted)
    }
}

public struct OfflineObservedBannerText: View {
    public let baseMessage: String
    public let hasSnapshot: Bool
    public var clock: ObservedClock

    public init(baseMessage: String, hasSnapshot: Bool, clock: ObservedClock) {
        self.baseMessage = baseMessage
        self.hasSnapshot = hasSnapshot
        self.clock = clock
    }

    public var body: some View {
        if hasSnapshot {
            Text("\(baseMessage) · 上次更新 \(BeijingTime.fullTime(clock.raw))")
                .font(DS.fontPriorityMeta)
                .monospacedDigit()
        } else {
            Text(baseMessage)
                .font(DS.fontPriorityMeta)
        }
    }
}

@MainActor
@Observable
public final class AppStore {
    public let observedClock = ObservedClock()

    public private(set) var state: ViewState = ViewState()
    /// Why `state` could not be brought up to date; empty while it is current.
    public private(set) var stateError: String = ""
    public private(set) var stateResyncing: Bool = false
    public var ready: Bool = false
    public var page: AppPage = .accounts {
        didSet {
            if oldValue != page {
                switcherAnchor = nil
                closeDetail()
                closeRecordDetail()
                selectedDetectionLog = nil
                windowModalView = nil
                windowModalOnBackdrop = nil
            }
        }
    }
    public var quickTab: QuickTab = .groups
    public var trayTooltip: String = "Sub2Ops"
    public var toast: String = ""
    public var switchingUrl: String?
    public var connectionModal: ConnectionModalTarget?
    public var switcherAnchor: SwitcherAnchor?
    public var busyScheduleAccountIds: Set<Int> = []
    public var busyRecoverAccountIds: Set<Int> = []

    public var groupChangesCount: Int = 0
    public var groupSavingBusy: Bool = false
    public var priorityChangesCount: Int = 0
    public var pendingDiscardContinuation: CheckedContinuation<Bool, Never>?

    public var detailError: OpsError?
    public var detailBusy: Bool = false
    private var detailGeneration: UInt64 = 0
    public var accountModal: AccountModalDestination?

    // Window-level Record Detail Drawer & Secondary Modals
    public var selectedRecordId: Int?
    public var detailRecord: UsageRecord?
    public var recordDetailLoading: Bool = false
    public var recordDetailError: String = ""
    private var recordDetailGeneration: UInt64 = 0
    public var selectedDetectionLog: DetectionLog?
    public var windowModalView: AnyView?
    public var windowModalOnBackdrop: (@MainActor () -> Void)?
    public private(set) var windowModalToken: UInt64 = 0

    public var config: [String: JSONValue]?
    /// Why the last `/config` read failed; empty once one succeeds.
    public private(set) var configError: String = ""
    public var configLoading: Bool { configLoadingKey != nil }
    private var configGeneration: UInt64 = 0
    private var configLoadingKey: String?
    public private(set) var deletedAccountToken: UInt64 = 0
    public private(set) var lastDeletedAccountIds: Set<Int> = []
    /// Deleted accounts kept out of `accounts` until a snapshot no longer lists them.
    public private(set) var removedAccountIds: Set<Int> = []
    public let operations = OperationStore()

    @ObservationIgnored nonisolated(unsafe) private var bridgeHandlerToken: UInt64 = 0
    @ObservationIgnored nonisolated(unsafe) private var initialStateTask: Task<Void, Never>?
    @ObservationIgnored nonisolated(unsafe) private var resyncTask: Task<Void, Never>?
    @ObservationIgnored private var failedResync: ViewState.SnapshotCacheMiss?
    @ObservationIgnored nonisolated(unsafe) private var toastClearTask: Task<Void, Never>?
    public var onReopenMainWindow: (@MainActor () -> Void)?
    public var onShowQuickPanel: (@MainActor () -> Void)?
    public var onHideQuickPanel: (@MainActor () -> Void)?

    deinit {
        initialStateTask?.cancel()
        resyncTask?.cancel()
        toastClearTask?.cancel()
        if bridgeHandlerToken != 0 {
            RustBridge.shared.clearEventHandler(token: bridgeHandlerToken)
        }
    }

    public init() {
        operations.onError = { [weak self] error in
            self?.report(error)
        }
    }

    public func notifyDeletedAccounts(_ ids: Set<Int>) {
        guard !ids.isEmpty else { return }
        lastDeletedAccountIds = ids
        deletedAccountToken &+= 1
        guard !ids.isSubset(of: removedAccountIds) else { return }
        removedAccountIds.formUnion(ids)
        syncDerivedCollections(from: state.snapshot)
    }

    public var connectionKey: String {
        "\(state.preferences.base_url):\(state.connected):\(state.connection_revision ?? 0)"
    }

    public var savedConnections: [SavedConnection] {
        normalizedSavedConnections(state.preferences)
    }

    public var activeUrl: String {
        state.preferences.base_url
            .trimmingCharacters(in: .whitespacesAndNewlines)
            .trimmingTrailingSlashes()
    }

    public var activeConnection: SavedConnection? {
        savedConnections.first(where: { $0.base_url == activeUrl })
            ?? (activeUrl.isEmpty ? nil : SavedConnection(name: defaultConnectionName(activeUrl), base_url: activeUrl))
    }

    public private(set) var accounts: [Account] = []
    public private(set) var accountsRevision: UInt64 = 0
    public private(set) var accountById: [Int: Account] = [:]
    public private(set) var groups: [Group] = []
    public private(set) var activeGroups: [Group] = []
    public private(set) var errors: [OpsError] = []

    private var lastOpsStateSeq: UInt64 = 0
    private static let bridgeLogger = Logger(subsystem: DS.logSubsystem, category: "bridge")

    private func syncDerivedCollections(from snapshot: Snapshot?) {
        let nextObserved = snapshot?.observed_at ?? ""
        if observedClock.raw != nextObserved {
            observedClock.raw = nextObserved
        }
        var nextAccounts = snapshot?.accounts ?? []
        if !removedAccountIds.isEmpty {
            let listed = Set(nextAccounts.map(\.id))
            let stillListed = removedAccountIds.intersection(listed)
            if stillListed != removedAccountIds {
                removedAccountIds = stillListed
            }
            if !stillListed.isEmpty {
                nextAccounts.removeAll { stillListed.contains($0.id) }
            }
        }
        let accountsChanged = accounts != nextAccounts
        if accountsChanged {
            accounts = nextAccounts
            accountsRevision &+= 1
            accountById = Dictionary(nextAccounts.map { ($0.id, $0) }, uniquingKeysWith: { _, last in last })
        } else if accountById.count != nextAccounts.count {
            accountById = Dictionary(nextAccounts.map { ($0.id, $0) }, uniquingKeysWith: { _, last in last })
        }
        let nextGroups = snapshot?.groups ?? []
        let groupsChanged = groups != nextGroups
        if groupsChanged {
            groups = nextGroups
        }
        if accountsChanged || groupsChanged || (activeGroups.isEmpty && !nextGroups.isEmpty) {
            let computed = computeCurrentGroups(nextGroups, accounts: nextAccounts, accountById: accountById)
            if activeGroups != computed {
                activeGroups = computed
            }
        }
        let nextErrors = (snapshot?.errors ?? []).sorted { ($0.id ?? 0) > ($1.id ?? 0) }
        if errors != nextErrors {
            errors = nextErrors
        }
    }

    public func bindBridge() {
        bridgeHandlerToken = RustBridge.shared.setEventHandler { [weak self] event in
            guard let self else { return }
            switch event {
            case .opsState(let seq, let next):
                guard seq > self.lastOpsStateSeq else { return }
                self.lastOpsStateSeq = seq
                self.applyViewState(next)
            case .opsStateDecodeError(let description):
                Self.bridgeLogger.error("Failed to decode ops-state event: \(description, privacy: .public)")
                self.stateError = "云端数据解析失败"
            case .opsStateResync(let miss):
                if miss != self.failedResync {
                    self.resyncState(after: miss)
                }
            case .updateResult(let message):
                self.showToast(message)
            case .trayTooltip(let tip):
                self.trayTooltip = tip
            case .reopen:
                self.onReopenMainWindow?()
            case .observedAt(let stamp):
                if self.observedClock.raw != stamp {
                    self.observedClock.raw = stamp
                }
            }
        }
        initialStateTask?.cancel()
        initialStateTask = Task { @MainActor [weak self] in
            guard let self else { return }
            do {
                let initial: ViewState = try await RustBridge.shared.command("get_state")
                guard !Task.isCancelled else { return }
                if self.lastOpsStateSeq == 0 {
                    self.applyViewState(initial)
                }
                self.ready = true
            } catch {
                guard !Task.isCancelled else { return }
                self.ready = true
                self.report(error)
            }
        }
    }

    /// Reads the full state again after an event could not be applied. One read runs at a time, and
    /// a snapshot whose read already failed is not asked for again until a state has been applied.
    public func resyncState(after miss: ViewState.SnapshotCacheMiss? = nil) {
        guard !stateResyncing else { return }
        stateResyncing = true
        let startSeq = lastOpsStateSeq
        resyncTask = Task { @MainActor [weak self] in
            let result: Result<ViewState, Error>
            do {
                result = .success(try await RustBridge.shared.command("get_state"))
            } catch {
                result = .failure(error)
            }
            guard let self, !Task.isCancelled else { return }
            self.stateResyncing = false
            switch result {
            case .success(let fresh):
                // An event applied in the meantime is newer than this reply.
                if self.lastOpsStateSeq == startSeq {
                    self.applyViewState(fresh)
                }
            case .failure(let error):
                // A state applied in the meantime already replaced what this read was for.
                guard self.lastOpsStateSeq == startSeq else { return }
                if let miss {
                    self.failedResync = miss
                }
                self.stateError = error.localizedDescription
            }
        }
    }

    public func stop() {
        initialStateTask?.cancel()
        initialStateTask = nil
        resyncTask?.cancel()
        resyncTask = nil
        stateResyncing = false
        operations.stop()
        toastClearTask?.cancel()
        toastClearTask = nil
        if bridgeHandlerToken != 0 {
            let token = bridgeHandlerToken
            bridgeHandlerToken = 0
            RustBridge.shared.clearEventHandler(token: token)
        }
    }

    public func applyViewState(_ next: ViewState) {
        failedResync = nil
        if !stateError.isEmpty {
            stateError = ""
        }
        let oldKey = connectionKey
        let nextKey = "\(next.preferences.base_url):\(next.connected):\(next.connection_revision ?? 0)"
        if oldKey != nextKey && !removedAccountIds.isEmpty {
            removedAccountIds = []
        }
        let sameSnapshotContent = oldKey == nextKey
            && state.snapshot != nil
            && next.snapshot != nil
            && (state.snapshot_revision ?? 0) != 0
            && state.snapshot_revision == next.snapshot_revision

        if sameSnapshotContent, let preserved = state.snapshot {
            let latestObserved = next.snapshot?.observed_at ?? preserved.observed_at
            if observedClock.raw != latestObserved {
                observedClock.raw = latestObserved
            }
            let headerChanged = state.connected != next.connected
                || state.online != next.online
                || state.initializing != next.initializing
                || state.foreground != next.foreground
                || state.error != next.error
                || state.preferences != next.preferences
                || state.connection_revision != next.connection_revision
                || state.snapshot_revision != next.snapshot_revision
                || state.key_quota_fast_read != next.key_quota_fast_read
                || state.operation_long_poll != next.operation_long_poll
                || state.settlement != next.settlement
            if headerChanged {
                var merged = next
                merged.snapshot = preserved
                state = merged
            }
        } else {
            state = next
            syncDerivedCollections(from: next.snapshot)
        }

        if page == .settlement && !state.settlement {
            page = .accounts
        }

        let newKey = connectionKey
        operations.bindConnection(newKey)
        operations.operationLongPoll = state.connected && state.online ? state.operation_long_poll : false
        ModelDirectoryStore.shared.bindConnection(newKey)
        // Usage versions do not name the instance, so cached readings must not survive a connection switch.
        NativeUsageReader.shared.bindConnection(newKey)
        if oldKey != newKey {
            resetConnectionScopedState()
        }
        operations.startPollingIfNeeded(online: state.online, active: state.foreground != false)
    }

    private func resetConnectionScopedState() {
        closeDetail()
        closeRecordDetail()
        selectedDetectionLog = nil
        windowModalToken &+= 1
        windowModalView = nil
        windowModalOnBackdrop = nil
        accountModal = nil
        connectionModal = nil
        switcherAnchor = nil
        busyScheduleAccountIds.removeAll()
        busyRecoverAccountIds.removeAll()
        config = nil
        configError = ""
        configGeneration &+= 1
        configLoadingKey = nil
        groupChangesCount = 0
        groupSavingBusy = false
        priorityChangesCount = 0
        if let pending = pendingDiscardContinuation {
            pendingDiscardContinuation = nil
            pending.resume(returning: false)
        }
    }

    public func recoverAccount(_ acc: Account) async {
        guard state.online, !busyRecoverAccountIds.contains(acc.id) else { return }
        let capturedEpoch = operations.epoch
        busyRecoverAccountIds.insert(acc.id)
        defer {
            if operations.epoch == capturedEpoch {
                busyRecoverAccountIds.remove(acc.id)
            }
        }
        do {
            let res = try await operations.accountOperation(account: acc, action: "recover", payload: [:])
            if operations.epoch == capturedEpoch {
                let verified = res?.verified == true
                showToast(verified ? "\(acc.name)：状态已恢复" : "恢复状态未确认，请刷新")
            }
        } catch {
            if operations.epoch == capturedEpoch {
                report(error)
                refresh()
            }
        }
    }

    public func openRecordDetail(id: Int, seed: UsageRecord? = nil) {
        recordDetailGeneration &+= 1
        let gen = recordDetailGeneration
        selectedRecordId = id
        recordDetailLoading = true
        recordDetailError = ""
        detailRecord = seed
        Task { @MainActor [weak self] in
            guard let self else { return }
            do {
                let row: UsageRecord = try await RustBridge.shared.api("GET", "/usage-records/\(id)")
                if self.recordDetailGeneration == gen {
                    self.detailRecord = row
                }
            } catch {
                if self.recordDetailGeneration == gen {
                    self.recordDetailError = error.localizedDescription
                }
            }
            if self.recordDetailGeneration == gen {
                self.recordDetailLoading = false
            }
        }
    }

    public func closeRecordDetail() {
        recordDetailGeneration &+= 1
        selectedRecordId = nil
        detailRecord = nil
        recordDetailLoading = false
        recordDetailError = ""
    }

    @discardableResult
    public func presentWindowModal<Content: View>(onBackdrop: (@MainActor () -> Void)? = nil, @ViewBuilder content: () -> Content) -> UInt64 {
        windowModalToken &+= 1
        windowModalOnBackdrop = onBackdrop
        windowModalView = AnyView(content())
        return windowModalToken
    }

    public func dismissWindowModal(matching token: UInt64? = nil) {
        if let token, windowModalToken != token {
            return
        }
        windowModalToken &+= 1
        windowModalView = nil
        windowModalOnBackdrop = nil
    }

    public func triggerAccountAction(_ action: AccountDialogAction) {
        switch action {
        case .modelTest(let acc):
            accountModal = .modelTest(acc)
        case .toggleDegradation(let acc):
            Task { await DegradationMarkActions.toggle(account: acc, store: self) }
        case .modelDetection(let acc):
            accountModal = .modelDetection(acc)
        case .connectionTest(let acc):
            accountModal = .testConnection(acc)
        case .keepalive(let acc):
            accountModal = .keepalive(acc)
        case .reauthorize(let acc):
            accountModal = .reauthorize(acc)
        case .recoverState(let acc):
            Task { await recoverAccount(acc) }
        case .applyTemplate(let acc):
            accountModal = .templates(acc)
        case .settingsWhitelist(let acc):
            accountModal = .accountSettings(acc, .whitelist)
        case .settingsMapping(let acc):
            accountModal = .accountSettings(acc, .mapping)
        case .settingsProxy(let acc):
            accountModal = .accountSettings(acc, .proxy)
        case .deleteAccount(let acc):
            accountModal = .deleteAccounts([acc])
        }
    }

    public func showToast(_ message: String) {
        toast = message
        toastClearTask?.cancel()
        guard !message.isEmpty else { return }
        toastClearTask = Task { @MainActor [weak self] in
            try? await Task.sleep(for: .seconds(6))
            guard !Task.isCancelled else { return }
            self?.toast = ""
        }
    }

    public func report(_ error: Error) {
        guard (error as? RustBridgeError)?.ignored != true else { return }
        showToast(error.localizedDescription)
    }

    public func refresh() {
        Task {
            do {
                try await RustBridge.shared.commandVoid("refresh")
            } catch {
                report(error)
            }
        }
    }

    /// Reads `/config` for the current connection. The Features and Settings pages call this when
    /// they appear, when the connection changes and when it comes back online; nothing retries it.
    public func reloadConfig(force: Bool = false) async {
        guard state.online else { return }
        let key = connectionKey
        if !force, configLoadingKey == key {
            return
        }
        configGeneration &+= 1
        let gen = configGeneration
        configLoadingKey = key
        configError = ""
        defer {
            if configGeneration == gen {
                configLoadingKey = nil
            }
        }
        do {
            let loaded: [String: JSONValue] = try await RustBridge.shared.api("GET", "/config")
            if connectionKey == key && configGeneration == gen {
                config = loaded
            }
        } catch {
            guard connectionKey == key, configGeneration == gen, (error as? RustBridgeError)?.ignored != true else { return }
            configError = error.localizedDescription
            // With nothing loaded the pages show `configError` in place of the form.
            if config != nil {
                report(error)
            }
        }
    }

    public func beforeConnectionChange() async -> Bool {
        if groupSavingBusy {
            showToast("分组正在保存，请等待结果")
            return false
        }
        if groupChangesCount == 0 && priorityChangesCount == 0 {
            return true
        }
        return await withCheckedContinuation { continuation in
            if let existing = pendingDiscardContinuation {
                existing.resume(returning: false)
            }
            pendingDiscardContinuation = continuation
        }
    }

    public func resolveDiscardPrompt(proceed: Bool) {
        guard let pending = pendingDiscardContinuation else { return }
        pendingDiscardContinuation = nil
        pending.resume(returning: proceed)
    }

    public func switchConnection(_ item: SavedConnection) async {
        let targetUrl = item.base_url
            .trimmingCharacters(in: .whitespacesAndNewlines)
            .trimmingTrailingSlashes()
        guard !targetUrl.isEmpty, switchingUrl == nil else { return }
        switcherAnchor = nil
        if state.connected && targetUrl == activeUrl { return }
        guard await beforeConnectionChange() else { return }
        switchingUrl = targetUrl
        defer { switchingUrl = nil }
        do {
            try await RustBridge.shared.commandVoid(
                "connect",
                args: .object([
                    "baseUrl": .string(targetUrl),
                    "apiKey": .string(""),
                    "name": .string(item.name),
                ])
            )
            showToast("已切换到 \(item.name)")
        } catch {
            report(error)
            if (error as? RustBridgeError)?.needsCredentials == true {
                connectionModal = ConnectionModalTarget(baseUrl: targetUrl, name: item.name, requireKey: true)
            }
        }
    }

    public func updatePreferences(
        pinned: Bool? = nil,
        launchAtLogin: Bool? = nil,
        recordColumns: [String]? = nil,
        modelTestConcurrency: Int? = nil,
        modelTestPreferences: [String: ModelTestPreference]? = nil
    ) async {
        var args: [String: JSONValue] = [:]
        if let pinned {
            args["pinned"] = .bool(pinned)
        }
        if let launchAtLogin {
            args["launchAtLogin"] = .bool(launchAtLogin)
        }
        if let cols = recordColumns {
            args["recordColumns"] = .array(cols.map(JSONValue.string))
        }
        if let conc = modelTestConcurrency {
            args["modelTestConcurrency"] = .int(Int64(conc))
        }
        if let prefsMap = modelTestPreferences {
            args["modelTestPreferences"] = .object(
                prefsMap.mapValues { pref in
                    // The bridge still requires an engine by name, and there is only this one.
                    .object([
                        "engine": .string("lm_detector"),
                        "sample_count": .int(Int64(pref.sample_count)),
                    ])
                }
            )
        }
        do {
            try await RustBridge.shared.commandVoid("preferences", args: .object(args))
        } catch {
            report(error)
        }
    }

    public func toggleSchedulable(_ account: Account) async {
        guard state.online, !busyScheduleAccountIds.contains(account.id) else { return }
        let capturedEpoch = operations.epoch
        busyScheduleAccountIds.insert(account.id)
        defer {
            if operations.epoch == capturedEpoch {
                busyScheduleAccountIds.remove(account.id)
            }
        }
        do {
            let result = try await operations.accountOperation(
                account: account,
                action: "schedulable",
                payload: ["schedulable": .bool(!account.schedulable)]
            )
            if result?.verified != true {
                throw RustBridgeError("调度写入未确认，请刷新查看实际状态")
            }
            if operations.epoch == capturedEpoch {
                showToast("\(account.name)：\(account.schedulable ? "已关闭" : "已打开")调度")
            }
        } catch {
            if operations.epoch == capturedEpoch {
                report(error)
                refresh()
            }
        }
    }

    public func openErrorDetail(id: Int, category: String? = nil) {
        detailGeneration &+= 1
        let gen = detailGeneration
        detailBusy = true
        Task { @MainActor [weak self] in
            guard let self else { return }
            let suffix = category.map { "?category=\($0)" } ?? ""
            do {
                let value: OpsError = try await RustBridge.shared.api("GET", "/errors/\(id)\(suffix)")
                if self.detailGeneration == gen {
                    self.detailError = value
                }
            } catch {
                if self.detailGeneration == gen {
                    self.report(error)
                }
            }
            if self.detailGeneration == gen {
                self.detailBusy = false
            }
        }
    }

    public func closeDetail() {
        detailGeneration &+= 1
        detailError = nil
        detailBusy = false
    }

    public func checkUpdatesAndNotify() async {
        do {
            let msg: String = try await RustBridge.shared.command("check_updates")
            showToast(msg)
        } catch {
            report(error)
        }
    }
}
