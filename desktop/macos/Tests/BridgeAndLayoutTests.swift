import AppKit
import CoreGraphics
import Foundation
import os
import Testing
@testable import Sub2OpsMacOS

@Suite("Sub2Ops macOS Test Suite", .serialized)
enum Sub2OpsMacOSTestRoot {}

extension Sub2OpsMacOSTestRoot {
@Suite("M1 Bridge, Domain & Panel Layout", .serialized)
struct BridgeAndLayoutTests {
    @Test("Obsolete blur cannot close a reopened panel")
    func obsoleteBlurCannotCloseReopenedPanel() {
        var panel = PanelBlurLifecycle()
        panel.show(focused: false)
        #expect(panel.blur() == nil)
        panel.focus()
        let blur1 = panel.blur()
        #expect(blur1 != nil)
        #expect(panel.canHide(generation: blur1!))
        panel.show(focused: false)
        #expect(!panel.canHide(generation: blur1!))
        panel.focus()
        let blur2 = panel.blur()
        #expect(blur2 != nil)
        panel.focus()
        #expect(!panel.canHide(generation: blur2!))
    }

    @Test("Panel stays inside secondary and scaled displays")
    func panelStaysInsideSecondaryAndScaledDisplays() {
        let displays: [(CGRect, CGPoint)] = [
            (CGRect(x: -1920, y: 24, width: 1920, height: 1056), CGPoint(x: -8, y: 1080)),
            (CGRect(x: 0, y: 50, width: 2560, height: 1614), CGPoint(x: 2540, y: 1664)),
            (CGRect(x: 0, y: -900, width: 800, height: 850), CGPoint(x: 200, y: -50)),
        ]
        for (visibleFrame, anchor) in displays {
            let frame = PanelGeometry.panelFrame(
                anchorBottomRight: anchor,
                visibleFrame: visibleFrame,
                contentHeight: 520
            )
            #expect(frame.minX >= visibleFrame.minX)
            #expect(frame.minY >= visibleFrame.minY)
            #expect(frame.maxX <= visibleFrame.maxX)
            #expect(frame.maxY <= visibleFrame.maxY)
        }
    }

    @Test("Compact panel height is content bounded between 128 and 520")
    func compactPanelHeightIsContentBounded() {
        let visibleFrame = CGRect(x: 0, y: 24, width: 1400, height: 900)
        let anchor = CGPoint(x: 800, y: 924)
        for (height, expected): (CGFloat, CGFloat) in [(100, 128), (386, 386), (800, 520)] {
            let frame = PanelGeometry.panelFrame(
                anchorBottomRight: anchor,
                visibleFrame: visibleFrame,
                contentHeight: height
            )
            #expect(frame.width == 420)
            #expect(frame.height == expected)
        }
    }

    @Test("Beijing time formatting matches MM-DD HH:mm:ss and fallbacks")
    func beijingTimeFormatting() {
        #expect(BeijingTime.fullTime(nil) == "暂无记录")
        #expect(BeijingTime.fullTime("") == "暂无记录")
        #expect(BeijingTime.fullTime("invalid-date") == "时间未知")
        #expect(BeijingTime.fullTime("2026-02-29T00:00:00Z") == "时间未知")
        #expect(BeijingTime.fullTime("2024-02-29T18:30:00Z") == "03-01 02:30:00")
        #expect(BeijingTime.fullTime("2026-12-31T16:00:00.987654321Z") == "01-01 00:00:00")
        #expect(BeijingTime.fullTime("2026-09-30T08:05:09Z") == "09-30 16:05:09")
        #expect(BeijingTime.fullTime("2026-09-30 16:05:09+00:00") == "10-01 00:05:09")
        #expect(BeijingTime.fullTime("2026-09-30T11:05:09-05:00") == "10-01 00:05:09")
        #expect(BeijingTime.unixSeconds(1_790_755_509) == "09-30 16:05:09")
        #expect(BeijingTime.isoUTCString(fromEpochSeconds: 1_790_755_509) == "2026-09-30T08:05:09Z")
        #expect(BeijingTime.isoUTCString(fromEpochSeconds: .nan) == "1970-01-01T00:00:00Z")
        #expect(BeijingTime.isoUTCString(fromEpochSeconds: .infinity) == "1970-01-01T00:00:00Z")
        #expect(BeijingTime.parseBeijingLocal("2026-02-29 12:00") == nil)
    }

