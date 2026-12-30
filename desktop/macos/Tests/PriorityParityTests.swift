import CoreGraphics
import Foundation
import os
import Testing
@testable import Sub2OpsMacOS

extension Sub2OpsMacOSTestRoot {
@Suite("Priority and group parity", .serialized)
struct PriorityParityTests {
    @MainActor
    private func waitFor(_ condition: () -> Bool) async -> Bool {
        let deadline = ContinuousClock.now + .seconds(3)
        while !condition() && ContinuousClock.now < deadline {
            try? await Task.sleep(for: .milliseconds(5))
        }
        return condition()
    }

    private func state(revision: UInt64, accounts: [Account], baseUrl: String = "https://a.example.invalid") -> ViewState {
        ViewState(
            connection_revision: 1,
            snapshot_revision: revision,
            connected: true,
            online: false,
            snapshot: Snapshot(observed_at: "2026-12-01T00:00:0\(revision % 10)Z", accounts: accounts),
            preferences: Preferences(base_url: baseUrl, connections: [])
        )
    }

    private func job(
        _ id: String,
        status: String,
        scheduledAt: String? = nil,
        nextRetryAt: String? = nil,
        startedAt: String? = nil,
        attempts: Int? = nil,
        repeatState: String? = nil,
        nextEvent: Int? = nil,
        events: [TestEvent]? = nil
    ) -> OperationHeader {
        OperationHeader(
            id: id, account_id: 1, action: "test", status: status, account_name: "A", batch_id: "b1",
            reason: nil, started_at: startedAt, scheduled_at: scheduledAt, updated_at: nil, created_at: nil,
            completed_at: nil, next_retry_at: nextRetryAt, repeat: nil, repeat_series_id: nil,
            repeat_state: repeatState, repeat_reason: nil, next_operation_id: nil, previous_operation_id: nil,
            execution_mode: nil, dispatch_id: nil, attempt_count: attempts, next_event: nextEvent,
            parent_account_id: nil, child_account_ids: nil, native_target: nil, requested: .empty,
            current: nil, result: nil, events: events
        )
    }

    @Test("The operation list polls fast only for work that can change within 15 seconds")
    func operationsChangeSoonRule() {
        let now = Date(timeIntervalSince1970: 1_800_000_000)
        func iso(_ offset: TimeInterval) -> String {
            ISO8601DateFormatter().string(from: now.addingTimeInterval(offset))
        }
        #expect(OperationStore.changeSoon([job("r", status: "running")], now: now))
        #expect(OperationStore.changeSoon([job("c", status: "checking")], now: now))
        #expect(OperationStore.changeSoon([job("q", status: "queued")], now: now))
        #expect(OperationStore.changeSoon([job("q", status: "queued", scheduledAt: iso(10))], now: now))
        #expect(!OperationStore.changeSoon([job("q", status: "queued", scheduledAt: iso(3600))], now: now))
        // A retry time wins over the original reservation time.
        #expect(OperationStore.changeSoon([job("q", status: "queued", scheduledAt: iso(3600), nextRetryAt: iso(5))], now: now))
        #expect(!OperationStore.changeSoon([job("q", status: "queued", scheduledAt: iso(5), nextRetryAt: iso(600))], now: now))
        #expect(OperationStore.changeSoon([job("cycle", status: "completed", repeatState: "active")], now: now))
        #expect(!OperationStore.changeSoon([job("done", status: "completed"), job("f", status: "failed")], now: now))
    }

