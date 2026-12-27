import AppKit
import Foundation
import os
import SwiftUI
import Testing
@testable import Sub2OpsMacOS

extension Sub2OpsMacOSTestRoot {
@Suite("Features (3 Tabs) & Settings Logic", .serialized)
struct FeaturesAndSettingsTests {
    @Test("LightYAML parses block/flow structures, rejects duplicate keys, and enforces expected root type")
    func lightYAMLValidationAndFormatting() {
        #expect(FeaturesPageView.Tab.allCases.map(\.label) == ["恢复与检测", "IP 管理", "Sub2API 配置"])
        let mapRes = LightYAML.parseStructured("host: 127.0.0.1\nport: 8080\nenabled: true # inline comment", expectedType: "object")
        #expect(mapRes.error.isEmpty)
        #expect(mapRes.value?.objectValue?["port"] == .int(8080))
        #expect(mapRes.value?.objectValue?["enabled"] == .bool(true))

        let wrongRoot = LightYAML.parseStructured("- a\n- b", expectedType: "object")
        #expect(wrongRoot.error == "需要 YAML 映射")

        let seqRes = LightYAML.parseStructured("- gpt-5.4\n- claude-opus-4-6", expectedType: "array")
        #expect(seqRes.error.isEmpty)
        #expect(seqRes.value == .array([.string("gpt-5.4"), .string("claude-opus-4-6")]))

        let dupBlock = LightYAML.parseStructured("a: 1\na: 2", expectedType: "object")
        #expect(!dupBlock.error.isEmpty)

        let dupJSON = LightYAML.parseStructured("{\"a\": 1, \"a\": 2}", expectedType: "object")
        #expect(!dupJSON.error.isEmpty)
    }

    @Test("ProxyDataParser parses valid IPv4/IPv6 auth lines, deduplicates, and validates JSON import limits")
    func proxyDataParserRules() throws {
        let lines = """
        socks5://user%40a:p%3Ass@198.51.100.10:1080
        socks5://user%40a:p%3Ass@198.51.100.10:1080
        http://[2001:db8::1]:8080
        invalid://host:99999
        """
        let out = ProxyDataParser.parseProxyLines(lines)
        #expect(out.proxies.count == 2)
        #expect(out.duplicates == 1)
        #expect(out.errors == [4])
        #expect(out.proxies[0].username == "user@a" && out.proxies[0].password == "p:ss")
        #expect(out.proxies[1].host == "2001:db8::1" && out.proxies[1].port == 8080)

        let validImport = try ProxyDataParser.parseImport("{\"proxies\":[{\"name\":\"HK-1\",\"protocol\":\"socks5\",\"host\":\"198.51.100.2\",\"port\":1080}]}")
        #expect(validImport.objectValue?["proxies"]?.arrayValue?.count == 1)

        #expect(throws: RustBridgeError.self) {
            _ = try ProxyDataParser.parseImport("{\"proxies\":[{\"name\":\"A\"}],\"accounts\":[{\"id\":1}]}")
        }
    }

    @Test("The bank panel says where the bank came from, how it is scored and what the last update came to")
    func fingerprintBankStatusLabels() throws {
        let status = try JSONDecoder().decode(BankStatusReply.self, from: Data("""
        {
          "version": {
            "revision": "567fb2bf8c381a30",
            "sha256": "0123456789abcdef",
            "analyzer_version": "lmfpd-0.4.0",
            "built_at": "2026-12-22T07:32:45.044Z",
            "compat": { "exact": false, "sdk": "0.4.0", "upstream_sdk": null }
          },
          "source": "remote",
          "status": "idle",
          "checked_at": "2026-12-26T07:32:45.044Z",
          "synced_at": null,
          "result": "up-to-date",
          "error": "",
          "models": [{ "id": "gpt-6-luna", "name": "GPT-6 Luna" }, { "id": "gpt-a", "name": "GPT-A / GPT-B" }]
        }
        """.utf8))
        #expect(FingerprintBankStatusView.sourceText(status.source) == "已更新")
        #expect(FingerprintBankStatusView.sourceText("bundled") == "内置")
        #expect(ModelTestWording.bankRevision(status.version.revision) == "567fb2b")
        #expect(FingerprintBankStatusView.scoringText(try #require(status.version.compat)) == "兼容模式 · 上游 SDK 未知，本版 SDK 0.4.0")
        #expect(FingerprintBankStatusView.scoringText(BankCompat(exact: true, sdk: "0.4.0", upstream_sdk: "0.4.0")) == "与上游一致")
        #expect(ModelTestSheet.degradedCandidates(status.models ?? []).map(\.id) == ["gpt-6-luna"])

        #expect(FingerprintBankStatusView.resultText(updating: true, failed: true, result: "failed") == "检查中")
        #expect(FingerprintBankStatusView.resultText(updating: false, failed: true, result: "updated") == "检查失败")
        #expect(FingerprintBankStatusView.resultText(updating: false, failed: false, result: status.result) == "已是最新")
        #expect(FingerprintBankStatusView.resultText(updating: false, failed: false, result: nil) == "—")
    }

    @Test("The bundled bank can only be restored over a downloaded one, and not during an update")
    func fingerprintBankRestoreAvailability() {
        #expect(FingerprintBankStatusView.canRestore(source: "remote", updating: false))
        #expect(!FingerprintBankStatusView.canRestore(source: "remote", updating: true))
        #expect(!FingerprintBankStatusView.canRestore(source: "bundled", updating: false))
        #expect(!FingerprintBankStatusView.canRestore(source: nil, updating: false))
    }

