import Foundation
import Observation

/// Keeps a settlement preview in step with what is being settled.
///
/// Every run is numbered: an answer that arrives after the input changed is dropped. Typing an
/// end time waits 300 ms, every other change reads at once. While paused nothing is requested
/// and the last request runs on resume.
@MainActor
@Observable
final class SettlementAutoPreview {
    struct Request: Equatable, Sendable {
        var ids: [Int]
        var expenseIds: [Int]
        /// UTC instant; nil while the entered end time is incomplete.
        var end: String?
        /// Versions of the cycles, periods and expenses involved.
        var revision: [Int]
    }

    /// The answer to the current request; nil while it is being read or failed.
    private(set) var preview: SettlementPreview?
    /// The last answer, kept on screen while a newer one is read.
    private(set) var lastPreview: SettlementPreview?
    private(set) var loading = true
    private(set) var error = ""

    @ObservationIgnored var onResult: (() -> Void)?
    @ObservationIgnored private let api: SettlementAPI
    @ObservationIgnored private let debounce: Duration
    @ObservationIgnored private var request: Request?
    @ObservationIgnored private var ticket: UInt64 = 0
    @ObservationIgnored private var task: Task<Void, Never>?
    @ObservationIgnored private var paused = false

    init(api: SettlementAPI, debounce: Duration = .milliseconds(300)) {
        self.api = api
        self.debounce = debounce
    }

    func update(_ next: Request) {
        guard next != request else { return }
        var previous = request
        previous?.end = next.end
        let onlyEndChanged = previous == next
        request = next
        run(after: onlyEndChanged ? debounce : .zero)
    }

    /// Calculates again for the same request; the server fetches upstream records anew.
    func refresh() {
        run(after: .zero)
    }

    func pause() {
        paused = true
        if loading { cancel() }
    }

    func resume() {
        paused = false
        if loading { run(after: .zero) }
    }

    private func cancel() {
        ticket &+= 1
        task?.cancel()
        task = nil
    }

    private func run(after delay: Duration) {
        cancel()
        preview = nil
        error = ""
        guard let request else { return }
        guard let end = request.end else {
            loading = false
            error = "请填写有效的结束时间"
            return
        }
        loading = true
        guard !paused else { return }
        let current = ticket
        task = Task { [weak self] in
            if delay > .zero {
                try? await Task.sleep(for: delay)
                guard !Task.isCancelled else { return }
            }
            await self?.read(request, end: end, ticket: current)
        }
    }

    private func read(_ request: Request, end: String, ticket current: UInt64) async {
        guard current == ticket else { return }
        do {
            let result: SettlementPreview = try await api.send(
                .post,
                SettlementPath.previews,
                body: SettlementCycleRequests.preview(ids: request.ids, expenseIds: request.expenseIds, end: end)
            )
            guard current == ticket else { return }
            preview = result
            lastPreview = result
        } catch {
            guard current == ticket else { return }
            self.error = error.localizedDescription
        }
        loading = false
        onResult?()
    }
}

/// What a settlement covers: the selection widened to whole account groups, with the newest
/// copy of every cycle and period from the shared data and the last preview.
struct SettlementSettleScope: Equatable {
    var ids: [Int]
    var cycles: [SettlementCycle]
    var groups: [SettlementVendorPeriod]
    /// Periods that may be renewed: the group is not archived and has no later period.
    var renewableGroups: Set<Int>

    /// An account group settles as a whole, so one selected member selects every member.
    nonisolated static func expand(_ ids: [Int], periods: [SettlementVendorPeriod]) -> [Int] {
        var selected = Set(ids)
        for period in periods where period.status == "open" {
            let members = period.members?.map(\.id) ?? period.member_ids ?? []
            if members.contains(where: selected.contains) { selected.formUnion(members) }
        }
        return selected.sorted()
    }

