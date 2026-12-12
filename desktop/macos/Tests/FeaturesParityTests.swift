import AppKit
import Foundation
import os
import SwiftUI
import Testing
@testable import Sub2OpsMacOS

/// Records every `api_request` path sent through the mocked bridge.
private final class RequestLog: Sendable {
    private let paths = OSAllocatedUnfairLock<[String]>(initialState: [])

    func record(_ payload: String) -> String {
        let obj = (try? JSONDecoder().decode(JSONValue.self, from: Data(payload.utf8)))?.objectValue
        let path = obj?["path"]?.stringValue ?? ""
        paths.withLock { $0.append(path) }
        return path
    }

    var all: [String] { paths.withLock { $0 } }
}

private func proxyRowJSON(id: Int, status: String = "active") -> String {
    """
    {"id":\(id),"name":"P\(id)","protocol":"socks5","host":"198.51.100.\(id)","port":1080,"status":"\(status)","username_set":false,"password_set":false}
    """
}

extension Sub2OpsMacOSTestRoot {
@Suite("Features and settings parity", .serialized)
struct FeaturesParityTests {
    @Test("IP list requests only server-sortable keys and offers newest/oldest ordering and 200 per page")
    @MainActor
    func proxyListSortsOnlyByServerKeys() async throws {
        let serverSortKeys: Set<String> = ["id", "name", "protocol", "account_count"]
        for choice in ProxyManagementTabView.sortChoices {
            let parts = choice.value.split(separator: ":").map(String.init)
            #expect(serverSortKeys.contains(parts[0]) && ["asc", "desc"].contains(parts[1]))
        }
        #expect(ProxyManagementTabView.sortChoices.first?.value == "id:desc")
        #expect(ProxyManagementTabView.sortChoices.contains { $0.value == "id:asc" && $0.label == "最早添加" })
        #expect(ProxyManagementTabView.pageSizes.max() == 200)

        let log = RequestLog()
        RustBridge.shared.setMockHandler { cmd, payload in
            guard cmd == "api_request" else { return "null" }
            _ = log.record(payload)
            return #"{"items":[],"page":1,"page_size":20,"total":0,"pages":0}"#
        }
        let store = AppStore()
        defer {
            store.stop()
            RustBridge.shared.setMockHandler(nil)
        }
        let window = SyntheticClick.host(
            ProxyManagementTabView(store: store, active: true, online: true, connectionKey: "k"),
            size: CGSize(width: 1000, height: 420)
        )
        defer { SyntheticClick.teardown(window) }
        let deadline = ContinuousClock.now + .seconds(3)
        while log.all.isEmpty && ContinuousClock.now < deadline {
            try await Task.sleep(for: .milliseconds(20))
        }
        let first = try #require(log.all.first)
        #expect(first.hasPrefix("/proxy-management?sort_by=id&sort_order=desc&page=1&page_size=20"))
        #expect(!log.all.contains { $0.contains("latency") })
    }

    @Test("IP export sends only the selected ids, otherwise the current filter without paging")
    func proxyExportQueryUsesSelection() {
        let query = ProxyManagementTabView.ListQuery(
            sortBy: "name",
            sortOrder: "asc",
            page: 3,
            pageSize: 50,
            search: " hk ",
            protocolFilter: "socks5",
            statusFilter: "active"
        )
        #expect(query.exportEncoded(selectedIds: [12, 3, 7]) == "ids=3,7,12")
        let filtered = query.exportEncoded(selectedIds: [])
        #expect(filtered == "sort_by=name&sort_order=asc&search=hk&protocol=socks5&status=active")
        #expect(query.encoded() == "sort_by=name&sort_order=asc&page=3&page_size=50&search=hk&protocol=socks5&status=active")
    }

    @Test("Editing an expired or status-less proxy keeps it inactive instead of silently re-enabling it")
    func proxyEditorDoesNotReactivateExpiredRows() throws {
        func row(_ status: String) throws -> ProxyManagedRow {
            try JSONDecoder().decode(ProxyManagedRow.self, from: Data(proxyRowJSON(id: 4, status: status).utf8))
        }
        #expect(ProxyEditorSheet.initialStatus(try row("expired")) == "inactive")
        #expect(ProxyEditorSheet.initialStatus(try row("")) == "inactive")
        #expect(ProxyEditorSheet.initialStatus(try row("inactive")) == "inactive")
        #expect(ProxyEditorSheet.initialStatus(try row("active")) == "active")
    }

