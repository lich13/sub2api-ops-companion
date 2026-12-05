import AppKit
import Foundation
import os
import SwiftUI
import Testing
@testable import Sub2OpsMacOS

/// Renders every creation field group expanded, outside the bounded dialog scroll view.
struct AccountCreationFieldsPreview: View {
    @State var draft: AccountCreationFormDraft

    var body: some View {
        AccountCreationFieldsView(draft: $draft, expandAll: true)
            .padding(24)
            .frame(width: 668)
            .background(DS.surface)
    }
}

extension Sub2OpsMacOSTestRoot {
@Suite("Accounts, Catalog, Actions & UI Snapshots", .serialized)
struct AccountsAndActionsTests {
    @Test("AccountCreationCatalog loads all 13 upstream platforms and defaults")
    func catalogLoadsAllPlatformsAndSeedsDefaults() throws {
        let catalog = AccountCreationCatalog.shared
        #expect(catalog.platforms.count == 13)
        #expect(catalog.platforms.contains(where: { $0.id == "openai" && $0.types.contains("oauth") }))
        #expect(!(catalog.blocked_headers ?? []).isEmpty)
        #expect(catalog.provider_profiles["opencode_go"]?.default_mode == "go")

        var draft = AccountCreationFormDraft()
        draft.selectPlatform("deepseek")
        #expect(draft.type == "apikey")
        #expect(draft.values["credentials.base_url"]?.stringValue == "https://api.deepseek.com")
        draft.name = "DeepSeek 测试"
        draft.apiKey = "sk-example-invalid"
        let payload = try draft.buildPayload()
        #expect(payload["platform"]?.stringValue == "deepseek")
        #expect(payload["credentials"]?["api_key"]?.stringValue == "sk-example-invalid")
    }

    @Test("AccountActionEntry matches React fixtureAccountActions matrix")
    func accountActionsMatchReactMatrix() {
        let openaiOauth = Account(id: 101, name: "Codex", platform: "openai", type: "oauth", recoverable: true)
        let labels = AccountActionEntry.entries(for: openaiOauth).map(\.label)
        #expect(labels == [
            "模型测试", "标记降智", "定时检测", "测试连接", "账号保活",
            "重新授权", "恢复状态", "应用模板", "模型白名单", "模型映射",
            "选择代理", "删除",
        ])

