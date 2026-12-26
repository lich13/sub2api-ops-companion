import SwiftUI

/// Account-group dialog: the group overview with every period, and one step per operation.
/// The page only holds recent periods, so the dialog reads `GET /vendors` itself.
/// Web reference: `VendorManager.tsx` and the start and basis parts of `VendorBillPanel.tsx`.
struct SettlementGroupManagerSheet: View {
    enum Step: Equatable, Sendable {
        case overview
        case form(SettlementGroupDialogs.Action, vendorId: Int?)
        case confirmStart(periodId: Int)
        case bill(periodId: Int)
        case void(periodId: Int)
        case archive(vendorId: Int)
    }

    @Bindable var store: AppStore
    let settlement: SettlementStore
    /// Limits the overview to one group; nil lists them all.
    let vendorId: Int?
    /// Where the dialog opens.
    let entry: Step
    /// Version the caller showed for the period to void.
    let shownVersion: Int?
    let onClose: () -> Void

    /// Every group with every period; nil until read.
    @State private var vendors: [SettlementVendor]?
    @State private var loadError: String = ""

    @State private var step: Step
    /// Set once the first step has been opened on data that was read.
    @State private var entered: Bool = false
    /// Steps return to the overview once it has been shown; one opened directly closes the dialog.
    @State private var overviewShown: Bool = false
    @State private var draft = SettlementGroupDraft(action: .manage)
    @State private var baseline = SettlementGroupDraft(action: .manage)
    @State private var search: String = ""
    /// Time field of 确认起点 and 账单, with the value it was opened with.
    @State private var timeText: String = ""
    @State private var timeBaseline: String = ""
    /// Last valid 结束时间 of the bill step, so a half-typed time does not discard the bill draft.
    @State private var billEnd: String = ""

    @State private var busy: Bool = false
    @State private var errorText: String = ""
    @State private var conflict: Bool = false
    @State private var confirmDiscard: Bool = false
    @State private var discardCloses: Bool = false

    init(
        store: AppStore,
        settlement: SettlementStore,
        vendorId: Int?,
        entry: Step,
        shownVersion: Int? = nil,
        onClose: @escaping () -> Void
    ) {
        self.store = store
        self.settlement = settlement
        self.vendorId = vendorId
        self.entry = entry
        self.shownVersion = shownVersion
        self.onClose = onClose
        self._step = State(initialValue: entry)
    }

    private var online: Bool { store.state.online }
    private var accounts: [SettlementAccount] { settlement.overview?.accounts ?? [] }

    private var isDirty: Bool {
        switch step {
        case .form: return draft != baseline
        case .confirmStart: return timeText != timeBaseline
        default: return false
        }
    }

    private func vendor(_ id: Int?) -> SettlementVendor? {
        vendors?.first { $0.id == id }
    }

    private func period(_ id: Int) -> SettlementVendorPeriod? {
        SettlementGroupRules.period(id, in: [vendors ?? [], settlement.vendors])
    }

    // MARK: - Body

    var body: some View {
        ZStack {
            LinearModalCard(
                title: title,
                subtitle: subtitle,
                width: isWide ? 680 : 520,
                closeDisabled: busy,
                onClose: { leave(closing: true) }
            ) {
                if !entered {
                    LinearEmptyState(
                        icon: loadError.isEmpty ? "doc.text.magnifyingglass" : "exclamationmark.triangle",
                        message: loadError.isEmpty ? "正在读取…" : loadError,
                        retryLabel: loadError.isEmpty ? nil : "重试",
                        onRetry: { Task { await prepare() } }
                    )
                } else {
                    content.disabled(busy)
                    if !loadError.isEmpty {
                        errorLine("账号组读取失败：\(loadError)")
                    }
                }
                if !errorText.isEmpty { errorLine(errorText) }
            } footer: {
                footer
            }

            if confirmDiscard {
                LinearDiscardConfirmOverlay(
                    onKeep: { confirmDiscard = false },
                    onDiscard: {
                        confirmDiscard = false
                        exit(closing: discardCloses)
                    }
                )
            }
        }
        .sub2opsDialogFocus(
            canBackdropDismiss: !busy && !isDirty && !confirmDiscard,
            onBackdrop: {
                // The embedded bill import keeps its own draft; a stray click must not drop it.
                if case .bill = step, !confirmDiscard { return }
                leave(closing: true)
            },
            onEscape: { leave(closing: false) }
        )
        .task { await prepare() }
        .onChange(of: settlement.vendors) { _, _ in
            // The bill import writes on its own; pick up the versions it leaves behind.
            guard vendors != nil, !busy else { return }
            Task { await load() }
        }
    }

