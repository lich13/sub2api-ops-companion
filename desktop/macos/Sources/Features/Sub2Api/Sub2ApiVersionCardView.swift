import SwiftUI

/// Matches `Sub2ApiVersion` in `desktop/src/Sub2ApiVersion.tsx`.
public struct Sub2ApiVersionCardView: View {
    public let active: Bool
    public let online: Bool
    public var connectionKey: String
    public var knownVersion: String
    public var embedded: Bool
    public var onRuntimeChanged: (() -> Void)?

    @State private var version: String = ""
    @State private var info: UpdatesReply? = nil
    @State private var busy: Bool = false
    @State private var needRestart: Bool = false
    @State private var waitingRestart: Bool = false
    @State private var targetVersion: String = ""
    @State private var messageText: String = ""
    @State private var errorText: String = ""
    @State private var boundConnectionKey: String = ""
    @State private var generation: UInt64 = 0

    public init(
        active: Bool,
        online: Bool,
        connectionKey: String = "",
        knownVersion: String = "",
        embedded: Bool = false,
        onRuntimeChanged: (() -> Void)? = nil
    ) {
        self.active = active
        self.online = online
        self.connectionKey = connectionKey
        self.knownVersion = knownVersion
        self.embedded = embedded
        self.onRuntimeChanged = onRuntimeChanged
    }

    private func normalize(_ v: String) -> String {
        v.hasPrefix("v") ? String(v.dropFirst()) : v
    }

    nonisolated static func runtimeChanged(previous: String, current: String) -> Bool {
        func normalize(_ v: String) -> String { v.hasPrefix("v") ? String(v.dropFirst()) : v }
        return !previous.isEmpty && normalize(current) != normalize(previous)
    }

    /// Once the running version is confirmed current, the update offer and button go away.
    nonisolated static func infoAfterVersionConfirmed(
        _ info: UpdatesReply?,
        currentVersion: String,
        latestVersion: String? = nil
    ) -> UpdatesReply? {
        guard let info else { return nil }
        return UpdatesReply(
            current_version: currentVersion,
            latest_version: latestVersion ?? info.latest_version,
            has_update: false,
            build_type: info.build_type,
            cached: info.cached,
            warning: info.warning,
            release_info: info.release_info
        )
    }

    private var displayVersion: String {
        version.isEmpty ? (knownVersion.isEmpty ? "—" : knownVersion) : version
    }

