import SwiftUI

/// The LM Detector fingerprint bank: its state, its models, and updating it or going back to the
/// bundled data. Matches `desktop/src/FingerprintBankStatus.tsx`.
public struct FingerprintBankStatusView: View {
    public let online: Bool
    public let connectionKey: String
    /// Whether the details are shown from the start or behind the title.
    public var startsOpen: Bool
    public var pollInterval: Duration
    /// Told the bank's state whenever it is read.
    public var onStatus: ((BankStatusReply) -> Void)?

    public init(
        online: Bool,
        connectionKey: String,
        startsOpen: Bool = true,
        pollInterval: Duration = .seconds(1),
        onStatus: ((BankStatusReply) -> Void)? = nil
    ) {
        self.online = online
        self.connectionKey = connectionKey
        self.startsOpen = startsOpen
        self.pollInterval = pollInterval
        self.onStatus = onStatus
    }

    public nonisolated static func sourceText(_ source: String) -> String {
        switch source {
        case "bundled": return "内置"
        case "remote": return "已更新"
        default: return "—"
        }
    }

    public nonisolated static func resultText(updating: Bool, failed: Bool, result: String?) -> String {
        if updating { return "检查中" }
        if failed { return "检查失败" }
        switch result {
        case "updated": return "已更新"
        case "up-to-date": return "已是最新"
        case "failed": return "检查失败"
        default: return "—"
        }
    }

    /// How the bank's data was scored upstream against this build's SDK.
    public nonisolated static func scoringText(_ compat: BankCompat) -> String {
        compat.exact
            ? "与上游一致"
            : "兼容模式 · 上游 SDK \(compat.upstream_sdk ?? "未知")，本版 SDK \(compat.sdk)"
    }

    /// Only a downloaded bank has bundled data to go back to, and not while an update is under way.
    public nonisolated static func canRestore(source: String?, updating: Bool) -> Bool {
        source == "remote" && !updating
    }

    public var body: some View {
        FingerprintBankPanel(online: online, isOpen: startsOpen, pollInterval: pollInterval, onStatus: onStatus)
            .id(connectionKey)
    }
}

private struct FingerprintBankPanel: View {
    let online: Bool
    @State var isOpen: Bool
    let pollInterval: Duration
    let onStatus: ((BankStatusReply) -> Void)?

    private enum Run { case read, update, restore }

    private static let path = "/lm-detector/fingerprint-bank"

    @State private var info: BankStatusReply?
    /// What this panel is doing with the bank, and what of it last failed.
    @State private var run: Run?
    @State private var failure: (run: Run, text: String)?
    @State private var restored = false
    @State private var action: Task<Void, Never>?

    var body: some View {
        let updating = run == .update || info?.status == "syncing"
        VStack(alignment: .leading, spacing: 8) {
            Rectangle().fill(DS.line).frame(height: 1)

            HStack(spacing: 10) {
                Button {
                    isOpen.toggle()
                } label: {
                    HStack(spacing: 5) {
                        Image(systemName: isOpen ? "arrowtriangle.down.fill" : "arrowtriangle.right.fill")
                            .font(DS.iconFont(8))
                            .foregroundStyle(DS.muted)
                        Text("LM Detector 指纹库")
                            .font(DS.fontCompactMedium)
                            .foregroundStyle(DS.ink)
                        if !isOpen, let info {
                            Text(verbatim: summary(info, updating: updating))
                                .font(DS.fontCompact)
                                .monospacedDigit()
                                .foregroundStyle(DS.muted)
                                .lineLimit(1)
                        }
                    }
                    .contentShape(Rectangle())
                }
                .buttonStyle(.linearPlain)
                .accessibilityValue(isOpen ? "已展开" : "已收起")

                Spacer()

                Button("恢复内置") { act(.restore) }
                    .buttonStyle(LinearButtonStyle(variant: .secondary, compact: true))
                    .disabled(!online || run != nil || !FingerprintBankStatusView.canRestore(source: info?.source, updating: updating))
                Button("一键更新") { act(.update) }
                    .buttonStyle(LinearButtonStyle(variant: .secondary, compact: true))
                    .disabled(!online || run != nil || updating)
            }

            if isOpen, let info {
                details(info, updating: updating)
            }

            if let text = failureText(updating: updating) {
                HStack(alignment: .firstTextBaseline, spacing: 6) {
                    Text(verbatim: text)
                        .font(DS.fontCompact)
                        .foregroundStyle(DS.bad)
                        .fixedSize(horizontal: false, vertical: true)
                    if failure?.run == .read {
                        Button("重试") { act(.read) }
                            .font(DS.fontCompactMedium)
                            .foregroundStyle(DS.accent)
                            .buttonStyle(.linearPlain)
                            .disabled(!online || run != nil)
                    }
                }
            } else if run == .read, info == nil {
                Text("正在读取指纹库状态…")
                    .font(DS.fontCompact)
                    .foregroundStyle(DS.muted)
            } else if restored {
                Text("已恢复内置指纹库")
                    .font(DS.fontCompact)
                    .foregroundStyle(DS.muted)
            }
        }
        .task(id: online) {
            // Offline or behind another page nothing follows the bank; what was read stays on
            // screen until the next read replaces it.
            action?.cancel()
            run = nil
            if online { await perform(.read) }
        }
        .onDisappear { action?.cancel() }
    }

