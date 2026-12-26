import Foundation
import os
import SwiftUI
import Testing
@testable import Sub2OpsMacOS

extension Sub2OpsMacOSTestRoot {
@Suite("Settlement manage tab", .serialized)
@MainActor
struct SettlementManageTests {
    private func decode<T: Decodable>(_ type: T.Type, _ json: String) throws -> T {
        try JSONDecoder().decode(type, from: Data(json.utf8))
    }

    private func fact(_ label: String, _ value: String, warns: Bool = false) -> SettlementManageFact {
        SettlementManageFact(label: label, value: value, warns: warns)
    }

    /// Polls `condition` for up to three seconds.
    private func wait(until condition: () -> Bool) async {
        let deadline = ContinuousClock.now + .seconds(3)
        while !condition() && ContinuousClock.now < deadline {
            try? await Task.sleep(for: .milliseconds(5))
        }
    }

    // MARK: - Cycles

    @Test("Row actions follow the cycle status, and group members act as a group")
    func cycleActions() throws {
        let cycles = try decode(SettlementHistory.self, SettlementFixtures.history).cycles
        let (open, settled, member) = (cycles[0], cycles[1], cycles[2])
        func actions(_ cycle: SettlementCycle, archived: Set<Int> = []) -> [SettlementCyclesView.Action] {
            SettlementCyclesView.actions(for: cycle, archivedVendorIds: archived)
        }
        #expect(actions(open) == [.detail, .edit, .settle])
        #expect(actions(settled) == [.detail, .void])
        #expect(actions(member) == [.detail, .manageGroup, .settleGroup])
        #expect(actions(member, archived: [7]) == [.detail, .settleGroup])
        var settledMember = member
        settledMember.status = "settled"
        #expect(actions(settledMember) == [.detail, .manageGroup, .voidGroup])
        settledMember.vendor_period_version = nil
        #expect(actions(settledMember) == [.detail, .manageGroup])
        var unknown = open
        unknown.status = "frozen"
        #expect(actions(unknown) == [.detail])
    }

    @Test("Cycles are searched by account, group, creditor and number, within the status filter")
    func cycleFilter() throws {
        let cycles = try decode(SettlementHistory.self, SettlementFixtures.history).cycles
        func ids(_ query: String, _ filter: String = "all") -> [Int] {
            SettlementCyclesView.filtered(cycles, query: query, filter: filter).map(\.id)
        }
        #expect(ids("") == [2001, 1990, 2004])
        #expect(ids("  账号 a ") == [2001, 1990])
        #expect(ids("账号组") == [2004])
        #expect(ids("成员甲", "settled") == [1990])
        #expect(ids("2001", "open") == [2001])
        #expect(ids("2001", "settled").isEmpty)
    }

    @Test("Settling a group member settles every open member of its period")
    func groupSettleAndVoid() throws {
        var cycles = try decode(SettlementHistory.self, SettlementFixtures.history).cycles
        let member = cycles[2]
        var sibling = member
        sibling.id = 2003
        var settledSibling = member
        settledSibling.id = 2002
        settledSibling.status = "settled"
        cycles += [sibling, settledSibling]
        #expect(SettlementCyclesView.settleIds(for: cycles[0], in: cycles) == [2001])
        #expect(SettlementCyclesView.settleIds(for: member, in: cycles) == [2003, 2004])

        // Voiding sends the newest version known, which the group list may carry first.
        var stale = member
        stale.vendor_period_version = 1
        let vendors = try decode(SettlementVendorList.self, SettlementFixtures.vendors).vendors
        #expect(SettlementCyclesView.periodVersion(for: stale, vendors: vendors) == 2)
        #expect(SettlementCyclesView.periodVersion(for: stale, vendors: []) == 1)

        #expect(SettlementCyclesView.periodText(cycles[0]) == "2026-02-01\u{A0}08:00:00\u{A0}— 进行中")
        #expect(SettlementCyclesView.periodText(member) == "示例账号组 · 2026-02-01\u{A0}08:00:00\u{A0}— 进行中")
    }

    // MARK: - Orders and netting