    nonisolated static func build(
        requested: [Int],
        vendors: [SettlementVendor],
        cycles known: [Int: SettlementCycle],
        preview: SettlementPreview?,
        name: (Int) -> String?
    ) -> SettlementSettleScope {
        let periods = vendors.flatMap(\.periods)
        let ids = expand(requested, periods: periods)
        var merged: [Int: SettlementCycle] = [:]
        for id in ids { merged[id] = known[id] }
        for calculation in preview?.cycles ?? [] {
            var cycle = calculation.cycle
            if let current = merged[cycle.id] {
                guard current.version <= cycle.version else { continue }
                if current.isAccountDeleted { cycle.account_deleted = true }
            }
            merged[cycle.id] = cycle
        }
        for (id, cycle) in merged {
            if let current = name(cycle.account_id) { merged[id]?.name = current }
        }

        var groups: [Int: SettlementVendorPeriod] = [:]
        for period in periods where period.status == "open" {
            if period.members?.contains(where: { ids.contains($0.id) }) == true { groups[period.id] = period }
        }
        for calculation in preview?.cycles ?? [] {
            guard var period = calculation.vendor_period else { continue }
            if let current = groups[period.id] {
                guard current.version <= period.version else { continue }
                // A calculation reports its own cutoff as `end` and leaves these out.
                period.end = current.end
                period.start_mode = current.start_mode
                period.members = current.members
                period.creditor_name = current.creditor_name
                period.manual_basis = period.manual_basis ?? current.manual_basis
            }
            groups[period.id] = period
        }
        let archived = Set(vendors.filter { $0.archived_at != nil }.map(\.id))
        let renewable = groups.values.filter { group in
            !archived.contains(group.vendor_id)
                && !periods.contains { $0.vendor_id == group.vendor_id && $0.id > group.id }
        }
        return SettlementSettleScope(
            ids: ids,
            cycles: merged.values.sorted { $0.id < $1.id },
            groups: groups.values.sorted { $0.id < $1.id },
            renewableGroups: Set(renewable.map(\.id))
        )
    }

    func cycle(_ id: Int) -> SettlementCycle? { cycles.first { $0.id == id } }
    func members(of periodId: Int) -> [SettlementCycle] { cycles.filter { $0.vendor_period_id == periodId } }
    func liveMembers(of periodId: Int) -> [SettlementCycle] {
        members(of: periodId).filter { !$0.isAccountDeleted }
    }
    /// Cycles outside every group, each with a bill of its own.
    var independent: [SettlementCycle] { cycles.filter { $0.vendor_period_id == nil } }

    /// Beijing text of the one end all selected periods share, otherwise the current time.
    func defaultEnd(now: Date) -> String {
        let ends = Set(cycles.compactMap { $0.bill_end ?? $0.end } + groups.compactMap { $0.bill_end ?? $0.end })
        guard ends.count == 1, let end = ends.first else {
            return BeijingTime.formatBeijingDateTime(now)
        }
        return SettlementFormat.inputTime(end)
    }
}

/// 续期, 整组续费 and 删除账号 choices. An account cannot be both renewed and deleted.
struct SettlementSettleChoices: Equatable {
    typealias Renewal = SettlementCycleRequests.Renewal

    var renewals: [Int: Renewal] = [:]
    /// By period id.
    var groupRenewals: [Int: Renewal] = [:]
    /// Cycle ids whose account is deleted upstream after settling.
    private(set) var deleteIds: Set<Int> = []

    mutating func setRenewal(_ cycle: SettlementCycle, _ on: Bool) {
        guard on else {
            renewals[cycle.id] = nil
            return
        }
        renewals[cycle.id] = Renewal(
            cost: SettlementFormat.costInput(cycle.cost_fen ?? 0),
            creditorId: cycle.creditor_id
        )
        deleteIds.remove(cycle.id)
    }

    /// `peers` are the live members of the cycle's group; deleting the last of them ends the group renewal.
    mutating func setDeletion(_ cycle: SettlementCycle, _ on: Bool, peers: [SettlementCycle]) {
        guard on else {
            deleteIds.remove(cycle.id)
            return
        }
        deleteIds.insert(cycle.id)
        if let periodId = cycle.vendor_period_id {
            if peers.allSatisfy({ deleteIds.contains($0.id) }) { groupRenewals[periodId] = nil }
        } else {
            renewals[cycle.id] = nil
        }
    }

