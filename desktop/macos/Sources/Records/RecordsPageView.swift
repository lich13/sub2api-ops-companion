import SwiftUI

public struct RecordsPageView: View {
    @Bindable public var store: AppStore

    @State private var scrolled = false
    @State private var openFilters = Set<String>()
    @State private var datePending = false
    @State private var footerNear: Bool = false

    public init(store: AppStore) {
        self.store = store
    }

    private var session: RecordsPageSession { store.records }
    private var feed: RecordFeedStore { store.records.feed }

    private var active: Bool {
        store.state.online && (store.state.foreground != false)
    }

    private var overlayOpen: Bool { store.selectedRecordId != nil || !openFilters.isEmpty }
    private var holding: Bool { scrolled || overlayOpen || datePending }
    private func filterOpened(_ key: String, _ open: Bool) {
        if open { openFilters.insert(key) } else { openFilters.remove(key) }
    }

    private var autoLoadKey: String {
        "\(footerNear):\(scrolled):\(active):\(overlayOpen):\(feed.loading):\(feed.loadingMore):\(feed.cursor ?? ""):\(feed.items.count)"
    }

    private var shownColumns: [RecordColumnSpec] {
        RecordColumnSpec.normalize(store.state.preferences.record_columns)
    }

    public var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            Text("记录")
                .font(DS.fontPageTitle)
                .foregroundStyle(DS.ink)

            filterToolbar
            summaryAndActionsBar

