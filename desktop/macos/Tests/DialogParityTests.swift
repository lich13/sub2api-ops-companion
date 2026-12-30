import AppKit
import Foundation
import os
import SwiftUI
import Testing
@testable import Sub2OpsMacOS

/// Shows the window dialog of the store, as the shell does.
struct WindowModalLayer: View {
    let store: AppStore

    var body: some View {
        ZStack {
            if let modal = store.windowModalView { modal }
        }
    }
}

/// Hosts one dialog at the top of a window and presses its controls where they are.
@MainActor
final class DialogStage {
    private final class Measure { var height: CGFloat = 0 }

    let window: NSWindow
    private let width: CGFloat
    private let measure = Measure()

    init<Dialog: View>(_ dialog: Dialog, width: CGFloat, height: CGFloat = 900) {
        self.width = width
        let measure = measure
        window = SyntheticClick.host(
            VStack(spacing: 0) {
                dialog.onGeometryChange(for: CGFloat.self) { $0.size.height } action: { measure.height = $0 }
                Spacer(minLength: 0)
            },
            size: CGSize(width: width, height: height)
        )
    }

    func close() { SyntheticClick.teardown(window) }

    /// The last button of the footer, which confirms or saves.
    func pressLastButton() async {
        await press(fromLeft: width - 20 - 24, fromBottom: 14 + DS.controlHeight / 2)
    }

    func press(fromLeft x: CGFloat, fromBottom y: CGFloat) async {
        window.contentView?.layoutSubtreeIfNeeded()
        await press(CGPoint(x: x, y: measure.height - y))
    }

    /// `point` counts from the top left of the dialog.
    func press(_ point: CGPoint) async {
        window.contentView?.layoutSubtreeIfNeeded()
        SyntheticClick.click(window, at: point)
        // The task the button started runs once this one lets go of the main actor.
        try? await Task.sleep(for: .milliseconds(20))
        window.contentView?.layoutSubtreeIfNeeded()
    }
}

extension Sub2OpsMacOSTestRoot {
@Suite("Dialog parity", .serialized)
struct DialogParityTests {
    static func request(_ payload: String) -> (method: String, path: String) {
        guard let data = payload.data(using: .utf8),
              let json = try? JSONDecoder().decode([String: JSONValue].self, from: data)
        else { return ("", "") }
        return (json["method"]?.stringValue ?? "GET", json["path"]?.stringValue ?? "")
    }

    static func operation(_ json: String) throws -> OperationHeader {
        try JSONDecoder().decode(OperationHeader.self, from: Data(json.utf8))
    }

    @MainActor
    static func waitUntil(_ timeout: Duration = .seconds(3), _ condition: () -> Bool) async -> Bool {
        let deadline = ContinuousClock.now + timeout
        while !condition() {
            if ContinuousClock.now >= deadline { return false }
            try? await Task.sleep(for: .milliseconds(10))
        }
        return true
    }

    @MainActor
    static func onlineStore(account: Account) -> AppStore {
        let store = AppStore()
        store.applyViewState(
            ViewState(
                connection_revision: 1,
                snapshot_revision: 10,
                connected: true,
                online: true,
                snapshot: Snapshot(observed_at: "2026-12-01T00:00:00Z", accounts: [account]),
                preferences: Preferences(base_url: "https://dialogs.example.invalid/sub2ops"),
                key_quota_fast_read: true,
                operation_long_poll: true
            )
        )
        return store
    }

    // MARK: - Batch connection test banner

