import SwiftUI

/// Matches `UsageCell.tsx` & `.usage-cell` in `style.css` (`32px` badge, `32×6px` track, `32px` right-aligned percent, `9px` stat chips).
public struct UsageCellView: View {
    public let account: Account
    @Bindable public var store: AppStore
    public var nativeUsage: NativeUsageReader
    public let onOpenKeyQuotaSettings: (Account) -> Void

    @State private var confirmReset: Bool = false
    @State private var confirmProbe: Bool = false
    @State private var actionBusy: String = ""
    @State private var creditExpanded: Bool = false

    public init(
        account: Account,
        store: AppStore,
        nativeUsage: NativeUsageReader,
        onOpenKeyQuotaSettings: @escaping (Account) -> Void
    ) {
        self.account = account
        self.store = store
        self.nativeUsage = nativeUsage
        self.onOpenKeyQuotaSettings = onOpenKeyQuotaSettings
    }

    private var summary: UsageSummary? {
        nativeUsage.resolvedUsage(for: account, accountById: store.accountById)
    }

    private var windows: [UsageWindow] {
        summary?.windows ?? account.usage_windows ?? []
    }

    private var actions: [String] {
        summary?.actions ?? []
    }

    public var body: some View {
        VStack(alignment: .leading, spacing: 4) {
            if let balances = summary?.balances, !balances.isEmpty {
                HStack(spacing: 6) {
                    ForEach(balances, id: \.currency) { bal in
                        Text("\(bal.currency) \(String(format: "%.2f", bal.balance))")
                            .font(DS.fontResetTimeSemibold)
                            .monospacedDigit()
                            .foregroundStyle(DS.windowEmerald)
                            .padding(.horizontal, 6)
                            .padding(.vertical, 2)
                            .background(DS.windowEmeraldBg)
                            .clipShape(RoundedRectangle(cornerRadius: DS.badgeRadius))
                    }
                }
            }

            if let keyQuota = summary?.key_quota {
                KeyQuotaView(quota: keyQuota) {
                    onOpenKeyQuotaSettings(account)
                }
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
                windowBlock(w)
            }

            if let msg = summary?.message, !msg.isEmpty {
                Text(msg)
                    .font(DS.fontResetTime)
                    .foregroundStyle(DS.muted)
                    .lineLimit(2)
            }

            if windows.isEmpty && summary?.key_quota == nil && (summary?.balances ?? []).isEmpty
                && summary?.today == nil && summary?.branch != "apikey" && (summary?.message ?? "").isEmpty
            {
                Text(nativeUsage.isLoading(accountId: account.id) ? "正在读取额度…" : "未知")
                    .font(DS.fontResetTime)
                    .foregroundStyle(DS.muted)
            }

            if let nativeErr = nativeUsage.error(for: account, accountById: store.accountById), !nativeErr.isEmpty {
                Text(nativeErr)
                    .font(DS.fontResetTime)
                    .foregroundStyle(DS.bad)
                    .lineLimit(2)
            }

            if !actions.isEmpty {
                actionBar
            }

            if let expList = summary?.reset_credits?.expires_at, !expList.isEmpty {
                HStack(spacing: 4) {
                    ForEach(expList.prefix(2), id: \.self) { exp in
                        statChip("到期 \(BeijingTime.fullTime(exp))")
                    }
                }
            }

            if let monitor = account.recovery_monitor {
                HStack(spacing: 4) {
                    StatusDot(monitor.status == "failed" ? .bad : .warning, size: 5)
                    Text(monitor.label)
                        .font(DS.fontResetTime)
                        .foregroundStyle(DS.muted)
                    if let next = monitor.next_retry_at ?? monitor.next_at, !next.isEmpty {
                        Text(BeijingTime.fullTime(next))
                            .font(DS.fontResetTime)
                            .monospacedDigit()
                            .foregroundStyle(DS.muted)
                    }
                }
            }

            if let autoCredit = account.auto_reset_credit {
                autoResetCreditBlock(autoCredit)
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    private func windowBlock(_ w: UsageWindow) -> some View {
        let isDimmed = w.status == "stale" || w.status == "error"
        return VStack(alignment: .leading, spacing: 2) {
            if let st = w.stats, st.requests > 0 || st.tokens > 0 {
                statsChipLine(st, estimated: w.estimated_total_cost)
            }

            HStack(spacing: 4) {
                Text(w.label)
                    .font(DS.fontResetTimeMedium)
                    .lineLimit(1)
                    .foregroundStyle(badgeForeground(w))
                    .frame(width: 32, alignment: .center)
                    .padding(.vertical, 2)
                    .background(badgeBackground(w))
                    .clipShape(RoundedRectangle(cornerRadius: DS.badgeRadius))

                ZStack(alignment: .leading) {
                    Capsule()
                        .fill(DS.usageTrackBg)
                        .frame(width: 32, height: 6)
                    if let pct = w.used_percent {
                        let clamped = max(0, min(100, pct))
                        let fillW: CGFloat = clamped > 0 ? max(3, 32 * CGFloat(clamped / 100.0)) : 0
                        Capsule()
                            .fill(trackFillColor(pct: clamped))
                            .frame(width: fillW, height: 6)
                    }
                }
                .opacity(isDimmed ? 0.45 : 1.0)

                if let pct = w.used_percent {
                    Text(pct > 999 ? ">999%" : "\(Int(pct.rounded()))%")
                        .font(DS.fontResetTimeMedium)
                        .monospacedDigit()
                        .foregroundStyle(pct >= 90 ? DS.usageFillRed : (pct >= 75 ? DS.warn : DS.usagePercentInk))
                        .frame(width: 32, alignment: .trailing)
                } else {
                    Text("—")
                        .font(DS.fontResetTime)
                        .foregroundStyle(DS.muted)
                        .frame(width: 32, alignment: .trailing)
                }

                if let reset = w.reset_at, !reset.isEmpty {
                    Text(BeijingTime.fullTime(reset))
                        .font(DS.fontResetTime)
                        .monospacedDigit()
                        .foregroundStyle(DS.usageTimeInk)
                        .lineLimit(1)
                }

                if w.status == "stale" {
                    Text("历史")
                        .font(DS.fontResetTime)
                        .foregroundStyle(DS.warn)
                } else if w.status == "error" {
                    Text("异常")
                        .font(DS.fontResetTime)
                        .foregroundStyle(DS.warn)
                } else if w.status == "unknown" {
                    Text("未知")
                        .font(DS.fontResetTime)
                        .foregroundStyle(DS.warn)
                } else if w.estimated == true {
                    Text("估算")
                        .font(DS.fontResetTime)
                        .foregroundStyle(DS.muted)
                }
            }
            .help("采集 \(BeijingTime.fullTime(w.observed_at)) · 重置 \(BeijingTime.fullTime(w.reset_at))")
        }
    }

    private func badgeForeground(_ w: UsageWindow) -> Color {
        switch w.color {
        case "emerald": return DS.windowEmerald
        case "purple": return DS.windowPurple
        default: return DS.windowIndigo
        }
    }

    private func badgeBackground(_ w: UsageWindow) -> Color {
        switch w.color {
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
                    inlineActionButton(title: "重置", icon: "arrow.counterclockwise", color: DS.usageActionOrange, key: "reset_quota", extraDisabled: (summary?.reset_credits?.available ?? 0) <= 0) {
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
            if account.type == "apikey" && summary?.key_quota != nil {
                LinearIconButton(
                    systemName: "key",
                    label: "配置余额查询访问令牌",
                    size: 11,
                    boxSize: 24
                ) {
                    onOpenKeyQuotaSettings(account)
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
                    Text(state.label)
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
                    if let source = state.evidence_source, !source.isEmpty {
                        Text("依据：\(source == "upstream_error" ? "上游 7d 429 日志" : "账号限流状态")")
                            .font(DS.fontUsageStat)
                            .foregroundStyle(DS.muted)
                    }
                    if !state.error.isEmpty {
                        Text(state.error)
                            .font(DS.fontUsageStat)
                            .foregroundStyle(DS.bad)
                    }
                    if let next = state.next_at, !next.isEmpty {
                        Text("下次检查：\(BeijingTime.fullTime(next))")
                            .font(DS.fontUsageStat)
                            .monospacedDigit()
                            .foregroundStyle(DS.muted)
                    }
                }
                .padding(.leading, 9)
            }
        }
    }

    /// Server contract for `usage` / `reset_quota`: `{action, confirmed}` only.
    static func usagePayload(_ action: String, confirmed: Bool = false) -> [String: JSONValue] {
        ["action": .string(action), "confirmed": .bool(confirmed)]
    }

    @MainActor
    public static func runManualQueryUsage(
        account: Account,
        store: AppStore,
        nativeUsage: NativeUsageReader
    ) async throws {
        let capturedKey = store.connectionKey
        let capturedEpoch = store.operations.epoch
        let receipt = try await store.operations.accountOperation(
            account: account,
            action: "usage",
            payload: usagePayload("query_usage")
        )
        guard store.connectionKey == capturedKey, store.operations.epoch == capturedEpoch else { return }
        let effectiveAccount = receipt?.account ?? account
        if account.type == "apikey" {
            if store.state.key_quota_fast_read {
                do {
                    let reply: AccountKeyQuotaReply = try await RustBridge.shared.api(
                        "GET",
                        "/accounts/\(account.id)/key-quota"
                    )
                    guard store.connectionKey == capturedKey, store.operations.epoch == capturedEpoch else { return }
                    nativeUsage.applyKeyQuota(
                        account: effectiveAccount,
                        fallbackAccount: account,
                        accountById: store.accountById,
                        keyQuota: reply.key_quota
                    )
                } catch let bridgeErr as RustBridgeError where bridgeErr.failure.status == 404 || bridgeErr.failure.status == 405 {
                    guard store.connectionKey == capturedKey, store.operations.epoch == capturedEpoch else { return }
                    nativeUsage.refresh(account: effectiveAccount, accountById: store.accountById)
                }
            } else {
                nativeUsage.refresh(account: effectiveAccount, accountById: store.accountById)
            }
        } else if let returnedUsage = receipt?.account?.usage, returnedUsage.native_read == true {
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
        guard store.state.online, actionBusy.isEmpty else { return }
        actionBusy = "usage"
        defer { actionBusy = "" }
        do {
            try await Self.runManualQueryUsage(account: account, store: store, nativeUsage: nativeUsage)
        } catch {
            store.report(error)
        }
    }

    private func runUsageOperation(action: String, busyKey: String? = nil, payload: [String: JSONValue] = [:]) async {
        guard store.state.online, actionBusy.isEmpty else { return }
        actionBusy = busyKey ?? action
        defer { actionBusy = "" }
        do {
            _ = try await store.operations.accountOperation(account: account, action: action, payload: payload)
        } catch {
            store.report(error)
        }
    }
}
