import Foundation
import os
import SwiftUI
import Testing
@testable import Sub2OpsMacOS

extension Sub2OpsMacOSTestRoot {
@Suite("Settlement fixed expenses", .serialized)
@MainActor
struct SettlementExpenseTests {
    private func expenses() throws -> [SettlementExpenseCalculation] {
        try JSONDecoder().decode(SettlementExpenseList.self, from: Data(SettlementFixtures.expenses.utf8)).expenses
    }

    private let users = [
        SettlementNamedRef(id: 2, name: "成员乙"),
        SettlementNamedRef(id: 3, name: "成员丙"),
        SettlementNamedRef(id: 10, name: "成员甲"),
    ]

    @Test("Only an open expense can be edited or settled, only an issued one voided")
    func actionsFollowStatus() throws {
        let items = try expenses()
        #expect(SettlementExpenseRules.actions(items[0]) == [.detail, .edit, .settle])
        #expect(SettlementExpenseRules.actions(items[1]) == [.detail, .void])

        var item = items[0]
        item.can_settle = false
        #expect(SettlementExpenseRules.actions(item) == [.detail, .edit])
        item.expense.status = "cancelled"
        #expect(SettlementExpenseRules.actions(item) == [.detail])
        item = items[1]
        item.expense.settlement_id = nil
        #expect(SettlementExpenseRules.actions(item) == [.detail])
    }

    @Test("Expenses are searched by name, id and creditor")
    func search() throws {
        let items = try expenses()
        #expect(SettlementExpenseRules.filter(items, query: " ").count == 2)
        #expect(SettlementExpenseRules.filter(items, query: "年费").map(\.id) == [30])
        #expect(SettlementExpenseRules.filter(items, query: "31").map(\.id) == [31])
        #expect(SettlementExpenseRules.filter(items, query: "成员甲").count == 2)
        #expect(SettlementExpenseRules.filter(items, query: "没有").isEmpty)
        #expect(SettlementExpenseRules.modeLabel("equal") == "等额" && SettlementExpenseRules.modeLabel("later") == "later")
    }