    func deletesWholeGroup(_ live: [SettlementCycle]) -> Bool {
        !live.isEmpty && live.allSatisfy { deleteIds.contains($0.id) }
    }

    mutating func setGroupRenewal(_ period: SettlementVendorPeriod, _ on: Bool, live: [SettlementCycle]) {
        guard on else {
            groupRenewals[period.id] = nil
            return
        }
        groupRenewals[period.id] = Renewal(
            cost: SettlementFormat.costInput(period.cost_fen),
            creditorId: period.creditor_id
        )
        if deletesWholeGroup(live) { deleteIds.subtract(live.map(\.id)) }
    }

    mutating func setGroupDeletion(_ period: SettlementVendorPeriod, _ on: Bool, live: [SettlementCycle]) {
        guard on else {
            deleteIds.subtract(live.map(\.id))
            return
        }
        deleteIds.formUnion(live.map(\.id))
        groupRenewals[period.id] = nil
    }
}

/// The choices that still apply to the current scope, ready to confirm and to send.
struct SettlementSettlePlan: Equatable {
    struct CycleRenewal: Equatable {
        var cycle: SettlementCycle
        var renewal: SettlementCycleRequests.Renewal
    }

    struct GroupRenewal: Equatable {
        var period: SettlementVendorPeriod
        var renewal: SettlementCycleRequests.Renewal
        /// Members left once the chosen accounts are deleted.
        var remaining: Int
    }

    var renewals: [CycleRenewal]
    var groupRenewals: [GroupRenewal]
    var deletions: [SettlementCycle]
    var hasGroups: Bool

    init(scope: SettlementSettleScope, choices: SettlementSettleChoices) {
        renewals = scope.independent.compactMap { cycle in
            guard !cycle.isAccountDeleted, let renewal = choices.renewals[cycle.id] else { return nil }
            return CycleRenewal(cycle: cycle, renewal: renewal)
        }
        groupRenewals = scope.groups.compactMap { period in
            guard scope.renewableGroups.contains(period.id), let renewal = choices.groupRenewals[period.id] else {
                return nil
            }
            let remaining = scope.liveMembers(of: period.id).filter { !choices.deleteIds.contains($0.id) }
            return GroupRenewal(period: period, renewal: renewal, remaining: remaining.count)
        }
        deletions = scope.cycles.filter { !$0.isAccountDeleted && choices.deleteIds.contains($0.id) }
        hasGroups = !scope.groups.isEmpty
    }

    var validationError: String? {
        let costs = renewals.map(\.renewal.cost) + groupRenewals.map(\.renewal.cost)
        if !costs.allSatisfy(SettlementFormat.isAmount) { return "续期成本最多保留两位小数" }
        if groupRenewals.contains(where: { $0.remaining == 0 }) { return "没有可续费成员，请取消整组续费" }
        return nil
    }

    func body(previewId: String) -> JSONValue {
        SettlementCycleRequests.settlement(
            previewId: previewId,
            renewals: renewals.map { ($0.cycle.id, $0.renewal) },
            groupRenewals: hasGroups
                ? groupRenewals.map { ($0.period.id, $0.period.version, $0.renewal) }
                : nil,
            deleteIds: deletions.map(\.id)
        )
    }
}

/// Whether a preview can be settled, always by the server's own `can_settle`.
enum SettlementSettleGate {
    /// Why 确认结算 is unavailable; nil when it can be pressed. A settlement whose outcome is
    /// Settling uses the confirmed basis, so a changed one has to be confirmed or dropped first.
    nonisolated static let draftBlock = "请先预览并确认已修改的计费依据"

    /// unknown may be sent again as it was, whatever the preview says by now.
    nonisolated static func blockReason(
        busy: Bool,
        hasBillDraft: Bool,
        retrying: Bool,
        loading: Bool,
        preview: SettlementPreview?,
        error: String
    ) -> String? {
        if busy { return "结算中…" }
        if hasBillDraft { return draftBlock }
        if retrying { return nil }
        if loading { return "正在核算分摊…" }
        guard let preview else { return error.isEmpty ? "请先完成核算" : error }
        return isSettleable(preview) ? nil : "请先确认起点、成本或账单"
    }

