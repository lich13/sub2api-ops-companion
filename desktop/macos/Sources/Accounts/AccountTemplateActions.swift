import SwiftUI

/// Keeps one request ID while the submitted content stays the same, so retrying after a lost
/// reply replays the same request instead of creating a second batch.
struct PendingBatchRequest: Equatable, Sendable {
    private(set) var content: JSONValue?
    private(set) var requestId: String = ""

    mutating func requestId(for nextContent: JSONValue) -> String {
        if content != nextContent || requestId.isEmpty {
            content = nextContent
            requestId = UUID().uuidString.replacingOccurrences(of: "-", with: "").lowercased()
        }
        return requestId
    }

    mutating func reset() {
        self = PendingBatchRequest()
    }
}

extension AccountTemplatesSheet {
    typealias TargetPreview = AccountTemplateTargetPreview.AccountEntry

    static func targetIds(targetAccounts: [Account]?, selectedAccountId: Int) -> [Int] {
        if let targetAccounts {
            var seen = Set<Int>()
            return targetAccounts.map(\.id).filter { seen.insert($0).inserted }
        }
        return selectedAccountId > 0 ? [selectedAccountId] : []
    }

    /// Every target must be read, and at least one must accept the template; the server reports the rest per item.
    static func isReady(targetIds: [Int], previews: [Int: TargetPreview]) -> Bool {
        !targetIds.isEmpty
            && targetIds.allSatisfy { previews[$0] != nil }
            && targetIds.contains { id in
                previews[id].map { $0.eligible && !$0.passthrough } ?? false
            }
    }

    static func isRunning(_ batch: OperationBatch?) -> Bool {
        batch?.items.contains { ["queued", "running", "checking"].contains($0.status) } ?? false
    }

    static func draftsOf(_ value: TemplatesHeader) -> [String: TemplateDraft] {
        var map: [String: TemplateDraft] = [:]
        for id in value.orderList {
            if let meta = value.metaMap[id], let prof = value.templates[id] {
                map[id] = TemplateDraft(name: meta.name, profile: prof)
            }
        }
        return map
    }

    /// Takes the drafts of `next`, keeping every other template's unsaved edits; only `changed`
    /// (the template just saved) is replaced by its stored value.
    static func mergedDrafts(
        current: [String: TemplateDraft],
        previous: TemplatesHeader?,
        next: TemplatesHeader,
        changed: String?
    ) -> [String: TemplateDraft] {
        var merged = draftsOf(next)
        let old = previous.map(draftsOf) ?? [:]
        for id in next.orderList where id != changed {
            if let draft = current[id], let original = old[id], draft != original {
                merged[id] = draft
            }
        }
        return merged
    }

    /// Request content without `request_id`; it also serves as the idempotency signature.
    static func applyContent(
        templateId: String,
        templateVersion: String,
        targetIds: [Int],
        previews: [Int: TargetPreview],
        clientId: String
    ) -> JSONValue {
        .object([
            "template_id": .string(templateId),
            "template_version": .string(templateVersion),
            "accounts": .array(targetIds.compactMap { id in
                previews[id].map { entry in
                    .object([
                        "account_id": .int(Int64(id)),
                        "expected_version": .string(entry.version),
                    ])
                }
            }),
            "client_id": .string(clientId.replacingOccurrences(of: "-", with: "")),
        ])
    }

