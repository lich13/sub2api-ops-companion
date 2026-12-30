import AppKit
import Foundation
import os
import SwiftUI
import Testing
@testable import Sub2OpsMacOS

/// The records and event tables in real windows, scrolled and clicked through AppKit.
extension Sub2OpsMacOSTestRoot {
@Suite("Record and event tables in a window", .serialized)
struct RecordsTableWindowTests {
    /// Every fifth row names its models on four lines and is taller than the others.
    private static func page(_ count: Int, top: Int = 100_000, cursor: String? = nil, cost: String = "1.00") -> String {
        let items = (0..<count).map { i in
            let route = i % 5 == 0 ? #","model_mapping_chain":"gpt-5→gpt-5-mini","upstream_response_model":"gpt-5-nano""# : ""
            return #"{"id":\#(top - i),"created_at":"2026-11-20T00:01:00Z","user_id":\#(i % 40 + 1),"user_name":"user-\#(i % 40)","requested_model":"gpt-5","actual_cost":"0.0123","duration_ms":9000\#(route)}"#
        }.joined(separator: ",")
        let next = cursor.map { "\"\($0)\"" } ?? "null"
        return #"{"items":[\#(items)],"next_cursor":\#(next),"latest_id":\#(top),"observed_at":"2026-11-20T00:01:00Z","summary":{"actual_cost":"\#(cost)"}}"#
    }

    @MainActor
    private func waitFor(_ condition: () -> Bool) async -> Bool {
        let deadline = ContinuousClock.now + .seconds(10)
        while !condition() && ContinuousClock.now < deadline {
            try? await Task.sleep(for: .milliseconds(10))
        }
        return condition()
    }

    @MainActor
    private func scrollViews(in window: NSWindow) -> [NSScrollView] {
        func collect(_ view: NSView) -> [NSScrollView] {
            ((view as? NSScrollView).map { [$0] } ?? []) + view.subviews.flatMap(collect)
        }
        return window.contentView.map(collect) ?? []
    }

    /// The scroll view that runs along one axis only.
    @MainActor
    private func scroller(in window: NSWindow, sideways: Bool) -> NSScrollView? {
        scrollViews(in: window).first {
            let visible = $0.contentView.bounds.size
            let content = $0.documentView?.frame.size ?? .zero
            return sideways ? content.width > visible.width + 1 : content.height > visible.height + 1
        }
    }

    /// Jumps close to `point` and moves the rest of the way in steps, as scrolling does: after a jump
    /// alone, macOS 15 can leave the row at the top out until the list moves again.
    @MainActor
    private func scroll(_ view: NSScrollView, to point: CGPoint) async {
        for left in stride(from: CGFloat(600), through: 0, by: -200) {
            view.contentView.scroll(to: CGPoint(x: max(0, point.x - left), y: max(0, point.y - left)))
            view.reflectScrolledClipView(view.contentView)
            try? await Task.sleep(for: .milliseconds(20))
        }
        try? await Task.sleep(for: .milliseconds(100))
    }

    @MainActor
    private func viewCount(_ window: NSWindow) -> Int {
        func count(_ view: NSView) -> Int { 1 + view.subviews.reduce(0) { $0 + count($1) } }
        return window.contentView.map(count) ?? 0
    }

