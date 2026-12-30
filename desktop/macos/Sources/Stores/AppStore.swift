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

    public private(set) var state = ViewStateHeader(ViewState())
    public private(set) var snapshotRevision: UInt64 = 0
    public private(set) var hasSnapshot: Bool = false
    /// What the collections below were last derived from; views read those instead.
    @ObservationIgnored private var snapshot: Snapshot?
    /// Why the state could not be brought up to date; empty while it is current.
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
    public var busyRecoverAccountIds: Set<Int> = []
    /// Whether a 立即刷新 is still waiting for its snapshot; both buttons show it.
    public private(set) var refreshingNow: Bool = false
    @ObservationIgnored private var refreshNowGeneration: UInt64 = 0
    private var scheduleChanges: [Int: ScheduleChange] = [:]
    @ObservationIgnored private var scheduleToken: UInt64 = 0
    /// The last change asked for per account; how an earlier one ended is no news any more.
    @ObservationIgnored private var latestScheduleToken: [Int: UInt64] = [:]
    /// How long a finished schedule write waits for the snapshot to catch up.
    @ObservationIgnored var scheduleSettleLimit: Duration = .seconds(10)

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
    public let records = RecordsPageSession()
    public let eventFeeds = EventFeeds()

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
        syncDerivedCollections()
    }

    public var connectionKey: String {
        state.connectionKey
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
    public private(set) var recoveries: [Recovery] = []

    private var lastOpsStateSeq: UInt64 = 0
    private static let bridgeLogger = Logger(subsystem: DS.logSubsystem, category: "bridge")

    private func syncDerivedCollections() {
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
        let nextRecoveries = snapshot?.recoveries ?? []
        if recoveries != nextRecoveries {
            recoveries = nextRecoveries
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
                    self.settleScheduleChanges()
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
        let header = ViewStateHeader(next)
        let revision = next.snapshot_revision ?? 0
        if oldKey != header.connectionKey && !removedAccountIds.isEmpty {
            removedAccountIds = []
        }
        let sameSnapshotContent = oldKey == header.connectionKey
            && snapshot != nil
            && next.snapshot != nil
            && snapshotRevision != 0
            && snapshotRevision == revision

        if state != header {
            state = header
        }
        let observed = next.snapshot?.observed_at ?? ""
        if observedClock.raw != observed {
            observedClock.raw = observed
        }
        if !sameSnapshotContent {
            snapshot = next.snapshot
            if hasSnapshot != (snapshot != nil) {
                hasSnapshot = snapshot != nil
            }
            if snapshotRevision != revision {
                snapshotRevision = revision
            }
            syncDerivedCollections()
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
        settleScheduleChanges()
        operations.startPollingIfNeeded(online: state.online, active: state.foreground != false)
    }

    private func resetConnectionScopedState() {
        records.connectionChanged()
        eventFeeds.bind(connectionKey: connectionKey)
        closeDetail()
        closeRecordDetail()
        selectedDetectionLog = nil
        windowModalToken &+= 1
        windowModalView = nil
        windowModalOnBackdrop = nil
        accountModal = nil
        connectionModal = nil
        switcherAnchor = nil
        scheduleChanges.removeAll()
        latestScheduleToken.removeAll()
        busyRecoverAccountIds.removeAll()
        refreshNowGeneration &+= 1
        refreshingNow = false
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

    /// 立即刷新 in the main window and the quick panel: one shared read, busy until the host has its
    /// result. Refreshes after a write keep using `refresh()`, which waits for nothing.
    public func refreshNow() async {
        guard !refreshingNow else { return }
        refreshNowGeneration &+= 1
        let generation = refreshNowGeneration
        refreshingNow = true
        var failure: Error?
        do {
            try await RustBridge.shared.commandVoid("refresh", args: .object(["wait": .bool(true)]))
        } catch {
            failure = error
        }
        guard refreshNowGeneration == generation else { return }
        refreshingNow = false
        if let failure {
            report(failure)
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

    // MARK: Schedule switches

    /// A switch whose outcome the snapshot does not show yet.
    private struct ScheduleChange {
        let token: UInt64
        /// Shown in place of the snapshot value; nil once the write failed.
        var target: Bool?
        /// Server time of the finished write: a snapshot from then on has the last word, even when
        /// someone else has switched the account back.
        var writtenAt: Date?
        /// The reading shown when the write failed: only a later one carries what a retry needs.
        var failedReading: String?
        /// The version the server refused; a reading that still has it is no use to a retry either.
        var refusedVersion: String?
    }

    public var busyScheduleAccountIds: Set<Int> {
        Set(scheduleChanges.keys)
    }

    public func isScheduleBusy(_ accountId: Int) -> Bool {
        scheduleChanges[accountId] != nil
    }

    /// What a schedule switch shows: the value being written, otherwise the one in the snapshot.
    public func shownSchedulable(_ account: Account) -> Bool {
        scheduleChanges[account.id]?.target ?? account.schedulable
    }

    /// Releases the switches the current snapshot answers.
    private func settleScheduleChanges() {
        guard !scheduleChanges.isEmpty else { return }
        let observedAt = BeijingTime.parseISO(observedClock.raw)
        for (id, change) in scheduleChanges {
            let settled: Bool
            if let target = change.target {
                let newer = observedAt.flatMap { at in change.writtenAt.map { at >= $0 } } ?? false
                settled = newer || accountById[id]?.schedulable == target
            } else {
                settled = observedClock.raw != change.failedReading
                    && (change.refusedVersion == nil
                        || accountById[id]?.operation_versions["schedulable"] != change.refusedVersion)
            }
            if settled {
                scheduleChanges[id] = nil
            }
        }
    }

    /// Records how a write ended and keeps its switch busy until a snapshot settles it or the limit passes.
    private func endScheduleWrite(_ id: Int, token: UInt64, _ update: (inout ScheduleChange) -> Void) {
        guard var change = scheduleChanges[id], change.token == token else { return }
        update(&change)
        scheduleChanges[id] = change
        settleScheduleChanges()
        guard scheduleChanges[id]?.token == token else { return }
        let limit = scheduleSettleLimit
        Task { @MainActor [weak self] in
            try? await Task.sleep(for: limit)
            guard let self, self.scheduleChanges[id]?.token == token else { return }
            self.scheduleChanges[id] = nil
        }
    }

    public func toggleSchedulable(_ account: Account) async {
        guard state.online, scheduleChanges[account.id] == nil else { return }
        let capturedEpoch = operations.epoch
        let target = !account.schedulable
        scheduleToken &+= 1
        let token = scheduleToken
        scheduleChanges[account.id] = ScheduleChange(token: token, target: target)
        latestScheduleToken[account.id] = token
        var writtenAt: String?
        do {
            let result = try await operations.accountOperation(
                account: account,
                action: "schedulable",
                payload: ["schedulable": .bool(target)],
                onUpdate: { writtenAt = $0.completed_at ?? $0.updated_at }
            )
            if result?.verified != true {
                throw RustBridgeError("调度写入未确认，请刷新查看实际状态")
            }
            guard operations.epoch == capturedEpoch, latestScheduleToken[account.id] == token else { return }
            endScheduleWrite(account.id, token: token) { $0.writtenAt = BeijingTime.parseISO(writtenAt) }
            showToast("\(account.name)：\(target ? "已打开" : "已关闭")调度")
        } catch {
            guard operations.epoch == capturedEpoch, latestScheduleToken[account.id] == token else { return }
            endScheduleWrite(account.id, token: token) {
                $0.target = nil
                $0.failedReading = observedClock.raw
                if (error as? RustBridgeError)?.failure.status == 409 {
                    $0.refusedVersion = account.operation_versions["schedulable"]
                }
            }
            report(error)
            refresh()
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