    @Test("Batch banner counts a completed job as passed only when the test succeeded")
    @MainActor
    func batchBannerPassDeterminationAndItemText() throws {
        let passed = try Self.operation(#"{"id":"a","account_id":1,"account_name":"A","action":"test","status":"completed","requested":{},"result":{"success":true,"requested_model":"gpt-x","actual_model":"gpt-y","duration_ms":1234}}"#)
        let failed = try Self.operation(#"{"id":"b","account_id":2,"account_name":"B","action":"test","status":"completed","requested":{"model_id":"gpt-x"},"result":{"success":false,"error":"上游 401"}}"#)
        let running = try Self.operation(#"{"id":"c","account_id":3,"account_name":"C","action":"test","status":"running","requested":{}}"#)
        let notRun = try Self.operation(#"{"id":"d","account_id":4,"account_name":"D","action":"test","status":"failed","reason":"账号已变化","requested":{}}"#)

        #expect(ConnectionBatchBanner.isPassed(passed))
        #expect(!ConnectionBatchBanner.isPassed(failed))
        #expect(ConnectionBatchBanner.statusText(passed) == "测试通过")
        #expect(ConnectionBatchBanner.statusText(failed) == "测试失败")
        #expect(ConnectionBatchBanner.statusText(running) == "测试中")
        #expect(ConnectionBatchBanner.statusText(notRun) == "未执行")
        let labels = ["queued", "checking", "needs_confirmation", "cancelled", "superseded", "mystery"].map {
            ConnectionBatchBanner.statusText(OperationHeader(id: $0, account_id: 9, account_name: "X", action: "test", status: $0))
        }
        #expect(labels == ["等待执行", "核对结果", "待核对", "已停止", "已替代", "待核对"])

        let inFlight = OperationBatch(batch_id: "b1", items: [passed, failed, running], pending: 1)
        #expect(ConnectionBatchBanner.progressText(inFlight) == "已完成 2/3 · 通过 1")
        #expect(!ConnectionBatchBanner.isFinished(inFlight))
        let done = OperationBatch(batch_id: "b1", items: [passed, failed, notRun], pending: 0)
        #expect(ConnectionBatchBanner.progressText(done) == "已结束 3/3 · 通过 1")
        #expect(ConnectionBatchBanner.isFinished(done))

        #expect(ConnectionBatchBanner.modelText(passed) == "gpt-x → gpt-y")
        #expect(ConnectionBatchBanner.modelText(failed) == "gpt-x → 未返回")
        #expect(ConnectionBatchBanner.modelText(running) == "原生默认")
        #expect(ConnectionBatchBanner.durationText(passed) == "1.23 s")
        #expect(ConnectionBatchBanner.durationText(running) == "—")
        #expect(ConnectionBatchBanner.feedbackText(failed) == "上游 401")
        #expect(ConnectionBatchBanner.feedbackText(notRun) == "账号已变化")
        #expect(ConnectionBatchBanner.feedbackText(running) == "—")
    }

    @Test("Batch banner dismisses every finished batch after the delay, including failures")
    @MainActor
    func batchBannerAutoDismissesAnyTerminalBatch() async throws {
        final class Counter { var value = 0 }
        let failed = try Self.operation(#"{"id":"f","account_id":1,"account_name":"A","action":"test","status":"completed","requested":{},"result":{"success":false}}"#)
        let running = try Self.operation(#"{"id":"r","account_id":2,"account_name":"B","action":"test","status":"running","requested":{}}"#)

        func host(_ batch: OperationBatch, counter: Counter) -> NSWindow {
            SyntheticClick.host(
                ConnectionBatchBanner(
                    batch: batch,
                    onOpenBatchDetails: { _ in },
                    onDismiss: { counter.value += 1 },
                    dismissDelay: .milliseconds(40)
                ),
                size: CGSize(width: 720, height: 120)
            )
        }

        let finishedCounter = Counter()
        let finishedWin = host(OperationBatch(batch_id: "done", items: [failed], pending: 0), counter: finishedCounter)
        defer { SyntheticClick.teardown(finishedWin) }
        let runningCounter = Counter()
        let runningWin = host(OperationBatch(batch_id: "busy", items: [failed, running], pending: 1), counter: runningCounter)
        defer { SyntheticClick.teardown(runningWin) }

        #expect(await Self.waitUntil { finishedCounter.value == 1 })
        try await Task.sleep(for: .milliseconds(150))
        #expect(finishedCounter.value == 1)
        #expect(runningCounter.value == 0)
    }

    // MARK: - Connection test dialog run

    static let testAccount = Account(
        id: 501,
        name: "Codex-Test",
        platform: "grok",
        type: "oauth",
        version: "v1",
        operation_versions: ["test": "t1"]
    )

    static func job(_ id: String, status: String, events: String = "[]", result: String = "null") -> String {
        #"{"id":"\#(id)","account_id":501,"account_name":"Codex-Test","action":"test","status":"\#(status)","next_event":0,"requested":{},"result":\#(result),"events":\#(events)}"#
    }

    @MainActor
    final class RunHarness {
        let store: AppStore
        let lifecycle = DialogTaskLifecycle()
        let run = TestDialogRun()

        init() {
            store = DialogParityTests.onlineStore(account: DialogParityTests.testAccount)
            lifecycle.open(connectionKey: store.connectionKey)
        }

        func start() -> Task<Void, Never> {
            let generation = lifecycle.generation
            return Task { @MainActor in
                await run.start(
                    account: DialogParityTests.testAccount,
                    payload: ["confirmed": .bool(true), "mode": .string("text"), "model_id": .string(""), "prompt": .string("")],
                    store: store,
                    lifecycle: lifecycle,
                    generation: generation
                )
            }
        }

        func tearDown() {
            lifecycle.close()
            run.discardMedia()
            store.stop()
            RustBridge.shared.setMockHandler(nil)
        }
    }

    @Test("Test dialog reports a stream that ends without a terminal event instead of a pass")
    @MainActor
    func testDialogStreamEndWithoutTerminalEvent() async throws {
        RustBridge.shared.setMockHandler { _, payload in
            let (method, path) = Self.request(payload)
            if method == "POST" && path == "/accounts/501/operations" {
                return Self.job("job-a", status: "running")
            }
            if path.hasPrefix("/account-operations/job-a") {
                return Self.job("job-a", status: "completed", events: #"[{"type":"status","text":"测试中"}]"#, result: #"{"success":true}"#)
            }
            return "null"
        }
        let harness = RunHarness()
        defer { harness.tearDown() }

        await harness.start().value
        #expect(harness.run.errorText == "连接结束，未收到完成结果")
        #expect(harness.run.statusLine != "测试通过")
        #expect(!harness.run.running)
    }

    @Test("Test dialog keeps following the job when cancelling an existing task fails")
    @MainActor
    func testDialogCancelFailureWithJobIdKeepsTracking() async throws {
        let pollGate = OSAllocatedUnfairLock<CheckedContinuation<String, Never>?>(initialState: nil)
        let submits = OSAllocatedUnfairLock(initialState: 0)
        RustBridge.shared.setMockHandler { _, payload in
            let (method, path) = Self.request(payload)
            if method == "POST" && path == "/accounts/501/operations" {
                submits.withLock { $0 += 1 }
                return Self.job("job-b", status: "running")
            }
            if method == "POST" && path == "/account-operations/job-b/cancel" {
                throw RustBridgeError("任务已开始，无法取消")
            }
            if path.hasPrefix("/account-operations/job-b") {
                return await withCheckedContinuation { cont in
                    pollGate.withLock { $0 = cont }
                }
            }
            return "null"
        }
        let harness = RunHarness()
        defer {
            pollGate.withLock { let c = $0; $0 = nil; return c }?.resume(returning: Self.job("job-b", status: "cancelled"))
            harness.tearDown()
        }

        let task = harness.start()
        #expect(await Self.waitUntil { harness.run.operationId == "job-b" && pollGate.withLock { $0 != nil } })
        await harness.run.cancel(store: harness.store)
        #expect(!harness.run.cancelling)
        #expect(!harness.run.cancelled)
        #expect(harness.run.errorText == "任务已开始，无法取消")
        #expect(harness.run.running)

        pollGate.withLock { let c = $0; $0 = nil; return c }?.resume(
            returning: Self.job(
                "job-b",
                status: "completed",
                events: #"[{"type":"test_complete","success":true,"duration_ms":820}]"#,
                result: #"{"success":true}"#
            )
        )
        await task.value
        #expect(harness.run.statusLine == "测试通过")
        #expect(harness.run.durationMs == 820)
        #expect(submits.withLock { $0 } == 1)
    }

    @Test("Test dialog follows the submitted job when the deferred cancel fails or the test already started, and stops it when cancelled")
    @MainActor
    func testDialogCancelBeforeJobId() async throws {
        let submitGate = OSAllocatedUnfairLock<CheckedContinuation<String, Never>?>(initialState: nil)
        let cancelReply = OSAllocatedUnfairLock<String?>(initialState: nil)
        let polls = OSAllocatedUnfairLock(initialState: 0)
        let submits = OSAllocatedUnfairLock(initialState: 0)
        RustBridge.shared.setMockHandler { _, payload in
            let (method, path) = Self.request(payload)
            if method == "POST" && path == "/accounts/501/operations" {
                submits.withLock { $0 += 1 }
                return await withCheckedContinuation { cont in
                    submitGate.withLock { $0 = cont }
                }
            }
            if method == "POST" && path == "/account-operations/job-c/cancel" {
                guard let reply = cancelReply.withLock({ $0 }) else {
                    throw RustBridgeError("取消请求失败")
                }
                return reply
            }
            if path.hasPrefix("/account-operations/job-c") {
                polls.withLock { $0 += 1 }
                return Self.job(
                    "job-c",
                    status: "completed",
                    events: #"[{"type":"test_complete","success":true}]"#,
                    result: #"{"success":true}"#
                )
            }
            return "null"
        }
        let harness = RunHarness()
        defer {
            submitGate.withLock { let c = $0; $0 = nil; return c }?.resume(returning: Self.job("job-c", status: "cancelled"))
            harness.tearDown()
        }

        // Cancel request fails: restore, show the error and keep following without resubmitting.
        let first = harness.start()
        #expect(await Self.waitUntil { submitGate.withLock { $0 != nil } })
        await harness.run.cancel(store: harness.store)
        #expect(harness.run.cancelling)
        #expect(!harness.run.cancelled)
        submitGate.withLock { let c = $0; $0 = nil; return c }?.resume(returning: Self.job("job-c", status: "running"))
        await first.value
        #expect(!harness.run.cancelling)
        #expect(!harness.run.cancelled)
        #expect(harness.run.errorText == "取消请求失败")
        #expect(harness.run.statusLine == "测试通过")
        #expect(polls.withLock { $0 } >= 1)
        #expect(submits.withLock { $0 } == 1)

        // The server cancels the job: stop without following.
        cancelReply.withLock { $0 = Self.job("job-c", status: "cancelled") }
        polls.withLock { $0 = 0 }
        let second = harness.start()
        #expect(await Self.waitUntil { submitGate.withLock { $0 != nil } })
        await harness.run.cancel(store: harness.store)
        submitGate.withLock { let c = $0; $0 = nil; return c }?.resume(returning: Self.job("job-c", status: "running"))
        await second.value
        #expect(harness.run.cancelled)
        #expect(harness.run.statusLine == "已取消，未重放请求")
        #expect(harness.run.errorText.isEmpty)
        #expect(polls.withLock { $0 } == 0)
        #expect(submits.withLock { $0 } == 2)

        // The test already started and the server leaves it running: follow it to its own result.
        cancelReply.withLock { $0 = Self.job("job-c", status: "running") }
        polls.withLock { $0 = 0 }
        let third = harness.start()
        #expect(await Self.waitUntil { submitGate.withLock { $0 != nil } })
        await harness.run.cancel(store: harness.store)
        submitGate.withLock { let c = $0; $0 = nil; return c }?.resume(returning: Self.job("job-c", status: "running"))
        await third.value
        #expect(!harness.run.cancelled)
        #expect(harness.run.statusLine == "测试通过")
        #expect(harness.run.errorText.isEmpty)
        #expect(polls.withLock { $0 } >= 1)
        #expect(submits.withLock { $0 } == 3)
    }

    @Test("Test dialog keeps applying events while a cancel is pending, shows the finished result and surfaces a late cancel failure")
    @MainActor
    func testDialogCancelRacingCompletion() async throws {
        let pollGate = OSAllocatedUnfairLock<CheckedContinuation<String, Never>?>(initialState: nil)
        let cancelGate = OSAllocatedUnfairLock<CheckedContinuation<String, Never>?>(initialState: nil)
        RustBridge.shared.setMockHandler { _, payload in
            let (method, path) = Self.request(payload)
            if method == "POST" && path == "/accounts/501/operations" {
                return Self.job("job-d", status: "running")
            }
            if method == "POST" && path == "/account-operations/job-d/cancel" {
                let reply: String = await withCheckedContinuation { cont in
                    cancelGate.withLock { $0 = cont }
                }
                if reply == "FAIL" {
                    throw RustBridgeError("取消请求失败")
                }
                return reply
            }
            if path.hasPrefix("/account-operations/job-d") {
                return await withCheckedContinuation { cont in
                    pollGate.withLock { $0 = cont }
                }
            }
            return "null"
        }
        let harness = RunHarness()
        defer {
            pollGate.withLock { let c = $0; $0 = nil; return c }?.resume(returning: Self.job("job-d", status: "cancelled"))
            cancelGate.withLock { let c = $0; $0 = nil; return c }?.resume(returning: Self.job("job-d", status: "cancelled"))
            harness.tearDown()
        }
        let finished = Self.job(
            "job-d",
            status: "completed",
            events: #"[{"type":"content","text":"pong"},{"type":"test_complete","success":true,"duration_ms":640}]"#,
            result: #"{"success":true}"#
        )

        // The test finishes while the cancel request is in flight; the server then returns the completed job.
        let first = harness.start()
        #expect(await Self.waitUntil { harness.run.operationId == "job-d" && pollGate.withLock { $0 != nil } })
        let firstCancel = Task { @MainActor in await harness.run.cancel(store: harness.store) }
        #expect(await Self.waitUntil { cancelGate.withLock { $0 != nil } })
        #expect(harness.run.cancelling)
        pollGate.withLock { let c = $0; $0 = nil; return c }?.resume(returning: finished)
        await first.value
        #expect(harness.run.outputText == "pong")
        #expect(harness.run.statusLine == "测试通过")
        #expect(harness.run.durationMs == 640)
        cancelGate.withLock { let c = $0; $0 = nil; return c }?.resume(returning: finished)
        await firstCancel.value
        #expect(!harness.run.cancelling)
        #expect(!harness.run.cancelled)
        #expect(harness.run.statusLine == "测试通过")
        #expect(harness.run.errorText.isEmpty)

        // The cancel request fails only after the run has ended: the error still shows.
        let second = harness.start()
        #expect(await Self.waitUntil { harness.run.operationId == "job-d" && pollGate.withLock { $0 != nil } })
        let secondCancel = Task { @MainActor in await harness.run.cancel(store: harness.store) }
        #expect(await Self.waitUntil { cancelGate.withLock { $0 != nil } })
        pollGate.withLock { let c = $0; $0 = nil; return c }?.resume(returning: finished)
        await second.value
        #expect(!harness.run.running)
        cancelGate.withLock { let c = $0; $0 = nil; return c }?.resume(returning: "FAIL")
        await secondCancel.value
        #expect(!harness.run.cancelling)
        #expect(harness.run.errorText == "取消请求失败")
        #expect(harness.run.statusLine == "测试通过")
    }

    @Test("Test dialog shows the cancelled state only when the server reports the job cancelled")
    @MainActor
    func testDialogCancelConfirmedByServer() async throws {
        let pollGate = OSAllocatedUnfairLock<CheckedContinuation<String, Never>?>(initialState: nil)
        let cancelGate = OSAllocatedUnfairLock<CheckedContinuation<String, Never>?>(initialState: nil)
        RustBridge.shared.setMockHandler { _, payload in
            let (method, path) = Self.request(payload)
            if method == "POST" && path == "/accounts/501/operations" {
                return Self.job("job-e", status: "running")
            }
            if method == "POST" && path == "/account-operations/job-e/cancel" {
                return await withCheckedContinuation { cont in
                    cancelGate.withLock { $0 = cont }
                }
            }
            if path.hasPrefix("/account-operations/job-e") {
                return await withCheckedContinuation { cont in
                    pollGate.withLock { $0 = cont }
                }
            }
            return "null"
        }
        let harness = RunHarness()
        defer {
            pollGate.withLock { let c = $0; $0 = nil; return c }?.resume(returning: Self.job("job-e", status: "cancelled"))
            cancelGate.withLock { let c = $0; $0 = nil; return c }?.resume(returning: Self.job("job-e", status: "cancelled"))
            harness.tearDown()
        }
        let stopped = Self.job("job-e", status: "cancelled")

        // The cancel reply confirms the cancellation before polling sees it.
        let first = harness.start()
        #expect(await Self.waitUntil { harness.run.operationId == "job-e" && pollGate.withLock { $0 != nil } })
        let firstCancel = Task { @MainActor in await harness.run.cancel(store: harness.store) }
        #expect(await Self.waitUntil { cancelGate.withLock { $0 != nil } })
        cancelGate.withLock { let c = $0; $0 = nil; return c }?.resume(returning: stopped)
        await firstCancel.value
        #expect(harness.run.cancelled)
        #expect(harness.run.running)
        pollGate.withLock { let c = $0; $0 = nil; return c }?.resume(returning: stopped)
        await first.value
        #expect(harness.run.statusLine == "已取消，未重放请求")
        #expect(harness.run.errorText.isEmpty)

        // Polling sees the cancelled job while the cancel request is still in flight.
        let second = harness.start()
        #expect(await Self.waitUntil { harness.run.operationId == "job-e" && pollGate.withLock { $0 != nil } })
        #expect(!harness.run.cancelled)
        let secondCancel = Task { @MainActor in await harness.run.cancel(store: harness.store) }
        #expect(await Self.waitUntil { cancelGate.withLock { $0 != nil } })
        pollGate.withLock { let c = $0; $0 = nil; return c }?.resume(returning: stopped)
        await second.value
        #expect(harness.run.statusLine == "已取消，未重放请求")
        #expect(harness.run.errorText.isEmpty)
        cancelGate.withLock { let c = $0; $0 = nil; return c }?.resume(returning: stopped)
        await secondCancel.value
        #expect(harness.run.cancelled)
        #expect(!harness.run.cancelling)
    }

    @Test("Test dialog renders media events in order and keeps decoded data only in a temporary directory")
    @MainActor
    func testDialogMediaOutputs() async throws {
        let png = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg=="
        let events = """
        [{"type":"image","image_url":"data:image/png;base64,\(png)"},\
        {"type":"audio","audio_url":"data:audio/mpeg;base64,SUQzBAAAAAAA"},\
        {"type":"video","video_url":"https://media.example.invalid/clip.mp4"},\
        {"type":"test_complete","success":true}]
        """
        RustBridge.shared.setMockHandler { _, payload in
            let (method, path) = Self.request(payload)
            if method == "POST" && path == "/accounts/501/operations" {
                return Self.job("job-m", status: "running")
            }
            if path.hasPrefix("/account-operations/job-m") {
                return Self.job("job-m", status: "completed", events: events, result: #"{"success":true}"#)
            }
            return "null"
        }
        let harness = RunHarness()
        defer { harness.tearDown() }

        await harness.start().value
        #expect(harness.run.media.map(\.kind) == [.image, .audio, .video])
        #expect(await Self.waitUntil {
            harness.run.media.allSatisfy { if case .pending = $0.source { false } else { true } }
        })
        guard harness.run.media.count == 3 else { return }
        if case .image = harness.run.media[0].source {} else { Issue.record("image data URL was not decoded") }
        var audioFile: URL?
        if case .file(let url) = harness.run.media[1].source { audioFile = url }
        #expect(audioFile?.pathExtension == "mp3")
        #expect(audioFile?.deletingLastPathComponent().standardizedFileURL == harness.run.mediaFiles.directory.standardizedFileURL)
        #expect(audioFile.map { FileManager.default.fileExists(atPath: $0.path) } == true)
        if case .remote(let url) = harness.run.media[2].source {
            #expect(url.absoluteString == "https://media.example.invalid/clip.mp4")
        } else {
            Issue.record("https video was not kept as a remote URL")
        }

        harness.run.discardMedia()
        #expect(harness.run.media.isEmpty)
        #expect(!FileManager.default.fileExists(atPath: harness.run.mediaFiles.directory.path))

        #expect(TestDialogRun.resolveMedia(kind: .image, url: "data:text/plain;base64,aGk=", directory: harness.run.mediaFiles.directory) == .invalid)
        #expect(TestDialogRun.resolveMedia(kind: .video, url: "http://media.example.invalid/clip.mp4", directory: harness.run.mediaFiles.directory) == .invalid)
    }

    @Test("Test dialog attachments take their MIME type from the file extension and reject other media")
    func testDialogAttachmentMIME() {
        #expect(TestDialogSheet.attachmentMIME(forPathExtension: "png", audio: false) == "image/png")
        #expect(TestDialogSheet.attachmentMIME(forPathExtension: "JPG", audio: false) == "image/jpeg")
        #expect(TestDialogSheet.attachmentMIME(forPathExtension: "webp", audio: false) == "image/webp")
        #expect(TestDialogSheet.attachmentMIME(forPathExtension: "mp3", audio: true) == "audio/mpeg")
        #expect(TestDialogSheet.attachmentMIME(forPathExtension: "wav", audio: true)?.hasPrefix("audio/") == true)
        #expect(TestDialogSheet.attachmentMIME(forPathExtension: "mp3", audio: false) == nil)
        #expect(TestDialogSheet.attachmentMIME(forPathExtension: "png", audio: true) == nil)
        #expect(TestDialogSheet.attachmentMIME(forPathExtension: "txt", audio: false) == nil)
        #expect(TestDialogSheet.attachmentMIME(forPathExtension: "sub2ops-unknown", audio: true) == nil)
    }

    // MARK: - Scheduled model detection

    static func detection(_ extra: String) throws -> ModelDetectionReply {
        let json = #"{"account_id":7,"enabled":true,"schedule_mode":"smart","interval_minutes":60,"min_interval_minutes":5,"model_id":"gpt-a","global_model_id":"gpt-a","model_source":"global","version":"det-2","status":"waiting","generation":4"# + extra + "}"
        return try JSONDecoder().decode(ModelDetectionReply.self, from: Data(json.utf8))
    }

    @Test("Model detection keeps an unsaved draft and its read version across reconnects and polling")
    @MainActor
    func modelDetectionDraftVersionSelection() {
        // First read fills the draft; a reconnect read keeps it, so saving still sends the version that was read.
        #expect(ModelDetectionSheet.draftUpdate(hasDraft: false, replaceDraft: false, directoryLoaded: true) == .replaceAll)
        #expect(ModelDetectionSheet.draftUpdate(hasDraft: false, replaceDraft: false, directoryLoaded: false) == .replaceAll)
        #expect(ModelDetectionSheet.draftUpdate(hasDraft: true, replaceDraft: false, directoryLoaded: true) == .keep)
        // An explicit re-read replaces the draft, but keeps the edits when the directory read failed.
        #expect(ModelDetectionSheet.draftUpdate(hasDraft: true, replaceDraft: true, directoryLoaded: true) == .replaceAll)
        #expect(ModelDetectionSheet.draftUpdate(hasDraft: true, replaceDraft: true, directoryLoaded: false) == .adoptVersion)
    }

    @Test("Model detection shows the recheck recovery and its notification only for the current generation")
    @MainActor
    func modelDetectionRecoveryGeneration() throws {
        let cleared = try Self.detection(#","disposition":{"marked":true,"schedule_verified":true},"disposition_notification":{"status":"delivered"},"recheck_recovery":{"status":"completed","generation":4,"mark_cleared":true},"recovery_notification":{"status":"queued"}"#)
        #expect(ModelDetectionSheet.currentRecovery(cleared) != nil)
        #expect(ModelDetectionSheet.recoveryText(try #require(ModelDetectionSheet.currentRecovery(cleared))) == "已取消降智标记 · 调度保持不变")
        #expect(ModelDetectionSheet.notificationLabel(cleared) == "待推送")

        let pending = try Self.detection(#","recheck_recovery":{"status":"pending","generation":4,"mark_cleared":false,"reason":"等待复查结果"},"recovery_notification":{"status":"retry"}"#)
        #expect(ModelDetectionSheet.recoveryText(try #require(ModelDetectionSheet.currentRecovery(pending))) == "等待复查结果")
        #expect(ModelDetectionSheet.notificationLabel(pending) == "待重试")
        let noReason = try Self.detection(#","recheck_recovery":{"status":"pending","generation":4,"mark_cleared":false}"#)
        #expect(ModelDetectionSheet.recoveryText(try #require(ModelDetectionSheet.currentRecovery(noReason))) == "正在核对标记")

        // A recovery from an older generation is ignored; the disposition notification applies.
        let stale = try Self.detection(#","disposition":{"marked":true,"schedule_verified":false},"disposition_notification":{"status":"failed"},"recheck_recovery":{"status":"completed","generation":3,"mark_cleared":true},"recovery_notification":{"status":"delivered"}"#)
        #expect(ModelDetectionSheet.currentRecovery(stale) == nil)
        #expect(ModelDetectionSheet.notificationLabel(stale) == "投递失败")
        #expect(ModelDetectionSheet.notificationLabel(try Self.detection("")) == nil)
    }

    // MARK: - Model test

    static func modelTestJob(status: String = "completed", _ fields: String) throws -> ModelTestJob {
        let json = #"{"id":"0123456789abcdef0123456789abcdef","status":"\#(status)""# + fields + "}"
        return try JSONDecoder().decode(ModelTestJob.self, from: Data(json.utf8))
    }

    @Test("Model test result shows the conclusion, its basis, samples, group details and candidate scores")
    @MainActor
    func modelTestResultFields() throws {
        let relaxed = try Self.modelTestJob(#","planned_groups":3,"valid_groups":3,"verdict_mode":"relaxed","degraded_model_id":"gpt-mini","classification":{"outcome":"normal","basis":"aggregate"},"returned_models":["gpt-a","gpt-b"]"#)
        #expect(ModelFingerprintResultView.verdict(relaxed) == "未命中降智规则")
        #expect(ModelFingerprintResultView.marks(relaxed).isEmpty)
        #expect(ModelFingerprintResultView.facts(relaxed) == [
            .init(label: "采样", value: "3 / 3 组有效"),
            .init(label: "判定模式", value: "宽松模式 · 目标 gpt-mini"),
            .init(label: "判定依据", value: "汇总"),
        ])
        #expect(ModelFingerprintResultView.returnedModelsText(relaxed) == "gpt-a、gpt-b")

        let family = try Self.modelTestJob(#","planned_groups":3,"classification":{"outcome":"degraded","basis":"sample_family","group_indexes":[1,3]},"report":{"prediction":"gpt-5","used_outputs":2}"#)
        #expect(ModelFingerprintResultView.verdict(family) == "判定降智")
        #expect(ModelFingerprintResultView.facts(family).contains(.init(label: "判定依据", value: "第 1、3 组跨家族")))
        #expect(ModelFingerprintResultView.facts(family).first == .init(label: "采样", value: "2 / 3 组有效", note: "样本不足，置信度低"))
        #expect(ModelFingerprintResultView.returnedModelsText(family) == "—")

        let merged = try Self.modelTestJob(#","classification":{"outcome":"unavailable","reason":"存在合并类别"},"report":{"prediction":"m","prediction_name":"GPT-A / GPT-B"}"#)
        #expect(ModelFingerprintResultView.verdict(merged) == "无法确定")
        #expect(ModelFingerprintResultView.verdict(try Self.modelTestJob(#","classification":{"outcome":"unavailable"}"#)) == "无法判定")
        #expect(ModelFingerprintResultView.verdict(try Self.modelTestJob(status: "cancelled", "")) == "无法判定")
        let running = try Self.modelTestJob(status: "running", #","classification":{"outcome":"degraded","basis":"aggregate"}"#)
        #expect(ModelFingerprintResultView.verdict(running) == "检测中")

        let group = try JSONDecoder().decode(ModelTestGroupStatus.self, from: Data(
            #"{"index":1,"status":"completed","expected":300,"attempts":2,"ttft_ms":1234,"uncertain":false,"report":{"decision":"partial","diagnostics":[{"parsed_numbers":280,"minimum_numbers":200}]}}"#.utf8
        ))
        #expect(ModelFingerprintResultView.groupFacts(group) == [
            .init(label: "评分状态", value: "初步排名"),
            .init(label: "有效整数", value: "280 / 至少 200"),
            .init(label: "目标整数", value: "300"),
            .init(label: "已派发", value: "2 次"),
            .init(label: "首字", value: "1.23 s"),
        ])
        #expect(ModelFingerprintResultView.scoreText(0.12345) == "0.123")
        #expect(ModelFingerprintResultView.scoreText(nil) == "—")
        #expect(ModelTestWording.percent(0.98765) == "98.77%")
        #expect(ModelTestWording.percent(nil) == "—")

        let diag = try JSONDecoder().decode(
            ModelTestGroupDiagnostics.self,
            from: Data(#"{"response_protocol":"responses","http_status":200,"content_type":"text/event-stream","first_event_type":"response.created","first_event_ms":1234,"last_event_type":"response.completed","output_tokens":64,"max_output_tokens":128,"reasoning_tokens":32,"bytes":2048,"end_reason":"completed"}"#.utf8)
        )
        #expect(
            ModelFingerprintResultView.diagnosticsSummary(diag)
                == "responses · HTTP 200 · text/event-stream · 首事件 response.created · 1.23s · 末事件 response.completed · 输出 Token 64 / 128 · 思考 Token 32 · 接收 2048 bytes · 结束 completed"
        )
    }

    @Test("A result from a bank in compatible mode keeps its conclusion and is marked")
    @MainActor
    func modelTestCompatibleModeKeepsConclusion() throws {
        let job = try Self.modelTestJob(#","planned_groups":1,"classification":{"outcome":"degraded","basis":"aggregate"},"report":{"prediction":"gpt-5","used_outputs":1,"bank_version":{"revision":"567fb2bf8c381a30","compat":{"exact":false,"sdk":"0.4.0","upstream_sdk":"0.5.0"}}}"#)
        #expect(ModelFingerprintResultView.verdict(job) == "判定降智")
        #expect(ModelFingerprintResultView.marks(job) == ["初步判断", "兼容模式"])
        #expect(ModelFingerprintResultView.facts(job).last == .init(label: "本轮指纹库", value: "567fb2b · 兼容模式"))
    }

    @Test("Tests from before conclusions were kept say so, unless they ended by marking the account")
    @MainActor
    func modelTestOlderRecords() throws {
        let plain = try Self.modelTestJob(#","engine":"modeltrace","report":{"prediction":"gpt-6-luna","probability":0.9,"used_outputs":3}"#)
        #expect(ModelFingerprintResultView.verdict(plain) == "历史记录未保存结论")
        #expect(ModelFingerprintResultView.facts(plain).first == .init(label: "采样", value: "3 / 3 组有效"))
        let marked = try Self.modelTestJob(#","engine":"modeltrace","completion_reason":"automatic_degradation","automatic_disposition":{"basis":"first_group","marked":true},"groups":[{"index":1,"status":"completed"},{"index":2,"status":"skipped"}]"#)
        #expect(ModelFingerprintResultView.verdict(marked) == "判定降智")
        #expect(ModelFingerprintResultView.facts(marked).contains(.init(label: "判定依据", value: "首组")))
        #expect(ModelFingerprintResultView.earlyEnd(marked) == "首组命中降智规则，提前完成")
    }

    @Test("A model test still running when the connection drops is followed again once it returns")
    @MainActor
    func modelTestResumesAfterReconnecting() async {
        let id = "0123456789abcdef0123456789abcdef"
        let job = { (status: String) in
            #"{"id":"\#(id)","account_id":7,"status":"\#(status)","requested_model":"gpt-a","engine":"lm_detector","planned_groups":1,"completed_groups":0,"concurrency":1,"groups":[]}"#
        }
        let running = job("running"), completed = job("completed")
        let finished = OSAllocatedUnfairLock(initialState: false)
        let polls = OSAllocatedUnfairLock(initialState: 0)
        let policyReads = OSAllocatedUnfairLock(initialState: 0)
        let refreshes = OSAllocatedUnfairLock(initialState: 0)
        RustBridge.shared.setMockHandler { command, payload in
            if command == "refresh" { refreshes.withLock { $0 += 1 } }
            if payload.contains("/accounts/7/models") { return #"[{"id":"gpt-a","display_name":"A"}]"# }
            if payload.contains("/accounts/7/model-detection") {
                policyReads.withLock { $0 += 1 }
                return #"{"account_id":7,"version":"v1","enabled":false,"schedule_mode":"smart","interval_minutes":60,"min_interval_minutes":5,"global_model_id":"gpt-a","model_id":"gpt-a","model_source":"global","status":"disabled"}"#
            }
            if payload.contains("/accounts/7/model-tests/latest") { return running }
            if payload.contains("/model-tests/\(id)") {
                polls.withLock { $0 += 1 }
                return finished.withLock { $0 } ? completed : running
            }
            return "{}"
        }
        defer { RustBridge.shared.setMockHandler(nil) }
        let account = Account(id: 7, name: "A")
        func state(online: Bool) -> ViewState {
            ViewState(
                foreground: true, connection_revision: 1, snapshot_revision: 1, connected: true, online: online,
                snapshot: Snapshot(observed_at: "", accounts: [account]),
                preferences: Preferences(base_url: "https://a.example.invalid")
            )
        }
        let store = AppStore()
        defer { store.stop() }
        store.applyViewState(state(online: true))
        let window = SyntheticClick.host(ModelTestSheet(account: account, store: store, onClose: {}), size: CGSize(width: 660, height: 760))
        defer { SyntheticClick.teardown(window) }
        #expect(await Self.waitUntil { polls.withLock { $0 } > 0 })

        store.applyViewState(state(online: false))
        // Longer than the pause between two polls.
        try? await Task.sleep(for: .milliseconds(900))
        let before = polls.withLock { $0 }
        try? await Task.sleep(for: .milliseconds(900))
        #expect(polls.withLock { $0 } == before)

        finished.withLock { $0 = true }
        store.applyViewState(state(online: true))
        #expect(await Self.waitUntil { polls.withLock { $0 } == before + 1 })
        try? await Task.sleep(for: .milliseconds(900))
        #expect(polls.withLock { $0 } == before + 1)
        #expect(policyReads.withLock { $0 } == 2 && refreshes.withLock { $0 } == 1)
    }

    @Test("Stopping a model test is sent once, and can be sent again after it failed")
    @MainActor
    func modelTestStopRunsOnce() async {
        let gate = SettlementReplyGate()
        let stops = OSAllocatedUnfairLock(initialState: 0)
        let id = "0123456789abcdef0123456789abcdef"
        let running = #"{"id":"\#(id)","account_id":7,"status":"running","requested_model":"gpt-a","planned_groups":1,"completed_groups":0,"concurrency":1,"groups":[]}"#
        RustBridge.shared.setMockHandler { _, payload in
            let (_, path) = Self.request(payload)
            if path.hasSuffix("/cancel") {
                stops.withLock { $0 += 1 }
                return try await gate.reply()
            }
            if path.contains("/accounts/7/models") { return #"[{"id":"gpt-a","display_name":"A"}]"# }
            if path == "/accounts/7/model-detection" {
                return #"{"account_id":7,"version":"v1","enabled":false,"schedule_mode":"smart","interval_minutes":60,"min_interval_minutes":5,"global_model_id":"gpt-a","model_id":"gpt-a","model_source":"global","status":"disabled"}"#
            }
            return path.contains("/model-tests/") ? running : "{}"
        }
        defer { RustBridge.shared.setMockHandler(nil) }
        let account = Account(id: 7, name: "A")
        let store = Self.onlineStore(account: account)
        defer { store.stop() }
        let stage = DialogStage(ModelTestSheet(account: account, store: store, onClose: {}), width: 640)
        defer { stage.close() }
        try? await Task.sleep(for: .milliseconds(100))

        for _ in 0..<3 { await stage.pressLastButton() }
        #expect(await SettlementCycleTestKit.eventually { await gate.waiting == 1 })
        #expect(stops.withLock { $0 } == 1)
        await gate.fail(0, RustBridgeError("连接中断"))
        try? await Task.sleep(for: .milliseconds(60))
        await stage.pressLastButton()
        #expect(await SettlementCycleTestKit.eventually { await gate.waiting == 2 })
        await gate.release(1, running.replacingOccurrences(of: "running", with: "cancelled"))
    }

    // MARK: - Keepalive

    static func keepalive(_ enabled: Bool, _ version: String) -> String {
        #"{"account_id":7,"enabled":\#(enabled),"version":"\#(version)","status":"\#(enabled ? "waiting" : "disabled")","reason":"","paused_reason":"","generation":1,"restore_count":0,"budget_used":0}"#
    }

    @Test("The keepalive switch follows the server until it is changed, then keeps the version it started from")
    func keepaliveDraftFollowsUntouched() throws {
        func reply(_ enabled: Bool, _ version: String) throws -> AccountKeepalive {
            try JSONDecoder().decode(AccountKeepalive.self, from: Data(Self.keepalive(enabled, version).utf8))
        }
        var draft = KeepaliveDraft()
        #expect(!draft.isDirty && draft.version == nil)
        draft.follow(try reply(false, "v1"))
        draft.follow(try reply(true, "v2"))
        #expect(draft.enabled && draft.version == "v2" && !draft.isDirty)
        draft.enabled = false
        draft.follow(try reply(true, "v3"))
        #expect(!draft.enabled && draft.version == "v2" && draft.isDirty, "a change made elsewhere has to come back as a conflict")
        draft.follow(try reply(false, "v4"))
        #expect(!draft.enabled && draft.version == "v4" && !draft.isDirty, "nothing is left to save")
    }

    @Test("An unsaved keepalive switch survives lost connections and failed reads, and late replies are dropped")
    @MainActor
    func keepaliveDraftSurvivesReconnects() async throws {
        let gate = SettlementReplyGate()
        let saves = OSAllocatedUnfairLock<[JSONValue?]>(initialState: [])
        RustBridge.shared.setMockHandler { _, payload in
            let (method, path) = Self.request(payload)
            guard path == "/accounts/7/keepalive" else { return "null" }
            if method == "PUT" {
                let body = (try? JSONDecoder().decode([String: JSONValue].self, from: Data(payload.utf8)))?["body"]
                saves.withLock { $0.append(body) }
                throw RustBridgeError(failure: BridgeFailure(code: "conflict", status: 409, message: "保活设置已变化", request_id: nil))
            }
            return try await gate.reply()
        }
        defer { RustBridge.shared.setMockHandler(nil) }
        let account = Account(id: 7, name: "A")
        let store = AppStore()
        defer { store.stop() }
        func apply(online: Bool) {
            store.applyViewState(ViewState(
                connection_revision: 1, snapshot_revision: 1, connected: true, online: online,
                snapshot: Snapshot(observed_at: "", accounts: [account]),
                preferences: Preferences(base_url: "https://a.example.invalid")
            ))
        }
        func reads(_ count: Int) async -> Bool { await SettlementCycleTestKit.eventually { await gate.waiting == count } }
        func save() async -> JSONValue? {
            // The reply a test released has to be on screen before the button is free.
            try? await Task.sleep(for: .milliseconds(60))
            let before = saves.withLock { $0.count }
            await stage.pressLastButton()
            _ = await Self.waitUntil { saves.withLock { $0.count } == before + 1 }
            return saves.withLock { $0.last ?? nil }
        }
        apply(online: true)
        let stage = DialogStage(KeepaliveSheet(account: account, store: store, onClose: {}), width: 480)
        defer { stage.close() }

        // The first read is overtaken by the one after a short disconnection.
        #expect(await reads(1))
        apply(online: false)
        try await Task.sleep(for: .milliseconds(60))
        apply(online: true)
        #expect(await reads(2))
        await gate.release(1, Self.keepalive(false, "v2"))
        try await Task.sleep(for: .milliseconds(60))
        await gate.release(0, Self.keepalive(true, "v1"))
        #expect(await save() == .object(["enabled": .bool(false), "expected_version": .string("v2")]))

        // The switch is on the first row below the header.
        await stage.press(CGPoint(x: 480 - 20 - 12 - 16, y: 112))
        for round in 0..<2 {
            apply(online: false)
            try await Task.sleep(for: .milliseconds(60))
            apply(online: true)
            #expect(await reads(3 + round * 2))
            await gate.fail(2 + round * 2, RustBridgeError("读取失败"))
            try await Task.sleep(for: .milliseconds(60))
            #expect(await save() == .object(["enabled": .bool(true), "expected_version": .string("v2")]))
            apply(online: false)
            try await Task.sleep(for: .milliseconds(60))
            apply(online: true)
            #expect(await reads(4 + round * 2))
            await gate.release(3 + round * 2, Self.keepalive(false, "v3"))
            #expect(await save() == .object(["enabled": .bool(true), "expected_version": .string("v2")]))
        }

        // Reading again on purpose gives the change up and starts from the new version.
        await stage.press(fromLeft: 60, fromBottom: 14 + DS.controlHeight / 2)
        #expect(await reads(7))
        await gate.release(6, Self.keepalive(false, "v3"))
        #expect(await save() == .object(["enabled": .bool(false), "expected_version": .string("v3")]))
    }

    @Test("No more groups are sampled at once than there are")
    func modelTestConcurrencyIsLimitedByGroups() {
        #expect(ModelTestSheet.effectiveConcurrency(3, sampleCount: 1) == 1)
        #expect(ModelTestSheet.effectiveConcurrency(3, sampleCount: 3) == 3)
        #expect(ModelTestSheet.effectiveConcurrency(2, sampleCount: 3) == 2)
    }

    @Test("Model test keeps a running task's model and does not insert the global detection model")
    func modelTestDefaultSelection() {
        let models = [ModelOption(id: "gpt-first", display_name: nil), ModelOption(id: "gpt-override", display_name: nil)]
        #expect(ModelTestSheet.resolveSelectedModel(models: models, policyModelId: "gpt-override", latestRequestedModel: "gpt-old", latestRunning: true) == "gpt-old")
        #expect(ModelTestSheet.resolveSelectedModel(models: models, policyModelId: "gpt-override", latestRequestedModel: "gpt-old") == "gpt-override")
        #expect(ModelTestSheet.resolveSelectedModel(models: models, policyModelId: nil, latestRequestedModel: nil, currentSelected: "gpt-first") == "gpt-first")
        #expect(ModelTestSheet.resolveSelectedModel(models: models, policyModelId: "gpt-override", latestRequestedModel: nil, currentSelected: "gpt-first", userSelected: true) == "gpt-first")
        #expect(ModelTestSheet.resolveSelectedModel(models: [], policyModelId: nil, latestRequestedModel: nil) == "")
    }
}
}
