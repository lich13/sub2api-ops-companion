import AppKit
import Foundation
import SwiftUI
import Testing
@testable import Sub2OpsMacOS

extension Sub2OpsMacOSTestRoot {
/// Which changes make a row of the accounts table draw itself again.
@Suite("Account rows", .serialized)
struct AccountRowTests {
    private static let metrics = AccountsPageView.TableColumnMetrics(containerWidth: 1_200, nameExpanded: false)

    @MainActor
    private static func row(
        _ account: Account,
        store: AppStore,
        reader: NativeUsageReader,
        parentUsageVersion: String = "",
        checked: Bool = false,
        pendingLabel: String? = nil,
        online: Bool = true,
        scheduleOn: Bool = true,
        scheduleBusy: Bool = false,
        recoverBusy: Bool = false,
        nameExpanded: Bool = false,
        metrics: AccountsPageView.TableColumnMetrics = metrics,
        onToggleSelected: @escaping () -> Void = {}
    ) -> AccountTableRowView {
        AccountTableRowView(
            account: account,
            parentUsageVersion: parentUsageVersion,
            checked: checked,
            pendingLabel: pendingLabel,
            online: online,
            scheduleOn: scheduleOn,
            scheduleBusy: scheduleBusy,
            recoverBusy: recoverBusy,
            nameExpanded: nameExpanded,
            metrics: metrics,
            store: store,
            nativeUsage: reader,
            onToggleSelected: onToggleSelected
        )
    }

    @Test("A row is equal until something it draws changes")
    @MainActor
    func rowComparesWhatItDraws() {
        let store = AppStore()
        defer { store.stop() }
        let reader = NativeUsageReader()
        let account = Account(id: 1, name: "A", operation_versions: ["usage": "u1"])
        func row(
            _ account: Account = account, parent: String = "", checked: Bool = false, pending: String? = nil, online: Bool = true,
            on: Bool = true, scheduling: Bool = false, recovering: Bool = false, expanded: Bool = false, width: CGFloat = 1_200
        ) -> AccountTableRowView {
            Self.row(
                account, store: store, reader: reader, parentUsageVersion: parent, checked: checked, pendingLabel: pending,
                online: online, scheduleOn: on, scheduleBusy: scheduling, recoverBusy: recovering, nameExpanded: expanded,
                metrics: .init(containerWidth: width, nameExpanded: expanded)
            )
        }
        let base = row()
        // The next snapshot decodes the same account again, and every pass makes new closures.
        #expect(base == row(Account(id: 1, name: "A", operation_versions: ["usage": "u1"])))
        #expect(base != row(Account(id: 1, name: "B", operation_versions: ["usage": "u1"])))
        #expect(base != row(Account(id: 1, name: "A", operation_versions: ["usage": "u2"])))
        #expect(base != row(Account(id: 1, name: "A", operation_versions: ["usage": "u1"], last_called_at: "2026-12-01T00:00:00Z")))
        #expect(base != row(parent: "p2"))
        #expect(base != row(checked: true))
        #expect(base != row(pending: "1 项待办"))
        #expect(row(pending: "1 项待办") != row(pending: "操作需确认"))
        #expect(base != row(online: false))
        #expect(base != row(on: false))
        #expect(base != row(scheduling: true))
        #expect(base != row(recovering: true))
        #expect(base != row(width: 1_600))
        let long = Account(id: 1, name: String(repeating: "很长的名称", count: 8))
        #expect(row(long) != row(long, expanded: true))
    }

    @Test("An API Key row hears of its parent through the usage version alone")
    @MainActor
    func parentUsageVersion() {
        let parent = Account(id: 9, name: "P", type: "oauth", operation_versions: ["usage": "p1"])
        let renamed = Account(id: 9, name: "P2", type: "oauth", operation_versions: ["usage": "p1"])
        let key = Account(id: 1, name: "K", type: "apikey", parent_account_id: 9, operation_versions: ["usage": "u1"])
        let oauth = Account(id: 2, name: "O", type: "oauth", parent_account_id: 9, operation_versions: ["usage": "u1"])
        #expect(NativeUsageReader.parentUsageVersion(of: key, in: [9: parent]) == "p1")
        #expect(NativeUsageReader.parentUsageVersion(of: key, in: [9: renamed]) == "p1")
        #expect(NativeUsageReader.parentUsageVersion(of: key, in: [:]).isEmpty)
        #expect(NativeUsageReader.parentUsageVersion(of: oauth, in: [9: parent]).isEmpty)
        let reader = NativeUsageReader()
        reader.bindConnection("https://row.example.invalid:true:1")
        let quota = UsageSummary(branch: "apikey", native_read: true, message: "已读")
        reader.acceptSummary(account: key, accountById: [9: parent], summary: quota)
        #expect(reader.resolvedUsage(for: key, parentUsageVersion: "p1")?.message == "已读")
        #expect(reader.resolvedUsage(for: key, parentUsageVersion: "p2")?.message == nil)
    }

