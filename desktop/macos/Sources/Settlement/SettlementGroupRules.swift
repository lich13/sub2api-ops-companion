import Foundation

/// One account group as the cost tab lists it.
struct SettlementGroupItem: Equatable, Identifiable, Sendable {
    var vendor: SettlementVendor
    /// The open period, if any.
    var period: SettlementVendorPeriod?
    /// The open period, or the last settled one while the group waits for renewal.
    var last: SettlementVendorPeriod?
    var members: [SettlementVendorMember]

    var id: Int { vendor.id }
    var cycleIds: [Int] { period?.members?.map(\.id) ?? [] }
}

/// Display values of one group member.
struct SettlementGroupMemberRow: Equatable, Identifiable, Sendable {
    var id: Int
    var name: String
    /// This account's part of the group cost, or why there is none yet.
    var cost: String
    /// The part the administrator pays, as `vendor_totals` reports it.
    var personal: String
    var consumption: String
    var multiplier: String
    /// The member's cycle in the shown period; nil when the account joins with the next one.
    var cycleId: Int?
}

/// What an account group can do right now, in the terms the server enforces.
/// The `…Block` functions return nil when the action is allowed, otherwise the reason it is not.
enum SettlementGroupRules {
    /// Most accounts one group may hold (`join_vendor_members`).
    static let memberLimit = 100

    // MARK: - Lists

    /// The running period; a voided one that waits for recalculation only when nothing else is open.
    static func currentPeriod(_ vendor: SettlementVendor) -> SettlementVendorPeriod? {
        vendor.periods.first { $0.status == "open" && $0.end == nil } ?? vendor.periods.first { $0.status == "open" }
    }

    /// Groups that match the search and the filter; 待配置 and 免费资源 describe single accounts only.
    static func items(
        vendors: [SettlementVendor],
        accounts: [SettlementAccount],
        query: String = "",
        filter: SettlementAccountCosts.Filter = .all
    ) -> [SettlementGroupItem] {
        guard filter == .all || filter == .open else { return [] }
        let byId = Dictionary(accounts.map { ($0.id, $0) }, uniquingKeysWith: { first, _ in first })
        return vendors.compactMap { vendor in
            guard vendor.archived_at == nil else { return nil }
            let period = currentPeriod(vendor)
            if filter == .open, period == nil { return nil }
            let last = period ?? vendor.periods.first
            let members = (vendor.current_members ?? periodMembers(last)).filter {
                !$0.isAccountDeleted && byId[$0.account_id]?.deleted != true
            }
            let names = members.map { byId[$0.account_id]?.name ?? $0.name }
            guard SettlementSearch.matches(([vendor.name] + names).joined(separator: " "), query: query) else { return nil }
            return SettlementGroupItem(vendor: vendor, period: period, last: last, members: members)
        }
    }

    private static func periodMembers(_ period: SettlementVendorPeriod?) -> [SettlementVendorMember] {
        (period?.members ?? []).map {
            SettlementVendorMember(
                account_id: $0.account_id,
                name: $0.current_name ?? $0.name,
                account_deleted: $0.account_deleted
            )
        }
    }

    static func memberRows(
        _ item: SettlementGroupItem,
        accounts: [SettlementAccount],
        totals: [SettlementVendorTotal]?
    ) -> [SettlementGroupMemberRow] {
        let byId = Dictionary(accounts.map { ($0.id, $0) }, uniquingKeysWith: { first, _ in first })
        let cycles = Dictionary(
            (item.last?.members ?? []).map { ($0.account_id, $0) },
            uniquingKeysWith: { first, _ in first }
        )
        let shares = totals?.first { $0.id == item.period?.id }?.members ?? []
        return item.members.map { member in
            let account = byId[member.account_id]
            let cycle = cycles[member.account_id]
            // The account table shows the account's latest cycle, which may belong to another period.
            let live = account?.cycle?.id == cycle?.id && cycle != nil ? account : nil
            let share = shares.first { $0.cycle_id == cycle?.id }
            let pending = item.period != nil
                && (share?.allocation_pending ?? account?.allocation_pending ?? true)
            let readable = live != nil && live?.data_error == nil
            let cost: String
            if member.isRenewalExcluded {
                cost = "已选择删除，不续费"
            } else if let cycle {
                if item.period == nil {
                    cost = SettlementFormat.money(cycle.cost_fen)
                } else if pending {
                    cost = "待账单拆分"
                } else {
                    cost = readable ? SettlementFormat.money(live?.cycle?.cost_fen) : SettlementFormat.placeholder
                }
            } else {
                cost = "下期生效"
            }
            let settledShare = item.period != nil && !pending && readable && !member.isRenewalExcluded
            return SettlementGroupMemberRow(
                id: member.account_id,
                name: account?.name ?? member.name,
                cost: cost,
                personal: settledShare ? SettlementFormat.money(share?.amount_fen) : SettlementFormat.placeholder,
                consumption: SettlementFormat.consumption(live?.total_consumption),
                multiplier: live?.display?.cost_multiplier.map { "\($0)×" } ?? SettlementFormat.placeholder,
                cycleId: cycle?.id
            )
        }
    }

    /// What the open period is split by, from the calculation the account table carries.
    static func basis(_ item: SettlementGroupItem, accounts: [SettlementAccount]) -> SettlementVendorPeriod? {
        guard let id = item.period?.id else { return nil }
        return accounts.first { $0.vendor_period?.id == id }?.vendor_period
    }

