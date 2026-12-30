import CryptoKit
import Foundation
import os
import SwiftUI
import Testing
@testable import Sub2OpsMacOS

extension Sub2OpsMacOSTestRoot {
@Suite("Settlement foundation", .serialized)
@MainActor
struct SettlementTests {
    private func decode<T: Decodable>(_ type: T.Type, _ json: String) throws -> T {
        try JSONDecoder().decode(type, from: Data(json.utf8))
    }

    private nonisolated static func failure(_ code: String, status: UInt16?) -> RustBridgeError {
        RustBridgeError(failure: BridgeFailure(code: code, status: status, message: "\(code)", request_id: nil))
    }

    // MARK: - Models

    @Test("Raw SQLite rows decode 0/1 columns as flags next to computed JSON booleans")
    func flagsDecodeFromIntegersAndBooleans() throws {
        let history = try decode(SettlementHistory.self, SettlementFixtures.history)
        #expect(history.cycles.map(\.id) == [2001, 1990, 2004])
        let open = history.cycles[0]
        #expect(open.isStartConfirmed && !open.isStartLocked && !open.isAccountDeleted && !open.hasDrift)
        #expect(open.cost_fen == 10000 && open.end == nil && open.creditor_name == "成员甲")
        let settled = history.cycles[1]
        #expect(settled.isStartLocked && settled.hasDrift && settled.settlement_id == 501)
        // A group member whose bill is not split yet: no cost, and `account_deleted` rewritten as a JSON boolean.
        let member = history.cycles[2]
        #expect(member.cost_fen == nil && member.allocation_pending == true && member.isAccountDeleted)
        #expect(member.vendor_period_id == 70 && member.vendor_period_name == "示例账号组")

        #expect(try decode(SettlementFlag.self, "1").value)
        #expect(try !decode(SettlementFlag.self, "0").value)
        #expect(try decode(SettlementFlag.self, "true").value)
        #expect(throws: DecodingError.self) { try decode(SettlementFlag.self, "\"yes\"") }
    }

    @Test("Bootstrap carries the account table, account groups and account state")
    func bootstrapDecodes() throws {
        let boot = try decode(SettlementBootstrap.self, SettlementFixtures.bootstrap)
        #expect(boot.me == SettlementActor(id: 10, name: "成员甲", role: "admin"))
        #expect(boot.overview.accounts.map(\.kind) == ["paid", "free", "unconfigured", "paid", "paid"])
        let paid = boot.overview.accounts[0]
        #expect(paid.cycle?.id == 2001 && paid.isStartConfirmed && paid.can_settle == true)
        #expect(paid.upstream?.status == "partial" && paid.upstream?.daily_matched_count == nil)
        #expect(paid.display == SettlementDisplayMeta(cost_multiplier: "5.00", settled: false))
        #expect(boot.overview.accounts[2].profile_version == nil && boot.overview.accounts[2].cycle == nil)
        let grouped = boot.overview.accounts[3]
        #expect(grouped.vendor_id == 7 && grouped.allocation_pending == true && grouped.cycle?.cost_fen == nil)
        #expect(grouped.vendor_period?.isStartConfirmed == true && grouped.vendor_period?.member_ids == [104])
        let broken = boot.overview.accounts[4]
        #expect(broken.deleted && broken.data_error == "消费记录暂不可用")
        #expect(broken.total_consumption == nil && broken.record_count == nil && broken.cycle?.isStartConfirmed == false)
        #expect(boot.overview.vendor_totals?.first?.members.first?.amount_fen == nil)

        let vendor = try #require(boot.vendors.vendors.first)
        #expect(vendor.creditor_name == "成员甲" && vendor.archived_at == nil)
        #expect(vendor.current_members?.map(\.isAccountDeleted) == [false, true])
        #expect(vendor.current_members?.map(\.isRenewalExcluded) == [false, true])
        #expect(vendor.current_members?.last?.profile_version == nil)
        #expect(vendor.periods.first?.isStartConfirmed == true)
        #expect(vendor.periods.first?.members?.first?.current_name == "示例账号 D")
        #expect(boot.account_state.active_ids == [101, 102, 103, 104])
    }

    @Test("Catalog, expenses, deletions, status and audit decode in their server shapes")
    func listsDecode() throws {
        let catalog = try decode(SettlementCatalog.self, SettlementFixtures.catalog)
        #expect(catalog.accounts.map(\.deleted.value) == [false, true])
        #expect(catalog.accounts[1].earliest_usage_at == nil && catalog.users.count == 3)

        let expenses = try decode(SettlementExpenseList.self, SettlementFixtures.expenses).expenses
        #expect(expenses.map(\.id) == [31, 30])
        #expect(expenses[0].expense.members?.map(\.weight) == [6000, 4000] && expenses[0].can_settle == true)
        #expect(expenses[1].expense.status == "settled" && expenses[1].can_settle == nil)

        let deletions = try decode(SettlementDeletionJobList.self, SettlementFixtures.deletions).items
        #expect(deletions.map(\.isActive) == [true, false] && deletions[0].error == "上游删除失败")

        let status = try decode(SettlementOperationStatus.self, SettlementFixtures.operationStatus)
        #expect(status.pending_deletions == 1 && status.checkpoint?.watermark == 98765)
        #expect(status.upstream_sources?.map(\.discovery) == ["ok", "pending"])
        #expect(status.upstream_sources?[1].kind == nil && status.upstream_sources?[1].refunds_available == false)
        #expect(status.upstream_companion?.accounts == 4 && status.accounts.revision == "000042")

        let audit = try decode(SettlementAuditPage.self, SettlementFixtures.auditPage)
        #expect(audit.next_before == 811 && audit.items[1].entity_id == nil)
        #expect(audit.items[0].payload?["after"]?["cost_fen"] == .int(10000))

        let file = try decode(SettlementFile.self, SettlementFixtures.auditExport)
        #expect(file.file_name == "settlement-audit.csv" && file.content.hasSuffix("修改周期\n"))
        #expect(try decode(SettlementStartCandidate.self, SettlementFixtures.startCandidate).usage?.id == 7001)
    }

