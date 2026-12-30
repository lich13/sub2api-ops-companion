import AppKit
import Foundation
import os
import SwiftUI
import Testing
@testable import Sub2OpsMacOS

extension Sub2OpsMacOSTestRoot {
/// What the interface shows between a click and the snapshot that answers it.
@Suite("Pending feedback", .serialized)
struct PendingFeedbackTests {
    @MainActor
    private func waitFor(_ condition: () -> Bool) async -> Bool {
        let deadline = ContinuousClock.now + .seconds(3)
        while !condition() && ContinuousClock.now < deadline {
            try? await Task.sleep(for: .milliseconds(5))
        }
        return condition()
    }

    /// Holds every operation submitted until the test answers it.
    private final class Submissions: Sendable {
        struct Sent: Sendable {
            let path: String
            let body: JSONValue
            let reply: CheckedContinuation<String, Error>
        }
        private let sent = OSAllocatedUnfairLock<[Sent]>(initialState: [])
        private let refreshes = OSAllocatedUnfairLock<[String]>(initialState: [])

        var count: Int { sent.withLock { $0.count } }
        var refreshPayloads: [String] { refreshes.withLock { $0 } }
        func body(_ index: Int) -> JSONValue { sent.withLock { $0[index].body } }

        func install() {
            RustBridge.shared.setMockHandler { [self] cmd, payload in
                if cmd == "refresh" {
                    refreshes.withLock { $0.append(payload) }
                    return "null"
                }
                let request = try JSONDecoder().decode([String: JSONValue].self, from: Data(payload.utf8))
                guard request["method"]?.stringValue == "POST", let path = request["path"]?.stringValue else {
                    return #"{"pending":0,"items":[]}"#
                }
                return try await withCheckedThrowingContinuation { cont in
                    sent.withLock { $0.append(Sent(path: path, body: request["body"] ?? .null, reply: cont)) }
                }
            }
        }

        func succeed(_ index: Int, at: String = "2026-12-01T00:00:10Z", verified: Bool = true) {
            sent.withLock { $0[index].reply }.resume(returning: #"{"id":"op-\#(index)","account_id":1,"account_name":"A","action":"schedulable","status":"completed","updated_at":"\#(at)","requested":{},"result":{"verified":\#(verified)}}"#)
        }

        func fail(_ index: Int, status: UInt16? = nil) {
            sent.withLock { $0[index].reply }.resume(throwing: RustBridgeError(
                failure: BridgeFailure(code: status == 409 ? "conflict" : "http", status: status, message: "写入失败", request_id: nil)
            ))
        }
    }

    private func account(on: Bool, version: String, id: Int = 1) -> Account {
        Account(id: id, name: "A\(id)", schedulable: on, recoverable: true, operation_versions: ["schedulable": version, "recover": "r\(id)"])
    }

    private func state(_ accounts: [Account], revision: UInt64, second: Int, host: String = "a", connection: UInt64 = 1) -> ViewState {
        ViewState(
            connection_revision: connection,
            snapshot_revision: revision,
            connected: true,
            online: true,
            snapshot: Snapshot(observed_at: String(format: "2026-12-01T00:00:%02dZ", second), accounts: accounts),
            preferences: Preferences(base_url: "https://\(host).example.invalid")
        )
    }

    @MainActor
    private func makeStore(_ accounts: [Account]) -> (AppStore, Submissions) {
        let submissions = Submissions()
        submissions.install()
        let store = AppStore()
        store.applyViewState(state(accounts, revision: 1, second: 1))
        return (store, submissions)
    }

    @MainActor
    private func tearDown(_ store: AppStore) {
        store.stop()
        RustBridge.shared.setMockHandler(nil)
    }

    // MARK: Schedule switches

