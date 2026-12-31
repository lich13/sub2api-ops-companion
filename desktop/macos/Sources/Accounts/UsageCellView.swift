import SwiftUI

/// Matches `UsageCell.tsx` & `.usage-cell` in `style.css` (`32px` badge, `32×6px` track, `32px` right-aligned percent, `9px` stat chips).
public struct UsageCellView: View {
    public let account: Account
    /// The only thing the cell needs of a parent account; see `NativeUsageReader.parentUsageVersion`.
    public let parentUsageVersion: String
    @Bindable public var store: AppStore
    public var nativeUsage: NativeUsageReader
    public let onOpenKeyQuotaSettings: (Account) -> Void

    @Environment(\.currentMinute) private var currentMinute
    @State private var confirmReset: Bool = false
    @State private var confirmProbe: Bool = false
    @State private var actionBusy: String = ""
    @State private var creditExpanded: Bool = false

    public init(
        account: Account,
        parentUsageVersion: String,
        store: AppStore,
        nativeUsage: NativeUsageReader,
        onOpenKeyQuotaSettings: @escaping (Account) -> Void
    ) {
        self.account = account
        self.parentUsageVersion = parentUsageVersion
        self.store = store
        self.nativeUsage = nativeUsage
        self.onOpenKeyQuotaSettings = onOpenKeyQuotaSettings
    }

    private var summary: UsageSummary? {
        nativeUsage.resolvedUsage(for: account, parentUsageVersion: parentUsageVersion)
    }

    private var windows: [UsageWindow] {
        summary?.windows ?? []
    }

    /// API Key accounts refresh from the balance row instead of a generic 查询 button.
    private var actions: [String] {
        (summary?.actions ?? []).filter { account.type != "apikey" || $0 != "query_usage" }
    }