    private var isWide: Bool {
        switch step {
        case .overview, .bill: return true
        default: return false
        }
    }

    private var title: String {
        switch step {
        case .overview: return "账号组管理"
        case .form(let action, _):
            switch action {
            case .create: return "新建账号组"
            case .edit: return "整组配置"
            case .addMembers: return "添加账号"
            case .renew: return "整组续费"
            case .manage: return "账号组管理"
            }
        case .confirmStart: return "确认共同起点"
        case .bill: return "上游账单 / 补计"
        case .void: return "整组作废"
        case .archive: return "归档账号组"
        }
    }

    private var subtitle: String? {
        switch step {
        case .overview: return nil
        case .form(_, let id): return vendor(id)?.name
        case .confirmStart(let id), .bill(let id), .void(let id): return period(id)?.name
        case .archive(let id): return vendor(id)?.name
        }
    }

    @ViewBuilder
    private var content: some View {
        switch step {
        case .overview: overview
        case .form(let action, let id): form(action, vendor: vendor(id))
        case .confirmStart(let id): startStep(period(id))
        case .bill(let id): billStep(period(id))
        case .void(let id): voidStep(period(id))
        case .archive(let id): archiveStep(vendor(id))
        }
    }

    @ViewBuilder
    private var footer: some View {
        Spacer()
        Button(step == .overview || isBill ? "关闭" : (overviewShown ? "返回" : "取消")) {
            leave(closing: isBill)
        }
        .buttonStyle(LinearButtonStyle(variant: .secondary))
        .disabled(busy)

        switch step {
        case .overview:
            EmptyView()
        case .form(let action, let id):
            if conflict, action != .create {
                Button("加载最新配置") { enter(.form(action, vendorId: id)) }
                    .buttonStyle(LinearButtonStyle(variant: .secondary))
                    .disabled(busy)
            }
            submitButton(action == .renew ? "确认整组续费" : "保存", busyLabel: "保存中…", allowed: entered) {
                try draft.request(memberCount: vendor(id)?.current_members?.count ?? 0)
            }
        case .confirmStart(let id):
            let target = period(id)
            submitButton("确认起点", allowed: SettlementGroupRules.startConfirmBlock(target) == nil) {
                guard let target else { throw RustBridgeError("账期不存在或已变化") }
                return try SettlementGroupDraft.confirmStart(target, start: timeText)
            }
        case .bill(let id):
            if overviewShown {
                Button("返回") { leave(closing: false) }
                    .buttonStyle(LinearButtonStyle(variant: .secondary))
                    .disabled(busy)
            }
            let target = period(id)
            Button("整组结算") { settle(target) }
                .buttonStyle(LinearButtonStyle(variant: .primary))
                .disabled(busy || !online || SettlementGroupRules.settleBlock(target) != nil)
        case .void(let id):
            let target = period(id)
            submitButton("确认整组作废", danger: true, allowed: SettlementGroupRules.voidBlock(target) == nil) {
                guard let target else { throw RustBridgeError("账期不存在或已变化") }
                return SettlementGroupDraft.void(periodId: id, version: target.version)
            }
        case .archive(let id):
            let target = vendor(id)
            submitButton(
                "确认归档",
                danger: true,
                allowed: target.map { SettlementGroupRules.archiveBlock($0) == nil } ?? false
            ) {
                guard let target else { throw RustBridgeError("账号组状态已变化，请刷新重试") }
                return SettlementGroupDraft.archive(target)
            }
        }
    }

    private var isBill: Bool {
        if case .bill = step { return true }
        return false
    }

