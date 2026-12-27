import Foundation
import os
import SwiftUI
import Testing
@testable import Sub2OpsMacOS

extension Sub2OpsMacOSTestRoot {
@Suite("Settlement account groups", .serialized)
@MainActor
struct SettlementGroupTests {
    private func decode<T: Decodable>(_ type: T.Type, _ json: String) throws -> T {
        try JSONDecoder().decode(type, from: Data(json.utf8))
    }

    private func overview() throws -> SettlementOverview { try decode(SettlementOverview.self, SettlementFixtures.overview) }

    /// The fixture group: one open, confirmed period with one member (account 104, cycle 2004).
    private func vendor() throws -> SettlementVendor {
        try #require(try decode(SettlementVendorList.self, SettlementFixtures.vendors).vendors.first)
    }

    private func settledVendor() throws -> SettlementVendor {
        var vendor = try vendor()
        vendor.periods[0].status = "settled"
        vendor.periods[0].end = "2026-03-01T00:00:00.000000+00:00"
        return vendor
    }

    private func members(_ count: Int) -> [SettlementVendorMember] {
        (1...count).map { SettlementVendorMember(account_id: $0, name: "示例账号 \($0)") }
    }

    // MARK: - Availability

    @Test("An open group can be edited, extended and settled but not renewed or archived")
    func openGroupAvailability() throws {
        let vendor = try vendor()
        let period = try #require(SettlementGroupRules.currentPeriod(vendor))
        #expect(SettlementGroupRules.addBlock(vendor) == nil)
        #expect(SettlementGroupRules.editBlock(vendor, period: period) == nil)
        #expect(SettlementGroupRules.settleBlock(period) == nil)
        #expect(SettlementGroupRules.billBlock(period) == nil)
        #expect(SettlementGroupRules.renewBlock(vendor) == "账号组已有开放账期，请先处理")
        #expect(SettlementGroupRules.archiveBlock(vendor) == "请先结束账号组的开放周期")
        #expect(SettlementGroupRules.voidBlock(period) == "账期未结算，无需作废")
        #expect(SettlementGroupRules.startConfirmBlock(period) == "起点已确认")
    }

    @Test("A settled group can be renewed, extended for the next period, voided and archived")
    func settledGroupAvailability() throws {
        var vendor = try settledVendor()
        let period = try #require(vendor.periods.first)
        #expect(SettlementGroupRules.currentPeriod(vendor) == nil)
        #expect(SettlementGroupRules.addBlock(vendor) == nil)
        #expect(SettlementGroupRules.renewBlock(vendor) == nil)
        #expect(SettlementGroupRules.archiveBlock(vendor) == nil)
        #expect(SettlementGroupRules.voidBlock(period) == nil)
        #expect(SettlementGroupRules.editBlock(vendor, period: nil) == "当前没有开放账期，请使用整组续费入口")
        #expect(SettlementGroupRules.settleBlock(nil) == "当前没有开放账期")
        #expect(SettlementGroupRules.settleBlock(period) == "当前没有开放账期")
        // Members on their way out cannot carry a renewal.
        vendor.current_members = vendor.current_members?.map {
            var member = $0
            member.renewal_excluded = true
            return member
        }
        #expect(SettlementGroupRules.renewBlock(vendor) == "没有可续费成员")
    }

    @Test("A start that is not confirmed blocks settling and bill matching")
    func unconfirmedStart() throws {
        var period = try #require(try vendor().periods.first)
        period.start_confirmed = false
        #expect(SettlementGroupRules.startConfirmBlock(period) == nil)
        #expect(SettlementGroupRules.settleBlock(period) == "请先确认账号组起点")
        #expect(SettlementGroupRules.billBlock(period) == "请先确认共同起点后再匹配账单")
    }

    @Test("A voided period waiting for recalculation blocks new members until it is settled")
    func voidedPeriod() throws {
        var vendor = try vendor()
        vendor.periods[0].end = "2026-03-01T00:00:00.000000+00:00"
        #expect(SettlementGroupRules.currentPeriod(vendor)?.id == 70)
        #expect(SettlementGroupRules.addBlock(vendor) == "请先处理已作废待重算账期，再追加账号")
        #expect(SettlementGroupRules.settleBlock(vendor.periods[0]) == nil)
        // With a running period as well, that one is current and takes the new members.
        var running = vendor.periods[0]
        running.id = 71
        running.end = nil
        vendor.periods.insert(running, at: 1)
        #expect(SettlementGroupRules.currentPeriod(vendor)?.id == 71)
        #expect(SettlementGroupRules.addBlock(vendor) == nil)
    }

