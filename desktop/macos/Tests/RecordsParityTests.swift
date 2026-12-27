import Foundation
import Observation
import os
import SwiftUI
import Testing
@testable import Sub2OpsMacOS

extension Sub2OpsMacOSTestRoot {
@Suite("Records and events parity", .serialized)
struct RecordsParityTests {
    private func decode<T: Decodable>(_ type: T.Type, _ json: String) throws -> T {
        try JSONDecoder().decode(T.self, from: Data(json.utf8))
    }

    @MainActor
    private func waitFor(_ condition: () -> Bool) async -> Bool {
        let deadline = ContinuousClock.now + .seconds(3)
        while !condition() && ContinuousClock.now < deadline {
            try? await Task.sleep(for: .milliseconds(10))
        }
        return condition()
    }

    @Test("Error detail labels detection clues and disposition notifications like the web drawer")
    func errorDetailNotificationLabels() throws {
        let clues = [
            "delivered": "历史预警已推送", "retired": "历史预警已停发", "clue": "已采集",
            "testing": "检测中", "ignored": "已忽略", "failed": "检测未完成",
            "confirmed": "已确认降智", "unavailable": "状态暂不可读取", "other": "—",
        ]
        for (status, label) in clues {
            let error = try decode(OpsError.self, #"{"id":1,"notification":{"status":"\#(status)"}}"#)
            #expect(error.clueLabel == label)
        }
        let silenced = try decode(OpsError.self, #"{"notification":{"status":"suppressed","reason":"degradation_mark"}}"#)
        #expect(silenced.clueLabel == "降智标记静默")
        let suppressed = try decode(OpsError.self, #"{"notification":{"status":"suppressed","reason":"cooldown"}}"#)
        #expect(suppressed.clueLabel == "已抑制")

        let notices = [
            "delivered": "已推送", "queued": "待推送", "retry": "待重试",
            "suppressed": "已取消", "failed": "投递失败", "unavailable": "—",
        ]
        for (status, label) in notices {
            let error = try decode(OpsError.self, #"{"disposition_notification":{"status":"\#(status)"}}"#)
            #expect(error.dispositionLabel == label)
        }

        let plain = try decode(OpsError.self, "{}")
        #expect(plain.clueLabel == nil && plain.dispositionLabel == nil)
    }

    @Test("Error detail falls back for source, phase and content, and 查看记录 opens the events page")
    @MainActor
    func errorDetailFallbacksAndRecordsLink() throws {
        let sourced = try decode(OpsError.self, #"{"error_source":"upstream","error_owner":"provider","error_phase":"request","content":"raw","message":"msg"}"#)
        #expect(sourced.sourceLabel == "upstream" && sourced.phaseLabel == "request" && sourced.detailContent == "raw")
        let owned = try decode(OpsError.self, #"{"error_source":"","error_owner":"provider","content":"","message":"msg"}"#)
        #expect(owned.sourceLabel == "provider" && owned.phaseLabel == "未知" && owned.detailContent == "msg")
        let bare = try decode(OpsError.self, "{}")
        #expect(bare.sourceLabel == "未知" && bare.detailContent == "没有额外错误内容")

        let store = AppStore()
        defer { store.stop() }
        for start in [AppPage.accounts, .events] {
            store.page = start
            store.detailError = sourced
            store.detailBusy = true
            ErrorDetailDrawerView.showRecords(store: store)
            #expect(store.page == .events && store.detailError == nil && !store.detailBusy)
        }
    }

    @Test("Event error rows prefer the upstream code and mark only the account's unresolved latest error as current")
    func eventErrorRowLabels() throws {
        let upstream = try decode(OpsError.self, #"{"id":5,"account_id":3,"status_code":502,"upstream_status_code":429}"#)
        #expect(upstream.statusCodeLabel == "429")
        let local = try decode(OpsError.self, #"{"id":5,"status_code":502,"upstream_status_code":0}"#)
        #expect(local.statusCodeLabel == "502")
        let missing = try decode(OpsError.self, #"{"id":5}"#)
        #expect(missing.statusCodeLabel == "ERR")

        let latest = Account(id: 3, name: "A", last_error_id: 5)
        #expect(upstream.eventStateLabel(account: latest) == "当前")
        #expect(upstream.eventStateLabel(account: nil) == "历史")
        #expect(upstream.eventStateLabel(account: Account(id: 3, name: "A", last_error_id: 6)) == "历史")
        #expect(upstream.eventStateLabel(account: Account(id: 3, name: "A", last_error_id: 5, success_after_error: true)) == "历史")
        let resolved = try decode(OpsError.self, #"{"id":5,"account_id":3,"resolved":true}"#)
        #expect(resolved.eventStateLabel(account: latest) == "已解决")

        let named = try decode(OpsError.self, #"{"account_id":3,"account_name":"Main","requested_model":"","model":"gpt-5","provider_error_code":"","message":"boom"}"#)
        #expect(named.accountTitle == "Main" && named.eventModelLabel == "gpt-5" && named.eventSummary == "boom")
        let numbered = try decode(OpsError.self, #"{"account_id":3,"requested_model":"gpt-5.5","model":"gpt-5","provider_error_code":"rate_limited"}"#)
        #expect(numbered.accountTitle == "账号 #3" && numbered.eventModelLabel == "gpt-5.5" && numbered.eventSummary == "rate_limited")
        for json in ["{}", #"{"account_id":0,"account_name":""}"#] {
            let unlinked = try decode(OpsError.self, json)
            #expect(unlinked.accountTitle == "未关联账号" && unlinked.eventModelLabel == "未知模型" && unlinked.eventSummary == "查看错误详情")
        }
    }

    @Test("Recovery history labels verification, card and scheduled results with the server's method names")
    func recoveryHistoryLabels() throws {
        let times = #""test_completed_at":"2026-11-20T01:00:00Z","recovered_at":"2026-11-20T01:01:00Z""#
        let modelCard = try decode(Recovery.self, #"{"id":1,"kind":"reset_credit","legacy":false,\#(times),"reset_credit":{"completed_at":"2026-11-20T00:59:00Z","verification_method":"model"}}"#)
        #expect(RecoveryHistoryLabels.kind(modelCard) == "用卡恢复")
        #expect(RecoveryHistoryLabels.verification(modelCard) == "模型测试")
        #expect(RecoveryHistoryLabels.result(modelCard) == BeijingTime.fullTime("2026-11-20T01:01:00Z"))
        let connectionCard = try decode(Recovery.self, #"{"id":2,"kind":"reset_credit","legacy":false,\#(times),"reset_credit":{"completed_at":"2026-11-20T00:59:00Z","verification_method":"connection"}}"#)
        #expect(RecoveryHistoryLabels.verification(connectionCard) == "测试连接")
        let legacyCard = try decode(Recovery.self, #"{"id":3,"kind":"reset_credit","legacy":true,\#(times),"reset_credit":{"completed_at":"2026-11-20T00:59:00Z","verification_method":"model"}}"#)
        #expect(RecoveryHistoryLabels.kind(legacyCard) == "额度恢复" && RecoveryHistoryLabels.verification(legacyCard) == "—")

        let quota = try decode(Recovery.self, #"{"id":4,"kind":"quota_recovery","result_status":"completed"}"#)
        #expect(RecoveryHistoryLabels.kind(quota) == "额度恢复")
        #expect(RecoveryHistoryLabels.verification(quota) == "—")
        #expect(RecoveryHistoryLabels.result(quota) == "时间未知")

        let scheduledResults = [
            "completed": "已完成", "failed": "失败", "cancelled": "已取消",
            "interrupted": "已中断", "needs_confirmation": "需确认", "queued": "已记录",
        ]
        for (status, label) in scheduledResults {
            let scheduled = try decode(Recovery.self, #"{"id":5,"kind":"connection_test","result_status":"\#(status)","recovered_at":"2026-11-20T01:01:00Z"}"#)
            #expect(RecoveryHistoryLabels.kind(scheduled) == "预约测试")
            #expect(RecoveryHistoryLabels.verification(scheduled) == "测试连接")
            #expect(RecoveryHistoryLabels.result(scheduled) == label)
        }
        let unrecorded = try decode(Recovery.self, #"{"id":6,"kind":"connection_test"}"#)
        #expect(RecoveryHistoryLabels.result(unrecorded) == "已记录")
    }

    @Test("Recovery history merges the snapshot's latest rows into the loaded history, newest first")
    func recoveryHistoryMergesLatest() throws {
        let loaded = try decode([Recovery].self, #"[{"id":4,"model_id":"old"},{"id":3}]"#)
        let latest = try decode([Recovery].self, #"[{"id":5},{"id":4,"model_id":"new"}]"#)
        let merged = RecoveryHistoryView.mergedItems(feed: loaded, latest: latest)
        #expect(merged.map(\.recordId) == [5, 4, 3])
        #expect(merged[1].model_id == "new")
        #expect(RecoveryHistoryView.mergedItems(feed: [], latest: latest).map(\.recordId) == [5, 4])

        let owned = try decode([Recovery].self, #"[{"id":7,"account_id":1},{"id":6,"account_id":2},{"id":5}]"#)
        #expect(RecoveryHistoryView.mergedItems(feed: owned, latest: [], accountIds: [1]).map(\.recordId) == [7])
        #expect(RecoveryHistoryView.mergedItems(feed: owned, latest: []).map(\.recordId) == [7, 6, 5])
    }

    @Test("Error detail HTTP status prefers the upstream code and reads 未知 when neither code is set")
    func errorDetailHTTPStatus() {
        #expect(ErrorDetailDrawerView.httpStatusText(upstream: 429, status: 502) == "429")
        #expect(ErrorDetailDrawerView.httpStatusText(upstream: 0, status: 502) == "502")
        #expect(ErrorDetailDrawerView.httpStatusText(upstream: nil, status: nil) == "未知")
        #expect(ErrorDetailDrawerView.httpStatusText(upstream: nil, status: 0) == "未知")
    }

    @Test("Recovery and log tabs reload from the top each time they become active again")
    @MainActor
    func retainedEventTabsReloadOnReturn() async {
        let requests = OSAllocatedUnfairLock(initialState: [String: Int]())
        RustBridge.shared.setMockHandler { _, payload in
            let path = payload.contains("/recoveries") ? "recoveries" : (payload.contains("/detection-logs") ? "logs" : "other")
            requests.withLock { $0[path, default: 0] += 1 }
            return #"{"items":[],"next_cursor":null}"#
        }
        defer { RustBridge.shared.setMockHandler(nil) }
        let probe = EventTabProbe()
        let window = SyntheticClick.host(EventTabProbeView(probe: probe), size: CGSize(width: 1100, height: 600))
        defer { SyntheticClick.teardown(window) }
        #expect(await waitFor { requests.withLock { $0["recoveries"] == 1 && $0["logs"] == 1 } })
        probe.active = false
        try? await Task.sleep(for: .milliseconds(100))
        #expect(requests.withLock { $0["recoveries"] == 1 && $0["logs"] == 1 })
        probe.active = true
        #expect(await waitFor { requests.withLock { $0["recoveries"] == 2 && $0["logs"] == 2 } })
    }

    @Test("Log detail reads only the job's groups and keeps the reason when the detail is unavailable")
    @MainActor
    func detectionLogDetailGroups() async {
        let reply = OSAllocatedUnfairLock(initialState: "")
        RustBridge.shared.setMockHandler { _, _ in
            let body = reply.withLock { $0 }
            if body.isEmpty { throw RustBridgeError("网络中断") }
            return body
        }
        defer { RustBridge.shared.setMockHandler(nil) }

        reply.withLock { $0 = #"{"id":"job-1","status":7,"groups":[{"index":1,"status":"completed","duration_ms":1500,"report":"x"}]}"# }
        let loaded = await DetectionLogJobGroups.load(jobId: "job-1")
        #expect(loaded.note.isEmpty)
        #expect(loaded.groups.map(\.index) == [1] && loaded.groups.first?.duration_ms == 1500)

        reply.withLock { $0 = #"{"id":"job-2","groups":[]}"# }
        let mismatched = await DetectionLogJobGroups.load(jobId: "job-1")
        #expect(mismatched.groups.isEmpty && mismatched.note == "任务详情暂不可用，已保留结果摘要（任务详情不匹配）")

        reply.withLock { $0 = "" }
        let failed = await DetectionLogJobGroups.load(jobId: "job-1")
        #expect(failed.groups.isEmpty && failed.note == "任务详情暂不可用，已保留结果摘要（网络中断）")
    }

    @Test("Record queries encode a literal plus sign instead of sending it as a space")
    @MainActor
    func recordQueriesEncodePlus() async {
        let query = RecordQuery.encode([
            URLQueryItem(name: "model", value: "gpt-4o+mini"),
            URLQueryItem(name: "q", value: "a b&c=d"),
            URLQueryItem(name: "limit", value: "50"),
        ])
        #expect(query == "model=gpt-4o%2Bmini&q=a%20b%26c%3Dd&limit=50")

        let paths = OSAllocatedUnfairLock(initialState: [String]())
        RustBridge.shared.setMockHandler { _, payload in
            paths.withLock { $0.append(payload) }
            return #"{"items":[],"next_cursor":null}"#
        }
        let directory = RecordOptionDirectory()
        defer { directory.stop(); RustBridge.shared.setMockHandler(nil) }
        directory.search(kind: .users, query: "a+b", userId: nil)
        #expect(await waitFor { paths.withLock { $0.contains { $0.contains("q=a%2Bb") } } })
    }

    @Test("Once more than one page is loaded, new records only raise the prompt until a manual refresh")
    @MainActor
    func pagedRecordsKeepTheirListOnNewRecords() async {
        let heads = OSAllocatedUnfairLock(initialState: 0)
        RustBridge.shared.setMockHandler { _, payload in
            if payload.contains("after_id=") { return #"{"new_count":2,"latest_id":102}"# }
            let head = heads.withLock { $0 += 1; return $0 }
            let top = head == 1 ? 100 : 102
            let items = (0..<51).map { #"{"id":\#(top - $0)}"# }.joined(separator: ",")
            return #"{"items":[\#(items)],"next_cursor":null,"latest_id":\#(top),"observed_at":"2026-11-20T00:01:00Z"}"#
        }
        let feed = RecordFeedStore()
        defer { feed.stop(); RustBridge.shared.setMockHandler(nil) }
        feed.bind(query: "limit=50", active: true)
        #expect(await waitFor { feed.items.count == 51 })
        #expect(feed.pagedPastHead)
        feed.bind(query: "limit=50", active: true)
        #expect(await waitFor { feed.newCount == 2 })
        try? await Task.sleep(for: .milliseconds(50))
        #expect(heads.withLock { $0 } == 1 && feed.items.first?.id == 100)
        await feed.refresh()
        #expect(feed.items.first?.id == 102 && feed.newCount == 0)
    }

    @Test("A removed account clears the account filter, but an account entered by ID stays")
    func removedAccountClearsFilter() {
        let listed = RecordOption(id: 7, name: "Main", status: "active", platform: "openai")
        let byId = RecordOption(id: 9, name: nil)
        #expect(RecordQuery.retainedAccountFilter(listed, accountIds: [7, 8], online: true) == listed)
        #expect(RecordQuery.retainedAccountFilter(listed, accountIds: [8], online: true) == nil)
        #expect(RecordQuery.retainedAccountFilter(listed, accountIds: [], online: false) == listed)
        #expect(RecordQuery.retainedAccountFilter(byId, accountIds: [8], online: true) == byId)
        #expect(RecordQuery.retainedAccountFilter(nil, accountIds: [8], online: true) == nil)
    }

    @Test("Records decode empty text as missing and accept a video duration sent as decimal text")
    func lenientRecordDecoding() throws {
        let empty = try decode(UsageRecord.self, #"""
        {"id":1,"user_name":"","user_email":"u@example.invalid","api_key_name":"","account_name":"","group_name":"",
         "user_agent":"","ip_address":"","inbound_endpoint":"","upstream_endpoint":"","request_id":"",
         "reasoning_effort":"","requested_reasoning_effort":"","requested_model":"","model":"gpt-5",
         "video_duration_seconds":"12.50"}
        """#)
        #expect(empty.user_name == nil && empty.user_email == "u@example.invalid")
        #expect(empty.api_key_name == nil && empty.account_name == nil && empty.group_name == nil)
        #expect(empty.user_agent == nil && empty.ip_address == nil && empty.inbound_endpoint == nil)
        #expect(empty.upstream_endpoint == nil && empty.request_id == nil)
        #expect(empty.reasoning_effort == nil && empty.requested_reasoning_effort == nil)
        #expect(RecordFormatting.modelRoute(empty).first?.model == "gpt-5")
        #expect(empty.video_duration_seconds == 12.5)

        let numeric = try decode(UsageRecord.self, #"{"id":2,"video_duration_seconds":3}"#)
        #expect(numeric.video_duration_seconds == 3)
        let invalid = try decode(UsageRecord.self, #"{"id":3,"video_duration_seconds":"n/a"}"#)
        #expect(invalid.video_duration_seconds == nil)
        let missing = try decode(UsageRecord.self, #"{"id":4,"video_duration_seconds":null}"#)
        #expect(missing.video_duration_seconds == nil)
    }
}
}

@MainActor
@Observable
private final class EventTabProbe {
    var active = true
}

private struct EventTabProbeView: View {
    let probe: EventTabProbe
    @State private var feeds = EventFeeds()

    var body: some View {
        VStack {
            RecoveryHistoryView(feed: feeds.recoveries, online: true, connectionKey: "k", active: probe.active)
            DetectionLogsTableView(feed: feeds.logs, online: true, connectionKey: "k", active: probe.active) { _ in }
        }
    }
}
