import AppKit
import SwiftUI
import UniformTypeIdentifiers

/// Matches `ProxyManagement` in `desktop/src/ProxyManagement.tsx`.
public struct ProxyManagementTabView: View {
    public let store: AppStore
    public let active: Bool
    public let online: Bool
    public let connectionKey: String

    enum ModalKind: Identifiable {
        case edit(ProxyManagedRow?)
        case batchAdd
        case confirmDelete([ProxyManagedRow])
        case quality(ProxyManagedRow, ProxyQualityResult)
        case credentials(ProxyManagedRow, ProxyCredentialsDTO)
        case accounts(ProxyManagedRow, [AccountIdentity])
        case results(String, [(name: String, ok: Bool, message: String)])
        case confirmExport(selectedCount: Int)
        case confirmImport(JSONValue)

        var id: String {
            switch self {
            case .edit(let r): return "edit-\(r?.id ?? 0)"
            case .batchAdd: return "batchAdd"
            case .confirmDelete(let rows): return "del-\(rows.map(\.id).description)"
            case .quality(let r, _): return "qual-\(r.id)"
            case .credentials(let r, _): return "cred-\(r.id)"
            case .accounts(let r, _): return "acc-\(r.id)"
            case .results(let t, _): return "res-\(t)"
            case .confirmExport(let n): return "export-\(n)"
            case .confirmImport: return "import"
            }
        }
    }

    /// The list endpoint only sorts by `id`, `name`, `protocol` and `account_count`.
    nonisolated static let sortChoices: [(value: String, label: String)] = [
        ("id:desc", "最新添加"),
        ("id:asc", "最早添加"),
        ("name:asc", "名称 ↑"),
        ("name:desc", "名称 ↓"),
        ("protocol:asc", "协议 ↑"),
        ("protocol:desc", "协议 ↓"),
        ("account_count:desc", "账号数 ↓"),
        ("account_count:asc", "账号数 ↑"),
    ]
    nonisolated static let pageSizes = [20, 50, 100, 200]

    nonisolated static func emptyListMessage(loading: Bool, failed: Bool, filtered: Bool) -> String {
        if loading { return "正在读取 IP" }
        if failed { return "IP 列表暂不可用" }
        return filtered ? "没有符合条件的 IP" : "暂无 IP"
    }

    @State var pageData: ProxyManagedPage = .empty
    @State var search: String = ""
    @State var appliedSearch: String = ""
    @State var protocolFilter: String = ""
    @State var statusFilter: String = ""
    @State var sortBy: String = "id"
    @State var sortOrder: String = "desc"
    @State var page: Int = 1
    @State var pageSize: Int = 20
    @State var selectedIds: Set<Int> = []
    @State var loading: Bool = false
    @State var busyLabel: String = ""
    @State var errorText: String = ""
    @State var messageText: String = ""
    @State var qualityById: [Int: ProxyQualityResult] = [:]
    @State var credentialsModalToken: UInt64?
    @State private var viewportWidth: CGFloat = 1100
    @State private var hoverCoordinator = ProxyRowHoverCoordinator()
    @State private var lastConnectionKey: String = ""

    private static let statusLabels: [String: String] = [
        "active": "启用", "inactive": "停用", "expired": "已到期", "error": "异常",
    ]
    private static let qualityLabels: [String: String] = [
        "healthy": "优质", "warn": "警告", "challenge": "挑战", "failed": "失败", "fail": "失败",
    ]
    static let qualityTargetLabels: [String: String] = [
        "pass": "通过", "warn": "警告", "fail": "失败", "challenge": "挑战",
    ]

    public init(store: AppStore, active: Bool, online: Bool, connectionKey: String) {
        self.store = store
        self.active = active
        self.online = online
        self.connectionKey = connectionKey
    }

    private var selectedRows: [ProxyManagedRow] {
        pageData.items.filter { selectedIds.contains($0.id) }
    }