    @Test("Backup proxy options read every page up to 50 and leave out the proxy being edited")
    func backupProxyOptionsReadAllPages() async throws {
        let log = RequestLog()
        let totalPages = OSAllocatedUnfairLock(initialState: 3)
        RustBridge.shared.setMockHandler { cmd, payload in
            guard cmd == "api_request" else { return "null" }
            let path = log.record(payload)
            let page = Int(path.split(separator: "page=").last?.split(separator: "&").first ?? "1") ?? 1
            let pages = totalPages.withLock { $0 }
            return #"{"items":[\#(proxyRowJSON(id: page * 2 - 1)),\#(proxyRowJSON(id: page * 2))],"page":\#(page),"page_size":200,"total":\#(pages * 2),"pages":\#(pages)}"#
        }
        defer { RustBridge.shared.setMockHandler(nil) }

        let options = try await ProxyEditorSheet.loadBackupOptions(excluding: 4)
        #expect(log.all.count == 3)
        #expect(log.all.allSatisfy { $0.contains("page_size=200&status=active") })
        #expect(options.map(\.id) == [1, 2, 3, 5, 6])

        totalPages.withLock { $0 = 80 }
        let capped = try await ProxyEditorSheet.loadBackupOptions(excluding: nil)
        #expect(capped.count == 100)
        #expect(log.all.count == 3 + 50)
    }

    @Test("Batch add reports unconfirmed transport failures without retrying and counts lines to verify")
    func proxyBatchAddOutcomes() {
        #expect(ProxyBatchAddSheet.lineOutcome(.success(CreateProxyBatchReply(created: 1, skipped: 0))) == (true, "已添加"))
        #expect(ProxyBatchAddSheet.lineOutcome(.success(CreateProxyBatchReply(created: 0, skipped: 1))) == (false, "已存在或未添加，请核对"))
        let transport = RustBridgeError(failure: BridgeFailure(code: "network", status: nil, message: "连接中断", request_id: nil))
        #expect(ProxyBatchAddSheet.lineOutcome(.failure(transport)) == (false, "结果未确认，请刷新核对；未重试"))
        let rejected = RustBridgeError(failure: BridgeFailure(code: "upstream", status: 422, message: "地址无效", request_id: nil))
        #expect(ProxyBatchAddSheet.lineOutcome(.failure(rejected)) == (false, "地址无效"))
        #expect(ProxyBatchAddSheet.doneMessage(okCount: 2, total: 5) == "添加完成：2 个成功，3 个需核对")
    }

    @Test("Batch quality results list every target, and an unreadable IP list says so instead of looking empty")
    func proxyQualityDetailsAndEmptyState() {
        let q = ProxyQualityResult(
            score: 71.6, grade: "B", summary: "部分目标受限",
            exit_ip: "198.51.100.9", country: "SG", country_code: "SG",
            base_latency_ms: 40, passed_count: 1, warn_count: 1, failed_count: 0, challenge_count: 0,
            checked_at: nil,
            items: [
                ProxyQualityCheck(target: "openai", status: "pass", message: "200 OK", latency_ms: 50, http_status: 200),
                ProxyQualityCheck(target: "claude", status: "warn", message: "地区受限", latency_ms: nil, http_status: nil),
            ]
        )
        #expect(ProxyManagementTabView.qualityResultMessage(q) == "B · 72/100\n部分目标受限\nopenai · pass · HTTP 200\n200 OK\nclaude · warn\n地区受限")

        #expect(ProxyManagementTabView.emptyListMessage(loading: false, failed: true, filtered: true) == "IP 列表暂不可用")
        #expect(ProxyManagementTabView.emptyListMessage(loading: false, failed: false, filtered: true) == "没有符合条件的 IP")
        #expect(ProxyManagementTabView.emptyListMessage(loading: false, failed: false, filtered: false) == "暂无 IP")
    }
}
}
