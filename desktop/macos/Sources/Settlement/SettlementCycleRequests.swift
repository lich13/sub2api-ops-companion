import Foundation

/// Request bodies of the account cost block. `server/settlement/src/input.rs` rejects unknown
/// and missing keys, so every body is built here and nowhere else.
enum SettlementCycleRequests {
    /// The bill a preview reads: a freshly picked CSV or the one imported before.
    enum BillSource: Equatable, Sendable {
        case upload(fileName: String, csv: String)
        case existing(importId: Int)
    }

    /// Cost and creditor of the period that follows a settlement.
    struct Renewal: Equatable, Sendable {
        var cost: String
        var creditorId: Int
    }

    private nonisolated static func int(_ value: Int) -> JSONValue { .int(Int64(value)) }

    // MARK: - Accounts and cycles

    nonisolated static func free(name: String, version: Int?) -> JSONValue {
        .object(["name": .string(name), "version": version.map(int) ?? .null])
    }

    nonisolated static func upgradePaid(name: String, cost: String, creditorId: Int, version: Int) -> JSONValue {
        .object([
            "name": .string(name),
            "cost": .string(cost),
            "cost_kind": .string("exact"),
            "creditor_id": int(creditorId),
            "version": int(version),
        ])
    }

    /// `POST /cycles`, or `PATCH /cycles/{id}` when `version` is set. `start` is null only for `earliest_usage`.
    nonisolated static func cycle(
        accountId: Int,
        name: String,
        cost: String,
        creditorId: Int,
        start: String?,
        startMode: String,
        version: Int? = nil,
        costSource: String? = nil
    ) -> JSONValue {
        var body: [String: JSONValue] = [
            "account_id": int(accountId),
            "name": .string(name),
            "cost": .string(cost),
            "cost_kind": .string("exact"),
            "creditor_id": int(creditorId),
            "start": start.map(JSONValue.string) ?? .null,
            "start_mode": .string(startMode),
        ]
        if let version { body["version"] = int(version) }
        if let costSource { body["cost_source"] = .string(costSource) }
        return .object(body)
    }

    /// Switches how an open cycle is split without changing anything else about it.
    nonisolated static func costSource(of cycle: SettlementCycle, to source: String) -> JSONValue {
        self.cycle(
            accountId: cycle.account_id,
            name: cycle.name,
            cost: SettlementFormat.costInput(cycle.cost_fen ?? 0),
            creditorId: cycle.creditor_id,
            start: cycle.start,
            startMode: cycle.start_mode ?? "exact",
            version: cycle.version,
            costSource: source
        )
    }

    nonisolated static func startConfirm(version: Int, start: String, method: String, usageId: Int?) -> JSONValue {
        var body: [String: JSONValue] = [
            "version": int(version),
            "start": .string(start),
            "method": .string(method),
        ]
        if let usageId { body["source_usage_id"] = int(usageId) }
        return .object(body)
    }

    // MARK: - Bills

    nonisolated static func cycleBillPreview(
        version: Int,
        end: String,
        mode: String,
        source: BillSource
    ) -> JSONValue {
        var body: [String: JSONValue] = [
            "version": int(version),
            "end": .string(end),
            "allocation_mode": .string(mode),
        ]
        merge(source, into: &body)
        return .object(body)
    }

    /// `source` is nil for a period settled from local records only.
    nonisolated static func groupBillPreview(
        version: Int,
        end: String,
        source: BillSource?,
        manual: SettlementManualBasis?
    ) -> JSONValue {
        var body: [String: JSONValue] = ["version": int(version), "end": .string(end)]
        if let source { merge(source, into: &body) }
        if let manual {
            body["manual_basis"] = .object([
                "source": .string(manual.source),
                "rates": .array(manual.rates.map {
                    .object(["account_id": int($0.account_id), "rate": .string($0.rate)])
                }),
                "ambiguous_usage_ids": .array(manual.ambiguous_usage_ids.map(int)),
            ])
        }
        return .object(body)
    }

    private nonisolated static func merge(_ source: BillSource, into body: inout [String: JSONValue]) {
        switch source {
        case .upload(let fileName, let csv):
            body["file_name"] = .string(fileName)
            body["csv"] = .string(csv)
        case .existing(let importId):
            body["import_id"] = int(importId)
        }
    }

