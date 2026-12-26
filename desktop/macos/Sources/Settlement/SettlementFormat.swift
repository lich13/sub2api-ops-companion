import Foundation

/// Display rules of the settlement center, matching `frontend/src/format.ts` and `ui.tsx` of the settlement web client.
/// Amounts round half away from zero on the exact decimal, where the web client rounds a binary float.
public enum SettlementFormat {
    public static let placeholder = "—"

    // MARK: - Money

    private static let groupedLocale = Locale(identifier: "en_US")
    private static let posixLocale = Locale(identifier: "en_US_POSIX")

    private static func parse(_ raw: String?) -> Decimal? {
        guard let raw = raw?.trimmingCharacters(in: .whitespacesAndNewlines), !raw.isEmpty,
              let value = Decimal(string: raw, locale: posixLocale), !value.isNaN
        else { return nil }
        return value
    }

    private static func rounded(_ value: Decimal, digits: Int) -> Decimal {
        var input = value
        var output = Decimal()
        NSDecimalRound(&output, &input, digits, .plain)
        return output
    }

    private static func grouped(_ value: Decimal, fraction: ClosedRange<Int>) -> String {
        rounded(value, digits: fraction.upperBound).formatted(
            Decimal.FormatStyle.number
                .locale(groupedLocale)
                .grouping(.automatic)
                .precision(.fractionLength(fraction))
        )
    }

    /// CNY from integer fen: `¥1,234.56`, `-¥0.05`.
    public static func money(_ fen: Int?) -> String {
        guard let fen else { return placeholder }
        let magnitude = fen.magnitude
        let yuan = (magnitude / 100).formatted(
            IntegerFormatStyle<UInt>.number.locale(groupedLocale).grouping(.automatic)
        )
        let cents = magnitude % 100
        return "\(fen < 0 ? "-" : "")¥\(yuan).\(cents < 10 ? "0" : "")\(cents)"
    }

    /// Plain yuan for an amount text field: `1234.50`.
    public static func costInput(_ fen: Int) -> String {
        let magnitude = fen.magnitude
        let cents = magnitude % 100
        return "\(fen < 0 ? "-" : "")\(magnitude / 100).\(cents < 10 ? "0" : "")\(cents)"
    }

    /// A share whose amount is not decided yet is never shown as `¥0.00`.
    public static func shareMoney(_ share: SettlementShare) -> String {
        share.isPending ? "待定" : money(share.amount_fen)
    }

    public static func sharePercent(_ share: SettlementShare) -> String {
        guard !share.isPending, let value = parse(share.share) else { return "待定" }
        let percent = rounded(value * 100, digits: 2).formatted(
            Decimal.FormatStyle.number.locale(posixLocale).grouping(.never).precision(.fractionLength(2))
        )
        return "\(percent)%"
    }

    /// Local consumption in USD, two decimals: `$1,234.50`.
    public static func consumption(_ raw: String?) -> String {
        guard let value = parse(raw) else { return placeholder }
        return "$" + grouped(value, fraction: 2...2)
    }

    /// Upstream quota amounts are USD-denominated and often tiny, so they keep up to four decimals.
    public static func usd(_ raw: String?) -> String {
        guard let value = parse(raw) else { return placeholder }
        return "$" + grouped(value, fraction: 2...4)
    }

    public static func ratio(_ raw: String?) -> String {
        guard let value = parse(raw) else { return placeholder }
        return rounded(value, digits: 4).formatted(
            Decimal.FormatStyle.number.locale(posixLocale).grouping(.never).precision(.fractionLength(0...4))
        ) + "×"
    }

    /// A billed CNY amount carried as a decimal string of yuan.
    public static func billedMoney(_ raw: String?) -> String {
        guard let value = parse(raw) else { return placeholder }
        if value > 0, value < Decimal(string: "0.005")! { return "不足 ¥0.01" }
        return "¥" + grouped(value, fraction: 2...2)
    }

    // MARK: - Input validation

    /// Yuan with up to two decimals, as the server accepts for `cost`.
    public static func isAmount(_ raw: String) -> Bool {
        raw.wholeMatch(of: /(0|[1-9][0-9]{0,9})(\.[0-9]{1,2})?/) != nil
    }

    public static func isPercent(_ raw: String) -> Bool {
        raw.wholeMatch(of: /(0|[1-9][0-9]{0,2})(\.[0-9]{1,2})?/) != nil
    }

    /// A manual billing rate with up to six decimals.
    public static func isRate(_ raw: String) -> Bool {
        raw.wholeMatch(of: /(?:0|[1-9][0-9]*)(?:\.[0-9]{1,6})?/) != nil
    }

