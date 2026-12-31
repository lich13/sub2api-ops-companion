import Foundation
import Observation

public typealias KeyQuotaGlobalConfig = GlobalQuotaReply
public typealias AccountKeyQuotaSettings = AccountQuotaReply

@MainActor
@Observable
public final class AccountUsageSlot {
    public var cachedIdentity: String = ""
    public var overrideSummary: UsageSummary?
    public var isLoading: Bool = false
    public fileprivate(set) var manualRuns: Int = 0
    public var errorIdentity: String = ""
    public var errorMessage: String?
    @ObservationIgnored fileprivate var lastIdentity: String = ""
    @ObservationIgnored fileprivate var requestSeq: UInt64 = 0
    @ObservationIgnored fileprivate var account: Account?
    // The last read of a non-API-Key account and the snapshot usage it was for. A snapshot that shows
    // anything else is still to be read, and stays so until the throttle allows it.
    @ObservationIgnored fileprivate var readIdentity: String = ""
    @ObservationIgnored fileprivate var readUsage: UsageSummary?
    @ObservationIgnored fileprivate var readAt: Double = 0
    // When to ask again after the network broke off a read; holds for any account type.
    @ObservationIgnored fileprivate var retryIdentity: String = ""
    @ObservationIgnored fileprivate var retryAt: Double = 0
    // Last automatic Key quota read, used when the quota carries no `checked_at`.
    @ObservationIgnored fileprivate var keyQuotaReadIdentity: String = ""
    @ObservationIgnored fileprivate var keyQuotaReadAt: Double = 0

    public init() {}

    public var manualBusy: Bool { manualRuns > 0 }

    fileprivate func reset() {
        cachedIdentity = ""
        overrideSummary = nil
        isLoading = false
        manualRuns = 0
        errorIdentity = ""
        errorMessage = nil
        lastIdentity = ""
        requestSeq &+= 1
        readIdentity = ""
        readUsage = nil
        readAt = 0
        retryIdentity = ""
        retryAt = 0
        keyQuotaReadIdentity = ""
        keyQuotaReadAt = 0
    }
}

/// `/config/key-quota` as `KeyQuotaProvider` in `KeyQuotaSettings.tsx` holds it.
@MainActor
@Observable
public final class KeyQuotaRefreshState {
    public fileprivate(set) var seconds: Int = 60
    public fileprivate(set) var revision: String = ""
    public fileprivate(set) var loaded: Bool = false
    /// Why nothing could be loaded yet; a loaded value outlives later failures.
    public fileprivate(set) var error: String = ""

    public init() {}

    public var scheduleKey: String { "\(loaded):\(seconds):\(revision)" }
}

/// 4-slot concurrent native usage reader matching `desktop/src/nativeUsage.ts` & `UsageCell.tsx`.
@MainActor
public final class NativeUsageReader {
    /// Shared by the accounts page, the quick panel and the balance settings so caches and in-flight reads are reused.
    public static let shared = NativeUsageReader()

    public let keyQuotaSettings = KeyQuotaRefreshState()
    private var slots: [Int: AccountUsageSlot] = [:]
    private var connectionKey: String = ""
    private var generation: UInt64 = 0
    private var activeSlots: Int = 0
    private var priorityQueue: [Int] = []
    private var priorityHead: Int = 0
    private var regularQueue: [Int] = []
    private var regularHead: Int = 0
    private var queuedIdentities: [Int: String] = [:]
    // Queued reads started by `enqueueIfNeeded`; manual refreshes are never dropped.
    private var automaticQueued: Set<Int> = []
    // Driver loops of visible pages and the accounts each one reads (`current` in `nativeUsage.ts`).
    private var visibleConsumers: [Int: Set<Int>] = [:]
    private var nextConsumerId: Int = 0
    // Reads and saves of the refresh settings in the order they started, and the latest one in effect.
    private var settingsSeq: UInt64 = 0
    private var settingsAppliedSeq: UInt64 = 0
    private var settingsLoad: (seq: UInt64, task: Task<Void, Never>)?
    private var settingsFailures: Int = 0
    private var settingsRetryAt: Double = 0
    /// The 刷新全部用量 batch started here whose result no page has applied yet.
    var startedQuotaBatch: String?
    private let maxConcurrency = 4
    static let snapshotReadThrottle: TimeInterval = 60
    static let interruptedReadRetry: TimeInterval = 30
    static let readFailureMessage = "用量读取失败，请重新查询"
    static let keyQuotaFailureMessage = "余额读取失败，请重新查询"