    private let leftPinnedWidth: CGFloat = 148
    private let rightPinnedWidth: CGFloat = 156
    private let rowHeight: CGFloat = 54

    public var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            toolbarView
                .padding(16)

            if !messageText.isEmpty || !errorText.isEmpty || !online {
                VStack(alignment: .leading, spacing: 4) {
                    if !messageText.isEmpty {
                        Text(messageText).font(DS.fontCompactMedium).foregroundStyle(DS.good)
                    }
                    if !errorText.isEmpty {
                        HStack(spacing: 8) {
                            Text(errorText).font(DS.fontCompact).foregroundStyle(DS.bad)
                            Button("刷新核对") { Task { await loadPage() } }
                                .buttonStyle(LinearButtonStyle(variant: .secondary, compact: true))
                                .disabled(!online || loading || !busyLabel.isEmpty)
                        }
                    } else if !online {
                        Text("连接已断开").font(DS.fontCompact).foregroundStyle(DS.muted)
                    }
                }
                .padding(.horizontal, 16)
                .padding(.bottom, 10)
            }

            Rectangle().fill(DS.line).frame(height: 1)

            proxyTableSurface
                .onGeometryChange(for: CGFloat.self) { $0.size.width } action: { viewportWidth = $0 }

            Rectangle().fill(DS.line).frame(height: 1)

