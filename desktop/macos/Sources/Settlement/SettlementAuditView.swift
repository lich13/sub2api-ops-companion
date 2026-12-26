import SwiftUI

/// 管理 › 操作记录: the audit log with action and time filters, 加载更多 and CSV export.
/// It pages on its own through `CursorFeedStore` and exports through
/// `settlement.api.file(SettlementPath.auditExport)` and `SettlementFilePanels.save`.
/// Web reference: `AuditLog` in `Operations.tsx`.
public struct SettlementAuditView: View {
    @Bindable public var store: AppStore
    public var settlement: SettlementStore
    /// False while the block is hidden behind another tab or page, or the connection is offline.
    public var active: Bool

    typealias Feed = CursorFeedStore<SettlementAuditEntry, Int>

    @State private var draft = Filter()
    @State private var applied: Filter?
    /// Rows of the applied filter; nil until the first read and while the filter is invalid.
    @State private var feed: Feed?
    @State private var filterError = ""
    @State private var exporting = false
    @State private var exportError = ""
    @State private var expanded: Set<Int> = []

    public init(store: AppStore, settlement: SettlementStore, active: Bool) {
        self.store = store
        self.settlement = settlement
        self.active = active
    }

    // MARK: - Rules

    /// Filter fields as typed; times are Beijing local text.
    struct Filter: Equatable, Sendable {
        var action = ""
        var from = ""
        var to = ""

        /// Query of `/audit` and `/audit-export`; throws while a time is unreadable or the range is empty.
        func query() throws -> [URLQueryItem] {
            var items: [URLQueryItem] = []
            if !action.isEmpty { items.append(URLQueryItem(name: "action", value: action)) }
            var bounds: [String] = []
            for (name, raw) in [("from", from), ("to", to)] where !raw.isEmpty {
                guard let instant = try? SettlementFormat.isoFromInput(raw) else {
                    throw RustBridgeError("请检查起止时间")
                }
                bounds.append(instant)
                items.append(URLQueryItem(name: name, value: instant))
            }
            // Both are UTC instants in one format, so they compare as text.
            if bounds.count == 2, bounds[0] >= bounds[1] {
                throw RustBridgeError("请检查起止时间")
            }
            return items
        }
    }

    /// Cost change recorded by 修改成本与周期.
    nonisolated static func costChange(_ entry: SettlementAuditEntry) -> String? {
        guard entry.action == "edit_cycle",
              let before = entry.payload?["before"]?["cost_fen"]?.intValue,
              let after = entry.payload?["after"]?["cost_fen"]?.intValue
        else { return nil }
        return "\(SettlementFormat.money(Int(before))) → \(SettlementFormat.money(Int(after)))"
    }

    nonisolated static func payloadText(_ payload: JSONValue?) -> String {
        let encoder = JSONEncoder()
        encoder.outputFormatting = [.prettyPrinted, .sortedKeys, .withoutEscapingSlashes]
        return (try? encoder.encode(payload ?? .null)).map { String(decoding: $0, as: UTF8.self) } ?? ""
    }

    // MARK: - Body

