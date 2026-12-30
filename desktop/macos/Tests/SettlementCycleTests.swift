import Foundation
import os
import Testing
@testable import Sub2OpsMacOS

/// Shared by the account cost suites: fixture decoding and a bridge mock whose replies can be
/// chosen per request and held back.
enum SettlementCycleTestKit {
    static func decode<T: Decodable>(_ json: String, as type: T.Type = T.self) throws -> T {
        try JSONDecoder().decode(T.self, from: Data(json.utf8))
    }

    static func cycle(
        id: Int = 2001,
        account: Int = 101,
        cost: String = "10000",
        startConfirmed: Int = 1,
        startLocked: Int = 0,
        vendorPeriod: String = "null",
        replacing changes: [String: String] = [:]
    ) throws -> SettlementCycle {
        try decode(edited(SettlementFixtures.cycleRow(
            id: id,
            account: account,
            name: "示例账号 \(account)",
            cost: cost,
            startConfirmed: startConfirmed,
            startLocked: startLocked,
            vendor: vendorPeriod == "null" ? "null" : "7",
            vendorPeriod: vendorPeriod
        ), changes))
    }

    static func edited(_ json: String, _ changes: [String: String]) -> String {
        changes.reduce(json) { $0.replacingOccurrences(of: $1.key, with: $1.value) }
    }

    static func failure(status: UInt16?, _ message: String = "fixture") -> RustBridgeError {
        RustBridgeError(failure: BridgeFailure(code: "http_error", status: status, message: message, request_id: nil))
    }

    /// Reads fall back to the fixtures, writes to `{"id":1,"version":2}`.
    static func install(_ respond: @escaping @Sendable (SettlementFixtures.Call) async throws -> String?) {
        RustBridge.shared.setMockHandler { command, payload in
            guard command == "api_request", let call = SettlementFixtures.call(payload) else { return "{}" }
            if let reply = try await respond(call) { return reply }
            if call.method == "GET", let reply = SettlementFixtures.reply(get: call.path) { return reply }
            return #"{"id":1,"version":2}"#
        }
    }

    @MainActor
    static func loadedStore(
        _ resources: Set<SettlementStore.Resource> = [.overview, .vendors, .accountState, .catalog]
    ) async -> SettlementStore {
        let settlement = SettlementStore()
        await settlement.refresh(resources)
        return settlement
    }

    @MainActor
    static func eventually(_ condition: @MainActor () async -> Bool) async -> Bool {
        for _ in 0..<400 {
            if await condition() { return true }
            try? await Task.sleep(for: .milliseconds(5))
        }
        return false
    }
}

extension Sub2OpsMacOSTestRoot {
@Suite("Settlement account costs", .serialized)
@MainActor
struct SettlementCycleTests {
    private typealias Kit = SettlementCycleTestKit
    private typealias Costs = SettlementAccountCosts

    private func overview(_ changes: [String: String] = [:]) throws -> SettlementOverview {
        try Kit.decode(Kit.edited(SettlementFixtures.overview, changes))
    }

    private func account(_ id: Int, _ changes: [String: String] = [:]) throws -> SettlementAccount {
        try #require(try overview(changes).accounts.first { $0.id == id })
    }

    // MARK: - Table

    @Test("The last account check renames accounts and hides deleted ones without an open cycle")
    func accountCheckOverlay() throws {
        let state: SettlementAccountState = try Kit.decode(
            #"{"revision":"000043","active_ids":[101,103],"accounts":[{"id":101,"name":"改名账号"}]}"#
        )
        let rows = Costs.accounts(overview: try overview(), state: state)
        #expect(rows.map(\.id) == [101, 103, 104, 105], "102 is gone and has no open cycle")
        #expect(rows[0].name == "改名账号" && rows[0].cycle?.name == "改名账号" && !rows[0].deleted)
        #expect(rows[2].deleted && rows[2].cycle?.isAccountDeleted == true)

        // A check older than the overview still hides, but its names and deletions are outdated.
        let older: SettlementAccountState = try Kit.decode(
            #"{"revision":"000041","active_ids":[101],"accounts":[{"id":101,"name":"旧名"}]}"#
        )
        let outdated = Costs.accounts(overview: try overview(), state: older)
        #expect(outdated.map(\.id) == [101, 104, 105])
        #expect(outdated[0].name == "示例账号 A" && !outdated[1].deleted)
        #expect(Costs.accounts(overview: nil, state: state).isEmpty)
    }

