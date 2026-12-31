import Foundation
import os
import Testing
@testable import Sub2OpsMacOS

extension Sub2OpsMacOSTestRoot {
@Suite("Usage parity", .serialized)
struct UsageParityTests {
    @MainActor
    private func waitFor(within limit: Duration = .seconds(3), _ condition: () -> Bool) async -> Bool {
        let deadline = ContinuousClock.now + limit
        while !condition() && ContinuousClock.now < deadline {
            try? await Task.sleep(for: .milliseconds(5))
        }
        return condition()
    }

    private static func route(_ payload: String) -> (method: String, path: String) {
        guard let data = payload.data(using: .utf8),
              let request = try? JSONDecoder().decode([String: JSONValue].self, from: data)
        else { return ("", "") }
        return (request["method"]?.stringValue ?? "GET", request["path"]?.stringValue ?? "")
    }

    private static func usageAccountId(_ path: String) -> Int? {
        let parts = path.split(separator: "/")
        guard parts.count == 3, parts[0] == "accounts", parts[2] == "usage" else { return nil }
        return Int(parts[1])
    }

    private static func decode<T: Decodable>(_ json: String) throws -> T {
        try JSONDecoder().decode(T.self, from: Data(json.utf8))
    }

    private static func apiKeyAccount(_ id: Int, usage: UsageSummary) -> Account {
        Account(
            id: id,
            name: "Key-\(id)",
            platform: "deepseek",
            type: "apikey",
            version: "v1",
            operation_versions: ["usage": "u1"],
            usage: usage
        )
    }

    private static func onlineState(_ accounts: [Account], fastRead: Bool, host: String) -> ViewState {
        ViewState(
            connection_revision: 1,
            snapshot_revision: 1,
            connected: true,
            online: true,
            snapshot: Snapshot(observed_at: "2026-12-01T00:00:00Z", accounts: accounts),
            preferences: Preferences(base_url: "https://\(host).example.invalid/sub2ops"),
            key_quota_fast_read: fastRead,
            operation_long_poll: true
        )
    }

    // MARK: Automatic reads

    @Test("API Key balances are read on the refresh interval whatever the snapshot balances or windows hold")
    @MainActor
    func apiKeyBalanceSchedule() async throws {
        let base = 1_900_000_000.0
        let reads = OSAllocatedUnfairLock<[Int]>(initialState: [])
        let failing = OSAllocatedUnfairLock<Set<Int>>(initialState: [])
        RustBridge.shared.setMockHandler { _, payload in
            let request = Self.route(payload)
            guard request.method == "GET", let id = Self.usageAccountId(request.path) else { return "null" }
            reads.withLock { $0.append(id) }
            if failing.withLock({ $0.contains(id) }) {
                throw RustBridgeError("上游超时")
            }
            return """
            {"branch":"apikey","native_read":true,"actions":["query_usage"],"windows":[],"balances":[],"key_quota":{"state":"ok","source":"newapi","checked_at":\(base),"success_at":\(base),"stale":false,"plans":[{"name":"Key 额度","remaining":10,"used":null,"total":null,"unit":"USD","unlimited":false,"reset_at":null}],"subscriptions":[]}}
            """
        }
        defer { RustBridge.shared.setMockHandler(nil) }

        let reader = NativeUsageReader()
        reader.bindConnection("https://parity.example.invalid:true:1")
        // A DeepSeek-platform Key on a New API upstream whose snapshot carries `balances: []`; the other has configured quota windows.
        let emptyBalances = Self.apiKeyAccount(
            501,
            usage: UsageSummary(branch: "apikey", actions: ["query_usage"], balances: [], native_read: true)
        )
        let configuredWindows = Self.apiKeyAccount(
            502,
            usage: UsageSummary(
                branch: "apikey",
                windows: [UsageWindow(key: "daily", label: "日", used_percent: 12, reset_at: nil, source: "configured_quota")],
                actions: ["query_usage"],
                native_read: true
            )
        )
        let accounts = [emptyBalances, configuredWindows]
        func at(_ offset: Double) -> Date { Date(timeIntervalSince1970: base + offset) }
        func count(_ id: Int) -> Int { reads.withLock { $0.filter { $0 == id }.count } }
        func settled() async -> Bool {
            await waitFor { !reader.isLoading(accountId: 501) && !reader.isLoading(accountId: 502) }
        }

        // Settings not read yet, then automatic refresh switched off: nothing is read automatically.
        reader.enqueueIfNeeded(accounts: accounts, online: true, keyQuotaActive: true, now: at(1))
        reader.applyKeyQuotaSettings(KeyQuotaGlobalConfig(seconds: 0, revision: "r0"))
        reader.enqueueIfNeeded(accounts: accounts, online: true, keyQuotaActive: true, now: at(1))
        #expect(reader.nextWakeDelay(accounts: accounts, now: at(1)) == 30)
        try await Task.sleep(for: .milliseconds(20))
        #expect(reads.withLock { $0 }.isEmpty)

        // Switched back on: both accounts are read, but only for a visible page.
        reader.applyKeyQuotaSettings(KeyQuotaGlobalConfig(seconds: 60, revision: "r1"))
        reader.enqueueIfNeeded(accounts: accounts, online: true, keyQuotaActive: false, now: at(1))
        try await Task.sleep(for: .milliseconds(20))
        #expect(reads.withLock { $0 }.isEmpty)
        reader.enqueueIfNeeded(accounts: accounts, online: true, keyQuotaActive: true, now: at(1))
        #expect(await waitFor { count(501) == 1 && count(502) == 1 })
        #expect(await settled())
        let first = reader.resolvedUsage(for: emptyBalances)?.key_quota
        #expect(KeyQuotaView.headline(first, busy: false) == "Key 剩余 10 USD")

        // Not due before checked_at + 60, due from then on.
        reader.enqueueIfNeeded(accounts: accounts, online: true, keyQuotaActive: true, now: at(45))
        try await Task.sleep(for: .milliseconds(20))
        #expect(reads.withLock { $0.count } == 2)
        #expect(reader.nextWakeDelay(accounts: accounts, now: at(45)) == 15)
        reader.enqueueIfNeeded(accounts: accounts, online: true, keyQuotaActive: true, now: at(60))
        #expect(await waitFor { count(501) == 2 && count(502) == 2 })
        #expect(await settled())

        // A failed read keeps the last quota as stale and retries one interval later, with no fixed cooldown.
        reader.applyKeyQuotaSettings(KeyQuotaGlobalConfig(seconds: 10, revision: "r2"))
        failing.withLock { $0 = [501] }
        reader.enqueueIfNeeded(accounts: accounts, online: true, keyQuotaActive: true, now: at(120))
        #expect(await waitFor { count(501) == 3 && count(502) == 3 })
        #expect(await settled())
        let failed = reader.resolvedUsage(for: emptyBalances)?.key_quota
        #expect(failed?.state == "error")
        #expect(failed?.stale == true)
        #expect(failed?.error == "余额读取失败，请重新查询")
        #expect(failed?.plans.first?.remaining == 10)
        failing.withLock { $0 = [] }
        let failedAt = Date()
        let wake = reader.nextWakeDelay(accounts: accounts, now: failedAt)
        #expect(wake > 9 && wake <= 10)
        reader.enqueueIfNeeded(accounts: accounts, online: true, keyQuotaActive: true, now: failedAt.addingTimeInterval(5))
        #expect(await settled())
        try await Task.sleep(for: .milliseconds(20))
        #expect(count(501) == 3)
        reader.enqueueIfNeeded(accounts: accounts, online: true, keyQuotaActive: true, now: failedAt.addingTimeInterval(11))
        #expect(await waitFor { count(501) == 4 })
        #expect(await settled())
        #expect(reader.resolvedUsage(for: emptyBalances)?.key_quota?.state == "ok")

        // A fast read that found no cached quota (`key_quota: null`) is followed by another read.
        let before = count(502)
        reader.applyKeyQuota(account: configuredWindows, keyQuota: nil)
        #expect(reader.resolvedUsage(for: configuredWindows)?.key_quota == nil)
        reader.enqueueIfNeeded(accounts: accounts, online: true, keyQuotaActive: true, now: Date().addingTimeInterval(11))
        #expect(await waitFor { count(502) == before + 1 })
        #expect(await settled())
    }

