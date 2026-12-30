import AppKit
import SwiftUI

/// The record list with its fixed header and user column. The page above it follows the filters, the
/// loading state and every snapshot; this is only rebuilt for its columns and for the records.
struct RecordsTableView: View, Equatable {
    let store: AppStore
    let columns: [RecordColumnSpec]
    let onScrolled: (Bool) -> Void
    let onFooterNear: (Bool) -> Void

    private var feed: RecordFeedStore { store.records.feed }

    /// The closures only write the page's own state, so they do not count.
    nonisolated static func == (a: Self, b: Self) -> Bool {
        a.store === b.store && a.columns == b.columns
    }

    var body: some View {
        let outdated = !feed.previousItems.isEmpty
        let rows = outdated ? feed.previousItems : feed.items

        WideTable(minRowWidth: RecordRowLayout.fixedWidth + RecordColumnSpec.dataWidth(columns: columns)) { metrics in
            let layout = RecordRowLayout(columns: columns, metrics: metrics)
            RecordsHeaderView(layout: layout)

            Rectangle().fill(DS.line).frame(height: 1)

            if rows.isEmpty {
                LinearEmptyState(
                    icon: feed.error.isEmpty ? "doc.text.magnifyingglass" : "exclamationmark.triangle",
                    message: feed.loading ? "正在读取记录…" : (feed.error.isEmpty ? "暂无记录" : "记录暂不可用")
                )
                .centeredInPane(metrics)
                Spacer(minLength: 0)
            } else {
                RecordsListView(store: store, rows: rows, outdated: outdated, layout: layout, onScrolled: onScrolled)
                    .id(feed.listRevision)
            }
        }
        .linearSurface(.flat, radius: DS.cardRadius, background: DS.surface)
        // Attached outside the scroll view so the flag resets when the table is replaced
        // by the empty state.
        .onPreferenceChange(RecordsFooterNearKey.self) { onFooterNear($0) }
    }
}

/// What every row of the table is laid out by.
private struct RecordRowLayout: Equatable {
    /// The user column and the line after it.
    static let fixedWidth = RecordColumnSpec.userColumnWidth + 1

    let columns: [RecordColumnSpec]
    let metrics: WideTableMetrics

    var dataWidth: CGFloat { metrics.rowWidth - Self.fixedWidth }
}

private struct RecordsListView: View {
    let store: AppStore
    let rows: [RecordTableRow]
    /// The rows are those of an earlier query, faded and out of reach until the current one answers.
    let outdated: Bool
    let layout: RecordRowLayout
    let onScrolled: (Bool) -> Void

    /// Where the list was when it was left, until it has been scrolled there again.
    @State private var leftAt: Int?

    init(
        store: AppStore,
        rows: [RecordTableRow],
        outdated: Bool,
        layout: RecordRowLayout,
        onScrolled: @escaping (Bool) -> Void
    ) {
        self.store = store
        self.rows = rows
        self.outdated = outdated
        self.layout = layout
        self.onScrolled = onScrolled
        let topRow = store.records.feed.topRow
        self._leftAt = State(initialValue: topRow == rows.first?.id ? nil : topRow)
    }

    var body: some View {
        let lastRowId = rows.last?.id
        GeometryReader { viewport in
            ScrollViewReader { proxy in
                WideTableRows(metrics: layout.metrics) {
                    VStack(spacing: 0) {
                        LazyVStack(spacing: 0) {
                            ForEach(rows) { item in
                                RecordRowView(
                                    item: item,
                                    layout: layout,
                                    last: item.id == lastRowId,
                                    onTap: { store.openRecordDetail(id: item.id, seed: item.record) },
                                    onTop: { rowReachedTop(item.id, proxy) }
                                )
                                .equatable()
                            }
                        }
                        .opacity(outdated ? 0.45 : 1)
                        .allowsHitTesting(!outdated)

                        if !outdated {
                            RecordsFooterView(
                                feed: store.records.feed,
                                metrics: layout.metrics,
                                viewportHeight: viewport.size.height
                            )
                        }
                    }
                    .onGeometryChange(for: Bool.self) { $0.frame(in: .scrollView(axis: .vertical)).minY < -8 } action: { onScrolled($0) }
                }
                .onAppear {
                    if let leftAt { proxy.scrollTo(leftAt, anchor: .top) }
                }
            }
        }
    }