    /// Reads the targets four at a time.
    static func readTargetPreviews(_ ids: [Int]) async -> (previews: [Int: TargetPreview], errors: [Int: String]) {
        var previews: [Int: TargetPreview] = [:]
        var errors: [Int: String] = [:]
        for start in stride(from: 0, to: ids.count, by: 4) {
            let chunk = Array(ids[start..<min(start + 4, ids.count)])
            await withTaskGroup(of: (Int, Result<AccountTemplateTargetPreview, Error>).self) { group in
                for id in chunk {
                    group.addTask {
                        do {
                            let reply: AccountTemplateTargetPreview = try await RustBridge.shared.api(
                                "GET", "/account-templates?account_id=\(id)"
                            )
                            return (id, .success(reply))
                        } catch {
                            return (id, .failure(error))
                        }
                    }
                }
                for await (id, result) in group {
                    switch result {
                    case .success(let reply):
                        if let entry = reply.account {
                            previews[id] = entry
                        } else {
                            errors[id] = "账号配置读取失败"
                        }
                    case .failure(let err):
                        let message = err.localizedDescription
                        errors[id] = message.isEmpty ? "账号配置读取失败" : message
                    }
                }
            }
            if Task.isCancelled { break }
        }
        return (previews, errors)
    }

    func accept(_ value: TemplatesHeader, changed: String? = nil) {
        drafts = Self.mergedDrafts(current: drafts, previous: saved, next: value, changed: changed)
        saved = value
        if value.templates[selectedTemplateId] == nil {
            selectedTemplateId = value.orderList.first ?? ""
        }
    }

    func readTemplates() async {
        guard store.state.online else { return }
        let capturedKey = store.connectionKey
        busy = true
        error = ""
        defer {
            if store.connectionKey == capturedKey {
                busy = false
            }
        }
        do {
            let loaded: TemplatesHeader = try await RustBridge.shared.api("GET", "/account-templates")
            guard !Task.isCancelled, store.connectionKey == capturedKey else { return }
            accept(loaded)
        } catch {
            guard !Task.isCancelled, store.connectionKey == capturedKey else { return }
            self.error = error.localizedDescription.isEmpty ? "模板读取失败" : error.localizedDescription
        }
    }

    func readAccountPreviews() async {
        guard store.state.online else { return }
        let capturedKey = store.connectionKey
        let ids = targetIds
        previewSeq &+= 1
        let capturedSeq = previewSeq
        previews = [:]
        previewErrors = [:]
        guard !ids.isEmpty else { return }
        let (next, failures) = await Self.readTargetPreviews(ids)
        guard !Task.isCancelled, store.connectionKey == capturedKey, previewSeq == capturedSeq else { return }
        previews = next
        previewErrors = failures
    }

    func reloadAll() async {
        async let templatesRead: Void = readTemplates()
        await readAccountPreviews()
        await templatesRead
    }

    func mutateTemplate(method: String, id: String?) async {
        guard let currentSaved = saved, !busy, store.state.online else { return }
        let draftValue = id.flatMap { drafts[$0] } ?? creating
        if method != "DELETE" {
            let trimmedName = draftValue?.name.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
            if trimmedName.isEmpty || trimmedName.count > 40 {
                error = "模板名称需为 1–40 个字符"
                return
            }
            if let prof = draftValue?.profile {
                let invalid = ModelProfileReply.validate(prof)
                if !invalid.isEmpty {
                    error = invalid
                    return
                }
            }
        }
        let capturedKey = store.connectionKey
        busy = true
        error = ""
        defer {
            if store.connectionKey == capturedKey {
                busy = false
            }
        }
        var payload: [String: JSONValue] = [
            "expected_version": .string(currentSaved.version),
        ]
        if method != "DELETE", let draftValue {
            payload["name"] = .string(draftValue.name.trimmingCharacters(in: .whitespacesAndNewlines))
            payload["whitelist"] = .array(draftValue.profile.whitelist.map(JSONValue.string))
            payload["mappings"] = .array(draftValue.profile.mappings.map {
                .object(["source": .string($0.source), "target": .string($0.target)])
            })
        }
        do {
            let path = id.map { "/account-templates/\($0)" } ?? "/account-templates"
            let updated: TemplatesHeader = try await RustBridge.shared.api(method, path, body: .object(payload))
            guard store.connectionKey == capturedKey else { return }
            let previousIds = Set(currentSaved.orderList)
            accept(updated, changed: id)
            if method == "POST" {
                if let createdId = updated.orderList.first(where: { !previousIds.contains($0) }) {
                    selectedTemplateId = createdId
                }
                creating = nil
            }
            if method == "DELETE" {
                deleteId = nil
            }
            store.showToast(method == "DELETE" ? "模板已删除" : "模板已保存")
        } catch {
            guard store.connectionKey == capturedKey else { return }
            self.error = error.localizedDescription
        }
    }