    @Test("Non-API-Key reads follow snapshot changes once a minute, catch up on what changed in between, and do not repeat on return")
    @MainActor
    func snapshotDrivenReads() async throws {
        let reads = OSAllocatedUnfairLock(initialState: 0)
        RustBridge.shared.setMockHandler { _, payload in
            let request = Self.route(payload)
            guard request.method == "GET", Self.usageAccountId(request.path) == 601 else { return "null" }
            reads.withLock { $0 += 1 }
            return #"{"branch":"native","native_read":true,"actions":["query_usage"],"windows":[{"key":"5h","label":"5h","used_percent":40,"reset_at":null,"status":"known","source":"native"}]}"#
        }
        defer { RustBridge.shared.setMockHandler(nil) }

        let reader = NativeUsageReader()
        reader.bindConnection("https://parity.example.invalid:true:2")
        func account(_ percent: Double) -> Account {
            Account(
                id: 601,
                name: "Gemini",
                platform: "gemini",
                type: "oauth",
                operation_versions: ["usage": "u1"],
                usage: UsageSummary(
                    branch: "native",
                    windows: [UsageWindow(key: "5h", label: "5h", used_percent: percent, reset_at: nil, source: "native")],
                    actions: ["query_usage"],
                    native_read: true
                )
            )
        }
        let t0 = Date()
        func readCount() -> Int { reads.withLock { $0 } }

        reader.enqueueIfNeeded(accounts: [account(10)], online: true, now: t0)
        #expect(await waitFor { readCount() == 1 && !reader.isLoading(accountId: 601) })
        #expect(reader.resolvedUsage(for: account(10))?.windows.first?.used_percent == 40)

        // Unchanged snapshot: nothing to read, however late.
        reader.enqueueIfNeeded(accounts: [account(10)], online: true, now: t0.addingTimeInterval(5))
        reader.enqueueIfNeeded(accounts: [account(10)], online: true, now: t0.addingTimeInterval(200))
        #expect(reader.nextWakeDelay(accounts: [account(10)], now: t0.addingTimeInterval(200)) == 30)

        // A change within 60 seconds waits for the minute to pass, and the loop wakes up for it.
        reader.enqueueIfNeeded(accounts: [account(20)], online: true, now: t0.addingTimeInterval(30))
        reader.enqueueIfNeeded(accounts: [account(20)], online: true, now: t0.addingTimeInterval(59))
        try await Task.sleep(for: .milliseconds(30))
        #expect(readCount() == 1)
        let wake = reader.nextWakeDelay(accounts: [account(20)], now: t0.addingTimeInterval(50))
        #expect(wake > 9 && wake < 11)

        // Then it is read once, with no further change needed.
        reader.enqueueIfNeeded(accounts: [account(20)], online: true, now: t0.addingTimeInterval(61))
        #expect(await waitFor { readCount() == 2 && !reader.isLoading(accountId: 601) })
        reader.enqueueIfNeeded(accounts: [account(20)], online: true, now: t0.addingTimeInterval(200))
        try await Task.sleep(for: .milliseconds(30))
        #expect(readCount() == 2)

        // A new usage version is another account as far as readings go: read at once.
        let renewed = Account(
            id: 601, name: "Gemini", platform: "gemini", type: "oauth",
            operation_versions: ["usage": "u2"], usage: account(20).usage
        )
        reader.enqueueIfNeeded(accounts: [renewed], online: true, now: t0.addingTimeInterval(201))
        #expect(await waitFor { readCount() == 3 && !reader.isLoading(accountId: 601) })
        // So is the same account on another connection.
        reader.bindConnection("https://parity.example.invalid:true:3")
        reader.enqueueIfNeeded(accounts: [renewed], online: true, now: t0.addingTimeInterval(202))
        #expect(await waitFor { readCount() == 4 && !reader.isLoading(accountId: 601) })
    }

