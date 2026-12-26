import Foundation
import Observation

/// Bill of one independent cycle: pick a CSV or reuse the imported one, preview the match, confirm.
/// Also switches how the cycle is split when no bill is used.
@MainActor
@Observable
final class SettlementCycleBillModel {
    private(set) var cycle: SettlementCycle
    /// Upstream records that can carry the split; nil while a bill is the basis.
    private(set) var upstream: SettlementUpstreamSummary?
    private(set) var startConfirmed: Bool
    private(set) var end: String
    /// False while the entered end time is incomplete; `end` keeps the last valid one.
    private(set) var endValid: Bool
    private(set) var mode: String
    private(set) var fileName = ""
    private(set) var preview: SettlementBillPreview?
    private(set) var busy = false
    var error = ""
    var expanded: Bool

    private var csv = ""
    private var committedMode: String
    @ObservationIgnored private var confirming = false
    @ObservationIgnored private var ticket: UInt64 = 0
    @ObservationIgnored private let settlement: SettlementStore

    init(cycle: SettlementCycle, calculation: SettlementCalculation?, end: String?, settlement: SettlementStore) {
        self.cycle = cycle
        self.settlement = settlement
        self.end = end ?? ""
        endValid = end != nil
        startConfirmed = cycle.isStartConfirmed
        let mode = cycle.bill_allocation_mode ?? "proportional"
        self.mode = mode
        committedMode = mode
        expanded = Self.usesBill(cycle)
        sync(cycle: cycle, calculation: calculation, end: end)
    }

    nonisolated static func usesBill(_ cycle: SettlementCycle) -> Bool {
        cycle.cost_source == "upstream_bill" || cycle.cost_source == "manual_bill"
    }

    var usesBill: Bool { Self.usesBill(cycle) }
    var usesUpstream: Bool { upstream?.basis == "auto" }
    var hasUpload: Bool { !csv.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty }

    /// A change of the basis that is not confirmed yet; the settle dialog refuses to submit over it.
    var hasDraft: Bool {
        preview != nil || hasUpload || (cycle.bill_import_id != nil && mode != committedMode)
    }

    var basisText: String {
        if cycle.cost_source == "upstream_bill" { return "替换账单" }
        guard let upstream else { return "默认按本地消费分摊" }
        return usesUpstream ? "按\(upstream.label)比例分摊" : "已改按本地消费比例分摊"
    }

    /// Follows the cycle, its live calculation and the end time. A preview belongs to one cycle
    /// version and one end, so either change drops it.
    func sync(cycle next: SettlementCycle, calculation: SettlementCalculation?, end nextEnd: String?) {
        let calculation = calculation.flatMap { $0.cycle.version >= next.version ? $0 : nil }
        let current = calculation?.cycle ?? next
        let previous = cycle
        let previousEnd = end
        cycle = current
        startConfirmed = calculation?.start_confirmed?.value ?? current.isStartConfirmed
        upstream = Self.usesBill(current) || calculation?.upstream?.available != true ? nil : calculation?.upstream
        endValid = nextEnd != nil
        if let nextEnd { end = nextEnd }

        if current.bill_allocation_mode != previous.bill_allocation_mode || current.cost_source != previous.cost_source {
            mode = current.bill_allocation_mode ?? "proportional"
            committedMode = mode
            if usesBill { expanded = true }
        }
        if end != previousEnd || current.version != previous.version { invalidate() }
        if end != previousEnd { error = "" }
    }

    private func invalidate() {
        guard !confirming else { return }
        ticket &+= 1
        preview = nil
        busy = false
    }

    private func clearUpload() {
        csv = ""
        fileName = ""
    }

    // MARK: - Preview

    /// Why a preview cannot be requested; nil when it can.
    func previewBlock(existing: Bool) -> String? {
        if !startConfirmed { return "请先确认周期起点后再匹配账单" }
        if !endValid || end.isEmpty { return "请填写有效的结束时间" }
        if existing ? cycle.bill_import_id == nil : !hasUpload { return "请选择 CSV 文件" }
        return nil
    }

    func setMode(_ next: String) async {
        guard !busy, next != mode else { return }
        mode = next
        invalidate()
        if hasUpload {
            await inspect()
        } else if cycle.bill_import_id != nil {
            await inspect(existing: true)
        }
    }