    public var body: some View {
        let content = VStack(alignment: .leading, spacing: 6) {
            HStack(spacing: 10) {
                Text("运行 \(displayVersion)")
                    .font(DS.fontCompactSemibold)
                    .monospacedDigit()
                    .foregroundStyle(DS.ink)

                Button("检查更新") {
                    Task { await checkUpdates() }
                }
                .buttonStyle(LinearButtonStyle(variant: .secondary, compact: true))
                .disabled(busy || waitingRestart || !online)

                Button("查看发布") {
                    Task {
                        let releaseUrl = info?.release_info?.html_url ?? "https://github.com/Wei-Shaw/sub2api/releases"
                        do {
                            try await RustBridge.shared.commandVoid(
                                "open_sub2api_release",
                                args: .object(["url": .string(releaseUrl)])
                            )
                        } catch {
                            errorText = error.localizedDescription
                        }
                    }
                }
                .buttonStyle(LinearButtonStyle(variant: .secondary, compact: true))

                if let info {
                    Text(info.has_update ? "可更新至 \(info.latest_version)" : "已经是最新版本")
                        .font(DS.fontResetTimeSemibold)
                        .foregroundStyle(info.has_update ? DS.accent : DS.good)
                        .padding(.horizontal, 6)
                        .padding(.vertical, 2)
                        .background(info.has_update ? DS.accentBg : DS.goodBg)
                        .clipShape(RoundedRectangle(cornerRadius: DS.badgeRadius))
                }

                Spacer()

                if let info, info.has_update && !needRestart {
                    Button(busy ? "正在更新…" : "更新 Sub2API") {
                        Task { await performAction("update") }
                    }
                    .buttonStyle(LinearButtonStyle(variant: .primary, compact: true))
                    .disabled(busy || waitingRestart || !online || info.build_type != "release")
                }

                if needRestart {
                    Button("重启生效") {
                        Task { await performAction("restart") }
                    }
                    .buttonStyle(LinearButtonStyle(variant: .primary, compact: true))
                    .disabled(busy || waitingRestart || !online)
                }
            }

            if info?.build_type == "source" {
                Text("源码构建版本不支持在线更新")
                    .font(DS.fontResetTime)
                    .foregroundStyle(DS.muted)
            }
            if let warn = info?.warning, !warn.isEmpty {
                Text(warn).font(DS.fontResetTime).foregroundStyle(DS.warn)
            }
            if !messageText.isEmpty {
                Text(messageText).font(DS.fontResetTime).foregroundStyle(DS.good)
            }
            if !errorText.isEmpty {
                Text(errorText).font(DS.fontResetTime).foregroundStyle(DS.bad)
            }
        }

        SwiftUI.Group {
            if embedded {
                content
            } else {
                content
                    .padding(12)
                    .linearSurface(.flat, radius: DS.cardRadius, background: DS.surface)
            }
        }
        .onAppear {
            if boundConnectionKey.isEmpty {
                boundConnectionKey = connectionKey
            }
            if !knownVersion.isEmpty && version.isEmpty {
                version = knownVersion
            }
        }
        .onChange(of: connectionKey) { _, next in
            guard boundConnectionKey != next else { return }
            boundConnectionKey = next
            generation &+= 1
            busy = false
            version = knownVersion
            info = nil
            needRestart = false
            waitingRestart = false
            targetVersion = ""
            messageText = ""
            errorText = ""
        }
        .onChange(of: knownVersion) { _, next in
            if !next.isEmpty { version = next }
        }
        .onDisappear {
            generation &+= 1
            waitingRestart = false
            busy = false
        }
        .task(id: "\(connectionKey):\(waitingRestart):\(active)") {
            guard waitingRestart, active else {
                if !active { waitingRestart = false }
                return
            }
            await pollRestartVersion()
        }
    }

    private func checkUpdates() async {
        guard online, !busy else { return }
        let capturedGen = generation
        busy = true
        errorText = ""
        messageText = ""
        defer {
            if generation == capturedGen { busy = false }
        }
        do {
            let res: UpdatesReply = try await RustBridge.shared.api("GET", "/sub2api-system/check-updates?force=true")
            guard generation == capturedGen else { return }
            let prev = version
            info = res
            version = res.current_version
            if !targetVersion.isEmpty && normalize(res.current_version) == normalize(targetVersion) {
                targetVersion = ""
                needRestart = false
                waitingRestart = false
            }
            if Self.runtimeChanged(previous: prev, current: res.current_version) {
                onRuntimeChanged?()
            }
        } catch {
            if generation == capturedGen {
                errorText = error.localizedDescription
            }
        }
    }

    private func performAction(_ action: String) async {
        guard online, !busy else { return }
        let capturedGen = generation
        busy = true
        errorText = ""
        messageText = ""
        defer {
            if generation == capturedGen { busy = false }
        }
        do {
            let res: SystemUpdateReply = try await RustBridge.shared.api("POST", "/sub2api-system/\(action)")
            guard generation == capturedGen else { return }
            if action == "restart" {
                waitingRestart = true
                messageText = "正在等待重启生效"
            } else if res.need_restart == true {
                targetVersion = info?.latest_version ?? ""
                needRestart = true
                messageText = "更新已下载，重启后生效"
            } else if res.already_up_to_date == true, let cur = res.current_version {
                let changed = Self.runtimeChanged(previous: version, current: cur)
                version = cur
                needRestart = false
                messageText = "已经是最新版本"
                info = Self.infoAfterVersionConfirmed(info, currentVersion: cur, latestVersion: res.latest_version)
                if changed {
                    onRuntimeChanged?()
                }
            }
        } catch {
            if generation == capturedGen {
                errorText = error.localizedDescription
                if action == "restart" { waitingRestart = true }
            }
        }
    }