    /// The layout passes of a list that has just appeared can undo its first scroll, so it is repeated
    /// until the first row has made way.
    private func rowReachedTop(_ id: Int, _ proxy: ScrollViewProxy) {
        if let leftAt, id == rows.first?.id {
            proxy.scrollTo(leftAt, anchor: .top)
            return
        }
        if leftAt != nil { leftAt = nil }
        store.records.feed.topRow = id
    }
}

/// The paging row under the list, apart from it because it follows the loading state.
private struct RecordsFooterView: View {
    let feed: RecordFeedStore
    let metrics: WideTableMetrics
    let viewportHeight: CGFloat

    var body: some View {
        Rectangle().fill(DS.line).frame(height: 1)
        HStack(spacing: 8) {
            if !feed.pageError.isEmpty {
                Text(feed.pageError)
                    .font(DS.fontCompact)
                    .foregroundStyle(DS.bad)
                Button("重试加载") {
                    Task { await feed.loadMore(retry: true) }
                }
                .buttonStyle(LinearButtonStyle(variant: .secondary, compact: true))
            } else if feed.loading || feed.loadingMore {
                Text("正在读取…")
                    .font(DS.fontResetTime)
                    .foregroundStyle(DS.muted)
            } else if feed.cursor != nil {
                // For a window too tall to scroll its first page.
                Button("加载更多") {
                    Task { await feed.loadMore() }
                }
                .buttonStyle(LinearButtonStyle(variant: .ghost, compact: true))
            } else {
                Text("已全部加载")
                    .font(DS.fontResetTime)
                    .foregroundStyle(DS.muted)
            }
        }
        .frame(maxWidth: .infinity, minHeight: DS.controlHeightCompact)
        .padding(.horizontal, 12)
        .padding(.vertical, 6)
        .centeredInPane(metrics)
        .background(
            GeometryReader { geo in
                DS.clear.preference(
                    key: RecordsFooterNearKey.self,
                    value: RecordPagination.footerNear(
                        footerMinY: geo.frame(in: .scrollView(axis: .vertical)).minY,
                        viewportHeight: viewportHeight
                    )
                )
            }
        )
    }
}

private struct RecordsHeaderView: View {
    let layout: RecordRowLayout

    var body: some View {
        HStack(spacing: 0) {
            HStack(spacing: 0) {
                Text("用户")
                    .font(DS.fontTableHeader)
                    .foregroundStyle(DS.muted)
                    .padding(.horizontal, RecordColumnSpec.userCellPadding)
                    .frame(width: RecordColumnSpec.userColumnWidth, height: DS.tableHeaderHeight, alignment: .leading)
                    .background(DS.surfaceSubtle)
                Rectangle().fill(DS.line).frame(width: 1, height: DS.tableHeaderHeight)
            }
            .heldAtPaneEdge(layout.metrics)

            HStack(spacing: RecordColumnSpec.columnSpacing) {
                if layout.columns.contains(.apiKey) {
                    headerCell("API 密钥", width: RecordColumnSpec.apiKey.width)
                }
                headerCell("时间", width: RecordColumnSpec.timeColumnWidth)
                ForEach(layout.columns.filter { $0 != .apiKey }, id: \.rawValue) { col in
                    headerCell(
                        col.label,
                        width: col.width,
                        trailing: col == .cost || col == .tokens || col == .latency
                    )
                }
            }
            .padding(.horizontal, RecordColumnSpec.cellPadding)
        }
        .frame(width: layout.metrics.tableWidth, height: DS.tableHeaderHeight, alignment: .leading)
        .background(DS.surfaceSubtle)
    }

    private func headerCell(_ title: String, width: CGFloat, trailing: Bool = false) -> some View {
        Text(title)
            .font(DS.fontTableHeader)
            .foregroundStyle(DS.muted)
            .frame(width: width, alignment: trailing ? .trailing : .leading)
    }
}

private struct RecordsFooterNearKey: PreferenceKey {
    static let defaultValue: Bool = false
    static func reduce(value: inout Bool, nextValue: () -> Bool) {
        value = value || nextValue()
    }
}

struct RecordTypeBadges: View {
    let row: UsageRecord
    var body: some View {
        let rt = RecordFormatting.requestTypeKey(row)
        let tone = requestTypeColors(rt.key)
        SwiftUI.Group {
            if row.native_compaction_v2 == true {
                ViewThatFits(in: .horizontal) {
                    HStack(spacing: 3) {
                        typeBadge(rt.label, fg: tone.fg, bg: tone.bg)
                        typeBadge("压缩", fg: DS.recordCompactFg, bg: DS.recordCompactBg)
                    }
                    VStack(alignment: .leading, spacing: 2) {
                        typeBadge(rt.label, fg: tone.fg, bg: tone.bg)
                        typeBadge("压缩", fg: DS.recordCompactFg, bg: DS.recordCompactBg)
                    }
                }
            } else {
                typeBadge(rt.label, fg: tone.fg, bg: tone.bg)
            }
        }
    }

