import SwiftUI

/// 起点确认 of one cycle: a typed instant, or the first collected request after a recharge.
/// Candidate lookups are debounced and numbered; an answer to an older question is dropped.
@MainActor
@Observable
final class SettlementStartModel {
    enum Method: String, CaseIterable, Sendable {
        case providedTime = "provided_time"
        case firstUsageAfter = "first_usage_after"

        var label: String {
            switch self {
            case .providedTime: return "直接填写精确时间"
            case .firstUsageAfter: return "充值后的首个请求"
            }
        }
    }

    let cycleId: Int
    private(set) var version: Int
    private(set) var value: String
    private(set) var method: Method = .providedTime
    private(set) var candidate: SettlementStartCandidate?
    private(set) var searching = false
    private(set) var confirming = false
    private(set) var error = ""

    private let initialValue: String
    @ObservationIgnored private let settlement: SettlementStore
    @ObservationIgnored private var ticket: UInt64 = 0
    @ObservationIgnored private var search: Task<Void, Never>?

    init(cycle: SettlementCycle, startLower: String?, settlement: SettlementStore) {
        cycleId = cycle.id
        version = cycle.version
        initialValue = SettlementFormat.inputTime(startLower ?? cycle.start)
        value = initialValue
        self.settlement = settlement
    }

    var busy: Bool { searching || confirming }
    var isDirty: Bool { value != initialValue || method != .providedTime || candidate != nil }

    /// Follows an edit of the cycle made elsewhere.
    func sync(version next: Int) {
        guard !confirming, next > version else { return }
        version = next
    }

    func setMethod(_ next: Method) {
        guard !confirming, next != method else { return }
        method = next
        restartSearch()
    }

    func setValue(_ next: String) {
        guard !confirming, next != value else { return }
        value = next
        restartSearch()
    }

    private func restartSearch() {
        cancelSearch()
        candidate = nil
        error = ""
        guard method == .firstUsageAfter, (try? SettlementFormat.isoFromInput(value)) != nil else { return }
        search = Task { [weak self] in
            try? await Task.sleep(for: .milliseconds(250))
            guard !Task.isCancelled else { return }
            await self?.findCandidate()
        }
    }

    private func cancelSearch() {
        search?.cancel()
        search = nil
        ticket &+= 1
        searching = false
    }

    func findCandidate() async {
        guard !confirming else { return }
        let after: String
        do {
            after = try SettlementFormat.isoFromInput(value)
        } catch {
            self.error = error.localizedDescription
            return
        }
        ticket &+= 1
        let current = ticket
        searching = true
        error = ""
        candidate = nil
        do {
            let found: SettlementStartCandidate = try await settlement.api.get(
                SettlementPath.cycleStartCandidate(cycleId),
                query: [URLQueryItem(name: "after", value: after)]
            )
            guard current == ticket else { return }
            candidate = found
        } catch {
            guard current == ticket else { return }
            self.error = error.localizedDescription
        }
        searching = false
    }

    /// Why the start cannot be confirmed yet; nil when it can.
    nonisolated static func blockReason(
        method: Method,
        value: String,
        candidate: SettlementStartCandidate?,
        busy: Bool
    ) -> String? {
        if busy { return "处理中…" }
        if (try? SettlementFormat.isoFromInput(value)) == nil { return "请填写有效的时间" }
        guard method == .firstUsageAfter else { return nil }
        guard let candidate else { return "请先查询首请求" }
        return candidate.usage == nil ? "充值时间后没有已采集请求" : nil
    }

    var blockReason: String? {
        Self.blockReason(method: method, value: value, candidate: candidate, busy: busy)
    }

    /// `first_usage_after` confirms exactly what the lookup returned.
    nonisolated static func confirmBody(
        method: Method,
        value: String,
        version: Int,
        candidate: SettlementStartCandidate?
    ) throws -> JSONValue {
        if method == .firstUsageAfter, let candidate, let usage = candidate.usage {
            return SettlementCycleRequests.startConfirm(
                version: candidate.version,
                start: try candidate.anchor ?? SettlementFormat.isoFromInput(value),
                method: method.rawValue,
                usageId: usage.id
            )
        }
        return SettlementCycleRequests.startConfirm(
            version: version,
            start: try SettlementFormat.isoFromInput(value),
            method: method.rawValue,
            usageId: nil
        )
    }

