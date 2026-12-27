import CryptoKit
import Foundation

/// Settlement routes, relative to `SettlementAPI.pathPrefix`. They mirror the settlement
/// service route table one to one, except the three CSV exports, which the desktop API
/// serves under dot-less names as `SettlementFile`.
public enum SettlementPath {
    public static let bootstrap = "/bootstrap"
    public static let overview = "/overview"
    public static let catalog = "/catalog"
    public static let history = "/history"
    public static let operationsStatus = "/operations/status"
    public static let audit = "/audit"
    public static let auditExport = "/audit-export"

    public static let accountsState = "/accounts/state"
    public static func accountFree(_ accountId: Int) -> String { "/accounts/\(accountId)/free" }
    public static func accountUpgradePaid(_ accountId: Int) -> String { "/accounts/\(accountId)/upgrade-paid" }
    public static let accountDeletions = "/account-deletions"
    public static func accountDeletionRetry(_ jobId: Int) -> String { "/account-deletions/\(jobId)/retry" }
    public static func accountDeletionCancel(_ jobId: Int) -> String { "/account-deletions/\(jobId)/cancel" }

    public static let cycles = "/cycles"
    public static func cycle(_ cycleId: Int) -> String { "/cycles/\(cycleId)" }
    public static func cycleStartCandidate(_ cycleId: Int) -> String { "/cycles/\(cycleId)/start-candidate" }
    public static func cycleStartConfirm(_ cycleId: Int) -> String { "/cycles/\(cycleId)/start-confirm" }
    public static func cycleBillPreviews(_ cycleId: Int) -> String { "/cycles/\(cycleId)/bill-previews" }
    public static func cycleBillConfirm(_ cycleId: Int) -> String { "/cycles/\(cycleId)/bill-confirm" }
    public static func cycleUnmatchedExport(_ cycleId: Int, preview: String) -> String {
        "/cycles/\(cycleId)/bill-previews/\(preview.rfc3986QueryEncoded)/unmatched-export"
    }

    public static let previews = "/previews"
    public static let settlements = "/settlements"
    public static func settlementVoid(_ settlementId: Int) -> String { "/settlements/\(settlementId)/void" }

    public static let vendors = "/vendors"
    public static func vendorMembers(_ vendorId: Int) -> String { "/vendors/\(vendorId)/members" }
    public static func vendorRenew(_ vendorId: Int) -> String { "/vendors/\(vendorId)/renew" }
    public static func vendorArchive(_ vendorId: Int) -> String { "/vendors/\(vendorId)/archive" }
    public static func vendorPeriod(_ periodId: Int) -> String { "/vendor-periods/\(periodId)" }
    public static func vendorPeriodStartConfirm(_ periodId: Int) -> String { "/vendor-periods/\(periodId)/start-confirm" }
    public static func vendorPeriodBillPreviews(_ periodId: Int) -> String { "/vendor-periods/\(periodId)/bill-previews" }
    public static func vendorPeriodBillConfirm(_ periodId: Int) -> String { "/vendor-periods/\(periodId)/bill-confirm" }
    public static func vendorPeriodVoid(_ periodId: Int) -> String { "/vendor-periods/\(periodId)/void" }
    public static func vendorPeriodUnmatchedExport(_ periodId: Int, preview: String) -> String {
        "/vendor-periods/\(periodId)/bill-previews/\(preview.rfc3986QueryEncoded)/unmatched-export"
    }

    public static let expenses = "/expenses"
    public static func expense(_ expenseId: Int) -> String { "/expenses/\(expenseId)" }

    public static let orders = "/orders"
    public static func order(_ orderId: Int) -> String { "/orders/\(orderId)" }
    public static func orderActions(_ orderId: Int) -> String { "/orders/\(orderId)/actions" }

    public static let nettingBalances = "/netting/balances"
    public static func nettingBalance(_ userA: Int, _ userB: Int) -> String { "/netting/balances/\(userA)/\(userB)" }
    public static let nettingPayments = "/netting/payments"
    public static func nettingPayment(_ paymentId: Int) -> String { "/netting/payments/\(paymentId)" }
}

