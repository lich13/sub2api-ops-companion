import Foundation
import os
import Testing
@testable import Sub2OpsMacOS

extension Sub2OpsMacOSTestRoot {
@Suite("Settlement preview and settling", .serialized)
@MainActor
struct SettlementSettleTests {
    private typealias Kit = SettlementCycleTestKit
    private typealias Gate = SettlementSettleGate

    /// A preview the server has just calculated, still valid.
    private nonisolated static func previewJSON(_ id: String = "pv-1", _ changes: [String: String] = [:]) -> String {
        var changes = changes
        changes["pv-0001"] = id
        changes["2026-03-01T08:10:00.000000"] = "2126-03-01T08:10:00.000000"
        return Kit.edited(SettlementFixtures.preview, changes)
    }

    private func preview(_ id: String = "pv-1", _ changes: [String: String] = [:]) throws -> SettlementPreview {
        try Kit.decode(Self.previewJSON(id, changes))
    }

    /// Without the imported bill of the fixture, so upstream records decide.
    private static let withoutBill = [
        #""bill":{"allocation_mode":"proportional""#: #""ignored":{"allocation_mode":"proportional""#,
    ]

    private func request(_ end: String?, ids: [Int] = [2001]) -> SettlementAutoPreview.Request {
        .init(ids: ids, expenseIds: [], end: end, revision: [3])
    }

    // MARK: - Can it be settled