    @Test("A schedule switch shows its target at once and stays busy after the receipt until a snapshot has it")
    @MainActor
    func scheduleReceiptBeforeSnapshot() async throws {
        let before = account(on: true, version: "v-on")
        let (store, submissions) = makeStore([before])
        defer { tearDown(store) }

        let toggle = Task { await store.toggleSchedulable(before) }
        #expect(await waitFor { submissions.count == 1 })
        #expect(!store.shownSchedulable(before))
        #expect(store.isScheduleBusy(1))
        #expect(submissions.body(0)["expected_version"]?.stringValue == "v-on")
        #expect(submissions.body(0)["payload"] == .object(["schedulable": .bool(false)]))

        submissions.succeed(0, at: "2026-12-01T00:00:10Z")
        await toggle.value
        #expect(!store.shownSchedulable(before))
        #expect(store.busyScheduleAccountIds == [1])
        // A snapshot from before the write still has the old value and settles nothing.
        store.applyViewState(state([before], revision: 2, second: 9))
        #expect(!store.shownSchedulable(before))
        #expect(store.isScheduleBusy(1))

        let after = account(on: false, version: "v-off")
        store.applyViewState(state([after], revision: 3, second: 11))
        #expect(!store.shownSchedulable(after))
        #expect(store.busyScheduleAccountIds.isEmpty)
    }

    @Test("A snapshot that arrives before the receipt releases the switch, and the late receipt leaves the next change alone")
    @MainActor
    func scheduleSnapshotBeforeReceipt() async throws {
        let before = account(on: true, version: "v-on")
        let (store, submissions) = makeStore([before])
        defer { tearDown(store) }

        let first = Task { await store.toggleSchedulable(before) }
        #expect(await waitFor { submissions.count == 1 })
        let after = account(on: false, version: "v-off")
        store.applyViewState(state([after], revision: 2, second: 11))
        #expect(!store.isScheduleBusy(1))
        #expect(!store.shownSchedulable(after))

        let second = Task { await store.toggleSchedulable(after) }
        #expect(await waitFor { submissions.count == 2 })
        #expect(submissions.body(1)["expected_version"]?.stringValue == "v-off")
        submissions.succeed(0)
        await first.value
        #expect(store.shownSchedulable(after))
        #expect(store.isScheduleBusy(1))
        submissions.succeed(1, at: "2026-12-01T00:00:20Z")
        await second.value
        store.applyViewState(state([before], revision: 3, second: 21))
        #expect(store.busyScheduleAccountIds.isEmpty)
    }

    @Test("How an earlier schedule change ended is not reported once a later one has been asked for")
    @MainActor
    func scheduleLateReceiptIsSilent() async throws {
        let before = account(on: true, version: "v-on")
        for fails in [false, true] {
            let (store, submissions) = makeStore([before])
            defer { tearDown(store) }

            let first = Task { await store.toggleSchedulable(before) }
            #expect(await waitFor { submissions.count == 1 })
            let after = account(on: false, version: "v-off")
            store.applyViewState(state([after], revision: 2, second: 11))
            let second = Task { await store.toggleSchedulable(after) }
            #expect(await waitFor { submissions.count == 2 })
            submissions.succeed(1, at: "2026-12-01T00:00:20Z")
            await second.value
            #expect(store.toast == "A1：已打开调度")
            store.applyViewState(state([before], revision: 3, second: 21))
            #expect(store.busyScheduleAccountIds.isEmpty)

            if fails { submissions.fail(0) } else { submissions.succeed(0) }
            await first.value
            #expect(store.toast == "A1：已打开调度")
            #expect(store.shownSchedulable(before) && !store.isScheduleBusy(1))
        }
    }

    @Test("Once the write is done, a newer snapshot has the last word even when someone else switched back")
    @MainActor
    func scheduleChangedElsewhere() async throws {
        let before = account(on: true, version: "v-on")
        let (store, submissions) = makeStore([before])
        defer { tearDown(store) }

        let toggle = Task { await store.toggleSchedulable(before) }
        #expect(await waitFor { submissions.count == 1 })
        submissions.succeed(0, at: "2026-12-01T00:00:10.500000+00:00")
        await toggle.value
        #expect(!store.shownSchedulable(before))
        // The same value, and so the same version, as before the write; only the time tells them apart.
        store.applyViewState(state([before], revision: 2, second: 12))
        #expect(store.shownSchedulable(before))
        #expect(!store.isScheduleBusy(1))
    }

