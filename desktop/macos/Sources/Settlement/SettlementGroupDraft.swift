import Foundation

/// A write to an account group, ready to send.
struct SettlementGroupRequest: Equatable, Sendable {
    var method: SettlementAPI.Method
    var path: String
    var body: JSONValue
}

/// Editable state of the account-group form (`VendorManager.tsx`). It keeps the versions it was
/// opened with, so a change made elsewhere is refused by the server instead of being overwritten.
struct SettlementGroupDraft: Equatable, Sendable {
    typealias Action = SettlementGroupDialogs.Action

    struct MemberVersion: Equatable, Sendable {
        var cycleId: Int
        var version: Int
    }

    let action: Action
    var vendorId: Int?
    var vendorVersion: Int?
    var periodId: Int?
    /// Nil when added accounts join with the next period.
    var periodVersion: Int?
    var members: [MemberVersion] = []

    var name: String = ""
    var cost: String = "0.00"
    var creditorId: Int = 0
    /// Beijing time, `YYYY-MM-DD HH:mm:ss`.
    var start: String = ""
    var startMode: String = "exact"
    /// The saved start behind `start`; sent back as is while the text is untouched, so it keeps its sub-second part.
    var savedStart: String?
    var accountIds: Set<Int> = []

    static func create(creditorId: Int, now: Date) -> Self {
        var draft = Self(action: .create)
        draft.creditorId = creditorId
        draft.start = BeijingTime.formatBeijingDateTime(now)
        return draft
    }

    /// The form for an existing group; `period` is the period to edit and defaults to the open one.
    static func editing(
        _ vendor: SettlementVendor,
        action: Action,
        period: SettlementVendorPeriod? = nil,
        fallbackCreditor: Int
    ) -> Self {
        let current = period ?? SettlementGroupRules.currentPeriod(vendor)
        let last = current ?? vendor.periods.first
        var draft = Self(action: action)
        draft.vendorId = vendor.id
        draft.vendorVersion = vendor.version
        draft.cost = SettlementFormat.costInput(last?.cost_fen ?? vendor.cost_fen)
        draft.creditorId = [last?.creditor_id, vendor.creditor_id].compactMap { $0 }.first { $0 > 0 } ?? fallbackCreditor
        switch action {
        case .edit:
            draft.periodId = current?.id
            draft.periodVersion = current?.version
            draft.members = versions(current)
            draft.savedStart = current?.start
            draft.start = SettlementFormat.inputTime(current?.start)
            draft.startMode = current?.start_mode ?? "exact"
        case .addMembers:
            draft.periodId = current?.id
            draft.periodVersion = current?.end == nil ? current?.version : nil
        case .renew:
            draft.periodId = vendor.periods.first?.id
            draft.periodVersion = vendor.periods.first?.version
        case .create, .manage:
            break
        }
        return draft
    }

    /// Starting modes the form offers; `date_estimate` only for a period that already has it.
    static func startModes(current: String) -> [(value: String, label: String)] {
        var modes = [(value: "exact", label: "精确时间"), (value: "minute_estimate", label: "按分钟估算")]
        if current == "date_estimate" { modes.append((value: "date_estimate", label: "按日期估算")) }
        return modes
    }