    public init() {}

    private func resetQueue() {
        priorityQueue.removeAll()
        priorityHead = 0
        regularQueue.removeAll()
        regularHead = 0
        queuedIdentities.removeAll()
        automaticQueued.removeAll()
    }

    private func dequeue(accountId: Int) {
        queuedIdentities.removeValue(forKey: accountId)
        automaticQueued.remove(accountId)
    }

    private func enqueueAutomatic(accountId: Int, identity: String) {
        if queuedIdentities[accountId] == nil {
            automaticQueued.insert(accountId)
        }
        enqueueRegular(accountId: accountId, identity: identity)
    }

    private func enqueueRegular(accountId: Int, identity: String) {
        if queuedIdentities[accountId] != nil {
            queuedIdentities[accountId] = identity
            return
        }
        queuedIdentities[accountId] = identity
        regularQueue.append(accountId)
    }

    private func enqueuePriority(accountId: Int, identity: String) {
        if queuedIdentities[accountId] != nil {
            queuedIdentities[accountId] = identity
            return
        }
        queuedIdentities[accountId] = identity
        priorityQueue.append(accountId)
    }

    private func popNextQueued() -> (accountId: Int, identity: String, automatic: Bool)? {
        while priorityHead < priorityQueue.count {
            let id = priorityQueue[priorityHead]
            priorityHead += 1
            if priorityHead == priorityQueue.count {
                priorityQueue.removeAll(keepingCapacity: true)
                priorityHead = 0
            }
            if let identity = queuedIdentities.removeValue(forKey: id) {
                return (id, identity, automaticQueued.remove(id) != nil)
            }
        }
        while regularHead < regularQueue.count {
            let id = regularQueue[regularHead]
            regularHead += 1
            if regularHead == regularQueue.count {
                regularQueue.removeAll(keepingCapacity: true)
                regularHead = 0
            } else if regularHead >= 64 && regularHead * 2 >= regularQueue.count {
                regularQueue.removeFirst(regularHead)
                regularHead = 0
            }
            if let identity = queuedIdentities.removeValue(forKey: id) {
                return (id, identity, automaticQueued.remove(id) != nil)
            }
        }
        return nil
    }

    public func slot(for accountId: Int) -> AccountUsageSlot {
        if let existing = slots[accountId] {
            return existing
        }
        let created = AccountUsageSlot()
        slots[accountId] = created
        return created
    }

    /// The usage version of the account an API Key borrows its credentials from; empty without one.
    public nonisolated static func parentUsageVersion(of account: Account, in accountById: [Int: Account]) -> String {
        guard account.type == "apikey", let pid = account.parent_account_id else { return "" }
        return accountById[pid]?.operation_versions["usage"] ?? ""
    }

    public func usageIdentity(for account: Account, accountById: [Int: Account]) -> String {
        usageIdentity(for: account, parentUsageVersion: Self.parentUsageVersion(of: account, in: accountById))
    }

    private func usageIdentity(for account: Account, parentUsageVersion: String) -> String {
        "\(connectionKey):\(account.id):\(account.operation_versions["usage"] ?? ""):\(parentUsageVersion)"
    }

    public func bindConnection(_ key: String) {
        guard connectionKey != key else { return }
        connectionKey = key
        generation &+= 1
        for slot in slots.values {
            slot.reset()
        }
        resetQueue()
        activeSlots = 0
        startedQuotaBatch = nil
        settingsSeq &+= 1
        settingsAppliedSeq = settingsSeq
        settingsLoad = nil
        settingsFailures = 0
        settingsRetryAt = 0
        keyQuotaSettings.seconds = 60
        keyQuotaSettings.revision = ""
        keyQuotaSettings.loaded = false
        keyQuotaSettings.error = ""
    }