    static func basisLabel(_ basis: String?) -> String {
        switch basis {
        case "matched_upstream": return "已匹配上游扣费"
        case "local_consumption": return "本地消费"
        case "manual_supplement": return "上游扣费与手动补计"
        default: return basis ?? SettlementFormat.placeholder
        }
    }

    static func basisFacts(_ basis: SettlementVendorPeriod, period: SettlementVendorPeriod?) -> [SettlementFact] {
        var facts = [
            SettlementFact(label: "分摊依据", value: basisLabel(basis.basis)),
            SettlementFact(label: "上游账单", value: period.map(hasSavedBasis) == true ? "已设账单依据" : "未导入"),
        ]
        if let end = basis.bill_end { facts.append(SettlementFact(label: "账单截止", value: SettlementFormat.time(end))) }
        return facts
    }

    static func hasSavedBasis(_ period: SettlementVendorPeriod) -> Bool {
        period.bill_import_id != nil || period.manual_basis != nil || period.manual_basis_id != nil
    }

    /// Why the group cannot be split, settled or renewed yet: the server's reason, or else what
    /// disables the next step of its row.
    static func warning(_ item: SettlementGroupItem, accounts: [SettlementAccount]) -> String? {
        let ids = Set(item.cycleIds)
        for account in accounts {
            guard let cycle = account.cycle, ids.contains(cycle.id) else { continue }
            if let warning = account.data_error ?? account.cost_warning { return warning }
        }
        return item.period == nil ? renewBlock(item.vendor) : settleBlock(item.period)
    }

    /// Accounts that may join a group: not configured, still existing and without an open cycle.
    static func candidates(_ accounts: [SettlementAccount], query: String = "") -> [SettlementAccount] {
        accounts.filter {
            $0.kind == "unconfigured" && !$0.deleted && $0.vendor_id == nil && $0.cycle?.status != "open"
                && SettlementSearch.matches("\($0.name) \($0.id)", query: query)
        }
    }

    // MARK: - Availability

    private static let archived = "账号组已归档"

    static func addBlock(_ vendor: SettlementVendor) -> String? {
        if vendor.archived_at != nil { return archived }
        guard !vendor.periods.isEmpty else { return "账号组状态已变化，请刷新重试" }
        if let period = currentPeriod(vendor), period.end != nil { return "请先处理已作废待重算账期，再追加账号" }
        if (vendor.current_members?.count ?? 0) >= memberLimit { return "账号组最多包含 \(memberLimit) 个账号" }
        return nil
    }

    static func editBlock(_ vendor: SettlementVendor, period: SettlementVendorPeriod?) -> String? {
        if vendor.archived_at != nil { return archived }
        return period?.status == "open" ? nil : "当前没有开放账期，请使用整组续费入口"
    }

    static func renewBlock(_ vendor: SettlementVendor) -> String? {
        if vendor.archived_at != nil { return archived }
        if currentPeriod(vendor) != nil { return "账号组已有开放账期，请先处理" }
        guard vendor.periods.first?.status == "settled" else { return "账号组状态已变化，请刷新重试" }
        if let members = vendor.current_members, !members.contains(where: { !$0.isAccountDeleted && !$0.isRenewalExcluded }) {
            return "没有可续费成员"
        }
        return nil
    }

    static func archiveBlock(_ vendor: SettlementVendor) -> String? {
        if vendor.archived_at != nil { return archived }
        return currentPeriod(vendor) == nil ? nil : "请先结束账号组的开放周期"
    }

    static func settleBlock(_ period: SettlementVendorPeriod?) -> String? {
        guard let period, period.status == "open" else { return "当前没有开放账期" }
        if !period.isStartConfirmed { return "请先确认账号组起点" }
        return period.members?.isEmpty == false ? nil : "账期没有成员"
    }

    static func startConfirmBlock(_ period: SettlementVendorPeriod?) -> String? {
        guard let period, period.status == "open" else { return "当前没有开放账期" }
        return period.isStartConfirmed ? "起点已确认" : nil
    }

    static func billBlock(_ period: SettlementVendorPeriod?) -> String? {
        guard let period, period.status == "open" else { return "当前没有开放账期" }
        return period.isStartConfirmed ? nil : "请先确认共同起点后再匹配账单"
    }

    static func voidBlock(_ period: SettlementVendorPeriod?) -> String? {
        guard let period else { return "账期不存在或已变化" }
        return period.status == "settled" ? nil : "账期未结算，无需作废"
    }

    // MARK: - Reads

    /// Newest known state of a period: the dialog reads every period, the page only recent ones,
    /// and either may have been read last.
    static func period(_ id: Int, in lists: [[SettlementVendor]]) -> SettlementVendorPeriod? {
        lists.joined().flatMap(\.periods).filter { $0.id == id }.max { $0.version < $1.version }
    }

    /// What a group write changes, as far as it has been read: the account table and the groups,
    /// the cycle list, and for a voided settlement its orders and deletion jobs.
    static func resources(loaded: Set<SettlementStore.Resource>, voiding: Bool = false) -> Set<SettlementStore.Resource> {
        let affected: Set<SettlementStore.Resource> = voiding ? [.history, .orders, .netting, .deletions] : [.history]
        return loaded.intersection(affected).union([.overview, .vendors])
    }
}
