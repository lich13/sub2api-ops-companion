import SwiftUI

/// Matches `KeyQuotaView` in `desktop/src/KeyQuota.tsx`.
public struct KeyQuotaView: View {
    public let quota: KeyQuota?
    public let busy: Bool
    public let autoBusy: Bool
    public let online: Bool
    public let onRefresh: () -> Void
    public let onOpenSettings: () -> Void

    @State private var statisticsExpanded: Bool = false
    @State private var retryClock: Int = 0

    public init(
        quota: KeyQuota?,
        busy: Bool = false,
        autoBusy: Bool = false,
        online: Bool = true,
        onRefresh: @escaping () -> Void = {},
        onOpenSettings: @escaping () -> Void
    ) {
        self.quota = quota
        self.busy = busy
        self.autoBusy = autoBusy
        self.online = online
        self.onRefresh = onRefresh
        self.onOpenSettings = onOpenSettings
    }

    // MARK: Formatting (KeyQuota.tsx)

    private static let numberFormatter: NumberFormatter = {
        let formatter = NumberFormatter()
        formatter.locale = Locale(identifier: "en_US")
        formatter.numberStyle = .decimal
        formatter.usesGroupingSeparator = true
        formatter.minimumFractionDigits = 0
        formatter.maximumFractionDigits = 3
        return formatter
    }()

    static func number(_ value: Double) -> String {
        numberFormatter.string(from: NSNumber(value: value)) ?? String(value)
    }

    /// Missing values stay "—" instead of turning into zero.
    static func compact(_ value: Double?) -> String {
        guard let value else { return "—" }
        if value >= 1e9 { return "\(number(value / 1e9))B" }
        if value >= 1e6 { return "\(number(value / 1e6))M" }
        if value >= 1e3 { return "\(number(value / 1e3))K" }
        return number(value)
    }

    static func time(_ unixSeconds: Double) -> String {
        BeijingTime.format(Date(timeIntervalSince1970: unixSeconds))
    }

    static func amount(_ plan: QuotaPlan) -> String {
        if plan.unlimited { return "无限制" }
        guard let remaining = plan.remaining else { return "未返回剩余额度" }
        return "\(number(remaining)) \(plan.unit)"
    }

    static func isKeyOnly(_ quota: KeyQuota?) -> Bool {
        quota?.source == "newapi" && quota?.plans.first?.name == "Key 额度"
    }

    static func headline(_ quota: KeyQuota?, busy: Bool) -> String {
        if let first = quota?.plans.first {
            if isKeyOnly(quota) {
                return first.unlimited ? "Key 配额无限制" : "Key 剩余 \(amount(first))"
            }
            return "\(first.unlimited ? "" : "剩余 ")\(amount(first))"
        }
        if let status = quota?.key_status, !status.isEmpty {
            return status
        }
        switch quota?.state {
        case "unsupported": return "不可查询"
        case "error": return "查询失败"
        default:
            if busy { return "查询中…" }
            return quota?.state == "ok" ? "余额未知" : "未查询"
        }
    }

    static func sourceLabel(_ source: String?) -> String? {
        guard let source, !source.isEmpty else { return nil }
        return source == "sub2api" ? "Sub2API" : "New API"
    }

    static func errorLine(_ quota: KeyQuota?) -> String? {
        guard let error = quota?.error, !error.isEmpty else { return nil }
        guard let retry = quota?.retry_at, retry != 0 else { return error }
        return "\(error) · \(time(retry)) 后重试"
    }

    static func subscriptionStatus(_ subscription: QuotaSubscriptionRecord) -> String? {
        if let status = subscription.status, !status.isEmpty {
            guard status != "active" else { return nil }
            switch status {
            case "expired": return "已到期"
            case "disabled": return "已禁用"
            case "canceled", "cancelled": return "已取消"
            default: return status
            }
        }
        return subscription.active == false ? "未生效" : nil
    }

    static func samePlan(_ a: QuotaPlan, _ b: QuotaPlan) -> Bool {
        a.name == b.name
            && a.unit == b.unit
            && a.remaining == b.remaining
            && a.used == b.used
            && a.total == b.total
            && a.unlimited == b.unlimited
            && a.reset_at == b.reset_at
    }

    /// Top-level plans, without the ones a single Sub2API subscription already lists.
    static func displayedPlans(_ quota: KeyQuota?) -> [QuotaPlan] {
        guard let quota else { return [] }
        let subscriptions = quota.subscriptions
        let repeated = quota.source == "sub2api"
            && subscriptions.count == 1
            && !subscriptions[0].plans.isEmpty
            && quota.plans.first?.name == (subscriptions[0].name ?? "订阅")
        guard repeated else { return quota.plans }
        return quota.plans.enumerated().compactMap { index, plan in
            index != 0 && !subscriptions[0].plans.contains { samePlan($0, plan) } ? plan : nil
        }
    }

