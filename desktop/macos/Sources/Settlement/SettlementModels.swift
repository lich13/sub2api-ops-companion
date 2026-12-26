import Foundation

// Wire models of the settlement center, as served under `/settlement`.
// Property names follow the wire keys, like the rest of `Models/`.
// Open-ended wire enums (`status`, `kind`, `basis`, …) stay `String`: the server adds values
// between releases and `SettlementFormat` falls back to the raw value for unknown ones.

/// Settlement serializes raw SQLite rows next to computed fields, so the same flag arrives
/// as `0`/`1` from a table column and as a JSON boolean from a computed one.
public struct SettlementFlag: Decodable, Sendable, Equatable, ExpressibleByBooleanLiteral {
    public var value: Bool

    public init(_ value: Bool) { self.value = value }
    public init(booleanLiteral value: Bool) { self.value = value }

    public init(from decoder: Decoder) throws {
        let container = try decoder.singleValueContainer()
        if let flag = try? container.decode(Bool.self) {
            value = flag
        } else {
            value = try container.decode(Int.self) != 0
        }
    }
}

public struct SettlementNamedRef: Decodable, Sendable, Equatable, Identifiable {
    public var id: Int
    public var name: String
}

public struct SettlementActor: Decodable, Sendable, Equatable {
    public var id: Int
    public var name: String
    public var role: String
}

/// One user's part of a cycle, an expense or a bill preview.
/// `amount_fen`/`share` are null with `pending == true` while an upstream-blocked cycle cannot be allocated yet.
public struct SettlementShare: Decodable, Sendable, Equatable, Identifiable {
    public var user_id: Int
    /// Absent in raw allocation results; present once the server attaches names.
    public var user_name: String?
    public var consumption: String
    public var amount_fen: Int?
    public var share: String?
    public var pending: Bool?
    public var self_covered: Bool
    public var upstream_amount: String?
    public var estimated_amount: String?
    /// Upstream tool-call fees of this user's requests, already included in `upstream_amount`.
    public var tool_amount: String?
    public var tool_count: Int?
    /// Upstream deductions of this user's failed requests, apart from `upstream_amount`; only when the cycle has any.
    public var attributed_amount: String?

    public var id: Int { user_id }
    /// Mirrors `pendingShare` in the web client.
    public var isPending: Bool { pending == true || amount_fen == nil || share == nil }
}

// MARK: - Upstream

/// Amounts are decimal strings in upstream USD quota units, not CNY.
public struct SettlementUpstreamSummary: Decodable, Sendable, Equatable {
    public var kind: String
    public var label: String
    public var status: String?
    public var basis: String
    public var auth: String?
    public var available: Bool?
    public var refunds_available: Bool?
    public var covered_until: String?
    public var matched_count: Int?
    public var matched_local_amount: String?
    public var matched_upstream_amount: String?
    public var unmatched_local_count: Int?
    public var unmatched_local_amount: String?
    public var upstream_only_count: Int?
    public var upstream_only_amount: String?
    public var refund_amount: String?
    public var over_refund_count: Int?
    public var tool_amount: String?
    public var tool_count: Int?
    public var daily_matched_count: Int?
    public var ratio: String?
    /// Upstream deductions without a local record that a failed request or the conversation they
    /// continue (`context_*`, a part of them) assigns to a user, only when there are any.
    public var attributed_count: Int?
    public var attributed_amount: String?
    /// Whether the split uses them.
    public var attributed_applied: Bool?
    public var context_count: Int?
    public var context_amount: String?
    /// Upstream deductions of the model tests of Sub2Ops, only when there are any.
    public var own_request_count: Int?
    public var own_request_amount: String?
}