    nonisolated static func billConfirm(version: Int, previewId: String) -> JSONValue {
        .object(["version": int(version), "preview_id": .string(previewId)])
    }

    // MARK: - Account-group periods

    /// Drops the bill of a period and splits its cost by local consumption again.
    nonisolated static func groupLocalConsumption(
        _ period: SettlementVendorPeriod,
        members: [SettlementCycle]
    ) -> JSONValue {
        .object([
            "version": int(period.version),
            "cost": .string(SettlementFormat.costInput(period.cost_fen)),
            "creditor_id": int(period.creditor_id),
            "start": .string(period.start),
            "start_mode": .string(period.start_mode ?? "exact"),
            "cost_source": .string("manual"),
            "members": groupMembers(members),
        ])
    }

    nonisolated static func groupStartConfirm(
        version: Int,
        start: String,
        members: [SettlementCycle]
    ) -> JSONValue {
        .object(["version": int(version), "start": .string(start), "members": groupMembers(members)])
    }

    nonisolated static func groupMembers(_ members: [SettlementCycle]) -> JSONValue {
        .array(members.map { .object(["cycle_id": int($0.id), "version": int($0.version)]) })
    }

    // MARK: - Settlement

    nonisolated static func preview(ids: [Int], expenseIds: [Int], end: String) -> JSONValue {
        .object([
            "ids": .array(ids.map(int)),
            "expense_ids": .array(expenseIds.map(int)),
            "end": .string(end),
        ])
    }

    /// `groupRenewals` is nil when no account group is being settled.
    nonisolated static func settlement(
        previewId: String,
        renewals: [(cycleId: Int, renewal: Renewal)],
        groupRenewals: [(periodId: Int, version: Int, renewal: Renewal)]?,
        deleteIds: [Int]
    ) -> JSONValue {
        var body: [String: JSONValue] = [
            "preview_id": .string(previewId),
            "renewals": .array(renewals.map {
                .object([
                    "cycle_id": int($0.cycleId),
                    "cost": .string($0.renewal.cost),
                    "creditor_id": int($0.renewal.creditorId),
                ])
            }),
        ]
        if let groupRenewals {
            body["vendor_renewals"] = .array(groupRenewals.map {
                .object([
                    "period_id": int($0.periodId),
                    "version": int($0.version),
                    "cost": .string($0.renewal.cost),
                    "creditor_id": int($0.renewal.creditorId),
                ])
            })
        }
        if !deleteIds.isEmpty {
            body["delete_cycle_ids"] = .array(deleteIds.map(int))
        }
        return .object(body)
    }
}

extension SettlementStore {
    /// Already loaded resources a cycle, bill or settlement write can change.
    /// Blocks read the others when they come into view.
    var ledgerResources: Set<Resource> {
        loaded.intersection([.overview, .vendors, .accountState, .history, .orders, .netting, .expenses, .deletions])
    }

    /// The current upstream name of an account, falling back to the catalog.
    func accountName(_ id: Int) -> String? {
        accountState?.accounts?.first { $0.id == id }?.name ?? catalog?.accounts.first { $0.id == id }?.name
    }

    /// Every loaded cycle by id, the newest copy of each. A deleted account stays marked as
    /// deleted no matter which copy wins.
    var cyclesById: [Int: SettlementCycle] {
        var known: [Int: SettlementCycle] = [:]
        func put(_ cycle: SettlementCycle) {
            let deleted = cycle.isAccountDeleted || known[cycle.id]?.isAccountDeleted == true
            if (known[cycle.id]?.version ?? 0) <= cycle.version { known[cycle.id] = cycle }
            if deleted { known[cycle.id]?.account_deleted = true }
        }
        for account in SettlementAccountCosts.accounts(overview: overview, state: accountState) {
            if let cycle = account.cycle { put(cycle) }
        }
        history?.cycles.forEach(put)
        for period in vendors.flatMap(\.periods) {
            period.members?.forEach(put)
        }
        return known
    }

    func currentCycle(_ id: Int) -> SettlementCycle? { cyclesById[id] }

    /// Why a cycle that was open when its button was drawn cannot be edited any more.
    func closedRefusal(_ cycle: SettlementCycle) -> String? {
        (currentCycle(cycle.id) ?? cycle).status == "open" ? nil : "该周期已出单，不能修改"
    }
}