    nonisolated static func isSettleable(_ preview: SettlementPreview) -> Bool {
        preview.cycles.allSatisfy { $0.can_settle != false }
            && (preview.expenses ?? []).allSatisfy { $0.can_settle != false }
    }

    /// Every item the server refuses to settle, with the reasons it gave.
    nonisolated static func blockers(_ preview: SettlementPreview?, name: (SettlementCycle) -> String) -> [String] {
        var lines: [String] = []
        for calculation in preview?.cycles ?? [] where calculation.can_settle == false {
            let title = calculation.vendor_period?.name ?? name(calculation.cycle)
            let line = "\(title)：\(reasons(calculation).joined(separator: "；"))"
            if !lines.contains(line) { lines.append(line) }
        }
        for expense in preview?.expenses ?? [] where expense.can_settle == false {
            lines.append("\(expense.expense.name)：暂不能出单")
        }
        return lines
    }

    nonisolated static func reasons(_ calculation: SettlementCalculation) -> [String] {
        var reasons: [String] = []
        let candidates = [
            calculation.start_warning,
            calculation.cost_warning ?? upstreamBlock(calculation),
        ] + (calculation.coverage_warnings ?? []).map { Optional($0.warning) }
        for case let reason? in candidates where !reasons.contains(reason) {
            reasons.append(reason)
        }
        if reasons.isEmpty {
            reasons.append(calculation.allocation_pending == true ? "待账单拆分" : "请先确认起点、成本或账单")
        }
        return reasons
    }

    /// Upstream records decide the split only without a bill and outside a group.
    nonisolated static func upstreamBlock(_ calculation: SettlementCalculation) -> String? {
        guard calculation.bill == nil, calculation.vendor_period == nil else { return nil }
        return SettlementFormat.upstreamBlockingMessage(calculation.upstream)
    }

    /// The server refuses an expired preview, so it is calculated again before asking to confirm.
    nonisolated static func isExpired(_ preview: SettlementPreview, now: Date) -> Bool {
        guard let expiry = BeijingTime.parseISO(preview.expires_at) else { return false }
        return expiry <= now
    }
}

/// Reply of `POST /settlements`, as far as the dialog reads it.
struct SettlementSettleReply: Decodable, Sendable {
    struct Deletion: Decodable, Sendable {
        var status: String
    }

    var deletions: [Deletion]?

    var message: String {
        let states = (deletions ?? []).map(\.status)
        if states.contains(where: ["failed", "verify", "cancelled"].contains) {
            return "已出单，删除未完成。请在管理视图中查看。"
        }
        if states.contains(where: { $0 != "done" }) { return "已出单，正在删除账号" }
        return states.isEmpty ? "已保存" : "已出单并删除账号"
    }
}

/// State of the settle dialog: end time, live preview, bill and start panels, choices, submission.
@MainActor
@Observable
final class SettlementSettleModel {
    struct Total: Equatable {
        var count: Int
        var fen: Int
        /// At least one amount is not known until its bill is split.
        var pending: Bool
    }

    /// What the confirmation step shows. It answers for one preview and disappears with it.
    struct Confirmation: Equatable {
        var previewId: String
        var total: Total
        var plan: SettlementSettlePlan
    }

    let auto: SettlementAutoPreview
    let expenseIds: [Int]
    private(set) var end: String
    private(set) var choices = SettlementSettleChoices()
    private(set) var touched = false
    private(set) var busy = false
    var error = ""
    private(set) var cycleBills: [Int: SettlementCycleBillModel] = [:]
    /// By period id.
    private(set) var groupBills: [Int: SettlementGroupBillModel] = [:]
    /// Unconfirmed estimated starts of independent cycles.
    private(set) var starts: [Int: SettlementStartModel] = [:]

    private var confirmation: Confirmation?
    /// A submitted body whose outcome is unknown. Sending exactly this again cannot settle twice.
    private var pendingBody: JSONValue?
    @ObservationIgnored private let requestedIds: [Int]
    @ObservationIgnored private let settlement: SettlementStore

