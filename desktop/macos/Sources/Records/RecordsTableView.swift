import AppKit
import SwiftUI

/// The record list with its fixed header and user column. The page above it follows the filters, the
/// loading state and every snapshot; this is only rebuilt for its columns and for the records.
struct RecordsTableView: View, Equatable {
    let store: AppStore
    let columns: [RecordColumnSpec]
    let scrollReset: Int
    let onScrolled: (Bool) -> Void
    let onFooterNear: (Bool) -> Void

    @State private var scrollOffset = RecordScrollOffsetState()
    @State private var rightPaneWidth: CGFloat = 980
    @State private var hoverCoordinator = RecordRowHoverCoordinator()
    /// Where the list was when the page was left, until it has been scrolled there again.
    @State private var restoredOffset: CGFloat

    private var feed: RecordFeedStore { store.records.feed }

    init(
        store: AppStore,
        columns: [RecordColumnSpec],
        scrollReset: Int,
        onScrolled: @escaping (Bool) -> Void,
        onFooterNear: @escaping (Bool) -> Void
    ) {
        self.store = store
        self.columns = columns
        self.scrollReset = scrollReset
        self.onScrolled = onScrolled
        self.onFooterNear = onFooterNear
        self._restoredOffset = State(initialValue: store.records.listOffset)
    }

    /// The closures only write the page's own state, so they do not count.
    nonisolated static func == (a: Self, b: Self) -> Bool {
        a.store === b.store && a.columns == b.columns && a.scrollReset == b.scrollReset
    }

    var body: some View {
        let hasModelCol = columns.contains(.model)
        let hasLatencyCol = columns.contains(.latency)
        let effectiveDataWidth = max(RecordColumnSpec.dataWidth(columns: columns), rightPaneWidth)
        let rows = feed.items
        let lastRowId = rows.last?.id

        VStack(spacing: 0) {
            RecordsPinnedHeaderView(
                hasApiKeyCol: columns.contains(.apiKey),
                trailingCols: columns.filter { $0 != .apiKey },
                effectiveDataWidth: effectiveDataWidth,
                scrollOffset: scrollOffset,
                onRightPaneWidth: { rightPaneWidth = $0 }
            )

            Rectangle().fill(DS.line).frame(height: 1)

            if rows.isEmpty {
                LinearEmptyState(
                    icon: feed.error.isEmpty ? "doc.text.magnifyingglass" : "exclamationmark.triangle",
                    message: feed.loading ? "正在读取记录…" : (feed.error.isEmpty ? "暂无记录" : "记录暂不可用")
                )
                Spacer(minLength: 0)
            } else {
                // Vertically scrollable table body keeping left User column sticky & right columns horizontally scrollable
                GeometryReader { viewport in
                    ScrollViewReader { proxy in
                        ScrollView(.vertical) {
                            VStack(spacing: 0) {
                                HStack(alignment: .top, spacing: 0) {
                                    LazyVStack(spacing: 0) {
                                        ForEach(rows) { item in
                                            RecordUserRowCell(
                                                row: item.record,
                                                rowHeight: item.height(model: hasModelCol, latency: hasLatencyCol),
                                                hoverCoordinator: hoverCoordinator
                                            ) {
                                                openDetail(item)
                                            }
                                            .equatable()

                                            if item.id != lastRowId {
                                                Rectangle().fill(DS.hairline).frame(height: 0.5)
                                            }
                                        }
                                    }
                                    .frame(width: RecordColumnSpec.userColumnWidth)

                                    Rectangle().fill(DS.line).frame(width: 1)

                                    ScrollView(.horizontal) {
                                        VStack(spacing: 0) {
                                            GeometryReader { geo in
                                                DS.clear.preference(
                                                    key: RecordsHScrollOffsetKey.self,
                                                    value: max(0, -geo.frame(in: .named("recordsHScroll")).minX)
                                                )
                                            }
                                            .frame(height: 0)

                                            LazyVStack(spacing: 0) {
                                                ForEach(rows) { item in
                                                    RecordDataRowCell(
                                                        item: item,
                                                        columns: columns,
                                                        effectiveDataWidth: effectiveDataWidth,
                                                        hoverCoordinator: hoverCoordinator,
                                                        onTap: { openDetail(item) }
                                                    )
                                                    .equatable()

                                                    if item.id != lastRowId {
                                                        Rectangle().fill(DS.hairline).frame(height: 0.5)
                                                    }
                                                }
                                            }
                                        }
                                    }
                                    .coordinateSpace(name: "recordsHScroll")
                                    .onPreferenceChange(RecordsHScrollOffsetKey.self) { next in
                                        if abs(next - scrollOffset.x) >= 0.5 {
                                            scrollOffset.x = next
                                        }
                                    }
                                }

                                RecordsFooterView(feed: feed, viewportHeight: viewport.size.height)
                            }
                            .onGeometryChange(for: Bool.self) { $0.frame(in: .named("recordsVScroll")).minY < -8 } action: { onScrolled($0) }
                            .onGeometryChange(for: CGFloat.self) { -$0.frame(in: .named("recordsVScroll")).minY } action: { offset in
                                if restoredOffset == 0 { store.records.listOffset = offset }
                            }
                        }
                        .coordinateSpace(name: "recordsVScroll")
                        .id(scrollReset)
                        .onAppear {
                            let row = RecordTableRow.id(at: restoredOffset, in: rows, model: hasModelCol, latency: hasLatencyCol)
                            restoredOffset = 0
                            if let row { proxy.scrollTo(row, anchor: .topLeading) }
                        }
                    }
                }
                .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .top)
            }
        }
        .linearSurface(.flat, radius: DS.cardRadius, background: DS.surface)
        // Attached outside the scroll view so the flag resets when the table is replaced
        // by the empty state.
        .onPreferenceChange(RecordsFooterNearKey.self) { onFooterNear($0) }
    }

    private func openDetail(_ item: RecordTableRow) {
        store.openRecordDetail(id: item.id, seed: item.record)
    }
}

