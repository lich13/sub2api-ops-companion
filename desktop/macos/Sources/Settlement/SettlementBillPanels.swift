import SwiftUI

// The bill panels of the settle and account-group dialogs: pick a bill CSV for a cycle or an
// account-group period, preview the match, add manual billing for local requests the bill does not
// cover, export the unmatched rows and confirm. The dialogs own the models, so they know about
// unconfirmed drafts.
// Web reference: the bill panel in `SettleForm.tsx`, `VendorBillPanel.tsx` and `ManualBilling.tsx`.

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
        SettlementField("CSV 文件") {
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
        guard let url = SettlementFilePanels.pickCSV() else { return }
        Task {
            do {
                let csv = try await SettlementFilePanels.readCSV(url)
                await onPick(url.lastPathComponent, csv)
            } catch {
                onError(error.localizedDescription)
            }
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
                SettlementNotice("成本待重新配置，请先修改成本", tone: .hint)
            }
            HStack(alignment: .top, spacing: 12) {
                SettlementField("分摊方式") {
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
                SettlementNotice("请先确认周期起点后再匹配账单", tone: .hint)
            }
            if let preview = model.preview {
                stats(preview, locked: locked)
            }
            if !model.error.isEmpty {
                SettlementNotice(model.error, tone: .error)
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
            if let file = preview.file_name, !file.isEmpty { SettlementFactRow("文件", file) }
            SettlementFactRow("上游总扣费", SettlementFormat.money(preview.cost_fen))
            SettlementFactRow("本次计费", SettlementFormat.money(billable))
            SettlementFactRow(
                "已匹配",
                "\(preview.matched_count) 条 · \(SettlementFormat.billedMoney(preview.matched_amount))"
            )
            SettlementFactRow(
                matchedOnly ? "未匹配不计费" : "未匹配",
                "\(preview.unmatched_count) 条 · \(SettlementFormat.billedMoney(preview.unmatched_amount))"
            )
            if preview.local_unmatched_count > 0 {
                SettlementFactRow("本地未列入账单", "\(preview.local_unmatched_count) 条")
            }
            if preview.outside_count > 0 {
                SettlementFactRow(
                    "范围外（已自动排除）",
                    "\(preview.outside_count) 条 · \(SettlementFormat.billedMoney(preview.outside_amount))"
                )
            }
            if let warning = preview.coverage_warning {
                SettlementNotice(warning, tone: .warning)
            }
            Rectangle().fill(DS.hairline).frame(height: 1)
            SettlementFactRow("上游账单分摊", SettlementFormat.money(billable), total: true)
            SettlementSharesView(shares: preview.allocations, upstream: nil)
            if !preview.can_confirm {
                SettlementNotice("请确认起点、消费覆盖及正金额计费依据", tone: .error)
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
    var onConfirmed: @MainActor () -> Void

    var body: some View {
        SettlementBillFrame(
            title: "\(model.period.name) · 上游账单 / 补计（可选）",
            detail: "\(model.hasSavedBasis ? "已设账单依据" : "默认按本地消费分摊")"
                + " · \(SettlementFormat.money(model.period.cost_fen))",
            expanded: model.expanded,
            toggle: { model.expanded.toggle() }
        ) {
            SettlementGroupBillFields(model: model, disabled: disabled, onConfirmed: onConfirmed)
        }
    }
}

/// The panel without its foldable frame, for the dialog that shows nothing else.
struct SettlementGroupBillFields: View {
    var model: SettlementGroupBillModel
    var disabled: Bool
    /// Runs after the start or the basis changed and the affected resources were re-read.
    var onConfirmed: @MainActor () -> Void

    var body: some View {
        let locked = disabled || model.busy
        VStack(alignment: .leading, spacing: 12) {
            if !model.startConfirmed {
                HStack(alignment: .bottom, spacing: 10) {
                    SettlementField("确认共同起点（北京时间）") {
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
                SettlementNotice(model.error, tone: .error)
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
            SettlementFactRow("组准确成本", SettlementFormat.money(preview.cost_fen))
            SettlementFactRow("账单总额", preview.bill_total_fen.map { SettlementFormat.money($0) } ?? "未提供")
            if let difference = Self.differenceText(preview) { SettlementFactRow("差额", difference) }
            if let manual = preview.manual_summary {
                SettlementFactRow("手动补计权重", SettlementFormat.billedMoney(manual.amount))
            }
            SettlementFactRow("未匹配上游", "\(unmatched) 条 · \(SettlementFormat.billedMoney(preview.unmatched_amount))")
            if outside > 0 {
                SettlementFactRow(
                    "范围外（已自动排除）",
                    "\(outside) 条 · \(SettlementFormat.billedMoney(preview.outside_amount))"
                )
            }
            SettlementNotice(Self.basisText(preview.basis), tone: .hint)
            ForEach(Array((preview.coverage_warnings ?? []).enumerated()), id: \.offset) { _, warning in
                SettlementNotice(warning.warning, tone: .warning)
            }
            Rectangle().fill(DS.hairline).frame(height: 1)
            ForEach(preview.accounts) { account in
                SettlementFactRow(account.name, SettlementFormat.money(account.amount_fen))
            }
            if !preview.can_confirm {
                SettlementNotice(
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