    private func typeBadge(_ text: String, fg: Color, bg: Color) -> some View {
        Text(text)
            .font(DS.fontResetTimeMedium)
            .lineLimit(1)
            .fixedSize(horizontal: true, vertical: false)
            .foregroundStyle(fg)
            .padding(.horizontal, 4)
            .padding(.vertical, 1)
            .background(bg)
            .clipShape(RoundedRectangle(cornerRadius: DS.badgeRadius))
    }

    private func requestTypeColors(_ key: String) -> (fg: Color, bg: Color) {
        switch key {
        case "stream": return (DS.recordStreamFg, DS.recordStreamBg)
        case "ws_v2": return (DS.recordWsFg, DS.recordWsBg)
        case "cyber": return (DS.bad, DS.badBg)
        case "live": return (DS.windowEmerald, DS.windowEmeraldBg)
        case "unknown": return (DS.warn, DS.warnBg)
        default: return (DS.recordSyncFg, DS.recordSyncBg)
        }
    }
}

/// Equal for equal values: the closures only name this row.
private struct RecordRowView: View, Equatable {
    let item: RecordTableRow
    let layout: RecordRowLayout
    let last: Bool
    let onTap: () -> Void
    /// Called when the row becomes the one at the top of the pane.
    let onTop: () -> Void

    @State private var isHovered: Bool = false

    nonisolated static func == (a: Self, b: Self) -> Bool {
        a.item == b.item && a.layout == b.layout && a.last == b.last
    }

    var body: some View {
        let height = item.height(model: layout.columns.contains(.model), latency: layout.columns.contains(.latency))
        VStack(spacing: 0) {
            HStack(spacing: 0) {
                HStack(spacing: 0) {
                    userCell(height: height)
                    Rectangle().fill(DS.line).frame(width: 1)
                }
                .heldAtPaneEdge(layout.metrics)
                dataCells(height: height)
            }
            .frame(height: height)
            .onHover { isHovered = $0 }

            if !last {
                Rectangle().fill(DS.hairline).frame(height: 0.5)
            }
        }
        // One point down, where a row scrolled to the top still is after rounding.
        .onGeometryChange(for: Bool.self) { geometry in
            let frame = geometry.frame(in: .scrollView(axis: .vertical))
            return frame.minY <= 1 && frame.maxY > 1
        } action: { atTop in
            if atTop { onTop() }
        }
    }

    private func userCell(height: CGFloat) -> some View {
        let row = item.record
        return Button(action: onTap) {
            VStack(alignment: .leading, spacing: 2) {
                Text(row.user_name ?? row.user_email ?? "#\(row.user_id)")
                    .font(DS.fontCompactSemibold)
                    .foregroundStyle(DS.ink)
                    .lineLimit(1)
                Text("#\(row.user_id)")
                    .font(DS.fontResetTime)
                    .monospacedDigit()
                    .foregroundStyle(DS.muted)
            }
            .padding(.horizontal, RecordColumnSpec.userCellPadding)
            .frame(width: RecordColumnSpec.userColumnWidth, height: height, alignment: .leading)
            .background(isHovered ? DS.rowHover : DS.surface)
            .contentShape(Rectangle())
        }
        .buttonStyle(.linearPlain)
        .help("\(row.user_name ?? row.user_email ?? "用户") #\(row.user_id)")
    }

    private func dataCells(height: CGFloat) -> some View {
        HStack(spacing: RecordColumnSpec.columnSpacing) {
            if layout.columns.contains(.apiKey) {
                cellView(.apiKey)
            }
            Text(BeijingTime.fullTime(item.record.created_at))
                .font(DS.fontPriorityMeta)
                .monospacedDigit()
                .lineLimit(1)
                .foregroundStyle(DS.muted)
                .frame(width: RecordColumnSpec.timeColumnWidth, alignment: .leading)
            ForEach(layout.columns.filter { $0 != .apiKey }, id: \.rawValue) { col in
                cellView(col)
            }
        }
        .padding(.horizontal, RecordColumnSpec.cellPadding)
        .frame(width: layout.dataWidth, height: height, alignment: .leading)
        .background(isHovered ? DS.rowHover : DS.surface)
        .contentShape(Rectangle())
        .onTapGesture(perform: onTap)
    }