    /// Takes a picked file and previews it right away when the cycle allows it.
    func load(fileName: String, csv: String) async {
        invalidate()
        self.fileName = fileName
        self.csv = csv
        error = ""
        if previewBlock(existing: false) == nil {
            await inspect()
        }
    }

    func inspect(existing: Bool = false) async {
        guard !confirming else { return }
        if let message = previewBlock(existing: existing) {
            error = message
            return
        }
        ticket &+= 1
        let current = ticket
        busy = true
        error = ""
        let source: SettlementCycleRequests.BillSource = existing
            ? .existing(importId: cycle.bill_import_id ?? 0)
            : .upload(fileName: fileName, csv: csv)
        do {
            let result: SettlementBillPreview = try await settlement.api.send(
                .post,
                SettlementPath.cycleBillPreviews(cycle.id),
                body: SettlementCycleRequests.cycleBillPreview(
                    version: cycle.version,
                    end: end,
                    mode: mode,
                    source: source
                )
            )
            guard current == ticket else { return }
            preview = result
        } catch {
            guard current == ticket else { return }
            preview = nil
            self.error = error.localizedDescription
        }
        busy = false
    }

    func exportUnmatched() async -> SettlementFile? {
        guard let preview, !busy else { return nil }
        let current = ticket
        busy = true
        error = ""
        do {
            let file = try await settlement.api.file(
                SettlementPath.cycleUnmatchedExport(cycle.id, preview: preview.id)
            )
            guard current == ticket else { return nil }
            busy = false
            return file
        } catch {
            guard current == ticket else { return nil }
            busy = false
            self.error = error.localizedDescription
            return nil
        }
    }

    // MARK: - Writes

    /// Returns true once the bill is confirmed and the affected resources were re-read.
    func confirm() async -> Bool {
        guard let preview, preview.can_confirm, !busy else { return false }
        let confirmed = await write(dropsPreview: true) {
            try await settlement.mutateVoid(
                .post,
                SettlementPath.cycleBillConfirm(cycle.id),
                body: SettlementCycleRequests.billConfirm(version: cycle.version, previewId: preview.id),
                refreshing: settlement.ledgerResources
            )
        }
        if confirmed { committedMode = mode }
        return confirmed
    }

    /// 按本地消费比例分摊 (`manual`) or 改按上游实扣比例 (`upstream_feed`).
    /// Returns false when nothing was written, which includes dropping a draft that was never confirmed.
    func switchCostSource(to source: String) async -> Bool {
        guard !busy else { return false }
        invalidate()
        if source == "manual", !usesBill, !usesUpstream {
            clearUpload()
            mode = committedMode
            error = ""
            return false
        }
        let switched = await write(dropsPreview: false) {
            try await settlement.mutateVoid(
                .patch,
                SettlementPath.cycle(cycle.id),
                body: SettlementCycleRequests.costSource(of: cycle, to: source),
                refreshing: settlement.ledgerResources
            )
        }
        if switched {
            mode = "proportional"
            committedMode = mode
        }
        return switched
    }

    /// A rejected confirmation (404/409) spends the preview; the entered file stays.
    private func write(dropsPreview: Bool, _ request: @MainActor () async throws -> Void) async -> Bool {
        ticket &+= 1
        confirming = true
        busy = true
        error = ""
        defer {
            confirming = false
            busy = false
        }
        do {
            try await request()
            clearUpload()
            preview = nil
            return true
        } catch {
            self.error = error.localizedDescription
            if SettlementStore.isConflict(error) { self.error += "（数据已更新，请核对后重试）" }
            if dropsPreview, SettlementBillFailure.spendsPreview(error) { preview = nil }
            return false
        }
    }
}

enum SettlementBillFailure {
    nonisolated static func spendsPreview(_ error: Error) -> Bool {
        let status = (error as? RustBridgeError)?.failure.status
        return status == 404 || status == 409
    }
}

/// Bill of one account-group period, with 人工补计 for local requests the bill does not cover.
@MainActor
@Observable
final class SettlementGroupBillModel {
    static let ambiguousPage = 50

