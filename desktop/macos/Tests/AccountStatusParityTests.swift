import Foundation
import os
import Testing
@testable import Sub2OpsMacOS

extension Sub2OpsMacOSTestRoot {
@Suite("Account status parity", .serialized)
struct AccountStatusParityTests {
    private static let rateLimit = AccountBlockerRecord(
        code: "rate_limit_reset_at",
        label: "限流中",
        until: "2026-12-12T10:00:00Z"
    )

    @Test("Status label lists every blocker and falls back to 暂不可调度")
    func statusLabelListsEveryBlocker() {
        let ready = Account(id: 1, name: "A", available: true)
        #expect(AccountStatusView.statusLabel(ready) == "可调度")

        let both = Account(
            id: 2,
            name: "B",
            available: false,
            blockers: [
                Self.rateLimit,
                AccountBlockerRecord(code: "schedulable", label: "调度关闭", until: nil),
            ]
        )
        #expect(AccountStatusView.statusLabel(both) == "限流中 / 调度关闭")

        let none = Account(id: 3, name: "C", status: "error", available: false)
        #expect(AccountStatusView.statusLabel(none) == "暂不可调度")
    }

    @Test("Rate-limit reason and 429 entry need a 429 with no later success")
    func rateLimitReasonAnd429Entry() {
        let limited = Account(
            id: 4,
            name: "D",
            available: false,
            blockers: [Self.rateLimit],
            last_error_at: "2026-12-12T01:02:03Z",
            last_error_id: 71,
            last_error_status: 429,
            error_message: "Too Many Requests"
        )
        #expect(AccountStatusView.showsRecentRateError(limited))
        #expect(AccountStatusView.rateLimitReason(limited)
            == "限流中；最近上游错误：HTTP 429 · 12-12 09:02:03；Too Many Requests")

        let recovered = Account(
            id: 5,
            name: "E",
            available: false,
            blockers: [Self.rateLimit],
            last_error_id: 72,
            last_error_status: 429,
            error_message: "Too Many Requests",
            success_after_error: true
        )
        #expect(!AccountStatusView.showsRecentRateError(recovered))
        #expect(AccountStatusView.rateLimitReason(recovered) == "限流中")

        let otherStatus = Account(
            id: 6,
            name: "F",
            available: false,
            blockers: [Self.rateLimit],
            last_error_id: 73,
            last_error_status: 500
        )
        #expect(!AccountStatusView.showsRecentRateError(otherStatus))

        let notLimited = Account(id: 7, name: "G", available: false, last_error_id: 74, last_error_status: 429)
        #expect(!AccountStatusView.showsRecentRateError(notLimited))
    }

    @Test("Rate-limit countdown reports unknown and elapsed times")
    func rateLimitCountdownFallbacks() {
        let now = Date(timeIntervalSince1970: 1_700_000_000)
        #expect(AccountStatusView.rateLimitRemaining(until: nil, now: now) == "时间未知")
        #expect(AccountStatusView.rateLimitRemaining(until: "not-a-time", now: now) == "时间未知")
        #expect(AccountStatusView.rateLimitRemaining(until: "2023-11-14T22:13:20Z", now: now) == "等待状态刷新")
        #expect(AccountStatusView.rateLimitRemaining(until: "2023-11-14T22:23:20Z", now: now) == "10分0秒后自动解除")
    }

    @Test("Recent error label prefers code, then status, then 上游错误")
    func recentErrorLabelFallback() {
        #expect(AccountsPageView.recentErrorLabel(Account(id: 1, name: "A", last_error_id: 1, last_error_code: "invalid_grant", last_error_status: 401)) == "invalid_grant")
        #expect(AccountsPageView.recentErrorLabel(Account(id: 2, name: "B", last_error_id: 2, last_error_code: "", last_error_status: 403)) == "HTTP 403")
        #expect(AccountsPageView.recentErrorLabel(Account(id: 3, name: "C", last_error_id: 3)) == "上游错误")
    }

