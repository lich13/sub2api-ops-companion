import SwiftUI

extension PrioritiesPageView {
    @discardableResult
    func moveItem(platform: String, id: Int, targetIndex: Int) -> Bool {
        guard let grp = platforms.first(where: { $0.platform == platform }) else { return false }
        let existing = drafts[platform]
        let editing = isEditingPlatform(grp, draft: existing)
        guard let nextDraft = PriorityDraftLogic.applyMove(
            existing: existing,
            group: grp,
            id: id,
            targetIndex: targetIndex,
            editing: editing
        ) else {
            return false
        }
        history[platform, default: []].append(existing)
        drafts[platform] = nextDraft
        notices[platform] = ""
        requests.removeValue(forKey: platform)
        return true
    }

    func undoDraft(platform: String) {
        guard var stack = history[platform], !stack.isEmpty else { return }
        let prev = stack.removeLast()
        history[platform] = stack
        if let prev {
            drafts[platform] = prev
        } else {
            drafts.removeValue(forKey: platform)
        }
        requests.removeValue(forKey: platform)
    }

    private func showTransientResult(platform: String, message: String, completed: Bool) {
        resultTasks[platform]?.cancel()
        let note = ResultNote(message: message, completed: completed)
        results[platform] = note
        resultTasks[platform] = Task { @MainActor in
            try? await Task.sleep(for: .seconds(3))
            guard !Task.isCancelled else { return }
            if results[platform] == note {
                results.removeValue(forKey: platform)
            }
            resultTasks.removeValue(forKey: platform)
        }
    }

    /// Shows a finished task's result once and reloads the list and the snapshot.
    private func finishTask(_ task: PriorityTask, loaded: PriorityViewEnvelope? = nil) async throws {
        let capturedKey = store.connectionKey
        guard !completedTaskIds.contains(task.id) else { return }
        var next = loaded
        if next == nil {
            let seq = supersedeReads()
            let fetched: PriorityViewEnvelope = try await RustBridge.shared.api("GET", "/account-priorities?schema=2")
            if readSeq == seq { next = fetched }
        }
        guard store.connectionKey == capturedKey, !completedTaskIds.contains(task.id) else { return }
        completedTaskIds.insert(task.id)
        view = next ?? view?.updatingTask(task)
        showTransientResult(
            platform: task.platform,
            message: Self.taskResultMessage(task),
            completed: task.status == "completed"
        )
        store.refresh()
    }

    /// Drops the replies of the reads still on their way: what is shown from here on is newer.
    @discardableResult
    private func supersedeReads() -> UInt64 {
        readSeq &+= 1
        loading = false
        return readSeq
    }

    func readPriorities(repreparePlatform: String? = nil) async {
        guard store.state.online else { return }
        let capturedKey = store.connectionKey
        let previousTask = view?.active_task
        let seq = supersedeReads()
        loading = true
        error = ""
        defer {
            if readSeq == seq { loading = false }
        }
        do {
            let loaded: PriorityViewEnvelope = try await RustBridge.shared.api("GET", "/account-priorities?schema=2")
            guard store.connectionKey == capturedKey, readSeq == seq else { return }
            if let finished = loaded.finishedTask(previous: previousTask) {
                try await finishTask(finished, loaded: loaded)
                guard store.connectionKey == capturedKey else { return }
            }
            view = loaded
            if let rep = repreparePlatform {
                let group = loaded.platforms.first(where: { $0.platform == rep })
                let previous = drafts[rep]
                var task = group?.last_task
                if previous == nil, let summary = task {
                    task = try await RustBridge.shared.api("GET", "/account-priority-orders/\(summary.id)?schema=2")
                    guard store.connectionKey == capturedKey else { return }
                }
                let prepared = PriorityDraftLogic.reprepare(previous: previous, group: group, task: task)
                if let draft = prepared.draft {
                    drafts[rep] = draft
                } else {
                    drafts.removeValue(forKey: rep)
                }
                history[rep] = []
                requests.removeValue(forKey: rep)
                notices[rep] = prepared.notice
            }
        } catch {
            guard store.connectionKey == capturedKey, readSeq == seq else { return }
            self.error = error.localizedDescription
        }
    }

