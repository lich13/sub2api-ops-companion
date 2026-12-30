import AppKit
import os
import Foundation
import SwiftUI
import Testing
@testable import Sub2OpsMacOS

extension Sub2OpsMacOSTestRoot {
@Suite("Records & Events Logic", .serialized)
struct RecordsAndEventsTests {
    @Test("RecordFormatting handles scientific notation decimals, output TPS, and Beijing date presets")
    func recordFormattingAndBeijingDatePresets() {
        #expect(RecordFormatting.money("1.25e-5", digits: 8) == "$0.00001250")
        #expect(RecordFormatting.money("0.1234567", digits: 6) == "$0.123457")
        #expect(RecordFormatting.decimal(nil, digits: 2) == "—")
        #expect(RecordFormatting.cacheTokenCount(46_900_000) == "46.9M")
        #expect(RecordFormatting.cacheTokenCount(999) == "999")
        #expect(RecordFormatting.cacheTokenCount(999_950) == "1.0M")
        #expect(RecordFormatting.cacheTokenCount(1_500_000_000) == "1.5B")
        #expect(RecordFormatting.tokenCount(nil) == "—")
        #expect(RecordFormatting.tokenCount(-1) == "—")
        #expect(RecordFormatting.tokenCount(0) == "0")
        #expect(RecordFormatting.tokenCount(999) == "999")
        #expect(RecordFormatting.tokenCount(1_000) == "1,000")
        #expect(RecordFormatting.tokenCount(1_005) == "1,005")
        #expect(RecordFormatting.tokenCount(1_025) == "1,025")
        #expect(RecordFormatting.tokenCount(1_234_567) == "1,234,567")

        // 2026-10-01 01:00:00 Beijing = 2026-09-30 17:00:00 UTC
        let ref = BeijingTime.parseISO("2026-09-30T17:00:00Z")!
        let today = BeijingDateLogic.presetRange(.today, now: ref)
        #expect(today.start == "2026-10-01" && today.end == "2026-10-01")
        let lastMonth = BeijingDateLogic.presetRange(.lastMonth, now: ref)
        #expect(lastMonth.start == "2026-09-01" && lastMonth.end == "2026-09-30")
        #expect(!BeijingDateLogic.isValidRange(start: "2026-02-30", end: "2026-03-01"))

        let midnight = BeijingTime.parseISO("2026-10-01T16:00:00Z")!
        var range = today
        let deferred = range.refreshPreset(at: midnight, holding: true)
        #expect(deferred)
        #expect(range == today)
        let applied = range.refreshPreset(at: midnight, holding: false)
        #expect(!applied)
        #expect(range.start == "2026-10-02")
        var custom = RecordDateRange(preset: nil, start: today.start, end: today.end)
        let customPending = custom.refreshPreset(at: midnight, holding: false)
        #expect(!customPending)
        #expect(custom.start == today.start && custom.end == today.end)

        let defaultCols = RecordColumnSpec.normalize(nil)
        #expect(defaultCols.count == 10)
        // Default 1310pt window minus the sidebar, margins and always-visible scroller.
        #expect(RecordColumnSpec.userColumnWidth + 1 + RecordColumnSpec.dataWidth(columns: defaultCols) <= 1124)
    }

    @Test("Records pagination loads the next page one viewport before the footer, once the list is scrolled")
    func recordsPaginationLookahead() {
        #expect(RecordPagination.footerNear(footerMinY: 1200, viewportHeight: 600))
        #expect(!RecordPagination.footerNear(footerMinY: 1200.5, viewportHeight: 600))
        #expect(RecordPagination.footerNear(footerMinY: 120, viewportHeight: 600))

        #expect(RecordPagination.autoLoads(footerNear: true, scrolled: true, active: true, detailOpen: false))
        #expect(!RecordPagination.autoLoads(footerNear: false, scrolled: true, active: true, detailOpen: false))
        #expect(!RecordPagination.autoLoads(footerNear: true, scrolled: false, active: true, detailOpen: false))
        #expect(!RecordPagination.autoLoads(footerNear: true, scrolled: true, active: false, detailOpen: false))
        #expect(!RecordPagination.autoLoads(footerNear: true, scrolled: true, active: true, detailOpen: true))
    }

    @MainActor
    private func waitFor(_ condition: () -> Bool) async -> Bool {
        let deadline = ContinuousClock.now + .seconds(3)
        while !condition() && ContinuousClock.now < deadline {
            try? await Task.sleep(for: .milliseconds(10))
        }
        return condition()
    }