    @Test("Pending badge flags confirmation before counting open work")
    func pendingBadgeLabel() {
        let queued = OperationHeader(id: "op-1", account_id: 9, account_name: "A", action: "test", status: "queued")
        let running = OperationHeader(id: "op-2", account_id: 9, account_name: "A", action: "proxy", status: "running")
        let confirm = OperationHeader(id: "op-3", account_id: 9, account_name: "A", action: "proxy", status: "needs_confirmation")
        let repeatConfirm = OperationHeader(
            id: "op-4",
            account_id: 9,
            account_name: "A",
            action: "test",
            status: "queued",
            repeat_mode: "quota_cycle",
            repeat_state: "needs_confirmation"
        )
        #expect(AccountsPageView.pendingBadgeLabel([]) == nil)
        #expect(AccountsPageView.pendingBadgeLabel([queued, running]) == "2 项待办")
        #expect(AccountsPageView.pendingBadgeLabel([queued, confirm]) == "操作需确认")
        #expect(AccountsPageView.pendingBadgeLabel([repeatConfirm]) == "操作需确认")
    }

    @Test("Scheduling parameters accept the server ranges and only explicit verification")
    func schedulingParameterRangesAndVerification() throws {
        func parsed(_ raw: String, _ action: String) -> Int? {
            try? SchedulingParametersView.parseParameter(raw, action: action).get()
        }
        #expect(parsed("10000", "load_factor") == 10_000)
        #expect(parsed("10001", "load_factor") == nil)
        #expect(parsed(" 2147483647 ", "concurrency") == 2_147_483_647)
        #expect(parsed("2147483648", "concurrency") == nil)
        #expect(parsed("0", "concurrency") == nil)
        #expect(parsed("+5", "concurrency") == nil)
        if case .failure(let error) = SchedulingParametersView.parseParameter("abc", action: "load_factor") {
            #expect(error.message == "负载因子必须是 1–10000 的整数")
        } else {
            Issue.record("non-numeric input must be rejected")
        }

        func receipt(_ json: String) throws -> OperationReceipt {
            try JSONDecoder().decode(OperationReceipt.self, from: Data(json.utf8))
        }
        #expect(SchedulingParametersView.unconfirmedWriteError(try receipt(#"{"verified":true}"#), action: "concurrency") == nil)
        #expect(SchedulingParametersView.unconfirmedWriteError(try receipt(#"{"verified":false}"#), action: "concurrency")?.message == "并发写入未确认，请刷新核对")
        #expect(SchedulingParametersView.unconfirmedWriteError(try receipt("{}"), action: "load_factor")?.message == "负载因子写入未确认，请刷新核对")
        #expect(SchedulingParametersView.unconfirmedWriteError(nil, action: "load_factor") != nil)
    }

    private static func operations(_ json: String) throws -> [OperationHeader] {
        try JSONDecoder().decode([OperationHeader].self, from: Data(json.utf8))
    }

    @MainActor
    private static func onlineStore(baseURL: String, revision: UInt64, accounts: [Account]) -> AppStore {
        let store = AppStore()
        store.applyViewState(ViewState(
            connection_revision: revision,
            connected: true,
            online: true,
            snapshot: Snapshot(observed_at: "2026-12-12T00:00:00Z", accounts: accounts),
            preferences: Preferences(base_url: baseURL)
        ))
        return store
    }