    private(set) var period: SettlementVendorPeriod
    private(set) var cycles: [SettlementCycle]
    private(set) var end: String
    private(set) var endValid: Bool
    private(set) var manual: SettlementManualBilling
    private(set) var fileName = ""
    private(set) var preview: SettlementVendorBillPreview?
    private(set) var ambiguous: [SettlementLocalUnmatched] = []
    private(set) var start: String
    private(set) var busy = false
    private(set) var confirming = false
    var error = ""
    var expanded: Bool
    var ambiguousExpanded = false
    var ambiguousLimit = SettlementGroupBillModel.ambiguousPage

    private var csv = ""
    private var committedBasis: SettlementManualBasis?
    private var manualTouched = false
    @ObservationIgnored private var ticket: UInt64 = 0
    @ObservationIgnored private let settlement: SettlementStore

    init(period: SettlementVendorPeriod, cycles: [SettlementCycle], end: String?, settlement: SettlementStore) {
        self.period = period
        self.cycles = cycles
        self.settlement = settlement
        self.end = end ?? ""
        endValid = end != nil
        manual = SettlementManualBilling(period.manual_basis)
        committedBasis = SettlementManualBilling(period.manual_basis).basis
        start = SettlementFormat.inputTime(period.start)
        expanded = !period.isStartConfirmed || Self.hasSavedBasis(period)
    }

    nonisolated static func hasSavedBasis(_ period: SettlementVendorPeriod) -> Bool {
        period.bill_import_id != nil || period.manual_basis != nil || period.manual_basis_id != nil
    }

    var startConfirmed: Bool { period.isStartConfirmed }
    var hasSavedBasis: Bool { Self.hasSavedBasis(period) }
    var usesBill: Bool { manual.source != SettlementManualBilling.localOnly }
    var hasUpload: Bool { !csv.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty }
    var hasDraft: Bool { preview != nil || hasUpload || manual.basis != committedBasis }

    /// Follows the period, its members and the end time. The ambiguous rows and their selection
    /// describe one window, so a new end drops both.
    func sync(period next: SettlementVendorPeriod, cycles nextCycles: [SettlementCycle], end nextEnd: String?) {
        let previous = period
        let previousEnd = end
        period = next
        cycles = nextCycles
        endValid = nextEnd != nil
        if let nextEnd { end = nextEnd }

        if next.start != previous.start { start = SettlementFormat.inputTime(next.start) }
        if (!next.isStartConfirmed && previous.isStartConfirmed) || (hasSavedBasis && !Self.hasSavedBasis(previous)) {
            expanded = true
        }
        if next.manual_basis != previous.manual_basis, !manualTouched {
            manual = SettlementManualBilling(next.manual_basis)
            committedBasis = manual.basis
        }
        if end != previousEnd || next.version != previous.version {
            invalidate()
            if !confirming { ambiguous = [] }
        }
        if end != previousEnd { manual.clearSelection() }
    }

    private func invalidate() {
        guard !confirming else { return }
        ticket &+= 1
        preview = nil
        busy = false
    }

    private func clearUpload() {
        csv = ""
        fileName = ""
    }

    // MARK: - Manual billing

    func setManualSource(_ source: String) {
        guard source != manual.source else { return }
        manualTouched = true
        manual.setSource(source)
        ambiguous = []
        invalidate()
    }

    func setManualRate(_ accountId: Int, _ value: String) {
        manualTouched = true
        manual.setRate(accountId, value, ambiguous: ambiguous)
        invalidate()
    }

    func toggleAmbiguous(_ usageId: Int) {
        manualTouched = true
        manual.toggle(usageId)
        invalidate()
    }

    func selectAllAmbiguous() {
        manualTouched = true
        manual.selectAll(ambiguous)
        invalidate()
    }

    func clearAmbiguous() {
        manualTouched = true
        manual.clearSelection()
        invalidate()
    }

    // MARK: - Start

    func setStart(_ value: String) {
        start = value
    }

    /// 确认共同起点 for every member at once.
    func confirmStart() async -> Bool {
        guard !busy else { return false }
        do {
            let instant = start == SettlementFormat.inputTime(period.start)
                ? period.start
                : try SettlementFormat.isoFromInput(start)
            return await write(dropsPreview: false) {
                try await settlement.mutateVoid(
                    .post,
                    SettlementPath.vendorPeriodStartConfirm(period.id),
                    body: SettlementCycleRequests.groupStartConfirm(
                        version: period.version,
                        start: instant,
                        members: cycles
                    ),
                    refreshing: settlement.ledgerResources
                )
            }
        } catch {
            self.error = error.localizedDescription
            return false
        }
    }