    @Test("A new expense takes every user in equal parts and sends no percent")
    func newExpenseBody() throws {
        var draft = SettlementExpenseDraft(users: users, today: "2026-03-01")
        #expect(draft.creditorId == 2 && draft.members.keys.sorted() == [2, 3, 10])
        #expect(draft.problem() == "请填写费用名称")
        draft.name = "  示例费用 "
        #expect(draft.problem() == "金额最多保留两位小数，且必须大于零")
        draft.cost = "99"
        #expect(draft.problem() == nil)
        draft.toggle(3)
        #expect(draft.body(version: nil) == .object([
            "name": .string("示例费用"),
            "cost": .string("99"),
            "incurred_on": .string("2026-03-01"),
            "creditor_id": .int(2),
            "allocation_mode": .string("equal"),
            "members": .array([.object(["user_id": .int(2)]), .object(["user_id": .int(10)])]),
        ]))
    }

    @Test("Editing keeps the ratios, sends them as percent and carries the version")
    func editedExpenseBody() throws {
        let item = try expenses()[0]
        var draft = SettlementExpenseDraft(expense: item.expense)
        #expect(draft.cost == "99.00" && draft.members == [2: "60.00", 10: "40.00"])
        #expect(draft.problem() == nil)
        draft.members[2] = "60.5"
        #expect(draft.problem() == "比例最多两位小数，合计须为 100.00%")
        draft.members[10] = "39.5"
        #expect(draft.problem() == nil && draft.totalHundredths == 10_000)
        let body = draft.body(version: 1)
        #expect(body["version"] == .int(1) && body["allocation_mode"] == .string("custom"))
        #expect(body["members"] == .array([
            .object(["user_id": .int(2), "percent": .string("60.50")]),
            .object(["user_id": .int(10), "percent": .string("39.50")]),
        ]))
    }

    @Test("Amounts, dates, creditor and participants are checked before sending")
    func problems() throws {
        var valid = SettlementExpenseDraft(users: users, today: "2026-03-01")
        valid.name = "示例费用"
        valid.cost = "0.01"
        #expect(valid.problem() == nil)
        for cost in ["", "0", "0.00", "1.001", "-1", "01"] {
            var draft = valid
            draft.cost = cost
            #expect(draft.problem() == "金额最多保留两位小数，且必须大于零", "\(cost)")
        }
        for date in ["", "2026-02-30", "2026/03/01"] {
            var draft = valid
            draft.incurredOn = date
            #expect(draft.problem() == "请填写有效的日期（YYYY-MM-DD）", "\(date)")
        }
        var draft = valid
        draft.name = String(repeating: "名", count: 121)
        #expect(draft.problem() == "名称最多 120 个字符")
        draft = valid
        draft.creditorId = 0
        #expect(draft.problem() == "请选择垫付人")
        draft = valid
        draft.members = [:]
        #expect(draft.problem() == "请选择参与人")
    }

    @Test("Even ratios always add up to 100.00%, the first users taking the remainder")
    func evenRatios() {
        #expect(SettlementExpenseDraft.equalPercents([]) == [:])
        #expect(SettlementExpenseDraft.equalPercents([2, 3, 10]) == [2: "33.34", 3: "33.33", 10: "33.33"])

        var draft = SettlementExpenseDraft(users: users, today: "2026-03-01")
        draft.toggle(3)
        draft.setMode(.custom, users: users)
        #expect(draft.members == [2: "50.00", 10: "50.00"])
        draft.toggle(3)
        #expect(draft.members[3] == "0.00" && draft.totalHundredths == 10_000)
        draft.members[3] = "1.234"
        #expect(draft.totalHundredths == nil)
        // Returning to 等额 and back starts over from an even split.
        draft.setMode(.equal, users: users)
        draft.setMode(.custom, users: users)
        #expect(draft.members == [2: "33.34", 3: "33.33", 10: "33.33"])
        draft.selectAll(users)
        #expect(draft.totalHundredths == 10_000)

        #expect(SettlementExpenseDraft.hundredths("100") == 10_000 && SettlementExpenseDraft.hundredths("0.5") == 50)
        #expect(SettlementExpenseDraft.hundredths("1000") == nil && SettlementExpenseDraft.hundredths("") == nil)
    }

    @Test("Participants who are no longer active users stay on the expense they belong to")
    func formerParticipants() throws {
        let item = try expenses()[0]
        let catalog = [SettlementNamedRef(id: 10, name: "成员甲")]
        #expect(SettlementExpenseDraft.users(catalog: catalog, editing: item).map(\.name) == ["成员甲", "成员乙"])
        #expect(SettlementExpenseDraft.users(catalog: catalog, editing: nil).map(\.id) == [10])
    }

    @Test("Only an issued expense can be voided")
    func voidRequest() throws {
        let items = try expenses()
        #expect(SettlementExpenseRules.voidRequest(expenseId: items[0].id, in: items) == nil)
        let request = try #require(SettlementExpenseRules.voidRequest(expenseId: items[1].id, in: items))
        #expect(request.message == "作废「\(items[1].expense.name)」本次结算？已报已付或结清的账目无法作废。")
        #expect(request.path == SettlementPath.settlementVoid(try #require(items[1].expense.settlement_id)))
        #expect(request.body.isEmpty)
        #expect(SettlementExpenseRules.voidRequest(expenseId: 0, in: items) == nil)
    }

    @Test("Voiding re-reads the expenses and whatever order data was already read")
    func voidRefresh() {
        #expect(SettlementExpenseRules.voidResources(loaded: [.overview]) == [.expenses])
        #expect(SettlementExpenseRules.voidResources(loaded: [.orders, .netting, .catalog]) == [.expenses, .orders, .netting])
    }

    @Test("The form closes once saved, and opened again it waits for the version that save made")
    func formReopenedDuringReread() async throws {
        let gate = SettlementReplyGate()
        let hold = OSAllocatedUnfairLock(initialState: false)
        let versions = OSAllocatedUnfairLock<[JSONValue?]>(initialState: [])
        SettlementCycleTestKit.install { call in
            if call.method == "PATCH" { versions.withLock { $0.append(call.body["version"]) } }
            return call.path == "/settlement/expenses" && hold.withLock { $0 } ? try await gate.reply() : nil
        }
        defer { RustBridge.shared.setMockHandler(nil) }
        let settlement = await SettlementCycleTestKit.loadedStore([.expenses, .catalog])
        let store = DialogParityTests.onlineStore(account: Account(id: 101, name: "示例账号 A"))
        defer { store.stop() }
        let stage = DialogStage(WindowModalLayer(store: store), width: 500)
        defer { stage.close() }
        let item = try #require(settlement.expenses.first { $0.id == 31 })
        hold.withLock { $0 = true }

        SettlementExpenseDialogs.presentForm(item, store: store, settlement: settlement)
        try await Task.sleep(for: .milliseconds(120))
        await stage.pressLastButton()
        #expect(await SettlementCycleTestKit.eventually { store.windowModalView == nil })
        #expect(await SettlementCycleTestKit.eventually { await gate.waiting == 1 })

        SettlementExpenseDialogs.presentForm(item, store: store, settlement: settlement)
        try await Task.sleep(for: .milliseconds(120))
        await gate.release(0, SettlementFixtures.expenses.replacingOccurrences(of: #""version":1"#, with: #""version":2"#))
        #expect(await SettlementCycleTestKit.eventually { settlement.openRereads == 0 })
        try await Task.sleep(for: .milliseconds(120))
        await stage.pressLastButton()
        #expect(await SettlementCycleTestKit.eventually { store.windowModalView == nil })
        #expect(versions.withLock { $0 } == [.int(1), .int(2)])
        #expect(await SettlementCycleTestKit.eventually { await gate.waiting == 2 })
        await gate.release(1, SettlementFixtures.expenses)
    }

    @Test("An expense settled or gone since its button was drawn is not opened for editing")
    func settledExpenseIsRefused() async throws {
        let drawn: SettlementExpenseCalculation = try SettlementCycleTestKit.decode(SettlementFixtures.expenseOpen)
        let settled = SettlementFixtures.expenses.replacingOccurrences(
            of: #""status":"open","version":1"#, with: #""status":"settled","version":2"#
        )
        #expect(settled != SettlementFixtures.expenses)
        for list in [settled, #"{"expenses":[]}"#] {
            let writes = OSAllocatedUnfairLock<[String]>(initialState: [])
            SettlementCycleTestKit.install { call in
                if call.method != "GET" { writes.withLock { $0.append("\(call.method) \(call.path)") } }
                return call.path == "/settlement/expenses" ? list : nil
            }
            defer { RustBridge.shared.setMockHandler(nil) }
            let settlement = await SettlementCycleTestKit.loadedStore([.expenses, .catalog])
            let store = DialogParityTests.onlineStore(account: Account(id: 101, name: "示例账号 A"))
            defer { store.stop() }
            let stage = DialogStage(WindowModalLayer(store: store), width: 440)
            defer { stage.close() }

            SettlementExpenseDialogs.presentForm(drawn, store: store, settlement: settlement)
            try await Task.sleep(for: .milliseconds(120))
            #expect(store.windowModalView != nil)
            await stage.pressLastButton()
            #expect(await SettlementCycleTestKit.eventually { store.windowModalView == nil })
            #expect(writes.withLock { $0 } == [])
        }
    }

    @Test("The list and its dialogs render in light and dark")
    func rendering() async throws {
        SettlementFixtures.installMock()
        defer { RustBridge.shared.setMockHandler(nil) }
        let store = AppStore()
        defer { store.stop() }
        let settlement = SettlementStore()
        await settlement.refresh([.expenses, .catalog])
        let items = settlement.expenses
        #expect(items.count == 2)

        let window = SyntheticClick.host(
            VStack {
                SettlementExpensesView(store: store, settlement: settlement, active: true)
                SettlementExpenseFormSheet(item: items[0], store: store, settlement: settlement, onClose: {})
                SettlementSnapshotView(source: .expense(items[1]))
            },
            size: CGSize(width: 720, height: 1400)
        )
        SyntheticClick.teardown(window)
    }
}
}