    @MainActor
    private func pixels(_ window: NSWindow, _ area: NSRect) throws -> Data {
        let view = try #require(window.contentView)
        view.layoutSubtreeIfNeeded()
        let rep = try #require(view.bitmapImageRepForCachingDisplay(in: area))
        view.cacheDisplay(in: area, to: rep)
        return Data(bytes: try #require(rep.bitmapData), count: rep.bytesPerRow * rep.pixelsHigh)
    }

    @MainActor
    private func store(records body: String) async -> AppStore {
        RustBridge.shared.setMockHandler { _, payload in
            payload.contains("after_id=") ? #"{"new_count":0,"latest_id":100000}"# : body
        }
        let store = AppStore()
        store.records.feed.bind(connectionKey: "k", query: "limit=50", active: true)
        #expect(await waitFor { !store.records.feed.items.isEmpty })
        store.records.feed.stop()
        return store
    }

    @MainActor
    private func table(_ store: AppStore, _ size: CGSize) -> NSWindow {
        SyntheticClick.host(
            RecordsTableView(
                store: store, columns: RecordColumnSpec.normalize(nil), onScrolled: { _ in }, onFooterNear: { _ in }
            ),
            size: size
        )
    }

    /// The record opened by a click at `point`, which is closed again.
    @MainActor
    private func opened(_ window: NSWindow, _ store: AppStore, at point: CGPoint) -> Int? {
        SyntheticClick.click(window, at: point)
        defer { store.closeRecordDetail() }
        return store.selectedRecordId
    }

    /// Whether the list is back at `row`. macOS 15 corrects the estimated heights of the rows above
    /// after the list went there, which can leave a sliver of the row before in sight.
    private static func near(_ row: Int, _ shown: Int?) -> Bool {
        shown.map { abs($0 - row) <= 1 } ?? false
    }

    @MainActor
    private static func onlineStore() -> AppStore {
        let store = AppStore()
        store.applyViewState(ViewState(
            connection_revision: 1, snapshot_revision: 1, connected: true, online: true,
            snapshot: Snapshot(observed_at: "", accounts: []),
            preferences: Preferences(base_url: "https://a.example.invalid")
        ))
        return store
    }

    @Test("A thousand records build only the rows in sight, whether or not the table scrolls sideways")
    @MainActor
    func recordsBuildOnlyVisibleRows() async throws {
        let short = await store(records: Self.page(60))
        let store = await store(records: Self.page(1000))
        defer { short.stop(); store.stop(); RustBridge.shared.setMockHandler(nil) }
        for width in [CGFloat(720), 1240] {
            let shortWindow = table(short, CGSize(width: width, height: 600))
            // How many views a row takes differs between systems; that a long list takes no more does not.
            let limit = viewCount(shortWindow) * 3 / 2
            SyntheticClick.teardown(shortWindow)
            let window = table(store, CGSize(width: width, height: 600))
            defer { SyntheticClick.teardown(window) }
            #expect((scroller(in: window, sideways: true) != nil) == (width == 720))
            let rows = try #require(scroller(in: window, sideways: false))
            #expect((rows.documentView?.frame.height ?? 0) > 30_000)
            #expect(rows.contentView.bounds.height < 600)
            #expect(viewCount(window) <= limit)
            await scroll(rows, to: CGPoint(x: 0, y: 25_000))
            #expect(viewCount(window) <= limit)
        }
    }

    @Test("Scrolled to its right end the table keeps the user column at the left, on top and clickable")
    @MainActor
    func userColumnStaysWhileScrollingSideways() async throws {
        let store = await store(records: Self.page(60))
        defer { store.stop(); RustBridge.shared.setMockHandler(nil) }
        let window = table(store, CGSize(width: 420, height: 600))
        defer { SyntheticClick.teardown(window) }
        let users = NSRect(x: 0, y: 40, width: RecordColumnSpec.userColumnWidth, height: 540)
        let data = NSRect(x: 90, y: 40, width: 280, height: 540)
        let (usersBefore, dataBefore) = (try pixels(window, users), try pixels(window, data))

        let sideways = try #require(scroller(in: window, sideways: true))
        let end = (sideways.documentView?.frame.width ?? 0) - sideways.contentView.bounds.width
        #expect(end > 600)
        await scroll(sideways, to: CGPoint(x: end, y: 0))
        #expect(try pixels(window, users) == usersBefore)
        #expect(try pixels(window, data) != dataBefore)

        // The cost button of the first row now lies under its user cell, which has to get the click.
        let windows = NSApp.windows.filter(\.isVisible).count
        #expect(opened(window, store, at: CGPoint(x: 45, y: 33 + 30)) == 100_000)
        #expect(NSApp.windows.filter(\.isVisible).count == windows)
        #expect(opened(window, store, at: CGPoint(x: 370, y: 33 + 64.5 + 20)) == 99_999)

        // The scroller of the rows stays in sight, and the sideways position survives scrolling down.
        let rows = try #require(scroller(in: window, sideways: false))
        let knob = try #require(rows.verticalScroller)
        #expect(knob.convert(knob.bounds, to: nil).maxX <= 420.5)
        await scroll(rows, to: CGPoint(x: 0, y: 900))
        #expect(abs(sideways.contentView.bounds.minX - end) < 1)
    }

    @Test("A list of rows of different heights comes back at the row it was left at, however deep")
    @MainActor
    func recordListReturnsToItsRow() async throws {
        let store = await store(records: Self.page(1000))
        defer { store.stop(); RustBridge.shared.setMockHandler(nil) }
        let feed = store.records.feed
        var window = table(store, CGSize(width: 720, height: 600))
        let top = CGPoint(x: 300, y: 33 + 8)
        await scroll(try #require(scroller(in: window, sideways: false)), to: CGPoint(x: 0, y: 27_345))
        #expect(await waitFor { feed.topRow.map { $0 < 99_500 } == true && opened(window, store, at: top) == feed.topRow })
        let left = try #require(feed.topRow)
        // Twice, as a position reached by jumping is only estimated; the second time without sideways scrolling.
        for width in [CGFloat(720), 1240] {
            SyntheticClick.teardown(window)
            window = table(store, CGSize(width: width, height: 600))
            #expect(await waitFor { Self.near(left, opened(window, store, at: top)) && Self.near(left, feed.topRow) })
        }
        SyntheticClick.teardown(window)

        // A refresh the user asks for starts over from the top.
        #expect(await feed.refresh())
        #expect(feed.topRow == nil)
        window = table(store, CGSize(width: 720, height: 600))
        #expect(opened(window, store, at: top) == 100_000)
        SyntheticClick.teardown(window)
    }

    @Test("Resizing the window past the width of the table keeps the row at the top and the rows in line")
    @MainActor
    func tableFollowsTheWindow() async throws {
        let store = await store(records: Self.page(300))
        defer { store.stop(); RustBridge.shared.setMockHandler(nil) }
        SnapshotRenderUtility.ensureAppKit()
        let window = NSWindow(
            contentRect: CGRect(x: 0, y: 0, width: 1240, height: 600), styleMask: [.borderless], backing: .buffered, defer: false
        )
        window.isReleasedWhenClosed = false
        defer { SnapshotRenderUtility.teardownWindow(window) }
        let hosting = NSHostingView(rootView: RecordsTableView(
            store: store, columns: RecordColumnSpec.normalize(nil), onScrolled: { _ in }, onFooterNear: { _ in }
        ))
        hosting.sizingOptions = []
        window.contentView = hosting
        window.setFrameOrigin(CGPoint(x: -20000, y: -20000))
        window.orderFrontRegardless()
        #expect(await waitFor { scroller(in: window, sideways: false) != nil })
        await scroll(try #require(scroller(in: window, sideways: false)), to: CGPoint(x: 0, y: 5_000))
        let click = CGPoint(x: 45, y: 33 + 20)
        #expect(await waitFor {
            store.records.feed.topRow.map { $0 < 99_950 } == true && opened(window, store, at: click) == store.records.feed.topRow
        })
        let top = try #require(store.records.feed.topRow)
        for width in [CGFloat(720), 800, 1240] {
            window.setContentSize(CGSize(width: width, height: 600))
            try? await Task.sleep(for: .milliseconds(200))
            #expect(await waitFor { (scroller(in: window, sideways: true) != nil) == (width < 1240) })
            #expect(await waitFor {
                Self.near(top, opened(window, store, at: click)) && Self.near(top, store.records.feed.topRow)
            })
        }

