import SwiftUI

public struct AccountStatusView: View {
    public let account: Account
    public let onOpenError: (Int) -> Void

    public init(account: Account, onOpenError: @escaping (Int) -> Void) {
        self.account = account
        self.onOpenError = onOpenError
    }

    public nonisolated static func rateLimitBlocker(_ account: Account) -> AccountBlockerRecord? {
        account.blockers.first(where: { $0.code == "rate_limit_reset_at" })
    }

    /// Every blocker is listed, matching `AccountStatus.tsx`.
    public nonisolated static func statusLabel(_ account: Account) -> String {
        if account.available { return "可调度" }
        let joined = account.blockers.map(\.label).joined(separator: " / ")
        return joined.isEmpty ? "暂不可调度" : joined
    }

    /// The HTTP 429 entry only appears while the limit is still active and nothing succeeded after that error.
    public nonisolated static func showsRecentRateError(_ account: Account) -> Bool {
        rateLimitBlocker(account) != nil
            && !account.available
            && !account.isSuccessAfterError
            && account.last_error_status == 429
    }

    public nonisolated static func rateLimitReason(_ account: Account) -> String {
        var parts = [statusLabel(account)]
        if showsRecentRateError(account) {
            parts.append("最近上游错误：HTTP 429 · \(BeijingTime.fullTime(account.last_error_at))")
            if !account.errorMessageText.isEmpty {
                parts.append(account.errorMessageText)
            }
        }
        return parts.joined(separator: "；")
    }

    public nonisolated static func rateLimitRemaining(until: String?, now: Date) -> String {
        UsageFormatting.countdownString(until: until, now: now) ?? "时间未知"
    }

    public var body: some View {
        let label = Self.statusLabel(account)
        VStack(alignment: .leading, spacing: 5) {
            if account.available {
                HStack(spacing: 6) {
                    StatusDot(.good, size: 6)
                    Text(label)
                        .font(DS.fontCompactMedium)
                        .foregroundStyle(DS.good)
                }
            } else if let rateBlocker = Self.rateLimitBlocker(account) {
                let reason = Self.rateLimitReason(account)
                HStack(spacing: 5) {
                    Text(label)
                        .font(DS.fontBadge)
                        .foregroundStyle(DS.warn)
                        .padding(.horizontal, 6)
                        .padding(.vertical, 2)
                        .background(DS.warnBg)
                        .clipShape(RoundedRectangle(cornerRadius: DS.badgeRadius))
                    Image(systemName: "questionmark.circle")
                        .font(DS.iconFont(11))
                        .foregroundStyle(DS.muted)
                        .help(reason)
                        .accessibilityLabel("状态说明：\(reason)")
                }

                if Self.showsRecentRateError(account) {
                    Button {
                        if let errId = account.last_error_id {
                            onOpenError(errId)
                        }
                    } label: {
                        HStack(spacing: 3) {
                            Image(systemName: "exclamationmark.triangle")
                                .font(DS.iconFont(10, weight: .semibold))
                            Text("429")
                                .font(DS.fontBadge)
                                .monospacedDigit()
                        }
                        .foregroundStyle(DS.warn)
                        .padding(.horizontal, 6)
                        .padding(.vertical, 2)
                        .background(DS.warnBg)
                        .clipShape(RoundedRectangle(cornerRadius: DS.badgeRadius))
                    }
                    .buttonStyle(.linearPlain)
                    .disabled(account.last_error_id == nil)
                    .help(reason)
                    .accessibilityLabel(account.last_error_id != nil ? "查看最近上游错误 HTTP 429" : "最近上游错误 HTTP 429")
                }

                LiveCountdownText(until: rateBlocker.until)
            } else {
                let muted = account.blockers.first?.code == "disabled"
                HStack(spacing: 6) {
                    StatusDot(muted ? .muted : .warning, size: 6)
                    Text(label)
                        .font(DS.fontCompactMedium)
                        .foregroundStyle(muted ? DS.muted : DS.ink)
                }
                if let until = account.blockers.first?.until, !until.isEmpty,
                   UsageFormatting.countdownString(until: until) != nil
                {
                    LiveCountdownText(until: until)
                }
            }
        }
    }
}

private struct LiveCountdownText: View {
    let until: String?

    var body: some View {
        TimelineView(.periodic(from: .now, by: 1.0)) { context in
            Text(AccountStatusView.rateLimitRemaining(until: until, now: context.date))
                .font(DS.fontResetTime)
                .monospacedDigit()
                .foregroundStyle(DS.muted)
                .help("预计解除时间：\(BeijingTime.fullTime(until))（北京时间）")
        }
    }
}
