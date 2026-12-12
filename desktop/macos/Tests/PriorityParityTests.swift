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
