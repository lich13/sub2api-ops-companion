import SwiftUI

/// 账单导入: upload a bill CSV for a cycle or an account-group period, preview the match,
/// add manual billing for local requests the bill does not cover, export the unmatched rows
/// and confirm. Embedded by the account-group dialogs; the settle dialog shows the same panels
/// around models of its own, which it needs to know about unconfirmed drafts.
/// Web reference: the bill panel in `SettleForm.tsx`, `VendorBillPanel.tsx` and `ManualBilling.tsx`.
public struct SettlementBillImportView: View {
    public enum Target: Sendable, Equatable {
        case cycle(SettlementCycle)
        case vendorPeriod(SettlementVendorPeriod)
    }

    @Bindable public var store: AppStore
    public var settlement: SettlementStore
    public var target: Target
    /// End of the period being settled, as a UTC instant.
    public var end: String
    /// Called after a bill was confirmed, once the affected resources were re-read.
    public var onConfirmed: @MainActor () -> Void

    public init(
        store: AppStore,
        settlement: SettlementStore,
        target: Target,
        end: String,
        onConfirmed: @escaping @MainActor () -> Void
    ) {
        self.store = store
        self.settlement = settlement
        self.target = target
        self.end = end
        self.onConfirmed = onConfirmed
    }

    public var body: some View {
        switch target {
        case .cycle(let cycle):
            CycleBillHost(
                store: store, settlement: settlement, cycle: cycle, end: end, onConfirmed: onConfirmed
            )
            .id(cycle.id)
        case .vendorPeriod(let period):
            GroupBillHost(
                store: store, settlement: settlement, period: period, end: end, onConfirmed: onConfirmed
            )
            .id(period.id)
        }
    }

    /// An empty `end` is an end time that is not entered yet.
    fileprivate static func instant(_ end: String) -> String? { end.isEmpty ? nil : end }
}

/// The live bill models of standalone panels. `LinearBoundedScrollView` builds its content twice
/// and swaps the copies once it outgrows the dialog; sharing the model keeps the picked file and
/// the preview across that swap. The views own the models, this only finds them again.
@MainActor
private enum SettlementBillModelShare {
    private final class Weak {
        weak var model: AnyObject?
        init(_ model: AnyObject) { self.model = model }
    }

    private static var live: [String: Weak] = [:]

    static func model<Model: AnyObject>(
        _ key: String,
        of settlement: SettlementStore,
        make: () -> Model
    ) -> Model {
        live = live.filter { $0.value.model != nil }
        let key = "\(ObjectIdentifier(settlement).hashValue):\(key)"
        if let known = live[key]?.model as? Model { return known }
        let model = make()
        live[key] = Weak(model)
        return model
    }
}

private struct CycleBillHost: View {
    var store: AppStore
    var settlement: SettlementStore
    var cycle: SettlementCycle
    var end: String
    var onConfirmed: @MainActor () -> Void
    @State private var model: SettlementCycleBillModel

    init(
        store: AppStore,
        settlement: SettlementStore,
        cycle: SettlementCycle,
        end: String,
        onConfirmed: @escaping @MainActor () -> Void
    ) {
        self.store = store
        self.settlement = settlement
        self.cycle = cycle
        self.end = end
        self.onConfirmed = onConfirmed
        _model = State(initialValue: SettlementBillModelShare.model("cycle-\(cycle.id)", of: settlement) {
            SettlementCycleBillModel(
                cycle: cycle,
                calculation: nil,
                end: SettlementBillImportView.instant(end),
                settlement: settlement
            )
        })
    }

    /// The caller may still hold the cycle as it was when the dialog opened.
    private var current: SettlementCycle {
        guard let live = settlement.currentCycle(cycle.id), live.version > cycle.version else { return cycle }
        return live
    }

    var body: some View {
        SettlementCycleBillPanel(model: model, disabled: !store.state.online) { onConfirmed() }
            .onChange(of: current, initial: true) { sync() }
            .onChange(of: end) { sync() }
    }

    private func sync() {
        model.sync(cycle: current, calculation: nil, end: SettlementBillImportView.instant(end))
    }
}