    @Test("Orders and netting decode, including the golden netting vectors")
    func ordersAndNettingDecode() throws {
        let orders = try decode(SettlementOrderList.self, SettlementFixtures.orders).orders
        #expect(orders.map(\.status) == ["pending", "submitted", "paid"])
        #expect(orders.map(\.hasDrift) == [false, true, false])
        #expect(orders[0].source_type == "fixed_expense" && orders[0].cycle_id == nil && orders[0].incurred_on == "2026-02-15")
        #expect(orders[2].paid_at != nil && orders[2].start == "2026-01-01T00:00:00.000000+00:00")

        let golden = try decode(SettlementNetBalance.self, SettlementFixtures.goldenNetBalance)
        #expect(golden.amount_fen == 300 && golden.offset_fen == 101 && golden.payer_id == 2 && golden.id == nil)
        // Orders frozen into a netting snapshot carry only the base columns.
        let frozen = try decode(SettlementOrder.self, SettlementFixtures.goldenNetOrder)
        #expect(frozen.amount_fen == 301 && frozen.start == nil && frozen.drift == nil && !frozen.hasDrift)

        let balances = try decode(SettlementNetBalanceList.self, SettlementFixtures.netBalances).balances
        #expect(balances[1].payer_id == nil && balances[1].amount_fen == 0)
        let payment = try #require(try decode(SettlementNetPaymentList.self, SettlementFixtures.netPayments).payments.first)
        #expect(payment.id == 4 && payment.note == "线下已转账" && payment.reference == "TX-0001")
        #expect(try decode(SettlementNetBalance.self, SettlementFixtures.netDetail).orders?.count == 1)
    }

    @Test("Calculations, previews and bill previews decode, including the golden reconcile vectors")
    func calculationsAndPreviewsDecode() throws {
        let calculation = try decode(SettlementCalculation.self, SettlementFixtures.calculation)
        #expect(calculation.allocations.map(\.isPending) == [false, false, true])
        #expect(calculation.allocations[0].tool_count == 2 && calculation.allocations[1].upstream_amount == nil)
        #expect(calculation.bill?.billable_cost_fen == 9800 && calculation.bill?.manual_summary == nil)
        #expect(calculation.coverage_warnings?.first?.account_id == nil && calculation.isStartConfirmed)

        let detail = try decode(SettlementOrderDetail.self, SettlementFixtures.orderDetail)
        guard case .cycle(let snapshot) = detail.snapshot else {
            Issue.record("order snapshot should be a cycle calculation")
            return
        }
        #expect(snapshot.cycle.id == 2001 && detail.order.id == 9001 && !detail.drift)
        let expenseSource = try decode(SettlementAllocationSource.self, SettlementFixtures.expenseOpen)
        guard case .expense(let expense) = expenseSource else {
            Issue.record("fixed_expense should decode as an expense calculation")
            return
        }
        #expect(expense.expense.name == "示例固定费用" && expenseSource.allocations.count == 2)

        let preview = try decode(SettlementPreview.self, SettlementFixtures.preview)
        #expect(preview.id == "pv-0001" && preview.cycles.count == 1 && preview.expenses?.count == 1)

        // Raw allocation results have no `user_name`.
        let shares = try decode([SettlementShare].self, SettlementFixtures.goldenAllocations)
        #expect(shares.map(\.amount_fen) == [67, 67, 67] && shares.map(\.self_covered) == [false, true, false])
        #expect(shares[0].user_name == nil)

        let bill = try decode(SettlementBillPreview.self, SettlementFixtures.billPreview)
        #expect(bill.id == "bp-0001" && bill.total == "2.005000" && bill.cost_fen == 201)
        #expect(bill.matched_count == 3 && bill.unmatched_count == 1 && bill.outside_amount == "2.50")
        #expect(bill.can_confirm && bill.difference_required == false && bill.allocations.count == 3)

        let group = try decode(SettlementVendorBillPreview.self, SettlementFixtures.vendorBillPreview)
        #expect(group.basis == "manual_supplement" && group.bill_total_fen == 29500 && group.difference_amount == "2.000000")
        #expect(group.accounts.first?.manual_amount == "3.000000" && group.accounts.first?.weight == "1")
        #expect(group.manual_basis?.ambiguous_usage_ids == [7002] && group.manual_summary?.accounts.first?.request_count == 1)
        #expect(group.local_unmatched?.map(\.reason) == ["missing", "ambiguous"])
        #expect(group.local_unmatched?.map(\.rate) == ["0.500000", nil])
    }

    // MARK: - Formatting