    /// Returns true once the start is confirmed and the affected resources were re-read.
    func confirm() async -> Bool {
        guard blockReason == nil else { return false }
        cancelSearch()
        confirming = true
        error = ""
        defer { confirming = false }
        do {
            let body = try Self.confirmBody(method: method, value: value, version: version, candidate: candidate)
            try await settlement.mutateVoid(
                .post,
                SettlementPath.cycleStartConfirm(cycleId),
                body: body,
                refreshing: settlement.ledgerResources
            )
            return true
        } catch {
            self.error = error.localizedDescription
            if SettlementStore.isConflict(error) {
                version = settlement.currentCycle(cycleId)?.version ?? version
                candidate = nil
                self.error += "（数据已更新，请重新核对起点）"
            }
            return false
        }
    }
}

/// The start confirmation fields, shared by the settle dialog and 确认起点. `actions` sit beside the lookup.
struct SettlementStartView<Actions: View>: View {
    var model: SettlementStartModel
    var disabled: Bool
    @ViewBuilder var actions: Actions

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            HStack(alignment: .top, spacing: 12) {
                SettlementField("确认方式") {
                    LinearSelect(
                        label: model.method.label,
                        accessibilityTitle: "确认方式",
                        expandWidth: true,
                        disabled: disabled || model.busy,
                        entries: SettlementStartModel.Method.allCases.map { method in
                            LinearMenuEntry(id: method.rawValue, title: method.label, checked: method == model.method) {
                                model.setMethod(method)
                            }
                        }
                    )
                }
                SettlementField(model.method == .firstUsageAfter ? "充值时间（北京时间）" : "精确起点（北京时间）") {
                    TrimmedEntryField(
                        value: model.value,
                        prompt: "YYYY-MM-DD HH:mm:ss",
                        font: DS.fontBody,
                        height: DS.controlHeight,
                        disabled: disabled || model.confirming,
                        onCommit: model.setValue
                    )
                }
            }
            if let candidate = model.candidate {
                Text(candidate.usage.map { "首请求：\(SettlementFormat.time($0.created_at))" } ?? "充值时间后没有已采集请求")
                    .font(DS.fontCompact)
                    .monospacedDigit()
                    .foregroundStyle(candidate.usage == nil ? DS.warn : DS.ink)
            }
            if !model.error.isEmpty {
                SettlementNotice(model.error, tone: .error)
            }
            if model.method == .firstUsageAfter || Actions.self != EmptyView.self {
                HStack(spacing: 8) {
                    if model.method == .firstUsageAfter {
                        Button("查询首请求") { Task { await model.findCandidate() } }
                            .buttonStyle(LinearButtonStyle(variant: .secondary, compact: true))
                            .disabled(disabled || model.busy)
                    }
                    actions
                }
            }
        }
    }
}

struct SettlementStartConfirmButton: View {
    var model: SettlementStartModel
    var disabled: Bool
    var compact = false
    var onConfirmed: @MainActor () -> Void

    var body: some View {
        Button(model.busy ? "处理中…" : "确认起点") {
            Task { if await model.confirm() { onConfirmed() } }
        }
        .buttonStyle(LinearButtonStyle(variant: .primary, compact: compact))
        .disabled(disabled || model.blockReason != nil)
        .help(model.blockReason ?? "")
    }
}

/// 确认起点 opened from a table row.
struct SettlementStartSheet: View {
    @Bindable var store: AppStore
    var name: String
    var start: String
    var dismiss: () -> Void
    @State private var model: SettlementStartModel

    init(
        cycle: SettlementCycle,
        startLower: String?,
        store: AppStore,
        settlement: SettlementStore,
        dismiss: @escaping () -> Void
    ) {
        self.store = store
        self.name = cycle.name
        self.start = cycle.start
        self.dismiss = dismiss
        self._model = State(initialValue: SettlementStartModel(
            cycle: cycle,
            startLower: startLower ?? cycle.start_lower,
            settlement: settlement
        ))
    }

    var body: some View {
        SettlementSheet(
            title: "确认起点",
            subtitle: name,
            width: 520,
            busy: model.confirming,
            dirty: model.isDirty,
            onClose: dismiss
        ) {
            SettlementNotice("当前估算 \(SettlementFormat.time(start))", tone: .hint)
            SettlementStartView(model: model, disabled: !store.state.online) { EmptyView() }
        } actions: {
            SettlementStartConfirmButton(model: model, disabled: !store.state.online) {
                store.showToast("起点已确认")
                dismiss()
            }
        }
    }
}
