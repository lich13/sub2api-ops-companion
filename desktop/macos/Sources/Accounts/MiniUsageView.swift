import SwiftUI

/// Matches `MiniUsage` in `desktop/src/AccountControls.tsx` and `.compact .mini-usage` in `style.css`.
public struct MiniUsageView: View {
    public let windows: [UsageWindow]
    @Environment(\.currentMinute) private var currentMinute

    public init(windows: [UsageWindow]) {
        self.windows = windows.filter { ["5h", "7d", "30d", "24h"].contains($0.label) }
    }

    public var body: some View {
        if !windows.isEmpty {
            let now = currentMinute ?? Date()
            HStack(spacing: 8) {
                ForEach(windows, id: \.key) { w in
                    let percent = w.hasReset(now: now) ? nil : w.used_percent
                    HStack(spacing: 4) {
                        Text(w.label)
                            .font(DS.fontResetTimeMedium)
                            .foregroundStyle(DS.muted)

                        ZStack(alignment: .leading) {
                            Capsule()
                                .fill(DS.usageTrackBg)
                                .frame(width: 24, height: 4)
                            if let pct = percent {
                                let clamped = max(0, min(100, pct))
                                let fillW: CGFloat = clamped > 0 ? max(3, 24 * CGFloat(clamped / 100.0)) : 0
                                Capsule()
                                    .fill(barFill(pct: clamped))
                                    .frame(width: fillW, height: 4)
                            }
                        }

                        Text(Self.label(w, now: now))
                            .font(DS.fontResetTime)
                            .monospacedDigit()
                            .foregroundStyle(DS.muted)
                    }
                    .help(UsageCellView.windowTooltip(w, now: now))
                }
            }
            .lineLimit(1)
        }
    }

    /// `*` marks a stale reading and `!` a failed one; the tooltip says more.
    nonisolated static func label(_ w: UsageWindow, now: Date) -> String {
        let reset = w.hasReset(now: now)
        let mark = switch w.status {
        case "error": "!"
        case "stale" where !reset: "*"
        default: ""
        }
        if reset { return "已重置\(mark)" }
        guard let percent = w.used_percent else { return "未知\(mark)" }
        return "\(Int(percent.rounded()))%\(mark)"
    }

    private func barFill(pct: Double) -> Color {
        if pct >= 90 { return DS.usageFillRed }
        if pct >= 75 { return DS.usageFillAmber }
        return DS.usageFillGreen
    }
}