    @Test("Following an operation or a batch counts start, retries and any summary change as progress")
    func operationProgressDetection() {
        let queued = job("a", status: "queued", attempts: 1, nextEvent: 0)
        #expect(!OperationStore.operationProgressed(from: queued, to: queued))
        #expect(!OperationStore.operationProgressed(from: queued, to: job("a", status: "queued", attempts: 1)))
        #expect(OperationStore.operationProgressed(from: queued, to: job("a", status: "queued", startedAt: "2026-12-01T00:00:00Z", attempts: 1, nextEvent: 0)))
        #expect(OperationStore.operationProgressed(from: queued, to: job("a", status: "queued", attempts: 2, nextEvent: 0)))
        #expect(OperationStore.operationProgressed(from: queued, to: job("a", status: "running", attempts: 1, nextEvent: 0)))

        let batch = BatchHeader(batch_id: "b1", items: [queued, job("b", status: "queued")], pending: 2)
        #expect(!OperationStore.batchProgressed(from: batch, to: batch))
        let retried = BatchHeader(batch_id: "b1", items: [job("a", status: "queued", nextRetryAt: "2026-12-01T00:01:00Z", attempts: 1, nextEvent: 0), job("b", status: "queued")], pending: 2)
        #expect(OperationStore.batchProgressed(from: batch, to: retried))
        let shrunk = BatchHeader(batch_id: "b1", items: [queued], pending: 2)
        #expect(OperationStore.batchProgressed(from: batch, to: shrunk))
    }

    @Test("A request ID is reused while the submitted content is unchanged")
    func idempotentRequestReuse() {
        let signature = IdempotentRequest.signature(of: .object(["platform": .string("openai"), "ids": .array([.int(2), .int(1)])]))
        let reordered = IdempotentRequest.signature(of: .object(["ids": .array([.int(2), .int(1)]), "platform": .string("openai")]))
        #expect(signature == reordered)
        let first = IdempotentRequest.reusing(nil, signature: signature)
        #expect(IdempotentRequest.reusing(first, signature: reordered).id == first.id)
        let changed = IdempotentRequest.signature(of: .object(["platform": .string("openai"), "ids": .array([.int(1), .int(2)])]))
        let second = IdempotentRequest.reusing(first, signature: changed)
        #expect(second.id != first.id)
        #expect(second.signature == changed)
    }

    @Test("Schedule toggles lock each account on its own, so different accounts run side by side")
    @MainActor
    func scheduleTogglesLockPerAccount() async throws {
        let posts = OSAllocatedUnfairLock(initialState: [Int]())
        RustBridge.shared.setMockHandler { cmd, payload in
            guard cmd == "api_request" else { return "null" }
            for id in [1, 2] where payload.contains("\"/accounts/\(id)/operations\"") {
                posts.withLock { $0.append(id) }
                try await Task.sleep(for: .milliseconds(150))
                return #"{"id":"op-\#(id)","account_id":\#(id),"action":"schedulable","status":"completed","requested":{},"result":{"verified":true}}"#
            }
            return #"{"pending":0,"items":[]}"#
        }
        let store = AppStore()
        defer {
            store.stop()
            RustBridge.shared.setMockHandler(nil)
        }
        let first = Account(id: 1, name: "A", operation_versions: ["schedulable": "v1"])
        let second = Account(id: 2, name: "B", operation_versions: ["schedulable": "v1"])
        func online(revision: UInt64, accounts: [Account]) -> ViewState {
            var next = state(revision: revision, accounts: accounts)
            next.online = true
            return next
        }
        store.applyViewState(online(revision: 1, accounts: [first, second]))

        let a = Task { await store.toggleSchedulable(first) }
        let b = Task { await store.toggleSchedulable(second) }
        #expect(await waitFor { store.busyScheduleAccountIds == [1, 2] })
        // A second toggle of an account that is still being written is ignored.
        await store.toggleSchedulable(first)
        await a.value
        await b.value

        #expect(posts.withLock { $0.sorted() } == [1, 2])
        // Each is released by the snapshot that has its own new value.
        #expect(store.busyScheduleAccountIds == [1, 2])
        let firstOff = Account(id: 1, name: "A", schedulable: false, operation_versions: ["schedulable": "v2"])
        let secondOff = Account(id: 2, name: "B", schedulable: false, operation_versions: ["schedulable": "v2"])
        store.applyViewState(online(revision: 2, accounts: [firstOff, second]))
        #expect(store.busyScheduleAccountIds == [2])
        store.applyViewState(online(revision: 3, accounts: [firstOff, secondOff]))
        #expect(store.busyScheduleAccountIds.isEmpty)
    }