    @Test("An archived group allows nothing but voiding")
    func archivedGroup() throws {
        var vendor = try settledVendor()
        vendor.archived_at = "2026-03-02T00:00:00.000000+00:00"
        #expect(SettlementGroupRules.addBlock(vendor) == "账号组已归档")
        #expect(SettlementGroupRules.renewBlock(vendor) == "账号组已归档")
        #expect(SettlementGroupRules.archiveBlock(vendor) == "账号组已归档")
        #expect(SettlementGroupRules.editBlock(vendor, period: vendor.periods[0]) == "账号组已归档")
        #expect(SettlementGroupRules.voidBlock(vendor.periods[0]) == nil)
        #expect(SettlementGroupRules.items(vendors: [vendor], accounts: []).isEmpty)
    }

    // MARK: - Members

    @Test("Only live, unconfigured accounts outside a group can be added")
    func candidates() throws {
        let accounts = try overview().accounts
        #expect(SettlementGroupRules.candidates(accounts).map(\.id) == [103])
        #expect(SettlementGroupRules.candidates(accounts, query: "账号 c").map(\.id) == [103])
        #expect(SettlementGroupRules.candidates(accounts, query: "101").isEmpty)
        var account = try #require(accounts.first { $0.id == 103 })
        account.deleted = true
        #expect(SettlementGroupRules.candidates([account]).isEmpty)
        account.deleted = false
        account.vendor_id = 7
        #expect(SettlementGroupRules.candidates([account]).isEmpty)
    }

    @Test("A group holds at most 100 accounts, counted with the ones being added")
    func memberLimit() throws {
        var vendor = try vendor()
        vendor.current_members = members(100)
        #expect(SettlementGroupRules.addBlock(vendor) == "账号组最多包含 100 个账号")
        vendor.current_members = members(99)
        #expect(SettlementGroupRules.addBlock(vendor) == nil)

        var draft = SettlementGroupDraft.editing(vendor, action: .addMembers, fallbackCreditor: 2)
        #expect(throws: RustBridgeError("请选择待配置账号")) { try draft.request(memberCount: 99) }
        draft.accountIds = [103]
        #expect(try draft.request(memberCount: 99).body["account_ids"] == .array([.int(103)]))
        draft.accountIds = [103, 104]
        #expect(throws: RustBridgeError("账号组最多包含 100 个账号")) { try draft.request(memberCount: 99) }
    }