    // MARK: - Preview

    func previewBlock(existing: Bool) -> String? {
        if !startConfirmed { return "请先确认共同起点后再匹配账单" }
        if !manual.isValid { return "倍率须为非负数，最多六位小数" }
        if !endValid || end.isEmpty { return "请填写有效的结束时间" }
        if usesBill, existing ? period.bill_import_id == nil : !hasUpload { return "请选择 CSV 文件" }
        return nil
    }

    func load(fileName: String, csv: String) async {
        invalidate()
        ambiguous = []
        self.fileName = fileName
        self.csv = csv
        error = ""
        if previewBlock(existing: false) == nil {
            await inspect()
        }
    }

    func inspect(existing: Bool = false) async {
        guard !confirming else { return }
        if let message = previewBlock(existing: existing) {
            error = message
            return
        }
        ticket &+= 1
        let current = ticket
        busy = true
        error = ""
        let source: SettlementCycleRequests.BillSource? = usesBill
            ? (existing ? .existing(importId: period.bill_import_id ?? 0) : .upload(fileName: fileName, csv: csv))
            : nil
        do {
            let result: SettlementVendorBillPreview = try await settlement.api.send(
                .post,
                SettlementPath.vendorPeriodBillPreviews(period.id),
                body: SettlementCycleRequests.groupBillPreview(
                    version: period.version,
                    end: end,
                    source: source,
                    manual: manual.basis
                )
            )
            guard current == ticket else { return }
            preview = result
            ambiguous = result.local_unmatched?.filter { $0.reason == "ambiguous" } ?? []
            ambiguousLimit = Self.ambiguousPage
        } catch {
            guard current == ticket else { return }
            preview = nil
            self.error = error.localizedDescription
        }
        busy = false
    }

    func exportUnmatched() async -> SettlementFile? {
        guard let preview, !busy else { return nil }
        let current = ticket
        busy = true
        error = ""
        do {
            let file = try await settlement.api.file(
                SettlementPath.vendorPeriodUnmatchedExport(period.id, preview: preview.id)
            )
            guard current == ticket else { return nil }
            busy = false
            return file
        } catch {
            guard current == ticket else { return nil }
            busy = false
            self.error = error.localizedDescription
            return nil
        }
    }

    // MARK: - Writes

    func confirm() async -> Bool {
        guard let preview, preview.can_confirm, startConfirmed, !busy else { return false }
        let confirmed = manual.basis
        return await write(dropsPreview: true, onSuccess: { [self] in
            committedBasis = confirmed
            manualTouched = false
            clearUpload()
            ambiguous = []
        }) {
            try await settlement.mutateVoid(
                .post,
                SettlementPath.vendorPeriodBillConfirm(period.id),
                body: SettlementCycleRequests.billConfirm(version: period.version, previewId: preview.id),
                refreshing: settlement.ledgerResources
            )
        }
    }

    /// 按本地消费比例分摊. Returns false when only an unconfirmed draft was dropped or the write failed.
    func useLocalConsumption() async -> Bool {
        guard !busy else { return false }
        invalidate()
        guard hasSavedBasis else {
            resetBasis()
            error = ""
            return false
        }
        return await write(dropsPreview: false, onSuccess: { [self] in resetBasis() }) {
            try await settlement.mutateVoid(
                .patch,
                SettlementPath.vendorPeriod(period.id),
                body: SettlementCycleRequests.groupLocalConsumption(period, members: cycles),
                refreshing: settlement.ledgerResources
            )
        }
    }

    private func resetBasis() {
        clearUpload()
        manual = SettlementManualBilling()
        committedBasis = nil
        manualTouched = false
        ambiguous = []
    }

    private func write(
        dropsPreview: Bool,
        onSuccess: () -> Void = {},
        _ request: @MainActor () async throws -> Void
    ) async -> Bool {
        ticket &+= 1
        confirming = true
        busy = true
        error = ""
        defer {
            confirming = false
            busy = false
        }
        do {
            try await request()
            preview = nil
            onSuccess()
            return true
        } catch {
            self.error = error.localizedDescription
            if SettlementStore.isConflict(error) { self.error += "（数据已更新，请核对后重试）" }
            if dropsPreview, SettlementBillFailure.spendsPreview(error) { preview = nil }
            return false
        }
    }
}