    public var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            toolbar
            if !filterError.isEmpty { SettlementManageNotice(text: filterError) }
            if !exportError.isEmpty { SettlementManageNotice(text: exportError) }
            if let feed { rows(feed) }
        }
        .frame(maxWidth: .infinity, alignment: .topLeading)
        // Like the other feeds, the log reloads from the top each time it comes into view.
        .task(id: active ? draft : nil) {
            guard active else { return }
            if let applied, applied.action == draft.action, applied != draft {
                try? await Task.sleep(for: .milliseconds(300))
                guard !Task.isCancelled else { return }
            }
            await apply(draft)
        }
    }

    private var toolbar: some View {
        HStack(alignment: .bottom, spacing: 10) {
            LinearSelect(
                selection: $draft.action,
                options: [("", "全部操作")] + SettlementAuditLabels.recorded.map { ($0.action, $0.label) },
                accessibilityTitle: "操作",
                height: DS.controlHeightCompact,
                width: 184,
                compactFont: true
            )
            timeField("开始时间", text: $draft.from)
            timeField("结束时间", text: $draft.to)
            Spacer(minLength: 0)
            LinearIconButton(
                systemName: "arrow.clockwise",
                label: "刷新操作记录",
                size: 13,
                boxSize: DS.controlHeightCompact,
                bordered: true,
                disabled: !active || feed == nil || feed?.loading == true
            ) {
                guard let feed else { return }
                Task { await feed.load(replace: true, online: true) }
            }
            Button(exporting ? "导出中…" : "导出 CSV") {
                Task { await export() }
            }
            .buttonStyle(LinearButtonStyle(variant: .secondary, compact: true))
            .disabled(!active || exporting || (try? draft.query()) == nil)
        }
    }

    private func timeField(_ title: String, text: Binding<String>) -> some View {
        VStack(alignment: .leading, spacing: 4) {
            Text(title).font(DS.fontPriorityMeta).foregroundStyle(DS.muted)
            LinearTextField(
                text: text,
                prompt: "YYYY-MM-DD HH:mm",
                font: DS.fontCompact,
                height: DS.controlHeightCompact
            )
            .frame(width: 152)
            .accessibilityLabel("\(title)（北京时间）")
        }
    }

    @ViewBuilder
    private func rows(_ feed: Feed) -> some View {
        if !feed.error.isEmpty {
            HStack(spacing: 8) {
                SettlementManageNotice(text: feed.error)
                Button("重试") {
                    Task { await feed.load(replace: feed.items.isEmpty, online: true) }
                }
                .buttonStyle(LinearButtonStyle(variant: .secondary, compact: true))
                .disabled(!active || feed.loading)
            }
        }
        SettlementManageList(
            items: feed.items,
            emptyText: feed.loading ? "正在读取…" : (feed.error.isEmpty ? "暂无操作记录" : "数据暂不可用")
        ) { entryRow($0) }
        if feed.cursor != nil {
            Button(feed.loading ? "加载中…" : "加载更多") {
                Task { await feed.load(replace: false, online: true) }
            }
            .buttonStyle(LinearButtonStyle(variant: .secondary, compact: true))
            .disabled(!active || feed.loading)
        }
    }

    private func entryRow(_ entry: SettlementAuditEntry) -> some View {
        let isExpanded = expanded.contains(entry.id)
        return VStack(alignment: .leading, spacing: 6) {
            HStack(alignment: .firstTextBaseline, spacing: 10) {
                Text(verbatim: SettlementAuditLabels.label(entry.action))
                    .font(DS.fontBodySemibold)
                    .foregroundStyle(DS.ink)
                Text(verbatim: entry.actor_name)
                    .font(DS.fontCompact)
                    .foregroundStyle(DS.muted)
                if let change = Self.costChange(entry) {
                    Text(change)
                        .font(DS.fontCompactMedium)
                        .monospacedDigit()
                        .foregroundStyle(DS.ink)
                }
                Spacer(minLength: 8)
                Text(SettlementFormat.time(entry.created_at))
                    .font(DS.fontCompact)
                    .monospacedDigit()
                    .foregroundStyle(DS.muted)
                Button {
                    if isExpanded { expanded.remove(entry.id) } else { expanded.insert(entry.id) }
                } label: {
                    HStack(spacing: 4) {
                        Text("记录内容").font(DS.fontCompact)
                        Image(systemName: isExpanded ? "chevron.down" : "chevron.right")
                            .font(DS.iconFont(10, weight: .semibold))
                    }
                    .foregroundStyle(DS.muted)
                }
                .buttonStyle(.linearPlain)
                .accessibilityValue(isExpanded ? "已展开" : "已折叠")
            }
            if isExpanded {
                Text(verbatim: Self.payloadText(entry.payload))
                    .font(DS.fontMono11)
                    .foregroundStyle(DS.ink)
                    .textSelection(.enabled)
                    .fixedSize(horizontal: false, vertical: true)
                    .padding(10)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .linearSurface(.flat, radius: DS.insetRadius, background: DS.surfaceSubtle)
            }
        }
    }

    // MARK: - Reads

    /// Shows the rows of a filter. A changed filter starts a new feed, so replies for the old one are dropped with it.
    private func apply(_ filter: Filter) async {
        if applied != filter || feed == nil {
            applied = filter
            expanded = []
            do {
                feed = Self.makeFeed(api: settlement.api, query: try filter.query())
                filterError = ""
            } catch {
                feed = nil
                filterError = error.localizedDescription
            }
        }
        await feed?.load(replace: true, online: true)
    }

    static func makeFeed(api: SettlementAPI, query: [URLQueryItem]) -> Feed {
        Feed(
            fetch: { before in
                let page: SettlementAuditPage = try await api.get(
                    SettlementPath.audit,
                    query: query + (before.map { [URLQueryItem(name: "before", value: "\($0)")] } ?? [])
                )
                return (page.items, page.next_before)
            },
            merge: { shown, page in shown + page }
        )
    }

    private func export() async {
        guard !exporting, let query = try? draft.query() else { return }
        let connection = store.connectionKey
        exporting = true
        exportError = ""
        defer { exporting = false }
        do {
            let file = try await settlement.api.file(SettlementPath.auditExport, query: query)
            guard store.connectionKey == connection else { return }
            if try SettlementFilePanels.save(file) { store.showToast("已导出") }
        } catch {
            exportError = error.localizedDescription
        }
    }
}