    @Test("Deleted accounts stay out of the account list until a snapshot no longer lists them")
    @MainActor
    func deletedAccountsHiddenUntilSnapshotDropsThem() {
        let store = AppStore()
        defer { store.stop() }
        let all = [Account(id: 1, name: "A"), Account(id: 2, name: "B"), Account(id: 3, name: "C")]
        store.applyViewState(state(revision: 1, accounts: all))
        let revision = store.accountsRevision

        store.notifyDeletedAccounts([2, 3])
        #expect(store.accounts.map(\.id) == [1])
        #expect(store.accountById[2] == nil && store.accountById[3] == nil)
        #expect(store.accountsRevision != revision)
        #expect(store.lastDeletedAccountIds == [2, 3])

        // A snapshot read before the deletion landed still lists them.
        store.applyViewState(state(revision: 2, accounts: all))
        #expect(store.accounts.map(\.id) == [1])

        // Account 2 is gone upstream, account 3 is still listed and stays hidden.
        store.applyViewState(state(revision: 3, accounts: [all[0], all[2]]))
        #expect(store.removedAccountIds == [3])
        #expect(store.accounts.map(\.id) == [1])

        // Once no longer tracked, an account with that ID shows again.
        store.applyViewState(state(revision: 4, accounts: [all[0], all[1]]))
        #expect(store.removedAccountIds.isEmpty)
        #expect(store.accounts.map(\.id) == [1, 2])

        // Another connection does not inherit the hidden IDs.
        store.notifyDeletedAccounts([2])
        #expect(store.accounts.map(\.id) == [1])
        store.applyViewState(state(revision: 5, accounts: [all[0], all[1]], baseUrl: "https://b.example.invalid"))
        #expect(store.removedAccountIds.isEmpty)
        #expect(store.accounts.map(\.id) == [1, 2])
    }

    private func task(
        _ id: String,
        status: String,
        reason: String = "",
        verified: Int = 0,
        total: Int = 3,
        platform: String = "openai",
        targets: [(id: Int, priority: Int)]? = nil
    ) -> PriorityTask {
        PriorityTask(
            id: id, status: status, cancel_requested: false, reason: reason, total: total, change_count: total,
            verified_count: verified, created_at: "", updated_at: "", completed_at: nil, platform: platform,
            base: 1, parallelism: nil, waiting_reason: "", waiting_account_ids: [],
            items: targets?.map {
                PriorityItemReply(
                    account_id: $0.id, account_name: "#\($0.id)", original_priority: $0.id, target_priority: $0.priority,
                    observed_priority: nil, status: "verified", platform: platform
                )
            }
        )
    }

    private let accounts = [
        PriorityAccount(id: 1, name: "A", platform: "openai", priority: 1),
        PriorityAccount(id: 2, name: "B", platform: "openai", priority: 2),
        PriorityAccount(id: 3, name: "C", platform: "openai", priority: 3),
    ]