    nonisolated public static func sanitizePollError(_ raw: String) -> String {
        var text = raw
            .replacingOccurrences(of: #"(?i)bearer\s+[A-Za-z0-9._\-+/=]+"#, with: "Bearer [REDACTED]", options: .regularExpression)
            .replacingOccurrences(of: #"sk-[A-Za-z0-9_\-]{8,}"#, with: "sk-[REDACTED]", options: .regularExpression)
            .replacingOccurrences(of: #"(https?://)[^/\s:@]+:[^/\s@]+@"#, with: "$1[REDACTED]@", options: .regularExpression)
            .replacingOccurrences(of: #"(?i)([?&](?:token|key|secret|password|auth)=)[^&\s]+"#, with: "$1[REDACTED]", options: .regularExpression)
            .replacingOccurrences(of: #"\s+"#, with: " ", options: .regularExpression)
            .trimmingCharacters(in: .whitespacesAndNewlines)
        if text.count > 160 {
            text = String(text.prefix(160)) + "…"
        }
        return text
    }

    @MainActor
    public static func pollUntilTargetVersion(
        targetVersion: String,
        initialDelayMs: Int = 1500,
        retryDelayMs: Int = 3000,
        attempts: Int = 20,
        canContinue: @MainActor () -> Bool,
        onObservedVersion: @MainActor (String) -> Void
    ) async -> (confirmed: Bool, lastError: String) {
        func normalize(_ v: String) -> String {
            v.hasPrefix("v") ? String(v.dropFirst()) : v
        }
        if initialDelayMs > 0 {
            try? await Task.sleep(for: .milliseconds(initialDelayMs))
        }
        var lastError = ""
        for idx in 0..<max(1, attempts) {
            guard !Task.isCancelled, canContinue() else { return (false, lastError) }
            do {
                let cur: SystemVersionReply = try await RustBridge.shared.api("GET", "/sub2api-system/version")
                guard !Task.isCancelled, canContinue() else { return (false, lastError) }
                lastError = ""
                onObservedVersion(cur.version)
                if !targetVersion.isEmpty && normalize(cur.version) == normalize(targetVersion) {
                    return (true, "")
                }
            } catch is CancellationError {
                return (false, lastError)
            } catch {
                lastError = sanitizePollError(error.localizedDescription)
            }
            if idx + 1 < attempts && retryDelayMs > 0 {
                try? await Task.sleep(for: .milliseconds(retryDelayMs))
            }
        }
        return (false, lastError)
    }

    private func pollRestartVersion() async {
        let capturedGen = generation
        let target = targetVersion
        let outcome = await Self.pollUntilTargetVersion(
            targetVersion: target,
            canContinue: { generation == capturedGen && waitingRestart && active },
            onObservedVersion: { cur in
                if generation == capturedGen {
                    version = cur
                }
            }
        )
        guard !Task.isCancelled, generation == capturedGen else { return }
        if outcome.confirmed {
            waitingRestart = false
            needRestart = false
            errorText = ""
            messageText = "更新已生效"
            info = Self.infoAfterVersionConfirmed(info, currentVersion: version.isEmpty ? target : version)
            targetVersion = ""
            onRuntimeChanged?()
        } else if waitingRestart && active {
            waitingRestart = false
            if outcome.lastError.isEmpty {
                errorText = ""
                messageText = "尚未确认运行版本，请手动刷新"
            } else {
                messageText = ""
                errorText = "尚未确认运行版本：\(outcome.lastError)"
            }
        }
    }
}
