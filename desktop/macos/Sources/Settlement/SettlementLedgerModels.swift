import Foundation

// Calculations, previews, orders, netting and fixed expenses.

public struct SettlementCoverageWarning: Decodable, Sendable, Equatable {
    public var account_id: Int?
    public var warning: String
}

public struct SettlementManualSummary: Decodable, Sendable, Equatable {
    public struct Account: Decodable, Sendable, Equatable {
        public var account_id: Int
        public var rate: String?
        public var request_count: Int
        public var excluded_count: Int
        public var local_amount: String
        public var amount: String
    }

    public var source: String
    public var amount: String
    public var accounts: [Account]
}

/// A local request the uploaded bill does not cover, offered for manual billing.
public struct SettlementLocalUnmatched: Decodable, Sendable, Equatable, Identifiable {
    public var usage_id: Int
    public var account_id: Int
    public var user_id: Int
    public var created_at: String
    public var model: String
    public var local_amount: String
    public var rate: String?
    public var amount: String
    /// `missing` or `ambiguous`.
    public var reason: String
    public var included: Bool?

    public var id: Int { usage_id }
}

/// Bill facts frozen into a calculation. Settled cycles replay stored snapshots, so every field is optional.
public struct SettlementCalculationBill: Decodable, Sendable, Equatable {
    public var allocation_mode: String?
    public var cost_fen: Int?
    public var billable_cost_fen: Int?
    public var upstream_total_fen: Int?
    public var import_id: Int?
    public var file_name: String?
    public var matched_count: Int?
    public var matched_amount: String?
    public var unmatched_count: Int?
    public var unmatched_amount: String?
    public var outside_count: Int?
    public var outside_amount: String?
    public var local_unmatched_count: Int?
    public var manual_basis: SettlementManualBasis?
    public var manual_summary: SettlementManualSummary?
}

/// Allocation of one cycle: live for an open cycle, the stored snapshot for a settled one.
public struct SettlementCalculation: Decodable, Sendable, Equatable {
    public var cycle: SettlementCycle
    public var end: String?
    public var total_consumption: String
    public var allocations: [SettlementShare]
    public var record_count: Int
    public var digest: String?
    public var data_quality: String?
    public var can_settle: Bool?
    public var creditor_name: String?
    public var drift: SettlementFlag?

    public var start_mode: String?
    public var start_lower: String?
    public var start_upper: String?
    public var start_confirmed: SettlementFlag?
    public var start_warning: String?
    public var cost_warning: String?

    public var upstream: SettlementUpstreamSummary?
    public var bill: SettlementCalculationBill?
    public var vendor_period: SettlementVendorPeriod?
    public var allocation_pending: Bool?
    public var coverage_warnings: [SettlementCoverageWarning]?
    public var display: SettlementDisplayMeta?

    public var isStartConfirmed: Bool { start_confirmed?.value ?? false }
    public var hasDrift: Bool { drift?.value ?? false }
}

// MARK: - Fixed expenses

public struct SettlementExpense: Decodable, Sendable, Equatable, Identifiable {
    public struct Member: Decodable, Sendable, Equatable {
        public var user_id: Int
        /// Hundredths of a percent for `custom`, 1 for `equal`.
        public var weight: Int?
    }

    public var id: Int
    public var name: String
    public var cost_fen: Int
    public var incurred_on: String
    public var creditor_id: Int
    /// `equal` or `custom`.
    public var allocation_mode: String
    public var members: [Member]?
    public var status: String?
    public var version: Int
    public var settlement_id: Int?
}

public struct SettlementExpenseCalculation: Decodable, Sendable, Equatable, Identifiable {
    public var source_type: String
    public var expense: SettlementExpense
    public var allocations: [SettlementShare]
    public var creditor_name: String?
    public var can_settle: Bool?
    public var digest: String?

    public var id: Int { expense.id }
}

public struct SettlementExpenseList: Decodable, Sendable, Equatable {
    public var expenses: [SettlementExpenseCalculation]
}

/// What an order was issued for: `source_type == "fixed_expense"` marks an expense, anything else a cycle.
public enum SettlementAllocationSource: Decodable, Sendable, Equatable {
    case cycle(SettlementCalculation)
    case expense(SettlementExpenseCalculation)

    private enum CodingKeys: String, CodingKey {
        case source_type
    }

    public init(from decoder: Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        if try container.decodeIfPresent(String.self, forKey: .source_type) == "fixed_expense" {
            self = .expense(try SettlementExpenseCalculation(from: decoder))
        } else {
            self = .cycle(try SettlementCalculation(from: decoder))
        }
    }

    public var allocations: [SettlementShare] {
        switch self {
        case .cycle(let value): return value.allocations
        case .expense(let value): return value.allocations
        }
    }
}

// MARK: - Settlement preview

/// Reply of `POST /previews`; `id` is what `POST /settlements` confirms.
public struct SettlementPreview: Decodable, Sendable, Equatable, Identifiable {
    public var id: String
    public var expires_at: String
    public var cycles: [SettlementCalculation]
    public var expenses: [SettlementExpenseCalculation]?
}

// MARK: - Bill import