    private func submitButton(
        _ label: String,
        busyLabel: String = "处理中…",
        danger: Bool = false,
        allowed: Bool,
        request: @escaping () throws -> SettlementGroupRequest
    ) -> some View {
        Button(busy ? busyLabel : label) { Task { await send(request) } }
            .buttonStyle(LinearButtonStyle(variant: danger ? .solidDanger : .primary))
            .disabled(busy || !online || !allowed)
    }

    private func errorLine(_ message: String) -> some View {
        Text(message)
            .font(DS.fontCompact)
            .foregroundStyle(DS.bad)
            .fixedSize(horizontal: false, vertical: true)
    }

    private func hint(_ message: String, tone: Color = DS.muted) -> some View {
        Text(message)
            .font(DS.fontCompact)
            .monospacedDigit()
            .foregroundStyle(tone)
            .fixedSize(horizontal: false, vertical: true)
    }

    // MARK: - Navigation and requests

    private func prepare() async {
        // The forms need the users and the unconfigured accounts, which other tabs may not have read.
        async let choices: Void = settlement.refresh(
            settlement.hasLoaded([.overview]) ? [.catalog] : [.catalog, .overview]
        )
        await load()
        if case .form = entry { await choices }
        if vendors != nil { enter(entry) }
        await choices
    }

    private func load() async {
        do {
            let list: SettlementVendorList = try await settlement.api.get(SettlementPath.vendors)
            vendors = list.vendors
            loadError = ""
        } catch {
            if (error as? RustBridgeError)?.ignored != true { loadError = error.localizedDescription }
        }
    }

    /// Opens a step on the data just read, or names why it is not available.
    private func enter(_ next: Step) {
        entered = true
        conflict = false
        search = ""
        var block: String?
        switch next {
        case .overview, .void, .archive:
            break
        case .form(let action, let id):
            let fallback = settlement.catalog?.users.first?.id ?? 0
            if action == .create {
                draft = .create(creditorId: fallback, now: Date())
            } else if let target = vendor(id) {
                // A conflict may have moved an edited period on; keep to it while it is still open.
                let edited = action == .edit
                    ? draft.periodId.flatMap { period in target.periods.first { $0.id == period } }
                        ?? SettlementGroupRules.currentPeriod(target)
                    : nil
                switch action {
                case .edit: block = SettlementGroupRules.editBlock(target, period: edited)
                case .addMembers: block = SettlementGroupRules.addBlock(target)
                case .renew: block = SettlementGroupRules.renewBlock(target)
                case .create, .manage: break
                }
                draft = .editing(target, action: action, period: edited, fallbackCreditor: fallback)
            } else {
                block = "账号组状态已变化，请刷新重试"
            }
            baseline = draft
        case .confirmStart(let id):
            timeText = SettlementFormat.inputTime(period(id)?.start)
            timeBaseline = timeText
            block = SettlementGroupRules.startConfirmBlock(period(id))
        case .bill(let id):
            let target = period(id)
            // A voided period keeps its end; an open one resumes at the end its bill was confirmed for.
            billEnd = target?.end ?? target?.bill_end ?? BeijingTime.isoUTCString(from: Date())
            timeText = SettlementFormat.inputTime(billEnd)
            timeBaseline = timeText
            block = SettlementGroupRules.billBlock(target)
        }
        errorText = block ?? ""
        step = block == nil ? next : .overview
        if step == .overview { overviewShown = true }
    }

    /// 整组配置 of one period, which need not be the one `currentPeriod` picks.
    private func edit(_ period: SettlementVendorPeriod) {
        draft.periodId = period.id
        enter(.form(.edit, vendorId: period.vendor_id))
    }

    private func leave(closing: Bool) {
        switch LinearModalDismissPolicy.resolve(busy: busy, confirmDiscard: confirmDiscard, isDirty: isDirty) {
        case .ignore: return
        case .cancelConfirmOverlay: confirmDiscard = false
        case .showConfirmOverlay:
            discardCloses = closing
            confirmDiscard = true
        case .close: exit(closing: closing)
        }
    }

    /// Steps opened from the overview return to it, unless the dialog itself is being closed.
    private func exit(closing: Bool) {
        if !closing, overviewShown, step != .overview {
            draft = SettlementGroupDraft(action: .manage)
            enter(.overview)
        } else {
            onClose()
        }
    }

