import Foundation
import Observation

/// Cursor-paged feed scoped to one connection. A reply is dropped when a newer load or a
/// connection change superseded the request that produced it.
@MainActor
@Observable
public final class CursorFeedStore<Item: Equatable, Cursor: Equatable> {
    public typealias Page = (items: [Item], next: Cursor?)

    public private(set) var items: [Item] = []
    public private(set) var cursor: Cursor? = nil
    public private(set) var loading: Bool = false
    public private(set) var error: String = ""

    private let fetch: @MainActor (Cursor?) async throws -> Page
    private let merge: ([Item], [Item]) -> [Item]
    private var connectionKey: String = ""
    private var generation: UInt64 = 0

    /// `merge` receives the rows already shown (none when reloading from the top) and the new page.
    public init(
        fetch: @escaping @MainActor (Cursor?) async throws -> Page,
        merge: @escaping ([Item], [Item]) -> [Item]
    ) {
        self.fetch = fetch
        self.merge = merge
    }

    public func bind(connectionKey key: String) {
        guard connectionKey != key else { return }
        connectionKey = key
        generation &+= 1
        items = []
        cursor = nil
        loading = false
        error = ""
    }

    public func load(replace: Bool = true, online: Bool) async {
        guard online else { return }
        let before = replace ? nil : cursor
        if !replace && before == nil { return }
        generation &+= 1
        let capturedGen = generation
        let capturedKey = connectionKey
        loading = true
        if !error.isEmpty { error = "" }
        defer {
            if generation == capturedGen { loading = false }
        }
        do {
            let page = try await fetch(before)
            guard generation == capturedGen && connectionKey == capturedKey else { return }
            // `@Observable` notifies for an equal value too, which would rebuild the whole list.
            let merged = merge(replace ? [] : items, page.items)
            if items != merged { items = merged }
            if cursor != page.next { cursor = page.next }
        } catch {
            if generation == capturedGen {
                self.error = error.localizedDescription
            }
        }
    }
}