    @Test("Batch recover reports restored, unchanged, failed and unconfirmed counts")
    @MainActor
    func batchRecoverSummary() async throws {
        let items = try Self.operations(#"""
        [
          {"id":"r-1","account_id":1,"action":"recover","status":"completed","requested":{},"result":{"verified":true}},
          {"id":"r-2","account_id":2,"action":"recover","status":"completed","requested":{},"result":{"verified":true,"unchanged":true}},
          {"id":"r-3","account_id":3,"action":"recover","status":"completed","requested":{},"result":{"verified":false}},
          {"id":"r-4","account_id":4,"action":"recover","status":"failed","requested":{}},
          {"id":"r-5","account_id":5,"action":"recover","status":"needs_confirmation","requested":{}}
        ]
        """#)
        #expect(AccountsPageSession.recoverSummary(items, skipped: 2) == "已恢复 1 个 · 无需恢复 3 个 · 失败 2 个 · 待核对 1 个")
        #expect(AccountsPageSession.recoverSummary([], skipped: 0) == "已恢复 0 个 · 无需恢复 0 个 · 失败 0 个 · 待核对 0 个")

        let recoverable = Account(id: 21, name: "Limited", recoverable: true, operation_versions: ["recover": "rv"])
        let healthy = Account(id: 22, name: "Healthy", recoverable: false)
        let store = Self.onlineStore(baseURL: "https://a.example.invalid", revision: 1, accounts: [recoverable, healthy])
        let posts = OSAllocatedUnfairLock<[String]>(initialState: [])
        RustBridge.shared.setMockHandler { cmd, payload in
            guard cmd == "api_request" else { return "null" }
            if payload.contains("/account-operations/batch") {
                posts.withLock { $0.append(payload) }
                return #"{"batch_id":"r-batch","pending":0,"items":[{"id":"r-21","account_id":21,"action":"recover","status":"completed","requested":{},"result":{"verified":true}}]}"#
            }
            return #"{"pending":0,"items":[]}"#
        }
        defer {
            store.stop()
            RustBridge.shared.setMockHandler(nil)
        }
        let session = AccountsPageSession()
        await session.runBatchRecover([recoverable, healthy], store: store)
        let sent = posts.withLock { $0 }
        #expect(sent.count == 1)
        #expect(sent.first?.contains(#""account_id":21"#) == true)
        #expect(sent.first?.contains(#""account_id":22"#) == false)
        #expect(store.toast == "已恢复 1 个 · 无需恢复 1 个 · 失败 0 个 · 待核对 0 个")
        #expect(!session.recoverBusy)
    }

    @Test("Saved batch state uses the React storage key and drops data outside the contract")
    func savedConnectionBatchValidation() {
        #expect(AccountsPageSession.connectionBatchStorageKey(baseURL: "https://a.example.invalid/sub2ops")
            == "sub2ops-connection-batch-899839e0371da147")
        #expect(AccountsPageSession.connectionBatchStorageKey(baseURL: "https://例子.example.invalid")
            == "sub2ops-connection-batch-81561db7d6170f0c")

        func decode(_ json: String) -> SavedConnectionBatch {
            AccountsPageSession.decodeSavedConnectionBatch(Data(json.utf8))
        }
        let id = String(repeating: "c", count: 32)
        let version = String(repeating: "d", count: 64)
        #expect(decode(#"{"batchId":"\#(id)","visible":false}"#) == SavedConnectionBatch(batchId: id, visible: false))
        #expect(decode(#"{"batchId":"\#(id)"}"#) == SavedConnectionBatch(batchId: id, visible: true))
        #expect(decode(#"{"batchId":"not-a-batch"}"#) == SavedConnectionBatch())
        let target = #"[{"account_id":3,"expected_version":"\#(version)"}]"#
        #expect(decode(#"{"request":{"action":"test","request_id":"0123456789abcdef","accounts":\#(target)}}"#).request?.request_id == "0123456789abcdef")
        #expect(decode(#"{"request":{"action":"recover","request_id":"0123456789abcdef","accounts":\#(target)}}"#) == SavedConnectionBatch())
        #expect(decode(#"{"request":{"action":"test","request_id":"short","accounts":\#(target)}}"#) == SavedConnectionBatch())
        #expect(decode(#"{"request":{"action":"test","request_id":"0123456789abcdef","accounts":[{"account_id":3,"expected_version":"v1"}]}}"#) == SavedConnectionBatch())
        #expect(decode(#"{"request":{"action":"test","request_id":"0123456789abcdef","accounts":[]}}"#) == SavedConnectionBatch())
        #expect(decode("not json") == SavedConnectionBatch())
        #expect(AccountsPageSession.decodeSavedConnectionBatch(nil) == SavedConnectionBatch())
    }

    /// Emptying a suite leaves its property list behind; it is deleted once that write has landed.
    private static func removeDefaults(_ defaults: UserDefaults, suite: String) {
        defaults.removePersistentDomain(forName: suite)
        defaults.synchronize()
        let file = URL.libraryDirectory.appending(path: "Preferences/\(suite).plist")
        try? FileManager.default.removeItem(at: file)
    }

    @Test("Batch connection test keeps submission, batch and visibility per instance across restarts")
    @MainActor
    func connectionBatchPersistence() async throws {
        let suite = "sub2ops-status-parity-\(UUID().uuidString)"
        let defaults = try #require(UserDefaults(suiteName: suite))
        let version = String(repeating: "a", count: 64)
        let account = Account(id: 11, name: "Codex", operation_versions: ["test": version])
        let store = Self.onlineStore(baseURL: "https://a.example.invalid/sub2ops", revision: 1, accounts: [account])
        let batchId = String(repeating: "b", count: 32)
        let posts = OSAllocatedUnfairLock<[String]>(initialState: [])
        let postFails = OSAllocatedUnfairLock(initialState: true)
        let runningReads = OSAllocatedUnfairLock(initialState: 0)
        RustBridge.shared.setMockHandler { cmd, payload in
            guard cmd == "api_request" else { return "null" }
            if payload.contains("/account-operations/batch") {
                posts.withLock { $0.append(payload) }
                if postFails.withLock({ $0 }) { throw RustBridgeError("网络中断") }
                return #"{"batch_id":"\#(batchId)","pending":1,"items":[{"id":"t-1","account_id":11,"account_name":"Codex","action":"test","status":"running","requested":{}}]}"#
            }
            if payload.contains("batch_id=\(batchId)") {
                let running = runningReads.withLock { reads -> Bool in
                    guard reads > 0 else { return false }
                    reads -= 1
                    return true
                }
                if running {
                    return #"{"pending":1,"items":[{"id":"t-1","account_id":11,"account_name":"Codex","action":"test","status":"running","requested":{}}]}"#
                }
                return #"{"pending":0,"items":[{"id":"t-1","account_id":11,"account_name":"Codex","action":"test","status":"completed","requested":{},"result":{"success":true}}]}"#
            }
            return #"{"pending":0,"items":[]}"#
        }
        defer {
            store.stop()
            RustBridge.shared.setMockHandler(nil)
            Self.removeDefaults(defaults, suite: suite)
        }
        let key = store.connectionKey
        let storageKey = AccountsPageSession.connectionBatchStorageKey(baseURL: "https://a.example.invalid/sub2ops")
        func saved() -> SavedConnectionBatch {
            AccountsPageSession.decodeSavedConnectionBatch(defaults.data(forKey: storageKey))
        }

        // The submission is saved before sending and survives a failed send.
        let session = AccountsPageSession(defaults: defaults)
        await session.startBatchConnectionTest([account], store: store)
        let request = try #require(saved().request)
        #expect(request.accounts == [.init(account_id: 11, expected_version: version)])
        #expect(session.connectionBatchError == "网络中断")
        #expect(session.connectionBatchRetryLabel == "恢复提交结果")
        #expect(session.connectionBatchBusy)
        #expect(!session.canDismissConnectionBatch)
        #expect(session.bannerBatch(for: key) == nil)

        // A restart offers to recover it and resends the same request_id.
        let restarted = AccountsPageSession(defaults: defaults)
        restarted.bindConnectionBatch(store: store)
        #expect(restarted.connectionBatchSubmission == request)
        #expect(restarted.connectionBatchError == "上次提交结果未确认，请恢复提交结果")
        postFails.withLock { $0 = false }
        await restarted.retryConnectionBatch(store: store)
        let sent = posts.withLock { $0 }
        #expect(sent.count == 2)
        #expect(sent.allSatisfy { $0.contains(request.request_id) })
        #expect(restarted.connectionBatchSubmission == nil)
        #expect(saved() == SavedConnectionBatch(batchId: batchId, visible: true))

        await restarted.syncConnectionBatch(store: store)
        #expect(restarted.connectionBatch?.items.first?.status == "completed")
        #expect(restarted.bannerBatch(for: key)?.batch_id == batchId)
        #expect(!restarted.connectionBatchBusy)

        // Closing only hides the result and is remembered; the batch itself stays.
        restarted.dismissConnectionBatch()
        #expect(!restarted.connectionBatchVisible)
        #expect(restarted.bannerBatch(for: key) == nil)
        #expect(restarted.connectionBatch?.batch_id == batchId)
        #expect(saved() == SavedConnectionBatch(batchId: batchId, visible: false))

        // A later launch keeps the finished batch hidden; only a new batch shows again.
        let relaunched = AccountsPageSession(defaults: defaults)
        await relaunched.syncConnectionBatch(store: store)
        #expect(relaunched.connectionBatch?.batch_id == batchId)
        #expect(!relaunched.connectionBatchVisible)
        #expect(relaunched.bannerBatch(for: key) == nil)
        await relaunched.startBatchConnectionTest([account], store: store)
        #expect(relaunched.connectionBatchVisible)
        #expect(relaunched.bannerBatch(for: key)?.batch_id == batchId)
        #expect(saved() == SavedConnectionBatch(batchId: batchId, visible: true))

        // Restoring shows a batch only while it still runs and was not closed.
        runningReads.withLock { $0 = 1 }
        let whileRunning = AccountsPageSession(defaults: defaults)
        await whileRunning.syncConnectionBatch(store: store)
        #expect(whileRunning.connectionBatchVisible)
        #expect(whileRunning.connectionBatch?.items.first?.status == "completed")
        whileRunning.dismissConnectionBatch()
        runningReads.withLock { $0 = 1 }
        let closedWhileRunning = AccountsPageSession(defaults: defaults)
        await closedWhileRunning.syncConnectionBatch(store: store)
        #expect(!closedWhileRunning.connectionBatchVisible)
        #expect(closedWhileRunning.connectionBatch?.items.first?.status == "completed")

        // Another instance sees nothing from this one.
        store.applyViewState(ViewState(
            connection_revision: 2,
            connected: true,
            online: true,
            snapshot: Snapshot(observed_at: "2026-12-12T00:01:00Z", accounts: [account]),
            preferences: Preferences(base_url: "https://b.example.invalid")
        ))
        #expect(relaunched.bannerBatch(for: store.connectionKey) == nil)
        relaunched.bindConnectionBatch(store: store)
        #expect(relaunched.connectionBatch == nil)
        #expect(relaunched.connectionBatchId == nil)
        #expect(relaunched.connectionBatchSubmission == nil)
    }

    @Test("Batch connection test refuses more than 1000 accounts before submitting")
    @MainActor
    func connectionBatchLimit() async throws {
        let suite = "sub2ops-status-parity-\(UUID().uuidString)"
        let defaults = try #require(UserDefaults(suiteName: suite))
        let accounts = (1...1001).map { Account(id: $0, name: "A\($0)") }
        let store = Self.onlineStore(baseURL: "https://a.example.invalid", revision: 1, accounts: accounts)
        let posts = OSAllocatedUnfairLock(initialState: 0)
        RustBridge.shared.setMockHandler { cmd, payload in
            if cmd == "api_request", payload.contains("/account-operations/batch") {
                posts.withLock { $0 += 1 }
            }
            return "null"
        }
        defer {
            store.stop()
            RustBridge.shared.setMockHandler(nil)
            Self.removeDefaults(defaults, suite: suite)
        }
        let session = AccountsPageSession(defaults: defaults)
        await session.startBatchConnectionTest(accounts, store: store)
        #expect(session.connectionBatchError == "每批最多测试 1000 个账号")
        #expect(posts.withLock { $0 } == 0)
        #expect(session.connectionBatchRetryLabel == nil)
        session.dismissConnectionBatch()
        #expect(session.connectionBatchError.isEmpty)
        #expect(session.connectionBatchStatusText == nil)
    }

    @Test("A pruned batch (HTTP 404) is forgotten, a transient read error stays retryable and only blocks 测试连接")
    @MainActor
    func prunedConnectionBatchIsForgotten() async throws {
        let suite = "sub2ops-status-parity-\(UUID().uuidString)"
        let defaults = try #require(UserDefaults(suiteName: suite))
        let version = String(repeating: "a", count: 64)
        let account = Account(id: 31, name: "Codex", recoverable: true, operation_versions: ["test": version, "recover": "rv"])
        let store = Self.onlineStore(baseURL: "https://a.example.invalid", revision: 1, accounts: [account])
        let prunedId = String(repeating: "e", count: 32)
        let freshId = String(repeating: "f", count: 32)
        let storageKey = AccountsPageSession.connectionBatchStorageKey(baseURL: "https://a.example.invalid")
        defaults.set(try JSONEncoder().encode(SavedConnectionBatch(batchId: prunedId, visible: false)), forKey: storageKey)
        let pruned = OSAllocatedUnfairLock(initialState: false)
        let testPosts = OSAllocatedUnfairLock(initialState: 0)
        let recoverPosts = OSAllocatedUnfairLock(initialState: 0)
        RustBridge.shared.setMockHandler { cmd, payload in
            guard cmd == "api_request" else { return "null" }
            if payload.contains("batch_id=\(prunedId)") {
                if pruned.withLock({ $0 }) {
                    throw RustBridgeError(failure: BridgeFailure(code: "http_error", status: 404, message: "批量操作不存在", request_id: nil))
                }
                throw RustBridgeError("网络中断")
            }
            if payload.contains("/account-operations/batch"), payload.contains(#""action":"recover""#) {
                recoverPosts.withLock { $0 += 1 }
                return #"{"batch_id":"r-batch","pending":0,"items":[{"id":"r-31","account_id":31,"action":"recover","status":"completed","requested":{},"result":{"verified":true}}]}"#
            }
            if payload.contains("/account-operations/batch") {
                testPosts.withLock { $0 += 1 }
                return #"{"batch_id":"\#(freshId)","pending":1,"items":[{"id":"t-31","account_id":31,"action":"test","status":"running","requested":{}}]}"#
            }
            return #"{"pending":0,"items":[]}"#
        }
        defer {
            store.stop()
            RustBridge.shared.setMockHandler(nil)
            Self.removeDefaults(defaults, suite: suite)
        }

        // A transient failure keeps the saved batch and offers 重新读取; recover still runs.
        let session = AccountsPageSession(defaults: defaults)
        await session.syncConnectionBatch(store: store)
        #expect(session.connectionBatchError == "网络中断")
        #expect(session.connectionBatchRetryLabel == "重新读取")
        #expect(session.connectionBatchBusy)
        #expect(!session.canDismissConnectionBatch)
        #expect(defaults.data(forKey: storageKey) != nil)
        await session.runBatchRecover([account], store: store)
        #expect(recoverPosts.withLock { $0 } == 1)
        #expect(!session.recoverBusy)

        // The server no longer has the batch: drop it and allow a new test.
        pruned.withLock { $0 = true }
        await session.retryConnectionBatch(store: store)
        await session.syncConnectionBatch(store: store)
        #expect(session.connectionBatchId == nil)
        #expect(session.connectionBatchError.isEmpty)
        #expect(session.connectionBatchStatusText == nil)
        #expect(!session.connectionBatchBusy)
        #expect(defaults.data(forKey: storageKey) == nil)
        await session.startBatchConnectionTest([account], store: store)
        #expect(testPosts.withLock { $0 } == 1)
        #expect(session.connectionBatchId == freshId)

        // A restart restores the new batch, not the pruned one.
        let relaunched = AccountsPageSession(defaults: defaults)
        relaunched.bindConnectionBatch(store: store)
        #expect(relaunched.connectionBatchId == freshId)
    }
}
}