    static func sharedUnit(_ plans: [QuotaPlan]) -> String? {
        guard let unit = plans.first?.unit, plans.allSatisfy({ $0.unit == unit }) else { return nil }
        return unit
    }

    static func planValue(_ value: Double?, plan: QuotaPlan, sharedUnit: String?) -> String {
        guard let value else { return "—" }
        return sharedUnit?.isEmpty == false ? number(value) : "\(number(value)) \(plan.unit)"
    }

    static func planRemaining(_ plan: QuotaPlan, sharedUnit: String?) -> String {
        plan.unlimited ? "无限制" : planValue(plan.remaining, plan: plan, sharedUnit: sharedUnit)
    }

    static func planUsage(_ plan: QuotaPlan, sharedUnit: String?) -> String {
        let used = planValue(plan.used, plan: plan, sharedUnit: sharedUnit)
        return "\(used) / \(plan.unlimited ? "∞" : planValue(plan.total, plan: plan, sharedUnit: sharedUnit))"
    }

    static func expiry(_ quota: KeyQuota?) -> String? {
        if let unix = quota?.expires_at_unix, unix != 0 {
            return time(unix)
        }
        if let raw = quota?.expires_at, !raw.isEmpty {
            return BeijingTime.fullTime(raw)
        }
        return nil
    }

    /// When the key's quota was read, if that is older than the rest of the reading.
    static func keyReadTime(_ quota: KeyQuota?) -> String? {
        guard let key = quota?.key_success_at, let success = quota?.success_at, key < success else { return nil }
        return time(key)
    }

    static func refreshBlocked(_ quota: KeyQuota?, now: Date = Date()) -> Bool {
        guard let retry = quota?.retry_at else { return false }
        return retry > now.timeIntervalSince1970
    }

    // MARK: View

    public var body: some View {
        let _ = retryClock
        let loading = busy || autoBusy
        let refreshDisabled = !online || busy || Self.refreshBlocked(quota)
        let subscriptions = quota?.subscriptions ?? []
        VStack(alignment: .leading, spacing: 4) {
            HStack(alignment: .center, spacing: 4) {
                Text(Self.headline(quota, busy: loading))
                    .font(DS.fontCompactSemibold)
                    .monospacedDigit()
                    .foregroundStyle(DS.ink)
                    .lineLimit(2)
                    .fixedSize(horizontal: false, vertical: true)
                Spacer(minLength: 4)
                if let source = Self.sourceLabel(quota?.source) {
                    Text(source)
                        .font(DS.fontUsageStatMedium)
                        .foregroundStyle(DS.usageStatInk)
                        .lineLimit(1)
                        .fixedSize()
                        .padding(.horizontal, 5)
                        .padding(.vertical, 2)
                        .background(DS.usageStatBg)
                        .clipShape(RoundedRectangle(cornerRadius: DS.badgeRadius))
                }
                Button(action: onRefresh) {
                    SwiftUI.Group {
                        if loading {
                            ProgressView()
                                .controlSize(.mini)
                                .scaleEffect(0.7)
                        } else {
                            Image(systemName: "arrow.clockwise")
                                .font(DS.iconFont(11, weight: .medium))
                                .foregroundStyle(DS.muted)
                        }
                    }
                    .frame(width: 22, height: 22)
                    .contentShape(Rectangle())
                }
                .buttonStyle(.linearPlain)
                .disabled(refreshDisabled)
                .linearDisabledOpacity(refreshDisabled ? 0.45 : 1.0)
                .help("刷新余额")
                .accessibilityLabel("刷新余额")
                LinearIconButton(
                    systemName: "gearshape",
                    label: "余额查询设置",
                    size: 11,
                    boxSize: 22,
                    disabled: !online || busy,
                    action: onOpenSettings
                )
                .help("余额查询设置")
            }

            if let success = quota?.success_at {
                Text("更新 \(Self.time(success))")
                    .font(DS.fontResetTime)
                    .monospacedDigit()
                    .foregroundStyle(DS.usageTimeInk)
            }
            if let keyRead = Self.keyReadTime(quota) {
                Text("Key 配额更新 \(keyRead)")
                    .font(DS.fontResetTime)
                    .monospacedDigit()
                    .foregroundStyle(DS.muted)
            }
            if Self.isKeyOnly(quota) {
                mutedLine("账户余额未开放")
            }
            if let status = quota?.key_status, !status.isEmpty, quota?.plans.isEmpty == false {
                mutedLine(status)
            }
            if let line = Self.errorLine(quota) {
                Text(line)
                    .font(DS.fontResetTime)
                    .foregroundStyle(DS.bad)
                    .lineLimit(3)
                    .fixedSize(horizontal: false, vertical: true)
            }

            ForEach(Array(subscriptions.enumerated()), id: \.offset) { _, subscription in
                VStack(alignment: .leading, spacing: 3) {
                    FlowLayout(horizontalSpacing: 6, verticalSpacing: 2) {
                        Text(subscription.name?.isEmpty == false ? subscription.name! : "未识别套餐")
                            .font(DS.fontResetTimeSemibold)
                            .foregroundStyle(DS.ink)
                        if let status = Self.subscriptionStatus(subscription) {
                            Text(status)
                                .font(DS.fontResetTime)
                                .foregroundStyle(DS.warn)
                        }
                        if let expires = subscription.expires_at, !expires.isEmpty {
                            Text("到期 \(BeijingTime.fullTime(expires))")
                                .font(DS.fontResetTime)
                                .monospacedDigit()
                                .foregroundStyle(DS.muted)
                        }
                    }
                    plansTable(subscription.plans)
                }
            }

            plansTable(Self.displayedPlans(quota))

            if let expiry = Self.expiry(quota) {
                Text("Key 到期 \(expiry)")
                    .font(DS.fontResetTime)
                    .monospacedDigit()
                    .foregroundStyle(DS.muted)
            }

            if let quota, quota.today != nil || quota.total_usage != nil {
                statistics(quota)
            }
        }
        .task(id: quota?.retry_at) {
            guard let retry = quota?.retry_at else { return }
            let remaining = retry - Date().timeIntervalSince1970
            guard remaining > 0 else { return }
            try? await Task.sleep(for: .seconds(min(remaining, 86_400)))
            guard !Task.isCancelled else { return }
            retryClock &+= 1
        }
    }