private struct GroupBillHost: View {
    var store: AppStore
    var settlement: SettlementStore
    var period: SettlementVendorPeriod
    var end: String
    var onConfirmed: @MainActor () -> Void
    @State private var model: SettlementGroupBillModel

    init(
        store: AppStore,
        settlement: SettlementStore,
        period: SettlementVendorPeriod,
        end: String,
        onConfirmed: @escaping @MainActor () -> Void
    ) {
        self.store = store
        self.settlement = settlement
        self.period = period
        self.end = end
        self.onConfirmed = onConfirmed
        _model = State(initialValue: SettlementBillModelShare.model("period-\(period.id)", of: settlement) {
            SettlementGroupBillModel(
                period: period,
                cycles: period.members ?? [],
                end: SettlementBillImportView.instant(end),
                settlement: settlement
            )
        })
    }

    private var current: SettlementVendorPeriod {
        let live = settlement.vendors.flatMap(\.periods).first { $0.id == period.id }
        guard let live, live.version > period.version || period.members == nil else { return period }
        return live
    }

    var body: some View {
        SettlementGroupBillPanel(model: model, disabled: !store.state.online) { onConfirmed() }
            .onChange(of: current, initial: true) { sync() }
            .onChange(of: end) { sync() }
    }

    private func sync() {
        let period = current
        model.sync(period: period, cycles: period.members ?? [], end: SettlementBillImportView.instant(end))
    }
}

// MARK: - Panels

/// Label and value lines of a bill preview.
private struct SettlementBillStat: View {
    var label: String
    var value: String

    init(_ label: String, _ value: String) {
        self.label = label
        self.value = value
    }

    var body: some View {
        HStack(alignment: .firstTextBaseline, spacing: 12) {
            Text(label).foregroundStyle(DS.muted)
            Spacer(minLength: 8)
            Text(value)
                .fontWeight(.medium)
                .foregroundStyle(DS.ink)
                .multilineTextAlignment(.trailing)
        }
        .font(DS.fontCompact)
        .monospacedDigit()
    }
}

private struct SettlementBillFrame<Content: View>: View {
    var title: String
    var detail: String
    var expanded: Bool
    var toggle: () -> Void
    @ViewBuilder var content: () -> Content

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            SettlementDisclosureHeader(title: title, detail: detail, expanded: expanded, action: toggle)
            if expanded { content() }
        }
        .padding(12)
        .frame(maxWidth: .infinity, alignment: .leading)
        .linearSurface(.flat, radius: DS.panelRadius, background: DS.surface)
    }
}

/// 选择 CSV with the name of the picked file. The panel opens the system file dialog itself.
private struct SettlementBillFileRow: View {
    var fileName: String
    var disabled: Bool
    var onPick: @MainActor (_ fileName: String, _ csv: String) async -> Void
    var onError: @MainActor (String) -> Void

    var body: some View {
        SettlementCycleField("CSV 文件") {
            HStack(spacing: 10) {
                Button("选择 CSV") { pick() }
                    .buttonStyle(LinearButtonStyle(variant: .secondary, compact: true))
                    .disabled(disabled)
                Text(fileName.isEmpty ? "未选择文件" : fileName)
                    .font(DS.fontCompact)
                    .foregroundStyle(fileName.isEmpty ? DS.muted : DS.ink)
                    .lineLimit(1)
                    .truncationMode(.middle)
                    .help(fileName)
            }
        }
    }

    private func pick() {
        do {
            guard let file = try SettlementFilePanels.pickCSV() else { return }
            Task { await onPick(file.fileName, file.csv) }
        } catch {
            onError(error.localizedDescription)
        }
    }
}

struct SettlementCycleBillPanel: View {
    var model: SettlementCycleBillModel
    var disabled: Bool
    /// Runs after the basis changed and the affected resources were re-read.
    var onConfirmed: @MainActor () -> Void