    @Test("Leaving the page or the app and coming back within the minute asks for nothing again")
    @MainActor
    func throttleSurvivesLeavingThePage() async throws {
        let reads = OSAllocatedUnfairLock(initialState: 0)
        let settingsReads = OSAllocatedUnfairLock(initialState: 0)
        RustBridge.shared.setMockHandler { _, payload in
            let request = Self.route(payload)
            if request.path == "/config/key-quota" {
                settingsReads.withLock { $0 += 1 }
                return #"{"seconds":0,"revision":"r1"}"#
            }
            guard request.method == "GET", Self.usageAccountId(request.path) == 611 else { return #"{"pending":0,"items":[]}"# }
            reads.withLock { $0 += 1 }
            return #"{"branch":"native","native_read":true,"actions":["query_usage"],"windows":[]}"#
        }
        let store = AppStore()
        defer {
            store.stop()
            RustBridge.shared.setMockHandler(nil)
        }
        func native(_ percent: Double) -> Account {
            Account(
                id: 611, name: "Gemini", platform: "gemini", type: "oauth", operation_versions: ["usage": "u1"],
                usage: UsageSummary(
                    branch: "native",
                    windows: [UsageWindow(key: "5h", label: "5h", used_percent: percent, reset_at: nil, source: "native")],
                    actions: ["query_usage"], native_read: true
                )
            )
        }
        let key = Self.apiKeyAccount(612, usage: UsageSummary(branch: "apikey", actions: ["query_usage"], native_read: true))
        store.applyViewState(Self.onlineState([native(10), key], fastRead: true, host: "leaving"))
        let reader = NativeUsageReader()

        for visit in 0..<3 {
            if visit == 2 {
                // Changed while away: remembered, and due only once the minute is over.
                var changed = Self.onlineState([native(20), key], fastRead: true, host: "leaving")
                changed.snapshot_revision = 2
                store.applyViewState(changed)
            }
            let page = Task { @MainActor in
                await reader.driveWhileVisible(store: store, requiresForeground: visit != 1) { store.accounts }
            }
            #expect(await waitFor { reads.withLock { $0 } == 1 && !reader.isLoading(accountId: 611) })
            try await Task.sleep(for: .milliseconds(40))
            page.cancel()
            await page.value
        }
        #expect(reads.withLock { $0 } == 1)
        // The refresh settings are read once per connection too, by whichever page comes first.
        #expect(settingsReads.withLock { $0 } == 1)
        let readAt = Date()
        #expect(reader.nextWakeDelay(accounts: store.accounts, now: readAt.addingTimeInterval(40)) < 21)
        reader.enqueueIfNeeded(accounts: store.accounts, online: true, now: readAt.addingTimeInterval(61))
        #expect(await waitFor { reads.withLock { $0 } == 2 && !reader.isLoading(accountId: 611) })
    }

    @Test("A read the network cut short keeps the last reading and is asked again half a minute later; a server error is marked")
    @MainActor
    func interruptedReadsKeepTheirReading() async throws {
        let reads = OSAllocatedUnfairLock<[Int]>(initialState: [])
        let failure = OSAllocatedUnfairLock<BridgeFailure?>(initialState: nil)
        RustBridge.shared.setMockHandler { _, payload in
            guard let id = Self.usageAccountId(Self.route(payload).path) else { return "null" }
            reads.withLock { $0.append(id) }
            if let failure = failure.withLock({ $0 }) {
                throw RustBridgeError(failure: failure)
            }
            return id == 621
                ? #"{"branch":"native","native_read":true,"actions":["query_usage"],"windows":[{"key":"5h","label":"5h","used_percent":40,"reset_at":null,"status":"known","source":"native"}]}"#
                : #"{"branch":"apikey","native_read":true,"actions":["query_usage"],"windows":[],"key_quota":{"state":"ok","source":"newapi","checked_at":\#(Date().timeIntervalSince1970),"stale":false,"plans":[{"name":"Key 额度","remaining":10,"used":null,"total":null,"unit":"USD","unlimited":false,"reset_at":null}],"subscriptions":[]}}"#
        }
        defer { RustBridge.shared.setMockHandler(nil) }
        let reader = NativeUsageReader()
        reader.bindConnection("https://parity.example.invalid:true:4")
        reader.applyKeyQuotaSettings(KeyQuotaGlobalConfig(seconds: 10, revision: "r1"))
        func native(_ percent: Double) -> Account {
            Account(
                id: 621, name: "Gemini", platform: "gemini", type: "oauth", operation_versions: ["usage": "u1"],
                usage: UsageSummary(
                    branch: "native",
                    windows: [UsageWindow(key: "5h", label: "5h", used_percent: percent, reset_at: nil, source: "native")],
                    actions: ["query_usage"], native_read: true
                )
            )
        }
        let key = Self.apiKeyAccount(622, usage: UsageSummary(branch: "apikey", actions: ["query_usage"], native_read: true))
        func ask(_ accounts: [Account], after seconds: Double) async -> Bool {
            reader.enqueueIfNeeded(accounts: accounts, online: true, keyQuotaActive: true, now: Date().addingTimeInterval(seconds))
            return await waitFor { !reader.isLoading(accountId: 621) && !reader.isLoading(accountId: 622) }
        }
        func count() -> Int { reads.withLock { $0.count } }

        #expect(await ask([native(10), key], after: 0))
        #expect(count() == 2)
        let interruptions = ["network_timeout", "network_unavailable", "body_timeout", "body_interrupted", "background", "offline"]
        for (round, code) in interruptions.enumerated() {
            // Each round is due again only through the retry, so the clock below never moves far.
            failure.withLock { $0 = BridgeFailure(code: code, status: nil, message: "连接中断", request_id: nil) }
            let changed = [native(Double(20 + round)), key]
            #expect(await ask(changed, after: 61))
            #expect(count() == 4 + round * 2, "\(code)")
            let usage = reader.resolvedUsage(for: changed[0])
            #expect(usage?.windows.first?.used_percent == 40)
            #expect(usage?.status != "error" && usage?.windows.first?.status == "known")
            #expect(reader.error(for: changed[0]) == nil)
            let quota = reader.resolvedUsage(for: key)?.key_quota
            #expect(quota?.state == "ok" && quota?.plans.first?.remaining == 10)

            // Not again before half a minute has passed, and the loop sleeps through it.
            #expect(await ask(changed, after: 1))
            #expect(await ask(changed, after: 28))
            #expect(count() == 4 + round * 2, "\(code)")
            #expect(reader.nextWakeDelay(accounts: changed) > 28)
        }

        // The retry succeeds, with no change in the snapshot needed.
        failure.withLock { $0 = nil }
        let last = [native(Double(20 + interruptions.count - 1)), key]
        let before = count()
        #expect(await ask(last, after: 31))
        #expect(count() == before + 2)

        // An answer from the server that says it failed is shown as a failure.
        failure.withLock { $0 = BridgeFailure(code: "http_502", status: 502, message: "上游错误", request_id: nil) }
        let broken = [native(60), key]
        #expect(await ask(broken, after: 95))
        #expect(reader.resolvedUsage(for: broken[0])?.status == "error")
        #expect(reader.error(for: broken[0]) == "上游错误")
        #expect(reader.resolvedUsage(for: key)?.key_quota?.state == "error")
    }

    // MARK: Merging readings

    @Test("Error replies keep earlier native windows and balances the same way through every entry point")
    @MainActor
    func mergeRulesAcrossEntryPoints() async throws {
        let reply = OSAllocatedUnfairLock(initialState: "{}")
        RustBridge.shared.setMockHandler { cmd, payload in
            if cmd == "refresh" { return "null" }
            let request = Self.route(payload)
            if request.method == "POST" && request.path == "/accounts/701/operations" {
                return #"{"id":"op-701","account_id":701,"account_name":"Key-701","action":"usage","status":"completed","requested":{},"result":{"verified":true,"message":"ok"}}"#
            }
            if request.method == "GET" && request.path == "/accounts/701/usage" {
                return reply.withLock { $0 }
            }
            return "null"
        }
        let store = AppStore()
        defer {
            store.stop()
            RustBridge.shared.setMockHandler(nil)
        }
        let account = Self.apiKeyAccount(701, usage: UsageSummary(branch: "apikey", actions: ["query_usage"], native_read: true))
        store.applyViewState(Self.onlineState([account], fastRead: false, host: "merge"))

        let previous: UsageSummary = try Self.decode(#"""
        {"branch":"apikey","native_read":true,"status":"known","actions":["query_usage"],
         "windows":[{"key":"daily","label":"日","used_percent":5,"reset_at":null,"status":"known","source":"configured_quota"},
                    {"key":"5h","label":"5h","used_percent":30,"reset_at":null,"status":"known","source":"native"}],
         "balances":[{"currency":"CNY","balance":12,"observed_at":null,"status":"known"}]}
        """#)
        // Only configured quota windows and no balances: the earlier native window and balance stay, marked as errors.
        let keepsOld = #"{"branch":"apikey","native_read":true,"status":"error","message":"上游 502","actions":["query_usage"],"windows":[{"key":"daily","label":"日","used_percent":6,"reset_at":null,"status":"known","source":"configured_quota"}],"balances":[]}"#
        // A fresh native window replaces the old ones; the missing balance is still carried over.
        let partlyNew = #"{"branch":"apikey","native_read":true,"status":"authorization_required","message":"授权失效","actions":["query_usage"],"windows":[{"key":"5h","label":"5h","used_percent":50,"reset_at":null,"status":"known","source":"native"}],"balances":[]}"#

        typealias Entry = (name: String, apply: @MainActor (NativeUsageReader, UsageSummary) async throws -> Void)
        let entries: [Entry] = [
            ("queue", { reader, _ in
                reader.refresh(account: account)
                _ = await self.waitFor { !reader.isLoading(accountId: 701) }
            }),
            ("acceptSummary", { reader, summary in
                reader.acceptSummary(account: account, summary: summary)
            }),
            ("quotaBatch", { reader, summary in
                let batch = QuotaRefreshHeader(
                    id: "qr-merge",
                    status: "completed",
                    total: 1,
                    completed: 1,
                    started_at: nil,
                    completed_at: nil,
                    items: [QuotaRefreshEntry(account_id: 701, account_name: "Key-701", platform: "deepseek", status: "partial", error: nil, usage: summary)]
                )
                reader.applyQuotaBatch(batch, accounts: [account])
            }),
            ("manual", { reader, _ in
                try await UsageCellView.runManualQueryUsage(account: account, store: store, nativeUsage: reader)
            }),
        ]

        for json in [keepsOld, partlyNew] {
            reply.withLock { $0 = json }
            let incoming: UsageSummary = try Self.decode(json)
            var results: [String: UsageSummary] = [:]
            for entry in entries {
                let reader = NativeUsageReader()
                reader.bindConnection(store.connectionKey)
                reader.acceptSummary(account: account, summary: previous)
                try await entry.apply(reader, incoming)
                results[entry.name] = reader.resolvedUsage(for: account)
            }
            let reference = try #require(results["acceptSummary"])
            for entry in entries {
                #expect(results[entry.name] == reference, "\(entry.name) differs")
            }
            #expect(reference.status == incoming.status)
            #expect(reference.balances == [UsageBalanceRecord(currency: "CNY", balance: 12, observed_at: nil, status: "error")])
            if json == keepsOld {
                #expect(reference.windows.map(\.key) == ["daily", "5h"])
                #expect(reference.windows.map(\.status) == ["known", "error"])
                #expect(reference.windows.map(\.used_percent) == [6, 30])
            } else {
                #expect(reference.windows.map(\.key) == ["5h"])
                #expect(reference.windows.first?.used_percent == 50)
                #expect(reference.windows.first?.status == "known")
            }
        }

        // A successful reply replaces the earlier reading as is.
        let reader = NativeUsageReader()
        reader.bindConnection(store.connectionKey)
        reader.acceptSummary(account: account, summary: previous)
        reader.acceptSummary(account: account, summary: try Self.decode(#"{"branch":"apikey","native_read":true,"status":"known","actions":[],"windows":[]}"#))
        #expect(reader.resolvedUsage(for: account)?.windows.isEmpty == true)
        #expect(reader.resolvedUsage(for: account)?.balances == nil)
    }

    @Test("Failed automatic reads mark the earlier reading as an error instead of dropping it")
    @MainActor
    func failedReadsKeepEarlierReadings() async throws {
        RustBridge.shared.setMockHandler { _, _ in throw RustBridgeError("网络中断") }
        defer { RustBridge.shared.setMockHandler(nil) }
        let reader = NativeUsageReader()
        reader.bindConnection("https://parity.example.invalid:true:3")

        let oauth = Account(
            id: 801,
            name: "Gemini",
            platform: "gemini",
            type: "oauth",
            operation_versions: ["usage": "u1"],
            usage: UsageSummary(
                branch: "native",
                windows: [
                    UsageWindow(key: "5h", label: "5h", used_percent: 20, reset_at: nil, source: "native"),
                    UsageWindow(key: "daily", label: "日", used_percent: 3, reset_at: nil, source: "configured_quota"),
                ],
                actions: ["query_usage"],
                native_read: true
            )
        )
        // Without an earlier reading the snapshot is shown as failed.
        reader.refresh(account: oauth)
        #expect(await waitFor { !reader.isLoading(accountId: 801) && reader.error(for: oauth) != nil })
        let firstFailure = reader.resolvedUsage(for: oauth)
        #expect(firstFailure?.status == "error")
        #expect(firstFailure?.message == "用量读取失败，请重新查询")
        #expect(firstFailure?.windows.map(\.status) == ["error", "known"])

        // With an earlier reading its balances survive, marked as errors.
        reader.acceptSummary(account: oauth, summary: try Self.decode(#"""
        {"branch":"native","native_read":true,"status":"known","actions":["query_usage"],
         "windows":[{"key":"5h","label":"5h","used_percent":45,"reset_at":null,"status":"known","source":"native"}],
         "balances":[{"currency":"USD","balance":3,"observed_at":null,"status":"known"}]}
        """#))
        reader.refresh(account: oauth)
        #expect(await waitFor { !reader.isLoading(accountId: 801) && reader.error(for: oauth) != nil })
        let secondFailure = reader.resolvedUsage(for: oauth)
        #expect(secondFailure?.status == "error")
        #expect(secondFailure?.windows.first?.status == "error")
        #expect(secondFailure?.balances == [UsageBalanceRecord(currency: "USD", balance: 3, observed_at: nil, status: "error")])

        // A Key quota read failure keeps the quota and marks it stale.
        let key = Self.apiKeyAccount(802, usage: UsageSummary(branch: "apikey", actions: ["query_usage"], balances: [], native_read: true))
        reader.applyKeyQuota(account: key, keyQuota: try Self.decode(#"""
        {"state":"ok","source":"newapi","checked_at":1,"success_at":1,"stale":false,
         "plans":[{"name":"Key 额度","remaining":7,"used":null,"total":null,"unit":"USD","unlimited":false,"reset_at":null}],"subscriptions":[]}
        """#))
        reader.refresh(account: key)
        #expect(await waitFor { !reader.isLoading(accountId: 802) && reader.error(for: key) != nil })
        let quota = reader.resolvedUsage(for: key)?.key_quota
        #expect(quota?.state == "error")
        #expect(quota?.stale == true)
        #expect(quota?.plans.first?.remaining == 7)
        #expect(KeyQuotaView.headline(quota, busy: false) == "Key 剩余 7 USD")
        #expect(KeyQuotaView.errorLine(quota) == "余额读取失败，请重新查询")
    }

    // MARK: Manual queries and token changes

    @Test("Saving a token re-queries the account from scratch; a failed manual query still shows the cached Key quota")
    @MainActor
    func tokenSaveAndManualFailure() async throws {
        let operations = OSAllocatedUnfairLock(initialState: 0)
        let fastReads = OSAllocatedUnfairLock(initialState: 0)
        let failing = OSAllocatedUnfairLock(initialState: false)
        RustBridge.shared.setMockHandler { cmd, payload in
            if cmd == "refresh" { return "null" }
            let request = Self.route(payload)
            if request.method == "POST" && request.path == "/accounts/901/operations" {
                operations.withLock { $0 += 1 }
                if failing.withLock({ $0 }) {
                    return #"{"id":"op-901","account_id":901,"account_name":"Key-901","action":"usage","status":"failed","reason":"账户余额查询失败 [502]"}"#
                }
                return #"{"id":"op-901","account_id":901,"account_name":"Key-901","action":"usage","status":"completed","requested":{},"result":{"verified":true,"message":"ok"}}"#
            }
            if request.method == "GET" && request.path == "/accounts/901/key-quota" {
                fastReads.withLock { $0 += 1 }
                if failing.withLock({ $0 }) {
                    return #"{"account_id":901,"key_quota":{"state":"error","source":"newapi","checked_at":2,"success_at":2,"stale":false,"error":"账户余额查询失败","plans":[{"name":"Key 额度","remaining":5,"used":null,"total":null,"unit":"USD","unlimited":false,"reset_at":null}],"subscriptions":[]}}"#
                }
                return #"{"account_id":901,"key_quota":{"state":"ok","source":"newapi","checked_at":1,"success_at":1,"stale":false,"plans":[{"name":"Key 额度","remaining":99,"used":null,"total":null,"unit":"USD","unlimited":false,"reset_at":null}],"subscriptions":[]}}"#
            }
            return "null"
        }
        let store = AppStore()
        defer {
            store.stop()
            RustBridge.shared.setMockHandler(nil)
        }
        let account = Self.apiKeyAccount(901, usage: UsageSummary(branch: "apikey", actions: ["query_usage"], native_read: true))
        store.applyViewState(Self.onlineState([account], fastRead: true, host: "token"))
        let reader = NativeUsageReader()
        reader.bindConnection(store.connectionKey)
        reader.acceptSummary(account: account, summary: try Self.decode(#"""
        {"branch":"apikey","native_read":true,"actions":["query_usage"],"windows":[],
         "balances":[{"currency":"CNY","balance":1,"observed_at":null,"status":"known"}],
         "key_quota":{"state":"ok","source":"newapi","checked_at":0,"stale":false,"subscriptions":[],
                      "plans":[{"name":"Key 额度","remaining":10,"used":null,"total":null,"unit":"USD","unlimited":false,"reset_at":null}]}}
        """#))

        await KeyQuotaSettingsSheet.refreshAfterTokenSave(account: account, store: store, nativeUsage: reader)
        #expect(operations.withLock { $0 } == 1)
        #expect(fastReads.withLock { $0 } == 1)
        let refreshed = reader.resolvedUsage(for: account)
        #expect(refreshed?.key_quota?.plans.first?.remaining == 99)
        // The cached reading was dropped rather than merged into.
        #expect(refreshed?.balances == nil)
        #expect(!reader.isManualBusy(accountId: 901))

        failing.withLock { $0 = true }
        var thrown: Error?
        do {
            try await UsageCellView.runManualQueryUsage(account: account, store: store, nativeUsage: reader)
        } catch {
            thrown = error
        }
        #expect(thrown is RustBridgeError)
        // The action is not replayed; the cached quota is read once and keeps its error state.
        #expect(operations.withLock { $0 } == 2)
        #expect(fastReads.withLock { $0 } == 2)
        let quota = reader.resolvedUsage(for: account)?.key_quota
        #expect(quota?.state == "error")
        #expect(quota?.error == "账户余额查询失败")
        #expect(quota?.plans.first?.remaining == 5)
        #expect(!reader.isManualBusy(accountId: 901))
    }

    @Test("An OpenAI or Grok receipt shows at once and gives way only to a snapshot with readings as recent")
    @MainActor
    func receiptStandsInForTheSnapshot() async throws {
        func account(_ id: Int, _ percent: Double, at observed: String, version: String = "u1") -> Account {
            Account(
                id: id, name: "Codex", platform: "openai", type: "oauth", operation_versions: ["usage": version],
                usage: UsageSummary(
                    branch: "openai_oauth",
                    windows: [UsageWindow(key: "codex_5h", label: "5h", used_percent: percent, reset_at: nil, observed_at: observed, source: "passive")],
                    actions: ["query_usage"]
                )
            )
        }
        let found = String(decoding: try JSONEncoder().encode(account(911, 70, at: "2026-12-01T08:00:00Z")), as: UTF8.self)
        let paths = OSAllocatedUnfairLock<[String]>(initialState: [])
        RustBridge.shared.setMockHandler { cmd, payload in
            if cmd == "refresh" { return "null" }
            let request = Self.route(payload)
            paths.withLock { $0.append(request.path) }
            return #"{"id":"op-911","account_id":911,"account_name":"Codex","action":"usage","status":"completed","requested":{},"result":{"verified":true,"message":"ok","account":\#(found)}}"#
        }
        let store = AppStore()
        defer {
            store.stop()
            RustBridge.shared.setMockHandler(nil)
        }
        let old = account(911, 20, at: "2026-12-01T05:00:00Z")
        store.applyViewState(Self.onlineState([old], fastRead: false, host: "receipt"))
        let reader = NativeUsageReader()
        reader.bindConnection(store.connectionKey)
        func shown(_ account: Account) -> Double? { reader.resolvedUsage(for: account)?.windows.first?.used_percent }

        // The probe of a Grok account goes the same way as the query.
        for payload in [UsageCellView.usagePayload("query_usage"), UsageCellView.usagePayload("probe_quota", confirmed: true)] {
            reader.invalidate(accountId: 911)
            #expect(shown(old) == 20)
            try await UsageCellView.runManualQueryUsage(account: old, payload: payload, store: store, nativeUsage: reader)
            #expect(shown(old) == 70)
        }
        #expect(!paths.withLock { $0 }.contains { Self.usageAccountId($0) != nil })

        #expect(shown(account(911, 30, at: "2026-12-01T07:59:59Z")) == 70)
        #expect(shown(account(911, 71, at: "2026-12-01T08:00:00Z")) == 71)
        #expect(shown(account(911, 5, at: "2026-12-01T09:00:00Z")) == 5)

        // Other credentials, a deleted account and another connection each forget the receipt.
        #expect(shown(account(911, 20, at: "2026-12-01T05:00:00Z", version: "u2")) == 20)
        #expect(shown(old) == 70)
        reader.enqueueIfNeeded(accounts: [account(912, 1, at: "2026-12-01T05:00:00Z")], online: true)
        #expect(shown(old) == 20)
        try await UsageCellView.runManualQueryUsage(account: old, store: store, nativeUsage: reader)
        #expect(shown(old) == 70)
        reader.bindConnection("https://elsewhere.example.invalid:true:2")
        #expect(shown(old) == 20)

        // A reset-credit query leaves the windows alone; the count it found is what is newer.
        func credits(_ available: Int, at observed: String) -> UsageSummary {
            UsageSummary(
                branch: "openai_oauth", windows: old.usage?.windows ?? [],
                reset_credits: ResetCreditsInfoRecord(available: available, expires_at: [], observed_at: observed)
            )
        }
        #expect(!NativeUsageReader.snapshotCaughtUp(credits(1, at: "2026-12-01T06:00:00Z"), with: credits(2, at: "2026-12-01T08:00:00Z")))
        #expect(NativeUsageReader.snapshotCaughtUp(credits(2, at: "2026-12-01T08:00:00Z"), with: credits(2, at: "2026-12-01T08:00:00Z")))
        #expect(!NativeUsageReader.snapshotCaughtUp(nil, with: credits(2, at: "2026-12-01T08:00:00Z")))
    }

    // MARK: Refresh batches

    @Test("A batch does not replace a Key reading that is newer than its own")
    @MainActor
    func quotaBatchKeepsNewerKeyReading() throws {
        let account = Account(
            id: 702, name: "Key-702", type: "apikey", operation_versions: ["usage": "u1"],
            usage: UsageSummary(branch: "apikey", native_read: true)
        )
        func usage(_ remaining: Int, checked: Int) throws -> UsageSummary {
            try Self.decode(#"{"branch":"apikey","native_read":true,"actions":["query_usage"],"windows":[],"key_quota":{"state":"ok","stale":false,"checked_at":\#(checked),"plans":[{"name":"额度","remaining":\#(remaining),"unit":"USD","unlimited":false}],"subscriptions":[]}}"#)
        }
        let reader = NativeUsageReader()
        reader.bindConnection("https://fixture.example.invalid:true:1")
        reader.acceptSummary(account: account, summary: try usage(9, checked: 100))
        for (remaining, checked, expected) in [(4, 95, 9.0), (3, 101, 3.0)] {
            let item = QuotaRefreshEntry(
                account_id: 702, account_name: "Key-702", platform: "openai", status: "success", error: nil,
                usage: try usage(remaining, checked: checked)
            )
            reader.applyQuotaBatch(
                QuotaRefreshHeader(
                    id: "qr-\(checked)", status: "completed", total: 1, completed: 1,
                    started_at: nil, completed_at: nil, items: [item]
                ),
                accounts: [account]
            )
            #expect(reader.resolvedUsage(for: account)?.key_quota?.plans.first?.remaining == expected)
        }
    }

    private static func batchJSON(id: String, status: String, percent: Int, failedItem: Bool = false) -> String {
        let done = status == "running" ? "null" : #""2026-12-01T00:01:00Z""#
        var items = [
            #"{"account_id":1001,"account_name":"Codex","platform":"openai","status":"success","error":null,"usage":{"branch":"native","native_read":true,"actions":["query_usage"],"windows":[{"key":"5h","label":"5h","used_percent":\#(percent),"reset_at":null,"status":"known","source":"native"}]}}"#,
        ]
        if failedItem {
            items.append(#"{"account_id":1002,"account_name":"Claude","platform":"anthropic","status":"failed","error":"上游 429","usage":null}"#)
        }
        return #"{"id":"\#(id)","status":"\#(status)","total":2,"completed":\#(status == "running" ? 1 : 2),"started_at":"2026-12-01T00:00:00Z","completed_at":\#(done),"items":[\#(items.joined(separator: ","))]}"#
    }

    @Test("Refresh batches apply usage once when they finish; history and in-progress batches never override newer readings")
    @MainActor
    func quotaBatchAppliesOnceAtTheEnd() async throws {
        let phase = OSAllocatedUnfairLock(initialState: "history")
        let polls = OSAllocatedUnfairLock(initialState: 0)
        let pollGate = OSAllocatedUnfairLock<CheckedContinuation<String, Never>?>(initialState: nil)
        RustBridge.shared.setMockHandler { cmd, payload in
            if cmd == "refresh" { return "null" }
            let request = Self.route(payload)
            guard request.path == "/quota-refresh" else { return "null" }
            if request.method == "POST" {
                return Self.batchJSON(id: "qr-new", status: "running", percent: 20)
            }
            switch phase.withLock({ $0 }) {
            case "history":
                return Self.batchJSON(id: "qr-old", status: "completed", percent: 10)
            case "history-failed":
                return Self.batchJSON(id: "qr-old-2", status: "completed", percent: 15, failedItem: true)
            default:
                let n = polls.withLock { value -> Int in
                    value += 1
                    return value
                }
                if n == 1 {
                    return Self.batchJSON(id: "qr-new", status: "running", percent: 30)
                }
                return await withCheckedContinuation { cont in
                    pollGate.withLock { $0 = cont }
                }
            }
        }
        let store = AppStore()
        defer {
            store.stop()
            RustBridge.shared.setMockHandler(nil)
        }
        let account = Account(
            id: 1001,
            name: "Codex",
            type: "oauth",
            operation_versions: ["usage": "u1"],
            usage: UsageSummary(branch: "native", actions: ["query_usage"], native_read: true)
        )
        store.applyViewState(Self.onlineState([account], fastRead: false, host: "batch"))
        let reader = NativeUsageReader()
        reader.bindConnection(store.connectionKey)
        reader.acceptSummary(account: account, summary: try Self.decode(
            #"{"branch":"native","native_read":true,"actions":["query_usage"],"windows":[{"key":"5h","label":"5h","used_percent":80,"reset_at":null,"status":"known","source":"native"}]}"#
        ))
        func percent() -> Double? { reader.resolvedUsage(for: account)?.windows.first?.used_percent }

        // A batch that finished before the page opened is history.
        let session = AccountsPageSession()
        session.bindConnection(store.connectionKey, liveAccountIds: [1001])
        await session.syncQuotaRefresh(
            online: true,
            connectionKey: store.connectionKey,
            store: store,
            nativeUsage: reader,
            retryDelayMs: 5,
            autoDismissDelayMs: 20
        )
        #expect(session.quotaJob?.id == "qr-old")
        #expect(session.visibleQuotaJob == nil)
        #expect(percent() == 80)

        // Started here: neither the running reply nor the running poll is applied, only the finished batch.
        phase.withLock { $0 = "run" }
        await session.triggerQuotaRefresh(store: store, nativeUsage: reader, retryDelayMs: 5, autoDismissDelayMs: 20)
        #expect(session.quotaJob?.status == "running")
        #expect(await waitFor { pollGate.withLock { $0 != nil } })
        #expect(polls.withLock { $0 } == 2)
        #expect(percent() == 80)
        pollGate.withLock { let c = $0; $0 = nil; return c }?.resume(returning: Self.batchJSON(id: "qr-new", status: "completed", percent: 40, failedItem: true))
        #expect(await waitFor { session.quotaJob?.status == "completed" })
        #expect(percent() == 40)

        // An account left incomplete keeps the bar up past the auto-dismiss delay.
        try await Task.sleep(for: .milliseconds(80))
        #expect(session.visibleQuotaJob?.id == "qr-new")
        let failures = QuotaRefreshBarView.failures(in: session.visibleQuotaJob)
        #expect(failures.map { QuotaRefreshBarView.failureReason($0) } == ["Claude：上游 429"])
        session.dismissQuotaBar()
        #expect(session.visibleQuotaJob == nil)

        // History with failures is still shown, but its usage is not applied.
        phase.withLock { $0 = "history-failed" }
        let reopened = AccountsPageSession()
        reopened.bindConnection(store.connectionKey, liveAccountIds: [1001])
        await reopened.syncQuotaRefresh(
            online: true,
            connectionKey: store.connectionKey,
            store: store,
            nativeUsage: reader,
            retryDelayMs: 5,
            autoDismissDelayMs: 20
        )
        #expect(reopened.visibleQuotaJob?.id == "qr-old-2")
        #expect(percent() == 40)
    }

    @Test("Leaving the accounts page releases its session and stops following the refresh batch")
    @MainActor
    func quotaPollingStopsWithThePage() async throws {
        let polls = OSAllocatedUnfairLock(initialState: 0)
        let finished = OSAllocatedUnfairLock(initialState: false)
        RustBridge.shared.setMockHandler { cmd, payload in
            if cmd == "refresh" { return "null" }
            let request = Self.route(payload)
            guard request.path == "/quota-refresh" else { return "null" }
            if request.method == "POST" {
                return Self.batchJSON(id: "qr-leave", status: "running", percent: 20)
            }
            polls.withLock { $0 += 1 }
            return finished.withLock { $0 }
                ? Self.batchJSON(id: "qr-leave", status: "completed", percent: 50)
                : Self.batchJSON(id: "qr-leave", status: "running", percent: 30)
        }
        let store = AppStore()
        defer {
            store.stop()
            RustBridge.shared.setMockHandler(nil)
        }
        let account = Account(
            id: 1001,
            name: "Codex",
            type: "oauth",
            operation_versions: ["usage": "u1"],
            usage: UsageSummary(branch: "native", actions: ["query_usage"], native_read: true)
        )
        store.applyViewState(Self.onlineState([account], fastRead: false, host: "leave"))
        let reader = NativeUsageReader()
        reader.bindConnection(store.connectionKey)
        reader.acceptSummary(account: account, summary: try Self.decode(
            #"{"branch":"native","native_read":true,"actions":["query_usage"],"windows":[{"key":"5h","label":"5h","used_percent":80,"reset_at":null,"status":"known","source":"native"}]}"#
        ))

        var session: AccountsPageSession? = AccountsPageSession()
        weak var released = session
        session?.bindConnection(store.connectionKey, liveAccountIds: [1001])
        await session?.triggerQuotaRefresh(store: store, nativeUsage: reader, retryDelayMs: 5, autoDismissDelayMs: 20)
        #expect(await waitFor { polls.withLock { $0 } >= 2 })

        session = nil
        #expect(await waitFor { released == nil })
        let stopped = polls.withLock { $0 }
        finished.withLock { $0 = true }
        try await Task.sleep(for: .milliseconds(60))
        #expect(polls.withLock { $0 } <= stopped + 1)
        // Nobody followed the batch to its end, so its usage waits for the page to come back.
        func percent() -> Double? { reader.resolvedUsage(for: account)?.windows.first?.used_percent }
        #expect(percent() == 80)

        func visit() async -> AccountsPageSession {
            let session = AccountsPageSession()
            session.bindConnection(store.connectionKey, liveAccountIds: [1001])
            await session.syncQuotaRefresh(
                online: true, connectionKey: store.connectionKey, store: store, nativeUsage: reader,
                retryDelayMs: 5, autoDismissDelayMs: 20
            )
            return session
        }
        let back = await visit()
        #expect(back.quotaJob?.id == "qr-leave")
        #expect(percent() == 50)

        // Applied once: a reading taken since then is not overwritten by coming back again.
        reader.acceptSummary(account: account, summary: try Self.decode(
            #"{"branch":"native","native_read":true,"actions":["query_usage"],"windows":[{"key":"5h","label":"5h","used_percent":70,"reset_at":null,"status":"known","source":"native"}]}"#
        ))
        _ = await visit()
        #expect(percent() == 70)
    }

    // MARK: Connections, visibility and the shared queue

    @Test("Switching instances drops readings cached for the previous connection before anything reads them")
    @MainActor
    func connectionSwitchResetsSharedReader() throws {
        let store = AppStore()
        defer { store.stop() }
        // Same account ID and usage version on both instances: usage versions do not name the instance.
        let account = Self.apiKeyAccount(
            1101,
            usage: UsageSummary(branch: "apikey", actions: ["query_usage"], balances: [], native_read: true)
        )
        store.applyViewState(Self.onlineState([account], fastRead: true, host: "instance-a"))
        let reader = NativeUsageReader.shared
        reader.applyKeyQuota(account: account, accountById: store.accountById, keyQuota: try Self.decode(#"""
        {"state":"ok","source":"newapi","checked_at":1,"success_at":1,"stale":false,"subscriptions":[],
         "plans":[{"name":"Key 额度","remaining":42,"used":null,"total":null,"unit":"USD","unlimited":false,"reset_at":null}]}
        """#))
        #expect(reader.resolvedUsage(for: account, accountById: store.accountById)?.key_quota?.plans.first?.remaining == 42)

        var offlineB = Self.onlineState([account], fastRead: true, host: "instance-b")
        offlineB.online = false
        store.applyViewState(offlineB)
        let usage = reader.resolvedUsage(for: account, accountById: store.accountById)
        #expect(usage?.key_quota == nil)
        #expect(QuickAccountStatusHelper.balanceBrief(usage).text == "未知")
        #expect(!reader.keyQuotaSettings.loaded)
    }

    @Test("The quick panel reads API Key balances while shown even when the main app is not active")
    @MainActor
    func quickPanelReadsWithoutTheMainWindow() async throws {
        let reads = OSAllocatedUnfairLock(initialState: 0)
        RustBridge.shared.setMockHandler { cmd, payload in
            if cmd == "refresh" { return "null" }
            let request = Self.route(payload)
            if request.path == "/config/key-quota" {
                return #"{"seconds":60,"revision":"r1"}"#
            }
            guard request.method == "GET", Self.usageAccountId(request.path) == 1201 else { return "null" }
            reads.withLock { $0 += 1 }
            return #"{"branch":"apikey","native_read":true,"actions":["query_usage"],"windows":[],"key_quota":{"state":"ok","source":"newapi","checked_at":1,"stale":false,"plans":[],"subscriptions":[]}}"#
        }
        let store = AppStore()
        defer {
            store.stop()
            RustBridge.shared.setMockHandler(nil)
        }
        let account = Self.apiKeyAccount(
            1201,
            usage: UsageSummary(branch: "apikey", actions: ["query_usage"], balances: [], native_read: true)
        )
        var background = Self.onlineState([account], fastRead: true, host: "panel")
        background.foreground = false
        store.applyViewState(background)
        let reader = NativeUsageReader()

        // The accounts page waits for the main window to come to the front.
        await reader.driveWhileVisible(store: store) { store.accounts }
        #expect(reads.withLock { $0 } == 0)

        let panel = Task { @MainActor in
            await reader.driveWhileVisible(store: store, requiresForeground: false) { store.accounts }
        }
        #expect(await waitFor { reads.withLock { $0 } == 1 })
        panel.cancel()
        await panel.value
    }

    @Test("Queued automatic reads are dropped once nobody wants them; manual refreshes still run")
    @MainActor
    func queuedAutomaticReadsCheckedAtDequeue() async throws {
        let started = OSAllocatedUnfairLock<[Int]>(initialState: [])
        let released = OSAllocatedUnfairLock(initialState: false)
        RustBridge.shared.setMockHandler { cmd, payload in
            if cmd == "refresh" { return "null" }
            let request = Self.route(payload)
            if request.path == "/config/key-quota" {
                return #"{"seconds":60,"revision":"r1"}"#
            }
            guard request.method == "GET", let id = Self.usageAccountId(request.path) else { return "null" }
            started.withLock { $0.append(id) }
            let deadline = ContinuousClock.now + .seconds(3)
            while !released.withLock({ $0 }) && ContinuousClock.now < deadline {
                try await Task.sleep(for: .milliseconds(5))
            }
            return #"{"branch":"apikey","native_read":true,"actions":["query_usage"],"windows":[],"key_quota":{"state":"ok","source":"newapi","checked_at":\#(Date().timeIntervalSince1970),"stale":false,"plans":[],"subscriptions":[]}}"#
        }
        let store = AppStore()
        defer {
            store.stop()
            RustBridge.shared.setMockHandler(nil)
        }
        let accounts = (1301...1306).map {
            Self.apiKeyAccount($0, usage: UsageSummary(branch: "apikey", actions: ["query_usage"], balances: [], native_read: true))
        }
        store.applyViewState(Self.onlineState(accounts, fastRead: true, host: "queue"))
        func startedIds() -> [Int] { started.withLock { $0 } }

        // Automatic refresh switched off while two reads wait: only the manual refresh still runs.
        let reader = NativeUsageReader()
        reader.bindConnection(store.connectionKey)
        reader.applyKeyQuotaSettings(KeyQuotaGlobalConfig(seconds: 60, revision: "r1"))
        reader.enqueueIfNeeded(accounts: accounts, online: true, keyQuotaActive: true)
        #expect(await waitFor { startedIds().count == 4 })
        reader.refresh(account: accounts[5])
        reader.applyKeyQuotaSettings(KeyQuotaGlobalConfig(seconds: 0, revision: "r2"))
        released.withLock { $0 = true }
        #expect(await waitFor { startedIds().count == 5 && accounts.allSatisfy { !reader.isLoading(accountId: $0.id) } })
        try await Task.sleep(for: .milliseconds(30))
        #expect(Set(startedIds()) == [1301, 1302, 1303, 1304, 1306])

        // The page that queued the reads goes away: its waiting reads go with it.
        started.withLock { $0 = [] }
        released.withLock { $0 = false }
        let pageReader = NativeUsageReader()
        let page = Task { @MainActor in
            await pageReader.driveWhileVisible(store: store) { store.accounts }
        }
        #expect(await waitFor { startedIds().count == 4 })
        page.cancel()
        await page.value
        released.withLock { $0 = true }
        #expect(await waitFor { accounts.allSatisfy { !pageReader.isLoading(accountId: $0.id) } })
        try await Task.sleep(for: .milliseconds(30))
        #expect(startedIds().count == 4)
    }

    @Test("Saved refresh settings win over an earlier /config/key-quota read that answers late")
    @MainActor
    func savedSettingsWinOverLateReads() async throws {
        let requests = OSAllocatedUnfairLock(initialState: 0)
        let released = OSAllocatedUnfairLock(initialState: false)
        let failing = OSAllocatedUnfairLock(initialState: false)
        RustBridge.shared.setMockHandler { _, payload in
            guard Self.route(payload).path == "/config/key-quota" else { return "null" }
            requests.withLock { $0 += 1 }
            let deadline = ContinuousClock.now + .seconds(3)
            while !released.withLock({ $0 }) && ContinuousClock.now < deadline {
                try await Task.sleep(for: .milliseconds(5))
            }
            if failing.withLock({ $0 }) {
                throw RustBridgeError("设置读取超时")
            }
            return #"{"seconds":60,"revision":"r-old"}"#
        }
        defer { RustBridge.shared.setMockHandler(nil) }
        let reader = NativeUsageReader()
        reader.bindConnection("https://parity.example.invalid:true:9")

        // A late success must not switch automatic refresh back on.
        let lateSuccess = Task { @MainActor in await reader.loadKeyQuotaSettings() }
        #expect(await waitFor { requests.withLock { $0 } == 1 })
        reader.applyKeyQuotaSettings(KeyQuotaGlobalConfig(seconds: 0, revision: "r-saved"))
        released.withLock { $0 = true }
        await lateSuccess.value
        #expect(reader.keyQuotaSettings.seconds == 0)
        #expect(reader.keyQuotaSettings.revision == "r-saved")
        #expect(reader.keyQuotaSettings.loaded)

        // A late failure must not invalidate the saved settings.
        released.withLock { $0 = false }
        failing.withLock { $0 = true }
        let lateFailure = Task { @MainActor in await reader.loadKeyQuotaSettings() }
        #expect(await waitFor { requests.withLock { $0 } == 2 })
        reader.applyKeyQuotaSettings(KeyQuotaGlobalConfig(seconds: 30, revision: "r-saved-2"))
        released.withLock { $0 = true }
        await lateFailure.value
        #expect(reader.keyQuotaSettings.error.isEmpty)
        #expect(reader.keyQuotaSettings.loaded)
        #expect(reader.keyQuotaSettings.seconds == 30)

        // A read nobody overtook still applies.
        failing.withLock { $0 = false }
        await reader.loadKeyQuotaSettings()
        #expect(reader.keyQuotaSettings.seconds == 60)
        #expect(reader.keyQuotaSettings.revision == "r-old")
    }

    @Test("The refresh settings are read once for everyone, retried while missing, and kept when a later read fails")
    @MainActor
    func sharedSettingsReads() async throws {
        let requests = OSAllocatedUnfairLock(initialState: 0)
        let gate = OSAllocatedUnfairLock<[CheckedContinuation<String, Error>]>(initialState: [])
        RustBridge.shared.setMockHandler { _, payload in
            guard Self.route(payload).path == "/config/key-quota" else { return "null" }
            return try await withCheckedThrowingContinuation { cont in
                gate.withLock { $0.append(cont) }
                requests.withLock { $0 += 1 }
            }
        }
        let store = AppStore()
        defer {
            store.stop()
            RustBridge.shared.setMockHandler(nil)
        }
        func count() -> Int { requests.withLock { $0 } }
        func answer(_ result: Result<String, Error>) {
            gate.withLock { $0.removeFirst() }.resume(with: result)
        }
        let key = Self.apiKeyAccount(1401, usage: UsageSummary(branch: "apikey", actions: ["query_usage"], native_read: true))
        store.applyViewState(Self.onlineState([key], fastRead: true, host: "settings"))
        let reader = NativeUsageReader()

        // The accounts page and the quick panel are both open: one request, and a failed one is retried by the loop.
        let page = Task { @MainActor in await reader.driveWhileVisible(store: store) { [] } }
        let panel = Task { @MainActor in await reader.driveWhileVisible(store: store, requiresForeground: false) { [] } }
        defer {
            page.cancel()
            panel.cancel()
        }
        #expect(await waitFor { count() == 1 })
        try await Task.sleep(for: .milliseconds(30))
        #expect(count() == 1)
        answer(.failure(RustBridgeError("设置读取超时")))
        #expect(await waitFor { reader.keyQuotaSettings.error == "设置读取超时" })
        #expect(!reader.keyQuotaSettings.loaded)
        try await Task.sleep(for: .milliseconds(200))
        #expect(count() == 1)
        #expect(await waitFor(within: .seconds(10)) { count() == 2 })
        answer(.success(#"{"seconds":60,"revision":"r1"}"#))
        #expect(await waitFor { reader.keyQuotaSettings.loaded && reader.keyQuotaSettings.error.isEmpty })
        try await Task.sleep(for: .milliseconds(30))
        #expect(count() == 2)

        // The dialog reads for itself; what it gets is what everyone uses from then on.
        let dialog = Task { @MainActor in try await reader.readKeyQuotaSettings() }
        #expect(await waitFor { count() == 3 })
        answer(.success(#"{"seconds":300,"revision":"r2"}"#))
        #expect(try await dialog.value.seconds == 300)
        #expect(reader.keyQuotaSettings.seconds == 300 && reader.keyQuotaSettings.revision == "r2")

        // Its failure is the dialog's own: automatic reads carry on with the values they have.
        let failing = Task { @MainActor in try await reader.readKeyQuotaSettings() }
        #expect(await waitFor { count() == 4 })
        answer(.failure(RustBridgeError("设置读取超时")))
        await #expect(throws: RustBridgeError.self) { try await failing.value }
        #expect(reader.keyQuotaSettings.loaded && reader.keyQuotaSettings.error.isEmpty)
        #expect(reader.keyQuotaSettings.seconds == 300)
    }

    // MARK: Display

    @Test("KeyQuotaView headline, plan cells, subscriptions and statistics follow KeyQuota.tsx")
    @MainActor
    func keyQuotaDisplay() throws {
        func quota(_ json: String) throws -> KeyQuota { try Self.decode(json) }
        func plan(_ name: String, remaining: Double?, used: Double? = nil, total: Double? = nil, unit: String = "USD", unlimited: Bool = false) -> QuotaPlan {
            QuotaPlan(name: name, remaining: remaining, used: used, total: total, unit: unit, unlimited: unlimited, reset_at: nil)
        }

        #expect(KeyQuotaView.headline(nil, busy: false) == "未查询")
        #expect(KeyQuotaView.headline(nil, busy: true) == "查询中…")
        let idle = try quota(#"{"state":"idle","stale":false,"plans":[],"subscriptions":[]}"#)
        #expect(KeyQuotaView.headline(idle, busy: false) == "未查询")
        #expect(KeyQuotaView.headline(idle, busy: true) == "查询中…")
        let okEmpty = try quota(#"{"state":"ok","stale":false,"plans":[],"subscriptions":[]}"#)
        #expect(KeyQuotaView.headline(okEmpty, busy: false) == "余额未知")
        let unsupported = try quota(#"{"state":"unsupported","stale":false,"plans":[],"subscriptions":[]}"#)
        #expect(KeyQuotaView.headline(unsupported, busy: true) == "不可查询")
        let failed = try quota(#"{"state":"error","stale":false,"error":"上游限流","retry_at":1900000000,"plans":[],"subscriptions":[]}"#)
        #expect(KeyQuotaView.headline(failed, busy: false) == "查询失败")
        #expect(KeyQuotaView.errorLine(failed) == "上游限流 · \(BeijingTime.format(Date(timeIntervalSince1970: 1_900_000_000))) 后重试")
        #expect(KeyQuotaView.refreshBlocked(failed, now: Date(timeIntervalSince1970: 1_899_999_999)))
        #expect(!KeyQuotaView.refreshBlocked(failed, now: Date(timeIntervalSince1970: 1_900_000_001)))
        let disabledKey = try quota(#"{"state":"ok","stale":false,"key_status":"Key 已禁用","plans":[],"subscriptions":[]}"#)
        #expect(KeyQuotaView.headline(disabledKey, busy: false) == "Key 已禁用")

        let keyOnly = try quota(#"{"state":"ok","source":"newapi","stale":false,"plans":[{"name":"Key 额度","remaining":12.5,"used":null,"total":null,"unit":"USD","unlimited":false,"reset_at":null}],"subscriptions":[]}"#)
        #expect(KeyQuotaView.isKeyOnly(keyOnly))
        #expect(KeyQuotaView.headline(keyOnly, busy: false) == "Key 剩余 12.5 USD")
        #expect(KeyQuotaView.sourceLabel(keyOnly.source) == "New API")
        let keyUnlimited = try quota(#"{"state":"ok","source":"newapi","stale":false,"plans":[{"name":"Key 额度","remaining":null,"used":null,"total":null,"unit":"USD","unlimited":true,"reset_at":null}],"subscriptions":[]}"#)
        #expect(KeyQuotaView.headline(keyUnlimited, busy: false) == "Key 配额无限制")
        let wallet = try quota(#"{"state":"ok","source":"sub2api","stale":false,"plans":[{"name":"钱包余额","remaining":1234.5678,"used":null,"total":null,"unit":"USD","unlimited":false,"reset_at":null}],"subscriptions":[]}"#)
        #expect(!KeyQuotaView.isKeyOnly(wallet))
        #expect(KeyQuotaView.headline(wallet, busy: false) == "剩余 1,234.568 USD")
        #expect(KeyQuotaView.sourceLabel(wallet.source) == "Sub2API")
        let unknownRemaining = try quota(#"{"state":"ok","source":"sub2api","stale":false,"plans":[{"name":"日额度","remaining":null,"used":1,"total":null,"unit":"USD","unlimited":false,"reset_at":null}],"subscriptions":[]}"#)
        #expect(KeyQuotaView.headline(unknownRemaining, busy: false) == "剩余 未返回剩余额度")

        // Missing values, real zeros and unlimited plans stay distinct.
        let partial = plan("日额度", remaining: nil, used: 0, total: nil)
        #expect(KeyQuotaView.planRemaining(partial, sharedUnit: "USD") == "—")
        #expect(KeyQuotaView.planUsage(partial, sharedUnit: "USD") == "0 / —")
        let unlimited = plan("月额度", remaining: nil, used: 3, total: nil, unit: "次", unlimited: true)
        #expect(KeyQuotaView.planRemaining(unlimited, sharedUnit: nil) == "无限制")
        #expect(KeyQuotaView.planUsage(unlimited, sharedUnit: nil) == "3 次 / ∞")
        #expect(KeyQuotaView.sharedUnit([partial, unlimited]) == nil)
        #expect(KeyQuotaView.sharedUnit([partial, plan("周额度", remaining: 2)]) == "USD")
        #expect(KeyQuotaView.compact(nil) == "—")
        #expect(KeyQuotaView.compact(0) == "0")
        #expect(KeyQuotaView.compact(2) == "2")
        #expect(KeyQuotaView.compact(1_500) == "1.5K")
        #expect(KeyQuotaView.compact(2_500_000) == "2.5M")
        #expect(KeyQuotaView.compact(1_234_567_890) == "1.235B")

        // A single Sub2API subscription is not listed twice.
        let subscribed = try quota(#"""
        {"state":"ok","source":"sub2api","stale":false,
         "plans":[{"name":"Pro","remaining":5,"used":null,"total":null,"unit":"USD","unlimited":false,"reset_at":null},
                  {"name":"日额度","remaining":1,"used":4,"total":5,"unit":"USD","unlimited":false,"reset_at":null},
                  {"name":"周额度","remaining":9,"used":1,"total":10,"unit":"USD","unlimited":false,"reset_at":null}],
         "subscriptions":[{"name":"Pro","status":"active","active":true,"expires_at":null,
                           "plans":[{"name":"日额度","remaining":1,"used":4,"total":5,"unit":"USD","unlimited":false,"reset_at":null}]}]}
        """#)
        #expect(KeyQuotaView.displayedPlans(subscribed).map(\.name) == ["周额度"])
        #expect(KeyQuotaView.displayedPlans(keyOnly).map(\.name) == ["Key 额度"])
        #expect(KeyQuotaView.subscriptionStatus(subscribed.subscriptions[0]) == nil)
        #expect(KeyQuotaView.subscriptionStatus(QuotaSubscriptionRecord(name: nil, status: "expired", active: nil, expires_at: nil, plans: [])) == "已到期")
        #expect(KeyQuotaView.subscriptionStatus(QuotaSubscriptionRecord(name: nil, status: "cancelled", active: nil, expires_at: nil, plans: [])) == "已取消")
        #expect(KeyQuotaView.subscriptionStatus(QuotaSubscriptionRecord(name: nil, status: nil, active: false, expires_at: nil, plans: [])) == "未生效")
        #expect(KeyQuotaView.subscriptionStatus(QuotaSubscriptionRecord(name: nil, status: "paused", active: nil, expires_at: nil, plans: [])) == "paused")

        let expiring = try quota(#"{"state":"ok","stale":false,"expires_at":"2026-12-31T16:00:00Z","plans":[],"subscriptions":[]}"#)
        #expect(KeyQuotaView.expiry(expiring) == BeijingTime.fullTime("2026-12-31T16:00:00Z"))
        let unixExpiry = try quota(#"{"state":"ok","stale":false,"expires_at":"2026-12-31T16:00:00Z","expires_at_unix":1900000000,"plans":[],"subscriptions":[]}"#)
        #expect(KeyQuotaView.expiry(unixExpiry) == BeijingTime.format(Date(timeIntervalSince1970: 1_900_000_000)))

        #expect(KeyQuotaView.keyReadTime(try quota(#"{"state":"ok","success_at":1900000000,"stale":false,"plans":[],"subscriptions":[]}"#)) == nil)
        #expect(KeyQuotaView.keyReadTime(try quota(#"{"state":"ok","success_at":1900000000,"key_success_at":1900000000,"stale":false,"plans":[],"subscriptions":[]}"#)) == nil)
        #expect(KeyQuotaView.keyReadTime(try quota(#"{"state":"ok","success_at":1900000000,"key_success_at":1899999760,"stale":false,"plans":[],"subscriptions":[]}"#))
            == BeijingTime.format(Date(timeIntervalSince1970: 1_899_999_760)))

        // Quick panel brief: balance, 未知／不可查询／异常, with source and update time on hover.
        let brief = QuickAccountStatusHelper.balanceBrief(UsageSummary(branch: "apikey", key_quota: keyOnly))
        #expect(brief.text == "Key 剩余 12.5 USD" && !brief.isError)
        #expect(brief.help == "来源 New API")
        let fresh = try quota(#"{"state":"ok","source":"sub2api","success_at":1900000000,"stale":false,"plans":[{"name":"钱包余额","remaining":4.75,"used":null,"total":null,"unit":"USD","unlimited":false,"reset_at":null}],"subscriptions":[]}"#)
        #expect(QuickAccountStatusHelper.balanceBrief(UsageSummary(branch: "apikey", key_quota: fresh)).help
            == "来源 Sub2API · 更新 \(BeijingTime.format(Date(timeIntervalSince1970: 1_900_000_000)))")
        #expect(QuickAccountStatusHelper.balanceBrief(nil).text == "未知")
        #expect(QuickAccountStatusHelper.balanceBrief(UsageSummary(branch: "apikey", key_quota: unsupported)).text == "不可查询")
        let failedBrief = QuickAccountStatusHelper.balanceBrief(UsageSummary(branch: "apikey", key_quota: failed))
        #expect(failedBrief.text == "异常" && failedBrief.isError)
        let staleFailure = NativeUsageReader.failedKeyQuota(keyOnly, now: 1)
        #expect(QuickAccountStatusHelper.balanceBrief(UsageSummary(branch: "apikey", key_quota: staleFailure)).text == "Key 剩余 12.5 USD · 异常")
    }

    @Test("UsageCellView prepaid, monthly, balance, window and auto reset-credit lines follow UsageCell.tsx")
    @MainActor
    func usageCellLines() throws {
        let now = try #require(BeijingTime.parseISO("2026-12-01T12:00:00Z"))
        #expect(UsageCellView.prepaidLabel(UsageSummary(branch: "native", prepaid_balance: 0)) == nil)
        #expect(UsageCellView.prepaidLabel(UsageSummary(branch: "native", prepaid_balance: 5)) == "预付 $5.00")
        #expect(UsageCellView.monthlyLabel(UsageSummary(branch: "native", monthly_limit: 0, monthly_used: 3)) == nil)
        #expect(UsageCellView.monthlyLabel(UsageSummary(branch: "native", monthly_limit: 100)) == "已用 未知 / $100.00")
        #expect(UsageCellView.monthlyLabel(UsageSummary(branch: "native", monthly_limit: 100, monthly_used: 12.5)) == "已用 $12.50 / $100.00")

        #expect(UsageCellView.balanceLabel(UsageBalanceRecord(currency: "CNY", balance: 12, observed_at: nil, status: "known"), now: now) == "余额 CNY 12.00")
        #expect(UsageCellView.balanceLabel(UsageBalanceRecord(currency: "", balance: 1.5, observed_at: nil, status: "stale"), now: now) == "余额 币种未提供 1.50 · 历史")
        #expect(UsageCellView.balanceLabel(UsageBalanceRecord(currency: "CNY", balance: 1.5, observed_at: "2026-12-01T09:00:00Z", status: "stale"), now: now) == "余额 CNY 1.50 · 3 小时前")
        #expect(UsageCellView.balanceLabel(UsageBalanceRecord(currency: "USD", balance: 2, observed_at: nil, status: "error"), now: now) == "余额 USD 2.00 · 异常")
        #expect(UsageCellView.balanceLabel(UsageBalanceRecord(currency: "USD", balance: 2, observed_at: nil, status: "unknown"), now: now) == "余额 USD 2.00 · 采集时间未知")

        let grok = UsageWindow(key: "grok_24h", label: "24h", used_percent: 10, reset_at: nil, observed_at: nil, status: "stale", estimated: true, limit: 2_000_000)
        #expect(UsageCellView.windowBadgeText(grok) == "24h（估算）")
        #expect(UsageCellView.windowStatusLabel(grok, now: now) == "历史")
        #expect(UsageCellView.windowTooltip(grok, now: now) == "历史 · 采集 暂无记录 · 24h Token 上限 2M")
        let known = UsageWindow(key: "5h", label: "5h", used_percent: 10, reset_at: "2026-12-01T13:00:00Z", observed_at: "2026-12-01T11:30:00Z")
        #expect(UsageCellView.windowTooltip(known, now: now) == "采集 12-01 19:30:00 · 重置 12-01 21:00:00")

        func credit(stage: String, outcome: String? = nil, error: String = "") -> AutoResetCreditStateRecord {
            AutoResetCreditStateRecord(
                trigger_at: nil,
                consume_deadline_at: "2026-12-01T01:00:00Z",
                verification_deadline_at: nil,
                completed_at: nil,
                outcome: outcome,
                notification_status: "delivered",
                notification_attempts: 1,
                evidence_source: "account_rate_limit",
                evidence_at: nil,
                stage: stage,
                label: outcome == nil ? "等待用卡" : "已恢复调度",
                error: error,
                next_at: nil,
                attempt_at: "2026-12-01T00:30:00Z",
                test_completed_at: "2026-12-01T00:40:00Z",
                recovered_at: nil
            )
        }
        #expect(!UsageCellView.showsAutoResetCredit(credit(stage: "manual")))
        #expect(!UsageCellView.showsAutoResetCredit(credit(stage: "closed")))
        #expect(UsageCellView.showsAutoResetCredit(credit(stage: "closed", outcome: "recovered")))
        #expect(UsageCellView.showsAutoResetCredit(credit(stage: "waiting")))
        #expect(UsageCellView.autoResetCreditSummary(credit(stage: "closed", outcome: "recovered")) == "最近用卡结果")
        #expect(UsageCellView.autoResetCreditSummary(credit(stage: "waiting")) == "等待用卡")
        #expect(UsageCellView.autoResetCreditDetails(credit(stage: "closed", outcome: "recovered")).map { $0.text } == [
            "已恢复调度",
            "结果通知已发送",
            "依据：账号限流状态",
            "用卡 \(BeijingTime.fullTime("2026-12-01T00:30:00Z"))",
            "测活 \(BeijingTime.fullTime("2026-12-01T00:40:00Z"))",
        ])
        let waiting = UsageCellView.autoResetCreditDetails(credit(stage: "waiting", error: "额度未恢复"))
        #expect(waiting.first?.text == "截止 \(BeijingTime.fullTime("2026-12-01T01:00:00Z"))")
        #expect(waiting.contains { $0.text == "额度未恢复" && $0.isError })

        let monitor = RecoveryMonitorStateRecord(status: "watching", label: "等待恢复", reason: "", next_at: "2026-12-01T02:00:00Z", attempt_count: 3, next_retry_at: "2026-12-01T03:00:00Z")
        #expect(UsageCellView.recoveryMonitorDetails(monitor) == ["已尝试 3 次", "下次 \(BeijingTime.fullTime("2026-12-01T02:00:00Z"))"])
        let monitored = Account(id: 1, name: "A", recovery_monitor: monitor, auto_reset_credit: credit(stage: "waiting"))
        #expect(!UsageCellView.showsRecoveryMonitor(monitored))
        let afterOutcome = Account(id: 1, name: "A", recovery_monitor: monitor, auto_reset_credit: credit(stage: "closed", outcome: "recovered"))
        #expect(UsageCellView.showsRecoveryMonitor(afterOutcome))
        let recovered = RecoveryMonitorStateRecord(status: "recovered", label: "已恢复", reason: "", next_at: nil, attempt_count: nil, next_retry_at: nil)
        #expect(!UsageCellView.showsRecoveryMonitor(Account(id: 1, name: "A", recovery_monitor: recovered)))
    }

    @Test("A window past its reset time drops its percentage, and a stale reading says how old it is")
    @MainActor
    func windowTimes() async throws {
        let now = try #require(BeijingTime.parseISO("2026-12-01T12:00:00Z"))
        func window(_ percent: Double? = 99, reset: String?, observed: String? = "2026-12-01T09:00:00Z", status: String = "stale") -> UsageWindow {
            UsageWindow(key: "codex_5h", label: "5h", used_percent: percent, reset_at: reset, observed_at: observed, status: status)
        }
        #expect(window(reset: "2026-12-01T12:00:00Z").hasReset(now: now))
        #expect(!window(reset: "2026-12-01T12:00:01Z").hasReset(now: now))
        #expect(!window(reset: nil).hasReset(now: now))

        // The tooltip keeps when it was read and what it said.
        let over = window(reset: "2026-12-01T11:00:00Z")
        #expect(UsageCellView.windowStatusLabel(over, now: now) == "")
        #expect(UsageCellView.windowTooltip(over, now: now) == "已重置 · 采集 12-01 17:00:00 · 原用量 99% · 重置 12-01 19:00:00")
        #expect(MiniUsageView.label(over, now: now) == "已重置")
        #expect(MiniUsageView.label(window(reset: "2026-12-01T11:00:00Z", status: "known"), now: now) == "已重置")
        let failed = window(reset: "2026-12-01T11:00:00Z", status: "error")
        #expect(UsageCellView.windowStatusLabel(failed, now: now) == "异常")
        #expect(MiniUsageView.label(failed, now: now) == "已重置!")

        let stale = window(42, reset: "2026-12-01T13:00:00Z")
        #expect(UsageCellView.windowStatusLabel(stale, now: now) == "3 小时前")
        #expect(UsageCellView.windowTooltip(stale, now: now) == "3 小时前 · 采集 12-01 17:00:00 · 重置 12-01 21:00:00")
        #expect(MiniUsageView.label(stale, now: now) == "42%*")
        #expect(MiniUsageView.label(window(nil, reset: nil, status: "unknown"), now: now) == "未知")

        let ages: [(String?, String)] = [
            (nil, "历史"), ("2026-12-01T12:00:30Z", "1 分钟前"), ("2026-12-01T11:00:01Z", "59 分钟前"),
            ("2026-12-01T11:00:00Z", "1 小时前"), ("2026-11-30T12:00:01Z", "23 小时前"), ("2026-11-30T12:00:00Z", "1 天前"),
            ("2026-11-28T00:00:00Z", "3 天前"),
        ]
        for (observed, label) in ages {
            #expect(UsageFormatting.readingAge(observed, now: now) == label)
        }
    }
}
}