    private func mutedLine(_ text: String) -> some View {
        Text(text)
            .font(DS.fontResetTime)
            .foregroundStyle(DS.muted)
            .lineLimit(2)
    }

    @ViewBuilder
    private func plansTable(_ plans: [QuotaPlan]) -> some View {
        if !plans.isEmpty {
            let unit = Self.sharedUnit(plans)
            Grid(alignment: .leading, horizontalSpacing: 8, verticalSpacing: 3) {
                GridRow {
                    Text(unit.map { "额度 \($0)" } ?? "额度")
                    Text("剩余")
                    Text("已用 / 上限")
                }
                .font(DS.fontUsageStatMedium)
                .foregroundStyle(DS.muted)
                ForEach(Array(plans.enumerated()), id: \.offset) { _, plan in
                    GridRow(alignment: .firstTextBaseline) {
                        VStack(alignment: .leading, spacing: 1) {
                            Text(plan.name)
                                .font(DS.fontResetTimeMedium)
                                .foregroundStyle(DS.ink)
                                .lineLimit(2)
                            if let reset = plan.reset_at, !reset.isEmpty {
                                Text("重置 \(BeijingTime.fullTime(reset))")
                                    .font(DS.fontUsageStat)
                                    .monospacedDigit()
                                    .foregroundStyle(DS.muted)
                            }
                        }
                        Text(Self.planRemaining(plan, sharedUnit: unit))
                            .font(DS.fontResetTimeSemibold)
                            .monospacedDigit()
                            .foregroundStyle(DS.ink)
                        Text(Self.planUsage(plan, sharedUnit: unit))
                            .font(DS.fontResetTime)
                            .monospacedDigit()
                            .foregroundStyle(DS.muted)
                    }
                }
            }
        }
    }

    private func statistics(_ quota: KeyQuota) -> some View {
        VStack(alignment: .leading, spacing: 3) {
            Button {
                statisticsExpanded.toggle()
            } label: {
                HStack(spacing: 4) {
                    Text("上游用量统计")
                        .font(DS.fontResetTimeMedium)
                        .foregroundStyle(DS.muted)
                    Image(systemName: statisticsExpanded ? "chevron.down" : "chevron.right")
                        .font(DS.iconFont(8, weight: .semibold))
                        .foregroundStyle(DS.muted)
                }
                .contentShape(Rectangle())
            }
            .buttonStyle(.linearPlain)

            if statisticsExpanded {
                Grid(alignment: .leading, horizontalSpacing: 8, verticalSpacing: 3) {
                    GridRow {
                        Text("时间")
                        Text("请求")
                        Text("Token")
                        Text("费用")
                    }
                    .font(DS.fontUsageStatMedium)
                    .foregroundStyle(DS.muted)
                    let rows: [(String, KeyQuotaUsage)] = [("今日", quota.today), ("累计", quota.total_usage)]
                        .compactMap { label, usage in usage.map { (label, $0) } }
                    ForEach(rows.indices, id: \.self) { index in
                        let (label, usage) = rows[index]
                        GridRow {
                            Text(label)
                                .foregroundStyle(DS.muted)
                            Text(Self.compact(usage.requests))
                                .help(usage.requests.map(Self.number) ?? "")
                            Text(Self.compact(usage.tokens))
                                .help(usage.tokens.map(Self.number) ?? "")
                            Text(usage.cost.map(Self.number) ?? "—")
                        }
                        .font(DS.fontResetTime)
                        .monospacedDigit()
                        .foregroundStyle(DS.ink)
                    }
                }
            }
        }
    }
}