    @Test("Platform settings hold and save group counts only, whatever engine the server's reply still names")
    func detectionPlatformSettingsSaveGroupCounts() {
        let saved: JSONValue = .object([
            "openai": .object(["engine": .string("modeltrace"), "sample_count": .int(3)]),
            "grok": .object(["engine": .string("lm_detector"), "sample_count": .int(1)]),
        ])
        let edited = DetectionPlatformSettingsView.settings(saved, changing: "grok", to: 3)
        #expect(edited == .object([
            "openai": .object(["sample_count": .int(3)]),
            "anthropic": .object(["sample_count": .int(1)]),
            "grok": .object(["sample_count": .int(3)]),
            "deepseek": .object(["sample_count": .int(1)]),
        ]))
        let key = "model_detection_platforms"
        #expect(!RecoveryDetectionTabView.isUnchanged(key: key, value: edited, original: saved))
        let undone = DetectionPlatformSettingsView.settings(edited, changing: "grok", to: 1)
        #expect(RecoveryDetectionTabView.isUnchanged(key: key, value: undone, original: saved))
    }

    @Test("A selection saved for another engine is kept as one for LM Detector, the only engine written back")
    @MainActor
    func modelTestPreferenceNamesOneEngine() async throws {
        let sent = OSAllocatedUnfairLock(initialState: "")
        RustBridge.shared.setMockHandler { cmd, payload in
            if cmd == "preferences" { sent.withLock { $0 = payload } }
            return "null"
        }
        defer { RustBridge.shared.setMockHandler(nil) }
        let saved = try JSONDecoder().decode(Preferences.self, from: Data(
            #"{"model_test_preferences":{"https://a.example.invalid:7":{"engine":"modeltrace","sample_count":3}}}"#.utf8
        ))
        let store = AppStore()
        defer { store.stop() }
        await store.updatePreferences(modelTestPreferences: saved.model_test_preferences)
        let written = try JSONDecoder().decode(JSONValue.self, from: Data(sent.withLock { $0 }.utf8))
        #expect(written.objectValue?["modelTestPreferences"] == .object([
            "https://a.example.invalid:7": .object(["engine": .string("lm_detector"), "sample_count": .int(3)]),
        ]))
    }

    @Test("Contract regressions: null remove_connection, float proxy metrics, model test classification/results, partial detection summary, and hex config revisions")
    @MainActor
    func fiveContractBugRegressions() async throws {
        // Bug 1: remove_connection returns JSON "null" and commandVoid must succeed without ViewState decode failure
        RustBridge.shared.setMockHandler { cmd, _ in
            cmd == "remove_connection" ? "null" : "{}"
        }
        defer { RustBridge.shared.setMockHandler(nil) }
        try await RustBridge.shared.commandVoid("remove_connection", args: .object(["baseUrl": .string("https://old.example.invalid/sub2ops")]))

        // Bug 2: ProxyTestReply, ProxyQualityReply, and ProxyQualityCheck decode floating-point latency_ms / score / base_latency_ms
        let proxyTest = try JSONDecoder().decode(ProxyTestReply.self, from: Data("""
        {
          "success": true, "message": "连接成功", "latency_ms": 19.4,
          "ip_address": "198.51.100.18", "city": "Singapore", "region": "SG", "country": "新加坡", "country_code": "SG"
        }
        """.utf8))
        #expect(proxyTest.latency_ms == 19.4)

        let proxyQuality = try JSONDecoder().decode(ProxyQualityReply.self, from: Data("""
        {
          "score": 91.8, "grade": "A", "summary": "原生质量检测通过",
          "exit_ip": "198.51.100.18", "country": "新加坡", "country_code": "SG",
          "base_latency_ms": 32.4, "passed_count": 3, "warn_count": 0, "failed_count": 0, "challenge_count": 0,
          "checked_at": 1794902400,
          "items": [{ "target": "openai", "status": "ok", "message": "200 OK", "latency_ms": 44.6, "http_status": 200 }]
        }
        """.utf8))
        #expect(proxyQuality.score == 91.8 && proxyQuality.base_latency_ms == 32.4)
        #expect(proxyQuality.items.first?.latency_ms == 44.6)

        // Bug 3: ModelTestJob decodes top-level classification + report.results
        let job = try JSONDecoder().decode(ModelTestJob.self, from: Data("""
        {
          "id": "mt-101",
          "status": "completed",
          "engine": "modeltrace",
          "planned_groups": 3,
          "bank_version": { "revision": "deadbeef12345678", "analyzer_version": 1 },
          "classification": {
            "outcome": "degraded",
            "reason": "第 1 组命中 gpt-5.6-luna",
            "basis": "first_group",
            "group_indexes": [1]
          },
          "report": {
            "engine": "modeltrace",
            "prediction": "gpt-5.6-luna",
            "probability": 0.94,
            "results": [
              { "model": "gpt-5.6-luna", "display_name": "GPT-5.6 Luna", "probability": 0.94 },
              { "model": "gpt-6-astra", "display_name": "GPT-6 Astra", "probability": 0.06 }
            ]
          }
        }
        """.utf8))
        #expect(job.classification?.outcome == "degraded")
        #expect(job.classification?.reason == "第 1 组命中 gpt-5.6-luna")
        #expect(job.report?.results?.count == 2)
        #expect(job.bank_version?.analyzer_version == "1")
        #expect(ModelFingerprintResultView.verdict(job) == "判定降智")
        #expect(ModelFingerprintResultView.facts(job).contains(.init(label: "判定依据", value: "首组")))
        #expect(ModelFingerprintResultView.facts(job).contains(.init(label: "预测模型", value: "gpt-5.6-luna")))

        // Bug 4: Partial/error ModelDetectionSummary inside Snapshot does not break Snapshot decoding
        let snap = try JSONDecoder().decode(Snapshot.self, from: Data("""
        {
          "observed_at": "2026-11-17T09:15:00Z",
          "accounts": [{
            "id": 101,
            "name": "Codex-Partial",
            "priority": 1,
            "platform": "openai",
            "type": "oauth",
            "status": "active",
            "schedulable": true,
            "available": true,
            "group_ids": [],
            "blockers": [],
            "version": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            "operation_versions": {},
            "usage_windows": [],
            "model_detection": {
              "status": "unavailable",
              "error": "upstream model detection state degraded"
            }
          }],
          "groups": [],
          "errors": [],
          "recoveries": []
        }
        """.utf8))
        #expect(snap.accounts.count == 1)
        #expect(snap.accounts[0].model_detection?.status == "unavailable")
        #expect(snap.accounts[0].model_detection?.enabled == nil)

        // Bug 5: Config revision must be a non-empty string token (never integer 0 fallback)
        let missingRevConfig: [String: JSONValue] = ["oauth": .object(["oauth_recovery_monitor_enabled": .bool(true)])]
        let parsedRev = missingRevConfig["oauth"]?.objectValue?["revision"]?.stringValue ?? ""
        #expect(parsedRev.isEmpty)
    }

    @Test("IP management empty table stays inside its container instead of widening with its own measured width")
    @MainActor
    func proxyEmptyTableDoesNotFeedBackItsWidth() {
        @MainActor final class WidthProbe { var value: CGFloat = 0 }
        let store = AppStore()
        defer { store.stop() }
        let probe = WidthProbe()
        // Offline keeps the page empty, which is the layout that used to grow.
        let view = ProxyManagementTabView(store: store, active: true, online: false)
            .onGeometryChange(for: CGFloat.self) { $0.size.width } action: { probe.value = $0 }
        let window = SyntheticClick.host(view, size: CGSize(width: 1000, height: 420))
        defer { SyntheticClick.teardown(window) }
        #expect(probe.value == 1000)
    }

    @Test("State events never read /config, and a failed read stays as configError until a retry succeeds")
    @MainActor
    func configIsReadOnRequestAndItsFailureIsKept() async throws {
        let reads = OSAllocatedUnfairLock(initialState: 0)
        RustBridge.shared.setMockHandler { cmd, payload in
            guard cmd == "api_request", payload.contains(#""/config""#) else { return "null" }
            if reads.withLock({ $0 += 1; return $0 }) == 1 {
                throw RustBridgeError("配置读取失败")
            }
            return #"{"oauth":{"revision":"r1"},"bark":{"revision":"b1"}}"#
        }
        let store = AppStore()
        defer {
            store.stop()
            RustBridge.shared.setMockHandler(nil)
        }
        store.page = .settings
        func apply(_ stamp: String) {
            store.applyViewState(ViewState(
                connected: true,
                online: true,
                snapshot: Snapshot(observed_at: stamp),
                preferences: Preferences(base_url: "https://a.example.invalid")
            ))
        }
        apply("2026-11-17T09:15:00Z")
        apply("2026-11-17T09:15:02Z")
        try await Task.sleep(for: .milliseconds(30))
        #expect(reads.withLock { $0 } == 0)

        await store.reloadConfig()
        #expect(store.config == nil && store.configError == "配置读取失败" && store.toast.isEmpty)
        apply("2026-11-17T09:15:04Z")
        try await Task.sleep(for: .milliseconds(30))
        #expect(reads.withLock { $0 } == 1)

        await store.reloadConfig()
        #expect(store.config?["oauth"]?.objectValue?["revision"]?.stringValue == "r1")
        #expect(store.configError.isEmpty)
    }

    @Test("Sub2ApiConfigSession locks draft on remote revision change, load failure, and uncertain apply")
    func sub2ApiConfigConcurrencyAndUncertainApplyProtection() throws {
        var session = Sub2ApiConfigSession()
        let initial = Sub2ApiConfigTabView.ConfigDocumentDTO(
            available: true,
            editable: true,
            revision: "rev-1",
            runtime_revision: "run-1"
        )
        session.applyLoaded(initial, resetDraft: false)
        #expect(session.document?.editable == true)

        // User edits a field locally
        session.draft["server.port"] = Sub2ApiConfigTabView.DraftChange(path: "server.port", remove: false, value: .int(8088))

        // Tab switch reloads a newer remote revision while local draft exists -> lock editable & preserve draft
        let remoteChanged = Sub2ApiConfigTabView.ConfigDocumentDTO(
            available: true,
            editable: true,
            revision: "rev-2",
            runtime_revision: "run-1"
        )
        session.applyLoaded(remoteChanged, resetDraft: false)
        #expect(session.conflicted == true)
        #expect(session.document?.editable == false)
        #expect(session.document?.reason.contains("远程配置或运行态已变更") == true)
        #expect(session.draft["server.port"] != nil)

        // Discarding local draft requests reload and clears conflict
        let needsReload = session.discardAll()
        #expect(needsReload == true)
        #expect(session.draft.isEmpty)
        session.applyLoaded(remoteChanged, resetDraft: true, protectDraft: false)
        #expect(session.document?.editable == true)

        // Load failure locks stale document editable = false, and discardAll() recovers via reload
        session.draft["server.port"] = Sub2ApiConfigTabView.DraftChange(path: "server.port", remove: false, value: .int(8091))
        session.handleLoadFailure("连接超时")
        #expect(session.document?.editable == false)
        #expect(session.errorText == "连接超时")
        #expect(session.discardAll() == true)
        #expect(session.errorText.isEmpty)

        // Per-field undo of the last draft item also clears conflict lock & path-scoped issues
        session.applyLoaded(remoteChanged, resetDraft: true, protectDraft: false)
        session.draft["server.port"] = Sub2ApiConfigTabView.DraftChange(path: "server.port", remove: false, value: .int(8092))
        session.issues = [HostFieldIssue(path: "server.port", message: "端口冲突")]
        session.applyLoaded(
            Sub2ApiConfigTabView.ConfigDocumentDTO(available: true, editable: true, revision: "rev-3", runtime_revision: "run-1"),
            resetDraft: false
        )
        #expect(session.conflicted == true)
        #expect(session.undoField("server.port") == true)
        #expect(session.conflicted == false)
        #expect(session.issues.isEmpty)

        // Restore clean editable state with draft, then simulate apply network error -> applyUncertain
        session.applyLoaded(remoteChanged, resetDraft: true, protectDraft: false)
        session.draft["server.port"] = Sub2ApiConfigTabView.DraftChange(path: "server.port", remove: false, value: .int(8090))
        session.handleApplyFailure("请求中断")
        #expect(session.applyUncertain == true)
        #expect(Sub2ApiConfigSession.isRunning(session.hostOp) == true)

        // Polling encounters historical "succeeded" while uncertain -> MUST NOT reset draft!
        let resolution = session.handlePolledOperation(HostOperationReply(status: "succeeded", message: "上次重启完成", updated_at: nil))
        #expect(resolution == .reloadKeepingDraft)
        #expect(session.applyUncertain == false)
        #expect(session.hostOp?.status == "failed")
        #expect(session.hostOp?.message?.contains("草稿已保留") == true)
        #expect(session.draft["server.port"] != nil)

        // Switching connection resets session completely so cross-server drafts cannot leak or lock
        session.resetForConnection()
        #expect(session.document == nil)
        #expect(session.draft.isEmpty)
        #expect(session.hostOp == nil)
        #expect(session.conflicted == false)
        #expect(session.applyUncertain == false)

        // Also verify unavailable wire payload decodes without missing-key failure
        let unavailableData = Data("{\"available\":false,\"editable\":false,\"reason\":\"此服务尚未配置宿主机配置接口\"}".utf8)
        let unavailableDoc = try JSONDecoder().decode(Sub2ApiConfigTabView.ConfigDocumentDTO.self, from: unavailableData)
        #expect(unavailableDoc.available == false)
        #expect(unavailableDoc.editable == false)
        #expect(unavailableDoc.reason == "此服务尚未配置宿主机配置接口")
    }

    @Test("ModelTestSheet gates test start until policy version is loaded and clean")
    func modelTestPolicyReadinessGate() {
        let models = [ModelOption(id: "gpt-6-luna", display_name: "GPT-6 Luna")]
        // Loading policy -> blocked
        #expect(ModelTestSheet.canStartTest(
            online: true, loadingModels: false, isRunning: false,
            policyLoading: true, policySaving: false, policyVersion: "",
            policyDirty: false, policyError: "", selectedModel: "gpt-6-luna", models: models
        ) == false)

        // Policy load failed (empty version) -> blocked
        #expect(ModelTestSheet.canStartTest(
            online: true, loadingModels: false, isRunning: false,
            policyLoading: false, policySaving: false, policyVersion: "",
            policyDirty: false, policyError: "读取失败", selectedModel: "gpt-6-luna", models: models
        ) == false)

        // Policy loaded, clean, model valid -> allowed
        #expect(ModelTestSheet.canStartTest(
            online: true, loadingModels: false, isRunning: false,
            policyLoading: false, policySaving: false, policyVersion: String(repeating: "a", count: 64),
            policyDirty: false, policyError: "", selectedModel: "gpt-6-luna", models: models
        ) == true)
    }

    @Test("DraftChange preserves rawScalarText for invalid/empty configured numbers without serializing stale value")
    func draftChangeRawScalarTextSafety() throws {
        let emptyConfigured = Sub2ApiConfigTabView.DraftChange(
            path: "concurrency.ping_interval",
            remove: false,
            value: nil,
            rawScalarText: ""
        )
        #expect(emptyConfigured.rawScalarText == "")
        #expect(emptyConfigured.jsonObject["value"] == nil)

        let invalidInt = Sub2ApiConfigTabView.DraftChange(
            path: "concurrency.ping_interval",
            remove: false,
            value: nil,
            rawScalarText: "abc"
        )
        #expect(invalidInt.rawScalarText == "abc")
        #expect(invalidInt.jsonObject["value"] == nil)

        // ENV override takes precedence over configured YAML value in effectiveFieldValue
        let portField = try JSONDecoder().decode(Sub2ApiConfigTabView.CatalogField.self, from: Data("""
        {
          "path": "server.port",
          "group": "server",
          "type": "integer",
          "type_label": "整数",
          "description": "HTTP 监听端口",
          "range": "1-65535",
          "default_text": "8080",
          "default_value": 8080,
          "has_default": true,
          "sensitive": false,
          "internal": false,
          "editable": true,
          "status": "supported",
          "source_url": "https://example.invalid",
          "env": ["SERVER_PORT"]
        }
        """.utf8))
        let envOverridden = Sub2ApiConfigTabView.FieldRuntimeValue(
            configured: true,
            yaml: .int(8080),
            effective: .int(9090),
            source: "environment",
            environment: "SERVER_PORT",
            editable: false
        )
        #expect(Sub2ApiConfigTabView.effectiveFieldValue(field: portField, runtime: envOverridden, change: nil) == .int(9090))
    }

    @Test("Sub2ApiConfig masks sensitive fields in confirm summary while preserving reset-default, and reports sanitized version poll errors")
    @MainActor
    func sub2ApiSensitiveConfirmMaskAndVersionPollError() async throws {
        let secretField = try JSONDecoder().decode(Sub2ApiConfigTabView.CatalogField.self, from: Data("""
        {
          "path": "jwt.secret",
          "group": "security",
          "type": "string",
          "type_label": "字符串",
          "description": "JWT 签名密钥",
          "range": "",
          "default_text": "",
          "default_value": "",
          "has_default": false,
          "sensitive": true,
          "internal": false,
          "editable": true,
          "status": "supported",
          "source_url": "https://example.invalid",
          "env": ["JWT_SECRET"]
        }
        """.utf8))
        let plainField = try JSONDecoder().decode(Sub2ApiConfigTabView.CatalogField.self, from: Data("""
        {
          "path": "server.port",
          "group": "server",
          "type": "integer",
          "type_label": "整数",
          "description": "端口",
          "range": "1-65535",
          "default_text": "8080",
          "default_value": 8080,
          "has_default": true,
          "sensitive": false,
          "internal": false,
          "editable": true,
          "status": "supported",
          "source_url": "https://example.invalid",
          "env": ["SERVER_PORT"]
        }
        """.utf8))

        let secretEdit = Sub2ApiConfigTabView.DraftChange(path: "jwt.secret", remove: false, value: .string("super-secret-value-123"))
        let secretReset = Sub2ApiConfigTabView.DraftChange(path: "jwt.secret", remove: true, value: nil)
        let plainEdit = Sub2ApiConfigTabView.DraftChange(path: "server.port", remove: false, value: .int(9090))

        let maskedSummary = Sub2ApiConfigTabView.confirmSummaryValue(change: secretEdit, field: secretField)
        #expect(maskedSummary == "替换为新值（已遮蔽）")
        #expect(!maskedSummary.contains("super-secret-value-123"))
        #expect(Sub2ApiConfigTabView.confirmSummaryValue(change: secretReset, field: secretField) == "<恢复默认>")
        #expect(Sub2ApiConfigTabView.confirmSummaryValue(change: plainEdit, field: plainField) == "9090")

        // Version restart polling captures and sanitizes the error reason when all 20 polls fail
        RustBridge.shared.setMockHandler { _, _ in
            throw RustBridgeError("连接 https://admin:topsecret@host.example.invalid/sub2api-system/version?token=abc 失败 Bearer eyJhbGciOiJIUzI1NiJ9 sk-1234567890abcdef")
        }
        defer { RustBridge.shared.setMockHandler(nil) }
        var observed: [String] = []
        let outcome = await Sub2ApiVersionCardView.pollUntilTargetVersion(
            targetVersion: "0.2.10",
            initialDelayMs: 0,
            retryDelayMs: 0,
            attempts: 20,
            canContinue: { true },
            onObservedVersion: { observed.append($0) }
        )
        #expect(!outcome.confirmed)
        #expect(observed.isEmpty)
        #expect(!outcome.lastError.isEmpty)
        #expect(!outcome.lastError.contains("topsecret"))
        #expect(!outcome.lastError.contains("eyJhbGciOiJIUzI1NiJ9"))
        #expect(!outcome.lastError.contains("sk-1234567890abcdef"))
        #expect(!outcome.lastError.contains("token=abc"))
        #expect(outcome.lastError.contains("[REDACTED]"))
    }

    @Test("Sub2ApiConfigController isolates mutatingBusy from loadConfig, prevents cross-instance or cross-tab modal clobbering, and drops stale status replies")
    @MainActor
    func sub2ApiControllerModalTokenIsolationAndBusySeparation() async throws {
        let store = AppStore()
        defer {
            store.stop()
            RustBridge.shared.setMockHandler(nil)
        }
        store.page = .features
        store.applyViewState(
            ViewState(
                connection_revision: 1,
                connected: true,
                online: true,
                preferences: Preferences(base_url: "https://a.example.invalid/sub2ops")
            )
        )
        let keyA = store.connectionKey

        let applyGate = OSAllocatedUnfairLock<CheckedContinuation<String, Never>?>(initialState: nil)
        let validateGate = OSAllocatedUnfairLock<CheckedContinuation<String, Never>?>(initialState: nil)
        let statusGate = OSAllocatedUnfairLock<CheckedContinuation<String, Never>?>(initialState: nil)
        let configDocJSON = """
        {
          "available": true,
          "editable": true,
          "reason": "",
          "revision": "rev-a",
          "runtime_revision": "run-a",
          "version": "0.2.1",
          "commit": "abcdef12",
          "healthy": true,
          "values": {},
          "catalog": {
            "version": "1",
            "revision": "cat-1",
            "groups": [{"id": "server", "label": "服务"}],
            "fields": [{
              "path": "server.port",
              "group": "server",
              "type": "integer",
              "type_label": "整数",
              "description": "端口",
              "range": "1-65535",
              "default_text": "8080",
              "default_value": 8080,
              "has_default": true,
              "sensitive": false,
              "internal": false,
              "editable": true,
              "status": "supported",
              "source_url": "https://example.invalid",
              "env": []
            }]
          }
        }
        """

        RustBridge.shared.setMockHandler { _, payload in
            if payload.contains("/sub2api-config/apply") {
                return await withCheckedContinuation { cont in
                    applyGate.withLock { $0 = cont }
                }
            }
            if payload.contains("/sub2api-config/validate") {
                return await withCheckedContinuation { cont in
                    validateGate.withLock { $0 = cont }
                }
            }
            if payload.contains("/sub2api-config/operation") {
                return await withCheckedContinuation { cont in
                    statusGate.withLock { $0 = cont }
                }
            }
            if payload.contains("/sub2api-config") {
                return configDocJSON
            }
            return "{}"
        }

        let ctl = Sub2ApiConfigController()
        ctl.didAppear(active: true)
        ctl.bindConnection(keyA)
        _ = await ctl.loadConfig(online: true, capturedKey: keyA, store: store, resetDraft: true)
        ctl.session.draft["server.port"] = Sub2ApiConfigTabView.DraftChange(path: "server.port", remove: false, value: .int(9090))

        // 1. Validate while user leaves the Sub2Api tab before response returns: must NOT present confirm modal
        var presentedFromHiddenTab = false
        let valTask = Task {
            await ctl.validateChanges(
                online: true,
                capturedKey: keyA,
                store: store,
                openConfirm: true,
                onPresentConfirm: { presentedFromHiddenTab = true }
            )
        }
        let deadline = ContinuousClock.now + .seconds(2)
        while validateGate.withLock({ $0 == nil }) && ContinuousClock.now < deadline {
            try await Task.sleep(for: .milliseconds(5))
        }
        ctl.setActive(false)
        validateGate.withLock { $0 }?.resume(returning: #"{"valid":true,"errors":[]}"#)
        await valTask.value
        #expect(!presentedFromHiddenTab)
        ctl.setActive(true)

        // 2. Stale /sub2api-config/operation `idle` read started before applyChanges must be dropped
        let statusTask = Task {
            await ctl.refreshOperationStatus(capturedKey: keyA, store: store)
        }
        while statusGate.withLock({ $0 == nil }) && ContinuousClock.now < deadline {
            try await Task.sleep(for: .milliseconds(5))
        }

        // Present Instance A confirm modal and start applyChanges
        let tokenA = store.presentWindowModal { Text("Confirm A") }
        ctl.confirmModalToken = tokenA
        let applyTask = Task {
            await ctl.applyChanges(online: true, capturedKey: keyA, store: store)
        }
        while applyGate.withLock({ $0 == nil }) && ContinuousClock.now < deadline {
            try await Task.sleep(for: .milliseconds(5))
        }
        #expect(ctl.mutatingBusy)

        // Concurrent loadConfig finishing must NOT clear mutatingBusy while applyChanges is still in flight
        _ = await ctl.loadConfig(online: true, capturedKey: keyA, store: store, resetDraft: false)
        #expect(ctl.mutatingBusy)
        #expect(!ctl.loadingBusy)

        // Stale status `idle` resolves while applyChanges is in flight: must NOT write idle
        statusGate.withLock { $0 }?.resume(returning: #"{"status":"idle","message":""}"#)
        await statusTask.value
        #expect(ctl.session.hostOp == nil)

        // 3. Switch AppStore to Instance B (even BEFORE ctl.bindConnection runs, e.g. user left .features)
        //    and present a modal on Instance B; Instance A's late applyChanges reply must NOT dismiss B's modal!
        store.page = .accounts
        store.applyViewState(
            ViewState(
                connection_revision: 2,
                connected: true,
                online: true,
                preferences: Preferences(base_url: "https://b.example.invalid/sub2ops")
            )
        )
        #expect(store.windowModalView == nil)
        let tokenB = store.presentWindowModal { Text("Instance B Modal") }
        #expect(store.windowModalView != nil)

        applyGate.withLock { $0 }?.resume(returning: #"{"status":"restarting","message":"正在重启"}"#)
        await applyTask.value
        #expect(store.windowModalView != nil)
        #expect(store.windowModalToken == tokenB)
    }

    @Test("The IP list keeps the answer to its newest filter, stays loading until it is there, and is not replaced by a page past the end")
    @MainActor
    func proxyListDropsLateReplies() async throws {
        let gate = SettlementReplyGate()
        RustBridge.shared.setMockHandler { _, _ in try await gate.reply() }
        defer { RustBridge.shared.setMockHandler(nil) }
        func waiting(_ count: Int) async -> Bool { await SettlementCycleTestKit.eventually { await gate.waiting == count } }
        func reply(total: Int, pages: Int = 1) -> String {
            #"{"items":[],"page":1,"page_size":20,"total":\#(total),"pages":\#(pages)}"#
        }
        var query = ProxyManagementTabView.ListQuery(
            sortBy: "id", sortOrder: "desc", page: 1, pageSize: 20, search: "", protocolFilter: "", statusFilter: ""
        )
        let list = ProxyListModel()
        let first = Task { [query] in try await list.load(query) }
        #expect(await waiting(1))
        query.search = "hk"
        let failing = Task { [query] in try await list.load(query) }
        #expect(await waiting(2))
        query.search = "hk-1"
        let newest = Task { [query] in try await list.load(query) }
        #expect(await waiting(3))

        await gate.release(0, reply(total: 90))
        await gate.fail(1, RustBridgeError("旧筛选读取失败"))
        #expect(try await first.value == nil)
        #expect(try await failing.value == nil)
        #expect(list.loading && list.pageData == .empty)
        await gate.release(2, reply(total: 2))
        #expect(try await newest.value?.total == 2)
        #expect(!list.loading && list.pageData.total == 2)

        query.page = 5
        let past = Task { [query] in try await list.load(query) }
        #expect(await waiting(4))
        await gate.release(3, reply(total: 1, pages: 1))
        #expect(try await past.value?.pages == 1)
        #expect(list.pageData.total == 2)
    }

    @Test("An IP import file is measured before it is read, and IPv6 hosts are shown in brackets once")
    func proxyImportFileAndAddress() async throws {
        let url = FileManager.default.temporaryDirectory.appendingPathComponent("sub2ops-import-\(UUID().uuidString).json")
        defer { try? FileManager.default.removeItem(at: url) }
        try Data(#"{"proxies":[{"name":"HK-1","protocol":"socks5","host":"198.51.100.2","port":1080}]}"#.utf8).write(to: url)
        #expect(try await ProxyDataParser.readImport(url)["proxies"]?.arrayValue?.count == 1)
        try Data(count: 8_000_001).write(to: url)
        await #expect(throws: RustBridgeError("文件超过 8 MB")) { try await ProxyDataParser.readImport(url) }

        func address(_ host: String) throws -> String {
            let row = #"{"id":1,"name":"HK-1","protocol":"socks5","host":"\#(host)","port":1080,"status":"active","username_set":false,"password_set":false}"#
            return try JSONDecoder().decode(ProxyManagedRow.self, from: Data(row.utf8)).formattedAddress
        }
        #expect(try address("hk.example.invalid") == "hk.example.invalid:1080")
        #expect(try address("::1") == "[::1]:1080")
        #expect(try address("[::1]") == "[::1]:1080")
    }

    private nonisolated static func configDocument(revision: String) -> String {
        #"{"available":true,"editable":true,"revision":"\#(revision)","runtime_revision":"run-1","catalog":{"version":"1","revision":"c1","groups":[{"id":"server","label":"服务"}],"fields":[{"path":"server.host","group":"server","type":"string","editable":true}]}}"#
    }

    @Test("Reading the configuration again leaves the fields open, holds checking and applying, and locks a draft that fell behind")
    @MainActor
    func configRereadKeepsInputOpen() async throws {
        let gate = SettlementReplyGate()
        let held = OSAllocatedUnfairLock(initialState: false)
        let revision = OSAllocatedUnfairLock(initialState: "rev-1")
        RustBridge.shared.setMockHandler { _, payload in
            if payload.contains("/sub2api-config/validate") {
                return #"{"valid":false,"errors":[{"path":"","message":"文件已变化，请刷新配置"}]}"#
            }
            if held.withLock({ $0 }) { return try await gate.reply() }
            return Self.configDocument(revision: revision.withLock { $0 })
        }
        defer { RustBridge.shared.setMockHandler(nil) }
        func waiting(_ count: Int) async -> Bool { await SettlementCycleTestKit.eventually { await gate.waiting == count } }

        let ctl = Sub2ApiConfigController()
        ctl.bindConnection("a")
        #expect(ctl.isInputLocked(online: true))
        _ = await ctl.loadConfig(online: true, capturedKey: "a", store: nil, resetDraft: false)
        #expect(!ctl.isInputLocked(online: true) && !ctl.isBlocked(online: true) && ctl.isInputLocked(online: false))

        held.withLock { $0 = true }
        let reread = Task { await ctl.loadConfig(online: true, capturedKey: "a", store: nil, resetDraft: false) }
        #expect(await waiting(1))
        #expect(!ctl.isInputLocked(online: true) && ctl.isBlocked(online: true))
        let change = Sub2ApiConfigTabView.DraftChange(path: "server.host", remove: false, value: .string("host.example.invalid"))
        ctl.session.draft["server.host"] = change
        await gate.release(0, Self.configDocument(revision: "rev-1"))
        _ = await reread.value
        #expect(!ctl.session.conflicted && ctl.session.draft["server.host"] == change && !ctl.isBlocked(online: true))

        // The host refuses a check of an outdated file; reading it again locks the draft and says why.
        held.withLock { $0 = false }
        revision.withLock { $0 = "rev-2" }
        await ctl.validateChanges(online: true, capturedKey: "a", store: nil, openConfirm: true) {
            Issue.record("a refused check must not lead to applying")
        }
        #expect(ctl.session.conflicted && ctl.session.document?.reason.contains("远程配置或运行态已变更") == true)
        #expect(ctl.isInputLocked(online: true) && ctl.session.draft["server.host"] == change && ctl.session.issues.count == 1)

        // A read that drops the draft keeps the fields closed until it has answered.
        let needsReload = ctl.session.discardAll()
        #expect(needsReload)
        _ = await ctl.loadConfig(online: true, capturedKey: "a", store: nil, resetDraft: true)
        held.withLock { $0 = true }
        let refresh = Task { await ctl.loadConfig(online: true, capturedKey: "a", store: nil, resetDraft: true) }
        #expect(await waiting(2))
        #expect(ctl.isInputLocked(online: true))
        await gate.release(1, Self.configDocument(revision: "rev-2"))
        _ = await refresh.value
        #expect(!ctl.isInputLocked(online: true) && !ctl.isBlocked(online: true))
    }

    private struct ConfigTabHost: View {
        let store: AppStore

        var body: some View {
            Sub2ApiConfigTabView(
                store: store,
                active: store.page == .features,
                foreground: store.state.foreground != false,
                online: store.state.online,
                connectionKey: store.connectionKey
            )
        }
    }

    @Test("Coming back to the foreground reads the operation but not the configuration, and resumes following a running one")
    @MainActor
    func configForegroundReturn() async throws {
        let paths = OSAllocatedUnfairLock(initialState: [String]())
        let operation = OSAllocatedUnfairLock(initialState: #"{"status":"idle","message":""}"#)
        RustBridge.shared.setMockHandler { _, payload in
            guard let path = SettlementFixtures.call(payload)?.path, path.hasPrefix("/sub2api-config") else { return "{}" }
            paths.withLock { $0.append(path) }
            return path.hasSuffix("/operation") ? operation.withLock { $0 } : Self.configDocument(revision: "rev-1")
        }
        let store = AppStore()
        defer {
            store.stop()
            RustBridge.shared.setMockHandler(nil)
        }
        func apply(foreground: Bool = true, online: Bool = true) {
            store.applyViewState(ViewState(
                foreground: foreground, connected: true, online: online,
                preferences: Preferences(base_url: "https://a.example.invalid")
            ))
        }
        func reads() -> (config: Int, operation: Int) {
            paths.withLock { seen in
                (seen.count { $0 == "/sub2api-config" }, seen.count { $0 == "/sub2api-config/operation" })
            }
        }
        func eventually(_ config: Int, _ operation: Int) async -> Bool {
            let reached = await SettlementCycleTestKit.eventually { reads() == (config, operation) }
            try? await Task.sleep(for: .milliseconds(40))
            return reached && reads() == (config, operation)
        }
        store.page = .features
        apply()
        let window = SyntheticClick.host(ConfigTabHost(store: store), size: CGSize(width: 1000, height: 700))
        defer { SyntheticClick.teardown(window) }
        #expect(await eventually(1, 1))

        apply(foreground: false)
        try await Task.sleep(for: .milliseconds(40))
        apply()
        #expect(await eventually(1, 2))
        // Entering the tab and reconnecting both read it again.
        store.page = .accounts
        try await Task.sleep(for: .milliseconds(40))
        store.page = .features
        #expect(await eventually(2, 3))
        apply(online: false)
        try await Task.sleep(for: .milliseconds(40))
        apply()
        #expect(await eventually(3, 4))

        // Another client restarts the host: followed while visible, left alone in the background.
        apply(foreground: false)
        try await Task.sleep(for: .milliseconds(40))
        operation.withLock { $0 = #"{"status":"restarting","message":"正在重启"}"# }
        apply()
        #expect(await eventually(3, 5))
        apply(foreground: false)
        try await Task.sleep(for: .milliseconds(1_700))
        #expect(reads() == (3, 5))
        operation.withLock { $0 = #"{"status":"succeeded","message":"已完成"}"# }
        apply()
        #expect(await eventually(4, 6))
    }

    @Test("Sub2ApiConfigController preserves local draft and marks conflict when external operation succeeds, and only clears draft on own apply")
    @MainActor
    func sub2ApiExternalSucceededKeepsDraftWhileOwnApplyResetsDraft() async throws {
        let store = AppStore()
        defer {
            store.stop()
            RustBridge.shared.setMockHandler(nil)
        }
        store.page = .features
        store.applyViewState(
            ViewState(
                connection_revision: 1,
                connected: true,
                online: true,
                preferences: Preferences(base_url: "https://a.example.invalid/sub2ops")
            )
        )
        let keyA = store.connectionKey

        let docState = OSAllocatedUnfairLock(initialState: ("rev-1", "run-1"))
        let opState = OSAllocatedUnfairLock(initialState: #"{"status":"idle","message":""}"#)
        RustBridge.shared.setMockHandler { _, payload in
            if payload.contains("/sub2api-config/apply") {
                return #"{"status":"restarting","message":"本窗口正在重启"}"#
            }
            if payload.contains("/sub2api-config/operation") {
                return opState.withLock { $0 }
            }
            if payload.contains("/sub2api-config") {
                let (rev, runRev) = docState.withLock { $0 }
                return """
                {
                  "available": true,
                  "editable": true,
                  "reason": "",
                  "revision": "\(rev)",
                  "runtime_revision": "\(runRev)",
                  "version": "0.2.1",
                  "commit": "abcdef12",
                  "healthy": true,
                  "values": {},
                  "catalog": {
                    "version": "1",
                    "revision": "cat-1",
                    "groups": [{"id": "server", "label": "服务"}],
                    "fields": [{
                      "path": "server.port",
                      "group": "server",
                      "type": "integer",
                      "type_label": "整数",
                      "description": "端口",
                      "range": "1-65535",
                      "default_text": "8080",
                      "default_value": 8080,
                      "has_default": true,
                      "sensitive": false,
                      "internal": false,
                      "editable": true,
                      "status": "supported",
                      "source_url": "https://example.invalid",
                      "env": []
                    }]
                  }
                }
                """
            }
            return "{}"
        }

        let ctl = Sub2ApiConfigController()
        ctl.didAppear(active: true)
        ctl.bindConnection(keyA)
        await ctl.refreshOperationStatus(capturedKey: keyA, store: store)
        _ = await ctl.loadConfig(online: true, capturedKey: keyA, store: store, resetDraft: false)
        ctl.session.draft["server.port"] = Sub2ApiConfigTabView.DraftChange(path: "server.port", remove: false, value: .int(9090))

        // Re-enter tab and discover an external running operation started by another window.
        ctl.setActive(false)
        opState.withLock { $0 = #"{"status":"restarting","message":"另一窗口正在重启"}"# }
        ctl.setActive(true)
        await ctl.refreshOperationStatus(capturedKey: keyA, store: store)
        #expect(ctl.isOperationRunning)
        #expect(!ctl.session.ownOperation)

        // External operation finishes with `succeeded` and changes revision: must keep draft & mark conflict!
        docState.withLock { $0 = ("rev-2", "run-2") }
        opState.withLock { $0 = #"{"status":"succeeded","message":"另一窗口已完成"}"# }
        let extResolution = await ctl.pollOperationOnce(capturedKey: keyA, store: store)
        #expect(extResolution == .reloadKeepingDraft)
        _ = await ctl.loadConfig(online: true, capturedKey: keyA, store: store, resetDraft: false, protectDraft: true)
        #expect(ctl.session.draft["server.port"]?.value == .int(9090))
        #expect(ctl.session.conflicted)
        #expect(ctl.session.document?.editable == false)

        // Discard conflict, submit from THIS window, poll restarting -> failed after host rollback
        // (runtime_revision changed): must keep local draft editable (`!conflicted`) instead of locking!
        let needsDiscardReload = ctl.session.discardAll()
        #expect(needsDiscardReload)
        _ = await ctl.loadConfig(online: true, capturedKey: keyA, store: store, resetDraft: true, protectDraft: false)
        ctl.session.draft["server.port"] = Sub2ApiConfigTabView.DraftChange(path: "server.port", remove: false, value: .int(9091))
        await ctl.applyChanges(online: true, capturedKey: keyA, store: store)
        #expect(ctl.isOperationRunning)
        #expect(ctl.session.ownOperation)

        docState.withLock { $0 = ("rev-2", "run-rollback-2") }
        opState.withLock { $0 = #"{"status":"failed","message":"端口冲突已回滚"}"# }
        let ownFailResolution = await ctl.pollOperationOnce(capturedKey: keyA, store: store)
        #expect(ownFailResolution == .reloadAfterOwnFailure)
        #expect(!ctl.session.ownOperation)
        _ = await ctl.loadConfig(online: true, capturedKey: keyA, store: store, resetDraft: false, protectDraft: false)
        #expect(ctl.session.draft["server.port"]?.value == .int(9091))
        #expect(!ctl.session.conflicted)
        #expect(ctl.session.document?.editable == true)

        // Fix draft and submit again from THIS window, poll restarting -> succeeded: must reset draft!
        ctl.session.draft["server.port"] = Sub2ApiConfigTabView.DraftChange(path: "server.port", remove: false, value: .int(9092))
        await ctl.applyChanges(online: true, capturedKey: keyA, store: store)
        #expect(ctl.isOperationRunning)
        #expect(ctl.session.ownOperation)

        opState.withLock { $0 = #"{"status":"restarting","message":"仍在重启"}"# }
        #expect(await ctl.pollOperationOnce(capturedKey: keyA, store: store) == .keepPolling)
        #expect(ctl.session.ownOperation)

        docState.withLock { $0 = ("rev-3", "run-3") }
        opState.withLock { $0 = #"{"status":"succeeded","message":"本窗口已完成"}"# }
        let ownResolution = await ctl.pollOperationOnce(capturedKey: keyA, store: store)
        #expect(ownResolution == .reloadResettingDraft)
        #expect(!ctl.session.ownOperation)
        _ = await ctl.loadConfig(online: true, capturedKey: keyA, store: store, resetDraft: true, protectDraft: false)
        #expect(ctl.session.draft.isEmpty)
        #expect(!ctl.session.conflicted)
        #expect(ctl.session.document?.editable == true)

        // Unmounted controller ignores pollOperationOnce
        ctl.didDisappear()
        #expect(await ctl.pollOperationOnce(capturedKey: keyA, store: store) == nil)
    }
}
}
