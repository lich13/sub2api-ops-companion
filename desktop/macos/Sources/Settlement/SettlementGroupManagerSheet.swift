import SwiftUI

/// The groups of the dialog. Opening it, a write and the bill panel each read them again;
/// only the read started last is shown.
@MainActor
@Observable
final class SettlementGroupList {
    /// Every group with every period; nil until read.
    private(set) var vendors: [SettlementVendor]?
    private(set) var error = ""
    @ObservationIgnored private var generation: UInt64 = 0

    func load(_ api: SettlementAPI) async {
        generation &+= 1
        let current = generation
        do {
            let list: SettlementVendorList = try await api.get(SettlementPath.vendors)
            guard current == generation else { return }
            vendors = list.vendors
            error = ""
        } catch {
            guard current == generation, (error as? RustBridgeError)?.ignored != true else { return }
            self.error = error.localizedDescription
        }
    }
}

/// Account-group dialog: the group overview with every period, and one step per operation.
/// The page only holds recent periods, so the dialog reads `GET /vendors` itself.
/// Web reference: `VendorManager.tsx`; the bill itself (`VendorBillPanel.tsx`) is `SettlementGroupBillPanel`.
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

    @State private var list = SettlementGroupList()

    @State private var step: Step
    /// Set once the first step has been opened on data that was read.
    @State private var entered: Bool = false
    /// Steps return to the overview once it has been shown; one opened directly closes the dialog.
    @State private var overviewShown: Bool = false
    @State private var draft = SettlementGroupDraft(action: .manage)
    @State private var baseline = SettlementGroupDraft(action: .manage)
    @State private var search: String = ""
    /// Time field of 确认起点 and 账单, with the start it was opened with.
    @State private var timeText: String = ""
    @State private var timeBaseline: String = ""
    /// The end the bill step was opened with; `timeText` is its field.
    @State private var billEnd: String = ""
    /// The bill of the period the bill step was opened for, with its unconfirmed draft.
    @State private var bill: SettlementGroupBillModel?

    @State private var busy: Bool = false
    @State private var errorText: String = ""
    @State private var conflict: Bool = false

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
    private var vendors: [SettlementVendor]? { list.vendors }
    private var loadError: String { list.error }
    private var accounts: [SettlementAccount] { settlement.overview?.accounts ?? [] }

    private var isDirty: Bool {
        switch step {
        case .form: return draft != baseline
        case .confirmStart: return timeText != timeBaseline
        case .bill: return bill?.hasDraft == true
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
        SettlementSheet(
            title: title,
            subtitle: subtitle,
            width: isWide ? 680 : 520,
            busy: busy || bill?.busy == true,
            dirty: isDirty,
            error: errorText,
            closeLabel: isWide ? "关闭" : "取消",
            // Steps opened from the overview return to it; one opened directly closes the dialog.
            onBack: overviewShown && step != .overview ? { enter(.overview) } : nil,
            onClose: onClose
        ) {
            if entered {
                content.disabled(busy)
                if !loadError.isEmpty {
                    SettlementNotice("账号组读取失败：\(loadError)", tone: .error)
                }
            } else {
                SettlementReadState(
                    error: loadError,
                    loading: loadError.isEmpty,
                    retry: { Task { await prepare() } }
                )
            }
        } note: {
            if case .bill = step, isDirty {
                SettlementNotice(SettlementSettleGate.draftBlock, tone: .hint)
            }
        } actions: {
            actions
        }
        .task { await prepare() }
        .onChange(of: settlement.vendors) { _, _ in
            // The bill panel writes on its own; pick up the versions it leaves behind.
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
    private var actions: some View {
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
            let target = period(id)
            Button("整组结算") { settle(target) }
                .buttonStyle(LinearButtonStyle(variant: .primary))
                .disabled(
                    !online || isDirty || bill?.busy == true || SettlementGroupRules.settleBlock(target) != nil
                )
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
        await list.load(settlement.api)
    }

    /// Opens a step on the data just read, or names why it is not available.
    private func enter(_ next: Step) {
        entered = true
        conflict = false
        search = ""
        bill = nil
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
            bill = target.map {
                SettlementGroupBillModel(period: $0, cycles: $0.members ?? [], end: billEnd, settlement: settlement)
            }
            block = SettlementGroupRules.billBlock(target)
        }
        errorText = block ?? ""
        step = block == nil ? next : .overview
        if step == .overview {
            overviewShown = true
            draft = SettlementGroupDraft(action: .manage)
        }
    }

    /// 整组配置 of one period, which need not be the one `currentPeriod` picks.
    private func edit(_ period: SettlementVendorPeriod) {
        draft.periodId = period.id
        enter(.form(.edit, vendorId: period.vendor_id))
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
            if overviewShown { enter(.overview) } else { onClose() }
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
        case .overview, .bill: return ""
        case .form(let action, _):
            switch action {
            case .create: return "账号组已新建"
            case .edit: return "账号组已修改"
            case .addMembers: return "账号已添加"
            case .renew: return "账号组已续费"
            case .manage: return ""
            }
        case .confirmStart: return "起点已确认"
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
            ForEach(shown) { vendorSection($0) }
        }
    }

    private func vendorSection(_ vendor: SettlementVendor) -> some View {
        let last = SettlementGroupRules.currentPeriod(vendor) ?? vendor.periods.first
        let open = SettlementGroupRules.currentPeriod(vendor) != nil
        let addBlock = SettlementGroupRules.addBlock(vendor)
        let renewBlock = open ? nil : SettlementGroupRules.renewBlock(vendor)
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
                if !open {
                    actionButton("归档", block: SettlementGroupRules.archiveBlock(vendor)) {
                        enter(.archive(vendorId: vendor.id))
                    }
                }
                actionButton("添加账号", variant: .secondary, block: addBlock) {
                    enter(.form(.addMembers, vendorId: vendor.id))
                }
                if !open {
                    actionButton("整组续费", variant: .secondary, block: renewBlock) {
                        enter(.form(.renew, vendorId: vendor.id))
                    }
                }
            }
            .padding(.horizontal, 12)
            .padding(.vertical, 8)
            VStack(alignment: .leading, spacing: 6) {
                SettlementNotice("当前成员：\(memberNames(vendor))", tone: .hint)
                blockLine(addBlock)
                if renewBlock != addBlock { blockLine(renewBlock) }
            }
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
            HStack(spacing: 6) {
                SettlementNotice(facts(item), tone: .hint)
                    .lineLimit(1)
                Spacer(minLength: 8)
                if open {
                    if !item.isStartConfirmed {
                        actionButton("确认起点", block: nil) { enter(.confirmStart(periodId: item.id)) }
                    }
                    actionButton("整组配置", block: nil) { edit(item) }
                    actionButton("账单", block: SettlementGroupRules.billBlock(item)) { enter(.bill(periodId: item.id)) }
                    actionButton("整组结算", variant: .secondary, block: SettlementGroupRules.settleBlock(item)) {
                        settle(item)
                    }
                } else {
                    actionButton("整组作废", variant: .danger, block: SettlementGroupRules.voidBlock(item)) {
                        enter(.void(periodId: item.id))
                    }
                }
            }
            // 账单 and 整组结算 wait for the same thing.
            if open { blockLine(SettlementGroupRules.settleBlock(item)) }
        }
        .padding(.horizontal, 12)
        .padding(.vertical, 8)
    }

    private func actionButton(
        _ label: String,
        variant: LinearButtonStyle.Variant = .ghost,
        block: String?,
        action: @escaping () -> Void
    ) -> some View {
        Button(label, action: action)
            .buttonStyle(LinearButtonStyle(variant: variant, compact: true))
            .disabled(!online || block != nil)
            .help(block ?? label)
    }

    private func range(_ item: SettlementVendorPeriod) -> String {
        SettlementFormat.period(item.start, item.end)
    }

    private func creditor(_ item: SettlementVendorPeriod) -> String {
        item.creditor_name ?? settlement.userName(item.creditor_id)
    }

    private func facts(_ item: SettlementVendorPeriod) -> String {
        "垫付人 \(creditor(item)) · \(item.members?.count ?? 0) 个账号"
            + (SettlementGroupRules.hasSavedBasis(item) ? " · 已设账单依据" : "")
    }

    private func memberNames(_ vendor: SettlementVendor) -> String {
        let names = (vendor.current_members ?? []).filter { !$0.isAccountDeleted }.map(\.name)
        return names.isEmpty ? "无存续成员" : names.joined(separator: "、")
    }

    // MARK: - Form

    @ViewBuilder
    private func form(_ action: SettlementGroupDialogs.Action, vendor: SettlementVendor?) -> some View {
        if action == .create {
            SettlementField("账号组名称") {
                LinearTextField(text: $draft.name, prompt: "账号组名称")
            }
        }
        if action != .addMembers {
            HStack(alignment: .top, spacing: 12) {
                SettlementField(action == .renew ? "下期准确总成本（元）" : "本期准确总成本（元）") {
                    LinearTextField(text: $draft.cost, prompt: "0.00")
                }
                SettlementField("统一垫付人") {
                    let users = settlement.catalog?.users ?? []
                    let saved = vendor?.periods.first { $0.creditor_id == baseline.creditorId }
                    SettlementCreditorSelect(
                        selection: draft.creditorId,
                        users: users,
                        recordedId: baseline.creditorId > 0 ? baseline.creditorId : nil,
                        recordedName: saved?.creditor_name ?? vendor?.creditor_name
                    ) { draft.creditorId = $0 }
                    let error = settlement.error([.catalog])
                    if users.isEmpty, !error.isEmpty { retryNotice(error, resources: [.catalog]) }
                }
            }
        }
        if action == .create || action == .edit {
            HStack(alignment: .top, spacing: 12) {
                SettlementField("共同起点（北京时间）") {
                    LinearTextField(text: $draft.start, prompt: "YYYY-MM-DD HH:mm:ss")
                }
                SettlementField("起点方式") {
                    LinearSelect(
                        selection: $draft.startMode,
                        options: SettlementCycleDraft.startModes(current: baseline.startMode, earliestUsage: false),
                        accessibilityTitle: "起点方式",
                        expandWidth: true
                    )
                }
            }
        }
        if action == .create || action == .addMembers { candidatePicker }
        if action == .addMembers, draft.periodVersion == nil {
            SettlementNotice("新增成员从下一期生效，已结算账期保持不变。", tone: .hint)
        }
        if let editing = draft.periodId.flatMap({ id in vendor?.periods.first { $0.id == id } }) {
            if action == .edit {
                let names = (editing.members ?? []).map {
                    ($0.current_name ?? $0.name) + ($0.isAccountDeleted ? "（已删除，保留本期账务）" : "")
                }
                SettlementNotice("组内账号：" + names.joined(separator: "、"), tone: .hint)
            }
            if action == .edit || (action == .addMembers && draft.periodVersion != nil),
               SettlementGroupRules.hasSavedBasis(editing)
            {
                SettlementNotice("保存后需重新确认账单依据。", tone: .warning)
            }
        }
    }

    private var candidatePicker: some View {
        let available = SettlementGroupRules.candidates(accounts, query: search)
        let error = settlement.hasLoaded([.overview]) ? "" : settlement.error([.overview])
        return SettlementPicker(
            "待配置账号",
            picked: draft.accountIds.count,
            allPicked: available.allSatisfy { draft.accountIds.contains($0.id) },
            height: CGFloat(available.count) * 34,
            onPickAll: { draft.accountIds.formUnion(available.map(\.id)) },
            onClear: { draft.accountIds = [] }
        ) {
            LinearSearchField(text: $search, prompt: "搜索待配置账号", height: DS.controlHeightCompact, compactFont: true)
            if !error.isEmpty {
                retryNotice(error, resources: [.overview])
            } else if available.isEmpty {
                SettlementNotice("暂无可选的待配置账号", tone: .hint).padding(.vertical, 6)
            }
        } rows: {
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
                .frame(height: 34)
            }
        }
    }

    private func retryNotice(_ error: String, resources: Set<SettlementStore.Resource>) -> some View {
        SettlementRetryNotice(error, disabled: !online || settlement.isLoading(resources)) {
            Task { await settlement.refresh(resources) }
        }
    }

    // MARK: - Single-period steps

    @ViewBuilder
    private func startStep(_ target: SettlementVendorPeriod?) -> some View {
        if let target {
            SettlementNotice("当前估算 \(SettlementFormat.time(target.start)) · \(SettlementFormat.money(target.cost_fen)) · \(facts(target))", tone: .hint)
            SettlementField("确认共同起点（北京时间）") {
                LinearTextField(text: $timeText, prompt: "YYYY-MM-DD HH:mm:ss")
            }
            SettlementNotice("起点对组内全部账号生效，确认后从该时间开始计入消费。", tone: .hint)
        }
        blockLine(SettlementGroupRules.startConfirmBlock(target))
    }

    @ViewBuilder
    private func billStep(_ target: SettlementVendorPeriod?) -> some View {
        if let target {
            SettlementNotice("\(range(target)) · \(SettlementFormat.money(target.cost_fen)) · \(facts(target))", tone: .hint)
            // Half-typed text is not an end time yet and leaves the draft as it is.
            let end = try? SettlementGroupDraft.instant(timeText, saved: billEnd)
            SettlementField("结束时间（北京时间）") {
                LinearTextField(
                    text: $timeText,
                    prompt: "YYYY-MM-DD HH:mm:ss",
                    invalid: end == nil,
                    disabled: target.end != nil
                )
            }
            if let bill {
                // Confirming re-reads `settlement.vendors`, which reloads this dialog.
                SettlementGroupBillFields(model: bill, disabled: !online) {}
                    .onChange(of: target) { _, next in bill.sync(period: next, cycles: next.members ?? [], end: end) }
                    .onChange(of: end) { _, next in bill.sync(period: target, cycles: target.members ?? [], end: next) }
            }
        }
        blockLine(SettlementGroupRules.billBlock(target))
    }

    @ViewBuilder
    private func voidStep(_ target: SettlementVendorPeriod?) -> some View {
        if let target {
            SettlementConfirmMessage(
                message: "作废「\(target.name)」整组结算？待处理删号将取消，已归档空组将自动恢复。",
                facts: [
                    SettlementFact(label: "周期", value: range(target)),
                    SettlementFact(label: "成本", value: SettlementFormat.money(target.cost_fen)),
                    SettlementFact(label: "垫付人", value: creditor(target)),
                    SettlementFact(label: "账号", value: "\(target.members?.count ?? 0) 个"),
                ]
            )
            SettlementNotice("已报已付或结清的账目无法作废。", tone: .hint)
            if let shownVersion, shownVersion != target.version {
                SettlementNotice("账期已更新，请核对后再确认。", tone: .warning)
            }
        }
        blockLine(SettlementGroupRules.voidBlock(target))
    }

    @ViewBuilder
    private func archiveStep(_ target: SettlementVendor?) -> some View {
        if let target {
            SettlementConfirmMessage(
                message: "归档「\(target.name)」？组内账号将恢复为待配置，历史账目保留。",
                facts: [
                    SettlementFact(label: "释放成员", value: memberNames(target)),
                    SettlementFact(
                        label: "上期总成本",
                        value: SettlementFormat.money(target.periods.first?.cost_fen ?? target.cost_fen)
                    ),
                    SettlementFact(label: "账目", value: "\(target.periods.count) 期"),
                ]
            )
        }
        blockLine(target.map { SettlementGroupRules.archiveBlock($0) } ?? "账号组状态已变化，请刷新重试")
    }

    @ViewBuilder
    private func blockLine(_ block: String?) -> some View {
        if let block { SettlementNotice(block, tone: .warning) }
    }
}