/// The paging row under the list, apart from it because it follows the loading state.
private struct RecordsFooterView: View {
    let feed: RecordFeedStore
    let viewportHeight: CGFloat

    var body: some View {
        Rectangle().fill(DS.line).frame(height: 1)
        HStack(spacing: 8) {
            Spacer()
            if !feed.pageError.isEmpty {
                Text(feed.pageError)
                    .font(DS.fontCompact)
                    .foregroundStyle(DS.bad)
                Button("重试加载") {
                    Task { await feed.loadMore(retry: true) }
                }
                .buttonStyle(LinearButtonStyle(variant: .secondary, compact: true))
            } else if feed.cursor != nil {
                if feed.loading {
                    Text("正在读取…")
                        .font(DS.fontResetTime)
                        .foregroundStyle(DS.muted)
                }
            } else if !feed.loading {
                Text("已全部加载")
                    .font(DS.fontResetTime)
                    .foregroundStyle(DS.muted)
            }
            Spacer()
        }
        .padding(.horizontal, 12)
        .padding(.vertical, 9)
        .frame(minHeight: 28)
        .background(
            GeometryReader { geo in
                DS.clear.preference(
                    key: RecordsFooterNearKey.self,
                    value: RecordPagination.footerNear(
                        footerMinY: geo.frame(in: .named("recordsVScroll")).minY,
                        viewportHeight: viewportHeight
                    )
                )
            }
        )
    }
}

@MainActor
@Observable
private final class RecordScrollOffsetState {
    var x: CGFloat = 0
}

private struct RecordsPinnedHeaderView: View {
    let hasApiKeyCol: Bool
    let trailingCols: [RecordColumnSpec]
    let effectiveDataWidth: CGFloat
    let scrollOffset: RecordScrollOffsetState
    let onRightPaneWidth: @MainActor (CGFloat) -> Void