    @Test("Money, consumption and ratios follow the settlement web client")
    func moneyFormatting() throws {
        #expect(SettlementFormat.money(123_456) == "¥1,234.56")
        #expect(SettlementFormat.money(5) == "¥0.05")
        #expect(SettlementFormat.money(-1_000_005) == "-¥10,000.05")
        #expect(SettlementFormat.money(0) == "¥0.00")
        #expect(SettlementFormat.money(nil) == "—")
        #expect(SettlementFormat.costInput(123_450) == "1234.50")
        #expect(SettlementFormat.costInput(7) == "0.07")

        #expect(SettlementFormat.consumption("1234.5") == "$1,234.50")
        #expect(SettlementFormat.consumption("0.005") == "$0.01")
        #expect(SettlementFormat.consumption(nil) == "—")
        #expect(SettlementFormat.usd("0.12345") == "$0.1235")
        #expect(SettlementFormat.usd("12") == "$12.00")
        #expect(SettlementFormat.usd("1234.5") == "$1,234.50")
        #expect(SettlementFormat.ratio("0.53330") == "0.5333×")
        #expect(SettlementFormat.ratio("2") == "2×")
        #expect(SettlementFormat.ratio("1234.56789") == "1234.5679×")
        #expect(SettlementFormat.billedMoney("0.004") == "不足 ¥0.01")
        #expect(SettlementFormat.billedMoney("0") == "¥0.00")
        #expect(SettlementFormat.billedMoney("1234.565") == "¥1,234.57")
        #expect(SettlementFormat.billedMoney("abc") == "—")

        let shares = try decode([SettlementShare].self, "[\(SettlementFixtures.shareUpstream),\(SettlementFixtures.sharePending)]")
        #expect(SettlementFormat.shareMoney(shares[0]) == "¥62.50" && SettlementFormat.sharePercent(shares[0]) == "62.50%")
        #expect(SettlementFormat.shareMoney(shares[1]) == "待定" && SettlementFormat.sharePercent(shares[1]) == "待定")
        let third = try decode([SettlementShare].self, SettlementFixtures.goldenAllocations)[0]
        #expect(SettlementFormat.sharePercent(third) == "33.33%")
    }

    @Test("Input patterns accept what the server accepts")
    func inputValidation() {
        #expect(["0", "12", "12.5", "9999999999.99"].allSatisfy(SettlementFormat.isAmount))
        #expect(["", "01", "1.234", "-1", "1.", "12345678901", " 1"].allSatisfy { !SettlementFormat.isAmount($0) })
        #expect(["0", "100", "33.33"].allSatisfy(SettlementFormat.isPercent))
        #expect(["1000", "1.234", "abc"].allSatisfy { !SettlementFormat.isPercent($0) })
        #expect(["0", "0.5", "12.123456"].allSatisfy(SettlementFormat.isRate))
        #expect(["0.1234567", "00.5", ".5"].allSatisfy { !SettlementFormat.isRate($0) })
    }

    @Test("Settlement times are Beijing time with the year")
    func timeFormatting() throws {
        #expect(SettlementFormat.time("2025-01-15T00:00:00.000000+00:00") == "2025-01-15 08:00:00")
        #expect(SettlementFormat.time("2025-12-31T16:30:05Z", precision: .minute) == "2026-01-01 00:30")
        #expect(SettlementFormat.time(nil) == "进行中")
        #expect(SettlementFormat.time("", empty: "—") == "—")
        #expect(SettlementFormat.time("not a time") == "时间未知")
        #expect(SettlementFormat.period("2026-02-01T00:00:00Z", "2026-03-01T00:00:00Z") == "2026-02-01\u{A0}08:00:00\u{A0}— 2026-03-01\u{A0}08:00:00")
        #expect(SettlementFormat.period("2026-02-01T00:00:00Z", nil) == "2026-02-01\u{A0}08:00:00\u{A0}起")
        #expect(SettlementFormat.inputTime("2026-02-01T00:00:00.000000+00:00") == "2026-02-01 08:00:00")
        #expect(SettlementFormat.inputTime(nil) == "")
        #expect(try SettlementFormat.isoFromInput("2026-02-01 08:00:00") == "2026-02-01T00:00:00Z")
        #expect(try SettlementFormat.isoFromInput(" 2026-02-01T08:00 ") == "2026-02-01T00:00:00Z")
        #expect(throws: RustBridgeError("请填写有效的时间")) { try SettlementFormat.isoFromInput("2026-02-30 08:00") }
    }