/// Talks to the settlement center through the desktop API of the connected server.
///
/// Every write carries an idempotency key. The key of a request is kept until the server
/// has answered it, so repeating the same request after a network failure or a 5xx reply
/// reuses the key and cannot apply the change twice.
///
/// One instance serves one connection: `SettlementStore` owns it and the page that owns the
/// store is rebuilt when the connection changes, which also forgets the pending keys.
@MainActor
public final class SettlementAPI {
    public enum Method: String, Sendable {
        case post = "POST"
        case put = "PUT"
        case patch = "PATCH"
    }

    public nonisolated static let pathPrefix = "/settlement"
    /// Upload limit of a bill CSV, sent as a JSON string field.
    public nonisolated static let maxCSVBytes = 10 * 1024 * 1024

    /// By signature. Bill uploads run to megabytes, so only a hash of the request is kept.
    private var pendingKeys: [SHA256.Digest: String] = [:]

    public init() {}

    public func get<T: Decodable & Sendable>(_ path: String, query: [URLQueryItem] = []) async throws -> T {
        try await RustBridge.shared.api("GET", Self.requestPath(path, query: query))
    }

    /// Reads one of the CSV exports (`auditExport`, `cycleUnmatchedExport`, `vendorPeriodUnmatchedExport`).
    public func file(_ path: String, query: [URLQueryItem] = []) async throws -> SettlementFile {
        try await get(path, query: query)
    }

    public func send<T: Decodable & Sendable>(
        _ method: Method,
        _ path: String,
        body: JSONValue = .null
    ) async throws -> T {
        let requestPath = Self.requestPath(path)
        let signature = await Self.signature(method: method.rawValue, path: requestPath, body: body)
        let key = pendingKeys[signature] ?? UUID().uuidString.lowercased()
        pendingKeys[signature] = key
        do {
            let reply: T = try await RustBridge.shared.api(
                method.rawValue,
                requestPath,
                body: body,
                idempotencyKey: key
            )
            pendingKeys[signature] = nil
            return reply
        } catch {
            if !Self.keepsIdempotencyKey(after: error) {
                pendingKeys[signature] = nil
            }
            throw error
        }
    }

    // MARK: - Pure helpers

    /// `/settlement` + route + `?query`.
    public nonisolated static func requestPath(_ path: String, query: [URLQueryItem] = []) -> String {
        let encoded = RecordQuery.encode(query)
        return pathPrefix + path + (encoded.isEmpty ? "" : "?" + encoded)
    }

    /// Identifies a write: the same method, path and body share one idempotency key.
    /// Async so that a large body is encoded and hashed off the main thread.
    public nonisolated static func signature(method: String, path: String, body: JSONValue) async -> SHA256.Digest {
        let encoder = JSONEncoder()
        encoder.outputFormatting = [.sortedKeys, .withoutEscapingSlashes]
        var hasher = SHA256()
        hasher.update(data: Data("\(method)\n\(path)\n".utf8))
        hasher.update(data: (try? encoder.encode(body)) ?? Data())
        return hasher.finalize()
    }

    /// True while the outcome of a write is unknown: the request may not have reached the server
    /// (no HTTP status), the server failed (5xx), or the reply to a write that succeeded was lost
    /// or unreadable. 429 counts too: the limit is checked before an earlier attempt can be
    /// replayed. Any other refusal settles the request and releases its key.
    public nonisolated static func keepsIdempotencyKey(after error: Error) -> Bool {
        guard let status = (error as? RustBridgeError)?.failure.status else { return true }
        return status < 400 || status == 429 || status >= 500
    }

    /// Turns a picked bill file into the `csv` field of a bill preview request.
    /// Decoding is lossy like the web client's `File.text()`; the server reports unreadable rows.
    public nonisolated static func csvField(_ data: Data) throws -> String {
        guard data.count <= maxCSVBytes else {
            throw RustBridgeError("CSV 不能超过 10 MB")
        }
        return String(decoding: data, as: UTF8.self)
    }
}