    /// The request this form becomes, or an error naming what is missing.
    /// `memberCount` is how many accounts the group already has.
    func request(memberCount: Int = 0) throws -> SettlementGroupRequest {
        switch action {
        case .create:
            let title = name.trimmingCharacters(in: .whitespacesAndNewlines)
            guard !title.isEmpty else { throw RustBridgeError("请填写账号组名称") }
            guard title.unicodeScalars.count <= 120 else { throw RustBridgeError("名称最多 120 个字符") }
            try checkCostAndCreditor()
            return SettlementGroupRequest(method: .post, path: SettlementPath.vendors, body: .object([
                "name": .string(title),
                "cost": .string(cost),
                "creditor_id": .int(Int64(creditorId)),
                "start": .string(try SettlementFormat.isoFromInput(start)),
                "start_mode": .string(startMode),
                "account_ids": try accounts(memberCount: 0),
            ]))
        case .addMembers:
            guard let vendorId, let vendorVersion else { throw Self.changed }
            return SettlementGroupRequest(method: .post, path: SettlementPath.vendorMembers(vendorId), body: .object([
                "version": .int(Int64(vendorVersion)),
                "period_version": periodVersion.map { .int(Int64($0)) } ?? .null,
                "account_ids": try accounts(memberCount: memberCount),
            ]))
        case .renew:
            guard let vendorId, let vendorVersion, let periodVersion else { throw Self.changed }
            try checkCostAndCreditor()
            return SettlementGroupRequest(method: .post, path: SettlementPath.vendorRenew(vendorId), body: .object([
                "version": .int(Int64(vendorVersion)),
                "period_version": .int(Int64(periodVersion)),
                "cost": .string(cost),
                "creditor_id": .int(Int64(creditorId)),
            ]))
        case .edit:
            guard let periodId, let periodVersion else {
                throw RustBridgeError("当前没有开放账期，请使用整组续费入口")
            }
            try checkCostAndCreditor()
            return SettlementGroupRequest(method: .patch, path: SettlementPath.vendorPeriod(periodId), body: .object([
                "version": .int(Int64(periodVersion)),
                "cost": .string(cost),
                "creditor_id": .int(Int64(creditorId)),
                "start": .string(try Self.instant(start, saved: savedStart)),
                "start_mode": .string(startMode),
                "members": Self.memberField(members),
            ]))
        case .manage:
            throw Self.changed
        }
    }

    private static let changed = RustBridgeError("账号组状态已变化，请刷新重试")

    private func checkCostAndCreditor() throws {
        guard SettlementFormat.isAmount(cost) else { throw RustBridgeError("金额最多保留两位小数") }
        guard creditorId > 0 else { throw RustBridgeError("请选择垫付人") }
    }

    private func accounts(memberCount: Int) throws -> JSONValue {
        guard !accountIds.isEmpty else { throw RustBridgeError("请选择待配置账号") }
        guard memberCount + accountIds.count <= SettlementGroupRules.memberLimit else {
            throw RustBridgeError("账号组最多包含 \(SettlementGroupRules.memberLimit) 个账号")
        }
        return .array(accountIds.sorted().map { .int(Int64($0)) })
    }

    private static func versions(_ period: SettlementVendorPeriod?) -> [MemberVersion] {
        (period?.members ?? []).map { MemberVersion(cycleId: $0.id, version: $0.version) }
    }

    private static func memberField(_ members: [MemberVersion]) -> JSONValue {
        .array(members.map { .object(["cycle_id": .int(Int64($0.cycleId)), "version": .int(Int64($0.version))]) })
    }

    /// Reads a time field, keeping the exact saved instant while its text is unchanged.
    static func instant(_ text: String, saved: String?) throws -> String {
        if let saved, text.trimmingCharacters(in: .whitespaces) == SettlementFormat.inputTime(saved) { return saved }
        return try SettlementFormat.isoFromInput(text)
    }

    // MARK: - Requests without a form

    static func confirmStart(_ period: SettlementVendorPeriod, start: String) throws -> SettlementGroupRequest {
        SettlementGroupRequest(
            method: .post,
            path: SettlementPath.vendorPeriodStartConfirm(period.id),
            body: .object([
                "version": .int(Int64(period.version)),
                "start": .string(try instant(start, saved: period.start)),
                "members": memberField(versions(period)),
            ])
        )
    }

    /// Drops the imported bill and manual billing of a period, keeping its cost.
    static func useLocalConsumption(_ period: SettlementVendorPeriod) -> SettlementGroupRequest {
        SettlementGroupRequest(
            method: .patch,
            path: SettlementPath.vendorPeriod(period.id),
            body: .object([
                "version": .int(Int64(period.version)),
                "cost": .string(SettlementFormat.costInput(period.cost_fen)),
                "creditor_id": .int(Int64(period.creditor_id)),
                "start": .string(period.start),
                "start_mode": .string(period.start_mode ?? "exact"),
                "cost_source": .string("manual"),
                "members": memberField(versions(period)),
            ])
        )
    }

    static func void(periodId: Int, version: Int) -> SettlementGroupRequest {
        SettlementGroupRequest(
            method: .post,
            path: SettlementPath.vendorPeriodVoid(periodId),
            body: .object(["version": .int(Int64(version))])
        )
    }

    static func archive(_ vendor: SettlementVendor) -> SettlementGroupRequest {
        SettlementGroupRequest(
            method: .post,
            path: SettlementPath.vendorArchive(vendor.id),
            body: .object(["version": .int(Int64(vendor.version))])
        )
    }
}
