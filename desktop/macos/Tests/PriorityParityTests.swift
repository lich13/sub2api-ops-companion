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
        store.applyViewState(ViewState(connected: true, online: true))
        let first = Account(id: 1, name: "A", operation_versions: ["schedulable": "v1"])
        let second = Account(id: 2, name: "B", operation_versions: ["schedulable": "v1"])

        let a = Task { await store.toggleSchedulable(first) }
        let b = Task { await store.toggleSchedulable(second) }
        #expect(await waitFor { store.busyScheduleAccountIds == [1, 2] })
        // A second toggle of an account that is still being written is ignored.
        await store.toggleSchedulable(first)
        await a.value
        await b.value

        #expect(posts.withLock { $0.sorted() } == [1, 2])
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
}
}
