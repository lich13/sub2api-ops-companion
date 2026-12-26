import Foundation
import os
import Testing
@testable import Sub2OpsMacOS

extension Sub2OpsMacOSTestRoot {
@Suite("Settlement bill import", .serialized)
@MainActor
struct SettlementBillTests {
    private typealias Kit = SettlementCycleTestKit

    private let end = "2026-03-01T00:00:00.000Z"

    private func ambiguous(_ usage: Int, account: Int) throws -> SettlementLocalUnmatched {
        try Kit.decode("""
        {"account_id":\(account),"amount":"0","created_at":"2026-02-11T00:00:00Z","included":false,"local_amount":"1.0","model":"fixture-model","rate":null,"reason":"ambiguous","source_account_id":\(account),"usage_id":\(usage),"user_id":10}
        """)
    }

    private func period(_ changes: [String: String] = [:]) throws -> SettlementVendorPeriod {
        try Kit.decode(Kit.edited(SettlementFixtures.vendorPeriodRow, changes))
    }

    // MARK: - Bodies

    @Test("A bill preview sends either the file or the imported bill")
    func previewBodies() {
        #expect(SettlementCycleRequests.cycleBillPreview(
            version: 3, end: end, mode: "matched_only", source: .upload(fileName: "usage.csv", csv: "a,b\n")
        ) == .object([
            "version": .int(3), "end": .string(end), "allocation_mode": .string("matched_only"),
            "file_name": .string("usage.csv"), "csv": .string("a,b\n"),
        ]))
        #expect(SettlementCycleRequests.cycleBillPreview(
            version: 3, end: end, mode: "proportional", source: .existing(importId: 12)
        ) == .object([
            "version": .int(3), "end": .string(end), "allocation_mode": .string("proportional"), "import_id": .int(12),
        ]))
        #expect(SettlementCycleRequests.groupBillPreview(version: 2, end: end, source: .existing(importId: 12), manual: nil)
            == .object(["version": .int(2), "end": .string(end), "import_id": .int(12)]))
        #expect(SettlementCycleRequests.billConfirm(version: 3, previewId: "bp-0001")
            == .object(["version": .int(3), "preview_id": .string("bp-0001")]))
    }

    @Test("Manual billing sends source, rates and included requests in the server's shape")
    func manualBillingBody() throws {
        var manual = SettlementManualBilling()
        #expect(manual.basis == nil, "the bill alone decides until a rate is entered")
        let rows = [try ambiguous(7002, account: 104), try ambiguous(7003, account: 105)]
        manual.setRate(105, " 0.25 ", ambiguous: rows)
        manual.setRate(104, "0.5", ambiguous: rows)
        manual.toggle(7003)
        manual.selectAll(rows)
        #expect(SettlementCycleRequests.groupBillPreview(
            version: 2, end: end, source: .upload(fileName: "group.csv", csv: "a\n"), manual: manual.basis
        ) == .object([
            "version": .int(2), "end": .string(end), "file_name": .string("group.csv"), "csv": .string("a\n"),
            "manual_basis": .object([
                "source": .string("upstream"),
                "rates": .array([
                    .object(["account_id": .int(104), "rate": .string("0.5")]),
                    .object(["account_id": .int(105), "rate": .string("0.25")]),
                ]),
                "ambiguous_usage_ids": .array([.int(7002), .int(7003)]),
            ]),
        ]))

        // Without a bill the period is settled from local records at the entered rates.
        manual.setSource(SettlementManualBilling.localOnly)
        #expect(manual.basis?.ambiguous_usage_ids == [], "the selection belongs to the previous source")
        #expect(SettlementCycleRequests.groupBillPreview(version: 2, end: end, source: nil, manual: manual.basis) == .object([
            "version": .int(2), "end": .string(end),
            "manual_basis": .object([
                "source": .string("local_only"),
                "rates": .array([
                    .object(["account_id": .int(104), "rate": .string("0.5")]),
                    .object(["account_id": .int(105), "rate": .string("0.25")]),
                ]),
                "ambiguous_usage_ids": .array([]),
            ]),
        ]))
    }

    @Test("Clearing a rate drops only that account's requests; rates allow six decimals")
    func manualBillingRules() throws {
        let rows = [try ambiguous(7002, account: 104), try ambiguous(7003, account: 105)]
        var manual = SettlementManualBilling(SettlementManualBasis(
            source: "upstream",
            rates: [.init(account_id: 104, rate: "0.5"), .init(account_id: 105, rate: "0")],
            ambiguous_usage_ids: [7003, 7002]
        ))
        #expect(manual.basis?.ambiguous_usage_ids == [7002, 7003])
        #expect(manual.selectable(rows) == [7002, 7003], "a rate of 0 is a rate")
        var unloaded = manual
        manual.setRate(104, "", ambiguous: rows)
        #expect(manual.basis?.rates.map(\.account_id) == [105] && manual.basis?.ambiguous_usage_ids == [7003])
        // Whose the saved requests are is unknown until they are loaded, so none can stay.
        unloaded.setRate(104, "", ambiguous: [])
        #expect(unloaded.basis?.ambiguous_usage_ids == [])
        for (rate, valid) in [("1.234567", true), ("1.2345678", false), ("-1", false), ("01", false), ("0", true)] {
            manual.setRate(104, rate, ambiguous: rows)
            #expect(manual.isValid == valid, "\(rate)")
        }
    }

    @Test("Switching the split changes nothing else about the cycle or the period")
    func costSourceBodies() throws {
        let cycle = try Kit.cycle(replacing: [#""start_mode":"exact""#: #""start_mode":"minute_estimate""#])
        #expect(SettlementCycleRequests.costSource(of: cycle, to: "upstream_feed") == .object([
            "account_id": .int(101), "name": .string("示例账号 101"), "cost": .string("100.00"),
            "cost_kind": .string("exact"), "creditor_id": .int(10),
            "start": .string("2026-02-01T00:00:00.000000+00:00"), "start_mode": .string("minute_estimate"),
            "version": .int(3), "cost_source": .string("upstream_feed"),
        ]))
        let period = try period()
        let members = try #require(period.members)
        #expect(SettlementCycleRequests.groupLocalConsumption(period, members: members) == .object([
            "version": .int(2), "cost": .string("300.00"), "creditor_id": .int(10),
            "start": .string("2026-02-01T00:00:00.000000+00:00"), "start_mode": .string("exact"),
            "cost_source": .string("manual"),
            "members": .array([.object(["cycle_id": .int(2004), "version": .int(3)])]),
        ]))
        #expect(SettlementCycleRequests.groupStartConfirm(version: 2, start: end, members: members) == .object([
            "version": .int(2), "start": .string(end),
            "members": .array([.object(["cycle_id": .int(2004), "version": .int(3)])]),
        ]))
    }

    // MARK: - Cycle bill

    private func store(_ calls: OSAllocatedUnfairLock<[SettlementFixtures.Call]>, _ respond: @escaping @Sendable (SettlementFixtures.Call) async throws -> String?) async -> SettlementStore {
        Kit.install { call in
            if call.method != "GET" || call.path.contains("unmatched") { calls.withLock { $0.append(call) } }
            if let reply = try await respond(call) { return reply }
            if call.path.hasSuffix("/bill-previews") {
                return call.path.contains("vendor-periods") ? SettlementFixtures.vendorBillPreview : SettlementFixtures.billPreview
            }
            return nil
        }
        return await Kit.loadedStore()
    }

    @Test("A picked bill is previewed at once and confirmed by its preview id")
    func cycleBillFlow() async throws {
        let calls = OSAllocatedUnfairLock<[SettlementFixtures.Call]>(initialState: [])
        let settlement = await store(calls) { call in
            call.path.contains("unmatched-export") ? SettlementFixtures.auditExport : nil
        }
        defer { RustBridge.shared.setMockHandler(nil) }
        let unconfirmed = SettlementCycleBillModel(
            cycle: try Kit.cycle(startConfirmed: 0), calculation: nil, end: end, settlement: settlement
        )
        await unconfirmed.load(fileName: "usage.csv", csv: "a\n")
        #expect(unconfirmed.preview == nil && calls.withLock { $0.isEmpty })
        #expect(unconfirmed.previewBlock(existing: false) == "请先确认周期起点后再匹配账单")

        let model = SettlementCycleBillModel(cycle: try Kit.cycle(), calculation: nil, end: nil, settlement: settlement)
        #expect(model.previewBlock(existing: false) == "请填写有效的结束时间" && !model.hasDraft)
        model.sync(cycle: try Kit.cycle(), calculation: nil, end: end)
        #expect(model.previewBlock(existing: false) == "请选择 CSV 文件")
        await model.load(fileName: "usage.csv", csv: "a\n")
        #expect(model.preview?.id == "bp-0001" && model.hasDraft && !model.busy)
        await model.setMode("matched_only")
        #expect(calls.withLock { $0.map { $0.body["allocation_mode"] } } == [.string("proportional"), .string("matched_only")])
        #expect(await model.exportUnmatched()?.file_name == "settlement-audit.csv")
        #expect(await model.confirm())
        let confirm = try #require(calls.withLock { $0.last })
        #expect(confirm.path == "/settlement/cycles/2001/bill-confirm" && confirm.body["preview_id"] == .string("bp-0001"))
        #expect(!model.hasDraft && model.preview == nil)
    }

    @Test("A new end drops the match preview, also one that is still on its way")
    func cycleBillFollowsEnd() async throws {
        let calls = OSAllocatedUnfairLock<[SettlementFixtures.Call]>(initialState: [])
        let gate = SettlementReplyGate()
        let settlement = await store(calls) { call in
            call.path.hasSuffix("/bill-previews") ? try await gate.reply() : nil
        }
        defer { RustBridge.shared.setMockHandler(nil) }
        let cycle = try Kit.cycle()
        let model = SettlementCycleBillModel(cycle: cycle, calculation: nil, end: end, settlement: settlement)
        let first = Task { await model.load(fileName: "usage.csv", csv: "a\n") }
        #expect(await Kit.eventually { await gate.waiting == 1 })
        model.sync(cycle: cycle, calculation: nil, end: "2026-03-02T00:00:00.000Z")
        await gate.release(0, SettlementFixtures.billPreview)
        await first.value
        #expect(model.preview == nil && !model.busy && model.hasUpload, "the file stays, the match does not")

        let second = Task { await model.inspect() }
        #expect(await Kit.eventually { await gate.waiting == 2 })
        await gate.release(1, SettlementFixtures.billPreview)
        await second.value
        #expect(model.preview != nil)
        #expect(calls.withLock { $0.last?.body["end"] } == .string("2026-03-02T00:00:00.000Z"))
        // The same end and version keep it: nothing about the match changed.
        model.sync(cycle: cycle, calculation: nil, end: "2026-03-02T00:00:00.000Z")
        #expect(model.preview != nil)
    }

    @Test("A refused confirmation spends the preview but keeps the file and the reason")
    func cycleBillConflict() async throws {
        let calls = OSAllocatedUnfairLock<[SettlementFixtures.Call]>(initialState: [])
        let status = OSAllocatedUnfairLock<UInt16>(initialState: 409)
        let settlement = await store(calls) { call in
            guard call.path.hasSuffix("/bill-confirm") else { return nil }
            throw Kit.failure(status: status.withLock { $0 }, "预览已过期，请重新预览")
        }
        defer { RustBridge.shared.setMockHandler(nil) }
        let model = SettlementCycleBillModel(cycle: try Kit.cycle(), calculation: nil, end: end, settlement: settlement)
        await model.load(fileName: "usage.csv", csv: "a\n")
        #expect(await !model.confirm())
        #expect(model.error == "预览已过期，请重新预览（数据已更新，请核对后重试）")
        #expect(model.preview == nil && model.hasUpload && !model.busy)
        await model.inspect()
        status.withLock { $0 = 502 }
        #expect(await !model.confirm())
        #expect(model.preview != nil, "the outcome is unknown, so the same confirmation can be repeated")
    }

    // MARK: - Group bill

    @Test("Group previews carry the manual basis and offer the ambiguous requests")
    func groupBillFlow() async throws {
        let calls = OSAllocatedUnfairLock<[SettlementFixtures.Call]>(initialState: [])
        let settlement = await store(calls) { _ in nil }
        defer { RustBridge.shared.setMockHandler(nil) }
        let period = try period()
        let model = SettlementGroupBillModel(
            period: period, cycles: period.members ?? [], end: end, settlement: settlement
        )
        #expect(!model.hasDraft && model.previewBlock(existing: false) == "请选择 CSV 文件")
        model.setManualRate(104, "0.1234567")
        #expect(model.previewBlock(existing: false) == "倍率须为非负数，最多六位小数")
        model.setManualRate(104, "0.5")
        await model.load(fileName: "group.csv", csv: "a\n")
        #expect(model.preview?.id == "vbp-0001" && model.ambiguous.map(\.usage_id) == [7002])
        model.selectAllAmbiguous()
        #expect(model.preview == nil, "a changed basis needs a new preview")
        await model.inspect()
        let body = try #require(calls.withLock { $0.last?.body })
        #expect(body["manual_basis"]?["ambiguous_usage_ids"] == .array([.int(7002)]))
        #expect(body["allocation_mode"] == nil)
        #expect(await model.confirm())
        #expect(calls.withLock { $0.last?.path } == "/settlement/vendor-periods/70/bill-confirm")
        #expect(!model.hasDraft, "the confirmed basis is no longer a draft")

        // A new end describes another set of requests.
        await model.load(fileName: "group.csv", csv: "a\n")
        model.toggleAmbiguous(7002)
        model.sync(period: period, cycles: period.members ?? [], end: "2026-03-02T00:00:00.000Z")
        #expect(model.ambiguous.isEmpty && model.preview == nil)
    }

    @Test("Local-only billing needs no file; dropping an unsaved basis writes nothing")
    func groupLocalOnly() async throws {
        let calls = OSAllocatedUnfairLock<[SettlementFixtures.Call]>(initialState: [])
        let settlement = await store(calls) { _ in nil }
        defer { RustBridge.shared.setMockHandler(nil) }
        let period = try period()
        let model = SettlementGroupBillModel(period: period, cycles: period.members ?? [], end: end, settlement: settlement)
        model.setManualSource(SettlementManualBilling.localOnly)
        #expect(model.hasDraft && model.previewBlock(existing: false) == nil)
        await model.inspect()
        let body = try #require(calls.withLock { $0.last?.body })
        #expect(body["csv"] == nil && body["import_id"] == nil && body["manual_basis"]?["source"] == .string("local_only"))
        #expect(await !model.useLocalConsumption())
        #expect(!model.hasDraft && calls.withLock { $0.count } == 1)

        let saved = try self.period([#""bill_import_id":null"#: #""bill_import_id":12"#])
        let billed = SettlementGroupBillModel(period: saved, cycles: saved.members ?? [], end: end, settlement: settlement)
        #expect(billed.hasSavedBasis && billed.previewBlock(existing: true) == nil)
        #expect(await billed.useLocalConsumption())
        #expect(calls.withLock { $0.last?.method } == "PATCH")
        #expect(calls.withLock { $0.last?.path } == "/settlement/vendor-periods/70")
    }

    @Test("The shared start is confirmed for every member at once")
    func groupStart() async throws {
        let calls = OSAllocatedUnfairLock<[SettlementFixtures.Call]>(initialState: [])
        let settlement = await store(calls) { _ in nil }
        defer { RustBridge.shared.setMockHandler(nil) }
        let period = try period([#""start_confirmed":1,"bill_import_id""#: #""start_confirmed":0,"bill_import_id""#])
        let model = SettlementGroupBillModel(period: period, cycles: period.members ?? [], end: end, settlement: settlement)
        #expect(!model.startConfirmed && model.expanded)
        #expect(model.previewBlock(existing: false) == "请先确认共同起点后再匹配账单")
        #expect(await model.confirmStart())
        let call = try #require(calls.withLock { $0.last })
        #expect(call.path == "/settlement/vendor-periods/70/start-confirm")
        #expect(call.body["start"] == .string("2026-02-01T00:00:00.000000+00:00") && call.body["members"]?.arrayValue?.first?["cycle_id"] == .int(2004))
        model.setStart("2026-02-01 09:00")
        #expect(await model.confirmStart())
        #expect(calls.withLock { $0.last?.body["start"] } == .string("2026-02-01T01:00:00Z"))
        model.setStart("2026-02")
        #expect(await !model.confirmStart())
        #expect(model.error == "请填写有效的时间")
    }
}
}