    @MainActor
    @Test("IME marked text suppresses Escape, ModalBackdropGuard blocks dirty close, and retained tabs reset per connection")
    func modalBackdropImeAndRetainedTabGuards() {
        let textView = NSTextView(frame: NSRect(x: 0, y: 0, width: 120, height: 24))
        #expect(!ResponderRestorer.shouldSuppressEscape(for: textView))
        textView.setMarkedText(
            "nihao",
            selectedRange: NSRange(location: 5, length: 0),
            replacementRange: NSRange(location: NSNotFound, length: 0)
        )
        #expect(ResponderRestorer.shouldSuppressEscape(for: textView))
        textView.unmarkText()
        #expect(!ResponderRestorer.shouldSuppressEscape(for: textView))

        let window = NSWindow(
            contentRect: NSRect(x: 0, y: 0, width: 200, height: 80),
            styleMask: [.titled],
            backing: .buffered,
            defer: false
        )
        let textField = NSTextField(frame: NSRect(x: 10, y: 10, width: 160, height: 24))
        window.contentView?.addSubview(textField)
        _ = window.makeFirstResponder(textField)
        if let editor = textField.currentEditor() as? NSTextView {
            editor.setMarkedText(
                "pinyin",
                selectedRange: NSRange(location: 6, length: 0),
                replacementRange: NSRange(location: NSNotFound, length: 0)
            )
            #expect(ResponderRestorer.shouldSuppressEscape(for: textField))
            editor.unmarkText()
            #expect(!ResponderRestorer.shouldSuppressEscape(for: textField))
        }

        let opStore = OperationStore()
        opStore.bindConnection("https://a.example.invalid:true:1")
        opStore.setOperations([
            Operation(id: "op-1", account_id: 101, account_name: "Codex", action: "schedulable", status: "running"),
            Operation(id: "op-2", account_id: 101, account_name: "Codex", action: "recover", status: "completed"),
        ])
        #expect(opStore.pendingByAccount[101]?.map(\.id) == ["op-1"])
        #expect(opStore.pendingByAccount[999] == nil)
        opStore.bindConnection("https://b.example.invalid:true:2")
        #expect(opStore.pendingByAccount[101] == nil)

        let backdropGuard = ModalBackdropGuard()
        var closedCount = 0
        var discardPromptCount = 0
        backdropGuard.bind(canDismiss: false, onBackdrop: nil)
        backdropGuard.attemptDismiss { closedCount += 1 }
        #expect(closedCount == 0)

        backdropGuard.bind(canDismiss: true, onBackdrop: nil)
        backdropGuard.attemptDismiss { closedCount += 1 }
        #expect(closedCount == 1)

        backdropGuard.bind(canDismiss: false) { discardPromptCount += 1 }
        backdropGuard.attemptDismiss { closedCount += 1 }
        #expect(closedCount == 1)
        #expect(discardPromptCount == 1)

        var visited: Set<AppPage> = [.accounts]
        visited = PageContentRouterView.updatedVisitedPages(current: visited, activePage: .groups)
        visited = PageContentRouterView.updatedVisitedPages(current: visited, activePage: .priorities)
        visited = PageContentRouterView.updatedVisitedPages(current: visited, activePage: .records)
        #expect(visited.contains(.groups) && visited.contains(.priorities))
        visited = PageContentRouterView.updatedVisitedPages(
            current: visited,
            activePage: .accounts,
            connectionChanged: true
        )
        #expect(visited == [.accounts])
    }

    @Test("Synchronous C ABI response inside invoke does not deadlock and zero-len slice is safe")
    func cAbiSynchronousResponseAndZeroLenGuard() async throws {
        RustBridge.shared.setMockHandler(nil)
        let callbacks = Sub2OpsHostCallbacks(
            invoke: { requestId, cmdPtr, cmdLen, _, _ in
                let cmd = cmdPtr.map { String(decoding: UnsafeBufferPointer(start: $0, count: cmdLen), as: UTF8.self) } ?? ""
                if cmd == "sync_ok" {
                    let reply = Array("\"pong\"".utf8)
                    reply.withUnsafeBufferPointer { buf in
                        sub2ops_macos_on_response(requestId: requestId, ok: true, ptr: buf.baseAddress, len: buf.count)
                    }
                } else {
                    let err = Array("同步拒绝".utf8)
                    err.withUnsafeBufferPointer { buf in
                        sub2ops_macos_on_response(requestId: requestId, ok: false, ptr: buf.baseAddress, len: buf.count)
                    }
                }
            },
            set_visibility: { _, _, _, _ in },
            panel_trace: { _, _, _, _ in },
            quit: {}
        )
        RustBridge.shared.installHostCallbacks(callbacks)
        defer { RustBridge.shared.installHostCallbacks(nil) }

        let pong: String = try await RustBridge.shared.command("sync_ok")
        #expect(pong == "pong")

        await #expect(throws: RustBridgeError.self) {
            let _: String = try await RustBridge.shared.command("sync_fail")
        }

        // Zero-length slice with nil pointer must not crash
        sub2ops_macos_on_event(kind: 4, ptr: nil, len: 0)
    }

    @MainActor
    private func waitFor(_ condition: () -> Bool) async -> Bool {
        let deadline = ContinuousClock.now + .seconds(3)
        while !condition() && ContinuousClock.now < deadline {
            try? await Task.sleep(for: .milliseconds(5))
        }
        return condition()
    }