    @Test("A refused schedule change springs back and cannot be sent again with the version that was refused")
    @MainActor
    func scheduleConflict() async throws {
        let before = account(on: true, version: "v-on")
        let (store, submissions) = makeStore([before])
        defer { tearDown(store) }

        let toggle = Task { await store.toggleSchedulable(before) }
        #expect(await waitFor { submissions.count == 1 })
        submissions.fail(0, status: 409)
        await toggle.value
        #expect(store.shownSchedulable(before))
        #expect(store.isScheduleBusy(1))
        #expect(store.toast == "写入失败")
        #expect(await waitFor { submissions.refreshPayloads == ["{}"] })

        await store.toggleSchedulable(before)
        // Read before the other change reached the snapshot: still the refused version.
        store.applyViewState(state([before], revision: 2, second: 2))
        await store.toggleSchedulable(before)
        #expect(submissions.count == 1)

        let changed = account(on: false, version: "v-off")
        store.applyViewState(state([changed], revision: 3, second: 3))
        #expect(!store.shownSchedulable(changed))
        #expect(!store.isScheduleBusy(1))
    }

    @Test("A failed or unconfirmed schedule change springs back and waits for the next reading")
    @MainActor
    func scheduleFailure() async throws {
        let before = account(on: true, version: "v-on")
        for unconfirmed in [false, true] {
            let (store, submissions) = makeStore([before])
            defer { tearDown(store) }
            let toggle = Task { await store.toggleSchedulable(before) }
            #expect(await waitFor { submissions.count == 1 })
            if unconfirmed {
                submissions.succeed(0, verified: false)
            } else {
                submissions.fail(0)
            }
            await toggle.value
            #expect(store.shownSchedulable(before))
            #expect(store.isScheduleBusy(1))
            #expect(store.toast == (unconfirmed ? "调度写入未确认，请刷新查看实际状态" : "写入失败"))
            // Nothing changed on the server: the same snapshot, read again.
            store.applyViewState(state([before], revision: 1, second: 2))
            #expect(!store.isScheduleBusy(1))
        }
    }

    @Test("A schedule switch no snapshot answers is released when the wait runs out")
    @MainActor
    func scheduleTimeout() async throws {
        let before = account(on: true, version: "v-on")
        let (store, submissions) = makeStore([before])
        defer { tearDown(store) }
        #expect(store.scheduleSettleLimit == .seconds(10))
        store.scheduleSettleLimit = .milliseconds(60)

        let toggle = Task { await store.toggleSchedulable(before) }
        #expect(await waitFor { submissions.count == 1 })
        // The limit starts with the receipt, not with the click.
        try await Task.sleep(for: .milliseconds(120))
        #expect(store.isScheduleBusy(1))
        submissions.succeed(0)
        await toggle.value
        #expect(store.isScheduleBusy(1) && !store.shownSchedulable(before))
        #expect(await waitFor { !store.isScheduleBusy(1) })
        #expect(store.shownSchedulable(before))
    }

    @Test("Switching instances drops pending switches, and a late receipt cannot touch the same account ID there")
    @MainActor
    func scheduleInstanceSwitch() async throws {
        let before = account(on: true, version: "v-on")
        let (store, submissions) = makeStore([before])
        defer { tearDown(store) }

        let onA = Task { await store.toggleSchedulable(before) }
        #expect(await waitFor { submissions.count == 1 })
        store.applyViewState(state([before], revision: 1, second: 1, host: "b", connection: 2))
        #expect(store.busyScheduleAccountIds.isEmpty)
        #expect(store.shownSchedulable(before))

        let onB = Task { await store.toggleSchedulable(before) }
        #expect(await waitFor { submissions.count == 2 })
        submissions.fail(0, status: 409)
        await onA.value
        #expect(!store.shownSchedulable(before))
        #expect(store.isScheduleBusy(1))
        #expect(store.toast.isEmpty)
        submissions.succeed(1)
        await onB.value
        store.applyViewState(state([account(on: false, version: "v-off")], revision: 2, second: 11, host: "b", connection: 2))
        #expect(store.busyScheduleAccountIds.isEmpty)
    }