    func updateParallelism(group: PriorityPlatformGroup, next: Int) async {
        guard !isBusy, !loading else { return }
        let capturedKey = store.connectionKey
        let clamped = max(1, min(8, next))
        settingParallelism = group.platform
        error = ""
        defer {
            if store.connectionKey == capturedKey {
                settingParallelism = ""
            }
        }
        do {
            let updated: PriorityViewEnvelope = try await RustBridge.shared.api(
                "PUT",
                "/account-priorities?schema=2",
                body: .object([
                    "platform": .string(group.platform),
                    "parallelism": .int(Int64(clamped)),
                    "expected_version": .string(group.version),
                ])
            )
            guard store.connectionKey == capturedKey else { return }
            supersedeReads()
            view = updated
        } catch {
            guard store.connectionKey == capturedKey else { return }
            self.error = error.localizedDescription
        }
    }

    func applyOrder(group: PriorityPlatformGroup, ids: [Int], targets: [Int], parallelism: Int, expectedVersion: String) async {
        guard !loading else { return }
        let capturedKey = store.connectionKey
        let platform = group.platform
        submittingPlatform = platform
        error = ""
        defer {
            if store.connectionKey == capturedKey {
                submittingPlatform = ""
            }
        }
        var fields: [String: JSONValue] = [
            "platform": .string(platform),
            "ordered_account_ids": .array(ids.map { .int(Int64($0)) }),
            "parallelism": .int(Int64(parallelism)),
            "expected_version": .string(expectedVersion),
        ]
        if parallelism > 1 {
            fields["target_priorities"] = .array(targets.map { .int(Int64($0)) })
        }
        let request = IdempotentRequest.reusing(
            requests[platform],
            signature: IdempotentRequest.signature(of: .object(fields))
        )
        requests[platform] = request
        var body = fields
        body["request_id"] = .string(request.id)
        body["client_id"] = .string(store.operations.clientId())
        do {
            let task: PriorityTask = try await RustBridge.shared.api("POST", "/account-priority-orders?schema=2", body: .object(body))
            guard store.connectionKey == capturedKey else { return }
            supersedeReads()
            view = view?.updatingTask(task)
            drafts.removeValue(forKey: platform)
            history[platform] = []
            requests.removeValue(forKey: platform)
            if !task.isPending {
                try await finishTask(task)
            }
        } catch {
            guard store.connectionKey == capturedKey else { return }
            self.error = error.localizedDescription
        }
    }

    func pollActiveTask(id: String) async {
        let capturedKey = store.connectionKey
        var failures = 0
        var step = 0
        let delays = OperationStore.adaptivePollDelaysMs
        while !Task.isCancelled
            && store.state.online
            && store.connectionKey == capturedKey
            && isPollingVisible
        {
            let delayMs: Int
            if failures > 0 {
                delayMs = min(4, 1 << min(failures, 2)) * 1000
            } else {
                delayMs = delays[min(step, delays.count - 1)]
                step += 1
            }
            try? await Task.sleep(for: .milliseconds(delayMs))
            guard !Task.isCancelled,
                  store.state.online,
                  store.connectionKey == capturedKey,
                  isPollingVisible
            else { return }
            do {
                let next: PriorityTask = try await RustBridge.shared.api("GET", "/account-priority-orders/\(id)?schema=2&details=0")
                guard !Task.isCancelled, store.connectionKey == capturedKey else { return }
                failures = 0
                self.error = ""
                if !next.isPending {
                    try await finishTask(next)
                    return
                }
                view = view?.updatingTask(next)
            } catch is CancellationError {
                return
            } catch {
                guard !Task.isCancelled, store.connectionKey == capturedKey else { return }
                failures += 1
                self.error = error.localizedDescription
            }
        }
    }

    func cancelTask(_ task: PriorityTask) async {
        guard store.state.online, task.isPending else { return }
        let capturedKey = store.connectionKey
        do {
            let updated: PriorityTask = try await RustBridge.shared.api("POST", "/account-priority-orders/\(task.id)/cancel?schema=2", body: .object([:]))
            guard store.connectionKey == capturedKey else { return }
            view = view?.updatingTask(updated)
            if !updated.isPending {
                try await finishTask(updated)
            }
        } catch {
            guard store.connectionKey == capturedKey else { return }
            self.error = error.localizedDescription
        }
    }
}
