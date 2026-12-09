import Foundation

// MARK: - Account Filtering & Sorting (`desktop/src/types.ts`)

public enum AccountFilterSort {
    public static func filter(
        _ accounts: [Account],
        query: String,
        group: String,
        platform: String,
        status: String,
        type: String = ""
    ) -> [Account] {
        let q = query.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        let groupId = Int(group)
        return accounts.filter { a in
            let matchesQuery = q.isEmpty || "\(a.id) \(a.name)".lowercased().contains(q)
            let matchesGroup = group.isEmpty || (groupId != nil && a.group_ids.contains(groupId!))
            let matchesPlatform = platform.isEmpty || a.platform == platform
            let matchesType = type.isEmpty || a.type == type
            let matchesStatus: Bool
            if status.isEmpty {
                matchesStatus = true
            } else if status == "ready" {
                matchesStatus = a.available
            } else if status == "error" {
                matchesStatus = a.last_error_id != nil
            } else {
                matchesStatus = !a.schedulable
            }
            return matchesQuery && matchesGroup && matchesPlatform && matchesType && matchesStatus
        }
    }

    public static func sortPriority(_ accounts: [Account], ascending: Bool = true) -> [Account] {
        accounts.sorted { a, b in
            if a.priority != b.priority {
                return ascending ? a.priority < b.priority : a.priority > b.priority
            }
            return a.id < b.id
        }
    }

    public static func sortRecentCall(_ accounts: [Account], ascending: Bool = false) -> [Account] {
        guard accounts.count > 1 else { return accounts }
        let keyed: [(account: Account, timestamp: Double)] = accounts.map { account in
            let recent = BeijingTime.callTimestamp(account.last_called_at)
            let ts = recent.isFinite ? recent : BeijingTime.callTimestamp(account.last_success_at)
            return (account, ts)
        }
        return keyed.sorted { lhs, rhs in
            let left = lhs.timestamp
            let right = rhs.timestamp
            if !left.isFinite {
                return !right.isFinite ? rhs.account.id < lhs.account.id : false
            }
            if !right.isFinite {
                return true
            }
            if left != right {
                return ascending ? left < right : right < left
            }
            return rhs.account.id < lhs.account.id
        }.map(\.account)
    }
}