    private func settle(_ target: SettlementVendorPeriod?) {
        guard let ids = target?.members?.map(\.id), !ids.isEmpty else { return }
        SettlementCycleDialogs.presentSettle(cycleIds: ids, store: store, settlement: settlement)
    }

    private func send(_ build: () throws -> SettlementGroupRequest) async {
        guard !busy, online else { return }
        errorText = ""
        let request: SettlementGroupRequest
        do {
            request = try build()
        } catch {
            errorText = error.localizedDescription
            return
        }
        let connection = store.connectionKey
        let voiding = if case .void = step { true } else { false }
        busy = true
        defer { busy = false }
        do {
            try await settlement.mutateVoid(
                request.method,
                request.path,
                body: request.body,
                refreshing: SettlementGroupRules.resources(loaded: settlement.loaded, voiding: voiding)
            )
            guard store.connectionKey == connection else { return }
            store.showToast(successMessage)
            await load()
            // The basis reset stays on the bill step; everything else is finished.
            if !isBill { exit(closing: false) }
        } catch {
            guard store.connectionKey == connection else { return }
            errorText = error.localizedDescription
            if SettlementStore.isConflict(error) {
                await load()
                if case .form(let action, _) = step, action != .create {
                    conflict = true
                    errorText += "。数据已更新，请加载最新配置后重试"
                } else {
                    errorText += "。数据已更新，请核对后重试"
                }
            }
        }
    }

    private var successMessage: String {
        switch step {
        case .overview: return ""
        case .form(let action, _):
            switch action {
            case .create: return "账号组已新建"
            case .edit: return "账号组已修改"
            case .addMembers: return "账号已添加"
            case .renew: return "账号组已续费"
            case .manage: return ""
            }
        case .confirmStart: return "起点已确认"
        case .bill: return "已改为按本地消费比例分摊"
        case .void: return "整组结算已作废，可重新结算"
        case .archive: return "账号组已归档"
        }
    }

    // MARK: - Overview

    @ViewBuilder
    private var overview: some View {
        let shown = (vendors ?? []).filter { $0.archived_at == nil && (vendorId == nil || $0.id == vendorId) }
        if shown.isEmpty {
            LinearEmptyState(icon: "square.stack.3d.up", message: "暂无可管理的账号组")
        } else {
            LinearBoundedScrollView(maxHeight: 400) {
                VStack(alignment: .leading, spacing: 14) {
                    ForEach(shown) { vendorSection($0) }
                }
            }
        }
    }

    private func vendorSection(_ vendor: SettlementVendor) -> some View {
        let last = SettlementGroupRules.currentPeriod(vendor) ?? vendor.periods.first
        let open = SettlementGroupRules.currentPeriod(vendor) != nil
        return VStack(alignment: .leading, spacing: 0) {
            HStack(spacing: 10) {
                Text(vendor.name)
                    .font(DS.fontSectionTitle)
                    .foregroundStyle(DS.ink)
                    .lineLimit(1)
                Text(SettlementFormat.money(last?.cost_fen ?? vendor.cost_fen))
                    .font(DS.fontBodySemibold)
                    .monospacedDigit()
                    .foregroundStyle(DS.ink)
                Spacer(minLength: 8)
                actionButton("添加账号", block: SettlementGroupRules.addBlock(vendor)) {
                    enter(.form(.addMembers, vendorId: vendor.id))
                }
                if !open {
                    actionButton("整组续费", block: SettlementGroupRules.renewBlock(vendor)) {
                        enter(.form(.renew, vendorId: vendor.id))
                    }
                    actionButton("归档", block: SettlementGroupRules.archiveBlock(vendor)) {
                        enter(.archive(vendorId: vendor.id))
                    }
                }
            }
            .padding(.horizontal, 12)
            .padding(.vertical, 8)
            hint("当前成员：\(memberNames(vendor))")
                .padding(.horizontal, 12)
                .padding(.bottom, 10)
            ForEach(vendor.periods) { item in
                Rectangle().fill(DS.hairline).frame(height: 1)
                periodRow(item)
            }
        }
        .linearSurface(.flat)
    }