    // MARK: - Time

    public enum TimePrecision: Sendable {
        case second
        case minute
    }

    /// Beijing time with the year, `YYYY-MM-DD HH:mm[:ss]`. Settlement periods span years, so the
    /// year stays visible here unlike the rest of the app. An absent value is an open period.
    public static func time(_ raw: String?, precision: TimePrecision = .second, empty: String = "进行中") -> String {
        guard let raw, !raw.isEmpty else { return empty }
        guard let date = BeijingTime.parseISO(raw) else { return "时间未知" }
        return BeijingTime.formatBeijingDateTime(date, includeSeconds: precision == .second)
    }

    /// `开始 — 结束`, or `开始 起` while the period is open. A wrapped line breaks between the two times only.
    public static func period(_ start: String?, _ end: String?) -> String {
        func unbroken(_ raw: String?) -> String { time(raw).replacingOccurrences(of: " ", with: "\u{A0}") }
        guard let end else { return "\(unbroken(start))\u{A0}起" }
        return "\(unbroken(start))\u{A0}— \(unbroken(end))"
    }

    /// Seeds a time text field with Beijing local time.
    public static func inputTime(_ raw: String?) -> String {
        guard let date = BeijingTime.parseISO(raw) else { return "" }
        return BeijingTime.formatBeijingDateTime(date)
    }

    /// Reads a Beijing local `YYYY-MM-DD HH:mm[:ss]` field into the UTC instant the server expects.
    public static func isoFromInput(_ raw: String) throws -> String {
        guard let date = BeijingTime.parseBeijingLocal(raw) else {
            throw RustBridgeError("请填写有效的时间")
        }
        return BeijingTime.isoUTCString(from: date)
    }

    // MARK: - Status

    /// Shared by orders (`pending`, `submitted`, `paid`, `void`) and cycles (`open`, `settled`).
    public static func statusLabel(_ status: String) -> String {
        switch status {
        case "pending": return "待付款"
        case "submitted": return "待管理员处理"
        case "paid": return "已结清"
        case "void": return "已作废"
        case "open": return "进行中"
        case "settled": return "已结算"
        default: return status
        }
    }

    /// SF Symbol shown next to `statusLabel`; a status is never color alone.
    public static func statusSymbol(_ status: String) -> String {
        switch status {
        case "submitted": return "arrow.up.right"
        case "paid", "settled": return "checkmark.circle"
        case "void": return "xmark"
        default: return "clock"
        }
    }

    public static func deletionLabel(_ status: String) -> String {
        switch status {
        case "queued": return "等待删除"
        case "running": return "删除中"
        case "verify": return "等待核验"
        case "failed": return "删除未完成"
        default: return status
        }
    }

    // MARK: - Upstream

    public static func upstreamKindLabel(_ kind: String?) -> String {
        switch kind {
        case "new_api": return "上游实扣"
        case "sub2api_rate": return "倍率估算"
        default: return kind ?? placeholder
        }
    }

    public static func upstreamAuthLabel(_ auth: String?) -> String {
        switch auth {
        case "access_token": return "访问令牌"
        case "api_key": return "API Key"
        default: return auth ?? placeholder
        }
    }

    public static func upstreamDiscoveryLabel(_ discovery: String) -> String {
        switch discovery {
        case "ok": return "已识别"
        case "pending": return "尚无数据"
        case "error": return "识别失败"
        case "unsupported": return "不支持"
        case "disabled": return "已停用"
        default: return discovery
        }
    }

    public static func upstreamStatusLabel(_ status: String) -> String {
        switch status {
        case "ok": return "已全部匹配"
        case "partial": return "部分按平均倍率估算"
        case "backfilling": return "正在回补上游记录"
        case "stale": return "上游记录未覆盖到截止时间"
        case "no_match": return "上游无覆盖"
        case "zero_upstream": return "上游扣费合计为 0"
        case "blocked": return "上游记录不可用"
        default: return status
        }
    }

    /// Set for the statuses where the server refuses to settle until upstream records are fetched again.
    public static func upstreamBlockingMessage(_ upstream: SettlementUpstreamSummary?) -> String? {
        switch upstream?.status {
        case "backfilling": return "正在回补上游记录，完成前不能出单，请稍后重新抓取并核算"
        case "stale": return "上游记录尚未覆盖到截止时间，请重新抓取并核算"
        case "blocked": return "上游记录无法用于分摊，暂不能出单"
        default: return nil
        }
    }
}
