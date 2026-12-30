import OSLog
import SwiftUI

/// The switch as set in the dialog, on top of the setting it was read with.
struct KeepaliveDraft: Equatable {
    var enabled = false
    private var saved = false
    /// Sent with a save, so a setting changed elsewhere in the meantime is reported as a conflict.
    private(set) var version: String?

    init() {}

    init(_ reply: AccountKeepalive) {
        enabled = reply.enabled
        saved = reply.enabled
        version = reply.version
    }

    var isDirty: Bool { enabled != saved }

    /// Follows the server unless the switch holds a change it does not have yet.
    mutating func follow(_ reply: AccountKeepalive) {
        if !isDirty || reply.enabled == enabled { self = Self(reply) }
    }
}

/// Matches `desktop/src/KeepaliveDialog.tsx` (`status` labels, `restore_count/5`, 2s live polling, `重新读取`).
public struct KeepaliveSheet: View {
    private static let logger = Logger(subsystem: DS.logSubsystem, category: "keepalive")
    public let account: Account
    @Bindable public var store: AppStore
    public let onClose: () -> Void

    private static let statusLabels: [String: String] = [
        "disabled": "未启用",
        "waiting": "等待检测",
        "paused": "已暂停",
        "running": "恢复中",
        "needs_confirmation": "待核对",
    ]

    @State private var state: AccountKeepalive?
    @State private var draft = KeepaliveDraft()
    @State private var loading: Bool = false
    /// Counts the reads that show as loading; a reply from before the last one is dropped.
    @State private var loadSeq: UInt64 = 0
    @State private var saving: Bool = false
    @State private var error: String = ""
    @State private var confirmDiscard: Bool = false

    public init(account: Account, store: AppStore, onClose: @escaping () -> Void) {
        self.account = account
        self.store = store
        self.onClose = onClose
    }

    private func requestDismiss() {
        switch LinearModalDismissPolicy.resolve(
            busy: saving,
            confirmDiscard: confirmDiscard,
            isDirty: draft.isDirty
        ) {
        case .ignore:
            return
        case .cancelConfirmOverlay:
            confirmDiscard = false
        case .showConfirmOverlay:
            confirmDiscard = true
        case .close:
            onClose()
        }
    }