    @Test("Re-checking keeps the target order while the platform has the same accounts")
    func reprepareKeepsTargetOrder() {
        let group = PriorityPlatformGroup(platform: "openai", items: accounts, version: "v2", parallelism: 1)
        let checked = "已重新读取实际优先级，请核对后应用"

        // A conflicting draft keeps its order and moves to the new version.
        let draft = PriorityPlatformDraft(ids: [3, 1, 2], version: "v1", accounts: Array(accounts.prefix(2)), parallelism: 1)
        let fromDraft = PriorityDraftLogic.reprepare(previous: draft, group: group, task: nil)
        #expect(fromDraft.draft?.ids == [3, 1, 2])
        #expect(fromDraft.draft?.version == "v2")
        #expect(fromDraft.draft?.accounts == accounts)
        #expect(fromDraft.notice == checked)

        // Without a draft, the finished task's items give the order.
        let finished = task("t1", status: "needs_confirmation", targets: [(2, 1), (3, 2), (1, 3)])
        let fromTask = PriorityDraftLogic.reprepare(previous: nil, group: group, task: finished)
        #expect(fromTask.draft?.ids == [2, 3, 1])
        #expect(fromTask.draft?.slots == nil)
        #expect(fromTask.notice == checked)

        // With ties, the slots follow the task's target priorities.
        let tied = PriorityPlatformGroup(platform: "openai", items: accounts, version: "v2", parallelism: 2)
        let tiedTask = task("t2", status: "failed", targets: [(1, 1), (2, 1), (3, 2)])
        let fromTies = PriorityDraftLogic.reprepare(previous: nil, group: tied, task: tiedTask)
        #expect(fromTies.draft?.parallelism == 2)
        #expect(fromTies.draft?.slots == [
            PrioritySlot(priority: 1, id: 1), PrioritySlot(priority: 1, id: 2),
            PrioritySlot(priority: 2, id: 3), PrioritySlot(priority: 2, id: nil),
            PrioritySlot(priority: 3, id: nil), PrioritySlot(priority: 3, id: nil),
        ])

        // A different account set starts again from the current priorities.
        let shrunk = PriorityPlatformGroup(platform: "openai", items: Array(accounts.prefix(2)), version: "v3", parallelism: 1)
        let changed = PriorityDraftLogic.reprepare(previous: nil, group: shrunk, task: finished)
        #expect(changed.draft == nil)
        #expect(changed.notice == "账号集合已变化，已按当前优先级重新准备")