    @Test("Search and filter list accounts outside groups only")
    func rowsFollowSearchAndFilter() throws {
        let accounts = try overview().accounts
        func ids(_ query: String, _ filter: Costs.Filter) -> [Int] {
            Costs.rows(accounts, query: query, filter: filter).map(\.id)
        }
        #expect(ids("", .all) == [101, 102, 103, 105])
        #expect(ids("", .open) == [101, 105])
        #expect(ids("", .unconfigured) == [103])
        #expect(ids("", .free) == [102])
        #expect(ids(" 账号 b ", .all) == [102])
        #expect(ids("105", .open) == [105])
        #expect(ids("示例账号 D", .all).isEmpty, "group members are listed with their group")
        #expect(Costs.settleableCycleIds(Costs.rows(accounts, query: "", filter: .all)) == [2001, 2005])
        #expect(Costs.emptyMessage(filtered: true, hasGroups: true) == "没有符合条件的账号")
        #expect(Costs.emptyMessage(filtered: false, hasGroups: true) == "暂无独立账号")
        #expect(Costs.emptyMessage(filtered: false, hasGroups: false) == "暂无账号成本")
    }

    @Test("A row offers only the actions its account allows")
    func rowActions() throws {
        #expect(Costs.actions(try account(101)) == .init(configure: "修改成本", settle: true, detail: true))
        #expect(Costs.actions(try account(102)) == .init(upgrade: true))
        #expect(Costs.actions(try account(103)) == .init(configure: "配置"))
        // Deleted upstream with an open cycle and an unconfirmed start: it can still be settled off.
        #expect(Costs.actions(try account(105)) == .init(
            confirmStart: true, configure: "修改成本", settle: true, detail: true
        ))
        var ended = try account(101)
        ended.cycle?.status = "settled"
        #expect(Costs.actions(ended) == .init(configure: "新周期", detail: true))
        ended.deleted = true
        #expect(Costs.actions(ended) == .init(detail: true))
    }

    @Test("Row texts keep unknown and pending figures apart from zero")
    func rowTexts() throws {
        var paid = try account(101)
        #expect(Costs.costText(paid) == "¥100.00")
        #expect(Costs.periodText(paid) == "2026-02-01 08:00:00 起")
        #expect(Costs.ownAmount(paid, syncError: nil) == "¥0.00" && Costs.ownDetail(paid) == "0.00%")
        paid.mine = try Kit.decode(SettlementFixtures.shareSelf)
        #expect(Costs.ownAmount(paid, syncError: nil) == "¥37.50" && Costs.ownDetail(paid) == "37.50% · 自行承担")
        #expect(Costs.ownAmount(paid, syncError: "同步失败") == "—", "live figures are not shown as final while sync fails")
        paid.mine = try Kit.decode(SettlementFixtures.sharePending)
        #expect(Costs.ownAmount(paid, syncError: nil) == "待定" && Costs.ownDetail(paid) == nil)

        let broken = try account(105)
        #expect(Costs.ownAmount(broken, syncError: nil) == "—" && Costs.ownDetail(broken) == nil)
        #expect(Costs.costText(try account(104)) == "待账单拆分")
        let free = try account(102)
        #expect(Costs.costText(free) == "—" && Costs.periodText(free) == "免费资源")

        var estimated = try account(101)
        estimated.start_confirmed = false
        estimated.start_lower = "2026-02-01T00:00:00Z"
        estimated.start_upper = "2026-02-01T23:59:59Z"
        estimated.start_mode = "date_estimate"
        #expect(Costs.periodText(estimated) == "约 2026-02-01 08:00:00 —\n2026-02-02 07:59:59 起")
        #expect(Costs.rowHeight(estimated) > Costs.rowHeight(paid))
        estimated.start_mode = "minute_estimate"
        #expect(Costs.periodText(estimated) == "约 2026-02-01 08:00 起")
        #expect(Costs.rowHeight(broken) > Costs.rowHeight(paid), "a deleted account takes one more line")
    }

    @Test("Status shows the most pressing problem first and always carries a symbol")
    func rowStatus() throws {
        var row = try account(101)
        #expect(Costs.status(row) == .init(label: "进行中", status: "open"))
        row.drift = true
        #expect(Costs.status(row) == .init(label: "记录有差异", warning: true))
        row.cost_warning = "请先确认准确成本或导入上游账单"
        #expect(Costs.status(row).label == "请先确认准确成本或导入上游账单")
        row.start_warning = "起点未确认"
        #expect(Costs.status(row).label == "起点未确认")
        row.data_error = "消费记录暂不可用"
        #expect(Costs.status(row).label == "记录不完整")
        #expect(Costs.status(try account(103)).label == "待配置")
        #expect(Costs.status(try account(102)).label == "免费")
        #expect(Costs.status(row).symbol == "exclamationmark.triangle")
    }

    @Test("The upstream column names what the split rests on")
    func upstreamColumn() throws {
        #expect(Costs.upstream(try account(101)) == .init(title: "上游甲 · 0.5333×", detail: "部分按平均倍率估算"))
        #expect(Costs.upstream(try account(101, [#""status":"partial""#: #""status":"stale""#]))?.warning == true)
        #expect(Costs.upstream(try account(101, [#""status":"partial""#: #""status":"no_match""#]))
            == .init(title: "本地消费比例", detail: "上游无覆盖", warning: true))
        #expect(Costs.upstream(try account(101, [#""basis":"auto""#: #""basis":"local""#]))?.detail == "已手动切换")
        #expect(Costs.upstream(try account(101, [#""status":"partial""#: #""status":"new_state""#]))?.detail == "new_state")
        let billed = try account(101, [
            #""cost_source":"manual""#: #""cost_source":"upstream_bill""#,
            #""bill_allocation_mode":"proportional""#: #""bill_allocation_mode":"matched_only""#,
        ])
        #expect(Costs.upstream(billed) == .init(title: "上游账单", detail: "精准匹配"))
        #expect(Costs.upstream(try account(102)) == nil)
    }

    @Test("Sync problems are listed once")
    func alerts() throws {
        #expect(Costs.alerts(overview: try overview(), state: nil).isEmpty)
        let failing = try overview([
            #""sync_error":null"#: #""sync_error":"同步失败""#,
            #""account_sync_error":null"#: #""account_sync_error":"账号列表过期""#,
        ])
        #expect(Costs.alerts(overview: failing, state: nil) == ["同步失败", "账号列表过期"])
        let state: SettlementAccountState = try Kit.decode(#"{"revision":"1","error":"同步失败","active_ids":[]}"#)
        #expect(Costs.alerts(overview: failing, state: state) == ["同步失败"])
    }

    // MARK: - Cycle form

    private let users = [SettlementNamedRef(id: 10, name: "成员甲"), SettlementNamedRef(id: 2, name: "成员乙")]

    private func draft(_ account: SettlementAccount, cycle: SettlementCycle? = nil) -> SettlementCycleDraft {
        SettlementCycleDraft(
            accountId: account.id,
            name: " \(account.name) ",
            account: account,
            cycle: cycle,
            users: users,
            now: Date(timeIntervalSince1970: 1_772_352_000)
        )
    }

    @Test("A new cycle posts exactly the create fields")
    func createBody() throws {
        var form = draft(try account(103))
        #expect(form.title == "配置账号" && !form.isDirty)
        #expect(form.validationError == "金额最多保留两位小数")
        form.fields.cost = "199.5"
        form.fields.creditorId = 2
        #expect(form.validationError == nil && form.isDirty)
        let request = try form.request()
        #expect(request.method == .post && request.path == "/cycles")
        #expect(request.body == .object([
            "account_id": .int(103), "name": .string("示例账号 C"), "cost": .string("199.5"),
            "cost_kind": .string("exact"), "creditor_id": .int(2),
            "start": .string("2026-03-01T08:00:00Z"), "start_mode": .string("exact"),
        ]))

        form.setStartMode("date_estimate")
        #expect(form.fields.start == "2026-03-01")
        #expect(try form.request().body["start"] == .string("2026-02-28T16:00:00Z"))
        form.setStartMode("minute_estimate")
        #expect(form.fields.start == "2026-03-01 00:00")
        form.setStartMode("earliest_usage")
        #expect(try form.request().body["start"] == .null, "the server looks the first usage up itself")
        form.setStartMode("exact")
        form.fields.start = "2026-13-01"
        #expect(throws: RustBridgeError.self) { try form.request() }
    }

    @Test("A form offers the start modes its record can use")
    func startModes() {
        func modes(_ current: String?, earliestUsage: Bool) -> [String] {
            SettlementCycleDraft.startModes(current: current, earliestUsage: earliestUsage).map(\.value)
        }
        #expect(modes(nil, earliestUsage: true) == ["exact", "minute_estimate", "earliest_usage"])
        #expect(modes("date_estimate", earliestUsage: true) == ["exact", "minute_estimate", "date_estimate", "earliest_usage"])
        #expect(modes("exact", earliestUsage: false) == ["exact", "minute_estimate"])
        #expect(modes("date_estimate", earliestUsage: false) == ["exact", "minute_estimate", "date_estimate"])
    }

    @Test("Editing keeps the stored start instant, patches by version and leaves the cost source alone")
    func editBody() throws {
        let cycle = try Kit.cycle(replacing: ["2026-02-01T00:00:00.000000": "2026-02-01T00:00:00.123456"])
        var form = draft(try account(101), cycle: cycle)
        #expect(form.title == "修改周期成本" && form.fields.cost == "100.00" && form.fields.creditorId == 10)
        form.fields.cost = "120"
        let request = try form.request()
        #expect(request.method == .patch && request.path == "/cycles/2001")
        #expect(request.body["start"] == .string("2026-02-01T00:00:00.123456+00:00"), "sub-second start survives")
        #expect(request.body["version"] == .int(3) && request.body["cost"] == .string("120"))
        #expect(request.body["cost_source"] == nil)
        form.fields.start = "2026-02-02 08:00:00"
        #expect(try form.request().body["start"] == .string("2026-02-02T00:00:00Z"))
        #expect(draft(try account(101), cycle: try Kit.cycle(startLocked: 1)).isStartLocked)
    }

    @Test("Free and upgrade requests carry the profile version")
    func freeAndUpgradeBodies() throws {
        var form = draft(try account(103))
        form.fields.free = true
        #expect(form.validationError == nil, "a free account needs no cost")
        var request = try form.request()
        #expect(request.method == .put && request.path == "/accounts/103/free")
        #expect(request.body == .object(["name": .string("示例账号 C"), "version": .null]))

        var upgrade = draft(try account(102))
        #expect(upgrade.isUpgrade && upgrade.title == "升级付费")
        upgrade.fields.cost = "50"
        request = try upgrade.request()
        #expect(request.method == .post && request.path == "/accounts/102/upgrade-paid")
        #expect(request.body == .object([
            "name": .string("示例账号 B"), "cost": .string("50"), "cost_kind": .string("exact"),
            "creditor_id": .int(10), "version": .int(1),
        ]))
        var unread = try account(102)
        unread.profile_version = nil
        var blocked = draft(unread)
        blocked.fields.cost = "50"
        #expect(blocked.validationError == "账号资料尚未读取，请刷新后重试")
    }

    @Test("After a conflict untouched fields follow the server and entered ones stay")
    func rebaseAfterConflict() throws {
        var form = draft(try account(101), cycle: try Kit.cycle())
        form.fields.creditorId = 2
        let newer = try Kit.cycle(cost: "15000", replacing: [
            #""version":3"#: #""version":4"#, "2026-02-01T00:00:00": "2026-02-03T00:00:00",
        ])
        form.rebase(account: try account(101), cycle: newer, users: users)
        #expect(form.fields.cost == "150.00" && form.fields.start == "2026-02-03 08:00:00")
        #expect(form.fields.creditorId == 2 && form.isDirty)
        #expect(try form.request().body["version"] == .int(4))
    }

    // MARK: - Start confirmation

    @Test("The form closes once saved, and opened again it waits for the version that save made")
    func formReopenedDuringReread() async throws {
        let gate = SettlementReplyGate()
        let versions = OSAllocatedUnfairLock<[JSONValue?]>(initialState: [])
        let conflict = OSAllocatedUnfairLock(initialState: false)
        Kit.install { call in
            if call.path == "/settlement/cycles/2001", call.method == "PATCH" {
                versions.withLock { $0.append(call.body["version"]) }
                if conflict.withLock({ $0 }) { throw Kit.failure(status: 409, "周期已变化") }
            }
            return call.path == "/settlement/overview" ? try await gate.reply() : nil
        }
        defer { RustBridge.shared.setMockHandler(nil) }
        let settlement = await Kit.loadedStore()
        let store = DialogParityTests.onlineStore(account: Account(id: 101, name: "示例账号 A"))
        defer { store.stop() }
        let stage = DialogStage(WindowModalLayer(store: store), width: 500)
        defer { stage.close() }
        let row = try #require(settlement.currentCycle(2001))
        func open() async {
            SettlementCycleDialogs.presentCycleForm(accountId: 101, cycle: row, store: store, settlement: settlement)
            try? await Task.sleep(for: .milliseconds(80))
        }
        func waiting(_ count: Int) async -> Bool { await Kit.eventually { await gate.waiting == count } }
        func overview(version: Int) -> String {
            SettlementFixtures.overview.replacingOccurrences(of: #""version":3"#, with: #""version":\#(version)"#)
        }

        await open()
        await stage.pressLastButton()
        #expect(await Kit.eventually { store.windowModalView == nil }, "it does not stay open for the re-read")
        #expect(await waiting(1))
        #expect(settlement.openRereads == 1)

        // The row still carries the old version. The form is not there to be saved with it.
        await open()
        await stage.pressLastButton()
        #expect(versions.withLock { $0 } == [.int(3)])
        if store.windowModalView == nil { await open() }
        await gate.release(0, overview(version: 4))
        #expect(await Kit.eventually { settlement.openRereads == 0 })
        try await Task.sleep(for: .milliseconds(80))
        conflict.withLock { $0 = true }
        await stage.pressLastButton()
        #expect(await waiting(2))
        #expect(versions.withLock { $0 } == [.int(3), .int(4)])

        // A conflict still keeps the form open and busy until the new version has been read.
        await stage.pressLastButton()
        #expect(versions.withLock { $0.count } == 2 && store.windowModalView != nil && settlement.openRereads == 0)
        conflict.withLock { $0 = false }
        await gate.release(1, overview(version: 5))
        #expect(await Kit.eventually { !settlement.isLoading([.overview]) })
        try await Task.sleep(for: .milliseconds(80))
        await stage.pressLastButton()
        #expect(await Kit.eventually { store.windowModalView == nil })
        #expect(versions.withLock { $0 } == [.int(3), .int(4), .int(5)])
        #expect(await waiting(3))
        await gate.release(2, overview(version: 6))
    }

    @Test("A cycle settled since its button was drawn is not opened for editing")
    func settledCycleIsRefused() async throws {
        let writes = OSAllocatedUnfairLock<[String]>(initialState: [])
        let settled = SettlementFixtures.overview.replacingOccurrences(
            of: SettlementFixtures.openCycle,
            with: SettlementFixtures.cycleRow(id: 2001, account: 101, name: "示例账号 A", status: "settled")
        )
        #expect(settled != SettlementFixtures.overview)
        Kit.install { call in
            if call.method != "GET" { writes.withLock { $0.append("\(call.method) \(call.path)") } }
            return call.path == "/settlement/overview" ? settled : nil
        }
        defer { RustBridge.shared.setMockHandler(nil) }
        let settlement = await Kit.loadedStore()
        let store = DialogParityTests.onlineStore(account: Account(id: 101, name: "示例账号 A"))
        defer { store.stop() }
        let stage = DialogStage(WindowModalLayer(store: store), width: 440)
        defer { stage.close() }
        let drawn = try #require(settlement.currentCycle(2001))
        await settlement.refresh([.overview])
        #expect(drawn.status == "open" && settlement.currentCycle(2001)?.status == "settled")

        for open in [
            { SettlementCycleDialogs.presentCycleForm(accountId: 101, cycle: drawn, store: store, settlement: settlement) },
            { SettlementCycleDialogs.presentStart(cycle: drawn, startLower: nil, store: store, settlement: settlement) },
        ] {
            open()
            try await Task.sleep(for: .milliseconds(120))
            #expect(store.windowModalView != nil)
            // Its only button closes it; the last one of the form would save.
            await stage.pressLastButton()
            #expect(await Kit.eventually { store.windowModalView == nil })
        }
        #expect(writes.withLock { $0 } == [])
    }

    @Test("The start is confirmed as typed or exactly as looked up")
    func startConfirmBodies() throws {
        let candidate: SettlementStartCandidate = try Kit.decode(SettlementFixtures.startCandidate)
        #expect(try SettlementStartModel.confirmBody(
            method: .providedTime, value: "2026-02-01 08:30:00", version: 3, candidate: nil
        ) == .object([
            "version": .int(3), "start": .string("2026-02-01T00:30:00Z"), "method": .string("provided_time"),
        ]))
        #expect(try SettlementStartModel.confirmBody(
            method: .firstUsageAfter, value: "2026-02-01 08:00:00", version: 2, candidate: candidate
        ) == .object([
            "version": .int(3), "start": .string("2026-02-01T00:00:00.000Z"),
            "method": .string("first_usage_after"), "source_usage_id": .int(7001),
        ]))

        func block(_ method: SettlementStartModel.Method, _ value: String, _ found: SettlementStartCandidate?) -> String? {
            SettlementStartModel.blockReason(method: method, value: value, candidate: found, busy: false)
        }
        #expect(block(.providedTime, "2026-02-01 08:30:00", nil) == nil)
        #expect(block(.providedTime, "2026-02-01 8", nil) == "请填写有效的时间")
        #expect(block(.firstUsageAfter, "2026-02-01 08:30:00", nil) == "请先查询首请求")
        #expect(block(.firstUsageAfter, "2026-02-01 08:30:00", candidate) == nil)
        let none = SettlementStartCandidate(version: 3, anchor: nil, usage: nil)
        #expect(block(.firstUsageAfter, "2026-02-01 08:30:00", none) == "充值时间后没有已采集请求")
    }

    @Test("A candidate for an older time is dropped, and confirming re-reads the ledger")
    func startLookup() async throws {
        let calls = OSAllocatedUnfairLock<[SettlementFixtures.Call]>(initialState: [])
        let gate = SettlementReplyGate()
        Kit.install { call in
            calls.withLock { $0.append(call) }
            guard call.path.contains("/start-candidate") else { return nil }
            return try await gate.reply()
        }
        defer { RustBridge.shared.setMockHandler(nil) }
        let settlement = await Kit.loadedStore()
        let model = SettlementStartModel(cycle: try Kit.cycle(startConfirmed: 0), startLower: nil, settlement: settlement)
        #expect(model.value == "2026-02-01 08:00:00" && !model.isDirty)

        model.setMethod(.firstUsageAfter)
        #expect(await Kit.eventually { await gate.waiting == 1 })
        model.setValue("2026-02-02 08:00:00")
        #expect(await Kit.eventually { await gate.waiting == 2 })
        #expect(model.blockReason == "处理中…")
        await gate.release(1, SettlementFixtures.startCandidate.replacingOccurrences(of: "7001", with: "7002"))
        #expect(await Kit.eventually { model.candidate != nil })
        await gate.release(0, SettlementFixtures.startCandidate)
        try await Task.sleep(for: .milliseconds(30))
        #expect(model.candidate?.usage?.id == 7002, "the late answer belongs to the earlier time")
        #expect(calls.withLock { $0.last?.path.contains("after=2026-02-02") } == true)

        calls.withLock { $0 = [] }
        #expect(await model.confirm())
        let sent = calls.withLock { $0 }
        #expect(sent.first?.method == "POST" && sent.first?.path == "/settlement/cycles/2001/start-confirm")
        #expect(sent.first?.body["source_usage_id"] == .int(7002))
        #expect(sent.contains { $0.path == "/settlement/overview" })
    }

    // MARK: - Dialog gating

    @Test("The creditor on record stays selectable after leaving the catalog")
    func creditorOptions() {
        let known = SettlementCreditorSelect.options(users: users, recordedId: 10, recordedName: "成员甲")
        #expect(known == users)
        let former = SettlementCreditorSelect.options(users: users, recordedId: 9, recordedName: "成员丁")
        #expect(former.map(\.id) == [9, 10, 2] && former[0].name == "成员丁（历史用户）")
    }

    // MARK: - Allocation texts

    private typealias Texts = SettlementAllocationText

    private func lines(_ facts: [SettlementFact]) -> [String] { facts.map { "\($0.label) \($0.value)" } }

    @Test("A split is explained by its bill, or else by the upstream records behind it")
    func allocationFacts() throws {
        var value: SettlementCalculation = try Kit.decode(SettlementFixtures.calculation)
        #expect(Texts.amount(value) == "¥98.00")
        #expect(lines(Texts.usageFacts(value)) == ["周期总消费 $20.00", "调用 42", "预估倍率 4.90×"])
        #expect(lines(Texts.billFacts(value)) == [
            "分摊方式 上游扣费分摊", "账单文件 usage.csv", "上游总扣费 ¥100.00", "本次计费 ¥98.00", "已匹配 40 条", "未匹配 2 条 · ¥2.00",
        ])
        #expect(Texts.upstream(of: value) == nil, "a bill replaces upstream records")

        value.bill = nil
        value.display?.settled = true
        #expect(Texts.billFacts(value).isEmpty && Texts.amount(value) == "¥100.00")
        #expect(Texts.usageFacts(value)[2].label == "结算倍率")
        let upstream = try #require(Texts.upstream(of: value))
        #expect(lines(Texts.upstreamFacts(upstream)) == [
            "分摊依据 上游甲",
            "上游状态 部分按平均倍率估算",
            "上游覆盖至 2026-03-01 08:00:00",
            "上游平均倍率 0.5333×",
            "已匹配 40 条 · 本地 $18.00 → 上游甲 $9.60",
            "未匹配本地（按平均倍率估算） 2 条 · $2.00",
            "仅在上游（不计入） 1 条 · $0.30",
            "工具调用 2 笔，$0.10（计入发起人）",
            "上游退款 $0.20",
        ])
        #expect(Texts.upstreamNotices(upstream).isEmpty)
        value.allocation_pending = true
        #expect(Texts.amount(value) == "待账单拆分")
    }

    @Test("Without usable upstream records the split follows local consumption and says so")
    func allocationFallback() throws {
        var upstream: SettlementUpstreamSummary = try Kit.decode(SettlementFixtures.upstream)
        let share: SettlementShare = try Kit.decode(SettlementFixtures.shareUpstream)
        #expect(Texts.shareDetail(share, upstream: upstream)
            == "本地 $12.50 · 上游甲 $10.20（含工具调用 2 笔 $0.10） · 估算 $0.50 · 等效倍率 0.848×")
        #expect(Texts.shareDetail(try Kit.decode(SettlementFixtures.shareSelf), upstream: upstream) == nil)
        #expect(Texts.shareDetail(share, upstream: nil) == nil)

        upstream.status = "no_match"
        upstream.auth = "api_key"
        #expect(Texts.upstreamFacts(upstream)[0].value == "本地消费比例" && Texts.upstreamFacts(upstream)[1].warns)
        #expect(Texts.upstreamNotices(upstream) == ["上游无覆盖，按本地消费比例分摊", "此来源只取得消耗记录，未含退款"])
        #expect(Texts.shareDetail(share, upstream: upstream) == nil)
        upstream.basis = "local"
        #expect(Texts.upstreamFacts(upstream)[0].value == "本地消费比例（已手动切换）")
        #expect(Texts.upstreamNotices(upstream).isEmpty)
    }

    @Test("What requests without a local record cost upstream is listed apart, with whether the split uses it")
    func attributedAmounts() throws {
        var upstream: SettlementUpstreamSummary = try Kit.decode(SettlementFixtures.upstream)
        #expect(!lines(Texts.upstreamFacts(upstream)).contains { $0.hasPrefix("推定归属") })
        upstream.attributed_count = 3
        upstream.attributed_amount = "0.75"
        upstream.attributed_applied = true
        let facts = lines(Texts.upstreamFacts(upstream))
        let index = try #require(facts.firstIndex(of: "推定归属 3 条 · $0.75"))
        #expect(facts[index + 1].hasPrefix("仅在上游"))
        #expect(!facts.contains { $0.hasPrefix("Sub2Ops 检测") })

        upstream.context_count = 1
        upstream.context_amount = "0.25"
        upstream.own_request_count = 4
        upstream.own_request_amount = "0.05"
        let detailed = lines(Texts.upstreamFacts(upstream))
        #expect(detailed[index] == "推定归属 3 条 · $0.75，其中按上下文 1 条 · $0.25")
        #expect(detailed[index + 2] == "Sub2Ops 检测（不计入） 4 条 · $0.05")

        var share: SettlementShare = try Kit.decode(SettlementFixtures.shareUpstream)
        share.attributed_amount = "0.50"
        #expect(Texts.shareDetail(share, upstream: upstream)
            == "本地 $12.50 · 上游甲 $10.20（含工具调用 2 笔 $0.10） · 估算 $0.50 · 推定归属 $0.50 · 等效倍率 0.848×")
        // Nothing but a failed request of their own.
        let failedOnly: SettlementShare = try Kit.decode(
            #"{"user_id":9,"user_name":"成员戊","consumption":"0","amount_fen":0,"share":"0","self_covered":false,"attributed_amount":"0.25"}"#
        )
        #expect(Texts.visibleShares([failedOnly], upstream: upstream) == [failedOnly])

        upstream.status = "no_match"
        upstream.attributed_applied = false
        #expect(lines(Texts.upstreamFacts(upstream))
            .contains("推定归属 3 条 · $0.75（未采用），其中按上下文 1 条 · $0.25"))
        #expect(Texts.shareDetail(share, upstream: upstream) == "推定归属 $0.50（未采用）")
        share.attributed_amount = "0"
        #expect(Texts.shareDetail(share, upstream: upstream) == nil)
    }

    @Test("Users without anything to pay are hidden, pending ones are not")
    func visibleShares() throws {
        let zero: SettlementShare = try Kit.decode(
            #"{"user_id":9,"user_name":"成员戊","consumption":"1.0","amount_fen":0,"share":"0","self_covered":false}"#
        )
        let pending: SettlementShare = try Kit.decode(SettlementFixtures.sharePending)
        let upstream: SettlementUpstreamSummary = try Kit.decode(SettlementFixtures.upstream)
        #expect(Texts.visibleShares([zero, pending], upstream: nil) == [pending])
        #expect(Texts.visibleShares([zero, pending], upstream: upstream) == [zero, pending])
    }

    // MARK: - Voiding

    @Test("Only a settled cycle can be voided, with the figures it was settled with")
    func voidRequest() throws {
        var cycle = try Kit.cycle()
        #expect(SettlementCycleDialogs.voidRequest(cycle) == nil)
        cycle.status = "settled"
        cycle.settlement_id = 501
        cycle.end = "2026-03-01T00:00:00.000000+00:00"
        cycle.billable_cost_fen = 9_800
        let request = try #require(SettlementCycleDialogs.voidRequest(cycle))
        #expect(request.message == "作废「示例账号 101」本次结算，并恢复为待重算周期")
        #expect(lines(request.facts) == ["周期 2026-02-01\u{A0}08:00:00\u{A0}— 2026-03-01\u{A0}08:00:00", "成本 ¥98.00"])
        #expect(request.path == "/settlements/501/void" && request.body.isEmpty)
    }
}
}

/// Holds requests until the test answers them, so replies can arrive late or out of order.
actor SettlementReplyGate {
    private var pending: [CheckedContinuation<String, Error>] = []

    var waiting: Int { pending.count }

    func reply() async throws -> String {
        try await withCheckedThrowingContinuation { pending.append($0) }
    }

    /// Answers the n-th request received; every request is answered once.
    func release(_ index: Int, _ reply: String) {
        pending[index].resume(returning: reply)
    }

    func fail(_ index: Int, _ error: Error) {
        pending[index].resume(throwing: error)
    }
}