    public func resolvedUsage(for account: Account, accountById: [Int: Account] = [:]) -> UsageSummary? {
        resolvedUsage(for: account, parentUsageVersion: Self.parentUsageVersion(of: account, in: accountById))
    }

    public func resolvedUsage(for account: Account, parentUsageVersion: String) -> UsageSummary? {
        let identity = usageIdentity(for: account, parentUsageVersion: parentUsageVersion)
        let s = slot(for: account.id)
        s.lastIdentity = identity
        guard s.cachedIdentity == identity, let cached = s.overrideSummary,
              cached.native_read == true || !Self.snapshotCaughtUp(account.usage, with: cached)
        else {
            return account.usage
        }
        let mergedToday: UsageStats? = account.usage?.stats_status == "error"
            ? nil
            : (account.usage?.today ?? cached.today)
        let mergedStatsStatus: String? = cached.stats_status == "error"
            ? "error"
            : (account.usage?.stats_status ?? cached.stats_status)
        return UsageSummary(
            stats_status: mergedStatsStatus,
            key_quota: cached.key_quota,
            branch: cached.branch,
            native_read: cached.native_read,
            status: cached.status,
            message: cached.message,
            balances: cached.balances,
            windows: cached.windows,
            today: mergedToday,
            actions: cached.actions,
            reset_credits: cached.reset_credits,
            prepaid_balance: cached.prepaid_balance,
            monthly_limit: cached.monthly_limit,
            monthly_used: cached.monthly_used
        )
    }

    /// What a query of an OpenAI or Grok account found is in every later snapshot too, so its receipt only stands
    /// in until a snapshot has readings as recent. The server stamps both; native readings are not compared.
    nonisolated static func snapshotCaughtUp(_ snapshot: UsageSummary?, with receipt: UsageSummary) -> Bool {
        func newest(_ usage: UsageSummary?) -> Date {
            let times = (usage?.windows.map(\.observed_at) ?? []) + [usage?.reset_credits?.observed_at]
            return times.compactMap(BeijingTime.parseISO).max() ?? .distantPast
        }
        return newest(snapshot) >= newest(receipt)
    }

    public func isLoading(accountId: Int) -> Bool {
        slot(for: accountId).isLoading
    }

    public func isManualBusy(accountId: Int) -> Bool {
        slot(for: accountId).manualBusy
    }

    public func error(for account: Account, accountById: [Int: Account] = [:]) -> String? {
        let identity = usageIdentity(for: account, accountById: accountById)
        let s = slot(for: account.id)
        return s.errorIdentity == identity ? s.errorMessage : nil
    }

    // MARK: Key quota refresh settings

    /// Saved settings win over any `/config/key-quota` read still in flight.
    public func applyKeyQuotaSettings(_ reply: KeyQuotaGlobalConfig) {
        settingsSeq &+= 1
        storeKeyQuotaSettings(reply, seq: settingsSeq)
    }

    private func storeKeyQuotaSettings(_ reply: KeyQuotaGlobalConfig, seq: UInt64) {
        settingsAppliedSeq = seq
        settingsFailures = 0
        keyQuotaSettings.seconds = reply.seconds
        keyQuotaSettings.revision = reply.revision
        keyQuotaSettings.loaded = true
        keyQuotaSettings.error = ""
    }

    /// Loads the settings for whoever needs them; callers that ask while a read is out share it.
    public func loadKeyQuotaSettings() async {
        if let settingsLoad, settingsLoad.seq > settingsAppliedSeq {
            return await settingsLoad.task.value
        }
        settingsSeq &+= 1
        let seq = settingsSeq
        let task = Task { _ = try? await self.fetchKeyQuotaSettings(seq: seq) }
        settingsLoad = (seq, task)
        await task.value
        if settingsLoad?.seq == seq {
            settingsLoad = nil
        }
    }

    /// The explicit read of the settings dialog, which needs the reply itself; the shared value follows it.
    public func readKeyQuotaSettings() async throws -> KeyQuotaGlobalConfig {
        settingsSeq &+= 1
        return try await fetchKeyQuotaSettings(seq: settingsSeq)
    }