    private func periodRow(_ item: SettlementVendorPeriod) -> some View {
        let open = item.status == "open"
        return VStack(alignment: .leading, spacing: 6) {
            HStack(spacing: 8) {
                Text(range(item))
                    .font(DS.fontCompactMedium)
                    .monospacedDigit()
                    .foregroundStyle(DS.ink)
                if open, !item.isStartConfirmed {
                    SettlementStatusLabel("pending", label: "起点待确认")
                } else {
                    SettlementStatusLabel(item.status ?? "open")
                }
                Spacer(minLength: 8)
                Text(SettlementFormat.money(item.cost_fen))
                    .font(DS.fontCompactSemibold)
                    .monospacedDigit()
                    .foregroundStyle(DS.ink)
            }
            HStack(spacing: 2) {
                hint(facts(item))
                    .lineLimit(1)
                Spacer(minLength: 8)
                if open {
                    if !item.isStartConfirmed {
                        actionButton("确认起点", block: nil) { enter(.confirmStart(periodId: item.id)) }
                    }
                    actionButton("整组配置", block: nil) { edit(item) }
                    actionButton("账单", block: SettlementGroupRules.billBlock(item)) { enter(.bill(periodId: item.id)) }
                    actionButton("整组结算", block: SettlementGroupRules.settleBlock(item)) { settle(item) }
                } else {
                    actionButton("整组作废", block: SettlementGroupRules.voidBlock(item)) {
                        enter(.void(periodId: item.id))
                    }
                }
            }
        }
        .padding(.leading, 12)
        .padding(.trailing, 8)
        .padding(.vertical, 8)
    }

    private func actionButton(_ label: String, block: String?, action: @escaping () -> Void) -> some View {
        Button(label, action: action)
            .buttonStyle(LinearButtonStyle(variant: .ghost, compact: true))
            .disabled(!online || block != nil)
            .help(block ?? label)
    }

    private func range(_ item: SettlementVendorPeriod) -> String {
        "\(SettlementFormat.time(item.start)) — \(SettlementFormat.time(item.end))"
    }

    private func facts(_ item: SettlementVendorPeriod) -> String {
        var parts = [
            "垫付人 \(item.creditor_name ?? settlement.userName(item.creditor_id))",
            "\(item.members?.count ?? 0) 个账号",
        ]
        if SettlementGroupRules.hasSavedBasis(item) { parts.append("已设账单依据") }
        return parts.joined(separator: " · ")
    }

    private func memberNames(_ vendor: SettlementVendor) -> String {
        let names = (vendor.current_members ?? []).filter { !$0.isAccountDeleted }.map(\.name)
        return names.isEmpty ? "无存续成员" : names.joined(separator: "、")
    }

    // MARK: - Form

    @ViewBuilder
    private func form(_ action: SettlementGroupDialogs.Action, vendor: SettlementVendor?) -> some View {
        if action == .create {
            labeled("账号组名称") {
                LinearTextField(text: $draft.name, prompt: "账号组名称")
            }
        }
        if action != .addMembers {
            HStack(alignment: .top, spacing: 10) {
                labeled(action == .renew ? "下期准确总成本（元）" : "本期准确总成本（元）") {
                    LinearTextField(text: $draft.cost, prompt: "0.00")
                }
                labeled("统一垫付人") { creditorSelect(vendor) }
            }
        }
        if action == .create || action == .edit {
            HStack(alignment: .top, spacing: 10) {
                labeled("共同起点（北京时间）") {
                    LinearTextField(text: $draft.start, prompt: "YYYY-MM-DD HH:mm:ss")
                }
                labeled("起点方式") {
                    LinearSelect(
                        selection: $draft.startMode,
                        options: SettlementGroupDraft.startModes(current: baseline.startMode),
                        accessibilityTitle: "起点方式",
                        expandWidth: true
                    )
                }
            }
        }
        if action == .create || action == .addMembers { candidatePicker }
        if action == .addMembers, draft.periodVersion == nil {
            hint("新增成员从下一期生效，已结算账期保持不变。")
        }
        if let editing = draft.periodId.flatMap({ id in vendor?.periods.first { $0.id == id } }) {
            if action == .edit {
                hint(
                    (editing.members ?? []).map {
                        ($0.current_name ?? $0.name) + ($0.isAccountDeleted ? "（已删除，保留本期账务）" : "")
                    }.joined(separator: "、")
                )
            }
            if action == .edit || (action == .addMembers && draft.periodVersion != nil),
               SettlementGroupRules.hasSavedBasis(editing)
            {
                hint("保存后需重新确认账单依据。", tone: DS.warn)
            }
        }
    }