    @Test("The bill list shows balances, payments and the orders netting does not cover")
    func orderEntries() throws {
        let balances = try decode(SettlementNetBalanceList.self, SettlementFixtures.netBalances).balances
        let payments = try decode(SettlementNetPaymentList.self, SettlementFixtures.netPayments).payments
        var orders = try decode(SettlementOrderList.self, SettlementFixtures.orders).orders
        var netted = orders[2]
        netted.id = 9000
        netted.netting_payment_id = 4
        orders.append(netted)
        func ids(_ query: String, _ filter: String) -> [String] {
            SettlementOrdersView.entries(
                balances: balances, payments: payments, orders: orders, query: query, filter: filter
            ).map(\.id)
        }
        // A pending order is part of its balance and a netted one of its payment.
        #expect(ids("", "all") == ["balance:2:10", "balance:2:3", "payment:4", "order:9002", "order:9001"])
        #expect(ids("", "pending") == ["balance:2:10", "balance:2:3"])
        #expect(ids("", "submitted") == ["order:9002"])
        #expect(ids("", "paid") == ["payment:4", "order:9001"])
        #expect(ids("", "void").isEmpty)
        #expect(ids("成员丙", "all") == ["balance:2:3"])
        #expect(ids("9001", "all") == ["order:9001"])

        // The raw list keeps them all.
        #expect(SettlementOrdersView.filteredOrders(orders, query: "", filter: "all").map(\.id) == [9003, 9002, 9001, 9000])
        #expect(SettlementOrdersView.filteredOrders(orders, query: "固定费用", filter: "pending").map(\.id) == [9003])
    }

    @Test("Confirming a netting payment shows both sides, the order count and the amount")
    func nettingRequest() throws {
        let balances = try decode(SettlementNetBalanceList.self, SettlementFixtures.netBalances).balances
        let digest = "a74072bc37a877e903764208b30056f8a33d9f13a6dbaf60a8fe94214234c2bc"
        #expect(SettlementOrdersView.paymentRequest(balances[0]) == SettlementManageRequest(
            message: "当前用户 二 向 当前用户 十 转账 ¥3.00，结清双方 3 张订单",
            facts: [
                fact("当前用户 二 应付 当前用户 十", "¥4.01"),
                fact("当前用户 十 应付 当前用户 二", "¥1.01"),
                fact("相互抵扣", "¥1.01"),
                fact("当前用户 二 → 当前用户 十", "¥3.00"),
                fact("订单", "3 张"),
            ],
            path: "/netting/payments",
            body: ["user_a": .int(2), "user_b": .int(10), "digest": .string(digest)]
        ))
        // The net payer can be either user.
        var reversed = balances[0]
        reversed.payer_id = 10
        reversed.creditor_id = 2
        #expect(SettlementOrdersView.paymentRequest(reversed).message == "当前用户 十 向 当前用户 二 转账 ¥3.00，结清双方 3 张订单")
        #expect(SettlementOrdersView.parties(reversed) == "当前用户 十 → 当前用户 二")