            paginationFooter
                .padding(.horizontal, 16)
                .padding(.vertical, 12)
        }
        .linearSurface(.flat, radius: DS.modalRadius, background: DS.surface)
        .onChange(of: online) { _, isOnline in
            guard !isOnline, let token = credentialsModalToken else { return }
            credentialsModalToken = nil
            store.dismissWindowModal(matching: token)
        }
        .task(id: search) {
            let trimmed = search.trimmingCharacters(in: .whitespacesAndNewlines)
            guard trimmed != appliedSearch else { return }
            try? await Task.sleep(for: .milliseconds(120))
            guard !Task.isCancelled else { return }
            page = 1
            appliedSearch = trimmed
        }
        .task(id: "\(connectionKey):\(active):\(online):\(page):\(pageSize):\(appliedSearch):\(protocolFilter):\(statusFilter):\(sortBy):\(sortOrder)") {
            if lastConnectionKey != connectionKey {
                lastConnectionKey = connectionKey
                pageData = .empty
                selectedIds = []
                qualityById = [:]
                errorText = ""
                messageText = ""
                busyLabel = ""
                search = ""
                appliedSearch = ""
                page = 1
            }
            guard active, online else { return }
            await loadPage()
        }
    }

    private var toolbarView: some View {
        VStack(alignment: .leading, spacing: 10) {
            HStack(spacing: 10) {
                LinearSearchField(
                    text: $search,
                    prompt: "搜索名称或地址",
                    height: DS.controlHeightCompact,
                    width: 340,
                    compactFont: true,
                    onSubmit: {
                        let trimmed = search.trimmingCharacters(in: .whitespacesAndNewlines)
                        if trimmed != appliedSearch {
                            page = 1
                            appliedSearch = trimmed
                        }
                    }
                )

                LinearSelect(
                    label: protocolFilter.isEmpty ? "全部协议" : protocolFilter.uppercased(),
                    accessibilityTitle: "协议筛选",
                    height: DS.controlHeightCompact,
                    minWidth: 112,
                    compactFont: true,
                    entries: [("", "全部协议"), ("http", "HTTP"), ("https", "HTTPS"), ("socks5", "SOCKS5"), ("socks5h", "SOCKS5H")].map { opt in
                        LinearMenuEntry(id: opt.0.isEmpty ? "__all__" : opt.0, title: opt.1, checked: protocolFilter == opt.0) {
                            protocolFilter = opt.0
                            page = 1
                        }
                    }
                )

                LinearSelect(
                    label: statusFilter.isEmpty ? "全部状态" : (Self.statusLabels[statusFilter] ?? statusFilter),
                    accessibilityTitle: "状态筛选",
                    height: DS.controlHeightCompact,
                    minWidth: 112,
                    compactFont: true,
                    entries: [("", "全部状态"), ("active", "启用"), ("inactive", "停用"), ("expired", "已到期")].map { opt in
                        LinearMenuEntry(id: opt.0.isEmpty ? "__all__" : opt.0, title: opt.1, checked: statusFilter == opt.0) {
                            statusFilter = opt.0
                            page = 1
                        }
                    }
                )

                let sortValue = "\(sortBy):\(sortOrder)"
                LinearSelect(
                    label: Self.sortChoices.first(where: { $0.value == sortValue })?.label ?? "最新添加",
                    accessibilityTitle: "IP 排序",
                    height: DS.controlHeightCompact,
                    minWidth: 112,
                    compactFont: true,
                    disabled: !busyLabel.isEmpty,
                    entries: Self.sortChoices.map { opt in
                        LinearMenuEntry(id: opt.value, title: opt.label, checked: sortValue == opt.value) {
                            let parts = opt.value.split(separator: ":").map(String.init)
                            sortBy = parts[0]
                            sortOrder = parts[1]
                            page = 1
                            selectedIds.removeAll()
                        }
                    }
                )

                Spacer()

                Text("\(pageData.total) 个 IP")
                    .font(DS.fontCompactMedium)
                    .monospacedDigit()
                    .foregroundStyle(DS.muted)
            }

            HStack(spacing: 8) {
                if !selectedRows.isEmpty {
                    HStack(spacing: 8) {
                        Text("已选择 \(selectedRows.count) 项")
                            .font(DS.fontCompactSemibold)
                            .monospacedDigit()
                            .foregroundStyle(DS.ink)
                        Button("批量测试") { Task { await runDiagnose(rows: selectedRows, quality: false) } }
                            .buttonStyle(LinearButtonStyle(variant: .secondary, compact: true))
                        Button("批量质量检测") { Task { await runDiagnose(rows: selectedRows, quality: true) } }
                            .buttonStyle(LinearButtonStyle(variant: .secondary, compact: true))
                        Button("批量删除") { presentModal(.confirmDelete(selectedRows)) }
                            .buttonStyle(LinearButtonStyle(variant: .danger, compact: true))
                        Button("取消选择") { selectedIds.removeAll() }
                            .buttonStyle(LinearButtonStyle(variant: .ghost, compact: true))
                    }
                }

                Spacer()

                LinearIconButton(
                    systemName: "arrow.clockwise",
                    label: "刷新 IP 列表",
                    size: 13,
                    boxSize: DS.controlHeightCompact,
                    bordered: true,
                    disabled: !online || loading || !busyLabel.isEmpty
                ) {
                    Task { await loadPage() }
                }

                LinearMenuIconTrigger(
                    systemName: "ellipsis",
                    label: "更多代理操作",
                    titleText: "更多",
                    boxSize: DS.controlHeightCompact,
                    bordered: true,
                    disabled: !online || !busyLabel.isEmpty,
                    entries: [
                        LinearMenuEntry(id: "batch", title: "批量添加") { presentModal(.batchAdd) },
                        LinearMenuEntry(id: "import", title: "导入 JSON") { Task { await importJSON() } },
                        LinearMenuEntry(id: "export", title: selectedIds.isEmpty ? "导出筛选结果" : "导出所选") {
                            presentModal(.confirmExport(selectedCount: selectedIds.count))
                        },
                    ]
                )

                Button {
                    presentModal(.edit(nil))
                } label: {
                    HStack(spacing: 5) {
                        Image(systemName: "plus")
                            .font(DS.iconFont(12, weight: .semibold))
                        Text("新增 IP")
                    }
                }
                .buttonStyle(LinearButtonStyle(variant: .primary, compact: true))
                .disabled(!online || !busyLabel.isEmpty)
            }
        }
    }

    private var middleAvailableWidth: CGFloat {
        max(0, viewportWidth - leftPinnedWidth - rightPinnedWidth - 2)
    }

    private var middleMinWidth: CGFloat {
        732
    }

    private var extraWidth: CGFloat {
        max(0, middleAvailableWidth - middleMinWidth)
    }

    @ViewBuilder
    private var proxyTableSurface: some View {
        let allChecked = !pageData.items.isEmpty && pageData.items.allSatisfy { selectedIds.contains($0.id) }
        if pageData.items.isEmpty {
            VStack(spacing: 0) {
                HStack(spacing: 0) {
                    leftPinnedHeader(allChecked: allChecked)
                    Rectangle().fill(DS.line).frame(width: 1, height: DS.tableHeaderHeight)
                    // The header widens with `viewportWidth`, so it must not size this row: laid out
                    // in-line it would push the measured width past the container on every pass.
                    DS.clear
                        .frame(maxWidth: .infinity, minHeight: DS.tableHeaderHeight, maxHeight: DS.tableHeaderHeight)
                        .overlay(alignment: .leading) { middleHeader }
                        .clipped()
                    Rectangle().fill(DS.line).frame(width: 1, height: DS.tableHeaderHeight)
                    rightPinnedHeader
                }
                .background(DS.surfaceSubtle)

                Rectangle().fill(DS.line).frame(height: 1)

                LinearEmptyState(
                    icon: errorText.isEmpty ? "network" : "exclamationmark.triangle",
                    message: Self.emptyListMessage(
                        loading: loading,
                        failed: !errorText.isEmpty,
                        filtered: !appliedSearch.isEmpty || !protocolFilter.isEmpty || !statusFilter.isEmpty
                    )
                )
            }
        } else {
            HStack(alignment: .top, spacing: 0) {
                // Sticky Left: Checkbox + Name (DESIGN.md line 32)
                VStack(spacing: 0) {
                    leftPinnedHeader(allChecked: allChecked)
                        .background(DS.surfaceSubtle)
                    Rectangle().fill(DS.line).frame(height: 1)
                    ForEach(Array(pageData.items.enumerated()), id: \.element.id) { idx, row in
                        leftPinnedCell(row)
                        if idx < pageData.items.count - 1 {
                            Rectangle().fill(DS.hairline).frame(height: 0.5)
                        }
                    }
                }
                .frame(width: leftPinnedWidth)

                Rectangle().fill(DS.line).frame(width: 1)

                // Horizontally Scrollable Middle Columns
                ScrollView(.horizontal, showsIndicators: false) {
                    VStack(spacing: 0) {
                        middleHeader
                            .background(DS.surfaceSubtle)
                        Rectangle().fill(DS.line).frame(height: 1)
                        ForEach(Array(pageData.items.enumerated()), id: \.element.id) { idx, row in
                            middleRowCells(row)
                            if idx < pageData.items.count - 1 {
                                Rectangle().fill(DS.hairline).frame(height: 0.5)
                            }
                        }
                    }
                    .frame(minWidth: max(middleMinWidth, middleAvailableWidth), alignment: .leading)
                }
                .focusEffectDisabled()

                Rectangle().fill(DS.line).frame(width: 1)

                // Sticky Right: Single-row Actions (DESIGN.md line 32 & proxy-management.css:270)
                VStack(spacing: 0) {
                    rightPinnedHeader
                        .background(DS.surfaceSubtle)
                    Rectangle().fill(DS.line).frame(height: 1)
                    ForEach(Array(pageData.items.enumerated()), id: \.element.id) { idx, row in
                        rightPinnedCell(row)
                        if idx < pageData.items.count - 1 {
                            Rectangle().fill(DS.hairline).frame(height: 0.5)
                        }
                    }
                }
                .frame(width: rightPinnedWidth)
            }
        }
    }

    private func leftPinnedHeader(allChecked: Bool) -> some View {
        HStack(spacing: 8) {
            LinearCheckbox(isChecked: allChecked, accessibilityTitle: "全选 IP") {
                if allChecked { selectedIds.removeAll() } else { selectedIds = Set(pageData.items.map(\.id)) }
            }
            .frame(width: 20, alignment: .leading)

            sortHead("名称", key: "name", width: leftPinnedWidth - 48)
        }
        .padding(.horizontal, 10)
        .frame(width: leftPinnedWidth, height: DS.tableHeaderHeight, alignment: .leading)
    }

    private var rightPinnedHeader: some View {
        colHead("操作", width: rightPinnedWidth - 20)
            .padding(.horizontal, 10)
            .frame(width: rightPinnedWidth, height: DS.tableHeaderHeight, alignment: .leading)
    }

    private var middleHeader: some View {
        HStack(spacing: 8) {
            sortHead("协议", key: "protocol", width: 64)
            colHead("地址", width: 146 + round(extraWidth * 0.28))
            colHead("认证", width: 76)
            colHead("地理位置", width: 108 + round(extraWidth * 0.32))
            sortHead("账号数", key: "account_count", width: 74)
            colHead("延迟与质量", width: 112 + round(extraWidth * 0.24))
            colHead("有效期", width: 88 + round(extraWidth * 0.16))
            colHead("状态", width: 52)
            Spacer(minLength: 0)
        }
        .padding(.horizontal, 10)
        .frame(height: DS.tableHeaderHeight)
    }

    private func colHead(_ title: String, width: CGFloat) -> some View {
        Text(title).font(DS.fontTableHeader).foregroundStyle(DS.muted).frame(width: width, alignment: .leading)
    }

    private func sortHead(_ title: String, key: String, width: CGFloat) -> some View {
        Button {
            if sortBy == key {
                sortOrder = sortOrder == "asc" ? "desc" : "asc"
            } else {
                sortBy = key
                sortOrder = "desc"
            }
            page = 1
        } label: {
            HStack(spacing: 3) {
                Text(title)
                if sortBy == key {
                    Image(systemName: sortOrder == "asc" ? "arrow.up" : "arrow.down").font(DS.iconFont(9))
                }
            }
            .font(DS.fontTableHeader)
            .foregroundStyle(DS.muted)
            .frame(width: width, alignment: .leading)
        }
        .buttonStyle(.linearPlain)
        .disabled(!busyLabel.isEmpty)
    }

    private func leftPinnedCell(_ row: ProxyManagedRow) -> some View {
        let isSelected = selectedIds.contains(row.id)
        return ProxyRowHoverSurface(rowId: row.id, isSelected: isSelected, coordinator: hoverCoordinator) {
            HStack(spacing: 8) {
                LinearCheckbox(isChecked: isSelected, accessibilityTitle: "选择 \(row.name)") {
                    if isSelected { selectedIds.remove(row.id) } else { selectedIds.insert(row.id) }
                }
                .frame(width: 20, alignment: .leading)

                Text(row.name)
                    .font(DS.fontBodySemibold)
                    .foregroundStyle(DS.ink)
                    .lineLimit(1)
                    .help(row.name)
                    .frame(maxWidth: .infinity, alignment: .leading)
            }
            .padding(.horizontal, 10)
            .frame(width: leftPinnedWidth, height: rowHeight, alignment: .leading)
        }
    }

    private func middleRowCells(_ row: ProxyManagedRow) -> some View {
        let isSelected = selectedIds.contains(row.id)
        let hasAuth = row.username_set == true || row.password_set == true
        let locParts = [row.country, row.region, row.city].compactMap { $0 }.filter { !$0.isEmpty }
        var seenLoc = Set<String>()
        let locationText = locParts.filter { seenLoc.insert($0).inserted }.joined(separator: " · ")

        return ProxyRowHoverSurface(rowId: row.id, isSelected: isSelected, coordinator: hoverCoordinator) {
            HStack(spacing: 8) {
                HStack(spacing: 0) {
                    Text(verbatim: row.protocolName.uppercased())
                        .font(DS.fontBadge)
                        .foregroundStyle(DS.accent)
                        .lineLimit(1)
                        .fixedSize(horizontal: true, vertical: false)
                        .padding(.horizontal, 6)
                        .padding(.vertical, 3)
                        .background(DS.accentBg)
                        .clipShape(RoundedRectangle(cornerRadius: DS.insetRadius))
                }
                .frame(width: 64, alignment: .leading)

                HStack(spacing: 4) {
                    Text(verbatim: row.formattedAddress)
                        .font(DS.fontPriorityMeta).monospacedDigit()
                        .foregroundStyle(DS.ink)
                        .lineLimit(1)
                    LinearCopyIconButton(
                        value: row.formattedAddress,
                        label: "复制 \(row.name) 地址",
                        onCopied: { messageText = "已复制 \(row.name) 地址" }
                    )
                    .disabled(!online || !busyLabel.isEmpty)
                }
                .frame(width: 146 + round(extraWidth * 0.28), alignment: .leading)

                SwiftUI.Group {
                    if hasAuth {
                        Button {
                            Task { await showCredentials(row) }
                        } label: {
                            HStack(spacing: 4) {
                                Text("••••••")
                                    .font(DS.fontPriorityMeta).monospacedDigit()
                                    .lineLimit(1)
                                    .fixedSize(horizontal: true, vertical: false)
                                Image(systemName: "eye")
                                    .font(DS.iconFont(10))
                            }
                            .foregroundStyle(DS.muted)
                            .padding(.horizontal, 6)
                            .padding(.vertical, 3)
                            .background(DS.hover)
                            .clipShape(RoundedRectangle(cornerRadius: DS.insetRadius))
                        }
                        .buttonStyle(.linearPlain)
                        .disabled(!online || !busyLabel.isEmpty)
                        .help("查看 \(row.name) 认证")
                        .accessibilityLabel("查看 \(row.name) 认证")
                    } else {
                        Text("—")
                            .font(DS.fontCompact)
                            .foregroundStyle(DS.muted)
                    }
                }
                .frame(width: 76, alignment: .leading)

                Text(locationText.isEmpty ? "—" : locationText)
                    .font(DS.fontCompact)
                    .foregroundStyle(locationText.isEmpty ? DS.muted : DS.ink)
                    .lineLimit(1)
                    .help(locationText)
                    .frame(width: 108 + round(extraWidth * 0.32), alignment: .leading)

                Button {
                    Task { await showAccounts(row) }
                } label: {
                    Text("\(row.account_count ?? 0) 个账号")
                        .font(DS.fontResetTimeSemibold)
                        .monospacedDigit()
                        .foregroundStyle(DS.accent)
                        .padding(.horizontal, 7)
                        .padding(.vertical, 3)
                        .background(DS.accentBg)
                        .clipShape(Capsule())
                }
                .buttonStyle(.linearPlain)
                .disabled(!online || !busyLabel.isEmpty)
                .frame(width: 74, alignment: .leading)

                VStack(alignment: .leading, spacing: 3) {
                    if row.latency_status == "failed" {
                        Text("连接失败")
                            .font(DS.fontResetTimeSemibold)
                            .foregroundStyle(DS.bad)
                            .padding(.horizontal, 7)
                            .padding(.vertical, 2)
                            .background(DS.badBg)
                            .clipShape(RoundedRectangle(cornerRadius: DS.badgeRadius))
                    } else if let ms = row.latency_ms {
                        Text("\(ms) ms")
                            .font(DS.fontResetTimeSemibold)
                            .monospacedDigit()
                            .foregroundStyle(ms <= 1000 ? DS.good : DS.warn)
                            .padding(.horizontal, 7)
                            .padding(.vertical, 2)
                            .background(ms <= 1000 ? DS.goodBg : DS.warnBg)
                            .clipShape(RoundedRectangle(cornerRadius: DS.badgeRadius))
                    } else {
                        Text("未测试")
                            .font(DS.fontCompact)
                            .foregroundStyle(DS.muted)
                    }
                    if let qGrade = row.quality_grade, !qGrade.isEmpty {
                        let scorePart = row.quality_score.map { "/\($0)" } ?? ""
                        let statusPart = Self.qualityLabels[row.quality_status ?? ""] ?? ""
                        let cachedQ = qualityById[row.id]
                        Button {
                            if let cachedQ {
                                presentModal(.quality(row, cachedQ))
                            }
                        } label: {
                            HStack(spacing: 4) {
                                Text("质量 \(qGrade)\(scorePart)")
                                    .foregroundStyle(DS.muted)
                                if !statusPart.isEmpty {
                                    Text(statusPart)
                                        .foregroundStyle(
                                            row.quality_status == "healthy"
                                                ? DS.good
                                                : ((row.quality_status == "failed" || row.quality_status == "fail") ? DS.bad : DS.warn)
                                        )
                                }
                            }
                            .font(DS.fontResetTime)
                            .monospacedDigit()
                        }
                        .buttonStyle(.linearPlain)
                        .disabled(cachedQ == nil)
                    }
                }
                .frame(width: 112 + round(extraWidth * 0.24), alignment: .leading)

                Text(row.expires_at == nil ? "长期有效" : BeijingTime.fullTime(row.expires_at))
                    .font(DS.fontCompact)
                    .monospacedDigit()
                    .foregroundStyle(row.status == "expired" ? DS.bad : DS.muted)
                    .lineLimit(1)
                    .frame(width: 88 + round(extraWidth * 0.16), alignment: .leading)

                Button {
                    Task { await toggleRowStatus(row) }
                } label: {
                    Text(Self.statusLabels[row.status] ?? row.status)
                        .font(DS.fontResetTimeSemibold)
                        .foregroundStyle(row.status == "active" ? DS.good : DS.muted)
                        .padding(.horizontal, 7)
                        .padding(.vertical, 3)
                        .background(row.status == "active" ? DS.goodBg : DS.hover)
                        .clipShape(RoundedRectangle(cornerRadius: DS.insetRadius))
                }
                .buttonStyle(.linearPlain)
                .disabled(!online || !busyLabel.isEmpty)
                .accessibilityLabel("\(row.status == "active" ? "停用" : "启用") \(row.name)")
                .frame(width: 52, alignment: .leading)

                Spacer(minLength: 0)
            }
            .padding(.horizontal, 10)
            .frame(height: rowHeight)
        }
    }

    private func rightPinnedCell(_ row: ProxyManagedRow) -> some View {
        let isSelected = selectedIds.contains(row.id)
        return ProxyRowHoverSurface(rowId: row.id, isSelected: isSelected, coordinator: hoverCoordinator) {
            HStack(spacing: 2) {
                ProxyActionCellButton(icon: "checkmark", label: "测试", destructive: false, disabled: !online || !busyLabel.isEmpty) {
                    Task { await runDiagnose(rows: [row], quality: false) }
                }
                ProxyActionCellButton(icon: "checkmark.shield", label: "质量", destructive: false, disabled: !online || !busyLabel.isEmpty) {
                    Task { await runDiagnose(rows: [row], quality: true) }
                }
                ProxyActionCellButton(icon: "pencil", label: "编辑", destructive: false, disabled: !online || !busyLabel.isEmpty) {
                    presentModal(.edit(row))
                }
                ProxyActionCellButton(icon: "trash", label: "删除", destructive: true, disabled: !online || !busyLabel.isEmpty) {
                    presentModal(.confirmDelete([row]))
                }
            }
            .padding(.horizontal, 8)
            .frame(width: rightPinnedWidth, height: rowHeight, alignment: .leading)
        }
    }

    private var paginationFooter: some View {
        HStack(spacing: 10) {
            Text("每页")
                .font(DS.fontCompact)
                .foregroundStyle(DS.muted)

            LinearSelect(
                label: "\(pageSize)",
                accessibilityTitle: "每页数量",
                height: 32,
                width: 68,
                compactFont: true,
                entries: Self.pageSizes.map { sz in
                    LinearMenuEntry(id: "\(sz)", title: "\(sz)", checked: pageSize == sz) {
                        pageSize = sz
                        page = 1
                    }
                }
            )

            Spacer()

            Text("第 \(page)/\(max(1, pageData.pages)) 页")
                .font(DS.fontCompact)
                .monospacedDigit()
                .foregroundStyle(DS.muted)

            Button("上一页") { page = max(1, page - 1) }
                .buttonStyle(LinearButtonStyle(variant: .secondary, compact: true))
                .disabled(page <= 1 || loading)

            Button("下一页") { page += 1 }
                .buttonStyle(LinearButtonStyle(variant: .secondary, compact: true))
                .disabled(page >= max(1, pageData.pages) || loading)
        }
    }
}