    var body: some View {
        let locked = disabled || model.busy
        let estimated = model.cycle.cost_kind == "estimated"
        SettlementBillFrame(
            title: "上游账单（可选）",
            detail: "\(model.cycle.name) · \(model.basisText)",
            expanded: model.expanded,
            toggle: { model.expanded.toggle() }
        ) {
            HStack(spacing: 8) {
                Button("按本地消费比例分摊") { switchSource("manual") }
                    .buttonStyle(LinearButtonStyle(variant: .secondary, compact: true))
                    .disabled(locked || estimated || !(model.usesBill || model.usesUpstream || model.hasDraft))
                if model.upstream != nil, !model.usesUpstream {
                    Button("改按上游实扣比例") { switchSource("upstream_feed") }
                        .buttonStyle(LinearButtonStyle(variant: .secondary, compact: true))
                        .disabled(locked || estimated)
                }
            }
            if estimated {
                SettlementCycleNotice("成本待重新配置，请先修改成本", tone: .hint)
            }
            HStack(alignment: .top, spacing: 12) {
                SettlementCycleField("分摊方式") {
                    LinearSelect(
                        label: Self.modeLabel(model.mode),
                        accessibilityTitle: "分摊方式",
                        height: DS.controlHeightCompact,
                        expandWidth: true,
                        disabled: locked,
                        entries: ["proportional", "matched_only"].map { mode in
                            LinearMenuEntry(id: mode, title: Self.modeLabel(mode), checked: mode == model.mode) {
                                Task { await model.setMode(mode) }
                            }
                        }
                    )
                }
                SettlementBillFileRow(
                    fileName: model.fileName,
                    disabled: locked,
                    onPick: { await model.load(fileName: $0, csv: $1) },
                    onError: { model.error = $0 }
                )
            }
            HStack(spacing: 8) {
                Button(model.busy && model.preview == nil ? "匹配中…" : "账单预览") {
                    Task { await model.inspect() }
                }
                .buttonStyle(LinearButtonStyle(variant: .secondary, compact: true))
                .disabled(locked || model.previewBlock(existing: false) != nil)
                .help(model.previewBlock(existing: false) ?? "")
                if model.cycle.bill_import_id != nil {
                    Button("沿用已导入账单") { Task { await model.inspect(existing: true) } }
                        .buttonStyle(LinearButtonStyle(variant: .secondary, compact: true))
                        .disabled(locked || model.previewBlock(existing: true) != nil)
                        .help(model.previewBlock(existing: true) ?? "")
                }
            }
            if !model.startConfirmed {
                SettlementCycleNotice("请先确认周期起点后再匹配账单", tone: .hint)
            }
            if let preview = model.preview {
                stats(preview, locked: locked)
            }
            if !model.error.isEmpty {
                SettlementCycleNotice(model.error, tone: .error)
            }
        }
    }

    private static func modeLabel(_ mode: String) -> String {
        switch mode {
        case "proportional": return "比例分摊"
        case "matched_only": return "精准匹配"
        default: return mode
        }
    }

    private func switchSource(_ source: String) {
        Task { if await model.switchCostSource(to: source) { onConfirmed() } }
    }