    @Test("Settling is allowed only by the server's can_settle of every item")
    func canSettle() throws {
        #expect(Gate.isSettleable(try preview()))
        #expect(!Gate.isSettleable(try preview("pv-1", [#""data_quality":"complete","can_settle":true"#: #""data_quality":"complete","can_settle":false"#])))
        #expect(!Gate.isSettleable(try preview("pv-1", [#""can_settle":true,"creditor_name":"成员甲","digest""#: #""can_settle":false,"creditor_name":"成员甲","digest""#])))

        func reason(
            busy: Bool = false, draft: Bool = false, retrying: Bool = false, loading: Bool = false,
            preview: SettlementPreview?, error: String = ""
        ) -> String? {
            Gate.blockReason(
                busy: busy, hasBillDraft: draft, retrying: retrying, loading: loading, preview: preview, error: error
            )
        }
        let ready = try preview()
        #expect(reason(preview: ready) == nil)
        #expect(reason(busy: true, preview: ready) == "结算中…")
        #expect(reason(draft: true, preview: ready) == "请先预览并确认已修改的计费依据")
        #expect(reason(loading: true, preview: nil) == "正在核算分摊…")
        #expect(reason(preview: nil) == "请先完成核算")
        #expect(reason(preview: nil, error: "预览失败") == "预览失败")
        let blocked = try preview("pv-1", [#""can_settle":true"#: #""can_settle":false"#])
        #expect(reason(preview: blocked) == "请先确认起点、成本或账单")
        // The outcome of the last submission is unknown, so it may be repeated as it was.
        #expect(reason(retrying: true, loading: true, preview: nil) == nil)
        #expect(reason(draft: true, retrying: true, preview: ready) != nil)
    }

    @Test("Every reason an item is blocked is listed once, under its current name")
    func blockers() throws {
        let blocked = try preview("pv-1", [
            #""data_quality":"complete","can_settle":true"#: #""data_quality":"complete","can_settle":false"#,
            #""start_warning":null"#: #""start_warning":"周期起点未确认""#,
            #""cost_warning":null"#: #""cost_warning":"请先确认准确成本或导入上游账单""#,
        ])
        #expect(Gate.blockers(blocked) { _ in "改名账号" } == [
            "改名账号：周期起点未确认；请先确认准确成本或导入上游账单；消费记录仅覆盖到 2026-01-01",
        ])
        #expect(Gate.blockers(try preview()) { $0.name }.isEmpty, "a warning alone does not block")
        #expect(Gate.blockers(nil) { $0.name }.isEmpty)

        var changes = Self.withoutBill
        changes[#""status":"partial""#] = #""status":"stale""#
        changes[#""data_quality":"complete","can_settle":true"#] = #""data_quality":"complete","can_settle":false"#
        let stale = try #require(try preview("pv-1", changes).cycles.first)
        #expect(Gate.reasons(stale).first == "上游记录尚未覆盖到截止时间，请重新抓取并核算")
        #expect(SettlementSettleSheet.notices(stale) == Gate.reasons(stale))
        let billed: SettlementCalculation = try Kit.decode(Kit.edited(
            SettlementFixtures.calculation, [#""status":"partial""#: #""status":"stale""#]
        ))
        #expect(Gate.upstreamBlock(billed) == nil, "a bill replaces upstream records")
    }

    @Test("Expiry follows the server time of the preview")
    func expiry() throws {
        let live = try preview()
        #expect(!Gate.isExpired(live, now: Date()))
        let old: SettlementPreview = try Kit.decode(SettlementFixtures.preview)
        #expect(Gate.isExpired(old, now: Date(timeIntervalSince1970: 1_800_000_000)))
    }

    // MARK: - Scope

    private func vendors() throws -> [SettlementVendor] {
        try Kit.decode(SettlementFixtures.vendors, as: SettlementVendorList.self).vendors
    }

    @Test("One member selects its whole group, and a shared end becomes the default end")
    func scope() throws {
        let vendors = try vendors()
        let periods = vendors.flatMap(\.periods)
        #expect(SettlementSettleScope.expand([2004, 2001], periods: periods) == [2001, 2004])
        var wide = periods
        wide[0].members?.append(try Kit.cycle(id: 2006, account: 106, vendorPeriod: "70"))
        #expect(SettlementSettleScope.expand([2006], periods: wide) == [2004, 2006])
        wide[0].status = "settled"
        #expect(SettlementSettleScope.expand([2006], periods: wide) == [2006])

        let single = try Kit.cycle()
        let member = try #require(periods[0].members?.first)
        func build(_ preview: SettlementPreview? = nil, vendors: [SettlementVendor]) -> SettlementSettleScope {
            SettlementSettleScope.build(
                requested: [2001, 2004], vendors: vendors, cycles: [2001: single, 2004: member],
                preview: preview, name: { $0 == 101 ? "改名账号" : nil }
            )
        }
        let scope = build(vendors: vendors)
        #expect(scope.independent.map(\.name) == ["改名账号"])
        #expect(scope.members(of: 70).map(\.id) == [2004] && scope.renewableGroups == [70])
        let now = Date(timeIntervalSince1970: 1_772_352_000)
        #expect(scope.defaultEnd(now: now) == "2026-03-01 16:00:00")

        var archived = vendors
        archived[0].archived_at = "2026-02-20T00:00:00Z"
        archived[0].periods[0].bill_end = "2026-02-15T00:00:00Z"
        let ended = build(vendors: archived)
        #expect(ended.renewableGroups.isEmpty, "an archived group is not renewed")
        #expect(ended.defaultEnd(now: now) == "2026-02-15 08:00:00")

        // A calculation with an older version does not replace the loaded cycle, a newer one does.
        let newer = build(try preview("pv-1", [#""version":3"#: #""version":4"#, #""cost_fen":10000,"creditor_id""#: #""cost_fen":20000,"creditor_id""#]), vendors: vendors)
        #expect(newer.cycle(2001)?.version == 4 && newer.cycle(2001)?.cost_fen == 20000)
        let older = build(try preview("pv-1", [#""version":3"#: #""version":2"#]), vendors: vendors)
        #expect(older.cycle(2001)?.version == 3)
    }

    // MARK: - Choices and body

    @Test("Renewing and deleting exclude each other and end up in the settlement body")
    func choicesAndBody() throws {
        let vendors = try vendors()
        let period = try #require(vendors[0].periods.first)
        let member = try #require(period.members?.first)
        let single = try Kit.cycle()
        let scope = SettlementSettleScope.build(
            requested: [2001, 2004], vendors: vendors, cycles: [2001: single, 2004: member], preview: nil, name: { _ in nil }
        )
        var choices = SettlementSettleChoices()
        func body() -> JSONValue { SettlementSettlePlan(scope: scope, choices: choices).body(previewId: "pv-1") }
        #expect(body() == .object([
            "preview_id": .string("pv-1"), "renewals": .array([]), "vendor_renewals": .array([]),
        ]))

        choices.setRenewal(single, true)
        choices.renewals[2001]?.creditorId = 2
        choices.setGroupRenewal(period, true, live: [member])
        #expect(body() == .object([
            "preview_id": .string("pv-1"),
            "renewals": .array([.object([
                "cycle_id": .int(2001), "cost": .string("100.00"), "creditor_id": .int(2),
            ])]),
            "vendor_renewals": .array([.object([
                "period_id": .int(70), "version": .int(2), "cost": .string("300.00"), "creditor_id": .int(10),
            ])]),
        ]))

        choices.setDeletion(single, true, peers: [])
        choices.setDeletion(member, true, peers: [member])
        #expect(choices.renewals.isEmpty && choices.groupRenewals.isEmpty, "a deleted account is not renewed")
        #expect(body()["delete_cycle_ids"] == .array([.int(2001), .int(2004)]))
        choices.setRenewal(single, true)
        choices.setGroupRenewal(period, true, live: [member])
        #expect(choices.deleteIds.isEmpty)
        choices.setGroupDeletion(period, true, live: [member])
        #expect(choices.deletesWholeGroup([member]) && choices.groupRenewals.isEmpty)

        choices = SettlementSettleChoices()
        choices.setRenewal(single, true)
        choices.renewals[2001]?.cost = "1.234"
        #expect(SettlementSettlePlan(scope: scope, choices: choices).validationError == "续期成本最多保留两位小数")

        // Nothing is said about groups when none is settled, and an account already gone is not deleted again.
        var gone = single
        gone.account_deleted = true
        let alone = SettlementSettleScope.build(
            requested: [2001], vendors: [], cycles: [2001: gone], preview: nil, name: { _ in nil }
        )
        choices.setDeletion(single, true, peers: [])
        #expect(SettlementSettlePlan(scope: alone, choices: choices).body(previewId: "pv-2") == .object([
            "preview_id": .string("pv-2"), "renewals": .array([]),
        ]))
    }