            RecordsTableView(
                store: store,
                columns: shownColumns,
                onScrolled: { scrolled = $0 },
                onFooterNear: { footerNear = $0 }
            )
            .equatable()
            .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .top)
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
        .task(id: session.modelInput) {
            let trimmed = session.modelInput.trimmingCharacters(in: .whitespacesAndNewlines)
            guard trimmed != session.appliedModel else { return }
            try? await Task.sleep(for: .milliseconds(300))
            guard !Task.isCancelled else { return }
            session.appliedModel = trimmed
        }
        .task(id: "\(store.connectionKey):\(session.queryString):\(active)") {
            feed.holding = holding
            feed.bind(connectionKey: store.connectionKey, query: session.queryString, active: active)
        }
        .onChange(of: holding) { feed.holding = holding }
        .onChange(of: "\(store.state.online):\(store.accounts.map(\.id))", initial: true) {
            let kept = RecordQuery.retainedAccountFilter(
                session.account,
                accountIds: Set(store.accounts.map(\.id)),
                online: store.state.online
            )
            if session.account != kept {
                session.account = kept
            }
        }
        .onChange(of: feed.listRevision) { scrolled = false }
        .task(id: "\(active):\(session.range.preset?.rawValue ?? "")") {
            guard active, session.range.preset != nil else { return }
            while !Task.isCancelled {
                let now = Date()
                datePending = session.range.refreshPreset(at: now, holding: holding || feed.pagedPastHead || LinearMenuTracking.isTracking)
                var calendar = Calendar(identifier: .gregorian)
                calendar.timeZone = TimeZone(identifier: "Asia/Shanghai")!
                guard let midnight = calendar.dateInterval(of: .day, for: now)?.end else { return }
                do { try await Task.sleep(for: .seconds(midnight.timeIntervalSince(now))) }
                catch { return }
            }
        }
        // Re-evaluated on the same changes the web observer re-arms on; `loadMore` itself
        // ignores calls without a cursor, while loading, or after a page error.
        .onChange(of: autoLoadKey, initial: true) {
            guard RecordPagination.autoLoads(
                footerNear: footerNear,
                scrolled: scrolled,
                active: active,
                detailOpen: overlayOpen || LinearMenuTracking.isTracking
            ) else { return }
            Task { await feed.loadMore() }
        }
        .onDisappear {
            feed.stop()
        }
    }

    private var filterToolbar: some View {
        @Bindable var session = store.records
        let platforms = PlatformMeta.sortPlatforms(PlatformMeta.preferredOrder + store.accounts.map(\.platform))
        return HStack(spacing: 6) {
            RecordDatePickerView(value: session.range, disabled: !active || feed.loading, onOpenChange: { filterOpened("date", $0) }) { next in
                datePending = false
                if next.start == session.range.start && next.end == session.range.end {
                    Task { await refreshRecords() }
                }
                session.range = next
            }
            .fixedSize(horizontal: true, vertical: false)

            LinearSelect(
                label: session.platform.isEmpty ? "全部平台" : PlatformMeta.priorityName(session.platform),
                accessibilityTitle: "平台筛选",
                height: DS.controlHeightCompact,
                minWidth: 88,
                compactFont: true,
                entries: [
                    LinearMenuEntry(id: "__all__", title: "全部平台", checked: session.platform.isEmpty) {
                        session.platform = ""
                    },
                ] + platforms.map { pid in
                    LinearMenuEntry(
                        id: pid,
                        title: PlatformMeta.priorityName(pid),
                        checked: session.platform == pid
                    ) {
                        session.platform = pid
                        if let selAcc = session.account, selAcc.platform != pid {
                            session.account = nil
                        }
                    }
                }
            )
            .fixedSize(horizontal: true, vertical: false)

            RecordOptionPickerView(kind: .users, active: active, selected: session.user, connectionKey: store.connectionKey, onOpenChange: { filterOpened("users", $0) }) { next in
                session.user = next
                session.apiKey = nil
            }

            RecordOptionPickerView(kind: .accounts, active: active, selected: session.account, localOptions: { accountOptions }, onOpenChange: { filterOpened("accounts", $0) }) { next in
                session.account = next
            }

            RecordOptionPickerView(kind: .api_keys, active: active, selected: session.apiKey, userId: session.user?.id, connectionKey: store.connectionKey, onOpenChange: { filterOpened("keys", $0) }) { next in
                session.apiKey = next
            }

            LinearSearchField(
                text: $session.modelInput,
                prompt: "搜索模型",
                height: DS.controlHeightCompact,
                compactFont: true,
                onSubmit: {
                    session.appliedModel = session.modelInput.trimmingCharacters(in: .whitespacesAndNewlines)
                }
            )
            .frame(minWidth: 96, maxWidth: .infinity)

            LinearCheckbox(
                isChecked: session.mismatchOnly,
                label: "返回差异"
            ) {
                session.mismatchOnly.toggle()
            }
            .fixedSize(horizontal: true, vertical: false)
        }
    }

    private var accountOptions: [RecordOption] {
        store.accounts
            .filter { session.platform.isEmpty || $0.platform == session.platform }
            .map { RecordOption(id: $0.id, name: $0.name, status: $0.status, platform: $0.platform, deleted: false) }
    }

    private func refreshRecords() async {
        if datePending, let preset = session.range.preset {
            datePending = false
            session.range = BeijingDateLogic.presetRange(preset)
        } else {
            await feed.refresh()
        }
    }

    /// Between the total and the actions, so that it comes and goes without moving the table.
    private var noticeSlot: some View {
        HStack(spacing: 8) {
            if let notice = RecordNotice.current(
                online: store.state.online, error: feed.error, previousRows: !feed.previousItems.isEmpty
            ) {
                Text(notice.text)
                    .font(DS.fontCompact)
                    .foregroundStyle(notice.failed ? DS.bad : DS.warn)
                    .lineLimit(1)
                    .truncationMode(.tail)
                    .help(notice.text)
                if notice.failed {
                    Button("重试") {
                        Task { await refreshRecords() }
                    }
                    .buttonStyle(LinearButtonStyle(variant: .secondary, compact: true))
                    .fixedSize()
                    .disabled(!active || feed.loading)
                }
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .layoutPriority(-1)
    }

    private var summaryAndActionsBar: some View {
        let currentKeys = shownColumns.map(\.rawValue)
        return HStack(spacing: 12) {
            HStack(spacing: 10) {
                Text("总消费")
                    .font(DS.fontCompact)
                    .foregroundStyle(DS.muted)
                if feed.loading && feed.items.isEmpty {
                    HStack(spacing: 6) {
                        ProgressView().controlSize(.small)
                        Text("读取中…")
                            .font(DS.fontCompact)
                            .foregroundStyle(DS.muted)
                    }
                } else {
                    Text(RecordFormatting.money(feed.totalCost, digits: 6))
                        .font(DS.fontSectionTitle)
                        .monospacedDigit()
                        .foregroundStyle(DS.good)
                }
            }

            noticeSlot

            if !feed.items.isEmpty {
                Text("\(feed.items.count) 条")
                    .font(DS.fontCompact)
                    .monospacedDigit()
                    .foregroundStyle(DS.muted)
            }
            if !feed.observedAt.isEmpty {
                Text("更新于 \(BeijingTime.fullTime(feed.observedAt))")
                    .font(DS.fontPriorityMeta)
                    .monospacedDigit()
                    .foregroundStyle(DS.muted)
            }

            if feed.newCount > 0 || datePending {
                Button(datePending ? "日期已更新 · 刷新" : "\(feed.newCount) 条新记录") {
                    Task { await refreshRecords() }
                }
                .buttonStyle(LinearButtonStyle(variant: .selectedGhost, compact: true))
                .disabled(!active || feed.loading)
            }

            LinearIconButton(
                systemName: "arrow.clockwise",
                label: "刷新记录",
                size: 13,
                boxSize: DS.controlHeightCompact,
                bordered: true,
                disabled: !active || feed.loading
            ) {
                Task { await refreshRecords() }
            }

            LinearSelect(
                label: "列",
                accessibilityTitle: "显示列",
                leadingIcon: "line.3.horizontal.decrease",
                height: DS.controlHeightCompact,
                compactFont: true,
                entries: RecordColumnSpec.allCases.map { col in
                    let isOn = currentKeys.contains(col.rawValue)
                    return LinearMenuEntry(
                        id: col.rawValue,
                        title: col.label,
                        checked: isOn
                    ) {
                        let next = isOn
                            ? currentKeys.filter { $0 != col.rawValue }
                            : (currentKeys + [col.rawValue])
                        Task { await store.updatePreferences(recordColumns: next) }
                    }
                }
            )
        }
        .frame(height: DS.controlHeightCompact)
    }

}
