import AppKit
import SwiftUI
import UniformTypeIdentifiers

/// The page of the IP list on screen and the requests running on its rows. A reply of the list is
/// dropped once a newer request for it has started.
@MainActor
@Observable
final class ProxyListModel {
    enum Action {
        case test
        case quality
        case status
        case delete
    }

    private(set) var pageData: ProxyManagedPage = .empty
    private(set) var loading = false
    /// What is running on which IP. Different IPs run side by side, each takes one action at a time.
    private(set) var busy: [Int: Action] = [:]
    /// Failures by IP, kept until it is tried again: a reload after another row must not hide them.
    private(set) var failures: [Int: String] = [:]
    /// Statuses switched here that the list on screen does not have yet.
    private var switched: [Int: String] = [:]
    @ObservationIgnored private var generation: UInt64 = 0

    /// Reads one page and shows it unless it lies past the last one. Nil when the reply is no longer wanted.
    func load(_ query: ProxyManagementTabView.ListQuery) async throws -> ProxyManagedPage? {
        generation &+= 1
        let captured = generation
        loading = true
        defer { if generation == captured { loading = false } }
        do {
            let reply: ProxyManagedPage = try await RustBridge.shared.api("GET", "/proxy-management?\(query.encoded())")
            guard generation == captured, !Task.isCancelled else { return nil }
            if reply.pages == 0 || query.page <= reply.pages {
                pageData = reply
                switched = switched.filter { busy[$0.key] == .status }
            }
            return reply
        } catch {
            guard generation == captured, !Task.isCancelled else { return nil }
            throw error
        }
    }

    func isBusy(_ rows: [ProxyManagedRow]) -> Bool { rows.contains { busy[$0.id] != nil } }

    /// Takes all the given IPs for an action, or none of them when one is already taken.
    func begin(_ action: Action, _ rows: [ProxyManagedRow]) -> Bool {
        guard !rows.isEmpty, !isBusy(rows) else { return false }
        for row in rows {
            busy[row.id] = action
            failures[row.id] = nil
        }
        return true
    }

    func end(_ rows: [ProxyManagedRow]) {
        for row in rows { busy[row.id] = nil }
    }

    func fail(_ row: ProxyManagedRow, _ error: Error) {
        failures[row.id] = "\(row.name)：\(error.localizedDescription)"
    }

    func clearFailures() {
        if !failures.isEmpty { failures = [:] }
    }

    /// The status to show: one switched here and not read back yet, or else the one last read.
    func status(of row: ProxyManagedRow) -> String { switched[row.id] ?? row.status }

    func show(status: String, of row: ProxyManagedRow) { switched[row.id] = status }
}

extension ProxyManagementTabView {
    struct ListQuery: Equatable {
        var sortBy: String
        var sortOrder: String
        var page: Int
        var pageSize: Int
        var search: String
        var protocolFilter: String
        var statusFilter: String

        func encoded(exporting: Bool = false) -> String {
            var items: [URLQueryItem] = [
                URLQueryItem(name: "sort_by", value: sortBy),
                URLQueryItem(name: "sort_order", value: sortOrder),
            ]
            if !exporting {
                items.append(URLQueryItem(name: "page", value: "\(page)"))
                items.append(URLQueryItem(name: "page_size", value: "\(pageSize)"))
            }
            let q = search.trimmingCharacters(in: .whitespacesAndNewlines)
            if !q.isEmpty { items.append(URLQueryItem(name: "search", value: q)) }
            if !protocolFilter.isEmpty { items.append(URLQueryItem(name: "protocol", value: protocolFilter)) }
            if !statusFilter.isEmpty { items.append(URLQueryItem(name: "status", value: statusFilter)) }
            var comps = URLComponents()
            comps.queryItems = items
            return comps.percentEncodedQuery ?? ""
        }

        /// Exports the selected IDs when there is a selection, otherwise the current filter.
        func exportEncoded(selectedIds: Set<Int>) -> String {
            guard !selectedIds.isEmpty else { return encoded(exporting: true) }
            return "ids=\(selectedIds.sorted().map(String.init).joined(separator: ","))"
        }
    }

    /// What the export confirmation showed; the request uses exactly this, not the live selection.
    struct ExportScope: Equatable {
        let selectedCount: Int
        let request: String

        init(query: ListQuery, selectedIds: Set<Int>) {
            selectedCount = selectedIds.count
            request = query.exportEncoded(selectedIds: selectedIds)
        }

        var prompt: String {
            "导出\(selectedCount > 0 ? "所选 \(selectedCount) 个 IP" : "当前筛选结果")。文件包含代理认证信息。"
        }

        /// Non-nil when the selection or filter changed after confirmation (for example a late list reload
        /// pruned the selection), so the export stops instead of writing a different set of credentials.
        func staleReason(current: ExportScope) -> String? {
            current == self ? nil : "导出范围已变化，请重新确认后导出"
        }
    }

    var exportScope: ExportScope {
        ExportScope(query: listQuery, selectedIds: selectedIds)
    }