    public var body: some View {
        ZStack {
            LinearModalCard(
                title: "账号保活",
                subtitle: "\(account.name) #\(account.id)",
                width: 480,
                closeDisabled: saving,
                onClose: requestDismiss
            ) {
            if !store.state.online {
                Text("连接离线，恢复连接后可查看和修改。")
                    .font(DS.fontCompact)
                    .foregroundStyle(DS.muted)
            }

            HStack {
                Text("启用账号保活")
                    .font(DS.fontBodyMedium)
                    .foregroundStyle(DS.ink)
                Spacer()
                LinearSwitch(
                    isOn: draft.enabled,
                    disabled: !store.state.online || loading || saving || state == nil,
                    label: "启用账号保活"
                ) {
                    draft.enabled.toggle()
                }
            }
            .padding(12)
            .linearSurface(.flat, radius: DS.cornerRadius, background: DS.surfaceSubtle)

            if let state {
                VStack(alignment: .leading, spacing: 7) {
                    fact("状态", value: Self.statusLabels[state.status] ?? state.status)
                    fact("最近恢复", value: state.last_restore_at.flatMap { $0.isEmpty ? nil : BeijingTime.fullTime($0) } ?? "暂无记录")
                    fact("近一小时", value: "\(state.restore_count)/5 次已确认恢复")
                    let reason = !state.reason.isEmpty ? state.reason : state.paused_reason
                    if !reason.isEmpty {
                        fact("原因", value: reason)
                    }
                    if let next = state.next_allowed_at, !next.isEmpty {
                        fact("等待至", value: BeijingTime.fullTime(next))
                    }
                }
                .padding(12)
                .linearSurface(.flat, radius: DS.cornerRadius, background: DS.surfaceSubtle)
                .help("最小间隔 60 秒，每小时最多 5 次；达上限后自动暂停。")
            } else if loading {
                HStack(spacing: 8) {
                    ProgressView().controlSize(.small)
                    Text("正在读取保活设置…")
                        .font(DS.fontCompact)
                        .foregroundStyle(DS.muted)
                }
            }

            if !error.isEmpty {
                Text(error)
                    .font(DS.fontCompact)
                    .foregroundStyle(DS.bad)
            }
        } footer: {
            Button("重新读取") {
                Task { await load(replaceDraft: true) }
            }
            .buttonStyle(LinearButtonStyle(variant: .secondary))
            .disabled(!store.state.online || loading || saving)

            Spacer()

            Button("关闭", action: requestDismiss)
                .buttonStyle(LinearButtonStyle(variant: .secondary))
                .disabled(saving)

            Button(saving ? "保存中…" : "保存") {
                Task { await save() }
            }
            .buttonStyle(LinearButtonStyle(variant: .primary))
            .disabled(!store.state.online || loading || saving || state == nil)
            }

            if confirmDiscard {
                LinearDiscardConfirmOverlay(
                    onKeep: { confirmDiscard = false },
                    onDiscard: onClose
                )
            }
        }
        .sub2opsDialogFocus(
            canBackdropDismiss: !saving && !draft.isDirty && !confirmDiscard,
            onBackdrop: requestDismiss,
            onEscape: requestDismiss
        )
        .task(id: "\(store.connectionKey):\(account.id):\(store.state.online)") {
            guard store.state.online else { return }
            await load()
            var hadPollError = false
            while !Task.isCancelled && store.state.online {
                let isActive = state?.status == "running"
                try? await Task.sleep(for: .seconds(isActive ? 2 : 10))
                guard !Task.isCancelled, store.state.online, !saving, !loading else { continue }
                let seq = loadSeq
                do {
                    let polled: AccountKeepalive = try await RustBridge.shared.api("GET", "/accounts/\(account.id)/keepalive")
                    guard !Task.isCancelled, loadSeq == seq, !saving else { continue }
                    state = polled
                    draft.follow(polled)
                    if hadPollError {
                        hadPollError = false
                        error = ""
                    }
                } catch {
                    if !Task.isCancelled && loadSeq == seq && !saving && (error as? RustBridgeError)?.ignored != true {
                        hadPollError = true
                        Self.logger.warning("Keepalive poll failed: \(error.localizedDescription, privacy: .public)")
                        self.error = error.localizedDescription
                    }
                }
            }
        }
    }

    private func fact(_ key: String, value: String) -> some View {
        HStack(alignment: .firstTextBaseline) {
            Text(key)
                .font(DS.fontCompact)
                .foregroundStyle(DS.muted)
                .frame(width: 76, alignment: .leading)
            Text(value)
                .font(DS.fontCompactMedium)
                .monospacedDigit()
                .foregroundStyle(DS.ink)
            Spacer()
        }
    }

    /// Reads the setting. `replaceDraft` also gives up an unsaved change; a failed read changes nothing.
    private func load(replaceDraft: Bool = false) async {
        guard store.state.online, !saving else { return }
        loadSeq &+= 1
        let seq = loadSeq
        loading = true
        defer { if loadSeq == seq { loading = false } }
        do {
            let loaded: AccountKeepalive = try await RustBridge.shared.api("GET", "/accounts/\(account.id)/keepalive")
            guard !Task.isCancelled, loadSeq == seq else { return }
            state = loaded
            if replaceDraft { draft = KeepaliveDraft(loaded) } else { draft.follow(loaded) }
            error = ""
        } catch {
            guard !Task.isCancelled, loadSeq == seq else { return }
            self.error = error.localizedDescription
        }
    }

    private func save() async {
        guard state != nil, let version = draft.version, store.state.online, !saving else { return }
        saving = true
        error = ""
        defer { saving = false }
        do {
            let updated: AccountKeepalive = try await RustBridge.shared.api(
                "PUT",
                "/accounts/\(account.id)/keepalive",
                body: .object([
                    "enabled": .bool(draft.enabled),
                    "expected_version": .string(version),
                ])
            )
            state = updated
            draft = KeepaliveDraft(updated)
            store.refresh()
            store.showToast("\(account.name)：已\(updated.enabled ? "开启" : "关闭")账号保活")
            onClose()
        } catch {
            self.error = error.localizedDescription
            store.report(error)
        }
    }
}
