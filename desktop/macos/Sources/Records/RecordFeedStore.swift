import Foundation
import Observation

public struct RecordTableRow: Identifiable, Equatable, Sendable {
    public let record: UsageRecord
    public let route: [ModelRouteStep]
    private let modelHeight: CGFloat
    public var id: Int { record.id }

    init(_ record: UsageRecord) {
        self.record = record
        route = RecordFormatting.modelRoute(record)
        let lines = max(1, route.count) + (record.upstream_model_mismatch ? 1 : 0)
        modelHeight = CGFloat(lines) * 14 + 8
    }

    func height(model: Bool, latency: Bool) -> CGFloat {
        max(latency ? 42 : 38, model ? modelHeight : 0)
    }
}

@MainActor
@Observable
public final class RecordFeedStore {
    public private(set) var items: [RecordTableRow] = []
    /// The rows of the query asked for before this one, to look at only until this one has answered.
    public private(set) var previousItems: [RecordTableRow] = []
    public private(set) var cursor: String? = nil
    public private(set) var latestId: Int? = nil
    public private(set) var newCount: Int = 0
    public private(set) var observedAt: String = ""
    public private(set) var totalCost: String? = nil
    /// The first read of a query, or a refresh the user asked for. An automatic refresh shows nowhere,
    /// and a further page only in `loadingMore`, so that neither disables a control.
    public private(set) var loading: Bool = false
    public private(set) var loadingMore: Bool = false
    public private(set) var error: String = ""
    public private(set) var pageError: String = ""
    /// Changes when the list starts over from its top: for another query, or after a refresh the user
    /// asked for.
    public private(set) var listRevision: UInt64 = 0
    /// The row at the top of the pane, where the list goes on when the page is shown again.
    @ObservationIgnored var topRow: Int?

    public var holding = false
    /// More than the first page is loaded: new records and a new day only raise a prompt
    /// instead of replacing the list, as in `useRecordFeed.ts`.
    public var pagedPastHead: Bool { items.count > 50 }
    private var autoRefreshAllowed: Bool {
        !holding && !pagedPastHead && !loadingMore && !LinearMenuTracking.isTracking
    }
    private var activeConnectionKey: String = ""
    private var activeQuery: String = ""
    private var epoch: UInt64 = 0
    private var pageRevision: UInt64 = 0
    /// Heads are numbered as they are asked for, and one older than the one shown is dropped.
    private var headSeq: UInt64 = 0
    private var shownHead: UInt64 = 0
    /// The head `loading` stands for.
    private var awaitedHead: UInt64 = 0
    private var consumedCursors: Set<String> = []
    @ObservationIgnored nonisolated(unsafe) private var pollTask: Task<Void, Never>?

    deinit {
        pollTask?.cancel()
    }

    public init() {}

    public func bind(connectionKey: String = "", query: String, active: Bool) {
        if activeConnectionKey != connectionKey {
            reset()
        } else if activeQuery != query {
            let shown = items.isEmpty ? previousItems : items
            forgetQuery()
            previousItems = shown
        }
        activeConnectionKey = connectionKey
        activeQuery = query
        pollTask?.cancel()
        guard active else { return }
        let capturedEpoch = epoch
        let capturedConnectionKey = connectionKey
        let capturedQuery = query
        pollTask = Task { @MainActor [weak self] in
            guard let self else { return }
            var failures = 0
            while !Task.isCancelled
                && self.epoch == capturedEpoch
                && self.activeConnectionKey == capturedConnectionKey
                && self.activeQuery == capturedQuery
            {
                let ok: Bool
                if self.latestId == nil {
                    ok = await self.loadHead(
                        capturedEpoch: capturedEpoch,
                        connectionKey: capturedConnectionKey,
                        query: capturedQuery
                    )
                } else {
                    ok = await self.pollNewRecords(
                        capturedEpoch: capturedEpoch,
                        connectionKey: capturedConnectionKey,
                        query: capturedQuery
                    )
                }
                failures = ok ? 0 : (failures + 1)
                let delaySeconds = min(60, 10 * (1 << min(failures, 3)))
                try? await Task.sleep(for: .seconds(delaySeconds))
            }
        }
    }

    /// Stops checking for new records and drops the replies still on their way, as when the page is
    /// left. The records read so far stay for the next `bind`.
    public func stop() {
        epoch &+= 1
        pollTask?.cancel()
        pollTask = nil
        loading = false
        loadingMore = false
    }

    /// Forgets the records and what they were read for.
    func reset() {
        forgetQuery()
        activeConnectionKey = ""
        activeQuery = ""
        previousItems = []
        startOver()
    }

    private func startOver() {
        topRow = nil
        listRevision &+= 1
    }

    /// Drops the page on its way and what is known of the pages read before it.
    private func dropPages() {
        pageRevision &+= 1
        loadingMore = false
        consumedCursors.removeAll()
    }

    private func forgetQuery() {
        stop()
        dropPages()
        items = []
        cursor = nil
        latestId = nil
        newCount = 0
        observedAt = ""
        totalCost = nil
        error = ""
        pageError = ""
    }