    private var listQuery: ListQuery {
        ListQuery(
            sortBy: sortBy,
            sortOrder: sortOrder,
            page: page,
            pageSize: pageSize,
            search: appliedSearch,
            protocolFilter: protocolFilter,
            statusFilter: statusFilter
        )
    }

    nonisolated static func qualityResultMessage(_ q: ProxyQualityResult) -> String {
        var lines = ["\(q.grade) · \(Int(q.score.rounded()))/100"]
        if !q.summary.isEmpty { lines.append(q.summary) }
        for item in q.items {
            let http = item.http_status.map { " · HTTP \($0)" } ?? ""
            lines.append("\(item.target) · \(item.status)\(http)\n\(item.message)")
        }
        return lines.joined(separator: "\n")
    }

    func loadPage() async {
        guard online else { return }
        let capturedKey = store.connectionKey
        errorText = ""
        do {
            guard let r = try await list.load(listQuery), store.connectionKey == capturedKey else { return }
            if r.pages > 0 && page > r.pages {
                page = r.pages
                return
            }
            selectedIds = selectedIds.intersection(Set(r.items.map(\.id)))
        } catch {
            if store.connectionKey == capturedKey {
                errorText = error.localizedDescription
            }
        }
    }

    /// Reads the list again and takes the failures shown so far off the screen.
    func reloadList() async {
        list.clearFailures()
        await loadPage()
    }

    func toggleRowStatus(_ row: ProxyManagedRow) async {
        guard online, list.begin(.status, [row]) else { return }
        let capturedKey = store.connectionKey
        let current = list.status(of: row)
        let next = current == "active" ? "inactive" : "active"
        list.show(status: next, of: row)
        do {
            try await RustBridge.shared.apiVoid(
                "PUT",
                "/proxy-management/\(row.id)",
                body: .object(["status": .string(next)])
            )
        } catch {
            list.end([row])
            list.show(status: current, of: row)
            list.fail(row, error)
            return
        }
        // Written: from the next read on, the list has the last word.
        list.end([row])
        guard store.connectionKey == capturedKey else { return }
        messageText = "\(row.name)：状态已更新"
        await loadPage()
        store.refresh()
    }

    func runDiagnose(rows: [ProxyManagedRow], quality: Bool) async {
        guard online, list.begin(quality ? .quality : .test, rows) else { return }
        defer { list.end(rows) }
        let capturedKey = store.connectionKey
        if quality, rows.count == 1, let row = rows.first {
            do {
                let q: ProxyQualityResult = try await RustBridge.shared.api("POST", "/proxies/\(row.id)/quality-check")
                guard store.connectionKey == capturedKey else { return }
                qualityById[row.id] = q
                presentResult(.quality(row, q))
            } catch {
                guard store.connectionKey == capturedKey else { return }
                presentResult(.results("质量检测结果", [(row.name, false, error.localizedDescription)]))
            }
            await loadPage()
            return
        }

        typealias DiagOutcome = (index: Int, rowId: Int, name: String, ok: Bool, message: String, quality: ProxyQualityResult?)
        var ordered = Array<(name: String, ok: Bool, message: String)?>(repeating: nil, count: rows.count)
        let maxConcurrency = 4
        await withTaskGroup(of: DiagOutcome.self) { group in
            var nextIndex = 0
            @MainActor
            func enqueueNext() {
                guard store.connectionKey == capturedKey, nextIndex < rows.count else { return }
                let idx = nextIndex
                let row = rows[idx]
                nextIndex += 1
                group.addTask {
                    do {
                        if quality {
                            let q: ProxyQualityResult = try await RustBridge.shared.api("POST", "/proxies/\(row.id)/quality-check")
                            return (idx, row.id, row.name, true, Self.qualityResultMessage(q), q)
                        } else {
                            let c: ProxyTestReply = try await RustBridge.shared.api("POST", "/proxies/\(row.id)/test")
                            let msg = c.success
                                ? "连接成功\(c.latency_ms.map { " · \(Int($0.rounded())) ms" } ?? "")"
                                : (c.message.isEmpty ? "连接失败" : c.message)
                            return (idx, row.id, row.name, c.success, msg, nil)
                        }
                    } catch {
                        return (idx, row.id, row.name, false, error.localizedDescription, nil)
                    }
                }
            }
            for _ in 0..<min(maxConcurrency, rows.count) {
                enqueueNext()
            }
            while let res = await group.next() {
                guard store.connectionKey == capturedKey else {
                    group.cancelAll()
                    break
                }
                ordered[res.index] = (res.name, res.ok, res.message)
                if let q = res.quality {
                    qualityById[res.rowId] = q
                }
                enqueueNext()
            }
        }
        guard store.connectionKey == capturedKey else { return }
        let out = ordered.compactMap { $0 }
        if rows.count > 1 || out.contains(where: { !$0.ok }) {
            presentResult(.results(quality ? "质量检测结果" : "连接测试结果", out))
        } else if let first = out.first {
            messageText = "\(first.name)：\(first.message)"
        }
        await loadPage()
    }