    @ViewBuilder
    private func cellView(_ col: RecordColumnSpec) -> some View {
        let row = item.record
        let steps = item.route
        switch col {
        case .apiKey:
            VStack(alignment: .leading, spacing: 2) {
                Text(row.api_key_name ?? "API 密钥")
                    .font(DS.fontCompact)
                    .foregroundStyle(DS.ink)
                    .lineLimit(1)
                Text("#\(row.api_key_id)")
                    .font(DS.fontPriorityMeta).monospacedDigit()
                    .foregroundStyle(DS.muted)
            }
            .frame(width: col.width, alignment: .leading)
            .help("\(row.api_key_name ?? "API 密钥") #\(row.api_key_id)")

        case .account:
            Text(row.account_name ?? "#\(row.account_id)")
                .font(DS.fontCompact)
                .foregroundStyle(DS.ink)
                .lineLimit(1)
                .frame(width: col.width, alignment: .leading)
                .help("\(row.account_name ?? "账户") #\(row.account_id)")

        case .model:
            VStack(alignment: .leading, spacing: 2) {
                if steps.isEmpty {
                    Text("—")
                        .font(DS.fontCompact)
                        .foregroundStyle(DS.muted)
                } else {
                    ForEach(Array(steps.enumerated()), id: \.offset) { idx, step in
                        let stageLabel = step.labels.contains("返回")
                            ? "返回"
                            : (step.labels.contains("转发") ? "转发" : "映射")
                        HStack(spacing: 3) {
                            if idx > 0 {
                                Text("↳")
                                    .font(DS.fontResetTime)
                                    .foregroundStyle(DS.muted)
                                Text(stageLabel)
                                    .font(DS.fontResetTime)
                                    .foregroundStyle(DS.muted)
                            }
                            Text(verbatim: step.model)
                                .font(DS.fontPriorityMeta).monospacedDigit()
                                .foregroundStyle(idx == 0 ? DS.ink : DS.muted)
                                .lineLimit(1)
                        }
                        .help("\(step.labels.joined(separator: " · "))：\(step.model)")
                    }
                }
                if row.upstream_model_mismatch {
                    HStack(spacing: 3) {
                        Image(systemName: "exclamationmark.circle")
                            .font(DS.iconFont(9, weight: .semibold))
                        Text("返回差异")
                            .font(DS.fontResetTimeMedium)
                    }
                    .foregroundStyle(DS.warn)
                }
            }
            .frame(width: col.width, alignment: .leading)

        case .type:
            RecordTypeBadges(row: row)
            .frame(width: col.width, alignment: .leading)

        case .reasoning:
            VStack(alignment: .leading, spacing: 2) {
                Text(row.requested_reasoning_effort ?? row.reasoning_effort ?? "—")
                    .font(DS.fontCompact)
                    .foregroundStyle(DS.ink)
                    .lineLimit(1)
                if let req = row.requested_reasoning_effort, let act = row.reasoning_effort, req != act {
                    Text("↳ \(act)")
                        .font(DS.fontResetTime)
                        .foregroundStyle(DS.muted)
                        .lineLimit(1)
                }
            }
            .frame(width: col.width, alignment: .leading)

        case .tokens:
            Grid(alignment: .trailing, horizontalSpacing: 6, verticalSpacing: 2) {
                GridRow {
                    HStack(spacing: 2) {
                        Image(systemName: "arrow.down")
                            .font(DS.iconFont(9, weight: .semibold))
                            .foregroundStyle(DS.good)
                        Text(RecordFormatting.tokenCount(row.input_tokens))
                            .foregroundStyle(DS.ink)
                    }
                    HStack(spacing: 2) {
                        Image(systemName: "arrow.up")
                            .font(DS.iconFont(9, weight: .semibold))
                            .foregroundStyle(DS.windowPurple)
                        Text(RecordFormatting.tokenCount(row.output_tokens))
                            .foregroundStyle(DS.ink)
                    }
                }
                GridRow {
                    HStack(spacing: 2) {
                        Image(systemName: "archivebox")
                            .font(DS.iconFont(9))
                        Text(RecordFormatting.cacheTokenCount(row.cache_read_tokens))
                    }
                    .foregroundStyle(DS.tokenCyan)
                    HStack(spacing: 2) {
                        Image(systemName: "square.and.pencil")
                            .font(DS.iconFont(9))
                        Text(RecordFormatting.cacheTokenCount(row.cache_creation_tokens))
                    }
                    .foregroundStyle(DS.warn)
                }
            }
            .font(DS.fontPriorityMeta)
            .monospacedDigit()
            .lineLimit(1)
            .minimumScaleFactor(0.85)
            .frame(width: col.width, alignment: .trailing)

        case .cost:
            CostDetailsPopover(row: row)
                .frame(width: col.width, alignment: .trailing)

        case .latency:
            let firstTone = latencyColor(RecordFormatting.latencyTone(row.first_token_ms, firstToken: true))
            let totalTone = latencyColor(RecordFormatting.latencyTone(row.duration_ms, firstToken: false))
            let tpsRaw = RecordFormatting.outputRate(row)
            HStack(spacing: 5) {
                VStack(spacing: 1) {
                    RoundedRectangle(cornerRadius: 1.5).fill(firstTone).frame(width: 3, height: 15)
                    RoundedRectangle(cornerRadius: 1.5).fill(totalTone).frame(width: 3, height: 18)
                }
                VStack(spacing: 1) {
                    HStack(spacing: 0) {
                        Text("首字")
                            .font(DS.fontResetTime)
                            .lineLimit(1)
                            .foregroundStyle(DS.muted)
                        Spacer(minLength: 3)
                        Text(RecordFormatting.latency(row.first_token_ms))
                            .font(DS.fontPriorityMeta)
                            .lineLimit(1)
                            .foregroundStyle(firstTone)
                    }
                    HStack(spacing: 0) {
                        Text("总耗时")
                            .font(DS.fontResetTime)
                            .lineLimit(1)
                            .foregroundStyle(DS.muted)
                        Spacer(minLength: 3)
                        Text(RecordFormatting.latency(row.duration_ms))
                            .font(DS.fontPriorityMeta)
                            .lineLimit(1)
                            .foregroundStyle(totalTone)
                    }
                    HStack(spacing: 0) {
                        Text("输出 TPS")
                            .font(DS.fontResetTime)
                            .lineLimit(1)
                            .foregroundStyle(DS.muted)
                        Spacer(minLength: 3)
                        Text(tpsRaw)
                            .font(DS.fontResetTime)
                            .lineLimit(1)
                            .foregroundStyle(DS.ink)
                    }
                }
                .monospacedDigit()
            }
            .frame(width: col.width, alignment: .trailing)

        case .userAgent:
            Text(verbatim: row.user_agent ?? "—")
                .font(DS.fontCompact)
                .foregroundStyle(DS.muted)
                .lineLimit(1)
                .frame(width: col.width, alignment: .leading)
                .help(row.user_agent ?? "—")

        case .ip:
            Text(verbatim: row.ip_address ?? "—")
                .font(DS.fontPriorityMeta).monospacedDigit()
                .foregroundStyle(DS.muted)
                .lineLimit(1)
                .frame(width: col.width, alignment: .leading)
                .help(row.ip_address ?? "—")

        case .endpoint:
            VStack(alignment: .leading, spacing: 2) {
                Text(verbatim: row.inbound_endpoint ?? "—")
                    .font(DS.fontPriorityMeta).monospacedDigit()
                    .foregroundStyle(DS.ink)
                    .lineLimit(1)
                Text(verbatim: row.upstream_endpoint ?? "—")
                    .font(DS.fontResetTime)
                    .foregroundStyle(DS.muted)
                    .lineLimit(1)
            }
            .frame(width: col.width, alignment: .leading)

        case .group:
            Text(row.group_name ?? (row.group_id.map { "#\($0)" } ?? "—"))
                .font(DS.fontCompact)
                .foregroundStyle(DS.ink)
                .lineLimit(1)
                .frame(width: col.width, alignment: .leading)

        case .billing:
            Text(RecordFormatting.billingMode(row.billing_mode))
                .font(DS.fontCompact)
                .lineLimit(1)
                .foregroundStyle(DS.muted)
                .frame(width: col.width, alignment: .leading)

        case .requestId:
            Text(verbatim: row.request_id ?? "—")
                .font(DS.fontMono11)
                .foregroundStyle(DS.muted)
                .lineLimit(1)
                .frame(width: col.width, alignment: .leading)

        case .upstreamId:
            Text(verbatim: row.upstream_request_id ?? "—")
                .font(DS.fontMono11)
                .foregroundStyle(DS.muted)
                .lineLimit(1)
                .frame(width: col.width, alignment: .leading)
        }
    }

    private func latencyColor(_ level: RecordFormatting.LatencyLevel) -> Color {
        switch level {
        case .good: return DS.good
        case .warn: return DS.warn
        case .slow: return DS.latencySlow
        case .critical: return DS.bad
        case .unknown: return DS.muted
        }
    }
}
