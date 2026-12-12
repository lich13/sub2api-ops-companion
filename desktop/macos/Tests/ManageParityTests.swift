import Foundation
import os
import Testing
@testable import Sub2OpsMacOS

extension Sub2OpsMacOSTestRoot {
@Suite("Account management parity", .serialized)
@MainActor
struct ManageParityTests {
    private struct ReadCounter: Sendable {
        var active = 0
        var peak = 0
        var order: [Int] = []
    }

    private static func operation(_ json: String) throws -> OperationHeader {
        try JSONDecoder().decode(OperationHeader.self, from: Data(json.utf8))
    }

    private static func preview(
        _ id: Int,
        version: String,
        eligible: Bool = true,
        passthrough: Bool = false
    ) -> AccountTemplatesSheet.TargetPreview {
        AccountTemplatesSheet.TargetPreview(
            id: id,
            eligible: eligible,
            passthrough: passthrough,
            version: version,
            config: ModelProfileReply(whitelist: [], mappings: [])
        )
    }

    private static func templates(_ version: String, _ whitelists: [String: [String]]) -> TemplatesHeader {
        TemplatesHeader(
            version: version,
            configured: true,
            templates: whitelists.mapValues { ModelProfileReply(whitelist: $0, mappings: []) },
            template_meta: Dictionary(uniqueKeysWithValues: whitelists.keys.map {
                ($0, TemplateMetaEntry(name: $0.uppercased(), builtin: false))
            }),
            template_order: whitelists.keys.sorted(),
            template_versions: nil
        )
    }

    // MARK: Templates