    private func fetchKeyQuotaSettings(seq: UInt64) async throws -> KeyQuotaGlobalConfig {
        do {
            let reply: KeyQuotaGlobalConfig = try await RustBridge.shared.api("GET", "/config/key-quota")
            if seq > settingsAppliedSeq {
                storeKeyQuotaSettings(reply, seq: seq)
            }
            return reply
        } catch {
            if seq > settingsAppliedSeq, !keyQuotaSettings.loaded, !(error is CancellationError) {
                settingsFailures += 1
                settingsRetryAt = Date().timeIntervalSince1970 + min(30, pow(2, Double(settingsFailures)))
                keyQuotaSettings.error = error.localizedDescription
            }
            throw error
        }
    }

    // MARK: Automatic reads

    /// Queues every read that is due. Non-API-Key accounts are due when their identity is new, or once
    /// the snapshot usage differs from what was last read, a minute after that read; leaving the page or
    /// the app changes nothing about it. API Key accounts are due by their Key quota, and only when
    /// `keyQuotaActive` says the caller is a visible foreground page.
    public func enqueueIfNeeded(
        accounts: [Account],
        accountById: [Int: Account] = [:],
        online: Bool,
        keyQuotaActive: Bool = false,
        now: Date = Date()
    ) {
        guard online else { return }
        let lookup = accountById.isEmpty
            ? Dictionary(accounts.map { ($0.id, $0) }, uniquingKeysWith: { _, last in last })
            : accountById
        slots = slots.filter { lookup[$0.key] != nil }
        queuedIdentities = queuedIdentities.filter { lookup[$0.key] != nil }
        automaticQueued = automaticQueued.filter { lookup[$0] != nil }
        let quotaInterval = keyQuotaActive ? automaticQuotaInterval : 0
        let at = now.timeIntervalSince1970
        for account in accounts where account.usage?.native_read == true {
            let identity = usageIdentity(for: account, accountById: lookup)
            let s = slot(for: account.id)
            s.lastIdentity = identity
            s.account = account
            guard !s.isLoading, !s.manualBusy,
                  let due = automaticReadDue(account: account, slot: s, identity: identity, accountById: lookup, quotaInterval: quotaInterval),
                  due <= at
            else { continue }
            if account.type != "apikey" {
                s.readIdentity = identity
                s.readUsage = account.usage
                s.readAt = at
            }
            enqueueAutomatic(accountId: account.id, identity: identity)
        }
        pumpQueue()
    }

    /// Seconds between automatic API Key reads; 0 while switched off or not loaded.
    private var automaticQuotaInterval: Int {
        keyQuotaSettings.loaded ? keyQuotaSettings.seconds : 0
    }

    /// When the account is next read automatically; nil while there is nothing to read.
    private func automaticReadDue(
        account: Account,
        slot s: AccountUsageSlot,
        identity: String,
        accountById: [Int: Account],
        quotaInterval: Int
    ) -> Double? {
        let due: Double
        if account.type == "apikey" {
            guard quotaInterval > 0 else { return nil }
            due = keyQuotaDue(account: account, slot: s, identity: identity, accountById: accountById, seconds: quotaInterval)
        } else if s.readIdentity != identity {
            due = 0
        } else if s.readUsage != account.usage {
            due = s.readAt + Self.snapshotReadThrottle
        } else {
            return nil
        }
        return s.retryIdentity == identity ? max(due, s.retryAt) : due
    }

    /// `max(checked_at + seconds, retry_at)` from the `tick` loop in `UsageCell.tsx`. A failed read stores
    /// `checked_at` = now, so failures retry on the same interval instead of a fixed cooldown.
    private func keyQuotaDue(
        account: Account,
        slot s: AccountUsageSlot,
        identity: String,
        accountById: [Int: Account],
        seconds: Int
    ) -> Double {
        let quota = resolvedUsage(for: account, accountById: accountById)?.key_quota
        let interval = Double(seconds)
        var next: Double = 0
        if let checked = quota?.checked_at, checked > 0 {
            next = checked + interval
        } else if s.keyQuotaReadIdentity == identity {
            next = s.keyQuotaReadAt + interval
        }
        return max(next, quota?.retry_at ?? 0)
    }