    @Test("Changing the search discards an already-dispatched option page")
    @MainActor
    func searchWhilePaging() async throws {
        for kind in [RecordOptionPickerView.Kind.users, .api_keys] {
            let latePage = OSAllocatedUnfairLock<CheckedContinuation<String, Never>?>(initialState: nil)
            let directory = RecordOptionDirectory()
            RustBridge.shared.setMockHandler { _, payload in
                if payload.contains("cursor=more") {
                    return await withCheckedContinuation { reply in latePage.withLock { $0 = reply } }
                }
                if payload.contains("q=recent"), kind == .users || payload.contains("user_id=23") {
                    return #"{"items":[{"id":7,"email":"recent@example.invalid","deleted":false}],"next_cursor":null}"#
                }
                return #"{"items":[{"id":1,"deleted":false}],"next_cursor":"more"}"#
            }
            defer { directory.stop(); RustBridge.shared.setMockHandler(nil) }
            directory.search(kind: kind, query: "", userId: 4)
            #expect(await waitFor { directory.cursor == "more" })
            directory.loadMoreOrRetry()
            #expect(await waitFor { latePage.withLock { $0 != nil } })
            directory.search(kind: kind, query: "recent", userId: 23)
            #expect(await waitFor { directory.items.map(\.id) == [7] })
            latePage.withLock { $0 }?.resume(returning: #"{"items":[{"id":2,"deleted":false}],"next_cursor":"obsolete"}"#)
            try await Task.sleep(for: .milliseconds(30))
            #expect(directory.items.map(\.id) == [7] && directory.cursor == nil && !directory.loading)
        }
    }

    @Test("A new search keeps the last options out of reach until it answers; another user or instance drops them")
    @MainActor
    func searchKeepsOutdatedOptions() async {
        let held = OSAllocatedUnfairLock<CheckedContinuation<String, any Error>?>(initialState: nil)
        RustBridge.shared.setMockHandler { _, payload in
            if payload.contains("q=held") {
                return try await withCheckedThrowingContinuation { reply in held.withLock { $0 = reply } }
            }
            if payload.contains("cursor=more") { return #"{"items":[{"id":2,"deleted":false}],"next_cursor":null}"# }
            return #"{"items":[{"id":1,"deleted":false}],"next_cursor":"more"}"#
        }
        let directory = RecordOptionDirectory()
        defer { directory.stop(); RustBridge.shared.setMockHandler(nil) }
        func search(_ query: String, user: Int? = 4, instance: String = "a") {
            directory.search(kind: .api_keys, query: query, userId: user, connectionKey: instance)
        }
        func reply(_ result: Result<String, any Error>) async {
            #expect(await waitFor { held.withLock { $0 != nil } })
            held.withLock { let reply = $0; $0 = nil; return reply }?.resume(with: result)
            #expect(await waitFor { !directory.loading })
        }
        search("")
        #expect(await waitFor { directory.cursor == "more" })
        directory.loadMoreOrRetry()
        #expect(await waitFor { directory.items.map(\.id) == [1, 2] && !directory.outdated })

        // Opened again: the same search, so what it found is still good.
        search("")
        #expect(directory.items.map(\.id) == [1, 2] && !directory.outdated)
        #expect(await waitFor { directory.items.map(\.id) == [1] })

        search("held")
        #expect(directory.items.map(\.id) == [1] && directory.outdated && directory.cursor == nil)
        await reply(.failure(RustBridgeError("网络中断")))
        #expect(directory.items.map(\.id) == [1] && directory.outdated && !directory.error.isEmpty)
        directory.loadMoreOrRetry()
        await reply(.success(#"{"items":[{"id":9,"deleted":false}],"next_cursor":null}"#))
        #expect(directory.items.map(\.id) == [9] && !directory.outdated && directory.error.isEmpty)

        search("held", user: 5)
        #expect(directory.items.isEmpty && !directory.outdated)
        await reply(.success(#"{"items":[{"id":9,"deleted":false}],"next_cursor":null}"#))
        search("held", user: 5, instance: "b")
        #expect(directory.items.isEmpty && !directory.outdated)
        await reply(.success(#"{"items":[],"next_cursor":null}"#))
    }

    @Test("The line above the records says when they are not the ones asked for")
    func recordNotices() {
        #expect(RecordNotice.current(online: true, error: "", previousRows: true) == nil)
        #expect(RecordNotice.current(online: true, error: "超时", previousRows: false) == RecordNotice(text: "超时", failed: true))
        #expect(RecordNotice.current(online: true, error: "超时", previousRows: true) == RecordNotice(text: "读取失败，仍显示上次筛选的记录：超时", failed: true))
        #expect(RecordNotice.current(online: false, error: "超时", previousRows: false) == RecordNotice(text: "连接已断开，显示已读取记录", failed: false))
        #expect(RecordNotice.current(online: false, error: "", previousRows: true) == RecordNotice(text: "连接已断开，仍显示上次筛选的记录", failed: false))
    }

    @Test("Replies older than the records shown change nothing, and only a read somebody waits for shows as loading")
    @MainActor
    func lateRecordRepliesAreDropped() async {
        // Heads, deltas and pages wait here, by the order they were asked for.
        let held = OSAllocatedUnfairLock(initialState: [(path: String, reply: CheckedContinuation<String, Never>)]())
        let holding = OSAllocatedUnfairLock(initialState: false)
        func head(_ id: Int, cursor: String = "null") -> String {
            #"{"items":[{"id":\#(id)}],"next_cursor":\#(cursor),"latest_id":\#(id),"observed_at":"2026-11-20T00:01:00Z"}"#
        }
        let first = head(10, cursor: #""more""#)
        RustBridge.shared.setMockHandler { _, payload in
            guard holding.withLock({ $0 }) else { return first }
            return await withCheckedContinuation { reply in held.withLock { $0.append((payload, reply)) } }
        }
        let feed = RecordFeedStore()
        defer { feed.stop(); RustBridge.shared.setMockHandler(nil) }
        func waiting(_ count: Int) async { #expect(await waitFor { held.withLock { $0.count == count } }) }
        func answer(_ index: Int, _ body: String) { held.withLock { $0.remove(at: index).reply }.resume(returning: body) }
        feed.bind(query: "limit=50", active: true)
        #expect(await waitFor { feed.items.map(\.id) == [10] && !feed.loading })
        holding.withLock { $0 = true }

        // An automatic head shows nowhere; the refresh pressed meanwhile overtakes it.
        feed.bind(query: "limit=50", active: true)
        await waiting(1)
        answer(0, #"{"new_count":1,"latest_id":11}"#)
        await waiting(1)
        #expect(!feed.loading && !feed.loadingMore)
        var refresh = Task { await feed.refresh() }
        await waiting(2)
        #expect(feed.loading)
        answer(1, head(12, cursor: #""more""#))
        #expect(await refresh.value)
        #expect(feed.items.map(\.id) == [12] && !feed.loading)
        answer(0, head(11))
        try? await Task.sleep(for: .milliseconds(50))
        #expect(feed.items.map(\.id) == [12] && feed.latestId == 12 && feed.cursor == "more")

        // A count of what is newer than a head no longer shown.
        feed.bind(query: "limit=50", active: true)
        await waiting(1)
        refresh = Task { await feed.refresh() }
        await waiting(2)
        answer(1, head(13, cursor: #""more""#))
        #expect(await refresh.value)
        answer(0, #"{"new_count":5,"latest_id":17}"#)
        try? await Task.sleep(for: .milliseconds(50))
        #expect(feed.newCount == 0 && feed.items.map(\.id) == [13] && held.withLock { $0.isEmpty })

        // A refresh works while a page is read, and the page is dropped.
        let page = Task { await feed.loadMore() }
        await waiting(1)
        #expect(feed.loadingMore && !feed.loading)
        refresh = Task { await feed.refresh() }
        await waiting(2)
        #expect(!feed.loadingMore && feed.loading)
        answer(1, head(14, cursor: #""more""#))
        #expect(await refresh.value)
        answer(0, head(9))
        await page.value
        #expect(feed.items.map(\.id) == [14] && feed.cursor == "more" && !feed.loadingMore)

        // Another instance leaves nothing to look at.
        feed.bind(connectionKey: "b", query: "limit=50", active: false)
        #expect(feed.items.isEmpty && feed.previousItems.isEmpty && !feed.loading)
    }

    @Test("New records wait during reading and refresh the head on return to the top")
    @MainActor
    func recordReadingPosition() async {
        let heads = OSAllocatedUnfairLock(initialState: 9)
        RustBridge.shared.setMockHandler { _, payload in
            if payload.contains("after_id=") { return #"{"new_count":1,"latest_id":11}"# }
            let page = payload.contains("cursor=more")
            let id = page ? 8 : heads.withLock { $0 += 1; return $0 }
            let cursor = page ? "null" : #""more""#
            return #"{"items":[{"id":\#(id)}],"next_cursor":\#(cursor),"latest_id":\#(id),"observed_at":"2026-11-20T00:01:00Z"}"#
        }
        let feed = RecordFeedStore()
        defer { feed.stop(); RustBridge.shared.setMockHandler(nil) }
        feed.bind(query: "limit=50", active: true)
        #expect(await waitFor { feed.items.map(\.id) == [10] })
        feed.holding = true
        await feed.loadMore()
        feed.bind(query: "limit=50", active: true)
        #expect(await waitFor { feed.newCount == 1 })
        #expect(feed.items.map(\.id) == [10, 8])
        feed.holding = false
        feed.bind(query: "limit=50", active: true)
        #expect(await waitFor { feed.items.map(\.id) == [11] && feed.newCount == 0 })
    }

    @Test("Leaving the records page keeps its list, and returning asks only for what is newer")
    @MainActor
    func recordsOutliveTheirPage() async {
        let paths = OSAllocatedUnfairLock(initialState: [String]())
        let lateReply = OSAllocatedUnfairLock<CheckedContinuation<Void, Never>?>(initialState: nil)
        let hold = OSAllocatedUnfairLock(initialState: false)
        RustBridge.shared.setMockHandler { _, payload in
            paths.withLock { $0.append(payload) }
            if payload.contains("after_id=") { return #"{"new_count":0,"latest_id":10}"# }
            if hold.withLock({ $0 }) {
                await withCheckedContinuation { reply in lateReply.withLock { $0 = reply } }
                return #"{"items":[{"id":99}],"next_cursor":null,"latest_id":99,"observed_at":"2026-11-20T00:09:00Z"}"#
            }
            return #"{"items":[{"id":10}],"next_cursor":"more","latest_id":10,"observed_at":"2026-11-20T00:01:00Z"}"#
        }
        let feed = RecordFeedStore()
        defer { feed.stop(); RustBridge.shared.setMockHandler(nil) }
        feed.bind(connectionKey: "a", query: "limit=50", active: true)
        #expect(await waitFor { feed.items.map(\.id) == [10] })

        // Left while a manual refresh is on its way.
        hold.withLock { $0 = true }
        let refresh = Task { await feed.refresh() }
        #expect(await waitFor { lateReply.withLock { $0 != nil } && feed.loading })
        feed.stop()
        #expect(!feed.loading && feed.items.map(\.id) == [10])
        lateReply.withLock { $0 }?.resume()
        #expect(await refresh.value == false)
        #expect(feed.items.map(\.id) == [10] && feed.latestId == 10)

        paths.withLock { $0 = [] }
        feed.bind(connectionKey: "a", query: "limit=50", active: true)
        #expect(!feed.loading && feed.items.map(\.id) == [10] && feed.cursor == "more")
        #expect(await waitFor { !paths.withLock { $0.isEmpty } })
        try? await Task.sleep(for: .milliseconds(30))
        #expect(paths.withLock { $0.count == 1 && $0[0].contains("after_id=10") })
    }

    @Test("Requests refused while the app is in the background leave no error behind")
    @MainActor
    func backgroundRefusalIsNoError() async {
        let refuse = OSAllocatedUnfairLock(initialState: false)
        let asked = OSAllocatedUnfairLock(initialState: 0)
        RustBridge.shared.setMockHandler { _, payload in
            asked.withLock { $0 += 1 }
            if refuse.withLock({ $0 }) { throw RustBridgeError("应用在后台", code: "background") }
            return #"{"items":[{"id":10}],"next_cursor":"more","latest_id":10,"observed_at":"2026-11-20T00:01:00Z"}"#
        }
        let feed = RecordFeedStore()
        defer { feed.stop(); RustBridge.shared.setMockHandler(nil) }
        feed.bind(query: "limit=50", active: true)
        #expect(await waitFor { feed.items.map(\.id) == [10] && !feed.loading })

        refuse.withLock { $0 = true }
        await feed.loadMore()
        #expect(feed.pageError.isEmpty && !feed.loading && feed.cursor == "more")
        #expect(await feed.refresh() == false)
        let before = asked.withLock { $0 }
        feed.bind(query: "limit=50", active: true)
        #expect(await waitFor { asked.withLock { $0 } > before })
        try? await Task.sleep(for: .milliseconds(30))
        #expect(feed.error.isEmpty && feed.items.map(\.id) == [10])
    }

    @Test("Switching the instance drops its own filters before the records are asked for again")
    @MainActor
    func recordFiltersFollowTheInstance() {
        func state(_ revision: UInt64, _ host: String) -> ViewState {
            ViewState(
                connection_revision: revision, snapshot_revision: revision, connected: true, online: true,
                snapshot: Snapshot(observed_at: "", accounts: []), preferences: Preferences(base_url: "https://\(host).example.invalid")
            )
        }
        let store = AppStore()
        defer { store.stop() }
        store.applyViewState(state(1, "a"))
        let session = store.records
        session.range = BeijingDateLogic.presetRange(.days7)
        session.platform = "openai"
        session.appliedModel = "gpt"
        session.account = RecordOption(id: 7, name: "Main")
        session.user = RecordOption(id: 23, name: nil)
        session.apiKey = RecordOption(id: 31, name: nil)
        session.feed.topRow = 400
        #expect(session.queryString.contains("account_id=7") && session.queryString.contains("user_id=23") && session.queryString.contains("api_key_id=31"))
        let range = session.range

        store.applyViewState(state(2, "b"))
        #expect(session.account == nil && session.user == nil && session.apiKey == nil && session.feed.topRow == nil)
        #expect(session.platform == "openai" && session.appliedModel == "gpt" && session.range == range)
        #expect(!session.queryString.contains("_id="))
    }

    @Test("Event feeds page by cursor, merge by their own rule, and empty on a connection switch")
    @MainActor
    func cursorFeedsMergePagesAndResetPerConnection() async {
        RustBridge.shared.setMockHandler { _, payload in
            if payload.contains("/errors?category=other&before_id=7") {
                return #"{"items":[{"id":5},{"id":7,"model":"later"}],"next_cursor":null}"#
            }
            if payload.contains("/errors?category=other") {
                return #"{"items":[{"id":7},{"id":9}],"next_cursor":7}"#
            }
            if payload.contains("/recoveries?before_id=3") {
                return #"{"items":[{"id":3},{"id":2}],"next_cursor":null}"#
            }
            if payload.contains("/recoveries") {
                return #"{"items":[{"id":4},{"id":3}],"next_cursor":3}"#
            }
            return "null"
        }
        defer { RustBridge.shared.setMockHandler(nil) }

        let errors = ErrorFeedStore(category: .other)
        errors.bind(connectionKey: "a")
        await errors.load(replace: true, online: true)
        #expect(errors.cursor == 7)
        await errors.load(replace: false, online: true)
        #expect(errors.items.map(\.recordId) == [9, 7, 5])
        #expect(errors.items[1].model == "later")
        #expect(errors.cursor == nil && errors.error.isEmpty)

        let recoveries = RecoveryFeedStore()
        recoveries.bind(connectionKey: "a")
        await recoveries.load(replace: true, online: true)
        await recoveries.load(replace: false, online: true)
        #expect(recoveries.items.map(\.recordId) == [4, 3, 2])

        recoveries.bind(connectionKey: "b")
        #expect(recoveries.items.isEmpty && recoveries.cursor == nil)
    }

    @Test("A reloaded first page replaces the rows it covers, and older ones stay only when it adjoins them")
    @MainActor
    func cursorFeedReloadsItsHead() async {
        let head = OSAllocatedUnfairLock(initialState: ([Int](), Int?.none))
        RustBridge.shared.setMockHandler { _, payload in
            let (ids, next) = payload.contains("before") ? ([2, 1], nil) : head.withLock { $0 }
            func cursor(_ text: (Int) -> String) -> String { next.map(text) ?? "null" }
            if payload.contains("/recoveries") {
                return #"{"items":[\#(ids.map { #"{"id":\#($0)}"# }.joined(separator: ","))],"next_cursor":\#(cursor { "\($0)" })}"#
            }
            let logs = ids.map { id in
                #"{"job_id":"\#(id)","account_id":1,"account_name":"","model_id":"","created_at":"","status":"completed","triggers":[],"error":"","details_available":true,"summary":{"outcome":"normal","prediction":"","first_prediction":"","analysis_available":true}}"#
            }
            return #"{"items":[\#(logs.joined(separator: ","))],"next_cursor":\#(cursor { "\"\($0)\"" })}"#
        }
        defer { RustBridge.shared.setMockHandler(nil) }
        /// The list after its first page, optionally the next one, and the first page read again.
        func reloaded(_ first: [Int], next: Int?, paged: Bool, _ again: [Int], _ nextAgain: Int?) async -> ([Int], Int?) {
            let recoveries = RecoveryFeedStore()
            let logs = DetectionLogStore()
            head.withLock { $0 = (first, next) }
            await recoveries.load(online: true)
            await logs.load(online: true)
            if paged {
                await recoveries.load(replace: false, online: true)
                await logs.load(replace: false, online: true)
            }
            head.withLock { $0 = (again, nextAgain) }
            await recoveries.load(online: true)
            await logs.load(online: true)
            #expect(logs.items.compactMap { Int($0.job_id) } == recoveries.items.map(\.recordId))
            #expect(logs.cursor.flatMap(Int.init) == recoveries.cursor)
            return (recoveries.items.map(\.recordId), recoveries.cursor)
        }
        // 4 was deleted; what the new page adjoins stays, with the cursor of the older rows.
        #expect(await reloaded([5, 4, 3], next: 3, paged: false, [6, 5, 3], 3) == ([6, 5, 3], 3))
        #expect(await reloaded([5, 4, 3], next: 3, paged: true, [6, 5, 3], 3) == ([6, 5, 3, 2, 1], nil))
        #expect(await reloaded([5, 4, 3], next: 3, paged: true, [7, 6, 5], 5) == ([7, 6, 5, 4, 3, 2, 1], nil))
        // Rows may be missing between the two, or the page is all there is.
        #expect(await reloaded([5, 4, 3], next: 3, paged: true, [9, 8, 7], 7) == ([9, 8, 7], 7))
        #expect(await reloaded([5, 4, 3], next: 3, paged: true, [6, 5, 3], nil) == ([6, 5, 3], nil))
        #expect(await reloaded([5, 4, 3], next: 3, paged: true, [], nil) == ([], nil))
    }

    @Test("The lists of the events page outlive the page, but not the instance they were read from")
    @MainActor
    func eventFeedsOutliveTheirPage() async {
        let replies = OSAllocatedUnfairLock(initialState: 0)
        let reload = OSAllocatedUnfairLock<CheckedContinuation<Void, Never>?>(initialState: nil)
        RustBridge.shared.setMockHandler { _, payload in
            guard payload.contains("/recoveries") else { return #"{"items":[],"next_cursor":null}"# }
            if replies.withLock({ $0 += 1; return $0 }) > 1 {
                await withCheckedContinuation { reply in reload.withLock { $0 = reply } }
                return #"{"items":[{"id":5,"account_id":1},{"id":4,"account_id":1}],"next_cursor":null}"#
            }
            return #"{"items":[{"id":4,"account_id":1}],"next_cursor":null}"#
        }
        func state(_ revision: UInt64) -> ViewState {
            ViewState(
                connection_revision: revision, snapshot_revision: revision, connected: true, online: true,
                snapshot: Snapshot(observed_at: "", accounts: [Account(id: 1, name: "Main")]),
                preferences: Preferences(base_url: "https://a.example.invalid")
            )
        }
        let store = AppStore()
        defer { store.stop(); RustBridge.shared.setMockHandler(nil) }
        store.applyViewState(state(1))
        let feed = store.eventFeeds.recoveries
        let page = { EventsPageView(store: store, initialTab: .recoveries) }
        let size = CGSize(width: 1100, height: 600)

        let first = SyntheticClick.host(page(), size: size)
        #expect(await waitFor { feed.items.map(\.recordId) == [4] && !feed.loading })
        SyntheticClick.teardown(first)

        let second = SyntheticClick.host(page(), size: size)
        defer { SyntheticClick.teardown(second) }
        #expect(await waitFor { reload.withLock { $0 != nil } })
        #expect(feed.items.map(\.recordId) == [4] && feed.loading)
        reload.withLock { $0 }?.resume()
        #expect(await waitFor { feed.items.map(\.recordId) == [5, 4] })

        store.applyViewState(state(2))
        #expect(feed.items.isEmpty)
    }

    @Test("Render native short and scrollable record dropdowns when snapshot output is enabled")
    @MainActor
    func renderRecordPopovers() async throws {
        guard let dir = ProcessInfo.processInfo.environment["SUB2OPS_SNAPSHOT_DIR"] else { return }
        for (count, dark) in [(1, true), (30, false)] {
            let options = (1...count).map { id in
                #"{"id":\#(id),"name":"用户 \#(id)","email":"user\#(id)@example.invalid","deleted":false}"#
            }.joined(separator: ",")
            RustBridge.shared.setMockHandler { _, _ in #"{"items":[\#(options)],"next_cursor":null}"# }
            let view = RecordOptionPickerView(kind: .users, active: true, selected: nil) { _ in }
                .environment(\.colorScheme, dark ? .dark : .light)
            let window = SyntheticClick.host(view, size: CGSize(width: 250, height: 100))
            defer { SyntheticClick.teardown(window); RustBridge.shared.setMockHandler(nil) }
            window.setFrameOrigin(CGPoint(x: 200, y: 450))
            window.appearance = NSAppearance(named: dark ? .darkAqua : .aqua)
            let original = Set(NSApp.windows.filter(\.isVisible).map(ObjectIdentifier.init))
            SyntheticClick.click(window, at: CGPoint(x: 125, y: 50))
            try await Task.sleep(for: .milliseconds(400))
            let popover = try #require(NSApp.windows.first { $0.isVisible && !original.contains(ObjectIdentifier($0)) && $0.frame.width > 320 })
            let content = try #require(popover.contentView)
            content.layoutSubtreeIfNeeded()
            #expect(count == 1 ? (105..<200).contains(content.bounds.height) : (275..<360).contains(content.bounds.height))
            let rep = try #require(content.bitmapImageRepForCachingDisplay(in: content.bounds))
            content.cacheDisplay(in: content.bounds, to: rep)
            let png = try #require(rep.representation(using: .png, properties: [:]))
            try png.write(to: URL(fileURLWithPath: dir).appendingPathComponent("m4_picker_\(count).png"))
            popover.orderOut(nil)
        }
    }

    @Test("An open bank follows an update until it ends, and stops when the connection goes offline")
    @MainActor
    func renderBankTracking() async throws {
        let interval = Duration.milliseconds(10)
        // Long enough for a panel that wrongly kept following to read several more times.
        let settle = interval * 15
        let reads = OSAllocatedUnfairLock(initialState: 0)
        let syncing = OSAllocatedUnfairLock(initialState: true)
        RustBridge.shared.setMockHandler { _, payload in
            guard payload.contains("/lm-detector/fingerprint-bank") else { return "null" }
            reads.withLock { $0 += 1 }
            let status = syncing.withLock { $0 } ? "syncing" : "idle"
            return #"{"version":{"revision":"567fb2bf8c381a30","sha256":"0","analyzer_version":"lmfpd-0.4.0","compat":{"exact":false,"sdk":"0.4.0","upstream_sdk":"0.5.0"}},"status":"\#(status)","source":"remote","result":"updated","error":"","models":[{"id":"gpt-6-luna","name":"GPT-6 Luna"},{"id":"gpt-6-sol","name":"GPT-6 Sol"}]}"#
        }
        defer { RustBridge.shared.setMockHandler(nil) }
        func panel(_ connection: String, online: Bool = true) -> some View {
            FingerprintBankStatusView(online: online, connectionKey: connection, pollInterval: interval)
                .padding(16).frame(width: 580, height: 320, alignment: .top).background(DS.surface)
        }
        SnapshotRenderUtility.ensureAppKit()
        let view = NSHostingView(rootView: panel("first"))
        let window = NSWindow(contentRect: NSRect(x: -20000, y: -20000, width: 580, height: 320),
                              styleMask: .borderless, backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false
        window.contentView = view
        window.orderFrontRegardless()
        defer { SnapshotRenderUtility.teardownWindow(window) }
        #expect(await waitFor { reads.withLock { $0 >= 5 } })
        syncing.withLock { $0 = false }
        try await Task.sleep(for: settle)
        let finished = reads.withLock { $0 }
        try await Task.sleep(for: settle)
        #expect(reads.withLock { $0 } == finished)
        if let dir = ProcessInfo.processInfo.environment["SUB2OPS_SNAPSHOT_DIR"] {
            view.layoutSubtreeIfNeeded()
            let rep = try #require(view.bitmapImageRepForCachingDisplay(in: view.bounds))
            view.cacheDisplay(in: view.bounds, to: rep)
            try #require(rep.representation(using: .png, properties: [:])).write(
                to: URL(fileURLWithPath: dir).appendingPathComponent("m4_bank_updated.png"))
        }
        syncing.withLock { $0 = true }
        view.rootView = panel("second")
        #expect(await waitFor { reads.withLock { $0 >= finished + 3 } })
        view.rootView = panel("second", online: false)
        // The offline panel replaces the following one on the next update pass.
        try await Task.sleep(for: settle)
        let afterClose = reads.withLock { $0 }
        try await Task.sleep(for: settle)
        #expect(reads.withLock { $0 } == afterClose)
        // Back online the same panel picks the update up again.
        view.rootView = panel("second")
        #expect(await waitFor { reads.withLock { $0 >= afterClose + 3 } })
    }

    @Test("A bank that comes back into view keeps showing what it read until the next answer")
    @MainActor
    func bankKeepsItsStatusWhileAway() async throws {
        let gate = SettlementReplyGate()
        RustBridge.shared.setMockHandler { _, payload in
            payload.contains("/lm-detector/fingerprint-bank") ? try await gate.reply() : "null"
        }
        defer { RustBridge.shared.setMockHandler(nil) }
        func panel(online: Bool) -> some View {
            FingerprintBankStatusView(online: online, connectionKey: "first")
                .padding(16).frame(width: 580, height: 320, alignment: .top).background(DS.surface)
        }
        SnapshotRenderUtility.ensureAppKit()
        let view = NSHostingView(rootView: panel(online: true))
        let window = NSWindow(contentRect: NSRect(x: -20000, y: -20000, width: 580, height: 320),
                              styleMask: .borderless, backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false
        window.contentView = view
        window.orderFrontRegardless()
        defer { SnapshotRenderUtility.teardownWindow(window) }
        /// The details below the title and its buttons.
        func details() async throws -> Data {
            try await Task.sleep(for: .milliseconds(60))
            view.layoutSubtreeIfNeeded()
            let area = NSRect(x: 0, y: 60, width: 580, height: 240)
            let rep = try #require(view.bitmapImageRepForCachingDisplay(in: area))
            view.cacheDisplay(in: area, to: rep)
            return Data(bytes: try #require(rep.bitmapData), count: rep.bytesPerRow * rep.pixelsHigh)
        }
        #expect(await SettlementCycleTestKit.eventually { await gate.waiting == 1 })
        let empty = try await details()
        await gate.release(0, #"{"version":{"revision":"567fb2bf8c381a30","sha256":"0","analyzer_version":"lmfpd-0.4.0"},"status":"idle","source":"remote","result":"updated","error":"","models":[]}"#)
        var shown = empty
        #expect(await SettlementCycleTestKit.eventually {
            shown = (try? await details()) ?? empty
            return shown != empty
        })
        view.rootView = panel(online: false)
        #expect(try await details() == shown)
        view.rootView = panel(online: true)
        #expect(await SettlementCycleTestKit.eventually { await gate.waiting == 2 })
        #expect(try await details() == shown)
        await gate.fail(1, RustBridgeError("已离开"))
    }

    @Test("Detection logs word their conclusions as the test dialog does, older records included")
    func detectionLogWording() throws {
        func summary(_ fields: String, first: String = "") throws -> DetectionLogSummary {
            try JSONDecoder().decode(DetectionLogSummary.self, from: Data(#"{"prediction":"gpt-5","first_prediction":"\#(first)",\#(fields)}"#.utf8))
        }
        let compatible = try summary(#""outcome":"degraded","analysis_available":true,"sample_count":1,"prediction_name":"GPT-5","classification":{"outcome":"degraded","basis":"aggregate"},"bank_version":{"revision":"567fb2bf8c381a30","compat":{"exact":false,"sdk":"0.4.0","upstream_sdk":null}}"#, first: "gpt-5")
        #expect(DetectionLogLabels.verdict(compatible) == "判定降智")
        #expect(DetectionLogLabels.marks(compatible) == ["初步判断", "兼容模式"])
        #expect(DetectionLogLabels.basis(compatible) == "汇总")
        #expect(DetectionLogLabels.prediction(compatible) == "GPT-5")
        #expect(!DetectionLogLabels.showsFirstGroup(compatible))

        let firstGroup = try summary(#""outcome":"degraded","analysis_available":true,"engine":"modeltrace","first_probability":0.94,"disposition":{"status":"completed","basis":"first_group","marked":true,"reason":""}"#, first: "gpt-5")
        #expect(DetectionLogLabels.verdict(firstGroup) == "判定降智")
        #expect(DetectionLogLabels.marks(firstGroup).isEmpty)
        #expect(DetectionLogLabels.basis(firstGroup) == "首组")
        #expect(DetectionLogLabels.showsFirstGroup(firstGroup))

        #expect(DetectionLogLabels.verdict(try summary(#""outcome":"normal","analysis_available":true"#)) == "未命中降智规则")
        #expect(DetectionLogLabels.verdict(try summary(#""outcome":"aggregate_degraded","analysis_available":true"#)) == "判定降智")
        #expect(DetectionLogLabels.verdict(try summary(#""outcome":"unavailable","analysis_available":false"#)) == "历史详情不可用")
        #expect(DetectionLogLabels.verdict(try summary(#""outcome":"unavailable","analysis_available":false,"classification":{"outcome":"unavailable"}"#)) == "无法判定")
        #expect(DetectionLogLabels.verdict(try summary(#""outcome":"cancelled","analysis_available":false"#)) == "已停止")
    }

    @Test("RecordFeedStore resets on connectionKey switch and ignores stale loadMore failures after head revision advances")
    @MainActor
    func recordFeedConnectionKeyIsolationAndStalePageErrorGuard() async throws {
        let latePage = OSAllocatedUnfairLock<CheckedContinuation<Void, Never>?>(initialState: nil)
        let holdRefresh = OSAllocatedUnfairLock<CheckedContinuation<Void, Never>?>(initialState: nil)
        let pauseNextHead = OSAllocatedUnfairLock(initialState: false)
        let instanceTag = OSAllocatedUnfairLock(initialState: "A")
        RustBridge.shared.setMockHandler { _, payload in
            if payload.contains("cursor=page2") {
                await withCheckedContinuation { cont in
                    latePage.withLock { $0 = cont }
                }
                throw RustBridgeError("旧分页超时")
            }
            if pauseNextHead.withLock({ let p = $0; $0 = false; return p }) {
                await withCheckedContinuation { cont in
                    holdRefresh.withLock { $0 = cont }
                }
            }
            let tag = instanceTag.withLock { $0 }
            let id = (tag == "A") ? 101 : 202
            let nextCursor = (tag == "A") ? "\"page2\"" : "null"
            return """
            {"items":[{"id":\(id)}],"next_cursor":\(nextCursor),"latest_id":\(id),"observed_at":"2026-11-20T00:01:00Z","summary":{"actual_cost":"\(tag == "A" ? "1.00" : "2.00")"}}
            """
        }
        let feed = RecordFeedStore()
        defer {
            feed.stop()
            RustBridge.shared.setMockHandler(nil)
        }

        feed.bind(connectionKey: "https://a.example.invalid:true:1", query: "limit=50", active: true)
        #expect(await waitFor { feed.items.map(\.id) == [101] && feed.cursor == "page2" && feed.latestId == 101 })

        // Start loadMore on revision 1, then start refresh head; when loadMore finishes first,
        // `loading` must remain true until refresh finishes, and stale loadMore failure is ignored.
        let loadMoreTask = Task { await feed.loadMore() }
        #expect(await waitFor { latePage.withLock { $0 != nil } })
        pauseNextHead.withLock { $0 = true }
        let refreshTask = Task { _ = await feed.refresh() }
        #expect(await waitFor { holdRefresh.withLock { $0 != nil } })
        latePage.withLock { let c = $0; $0 = nil; return c }?.resume()
        await loadMoreTask.value
        #expect(feed.loading)
        holdRefresh.withLock { let c = $0; $0 = nil; return c }?.resume()
        await refreshTask.value
        #expect(!feed.loading)
        #expect(feed.pageError.isEmpty)

        // Switching connectionKey with the exact same query resets items, cursor, latestId, and reloads instance B
        instanceTag.withLock { $0 = "B" }
        feed.bind(connectionKey: "https://b.example.invalid:true:2", query: "limit=50", active: true)
        #expect(feed.items.isEmpty && feed.cursor == nil && feed.latestId == nil)
        #expect(await waitFor { feed.items.map(\.id) == [202] && feed.totalCost == "2.00" })
    }
}
}