    @ViewBuilder
    private func details(_ info: BankStatusReply, updating: Bool) -> some View {
        VStack(alignment: .leading, spacing: 4) {
            detailRow("来源", FingerprintBankStatusView.sourceText(info.source))
            detailRow("版本", ModelTestWording.bankRevision(info.version.revision))
            detailRow("检查时间", info.checked_at.map { BeijingTime.fullTime($0) } ?? "—")
            detailRow("更新结果", resultText(info, updating: updating))
            detailRow("更新时间", info.synced_at.map { BeijingTime.fullTime($0) } ?? "—")
            if let compat = info.version.compat {
                detailRow("评分算法", FingerprintBankStatusView.scoringText(compat))
                if !compat.exact {
                    Text("上游为这份指纹数据评分所用的算法文件或 SDK 版本与本版不同，或版本无从确认；本版仍可读取并评分：检测与报告照常，结果标注“兼容模式”，自动处置暂停；升级服务端后恢复。")
                        .font(DS.fontCompact)
                        .foregroundStyle(DS.muted)
                        .fixedSize(horizontal: false, vertical: true)
                        .padding(.top, 2)
                }
            }
        }
        .padding(10)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(DS.surfaceSubtle)
        .clipShape(RoundedRectangle(cornerRadius: DS.insetRadius))

        if let models = info.models, !models.isEmpty {
            VStack(alignment: .leading, spacing: 6) {
                Text("模型")
                    .font(DS.fontCompactMedium)
                    .foregroundStyle(DS.muted)
                LazyVGrid(columns: [GridItem(.adaptive(minimum: 150), spacing: 12, alignment: .leading)], alignment: .leading, spacing: 4) {
                    ForEach(models, id: \.id) { model in
                        Text(verbatim: model.name)
                            .font(DS.fontCompact)
                            .monospacedDigit()
                            .foregroundStyle(DS.ink)
                            .lineLimit(1)
                            .help(model.id)
                    }
                }
            }
        }
    }

    private func resultText(_ info: BankStatusReply, updating: Bool) -> String {
        FingerprintBankStatusView.resultText(
            updating: updating,
            failed: failure?.run == .update || info.error?.isEmpty == false,
            result: info.result
        )
    }

    /// The version and what became of the last update, for the closed panel.
    private func summary(_ info: BankStatusReply, updating: Bool) -> String {
        let result = resultText(info, updating: updating)
        return [
            ModelTestWording.bankRevision(info.version.revision),
            info.version.compat?.exact == false ? "兼容模式" : "",
            result == "—" ? "" : result,
        ].filter { !$0.isEmpty }.joined(separator: " · ")
    }

    private func detailRow(_ key: String, _ value: String) -> some View {
        HStack(alignment: .firstTextBaseline, spacing: 8) {
            Text(key)
                .font(DS.fontCompact)
                .foregroundStyle(DS.muted)
                .frame(width: 68, alignment: .leading)
            Text(verbatim: value)
                .font(DS.fontCompact)
                .monospacedDigit()
                .foregroundStyle(DS.ink)
                .fixedSize(horizontal: false, vertical: true)
            Spacer(minLength: 0)
        }
    }

    /// Why this panel's last request failed, or else what the last update failed on.
    private func failureText(updating: Bool) -> String? {
        if let failure { return failure.text }
        guard !updating, let error = info?.error, !error.isEmpty else { return nil }
        return error
    }

    private func act(_ next: Run) {
        action = Task { await perform(next) }
    }

    /// Reads, updates or restores the bank, and follows it for as long as an update is under way.
    private func perform(_ next: Run) async {
        run = next
        failure = nil
        restored = false
        // Whoever cancelled this run owns the state by the time it ends.
        defer { if !Task.isCancelled { run = nil } }
        var step = next
        do {
            var current: BankStatusReply = switch next {
            case .read: try await RustBridge.shared.api("GET", Self.path)
            case .update: try await RustBridge.shared.api("POST", "\(Self.path)/sync", body: .object([:]))
            case .restore: try await RustBridge.shared.api("POST", "\(Self.path)/restore", body: .object([:]))
            }
            step = .read
            while true {
                try Task.checkCancellation()
                info = current
                onStatus?(current)
                guard current.status == "syncing" else { break }
                try await Task.sleep(for: pollInterval)
                current = try await RustBridge.shared.api("GET", Self.path)
            }
            restored = next == .restore
        } catch {
            if !Task.isCancelled { failure = (step, error.localizedDescription) }
        }
    }
}
