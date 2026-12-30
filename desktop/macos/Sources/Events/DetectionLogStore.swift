import Foundation

extension DetectionLog: Identifiable {
    public var id: String { job_id }
}

public typealias DetectionLogStore = CursorFeedStore<DetectionLog, String>

public extension CursorFeedStore where Item == DetectionLog, Cursor == String {
    /// Detection logs in server order; older pages append the jobs not shown yet.
    convenience init() {
        self.init(
            fetch: { before in
                let suffix = before.map { "&before=\($0.rfc3986QueryEncoded)" } ?? ""
                let res: DetectionLogPageReply = try await RustBridge.shared.api("GET", "/detection-logs?limit=50\(suffix)")
                return (res.items, res.next_cursor)
            },
            keepingOlderBy: { $0.job_id },
            merge: { shown, page in
                var seen = Set(shown.map(\.job_id))
                return shown + page.filter { seen.insert($0.job_id).inserted }
            }
        )
    }
}