    /// Seconds until the earliest automatic read is due, clamped to 1–30 seconds.
    public func nextWakeDelay(accounts: [Account], accountById: [Int: Account] = [:], now: Date = Date()) -> TimeInterval {
        let lookup = accountById.isEmpty
            ? Dictionary(accounts.map { ($0.id, $0) }, uniquingKeysWith: { _, last in last })
            : accountById
        var soonest = Double.infinity
        for account in accounts where account.usage?.native_read == true {
            let due = automaticReadDue(
                account: account,
                slot: slot(for: account.id),
                identity: usageIdentity(for: account, accountById: lookup),
                accountById: lookup,
                quotaInterval: automaticQuotaInterval
            )
            soonest = min(soonest, due ?? .infinity)
        }
        return min(30, max(1, soonest - now.timeIntervalSince1970))
    }

    /// Loop of a visible page (accounts page or quick-panel groups): loads the refresh settings, then keeps
    /// queueing due reads until the calling task is cancelled. The accounts page also needs the main window
    /// in the foreground; the quick panel only runs while it is shown.
    public func driveWhileVisible(
        store: AppStore,
        requiresForeground: Bool = true,
        accounts: @MainActor () -> [Account]
    ) async {
        guard store.state.online, !requiresForeground || store.state.foreground != false else { return }
        bindConnection(store.connectionKey)
        // Coming back asks once more for what the server could not answer, no sooner than the throttle allows.
        for s in slots.values where !s.errorIdentity.isEmpty {
            s.readUsage = nil
        }
        let consumer = nextConsumerId
        nextConsumerId += 1
        visibleConsumers[consumer] = Set(accounts().map(\.id))
        defer { endConsumer(consumer) }
        while !Task.isCancelled {
            let needsSettings = !keyQuotaSettings.loaded && store.accounts.contains { $0.type == "apikey" }
            if needsSettings && settingsRetryAt <= Date().timeIntervalSince1970 {
                await loadKeyQuotaSettings()
                guard !Task.isCancelled else { return }
            }
            let list = accounts()
            visibleConsumers[consumer] = Set(list.map(\.id))
            enqueueIfNeeded(
                accounts: list,
                accountById: store.accountById,
                online: store.state.online,
                keyQuotaActive: true
            )
            var delay = nextWakeDelay(accounts: list, accountById: store.accountById)
            if needsSettings && !keyQuotaSettings.loaded {
                delay = min(delay, max(1, settingsRetryAt - Date().timeIntervalSince1970))
            }
            try? await Task.sleep(for: .seconds(delay))
        }
    }

    /// A page that stops being visible drops the automatic reads no other visible page still wants.
    private func endConsumer(_ consumer: Int) {
        guard visibleConsumers.removeValue(forKey: consumer) != nil else { return }
        let wanted = visibleConsumers.values.reduce(into: Set<Int>()) { $0.formUnion($1) }
        for accountId in automaticQueued where !wanted.contains(accountId) {
            dropAutomatic(accountId: accountId)
        }
    }

    /// An automatic read is still wanted when it dequeues: API Key reads need automatic refresh switched on.
    private func wantsAutomaticRead(accountId: Int) -> Bool {
        guard slots[accountId]?.account?.type == "apikey" else { return true }
        return automaticQuotaInterval > 0
    }

    private func dropAutomatic(accountId: Int) {
        dequeue(accountId: accountId)
        // Never read after all: due again once a page wants it.
        slots[accountId]?.readIdentity = ""
    }

    // MARK: Accepting readings

    /// `acceptNative` in `UsageCell.tsx`: an error reply without native windows or balances keeps the
    /// previous ones for the same identity, marked as errors.
    public static func mergeObserved(previous: UsageSummary?, incoming: UsageSummary) -> UsageSummary {
        guard let previous, incoming.status == "error" || incoming.status == "authorization_required" else {
            return incoming
        }
        let windows = incoming.windows.contains { $0.source != "configured_quota" }
            ? incoming.windows
            : incoming.windows + previous.windows
                .filter { $0.source != "configured_quota" }
                .map { $0.withStatus("error") }
        let balances: [UsageBalanceRecord]? = incoming.balances?.isEmpty == false
            ? incoming.balances
            : previous.balances?.map { $0.withStatus("error") }
        return incoming.with(
            status: incoming.status,
            message: incoming.message,
            balances: balances,
            windows: windows,
            keyQuota: incoming.key_quota
        )
    }