    @ViewBuilder
    private func stats(_ preview: SettlementBillPreview, locked: Bool) -> some View {
        let matchedOnly = preview.allocation_mode == "matched_only"
        let billable = preview.billable_cost_fen ?? preview.cost_fen
        VStack(alignment: .leading, spacing: 8) {
            if let file = preview.file_name, !file.isEmpty { SettlementBillStat("文件", file) }
            SettlementBillStat("上游总扣费", SettlementFormat.money(preview.cost_fen))
            SettlementBillStat("本次计费", SettlementFormat.money(billable))
            SettlementBillStat(
                "已匹配",
                "\(preview.matched_count) 条 · \(SettlementFormat.billedMoney(preview.matched_amount))"
            )
            SettlementBillStat(
                matchedOnly ? "未匹配不计费" : "未匹配",
                "\(preview.unmatched_count) 条 · \(SettlementFormat.billedMoney(preview.unmatched_amount))"
            )
            if preview.local_unmatched_count > 0 {
                SettlementBillStat("本地未列入账单", "\(preview.local_unmatched_count) 条")
            }
            if preview.outside_count > 0 {
                SettlementBillStat(
                    "范围外（已自动排除）",
                    "\(preview.outside_count) 条 · \(SettlementFormat.billedMoney(preview.outside_amount))"
                )
            }
            if let warning = preview.coverage_warning {
                SettlementCycleNotice(warning, tone: .warning)
            }
            HStack(alignment: .firstTextBaseline) {
                Text("上游账单分摊").font(DS.fontCompactSemibold).foregroundStyle(DS.ink)
                Spacer()
                Text(SettlementFormat.money(billable))
                    .font(DS.fontBodySemibold)
                    .monospacedDigit()
                    .foregroundStyle(DS.ink)
            }
            .padding(.top, 4)
            SettlementSharesView(shares: preview.allocations, upstream: nil)
            if !preview.can_confirm {
                SettlementCycleNotice("请确认起点、消费覆盖及正金额计费依据", tone: .error)
            }
            HStack(spacing: 8) {
                if preview.unmatched_count > 0 || preview.outside_count > 0 {
                    SettlementUnmatchedExportButton(disabled: locked, export: model.exportUnmatched) {
                        model.error = $0
                    }
                }
                Spacer()
                Button(model.busy ? "处理中…" : (matchedOnly ? "确认仅按匹配金额计费" : "确认替换成本")) {
                    Task { if await model.confirm() { onConfirmed() } }
                }
                .buttonStyle(LinearButtonStyle(variant: .primary, compact: true))
                .disabled(locked || !preview.can_confirm)
            }
        }
    }
}

private struct SettlementUnmatchedExportButton: View {
    var disabled: Bool
    var export: @MainActor () async -> SettlementFile?
    var onError: @MainActor (String) -> Void

    var body: some View {
        Button("导出未匹配明细") {
            Task {
                guard let file = await export() else { return }
                do {
                    try SettlementFilePanels.save(file)
                } catch {
                    onError(error.localizedDescription)
                }
            }
        }
        .buttonStyle(LinearButtonStyle(variant: .ghost, compact: true))
        .disabled(disabled)
    }
}

struct SettlementGroupBillPanel: View {
    var model: SettlementGroupBillModel
    var disabled: Bool
    /// Runs after the start or the basis changed and the affected resources were re-read.
    var onConfirmed: @MainActor () -> Void

    var body: some View {
        let locked = disabled || model.busy
        SettlementBillFrame(
            title: "\(model.period.name) · 上游账单 / 补计（可选）",
            detail: "\(model.hasSavedBasis ? "已设账单依据" : "默认按本地消费分摊")"
                + " · \(SettlementFormat.money(model.period.cost_fen))",
            expanded: model.expanded,
            toggle: { model.expanded.toggle() }
        ) {
            if !model.startConfirmed {
                HStack(alignment: .bottom, spacing: 10) {
                    SettlementCycleField("确认共同起点（北京时间）") {
                        TrimmedEntryField(
                            value: model.start,
                            prompt: "YYYY-MM-DD HH:mm:ss",
                            font: DS.fontBody,
                            height: DS.controlHeight,
                            disabled: locked,
                            onCommit: model.setStart
                        )
                    }
                    Button("确认起点") { Task { if await model.confirmStart() { onConfirmed() } } }
                        .buttonStyle(LinearButtonStyle(variant: .primary))
                        .disabled(locked)
                }
            }
            Button("按本地消费比例分摊") {
                Task { if await model.useLocalConsumption() { onConfirmed() } }
            }
            .buttonStyle(LinearButtonStyle(variant: .secondary, compact: true))
            .disabled(locked || !(model.hasSavedBasis || model.hasDraft))
            SettlementManualBillingEditor(
                model: model,
                disabled: disabled || model.confirming || (model.busy && model.preview != nil)
            )
            if model.usesBill {
                SettlementBillFileRow(
                    fileName: model.fileName,
                    disabled: locked,
                    onPick: { await model.load(fileName: $0, csv: $1) },
                    onError: { model.error = $0 }
                )
            }
            HStack(spacing: 8) {
                Button(model.busy ? "处理中…" : "账单预览") { Task { await model.inspect() } }
                    .buttonStyle(LinearButtonStyle(variant: .secondary, compact: true))
                    .disabled(locked || model.previewBlock(existing: false) != nil)
                    .help(model.previewBlock(existing: false) ?? "")
                if model.usesBill, model.period.bill_import_id != nil {
                    Button("沿用已导入账单") { Task { await model.inspect(existing: true) } }
                        .buttonStyle(LinearButtonStyle(variant: .secondary, compact: true))
                        .disabled(locked || model.previewBlock(existing: true) != nil)
                        .help(model.previewBlock(existing: true) ?? "")
                }
            }
            if let preview = model.preview {
                stats(preview, locked: locked)
            }
            if !model.error.isEmpty {
                SettlementCycleNotice(model.error, tone: .error)
            }
        }
    }