    @Test("Deleted members are hidden and a pending split is never shown as an amount")
    func memberRowsPending() throws {
        let overview = try overview()
        let items = SettlementGroupRules.items(vendors: [try vendor()], accounts: overview.accounts)
        let item = try #require(items.first)
        #expect(item.members.map(\.account_id) == [104] && item.cycleIds == [2004])
        let rows = SettlementGroupRules.memberRows(item, accounts: overview.accounts, totals: overview.vendor_totals)
        #expect(rows == [SettlementGroupMemberRow(
            id: 104, name: "示例账号 D", cost: "待账单拆分", personal: "—", consumption: "$3.00", multiplier: "—", cycleId: 2004
        )])
        #expect(SettlementGroupRules.basis(item, accounts: overview.accounts)?.basis == "local_consumption")
        #expect(SettlementGroupRules.basisLabel("local_consumption") == "本地消费" && SettlementGroupRules.basisLabel("later") == "later")
    }

    @Test("Member amounts come from the server's split, once it exists")
    func memberRowsSplit() throws {
        var overview = try overview()
        let index = try #require(overview.accounts.firstIndex { $0.id == 104 })
        overview.accounts[index].allocation_pending = false
        overview.accounts[index].cycle?.cost_fen = 12_345
        overview.accounts[index].display?.cost_multiplier = "41.1500"
        overview.vendor_totals = [SettlementVendorTotal(
            id: 70, members: [.init(cycle_id: 2004, amount_fen: 678, allocation_pending: false)]
        )]
        var vendor = try vendor()
        // 103 has joined but has no cycle yet; 101 is leaving after this period.
        vendor.current_members = [
            SettlementVendorMember(account_id: 103, name: "旧名称"),
            SettlementVendorMember(account_id: 104, name: "示例账号 D"),
            SettlementVendorMember(account_id: 101, name: "示例账号 A", renewal_excluded: true),
        ]
        func rows() throws -> [SettlementGroupMemberRow] {
            let item = try #require(SettlementGroupRules.items(vendors: [vendor], accounts: overview.accounts).first)
            return SettlementGroupRules.memberRows(item, accounts: overview.accounts, totals: overview.vendor_totals)
        }
        #expect(try rows().map(\.cost) == ["下期生效", "¥123.45", "已选择删除，不续费"])
        #expect(try rows().map(\.personal) == ["—", "¥6.78", "—"])
        #expect(try rows()[1].multiplier == "41.1500×" && rows()[0].name == "示例账号 C")
        // An unreadable account keeps its row but shows no figures.
        overview.accounts[index].data_error = "消费记录暂不可用"
        #expect(try rows()[1].cost == "—" && rows()[1].personal == "—")
        // Last period's frozen split once the group is settled.
        vendor.periods[0].status = "settled"
        vendor.periods[0].members?[0].cost_fen = 30_000
        #expect(try rows()[1].cost == "¥300.00" && rows()[1].personal == "—")
    }

    @Test("Groups are found by their own name and by member names")
    func search() throws {
        let accounts = try overview().accounts
        let vendors = [try vendor(), try settledVendor()]
        func count(_ query: String, _ filter: SettlementAccountCosts.Filter = .all) -> Int {
            SettlementGroupRules.items(vendors: vendors, accounts: accounts, query: query, filter: filter).count
        }
        #expect(count("示例账号组") == 2 && count("账号 d") == 2 && count("没有") == 0)
        // 106 is deleted, so its name no longer finds the group.
        #expect(count("账号 F") == 0)
        #expect(count("", .open) == 1 && count("", .unconfigured) == 0 && count("", .free) == 0)
    }

    @Test("A group that cannot be settled or renewed says why, the server's reason first")
    func warnings() throws {
        var accounts = try overview().accounts
        let item = try #require(SettlementGroupRules.items(vendors: [try vendor()], accounts: accounts).first)
        #expect(SettlementGroupRules.warning(item, accounts: accounts) == nil)
        let index = try #require(accounts.firstIndex { $0.id == 104 })
        accounts[index].cost_warning = "请先确认账号组起点"
        #expect(SettlementGroupRules.warning(item, accounts: accounts) == "请先确认账号组起点")
        accounts[index].data_error = "消费记录暂不可用"
        #expect(SettlementGroupRules.warning(item, accounts: accounts) == "消费记录暂不可用")

        var unconfirmed = item
        unconfirmed.period?.start_confirmed = false
        #expect(SettlementGroupRules.warning(unconfirmed, accounts: []) == "请先确认账号组起点")
        var settled = try settledVendor()
        func warning() -> String? {
            SettlementGroupRules.items(vendors: [settled], accounts: []).first.flatMap {
                SettlementGroupRules.warning($0, accounts: [])
            }
        }
        #expect(warning() == nil)
        settled.current_members = []
        #expect(warning() == "没有可续费成员")
    }

    @Test("One selection covers groups, always whole, and the accounts outside them")
    func mixedSelection() throws {
        typealias Costs = SettlementAccountCosts
        let accounts = try overview().accounts
        var vendor = try vendor()
        var second = try #require(vendor.periods[0].members?.first)
        second.id = 2006
        vendor.periods[0].members?.append(second)
        let rows = Costs.rows(accounts, query: "", filter: .all)
        var groups = SettlementGroupRules.items(vendors: [vendor], accounts: accounts)
        #expect(Costs.selectable(groups: groups, rows: rows) == [2004, 2006, 2001, 2005])
        // 1990 is no longer settleable; one member brings in its group.
        #expect(Costs.selection([2004, 2001, 1990], groups: groups, rows: rows) == [2001, 2004, 2006])
        #expect(Costs.selection([2005], groups: groups, rows: rows) == [2005])
        #expect(Costs.selection([], groups: groups, rows: rows).isEmpty)

        // A group without a confirmed start cannot be ticked, and drops out when it was.
        vendor.periods[0].start_confirmed = false
        groups = SettlementGroupRules.items(vendors: [vendor], accounts: accounts)
        #expect(Costs.selectable(groups: groups, rows: rows) == [2001, 2005])
        #expect(Costs.selection([2004, 2001], groups: groups, rows: rows) == [2001])
    }

    // MARK: - Requests

    @Test("Creating sends the group and its first period in one request")
    func createRequest() throws {
        let now = try #require(BeijingTime.parseISO("2026-02-28T16:00:05Z"))
        var draft = SettlementGroupDraft.create(creditorId: 2, now: now)
        #expect(draft.start == "2026-03-01 00:00:05" && draft.cost == "0.00")
        #expect(throws: RustBridgeError("请填写账号组名称")) { try draft.request() }
        draft.name = " 示例新组 "
        #expect(throws: RustBridgeError("请选择待配置账号")) { try draft.request() }
        draft.accountIds = [108, 103]
        draft.cost = "12.345"
        #expect(throws: RustBridgeError("金额最多保留两位小数")) { try draft.request() }
        draft.cost = "300"
        draft.startMode = "minute_estimate"
        #expect(try draft.request() == SettlementGroupRequest(method: .post, path: "/vendors", body: .object([
            "name": .string("示例新组"),
            "cost": .string("300"),
            "creditor_id": .int(2),
            "start": .string("2026-02-28T16:00:05Z"),
            "start_mode": .string("minute_estimate"),
            "account_ids": .array([.int(103), .int(108)]),
        ])))
        draft.start = "2026-03-01"
        #expect(throws: RustBridgeError("请填写有效的时间")) { try draft.request() }
        draft.start = "2026-03-01 00:00"
        draft.creditorId = 0
        #expect(throws: RustBridgeError("请选择垫付人")) { try draft.request() }
    }

    @Test("Editing sends every member version and keeps an untouched start exact")
    func editRequest() throws {
        var vendor = try vendor()
        vendor.periods[0].start = "2026-02-01T00:00:00.123456+00:00"
        // A deleted member still belongs to the period and has to be sent along.
        vendor.periods[0].members?.append(try decode(
            SettlementCycle.self,
            SettlementFixtures.cycleRow(id: 2006, account: 106, name: "示例账号 F", vendor: "7", vendorPeriod: "70", extra: #","account_deleted":1"#)
        ))
        var draft = SettlementGroupDraft.editing(vendor, action: .edit, fallbackCreditor: 2)
        #expect(draft.cost == "300.00" && draft.creditorId == 10 && draft.start == "2026-02-01 08:00:00")
        #expect(try draft.request() == SettlementGroupRequest(method: .patch, path: "/vendor-periods/70", body: .object([
            "version": .int(2),
            "cost": .string("300.00"),
            "creditor_id": .int(10),
            "start": .string("2026-02-01T00:00:00.123456+00:00"),
            "start_mode": .string("exact"),
            "members": .array([
                .object(["cycle_id": .int(2004), "version": .int(3)]),
                .object(["cycle_id": .int(2006), "version": .int(3)]),
            ]),
        ])))
        draft.start = "2026-02-01 09:00:00"
        #expect(try draft.request().body["start"] == .string("2026-02-01T01:00:00Z"))

        let blocked = SettlementGroupDraft.editing(try settledVendor(), action: .edit, fallbackCreditor: 2)
        #expect(throws: RustBridgeError("当前没有开放账期，请使用整组续费入口")) { try blocked.request() }
    }

    @Test("Added members join the open period, or the next one when it is settled")
    func addRequest() throws {
        var draft = SettlementGroupDraft.editing(try vendor(), action: .addMembers, fallbackCreditor: 2)
        draft.accountIds = [103]
        #expect(try draft.request(memberCount: 2) == SettlementGroupRequest(method: .post, path: "/vendors/7/members", body: .object([
            "version": .int(4), "period_version": .int(2), "account_ids": .array([.int(103)]),
        ])))
        draft = SettlementGroupDraft.editing(try settledVendor(), action: .addMembers, fallbackCreditor: 2)
        draft.accountIds = [103]
        #expect(try draft.request().body["period_version"] == .null)
    }

    @Test("Renewing names the settled period by version and offers no member choice")
    func renewRequest() throws {
        var draft = SettlementGroupDraft.editing(try settledVendor(), action: .renew, fallbackCreditor: 2)
        draft.cost = "310.50"
        draft.creditorId = 3
        #expect(try draft.request() == SettlementGroupRequest(method: .post, path: "/vendors/7/renew", body: .object([
            "version": .int(4), "period_version": .int(2), "cost": .string("310.50"), "creditor_id": .int(3),
        ])))
    }

    @Test("Start confirmation, void and archive carry the versions they were shown with")
    func singleRequests() throws {
        let vendor = try vendor()
        let period = vendor.periods[0]
        let member = JSONValue.array([.object(["cycle_id": .int(2004), "version": .int(3)])])
        #expect(try SettlementGroupDraft.confirmStart(period, start: "2026-02-01 08:00:00") == SettlementGroupRequest(
            method: .post, path: "/vendor-periods/70/start-confirm",
            body: .object(["version": .int(2), "start": .string("2026-02-01T00:00:00.000000+00:00"), "members": member])
        ))
        #expect(throws: RustBridgeError("请填写有效的时间")) { try SettlementGroupDraft.confirmStart(period, start: "") }
        #expect(SettlementGroupDraft.void(periodId: 70, version: 5) == SettlementGroupRequest(
            method: .post, path: "/vendor-periods/70/void", body: .object(["version": .int(5)])
        ))
        #expect(SettlementGroupDraft.archive(vendor) == SettlementGroupRequest(
            method: .post, path: "/vendors/7/archive", body: .object(["version": .int(4)])
        ))
    }

    @Test("The newest read of a period wins, and a write re-reads what was already read")
    func reads() throws {
        let vendor = try vendor()
        var newer = vendor
        newer.periods[0].version = 9
        #expect(SettlementGroupRules.period(70, in: [[vendor], [newer]])?.version == 9)
        #expect(SettlementGroupRules.period(70, in: [[newer], [vendor]])?.version == 9)
        #expect(SettlementGroupRules.period(71, in: [[vendor]]) == nil)
        #expect(SettlementGroupRules.resources(loaded: [.overview, .orders]) == [.overview, .vendors])
        #expect(SettlementGroupRules.resources(loaded: [.history, .orders], voiding: true) == [.overview, .vendors, .history, .orders])
    }

    // MARK: - Dialogs

    @Test("Manager actions open their form, and need a group to act on")
    func dialogEntries() {
        #expect(SettlementGroupDialogs.entry(vendorId: nil, action: .create) == .form(.create, vendorId: nil))
        #expect(SettlementGroupDialogs.entry(vendorId: 7, action: .manage) == .overview)
        #expect(SettlementGroupDialogs.entry(vendorId: 7, action: .edit) == .form(.edit, vendorId: 7))
        #expect(SettlementGroupDialogs.entry(vendorId: nil, action: .renew) == .overview)
    }

    @Test("The dialog keeps the groups of its newest read when an older one answers late")
    func lateGroupList() async throws {
        let gate = SettlementReplyGate()
        SettlementCycleTestKit.install { call in
            call.path == "/settlement/vendors" ? try await gate.reply() : nil
        }
        defer { RustBridge.shared.setMockHandler(nil) }
        let api = SettlementAPI()
        let list = SettlementGroupList()
        var reads: [Task<Void, Never>] = []
        for count in 1...3 {
            reads.append(Task { await list.load(api) })
            #expect(await SettlementCycleTestKit.eventually { await gate.waiting == count })
        }
        await gate.release(2, SettlementFixtures.vendors.replacingOccurrences(of: "示例账号组", with: "新账号组"))
        await reads[2].value
        #expect(list.vendors?.map(\.name) == ["新账号组"])
        await gate.release(0, SettlementFixtures.vendors)
        await gate.fail(1, SettlementCycleTestKit.failure(status: 503))
        await reads[0].value
        await reads[1].value
        #expect(list.vendors?.map(\.name) == ["新账号组"] && list.error.isEmpty)
    }

    @Test("The dialog reads every period itself, and the block and all its steps render")
    func rendering() async throws {
        let paths = OSAllocatedUnfairLock(initialState: [String]())
        SettlementFixtures.installMock { call in
            if call.path.hasPrefix(SettlementAPI.pathPrefix) { paths.withLock { $0.append(call.path) } }
        }
        defer { RustBridge.shared.setMockHandler(nil) }
        let store = AppStore()
        defer { store.stop() }
        store.applyViewState(ViewState(connected: true, online: true, preferences: Preferences(base_url: "https://prod.example.invalid"), settlement: true))
        let settlement = SettlementStore()
        await settlement.refresh([.overview, .vendors, .accountState])

        let steps: [SettlementGroupManagerSheet.Step] = [
            .overview, .form(.create, vendorId: nil), .form(.edit, vendorId: 7), .form(.addMembers, vendorId: 7),
            .form(.renew, vendorId: 7), .confirmStart(periodId: 70), .bill(periodId: 70), .void(periodId: 70), .archive(vendorId: 7),
        ]
        for step in steps {
            paths.withLock { $0 = [] }
            let window = SyntheticClick.host(
                VStack {
                    SettlementAccountCostsView(store: store, settlement: settlement, active: true)
                    SettlementGroupManagerSheet(store: store, settlement: settlement, vendorId: nil, entry: step, onClose: {})
                },
                size: CGSize(width: 720, height: 900)
            )
            let deadline = ContinuousClock.now + .seconds(3)
            while paths.withLock({ !$0.contains("/settlement/vendors") }) && ContinuousClock.now < deadline {
                try? await Task.sleep(for: .milliseconds(5))
            }
            try? await Task.sleep(for: .milliseconds(30))
            SyntheticClick.teardown(window)
            #expect(paths.withLock { $0.contains("/settlement/vendors") }, "\(step)")
        }
    }
}
}