    @Test("The preview body carries both id lists and the end")
    func previewBody() {
        #expect(SettlementCycleRequests.preview(ids: [2001], expenseIds: [31], end: "2026-03-01T00:00:00.000Z") == .object([
            "ids": .array([.int(2001)]), "expense_ids": .array([.int(31)]), "end": .string("2026-03-01T00:00:00.000Z"),
        ]))
    }

    @Test("The success message reports accounts that are still being deleted")
    func replyMessage() throws {
        func message(_ json: String) throws -> String { try Kit.decode(json, as: SettlementSettleReply.self).message }
        #expect(try message(#"{"id":1}"#) == "已保存")
        #expect(try message(#"{"deletions":[{"status":"done"}]}"#) == "已出单并删除账号")
        #expect(try message(#"{"deletions":[{"status":"done"},{"status":"queued"}]}"#) == "已出单，正在删除账号")
        #expect(try message(#"{"deletions":[{"status":"queued"},{"status":"failed"}]}"#) == "已出单，删除未完成。请在管理视图中查看。")
    }

    // MARK: - Automatic preview

    @Test("A preview that answers after the input changed is dropped")
    func stalePreviewIsDropped() async throws {
        let gate = SettlementReplyGate()
        Kit.install { _ in try await gate.reply() }
        defer { RustBridge.shared.setMockHandler(nil) }
        let auto = SettlementAutoPreview(api: SettlementAPI(), debounce: .milliseconds(5))
        let results = OSAllocatedUnfairLock(initialState: 0)
        auto.onResult = { results.withLock { $0 += 1 } }

        auto.update(request("2026-03-01T00:00:00.000Z"))
        #expect(await Kit.eventually { await gate.waiting == 1 })
        auto.update(request("2026-03-02T00:00:00.000Z"))
        #expect(await Kit.eventually { await gate.waiting == 2 })
        #expect(auto.loading && auto.preview == nil)
        await gate.release(1, Self.previewJSON("pv-2"))
        #expect(await Kit.eventually { auto.preview?.id == "pv-2" })
        await gate.release(0, Self.previewJSON("pv-1"))
        try await Task.sleep(for: .milliseconds(30))
        #expect(auto.preview?.id == "pv-2" && auto.lastPreview?.id == "pv-2" && results.withLock { $0 } == 1)

        // Late failures are dropped as well, and a newer read hides the old answer from settling.
        auto.update(request("2026-03-03T00:00:00.000Z"))
        #expect(await Kit.eventually { await gate.waiting == 3 })
        auto.update(request("2026-03-03T00:00:00.000Z", ids: [2001, 2002]))
        #expect(await Kit.eventually { await gate.waiting == 4 })
        await gate.fail(2, Kit.failure(status: 422, "结束时间无效"))
        try await Task.sleep(for: .milliseconds(30))
        #expect(auto.loading && auto.error.isEmpty && auto.preview == nil && auto.lastPreview?.id == "pv-2")
        await gate.fail(3, Kit.failure(status: 422, "结束时间不能晚于当前时间"))
        #expect(await Kit.eventually { !auto.loading })
        #expect(auto.error == "结束时间不能晚于当前时间" && auto.preview == nil)
    }

    @Test("Typing asks once for the final time; an incomplete time asks nothing")
    func previewDebounce() async throws {
        let ends = OSAllocatedUnfairLock<[String]>(initialState: [])
        Kit.install { call in
            ends.withLock { $0.append(call.body["end"]?.stringValue ?? "") }
            return Self.previewJSON()
        }
        defer { RustBridge.shared.setMockHandler(nil) }
        let auto = SettlementAutoPreview(api: SettlementAPI(), debounce: .milliseconds(40))
        auto.update(request("a"))
        #expect(await Kit.eventually { auto.preview != nil })
        for end in ["b", "c", "d"] { auto.update(request(end)) }
        #expect(await Kit.eventually { auto.preview != nil })
        #expect(ends.withLock { $0 } == ["a", "d"])

        auto.update(request(nil))
        #expect(!auto.loading && auto.error == "请填写有效的结束时间" && auto.preview == nil)
        auto.update(request("d"))
        auto.pause()
        try await Task.sleep(for: .milliseconds(80))
        #expect(ends.withLock { $0 } == ["a", "d"], "nothing is read while paused")
        auto.resume()
        #expect(await Kit.eventually { auto.preview != nil })
        #expect(ends.withLock { $0 } == ["a", "d", "d"])
        auto.update(request("d"))
        try await Task.sleep(for: .milliseconds(20))
        #expect(ends.withLock { $0.count } == 3, "the same input is not read again")
    }

    // MARK: - Submission

    private final class Server: Sendable {
        let calls = OSAllocatedUnfairLock<[SettlementFixtures.Call]>(initialState: [])
        let failures = OSAllocatedUnfairLock<[RustBridgeError]>(initialState: [])
        let changes = OSAllocatedUnfairLock<[String: String]>(initialState: [:])

        /// Answers previews as pv-1, pv-2, … and settlements with the queued failures first.
        func install(expired: Bool = false) {
            Kit.install { [self] call in
                calls.withLock { $0.append(call) }
                switch call.path {
                case "/settlement/previews":
                    let id = "pv-\(count("/settlement/previews"))"
                    if expired, id == "pv-1" {
                        return SettlementFixtures.preview.replacingOccurrences(of: "pv-0001", with: id)
                    }
                    return SettlementSettleTests.previewJSON(id, changes.withLock { $0 })
                case "/settlement/settlements":
                    let failure = failures.withLock { $0.isEmpty ? nil : $0.removeFirst() }
                    if let failure { throw failure }
                    return #"{"id":501,"deletions":[]}"#
                default:
                    return nil
                }
            }
        }

        func count(_ path: String) -> Int { calls.withLock { $0.count { $0.path == path } } }
        func settlements() -> [SettlementFixtures.Call] {
            calls.withLock { $0.filter { $0.path == "/settlement/settlements" } }
        }
    }

    private func model(expenses: [Int] = [31]) async -> (SettlementSettleModel, SettlementStore) {
        let settlement = await Kit.loadedStore([.overview, .vendors, .accountState, .catalog, .expenses])
        let model = SettlementSettleModel(
            cycleIds: [2001], expenseIds: expenses, settlement: settlement, debounce: .milliseconds(5)
        )
        model.sync()
        _ = await Kit.eventually { !model.auto.loading }
        return (model, settlement)
    }

    @Test("Settling asks for confirmation with the server's total and then sends the shown preview")
    func settle() async throws {
        let server = Server()
        server.install()
        defer { RustBridge.shared.setMockHandler(nil) }
        let (model, settlement) = await model()
        #expect(model.blockReason == nil && model.request(settlement.cyclesById).ids == [2001])
        model.edit { $0.setRenewal(try! Kit.cycle(), true) }
        #expect(await model.requestSettlement() == nil)
        let confirmation = try #require(model.activeConfirmation)
        #expect(confirmation.total == .init(count: 2, fen: 9800 + 9900, pending: false), "the bill decides the amount")
        #expect(SettlementSettleConfirmation.renewalLines(confirmation.plan) { "用户 \($0)" }
            == ["示例账号 A · ¥100.00 · 垫付人 用户 10"])
        #expect(server.settlements().isEmpty, "nothing is written before the confirmation")

        model.edit { $0.renewals[2001]?.cost = "120" }
        #expect(model.activeConfirmation == nil, "changing a choice withdraws the confirmation")
        #expect(await model.requestSettlement() == nil)
        #expect(await model.confirmSettlement() == "已保存")
        let sent = try #require(server.settlements().first)
        #expect(sent.method == "POST" && sent.body["preview_id"] == .string("pv-1"))
        #expect(sent.body["renewals"]?.arrayValue?.first?["cost"] == .string("120"))
        #expect(await Kit.eventually { server.count("/settlement/expenses") == 2 }, "the ledger is read again")
        #expect(!model.busy && !model.isRetrying)
    }

    @Test("A settlement is done once it is written; the ledger is read afterwards")
    func settleReturnsBeforeReread() async throws {
        let server = Server()
        server.install()
        defer { RustBridge.shared.setMockHandler(nil) }
        let (model, settlement) = await model()
        _ = await model.requestSettlement()
        let gate = SettlementReplyGate()
        Kit.install { call in
            if call.path == "/settlement/settlements" { return #"{"id":501,"deletions":[]}"# }
            return call.method == "GET" ? try await gate.reply() : nil
        }
        let settled = Task { await model.confirmSettlement() }
        #expect(await Kit.eventually { settlement.openRereads == 1 && !model.busy && !model.isRetrying })
        // The sheet closes on that message, and with it the preview it would start again.
        model.close()
        let count = settlement.ledgerResources.count
        #expect(await Kit.eventually { await gate.waiting == count })
        for index in 0..<count { await gate.fail(index, Kit.failure(status: 503, "暂不可用")) }
        #expect(await settled.value == "已保存")
        #expect(await Kit.eventually { settlement.openRereads == 0 })
        #expect(settlement.error([.overview]) == "暂不可用" && settlement.overview != nil)
    }

    @Test("After a server failure the same settlement is repeated with the same key")
    func retryKeepsRequest() async throws {
        let server = Server()
        server.failures.withLock { $0 = [Kit.failure(status: 502, "上游网关错误")] }
        server.install()
        defer { RustBridge.shared.setMockHandler(nil) }
        let (model, _) = await model()
        _ = await model.requestSettlement()
        #expect(await model.confirmSettlement() == nil)
        #expect(model.error == "上游网关错误" && model.isRetrying && model.blockReason == nil)
        #expect(await model.requestSettlement() == "已保存", "a confirmed settlement is not confirmed twice")
        let sent = server.settlements()
        #expect(sent.count == 2 && sent[0].body == sent[1].body)
        #expect(sent[0].idempotencyKey != nil && sent[0].idempotencyKey == sent[1].idempotencyKey)

        // Changing anything afterwards means a new settlement, which has to be confirmed again.
        server.failures.withLock { $0 = [Kit.failure(status: 502, "上游网关错误")] }
        _ = await model.requestSettlement()
        _ = await model.confirmSettlement()
        #expect(model.isRetrying)
        model.edit { $0.setRenewal(try! Kit.cycle(), true) }
        #expect(!model.isRetrying && model.error.isEmpty)
    }

    @Test("A conflict calculates again and waits for a new confirmation")
    func conflictPreviewsAgain() async throws {
        let server = Server()
        server.failures.withLock { $0 = [Kit.failure(status: 409, "账单已更新，请重新预览")] }
        server.install()
        defer { RustBridge.shared.setMockHandler(nil) }
        let (model, _) = await model()
        _ = await model.requestSettlement()
        #expect(await model.confirmSettlement() == nil)
        #expect(model.error == "账单已更新，请重新预览（已自动重新核算，请核对后再次确认）")
        #expect(!model.isRetrying && model.activeConfirmation == nil)
        #expect(await Kit.eventually { model.auto.preview != nil })
        #expect(model.auto.preview?.id == "pv-2")
        #expect(!model.error.isEmpty, "the message stays until the next input")
        _ = await model.requestSettlement()
        #expect(await model.confirmSettlement() == "已保存")
        #expect(server.settlements().last?.body["preview_id"] == .string("pv-2"))
    }

    @Test("An expired preview is calculated again instead of being confirmed")
    func expiredPreview() async throws {
        let server = Server()
        server.install(expired: true)
        defer { RustBridge.shared.setMockHandler(nil) }
        let (model, _) = await model()
        #expect(model.auto.preview?.id == "pv-1")
        #expect(await model.requestSettlement() == nil)
        #expect(model.activeConfirmation == nil && model.auto.loading)
        #expect(await Kit.eventually { model.auto.preview?.id == "pv-2" })
        _ = await model.requestSettlement()
        #expect(model.activeConfirmation != nil)
    }

    @Test("Nothing is submitted while an item is blocked or a bill draft is open")
    func blockedSubmission() async throws {
        let server = Server()
        server.changes.withLock { $0 = [#""can_settle":true"#: #""can_settle":false"#] }
        server.install()
        defer { RustBridge.shared.setMockHandler(nil) }
        let (blocked, _) = await model()
        #expect(await blocked.requestSettlement() == nil)
        #expect(blocked.error == "请先确认起点、成本或账单" && blocked.activeConfirmation == nil)

        server.changes.withLock { $0 = [:] }
        let (model, _) = await model()
        let bill = try #require(model.cycleBills[2001])
        await bill.load(fileName: "usage.csv", csv: "time,amount\n")
        #expect(model.hasBillDraft && model.blockReason == "请先预览并确认已修改的计费依据")
        #expect(await model.requestSettlement() == nil)
        #expect(server.settlements().isEmpty)
    }

    @Test("Estimated starts are confirmed inside the dialog and then calculated again")
    func startPanel() async throws {
        let server = Server()
        server.changes.withLock { $0 = [
            #""start_confirmed":1"#: #""start_confirmed":0"#,
            #""start_confirmed":true"#: #""start_confirmed":false"#,
            #""start_mode":"exact""#: #""start_mode":"date_estimate""#,
        ] }
        Kit.install { _ in nil }
        defer { RustBridge.shared.setMockHandler(nil) }
        let settlement = await Kit.loadedStore()
        server.install()
        let model = SettlementSettleModel(
            cycleIds: [2001], expenseIds: [], settlement: settlement, debounce: .milliseconds(5)
        )
        model.sync()
        #expect(await Kit.eventually { !model.auto.loading })
        // The loaded copy of the same version says confirmed; the calculation is the newer word.
        #expect(model.starts.keys.sorted() == [2001])
        server.changes.withLock { $0 = [:] }
        #expect(await model.starts[2001]?.confirm() == true)
        model.panelConfirmed()
        #expect(await Kit.eventually { model.auto.preview != nil })
        #expect(model.starts.isEmpty && model.blockReason == nil)
    }
}
}