    /// 组准确成本 − 账单总额; a difference that rounds to nothing is named instead of shown as ¥0.00.
    nonisolated static func differenceText(_ preview: SettlementVendorBillPreview) -> String? {
        guard let cost = preview.cost_fen, let bill = preview.bill_total_fen else { return nil }
        if let raw = preview.difference_amount,
           let difference = Decimal(string: raw, locale: Locale(identifier: "en_US_POSIX")),
           difference != 0, abs(difference) < Decimal(string: "0.005")! {
            return "差异不足 ¥0.01"
        }
        return SettlementFormat.money(cost - bill)
    }

    nonisolated static func basisText(_ basis: String) -> String {
        switch basis {
        case "manual_supplement": return "按已匹配扣费与手动补计权重拆分，组总成本不变。"
        case "local_consumption": return "无正金额匹配，按各账号本地原始消费分摊。"
        case "matched_upstream": return "未匹配费用按各账号已匹配上游扣费比例分摊。"
        default: return "分摊依据：\(basis)"
        }
    }

    @ViewBuilder
    private func stats(_ preview: SettlementVendorBillPreview, locked: Bool) -> some View {
        let unmatched = preview.unmatched_count ?? 0
        let outside = preview.outside_count ?? 0
        VStack(alignment: .leading, spacing: 8) {
            SettlementBillStat("组准确成本", SettlementFormat.money(preview.cost_fen))
            SettlementBillStat("账单总额", preview.bill_total_fen.map { SettlementFormat.money($0) } ?? "未提供")
            if let difference = Self.differenceText(preview) { SettlementBillStat("差额", difference) }
            if let manual = preview.manual_summary {
                SettlementBillStat("手动补计权重", SettlementFormat.billedMoney(manual.amount))
            }
            SettlementBillStat("未匹配上游", "\(unmatched) 条 · \(SettlementFormat.billedMoney(preview.unmatched_amount))")
            if outside > 0 {
                SettlementBillStat(
                    "范围外（已自动排除）",
                    "\(outside) 条 · \(SettlementFormat.billedMoney(preview.outside_amount))"
                )
            }
            SettlementCycleNotice(Self.basisText(preview.basis), tone: .hint)
            ForEach(Array((preview.coverage_warnings ?? []).enumerated()), id: \.offset) { _, warning in
                SettlementCycleNotice(warning.warning, tone: .warning)
            }
            Rectangle().fill(DS.hairline).frame(height: 1)
            ForEach(preview.accounts) { account in
                SettlementBillStat(account.name, SettlementFormat.money(account.amount_fen))
            }
            if !preview.can_confirm {
                SettlementCycleNotice(
                    preview.manual_basis == nil
                        ? "没有正金额匹配或本地消费依据，无法分摊"
                        : "请确认本地消费覆盖及正金额分摊依据",
                    tone: .error
                )
            }
            HStack(spacing: 8) {
                if unmatched > 0 || outside > 0 || preview.local_unmatched?.isEmpty == false {
                    SettlementUnmatchedExportButton(disabled: locked, export: model.exportUnmatched) {
                        model.error = $0
                    }
                }
                Spacer()
                Button(model.busy ? "处理中…" : "确认分摊依据") {
                    Task { if await model.confirm() { onConfirmed() } }
                }
                .buttonStyle(LinearButtonStyle(variant: .primary, compact: true))
                .disabled(locked || !preview.can_confirm || !model.startConfirmed)
            }
        }
    }
}