        // A few rows, which need no scroller, begin at the same place as many.
        let first = NSRect(x: 0, y: 34, width: 700, height: 60)
        var shown: [Data] = []
        for count in [3, 60] {
            let store = await self.store(records: Self.page(count))
            defer { store.stop() }
            let window = table(store, CGSize(width: 1240, height: 600))
            defer { SyntheticClick.teardown(window) }
            shown.append(try pixels(window, first))
        }
        #expect(shown[0] == shown[1])
    }

    @Test("After a filter change the old rows only stay to look at, with nothing else of the old query")
    @MainActor
    func filterChangeKeepsOldRowsOutOfReach() async throws {
        let replies = OSAllocatedUnfairLock(initialState: [CheckedContinuation<String, any Error>]())
        RustBridge.shared.setMockHandler { _, payload in
            if payload.contains("platform=openai") {
                return try await withCheckedThrowingContinuation { reply in replies.withLock { $0.append(reply) } }
            }
            return Self.page(50, cursor: "more")
        }
        let store = Self.onlineStore()
        defer { store.stop(); RustBridge.shared.setMockHandler(nil) }
        let feed = store.records.feed
        let window = SyntheticClick.host(RecordsPageView(store: store), size: CGSize(width: 1240, height: 700))
        defer { SyntheticClick.teardown(window) }
        #expect(await waitFor { feed.items.count == 50 && feed.totalCost == "1.00" })
        let row = CGPoint(x: 300, y: 400)
        try? await Task.sleep(for: .milliseconds(100))
        #expect(opened(window, store, at: row) != nil)

        store.records.platform = "openai"
        #expect(await waitFor { replies.withLock { $0.count == 1 } })
        #expect(feed.items.isEmpty && feed.previousItems.count == 50 && feed.loading)
        #expect(feed.totalCost == nil && feed.latestId == nil && feed.cursor == nil)
        #expect(feed.newCount == 0 && feed.observedAt.isEmpty && !feed.pagedPastHead)
        await feed.loadMore()
        try? await Task.sleep(for: .milliseconds(100))
        #expect(opened(window, store, at: row) == nil)

        // It fails: the rows stay, and the notice says whose they are.
        replies.withLock { $0.removeFirst() }.resume(throwing: RustBridgeError("网络中断"))
        #expect(await waitFor { !feed.error.isEmpty && !feed.loading })
        #expect(feed.previousItems.count == 50 && feed.totalCost == nil)
        #expect(opened(window, store, at: row) == nil)

        let revision = feed.listRevision
        let retry = Task { await feed.refresh() }
        #expect(await waitFor { replies.withLock { $0.count == 1 } })
        replies.withLock { $0.removeFirst() }.resume(returning: Self.page(50, top: 500, cost: "2.00"))
        #expect(await retry.value)
        #expect(feed.previousItems.isEmpty && feed.items.first?.id == 500 && feed.totalCost == "2.00")
        #expect(feed.error.isEmpty && feed.listRevision != revision)
        try? await Task.sleep(for: .milliseconds(100))
        #expect(opened(window, store, at: row).map { $0 <= 500 } == true)
    }