    init(
        cycleIds: [Int],
        expenseIds: [Int],
        settlement: SettlementStore,
        now: Date = Date(),
        debounce: Duration = .milliseconds(300)
    ) {
        requestedIds = cycleIds
        self.expenseIds = expenseIds
        self.settlement = settlement
        auto = SettlementAutoPreview(api: settlement.api, debounce: debounce)
        end = ""
        end = scope(settlement.cyclesById).defaultEnd(now: now)
        auto.onResult = { [weak self] in
            guard let self else { return }
            self.syncPanels(self.scope(self.settlement.cyclesById))
        }
    }

    // MARK: - Derived

    /// `known` is `settlement.cyclesById`, which merges every loaded cycle: read it once and pass it on.
    func scope(_ known: [Int: SettlementCycle]) -> SettlementSettleScope {
        SettlementSettleScope.build(
            requested: requestedIds,
            vendors: settlement.vendors,
            cycles: known,
            preview: auto.lastPreview,
            name: settlement.accountName
        )
    }

    /// UTC instant of the entered end time; nil while it is incomplete.
    var cutoff: String? { try? SettlementFormat.isoFromInput(end) }

    /// What the preview depends on. The view calls `sync()` whenever this changes.
    func request(_ known: [Int: SettlementCycle]) -> SettlementAutoPreview.Request {
        let periods = settlement.vendors.flatMap(\.periods)
        let ids = SettlementSettleScope.expand(requestedIds, periods: periods)
        let idSet = Set(ids)
        let involved = periods.filter { $0.members?.contains { idSet.contains($0.id) } == true }
        let expenses = settlement.expenses.filter { expenseIds.contains($0.id) }
        return SettlementAutoPreview.Request(
            ids: ids,
            expenseIds: expenseIds,
            end: cutoff,
            revision: ids.map { known[$0]?.version ?? 0 }
                + involved.flatMap { [$0.id, $0.version] }
                + expenses.map(\.expense.version)
        )
    }

    var hasBillDraft: Bool {
        cycleBills.values.contains { $0.hasDraft } || groupBills.values.contains { $0.hasDraft }
    }

    /// A panel is writing; the dialog stays open and nothing else is submitted meanwhile.
    var panelBusy: Bool {
        cycleBills.values.contains { $0.busy } || groupBills.values.contains { $0.busy }
            || starts.values.contains { $0.confirming }
    }

    var isRetrying: Bool { pendingBody != nil }

    var blockReason: String? {
        if panelBusy, !busy { return "处理中…" }
        return SettlementSettleGate.blockReason(
            busy: busy,
            hasBillDraft: hasBillDraft,
            retrying: isRetrying,
            loading: auto.loading,
            preview: auto.preview,
            error: auto.error
        )
    }

    var activeConfirmation: Confirmation? {
        guard let confirmation, confirmation.previewId == auto.preview?.id else { return nil }
        return confirmation
    }

    nonisolated static func total(_ preview: SettlementPreview?) -> Total? {
        guard let preview else { return nil }
        let expenses = preview.expenses ?? []
        let cycles = preview.cycles.reduce(0) { $0 + ($1.bill?.billable_cost_fen ?? $1.cycle.cost_fen ?? 0) }
        return Total(
            count: preview.cycles.count + expenses.count,
            fen: cycles + expenses.reduce(0) { $0 + $1.expense.cost_fen },
            pending: preview.cycles.contains { $0.allocation_pending == true }
        )
    }

    // MARK: - Keeping up

    /// Starts or updates the preview and the panels for the current input and shared data.
    func sync() {
        let known = settlement.cyclesById
        auto.update(request(known))
        syncPanels(scope(known))
    }

    /// After a start or a bill was confirmed inside the dialog: the figures are calculated again
    /// and a submission waiting for a retry no longer describes them.
    func panelConfirmed() {
        pendingBody = nil
        error = ""
        let known = settlement.cyclesById
        auto.update(request(known))
        auto.refresh()
        syncPanels(scope(known))
    }

    func close() {
        auto.pause()
    }

