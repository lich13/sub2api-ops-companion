import AppKit
import SwiftUI
import UniformTypeIdentifiers

/// The page of the IP list on screen. A reply is dropped once a newer request has started.
@MainActor
@Observable
final class ProxyListModel {
    private(set) var pageData: ProxyManagedPage = .empty
    private(set) var loading = false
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
            if reply.pages == 0 || query.page <= reply.pages { pageData = reply }
            return reply
        } catch {
            guard generation == captured, !Task.isCancelled else { return nil }
            throw error
        }
    }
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

    func toggleRowStatus(_ row: ProxyManagedRow) async {
        guard online, busyLabel.isEmpty else { return }
        let capturedKey = store.connectionKey
        busyLabel = "status"
        defer {
            if store.connectionKey == capturedKey { busyLabel = "" }
        }
        do {
            let nextStatus = row.status == "active" ? "inactive" : "active"
            try await RustBridge.shared.apiVoid(
                "PUT",
                "/proxy-management/\(row.id)",
                body: .object(["status": .string(nextStatus)])
            )
            guard store.connectionKey == capturedKey else { return }
            messageText = "状态已更新"
            await loadPage()
            store.refresh()
        } catch {
            if store.connectionKey == capturedKey {
                errorText = error.localizedDescription
            }
        }
    }

    func runDiagnose(rows: [ProxyManagedRow], quality: Bool) async {
        guard online, busyLabel.isEmpty else { return }
        let capturedKey = store.connectionKey
        busyLabel = quality ? "quality" : "test"
        defer {
            if store.connectionKey == capturedKey { busyLabel = "" }
        }
        if quality, rows.count == 1, let row = rows.first {
            do {
                let q: ProxyQualityResult = try await RustBridge.shared.api("POST", "/proxies/\(row.id)/quality-check")
                guard store.connectionKey == capturedKey else { return }
                qualityById[row.id] = q
                presentModal(.quality(row, q))
                await loadPage()
                return
            } catch {
                guard store.connectionKey == capturedKey else { return }
                presentModal(.results("质量检测结果", [(row.name, false, error.localizedDescription)]))
                await loadPage()
                return
            }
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
            presentModal(.results(quality ? "质量检测结果" : "连接测试结果", out))
        } else if let first = out.first {
            messageText = first.message
        }
        await loadPage()
    }

    func deleteRows(_ rows: [ProxyManagedRow]) async {
        guard online else { return }
        let capturedKey = store.connectionKey
        busyLabel = "delete"
        defer {
            if store.connectionKey == capturedKey { busyLabel = "" }
        }
        do {
            if rows.count == 1 {
                try await RustBridge.shared.apiVoid("DELETE", "/proxy-management/\(rows[0].id)")
                guard store.connectionKey == capturedKey else { return }
                selectedIds.remove(rows[0].id)
                dismissCurrentModal()
                messageText = "已删除"
            } else {
                let res: DeleteProxyBatchReply = try await RustBridge.shared.api(
                    "POST",
                    "/proxy-management/batch-delete",
                    body: .object(["ids": .array(rows.map { .int(Int64($0.id)) })])
                )
                guard store.connectionKey == capturedKey else { return }
                let skipped = res.skipped
                selectedIds = Set(skipped.map(\.id))
                let outcomeRows: [(name: String, ok: Bool, message: String)] = rows.map { p in
                    let ok = res.deleted_ids.contains(p.id)
                    let msg = ok ? "已删除" : (skipped.first(where: { $0.id == p.id })?.reason ?? "删除未确认")
                    return (p.name, ok, msg)
                }
                presentModal(.results("批量删除结果", outcomeRows))
            }
            await loadPage()
            store.refresh()
        } catch {
            if store.connectionKey == capturedKey {
                errorText = error.localizedDescription
            }
        }
    }

    func showCredentials(_ row: ProxyManagedRow) async {
        let capturedKey = store.connectionKey
        do {
            let cred: ProxyCredentialsDTO = try await RustBridge.shared.api("GET", "/proxy-management/\(row.id)/credentials")
            guard store.connectionKey == capturedKey, store.state.online else { return }
            credentialsModalToken = presentModal(.credentials(row, cred))
        } catch {
            if store.connectionKey == capturedKey {
                errorText = error.localizedDescription
            }
        }
    }

    func showAccounts(_ row: ProxyManagedRow) async {
        let capturedKey = store.connectionKey
        do {
            let list: [AccountIdentity] = try await RustBridge.shared.api("GET", "/proxy-management/\(row.id)/accounts")
            guard store.connectionKey == capturedKey else { return }
            presentModal(.accounts(row, list))
        } catch {
            if store.connectionKey == capturedKey {
                errorText = error.localizedDescription
            }
        }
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
        guard online, busyLabel.isEmpty else { return }
        let capturedKey = store.connectionKey
        busyLabel = "import"
        errorText = ""
        messageText = ""
        defer {
            if store.connectionKey == capturedKey { busyLabel = "" }
        }
        do {
            let r: ProxyImportReply = try await RustBridge.shared.api(
                "POST",
                "/proxy-management/data",
                body: .object(["data": val])
            )
            guard store.connectionKey == capturedKey else { return }
            messageText = "新增 \(r.proxy_created) 个，复用 \(r.proxy_reused) 个，失败 \(r.proxy_failed) 个"
            if !r.errors.isEmpty {
                presentModal(.results(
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
        guard store.connectionKey == capturedKey, online, busyLabel.isEmpty else { return }
        if let reason = scope.staleReason(current: exportScope) {
            errorText = reason
            return
        }
        busyLabel = "export"
        errorText = ""
        messageText = ""
        defer {
            if store.connectionKey == capturedKey { busyLabel = "" }
        }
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