    @Test("ObservedClock updates via EVENT_OBSERVED_AT and NativeUsageReader honors composite identity and cooldown")
    @MainActor
    func observedClockAndNativeUsageIdentityContract() async throws {
        RustBridge.shared.setMockHandler { cmd, _ in
            if cmd == "get_state" {
                return #"{"platform":"macos","foreground":true,"initializing":false,"connection_revision":1,"snapshot_revision":7,"connected":true,"online":true,"error":"","preferences":{"base_url":"https://a.example.invalid","connections":[]},"snapshot":{"observed_at":"2026-11-25T01:00:00Z","accounts":[],"groups":[],"errors":[],"recoveries":[]}}"#
            }
            return "null"
        }
        let store = AppStore()
        defer {
            store.stop()
            RustBridge.shared.setMockHandler(nil)
        }
        store.bindBridge()
        #expect(await waitFor { store.observedClock.raw == "2026-11-25T01:00:00Z" })

        let stamp = Array("2026-11-25T01:00:04Z".utf8)
        stamp.withUnsafeBufferPointer { buf in
            sub2ops_macos_on_event(kind: 5, ptr: buf.baseAddress, len: buf.count)
        }
        #expect(await waitFor { store.observedClock.raw == "2026-11-25T01:00:04Z" })

        let usageCalls = OSAllocatedUnfairLock(initialState: 0)
        RustBridge.shared.setMockHandler { cmd, payload in
            guard cmd == "api_request", payload.contains("/accounts/2/usage") else {
                return "{}"
            }
            let callIndex = usageCalls.withLock { count -> Int in
                count += 1
                return count
            }
            if callIndex == 1 {
                return """
                {"branch":"apikey","native_read":true,"status":"ok","stats_status":"ok","windows":[{"key":"5h","label":"5h","used_percent":42,"reset_at":null,"status":"ok","source":"oauth"}],"today":{"requests":1,"tokens":10,"cost":0.01,"standard_cost":0.01,"user_cost":0.01},"actions":[]}
                """
            }
            throw RustBridgeError("暂不可用")
        }

        let reader = NativeUsageReader()
        reader.bindConnection("https://a.example.invalid:true:1")
        let parentV1 = Account(id: 1, name: "Parent", type: "oauth", operation_versions: ["usage": "p-v1"])
        let child = Account(
            id: 2,
            name: "ChildKey",
            type: "apikey",
            parent_account_id: 1,
            operation_versions: ["usage": "c-v1"],
            usage: UsageSummary(
                branch: "apikey",
                windows: [],
                today: UsageStats(requests: 12, tokens: 500, cost: 0.5, standard_cost: 0.5, user_cost: 0.5),
                native_read: true,
                stats_status: "ok"
            )
        )
        let lookupV1 = [1: parentV1, 2: child]
        reader.applyKeyQuotaSettings(KeyQuotaGlobalConfig(seconds: 60, revision: "r1"))
        reader.enqueueIfNeeded(accounts: [parentV1, child], accountById: lookupV1, online: true, keyQuotaActive: true)
        #expect(await waitFor { reader.resolvedUsage(for: child, accountById: lookupV1)?.windows.count == 1 })
        let merged = reader.resolvedUsage(for: child, accountById: lookupV1)
        #expect(merged?.windows.count == 1)
        #expect(merged?.today?.requests == 12)
        #expect(usageCalls.withLock { $0 } == 1)

        // Parent usage version rotation invalidates stale override
        let parentV2 = Account(id: 1, name: "Parent", type: "oauth", operation_versions: ["usage": "p-v2"])
        let lookupV2 = [1: parentV2, 2: child]
        #expect(reader.resolvedUsage(for: child, accountById: lookupV2)?.windows.isEmpty == true)

        // Trigger invalidated re-read -> fails on callIndex == 2 -> the failed quota waits one interval, no retry storm
        reader.enqueueIfNeeded(accounts: [parentV2, child], accountById: lookupV2, online: true, keyQuotaActive: true)
        #expect(await waitFor { reader.error(for: child, accountById: lookupV2) == "暂不可用" })
        #expect(usageCalls.withLock { $0 } == 2)
        reader.enqueueIfNeeded(
            accounts: [parentV2, child],
            accountById: lookupV2,
            online: true,
            keyQuotaActive: true,
            now: Date().addingTimeInterval(5)
        )
        try await Task.sleep(for: .milliseconds(30))
        #expect(usageCalls.withLock { $0 } == 2)
        #expect(reader.error(for: child, accountById: lookupV2) == "暂不可用")
    }

    @Test("Every request names the connection the interface shows, so a switch cannot redirect it")
    @MainActor
    func requestsNameTheShownConnection() async throws {
        let seen = OSAllocatedUnfairLock(initialState: [JSONValue]())
        let known = OSAllocatedUnfairLock(initialState: 0)
        @Sendable func state(_ revision: Int) -> String {
            #"{"platform":"macos","connection_revision":\#(revision),"snapshot_revision":0,"connected":false,"online":false,"error":"","snapshot":null,"preferences":{"base_url":"","connections":[]}}"#
        }
        RustBridge.shared.setMockHandler { cmd, payload in
            if cmd == "get_state" {
                return state(known.withLock { $0 })
            }
            let sent = try JSONDecoder().decode([String: JSONValue].self, from: Data(payload.utf8))
            seen.withLock { $0.append(sent["connection_revision"] ?? .null) }
            return "null"
        }
        let shown = OSAllocatedUnfairLock(initialState: false)
        let token = RustBridge.shared.setEventHandler { _ in shown.withLock { $0 = true } }
        defer {
            RustBridge.shared.clearEventHandler(token: token)
            RustBridge.shared.setMockHandler(nil)
        }
        func send() async throws {
            let _: JSONValue = try await RustBridge.shared.api("GET", "/config")
            let _: JSONValue = try await RustBridge.shared.api(
                "PUT", "/config/key-quota", encodable: GlobalQuotaBody(expected_revision: "r1", seconds: 0)
            )
            try await RustBridge.shared.apiVoid("POST", "/actions/bark-test")
        }

        try await send()
        let _: ViewState = try await RustBridge.shared.command("get_state")
        try await send()

        let event = Array(state(2).utf8)
        event.withUnsafeBufferPointer { buf in
            sub2ops_macos_on_event(kind: 1, ptr: buf.baseAddress, len: buf.count)
        }
        #expect(await waitFor { shown.withLock { $0 } })
        // A reply that was already on its way describes the connection before that.
        known.withLock { $0 = 1 }
        let _: ViewState = try await RustBridge.shared.command("get_state")
        try await send()

        #expect(seen.withLock { $0 } == [.null, .null, .null, .int(0), .int(0), .int(0), .int(2), .int(2), .int(2)])
    }