/// Reply of `POST /cycles/{id}/bill-previews`.
public struct SettlementBillPreview: Decodable, Sendable, Equatable, Identifiable {
    public var id: String
    public var version: Int
    public var end: String
    public var file_name: String?
    public var cost_fen: Int
    public var billable_cost_fen: Int?
    public var allocation_mode: String?
    public var total: String?
    public var matched_count: Int
    public var matched_amount: String
    public var unmatched_count: Int
    public var unmatched_amount: String
    public var outside_count: Int
    public var outside_amount: String
    public var local_unmatched_count: Int
    public var record_count: Int
    public var excluded_amount: String?
    public var allocations: [SettlementShare]
    public var can_confirm: Bool
    public var difference_required: Bool?
    public var coverage_warning: String?
}

/// Reply of `POST /vendor-periods/{id}/bill-previews`. The match figures are absent when no bill was uploaded.
public struct SettlementVendorBillPreview: Decodable, Sendable, Equatable, Identifiable {
    public struct Account: Decodable, Sendable, Equatable, Identifiable {
        public var account_id: Int
        public var cycle_id: Int
        public var name: String
        public var amount_fen: Int?
        public var weight: String?
        public var total_consumption: String
        public var allocations: [SettlementShare]
        public var manual_amount: String?

        public var id: Int { account_id }
    }

    public var id: String
    public var version: Int
    public var end: String
    public var expires_at: String?
    public var file_name: String?
    /// `matched_upstream`, `local_consumption` or `manual_supplement`.
    public var basis: String
    public var cost_fen: Int?
    public var bill_total_fen: Int?
    public var billable_cost_fen: Int?
    public var upstream_total_fen: Int?
    public var total: String?
    public var matched_count: Int?
    public var matched_amount: String?
    public var unmatched_count: Int?
    public var unmatched_amount: String?
    public var outside_count: Int?
    public var outside_amount: String?
    public var local_unmatched_count: Int?
    public var record_count: Int?
    public var accounts: [Account]
    public var can_confirm: Bool
    public var difference_required: Bool?
    public var difference_amount: String?
    public var coverage_warnings: [SettlementCoverageWarning]?
    public var manual_basis: SettlementManualBasis?
    public var manual_summary: SettlementManualSummary?
    public var local_unmatched: [SettlementLocalUnmatched]?
}

// MARK: - Orders and netting

/// An `orders` row. `start`…`source_type` come only with the order list; orders nested in a netting snapshot lack them.
public struct SettlementOrder: Decodable, Sendable, Equatable, Identifiable {
    public var id: Int
    public var settlement_id: Int
    public var cycle_id: Int?
    public var expense_id: Int?
    public var payer_id: Int
    public var creditor_id: Int
    public var payer_name: String
    public var creditor_name: String
    public var account_name: String
    public var amount_fen: Int
    public var status: String
    public var batch_id: Int?
    public var version: Int
    public var created_at: String
    public var submitted_at: String?
    public var paid_at: String?
    public var netting_payment_id: Int?

    public var start: String?
    public var end: String?
    public var incurred_on: String?
    public var drift: SettlementFlag?
    /// `account_cycle` or `fixed_expense`.
    public var source_type: String?

    public var hasDrift: Bool { drift?.value ?? false }
}

public struct SettlementOrderList: Decodable, Sendable, Equatable {
    public var orders: [SettlementOrder]
}

/// Reply of `GET /orders/{id}`.
public struct SettlementOrderDetail: Decodable, Sendable, Equatable {
    public var order: SettlementOrder
    public var snapshot: SettlementAllocationSource
    public var drift: Bool
}

/// What two users owe each other. `id`…`orders` are set on a recorded netting payment or a detail read.
public struct SettlementNetBalance: Decodable, Sendable, Equatable {
    public var user_a: Int
    public var user_b: Int
    public var name_a: String
    public var name_b: String
    public var a_to_b_fen: Int
    public var b_to_a_fen: Int
    public var offset_fen: Int
    public var amount_fen: Int
    /// Null when the two directions cancel out exactly.
    public var payer_id: Int?
    public var creditor_id: Int?
    public var order_count: Int
    public var digest: String

    public var id: Int?
    public var created_at: String?
    public var note: String?
    public var reference: String?
    public var orders: [SettlementOrder]?
}

public struct SettlementNetBalanceList: Decodable, Sendable, Equatable {
    public var balances: [SettlementNetBalance]
}

public struct SettlementNetPaymentList: Decodable, Sendable, Equatable {
    public var payments: [SettlementNetBalance]
}

// MARK: - Mutation replies

/// Most writes answer `{id, version}`; either may be absent. Decode `JSONValue` for the richer replies.
public struct SettlementMutationReply: Decodable, Sendable, Equatable {
    public var id: Int?
    public var version: Int?
}

/// Reply of `GET /cycles/{id}/start-candidate`.
public struct SettlementStartCandidate: Decodable, Sendable, Equatable {
    public struct Usage: Decodable, Sendable, Equatable {
        public var id: Int
        public var created_at: String
    }

    public var version: Int
    public var anchor: String?
    public var usage: Usage?
}
