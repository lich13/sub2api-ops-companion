import SwiftUI

/// State of the 配置账号 / 修改周期成本 / 升级付费 form. The baseline is frozen when the form opens,
/// so a background re-read neither overwrites input nor silently moves the version being edited.
struct SettlementCycleDraft: Equatable {
    struct Fields: Equatable {
        var cost: String
        var creditorId: Int
        /// Beijing local text in the precision of `startMode`.
        var start: String
        var startMode: String
        var free: Bool
    }

    let accountId: Int
    let name: String
    let isUpgrade: Bool
    private(set) var cycle: SettlementCycle?
    private(set) var profileVersion: Int?
    private(set) var baseline: Fields
    var fields: Fields

    init(
        accountId: Int,
        name: String,
        account: SettlementAccount?,
        cycle: SettlementCycle?,
        users: [SettlementNamedRef],
        now: Date = Date()
    ) {
        self.accountId = accountId
        self.name = name.trimmingCharacters(in: .whitespacesAndNewlines)
        self.isUpgrade = cycle == nil && account?.kind == "free"
        self.cycle = cycle
        self.profileVersion = account?.profile_version
        self.baseline = Self.fields(account: account, cycle: cycle, users: users, now: now)
        self.fields = baseline
    }

    private static func fields(
        account: SettlementAccount?,
        cycle: SettlementCycle?,
        users: [SettlementNamedRef],
        now: Date
    ) -> Fields {
        let mode = cycle?.start_mode ?? "exact"
        let start = SettlementFormat.inputTime(
            cycle?.start ?? account?.cycle?.end ?? BeijingTime.isoUTCString(from: now)
        )
        return Fields(
            cost: cycle?.cost_fen.map(SettlementFormat.costInput) ?? "",
            creditorId: cycle?.creditor_id ?? users.first?.id ?? 0,
            start: startText(start, mode: mode),
            startMode: mode,
            free: false
        )
    }

    var title: String {
        if isUpgrade { return "升级付费" }
        return cycle == nil ? "配置账号" : "修改周期成本"
    }

    var isDirty: Bool { fields != baseline }
    var needsCost: Bool { isUpgrade || !fields.free }
    /// The start of a cycle opened by 升级付费 is fixed by the server.
    var isStartLocked: Bool { cycle?.isStartLocked ?? false }

    /// Why the form cannot be saved yet; nil when it can.
    var validationError: String? {
        if isUpgrade, profileVersion == nil { return "账号资料尚未读取，请刷新后重试" }
        if needsCost, !SettlementFormat.isAmount(fields.cost) { return "金额最多保留两位小数" }
        if needsCost, fields.creditorId < 1 { return "请选择垫付人" }
        return nil
    }

    /// Changes the start mode and cuts or extends the entered time to its precision.
    mutating func setStartMode(_ mode: String) {
        fields.startMode = mode
        fields.start = Self.startText(fields.start, mode: mode)
    }

    /// Continues from the current server state after a conflict: untouched fields follow it, edited ones stay.
    mutating func rebase(account: SettlementAccount?, cycle: SettlementCycle?, users: [SettlementNamedRef]) {
        let next = Self.fields(account: account, cycle: cycle, users: users, now: Date())
        if fields.cost == baseline.cost { fields.cost = next.cost }
        if fields.creditorId == baseline.creditorId { fields.creditorId = next.creditorId }
        if fields.start == baseline.start, fields.startMode == baseline.startMode {
            fields.start = next.start
            fields.startMode = next.startMode
        }
        self.cycle = cycle
        profileVersion = account?.profile_version
        baseline = next
    }

    nonisolated static func startText(_ raw: String, mode: String) -> String {
        switch mode {
        case "date_estimate": return String(raw.prefix(10))
        case "minute_estimate": return raw.count == 10 ? raw + " 00:00" : String(raw.prefix(16))
        default: return raw.count == 10 ? raw + " 00:00:00" : raw
        }
    }

    /// The `start` field: null for 从最早使用开始, the stored instant while the start is untouched.
    func startValue() throws -> String? {
        if fields.startMode == "earliest_usage" { return nil }
        if let cycle, fields.startMode == baseline.startMode, fields.start == baseline.start { return cycle.start }
        let text = fields.startMode == "date_estimate" ? fields.start + " 00:00:00" : fields.start
        return try SettlementFormat.isoFromInput(text)
    }

    func request() throws -> (method: SettlementAPI.Method, path: String, body: JSONValue) {
        if isUpgrade {
            return (.post, SettlementPath.accountUpgradePaid(accountId), SettlementCycleRequests.upgradePaid(
                name: name,
                cost: fields.cost,
                creditorId: fields.creditorId,
                version: profileVersion ?? 0
            ))
        }
        if fields.free {
            return (.put, SettlementPath.accountFree(accountId), SettlementCycleRequests.free(
                name: name,
                version: profileVersion
            ))
        }
        let body = SettlementCycleRequests.cycle(
            accountId: accountId,
            name: name,
            cost: fields.cost,
            creditorId: fields.creditorId,
            start: try startValue(),
            startMode: fields.startMode,
            version: cycle?.version
        )
        if let cycle { return (.patch, SettlementPath.cycle(cycle.id), body) }
        return (.post, SettlementPath.cycles, body)
    }
}

struct SettlementCycleFormSheet: View {
    @Bindable var store: AppStore
    var settlement: SettlementStore
    var dismiss: () -> Void
    @State private var draft: SettlementCycleDraft
    @State private var busy = false
    @State private var error = ""