    private func labeled<Content: View>(_ title: String, @ViewBuilder content: () -> Content) -> some View {
        VStack(alignment: .leading, spacing: 5) {
            Text(title).font(DS.fontCompactMedium).foregroundStyle(DS.muted)
            content()
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    private func creditorSelect(_ vendor: SettlementVendor?) -> some View {
        let users = settlement.catalog?.users ?? []
        var options = users.map { (id: $0.id, name: $0.name) }
        // The saved creditor stays selectable after leaving the active users.
        let saved = baseline.creditorId
        if saved > 0, !users.contains(where: { $0.id == saved }) {
            let name = vendor?.periods.first { $0.creditor_id == saved }?.creditor_name
                ?? vendor?.creditor_name ?? "用户 #\(saved)"
            options.insert((id: saved, name: "\(name)（历史用户）"), at: 0)
        }
        let current = options.first { $0.id == draft.creditorId }?.name
        let error = settlement.error([.catalog])
        return VStack(alignment: .leading, spacing: 4) {
            LinearSelect(
                label: current ?? "请选择垫付人",
                accessibilityTitle: "统一垫付人",
                expandWidth: true,
                mutedLabel: current == nil,
                entries: options.map { option in
                    LinearMenuEntry(id: "\(option.id)", title: option.name, checked: option.id == draft.creditorId) {
                        draft.creditorId = option.id
                    }
                }
            )
            if users.isEmpty, !error.isEmpty { retryLine(error, resources: [.catalog]) }
        }
    }

    private func retryLine(_ error: String, resources: Set<SettlementStore.Resource>) -> some View {
        HStack(spacing: 8) {
            errorLine(error)
            Button("重试") { Task { await settlement.refresh(resources) } }
                .buttonStyle(LinearButtonStyle(variant: .secondary, compact: true))
                .disabled(!online || settlement.isLoading(resources))
        }
    }

    private var candidatePicker: some View {
        let available = SettlementGroupRules.candidates(accounts, query: search)
        let error = settlement.error([.overview])
        return VStack(alignment: .leading, spacing: 5) {
            HStack(spacing: 4) {
                Text("待配置账号 · 已选 \(draft.accountIds.count)")
                    .font(DS.fontCompactMedium)
                    .foregroundStyle(DS.muted)
                Spacer()
                Button("全选") { draft.accountIds.formUnion(available.map(\.id)) }
                    .buttonStyle(LinearButtonStyle(variant: .ghost, compact: true))
                    .disabled(available.allSatisfy { draft.accountIds.contains($0.id) })
                Button("清空") { draft.accountIds = [] }
                    .buttonStyle(LinearButtonStyle(variant: .ghost, compact: true))
                    .disabled(draft.accountIds.isEmpty)
            }
            LinearSearchField(text: $search, prompt: "搜索待配置账号", height: DS.controlHeightCompact, compactFont: true)
            if !settlement.hasLoaded([.overview]), !error.isEmpty {
                retryLine(error, resources: [.overview])
            } else if available.isEmpty {
                hint("暂无可选的待配置账号").padding(.vertical, 6)
            } else {
                ScrollView {
                    VStack(alignment: .leading, spacing: 0) {
                        ForEach(available) { account in
                            HStack(spacing: 8) {
                                LinearCheckbox(isChecked: draft.accountIds.contains(account.id), label: account.name) {
                                    if draft.accountIds.remove(account.id) == nil { draft.accountIds.insert(account.id) }
                                }
                                Spacer(minLength: 8)
                                Text("#\(account.id)")
                                    .font(DS.fontPriorityMeta)
                                    .monospacedDigit()
                                    .foregroundStyle(DS.muted)
                            }
                            .frame(height: 30)
                        }
                    }
                    .padding(.horizontal, 10)
                    .padding(.vertical, 4)
                }
                .frame(height: min(CGFloat(available.count) * 30 + 8, 188))
                .linearSurface(.flat, radius: DS.cornerRadius, background: DS.surface)
            }
        }
    }

    // MARK: - Single-period steps

    @ViewBuilder
    private func startStep(_ target: SettlementVendorPeriod?) -> some View {
        if let target {
            hint("当前估算 \(SettlementFormat.time(target.start)) · \(SettlementFormat.money(target.cost_fen)) · \(facts(target))")
            labeled("确认共同起点（北京时间）") {
                LinearTextField(text: $timeText, prompt: "YYYY-MM-DD HH:mm:ss")
            }
            hint("起点对组内全部账号生效，确认后从该时间开始计入消费。")
        }
        blockLine(SettlementGroupRules.startConfirmBlock(target))
    }

    @ViewBuilder
    private func billStep(_ target: SettlementVendorPeriod?) -> some View {
        if let target {
            hint("\(range(target)) · \(SettlementFormat.money(target.cost_fen)) · \(facts(target))")
            HStack(alignment: .bottom, spacing: 10) {
                labeled("结束时间（北京时间）") {
                    LinearTextField(
                        text: $timeText,
                        prompt: "YYYY-MM-DD HH:mm:ss",
                        invalid: (try? SettlementFormat.isoFromInput(timeText)) == nil,
                        disabled: target.end != nil
                    )
                }
                .onChange(of: timeText) { _, next in
                    if let end = try? SettlementGroupDraft.instant(next, saved: target.end ?? target.bill_end) { billEnd = end }
                }
                Button("按本地消费比例分摊") {
                    Task { await send { SettlementGroupDraft.useLocalConsumption(target) } }
                }
                .buttonStyle(LinearButtonStyle(variant: .secondary))
                .disabled(!online || !SettlementGroupRules.hasSavedBasis(target))
                .help(SettlementGroupRules.hasSavedBasis(target) ? "清除账单依据，保留当前总成本" : "当前已按本地消费分摊")
            }
            if SettlementGroupRules.billBlock(target) == nil {
                // Not `LinearBoundedScrollView`: it rebuilds its content when the height changes, losing the bill draft.
                ScrollView {
                    SettlementBillImportView(
                        store: store,
                        settlement: settlement,
                        target: .vendorPeriod(target),
                        end: billEnd,
                        // Confirming re-reads `settlement.vendors`, which reloads this dialog.
                        onConfirmed: {}
                    )
                }
                .frame(height: 320)
            }
        }
        blockLine(SettlementGroupRules.billBlock(target))
    }

    @ViewBuilder
    private func voidStep(_ target: SettlementVendorPeriod?) -> some View {
        if let target {
            Text("作废「\(target.name)」整组结算？待处理删号将取消，已归档空组将自动恢复。")
                .font(DS.fontBody)
                .foregroundStyle(DS.ink)
                .fixedSize(horizontal: false, vertical: true)
            hint("\(range(target)) · \(SettlementFormat.money(target.cost_fen)) · \(facts(target))")
            hint("已报已付或结清的账目无法作废。")
            if let shownVersion, shownVersion != target.version {
                hint("账期已更新，请核对后再确认。", tone: DS.warn)
            }
        }
        blockLine(SettlementGroupRules.voidBlock(target))
    }

    @ViewBuilder
    private func archiveStep(_ target: SettlementVendor?) -> some View {
        if let target {
            Text("归档「\(target.name)」？组内账号将恢复为待配置，历史账目保留。")
                .font(DS.fontBody)
                .foregroundStyle(DS.ink)
                .fixedSize(horizontal: false, vertical: true)
            hint("释放成员：\(memberNames(target))")
            hint("上期总成本 \(SettlementFormat.money(target.periods.first?.cost_fen ?? target.cost_fen)) · 共 \(target.periods.count) 期账目")
        }
        blockLine(target.map { SettlementGroupRules.archiveBlock($0) } ?? "账号组状态已变化，请刷新重试")
    }

    @ViewBuilder
    private func blockLine(_ block: String?) -> some View {
        if let block { hint(block, tone: DS.warn) }
    }
}