/// Read-only view of an automatically discovered upstream source.
public struct SettlementUpstreamSource: Decodable, Sendable, Equatable, Identifiable {
    public var account_id: Int
    public var account_name: String?
    public var kind: String?
    public var auth: String?
    public var discovery: String
    public var discovery_error: String?
    public var origin: String?
    public var generation: Int?
    public var covered_from: String?
    /// Coverage reaches back to the first upstream record; `covered_from` is null then.
    public var covered_all: Bool
    public var covered_until: String?
    public var last_success_at: String?
    public var last_error_code: String?
    public var latest_rate: String?
    public var latest_record_at: String?
    public var refunds_available: Bool
    public var daily_days: Int?
    public var checked_at: String?

    public var id: Int { account_id }
}

/// Connection to Sub2Ops, which supplies API-key credentials for upstream discovery.
public struct SettlementUpstreamCompanion: Decodable, Sendable, Equatable {
    public var enabled: Bool
    public var last_attempt_at: String?
    public var last_success_at: String?
    public var last_error_code: String?
    public var accounts: Int?
}

// MARK: - Cycles and accounts

/// A `cycles` row plus the fields each read attaches to it.
public struct SettlementCycle: Decodable, Sendable, Equatable, Identifiable {
    public var id: Int
    public var account_id: Int
    public var name: String
    /// Null for a member of an account group whose bill has not been split yet.
    public var cost_fen: Int?
    public var creditor_id: Int
    public var creditor_name: String?
    public var start: String
    public var end: String?
    public var status: String
    public var version: Int
    public var settlement_id: Int?
    public var current_name: String?

    public var start_mode: String?
    public var start_lower: String?
    public var start_upper: String?
    public var start_confirmed: SettlementFlag?
    public var start_locked: SettlementFlag?
    public var start_warning: String?

    public var cost_kind: String?
    public var cost_source: String?
    public var cost_warning: String?
    public var bill_import_id: Int?
    public var bill_end: String?
    public var bill_allocation_mode: String?
    public var billable_cost_fen: Int?
    public var upstream_basis: String?

    public var vendor_id: Int?
    public var vendor_period_id: Int?
    public var vendor_period_version: Int?
    public var vendor_period_name: String?
    public var allocation_pending: Bool?

    public var account_deleted: SettlementFlag?
    public var drift: SettlementFlag?
    public var can_settle: Bool?

    public var isStartConfirmed: Bool { start_confirmed?.value ?? false }
    public var isStartLocked: Bool { start_locked?.value ?? false }
    public var isAccountDeleted: Bool { account_deleted?.value ?? false }
    public var hasDrift: Bool { drift?.value ?? false }
}

public struct SettlementDisplayMeta: Decodable, Sendable, Equatable {
    public var cost_multiplier: String?
    public var settled: Bool
}

/// One row of the account cost table (`overview.accounts`).
public struct SettlementAccount: Decodable, Sendable, Equatable, Identifiable {
    public var id: Int
    public var name: String
    public var platform: String
    /// `paid`, `free` or `unconfigured`.
    public var kind: String
    public var deleted: Bool
    public var profile_version: Int?
    public var cycle: SettlementCycle?

    public var vendor_id: Int?
    public var vendor_period: SettlementVendorPeriod?
    public var allocation_pending: Bool?
    public var display: SettlementDisplayMeta?
    public var upstream: SettlementUpstreamSummary?
    /// Null together with `record_count` when `data_error` is set.
    public var total_consumption: String?
    public var record_count: Int?
    public var data_error: String?
    public var creditor_name: String?
    public var drift: Bool?
    /// The signed-in administrator's own share of the cycle; null when none of the usage is theirs.
    public var mine: SettlementShare?

    public var start_mode: String?
    public var start_lower: String?
    public var start_upper: String?
    public var start_confirmed: SettlementFlag?
    public var start_warning: String?
    public var can_settle: Bool?
    public var cost_warning: String?

    public var isStartConfirmed: Bool { start_confirmed?.value ?? false }
}

public struct SettlementVendorTotal: Decodable, Sendable, Equatable, Identifiable {
    public struct Member: Decodable, Sendable, Equatable {
        public var cycle_id: Int
        public var amount_fen: Int?
        public var allocation_pending: Bool
    }

