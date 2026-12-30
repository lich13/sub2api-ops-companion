import Foundation
import Observation

/// Shared data of the settlement page for one connection.
///
/// `SettlementPageView` owns the store and is rebuilt when the connection changes, so nothing
/// here outlives a connection. Each resource loads, fails and retries on its own: a failed
/// read keeps the last good data and leaves its message in `errors` until a read succeeds.
@MainActor
@Observable
public final class SettlementStore {
    public enum Resource: String, CaseIterable, Sendable {
        /// Account cost table. Its first read is `/bootstrap`, which also fills `vendors` and `accountState`.
        case overview
        /// Account groups with their open and latest periods (`/vendors?view=summary`).
        case vendors
        case accountState
        /// Accounts and users offered by the forms.
        case catalog
        /// Every cycle, for the manage tab.
        case history
        case orders
        /// Pairwise balances and recorded netting payments.
        case netting
        case expenses
        case deletions
        /// Run status and upstream sources.
        case status
    }

    @ObservationIgnored public let api = SettlementAPI()

    public private(set) var overview: SettlementOverview?
    public private(set) var vendors: [SettlementVendor] = []
    public private(set) var accountState: SettlementAccountState?
    public private(set) var catalog: SettlementCatalog?
    public private(set) var history: SettlementHistory?
    public private(set) var orders: [SettlementOrder] = []
    public private(set) var netBalances: [SettlementNetBalance] = []
    public private(set) var netPayments: [SettlementNetBalance] = []
    public private(set) var expenses: [SettlementExpenseCalculation] = []
    public private(set) var deletions: [SettlementDeletionJob] = []
    public private(set) var status: SettlementOperationStatus?

    /// Resources read successfully at least once; until then an empty value means "not read", not "none".
    public private(set) var loaded: Set<Resource> = []
    public private(set) var loading: Set<Resource> = []
    public private(set) var errors: [Resource: String] = [:]
    /// Re-reads of finished writes that nobody waits for. Meanwhile the data on screen is older than
    /// the write, so a dialog that keeps the version it opens with has to wait for them.
    public private(set) var openRereads = 0

    /// Numbers every read in the order they start.
    @ObservationIgnored private var sequence: UInt64 = 0
    /// The read of each resource that started last.
    @ObservationIgnored private var latest: [Resource: UInt64] = [:]
    /// The read each resource on screen came from.
    @ObservationIgnored private var shown: [Resource: UInt64] = [:]

    public init() {}

    public func isLoading(_ resources: Set<Resource>) -> Bool { !loading.isDisjoint(with: resources) }
    public func hasLoaded(_ resources: Set<Resource>) -> Bool { resources.isSubset(of: loaded) }

    /// The first error among the given resources, in declaration order; empty when none failed.
    public func error(_ resources: Set<Resource>) -> String {
        Resource.allCases.first { resources.contains($0) && errors[$0] != nil }.flatMap { errors[$0] } ?? ""
    }

    /// Reads the given resources concurrently and returns when all have answered.
    public func refresh(_ resources: Set<Resource>) async {
        var pending = resources
        if pending.contains(.overview), !loaded.contains(.overview) {
            pending.subtract([.vendors, .accountState])
        }
        await withTaskGroup(of: Void.self) { group in
            for resource in pending {
                group.addTask { await self.read(resource) }
            }
        }
    }

    /// Reads only what has not been read yet. Blocks call this when they become visible.
    public func loadIfNeeded(_ resources: Set<Resource>) async {
        await refresh(resources.subtracting(loaded).subtracting(loading))
    }

    /// Sends a write, then re-reads what it changes. A conflict (HTTP 409) means the local copy
    /// was stale, so the same resources are re-read before the error is rethrown.
    ///
    /// `waitForRefresh: false` returns as soon as the write is done and leaves the re-read running.
    /// It is only for a caller that closes then and reads nothing back; a conflict is waited for either way.
    public func mutate<T: Decodable & Sendable>(
        _ method: SettlementAPI.Method,
        _ path: String,
        body: JSONValue = .null,
        refreshing resources: Set<Resource>,
        waitForRefresh: Bool = true
    ) async throws -> T {
        do {
            let reply: T = try await api.send(method, path, body: body)
            if waitForRefresh {
                await refresh(resources)
            } else {
                openRereads += 1
                Task {
                    await refresh(resources)
                    openRereads -= 1
                }
            }
            return reply
        } catch {
            if Self.isConflict(error) {
                await refresh(resources)
            }
            throw error
        }
    }

