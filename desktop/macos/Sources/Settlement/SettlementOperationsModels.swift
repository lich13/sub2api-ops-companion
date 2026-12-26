import Foundation

// Run status, audit log and account deletion jobs of the manage tab.

/// Reply of `GET /operations/status`.
public struct SettlementOperationStatus: Decodable, Sendable, Equatable {
    public struct Checkpoint: Decodable, Sendable, Equatable {
        public var mode: String
        public var watermark: Int
        public var last_incremental: String?
        public var last_reconciled: String
        public var scanned_rows: Int?
    }

    public var last_sync: String?
    public var sync_error: String?
    public var accounts: SettlementAccountState
    public var pending_deletions: Int
    public var checkpoint: Checkpoint?
    public var upstream_sources: [SettlementUpstreamSource]?
    public var upstream_companion: SettlementUpstreamCompanion?
}

public struct SettlementAuditEntry: Decodable, Sendable, Equatable, Identifiable {
    public var id: Int
    public var actor_id: Int?
    public var actor_name: String
    public var action: String
    /// Null for actions that are not about one record.
    public var entity_id: Int?
    public var created_at: String
    /// Free-form per action; `before.cost_fen`/`after.cost_fen` carry cost edits.
    public var payload: JSONValue?
}

/// Reply of `GET /audit`. Pass `next_before` as `before` to load the next page.
public struct SettlementAuditPage: Decodable, Sendable, Equatable {
    public var items: [SettlementAuditEntry]
    public var next_before: Int?
}

public struct SettlementDeletionJob: Decodable, Sendable, Equatable, Identifiable {
    public var id: Int
    public var account_id: Int
    public var settlement_id: Int
    public var account_name: String
    /// `queued`, `running`, `verify`, `failed`, `done` or `cancelled`.
    public var status: String
    public var version: Int
    public var error: String?
    public var created_at: String?
    public var updated_at: String

    /// Finished jobs stay in the list reply; the manage tab shows only the rest.
    public var isActive: Bool { status != "done" && status != "cancelled" }
}

public struct SettlementDeletionJobList: Decodable, Sendable, Equatable {
    public var items: [SettlementDeletionJob]
}

/// A CSV export served through the dot-less desktop aliases.
public struct SettlementFile: Decodable, Sendable, Equatable {
    public var file_name: String
    public var content: String
}