enum SettlementAuditLabels {
    /// Actions the server still records, in the order the filter lists them.
    static let recorded: [(action: String, label: String)] = [
        ("add_vendor_members", "追加账号组成员"),
        ("renew_vendor", "整组续费"),
        ("save_vendor", "保存账号组默认设置"),
        ("archive_vendor", "归档账号组"),
        ("save_vendor_period", "保存账号组整组配置"),
        ("confirm_vendor_start", "确认账号组起点"),
        ("confirm_vendor_bill", "确认账号组账单依据"),
        ("settle_vendor", "账号组整组出单"),
        ("void_vendor", "账号组整组作废"),
        ("create_cycle", "创建周期"),
        ("edit_cycle", "修改成本与周期"),
        ("confirm_cycle_start", "确认周期起点"),
        ("mark_free", "标记免费"),
        ("upgrade_paid", "升级付费"),
        ("settle", "结算出单"),
        ("create_expense", "新增固定费用"),
        ("edit_expense", "修改固定费用"),
        ("settle_expense", "固定费用出单"),
        ("void_expense", "作废固定费用结算"),
        ("import_bill", "确认上游账单"),
        ("confirm_manual_basis", "确认补计依据"),
        ("bill_allocation", "确认账单分摊方式"),
        ("request_account_deletion", "结算后删除账号"),
        ("retry_account_deletion", "重试删除账号"),
        ("cancel_account_deletion", "取消删除账号"),
        ("account_deletion_done", "账号已删除"),
        ("account_deletion_failed", "账号删除未完成"),
        ("account_deletion_verify", "账号删除待核验"),
        ("mark_paid", "管理员标记结清"),
        ("netting_payment", "对冲结清"),
        ("void", "作废结算"),
    ]

    /// Actions found only in older records.
    private static let retired = [
        "reset_estimated": "撤销旧待确认成本配置",
        "confirm_local_billing": "确认本地计费依据",
        "merge": "合并订单",
        "submit": "付款方结清",
        "confirm": "管理员标记结清",
        "reject": "退回付款",
        "split": "拆分订单",
        "upstream_source_saved": "保存上游来源",
        "upstream_source_deleted": "删除上游来源",
    ]

    /// An unknown action keeps its wire name.
    static func label(_ action: String) -> String {
        recorded.first { $0.action == action }?.label ?? retired[action] ?? action
    }
}