    /// A failed automatic read of a non-API-Key account: the snapshot marked as an error.
    static func failedReadSummary(_ snapshot: UsageSummary) -> UsageSummary {
        snapshot.with(
            status: "error",
            message: readFailureMessage,
            balances: snapshot.balances,
            windows: snapshot.windows.map { $0.source == "configured_quota" ? $0 : $0.withStatus("error") },
            keyQuota: snapshot.key_quota
        )
    }

    /// A failed Key quota read keeps the previous quota, marked stale when it had succeeded before.
    static func failedKeyQuota(_ previous: KeyQuota?, now: Double) -> KeyQuota {
        KeyQuota(
            state: "error",
            source: previous?.source,
            checked_at: now,
            success_at: previous?.success_at,
            key_success_at: previous?.key_success_at,
            retry_at: previous?.retry_at,
            next_refresh_at: previous?.next_refresh_at,
            stale: previous?.success_at != nil,
            error: keyQuotaFailureMessage,
            key_status: previous?.key_status,
            plans: previous?.plans ?? [],
            subscriptions: previous?.subscriptions ?? [],
            expires_at: previous?.expires_at,
            expires_at_unix: previous?.expires_at_unix,
            today: previous?.today,
            total_usage: previous?.total_usage,
            version: previous?.version,
            error_code: previous?.error_code
        )
    }

    /// The link broke off, which says nothing about the account: its last reading stands.
    nonisolated static func isInterrupted(_ error: Error) -> Bool {
        guard let code = (error as? RustBridgeError)?.failure.code else { return false }
        return [
            "network_timeout", "network_unavailable", "body_timeout", "body_interrupted",
            "background", "offline", "connection_changed",
        ].contains(code)
    }

    private func store(_ summary: UsageSummary, identity: String, in s: AccountUsageSlot) {
        let previous = s.cachedIdentity == identity ? s.overrideSummary : nil
        s.cachedIdentity = identity
        s.overrideSummary = Self.mergeObserved(previous: previous, incoming: summary)
    }

    private func failureSummary(for s: AccountUsageSlot, identity: String) -> UsageSummary? {
        guard let account = s.account else { return nil }
        let previous = s.cachedIdentity == identity ? s.overrideSummary : nil
        if account.type == "apikey" {
            guard let base = previous ?? account.usage else { return nil }
            return base.with(
                status: base.status,
                message: base.message,
                balances: base.balances,
                windows: base.windows,
                keyQuota: Self.failedKeyQuota(base.key_quota, now: Date().timeIntervalSince1970)
            )
        }
        guard let snapshot = account.usage ?? previous else { return nil }
        return Self.failedReadSummary(snapshot)
    }

    public func acceptSummary(
        account: Account,
        fallbackAccount: Account? = nil,
        accountById: [Int: Account] = [:],
        summary: UsageSummary
    ) {
        var identity = usageIdentity(for: account, accountById: accountById)
        if let fallbackAccount {
            let fallbackIdentity = usageIdentity(for: fallbackAccount, accountById: accountById)
            if fallbackIdentity != identity {
                identity = fallbackIdentity
            }
        }
        dequeue(accountId: account.id)
        let s = slot(for: account.id)
        s.requestSeq &+= 1
        s.isLoading = false
        s.lastIdentity = identity
        store(summary, identity: identity, in: s)
        s.errorIdentity = ""
        s.errorMessage = nil
        s.retryIdentity = ""
        s.readIdentity = identity
        s.readUsage = (fallbackAccount ?? account).usage
        s.readAt = Date().timeIntervalSince1970
    }

