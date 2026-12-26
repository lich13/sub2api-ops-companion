import Foundation

/// Which rows the account cost table shows and what each of them offers, matching `main.tsx`
/// and `AccountsView.tsx` of the settlement web client.
enum SettlementAccountCosts {
    enum Filter: String, CaseIterable, Sendable {
        case all
        case open
        case unconfigured
        case free

        var label: String {
            switch self {
            case .all: return "全部账号"
            case .open: return "进行中"
            case .unconfigured: return "待配置"
            case .free: return "免费资源"
            }
        }
    }

    /// Overview accounts with the names and deletions of the last upstream check applied.
    /// An account missing upstream stays listed only while its cycle is open.
    nonisolated static func accounts(
        overview: SettlementOverview?,
        state: SettlementAccountState?
    ) -> [SettlementAccount] {
        guard let overview else { return [] }
        guard let state, !state.revision.isEmpty else { return overview.accounts }
        let active = Set(state.active_ids)
        let current = state.revision >= (overview.account_revision ?? "")
        let names = Dictionary(
            state.accounts?.map { ($0.id, $0.name) } ?? [],
            uniquingKeysWith: { _, last in last }
        )
        return overview.accounts.compactMap { account in
            guard active.contains(account.id) || account.cycle?.status == "open" else { return nil }
            var row = account
            if current {
                row.deleted = !active.contains(account.id)
                row.name = names[account.id] ?? account.name
                if row.cycle?.status == "open" { row.cycle?.name = row.name }
            }
            if row.deleted { row.cycle?.account_deleted = true }
            return row
        }
    }

    /// Accounts outside every group that match the search and the filter.
    nonisolated static func rows(
        _ accounts: [SettlementAccount],
        query: String,
        filter: Filter
    ) -> [SettlementAccount] {
        let needle = query.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        return accounts.filter { account in
            guard account.vendor_id == nil, !account.deleted || isOpen(account) else { return false }
            guard needle.isEmpty || "\(account.name) \(account.id)".lowercased().contains(needle) else { return false }
            switch filter {
            case .all: return true
            case .open: return isSettleable(account)
            case .unconfigured, .free: return account.kind == filter.rawValue
            }
        }
    }

    nonisolated static func isOpen(_ account: SettlementAccount) -> Bool { account.cycle?.status == "open" }

    /// Offered for 结算 and batch selection. Whether it can really be settled is decided by the preview.
    nonisolated static func isSettleable(_ account: SettlementAccount) -> Bool {
        account.kind == "paid" && isOpen(account)
    }

    nonisolated static func settleableCycleIds(_ accounts: [SettlementAccount]) -> [Int] {
        accounts.compactMap { isSettleable($0) ? $0.cycle?.id : nil }
    }

    // MARK: - Row texts

    nonisolated static func periodText(_ account: SettlementAccount) -> String {
        switch account.kind {
        case "free":
            return "免费资源"
        case "paid":
            guard let cycle = account.cycle else { break }
            let start: String
            if !account.isStartConfirmed, account.start_mode == "date_estimate" {
                start = "约 \(SettlementFormat.time(account.start_lower)) — \(SettlementFormat.time(account.start_upper))"
            } else if !account.isStartConfirmed, account.start_mode == "minute_estimate" {
                start = "约 \(SettlementFormat.time(account.start_lower, precision: .minute))"
            } else {
                start = SettlementFormat.time(cycle.start)
            }
            return start + (cycle.end.map { " — \(SettlementFormat.time($0))" } ?? " 起")
        default:
            break
        }
        return account.platform.isEmpty ? SettlementFormat.placeholder : PlatformMeta.priorityName(account.platform)
    }

    nonisolated static func costText(_ account: SettlementAccount) -> String {
        guard account.kind == "paid", let cycle = account.cycle else { return SettlementFormat.placeholder }
        return account.allocation_pending == true ? "待账单拆分" : SettlementFormat.money(cycle.cost_fen)
    }

    /// The administrator's own part; an account without usage of theirs costs them ¥0.00.
    nonisolated static func ownAmount(_ account: SettlementAccount, syncError: String?) -> String {
        if account.allocation_pending == true { return "待账单拆分" }
        guard account.kind == "paid", account.cycle != nil, account.data_error == nil,
              !(isOpen(account) && syncError?.isEmpty == false)
        else { return SettlementFormat.placeholder }
        return account.mine.map(SettlementFormat.shareMoney) ?? SettlementFormat.money(0)
    }

    nonisolated static func ownPercent(_ account: SettlementAccount) -> String {
        guard account.kind == "paid", account.cycle != nil, account.data_error == nil,
              account.allocation_pending != true
        else { return SettlementFormat.placeholder }
        return account.mine.map(SettlementFormat.sharePercent) ?? "0.00%"
    }

    struct Status: Equatable, Sendable {
        var label: String
        /// Wire status of the cycle, or empty for a label that is not one.
        var status = ""
        var warning = false
    }

    /// The most pressing state of a row, in the order the web client ranks them.
    nonisolated static func status(_ account: SettlementAccount) -> Status {
        switch account.kind {
        case "unconfigured": return Status(label: "待配置")
        case "free": return Status(label: "免费")
        default: break
        }
        if account.data_error != nil { return Status(label: "记录不完整", warning: true) }
        if account.start_warning != nil { return Status(label: "起点未确认", warning: true) }
        if let warning = account.cost_warning { return Status(label: warning, warning: true) }
        if account.drift == true { return Status(label: "记录有差异", warning: true) }
        let status = account.cycle?.status ?? "open"
        return Status(label: SettlementFormat.statusLabel(status), status: status)
    }

    // MARK: - Row actions

    struct Actions: Equatable, Sendable {
        var confirmStart = false
        var upgrade = false
        /// 修改成本 / 配置 / 新周期; nil when the account can no longer be configured.
        var configure: String?
        var settle = false
        var detail = false
    }

    nonisolated static func actions(_ account: SettlementAccount) -> Actions {
        let open = isOpen(account)
        var actions = Actions()
        actions.confirmStart = open && !account.isStartConfirmed
        actions.settle = isSettleable(account)
        actions.detail = account.cycle != nil
        if account.kind == "free" {
            actions.upgrade = true
        } else if !account.deleted || open {
            actions.configure = open ? "修改成本" : (account.kind == "unconfigured" ? "配置" : "新周期")
        }
        return actions
    }
}