@MainActor
private final class ProxyRowHoverCoordinator {
    private struct Listener {
        let token: UUID
        let setHovered: (Bool) -> Void
    }

    private var hoveredRowId: Int?
    private var listeners: [Int: [Listener]] = [:]

    func register(rowId: Int, setHovered: @escaping (Bool) -> Void) -> UUID {
        let token = UUID()
        listeners[rowId, default: []].append(Listener(token: token, setHovered: setHovered))
        setHovered(hoveredRowId == rowId)
        return token
    }

    func unregister(rowId: Int, token: UUID?) {
        guard let token else { return }
        listeners[rowId]?.removeAll { $0.token == token }
        if listeners[rowId]?.isEmpty == true {
            listeners.removeValue(forKey: rowId)
        }
    }

    func setHover(rowId: Int, hovering: Bool) {
        let next: Int? = hovering ? rowId : (hoveredRowId == rowId ? nil : hoveredRowId)
        guard next != hoveredRowId else { return }
        let prev = hoveredRowId
        hoveredRowId = next
        if let prev, let prevListeners = listeners[prev] {
            for item in prevListeners { item.setHovered(false) }
        }
        if let next, let nextListeners = listeners[next] {
            for item in nextListeners { item.setHovered(true) }
        }
    }
}

private struct ProxyRowHoverSurface<Content: View>: View {
    let rowId: Int
    let isSelected: Bool
    let coordinator: ProxyRowHoverCoordinator
    @ViewBuilder let content: () -> Content