    @Test("Generated request bodies reach the bridge as the JSON the server contract names, omitting an absent token")
    func generatedRequestBodiesOnTheWire() async throws {
        let seen = OSAllocatedUnfairLock(initialState: [JSONValue]())
        RustBridge.shared.setMockHandler { _, payload in
            let sent = try JSONDecoder().decode(JSONValue.self, from: Data(payload.utf8))
            seen.withLock { $0.append(sent) }
            return "null"
        }
        defer { RustBridge.shared.setMockHandler(nil) }
        func envelope(_ path: String, _ body: [String: JSONValue]) -> JSONValue {
            .object(["method": .string("PUT"), "path": .string(path), "body": .object(body)])
        }

        let _: JSONValue = try await RustBridge.shared.api(
            "PUT", "/accounts/7/key-quota-settings",
            encodable: AccountQuotaBody(expected_revision: "r1", access_token: nil)
        )
        let _: JSONValue = try await RustBridge.shared.api(
            "PUT", "/accounts/7/key-quota-settings",
            encodable: AccountQuotaBody(expected_revision: "r1", access_token: "tok-example")
        )
        let _: JSONValue = try await RustBridge.shared.api(
            "PUT", "/config/key-quota",
            encodable: GlobalQuotaBody(expected_revision: "r2", seconds: 0)
        )
        let _: JSONValue = try await RustBridge.shared.api(
            "PUT", "/config/oauth",
            encodable: ConfigUpdateBody(expected_revision: "r3", changes: ["oauth_daily_test_enabled": .bool(false), "ids": .array([.int(1)])])
        )

        #expect(seen.withLock { $0 } == [
            envelope("/accounts/7/key-quota-settings", ["expected_revision": .string("r1")]),
            envelope("/accounts/7/key-quota-settings", ["expected_revision": .string("r1"), "access_token": .string("tok-example")]),
            envelope("/config/key-quota", ["expected_revision": .string("r2"), "seconds": .int(0)]),
            envelope("/config/oauth", [
                "expected_revision": .string("r3"),
                "changes": .object(["oauth_daily_test_enabled": .bool(false), "ids": .array([.int(1)])]),
            ]),
        ])
    }

    @Test("A lightweight event after an undecodable full one keeps the accounts, reports the failure, and re-reads the state once per snapshot")
    @MainActor
    func undecodableSnapshotKeepsAccountsAndResyncs() async throws {
        func event(revision: Int, online: Bool = true, snapshot: String?) -> [UInt8] {
            let body = snapshot.map { #""snapshot":\#($0)"# } ?? #""snapshot_unchanged":true"#
            return Array(#"{"connection_revision":1,"snapshot_revision":\#(revision),"connected":true,"online":\#(online),"error":"","preferences":{"base_url":"https://a.example.invalid","connections":[]},\#(body)}"#.utf8)
        }
        func snapshot(accounts: String) -> String {
            #"{"observed_at":"2026-11-25T01:00:00Z","accounts":[\#(accounts)],"groups":[],"errors":[],"recoveries":[]}"#
        }
        func account(_ id: Int) -> String {
            #"{"id":\#(id),"name":"Acc-\#(id)","priority":1,"platform":"openai","type":"oauth","status":"active","schedulable":true,"available":true,"group_ids":[],"blockers":[],"version":"v1","operation_versions":{}}"#
        }
        func send(_ bytes: [UInt8]) {
            bytes.withUnsafeBufferPointer { sub2ops_macos_on_event(kind: 1, ptr: $0.baseAddress, len: $0.count) }
        }
        let healed = String(decoding: event(revision: 8, snapshot: snapshot(accounts: "\(account(7)),\(account(8))")), as: UTF8.self)
        let stateReads = OSAllocatedUnfairLock(initialState: 0)
        RustBridge.shared.setMockHandler { cmd, _ in
            guard cmd == "get_state" else { return "null" }
            switch stateReads.withLock({ $0 += 1; return $0 }) {
            case 1: return #"{"connection_revision":1,"connected":true,"online":true,"error":"","preferences":{"base_url":"https://a.example.invalid","connections":[]},"snapshot":null}"#
            case 2: throw RustBridgeError("响应数据解析失败", code: "invalid_response")
            default: return healed
            }
        }
        let store = AppStore()
        defer {
            store.stop()
            RustBridge.shared.setMockHandler(nil)
        }
        store.bindBridge()
        #expect(await waitFor { store.ready })

        send(event(revision: 7, snapshot: snapshot(accounts: account(7))))
        #expect(await waitFor { store.accounts.map(\.id) == [7] })

        // Revision 8 arrives in a shape this client cannot read, then only its header changes.
        send(event(revision: 8, snapshot: snapshot(accounts: #"{"id":"not-a-number"}"#)))
        #expect(await waitFor { store.stateError == "云端数据解析失败" })
        send(event(revision: 8, online: false, snapshot: nil))
        #expect(await waitFor { stateReads.withLock { $0 } == 2 && !store.stateResyncing })
        #expect(store.accounts.map(\.id) == [7])
        #expect(store.hasSnapshot && store.state.online)
        #expect(store.stateError == "响应数据解析失败")

        // The same unreadable snapshot is not asked for again.
        send(event(revision: 8, online: false, snapshot: nil))
        try await Task.sleep(for: .milliseconds(40))
        #expect(stateReads.withLock { $0 } == 2)

        // Retrying reads a state that decodes; later header-only events build on it without another read.
        store.resyncState()
        #expect(await waitFor { store.accounts.map(\.id) == [7, 8] })
        #expect(store.stateError.isEmpty)
        send(event(revision: 8, online: false, snapshot: nil))
        #expect(await waitFor { !store.state.online })
        #expect(store.accounts.map(\.id) == [7, 8])
        #expect(stateReads.withLock { $0 } == 3)
    }

    @Test("The connection header, the snapshot's revision and its contents are observed apart")
    @MainActor
    func stateIsObservedInParts() {
        func state(revision: UInt64, accounts: [Int] = [1], recoveries: [Recovery] = [], pinned: Bool = false, observed: String = "2026-12-01T00:00:00Z") -> ViewState {
            ViewState(
                connection_revision: 1,
                snapshot_revision: revision,
                connected: true,
                online: true,
                snapshot: Snapshot(observed_at: observed, accounts: accounts.map { Account(id: $0, name: "#\($0)") }, recoveries: recoveries),
                preferences: Preferences(base_url: "https://a.example.invalid", pinned: pinned)
            )
        }
        let store = AppStore()
        defer { store.stop() }
        store.applyViewState(state(revision: 1))

        /// Which parts notify when `next` is applied.
        func changed(by next: ViewState) -> Set<String> {
            let seen = OSAllocatedUnfairLock(initialState: Set<String>())
            func watch(_ name: String, _ read: () -> Void) {
                withObservationTracking(read) { _ = seen.withLock { $0.insert(name) } }
            }
            watch("header") { _ = store.state }
            watch("revision") { _ = store.snapshotRevision }
            watch("accounts") { _ = store.accounts }
            watch("recoveries") { _ = store.recoveries }
            watch("clock") { _ = store.observedClock.raw }
            store.applyViewState(next)
            return seen.withLock { $0 }
        }
        #expect(changed(by: state(revision: 2, accounts: [1, 2])) == ["revision", "accounts"])
        #expect(changed(by: state(revision: 2, accounts: [1, 2], pinned: true)) == ["header"])
        #expect(changed(by: state(revision: 2, accounts: [1, 2], pinned: true, observed: "2026-12-01T00:00:02Z")) == ["clock"])
        let recovery = try? JSONDecoder().decode(Recovery.self, from: Data(#"{"id":5,"account_id":1}"#.utf8))
        #expect(changed(by: state(revision: 3, accounts: [1, 2], recoveries: [recovery].compactMap { $0 }, pinned: true, observed: "2026-12-01T00:00:02Z")) == ["revision", "recoveries"])
        #expect(store.recoveries.map(\.recordId) == [5])
    }

    @Test("ViewState reuses cached Snapshot on snapshot_unchanged and unchanged revision while updating observed_at and invalidating on change")
    func viewStateCachedSnapshotReuse() throws {
        let cachedSnap = Snapshot(
            observed_at: "2026-10-01T08:00:00Z",
            accounts: [Account(id: 7, name: "Cached-Codex")],
            groups: [Group(id: 1, name: "Main")]
        )
        let context = CachedSnapshotContext(
            connectionKey: "3|https://prod.example.invalid",
            snapshotRevision: 9001,
            snapshot: cachedSnap
        )

        let decoder = JSONDecoder()
        decoder.userInfo[ViewState.cachedSnapshotUserInfoKey] = context

        // 1. C FFI `snapshot_unchanged: true` with `"snapshot"` omitted reuses cached Snapshot cleanly
        //    and defaults omitted capability flags (`key_quota_fast_read`, `operation_long_poll`) to false
        let unchangedOmittedJSON = Data("""
        {
          "platform":"macos",
          "connection_revision":3,
          "snapshot_revision":9001,
          "connected":true,
          "online":true,
          "error":"",
          "snapshot_unchanged":true,
          "preferences":{"base_url":"https://prod.example.invalid","connections":[]}
        }
        """.utf8)
        let reusedOmitted = try decoder.decode(ViewState.self, from: unchangedOmittedJSON)
        #expect(reusedOmitted.snapshot == cachedSnap)
        #expect(!reusedOmitted.key_quota_fast_read)
        #expect(!reusedOmitted.operation_long_poll)

        // 2. C FFI `snapshot_unchanged: true` + `snapshot_observed_at` + capability flags updates observed_at and preserves ViewState Equatable
        let unchangedObservedJSON = Data("""
        {
          "platform":"macos",
          "foreground":true,
          "initializing":false,
          "connection_revision":3,
          "snapshot_revision":9001,
          "connected":true,
          "online":true,
          "error":"",
          "key_quota_fast_read":true,
          "operation_long_poll":true,
          "snapshot_unchanged":true,
          "snapshot_observed_at":"2026-10-01T08:00:04Z",
          "preferences":{"base_url":"https://prod.example.invalid","connections":[]}
        }
        """.utf8)
        let reusedObserved = try decoder.decode(ViewState.self, from: unchangedObservedJSON)
        #expect(reusedObserved.snapshot?.accounts.map(\.name) == ["Cached-Codex"])
        #expect(reusedObserved.snapshot?.observed_at == "2026-10-01T08:00:04Z")
        #expect(reusedObserved.key_quota_fast_read)
        #expect(reusedObserved.operation_long_poll)
        let expectedEquivalent = ViewState(
            foreground: true,
            initializing: false,
            connection_revision: 3,
            snapshot_revision: 9001,
            connected: true,
            online: true,
            error: "",
            snapshot: Snapshot(
                observed_at: "2026-10-01T08:00:04Z",
                accounts: [Account(id: 7, name: "Cached-Codex")],
                groups: [Group(id: 1, name: "Main")]
            ),
            preferences: Preferences(base_url: "https://prod.example.invalid", connections: []),
            key_quota_fast_read: true,
            operation_long_poll: true
        )
        #expect(reusedObserved == expectedEquivalent)

        // Same connectionKey + snapshotRevision with inline snapshot also reuses cached accounts while updating observed_at
        let sameRevJSON = Data("""
        {
          "platform":"macos",
          "connection_revision":3,
          "snapshot_revision":9001,
          "connected":true,
          "online":true,
          "error":"",
          "snapshot":{"observed_at":"2026-10-01T08:00:08Z","accounts":[]},
          "preferences":{"base_url":"https://prod.example.invalid","connections":[]}
        }
        """.utf8)
        let reused = try decoder.decode(ViewState.self, from: sameRevJSON)
        #expect(reused.snapshot?.accounts.map(\.name) == ["Cached-Codex"])
        #expect(reused.snapshot?.observed_at == "2026-10-01T08:00:08Z")

        // 3. Different snapshot_revision decodes fresh payload (and does not reuse stale cache on snapshot_unchanged)
        let freshState = ViewState(
            foreground: true,
            initializing: false,
            connection_revision: 3,
            snapshot_revision: 9002,
            connected: true,
            online: true,
            error: "",
            snapshot: Snapshot(
                observed_at: "2026-10-01T08:00:16Z",
                accounts: [Account(id: 8, name: "Fresh-Codex")],
                groups: [Group(id: 1, name: "Main")]
            ),
            preferences: Preferences(base_url: "https://prod.example.invalid", connections: [])
        )
        let nextRevJSON = try JSONEncoder().encode(freshState)
        let refreshed = try decoder.decode(ViewState.self, from: nextRevJSON)
        #expect(refreshed.snapshot?.accounts.map(\.name) == ["Fresh-Codex"])

        // 4. Different connection_revision invalidates cached snapshot even when snapshot_revision matches
        let nextConnJSON = Data("""
        {
          "platform":"macos",
          "connection_revision":4,
          "snapshot_revision":9001,
          "connected":true,
          "online":true,
          "error":"",
          "snapshot":{"observed_at":"2026-10-01T08:00:20Z","accounts":[{"id":9,"name":"Conn4-Codex","priority":1,"platform":"openai","type":"oauth","status":"active","schedulable":true,"available":true,"group_ids":[],"blockers":[],"version":"v1","operation_versions":{}}],"groups":[],"errors":[],"recoveries":[]},
          "preferences":{"base_url":"https://prod.example.invalid","connections":[]}
        }
        """.utf8)
        let nextConnDecoded = try decoder.decode(ViewState.self, from: nextConnJSON)
        #expect(nextConnDecoded.snapshot?.accounts.map(\.name) == ["Conn4-Codex"])

        let mismatchedUnchangedJSON = Data("""
        {
          "platform":"macos",
          "connection_revision":4,
          "snapshot_revision":9001,
          "connected":true,
          "online":true,
          "error":"",
          "snapshot_unchanged":true,
          "preferences":{"base_url":"https://prod.example.invalid","connections":[]}
        }
        """.utf8)
        #expect(throws: ViewState.SnapshotCacheMiss(connectionKey: "4|https://prod.example.invalid", snapshotRevision: 9001)) {
            try decoder.decode(ViewState.self, from: mismatchedUnchangedJSON)
        }

        // 5. Disconnect `"snapshot": null` strictly clears snapshot even if revision header matches
        let nullSnapJSON = Data("""
        {
          "platform":"macos",
          "connection_revision":3,
          "snapshot_revision":9001,
          "connected":false,
          "online":false,
          "error":"",
          "snapshot":null,
          "preferences":{"base_url":"https://prod.example.invalid","connections":[]}
        }
        """.utf8)
        let cleared = try decoder.decode(ViewState.self, from: nullSnapJSON)
        #expect(cleared.snapshot == nil)
    }

    @Test("OperationStore pollOnce tracks request sequence so target switches and publish writes reject stale in-flight replies")
    @MainActor
    func operationStorePollTargetIsolation() async throws {
        let allGate = OSAllocatedUnfairLock<CheckedContinuation<String, Never>?>(initialState: nil)
        let batchGate = OSAllocatedUnfairLock<CheckedContinuation<String, Never>?>(initialState: nil)
        RustBridge.shared.setMockHandler { _, payload in
            if payload.contains("batch_id=batch-1") {
                return await withCheckedContinuation { cont in
                    batchGate.withLock { $0 = cont }
                }
            }
            if payload.contains("/account-operations") {
                return await withCheckedContinuation { cont in
                    allGate.withLock { $0 = cont }
                }
            }
            return "{}"
        }
        let staleGlobalRunningJSON = String(
            decoding: try JSONEncoder().encode(
                OperationListReply(
                    pending: 1,
                    items: [Operation(id: "b-existing", account_id: 10, account_name: "BatchAcc", action: "test", status: "running")]
                )
            ),
            as: UTF8.self
        )
        let batchCompletedJSON = String(
            decoding: try JSONEncoder().encode(
                OperationListReply(
                    pending: 0,
                    items: [Operation(id: "b-existing", account_id: 10, account_name: "BatchAcc", action: "test", status: "completed")]
                )
            ),
            as: UTF8.self
        )
        let freshGlobalCancelledJSON = String(
            decoding: try JSONEncoder().encode(
                OperationListReply(
                    pending: 0,
                    items: [Operation(id: "b-existing", account_id: 10, account_name: "BatchAcc", action: "test", status: "cancelled")]
                )
            ),
            as: UTF8.self
        )
        let ops = OperationStore()
        defer {
            ops.stop()
            RustBridge.shared.setMockHandler(nil)
        }
        ops.bindConnection("https://a.example.invalid:true:1")
        // Activate online state so setting isOpen / batchId triggers startPollingIfNeeded automatically
        ops.startPollingIfNeeded(online: true, active: false)

        // 1. Dispatch full-list GET, switch to batch view, let batch GET finish as `completed`,
        //    then resolve stale full-list GET (`running`): stale reply must NOT regress shared `rows` or `batchItems`.
        let allPoll = Task { await ops.pollOnce() }
        let deadline = ContinuousClock.now + .seconds(2)
        while allGate.withLock({ $0 == nil }) && ContinuousClock.now < deadline {
            try await Task.sleep(for: .milliseconds(5))
        }
        let staleAllCont = allGate.withLock { let c = $0; $0 = nil; return c }
        ops.batchId = "batch-1"
        ops.batchItems = [Operation(id: "b-existing", account_id: 10, account_name: "BatchAcc", action: "test", status: "running")]
        ops.isOpen = true
        while batchGate.withLock({ $0 == nil }) && ContinuousClock.now < deadline {
            try await Task.sleep(for: .milliseconds(5))
        }
        batchGate.withLock { let c = $0; $0 = nil; return c }?.resume(returning: batchCompletedJSON)
        while ops.rows.first?.status != "completed" && ContinuousClock.now < deadline {
            try await Task.sleep(for: .milliseconds(5))
        }
        #expect(ops.batchItems.map(\.status) == ["completed"])
        #expect(ops.rows.map(\.status) == ["completed"])

        staleAllCont?.resume(returning: staleGlobalRunningJSON)
        await allPoll.value
        #expect(ops.error.isEmpty)
        #expect(ops.batchItems.map(\.status) == ["completed"])
        #expect(ops.rows.map(\.status) == ["completed"])

        // 2. Start another batch GET, switch back to full list so a newer full-list GET resolves as `cancelled`,
        //    then resolve the cancelled in-flight batch GET (`running`): must NOT overwrite `rows` or `batchItems`.
        let staleBatchPoll = Task { await ops.pollOnce() }
        while batchGate.withLock({ $0 == nil }) && ContinuousClock.now < deadline {
            try await Task.sleep(for: .milliseconds(5))
        }
        let staleBatchCont = batchGate.withLock { let c = $0; $0 = nil; return c }
        ops.batchId = nil
        ops.batchItems = []
        while allGate.withLock({ $0 == nil }) && ContinuousClock.now < deadline {
            try await Task.sleep(for: .milliseconds(5))
        }
        allGate.withLock { let c = $0; $0 = nil; return c }?.resume(returning: freshGlobalCancelledJSON)
        while ops.rows.first?.status != "cancelled" && ContinuousClock.now < deadline {
            try await Task.sleep(for: .milliseconds(5))
        }
        staleBatchCont?.resume(returning: staleGlobalRunningJSON)
        await staleBatchPoll.value
        #expect(ops.error.isEmpty)
        #expect(ops.batchItems.isEmpty)
        #expect(ops.rows.map(\.status) == ["cancelled"])

        // 3. `publish` while a full-list `pollOnce` is in flight must invalidate that pre-publish poll reply.
        ops.stop()
        ops.bindConnection("https://b.example.invalid:true:2")
        let prePublishPoll = Task { await ops.pollOnce() }
        while allGate.withLock({ $0 == nil }) && ContinuousClock.now < deadline {
            try await Task.sleep(for: .milliseconds(5))
        }
        let prePublishCont = allGate.withLock { let c = $0; $0 = nil; return c }
        ops.publish(Operation(id: "b-existing", account_id: 10, account_name: "BatchAcc", action: "test", status: "completed"))
        #expect(ops.rows.map(\.status) == ["completed"])

        prePublishCont?.resume(returning: staleGlobalRunningJSON)
        await prePublishPoll.value
        #expect(ops.rows.map(\.status) == ["completed"])
    }

    @Test("OperationStore long-polls with wait_ms=1500 when operation_long_poll is enabled, backs off on fast no-progress replies, and propagates ViewState capability flags")
    @MainActor
    func operationStoreLongPollBackoffAndCapabilityPropagation() async throws {
        let store = AppStore()
        defer {
            store.stop()
            RustBridge.shared.setMockHandler(nil)
        }
        let snap = Snapshot(observed_at: "2026-11-28T00:00:00Z", accounts: [Account(id: 1, name: "Codex")])
        store.applyViewState(
            ViewState(
                connection_revision: 1,
                snapshot_revision: 500,
                connected: true,
                online: true,
                snapshot: snap,
                preferences: Preferences(base_url: "https://a.example.invalid/sub2ops"),
                key_quota_fast_read: false,
                operation_long_poll: false
            )
        )
        #expect(!store.operations.operationLongPoll)

        // Capability flags update cleanly even when snapshot_revision is unchanged
        store.applyViewState(
            ViewState(
                connection_revision: 1,
                snapshot_revision: 500,
                connected: true,
                online: true,
                snapshot: snap,
                preferences: Preferences(base_url: "https://a.example.invalid/sub2ops"),
                key_quota_fast_read: true,
                operation_long_poll: true
            )
        )
        #expect(store.state.key_quota_fast_read)
        #expect(store.operations.operationLongPoll)

        // pendingLabelByAccount stays put across updates that do not change what a row shows
        store.operations.setOperations([
            Operation(id: "op-a", account_id: 1, account_name: "Codex", action: "test", status: "running"),
        ])
        #expect(store.operations.pendingLabelByAccount == [1: "1 项待办"])
        store.operations.setOperations([
            Operation(id: "op-a", account_id: 1, account_name: "Codex", action: "test", status: "checking"),
        ])
        #expect(store.operations.pendingLabelByAccount == [1: "1 项待办"])

        // Long-poll followOperation sends ?after_event=...&wait_ms=1500 and applies adaptive backoff if a fast (<50ms) reply makes no progress
        let seenPaths = OSAllocatedUnfairLock<[String]>(initialState: [])
        let opPolls = OSAllocatedUnfairLock<Int>(initialState: 0)
        RustBridge.shared.setMockHandler { _, payload in
            if let data = payload.data(using: .utf8),
               let json = try? JSONDecoder().decode([String: JSONValue].self, from: data),
               let path = json["path"]?.stringValue
            {
                seenPaths.withLock { $0.append(path) }
                if path.hasPrefix("/account-operations/job-lp") {
                    let idx = opPolls.withLock { n -> Int in
                        n += 1
                        return n
                    }
                    if idx == 1 {
                        // Fast (<50ms) reply with zero status/event progress -> must trigger adaptive backoff before poll #2
                        return #"{"id":"job-lp","account_id":1,"account_name":"Codex","action":"test","status":"running","next_event":1,"requested":{},"events":[]}"#
                    }
                    return #"{"id":"job-lp","account_id":1,"account_name":"Codex","action":"test","status":"completed","next_event":2,"requested":{},"result":{"verified":true},"events":[{"type":"chunk","text":"ok"}]}"#
                }
                if path.hasPrefix("/account-operations?batch_id=batch-lp") {
                    return #"{"pending":0,"items":[{"id":"b-1","account_id":1,"account_name":"Codex","action":"test","status":"completed","requested":{}}]}"#
                }
            }
            return "null"
        }

        let initialOp = try JSONDecoder().decode(
            Operation.self,
            from: Data(#"{"id":"job-lp","account_id":1,"account_name":"Codex","action":"test","status":"running","next_event":1,"requested":{},"events":[{"type":"status","text":"start"}]}"#.utf8)
        )
        var events: [String] = []
        let started = ContinuousClock.now
        let receipt = try await store.operations.followOperation(
            initial: initialOp,
            onEvent: { ev in
                if let t = ev.text { events.append(t) }
            }
        )
        let elapsed = ContinuousClock.now - started
        #expect(receipt?.verified == true)
        #expect(events.contains("ok"))
        // Poll #1 ran immediately (0ms), returned fast with no progress, so Poll #2 slept ~35ms backoff
        #expect(elapsed >= .milliseconds(25))

        let initialBatch = OperationBatch(
            batch_id: "batch-lp",
            items: [Operation(id: "b-1", account_id: 1, account_name: "Codex", action: "test", status: "running")],
            pending: 1
        )
        let finalBatch = try await store.operations.followBatch(initial: initialBatch)
        #expect(finalBatch.items.map(\.status) == ["completed"])

        let paths = seenPaths.withLock { $0 }
        #expect(paths.contains("/account-operations/job-lp?after_event=1&wait_ms=1500"))
        #expect(paths.contains("/account-operations?batch_id=batch-lp&wait_ms=1500"))

        // Disconnect resets operationLongPoll
        store.applyViewState(ViewState(connected: false, online: false))
        #expect(!store.operations.operationLongPoll)
    }

    @Test("NativeUsageReader acceptSummary invalidates stale in-flight auto-reads and errors under identical usageIdentity")
    @MainActor
    func nativeUsageReaderInvalidatesStaleInFlightRead() async throws {
        let usageGate = OSAllocatedUnfairLock<CheckedContinuation<String, Never>?>(initialState: nil)
        let errGate = OSAllocatedUnfairLock<CheckedContinuation<String, Never>?>(initialState: nil)
        let mode = OSAllocatedUnfairLock(initialState: 0)
        RustBridge.shared.setMockHandler { _, payload in
            if payload.contains("/accounts/77/usage") {
                let phase = mode.withLock { $0 }
                if phase == 0 {
                    return await withCheckedContinuation { cont in
                        usageGate.withLock { $0 = cont }
                    }
                }
                let reply = await withCheckedContinuation { cont in
                    errGate.withLock { $0 = cont }
                }
                if reply == "ERR" {
                    throw RustBridgeError("旧请求超时")
                }
                return reply
            }
            return "null"
        }
        defer { RustBridge.shared.setMockHandler(nil) }

        let account = Account(
            id: 77,
            name: "Key-77",
            platform: "openai",
            type: "apikey",
            operation_versions: ["usage": "ver-1"],
            usage: UsageSummary(branch: "apikey", windows: [], native_read: true)
        )
        let reader = NativeUsageReader()
        reader.bindConnection("https://a.example.invalid/sub2ops:0")
        reader.applyKeyQuotaSettings(KeyQuotaGlobalConfig(seconds: 60, revision: "r1"))

        // 1. Start slow auto-read, then apply fresh manual result via acceptSummary before slow read resolves
        reader.enqueueIfNeeded(accounts: [account], online: true, keyQuotaActive: true)
        let deadline = ContinuousClock.now + .seconds(2)
        while usageGate.withLock({ $0 == nil }) && ContinuousClock.now < deadline {
            try await Task.sleep(for: .milliseconds(5))
        }
        #expect(reader.isLoading(accountId: 77))

        let freshSummary = try JSONDecoder().decode(
            UsageSummary.self,
            from: Data(#"{"branch":"apikey","native_read":true,"status":"ok","stats_status":"ok","windows":[{"key":"5h","label":"5h","used_percent":15,"reset_at":null,"status":"ok","source":"oauth"}],"actions":[]}"#.utf8)
        )
        reader.acceptSummary(account: account, summary: freshSummary)
        #expect(!reader.isLoading(accountId: 77))
        #expect(reader.resolvedUsage(for: account)?.windows.first?.used_percent == 15)

        // Stale response with old used_percent=90 arrives late -> must NOT overwrite fresh 15!
        usageGate.withLock { let c = $0; $0 = nil; return c }?.resume(
            returning: #"{"branch":"apikey","native_read":true,"status":"ok","stats_status":"ok","windows":[{"key":"5h","label":"5h","used_percent":90,"reset_at":null,"status":"ok","source":"oauth"}],"actions":[]}"#
        )
        try await Task.sleep(for: .milliseconds(30))
        #expect(reader.resolvedUsage(for: account)?.windows.first?.used_percent == 15)

        // 2. Start another in-flight read via refresh(), apply fresh summary, then let stale read throw error -> must NOT set error!
        mode.withLock { $0 = 1 }
        reader.refresh(account: account)
        while errGate.withLock({ $0 == nil }) && ContinuousClock.now < deadline {
            try await Task.sleep(for: .milliseconds(5))
        }
        reader.acceptSummary(account: account, summary: freshSummary)
        errGate.withLock { let c = $0; $0 = nil; return c }?.resume(returning: "ERR")
        try await Task.sleep(for: .milliseconds(30))
        #expect(reader.error(for: account) == nil)
        #expect(reader.resolvedUsage(for: account)?.windows.first?.used_percent == 15)
    }
}
}