    @Test("Batch templates target every selected account and need one applicable preview")
    func batchTemplateTargets() {
        let a = Account(id: 11, name: "A"), b = Account(id: 12, name: "B")
        #expect(AccountTemplatesSheet.targetIds(targetAccounts: [a, b, a], selectedAccountId: 99) == [11, 12])
        #expect(AccountTemplatesSheet.targetIds(targetAccounts: nil, selectedAccountId: 12) == [12])
        #expect(AccountTemplatesSheet.targetIds(targetAccounts: nil, selectedAccountId: 0).isEmpty)

        let ids = [11, 12]
        #expect(!AccountTemplatesSheet.isReady(targetIds: ids, previews: [11: Self.preview(11, version: "v1")]))
        #expect(!AccountTemplatesSheet.isReady(targetIds: ids, previews: [
            11: Self.preview(11, version: "v1", eligible: false),
            12: Self.preview(12, version: "v2", passthrough: true),
        ]))
        #expect(AccountTemplatesSheet.isReady(targetIds: ids, previews: [
            11: Self.preview(11, version: "v1", eligible: false),
            12: Self.preview(12, version: "v2"),
        ]))
    }

    @Test("Template apply sends every target with its version and reuses the request ID only for the same content")
    func templateApplyContentAndRequestReuse() {
        let previews = [11: Self.preview(11, version: "v1"), 12: Self.preview(12, version: "v2")]
        let content = AccountTemplatesSheet.applyContent(
            templateId: "t1",
            templateVersion: "tv1",
            targetIds: [11, 12],
            previews: previews,
            clientId: "abc-def"
        )
        #expect(content.objectValue?["accounts"] == .array([
            .object(["account_id": .int(11), "expected_version": .string("v1")]),
            .object(["account_id": .int(12), "expected_version": .string("v2")]),
        ]))
        #expect(content.objectValue?["client_id"] == .string("abcdef"))
        #expect(content.objectValue?["template_version"] == .string("tv1"))

        var pending = PendingBatchRequest()
        let first = pending.requestId(for: content)
        #expect(first.count == 32)
        #expect(pending.requestId(for: content) == first)

        var moved = previews
        moved[12] = Self.preview(12, version: "v3")
        let changed = AccountTemplatesSheet.applyContent(
            templateId: "t1",
            templateVersion: "tv1",
            targetIds: [11, 12],
            previews: moved,
            clientId: "abc-def"
        )
        let second = pending.requestId(for: changed)
        #expect(second != first)
        pending.reset()
        #expect(pending.requestId(for: changed) != second)
    }

    @Test("Saving one template keeps unsaved edits of the others")
    func savingKeepsOtherDrafts() {
        let before = Self.templates("1", ["a": ["m1"], "b": ["m2"], "c": ["m3"]])
        var current = AccountTemplatesSheet.draftsOf(before)
        current["a"]?.profile = ModelProfileReply(whitelist: ["a-edit"], mappings: [])
        current["b"]?.profile = ModelProfileReply(whitelist: ["b-edit"], mappings: [])

        let after = Self.templates("2", ["a": ["a-saved"], "b": ["m2"], "c": ["c-new"]])
        let merged = AccountTemplatesSheet.mergedDrafts(current: current, previous: before, next: after, changed: "a")
        #expect(merged["a"]?.profile.whitelist == ["a-saved"])
        #expect(merged["b"]?.profile.whitelist == ["b-edit"])
        #expect(merged["c"]?.profile.whitelist == ["c-new"])

        let reread = AccountTemplatesSheet.mergedDrafts(current: current, previous: before, next: after, changed: nil)
        #expect(reread["a"]?.profile.whitelist == ["a-edit"])
    }

    @Test("Template previews are read four accounts at a time with per-account errors")
    func templatePreviewsReadInChunks() async {
        defer { RustBridge.shared.setMockHandler(nil) }
        let counter = OSAllocatedUnfairLock(initialState: ReadCounter())
        RustBridge.shared.setMockHandler { _, payload in
            guard let req = try? JSONDecoder().decode([String: JSONValue].self, from: Data(payload.utf8)),
                  let path = req["path"]?.stringValue,
                  path.hasPrefix("/account-templates?account_id="),
                  let id = Int(path.split(separator: "=").last ?? "")
            else { return "{}" }
            counter.withLock {
                $0.active += 1
                $0.peak = max($0.peak, $0.active)
                $0.order.append(id)
            }
            try? await Task.sleep(for: .milliseconds(30))
            counter.withLock { $0.active -= 1 }
            if id == 3 { throw RustBridgeError("账号不存在") }
            if id == 4 { return #"{"account":null}"# }
            return #"{"account":{"id":\#(id),"eligible":true,"passthrough":false,"version":"v\#(id)","config":{"whitelist":[],"mappings":[]}}}"#
        }

        let result = await AccountTemplatesSheet.readTargetPreviews([1, 2, 3, 4, 5, 6])
        let seen = counter.withLock { $0 }
        #expect(seen.peak <= 4)
        #expect(Set(seen.order.prefix(4)) == [1, 2, 3, 4])
        #expect(Set(result.previews.keys) == [1, 2, 5, 6])
        #expect(result.previews[5]?.version == "v5")
        #expect(result.errors == [3: "账号不存在", 4: "账号配置读取失败"])
    }

    @Test("A finished template apply closes the dialog only when nothing is unsaved")
    func templateApplyKeepsUnsavedWork() throws {
        func batch(_ status: String) throws -> OperationBatch {
            OperationBatch(batch_id: "b1", pending: status == "completed" ? 0 : 1, items: [
                try Self.operation(#"{"id":"j1","account_id":1,"action":"model_template","status":"\#(status)","requested":{}}"#),
            ])
        }
        let done = try batch("completed")
        #expect(AccountTemplatesSheet.closesAfterApply(done, busy: false, hasUnsavedChanges: false))
        #expect(!AccountTemplatesSheet.closesAfterApply(done, busy: false, hasUnsavedChanges: true))
        #expect(!AccountTemplatesSheet.closesAfterApply(done, busy: true, hasUnsavedChanges: false))
        #expect(!AccountTemplatesSheet.closesAfterApply(try batch("running"), busy: false, hasUnsavedChanges: false))
        #expect(!AccountTemplatesSheet.closesAfterApply(
            OperationBatch(batch_id: "b1", pending: 0, items: []), busy: false, hasUnsavedChanges: false
        ))
    }

    @Test("A cancelled batch follow stops when the long poll returns")
    func cancelledBatchFollowStops() async throws {
        let store = AppStore()
        defer {
            store.stop()
            RustBridge.shared.setMockHandler(nil)
        }
        store.applyViewState(
            ViewState(
                connection_revision: 1,
                snapshot_revision: 10,
                connected: true,
                online: true,
                snapshot: Snapshot(observed_at: "2026-11-30T00:00:00Z", accounts: []),
                preferences: Preferences(base_url: "https://fast.example.invalid/sub2ops"),
                key_quota_fast_read: true,
                operation_long_poll: true
            )
        )
        #expect(store.operations.operationLongPoll)
        let polls = OSAllocatedUnfairLock(initialState: 0)
        RustBridge.shared.setMockHandler { _, payload in
            guard let req = try? JSONDecoder().decode([String: JSONValue].self, from: Data(payload.utf8)),
                  let path = req["path"]?.stringValue,
                  path.hasPrefix("/account-operations?batch_id=b1")
            else { return "{}" }
            polls.withLock { $0 += 1 }
            try? await Task.sleep(for: .milliseconds(500))
            return #"{"pending":0,"items":[{"id":"j1","account_id":1,"action":"model_template","status":"completed","requested":{}}]}"#
        }
        let running = OperationBatch(batch_id: "b1", pending: 1, items: [
            try Self.operation(#"{"id":"j1","account_id":1,"action":"model_template","status":"running","requested":{}}"#),
        ])
        let updates = OSAllocatedUnfairLock<[String]>(initialState: [])
        let follow = Task { @MainActor in
            try await store.operations.followBatch(initial: running) { batch in
                updates.withLock { $0.append(batch.items.first?.status ?? "") }
            }
        }
        let deadline = ContinuousClock.now + .seconds(2)
        while polls.withLock({ $0 }) == 0 && ContinuousClock.now < deadline {
            try await Task.sleep(for: .milliseconds(5))
        }
        follow.cancel()
        let result = await follow.result
        #expect(throws: CancellationError.self) { try result.get() }
        #expect(polls.withLock { $0 } == 1)
        #expect(updates.withLock { $0 } == ["running"])
    }

    @Test("A late close from a replaced dialog leaves the new dialog open")
    func lateCloseKeepsNewDialog() {
        let store = AppStore()
        defer { store.stop() }
        let other = Account(id: 5, name: "Other")
        store.accountModal = .modelTest(other)
        MainShellView.closeAccountModal(.templates(nil), in: store)
        #expect(store.accountModal == .modelTest(other))
        MainShellView.closeAccountModal(.modelTest(other), in: store)
        #expect(store.accountModal == nil)
    }

    // MARK: Live account snapshot

    @Test("Single-account dialogs open on the live account while batch dialogs keep their snapshot")
    func modalUsesLiveAccount() {
        let stale = Account(id: 7, name: "Old", version: "v1")
        let live = Account(id: 7, name: "New", version: "v2")
        let byId = [7: live]
        #expect(AccountModalDestination.accountSettings(stale, .proxy).refreshed(from: byId) == .accountSettings(live, .proxy))
        #expect(AccountModalDestination.templates(stale).refreshed(from: byId) == .templates(live))
        #expect(AccountModalDestination.reauthorize(stale).refreshed(from: byId) == .reauthorize(live))
        #expect(AccountModalDestination.reauthorize(stale).refreshed(from: [:]) == .reauthorize(stale))
        #expect(AccountModalDestination.deleteAccounts([stale]).refreshed(from: byId) == .deleteAccounts([stale]))
    }

    // MARK: Proxies

    @Test("Inactive proxies cannot be chosen and a missing current proxy is called out")
    func proxyChoices() {
        let active = ProxyChoiceReply(id: 1, name: "A", protocol: "http", status: "active")
        let down = ProxyChoiceReply(id: 2, name: "B", protocol: "socks5", status: "inactive")
        #expect(ProxyOptionsPickerView.isSelectable(active))
        #expect(!ProxyOptionsPickerView.isSelectable(down))
        #expect(
            ProxyOptionsPickerView.missingCurrentNotice(selectedProxyId: 9, hasSelection: true, proxies: [active])
                == "当前代理 #9 · 不在可用列表中"
        )
        #expect(ProxyOptionsPickerView.missingCurrentNotice(selectedProxyId: 1, hasSelection: true, proxies: [active]) == nil)
        #expect(ProxyOptionsPickerView.missingCurrentNotice(selectedProxyId: nil, hasSelection: true, proxies: [active]) == nil)
        #expect(ProxyOptionsPickerView.missingCurrentNotice(selectedProxyId: 9, hasSelection: false, proxies: []) == nil)

        #expect(ProxyBatchSheet.targetValid(chosen: true, proxyId: nil, proxies: []))
        #expect(ProxyBatchSheet.targetValid(chosen: true, proxyId: 1, proxies: [active, down]))
        #expect(!ProxyBatchSheet.targetValid(chosen: true, proxyId: 2, proxies: [active, down]))
        #expect(!ProxyBatchSheet.targetValid(chosen: true, proxyId: 3, proxies: [active, down]))
        #expect(!ProxyBatchSheet.targetValid(chosen: false, proxyId: 1, proxies: [active]))
    }

    @Test("Proxy diagnostics show the exit location, the message and every quality target")
    func proxyDiagnostics() {
        let ok = ProxyTestReply(
            success: true,
            message: "握手正常",
            latency_ms: 123.4,
            ip_address: "192.0.2.10",
            city: "Shibuya",
            region: "Tokyo",
            country: "Japan",
            country_code: "JP"
        )
        #expect(ProxyOptionsPickerView.connectionLines(ok) == [
            "连接成功 · 123 ms",
            "192.0.2.10 · Japan · Tokyo · Shibuya",
            "握手正常",
        ])
        let failed = ProxyTestReply(
            success: false, message: "", latency_ms: nil, ip_address: "", city: "", region: "", country: "", country_code: ""
        )
        #expect(ProxyOptionsPickerView.connectionLines(failed) == ["连接失败"])
        #expect(
            ProxyOptionsPickerView.qualityItemLine(
                ProxyQualityCheck(target: "openai", status: "fail", message: "403", latency_ms: nil, http_status: 403)
            ) == "openai · 失败 · — · 403"
        )
        #expect(
            ProxyOptionsPickerView.qualityItemLine(
                ProxyQualityCheck(target: "claude", status: "pass", message: "", latency_ms: 88.6, http_status: 200)
            ) == "claude · 通过 · 89 ms"
        )
    }

    @Test("Batch proxy sends every account whose settings were read")
    func batchProxyContent() {
        let accounts = [Account(id: 1, name: "A"), Account(id: 2, name: "B"), Account(id: 3, name: "C")]
        let content = ProxyBatchSheet.submitContent(
            proxyId: 5,
            accounts: accounts,
            expectedVersions: [1: "p1", 2: "p2"],
            clientId: "client-1"
        )
        #expect(content.objectValue?["accounts"] == .array([
            .object(["account_id": .int(1), "expected_version": .string("p1")]),
            .object(["account_id": .int(2), "expected_version": .string("p2")]),
        ]))
        #expect(content.objectValue?["payload"] == .object(["proxy_id": .int(5)]))
        let cleared = ProxyBatchSheet.submitContent(proxyId: nil, accounts: accounts, expectedVersions: [1: "p1"], clientId: "c")
        #expect(cleared.objectValue?["payload"] == .object(["proxy_id": .null]))
    }

    // MARK: Delete

    @Test("Delete progress counts only confirmed deletions and reports removed child accounts")
    func deleteProgress() throws {
        let targets = (1...5).map { Account(id: $0, name: "A\($0)") }
        let child = Account(id: 10, name: "Child", parent_account_id: 1)
        let children = DeleteAccountsSheet.childrenByParent(of: targets, in: targets + [child])
        #expect(children == [1: [10]])

        let batch = OperationBatch(batch_id: "b1", pending: 3, items: [
            try Self.operation(#"{"id":"j1","account_id":1,"action":"delete","status":"completed","requested":{},"child_account_ids":[11],"result":{"deleted":true}}"#),
            try Self.operation(#"{"id":"j2","account_id":2,"action":"delete","status":"completed","requested":{},"result":{"verified":true}}"#),
            try Self.operation(#"{"id":"j3","account_id":3,"action":"delete","status":"queued","requested":{}}"#),
            try Self.operation(#"{"id":"j4","account_id":4,"action":"delete","status":"checking","requested":{}}"#),
            try Self.operation(#"{"id":"j5","account_id":5,"action":"delete","status":"running","requested":{},"reason":"等待上游响应"}"#),
        ])
        typealias Row = DeleteAccountsSheet.ProgressRow
        let progress = DeleteAccountsSheet.progress(accounts: targets, batch: batch, childrenByParent: children)
        #expect(progress.deleted == [1, 10, 11])
        #expect(progress.rows[1] == Row(status: .deleted, message: "已删除"))
        #expect(progress.rows[2]?.status == Row.Status.failed)
        #expect(progress.rows[3] == Row(status: .waiting, message: "已排队"))
        #expect(progress.rows[4] == Row(status: .running, message: "正在核对"))
        #expect(progress.rows[5] == Row(status: .running, message: "等待上游响应"))
    }

    // MARK: Single-account actions

    @Test("Degradation mark submits once per click burst and an unverified save is unconfirmed")
    func degradationMarkSubmitsOnce() async throws {
        let store = AppStore()
        defer {
            store.stop()
            RustBridge.shared.setMockHandler(nil)
        }
        let account = Account(
            id: 302,
            name: "Claude-OAuth",
            platform: "anthropic",
            type: "oauth",
            version: "v1",
            degradation_mark: DegradationMarkRecord(marked: false, marked_at: nil, version: "dm1", error: nil)
        )
        store.applyViewState(
            ViewState(
                connection_revision: 1,
                snapshot_revision: 10,
                connected: true,
                online: true,
                snapshot: Snapshot(observed_at: "2026-11-30T00:00:00Z", accounts: [account]),
                preferences: Preferences(base_url: "https://fast.example.invalid/sub2ops"),
                key_quota_fast_read: true,
                operation_long_poll: true
            )
        )
        let posts = OSAllocatedUnfairLock(initialState: 0)
        RustBridge.shared.setMockHandler { cmd, payload in
            if cmd == "refresh" { return "null" }
            guard let req = try? JSONDecoder().decode([String: JSONValue].self, from: Data(payload.utf8)),
                  let path = req["path"]?.stringValue
            else { return "{}" }
            if req["method"]?.stringValue == "POST", path.hasSuffix("/operations") {
                posts.withLock { $0 += 1 }
                try? await Task.sleep(for: .milliseconds(50))
                return #"{"id":"op-dm","account_id":302,"action":"degradation_mark","status":"completed","requested":{},"result":{"marked":true}}"#
            }
            return "{}"
        }

        async let first: Void = DegradationMarkActions.toggle(account: account, store: store)
        async let second: Void = DegradationMarkActions.toggle(account: account, store: store)
        _ = await (first, second)
        #expect(posts.withLock { $0 } == 1)
        #expect(store.toast == "降智标记保存未确认")
    }

    @Test("Reauthorization shows fixed wording and falls back to the URL state")
    func reauthorizeWording() {
        let url = "https://auth.example.invalid/authorize?client_id=x&state=abc123"
        #expect(ReauthorizeAccountSheet.authorizationState("", authURL: url) == "abc123")
        #expect(ReauthorizeAccountSheet.authorizationState(nil, authURL: url) == "abc123")
        #expect(ReauthorizeAccountSheet.authorizationState("srv", authURL: url) == "srv")
        #expect(ReauthorizeAccountSheet.authorizationState("", authURL: "https://auth.example.invalid/authorize") == nil)

        #expect(ReauthorizeAccountSheet.submitErrorMessage("missing_token", applying: false) == "授权码交换失败，请重新生成链接后授权")
        #expect(
            ReauthorizeAccountSheet.submitErrorMessage("授权保存被拒绝，请重新生成链接后授权（409）", applying: true)
                == "授权保存被拒绝，请重新生成链接后授权"
        )
        #expect(
            ReauthorizeAccountSheet.submitErrorMessage("unconfirmed", applying: true)
                == "授权保存结果未确认，请刷新账号核对；未重放请求"
        )
    }

    @Test("Account settings progress follows the job status wording")
    func settingsProgressWording() throws {
        func job(_ status: String, reason: String? = nil) throws -> OperationHeader {
            let reasonField = reason.map { #","reason":"\#($0)""# } ?? ""
            return try Self.operation(
                #"{"id":"j","account_id":1,"action":"proxy","status":"\#(status)","requested":{}\#(reasonField)}"#
            )
        }
        #expect(AccountSettingsSheet.operationLabel(try job("queued")) == "已排队，等待执行")
        #expect(AccountSettingsSheet.operationLabel(try job("queued", reason: "等待账号空闲")) == "等待账号空闲")
        #expect(AccountSettingsSheet.operationLabel(try job("checking")) == "正在核对实际值")
        #expect(AccountSettingsSheet.operationLabel(try job("needs_confirmation")) == "相关字段已变化，请在待办中核对")
        #expect(AccountSettingsSheet.syncLabel(try job("queued", reason: "等待账号空闲")) == "同步已排队")
        #expect(AccountSettingsSheet.syncLabel(try job("running")) == "正在同步上游模型")
        #expect(AccountSettingsSheet.syncLabel(try job("completed")) == "已确认生效")
    }

    // MARK: Account creation

    @Test("Account creation keeps invalid numbers for validation, resets the type per platform, caps names and refreshes mappings")
    func creationFormParity() throws {
        #expect(AccountCreationFormDraft.parseNumberInput(" 1,000 ") == .string("1,000"))
        #expect(AccountCreationFormDraft.parseNumberInput("１２") == .string("１２"))
        #expect(AccountCreationFormDraft.parseNumberInput("5 USD") == .string("5 USD"))
        #expect(AccountCreationFormDraft.parseNumberInput("12") == .int(12))
        #expect(AccountCreationFormDraft.parseNumberInput("1.5") == .double(1.5))
        #expect(AccountCreationFormDraft.parseNumberInput("  ") == .null)

        var draft = AccountCreationFormDraft()
        draft.applyPlatformDefaults(for: "openai", authType: "apikey")
        draft.name = "Relay"
        #expect(draft.validate(requireCredentials: false) == "")
        let numberField = try #require(draft.visibleFields.first { $0.kind == "number" })
        draft.setValue(numberField.path, AccountCreationFormDraft.parseNumberInput("1,000"))
        #expect(draft.validate(requireCredentials: false) == "\(numberField.label)超出有效范围")

        draft.selectPlatform("anthropic")
        #expect(draft.type == "oauth")

        draft.name = String(repeating: "名", count: 101)
        #expect(draft.validateStepOne() == "账号名称最多 100 个字符")
        draft.name = String(repeating: "名", count: 100)
        #expect(draft.validateStepOne() != "账号名称最多 100 个字符")

        draft.mappings = [KeyValuePairDraft(key: "gpt-a", value: "gpt-old"), KeyValuePairDraft(key: "keep", value: "x")]
        draft.addPreviewModels(["gpt-a", "gpt-b"])
        #expect(draft.mappings.map { "\($0.key)=\($0.value)" } == ["gpt-a=gpt-a", "keep=x", "gpt-b=gpt-b"])
    }
}
}