    public var id: Int
    public var members: [Member]
}

public struct SettlementOverview: Decodable, Sendable, Equatable {
    public var accounts: [SettlementAccount]
    public var account_revision: String?
    public var account_sync_error: String?
    public var last_sync: String?
    public var sync_error: String?
    public var coverage_from: String?
    public var vendor_totals: [SettlementVendorTotal]?
}

public struct SettlementCatalogAccount: Decodable, Sendable, Equatable, Identifiable {
    public var id: Int
    public var name: String
    public var platform: String
    public var status: String
    public var deleted: SettlementFlag
    public var created_at: String
    public var earliest_usage_at: String?
}

/// Choices for the cycle, expense and account-group forms.
public struct SettlementCatalog: Decodable, Sendable, Equatable {
    public var accounts: [SettlementCatalogAccount]
    public var users: [SettlementNamedRef]
    public var account_revision: String?
    public var account_sync_error: String?
    public var coverage_from: String?
}

/// Which upstream accounts still exist, as last checked against Sub2API.
public struct SettlementAccountState: Decodable, Sendable, Equatable {
    public var revision: String
    public var checked_at: String?
    public var error: String?
    public var active_ids: [Int]
    public var accounts: [SettlementNamedRef]?
}

public struct SettlementHistory: Decodable, Sendable, Equatable {
    public var cycles: [SettlementCycle]
    public var account_revision: String?
}

// MARK: - Account groups

public struct SettlementManualBasis: Decodable, Sendable, Equatable {
    public struct Rate: Decodable, Sendable, Equatable {
        public var account_id: Int
        public var rate: String
    }

    /// `upstream` or `local_only`.
    public var source: String
    public var rates: [Rate]
    public var ambiguous_usage_ids: [Int]
}

public struct SettlementVendorPeriod: Decodable, Sendable, Equatable, Identifiable {
    public var id: Int
    public var vendor_id: Int
    public var name: String
    public var cost_fen: Int
    public var creditor_id: Int
    public var creditor_name: String?
    public var start: String
    public var end: String?
    public var bill_end: String?
    public var start_mode: String?
    public var start_upper: String?
    public var start_confirmed: SettlementFlag?
    public var version: Int
    public var status: String?
    public var members: [SettlementCycle]?
    public var member_ids: [Int]?
    public var bill_import_id: Int?
    /// `matched_upstream`, `local_consumption` or `manual_supplement`.
    public var basis: String?
    public var manual_basis: SettlementManualBasis?
    public var manual_basis_id: Int?

    public var isStartConfirmed: Bool { start_confirmed?.value ?? false }
}

public struct SettlementVendorMember: Decodable, Sendable, Equatable, Identifiable {
    public var account_id: Int
    public var name: String
    public var account_deleted: SettlementFlag?
    public var profile_version: Int?
    public var renewal_excluded: SettlementFlag?

    public var id: Int { account_id }
    public var isAccountDeleted: Bool { account_deleted?.value ?? false }
    public var isRenewalExcluded: Bool { renewal_excluded?.value ?? false }
}

/// An account group ("vendor" on the wire).
public struct SettlementVendor: Decodable, Sendable, Equatable, Identifiable {
    public var id: Int
    public var name: String
    public var cost_fen: Int
    public var creditor_id: Int
    public var creditor_name: String?
    public var version: Int
    public var archived_at: String?
    public var periods: [SettlementVendorPeriod]
    public var current_members: [SettlementVendorMember]?
}

public struct SettlementVendorList: Decodable, Sendable, Equatable {
    public var vendors: [SettlementVendor]
    public var account_revision: String?
}

// MARK: - Bootstrap

public struct SettlementBootstrap: Decodable, Sendable, Equatable {
    public var me: SettlementActor?
    public var overview: SettlementOverview
    public var vendors: SettlementVendorList
    public var account_state: SettlementAccountState
}
