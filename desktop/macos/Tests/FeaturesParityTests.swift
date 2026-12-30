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
            ProxyManagementTabView(store: store, active: true, online: true),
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

    @Test("IP export uses the scope shown in the confirmation and stops if the selection or filter changed since")
    func proxyExportScopeIsFixedAtConfirmation() {
        var query = ProxyManagementTabView.ListQuery(
            sortBy: "id", sortOrder: "desc", page: 1, pageSize: 20,
            search: "", protocolFilter: "", statusFilter: ""
        )
        let confirmed = ProxyManagementTabView.ExportScope(query: query, selectedIds: [7, 3])
        #expect(confirmed.prompt == "导出所选 2 个 IP。文件包含代理认证信息。")
        #expect(confirmed.request == "ids=3,7")
        #expect(confirmed.staleReason(current: ProxyManagementTabView.ExportScope(query: query, selectedIds: [3, 7])) == nil)

        // A late list response pruned the selection: exporting now would write the whole filter instead.
        let pruned = ProxyManagementTabView.ExportScope(query: query, selectedIds: [])
        #expect(pruned.request == "sort_by=id&sort_order=desc")
        #expect(confirmed.staleReason(current: pruned) == "导出范围已变化，请重新确认后导出")
        #expect(confirmed.staleReason(current: ProxyManagementTabView.ExportScope(query: query, selectedIds: [3])) != nil)

        let filtered = ProxyManagementTabView.ExportScope(query: query, selectedIds: [])
        #expect(filtered.prompt == "导出当前筛选结果。文件包含代理认证信息。")
        query.page = 4
        #expect(filtered.staleReason(current: ProxyManagementTabView.ExportScope(query: query, selectedIds: [])) == nil)
        query.statusFilter = "active"
        #expect(filtered.staleReason(current: ProxyManagementTabView.ExportScope(query: query, selectedIds: [])) != nil)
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

    // A catalog with a public array field owning internal sub-fields; `server.port` and one value
    // deliberately omit non-essential keys.
    private static let configDocJSON = """
    {
      "available": true, "editable": true, "reason": "", "revision": "rev-1", "runtime_revision": "run-1",
      "version": "0.2.1", "commit": "abcdef12", "healthy": true,
      "values": {
        "server.port": { "configured": true, "yaml": 8080, "effective": 8080 },
        "gateway.models": { "configured": false, "yaml": null, "effective": [], "source": "default", "environment": null, "editable": true }
      },
      "catalog": {
        "version": "1", "revision": "cat-1",
        "groups": [{"id": "server", "label": "服务"}, {"id": "gateway", "label": "网关"}],
        "fields": [
          { "path": "server.port", "group": "server", "type": "integer", "type_label": "整数", "description": "HTTP 监听端口",
            "default_text": "8080", "default_value": 8080, "has_default": true, "sensitive": false, "internal": false,
            "editable": true, "status": "supported", "env": ["SERVER_PORT"] },
          { "path": "gateway.models", "group": "gateway", "type": "array", "type_label": "列表", "description": "模型映射",
            "range": "", "default_text": "[]", "has_default": true, "sensitive": false, "internal": false, "editable": true,
            "status": "supported", "source_url": "https://example.invalid", "env": [] },
          { "path": "gateway.models[].alias", "group": "gateway", "type": "string", "type_label": "字符串",
            "description": "上游别名覆盖", "range": "", "default_text": "", "has_default": false, "sensitive": false,
            "internal": true, "editable": false, "status": "internal", "source_url": "https://example.invalid", "env": [] }
        ]
      }
    }
    """

    @Test("Sub2API config tolerates catalog entries and values that omit non-essential keys")
    func sub2ApiConfigDecodesPartialEntries() throws {
        let doc = try JSONDecoder().decode(Sub2ApiConfigTabView.ConfigDocumentDTO.self, from: Data(Self.configDocJSON.utf8))
        #expect(doc.catalog.fields.count == 3)
        let port = try #require(doc.catalog.fields.first { $0.path == "server.port" })
        #expect(port.range.isEmpty && port.source_url.isEmpty && port.editable)
        let portValue = try #require(doc.values["server.port"])
        #expect(portValue.configured && portValue.yaml == .int(8080))
        #expect(portValue.source.isEmpty && portValue.environment == nil && !portValue.editable)

        let bare = try JSONDecoder().decode(Sub2ApiConfigTabView.CatalogField.self, from: Data(#"{"path":"x.y"}"#.utf8))
        #expect(bare.path == "x.y" && !bare.editable && !bare.internal && bare.env.isEmpty)
    }

    @Test("Sub2API search reaches internal sub-fields and opens their parent's description")
    func sub2ApiSearchCoversInternalSubFields() throws {
        let doc = try JSONDecoder().decode(Sub2ApiConfigTabView.ConfigDocumentDTO.self, from: Data(Self.configDocJSON.utf8))
        let models = try #require(doc.catalog.fields.first { $0.path == "gateway.models" })
        let port = try #require(doc.catalog.fields.first { $0.path == "server.port" })
        let children = doc.catalog.internalChildrenByPath["gateway.models"] ?? []
        #expect(children.map(\.path) == ["gateway.models[].alias"])

        #expect(Sub2ApiConfigTabView.searchMatches(models, children: children, needle: "别名"))
        #expect(Sub2ApiConfigTabView.searchMatches(models, children: children, needle: "models[].alias"))
        #expect(!Sub2ApiConfigTabView.searchMatches(port, children: [], needle: "别名"))
        // Environment variable names stay searchable on macOS.
        #expect(Sub2ApiConfigTabView.searchMatches(port, children: [], needle: "server_port"))

        #expect(Sub2ApiConfigTabView.fieldsExpandedForSearch(doc, needle: "别名") == ["gateway.models"])
        #expect(Sub2ApiConfigTabView.fieldsExpandedForSearch(doc, needle: "模型映射").isEmpty)
        #expect(Sub2ApiConfigTabView.fieldsExpandedForSearch(doc, needle: "").isEmpty)
    }

    @Test("Sub2API whole-file check errors stay visible, nested issues land on their public field, and undo clears bracket paths")
    func sub2ApiGlobalAndNestedIssues() throws {
        let doc = try JSONDecoder().decode(Sub2ApiConfigTabView.ConfigDocumentDTO.self, from: Data(Self.configDocJSON.utf8))
        #expect(Sub2ApiConfigSession.pathAncestors("a.b[0].c") == ["a.b[0].c", "a.b[0]", "a.b", "a"])

        let nested = HostFieldIssue(path: "gateway.models[0].alias", message: "别名重复")
        let whole = HostFieldIssue(path: "", message: "配置已被其他操作修改")
        let port = HostFieldIssue(path: "server.port", message: "端口冲突")
        let byField = Sub2ApiConfigTabView.issuesByField([nested, whole, port], fields: doc.catalog.fields)
        #expect(byField["gateway.models"] == [nested])
        #expect(byField["server.port"] == [port])
        #expect(byField.values.flatMap { $0 }.contains(whole) == false)
        #expect(Sub2ApiConfigTabView.issueLabel(whole) == "配置")
        #expect(Sub2ApiConfigTabView.issueLabel(port) == "server.port")
        #expect(Sub2ApiConfigTabView.publicOwner(of: nested.path, in: doc.catalog.fields)?.path == "gateway.models")
        #expect(Sub2ApiConfigTabView.publicOwner(of: "", in: doc.catalog.fields) == nil)

        var session = Sub2ApiConfigSession()
        session.applyLoaded(doc, resetDraft: true)
        session.draft["gateway.models"] = Sub2ApiConfigTabView.DraftChange(path: "gateway.models", remove: false, value: .array([]))
        session.draft["server.port"] = Sub2ApiConfigTabView.DraftChange(path: "server.port", remove: false, value: .int(9090))
        session.issues = [nested, whole, port]
        _ = session.undoField("gateway.models")
        #expect(session.issues == [whole, port])
    }

    @Test("Sub2API reason shows even when editable, as a warning only when it locks editing; failed restores read as errors")
    func sub2ApiReasonAndOperationTone() {
        var doc = Sub2ApiConfigTabView.ConfigDocumentDTO(available: true, editable: true, reason: "运行版本 0.2.1 与说明 0.2.0 不一致")
        let editableNotice = Sub2ApiConfigTabView.reasonNotice(doc)
        #expect(editableNotice?.text == "运行版本 0.2.1 与说明 0.2.0 不一致" && editableNotice?.warning == false)
        doc.editable = false
        #expect(Sub2ApiConfigTabView.reasonNotice(doc)?.warning == true)
        doc.reason = ""
        #expect(Sub2ApiConfigTabView.reasonNotice(doc) == nil)
        #expect(Sub2ApiConfigTabView.reasonNotice(Sub2ApiConfigTabView.ConfigDocumentDTO(available: false, editable: false, reason: "未配置")) == nil)

        for status in ["failed", "restore_failed", "restored"] {
            #expect(Sub2ApiConfigTabView.operationFailed(status))
        }
        #expect(!Sub2ApiConfigTabView.operationFailed("succeeded"))
        #expect(!Sub2ApiConfigTabView.operationFailed("restarting"))
    }

    @Test("Sub2API version card drops the update offer once the new version runs and notices runtime changes")
    func sub2ApiVersionConfirmedClearsUpdate() throws {
        let offered = UpdatesReply(
            current_version: "0.2.0", latest_version: "0.2.1", has_update: true,
            build_type: "release", cached: false, warning: nil, release_info: nil
        )
        let confirmed = try #require(Sub2ApiVersionCardView.infoAfterVersionConfirmed(offered, currentVersion: "0.2.1"))
        #expect(!confirmed.has_update && confirmed.current_version == "0.2.1" && confirmed.latest_version == "0.2.1")
        let upToDate = try #require(Sub2ApiVersionCardView.infoAfterVersionConfirmed(offered, currentVersion: "0.2.2", latestVersion: "0.2.2"))
        #expect(!upToDate.has_update && upToDate.latest_version == "0.2.2")
        #expect(Sub2ApiVersionCardView.infoAfterVersionConfirmed(nil, currentVersion: "0.2.1") == nil)

        #expect(Sub2ApiVersionCardView.runtimeChanged(previous: "0.2.0", current: "v0.2.1"))
        #expect(!Sub2ApiVersionCardView.runtimeChanged(previous: "v0.2.1", current: "0.2.1"))
        #expect(!Sub2ApiVersionCardView.runtimeChanged(previous: "", current: "0.2.1"))
    }

    /// The pages keep no reset of their own: the connection-keyed `.id` in `PageContentRouterView` rebuilds them.
    @Test("Switching the instance drops what was typed for the previous one", arguments: [AppPage.features, .settings])
    @MainActor
    func instanceSwitchRebuildsPages(page: AppPage) async throws {
        let interval = OSAllocatedUnfairLock(initialState: 11)
        RustBridge.shared.setMockHandler { _, payload in
            guard payload.contains(#""/config""#) else { return "null" }
            // Both instances report the same revisions, so only the switch itself tells them apart.
            return """
            {"oauth":{"revision":"r1","oauth_early_reset_enabled":true,"oauth_early_reset_interval_seconds":\(interval.withLock { $0 })},
             "bark":{"revision":"r1","enabled":true,"device_key":"","device_key_set":true}}
            """
        }
        let store = AppStore()
        defer {
            store.stop()
            RustBridge.shared.setMockHandler(nil)
        }
        func connect(_ host: String, revision: UInt64) {
            store.applyViewState(ViewState(
                connection_revision: revision, connected: true, online: true,
                snapshot: Snapshot(observed_at: "2026-12-01T08:00:00Z", accounts: [Account(id: 7, name: "Codex-Prod-01")]),
                preferences: Preferences(base_url: "https://\(host).example.invalid")
            ))
        }
        store.ready = true
        store.page = page
        connect("a", revision: 1)
        let window = SyntheticClick.host(MainShellView(store: store), size: CGSize(width: 1310, height: 860))
        defer { SyntheticClick.teardown(window) }
        func fields(_ view: NSView? = window.contentView) -> [NSTextField] {
            guard let view else { return [] }
            if let field = view as? NSTextField, field.isEditable { return [field] }
            return view.subviews.flatMap { fields($0) }
        }
        func eventually(_ condition: () -> Bool) async throws -> Bool {
            for _ in 0..<150 {
                if condition() { return true }
                try await Task.sleep(for: .milliseconds(20))
            }
            return false
        }
        func shows(_ text: String) -> Bool { fields().contains { $0.stringValue == text } }

        let original = page == .features ? "11" : ""
        #expect(try await eventually { shows(original) })
        let field = try #require(fields().first { $0.stringValue == original })
        window.makeFirstResponder(field)
        (field.currentEditor() as? NSTextView)?.insertText("77", replacementRange: NSRange(location: 0, length: original.count))
        #expect(try await eventually { shows("77") })

        interval.withLock { $0 = 22 }
        connect("b", revision: 2)
        #expect(try await eventually { shows(page == .features ? "22" : "") && !shows("77") })
    }

    @Test("Deleting a saved instance asks first and only removes the local key after confirmation")
    @MainActor
    func savedInstanceRemovalWaitsForConfirmation() async {
        let commands = OSAllocatedUnfairLock<[String]>(initialState: [])
        let failRemoval = OSAllocatedUnfairLock(initialState: false)
        RustBridge.shared.setMockHandler { cmd, payload in
            commands.withLock { $0.append("\(cmd) \(payload)") }
            if cmd == "remove_connection", failRemoval.withLock({ $0 }) {
                throw RustBridgeError("实例删除失败")
            }
            return "null"
        }
        let store = AppStore()
        defer {
            store.stop()
            RustBridge.shared.setMockHandler(nil)
        }
        func removals() -> [String] {
            commands.withLock { $0 }.filter { $0.hasPrefix("remove_connection") }
        }
        let item = SavedConnection(name: "旧实例", base_url: "https://old.example.invalid/sub2ops")

        SettingsPageView(store: store).requestRemoveInstance(item)
        #expect(store.windowModalView != nil)
        try? await Task.sleep(for: .milliseconds(30))
        #expect(removals().isEmpty)

        #expect(await SettingsPageView.removeInstance(item, store: store))
        #expect(removals().count == 1 && removals()[0].contains("https://old.example.invalid/sub2ops"))
        #expect(store.toast == "已删除实例 旧实例")

        failRemoval.withLock { $0 = true }
        #expect(await SettingsPageView.removeInstance(item, store: store) == false)
        #expect(store.toast == "实例删除失败")
    }

    @Test("Disconnecting is sent once however often its button is pressed")
    @MainActor
    func disconnectRunsOnce() async throws {
        let gate = SettlementReplyGate()
        let sent = OSAllocatedUnfairLock(initialState: 0)
        RustBridge.shared.setMockHandler { cmd, _ in
            guard cmd == "disconnect" else { return "null" }
            sent.withLock { $0 += 1 }
            return try await gate.reply()
        }
        let store = AppStore()
        Self.applyState(store)
        let stage = DialogStage(SettingsPageView(store: store), width: 900, height: 1400)
        defer {
            stage.close()
            store.stop()
            RustBridge.shared.setMockHandler(nil)
        }
        // The button ends the last card of the page.
        for _ in 0..<2 { await stage.press(fromLeft: 60, fromBottom: 35) }
        #expect(await SettlementCycleTestKit.eventually { await gate.waiting == 1 })
        #expect(sent.withLock { $0 } == 1)
        await gate.fail(0, RustBridgeError("断开失败"))
        #expect(await DialogParityTests.waitUntil { store.toast == "断开失败" })
        await stage.press(fromLeft: 60, fromBottom: 35)
        #expect(await SettlementCycleTestKit.eventually { await gate.waiting == 2 })
        await gate.release(1, "null")
        #expect(await DialogParityTests.waitUntil { store.toast == "已断开当前连接并删除本机 Key" })
    }

    @Test("Recovery form drops edits that return to the saved value and flags numbers below their minimum")
    func recoveryFormTracksRealChangesOnly() {
        var changes: [String: JSONValue] = [:]
        changes = RecoveryDetectionTabView.applyingChange(changes, key: "oauth_usage_refresh_concurrency", value: .int(5), original: .int(3))
        #expect(changes["oauth_usage_refresh_concurrency"] == .int(5))
        changes = RecoveryDetectionTabView.applyingChange(changes, key: "oauth_usage_refresh_concurrency", value: .int(3), original: .int(3))
        #expect(changes.isEmpty)

        changes = RecoveryDetectionTabView.applyingChange(changes, key: "model_detection_model_id", value: .string(""), original: nil)
        #expect(changes.isEmpty)
        changes = RecoveryDetectionTabView.applyingChange(
            changes,
            key: "oauth_recovery_connection_account_ids",
            value: .array([.int(3), .int(1)]),
            original: .array([.int(1), .int(3)])
        )
        #expect(changes.isEmpty)
        changes = RecoveryDetectionTabView.applyingChange(
            changes,
            key: "oauth_recovery_connection_account_ids",
            value: .array([.int(1)]),
            original: .array([.int(1), .int(3)])
        )
        #expect(changes.keys.sorted() == ["oauth_recovery_connection_account_ids"])

        let tooLow: [String: JSONValue] = [
            "oauth_early_reset_interval_seconds": .int(1),
            "oauth_recovery_test_concurrency": .int(0),
            "connection_test_max_retries": .int(0),
        ]
        #expect(RecoveryDetectionTabView.belowMinimum(tooLow) == ["oauth_early_reset_interval_seconds", "oauth_recovery_test_concurrency"])
    }

    @Test("Turning early reset off drops an invalid interval edit instead of submitting it, and keeps valid ones")
    func recoveryLockedIntervalIsNotSubmittedWhenInvalid() {
        let server: [String: JSONValue] = [
            "oauth_early_reset_enabled": .bool(true),
            "oauth_early_reset_interval_seconds": .int(30),
            "oauth_recovery_test_concurrency": .int(2),
        ]
        func edit(
            _ state: (draft: [String: JSONValue], changes: [String: JSONValue]),
            _ key: String,
            _ value: JSONValue
        ) -> (draft: [String: JSONValue], changes: [String: JSONValue]) {
            RecoveryDetectionTabView.applyingEdit(draft: state.draft, changes: state.changes, key: key, value: value, server: server)
        }

        var state = edit((server, [:]), "oauth_early_reset_interval_seconds", .int(1))
        #expect(RecoveryDetectionTabView.belowMinimum(state.changes) == ["oauth_early_reset_interval_seconds"])
        state = edit(state, "oauth_recovery_test_concurrency", .int(0))
        state = edit(state, "oauth_early_reset_enabled", .bool(false))
        #expect(state.changes == ["oauth_early_reset_enabled": .bool(false), "oauth_recovery_test_concurrency": .int(0)])
        #expect(state.draft["oauth_early_reset_interval_seconds"] == .int(30))
        // Whatever is still invalid is exactly what blocks saving; nothing invalid is hidden from the check.
        #expect(RecoveryDetectionTabView.belowMinimum(state.changes) == ["oauth_recovery_test_concurrency"])

        var valid = edit((server, [:]), "oauth_early_reset_interval_seconds", .int(5))
        valid = edit(valid, "oauth_early_reset_enabled", .bool(false))
        #expect(valid.changes == ["oauth_early_reset_enabled": .bool(false), "oauth_early_reset_interval_seconds": .int(5)])
    }

    @Test("Daily test time picker reads and writes HH:mm in Beijing time regardless of the Mac's time zone")
    func dailyTestTimeIsBeijingHourMinute() throws {
        let date = try #require(RecoveryDetectionTabView.dailyTestDate("05:30"))
        // 2000-01-01 05:30 +08:00
        #expect(date.timeIntervalSince1970 == 946_675_800)
        #expect(RecoveryDetectionTabView.dailyTestTime(date) == "05:30")
        #expect(RecoveryDetectionTabView.dailyTestTime(Date(timeIntervalSince1970: 946_684_800)) == "08:00")
        #expect(RecoveryDetectionTabView.dailyTestDate("24:00") == nil)
        #expect(RecoveryDetectionTabView.dailyTestDate("5") == nil)
    }

    @Test("Settings stays alive across top-level page switches instead of being rebuilt")
    @MainActor
    func settingsPageIsRetainedAcrossPageSwitches() async throws {
        let statusReads = OSAllocatedUnfairLock(initialState: 0)
        RustBridge.shared.setMockHandler { cmd, payload in
            if cmd == "api_request", payload.contains("/connection-status") {
                statusReads.withLock { $0 += 1 }
                return #"{"state":"ok","endpoint":"https://a.example.invalid","http_status":200,"message":"","retryable":false,"checked_at":null}"#
            }
            return "null"
        }
        let store = AppStore()
        defer {
            store.stop()
            RustBridge.shared.setMockHandler(nil)
        }
        store.page = .settings
        let window = SyntheticClick.host(
            PageContentRouterView(store: store, mainWidth: 1000),
            size: CGSize(width: 1000, height: 700)
        )
        defer { SyntheticClick.teardown(window) }
        let deadline = ContinuousClock.now + .seconds(3)
        while statusReads.withLock({ $0 }) == 0 && ContinuousClock.now < deadline {
            try await Task.sleep(for: .milliseconds(20))
        }
        #expect(statusReads.withLock { $0 } == 1)

        store.page = .groups
        try await Task.sleep(for: .milliseconds(200))
        store.page = .settings
        try await Task.sleep(for: .milliseconds(300))
        // A rebuilt settings page would read the connection status again on appear.
        #expect(statusReads.withLock { $0 } == 1)
    }

    // MARK: - IP rows in progress

    /// Lists `P1`…`P3` and holds every write and row read until the test answers it.
    private final class ProxyServer: Sendable {
        private struct State {
            var requests: [String] = []
            var open: [String: [CheckedContinuation<String, Error>]] = [:]
            var statuses = [1: "active", 2: "active", 3: "active"]
            var listFails = false
        }

        private let state = OSAllocatedUnfairLock(initialState: State())

        func install() {
            RustBridge.shared.setMockHandler { [self] cmd, payload in
                guard cmd == "api_request" else { return "null" }
                let (method, path) = DialogParityTests.request(payload)
                if path.hasPrefix("/proxy-management?") {
                    let (statuses, fails) = state.withLock { ($0.statuses, $0.listFails) }
                    if fails { throw RustBridgeError("列表读取失败") }
                    let rows = statuses.sorted { $0.key < $1.key }.map { proxyRowJSON(id: $0.key, status: $0.value) }
                    return #"{"items":[\#(rows.joined(separator: ","))],"page":1,"page_size":20,"total":\#(rows.count),"pages":1}"#
                }
                guard path.hasPrefix("/prox") else { return "null" }
                let request = "\(method) \(path)"
                return try await withCheckedThrowingContinuation { continuation in
                    state.withLock {
                        $0.requests.append(request)
                        $0.open[request, default: []].append(continuation)
                    }
                }
            }
        }

        var requests: [String] { state.withLock { $0.requests } }

        func set(status: String?, of id: Int) { state.withLock { $0.statuses[id] = status } }
        func set(listFails: Bool) { state.withLock { $0.listFails = listFails } }

        /// Answers the oldest open request of that name.
        func answer(_ request: String, _ reply: Result<String, Error>) {
            state.withLock { $0.open[request]?.isEmpty == false ? $0.open[request]?.removeFirst() : nil }?.resume(with: reply)
        }

        func stop() {
            RustBridge.shared.setMockHandler(nil)
            state.withLock { s in
                defer { s.open = [:] }
                return s.open.values.flatMap { $0 }
            }.forEach { $0.resume(throwing: RustBridgeError("测试结束")) }
        }
    }

    @MainActor
    private static func applyState(_ store: AppStore, revision: UInt64 = 1, online: Bool = true) {
        store.applyViewState(ViewState(
            connection_revision: revision, connected: true, online: online,
            preferences: Preferences(base_url: "https://\(revision).example.invalid")
        ))
    }

    private static func proxyRow(_ id: Int, status: String = "active") throws -> ProxyManagedRow {
        try JSONDecoder().decode(ProxyManagedRow.self, from: Data(proxyRowJSON(id: id, status: status).utf8))
    }

    /// Where the spinners of a window are, from the top left.
    @MainActor
    private static func spinners(_ window: NSWindow) -> [CGPoint] {
        guard let root = window.contentView else { return [] }
        root.layoutSubtreeIfNeeded()
        func find(_ view: NSView) -> [NSView] { (view is NSProgressIndicator ? [view] : []) + view.subviews.flatMap(find) }
        return find(root).map { view in
            let frame = view.convert(view.bounds, to: nil)
            return CGPoint(x: frame.midX, y: root.bounds.height - frame.midY)
        }
    }

    /// 测试, 质量, 编辑 and 删除 of a row while the tab shows no message. The toolbar above the table
    /// is 110pt high, a row 54.5pt, and the actions are 35pt apart.
    @MainActor
    private static func actionPoint(row: Int, action: Int, width: CGFloat) -> CGPoint {
        let firstRow: CGFloat = 110 + 1 + DS.tableHeaderHeight + 1 + 27
        let firstAction: CGFloat = width - 156 + 8 + 16.5
        return CGPoint(x: firstAction + CGFloat(action) * 35, y: firstRow + CGFloat(row - 1) * 54.5)
    }

    private static let testPassed = Result<String, Error>.success(#"{"success":true,"message":"","latency_ms":40}"#)

    @Test("An IP taken by an action spins and locks its own row only, and rows run side by side")
    @MainActor
    func proxyRowsRunSideBySide() async throws {
        let server = ProxyServer()
        server.install()
        let store = AppStore()
        Self.applyState(store)
        let list = ProxyListModel()
        let size = CGSize(width: 1200, height: 420)
        let window = SyntheticClick.host(ProxyManagementTabView(store: store, active: true, online: true, list: list), size: size)
        defer {
            SyntheticClick.teardown(window)
            store.stop()
            server.stop()
        }
        #expect(await DialogParityTests.waitUntil { list.pageData.items.count == 3 && !list.loading })
        func point(_ row: Int, _ action: Int) -> CGPoint { Self.actionPoint(row: row, action: action, width: size.width) }

        SyntheticClick.click(window, at: point(1, 0))
        #expect(await DialogParityTests.waitUntil { server.requests == ["POST /proxies/1/test"] && Self.spinners(window).count == 1 })
        let spinner = try #require(Self.spinners(window).first)
        #expect(abs(spinner.x - point(1, 0).x) < 4 && abs(spinner.y - point(1, 0).y) < 18)
        // The row takes nothing else meanwhile, the next row does.
        for action in 0..<4 { SyntheticClick.click(window, at: point(1, action)) }
        #expect(server.requests.count == 1 && store.windowModalView == nil)
        SyntheticClick.click(window, at: point(2, 0))
        #expect(await DialogParityTests.waitUntil { server.requests == ["POST /proxies/1/test", "POST /proxies/2/test"] })
        #expect(list.busy == [1: .test, 2: .test] && Self.spinners(window).count == 2)

        // The one that ends first frees only its own row.
        server.answer("POST /proxies/2/test", Self.testPassed)
        #expect(await DialogParityTests.waitUntil { list.busy == [1: .test] })
        server.answer("POST /proxies/1/test", Self.testPassed)
        #expect(await DialogParityTests.waitUntil { list.busy.isEmpty && Self.spinners(window).isEmpty })
    }

    /// The IP tab with the page around it, which decides whether it is on screen.
    struct ProxyTabHost: View {
        @Observable @MainActor
        final class Page { var active = true }

        let store: AppStore
        let list: ProxyListModel
        let page: Page

        var body: some View { ProxyManagementTabView(store: store, active: page.active, online: true, list: list) }
    }

    @Test("What a test found waits until the IP tab is on screen without another dialog, one result at a time")
    @MainActor
    func proxyResultsWaitForTheTab() async throws {
        let server = ProxyServer()
        server.install()
        let store = AppStore()
        Self.applyState(store)
        let list = ProxyListModel()
        let page = ProxyTabHost.Page()
        let size = CGSize(width: 1200, height: 420)
        let window = SyntheticClick.host(ProxyTabHost(store: store, list: list, page: page), size: size)
        defer {
            SyntheticClick.teardown(window)
            store.stop()
            server.stop()
        }
        #expect(await DialogParityTests.waitUntil { list.pageData.items.count == 3 && !list.loading })
        for row in 1...2 { SyntheticClick.click(window, at: Self.actionPoint(row: row, action: 0, width: size.width)) }
        #expect(await DialogParityTests.waitUntil { server.requests.count == 2 })

        page.active = false
        for id in 1...2 { server.answer("POST /proxies/\(id)/test", .failure(RustBridgeError("连接失败"))) }
        #expect(await DialogParityTests.waitUntil { list.busy.isEmpty })
        try await Task.sleep(for: .milliseconds(80))
        #expect(store.windowModalView == nil, "another page is on screen")

        page.active = true
        #expect(await DialogParityTests.waitUntil { store.windowModalView != nil })
        store.windowModalView = nil
        #expect(await DialogParityTests.waitUntil { store.windowModalView != nil }, "the second result follows the first")
        store.windowModalView = nil
        try await Task.sleep(for: .milliseconds(80))
        #expect(store.windowModalView == nil)
    }

    @Test("A batch and a single action never run on the same IP")
    @MainActor
    func proxyBatchExcludesBusyRows() async throws {
        let server = ProxyServer()
        server.install()
        let store = AppStore()
        defer {
            store.stop()
            server.stop()
        }
        Self.applyState(store)
        let list = ProxyListModel()
        let tab = ProxyManagementTabView(store: store, active: true, online: true, list: list)
        let rows = try (1...3).map { try Self.proxyRow($0) }

        let single = Task { await tab.runDiagnose(rows: [rows[0]], quality: false) }
        #expect(await DialogParityTests.waitUntil { server.requests.count == 1 })
        #expect(list.isBusy([rows[0], rows[1]]) && !list.isBusy([rows[1], rows[2]]))
        await tab.runDiagnose(rows: [rows[0], rows[1]], quality: false)
        #expect(await tab.deleteRows([rows[0], rows[1]], close: {}) == "所选 IP 正在处理，请稍后重试")
        #expect(server.requests == ["POST /proxies/1/test"] && list.busy == [1: .test], "a refused batch takes none of its rows")
        server.answer("POST /proxies/1/test", Self.testPassed)
        await single.value

        let batch = Task { await tab.runDiagnose(rows: [rows[0], rows[1]], quality: false) }
        #expect(await DialogParityTests.waitUntil { server.requests.count == 3 })
        await tab.toggleRowStatus(rows[1])
        await tab.runDiagnose(rows: [rows[0]], quality: true)
        #expect(server.requests.count == 3)
        let other = Task { await tab.runDiagnose(rows: [rows[2]], quality: true) }
        #expect(await DialogParityTests.waitUntil { server.requests.last == "POST /proxies/3/quality-check" })
        #expect(list.busy == [1: .test, 2: .test, 3: .quality])

        for id in [1, 2] { server.answer("POST /proxies/\(id)/test", Self.testPassed) }
        await batch.value
        #expect(list.busy == [3: .quality])
        server.answer("POST /proxies/3/quality-check", .failure(RustBridgeError("检测失败")))
        await other.value
        #expect(list.busy.isEmpty)
    }

    @Test("Switching an IP shows the target at once and goes back when that fails, whatever the list says meanwhile")
    @MainActor
    func proxyStatusSwitch() async throws {
        let server = ProxyServer()
        server.install()
        let store = AppStore()
        defer {
            store.stop()
            server.stop()
        }
        Self.applyState(store)
        let list = ProxyListModel()
        let tab = ProxyManagementTabView(store: store, active: true, online: true, list: list)
        let row = try Self.proxyRow(1)
        let put = "PUT /proxy-management/1"

        let failing = Task { await tab.toggleRowStatus(row) }
        #expect(await DialogParityTests.waitUntil { server.requests == [put] })
        #expect(list.status(of: row) == "inactive" && list.busy == [1: .status])
        // Another row that ends now reads the list, which still has the old status.
        await tab.loadPage()
        #expect(list.pageData.items.first?.status == "active" && list.status(of: row) == "inactive")
        server.answer(put, .failure(RustBridgeError("连接中断")))
        await failing.value
        #expect(list.status(of: row) == "active" && list.busy.isEmpty)
        await tab.loadPage()
        #expect(list.failures == [1: "P1：连接中断"], "a reload for another row keeps the failure on screen")

        // Confirmed, but the list cannot be read again: the status is not taken back.
        server.set(listFails: true)
        let done = Task { await tab.toggleRowStatus(row) }
        #expect(await DialogParityTests.waitUntil { server.requests.count == 2 })
        #expect(list.failures.isEmpty)
        server.answer(put, .success("null"))
        await done.value
        #expect(list.status(of: row) == "inactive" && list.busy.isEmpty)
        // From the next list on, the server's word counts again.
        server.set(listFails: false)
        await tab.loadPage()
        #expect(list.status(of: row) == "active")

        // Written, but the list read afterwards has it switched back: that is what counts.
        let undone = Task { await tab.toggleRowStatus(row) }
        #expect(await DialogParityTests.waitUntil { server.requests.count == 3 })
        #expect(list.status(of: row) == "inactive")
        server.answer(put, .success("null"))
        await undone.value
        #expect(list.status(of: row) == "active" && list.busy.isEmpty)
    }

    @Test("Deleting an IP runs once per press, keeps the confirmation when it fails and closes it before the list is read")
    @MainActor
    func proxyDeleteInProgress() async throws {
        let server = ProxyServer()
        server.install()
        let store = AppStore()
        defer {
            store.stop()
            server.stop()
        }
        Self.applyState(store)
        let tab = ProxyManagementTabView(store: store, active: true, online: true)
        let row = try Self.proxyRow(1)
        var closed = 0
        let stage = DialogStage(
            ProxyDeleteSheet(rows: [row], store: store, onDelete: { await tab.deleteRows([row], close: { closed += 1 }) }, onClose: {}),
            width: 440
        )
        defer { stage.close() }
        let request = "DELETE /proxy-management/1"
        await stage.pressLastButton()
        await stage.pressLastButton()
        #expect(await DialogParityTests.waitUntil { server.requests == [request] })
        server.answer(request, .failure(RustBridgeError("仍有关联账号")))
        try await Task.sleep(for: .milliseconds(60))
        #expect(closed == 0)
        await stage.pressLastButton()
        #expect(await DialogParityTests.waitUntil { server.requests == [request, request] })
        server.set(listFails: true)
        server.answer(request, .success("null"))
        #expect(await DialogParityTests.waitUntil { closed == 1 })
    }

    @Test("A finished check waits for the dialog opened meanwhile instead of replacing it")
    @MainActor
    func proxyResultWaitsForOpenDialog() async throws {
        let server = ProxyServer()
        server.install()
        let store = AppStore()
        Self.applyState(store)
        let list = ProxyListModel()
        let size = CGSize(width: 1200, height: 420)
        let window = SyntheticClick.host(ProxyManagementTabView(store: store, active: true, online: true, list: list), size: size)
        defer {
            SyntheticClick.teardown(window)
            store.stop()
            server.stop()
        }
        #expect(await DialogParityTests.waitUntil { list.pageData.items.count == 3 && !list.loading })
        SyntheticClick.click(window, at: Self.actionPoint(row: 1, action: 1, width: size.width))
        #expect(await DialogParityTests.waitUntil { server.requests == ["POST /proxies/1/quality-check"] })

        let token = store.presentWindowModal { Text("编辑中") }
        server.answer("POST /proxies/1/quality-check", .failure(RustBridgeError("检测失败")))
        #expect(await DialogParityTests.waitUntil { list.busy.isEmpty })
        #expect(store.windowModalToken == token)
        store.dismissWindowModal(matching: token)
        #expect(await DialogParityTests.waitUntil { store.windowModalView != nil })
        store.dismissWindowModal()
        try await Task.sleep(for: .milliseconds(60))
        #expect(store.windowModalView == nil, "a result is shown once")
    }

    @Test("The login of an IP opens its dialog first, and an answer fills only the dialog that asked")
    @MainActor
    func proxyReadDialogs() async throws {
        let server = ProxyServer()
        server.install()
        let store = AppStore()
        Self.applyState(store)
        let window = SyntheticClick.host(WindowModalLayer(store: store), size: CGSize(width: 640, height: 400))
        defer {
            SyntheticClick.teardown(window)
            store.stop()
            server.stop()
        }
        let tab = ProxyManagementTabView(store: store, active: true, online: true)
        func path(_ id: Int) -> String { "GET /proxy-management/\(id)/credentials" }
        let login = Result<String, Error>.success(#"{"username":"u","password":"p"}"#)
        func waiting() -> Bool { store.windowModalView != nil && Self.spinners(window).count == 1 }

        // A repeated press opens one dialog and sends one request.
        tab.showCredentials(try Self.proxyRow(1))
        tab.showCredentials(try Self.proxyRow(1))
        #expect(store.windowModalView != nil && server.requests.isEmpty, "the dialog does not wait for the answer")
        #expect(await DialogParityTests.waitUntil { waiting() && server.requests == [path(1)] })

        // Closed and another row opened: the late answer of the first one leaves the second waiting.
        store.dismissWindowModal()
        tab.showCredentials(try Self.proxyRow(2))
        #expect(await DialogParityTests.waitUntil { server.requests == [path(1), path(2)] })
        server.answer(path(1), login)
        try await Task.sleep(for: .milliseconds(80))
        #expect(waiting())
        server.answer(path(2), login)
        #expect(await DialogParityTests.waitUntil { store.windowModalView != nil && Self.spinners(window).isEmpty })

        // Losing the connection takes the login off the screen, also while it is still being read.
        Self.applyState(store, online: false)
        #expect(await DialogParityTests.waitUntil { store.windowModalView == nil })
        Self.applyState(store)
        tab.showCredentials(try Self.proxyRow(3))
        #expect(await DialogParityTests.waitUntil { server.requests.last == path(3) })
        Self.applyState(store, online: false)
        #expect(await DialogParityTests.waitUntil { store.windowModalView == nil })
        Self.applyState(store)

        tab.showAccounts(try Self.proxyRow(3))
        let accounts = "GET /proxy-management/3/accounts"
        #expect(await DialogParityTests.waitUntil { waiting() && server.requests.last == accounts })
        server.answer(path(3), login)
        try await Task.sleep(for: .milliseconds(80))
        #expect(waiting())
        server.answer(accounts, .success(#"[{"id":7,"name":"Codex-Prod-01","platform":"openai","type":"oauth"}]"#))
        #expect(await DialogParityTests.waitUntil { store.windowModalView != nil && Self.spinners(window).isEmpty })
    }

    @Test("A dialog keeps no answer of a connection that is gone, and can ask again after a failure")
    @MainActor
    func proxyDialogReaderAnswers() async throws {
        let server = ProxyServer()
        server.install()
        let store = AppStore()
        defer {
            store.stop()
            server.stop()
        }
        Self.applyState(store)
        let path = "/proxy-management/1/credentials"
        let reader = ProxyDialogReader<ProxyCredentialsDTO>()
        func read(_ count: Int) async -> Task<Void, Never> {
            let task = Task { await reader.read(path, store: store) }
            #expect(await DialogParityTests.waitUntil { server.requests.count == count })
            return task
        }
        let failed = await read(1)
        server.answer("GET \(path)", .failure(RustBridgeError("读取失败")))
        await failed.value
        #expect(reader.errorText == "读取失败")
        let cancelled = await read(2)
        cancelled.cancel()
        server.answer("GET \(path)", .success(#"{"username":"closed","password":"p"}"#))
        await cancelled.value
        #expect(reader.value == nil && reader.errorText.isEmpty)
        let late = await read(3)
        Self.applyState(store, revision: 2)
        server.answer("GET \(path)", .success(#"{"username":"old","password":"p"}"#))
        await late.value
        #expect(reader.value == nil)
        let current = await read(4)
        server.answer("GET \(path)", .success(#"{"username":"new","password":"p"}"#))
        await current.value
        #expect(reader.value?.username == "new")
    }
}
}