    /// `mutate` for a write whose reply is not needed.
    public func mutateVoid(
        _ method: SettlementAPI.Method,
        _ path: String,
        body: JSONValue = .null,
        refreshing resources: Set<Resource>,
        waitForRefresh: Bool = true
    ) async throws {
        let _: JSONValue = try await mutate(
            method, path, body: body, refreshing: resources, waitForRefresh: waitForRefresh
        )
    }

    public nonisolated static func isConflict(_ error: Error) -> Bool {
        (error as? RustBridgeError)?.failure.status == 409
    }

    public func userName(_ id: Int) -> String {
        catalog?.users.first { $0.id == id }?.name ?? "用户 #\(id)"
    }

    // MARK: - Reads

    private func read(_ resource: Resource) async {
        sequence &+= 1
        let ticket = sequence
        latest[resource] = ticket
        loading.insert(resource)
        do {
            // A reply older than the data on screen is dropped, whatever else its request carried.
            for (part, apply) in try await fetch(resource) where ticket > (shown[part] ?? 0) {
                apply()
                shown[part] = ticket
                if !loaded.contains(part) { loaded.insert(part) }
                if errors[part] != nil, ticket >= (latest[part] ?? 0) { errors[part] = nil }
            }
        } catch {
            if latest[resource] == ticket, (error as? RustBridgeError)?.ignored != true {
                errors[resource] = error.localizedDescription
            }
        }
        // The newest read of a resource owns its error and its loading flag.
        if latest[resource] == ticket { loading.remove(resource) }
    }

    /// Reads a resource and returns how to show each resource the reply covers.
    private func fetch(_ resource: Resource) async throws -> [Resource: @MainActor () -> Void] {
        switch resource {
        case .overview:
            if loaded.contains(.overview) {
                let value: SettlementOverview = try await api.get(SettlementPath.overview)
                return [.overview: { self.show(value, \.overview) }]
            }
            let value: SettlementBootstrap = try await api.get(SettlementPath.bootstrap)
            return [
                .overview: { self.show(value.overview, \.overview) },
                .vendors: { self.show(value.vendors.vendors, \.vendors) },
                .accountState: { self.show(value.account_state, \.accountState) },
            ]
        case .vendors:
            let value: SettlementVendorList = try await api.get(
                SettlementPath.vendors,
                query: [URLQueryItem(name: "view", value: "summary")]
            )
            return [.vendors: { self.show(value.vendors, \.vendors) }]
        case .accountState:
            let value: SettlementAccountState = try await api.get(SettlementPath.accountsState)
            return [.accountState: { self.show(value, \.accountState) }]
        case .catalog:
            let value: SettlementCatalog = try await api.get(SettlementPath.catalog)
            return [.catalog: { self.show(value, \.catalog) }]
        case .history:
            let value: SettlementHistory = try await api.get(SettlementPath.history)
            return [.history: { self.show(value, \.history) }]
        case .orders:
            let value: SettlementOrderList = try await api.get(SettlementPath.orders, query: Self.allScope)
            return [.orders: { self.show(value.orders, \.orders) }]
        case .netting:
            async let balances: SettlementNetBalanceList = api.get(SettlementPath.nettingBalances, query: Self.allScope)
            async let payments: SettlementNetPaymentList = api.get(SettlementPath.nettingPayments, query: Self.allScope)
            let (balanceList, paymentList) = try await (balances, payments)
            return [.netting: {
                self.show(balanceList.balances, \.netBalances)
                self.show(paymentList.payments, \.netPayments)
            }]
        case .expenses:
            let value: SettlementExpenseList = try await api.get(SettlementPath.expenses)
            return [.expenses: { self.show(value.expenses, \.expenses) }]
        case .deletions:
            let value: SettlementDeletionJobList = try await api.get(SettlementPath.accountDeletions)
            return [.deletions: { self.show(value.items, \.deletions) }]
        case .status:
            let value: SettlementOperationStatus = try await api.get(SettlementPath.operationsStatus)
            return [.status: { self.show(value, \.status) }]
        }
    }

    /// Writes only what changed: an equal value would still redraw everything that shows it.
    private func show<Value: Equatable>(_ value: Value, _ target: ReferenceWritableKeyPath<SettlementStore, Value>) {
        if self[keyPath: target] != value { self[keyPath: target] = value }
    }

    private static let allScope = [URLQueryItem(name: "scope", value: "all")]
}