        let nothing = PriorityDraftLogic.reprepare(previous: nil, group: group, task: nil)
        #expect(nothing.draft == nil)
        #expect(nothing.notice == checked)
    }

    @Test("Re-checking after the tie width dropped from 2 to 1 renumbers the draft's order one account per level")
    func reprepareAfterTieWidthDropped() {
        let tiedSlots = [
            PrioritySlot(priority: 1, id: 3), PrioritySlot(priority: 1, id: 1),
            PrioritySlot(priority: 2, id: 2), PrioritySlot(priority: 2, id: nil),
            PrioritySlot(priority: 3, id: nil), PrioritySlot(priority: 3, id: nil),
        ]
        let draft = PriorityPlatformDraft(ids: [3, 1, 2], version: "v1", accounts: accounts, parallelism: 2, slots: tiedSlots)

        let sameWidth = PriorityPlatformGroup(platform: "openai", items: accounts, version: "v2", parallelism: 2)
        #expect(PriorityDraftLogic.reprepare(previous: draft, group: sameWidth, task: nil).draft?.slots == tiedSlots)

        let single = PriorityPlatformGroup(platform: "openai", items: accounts, version: "v2", parallelism: 1)
        let rebuilt = PriorityDraftLogic.reprepare(previous: draft, group: single, task: nil).draft
        #expect(rebuilt?.parallelism == 1)
        #expect(rebuilt?.slots == nil)
        #expect(rebuilt?.ids == [3, 1, 2])
        #expect(rebuilt?.version == "v2")
    }

    @Test("Re-checking after the tie width rose from 1 to 2 lays the draft's order out in tie slots")
    func reprepareAfterTieWidthRose() {
        let draft = PriorityPlatformDraft(ids: [3, 1, 2], version: "v1", accounts: accounts, parallelism: 1)
        let tied = PriorityPlatformGroup(platform: "openai", items: accounts, version: "v2", parallelism: 2)
        let rebuilt = PriorityDraftLogic.reprepare(previous: draft, group: tied, task: nil).draft
        #expect(rebuilt?.parallelism == 2)
        #expect(rebuilt?.ids == [3, 1, 2])
        #expect(rebuilt?.slots == [
            PrioritySlot(priority: 1, id: 3), PrioritySlot(priority: 1, id: nil),
            PrioritySlot(priority: 2, id: 1), PrioritySlot(priority: 2, id: nil),
            PrioritySlot(priority: 3, id: 2), PrioritySlot(priority: 3, id: nil),
            PrioritySlot(priority: 4, id: nil), PrioritySlot(priority: 4, id: nil),
        ])
    }

    @Test("A finished task's result names its status and the server's reason")
    func taskResultMessages() {
        #expect(PrioritiesPageView.taskResultMessage(task("t", status: "completed", verified: 3)) == "全部已确认 · 3/3 已确认")
        #expect(
            PrioritiesPageView.taskResultMessage(task("t", status: "failed", reason: "上游拒绝修改", verified: 1))
                == "保存失败 · 1/3 已确认 · 上游拒绝修改"
        )
        #expect(PrioritiesPageView.taskResultMessage(task("t", status: "cancelled", reason: "已停止", verified: 2)) == "已停止 · 2/3 已确认")
        #expect(PrioritiesPageView.taskResultMessage(task("t", status: "superseded")) == "待核对 · 0/3 已确认")
    }

    @Test("A task that finished while the page was away is found in the next read")
    func finishedTaskDetection() {
        let running = task("t1", status: "running")
        let done = task("t1", status: "needs_confirmation", reason: "账号版本已变化", verified: 2)
        let loaded = PriorityViewEnvelope(platforms: [
            PriorityPlatformGroup(platform: "openai", items: accounts, last_task: done),
            PriorityPlatformGroup(platform: "grok", items: [], last_task: task("t0", status: "completed", platform: "grok")),
        ])
        #expect(loaded.finishedTask(previous: running) == done)
        #expect(loaded.finishedTask(previous: nil) == nil)
        #expect(loaded.finishedTask(previous: done) == nil)
        #expect(loaded.finishedTask(previous: task("t9", status: "queued")) == nil)
        let stillRunning = PriorityViewEnvelope(platforms: [
            PriorityPlatformGroup(platform: "openai", items: accounts, last_task: running),
        ])
        #expect(stillRunning.finishedTask(previous: running) == nil)

        // A task reply becomes its platform's latest task; a finished one clears the active task.
        let active = PriorityViewEnvelope(platforms: loaded.platforms, active_task: running)
        let progressed = active.updatingTask(task("t1", status: "checking", verified: 1))
        #expect(progressed.active_task?.status == "checking")
        #expect(progressed.platforms.first?.last_task?.status == "checking")
        let ended = active.updatingTask(done)
        #expect(ended.active_task == nil)
        #expect(ended.platforms.first?.last_task == done)
        #expect(ended.platforms.last?.last_task?.id == "t0")
    }

    @Test("A priority list asked for before a newer one is dropped when it arrives last")
    @MainActor
    func supersededPriorityReadIsDropped() async {
        /// The task each reply names is followed by the page, which tells the shown reply apart.
        let lists = ["old", "new"].map { id in
            let running = task(id, status: "running")
            return PriorityViewEnvelope(
                platforms: [PriorityPlatformGroup(platform: "openai", items: accounts, last_task: running)],
                active_task: running
            )
        }
        let encoder = JSONEncoder()
        let replies = lists.map { String(decoding: try! encoder.encode($0), as: UTF8.self) }
        let tasks = lists.map { String(decoding: try! encoder.encode($0.active_task), as: UTF8.self) }
        let reads = OSAllocatedUnfairLock(initialState: 0)
        let first = OSAllocatedUnfairLock<CheckedContinuation<Void, Never>?>(initialState: nil)
        let followed = OSAllocatedUnfairLock(initialState: [String]())
        RustBridge.shared.setMockHandler { _, payload in
            for (id, body) in zip(["old", "new"], tasks) where payload.contains("/account-priority-orders/\(id)") {
                followed.withLock { $0.append(id) }
                return body
            }
            guard payload.contains("/account-priorities") else { return "null" }
            if reads.withLock({ $0 += 1; return $0 }) == 1 {
                await withCheckedContinuation { waiting in first.withLock { $0 = waiting } }
                return replies[0]
            }
            return replies[1]
        }
        func state(online: Bool) -> ViewState {
            ViewState(
                foreground: true, connection_revision: 1, snapshot_revision: 1, connected: true, online: online,
                snapshot: Snapshot(observed_at: "", accounts: [Account(id: 1, name: "A")]),
                preferences: Preferences(base_url: "https://a.example.invalid")
            )
        }
        let store = AppStore()
        defer { store.stop(); RustBridge.shared.setMockHandler(nil) }
        store.applyViewState(state(online: true))
        store.page = .priorities
        let window = SyntheticClick.host(PrioritiesPageView(store: store), size: CGSize(width: 1000, height: 600))
        defer { SyntheticClick.teardown(window) }
        #expect(await waitFor { first.withLock { $0 != nil } })

        // The connection drops and returns while the first read is still on its way.
        store.applyViewState(state(online: false))
        try? await Task.sleep(for: .milliseconds(50))
        store.applyViewState(state(online: true))
        #expect(await waitFor { followed.withLock { $0.contains("new") } })
        first.withLock { $0 }?.resume()
        followed.withLock { $0 = [] }
        #expect(await waitFor { followed.withLock { $0.count > 1 } })
        #expect(followed.withLock { !$0.contains("old") })
    }

    @Test("Row hints use the live account's state, blocker and status label")
    func accountHints() {
        let account = PriorityAccount(id: 1, name: "A", platform: "openai", priority: 1, status: "error")
        #expect(PriorityDraftLogic.accountHint(account, live: nil) == "异常")
        #expect(PriorityDraftLogic.accountHint(account, live: Account(id: 1, name: "A", status: "active")) == nil)
        #expect(PriorityDraftLogic.accountHint(account, live: Account(id: 1, name: "A", status: "rate_limited")) == "限流中")
        let blocked = Account(
            id: 1, name: "A", status: "error",
            blockers: [AccountBlockerRecord(code: "rate_limit_reset_at", label: "限流至 12:00", until: nil)]
        )
        #expect(PriorityDraftLogic.accountHint(account, live: blocked) == "限流至 12:00")
        #expect(PriorityDraftLogic.accountHint(account, live: Account(id: 1, name: "A", status: "active", schedulable: false)) == "不可调度")
        let locked = PriorityAccount(id: 1, name: "A", platform: "openai", priority: 1, editable: false, reason: "由模板锁定")
        #expect(PriorityDraftLogic.accountHint(locked, live: Account(id: 1, name: "A", schedulable: false)) == "由模板锁定")
        #expect(PriorityDraftLogic.accountHint(PriorityAccount(id: 1, name: "A", platform: "openai", priority: 1, status: "custom"), live: nil) == "custom")
        #expect(PlatformMeta.accountStatusLabel(nil) == "状态未知")
    }

    @Test("Group candidates sort by Chinese collation, then by ID")
    func groupCandidateOrder() {
        let sorted = GroupDraftLogic.sortCandidates([
            Account(id: 4, name: "北京"),
            Account(id: 3, name: "账号2"),
            Account(id: 2, name: "账号10"),
            Account(id: 5, name: "安徽"),
            Account(id: 1, name: "安徽"),
        ])
        #expect(sorted.map(\.id) == [1, 5, 4, 2, 3])
    }

    @Test("Retrying a group change finds the batch whose reply was lost, and starts anew once it has failed")
    @MainActor
    func groupBatchRetries() async throws {
        let ids = OSAllocatedUnfairLock(initialState: [String]())
        let failed = OperationHeader(id: "op-1", account_id: 1, account_name: "A", action: "groups", status: "failed", reason: "分组已删除", result: nil)
        let reply = String(decoding: try JSONEncoder().encode(BatchHeader(batch_id: "b", items: [failed], pending: 0)), as: UTF8.self)
        RustBridge.shared.setMockHandler { _, payload in
            guard payload.contains("/account-operations/batch"),
                  let sent = try? JSONDecoder().decode(JSONValue.self, from: Data(payload.utf8)),
                  let id = sent["body"]?["request_id"]?.stringValue
            else { return "null" }
            let count = ids.withLock { $0.append(id); return $0.count }
            if count == 1 { throw RustBridgeError("网络中断") }
            return reply
        }
        defer { RustBridge.shared.setMockHandler(nil) }
        let submission = GroupBatchSubmission()
        let operations = OperationStore()
        let accounts: [[String: JSONValue]] = [["account_id": .int(1), "expected_version": .string("v1")]]
        var results = [String]()
        func submit() async throws {
            try await submission.run(operations, accounts: accounts) { results.append($0.items.map(\.status).joined()) }
        }
        await #expect(throws: RustBridgeError.self) { try await submit() }
        try await submit()
        try await submit()
        let sent = ids.withLock { $0 }
        #expect(sent.count == 3 && sent[0] == sent[1] && sent[1] != sent[2])
        #expect(results == ["failed", "failed"])
    }

    @Test("Saving groups clears verified drafts as they finish and reports the rest as queued")
    @MainActor
    func groupBatchProgress() {
        func entry(_ id: Int, target: [Int]) -> GroupDraftEntry {
            GroupDraftEntry(id: id, name: "#\(id)", version: "v1", original: [1], target: target, scope: [1, 2])
        }
        func item(_ id: Int, status: String, verified: Bool? = nil, reason: String? = nil) -> OperationHeader {
            let receipt = verified.flatMap {
                try? JSONDecoder().decode(OperationReceipt.self, from: Data(#"{"verified":\#($0)}"#.utf8))
            }
            return OperationHeader(
                id: "op-\(id)", account_id: id, account_name: "账号\(id)", action: "groups", status: status,
                reason: reason, result: receipt
            )
        }
        let submitted = [entry(1, target: [2]), entry(2, target: [1, 2]), entry(3, target: [])]
        let drafts = Dictionary(uniqueKeysWithValues: submitted.map { ($0.id, $0) })

        let midway = GroupDraftLogic.batchProgress(
            drafts: drafts,
            submitted: submitted,
            batch: BatchHeader(batch_id: "b", items: [item(1, status: "completed", verified: true), item(2, status: "running"), item(3, status: "queued")], pending: 2)
        )
        #expect(midway.drafts.keys.sorted() == [2, 3])
        #expect(midway.completedCount == 1)
        #expect(!midway.allCompleted)
        #expect(midway.message == "已保存 1 个账号；其余已排队")

        // An unverified completion keeps its draft, a failure is named.
        var edited = drafts
        edited[1] = entry(1, target: [1, 2])
        let ended = GroupDraftLogic.batchProgress(
            drafts: edited,
            submitted: submitted,
            batch: BatchHeader(batch_id: "b", items: [
                item(1, status: "completed", verified: true),
                item(2, status: "completed", verified: false),
                item(3, status: "failed", reason: "分组已删除"),
            ], pending: 0)
        )
        #expect(ended.drafts.keys.sorted() == [1, 2, 3])
        #expect(ended.message == "已保存 1 个账号；账号3：分组已删除")

        let done = GroupDraftLogic.batchProgress(
            drafts: drafts,
            submitted: submitted,
            batch: BatchHeader(batch_id: "b", items: [1, 2, 3].map { item($0, status: "completed", verified: true) }, pending: 0)
        )
        #expect(done.drafts.isEmpty)
        #expect(done.allCompleted)
        #expect(done.message == "已保存 3 个账号")
    }
}
}