    public var body: some View {
        let summary = self.summary
        let now = currentMinute ?? Date()
        VStack(alignment: .leading, spacing: 4) {
            if account.type == "apikey" {
                KeyQuotaView(
                    quota: summary?.key_quota,
                    busy: !actionBusy.isEmpty || nativeUsage.isManualBusy(accountId: account.id),
                    autoBusy: nativeUsage.isLoading(accountId: account.id),
                    online: store.state.online,
                    onRefresh: { Task { await queryUsage() } },
                    onOpenSettings: { onOpenKeyQuotaSettings(account) }
                )
            }

            if summary?.stats_status == "error" {
                Text("统计暂不可用，请重试")
                    .font(DS.fontResetTime)
                    .foregroundStyle(DS.muted)
            } else if summary?.branch == "apikey" || summary?.today != nil {
                if let today = summary?.today {
                    statsChipLine(today)
                } else {
                    Text("今日统计未知")
                        .font(DS.fontResetTime)
                        .foregroundStyle(DS.muted)
                }
            }

            ForEach(windows, id: \.key) { w in
                windowBlock(w, now: now)
            }

            if let prepaid = Self.prepaidLabel(summary) {
                moneyChip(prepaid)
            }
            if let monthly = Self.monthlyLabel(summary) {
                statChip(monthly)
            }

            if let balances = summary?.balances, !balances.isEmpty {
                VStack(alignment: .leading, spacing: 3) {
                    ForEach(Array(balances.enumerated()), id: \.offset) { _, balance in
                        moneyChip(Self.balanceLabel(balance, now: now))
                            .help("采集 \(BeijingTime.fullTime(balance.observed_at))")
                    }
                }
            }

            if let msg = summary?.message, !msg.isEmpty {
                Text(msg)
                    .font(DS.fontResetTime)
                    .foregroundStyle(summary?.status == "error" ? DS.warn : DS.muted)
                    .lineLimit(2)
            }

            if windows.isEmpty && (summary?.balances ?? []).isEmpty
                && summary?.today == nil && summary?.branch != "apikey" && (summary?.message ?? "").isEmpty
                && (summary?.prepaid_balance ?? 0) == 0
            {
                Text(nativeUsage.isLoading(accountId: account.id) ? "正在读取额度…" : "未知")
                    .font(DS.fontResetTime)
                    .foregroundStyle(DS.muted)
            }

            if !actions.isEmpty {
                actionBar
            }

            if let credits = summary?.reset_credits, !credits.expires_at.isEmpty {
                FlowLayout(horizontalSpacing: 4, verticalSpacing: 3) {
                    ForEach(Array(credits.expires_at.enumerated()), id: \.offset) { _, exp in
                        statChip("到期 \(BeijingTime.fullTime(exp))")
                    }
                }
                .help("次数采集 \(BeijingTime.fullTime(credits.observed_at))")
            }

            if let monitor = account.recovery_monitor, Self.showsRecoveryMonitor(account) {
                VStack(alignment: .leading, spacing: 2) {
                    HStack(spacing: 4) {
                        StatusDot(monitor.status == "failed" ? .bad : .warning, size: 5)
                        Text(monitor.label)
                            .font(DS.fontResetTime)
                            .foregroundStyle(DS.muted)
                    }
                    let details = Self.recoveryMonitorDetails(monitor)
                    if !details.isEmpty {
                        Text(details.joined(separator: " · "))
                            .font(DS.fontUsageStat)
                            .monospacedDigit()
                            .foregroundStyle(DS.muted)
                            .padding(.leading, 9)
                    }
                }
            }

            if let autoCredit = account.auto_reset_credit, Self.showsAutoResetCredit(autoCredit) {
                autoResetCreditBlock(autoCredit)
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    // MARK: Labels (UsageCell.tsx)

    nonisolated static func windowStatusLabel(_ w: UsageWindow, now: Date) -> String {
        if w.status == "error" { return "异常" }
        if w.hasReset(now: now) { return "" }
        switch w.status {
        case "unknown": return "未知"
        case "stale": return UsageFormatting.readingAge(w.observed_at, now: now)
        default: return ""
        }
    }

    nonisolated static func percentLabel(_ percent: Double) -> String {
        percent > 999 ? ">999%" : "\(Int(percent.rounded()))%"
    }

    /// `compactNumber` in `UsageCell.tsx`.
    nonisolated static func compactNumber(_ value: Double) -> String {
        func scaled(_ v: Double, _ suffix: String) -> String {
            var text = String(format: "%.1f", v)
            if text.hasSuffix(".0") { text.removeLast(2) }
            return text + suffix
        }
        if value >= 1e9 { return scaled(value / 1e9, "B") }
        if value >= 1e6 { return scaled(value / 1e6, "M") }
        if value >= 1e3 { return scaled(value / 1e3, "K") }
        return value == value.rounded() && abs(value) < 1e15 ? String(Int(value)) : String(value)
    }

    nonisolated static func windowTooltip(_ w: UsageWindow, now: Date) -> String {
        let reset = w.hasReset(now: now)
        var parts: [String] = reset ? ["已重置"] : []
        parts.append(windowStatusLabel(w, now: now))
        parts.append("采集 \(BeijingTime.fullTime(w.observed_at))")
        if reset, let percent = w.used_percent {
            parts.append("原用量 \(percentLabel(percent))")
        }
        if w.reset_at?.isEmpty == false {
            parts.append("重置 \(BeijingTime.fullTime(w.reset_at))")
        }
        if w.key == "grok_24h", let limit = w.limit, limit != 0 {
            parts.append("24h Token 上限 \(compactNumber(limit))")
        }
        return parts.filter { !$0.isEmpty }.joined(separator: " · ")
    }

    static func windowBadgeText(_ w: UsageWindow) -> String {
        w.estimated == true ? "\(w.label)（估算）" : w.label
    }

    static func prepaidLabel(_ usage: UsageSummary?) -> String? {
        guard let prepaid = usage?.prepaid_balance, prepaid > 0 else { return nil }
        return "预付 \(UsageFormatting.money(prepaid))"
    }

    static func monthlyLabel(_ usage: UsageSummary?) -> String? {
        guard let limit = usage?.monthly_limit, limit > 0 else { return nil }
        let used = usage?.monthly_used.map(UsageFormatting.money) ?? "未知"
        return "已用 \(used) / \(UsageFormatting.money(limit))"
    }

    nonisolated static func balanceLabel(_ balance: UsageBalanceRecord, now: Date) -> String {
        let currency = balance.currency.isEmpty ? "币种未提供" : balance.currency
        var text = "余额 \(currency) \(String(format: "%.2f", balance.balance))"
        let suffix: String? = switch balance.status ?? "" {
        case "stale": UsageFormatting.readingAge(balance.observed_at, now: now)
        case "error": "异常"
        case "unknown": "采集时间未知"
        default: nil
        }
        if let suffix {
            text += " · \(suffix)"
        }
        return text
    }

    static func showsRecoveryMonitor(_ account: Account) -> Bool {
        guard let monitor = account.recovery_monitor,
              monitor.status != "cancelled",
              monitor.status != "recovered"
        else { return false }
        guard let credit = account.auto_reset_credit else { return true }
        return credit.outcome?.isEmpty == false
    }

    static func recoveryMonitorDetails(_ monitor: RecoveryMonitorStateRecord) -> [String] {
        var details: [String] = []
        if let attempts = monitor.attempt_count {
            details.append("已尝试 \(attempts) 次")
        }
        if let next = monitor.next_at, !next.isEmpty {
            details.append("下次 \(BeijingTime.fullTime(next))")
        }
        return details
    }

    static func showsAutoResetCredit(_ state: AutoResetCreditStateRecord) -> Bool {
        !["manual", "recovered", "closed"].contains(state.stage) || state.outcome?.isEmpty == false
    }

    static func autoResetCreditSummary(_ state: AutoResetCreditStateRecord) -> String {
        state.outcome?.isEmpty == false ? "最近用卡结果" : state.label
    }

    /// Detail lines of the auto reset-credit block; `isError` lines carry the server error.
    static func autoResetCreditDetails(_ state: AutoResetCreditStateRecord) -> [(text: String, isError: Bool)] {
        func present(_ value: String?) -> String? {
            guard let value, !value.isEmpty else { return nil }
            return value
        }
        let hasOutcome = state.outcome?.isEmpty == false
        var lines: [(text: String, isError: Bool)] = []
        if hasOutcome {
            lines.append((state.label, false))
        }
        if !hasOutcome, let deadline = present(state.verification_deadline_at) ?? present(state.consume_deadline_at) {
            lines.append(("截止 \(BeijingTime.fullTime(deadline))", false))
        }
        let notification: String? = switch state.notification_status ?? "" {
        case "pending": "结果通知待发送"
        case "delivered": "结果通知已发送"
        case "failed": "通知发送失败"
        case "suppressed": "Bark 已关闭"
        default: nil
        }
        if let notification {
            lines.append((notification, false))
        }
        if let source = present(state.evidence_source) {
            lines.append(("依据：\(source == "account_rate_limit" ? "账号限流状态" : "上游 429 记录")", false))
        }
        if !state.error.isEmpty {
            lines.append((state.error, true))
        }
        if let next = present(state.next_at) {
            lines.append(("下次 \(BeijingTime.fullTime(next))", false))
        }
        if let attempt = present(state.attempt_at) {
            lines.append(("用卡 \(BeijingTime.fullTime(attempt))", false))
        }
        if let tested = present(state.test_completed_at) {
            lines.append(("测活 \(BeijingTime.fullTime(tested))", false))
        }
        return lines
    }

    // MARK: Pieces

    private func windowBlock(_ w: UsageWindow, now: Date) -> some View {
        let isDimmed = w.status == "stale" || w.status == "error"
        let reset = w.hasReset(now: now)
        let percent = reset ? nil : w.used_percent
        let status = Self.windowStatusLabel(w, now: now)
        return VStack(alignment: .leading, spacing: 2) {
            if let st = w.stats, st.requests > 0 || st.tokens > 0 {
                statsChipLine(st, estimated: w.estimated_total_cost)
            }

            HStack(spacing: 4) {
                Text(Self.windowBadgeText(w))
                    .font(DS.fontResetTimeMedium)
                    .lineLimit(1)
                    .fixedSize()
                    .foregroundStyle(badgeForeground(w))
                    .frame(minWidth: 32, alignment: .center)
                    .padding(.vertical, 2)
                    .background(badgeBackground(w))
                    .clipShape(RoundedRectangle(cornerRadius: DS.badgeRadius))

                ZStack(alignment: .leading) {
                    Capsule()
                        .fill(DS.usageTrackBg)
                        .frame(width: 32, height: 6)
                    if let pct = percent {
                        let clamped = max(0, min(100, pct))
                        let fillW: CGFloat = clamped > 0 ? max(3, 32 * CGFloat(clamped / 100.0)) : 0
                        Capsule()
                            .fill(trackFillColor(pct: clamped))
                            .frame(width: fillW, height: 6)
                    }
                }
                .opacity(isDimmed ? 0.45 : 1.0)

                if let pct = percent {
                    Text(Self.percentLabel(pct))
                        .font(DS.fontResetTimeMedium)
                        .monospacedDigit()
                        .foregroundStyle(pct >= 90 ? DS.usageFillRed : (pct >= 75 ? DS.warn : DS.usagePercentInk))
                        .frame(width: 32, alignment: .trailing)
                } else {
                    Text(reset ? "已重置" : "—")
                        .font(DS.fontResetTime)
                        .foregroundStyle(DS.muted)
                        .fixedSize()
                        .frame(width: 32, alignment: .trailing)
                }

                if let reset = w.reset_at, !reset.isEmpty {
                    Text(BeijingTime.fullTime(reset))
                        .font(DS.fontResetTime)
                        .monospacedDigit()
                        .foregroundStyle(DS.usageTimeInk)
                        .lineLimit(1)
                }

                if !status.isEmpty {
                    Text(status)
                        .font(DS.fontResetTime)
                        .foregroundStyle(DS.warn)
                }
            }
            .help(Self.windowTooltip(w, now: now))
        }
    }

    private func badgeColorKey(_ w: UsageWindow) -> String {
        w.color ?? (w.label == "7d" ? "emerald" : "indigo")
    }

    private func badgeForeground(_ w: UsageWindow) -> Color {
        switch badgeColorKey(w) {
        case "emerald": return DS.windowEmerald
        case "purple": return DS.windowPurple
        default: return DS.windowIndigo
        }
    }

    private func badgeBackground(_ w: UsageWindow) -> Color {
        switch badgeColorKey(w) {
        case "emerald": return DS.windowEmeraldBg
        case "purple": return DS.windowPurpleBg
        default: return DS.windowIndigoBg
        }
    }

    private func trackFillColor(pct: Double) -> Color {
        if pct >= 90 { return DS.usageFillRed }
        if pct >= 75 { return DS.usageFillAmber }
        return DS.usageFillGreen
    }

    private func statsChipLine(_ st: UsageStats, estimated: Double? = nil) -> some View {
        VStack(alignment: .leading, spacing: 3) {
            HStack(spacing: 4) {
                statChip("\(UsageFormatting.compactTokens(st.requests)) req")
                statChip(UsageFormatting.compactTokens(st.tokens))
                statChip("A \(UsageFormatting.money(st.cost))")
                statChip("U \(UsageFormatting.money(st.user_cost))")
            }
            if let est = estimated {
                statChip("预计总费用 \(UsageFormatting.money(est))")
            }
        }
    }

    private func statChip(_ text: String) -> some View {
        Text(text)
            .font(DS.fontUsageStat)
            .monospacedDigit()
            .foregroundStyle(DS.usageStatInk)
            .lineLimit(1)
            .padding(.horizontal, 5)
            .padding(.vertical, 2)
            .background(DS.usageStatBg)
            .clipShape(RoundedRectangle(cornerRadius: DS.badgeRadius))
    }

    private func moneyChip(_ text: String) -> some View {
        Text(text)
            .font(DS.fontResetTimeSemibold)
            .monospacedDigit()
            .foregroundStyle(DS.windowEmerald)
            .lineLimit(1)
            .padding(.horizontal, 6)
            .padding(.vertical, 2)
            .background(DS.windowEmeraldBg)
            .clipShape(RoundedRectangle(cornerRadius: DS.badgeRadius))
    }

    /// The reset is sent with the version of the snapshot, so that has to know about the credit too.
    private var canUseResetCredit: Bool {
        [summary, account.usage].allSatisfy { ($0?.reset_credits?.available ?? 0) > 0 }
    }

    private var actionBar: some View {
        HStack(spacing: 12) {
            if actions.contains("query_usage") {
                inlineActionButton(title: "查询", icon: "arrow.clockwise", color: DS.usageActionBlue, key: "usage") {
                    await queryUsage()
                }
            }
            if actions.contains("query_reset_credits") {
                let countText = summary?.reset_credits?.available.map { "次数 \($0)" } ?? "次数"
                inlineActionButton(title: countText, icon: "arrow.clockwise", color: DS.usageActionBlue, key: "credits") {
                    await runUsageOperation(action: "usage", busyKey: "credits", payload: Self.usagePayload("query_reset_credits"))
                }
            }
            if actions.contains("reset_quota") {
                if confirmReset {
                    HStack(spacing: 6) {
                        Button("确认用卡") {
                            confirmReset = false
                            Task { await runUsageOperation(action: "reset_quota", payload: Self.usagePayload("reset_quota", confirmed: true)) }
                        }
                        .font(DS.fontResetTimeSemibold)
                        .foregroundStyle(DS.usageActionOrange)
                        .buttonStyle(.linearPlain)

                        Button("取消") {
                            confirmReset = false
                        }
                        .font(DS.fontResetTime)
                        .foregroundStyle(DS.muted)
                        .buttonStyle(.linearPlain)
                    }
                } else {
                    inlineActionButton(title: "重置", icon: "arrow.counterclockwise", color: DS.usageActionOrange, key: "reset_quota", extraDisabled: !canUseResetCredit) {
                        confirmReset = true
                    }
                }
            }
            if actions.contains("probe_quota") {
                if confirmProbe {
                    HStack(spacing: 6) {
                        Button("确认探测") {
                            confirmProbe = false
                            Task { await runUsageOperation(action: "usage", busyKey: "probe", payload: Self.usagePayload("probe_quota", confirmed: true)) }
                        }
                        .font(DS.fontResetTimeSemibold)
                        .foregroundStyle(DS.usageActionCyan)
                        .buttonStyle(.linearPlain)

                        Button("取消") {
                            confirmProbe = false
                        }
                        .font(DS.fontResetTime)
                        .foregroundStyle(DS.muted)
                        .buttonStyle(.linearPlain)
                    }
                } else {
                    inlineActionButton(title: "探测", icon: "arrow.clockwise", color: DS.usageActionCyan, key: "probe") {
                        confirmProbe = true
                    }
                }
            }
        }
        .padding(.vertical, 3)
    }

    private func inlineActionButton(
        title: String,
        icon: String,
        color: Color,
        key: String,
        extraDisabled: Bool = false,
        action: @escaping @MainActor () async -> Void
    ) -> some View {
        let isBusy = actionBusy == key
        return Button {
            Task { await action() }
        } label: {
            HStack(spacing: 3) {
                if isBusy {
                    ProgressView()
                        .controlSize(.mini)
                        .scaleEffect(0.75)
                        .frame(width: 10, height: 10)
                } else {
                    Image(systemName: icon)
                        .font(DS.iconFont(9, weight: .semibold))
                }
                Text(isBusy && key == "usage" ? "查询中…" : title)
                    .font(DS.fontResetTime)
                    .monospacedDigit()
            }
            .foregroundStyle(color)
        }
        .buttonStyle(.linearPlain)
        .disabled(!store.state.online || !actionBusy.isEmpty || extraDisabled)
        .opacity(!store.state.online || extraDisabled || (!actionBusy.isEmpty && !isBusy) ? 0.45 : 1.0)
    }

    private func autoResetCreditBlock(_ state: AutoResetCreditStateRecord) -> some View {
        VStack(alignment: .leading, spacing: 3) {
            Button {
                creditExpanded.toggle()
            } label: {
                HStack(spacing: 4) {
                    StatusDot(state.error.isEmpty ? .good : .warning, size: 5)
                    Text(Self.autoResetCreditSummary(state))
                        .font(DS.fontResetTimeMedium)
                        .foregroundStyle(DS.muted)
                    Image(systemName: creditExpanded ? "chevron.down" : "chevron.right")
                        .font(DS.iconFont(8, weight: .semibold))
                        .foregroundStyle(DS.muted)
                }
            }
            .buttonStyle(.linearPlain)

            if creditExpanded {
                VStack(alignment: .leading, spacing: 2) {
                    ForEach(Array(Self.autoResetCreditDetails(state).enumerated()), id: \.offset) { _, line in
                        Text(line.text)
                            .font(DS.fontUsageStat)
                            .monospacedDigit()
                            .foregroundStyle(line.isError ? DS.bad : DS.muted)
                    }
                }
                .padding(.leading, 9)
            }
        }
    }

    // MARK: Actions

    /// Server contract for `usage` / `reset_quota`: `{action, confirmed}` only.
    static func usagePayload(_ action: String, confirmed: Bool = false) -> [String: JSONValue] {
        ["action": .string(action), "confirmed": .bool(confirmed)]
    }

    /// Runs a usage action, by default the query, and shows the usage in its receipt without waiting for a snapshot.
    @MainActor
    static func runManualQueryUsage(
        account: Account,
        action: String = "usage",
        payload: [String: JSONValue] = usagePayload("query_usage"),
        store: AppStore,
        nativeUsage: NativeUsageReader
    ) async throws {
        let capturedKey = store.connectionKey
        let capturedEpoch = store.operations.epoch
        func isCurrent() -> Bool {
            store.connectionKey == capturedKey && store.operations.epoch == capturedEpoch
        }
        nativeUsage.beginManualQuery(accountId: account.id)
        defer { nativeUsage.endManualQuery(accountId: account.id) }
        let receipt: OperationReceipt?
        do {
            receipt = try await store.operations.accountOperation(
                account: account,
                action: action,
                payload: payload
            )
        } catch {
            // The server updates the Key quota before a native balance failure; show it without replaying the action.
            if account.type == "apikey", store.state.key_quota_fast_read, isCurrent(),
               let reply: AccountKeyQuotaReply = try? await RustBridge.shared.api("GET", "/accounts/\(account.id)/key-quota"),
               isCurrent(),
               let quota = reply.key_quota
            {
                nativeUsage.applyKeyQuota(account: account, accountById: store.accountById, keyQuota: quota)
            }
            throw error
        }
        guard isCurrent() else { return }
        let effectiveAccount = receipt?.account ?? account
        if account.type == "apikey" {
            if store.state.key_quota_fast_read {
                do {
                    let reply: AccountKeyQuotaReply = try await RustBridge.shared.api(
                        "GET",
                        "/accounts/\(account.id)/key-quota"
                    )
                    guard isCurrent() else { return }
                    nativeUsage.applyKeyQuota(
                        account: effectiveAccount,
                        fallbackAccount: account,
                        accountById: store.accountById,
                        receiptUsage: receipt?.account?.usage,
                        keyQuota: reply.key_quota
                    )
                    return
                } catch let bridgeErr as RustBridgeError where bridgeErr.failure.status == 404 || bridgeErr.failure.status == 405 {
                    guard isCurrent() else { return }
                }
            }
            let summary: UsageSummary = try await RustBridge.shared.api("GET", "/accounts/\(account.id)/usage")
            guard isCurrent() else { return }
            nativeUsage.acceptSummary(
                account: effectiveAccount,
                fallbackAccount: account,
                accountById: store.accountById,
                summary: summary
            )
        } else if let returnedUsage = receipt?.account?.usage {
            nativeUsage.acceptSummary(
                account: effectiveAccount,
                fallbackAccount: account,
                accountById: store.accountById,
                summary: returnedUsage
            )
        } else if nativeUsage.resolvedUsage(for: account, accountById: store.accountById)?.native_read == true
            || account.usage?.native_read == true
        {
            nativeUsage.refresh(account: effectiveAccount, accountById: store.accountById)
        }
    }

    private func queryUsage() async {
        await runUsageOperation(action: "usage", payload: Self.usagePayload("query_usage"))
    }

    private func runUsageOperation(action: String, busyKey: String? = nil, payload: [String: JSONValue]) async {
        guard store.state.online, actionBusy.isEmpty else { return }
        actionBusy = busyKey ?? action
        defer { actionBusy = "" }
        do {
            try await Self.runManualQueryUsage(
                account: account,
                action: action,
                payload: payload,
                store: store,
                nativeUsage: nativeUsage
            )
        } catch {
            store.report(error)
        }
    }
}