    /// Puts a Key quota on top of the usage its query came back with, or else on what is shown now.
    public func applyKeyQuota(
        account: Account,
        fallbackAccount: Account? = nil,
        accountById: [Int: Account] = [:],
        receiptUsage: UsageSummary? = nil,
        keyQuota: KeyQuota?
    ) {
        let base = receiptUsage
            ?? resolvedUsage(for: fallbackAccount ?? account, accountById: accountById)
            ?? UsageSummary(branch: "apikey", actions: ["query_usage"], native_read: true)
        acceptSummary(
            account: account,
            fallbackAccount: fallbackAccount,
            accountById: accountById,
            summary: base.with(
                status: base.status,
                message: base.message,
                balances: base.balances,
                windows: base.windows,
                keyQuota: keyQuota
            )
        )
    }

    public func applyQuotaBatch(
        _ header: QuotaRefreshHeader,
        accounts: [Account],
        accountById: [Int: Account] = [:]
    ) {
        guard !header.items.isEmpty else { return }
        let lookup = accountById.isEmpty
            ? Dictionary(accounts.map { ($0.id, $0) }, uniquingKeysWith: { _, last in last })
            : accountById
        for entry in header.items {
            guard let id = entry.account_id,
                  let summary = entry.usage,
                  let account = lookup[id]
            else { continue }
            // Someone may have queried this Key again after the batch was through with it.
            let shown = resolvedUsage(for: account, accountById: lookup)?.key_quota?.checked_at ?? 0
            if let checked = summary.key_quota?.checked_at, checked < shown { continue }
            acceptSummary(account: account, accountById: lookup, summary: summary)
        }
    }

    /// Drops the cached reading so the next read starts from the snapshot, as saving a token does in `UsageCell.tsx`.
    public func invalidate(accountId: Int) {
        dequeue(accountId: accountId)
        let s = slot(for: accountId)
        s.requestSeq &+= 1
        s.isLoading = false
        s.cachedIdentity = ""
        s.overrideSummary = nil
        s.errorIdentity = ""
        s.errorMessage = nil
        s.retryIdentity = ""
        s.keyQuotaReadIdentity = ""
    }

    func beginManualQuery(accountId: Int) {
        slot(for: accountId).manualRuns += 1
    }

    func endManualQuery(accountId: Int) {
        let s = slot(for: accountId)
        s.manualRuns = max(0, s.manualRuns - 1)
    }

    public func refresh(account: Account, accountById: [Int: Account] = [:]) {
        let identity = usageIdentity(for: account, accountById: accountById)
        let s = slot(for: account.id)
        s.lastIdentity = identity
        s.account = account
        s.errorMessage = nil
        s.errorIdentity = ""
        if !s.isLoading {
            automaticQueued.remove(account.id)
            enqueuePriority(accountId: account.id, identity: identity)
        }
        pumpQueue()
    }

    public func refreshAll(accounts: [Account], accountById: [Int: Account] = [:]) {
        let lookup = accountById.isEmpty
            ? Dictionary(accounts.map { ($0.id, $0) }, uniquingKeysWith: { _, last in last })
            : accountById
        for account in accounts where account.usage?.native_read == true {
            let identity = usageIdentity(for: account, accountById: lookup)
            let s = slot(for: account.id)
            s.lastIdentity = identity
            s.account = account
            s.errorMessage = nil
            s.errorIdentity = ""
            if !s.isLoading {
                automaticQueued.remove(account.id)
                enqueueRegular(accountId: account.id, identity: identity)
            }
        }
        pumpQueue()
    }