        let offset = SettlementOrdersView.paymentRequest(balances[1])
        #expect(offset.message == "确认 成员乙 与 成员丙 的 2 张订单相互抵消，无需转账")
        #expect(offset.facts[3] == fact("无需付款", "¥0.00"))
        #expect(SettlementOrdersView.parties(balances[1]) == "成员乙 与 成员丙")
    }

    @Test("Only a reported order can be marked as settled, together with its batch")
    func markPaidRequest() throws {
        var orders = try decode(SettlementOrderList.self, SettlementFixtures.orders).orders
        #expect(orders.map(SettlementOrdersView.canMarkPaid) == [false, true, false])
        let single = SettlementOrdersView.markPaidRequest(orderId: 9002, in: orders)
        #expect(single == SettlementManageRequest(
            message: "标记 1 张历史待处理订单已结清 ¥62.50",
            facts: [fact("成员乙 → 成员甲 · 示例账号 A · 订单 #9002", "¥62.50")],
            path: "/orders/9002/actions",
            body: ["action": .string("mark_paid"), "version": .int(1)]
        ))

        orders[1].batch_id = 77
        var merged = orders[1]
        merged.id = 9004
        merged.amount_fen = 1050
        orders.append(merged)
        let batch = try #require(SettlementOrdersView.markPaidRequest(orderId: 9002, in: orders))
        #expect(batch.message == "标记 2 张历史待处理订单已结清 ¥73.00")
        #expect(batch.facts.map(\.value) == ["¥62.50", "¥10.50"] && batch.path == "/orders/9002/actions")
        #expect(SettlementOrdersDetailSheet.reference(merged) == "订单 #9004 · 合并单 #77")

        #expect(SettlementOrdersView.markPaidRequest(orderId: 9001, in: orders) == nil)
        #expect(SettlementOrdersView.markPaidRequest(orderId: 1, in: orders) == nil)
    }

    @Test("Note and reference are optional and limited like on the server")
    func paymentMemo() {
        func error(_ note: Int, _ reference: Int) -> String? {
            SettlementManageConfirmSheet.memoError(
                note: String(repeating: "注", count: note), reference: String(repeating: "x", count: reference)
            )
        }
        #expect(error(0, 0) == nil && error(500, 128) == nil)
        #expect(error(501, 0) == "备注不能超过 500 个字符")
        #expect(error(0, 129) == "转账凭证编号不能超过 128 个字符")

        let base: [String: JSONValue] = ["user_a": .int(2)]
        #expect(SettlementManageConfirmSheet.body(base, note: "", reference: "") == .object(base))
        #expect(SettlementManageConfirmSheet.body(base, note: "线下已转账", reference: "TX-1") == .object([
            "user_a": .int(2), "note": .string("线下已转账"), "reference": .string("TX-1"),
        ]))
    }

    @Test("After a conflict the confirmation shows the re-read figures and sends only what it shows")
    func confirmationAfterConflict() async throws {
        let calls = OSAllocatedUnfairLock(initialState: [SettlementFixtures.Call]())
        RustBridge.shared.setMockHandler { command, payload in
            guard command == "api_request", let call = SettlementFixtures.call(payload),
                  call.path.hasPrefix(SettlementAPI.pathPrefix)
            else { return "{}" }
            let writes = calls.withLock { calls in
                if call.method != "GET" { calls.append(call) }
                return calls.count
            }
            if call.method != "GET" {
                guard writes > 1 else {
                    throw RustBridgeError(failure: BridgeFailure(
                        code: "conflict", status: 409, message: "账单已变化", request_id: nil
                    ))
                }
                return #"{"id":5}"#
            }
            let reply = SettlementFixtures.reply(get: call.path) ?? "{}"
            // Before the first write the balance is the fixture; the conflict re-read finds another order.
            return writes == 0 ? reply : reply
                .replacingOccurrences(of: #""digest": "a74072bc"#, with: #""digest": "b74072bc"#)
                .replacingOccurrences(of: #""order_count": 3"#, with: #""order_count": 4"#)
        }
        defer { RustBridge.shared.setMockHandler(nil) }

        let store = AppStore()
        defer { store.stop() }
        store.applyViewState(ViewState(
            connected: true, online: true, preferences: Preferences(base_url: "https://prod.example.invalid"), settlement: true
        ))
        let settlement = SettlementStore()
        await settlement.refresh([.netting])
        #expect(settlement.netBalances.first?.order_count == 3)

        let closed = OSAllocatedUnfairLock(initialState: false)
        let sheet = SettlementManageConfirmSheet(
            store: store,
            settlement: settlement,
            title: "标记已结清",
            confirmLabel: "确认",
            collectsMemo: true,
            refreshing: [.netting],
            doneMessage: "已结清",
            request: { settlement.netBalances.first.map(SettlementOrdersView.paymentRequest) },
            onClose: { closed.withLock { $0 = true } }
        )
        // Bottom-aligned, so the confirm button stays put while the messages above it change.
        let window = SyntheticClick.host(sheet.frame(height: 700, alignment: .bottom), size: CGSize(width: 460, height: 700))
        defer { SyntheticClick.teardown(window) }
        let confirm = CGPoint(x: 415, y: 669)

        SyntheticClick.click(window, at: confirm)
        await wait { settlement.netBalances.first?.order_count == 4 }
        try await Task.sleep(for: .milliseconds(50))
        // Nothing is sent again without another confirmation.
        #expect(calls.withLock { $0.count } == 1 && !closed.withLock { $0 })

        SyntheticClick.click(window, at: confirm)
        await wait { closed.withLock { $0 } }
        #expect(closed.withLock { $0 } && store.toast == "已结清")
        let digests = calls.withLock { $0.map { $0.body["digest"]?.stringValue?.prefix(8) } }
        #expect(digests == ["a74072bc", "b74072bc"])
        #expect(calls.withLock { $0.allSatisfy { $0.path == "/settlement/netting/payments" } })
    }

    // MARK: - Order detail

    @Test("An order explains its split from the bill or the upstream records frozen with it")
    func orderAllocation() throws {
        var value = try decode(SettlementCalculation.self, SettlementFixtures.calculation)
        #expect(SettlementOrderAllocation.amount(value) == "¥98.00")
        #expect(SettlementOrderAllocation.cycleFacts(value) == [
            fact("周期总消费", "$20.00"), fact("调用", "42"), fact("预估倍率", "4.90×"),
        ])
        #expect(SettlementOrderAllocation.billFacts(value) == [
            fact("分摊方式", "上游扣费分摊"), fact("上游总扣费", "¥100.00"), fact("本次计费", "¥98.00"),
            fact("已匹配", "40 条"), fact("未匹配", "2 条 · ¥2.00"),
        ])
        // A bill decides the split, so the upstream figures would not explain it.
        #expect(SettlementOrderAllocation.upstream(value) == nil)

        value.bill = nil
        value.display?.settled = true
        #expect(SettlementOrderAllocation.billFacts(value).isEmpty)
        #expect(SettlementOrderAllocation.amount(value) == "¥100.00")
        #expect(SettlementOrderAllocation.cycleFacts(value)[2].label == "结算倍率")
        let upstream = try #require(SettlementOrderAllocation.upstream(value))
        #expect(SettlementOrderAllocation.upstreamFacts(upstream) == [
            fact("分摊依据", "上游甲"),
            fact("上游状态", "部分按平均倍率估算"),
            fact("上游覆盖至", "2026-03-01 08:00:00"),
            fact("上游平均倍率", "0.5333×"),
            fact("已匹配", "40 条 · 本地 $18.00 → 上游甲 $9.60"),
            fact("未匹配本地（按平均倍率估算）", "2 条 · $2.00"),
            fact("仅在上游（不计入）", "1 条 · $0.30"),
            fact("工具调用", "2 笔，$0.10（计入发起人）"),
            fact("上游退款", "$0.20"),
        ])
        #expect(SettlementOrderAllocation.upstreamNotes(upstream).isEmpty)
        let shares = value.allocations
        #expect(SettlementOrderAllocation.shareDetail(shares[0], upstream: upstream)
            == "本地 $12.50 · 上游甲 $10.20（含工具调用 2 笔 $0.10） · 估算 $0.50 · 等效倍率 0.848×")
        #expect(SettlementOrderAllocation.shareDetail(shares[1], upstream: upstream) == nil)
        #expect(SettlementOrderAllocation.shareDetail(shares[0], upstream: nil) == nil)

        // No upstream record matched: the split followed local consumption and says so.
        var fallback = upstream
        fallback.status = "no_match"
        fallback.auth = "api_key"
        #expect(SettlementOrderAllocation.upstreamFacts(fallback)[0] == fact("分摊依据", "本地消费比例"))
        #expect(SettlementOrderAllocation.upstreamFacts(fallback)[1].warns)
        #expect(SettlementOrderAllocation.upstreamNotes(fallback) == ["上游无覆盖，按本地消费比例分摊", "此来源只取得消耗记录，未含退款"])
        #expect(SettlementOrderAllocation.shareDetail(shares[0], upstream: fallback) == nil)
        fallback.basis = "local"
        #expect(SettlementOrderAllocation.upstreamFacts(fallback)[0] == fact("分摊依据", "本地消费比例（已手动切换）"))
        #expect(SettlementOrderAllocation.upstreamNotes(fallback).isEmpty)

        value.allocation_pending = true
        #expect(SettlementOrderAllocation.amount(value) == "待账单拆分")
    }

    @Test("Users without a part are hidden unless upstream refunded their consumption")
    func visibleShares() throws {
        let value = try decode(SettlementCalculation.self, SettlementFixtures.calculation)
        var empty = value.allocations[1]
        empty.user_id = 4
        empty.amount_fen = 0
        empty.share = "0"
        let shares = value.allocations + [empty]
        #expect(SettlementOrderAllocation.visibleShares(shares, upstream: nil).map(\.user_id) == [2, 10, 3])
        #expect(SettlementOrderAllocation.visibleShares(shares, upstream: value.upstream).map(\.user_id) == [2, 10, 3, 4])
    }

    // MARK: - Audit log

    @Test("Every recorded action has a Chinese label; an unknown one keeps its name")
    func auditLabels() {
        let recorded = SettlementAuditLabels.recorded
        #expect(recorded.count == 31 && Set(recorded.map(\.action)).count == 31)
        #expect(recorded.allSatisfy { !$0.label.isEmpty && !$0.label.contains("_") })
        #expect(SettlementAuditLabels.label("edit_cycle") == "修改成本与周期")
        #expect(SettlementAuditLabels.label("netting_payment") == "对冲结清")
        // Older records only, so the filter does not offer it.
        #expect(SettlementAuditLabels.label("merge") == "合并订单" && !recorded.contains { $0.action == "merge" })
        #expect(SettlementAuditLabels.label("new_action") == "new_action")
    }

    @Test("The audit filter sends UTC bounds and refuses an unreadable or empty range")
    func auditFilter() throws {
        typealias Filter = SettlementAuditView.Filter
        func query(_ filter: Filter) throws -> [String] {
            try filter.query().map { "\($0.name)=\($0.value ?? "")" }
        }
        #expect(try query(Filter()) == [])
        #expect(try query(Filter(action: "settle", from: "2026-02-01 08:00", to: "2026-02-02 08:00:30"))
            == ["action=settle", "from=2026-02-01T00:00:00Z", "to=2026-02-02T00:00:30Z"])
        #expect(try query(Filter(to: "2026-02-01 08:00")) == ["to=2026-02-01T00:00:00Z"])
        for invalid in [
            Filter(from: "2026-02-30 08:00"),
            Filter(to: "昨天"),
            Filter(from: "2026-02-01 08:00", to: "2026-02-01 08:00"),
            Filter(from: "2026-02-02 08:00", to: "2026-02-01 08:00"),
        ] {
            #expect(throws: RustBridgeError("请检查起止时间")) { try invalid.query() }
        }
    }

    @Test("An audit entry shows its cost change and readable payload")
    func auditEntry() throws {
        var entry = try decode(SettlementAuditPage.self, SettlementFixtures.auditPage).items[0]
        #expect(SettlementAuditView.costChange(entry) == nil)
        entry.action = "edit_cycle"
        #expect(SettlementAuditView.costChange(entry) == "¥90.00 → ¥100.00")
        entry.payload = .object(["before": .object(["cost_fen": .null])])
        #expect(SettlementAuditView.costChange(entry) == nil)
        #expect(SettlementAuditView.payloadText(.object(["path": .string("/a/b")])) == "{\n  \"path\" : \"/a/b\"\n}")
        #expect(SettlementAuditView.payloadText(nil) == "null")
    }

    @Test("The audit log pages with before and keeps its filter")
    func auditPaging() async throws {
        let calls = OSAllocatedUnfairLock(initialState: [String]())
        RustBridge.shared.setMockHandler { _, payload in
            let path = SettlementFixtures.call(payload)?.path ?? ""
            calls.withLock { $0.append(path) }
            guard path.contains("before=") else { return SettlementFixtures.auditPage }
            return #"{"items":[{"id":810,"actor_id":10,"actor_name":"成员甲","action":"settle","entity_id":501,"payload":{},"created_at":"2026-01-31T12:00:00.000000+00:00"}],"next_before":null}"#
        }
        defer { RustBridge.shared.setMockHandler(nil) }

        let feed = SettlementAuditView.makeFeed(
            api: SettlementAPI(), query: try SettlementAuditView.Filter(action: "settle").query()
        )
        await feed.load(replace: true, online: true)
        #expect(feed.items.map(\.id) == [812, 811] && feed.cursor == 811)
        await feed.load(replace: false, online: true)
        #expect(feed.items.map(\.id) == [812, 811, 810] && feed.cursor == nil && feed.error.isEmpty)
        #expect(calls.withLock { $0 } == ["/settlement/audit?action=settle", "/settlement/audit?action=settle&before=811"])
    }

    // MARK: - Account deletions

    @Test("A deletion job can be retried once it failed and cancelled until it runs")
    func deletionActions() throws {
        let jobs = try decode(SettlementDeletionJobList.self, SettlementFixtures.deletions).items
        func job(_ status: String) -> SettlementDeletionJob {
            var job = jobs[0]
            job.status = status
            return job
        }
        #expect(SettlementDeletionsView.actions(for: job("failed")) == [.retry, .cancel])
        #expect(SettlementDeletionsView.actions(for: job("queued")) == [.cancel])
        for status in ["running", "verify", "done", "cancelled", "new_state"] {
            #expect(SettlementDeletionsView.actions(for: job(status)).isEmpty)
        }
        #expect(["queued", "running", "verify", "failed", "done", "cancelled"].map {
            SettlementDeletionsView.inProgress([job($0)])
        } == [true, true, true, false, false, false])
        #expect(!SettlementDeletionsView.inProgress([]))

        #expect(SettlementDeletionsView.request(.retry, jobId: 5, in: jobs) == SettlementManageRequest(
            message: "重新删除账号「示例账号 F」？删除后无法恢复。",
            facts: [fact("账号编号", "#106"), fact("当前状态", "删除未完成")],
            path: "/account-deletions/5/retry",
            body: ["version": .int(2)]
        ))
        #expect(SettlementDeletionsView.request(.cancel, jobId: 5, in: jobs)?.path == "/account-deletions/5/cancel")
        #expect(SettlementDeletionsView.request(.retry, jobId: 5, in: [job("queued")]) == nil)
        #expect(SettlementDeletionsView.request(.cancel, jobId: 4, in: jobs) == nil)
    }

    @Test("Deletion jobs are re-read only while the block is visible and a job is in progress")
    func deletionPolling() async throws {
        let reads = OSAllocatedUnfairLock(initialState: 0)
        // Queued until the fourth read, then waiting for the admin.
        RustBridge.shared.setMockHandler { command, payload in
            guard command == "api_request", SettlementFixtures.call(payload)?.path == "/settlement/account-deletions" else { return "{}" }
            let count = reads.withLock { $0 += 1; return $0 }
            return count < 4
                ? SettlementFixtures.deletions.replacingOccurrences(of: #""status":"failed""#, with: #""status":"queued""#)
                : SettlementFixtures.deletions
        }
        defer { RustBridge.shared.setMockHandler(nil) }

        func host(active: Bool, foreground: Bool) async -> (NSWindow, AppStore, SettlementStore) {
            let store = AppStore()
            store.applyViewState(ViewState(
                foreground: foreground, connected: true, online: true,
                preferences: Preferences(base_url: "https://prod.example.invalid"), settlement: true
            ))
            let settlement = SettlementStore()
            await settlement.refresh([.deletions])
            var view = SettlementDeletionsView(store: store, settlement: settlement, active: active)
            view.pollInterval = .milliseconds(20)
            return (SyntheticClick.host(view, size: CGSize(width: 700, height: 300)), store, settlement)
        }

        for (active, foreground) in [(false, true), (true, false)] {
            reads.withLock { $0 = 0 }
            let (window, store, _) = await host(active: active, foreground: foreground)
            try await Task.sleep(for: .milliseconds(120))
            #expect(reads.withLock { $0 } == 1)
            SyntheticClick.teardown(window)
            store.stop()
        }

        reads.withLock { $0 = 0 }
        let (window, store, settlement) = await host(active: true, foreground: true)
        defer {
            SyntheticClick.teardown(window)
            store.stop()
        }
        await wait { settlement.deletions.first?.status == "failed" }
        try await Task.sleep(for: .milliseconds(120))
        #expect(reads.withLock { $0 } == 4)
    }

    // MARK: - Run status

    @Test("Run status shows times in Beijing time and marks a failed sync or account check")
    func syncFacts() throws {
        var status = try decode(SettlementOperationStatus.self, SettlementFixtures.operationStatus)
        #expect(SettlementOperationStatusView.syncFacts(status) == [
            fact("消费同步", "2026-03-01 16:00:00"),
            fact("账号核对", "2026-03-01 16:00:00"),
            fact("待处理删除", "1"),
            fact("全量对账", "2026-03-01 12:00:00"),
        ])
        #expect(SettlementOperationStatusView.alerts(status).isEmpty)

        status.sync_error = "读取失败"
        status.accounts.error = "读取失败"
        status.checkpoint = nil
        #expect(SettlementOperationStatusView.syncFacts(status) == [
            fact("消费同步", "同步异常", warns: true),
            fact("账号核对", "核对异常", warns: true),
            fact("待处理删除", "1"),
        ])
        #expect(SettlementOperationStatusView.alerts(status) == ["读取失败"])
        status.accounts.error = "账号清单读取失败"
        #expect(SettlementOperationStatusView.alerts(status) == ["读取失败", "账号清单读取失败"])

        status.sync_error = nil
        status.last_sync = nil
        #expect(SettlementOperationStatusView.syncFacts(status)[0] == fact("消费同步", "尚未同步"))
    }

    @Test("Sources that are not read count as not in use and show only why")
    func upstreamGroups() throws {
        var source = try #require(decode(SettlementOperationStatus.self, SettlementFixtures.operationStatus).upstream_sources?[0])
        func inUse(_ discovery: String) -> Bool {
            source.discovery = discovery
            return SettlementOperationStatusView.isInUse(source)
        }
        #expect(["ok", "pending", "error"].allSatisfy(inUse))
        #expect(!["unsupported", "disabled", "idle", "new_state"].contains(where: inUse))

        source.discovery = "disabled"
        source.discovery_error = "not_listed"
        source.last_error_code = "timeout"
        #expect(SettlementOperationStatusView.idleReason(source) == "已停用 · 账号已删除或缺少可用的地址与密钥")
        source.discovery_error = nil
        #expect(SettlementOperationStatusView.idleReason(source) == "已停用")
        source.discovery = "new_state"
        #expect(SettlementOperationStatusView.idleReason(source) == "new_state")

        source.account_name = nil
        #expect(SettlementOperationStatusView.name(source) == "账号 #101")
    }

    @Test("A source in use lists its credential, coverage and latest figures")
    func upstreamFacts() throws {
        let sources = try #require(decode(SettlementOperationStatus.self, SettlementFixtures.operationStatus).upstream_sources)
        #expect(SettlementOperationStatusView.sourceFacts(sources[0]) == [
            fact("类型", "上游实扣"),
            fact("凭据", "访问令牌（含退款）"),
            fact("地址", "https://upstream.example.invalid"),
            fact("覆盖", "2026-01-01 08:00:00 — 2026-03-01 08:00:00"),
            fact("最后成功", "2026-03-01 15:55:00"),
            fact("最新记录", "2026-03-01 15:50:00"),
            fact("识别于", "2026-03-01 15:55:00"),
        ])
        // Not identified yet: nothing has been read.
        #expect(SettlementOperationStatusView.sourceFacts(sources[1]) == [fact("类型", "—"), fact("凭据", "—")])

        let rates = try decode(SettlementUpstreamSource.self, """
        {"account_id":103,"kind":"sub2api_rate","auth":"api_key","discovery":"ok","covered_from":null,"covered_all":1,"covered_until":"2026-03-01T00:00:00.000000+00:00","latest_rate":"0.5","daily_days":7,"refunds_available":false}
        """)
        #expect(SettlementOperationStatusView.sourceFacts(rates) == [
            fact("类型", "倍率估算"),
            fact("凭据", "API Key"),
            fact("覆盖", "全部历史 — 2026-03-01 08:00:00"),
            fact("最后成功", "尚未成功"),
            fact("最新倍率", "0.5×"),
            fact("每日倍率", "7 天"),
        ])
        var uncovered = rates
        uncovered.covered_all = nil
        #expect(SettlementOperationStatusView.sourceFacts(uncovered)[2] == fact("覆盖", "尚未覆盖"))
    }

    @Test("Upstream error codes read as Chinese; an unknown code stays as it is")
    func upstreamErrors() throws {
        func label(_ code: String) -> String { SettlementOperationStatusView.errorLabel(code) }
        #expect(label("timeout") == "请求超时")
        #expect(label("daily:http_5xx") == "每日汇总上游服务错误 5xx")
        #expect(label("token_rejected:token_http_401") == "访问令牌被拒绝（凭据无效 401），已改用 API Key")
        #expect(label("new_code") == "new_code" && label("daily:new_code") == "每日汇总new_code")

        var companion = try #require(decode(SettlementOperationStatus.self, SettlementFixtures.operationStatus).upstream_companion)
        #expect(SettlementOperationStatusView.companionFact(companion) == fact("自动识别", "2026-03-01 15:55:00，4 个 API Key 账号"))
        companion.last_error_code = "http_403"
        #expect(SettlementOperationStatusView.companionFact(companion)
            == fact("自动识别", "读取账号凭据失败：无访问权限 403（2026-03-01 15:55:00）", warns: true))
        companion.enabled = false
        #expect(SettlementOperationStatusView.companionFact(companion) == fact("自动识别", "未启用"))
    }
}
}
