import Foundation

public enum ErrorCategoryKey: String, CaseIterable, Sendable {
    case degradation
    case other
}

public typealias ErrorFeedStore = CursorFeedStore<OpsError, Int>

public extension CursorFeedStore where Item == OpsError, Cursor == Int {
    /// Errors of one category, newest first; a later page replaces rows it repeats.
    convenience init(category: ErrorCategoryKey) {
        self.init(
            fetch: { before in
                let suffix = before.map { "&before_id=\($0)" } ?? ""
                let res: CursorPage<OpsError, Int> = try await RustBridge.shared.api(
                    "GET",
                    "/errors?category=\(category.rawValue)\(suffix)"
                )
                return (res.items, res.next_cursor)
            },
            merge: { shown, page in
                var byId: [Int: OpsError] = [:]
                for item in shown + page {
                    guard let itemId = item.id else { continue }
                    byId[itemId] = item
                }
                return byId.values.sorted { $0.recordId > $1.recordId }
            }
        )
    }
}