    @Test("A tall window does not read a second page until its list is scrolled down")
    @MainActor
    func tallWindowKeepsRefreshingItsHead() async throws {
        let pages = OSAllocatedUnfairLock(initialState: 0)
        RustBridge.shared.setMockHandler { _, payload in
            if payload.contains("after_id=") { return #"{"new_count":0,"latest_id":100000}"# }
            if payload.contains("cursor=more") {
                pages.withLock { $0 += 1 }
                return Self.page(50, top: 90_000)
            }
            return Self.page(50, cursor: "more")
        }
        let store = Self.onlineStore()
        defer { store.stop(); RustBridge.shared.setMockHandler(nil) }
        let feed = store.records.feed
        let window = SyntheticClick.host(RecordsPageView(store: store), size: CGSize(width: 1240, height: 1500))
        defer { SyntheticClick.teardown(window) }
        #expect(await waitFor { feed.items.count == 50 })
        try? await Task.sleep(for: .milliseconds(300))
        #expect(pages.withLock { $0 } == 0 && !feed.pagedPastHead && feed.cursor == "more")

        await scroll(try #require(scroller(in: window, sideways: false)), to: CGPoint(x: 0, y: 200))
        #expect(await waitFor { feed.items.count == 100 })
        #expect(pages.withLock { $0 } == 1)
    }

    @Test("Long event tables build only the rows in sight, and older ones can still be asked for")
    @MainActor
    func eventTablesBuildOnlyVisibleRows() async throws {
        let older = OSAllocatedUnfairLock(initialState: [String]())
        RustBridge.shared.setMockHandler { _, payload in
            if payload.contains("before") { older.withLock { $0.append(payload) } }
            if payload.contains("/recoveries") {
                let rows = (0..<600).map { #"{"id":\#(1000 - $0),"account_id":1,"account_name":"Main"}"# }.joined(separator: ",")
                return #"{"items":[\#(rows)],"next_cursor":401}"#
            }
            let rows = (0..<600).map { i in
                #"{"job_id":"job-\#(i)","account_id":1,"account_name":"Main","model_id":"gpt-5","created_at":"2026-11-20T00:01:00Z","status":"completed","triggers":["scheduled"],"error":"","details_available":true,"summary":{"outcome":"normal","prediction":"gpt-5","first_prediction":"","analysis_available":true}}"#
            }.joined(separator: ",")
            return payload.contains("/detection-logs") ? #"{"items":[\#(rows)],"next_cursor":"job-599"}"# : "null"
        }
        let store = AppStore()
        defer { store.stop(); RustBridge.shared.setMockHandler(nil) }
        store.applyViewState(ViewState(
            connection_revision: 1, snapshot_revision: 1, connected: true, online: true,
            snapshot: Snapshot(observed_at: "", accounts: [Account(id: 1, name: "Main")]),
            preferences: Preferences(base_url: "https://a.example.invalid")
        ))
        for (tab, width) in [(EventsPageView.Tab.recoveries, CGFloat(720)), (.recoveries, 1240), (.logs, 720), (.logs, 1240)] {
            let window = SyntheticClick.host(EventsPageView(store: store, initialTab: tab), size: CGSize(width: width, height: 600))
            defer { SyntheticClick.teardown(window) }
            let feeds = store.eventFeeds
            #expect(await waitFor {
                tab == .logs ? feeds.logs.items.count == 600 && !feeds.logs.loading : feeds.recoveries.items.count == 600 && !feeds.recoveries.loading
            })
            try? await Task.sleep(for: .milliseconds(150))
            #expect((scroller(in: window, sideways: true) != nil) == (width == 720))
            let rows = try #require(scroller(in: window, sideways: false))
            #expect((rows.documentView?.frame.height ?? 0) > 15_000 && rows.contentView.bounds.height < 600)
            #expect(viewCount(window) < 250)
            // 加载更早记录, under the table.
            older.withLock { $0 = [] }
            SyntheticClick.click(window, at: CGPoint(x: 60, y: 600 - 16 - 15))
            #expect(await waitFor { older.withLock { $0.count == 1 } })
        }
    }

    @Test("A record whose details cannot be read keeps showing what the list knew")
    @MainActor
    func failedDetailKeepsTheRow() throws {
        let row = try JSONDecoder().decode(UsageRecord.self, from: Data(#"{"id":7,"requested_model":"gpt-5"}"#.utf8))
        func contentHeight(_ row: UsageRecord?, error: String) throws -> CGFloat {
            let window = SyntheticClick.host(
                RecordDetailDrawerView(row: row, loading: false, error: error, onClose: {}),
                size: CGSize(width: 700, height: 400)
            )
            defer { SyntheticClick.teardown(window) }
            return try #require(scrollViews(in: window).first?.documentView).frame.height
        }
        let details = try contentHeight(row, error: "")
        #expect(try contentHeight(nil, error: "网络中断") < details / 2)
        #expect(try contentHeight(row, error: "网络中断") > details)
    }
}
}