    @Test("Statuses map to labels and symbols and fall back to the raw value")
    func statusLabels() {
        #expect(["pending", "submitted", "paid", "void", "open", "settled"].map(SettlementFormat.statusLabel)
            == ["待付款", "待管理员处理", "已结清", "已作废", "进行中", "已结算"])
        #expect(SettlementFormat.statusLabel("archived") == "archived")
        #expect(SettlementFormat.statusSymbol("paid") == "checkmark.circle" && SettlementFormat.statusSymbol("open") == "clock")
        #expect(["pending", "paid", "open", "void", "submitted", "settled"].allSatisfy {
            NSImage(systemSymbolName: SettlementFormat.statusSymbol($0), accessibilityDescription: nil) != nil
        })
        #expect(NSImage(systemSymbolName: AppPage.settlement.symbolName, accessibilityDescription: nil) != nil)
        #expect(["queued", "running", "verify", "failed", "done"].map(SettlementFormat.deletionLabel)
            == ["等待删除", "删除中", "等待核验", "删除未完成", "done"])
        #expect(SettlementFormat.upstreamKindLabel("new_api") == "上游实扣" && SettlementFormat.upstreamKindLabel(nil) == "—")
        #expect(SettlementFormat.upstreamAuthLabel("api_key") == "API Key")
        #expect(SettlementFormat.upstreamDiscoveryLabel("pending") == "尚无数据" && SettlementFormat.upstreamDiscoveryLabel("later") == "later")
        #expect(SettlementFormat.upstreamStatusLabel("zero_upstream") == "上游扣费合计为 0")
        #expect(SettlementFormat.upstreamStatusLabel("covered_all") == "covered_all")
    }

    @Test("Only upstream statuses that block settling produce a blocking message")
    func upstreamBlocking() throws {
        func summary(_ status: String) throws -> SettlementUpstreamSummary {
            try decode(SettlementUpstreamSummary.self, #"{"kind":"new_api","label":"上游甲","status":\#(status),"basis":"auto"}"#)
        }
        #expect(try SettlementFormat.upstreamBlockingMessage(summary(#""stale""#)) == "上游记录尚未覆盖到截止时间，请重新抓取并核算")
        #expect(try SettlementFormat.upstreamBlockingMessage(summary(#""backfilling""#)) != nil)
        #expect(try SettlementFormat.upstreamBlockingMessage(summary(#""blocked""#)) != nil)
        #expect(try SettlementFormat.upstreamBlockingMessage(summary(#""partial""#)) == nil)
        #expect(try SettlementFormat.upstreamBlockingMessage(summary("null")) == nil)
        #expect(SettlementFormat.upstreamBlockingMessage(nil) == nil)
    }

    // MARK: - API client

    @Test("Request paths are the settlement route under /settlement with an RFC 3986 query")
    func requestPaths() {
        #expect(SettlementAPI.requestPath(SettlementPath.overview) == "/settlement/overview")
        #expect(SettlementAPI.requestPath(SettlementPath.orders, query: [URLQueryItem(name: "scope", value: "all")])
            == "/settlement/orders?scope=all")
        #expect(SettlementAPI.requestPath(SettlementPath.audit, query: [
            URLQueryItem(name: "action", value: "cycle_edit"),
            URLQueryItem(name: "from", value: "2026-02-01T00:00:00Z"),
            URLQueryItem(name: "before", value: "811"),
        ]) == "/settlement/audit?action=cycle_edit&from=2026-02-01T00%3A00%3A00Z&before=811")
        #expect(SettlementAPI.requestPath(SettlementPath.cycleStartCandidate(2001), query: [
            URLQueryItem(name: "after", value: "2026-02-01T00:00:00+08:00"),
        ]) == "/settlement/cycles/2001/start-candidate?after=2026-02-01T00%3A00%3A00%2B08%3A00")
        #expect(SettlementPath.accountFree(101) == "/accounts/101/free")
        #expect(SettlementPath.accountUpgradePaid(101) == "/accounts/101/upgrade-paid")
        #expect(SettlementPath.accountDeletionRetry(5) == "/account-deletions/5/retry")
        #expect(SettlementPath.settlementVoid(501) == "/settlements/501/void")
        #expect(SettlementPath.vendorPeriodVoid(70) == "/vendor-periods/70/void")
        #expect(SettlementPath.orderActions(9001) == "/orders/9001/actions")
        #expect(SettlementPath.nettingBalance(2, 10) == "/netting/balances/2/10")
        // The CSV exports use the dot-less desktop aliases.
        #expect(SettlementPath.auditExport == "/audit-export")
        #expect(SettlementPath.cycleUnmatchedExport(2001, preview: "bp-0001") == "/cycles/2001/bill-previews/bp-0001/unmatched-export")
        #expect(SettlementPath.vendorPeriodUnmatchedExport(70, preview: "vbp 1") == "/vendor-periods/70/bill-previews/vbp%201/unmatched-export")
    }

    @Test("Write signatures ignore key order and tell requests apart")
    func signatures() async {
        func signature(_ method: String, _ path: String, _ body: [String: JSONValue]) async -> SHA256.Digest {
            await SettlementAPI.signature(method: method, path: path, body: .object(body))
        }
        let base = await signature("POST", "/settlement/cycles", ["b": .int(1), "a": .string("x")])
        let same = await signature("POST", "/settlement/cycles", ["a": .string("x"), "b": .int(1)])
        let others = [
            await signature("POST", "/settlement/cycles", ["a": .string("x"), "b": .int(2)]),
            await signature("PATCH", "/settlement/cycles", ["a": .string("x"), "b": .int(1)]),
            await signature("POST", "/settlement/cycles/1", ["a": .string("x"), "b": .int(1)]),
        ]
        #expect(base == same && !others.contains(base) && Set(others).count == 3)
    }

    @Test("An idempotency key is kept only while the outcome of a write is unknown")
    func idempotencyKeyRetentionRule() {
        #expect(SettlementAPI.keepsIdempotencyKey(after: Self.failure("network_unavailable", status: nil)))
        #expect(SettlementAPI.keepsIdempotencyKey(after: Self.failure("network_timeout", status: nil)))
        #expect(SettlementAPI.keepsIdempotencyKey(after: Self.failure("http_error", status: 500)))
        #expect(SettlementAPI.keepsIdempotencyKey(after: Self.failure("http_error", status: 503)))
        #expect(SettlementAPI.keepsIdempotencyKey(after: Self.failure("body_interrupted", status: 200)))
        #expect(SettlementAPI.keepsIdempotencyKey(after: Self.failure("body_timeout", status: 200)))
        #expect(SettlementAPI.keepsIdempotencyKey(after: RustBridgeError.connectionChanged))
        #expect(SettlementAPI.keepsIdempotencyKey(after: CancellationError()))
        #expect(SettlementAPI.keepsIdempotencyKey(after: Self.failure("invalid_response", status: 200)))
        #expect(SettlementAPI.keepsIdempotencyKey(after: Self.failure("http_error", status: 429)))
        #expect(!SettlementAPI.keepsIdempotencyKey(after: Self.failure("http_error", status: 400)))
        #expect(!SettlementAPI.keepsIdempotencyKey(after: Self.failure("conflict", status: 409)))
        #expect(!SettlementAPI.keepsIdempotencyKey(after: Self.failure("auth_rejected", status: 401)))
    }

    @Test("Writes send idempotency_key and reuse it when retried after a 5xx or a network failure")
    func idempotencyKeyReuse() async throws {
        let calls = OSAllocatedUnfairLock(initialState: [SettlementFixtures.Call]())
        let outcomes = OSAllocatedUnfairLock(initialState: [RustBridgeError?]())
        SettlementFixtures.installMock { call in
            calls.withLock { $0.append(call) }
            if let failure = outcomes.withLock({ $0.isEmpty ? nil : $0.removeFirst() }) {
                throw failure
            }
        }
        defer { RustBridge.shared.setMockHandler(nil) }

        let api = SettlementAPI()
        let body: JSONValue = .object(["action": .string("mark_paid"), "version": .int(1)])
        func markPaid() async throws -> JSONValue {
            try await api.send(.post, SettlementPath.orderActions(9001), body: body)
        }

        // 503, then a network failure, then success: one key for all three attempts.
        outcomes.withLock { $0 = [Self.failure("http_error", status: 503), Self.failure("network_unavailable", status: nil), nil] }
        await #expect(throws: RustBridgeError.self) { try await markPaid() }
        await #expect(throws: RustBridgeError.self) { try await markPaid() }
        #expect(try await markPaid() == .object(["id": .int(1), "version": .int(2)]))
        // The answered request released its key; the same request sent again is a new write.
        _ = try await markPaid()
        // A definite 4xx also releases the key.
        outcomes.withLock { $0 = [Self.failure("conflict", status: 409)] }
        await #expect(throws: RustBridgeError.self) { try await markPaid() }
        _ = try await markPaid()
        // A different body never shares a key.
        let _: JSONValue = try await api.send(.post, SettlementPath.orderActions(9001), body: .object(["action": .string("mark_paid"), "version": .int(2)]))
        let _: SettlementOrderList = try await api.get(SettlementPath.orders, query: [URLQueryItem(name: "scope", value: "all")])

        let seen = calls.withLock { $0 }
        #expect(seen.count == 8)
        #expect(seen.prefix(7).allSatisfy { $0.method == "POST" && $0.path == "/settlement/orders/9001/actions" })
        let keys = seen.prefix(7).map { $0.idempotencyKey ?? "" }
        #expect(keys.allSatisfy { UUID(uuidString: $0) != nil })
        #expect(keys[0] == keys[1] && keys[1] == keys[2])
        #expect(Set([keys[2], keys[3], keys[4], keys[5], keys[6]]).count == 5)
        #expect(seen[0].body == body)
        // Reads carry no key.
        #expect(seen[7] == SettlementFixtures.Call(method: "GET", path: "/settlement/orders?scope=all", body: .null, idempotencyKey: nil))
    }

    @Test("Bridge api calls only add idempotency_key when one is given")
    func bridgeIdempotencyArgument() async throws {
        struct Body: Encodable, Sendable { let version: Int }
        let payloads = OSAllocatedUnfairLock(initialState: [[String: JSONValue]]())
        RustBridge.shared.setMockHandler { _, payload in
            let args = try JSONDecoder().decode([String: JSONValue].self, from: Data(payload.utf8))
            payloads.withLock { $0.append(args) }
            return "{}"
        }
        defer { RustBridge.shared.setMockHandler(nil) }

        let _: JSONValue = try await RustBridge.shared.api("POST", "/x", body: .object(["version": .int(1)]), idempotencyKey: "key-1")
        let _: JSONValue = try await RustBridge.shared.api("POST", "/x", encodable: Body(version: 1), idempotencyKey: "key-2")
        try await RustBridge.shared.apiVoid("POST", "/x", idempotencyKey: "key-3")
        let _: JSONValue = try await RustBridge.shared.api("POST", "/x", body: .object(["version": .int(1)]))
        let _: JSONValue = try await RustBridge.shared.api("POST", "/x", encodable: Body(version: 1))
        try await RustBridge.shared.apiVoid("POST", "/x")

        let seen = payloads.withLock { $0 }
        #expect(seen.map { $0["idempotency_key"] } == [.string("key-1"), .string("key-2"), .string("key-3"), nil, nil, nil])
        #expect(seen.allSatisfy { $0["method"] == .string("POST") && $0["path"] == .string("/x") })
        #expect(seen[1]["body"] == .object(["version": .int(1)]) && Set(seen[4].keys) == ["method", "path", "body"])
    }

    @Test("A bill CSV is sent as text and limited to 10 MiB")
    func csvField() throws {
        #expect(try SettlementAPI.csvField(Data("时间,金额\n2026-02-01,1.5\n".utf8)) == "时间,金额\n2026-02-01,1.5\n")
        #expect(try SettlementAPI.csvField(Data(count: SettlementAPI.maxCSVBytes)).utf8.count == SettlementAPI.maxCSVBytes)
        #expect(throws: RustBridgeError("CSV 不能超过 10 MB")) {
            try SettlementAPI.csvField(Data(count: SettlementAPI.maxCSVBytes + 1))
        }
    }

    // MARK: - Store

    @Test("The first overview read is bootstrap; later reads keep the last good data on failure")
    func storeLoadsAndKeepsLastGoodData() async throws {
        let paths = OSAllocatedUnfairLock(initialState: [String]())
        let failing = OSAllocatedUnfairLock(initialState: false)
        SettlementFixtures.installMock { call in
            paths.withLock { $0.append(call.path) }
            if failing.withLock({ $0 }) {
                throw Self.failure("http_error", status: 503)
            }
        }
        defer { RustBridge.shared.setMockHandler(nil) }

        let store = SettlementStore()
        #expect(!store.hasLoaded([.overview]) && store.error([.overview]).isEmpty)
        await store.refresh([.overview, .vendors, .accountState])
        #expect(paths.withLock { $0 } == ["/settlement/bootstrap"])
        #expect(store.hasLoaded([.overview, .vendors, .accountState]) && !store.isLoading([.overview]))
        #expect(store.overview?.accounts.count == 5 && store.vendors.map(\.id) == [7])
        #expect(store.accountState?.revision == "000042")

        paths.withLock { $0 = [] }
        await store.refresh([.overview, .vendors, .orders, .netting, .expenses, .deletions, .status, .history, .catalog, .accountState])
        #expect(Set(paths.withLock { $0 }) == [
            "/settlement/overview", "/settlement/vendors?view=summary", "/settlement/orders?scope=all",
            "/settlement/netting/balances?scope=all", "/settlement/netting/payments?scope=all",
            "/settlement/expenses", "/settlement/account-deletions", "/settlement/operations/status",
            "/settlement/history", "/settlement/catalog", "/settlement/accounts/state",
        ])
        #expect(store.hasLoaded(Set(SettlementStore.Resource.allCases)) && store.errors.isEmpty)
        #expect(store.orders.count == 3 && store.netBalances.count == 2 && store.netPayments.count == 1)
        #expect(store.expenses.count == 2 && store.deletions.count == 2 && store.history?.cycles.count == 3)
        #expect(store.status?.pending_deletions == 1 && store.userName(2) == "成员乙" && store.userName(99) == "用户 #99")

        failing.withLock { $0 = true }
        await store.refresh([.orders, .expenses])
        #expect(store.orders.count == 3 && store.expenses.count == 2)
        #expect(store.error([.orders]) == "http_error" && store.error([.expenses, .history]) == "http_error")
        #expect(store.error([.history]).isEmpty && !store.isLoading([.orders, .expenses]))

        failing.withLock { $0 = false }
        await store.refresh([.orders])
        #expect(store.error([.orders]).isEmpty && store.error([.expenses]) == "http_error")
    }

    @Test("A late bootstrap fills in what is missing but never replaces a newer read of the account groups")
    func lateBootstrap() async throws {
        let gate = SettlementReplyGate()
        let failing = OSAllocatedUnfairLock(initialState: false)
        SettlementCycleTestKit.install { call in
            switch call.path {
            case "/settlement/bootstrap":
                return try await gate.reply()
            case "/settlement/vendors?view=summary":
                if failing.withLock({ $0 }) { throw Self.failure("http_error", status: 503) }
                return SettlementFixtures.vendors.replacingOccurrences(of: "示例账号组", with: "新账号组")
            default:
                return nil
            }
        }
        defer { RustBridge.shared.setMockHandler(nil) }

        let store = SettlementStore()
        let first = Task { await store.refresh([.overview]) }
        #expect(await SettlementCycleTestKit.eventually { await gate.waiting == 1 })
        await store.refresh([.vendors])
        #expect(store.vendors.map(\.name) == ["新账号组"])
        await gate.release(0, SettlementFixtures.bootstrap)
        await first.value
        #expect(store.vendors.map(\.name) == ["新账号组"] && store.hasLoaded([.overview, .vendors, .accountState]))
        #expect(store.overview?.accounts.count == 5 && store.accountState?.revision == "000042")

        // An error from before the bootstrap is gone with its answer; a later one stays.
        let other = SettlementStore()
        failing.withLock { $0 = true }
        await other.refresh([.vendors])
        #expect(!other.error([.vendors]).isEmpty)
        let second = Task { await other.refresh([.overview]) }
        #expect(await SettlementCycleTestKit.eventually { await gate.waiting == 2 })
        await gate.release(1, SettlementFixtures.bootstrap)
        await second.value
        #expect(other.errors.isEmpty && other.vendors.map(\.name) == ["示例账号组"])
    }

    @Test("Coming back during the first read shows its answer instead of waiting for the next one")
    func firstAnswerWins() async throws {
        let gate = SettlementReplyGate()
        SettlementCycleTestKit.install { call in
            call.path == "/settlement/bootstrap" ? try await gate.reply() : nil
        }
        defer { RustBridge.shared.setMockHandler(nil) }
        let store = SettlementStore()
        let left = Task { await store.refresh([.overview]) }
        #expect(await SettlementCycleTestKit.eventually { await gate.waiting == 1 })
        let back = Task { await store.refresh([.overview]) }
        #expect(await SettlementCycleTestKit.eventually { await gate.waiting == 2 })
        await gate.release(0, SettlementFixtures.bootstrap)
        await left.value
        #expect(store.hasLoaded([.overview, .vendors, .accountState]) && store.isLoading([.overview]))
        await gate.fail(1, Self.failure("http_error", status: 503))
        await back.value
        #expect(store.overview?.accounts.count == 5 && store.error([.overview]) == "http_error")
        #expect(!store.isLoading([.overview]))
    }

    @Test("Reading the same data again notifies nobody; changed data does")
    func equalDataIsNotWrittenAgain() async throws {
        let renamed = OSAllocatedUnfairLock(initialState: false)
        SettlementCycleTestKit.install { call in
            guard call.path == "/settlement/overview", renamed.withLock({ $0 }) else { return nil }
            return SettlementFixtures.overview.replacingOccurrences(of: "示例账号 A", with: "改名账号")
        }
        defer { RustBridge.shared.setMockHandler(nil) }
        let all = Set(SettlementStore.Resource.allCases)
        let store = SettlementStore()
        await store.refresh(all)
        await store.refresh(all)

        let notified = OSAllocatedUnfairLock(initialState: 0)
        withObservationTracking {
            _ = (store.overview, store.vendors, store.accountState, store.catalog, store.history, store.orders)
            _ = (store.netBalances, store.netPayments, store.expenses, store.deletions, store.status)
            _ = (store.loaded, store.errors)
        } onChange: {
            notified.withLock { $0 += 1 }
        }
        await store.refresh(all)
        #expect(store.errors.isEmpty && notified.withLock { $0 } == 0)
        renamed.withLock { $0 = true }
        await store.refresh([.overview])
        #expect(notified.withLock { $0 } == 1)
    }

    @Test("A write re-reads what it changes, also after a conflict")
    func storeMutateRefreshes() async throws {
        let calls = OSAllocatedUnfairLock(initialState: [SettlementFixtures.Call]())
        let conflict = OSAllocatedUnfairLock(initialState: false)
        SettlementFixtures.installMock { call in
            calls.withLock { $0.append(call) }
            if call.method != "GET", conflict.withLock({ $0 }) {
                throw Self.failure("conflict", status: 409)
            }
        }
        defer { RustBridge.shared.setMockHandler(nil) }

        let store = SettlementStore()
        // Forms read the catalog once; asking again costs no request.
        await store.loadIfNeeded([.catalog])
        await store.loadIfNeeded([.catalog])
        #expect(calls.withLock { $0.map(\.path) } == ["/settlement/catalog"] && store.catalog?.users.count == 3)
        calls.withLock { $0 = [] }

        let reply: JSONValue = try await store.mutate(
            .post, SettlementPath.accountDeletionRetry(5), body: .object(["version": .int(2)]), refreshing: [.deletions]
        )
        #expect(reply["version"] == .int(2) && store.deletions.count == 2)
        #expect(calls.withLock { $0.map(\.path) } == ["/settlement/account-deletions/5/retry", "/settlement/account-deletions"])

        calls.withLock { $0 = [] }
        conflict.withLock { $0 = true }
        do {
            try await store.mutateVoid(.post, SettlementPath.orderActions(9001), body: .object(["version": .int(1)]), refreshing: [.orders])
            Issue.record("a conflict should be rethrown")
        } catch {
            #expect(SettlementStore.isConflict(error))
        }
        #expect(calls.withLock { $0.map(\.path) } == ["/settlement/orders/9001/actions", "/settlement/orders?scope=all"])
        #expect(store.orders.count == 3)
        #expect(!SettlementStore.isConflict(Self.failure("http_error", status: 400)))
    }

    @Test("A write can return before its re-read, which still reports its error; a conflict waits for it either way")
    func storeMutateInBackground() async throws {
        let gate = SettlementReplyGate()
        let conflict = OSAllocatedUnfairLock(initialState: false)
        SettlementCycleTestKit.install { call in
            if call.path == "/settlement/expenses" { return try await gate.reply() }
            if call.method != "GET", conflict.withLock({ $0 }) { throw Self.failure("conflict", status: 409) }
            return nil
        }
        defer { RustBridge.shared.setMockHandler(nil) }
        func waiting(_ count: Int) async -> Bool { await SettlementCycleTestKit.eventually { await gate.waiting == count } }
        let store = SettlementStore()
        func write() async throws {
            try await store.mutateVoid(.patch, SettlementPath.expense(31), refreshing: [.expenses], waitForRefresh: false)
        }

        try await write()
        #expect(store.openRereads == 1 && store.expenses.isEmpty, "nothing was read back yet")
        try await write()
        #expect(await waiting(2))
        #expect(store.openRereads == 2 && store.isLoading([.expenses]))
        await gate.release(1, SettlementFixtures.expenses)
        #expect(await SettlementCycleTestKit.eventually { store.openRereads == 1 })
        await gate.fail(0, Self.failure("http_error", status: 503))
        #expect(await SettlementCycleTestKit.eventually { store.openRereads == 0 })
        #expect(store.expenses.count == 2 && store.errors.isEmpty, "an older failure does not count against newer data")

        try await write()
        #expect(await waiting(3))
        await gate.fail(2, Self.failure("http_error", status: 503))
        #expect(await SettlementCycleTestKit.eventually { store.openRereads == 0 })
        #expect(store.error([.expenses]) == "http_error" && store.expenses.count == 2)

        conflict.withLock { $0 = true }
        let refused = Task { try await write() }
        #expect(await waiting(4))
        #expect(store.openRereads == 0 && store.isLoading([.expenses]))
        await gate.release(3, SettlementFixtures.expenses)
        await #expect(throws: RustBridgeError.self) { try await refused.value }
        #expect(!store.isLoading([.expenses]) && store.errors.isEmpty, "the conflict arrives after the new data")
    }

    // MARK: - Capability flag and page shell

    @Test("The settlement entry exists only while the server reports the capability")
    func capabilityFlagGatesEntry() throws {
        #expect(AppPage.settlement.label == "结算")
        #expect(AppPage.visible(settlement: false) == [.accounts, .groups, .priorities, .records, .events, .features, .settings])
        #expect(AppPage.visible(settlement: true) == [.accounts, .groups, .priorities, .records, .events, .features, .settlement, .settings])

        let base = #""connected":true,"online":true,"error":"","preferences":{"base_url":"https://prod.example.invalid","connections":[]}"#
        #expect(try !decode(ViewState.self, "{\(base)}").settlement)
        #expect(try decode(ViewState.self, "{\(base),\"settlement\":true}").settlement)
        #expect(!ViewState().settlement)

        let store = AppStore()
        defer { store.stop() }
        let prefs = Preferences(base_url: "https://prod.example.invalid")
        store.applyViewState(ViewState(connected: true, online: true, preferences: prefs, settlement: true))
        #expect(store.state.settlement)
        store.page = .settlement
        // The flag is part of the header comparison, so it also lands when the snapshot is unchanged.
        let snapshot = Snapshot(observed_at: "2026-12-01T08:00:00Z", accounts: [Account(id: 7, name: "Codex-Prod-01")])
        store.applyViewState(ViewState(snapshot_revision: 5, connected: true, online: true, snapshot: snapshot, preferences: prefs, settlement: true))
        #expect(store.page == .settlement)
        store.applyViewState(ViewState(snapshot_revision: 5, connected: true, online: true, snapshot: snapshot, preferences: prefs, settlement: false))
        #expect(!store.state.settlement)
        // The page is no longer offered, so the selection falls back.
        #expect(store.page == .accounts)
    }

    @Test("The header refresh re-reads exactly what the visible tab shows")
    func visibleResources() {
        #expect(SettlementPageView.Tab.allCases.map(\.label) == ["账号成本", "管理"])
        #expect(SettlementPageView.CostTab.allCases.map(\.label) == ["账号费用", "固定费用"])
        #expect(SettlementPageView.ManageTab.allCases.map(\.label) == ["周期", "全部订单", "操作记录", "账号删除", "运行状态"])
        func resources(_ tab: SettlementPageView.Tab, _ cost: SettlementPageView.CostTab, _ manage: SettlementPageView.ManageTab) -> Set<SettlementStore.Resource> {
            SettlementPageView.resources(tab: tab, costTab: cost, manageTab: manage)
        }
        #expect(resources(.costs, .accounts, .cycles) == [.overview, .vendors, .accountState])
        #expect(resources(.costs, .expenses, .cycles) == [.expenses])
        #expect(resources(.manage, .accounts, .cycles) == [.history, .vendors])
        #expect(resources(.manage, .accounts, .orders) == [.orders, .netting])
        #expect(resources(.manage, .accounts, .audit) == [])
        #expect(resources(.manage, .accounts, .deletions) == [.deletions])
        #expect(resources(.manage, .accounts, .status) == [.status])
    }

    @Test("A dialog closes on a click beside it, unless it is busy or holds a draft")
    func sheetExit() {
        var closed = 0
        func attempt(busy: Bool, dirty: Bool) -> Int {
            closed = 0
            let backdropGuard = ModalBackdropGuard()
            let window = SyntheticClick.host(
                SettlementSheet(title: "标题", width: 300, busy: busy, dirty: dirty, onClose: { closed += 1 }) { Text("内容") }
                    .environment(\.modalBackdropGuard, backdropGuard),
                size: CGSize(width: 340, height: 240)
            )
            defer { SyntheticClick.teardown(window) }
            backdropGuard.attemptDismiss {}
            return closed
        }
        #expect(attempt(busy: false, dirty: false) == 1)
        #expect(attempt(busy: true, dirty: false) == 0)
        #expect(attempt(busy: false, dirty: true) == 0)
    }

    @Test("The settlement page renders its tabs and reads the visible tab through the bridge")
    func pageShellRendersAndLoads() async throws {
        let paths = OSAllocatedUnfairLock(initialState: [String]())
        SettlementFixtures.installMock { call in
            // The shell also polls its own endpoints; only settlement requests matter here.
            if call.path.hasPrefix(SettlementAPI.pathPrefix) {
                paths.withLock { $0.append(call.path) }
            }
        }
        defer { RustBridge.shared.setMockHandler(nil) }

        let store = AppStore()
        defer { store.stop() }
        store.ready = true
        store.applyViewState(ViewState(
            connected: true,
            online: true,
            snapshot: Snapshot(observed_at: "2026-12-01T08:00:00Z", accounts: [Account(id: 7, name: "Codex-Prod-01")]),
            preferences: Preferences(base_url: "https://prod.example.invalid"),
            settlement: true
        ))
        store.page = .settlement
        let window = SyntheticClick.host(MainShellView(store: store), size: CGSize(width: 1310, height: 860))
        defer { SyntheticClick.teardown(window) }

        let deadline = ContinuousClock.now + .seconds(3)
        while paths.withLock({ $0.isEmpty }) && ContinuousClock.now < deadline {
            try? await Task.sleep(for: .milliseconds(5))
        }
        #expect(paths.withLock { $0 } == ["/settlement/bootstrap"])
    }
}
}
