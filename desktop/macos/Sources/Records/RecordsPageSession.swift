import Foundation
import Observation

/// What the records page keeps while another page is shown: its filters, the records read so far and
/// how far down they were scrolled. The page itself is rebuilt each time it is entered.
@MainActor
@Observable
public final class RecordsPageSession {
    public let feed = RecordFeedStore()
    public var range: RecordDateRange = BeijingDateLogic.presetRange(.today)
    public var platform: String = ""
    public var account: RecordOption?
    public var user: RecordOption?
    public var apiKey: RecordOption?
    public var modelInput: String = ""
    public var appliedModel: String = ""
    public var mismatchOnly: Bool = false
    @ObservationIgnored public var listOffset: CGFloat = 0

    public init() {}

    /// Accounts, users and keys belong to one instance; the date, platform and model carry over.
    func connectionChanged() {
        account = nil
        user = nil
        apiKey = nil
        listOffset = 0
        feed.reset()
    }

    var queryString: String {
        var items: [URLQueryItem] = [
            URLQueryItem(name: "limit", value: "50"),
            URLQueryItem(name: "start_date", value: range.start),
            URLQueryItem(name: "end_date", value: range.end),
        ]
        if !platform.isEmpty { items.append(URLQueryItem(name: "platform", value: platform)) }
        if let account { items.append(URLQueryItem(name: "account_id", value: String(account.id))) }
        if let user { items.append(URLQueryItem(name: "user_id", value: String(user.id))) }
        if let apiKey { items.append(URLQueryItem(name: "api_key_id", value: String(apiKey.id))) }
        if !appliedModel.isEmpty { items.append(URLQueryItem(name: "model", value: appliedModel)) }
        if mismatchOnly { items.append(URLQueryItem(name: "mismatch_only", value: "true")) }
        return RecordQuery.encode(items)
    }
}
