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

    private var tickets: [Resource: UInt64] = [:]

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
    public func mutate<T: Decodable & Sendable>(
        _ method: SettlementAPI.Method,
        _ path: String,
        body: JSONValue = .null,
        refreshing resources: Set<Resource>
    ) async throws -> T {
        do {
            let reply: T = try await api.send(method, path, body: body)
            await refresh(resources)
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
        refreshing resources: Set<Resource>
    ) async throws {
        let _: JSONValue = try await mutate(method, path, body: body, refreshing: resources)
    }

    public nonisolated static func isConflict(_ error: Error) -> Bool {
        (error as? RustBridgeError)?.failure.status == 409
    }

    public func userName(_ id: Int) -> String {
        catalog?.users.first { $0.id == id }?.name ?? "用户 #\(id)"
    }

    // MARK: - Reads

    private func read(_ resource: Resource) async {
        let ticket = (tickets[resource] ?? 0) &+ 1
        tickets[resource] = ticket
        loading.insert(resource)
        do {
            let apply = try await fetch(resource)
            // A newer read of the same resource owns the result and the loading flag.
            guard tickets[resource] == ticket else { return }
            apply()
            loaded.insert(resource)
            errors[resource] = nil
        } catch {
            guard tickets[resource] == ticket else { return }
            if (error as? RustBridgeError)?.ignored != true {
                errors[resource] = error.localizedDescription
            }
        }
        loading.remove(resource)
    }

    private func fetch(_ resource: Resource) async throws -> @MainActor () -> Void {
        switch resource {
        case .overview:
            if loaded.contains(.overview) {
                let value: SettlementOverview = try await api.get(SettlementPath.overview)
                return { self.overview = value }
            }
            let value: SettlementBootstrap = try await api.get(SettlementPath.bootstrap)
            return {
                self.overview = value.overview
                self.vendors = value.vendors.vendors
                self.accountState = value.account_state
                self.loaded.formUnion([.vendors, .accountState])
            }
        case .vendors:
            let value: SettlementVendorList = try await api.get(
                SettlementPath.vendors,
                query: [URLQueryItem(name: "view", value: "summary")]
            )
            return { self.vendors = value.vendors }
        case .accountState:
            let value: SettlementAccountState = try await api.get(SettlementPath.accountsState)
            return { self.accountState = value }
        case .catalog:
            let value: SettlementCatalog = try await api.get(SettlementPath.catalog)
            return { self.catalog = value }
        case .history:
            let value: SettlementHistory = try await api.get(SettlementPath.history)
            return { self.history = value }
        case .orders:
            let value: SettlementOrderList = try await api.get(SettlementPath.orders, query: Self.allScope)
            return { self.orders = value.orders }
        case .netting:
            async let balances: SettlementNetBalanceList = api.get(SettlementPath.nettingBalances, query: Self.allScope)
            async let payments: SettlementNetPaymentList = api.get(SettlementPath.nettingPayments, query: Self.allScope)
            let (balanceList, paymentList) = try await (balances, payments)
            return {
                self.netBalances = balanceList.balances
                self.netPayments = paymentList.payments
            }
        case .expenses:
            let value: SettlementExpenseList = try await api.get(SettlementPath.expenses)
            return { self.expenses = value.expenses }
        case .deletions:
            let value: SettlementDeletionJobList = try await api.get(SettlementPath.accountDeletions)
            return { self.deletions = value.items }
        case .status:
            let value: SettlementOperationStatus = try await api.get(SettlementPath.operationsStatus)
            return { self.status = value }
        }
    }

    private static let allScope = [URLQueryItem(name: "scope", value: "all")]
}
