import AppKit
import Foundation
import os
import SwiftUI
import Testing
@testable import Sub2OpsMacOS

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

        func host(_ batch: OperationBatch, autoDismiss: Bool, counter: Counter) -> NSWindow {
            SyntheticClick.host(
                ConnectionBatchBanner(
                    batch: batch,
                    onOpenBatchDetails: { _ in },
                    onDismiss: { counter.value += 1 },
                    autoDismiss: autoDismiss,
                    dismissDelay: .milliseconds(40)
                ),
                size: CGSize(width: 720, height: 120)
            )
        }

        let finishedCounter = Counter()
        let finishedWin = host(OperationBatch(batch_id: "done", items: [failed], pending: 0), autoDismiss: true, counter: finishedCounter)
        defer { SyntheticClick.teardown(finishedWin) }
        let runningCounter = Counter()
        let runningWin = host(OperationBatch(batch_id: "busy", items: [failed, running], pending: 1), autoDismiss: true, counter: runningCounter)
        defer { SyntheticClick.teardown(runningWin) }
        let reopenedCounter = Counter()
        let reopenedWin = host(OperationBatch(batch_id: "again", items: [failed], pending: 0), autoDismiss: false, counter: reopenedCounter)
        defer { SyntheticClick.teardown(reopenedWin) }

        #expect(await Self.waitUntil { finishedCounter.value == 1 })
        try await Task.sleep(for: .milliseconds(150))
        #expect(finishedCounter.value == 1)
        #expect(runningCounter.value == 0)
        #expect(reopenedCounter.value == 0)
    }
}
}