    private func pumpQueue() {
        let capturedGen = generation
        let capturedKey = connectionKey
        while activeSlots < maxConcurrency, let item = popNextQueued() {
            let accountId = item.accountId
            let identity = item.identity
            if item.automatic && !wantsAutomaticRead(accountId: accountId) {
                continue
            }
            let s = slot(for: accountId)
            s.requestSeq &+= 1
            let capturedSeq = s.requestSeq
            let isApiKey = s.account?.type == "apikey"
            activeSlots += 1
            s.isLoading = true
            Task { @MainActor [weak self] in
                guard let self else { return }
                defer {
                    if self.generation == capturedGen {
                        self.activeSlots = max(0, self.activeSlots - 1)
                        let currentSlot = self.slot(for: accountId)
                        if currentSlot.requestSeq == capturedSeq {
                            currentSlot.isLoading = false
                        }
                        self.pumpQueue()
                    }
                }
                let result: Result<UsageSummary, Error>
                do {
                    let summary: UsageSummary = try await RustBridge.shared.api("GET", "/accounts/\(accountId)/usage")
                    result = .success(summary)
                } catch {
                    result = .failure(error)
                }
                guard self.generation == capturedGen, self.connectionKey == capturedKey else { return }
                let target = self.slot(for: accountId)
                guard target.requestSeq == capturedSeq,
                      target.lastIdentity.isEmpty || target.lastIdentity == identity
                else { return }
                switch result {
                case .success(let summary):
                    self.store(summary, identity: identity, in: target)
                    target.errorIdentity = ""
                    target.errorMessage = nil
                    target.retryIdentity = ""
                case .failure(let error) where Self.isInterrupted(error):
                    target.readIdentity = ""
                    target.retryIdentity = identity
                    target.retryAt = Date().timeIntervalSince1970 + Self.interruptedReadRetry
                    return
                case .failure(let error):
                    target.errorIdentity = identity
                    target.errorMessage = error.localizedDescription
                    if let fallback = self.failureSummary(for: target, identity: identity) {
                        self.store(fallback, identity: identity, in: target)
                    }
                }
                if isApiKey {
                    target.keyQuotaReadIdentity = identity
                    target.keyQuotaReadAt = Date().timeIntervalSince1970
                }
            }
        }
    }
}

public enum UsageFormatting {
    public static func compactTokens(_ tokens: Int) -> String {
        compactTokens(Double(tokens))
    }

    public static func compactTokens(_ tokens: Double) -> String {
        guard tokens.isFinite else { return "0" }
        let clamped = max(0, tokens)
        let rounded = clamped.rounded()
        if rounded < 1_000 {
            return "\(Int(rounded))"
        }
        let tenthsK = max(10, (clamped / 100.0).rounded())
        if tenthsK < 10_000 {
            return String(format: "%.1fK", tenthsK / 10.0)
        }
        let tenthsM = max(10, (clamped / 100_000.0).rounded())
        if tenthsM < 10_000 {
            return String(format: "%.1fM", tenthsM / 10.0)
        }
        let tenthsB = max(10, (clamped / 100_000_000.0).rounded())
        return String(format: "%.1fB", tenthsB / 10.0)
    }

    /// Shown instead of 历史 for a reading the server calls stale.
    public static func readingAge(_ observedAt: String?, now: Date) -> String {
        guard let observed = BeijingTime.parseISO(observedAt) else { return "历史" }
        let minutes = max(1, Int(now.timeIntervalSince(observed) / 60))
        if minutes < 60 { return "\(minutes) 分钟前" }
        if minutes < 1440 { return "\(minutes / 60) 小时前" }
        return "\(minutes / 1440) 天前"
    }

    public static func money(_ amount: Double) -> String {
        String(format: "$%.2f", amount)
    }

    public static func quotaAmount(_ value: Double?, unit: String) -> String {
        guard let value else { return "—" }
        if unit.uppercased() == "USD" {
            return String(format: "$%.2f", value)
        }
        if unit.uppercased() == "CNY" {
            return String(format: "¥%.2f", value)
        }
        return String(format: "%.2f %@", value, unit)
    }

    public static func countdownString(until raw: String?, now: Date = Date()) -> String? {
        guard let target = BeijingTime.parseISO(raw) else { return nil }
        let seconds = Int(target.timeIntervalSince(now).rounded())
        if seconds <= 0 { return "等待状态刷新" }
        let days = seconds / 86400
        let hours = (seconds % 86400) / 3600
        let minutes = (seconds % 3600) / 60
        let secs = seconds % 60
        if days > 0 {
            return "\(days)天\(hours)小时后自动解除"
        }
        if hours > 0 {
            return "\(hours)小时\(minutes)分后自动解除"
        }
        if minutes > 0 {
            return "\(minutes)分\(secs)秒后自动解除"
        }
        return "\(secs)秒后自动解除"
    }
}