    var body: some View {
        let userColWidth = RecordColumnSpec.userColumnWidth
        let headerHeight = DS.tableHeaderHeight
        HStack(spacing: 0) {
            Text("用户")
                .font(DS.fontTableHeader)
                .foregroundStyle(DS.muted)
                .padding(.horizontal, RecordColumnSpec.userCellPadding)
                .frame(width: userColWidth, height: headerHeight, alignment: .leading)

            Rectangle().fill(DS.line).frame(width: 1, height: headerHeight)

            DS.clear
                .frame(maxWidth: .infinity, minHeight: headerHeight, maxHeight: headerHeight)
                .onGeometryChange(for: CGFloat.self) { $0.size.width } action: { onRightPaneWidth($0) }
                .overlay(alignment: .leading) {
                    HStack(spacing: RecordColumnSpec.columnSpacing) {
                        if hasApiKeyCol {
                            headerCell("API 密钥", width: RecordColumnSpec.apiKey.width)
                        }
                        headerCell("时间", width: RecordColumnSpec.timeColumnWidth)
                        ForEach(trailingCols, id: \.rawValue) { col in
                            headerCell(
                                col.label,
                                width: col.width,
                                trailing: col == .cost || col == .tokens || col == .latency
                            )
                        }
                        Spacer(minLength: 0)
                    }
                    .padding(.horizontal, RecordColumnSpec.cellPadding)
                    .frame(width: effectiveDataWidth, height: headerHeight, alignment: .leading)
                    .offset(x: -scrollOffset.x)
                }
                .clipped()
        }
        .frame(height: headerHeight)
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

private struct RecordsHScrollOffsetKey: PreferenceKey {
    static let defaultValue: CGFloat = 0
    static func reduce(value: inout CGFloat, nextValue: () -> CGFloat) {
        value = nextValue()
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

@MainActor
private final class RecordRowHoverCoordinator {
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

/// Equal for equal values: `onTap` only opens this row's detail.
private struct RecordUserRowCell: View, Equatable {
    let row: UsageRecord
    let rowHeight: CGFloat
    let hoverCoordinator: RecordRowHoverCoordinator
    let onTap: () -> Void

    @State private var isHovered: Bool = false
    @State private var listenerToken: UUID?

    nonisolated static func == (a: Self, b: Self) -> Bool {
        a.row == b.row && a.rowHeight == b.rowHeight
    }

    var body: some View {
        Button(action: onTap) {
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
            .frame(width: RecordColumnSpec.userColumnWidth, height: rowHeight, alignment: .leading)
            .background(isHovered ? DS.rowHover : DS.surface)
            .contentShape(Rectangle())
        }
        .buttonStyle(.linearPlain)
        .help("\(row.user_name ?? row.user_email ?? "用户") #\(row.user_id)")
        .onAppear {
            listenerToken = hoverCoordinator.register(rowId: row.id) { isHovered = $0 }
        }
        .onDisappear {
            hoverCoordinator.unregister(rowId: row.id, token: listenerToken)
            listenerToken = nil
        }
        .onHover { hov in
            hoverCoordinator.setHover(rowId: row.id, hovering: hov)
        }
    }
}

/// Equal for equal values: `onTap` only opens this row's detail.
private struct RecordDataRowCell: View, Equatable {
    let item: RecordTableRow
    let columns: [RecordColumnSpec]
    let effectiveDataWidth: CGFloat
    let hoverCoordinator: RecordRowHoverCoordinator
    let onTap: () -> Void

    @State private var isHovered: Bool = false
    @State private var listenerToken: UUID?

    nonisolated static func == (a: Self, b: Self) -> Bool {
        a.item == b.item && a.columns == b.columns && a.effectiveDataWidth == b.effectiveDataWidth
    }

    var body: some View {
        HStack(spacing: RecordColumnSpec.columnSpacing) {
            if columns.contains(.apiKey) {
                cellView(.apiKey)
            }
            Text(BeijingTime.fullTime(item.record.created_at))
                .font(DS.fontPriorityMeta)
                .monospacedDigit()
                .lineLimit(1)
                .foregroundStyle(DS.muted)
                .frame(width: RecordColumnSpec.timeColumnWidth, alignment: .leading)
            ForEach(columns.filter { $0 != .apiKey }, id: \.rawValue) { col in
                cellView(col)
            }
            Spacer(minLength: 0)
        }
        .padding(.horizontal, RecordColumnSpec.cellPadding)
        .frame(
            width: effectiveDataWidth,
            height: item.height(model: columns.contains(.model), latency: columns.contains(.latency)),
            alignment: .leading
        )
        .background(isHovered ? DS.rowHover : DS.surface)
        .contentShape(Rectangle())
        .onAppear {
            listenerToken = hoverCoordinator.register(rowId: item.id) { isHovered = $0 }
        }
        .onDisappear {
            hoverCoordinator.unregister(rowId: item.id, token: listenerToken)
            listenerToken = nil
        }
        .onHover { hov in
            hoverCoordinator.setHover(rowId: item.id, hovering: hov)
        }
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