    @State private var isHovered: Bool = false
    @State private var token: UUID?

    var body: some View {
        content()
            .background(isSelected ? DS.accentBg : (isHovered ? DS.rowHover : DS.surface))
            .onAppear {
                token = coordinator.register(rowId: rowId) { isHovered = $0 }
            }
            .onDisappear {
                coordinator.unregister(rowId: rowId, token: token)
                token = nil
            }
            .onHover { coordinator.setHover(rowId: rowId, hovering: $0) }
    }
}

private struct ProxyActionCellButton: View {
    let icon: String
    let label: String
    let destructive: Bool
    let disabled: Bool
    let action: () -> Void
    @State private var hovered: Bool = false

    var body: some View {
        Button(action: action) {
            VStack(spacing: 3) {
                Image(systemName: icon)
                    .font(DS.iconFont(12, weight: .medium))
                Text(label)
                    .font(DS.fontResetTime)
            }
            .foregroundStyle(destructive ? DS.bad : (hovered && !disabled ? DS.ink : DS.muted))
            .frame(width: 33, height: 36)
            .background(hovered && !disabled ? (destructive ? DS.badBg : DS.hover) : DS.clear)
            .clipShape(RoundedRectangle(cornerRadius: DS.insetRadius))
            .contentShape(Rectangle())
        }
        .buttonStyle(.linearPlain)
        .disabled(disabled)
        .onHover { hovered = $0 }
        .help(label)
    }
}