    /// The hosted view drawn at 1x.
    @MainActor
    private static func pixels(of window: NSWindow) throws -> Data {
        let view = try #require(window.contentView)
        view.layoutSubtreeIfNeeded()
        let bitmap = try #require(view.bitmapImageRepForCachingDisplay(in: view.bounds))
        view.cacheDisplay(in: view.bounds, to: bitmap)
        return try #require(bitmap.tiffRepresentation)
    }

    @Test("A reading of the account's own usage redraws its row although nothing passed to the row changed")
    @MainActor
    func rowFollowsItsReading() async throws {
        let store = AppStore()
        defer { store.stop() }
        let reader = NativeUsageReader()
        reader.bindConnection("https://row.example.invalid:true:1")
        func window(_ percent: Double) -> UsageSummary {
            UsageSummary(
                branch: "native",
                windows: [UsageWindow(key: "5h", label: "5h", used_percent: percent, reset_at: nil, source: "native")],
                actions: ["query_usage"], native_read: true
            )
        }
        func account(_ id: Int) -> Account {
            Account(id: id, name: "Codex", platform: "openai", type: "oauth", operation_versions: ["usage": "u1"], usage: window(10))
        }
        let size = CGSize(width: 1_200, height: 120)
        let read = SyntheticClick.host(Self.row(account(1), store: store, reader: reader).equatable(), size: size)
        let other = SyntheticClick.host(Self.row(account(2), store: store, reader: reader).equatable(), size: size)
        defer {
            SyntheticClick.teardown(read)
            SyntheticClick.teardown(other)
        }
        try await Task.sleep(for: .milliseconds(50))
        let before = (try Self.pixels(of: read), try Self.pixels(of: other))
        #expect(try Self.pixels(of: read) == before.0)

        reader.acceptSummary(account: account(1), summary: window(90))
        try await Task.sleep(for: .milliseconds(50))
        #expect(try Self.pixels(of: read) != before.0)
        #expect(try Self.pixels(of: other) == before.1)
    }

    @Observable
    final class Minute {
        var date: Date
        init(_ date: Date) { self.date = date }
    }

    private struct Clocked<Content: View>: View {
        let minute: Minute
        let content: Content
        var body: some View { content.environment(\.currentMinute, minute.date) }
    }

    @Test("A window reaching its reset time redraws its row on the page's clock, with nothing read or passed in")
    @MainActor
    func rowFollowsTheClock() async throws {
        let store = AppStore()
        defer { store.stop() }
        let reader = NativeUsageReader()
        func account(reset: String) -> Account {
            Account(
                id: 1, name: "Codex", platform: "openai", type: "oauth", operation_versions: ["usage": "u1"],
                usage: UsageSummary(
                    branch: "openai_oauth",
                    windows: [UsageWindow(key: "codex_5h", label: "5h", used_percent: 95, reset_at: reset, observed_at: "2026-12-01T11:30:00Z")]
                )
            )
        }
        let size = CGSize(width: 1_200, height: 120)
        let minute = Minute(try #require(BeijingTime.parseISO("2026-12-01T12:00:00Z")))
        func host(reset: String) -> NSWindow {
            SyntheticClick.host(Clocked(minute: minute, content: Self.row(account(reset: reset), store: store, reader: reader).equatable()), size: size)
        }
        let due = host(reset: "2026-12-01T12:00:30Z")
        let later = host(reset: "2026-12-01T13:00:00Z")
        defer {
            SyntheticClick.teardown(due)
            SyntheticClick.teardown(later)
        }
        try await Task.sleep(for: .milliseconds(50))
        let before = (try Self.pixels(of: due), try Self.pixels(of: later))

        minute.date.addTimeInterval(60)
        try await Task.sleep(for: .milliseconds(50))
        #expect(try Self.pixels(of: due) != before.0)
        #expect(try Self.pixels(of: later) == before.1)
    }
}
}