        let grokOauth = Account(id: 201, name: "Grok", platform: "grok", type: "oauth")
        let grokLabels = AccountActionEntry.entries(for: grokOauth).map(\.label)
        #expect(grokLabels == [
            "测试连接", "账号保活", "模型白名单", "模型映射", "选择代理", "删除",
        ])
    }

    @Test("ModelProfileReply validates exact IDs, trailing wildcards, duplicates, and conflicts")
    func accountModelProfileValidationEdgeCases() {
        let empty = ModelProfileReply.empty
        #expect(ModelProfileReply.validate(empty) == "")
        #expect(empty.policySummary == "不限制模型")

        let valid = ModelProfileReply(
            whitelist: ["gpt-5.4", "claude-opus-4-6"],
            mappings: [ModelMappingRule(source: "gpt-4o-*", target: "gpt-5.4")]
        )
        #expect(ModelProfileReply.validate(valid) == "")
        #expect(valid.policySummary == "gpt-5.4、claude-opus-4-6、gpt-4o-* → gpt-5.4")

        let badWhitelist = ModelProfileReply(whitelist: ["gpt 5*"], mappings: [])
        #expect(ModelProfileReply.validate(badWhitelist) == "白名单必须是精确模型 ID")

        let dupWhitelist = ModelProfileReply(whitelist: ["gpt-5.4", "gpt-5.4"], mappings: [])
        #expect(ModelProfileReply.validate(dupWhitelist) == "重复的模型：gpt-5.4")

        let badTargetWildcard = ModelProfileReply(
            whitelist: [],
            mappings: [ModelMappingRule(source: "gpt-4o", target: "gpt-5*")]
        )
        #expect(ModelProfileReply.validate(badTargetWildcard) == "映射源只允许末尾通配符，目标必须是精确模型 ID")

        let selfMap = ModelProfileReply(
            whitelist: [],
            mappings: [ModelMappingRule(source: "gpt-5.4", target: "gpt-5.4")]
        )
        #expect(ModelProfileReply.validate(selfMap) == "模型条目冲突：gpt-5.4")

        let crossConflict = ModelProfileReply(
            whitelist: ["gpt-5.4"],
            mappings: [ModelMappingRule(source: "gpt-5.4", target: "gpt-5.4-mini")]
        )
        #expect(ModelProfileReply.validate(crossConflict) == "模型条目冲突：gpt-5.4")
    }

    @Test("AccountCreationFormDraft validates boundaries, reuses source config, and normalizes token identity")
    func accountCreationEdgeCasesAndReuse() throws {
        var draft = AccountCreationFormDraft()
        draft.applyPlatformDefaults(for: "openai", authType: "oauth")

        // Boundary validation
        #expect(draft.validateStepOne(requireName: true) == "请输入账号名称")
        draft.name = "Codex 新账号"
        draft.concurrency = "0"
        #expect(draft.validateStepOne() == "并发数需为正整数")
        draft.concurrency = "5"
        draft.loadFactor = "0"
        #expect(draft.validateStepOne() == "负载因子需为正整数")
        draft.loadFactor = ""
        draft.priority = "-1"
        #expect(draft.validateStepOne() == "优先级需为非负整数")
        draft.priority = "0"
        draft.rateMultiplier = "-0.5"
        #expect(draft.validateStepOne() == "倍率需为非负数")
        draft.rateMultiplier = "1.25"
        #expect(draft.validateStepOne() == "")

        // Platform mismatch on reuse throws
        #expect(throws: RustBridgeError.self) {
            try draft.applyReusedSource(["platform": .string("grok"), "type": .string("oauth")])
        }

        // Valid source reuse preserves name while copying config & mappings
        try draft.applyReusedSource([
            "platform": .string("openai"),
            "type": .string("oauth"),
            "notes": .string("复用自 #101"),
            "proxy_id": .int(7),
            "concurrency": .int(12),
            "priority": .int(3),
            "rate_multiplier": .double(0.8),
            "group_ids": .array([.int(1), .int(3)]),
            "credentials": .object([
                "model_mapping": .object(["gpt-4o": .string("gpt-5.4")]),
            ]),
        ])
        #expect(draft.name == "Codex 新账号")
        #expect(draft.notes == "复用自 #101")
        #expect(draft.proxyId == 7)
        #expect(draft.concurrency == "12")
        #expect(draft.groupIds == [1, 3])
        #expect(draft.mappings.count == 1 && draft.mappings[0].key == "gpt-4o" && draft.mappings[0].value == "gpt-5.4")

        // Token identity extraction for Gemini stringifies expires_at and keeps fallback refresh token
        let geminiIdent = AccountCreationFormDraft.extractTokenIdentity(
            platform: "gemini",
            token: [
                "access_token": .string("tok-example"),
                "expires_at": .int(1_900_000_000),
                "email": .string("ops@example.invalid"),
                "extra": .object(["drive_storage_limit": .int(1024)]),
            ],
            fallbackRefresh: "ref-fallback"
        )
        #expect(geminiIdent.credentials["access_token"] == .string("tok-example"))
        #expect(geminiIdent.credentials["refresh_token"] == .string("ref-fallback"))
        #expect(geminiIdent.credentials["expires_at"] == .string("1900000000"))
        #expect(geminiIdent.extra["drive_storage_limit"] == .int(1024))
        #expect(geminiIdent.extra["email"] == .string("ops@example.invalid"))

        // Service account missing private_key throws
        var saDraft = AccountCreationFormDraft()
        saDraft.applyPlatformDefaults(for: "gemini", authType: "service_account")
        saDraft.name = "Vertex SA"
        saDraft.serviceAccountJSON = "{\"project_id\":\"demo\"}"
        #expect(throws: RustBridgeError.self) {
            _ = try saDraft.buildPayload(requireCredentials: true)
        }

        // API key Step 1 allows empty name for Step 2 upstream group sync, while Step 2 enforces name
        var apiKeyDraft = AccountCreationFormDraft()
        apiKeyDraft.applyPlatformDefaults(for: "openai", authType: "apikey")
        #expect(apiKeyDraft.validate(requireCredentials: false, requireName: false) == "")
        apiKeyDraft.apiKey = "sk-fixture-key"
        #expect(apiKeyDraft.validate(requireCredentials: true, requireName: true) == "请输入账号名称")

        // Header override variable insertion populates suggested gateway header names and handles focus/idempotency
        var headerRows: [KeyValuePairDraft] = []
        AccountCreationFormDraft.applyHeaderOverrideVariable("user_id", into: &headerRows)
        AccountCreationFormDraft.applyHeaderOverrideVariable("user_id", into: &headerRows) // idempotent
        AccountCreationFormDraft.applyHeaderOverrideVariable("request_id", into: &headerRows)
        #expect(headerRows.count == 2)
        #expect(headerRows[0].key == "x-gateway-user-id" && headerRows[0].value == "{{user_id}}")
        #expect(headerRows[1].key == "x-gateway-request-id" && headerRows[1].value == "{{request_id}}")

        let blankRow = KeyValuePairDraft(key: "", value: "prefix-")
        let focusId = blankRow.id
        headerRows.append(blankRow)
        AccountCreationFormDraft.applyHeaderOverrideVariable("group_id", into: &headerRows, focusedId: focusId)
        #expect(headerRows[2].key == "x-gateway-group-id" && headerRows[2].value == "prefix-{{group_id}}")
    }

    @Test("TestDialog modes/appointments, Accounts TableColumnMetrics, and QuickPanel child-menu blur guards")
    @MainActor
    func testDialogAndTableMetricsAndQuickPanelGuards() {
        let grokModels = [
            ModelOption(id: "grok-4.5", display_name: "Grok 4.5"),
            ModelOption(id: "grok-imagine-image-v1", display_name: "Grok Imagine"),
            ModelOption(id: "grok-video-v1", display_name: "Grok Video"),
        ]
        #expect(TestDialogSheet.modelsForMode(grokModels, platform: "grok", mode: "text").map(\.id) == ["grok-4.5"])
        #expect(TestDialogSheet.modelsForMode(grokModels, platform: "grok", mode: "image").map(\.id) == ["grok-imagine-image-v1"])
        #expect(TestDialogSheet.modelsForMode(grokModels, platform: "grok", mode: "video").map(\.id) == ["grok-video-v1"])
        #expect(TestDialogSheet.modelsForMode(grokModels, platform: "grok", mode: "tts").isEmpty)

        let parsed = TestDialogSheet.parseBeijingAppointment("2026-11-17 20:00:03")
        #expect(parsed == BeijingTime.parseISO("2026-11-17T12:00:03Z"))

        let now = BeijingTime.parseISO("2026-11-17T11:00:00Z")!
        let win = UsageWindow(key: "5h", label: "5h", used_percent: 80, reset_at: "2026-11-17T12:00:00Z")
        let nextAppt = TestDialogSheet.nextCycleAppointmentDate(usage: nil, windows: [win], now: now)
        #expect(nextAppt == BeijingTime.parseISO("2026-11-17T12:00:03Z"))

        // TableColumnMetrics follows responsive.css: fixed middle columns, only actions absorb extra width,
        // scroll floor is 734 + 110 + name (128, or 240 expanded)
        let narrow = AccountsPageView.TableColumnMetrics(containerWidth: 900, nameExpanded: false)
        #expect(narrow.totalWidth == 972)
        let expandedNarrow = AccountsPageView.TableColumnMetrics(containerWidth: 900, nameExpanded: true)
        #expect(expandedNarrow.totalWidth == 1084)
        let regular = AccountsPageView.TableColumnMetrics(containerWidth: 1133, nameExpanded: false)
        #expect(regular.totalWidth == 1133)
        #expect(regular.nameW == narrow.nameW && regular.usageW == narrow.usageW && regular.actionsW > narrow.actionsW)
        #expect(abs((regular.actionsW - narrow.actionsW) - (regular.totalWidth - narrow.totalWidth)) < 0.001)
        #expect(expandedNarrow.actionsW == narrow.actionsW)
        #expect(abs((expandedNarrow.totalWidth - narrow.totalWidth) - (expandedNarrow.nameW - narrow.nameW)) < 0.001)
        let ultrawide = AccountsPageView.TableColumnMetrics(containerWidth: 2200, nameExpanded: false)
        #expect(ultrawide.totalWidth == 2200 && ultrawide.actionsW > 600)

        // QuickPanel blur guard stays active while NSMenu or instance-switcher popover is open
        let store = AppStore()
        let controller = QuickPanelController(store: store)
        #expect(!controller.isPanelOrAttachedWindowActive())
        LinearMenuTracking.begin()
        #expect(controller.isPanelOrAttachedWindowActive())
        LinearMenuTracking.end()
        #expect(!controller.isPanelOrAttachedWindowActive())
        store.switcherAnchor = .quick
        #expect(controller.isPanelOrAttachedWindowActive())
        store.switcherAnchor = nil
        #expect(!controller.isPanelOrAttachedWindowActive())
    }

    @Test("KeyQuotaView formats today.requests without float decimals and renders Light/Dark glyphs")
    @MainActor
    func keyQuotaTodayRequestsFormattingAndRendering() throws {
        let quotaJSON = """
        {
          "state": "ok",
          "source": "sub2api",
          "checked_at": 1795491400,
          "success_at": 1795491400,
          "retry_at": null,
          "next_refresh_at": 1795491460,
          "stale": false,
          "error": null,
          "key_status": null,
          "plans": [
            {
              "name": "钱包余额",
              "remaining": 4.75,
              "used": null,
              "total": null,
              "unit": "USD",
              "unlimited": false,
              "reset_at": null
            }
          ],
          "subscriptions": [
            {
              "name": "钱包余额",
              "status": null,
              "active": null,
              "expires_at": null,
              "plans": []
            }
          ],
          "expires_at": null,
          "expires_at_unix": null,
          "today": {
            "requests": 2.0,
            "tokens": 261900.0,
            "cost": 0.07
          },
          "total_usage": null
        }
        """
        let decoded = try JSONDecoder().decode(KeyQuota.self, from: Data(quotaJSON.utf8))
        #expect(decoded.today?.requests == 2.0)
        #expect(KeyQuotaView.todayRequestsLabel(decoded.today?.requests) == "今日 2 req")
        #expect(KeyQuotaView.todayRequestsLabel(nil) == "今日 0 req")
        #expect(KeyQuotaView.todayRequestsLabel(0.0) == "今日 0 req")
        #expect(KeyQuotaView.todayRequestsLabel(999.0) == "今日 999 req")
        #expect(KeyQuotaView.todayRequestsLabel(999.6) == "今日 1.0K req")
        #expect(KeyQuotaView.todayRequestsLabel(1_500.0) == "今日 1.5K req")
        #expect(UsageFormatting.compactTokens(999_949) == "999.9K")
        #expect(UsageFormatting.compactTokens(999_950) == "1.0M")
        #expect(UsageFormatting.compactTokens(999_960) == "1.0M")
        #expect(KeyQuotaView.todayRequestsLabel(2_500_000.0) == "今日 2.5M req")
        #expect(UsageFormatting.compactTokens(999_949_999) == "999.9M")
        #expect(UsageFormatting.compactTokens(999_950_000) == "1.0B")
        #expect(UsageFormatting.compactTokens(1_500_000_000) == "1.5B")
        #expect(KeyQuotaView.todayRequestsLabel(-3.0) == "今日 0 req")
        #expect(KeyQuotaView.todayRequestsLabel(.nan) == "今日 0 req")
        #expect(KeyQuotaView.todayRequestsLabel(.infinity) == "今日 0 req")
        #expect(KeyQuotaView.todayRequestsLabel(-.infinity) == "今日 0 req")

        let account = Account(
            id: 301,
            name: "Sub2API · 钱包 Key",
            priority: 1,
            platform: "openai",
            type: "apikey",
            status: "active",
            schedulable: true,
            available: true,
            usage: UsageSummary(
                branch: "apikey",
                today: UsageStats(requests: 2, tokens: 261_900, cost: 0.28, standard_cost: 0.28, user_cost: 0.28),
                actions: ["query_usage"],
                key_quota: decoded,
                native_read: true
            )
        )
        let store = AppStore()
        defer { store.stop() }
        store.ready = true
        store.applyViewState(
            ViewState(
                connected: true,
                online: true,
                snapshot: Snapshot(observed_at: "2026-11-24T04:00:00Z", accounts: [account])
            )
        )

        SnapshotRenderUtility.ensureAppKit()
        let size = CGSize(width: 280, height: 140)
        for dark in [false, true] {
            let appearance = try #require(NSAppearance(named: dark ? .darkAqua : .aqua))
            let window = NSWindow(
                contentRect: CGRect(origin: .zero, size: size),
                styleMask: [.borderless],
                backing: .buffered,
                defer: false
            )
            window.appearance = appearance
            window.isReleasedWhenClosed = false
            defer { SnapshotRenderUtility.teardownWindow(window) }

            let cell = ZStack(alignment: .topLeading) {
                DS.surface
                UsageCellView(
                    account: account,
                    store: store,
                    nativeUsage: NativeUsageReader(),
                    onOpenKeyQuotaSettings: { _ in }
                )
                .padding(14)
            }
            .environment(\.colorScheme, dark ? .dark : .light)
            .frame(width: size.width, height: size.height)

            let hosting = NSHostingView(rootView: cell)
            hosting.appearance = appearance
            hosting.frame = CGRect(origin: .zero, size: size)
            window.contentView = hosting
            hosting.layoutSubtreeIfNeeded()
            RunLoop.main.run(until: Date().addingTimeInterval(0.03))
            hosting.layoutSubtreeIfNeeded()

            let rep = try #require(hosting.bitmapImageRepForCachingDisplay(in: hosting.bounds))
            appearance.performAsCurrentDrawingAppearance {
                hosting.cacheDisplay(in: hosting.bounds, to: rep)
            }

            let bytes = try #require(rep.bitmapData)
            let bpr = rep.bytesPerRow
            let bpp = rep.bitsPerPixel / 8
            let baseOffset = 2 * bpr + 2 * bpp
            let bgR = Int(bytes[baseOffset])
            let bgG = Int(bytes[baseOffset + 1])
            let bgB = Int(bytes[baseOffset + 2])
            var foregroundPixels = 0
            for y in 0..<rep.pixelsHigh {
                let rowStart = y * bpr
                for x in 0..<rep.pixelsWide {
                    let off = rowStart + x * bpp
                    let dr = abs(Int(bytes[off]) - bgR)
                    let dg = abs(Int(bytes[off + 1]) - bgG)
                    let db = abs(Int(bytes[off + 2]) - bgB)
                    if dr + dg + db > 20 {
                        foregroundPixels += 1
                    }
                }
            }
            #expect(foregroundPixels > 500)

            // Rasterized glyph span check: "今日 2 req" alone fits well under 75pt (vs >95pt for "今日 2.000000 req")
            let lineOnlyQuota = KeyQuota(
                state: "ok",
                source: "sub2api",
                checked_at: nil,
                success_at: nil,
                retry_at: nil,
                next_refresh_at: nil,
                stale: false,
                error: nil,
                key_status: nil,
                plans: [],
                subscriptions: [],
                expires_at: nil,
                expires_at_unix: nil,
                today: KeyQuotaUsage(requests: 2.0, tokens: nil, cost: nil),
                total_usage: nil,
                version: nil,
                error_code: nil
            )
            let lineSize = CGSize(width: 180, height: 28)
            let lineHosting = NSHostingView(
                rootView: ZStack(alignment: .topLeading) {
                    DS.surface
                    KeyQuotaView(quota: lineOnlyQuota, onOpenSettings: {})
                }
                .environment(\.colorScheme, dark ? .dark : .light)
                .frame(width: lineSize.width, height: lineSize.height)
            )
            lineHosting.appearance = appearance
            lineHosting.frame = CGRect(origin: .zero, size: lineSize)
            window.setContentSize(lineSize)
            window.contentView = lineHosting
            lineHosting.layoutSubtreeIfNeeded()
            RunLoop.main.run(until: Date().addingTimeInterval(0.02))
            lineHosting.layoutSubtreeIfNeeded()

            let lineRep = try #require(lineHosting.bitmapImageRepForCachingDisplay(in: lineHosting.bounds))
            appearance.performAsCurrentDrawingAppearance {
                lineHosting.cacheDisplay(in: lineHosting.bounds, to: lineRep)
            }
            let lineBytes = try #require(lineRep.bitmapData)
            let lineBpr = lineRep.bytesPerRow
            let lineBpp = lineRep.bitsPerPixel / 8
            let lineCorner = (lineRep.pixelsHigh - 2) * lineBpr + (lineRep.pixelsWide - 2) * lineBpp
            let lBgR = Int(lineBytes[lineCorner])
            let lBgG = Int(lineBytes[lineCorner + 1])
            let lBgB = Int(lineBytes[lineCorner + 2])
            let xScale = Double(lineRep.pixelsWide) / Double(lineSize.width)
            var maxGlyphXPt = 0.0
            for y in 0..<lineRep.pixelsHigh {
                let rowStart = y * lineBpr
                for x in 0..<lineRep.pixelsWide {
                    let off = rowStart + x * lineBpp
                    let diff = abs(Int(lineBytes[off]) - lBgR)
                        + abs(Int(lineBytes[off + 1]) - lBgG)
                        + abs(Int(lineBytes[off + 2]) - lBgB)
                    if diff > 20 {
                        maxGlyphXPt = max(maxGlyphXPt, Double(x) / xScale)
                    }
                }
            }
            #expect(maxGlyphXPt > 30 && maxGlyphXPt < 75)

            // Free-tier / zero-cost today summary with tokens > 0 and requests == nil still renders
            let tokensOnlyQuota = KeyQuota(
                state: "ok",
                source: "sub2api",
                checked_at: nil,
                success_at: nil,
                retry_at: nil,
                next_refresh_at: nil,
                stale: false,
                error: nil,
                key_status: nil,
                plans: [],
                subscriptions: [],
                expires_at: nil,
                expires_at_unix: nil,
                today: KeyQuotaUsage(requests: nil, tokens: 999_960.0, cost: 0.0),
                total_usage: nil,
                version: nil,
                error_code: nil
            )
            let tokHosting = NSHostingView(
                rootView: ZStack(alignment: .topLeading) {
                    DS.surface
                    KeyQuotaView(quota: tokensOnlyQuota, onOpenSettings: {})
                }
                .environment(\.colorScheme, dark ? .dark : .light)
                .frame(width: lineSize.width, height: lineSize.height)
            )
            tokHosting.appearance = appearance
            tokHosting.frame = CGRect(origin: .zero, size: lineSize)
            window.contentView = tokHosting
            tokHosting.layoutSubtreeIfNeeded()
            RunLoop.main.run(until: Date().addingTimeInterval(0.02))
            tokHosting.layoutSubtreeIfNeeded()
            let tokRep = try #require(tokHosting.bitmapImageRepForCachingDisplay(in: tokHosting.bounds))
            appearance.performAsCurrentDrawingAppearance {
                tokHosting.cacheDisplay(in: tokHosting.bounds, to: tokRep)
            }
            let tokBytes = try #require(tokRep.bitmapData)
            var tokForeground = 0
            for y in 0..<tokRep.pixelsHigh {
                let rowStart = y * tokRep.bytesPerRow
                for x in 0..<tokRep.pixelsWide {
                    let off = rowStart + x * lineBpp
                    let diff = abs(Int(tokBytes[off]) - lBgR)
                        + abs(Int(tokBytes[off + 1]) - lBgG)
                        + abs(Int(tokBytes[off + 2]) - lBgB)
                    if diff > 20 {
                        tokForeground += 1
                    }
                }
            }
            #expect(tokForeground > 100)
        }
    }

    @Test("Render AccountsAndActions Light & Dark PNG snapshots when SUB2OPS_SNAPSHOT_DIR is set")
    @MainActor
    func renderM2Snapshots() async throws {
        guard let dirPath = ProcessInfo.processInfo.environment["SUB2OPS_SNAPSHOT_DIR"],
              !dirPath.isEmpty
        else {
            return
        }
        let baseURL = URL(fileURLWithPath: dirPath)
        let longWhitelist = (1...24).map { "\"gpt-5.4-variant-\($0)\"" }.joined(separator: ",")
        let accountSettingsJSON = """
        {
          "account_id": 101,
          "priority": 1,
          "concurrency": 2,
          "load_factor": null,
          "effective_load_factor": 2,
          "proxy_id": 11,
          "model_config": {
            "whitelist": [\(longWhitelist)],
            "mappings": [{"source": "gpt-4o-*", "target": "gpt-5.4"}]
          },
          "capabilities": {
            "model_config": {"editable": true, "reason": ""},
            "proxy": {"editable": true, "reason": ""}
          },
          "versions": {"model_config": "v1", "proxy": "v1"}
        }
        """
        let templatesJSON = """
        {
          "version": "tpl-v1",
          "configured": true,
          "templates": {
            "prod-default": {
              "whitelist": ["gpt-5.4", "gpt-5.4-mini"],
              "mappings": [{"source": "gpt-4o", "target": "gpt-5.4"}]
            }
          },
          "template_meta": {"prod-default": {"name": "生产主力模板"}},
          "template_order": ["prod-default"]
        }
        """
        let templatePreviewJSON = """
        {
          "account": {
            "id": 101,
            "eligible": true,
            "passthrough": false,
            "version": "v1",
            "config": {"whitelist": ["gpt-5.4"], "mappings": []}
          }
        }
        """
        let detectionJSON = """
        {
          "account_id": 101,
          "version": "det-v1",
          "enabled": true,
          "schedule_mode": "smart",
          "interval_minutes": 60,
          "min_interval_minutes": 5,
          "global_model_id": "gpt-5.4",
          "model_id": "gpt-5.4",
          "model_source": "global",
          "status": "waiting",
          "engine": "modeltrace",
          "sample_count": 3,
          "recent_request_count": 42,
          "effective_interval_minutes": 10,
          "last_automatic_started_at": "2026-11-17T08:10:00Z",
          "next_at": "2026-11-17T08:30:00Z"
        }
        """
        let keepaliveJSON = """
        {
          "account_id": 101,
          "enabled": true,
          "generation": 1,
          "version": "ka-v1",
          "status": "waiting",
          "restore_count": 1,
          "budget_used": 0,
          "last_restore_at": "2026-11-17T07:55:00Z",
          "reason": "",
          "paused_reason": ""
        }
        """

        RustBridge.shared.setMockHandler { _, payload in
            if payload.contains("/fingerprint-bank") {
                return "{\"version\":{\"revision\":\"8f31c2a09b1e4d00\",\"sha256\":\"0123456789abcdef\",\"built_at\":\"2026-11-17T06:00:00Z\",\"analyzer_version\":\"0.2.0\"},\"source\":\"cache\",\"status\":\"idle\",\"result\":\"up-to-date\",\"checked_at\":\"2026-11-17T08:00:00Z\",\"synced_at\":\"2026-11-17T08:00:00Z\"}"
            }
            if payload.contains("/accounts/101/models") {
                return "[{\"id\":\"gpt-5.4\",\"display_name\":\"GPT-5.4\"},{\"id\":\"gpt-5.4-mini\",\"display_name\":\"GPT-5.4 Mini\"}]"
            }
            if payload.contains("/accounts/101/model-tests/latest") {
                return "null"
            }
            if payload.contains("/accounts/101/settings") {
                return accountSettingsJSON
            }
            if payload.contains("/account-templates?account_id=101") {
                return templatePreviewJSON
            }
            if payload.contains("/account-templates") {
                return templatesJSON
            }
            if payload.contains("/accounts/101/model-detection") {
                return detectionJSON
            }
            if payload.contains("/accounts/101/keepalive") {
                return keepaliveJSON
            }
            if payload.contains("/config/key-quota") {
                return "{\"seconds\":60,\"revision\":\"kq-v1\"}"
            }
            if payload.contains("/account-operations") {
                return "{\"pending\":0,\"items\":[]}"
            }
            return "{}"
        }
        defer { RustBridge.shared.setMockHandler(nil) }

        let stats = UsageStats(requests: 313, tokens: 46_900_000, cost: 76.8, standard_cost: 76.8, user_cost: 76.8)
        let w5h = UsageWindow(key: "5h", label: "5h", used_percent: 38, reset_at: "2026-09-25T05:00:00+08:00", color: "indigo", stats: stats)
        let w7d = UsageWindow(key: "7d", label: "7d", used_percent: 81, reset_at: "2026-09-28T05:00:00+08:00", color: "emerald", stats: stats, estimated_total_cost: 94.81)

        let acc1 = Account(
            id: 101,
            name: "Codex · 主力",
            priority: 1,
            platform: "openai",
            type: "oauth",
            status: "active",
            schedulable: true,
            available: true,
            group_ids: [1],
            concurrency: 2,
            last_success_at: "2026-11-17T08:22:11Z",
            last_called_at: "2026-11-17T08:22:11Z",
            usage_windows: [w5h, w7d],
            usage: UsageSummary(
                branch: "openai_oauth",
                windows: [w5h, w7d],
                actions: ["query_usage", "query_reset_credits", "reset_quota"],
                reset_credits: ResetCreditsInfo(available: 1, expires_at: ["2026-10-23T02:52:00+08:00"], observed_at: "2026-11-17T08:22:11Z")
            )
        )

        let w24h = UsageWindow(key: "grok_24h", label: "24h", used_percent: 90, reset_at: nil, color: "emerald", stats: stats)
        let acc2 = Account(
            id: 201,
            name: "Grok · Super",
            priority: 2,
            platform: "grok",
            type: "oauth",
            status: "active",
            schedulable: true,
            available: false,
            group_ids: [2],
            blockers: [AccountBlocker(code: "rate_limit_reset_at", label: "限流中", until: "2026-11-29T03:00:00Z")],
            concurrency: 2,
            last_success_at: "2026-11-17T08:15:11Z",
            last_error_at: "2026-11-17T08:22:11Z",
            last_error_id: 9002,
            last_error_code: "rate_limit_exceeded",
            last_error_status: 429,
            usage_windows: [w24h],
            usage: UsageSummary(branch: "grok_paid", windows: [w24h], actions: ["probe_quota"])
        )

        let acc3 = Account(
            id: 102,
            name: "Codex · 备用账号 · 用于验证长名称的显示与调度开关",
            priority: 5,
            platform: "openai",
            type: "oauth",
            status: "error",
            schedulable: true,
            available: false,
            group_ids: [1],
            blockers: [AccountBlocker(code: "reauth", label: "需要重新认证")],
            recoverable: true,
            concurrency: 2,
            last_success_at: "2026-11-17T08:15:11Z",
            last_error_at: "2026-11-17T08:22:11Z",
            last_error_id: 9001,
            last_error_code: "invalid_grant",
            last_error_status: 401,
            degradation_mark: DegradationMark(marked: true, version: String(repeating: "f", count: 64))
        )

        let walletQuota = KeyQuota(
            state: "ok",
            source: "sub2api",
            checked_at: 1_795_491_400,
            success_at: 1_795_491_400,
            retry_at: nil,
            next_refresh_at: 1_795_491_460,
            stale: false,
            error: nil,
            key_status: nil,
            plans: [QuotaPlan(name: "钱包余额", remaining: 4.75, used: nil, total: nil, unit: "USD", unlimited: false, reset_at: nil)],
            subscriptions: [QuotaSubscription(name: "钱包余额", status: nil, active: nil, expires_at: nil, plans: [])],
            expires_at: nil,
            expires_at_unix: nil,
            today: KeyQuotaUsage(requests: 2.0, tokens: 261_900.0, cost: 0.07),
            total_usage: nil,
            version: nil,
            error_code: nil
        )
        let acc4 = Account(
            id: 301,
            name: "Sub2API · 钱包 Key",
            priority: 3,
            platform: "openai",
            type: "apikey",
            status: "active",
            schedulable: true,
            available: true,
            group_ids: [1],
            concurrency: 5,
            last_success_at: "2026-11-17T08:22:11Z",
            last_called_at: "2026-11-17T08:22:11Z",
            usage: UsageSummary(
                branch: "apikey",
                today: UsageStats(requests: 2, tokens: 261_900, cost: 0.28, standard_cost: 0.28, user_cost: 0.28),
                actions: ["query_usage"],
                key_quota: walletQuota,
                native_read: true
            )
        )

        let grp1 = Group(
            id: 1,
            name: "Codex",
            platform: "openai",
            recent_accounts: [
                RecentAccount(log_id: 100, account_id: 101, account_name: acc1.name, model: "gpt-6-astra", called_at: "2026-11-17T08:22:11Z"),
                RecentAccount(log_id: 99, account_id: 102, account_name: acc3.name, model: "gpt-6-astra", called_at: "2026-11-17T08:15:11Z"),
            ],
            called_at: "2026-11-17T08:22:11Z"
        )
        let grp2 = Group(
            id: 2,
            name: "Grok",
            platform: "grok",
            recent_accounts: [
                RecentAccount(log_id: 90, account_id: 201, account_name: acc2.name, model: "grok-4.6", called_at: "2026-11-17T08:20:00Z"),
            ],
            called_at: "2026-11-17T08:20:00Z"
        )

        let store = AppStore()
        defer {
            store.stop()
            RustBridge.shared.setMockHandler(nil)
        }
        store.ready = true
        store.page = .accounts
        store.applyViewState(
            ViewState(
                connected: true,
                online: true,
                snapshot: Snapshot(
                    observed_at: "2026-11-17T08:22:11Z",
                    accounts: [acc1, acc2, acc3, acc4],
                    groups: [grp1, grp2]
                ),
                preferences: Preferences(
                    base_url: "https://demo.example/sub2ops",
                    connections: [SavedConnection(name: "demo.example", base_url: "https://demo.example/sub2ops")]
                )
            )
        )

        for dark in [false, true] {
            let suffix = dark ? "dark" : "light"
            try SnapshotRenderUtility.renderPNG(
                view: MainShellView(store: store),
                size: CGSize(width: 1310, height: 860),
                dark: dark,
                outputURL: baseURL.appendingPathComponent("m2_accounts_\(suffix).png")
            )
            try SnapshotRenderUtility.renderPNG(
                view: MainShellView(store: store),
                size: CGSize(width: 960, height: 860),
                dark: dark,
                outputURL: baseURL.appendingPathComponent("m2_accounts_narrow_\(suffix).png")
            )
            try SnapshotRenderUtility.renderPNG(
                view: ZStack(alignment: .topLeading) {
                    DS.canvas
                    QuotaRefreshBarView(
                        job: QuotaRefreshHeader(
                            id: "qr-snap",
                            status: "completed",
                            total: 4,
                            completed: 4,
                            started_at: "2026-11-17T08:22:05Z",
                            completed_at: "2026-11-17T08:22:11Z",
                            items: []
                        ),
                        onDismiss: {}
                    )
                    .padding(12)
                },
                size: CGSize(width: 560, height: 64),
                dark: dark,
                outputURL: baseURL.appendingPathComponent("m2_quota_refresh_bar_\(suffix).png")
            )
            try SnapshotRenderUtility.renderPNG(
                view: ZStack(alignment: .topLeading) {
                    DS.surface
                    UsageCellView(
                        account: acc4,
                        store: store,
                        nativeUsage: NativeUsageReader(),
                        onOpenKeyQuotaSettings: { _ in }
                    )
                    .padding(14)
                },
                size: CGSize(width: 280, height: 140),
                dark: dark,
                outputURL: baseURL.appendingPathComponent("m2_key_quota_cell_\(suffix).png")
            )
            try SnapshotRenderUtility.renderPNG(
                view: QuickPanelRootView(store: store),
                size: CGSize(width: 420, height: 294),
                dark: dark,
                outputURL: baseURL.appendingPathComponent("m2_quick_panel_\(suffix).png")
            )
            try await SnapshotRenderUtility.renderPNGAsync(
                view: ZStack { DS.backdrop; TestDialogSheet(account: acc1, store: store, onClose: {}) }
                    .frame(width: 620, height: 280),
                size: CGSize(width: 620, height: 280),
                dark: dark,
                outputURL: baseURL.appendingPathComponent("m2_test_dialog_\(suffix).png")
            )
            try SnapshotRenderUtility.renderPNG(
                view: ZStack { DS.backdrop; AccountCreationSheet(store: store, onClose: {}) }
                    .frame(width: 720, height: 780),
                size: CGSize(width: 720, height: 780),
                dark: dark,
                outputURL: baseURL.appendingPathComponent("m2_creation_dialog_\(suffix).png")
            )
            var routedDraft = AccountCreationFormDraft()
            routedDraft.applyPlatformDefaults(for: "opencode_go", authType: "apikey")
            routedDraft.name = "OpenCode 路由账号"
            routedDraft.mappings = Array(routedDraft.mappings.prefix(2))
            routedDraft.setValue("credentials.temp_unschedulable_enabled", .bool(true))
            routedDraft.pauseRules = [PauseRuleDraft(keywords: "rate limit, overloaded", description: "上游限流")]
            try SnapshotRenderUtility.renderPNG(
                view: ZStack { DS.backdrop; AccountCreationFieldsPreview(draft: routedDraft) }
                    .frame(width: 720, height: 1500),
                size: CGSize(width: 720, height: 1500),
                dark: dark,
                outputURL: baseURL.appendingPathComponent("m2_creation_routing_fields_\(suffix).png")
            )
            try await SnapshotRenderUtility.renderPNGAsync(
                view: ZStack { DS.backdrop; KeyQuotaSettingsSheet(store: store, targetAccount: nil, onClose: {}) }
                    .frame(width: 560, height: 320),
                size: CGSize(width: 560, height: 320),
                dark: dark,
                outputURL: baseURL.appendingPathComponent("m2_key_quota_settings_\(suffix).png")
            )
            try await SnapshotRenderUtility.renderPNGAsync(
                view: ZStack { DS.backdrop; ModelTestSheet(account: acc1, store: store, onClose: {}) }
                    .frame(width: 680, height: 860),
                size: CGSize(width: 680, height: 860),
                dark: dark,
                outputURL: baseURL.appendingPathComponent("m2_model_test_dialog_\(suffix).png")
            )
            try await SnapshotRenderUtility.renderPNGAsync(
                view: ZStack { DS.backdrop; AccountSettingsSheet(account: acc1, store: store, initialTab: .whitelist, onClose: {}) }
                    .frame(width: 680, height: 860),
                size: CGSize(width: 680, height: 860),
                dark: dark,
                outputURL: baseURL.appendingPathComponent("m2_account_settings_dialog_\(suffix).png")
            )
            try await SnapshotRenderUtility.renderPNGAsync(
                view: ZStack { DS.backdrop; AccountTemplatesSheet(store: store, targetAccount: acc1, onClose: {}) }
                    .frame(width: 820, height: 860),
                size: CGSize(width: 820, height: 860),
                dark: dark,
                outputURL: baseURL.appendingPathComponent("m2_account_templates_dialog_\(suffix).png")
            )
            try await SnapshotRenderUtility.renderPNGAsync(
                view: ZStack { DS.backdrop; ModelDetectionSheet(account: acc1, store: store, onClose: {}) }
                    .frame(width: 640, height: 860),
                size: CGSize(width: 640, height: 860),
                dark: dark,
                outputURL: baseURL.appendingPathComponent("m2_model_detection_dialog_\(suffix).png")
            )
            try await SnapshotRenderUtility.renderPNGAsync(
                view: ZStack { DS.backdrop; KeepaliveSheet(account: acc1, store: store, onClose: {}) }
                    .frame(width: 600, height: 860),
                size: CGSize(width: 600, height: 860),
                dark: dark,
                outputURL: baseURL.appendingPathComponent("m2_keepalive_dialog_\(suffix).png")
            )
            try SnapshotRenderUtility.renderPNG(
                view: ZStack { DS.backdrop; DeleteAccountsSheet(accounts: [acc1, acc2], store: store, onDeleted: { _ in }, onClose: {}) }
                    .frame(width: 600, height: 860),
                size: CGSize(width: 600, height: 860),
                dark: dark,
                outputURL: baseURL.appendingPathComponent("m2_delete_dialog_\(suffix).png")
            )
            let sampleErr = try JSONDecoder().decode(
                OpsError.self,
                from: Data("""
                {
                  "id": 9002,
                  "created_at": "2026-11-17T08:22:11Z",
                  "status_code": 429,
                  "upstream_status_code": 429,
                  "account_id": 101,
                  "account_name": "Codex · 主力",
                  "group_id": 1,
                  "group_name": "Codex",
                  "model": "gpt-5.4",
                  "requested_model": "gpt-5.4",
                  "upstream_model": "gpt-5.4-2026",
                  "provider_error_code": "usage_limit_reached",
                  "message": "You have reached your 7d usage limit.",
                  "request_id": "req_demo_1234567890abcdef",
                  "content": "{\\n  \\"error\\": {\\n    \\"code\\": \\"usage_limit_reached\\",\\n    \\"resets_at\\": 1795400000\\n  }\\n}"
                }
                """.utf8)
            )
            try SnapshotRenderUtility.renderPNG(
                view: ErrorDetailDrawerView(error: sampleErr, busy: false, account: acc1, store: store, onClose: {}),
                size: CGSize(width: 1310, height: 860),
                dark: dark,
                outputURL: baseURL.appendingPathComponent("m2_error_drawer_\(suffix).png")
            )
        }
    }

    @Test("AccountsPageSession, AppStore.recoverAccount, dialog lifecycles, effective usage peak sort, and O(1) NativeUsageReader queue")
    @MainActor
    func connectionIsolationQuotaRefreshDialogLifecycleAndUsageSort() async throws {
        // 1. AccountsPageSession resets selection, batch, and quota refresh on connection switch,
        //    and separates local GET failure from server running status so the button never bricks.
        let store = AppStore()
        defer {
            store.stop()
            RustBridge.shared.setMockHandler(nil)
        }
        let accA = Account(id: 101, name: "InstanceA-Codex", version: "v1", operation_versions: ["recover": "v1", "test": "v1"])
        let accB = Account(id: 101, name: "InstanceB-Codex", version: "v2", operation_versions: ["recover": "v2", "test": "v2"])
        store.applyViewState(
            ViewState(
                connection_revision: 1,
                connected: true,
                online: true,
                snapshot: Snapshot(observed_at: "2026-11-20T00:00:00Z", accounts: [accA]),
                preferences: Preferences(base_url: "https://a.example.invalid/sub2ops")
            )
        )
        let session = AccountsPageSession()
        session.bindConnection(store.connectionKey, liveAccountIds: [101])
        session.selectedIds = [101]
        session.connectionBatch = OperationBatch(batch_id: "b-a", items: [], pending: 1)

        // Initial GET /quota-refresh failure records quotaQueryError without disabling the button
        let quotaMode = OSAllocatedUnfairLock(initialState: "fail-first")
        let recoverGate = OSAllocatedUnfairLock<CheckedContinuation<String, Never>?>(initialState: nil)
        RustBridge.shared.setMockHandler { _, payload in
            if payload.contains("/quota-refresh") {
                let mode = quotaMode.withLock { $0 }
                if mode == "fail-first" {
                    throw RustBridgeError("连接暂时中断")
                }
                if mode == "running-then-fail" {
                    if payload.contains("\"method\":\"POST\"") {
                        return #"{"id":"qr-1","status":"running","total":2,"completed":0,"started_at":"2026-11-20T00:00:00Z","completed_at":null,"items":[]}"#
                    }
                    throw RustBridgeError("轮询读取失败")
                }
                return #"{"id":"qr-2","status":"completed","total":2,"completed":2,"started_at":"2026-11-20T00:00:00Z","completed_at":"2026-11-20T00:00:05Z","items":[]}"#
            }
            if payload.contains("/accounts/101/operations") {
                return await withCheckedContinuation { cont in
                    recoverGate.withLock { $0 = cont }
                }
            }
            if payload.contains("/account-operations") {
                return #"{"pending":0,"items":[]}"#
            }
            return "{}"
        }
        await session.syncQuotaRefresh(online: true, connectionKey: store.connectionKey, store: store, retryDelayMs: 5)
        #expect(!session.quotaQueryError.isEmpty)
        #expect(!session.isQuotaRefreshDisabled(online: true))

        // POST /quota-refresh -> running, followed by first GET failure: button becomes clickable again once local GET fails
        quotaMode.withLock { $0 = "running-then-fail" }
        await session.triggerQuotaRefresh(store: store, retryDelayMs: 5)
        let deadline = ContinuousClock.now + .seconds(2)
        while session.quotaQueryError.isEmpty && ContinuousClock.now < deadline {
            try await Task.sleep(for: .milliseconds(10))
        }
        #expect(session.isServerQuotaJobActive)
        #expect(!session.quotaQueryError.isEmpty)
        #expect(!session.isQuotaRefreshDisabled(online: true))

        // Retry POST /quota-refresh while quotaJob is still `running`: if POST fails, button must remain
        // clickable (`quotaQueryError` non-empty) AND polling must resume so recovery completes!
        quotaMode.withLock { $0 = "fail-first" }
        await session.triggerQuotaRefresh(store: store, retryDelayMs: 5)
        #expect(session.isServerQuotaJobActive)
        #expect(!session.quotaQueryError.isEmpty)
        #expect(!session.isQuotaRefreshDisabled(online: true))
        quotaMode.withLock { $0 = "completed-after-retry" }
        while session.isServerQuotaJobActive && ContinuousClock.now < deadline {
            try await Task.sleep(for: .milliseconds(10))
        }
        #expect(session.quotaJob?.status == "completed")
        #expect(session.quotaQueryError.isEmpty)

        // Start recoverAccount on instance A, then switch to instance B and lock id=101 on B;
        // A's late defer must NOT clear B's busyRecoverAccountIds!
        let recoverA = Task { await store.recoverAccount(accA) }
        while recoverGate.withLock({ $0 == nil }) && ContinuousClock.now < deadline {
            try await Task.sleep(for: .milliseconds(5))
        }
        quotaMode.withLock { $0 = "completed-b" }
        store.applyViewState(
            ViewState(
                connection_revision: 2,
                connected: true,
                online: true,
                snapshot: Snapshot(observed_at: "2026-11-20T00:01:00Z", accounts: [accB]),
                preferences: Preferences(base_url: "https://b.example.invalid/sub2ops")
            )
        )
        session.bindConnection(store.connectionKey, liveAccountIds: [101])
        #expect(session.selectedIds.isEmpty && session.connectionBatch == nil && session.quotaJob == nil)

        store.busyRecoverAccountIds.insert(101)
        recoverGate.withLock { $0 }?.resume(returning: #"{"id":"op-rec-a","account_id":101,"account_name":"InstanceA-Codex","action":"recover","status":"completed"}"#)
        await recoverA.value
        #expect(store.busyRecoverAccountIds.contains(101))
        store.busyRecoverAccountIds.removeAll()

        // Instance B re-queries /quota-refresh cleanly
        await session.syncQuotaRefresh(online: true, connectionKey: store.connectionKey, store: store, retryDelayMs: 5)
        #expect(session.quotaJob?.id == "qr-2" && session.quotaQueryError.isEmpty)

        // 2. DialogTaskLifecycle blocks late replies after close from starting polling and isolates model loads from task generation
        let modelLifecycle = DialogTaskLifecycle()
        modelLifecycle.open(connectionKey: store.connectionKey)
        let modelGen = modelLifecycle.generation
        modelLifecycle.close()
        #expect(!modelLifecycle.canContinue(generation: modelGen, connectionKey: store.connectionKey))
        var modelPolled = false
        modelLifecycle.startTask(jobId: "mt-late", connectionKey: store.connectionKey) { _ in
            modelPolled = true
        }
        try await Task.sleep(for: .milliseconds(20))
        #expect(!modelPolled)

        // stopTask on a closed lifecycle must NOT reopen it, and stopTask for an old jobId must NOT cancel a newer job
        modelLifecycle.stopTask(jobId: "mt-late", connectionKey: store.connectionKey)
        #expect(!modelLifecycle.isOpen)
        modelLifecycle.open(connectionKey: store.connectionKey)
        modelLifecycle.startTask(jobId: "mt-new", connectionKey: store.connectionKey) { _ in
            try? await Task.sleep(for: .milliseconds(200))
        }
        let activeNewGen = modelLifecycle.generation
        modelLifecycle.stopTask(jobId: "mt-old", connectionKey: store.connectionKey)
        #expect(modelLifecycle.isOpen && modelLifecycle.activeJobId == "mt-new")
        #expect(modelLifecycle.canContinue(generation: activeNewGen, connectionKey: store.connectionKey, jobId: "mt-new"))
        modelLifecycle.stopTask(jobId: "mt-new", connectionKey: store.connectionKey)
        #expect(modelLifecycle.isOpen && modelLifecycle.activeJobId == nil)
        modelLifecycle.close()

        let testLifecycle = DialogTaskLifecycle()
        testLifecycle.open(connectionKey: store.connectionKey)
        var testContinuedAfterClose = false
        testLifecycle.startTask(connectionKey: store.connectionKey) { gen in
            try? await Task.sleep(for: .milliseconds(25))
            if testLifecycle.canContinue(generation: gen, connectionKey: store.connectionKey) {
                testContinuedAfterClose = true
            }
        }
        testLifecycle.close()
        try await Task.sleep(for: .milliseconds(40))
        #expect(!testContinuedAfterClose)

        // Starting a test (`startTask`) while `loadModels` is in flight must NOT leave `loadingModels` stuck true
        let modelsGate = OSAllocatedUnfairLock<CheckedContinuation<String, Never>?>(initialState: nil)
        let initialQuotaGate = OSAllocatedUnfairLock<CheckedContinuation<String, Never>?>(initialState: nil)
        RustBridge.shared.setMockHandler { _, payload in
            if payload.contains("/accounts/101/models") {
                return await withCheckedContinuation { cont in
                    modelsGate.withLock { $0 = cont }
                }
            }
            if payload.contains("/quota-refresh") {
                if payload.contains("\"method\":\"POST\"") {
                    return #"{"id":"qr-race","status":"running","total":3,"completed":1,"started_at":"2026-11-20T00:02:00Z","completed_at":null,"items":[]}"#
                }
                return await withCheckedContinuation { cont in
                    initialQuotaGate.withLock { $0 = cont }
                }
            }
            return "{}"
        }
        testLifecycle.open(connectionKey: store.connectionKey)
        let modelLoadTask = Task {
            await testLifecycle.loadModels(
                accountId: 101,
                refresh: true,
                online: true,
                connectionKey: store.connectionKey,
                errorPrefix: "模型列表读取失败："
            )
        }
        while modelsGate.withLock({ $0 == nil }) && ContinuousClock.now < deadline {
            try await Task.sleep(for: .milliseconds(5))
        }
        #expect(testLifecycle.loadingModels)

        // User clicks Start Test before model list finishes -> increments `testLifecycle.generation`
        var runFinished = false
        testLifecycle.startTask(connectionKey: store.connectionKey) { _ in
            runFinished = true
        }
        while !runFinished && ContinuousClock.now < deadline {
            try await Task.sleep(for: .milliseconds(5))
        }
        modelsGate.withLock { let c = $0; $0 = nil; return c }?.resume(
            returning: #"[{"id":"gpt-6-luna","display_name":"GPT-6 Luna"}]"#
        )
        _ = await modelLoadTask.value
        #expect(!testLifecycle.loadingModels)
        #expect(testLifecycle.models.map(\.id) == ["gpt-6-luna"])
        testLifecycle.close()

        // Starting/stopping polling on DialogTaskLifecycle while `loadModels` is in flight must NOT strand `loadingModels`
        modelLifecycle.open(connectionKey: store.connectionKey)
        let mtModelLoadTask = Task {
            await modelLifecycle.loadModels(
                accountId: 101,
                refresh: true,
                online: true,
                connectionKey: store.connectionKey
            )
        }
        while modelsGate.withLock({ $0 == nil }) && ContinuousClock.now < deadline {
            try await Task.sleep(for: .milliseconds(5))
        }
        #expect(modelLifecycle.loadingModels)
        modelLifecycle.startTask(jobId: "mt-live", connectionKey: store.connectionKey) { _ in }
        modelLifecycle.stopTask(jobId: "mt-live", connectionKey: store.connectionKey)
        modelsGate.withLock { let c = $0; $0 = nil; return c }?.resume(
            returning: #"[{"id":"gpt-6-sol","display_name":"GPT-6 Sol"}]"#
        )
        let loadedModels = await mtModelLoadTask.value
        #expect(!modelLifecycle.loadingModels)
        #expect(loadedModels?.map(\.id) == ["gpt-6-sol"])
        modelLifecycle.close()

        // Stale initial GET /quota-refresh (`idle`) arriving AFTER manual POST /quota-refresh (`running`)
        // on the same connection epoch must NOT overwrite `quotaJob` or stop polling.
        let raceSession = AccountsPageSession()
        raceSession.bindConnection(store.connectionKey, liveAccountIds: [101])
        let initialSyncTask = Task {
            await raceSession.syncQuotaRefresh(
                online: true,
                connectionKey: store.connectionKey,
                store: store,
                retryDelayMs: 5
            )
        }
        while initialQuotaGate.withLock({ $0 == nil }) && ContinuousClock.now < deadline {
            try await Task.sleep(for: .milliseconds(5))
        }
        let staleInitialCont = initialQuotaGate.withLock { let c = $0; $0 = nil; return c }
        await raceSession.triggerQuotaRefresh(store: store, retryDelayMs: 5)
        #expect(raceSession.quotaJob?.id == "qr-race" && raceSession.isServerQuotaJobActive)

        // Resolve stale initial GET as `idle`: must be ignored, and active polling must proceed to next GET!
        staleInitialCont?.resume(
            returning: #"{"id":"","status":"idle","total":0,"completed":0,"started_at":null,"completed_at":null,"items":[]}"#
        )
        await initialSyncTask.value
        #expect(raceSession.quotaJob?.id == "qr-race" && raceSession.isServerQuotaJobActive)

        // Offline -> online blip while `quotaJob` is `running` must re-sync GET /quota-refresh on reconnect
        // instead of leaving `quotaPollTask == nil` and permanently locking `isQuotaRefreshDisabled`.
        await raceSession.syncQuotaRefresh(
            online: false,
            connectionKey: store.connectionKey,
            store: store,
            retryDelayMs: 5
        )
        if let abandonedPollCont = initialQuotaGate.withLock({ let c = $0; $0 = nil; return c }) {
            abandonedPollCont.resume(
                returning: #"{"id":"qr-race","status":"running","total":3,"completed":1,"started_at":"2026-11-20T00:02:00Z","completed_at":null,"items":[]}"#
            )
        }
        let reconnectSyncTask = Task {
            await raceSession.syncQuotaRefresh(
                online: true,
                connectionKey: store.connectionKey,
                store: store,
                retryDelayMs: 5
            )
        }
        while initialQuotaGate.withLock({ $0 == nil }) && ContinuousClock.now < deadline {
            try await Task.sleep(for: .milliseconds(5))
        }
        initialQuotaGate.withLock { let c = $0; $0 = nil; return c }?.resume(
            returning: #"{"id":"qr-race","status":"completed","total":3,"completed":3,"started_at":"2026-11-20T00:02:00Z","completed_at":"2026-11-20T00:02:05Z","items":[]}"#
        )
        await reconnectSyncTask.value
        #expect(raceSession.quotaJob?.status == "completed")
        #expect(!raceSession.isQuotaRefreshDisabled(online: true))

        // 3. AccountSortStore(.usage) uses merged NativeUsageReader peak instead of stale snapshot windows,
        //    and NativeUsageReader deduplicates queued IDs & prioritizes single-account refresh
        let requestedUsageIds = OSAllocatedUnfairLock<[Int]>(initialState: [])
        RustBridge.shared.setMockHandler { _, payload in
            if let range = payload.range(of: #"/accounts/(\d+)/usage"#, options: .regularExpression) {
                let path = String(payload[range])
                let id = Int(path.split(separator: "/")[1]) ?? 0
                requestedUsageIds.withLock { $0.append(id) }
                let pct = (id == 202) ? 92.0 : 15.0
                return """
                {"branch":"oauth","native_read":true,"actions":[],"windows":[{"key":"5h","label":"5h","used_percent":\(pct),"reset_at":null,"status":"known","source":"native"}]}
                """
            }
            return "{}"
        }
        let reader = NativeUsageReader()
        reader.bindConnection("https://b.example.invalid:true:2")
        let snapHigh = Account(
            id: 201,
            name: "Snapshot-60",
            usage: UsageSummary(
                branch: "oauth",
                windows: [UsageWindow(key: "5h", label: "5h", used_percent: 60, reset_at: nil)],
                native_read: false
            )
        )
        let nativeHigher = Account(
            id: 202,
            name: "Native-92",
            operation_versions: ["usage": "u1"],
            usage: UsageSummary(branch: "oauth", windows: [], native_read: true)
        )
        reader.enqueueIfNeeded(accounts: [nativeHigher], online: true)
        reader.enqueueIfNeeded(accounts: [nativeHigher], online: true)
        while reader.isLoading(accountId: 202) && ContinuousClock.now < deadline {
            try await Task.sleep(for: .milliseconds(5))
        }
        #expect(requestedUsageIds.withLock { $0 } == [202])
        #expect(reader.error(for: nativeHigher) == nil)

        let resolvedHigh = reader.resolvedUsage(for: snapHigh)
        let resolvedNative = reader.resolvedUsage(for: nativeHigher)
        #expect(resolvedHigh?.windows.first?.used_percent == 60)
        #expect(resolvedNative?.windows.first?.used_percent == 92)

        // Legacy persisted AccountSortOption values ("usage" / "name") fall back cleanly to .recent
        let legacyUsage = try JSONDecoder().decode(
            AccountSortOption.self,
            from: Data(#"{"key":"usage","ascending":false}"#.utf8)
        )
        #expect(legacyUsage.key == .recent)
        let legacyName = try JSONDecoder().decode(
            AccountSortOption.self,
            from: Data(#"{"key":"name","ascending":true}"#.utf8)
        )
        #expect(legacyName.key == .recent)
    }

    @Test("RFC 3986 query encoding, trailing slash trimming, TPS formatting, status labels and usage_windows optional decode")
    @MainActor
    func coreFormattingAndDecodeRegressions() throws {
        #expect("abc+def=1&2/3%4 5".rfc3986QueryEncoded == "abc%2Bdef%3D1%262%2F3%254%205")
        #expect("https://example.invalid/api///".trimmingTrailingSlashes() == "https://example.invalid/api")
        #expect("///".trimmingTrailingSlashes() == "")

        #expect(OperationStore.statusLabel("queued") == "排队中")
        #expect(OperationStore.statusLabel("running") == "执行中")
        #expect(OperationStore.statusLabel("checking") == "核对中")
        #expect(OperationStore.statusLabel("completed") == "已完成")
        #expect(OperationStore.statusLabel("failed") == "失败")
        #expect(OperationStore.statusLabel("cancelled") == "已取消")
        #expect(OperationStore.statusLabel("needs_confirmation") == "待核对")
        #expect(OperationStore.statusLabel("superseded") == "已覆盖")

        let recordJson = Data(#"{"id":1,"output_tokens":155,"duration_ms":1000,"request_type":"stream"}"#.utf8)
        let record = try JSONDecoder().decode(UsageRecord.self, from: recordJson)
        #expect(RecordFormatting.outputRate(record) == "155.00 tok/s")

        // Omitted usage_windows (post-cutover server) decodes cleanly and uses usage.windows
        let modernJson = Data(#"""
        {
          "id": 9,
          "name": "Modern",
          "priority": 1,
          "platform": "openai",
          "type": "oauth",
          "schedulable": true,
          "available": true,
          "group_ids": [],
          "blockers": [],
          "version": "v1",
          "operation_versions": {},
          "usage": {
            "branch": "oauth",
            "windows": [{"key": "5h", "label": "5h", "status": "ok", "source": "upstream", "used_percent": 42}],
            "actions": []
          }
        }
        """#.utf8)
        let modernAcc = try JSONDecoder().decode(Account.self, from: modernJson)
        #expect(modernAcc.usage_windows == nil)
        #expect(modernAcc.resolvedUsageWindows.map(\.used_percent) == [42])

        // Legacy payload with only usage_windows still works
        let legacyJson = Data(#"""
        {
          "id": 10,
          "name": "Legacy",
          "priority": 1,
          "platform": "openai",
          "type": "oauth",
          "schedulable": true,
          "available": true,
          "group_ids": [],
          "blockers": [],
          "version": "v1",
          "operation_versions": {},
          "usage_windows": [{"key": "5h", "label": "5h", "status": "ok", "source": "upstream", "used_percent": 77}]
        }
        """#.utf8)
        let legacyAcc = try JSONDecoder().decode(Account.self, from: legacyJson)
        #expect(legacyAcc.resolvedUsageWindows.map(\.used_percent) == [77])

        // Expired rate limit countdown yields "等待状态刷新"
        let past = ISO8601DateFormatter().string(from: Date().addingTimeInterval(-10))
        #expect(UsageFormatting.countdownString(until: past) == "等待状态刷新")
    }

    @Test("UsageCellView fast-read /key-quota + fallback, deduplicated /quota-refresh, consolidated refresh, and Escape dirty/running modal guards")
    @MainActor
    func fastReadQuotaRefreshDeduplicationAndDialogEscapeGuards() async throws {
        // 1. Pure ModelTestSheet selectedModel priority: policy.model_id -> latest.requested_model -> models.first
        let models = [
            ModelOption(id: "gpt-first", display_name: "GPT First"),
            ModelOption(id: "gpt-latest", display_name: "GPT Latest"),
            ModelOption(id: "gpt-policy", display_name: "GPT Policy"),
        ]
        #expect(
            ModelTestSheet.resolveSelectedModel(
                models: models,
                policyModelId: "gpt-policy",
                latestRequestedModel: "gpt-latest"
            ) == "gpt-policy"
        )
        #expect(
            ModelTestSheet.resolveSelectedModel(
                models: models,
                policyModelId: "missing-model",
                latestRequestedModel: "gpt-latest"
            ) == "gpt-latest"
        )
        #expect(
            ModelTestSheet.resolveSelectedModel(
                models: models,
                policyModelId: nil,
                latestRequestedModel: "missing-latest"
            ) == "gpt-first"
        )

        // 2. UsageCellView.runManualQueryUsage: fast-read `/accounts/{id}/key-quota` without `/usage`,
        //    automatic fallback to `/usage` on 404, and single consolidated `refresh` command
        let store = AppStore()
        defer {
            store.stop()
            RustBridge.shared.setMockHandler(nil)
        }
        let apiKeyAcc = Account(
            id: 301,
            name: "Relay-Key",
            platform: "openai",
            type: "apikey",
            version: "v1",
            operation_versions: ["usage": "u1"],
            usage: UsageSummary(branch: "apikey", actions: ["query_usage"], native_read: true)
        )
        let oauthNativeAcc = Account(
            id: 302,
            name: "Claude-OAuth",
            platform: "anthropic",
            type: "oauth",
            recoverable: true,
            version: "v1",
            operation_versions: ["usage": "u1", "recover": "r1"],
            usage: UsageSummary(branch: "native", actions: ["query_usage"], native_read: true),
            degradation_mark: DegradationMarkRecord(marked: false, marked_at: nil, version: "dm1", error: nil)
        )
        store.applyViewState(
            ViewState(
                connection_revision: 1,
                snapshot_revision: 10,
                connected: true,
                online: true,
                snapshot: Snapshot(observed_at: "2026-11-30T00:00:00Z", accounts: [apiKeyAcc, oauthNativeAcc]),
                preferences: Preferences(base_url: "https://fast.example.invalid/sub2ops"),
                key_quota_fast_read: true,
                operation_long_poll: true
            )
        )

        let keyQuota404 = OSAllocatedUnfairLock(initialState: false)
        let usageGetIds = OSAllocatedUnfairLock<[Int]>(initialState: [])
        let keyQuotaGetIds = OSAllocatedUnfairLock<[Int]>(initialState: [])
        let refreshCalls = OSAllocatedUnfairLock<Int>(initialState: 0)

        RustBridge.shared.setMockHandler { cmd, payload in
            if cmd == "refresh" {
                refreshCalls.withLock { $0 += 1 }
                return "null"
            }
            guard let data = payload.data(using: .utf8),
                  let req = try? JSONDecoder().decode([String: JSONValue].self, from: data),
                  let path = req["path"]?.stringValue
            else {
                return "{}"
            }
            let method = req["method"]?.stringValue ?? "GET"
            if method == "POST" && path.hasSuffix("/operations") {
                let accId = path.contains("/301/") ? 301 : 302
                return """
                {"id":"op-\(accId)","account_id":\(accId),"account_name":"Acc","action":"usage","status":"completed","requested":{},"result":{"verified":true,"message":"ok"}}
                """
            }
            if method == "GET" && path == "/accounts/301/key-quota" {
                keyQuotaGetIds.withLock { $0.append(301) }
                if keyQuota404.withLock({ $0 }) {
                    throw RustBridgeError(
                        failure: BridgeFailure(code: "http_error", status: 404, message: "Not Found [404]", request_id: nil)
                    )
                }
                return """
                {"account_id":301,"key_quota":{"state":"ok","stale":false,"plans":[{"name":"钱包余额","remaining":88.5,"used":11.5,"total":100.0,"unit":"USD","unlimited":false,"reset_at":null}],"subscriptions":[]}}
                """
            }
            if method == "GET", path == "/accounts/301/usage" || path == "/accounts/302/usage" {
                let accId = path.contains("/301/") ? 301 : 302
                usageGetIds.withLock { $0.append(accId) }
                return """
                {"branch":"apikey","native_read":true,"actions":["query_usage"],"windows":[],"key_quota":{"state":"ok","stale":false,"plans":[{"name":"回退余额","remaining":42.0,"used":8.0,"total":50.0,"unit":"USD","unlimited":false,"reset_at":null}],"subscriptions":[]}}
                """
            }
            if method == "POST" && path == "/quota-refresh" {
                return """
                {"id":"qr-dedup","status":"completed","total":1,"completed":1,"started_at":"2026-11-30T00:00:00Z","completed_at":"2026-11-30T00:00:01Z","items":[{"account_id":302,"account_name":"Claude-OAuth","platform":"anthropic","status":"success","usage":{"branch":"native","native_read":true,"actions":["query_usage"],"windows":[{"key":"5h","label":"5h","used_percent":33,"reset_at":null,"status":"known","source":"native"}]}}]}
                """
            }
            return "{}"
        }

        let reader = NativeUsageReader()
        reader.bindConnection(store.connectionKey)

        // 2a. Fast read hits `/accounts/301/key-quota` and does NOT hit `/accounts/301/usage`
        try await UsageCellView.runManualQueryUsage(account: apiKeyAcc, store: store, nativeUsage: reader)
        try await Task.sleep(for: .milliseconds(20))
        #expect(keyQuotaGetIds.withLock { $0 } == [301])
        #expect(usageGetIds.withLock { $0 }.isEmpty)
        #expect(reader.resolvedUsage(for: apiKeyAcc)?.key_quota?.plans.first?.remaining == 88.5)
        #expect(refreshCalls.withLock { $0 } == 1)

        // 2b. HTTP 404 on `/accounts/301/key-quota` falls back cleanly to `/accounts/301/usage`
        keyQuota404.withLock { $0 = true }
        try await UsageCellView.runManualQueryUsage(account: apiKeyAcc, store: store, nativeUsage: reader)
        let deadline = ContinuousClock.now + .seconds(2)
        while reader.isLoading(accountId: 301) && ContinuousClock.now < deadline {
            try await Task.sleep(for: .milliseconds(5))
        }
        #expect(usageGetIds.withLock { $0 } == [301])
        #expect(reader.resolvedUsage(for: apiKeyAcc)?.key_quota?.plans.first?.remaining == 42.0)

        // 2c. Single consolidated refresh in recoverAccount & DegradationMarkActions.toggle
        let beforeRecoverRefreshes = refreshCalls.withLock { $0 }
        await store.recoverAccount(oauthNativeAcc)
        try await Task.sleep(for: .milliseconds(25))
        #expect(refreshCalls.withLock { $0 } == beforeRecoverRefreshes + 1)

        let beforeDegradationRefreshes = refreshCalls.withLock { $0 }
        await DegradationMarkActions.toggle(account: oauthNativeAcc, store: store)
        try await Task.sleep(for: .milliseconds(25))
        #expect(refreshCalls.withLock { $0 } == beforeDegradationRefreshes + 1)

        // 3. triggerQuotaRefresh only runs supplementary nativeUsage for non-OAuth native_read accounts (301),
        //    never duplicating `/accounts/302/usage` on OAuth accounts covered by `/quota-refresh`
        usageGetIds.withLock { $0.removeAll() }
        let pageSession = AccountsPageSession()
        await pageSession.triggerQuotaRefresh(store: store, nativeUsage: reader, retryDelayMs: 5)
        while reader.isLoading(accountId: 301) && ContinuousClock.now < deadline {
            try await Task.sleep(for: .milliseconds(5))
        }
        #expect(usageGetIds.withLock { $0 } == [301])
        #expect(reader.resolvedUsage(for: oauthNativeAcc)?.windows.first?.used_percent == 33)

        // 4. Escape dirty-draft confirmation & ModelTestSheet running Escape block in a live AppKit key window
        #expect(LinearModalDismissPolicy.resolve(busy: true, confirmDiscard: false, isDirty: true) == .ignore)
        #expect(LinearModalDismissPolicy.resolve(busy: false, confirmDiscard: false, isDirty: true) == .showConfirmOverlay)
        #expect(LinearModalDismissPolicy.resolve(busy: false, confirmDiscard: true, isDirty: true) == .cancelConfirmOverlay)
        #expect(LinearModalDismissPolicy.resolve(busy: false, confirmDiscard: false, isDirty: false) == .close)

        final class KeyableTestWindow: NSWindow {
            override var canBecomeKey: Bool { true }
        }
        func hostKeyWindow<V: View>(_ view: V, size: CGSize) async -> NSWindow {
            SnapshotRenderUtility.ensureAppKit()
            let win = KeyableTestWindow(
                contentRect: CGRect(origin: .zero, size: size),
                styleMask: [.titled],
                backing: .buffered,
                defer: false
            )
            win.isReleasedWhenClosed = false
            let hosting = NSHostingView(rootView: view.frame(width: size.width, height: size.height))
            hosting.frame = CGRect(origin: .zero, size: size)
            win.contentView = hosting
            win.setFrameOrigin(CGPoint(x: -20000, y: -20000))
            win.makeKeyAndOrderFront(nil)
            hosting.layoutSubtreeIfNeeded()
            win.displayIfNeeded()
            try? await Task.sleep(for: .milliseconds(80))
            hosting.layoutSubtreeIfNeeded()
            win.displayIfNeeded()
            return win
        }
        func sendEscape(to window: NSWindow) async {
            if let down = NSEvent.keyEvent(
                with: .keyDown,
                location: .zero,
                modifierFlags: [],
                timestamp: ProcessInfo.processInfo.systemUptime,
                windowNumber: window.windowNumber,
                context: nil,
                characters: "\u{1b}",
                charactersIgnoringModifiers: "\u{1b}",
                isARepeat: false,
                keyCode: 53
            ) {
                window.sendEvent(down)
            } else {
                window.contentView?.doCommand(by: #selector(NSResponder.cancelOperation(_:)))
            }
            try? await Task.sleep(for: .milliseconds(60))
            window.contentView?.layoutSubtreeIfNeeded()
            window.displayIfNeeded()
        }
        func containsText(_ needle: String, in node: Any, depth: Int = 0) -> Bool {
            guard depth < 18 else { return false }
            if let proto = node as? any NSAccessibilityProtocol {
                if proto.accessibilityLabel()?.contains(needle) == true
                    || proto.accessibilityTitle()?.contains(needle) == true
                    || (proto.accessibilityValue() as? String)?.contains(needle) == true
                {
                    return true
                }
                for child in proto.accessibilityChildren() ?? [] {
                    if containsText(needle, in: child, depth: depth + 1) { return true }
                }
            }
            if let v = node as? NSView {
                if let cell = (v as? NSControl)?.cell, containsText(needle, in: cell, depth: depth + 1) {
                    return true
                }
                for sub in v.subviews where containsText(needle, in: sub, depth: depth + 1) {
                    return true
                }
            }
            return false
        }

        // 4a. ModelTestSheet with running latest job: Escape MUST be blocked while `isRunning == true`!
        let pollGate = OSAllocatedUnfairLock<CheckedContinuation<String, Never>?>(initialState: nil)
        RustBridge.shared.setMockHandler { _, payload in
            if payload.contains("/accounts/302/models") {
                return #"[{"id":"claude-4","display_name":"Claude 4"}]"#
            }
            if payload.contains("/accounts/302/model-detection") {
                return #"{"account_id":302,"version":"det-1","enabled":false,"schedule_mode":"smart","interval_minutes":60,"min_interval_minutes":5,"global_model_id":"claude-4","model_id":"claude-4","model_source":"global","status":"disabled"}"#
            }
            if payload.contains("/accounts/302/model-tests/latest") {
                return #"{"id":"0123456789abcdef0123456789abcdef","account_id":302,"status":"running","requested_model":"claude-4","engine":"lm_detector","planned_groups":1,"completed_groups":0,"concurrency":1,"groups":[]}"#
            }
            if payload.contains("/model-tests/0123456789abcdef0123456789abcdef") {
                return await withCheckedContinuation { cont in
                    pollGate.withLock { $0 = cont }
                }
            }
            return "{}"
        }
        var modelTestClosed = false
        let runningWin = await hostKeyWindow(
            ModelTestSheet(account: oauthNativeAcc, store: store, onClose: { modelTestClosed = true }),
            size: CGSize(width: 660, height: 760)
        )
        defer {
            pollGate.withLock { let c = $0; $0 = nil; return c }?.resume(
                returning: #"{"id":"0123456789abcdef0123456789abcdef","account_id":302,"status":"completed","requested_model":"claude-4","engine":"lm_detector","planned_groups":1,"completed_groups":1,"concurrency":1,"groups":[]}"#
            )
            SnapshotRenderUtility.teardownWindow(runningWin)
        }
        try await Task.sleep(for: .milliseconds(120))
        runningWin.contentView?.layoutSubtreeIfNeeded()
        await sendEscape(to: runningWin)
        #expect(!modelTestClosed)

        // 4b. Clean ProxyEditorSheet closes on first Escape; dirty ProxyEditorSheet opens confirm overlay on 1st Escape,
        //     cancels ONLY the confirm overlay on 2nd Escape, and closes on 3rd Escape once clean!
        let existingProxy = try JSONDecoder().decode(
            ProxyManagedRow.self,
            from: Data(#"{"id":5,"name":"HK-01","protocol":"socks5","host":"127.0.0.1","port":1080,"status":"active","username_set":false,"password_set":false,"account_count":0,"created_at":"2026-11-01T00:00:00Z","updated_at":"2026-11-01T00:00:00Z"}"#.utf8)
        )
        var cleanProxyClosed = false
        let cleanEditorWin = await hostKeyWindow(
            ProxyEditorSheet(row: existingProxy, online: true, onSaved: {}, onClose: { cleanProxyClosed = true }),
            size: CGSize(width: 540, height: 680)
        )
        defer { SnapshotRenderUtility.teardownWindow(cleanEditorWin) }
        cleanEditorWin.makeFirstResponder(nil)
        await sendEscape(to: cleanEditorWin)
        #expect(cleanProxyClosed)

        var proxyEditorClosed = false
        let editorWin = await hostKeyWindow(
            ProxyEditorSheet(row: existingProxy, online: true, onSaved: {}, onClose: { proxyEditorClosed = true }),
            size: CGSize(width: 540, height: 680)
        )
        defer { SnapshotRenderUtility.teardownWindow(editorWin) }
        func firstEditableField(in view: NSView) -> NSTextField? {
            if let tf = view as? NSTextField, tf.isEditable { return tf }
            for sub in view.subviews {
                if let found = firstEditableField(in: sub) { return found }
            }
            return nil
        }
        let nameField = editorWin.contentView.flatMap(firstEditableField(in:))
        #expect(nameField != nil)
        if let nameField {
            editorWin.makeFirstResponder(nameField)
            if let editor = nameField.currentEditor() as? NSTextView {
                editor.string = "HK-01-Edited"
                editor.didChangeText()
            }
            editorWin.makeFirstResponder(nil)
            try await Task.sleep(for: .milliseconds(60))
            editorWin.contentView?.layoutSubtreeIfNeeded()
        }
        // 1st Escape while dirty -> opens `confirmDiscard = true` without closing
        await sendEscape(to: editorWin)
        #expect(!proxyEditorClosed)

        // Restore clean value while `confirmDiscard` is still true: 2nd Escape must ONLY dismiss confirm overlay!
        if let nameField {
            editorWin.makeFirstResponder(nameField)
            if let editor = nameField.currentEditor() as? NSTextView {
                editor.string = "HK-01"
                editor.didChangeText()
            }
            editorWin.makeFirstResponder(nil)
            try await Task.sleep(for: .milliseconds(60))
            editorWin.contentView?.layoutSubtreeIfNeeded()
        }
        await sendEscape(to: editorWin)
        #expect(!proxyEditorClosed)

        // 3rd Escape (now confirmDiscard == false && isDirty == false) -> closes modal!
        await sendEscape(to: editorWin)
        #expect(proxyEditorClosed)

        // 5. Narrow window (960x860 -> horizontal scroll active): LazyVStack inside vertical ScrollView must virtualize offscreen rows!
        let manyAccounts = (1...100).map { idx in
            Account(
                id: 5000 + idx,
                name: String(format: "VirtRow-%03d", idx),
                priority: idx,
                platform: "openai",
                type: "oauth",
                status: "active",
                schedulable: true,
                recoverable: false,
                concurrency: 2,
                version: "v-\(idx)",
                last_called_at: String(format: "2026-11-17T08:%02d:00Z", max(0, 59 - min(59, idx - 1)))
            )
        }
        let virtStore = AppStore()
        defer { virtStore.stop() }
        virtStore.ready = true
        virtStore.page = .accounts
        virtStore.applyViewState(
            ViewState(
                connection_revision: 9,
                snapshot_revision: 1,
                connected: true,
                online: true,
                snapshot: Snapshot(
                    observed_at: "2026-11-17T08:59:59Z",
                    accounts: manyAccounts,
                    groups: []
                ),
                preferences: Preferences(base_url: "https://virt.example.invalid/sub2ops")
            )
        )
        let narrowWin = await hostKeyWindow(
            MainShellView(store: virtStore),
            size: CGSize(width: 960, height: 860)
        )
        defer { SnapshotRenderUtility.teardownWindow(narrowWin) }
        try await Task.sleep(for: .milliseconds(100))
        narrowWin.contentView?.layoutSubtreeIfNeeded()
        narrowWin.displayIfNeeded()

        func collectScrollViews(_ v: NSView) -> [NSScrollView] {
            var out: [NSScrollView] = []
            if let sv = v as? NSScrollView { out.append(sv) }
            for sub in v.subviews { out.append(contentsOf: collectScrollViews(sub)) }
            return out
        }
        func countTrackingAreas(_ v: NSView) -> Int {
            v.trackingAreas.count + v.subviews.reduce(0) { $0 + countTrackingAreas($1) }
        }
        let scrollViews = narrowWin.contentView.map(collectScrollViews) ?? []
        let hasFiniteVerticalViewport = scrollViews.contains { sv in
            let clipH = sv.contentView.bounds.height
            let docH = sv.documentView?.bounds.height ?? 0
            return clipH > 120 && clipH < 720 && docH > clipH + 200
        }
        #expect(hasFiniteVerticalViewport)
        // Non-virtualized 100 rows x ~12 hoverable controls would create >1,100 NSTrackingAreas; virtualized stays <250.
        let totalTrackingAreas = narrowWin.contentView.map(countTrackingAreas) ?? 0
        #expect(totalTrackingAreas > 0 && totalTrackingAreas < 250)

        // 6. QuotaRefreshBarView & AccountsPageSession: suppress stale finished job on cold sync, auto-dismiss after completion, and support manual dismiss + re-trigger cancellation
        let barSession = AccountsPageSession()
        let pollPhase = OSAllocatedUnfairLock(initialState: 0)
        RustBridge.shared.setMockHandler { _, payload in
            if payload.contains("/quota-refresh") {
                if payload.contains("\"method\":\"POST\"") {
                    let phase = pollPhase.withLock { $0 }
                    if phase == 1 {
                        return #"{"id":"qr-run-1","status":"running","total":4,"completed":1,"started_at":"2026-11-20T01:00:00Z","completed_at":null,"items":[]}"#
                    }
                    return #"{"id":"qr-run-2","status":"completed","total":4,"completed":4,"started_at":"2026-11-20T01:01:00Z","completed_at":"2026-11-20T01:01:02Z","items":[]}"#
                }
                let phase = pollPhase.withLock { $0 }
                if phase == 0 {
                    return #"{"id":"qr-stale","status":"completed","total":4,"completed":4,"started_at":"2026-11-20T00:10:00Z","completed_at":"2026-11-20T00:10:03Z","items":[]}"#
                }
                return #"{"id":"qr-run-1","status":"completed","total":4,"completed":4,"started_at":"2026-11-20T01:00:00Z","completed_at":"2026-11-20T01:00:03Z","items":[]}"#
            }
            return "null"
        }
        // Cold sync with an already-completed historical batch keeps `quotaJob` but suppresses `visibleQuotaJob`
        await barSession.syncQuotaRefresh(
            online: true,
            connectionKey: virtStore.connectionKey,
            store: virtStore,
            retryDelayMs: 5,
            autoDismissDelayMs: 40
        )
        #expect(barSession.quotaJob?.id == "qr-stale")
        #expect(barSession.visibleQuotaJob == nil)

        // Active refresh (`running` -> `completed`) displays progress, stays visible right on completion, then auto-dismisses
        pollPhase.withLock { $0 = 1 }
        await barSession.triggerQuotaRefresh(store: virtStore, retryDelayMs: 5, autoDismissDelayMs: 60)
        #expect(barSession.visibleQuotaJob?.id == "qr-run-1" && barSession.visibleQuotaJob?.status == "running")
        let barDeadline = ContinuousClock.now + .seconds(2)
        while barSession.quotaJob?.status == "running" && ContinuousClock.now < barDeadline {
            try await Task.sleep(for: .milliseconds(5))
        }
        #expect(barSession.quotaJob?.status == "completed")
        #expect(barSession.visibleQuotaJob?.id == "qr-run-1")
        while barSession.visibleQuotaJob != nil && ContinuousClock.now < barDeadline {
            try await Task.sleep(for: .milliseconds(10))
        }
        #expect(barSession.visibleQuotaJob == nil)
        #expect(barSession.quotaJob?.id == "qr-run-1")

        // Instant-completed refresh stays visible until either manual dismiss or auto-dismiss
        pollPhase.withLock { $0 = 2 }
        await barSession.triggerQuotaRefresh(store: virtStore, retryDelayMs: 5, autoDismissDelayMs: 5000)
        #expect(barSession.visibleQuotaJob?.id == "qr-run-2")
        var barDismissClicks = 0
        let barWin = SyntheticClick.host(
            QuotaRefreshBarView(job: barSession.visibleQuotaJob) {
                barDismissClicks += 1
                barSession.dismissQuotaBar()
            }
            .frame(width: 520),
            size: CGSize(width: 520, height: 48)
        )
        defer { SyntheticClick.teardown(barWin) }
        // Click the trailing 24x24 `xmark` button (`width - 12 - 12 = 496`, `y = 20`)
        SyntheticClick.click(barWin, at: CGPoint(x: 496, y: 20))
        #expect(barDismissClicks == 1)
        #expect(barSession.visibleQuotaJob == nil)
    }
}
}