    private func syncPanels(_ scope: SettlementSettleScope) {
        let calculations = Dictionary(
            (auto.lastPreview?.cycles ?? []).map { ($0.cycle.id, $0) },
            uniquingKeysWith: { _, last in last }
        )
        let cutoff = cutoff
        let independent = scope.independent
        let independentIds = Set(independent.map(\.id))
        let groupIds = Set(scope.groups.map(\.id))

        var bills = cycleBills.filter { independentIds.contains($0.key) }
        for cycle in independent {
            let end = cycle.end ?? cutoff
            if let model = bills[cycle.id] {
                model.sync(cycle: cycle, calculation: calculations[cycle.id], end: end)
            } else {
                bills[cycle.id] = SettlementCycleBillModel(
                    cycle: cycle, calculation: calculations[cycle.id], end: end, settlement: settlement
                )
            }
        }
        if bills.keys != cycleBills.keys { cycleBills = bills }

        var groups = groupBills.filter { groupIds.contains($0.key) }
        for period in scope.groups {
            let members = scope.members(of: period.id)
            let end = period.end ?? members.compactMap(\.end).first ?? cutoff
            if let model = groups[period.id] {
                model.sync(period: period, cycles: members, end: end)
            } else {
                groups[period.id] = SettlementGroupBillModel(
                    period: period, cycles: members, end: end, settlement: settlement
                )
            }
        }
        if groups.keys != groupBills.keys { groupBills = groups }

        var open: [Int: SettlementStartModel] = [:]
        for cycle in independent {
            guard !cycle.isStartConfirmed, let calculation = calculations[cycle.id],
                  ["date_estimate", "minute_estimate"].contains(calculation.start_mode ?? "")
            else { continue }
            let model = starts[cycle.id] ?? SettlementStartModel(
                cycle: cycle, startLower: calculation.start_lower, settlement: settlement
            )
            model.sync(version: cycle.version)
            open[cycle.id] = model
        }
        if open.keys != starts.keys { starts = open }
    }

    // MARK: - Input

    private func markEdited() {
        touched = true
        pendingBody = nil
        confirmation = nil
        error = ""
    }

    func setEnd(_ text: String) {
        guard !busy, text != end else { return }
        markEdited()
        end = text
        sync()
    }

    func edit(_ change: (inout SettlementSettleChoices) -> Void) {
        guard !busy else { return }
        markEdited()
        change(&choices)
    }

    // MARK: - Submission

    /// First press: checks everything and opens the confirmation step. A retry of a settlement
    /// that was already confirmed goes straight out. Returns the success message once settled.
    func requestSettlement() async -> String? {
        if let reason = blockReason {
            error = reason
            return nil
        }
        if let pendingBody { return await submit(pendingBody) }
        guard let preview = auto.preview, let total = Self.total(preview) else { return nil }
        error = ""
        if SettlementSettleGate.isExpired(preview, now: Date()) {
            auto.refresh()
            return nil
        }
        let plan = SettlementSettlePlan(scope: scope(settlement.cyclesById), choices: choices)
        if let message = plan.validationError {
            error = message
            return nil
        }
        confirmation = Confirmation(previewId: preview.id, total: total, plan: plan)
        return nil
    }

    func cancelConfirmation() {
        confirmation = nil
    }

    func confirmSettlement() async -> String? {
        guard let confirmation = activeConfirmation, blockReason == nil else { return nil }
        self.confirmation = nil
        return await submit(confirmation.plan.body(previewId: confirmation.previewId))
    }

    private func submit(_ body: JSONValue) async -> String? {
        pendingBody = body
        busy = true
        error = ""
        auto.pause()
        do {
            let reply: SettlementSettleReply = try await settlement.mutate(
                .post,
                SettlementPath.settlements,
                body: body,
                refreshing: settlement.ledgerResources,
                waitForRefresh: false
            )
            pendingBody = nil
            busy = false
            return reply.message
        } catch {
            if !SettlementAPI.keepsIdempotencyKey(after: error) { pendingBody = nil }
            self.error = error.localizedDescription
            if SettlementStore.isConflict(error) {
                // The basis changed (e.g. an upstream refund): show the new figures and ask again.
                self.error += "（已自动重新核算，请核对后再次确认）"
                auto.refresh()
            }
            busy = false
            sync()
            auto.resume()
            return nil
        }
    }
}