    func applySelectedTemplate(saved: TemplatesHeader) async {
        let ids = targetIds
        guard !busy, store.state.online, !selectedTemplateId.isEmpty, !Self.isRunning(batch),
              Self.isReady(targetIds: ids, previews: previews)
        else { return }
        let capturedKey = store.connectionKey
        let content = Self.applyContent(
            templateId: selectedTemplateId,
            templateVersion: saved.template_versions?[selectedTemplateId] ?? saved.version,
            targetIds: ids,
            previews: previews,
            clientId: store.operations.clientId()
        )
        let requestId = pendingRequest.requestId(for: content)
        var body = content.objectValue ?? [:]
        body["request_id"] = .string(requestId)
        busy = true
        error = ""
        defer {
            if store.connectionKey == capturedKey {
                busy = false
            }
        }
        do {
            let initial: OperationBatch = try await RustBridge.shared.api("POST", "/account-templates/apply", body: .object(body))
            guard store.connectionKey == capturedKey else { return }
            busy = false
            batchError = ""
            acceptBatch(initial)
        } catch {
            guard store.connectionKey == capturedKey else { return }
            self.error = error.localizedDescription.isEmpty ? "模板应用失败" : error.localizedDescription
        }
    }

    func acceptBatch(_ value: OperationBatch) {
        batch = value
        let ids = Set(value.items.map(\.id))
        store.operations.setOperations(value.items + store.operations.rows.filter { !ids.contains($0.id) })
        if !Self.isRunning(value) {
            store.refresh()
        }
        if Self.allCompleted(value) {
            store.showToast("模板已应用")
            // Edits made while the batch ran stay on screen with the result instead of closing with the dialog.
            if Self.closesAfterApply(value, busy: busy, hasUnsavedChanges: dirtyAny) {
                onClose()
            }
        }
    }

    static func allCompleted(_ batch: OperationBatch) -> Bool {
        !batch.items.isEmpty && batch.items.allSatisfy { $0.status == "completed" }
    }

    static func closesAfterApply(_ batch: OperationBatch, busy: Bool, hasUnsavedChanges: Bool) -> Bool {
        allCompleted(batch) && !busy && !hasUnsavedChanges
    }

    /// Follows a running batch until it settles; a failed read stops here and waits for a retry.
    func followBatch() async {
        guard let current = batch, Self.isRunning(current), store.state.online, batchError.isEmpty else { return }
        let capturedKey = store.connectionKey
        do {
            _ = try await store.operations.followBatch(initial: current) { updated in
                guard !Task.isCancelled, store.connectionKey == capturedKey, batch?.batch_id == updated.batch_id else { return }
                acceptBatch(updated)
            }
        } catch is CancellationError {
            return
        } catch {
            guard !Task.isCancelled, store.connectionKey == capturedKey, batch?.batch_id == current.batch_id else { return }
            batchError = error.localizedDescription.isEmpty ? "批次读取失败" : error.localizedDescription
        }
    }

    func readBatch() async {
        guard let current = batch, store.state.online else { return }
        let capturedKey = store.connectionKey
        do {
            let reply: OperationListReply = try await RustBridge.shared.api(
                "GET", "/account-operations?batch_id=\(current.batch_id)"
            )
            guard store.connectionKey == capturedKey, batch?.batch_id == current.batch_id else { return }
            batchError = ""
            acceptBatch(OperationBatch(batch_id: current.batch_id, items: reply.items, pending: reply.pending))
        } catch {
            guard store.connectionKey == capturedKey, batch?.batch_id == current.batch_id else { return }
            batchError = error.localizedDescription.isEmpty ? "批次读取失败" : error.localizedDescription
        }
    }
}