    init(
        accountId: Int,
        cycle: SettlementCycle?,
        store: AppStore,
        settlement: SettlementStore,
        dismiss: @escaping () -> Void
    ) {
        self.store = store
        self.settlement = settlement
        self.dismiss = dismiss
        let account = settlement.overview?.accounts.first { $0.id == accountId }
        self._draft = State(initialValue: SettlementCycleDraft(
            accountId: accountId,
            name: settlement.accountName(accountId) ?? account?.name ?? cycle?.name ?? "",
            account: account,
            cycle: cycle,
            users: settlement.catalog?.users ?? []
        ))
    }

    var body: some View {
        SettlementCycleSheet(
            title: draft.title,
            subtitle: "\(draft.name) · #\(draft.accountId)",
            width: 500,
            busy: busy,
            dirty: draft.isDirty,
            onClose: dismiss
        ) {
            if !draft.isUpgrade, draft.cycle == nil {
                LinearCheckbox(isChecked: draft.fields.free, label: "免费资源", disabled: busy) {
                    draft.fields.free.toggle()
                }
            }
            if draft.needsCost {
                HStack(alignment: .top, spacing: 12) {
                    SettlementCycleField("成本（元）") {
                        LinearTextField(text: $draft.fields.cost, prompt: "0.00", disabled: busy)
                    }
                    SettlementCycleField("垫付人") {
                        SettlementCreditorSelect(
                            selection: draft.fields.creditorId,
                            users: settlement.catalog?.users ?? [],
                            recordedId: draft.cycle?.creditor_id,
                            recordedName: draft.cycle?.creditor_name,
                            disabled: busy
                        ) { draft.fields.creditorId = $0 }
                    }
                }
                if !draft.isUpgrade {
                    startFields
                }
            }
        } footer: {
            if !error.isEmpty {
                SettlementCycleNotice(error, tone: .error)
            }
            Spacer(minLength: 0)
            Button("取消", action: dismiss)
                .buttonStyle(LinearButtonStyle(variant: .secondary))
                .disabled(busy)
            Button(busy ? "保存中…" : (draft.isUpgrade ? "升级付费" : "保存")) {
                Task { await save() }
            }
            .buttonStyle(LinearButtonStyle(variant: .primary))
            .disabled(busy || !store.state.online)
        }
    }

    @ViewBuilder
    private var startFields: some View {
        let mode = draft.fields.startMode
        SettlementCycleField("起点方式") {
            LinearSelect(
                label: Self.startModeLabel(mode),
                accessibilityTitle: "起点方式",
                expandWidth: true,
                disabled: busy || draft.isStartLocked,
                entries: Self.startModes(current: draft.cycle?.start_mode).map { value in
                    LinearMenuEntry(id: value, title: Self.startModeLabel(value), checked: value == mode) {
                        draft.setStartMode(value)
                    }
                }
            )
        }
        if mode == "earliest_usage" {
            let earliest = settlement.catalog?.accounts.first { $0.id == draft.accountId }?.earliest_usage_at
            Text("最早已采集使用：\(SettlementFormat.time(earliest, empty: SettlementFormat.placeholder))")
                .font(DS.fontCompact)
                .monospacedDigit()
                .foregroundStyle(DS.muted)
        } else {
            SettlementCycleField(mode == "date_estimate" ? "周期日期（北京时间）" : "周期开始（北京时间）") {
                LinearTextField(
                    text: $draft.fields.start,
                    prompt: Self.startPrompt(mode),
                    disabled: busy || draft.isStartLocked
                )
            }
        }
        if draft.isStartLocked {
            Text("付费起点已锁定")
                .font(DS.fontCompact)
                .foregroundStyle(DS.muted)
        }
    }

    nonisolated static func startModeLabel(_ mode: String) -> String {
        switch mode {
        case "exact": return "精确时间"
        case "minute_estimate": return "按分钟估算"
        case "date_estimate": return "按日期估算"
        case "earliest_usage": return "从最早使用开始"
        default: return mode
        }
    }

    /// 按日期估算 stays available only to cycles that already use it.
    nonisolated static func startModes(current: String?) -> [String] {
        current == "date_estimate"
            ? ["exact", "minute_estimate", "date_estimate", "earliest_usage"]
            : ["exact", "minute_estimate", "earliest_usage"]
    }

    private static func startPrompt(_ mode: String) -> String {
        switch mode {
        case "date_estimate": return "YYYY-MM-DD"
        case "minute_estimate": return "YYYY-MM-DD HH:mm"
        default: return "YYYY-MM-DD HH:mm:ss"
        }
    }

    private func save() async {
        guard !busy else { return }
        if let message = draft.validationError {
            error = message
            return
        }
        busy = true
        error = ""
        defer { busy = false }
        do {
            let request = try draft.request()
            try await settlement.mutateVoid(
                request.method,
                request.path,
                body: request.body,
                refreshing: settlement.ledgerResources
            )
            store.showToast("已保存")
            dismiss()
        } catch {
            if SettlementStore.isConflict(error) {
                let account = settlement.overview?.accounts.first { $0.id == draft.accountId }
                draft.rebase(
                    account: account,
                    cycle: draft.cycle.flatMap { settlement.currentCycle($0.id) ?? $0 },
                    users: settlement.catalog?.users ?? []
                )
                self.error = "\(error.localizedDescription)（数据已更新，请核对后重新保存）"
            } else {
                self.error = error.localizedDescription
            }
        }
    }
}