    /// The spinners in a hosted page.
    @MainActor
    private static func spinners(_ view: NSView?) -> Int {
        guard let view else { return 0 }
        return (view is NSProgressIndicator ? 1 : 0) + view.subviews.reduce(0) { $0 + spinners($1) }
    }

    /// How much of a hosted page is drawn in the accent color, which only a switch that is on adds to.
    @MainActor
    private static func accentPixels(_ window: NSWindow) throws -> Int {
        let view = try #require(window.contentView)
        view.layoutSubtreeIfNeeded()
        let bitmap = try #require(view.bitmapImageRepForCachingDisplay(in: view.bounds))
        view.cacheDisplay(in: view.bounds, to: bitmap)
        var accent: NSColor?
        view.effectiveAppearance.performAsCurrentDrawingAppearance {
            accent = NSColor(DS.accent).usingColorSpace(bitmap.colorSpace)
        }
        let target = try #require(accent)
        let wanted = [target.redComponent, target.greenComponent, target.blueComponent].map { Int(($0 * 255).rounded()) }
        let data = try #require(bitmap.bitmapData)
        let samples = bitmap.samplesPerPixel
        var count = 0
        for y in 0..<bitmap.pixelsHigh {
            var pixel = data + y * bitmap.bytesPerRow
            for _ in 0..<bitmap.pixelsWide {
                if (0..<3).allSatisfy({ abs(Int(pixel[$0]) - wanted[$0]) < 8 }) {
                    count += 1
                }
                pixel += samples
            }
        }
        return count
    }