    @discardableResult
    public func refresh() async -> Bool {
        guard !activeQuery.isEmpty else { return false }
        return await loadHead(
            capturedEpoch: epoch,
            connectionKey: activeConnectionKey,
            query: activeQuery
        )
    }

    public func loadMore(retry: Bool = false) async {
        guard let nextCursor = cursor, !loading, !loadingMore else { return }
        if !pageError.isEmpty && !retry { return }
        let capturedEpoch = epoch
        let capturedRev = pageRevision
        let capturedConnectionKey = activeConnectionKey
        let capturedQuery = activeQuery
        loadingMore = true
        pageError = ""
        defer {
            if epoch == capturedEpoch && pageRevision == capturedRev { loadingMore = false }
        }
        do {
            let encodedCursor = nextCursor.rfc3986QueryEncoded
            let page: RecordPageEnvelope = try await RustBridge.shared.api(
                "GET",
                "/usage-records?\(capturedQuery)&cursor=\(encodedCursor)"
            )
            guard epoch == capturedEpoch
                && pageRevision == capturedRev
                && activeConnectionKey == capturedConnectionKey
                && activeQuery == capturedQuery
            else { return }
            var seen = Set(items.map(\.id))
            var merged = items
            for row in page.items where seen.insert(row.id).inserted {
                merged.append(RecordTableRow(row))
            }
            let stalled = page.next_cursor != nil && (
                page.next_cursor == nextCursor
                || consumedCursors.contains(page.next_cursor!)
                || merged.count == items.count
            )
            if !stalled {
                consumedCursors.insert(nextCursor)
            }
            items = merged
            cursor = stalled ? nextCursor : page.next_cursor
            pageError = stalled ? "分页未返回后续记录，请重试" : ""
        } catch {
            if !Self.ignored(error)
                && epoch == capturedEpoch
                && pageRevision == capturedRev
                && activeConnectionKey == capturedConnectionKey
                && activeQuery == capturedQuery
            {
                pageError = error.localizedDescription
            }
        }
    }

    /// The host refuses requests while the app is in the background; the next check after it returns
    /// reads what was missed, and an error left here would stop that.
    private static func ignored(_ error: Error) -> Bool {
        (error as? RustBridgeError)?.ignored == true
    }

    private func loadHead(
        capturedEpoch: UInt64,
        connectionKey: String,
        query: String,
        automatic: Bool = false
    ) async -> Bool {
        headSeq &+= 1
        let seq = headSeq
        if !automatic {
            awaitedHead = seq
            loading = true
            dropPages()
        }
        defer {
            if !automatic && epoch == capturedEpoch && awaitedHead == seq { loading = false }
        }
        do {
            let page: RecordPageEnvelope = try await RustBridge.shared.api(
                "GET",
                "/usage-records?\(query)&include_summary=true"
            )
            guard !Task.isCancelled,
                  epoch == capturedEpoch && activeConnectionKey == connectionKey && activeQuery == query
            else { return false }
            if seq < shownHead || (automatic && !autoRefreshAllowed) { return true }
            shownHead = seq
            dropPages()
            if !automatic { startOver() }
            if !previousItems.isEmpty { previousItems = [] }
            // `@Observable` notifies for an equal value too, which would rebuild the whole table.
            let rows = page.items.map(RecordTableRow.init)
            if items != rows { items = rows }
            if cursor != page.next_cursor { cursor = page.next_cursor }
            latestId = page.latest_id
            observedAt = page.observed_at
            if totalCost != page.summary?.actual_cost { totalCost = page.summary?.actual_cost }
            if newCount != 0 { newCount = 0 }
            if !error.isEmpty { error = "" }
            if !pageError.isEmpty { pageError = "" }
            return true
        } catch {
            if !Self.ignored(error) && !Task.isCancelled && epoch == capturedEpoch && seq > shownHead
                && activeConnectionKey == connectionKey && activeQuery == query
            {
                self.error = error.localizedDescription
            }
            return false
        }
    }

    private func pollNewRecords(
        capturedEpoch: UInt64,
        connectionKey: String,
        query: String
    ) async -> Bool {
        guard let latest = latestId else { return false }
        let comparedHead = shownHead
        do {
            let check: UsageDeltaReply = try await RustBridge.shared.api(
                "GET",
                "/usage-records?\(query)&after_id=\(latest)"
            )
            guard !Task.isCancelled,
                  epoch == capturedEpoch && activeConnectionKey == connectionKey && activeQuery == query
            else { return false }
            // Counted against a head that has been replaced since.
            guard shownHead == comparedHead else { return true }
            if newCount != check.new_count { newCount = check.new_count }
            if !error.isEmpty { error = "" }
            if check.new_count > 0 && autoRefreshAllowed && !loading && pageError.isEmpty {
                return await loadHead(
                    capturedEpoch: capturedEpoch,
                    connectionKey: connectionKey,
                    query: query,
                    automatic: true
                )
            }
            return true
        } catch {
            if !Self.ignored(error) && !Task.isCancelled && epoch == capturedEpoch && shownHead == comparedHead
                && activeConnectionKey == connectionKey && activeQuery == query
            {
                self.error = error.localizedDescription
            }
            return false
        }
    }
}
