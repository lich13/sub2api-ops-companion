/// The lists of the events page, kept while another page is shown. Each tab shows what it had and
/// reads again from the top when it becomes active.
@MainActor
public final class EventFeeds {
    public let degradation = ErrorFeedStore(category: .degradation)
    public let other = ErrorFeedStore(category: .other)
    public let recoveries = RecoveryFeedStore()
    public let logs = DetectionLogStore()

    func bind(connectionKey: String) {
        degradation.bind(connectionKey: connectionKey)
        other.bind(connectionKey: connectionKey)
        recoveries.bind(connectionKey: connectionKey)
        logs.bind(connectionKey: connectionKey)
    }
}