    /// Deletes the confirmed IPs, calling `close` as soon as that is done. Returns why it failed, nil otherwise.
    func deleteRows(_ rows: [ProxyManagedRow], close: () -> Void) async -> String? {
        guard list.begin(.delete, rows) else { return "所选 IP 正在处理，请稍后重试" }
        defer { list.end(rows) }
        let capturedKey = store.connectionKey
        do {
            if rows.count == 1 {
                try await RustBridge.shared.apiVoid("DELETE", "/proxy-management/\(rows[0].id)")
                guard store.connectionKey == capturedKey else { return nil }
                selectedIds.remove(rows[0].id)
                close()
                messageText = "\(rows[0].name)：已删除"
            } else {
                let res: DeleteProxyBatchReply = try await RustBridge.shared.api(
                    "POST",
                    "/proxy-management/batch-delete",
                    body: .object(["ids": .array(rows.map { .int(Int64($0.id)) })])
                )
                guard store.connectionKey == capturedKey else { return nil }
                let skipped = res.skipped
                selectedIds = Set(skipped.map(\.id))
                let outcomeRows: [(name: String, ok: Bool, message: String)] = rows.map { p in
                    let ok = res.deleted_ids.contains(p.id)
                    let msg = ok ? "已删除" : (skipped.first(where: { $0.id == p.id })?.reason ?? "删除未确认")
                    return (p.name, ok, msg)
                }
                close()
                presentResult(.results("批量删除结果", outcomeRows))
            }
        } catch {
            guard store.connectionKey == capturedKey else { return nil }
            errorText = error.localizedDescription
            return errorText
        }
        await loadPage()
        store.refresh()
        return nil
    }

    /// These dialogs open at once and read their content themselves. While one is open, the click
    /// was a repeated one.
    func showCredentials(_ row: ProxyManagedRow) {
        guard store.windowModalView == nil else { return }
        presentModal(.credentials(row))
    }

    func showAccounts(_ row: ProxyManagedRow) {
        guard store.windowModalView == nil else { return }
        presentModal(.accounts(row))
    }

    func importJSON() async {
        let capturedKey = store.connectionKey
        let panel = NSOpenPanel()
        panel.allowedContentTypes = [.json]
        panel.allowsMultipleSelection = false
        guard panel.runModal() == .OK, let url = panel.url else { return }
        guard store.connectionKey == capturedKey else { return }
        errorText = ""
        messageText = ""
        do {
            let val = try await ProxyDataParser.readImport(url)
            guard store.connectionKey == capturedKey else { return }
            presentModal(.confirmImport(val))
        } catch {
            if store.connectionKey == capturedKey {
                errorText = error.localizedDescription
            }
        }
    }

    func submitImport(_ val: JSONValue) async {
        guard online, transfer.isEmpty else { return }
        let capturedKey = store.connectionKey
        transfer = "导入中…"
        errorText = ""
        messageText = ""
        defer { transfer = "" }
        do {
            let r: ProxyImportReply = try await RustBridge.shared.api(
                "POST",
                "/proxy-management/data",
                body: .object(["data": val])
            )
            guard store.connectionKey == capturedKey else { return }
            messageText = "新增 \(r.proxy_created) 个，复用 \(r.proxy_reused) 个，失败 \(r.proxy_failed) 个"
            if !r.errors.isEmpty {
                presentResult(.results(
                    "导入结果",
                    r.errors.map { ($0.name.isEmpty ? "代理" : $0.name, false, $0.message) }
                ))
            }
            await loadPage()
        } catch {
            if store.connectionKey == capturedKey {
                errorText = error.localizedDescription
            }
        }
    }

    func exportJSON(_ scope: ExportScope) async {
        let capturedKey = store.connectionKey
        if let reason = scope.staleReason(current: exportScope) {
            errorText = reason
            return
        }
        let panel = NSSavePanel()
        panel.allowedContentTypes = [.json]
        panel.nameFieldStringValue = "sub2api-proxies.json"
        guard panel.runModal() == .OK, let url = panel.url else { return }
        guard store.connectionKey == capturedKey, online, transfer.isEmpty else { return }
        if let reason = scope.staleReason(current: exportScope) {
            errorText = reason
            return
        }
        transfer = "导出中…"
        errorText = ""
        messageText = ""
        defer { transfer = "" }
        do {
            let raw: JSONValue = try await RustBridge.shared.api("GET", "/proxy-management/data?\(scope.request)")
            guard store.connectionKey == capturedKey else { return }
            let encoder = JSONEncoder()
            encoder.outputFormatting = [.prettyPrinted, .sortedKeys]
            let data = try encoder.encode(raw)
            try data.write(to: url, options: .atomic)
            messageText = "已导出"
        } catch {
            if store.connectionKey == capturedKey {
                errorText = error.localizedDescription
            }
        }
    }
}