    @Test("The accounts table, groups, priorities and quick panel show the same pending switch")
    @MainActor
    func scheduleEntriesAgree() async throws {
        func accounts(on: Bool) -> [Account] {
            [Account(
                id: 1, name: "主号", schedulable: on, group_ids: [7],
                operation_versions: ["schedulable": on ? "v-on" : "v-off"],
                last_called_at: "2026-12-01T00:00:00Z"
            )]
        }
        let group = GroupRecord(
            id: 7, sort_order: 1, name: "主力", platform: "openai", account_id: 1, account_name: "主号",
            model: "", upstream_model: "", called_at: "2026-12-01T00:00:00Z",
            recent_accounts: [RecentAccountRecord(
                log_id: 1, account_id: 1, account_name: "主号", model: "", upstream_model: "", called_at: "2026-12-01T00:00:00Z"
            )]
        )
        func next(on: Bool, revision: UInt64, second: Int) -> ViewState {
            var next = state(accounts(on: on), revision: revision, second: second, host: "entries")
            next.snapshot = Snapshot(observed_at: next.snapshot?.observed_at ?? "", accounts: accounts(on: on), groups: [group])
            return next
        }
        let gate = OSAllocatedUnfairLock<CheckedContinuation<String, Never>?>(initialState: nil)
        RustBridge.shared.setMockHandler { _, payload in
            if payload.contains("/account-priorities") {
                return #"{"platforms":[{"platform":"openai","parallelism":1,"version":"p1","items":[{"id":1,"name":"主号","platform":"openai","type":"oauth","priority":1,"version":"v1","editable":true,"reason":"","status":"active","schedulable":true}],"last_task":null}],"active_task":null}"#
            }
            if payload.contains("/quota-refresh") {
                return #"{"id":"","status":"idle","total":0,"completed":0,"started_at":null,"completed_at":null,"items":[]}"#
            }
            if payload.contains("/accounts/1/operations") {
                return await withCheckedContinuation { cont in gate.withLock { $0 = cont } }
            }
            return #"{"pending":0,"items":[]}"#
        }
        let store = AppStore()
        defer { tearDown(store) }
        store.ready = true
        store.applyViewState(next(on: true, revision: 1, second: 1))

        let size = CGSize(width: 1_260, height: 260)
        store.page = .groups
        let pages = [
            SyntheticClick.host(AccountsPageView(store: store, viewportWidth: 1_220), size: size),
            SyntheticClick.host(GroupsPageView(store: store), size: size),
            SyntheticClick.host(PrioritiesPageView(store: store), size: size),
            SyntheticClick.host(QuickPanelRootView(store: store), size: CGSize(width: 420, height: 360)),
        ]
        defer { pages.forEach(SyntheticClick.teardown) }
        /// Spinners and accent of each page. Groups and priorities only draw while they are the current page.
        func shown() async throws -> (spinners: [Int], accents: [Int]) {
            var spinners = [0, 0, 0, 0]
            var accents = [0, 0, 0, 0]
            for (page, indexes) in [(AppPage.groups, [1]), (.priorities, [0, 2, 3])] {
                store.page = page
                // Past the slide of the thumb, which also moves the color.
                try await Task.sleep(for: .milliseconds(300))
                for index in indexes {
                    accents[index] = try Self.accentPixels(pages[index])
                    spinners[index] = Self.spinners(pages[index].contentView)
                }
            }
            return (spinners, accents)
        }
        let on = try await shown()
        #expect(on.spinners == [0, 0, 0, 0])

        let toggle = Task { await store.toggleSchedulable(store.accounts[0]) }
        #expect(await waitFor { gate.withLock { $0 != nil } })
        let writing = try await shown()
        #expect(writing.spinners == [1, 1, 1, 1])
        #expect(zip(writing.accents, on.accents).allSatisfy { $0 < $1 }, "\(writing.accents) after \(on.accents)")

        gate.withLock { $0 }?.resume(returning: #"{"id":"op-1","account_id":1,"account_name":"主号","action":"schedulable","status":"completed","updated_at":"2026-12-01T00:00:10Z","requested":{},"result":{"verified":true}}"#)
        await toggle.value
        let written = try await shown()
        #expect(written == writing)
        store.applyViewState(next(on: false, revision: 2, second: 11))
        let settled = try await shown()
        #expect(settled.spinners == [0, 0, 0, 0])
        #expect(settled.accents == writing.accents)
    }

    // MARK: Recovering

    @Test("恢复状态 on one account and on a selection never submit the same account twice")
    @MainActor
    func recoverEntriesShareTheirAccounts() async throws {
        let posts = OSAllocatedUnfairLock<[(path: String, ids: [Int], reply: CheckedContinuation<String, Never>)]>(initialState: [])
        RustBridge.shared.setMockHandler { cmd, payload in
            if cmd == "refresh" { return "null" }
            let request = try JSONDecoder().decode([String: JSONValue].self, from: Data(payload.utf8))
            guard request["method"]?.stringValue == "POST", let path = request["path"]?.stringValue else {
                return #"{"pending":0,"items":[]}"#
            }
            let ids = request["body"]?["accounts"]?.arrayValue?.compactMap { $0["account_id"]?.intValue.map(Int.init) } ?? []
            return await withCheckedContinuation { cont in posts.withLock { $0.append((path, ids, cont)) } }
        }
        let accounts = (1...3).map { account(on: true, version: "v", id: $0) }
        let store = AppStore()
        defer { tearDown(store) }
        store.applyViewState(state(accounts, revision: 1, second: 1))
        let session = AccountsPageSession()

        // One account is already recovering: the selection leaves it out.
        let single = Task { await store.recoverAccount(accounts[0]) }
        #expect(await waitFor { posts.withLock { $0.count } == 1 })
        #expect(store.busyRecoverAccountIds == [1])
        await session.runBatchRecover([accounts[0]], store: store)
        #expect(posts.withLock { $0.count } == 1)
        let batch = Task { await session.runBatchRecover(accounts, store: store) }
        #expect(await waitFor { posts.withLock { $0.count } == 2 })
        #expect(posts.withLock { $0[1].ids } == [2, 3])
        #expect(store.busyRecoverAccountIds == [1, 2, 3])

        // The ones in the batch are taken for the single button.
        await store.recoverAccount(accounts[1])
        #expect(posts.withLock { $0.count } == 2)

        posts.withLock { $0[1].reply }.resume(returning: #"{"batch_id":"b1","pending":0,"items":[{"id":"o2","account_id":2,"account_name":"A2","action":"recover","status":"completed","requested":{},"result":{"verified":true}},{"id":"o3","account_id":3,"account_name":"A3","action":"recover","status":"completed","requested":{},"result":{"verified":true}}]}"#)
        await batch.value
        #expect(store.busyRecoverAccountIds == [1])
        #expect(store.toast == "已恢复 2 个 · 无需恢复 0 个 · 失败 0 个 · 待核对 0 个")
        posts.withLock { $0[0].reply }.resume(returning: #"{"id":"o1","account_id":1,"account_name":"A1","action":"recover","status":"completed","requested":{},"result":{"verified":true}}"#)
        await single.value
        #expect(store.busyRecoverAccountIds.isEmpty)
    }

    // MARK: 立即刷新

    @Test("立即刷新 asks once for a followed read, reports how it ended, and never holds back the refresh after a write")
    @MainActor
    func refreshNowIsShared() async throws {
        let waiting = OSAllocatedUnfairLock<[CheckedContinuation<String, Error>]>(initialState: [])
        let plain = OSAllocatedUnfairLock(initialState: 0)
        RustBridge.shared.setMockHandler { cmd, payload in
            guard cmd == "refresh" else { return #"{"pending":0,"items":[]}"# }
            guard payload == #"{"wait":true}"# else {
                plain.withLock { $0 += 1 }
                return "null"
            }
            return try await withCheckedThrowingContinuation { cont in waiting.withLock { $0.append(cont) } }
        }
        let store = AppStore()
        defer { tearDown(store) }
        store.applyViewState(state([], revision: 1, second: 1))

        let first = Task { await store.refreshNow() }
        #expect(await waitFor { waiting.withLock { $0.count } == 1 })
        #expect(store.refreshingNow)
        await store.refreshNow()
        store.refresh()
        store.operations.refreshSnapshot()
        #expect(await waitFor { plain.withLock { $0 } == 2 })
        #expect(waiting.withLock { $0.count } == 1)
        waiting.withLock { $0[0] }.resume(returning: "null")
        await first.value
        #expect(!store.refreshingNow && store.toast.isEmpty)

        let second = Task { await store.refreshNow() }
        #expect(await waitFor { waiting.withLock { $0.count } == 2 })
        waiting.withLock { $0[1] }.resume(throwing: RustBridgeError("连接超时", code: "network_timeout"))
        await second.value
        #expect(!store.refreshingNow && store.toast == "连接超时")
        store.showToast("")

        // The next instance starts with its own button; the old answer is not reported there.
        let third = Task { await store.refreshNow() }
        #expect(await waitFor { waiting.withLock { $0.count } == 3 })
        store.applyViewState(state([], revision: 1, second: 1, host: "b", connection: 2))
        #expect(!store.refreshingNow)
        let onB = Task { await store.refreshNow() }
        #expect(await waitFor { waiting.withLock { $0.count } == 4 })
        waiting.withLock { $0[2] }.resume(throwing: RustBridgeError("旧实例超时"))
        await third.value
        #expect(store.refreshingNow && store.toast.isEmpty)
        waiting.withLock { $0[3] }.resume(returning: "null")
        await onB.value
        #expect(!store.refreshingNow)
    }
}
}
