import Foundation
import SwiftUI

/// Matches `SettingsPage(page: "settings")` in `desktop/src/main.tsx`.
public struct SettingsPageView: View {
    @Bindable public var store: AppStore

    /// The server's values with local edits applied; empty until the section has been read.
    @State private var barkDraft: [String: JSONValue]
    @State private var barkDeviceKey: String
    @State private var barkChanges: [String: JSONValue] = [:]
    @State private var barkBusy: Bool = false
    @State private var barkTesting: Bool = false
    @State private var checkingUpdates: Bool = false
    @State private var disconnecting: Bool = false
    @State private var barkConflict: Bool = false
    @State private var seededBarkRev: String

    public init(store: AppStore) {
        self.store = store
        let loaded = store.config?["bark"]?.objectValue ?? [:]
        self._barkDraft = State(initialValue: loaded)
        self._barkDeviceKey = State(initialValue: loaded["device_key"]?.stringValue ?? "")
        self._seededBarkRev = State(initialValue: loaded["revision"]?.stringValue ?? "")
    }

    private var serverBark: [String: JSONValue] {
        store.config?["bark"]?.objectValue ?? [:]
    }

    private var serverBarkRevision: String {
        serverBark["revision"]?.stringValue ?? ""
    }

    private var clientVersionString: String {
        (Bundle.main.infoDictionary?["CFBundleShortVersionString"] as? String) ?? "未知"
    }

    public var body: some View {
        VStack(alignment: .leading, spacing: 16) {
            HStack(alignment: .firstTextBaseline, spacing: 12) {
                Text("设置")
                    .font(DS.fontPageTitle)
                    .foregroundStyle(DS.ink)

                Spacer()

                ObservedHeaderLabel(clock: store.observedClock)
            }

            VStack(alignment: .leading, spacing: 16) {
                ConnectionStatusCardView(connectionKey: store.connectionKey)

                instanceManagementCard

                clientPreferencesCard

                barkConfigCard

                connectionManagementCard
            }
            .frame(maxWidth: 820)
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .task(id: "\(store.connectionKey):\(store.state.online)") {
            if store.state.online && store.config == nil {
                await store.reloadConfig()
            }
            syncBarkFromServer(force: false)
        }
        .onChange(of: serverBarkRevision) { _, _ in
            syncBarkFromServer(force: false)
        }
    }

    private var instanceManagementCard: some View {
        CardSection(padding: 20) {
            VStack(alignment: .leading, spacing: 14) {
                HStack {
                    Text("Sub2API 实例管理")
                        .font(DS.fontSectionTitle)
                        .foregroundStyle(DS.ink)
                    Spacer()
                    Button {
                        store.connectionModal = ConnectionModalTarget(baseUrl: "", name: "", requireKey: true)
                    } label: {
                        HStack(spacing: 4) {
                            Image(systemName: "plus")
                                .font(DS.iconFont(11, weight: .semibold))
                            Text("新增实例")
                        }
                    }
                    .buttonStyle(LinearButtonStyle(variant: .secondary, compact: true))
                }

                Rectangle().fill(DS.line).frame(height: 1)

                let connections = store.savedConnections
                if connections.isEmpty {
                    Text("尚未保存任何 Sub2API 实例。")
                        .font(DS.fontCompact)
                        .foregroundStyle(DS.muted)
                } else {
                    VStack(spacing: 8) {
                        ForEach(connections, id: \.base_url) { item in
                            let isCurrent = store.state.connected && item.base_url == store.activeUrl
                            let isSwitching = store.switchingUrl == item.base_url

                            HStack(spacing: 10) {
                                StatusDot(isCurrent ? (store.state.online ? .good : .warning) : .muted)
                                VStack(alignment: .leading, spacing: 3) {
                                    HStack(spacing: 8) {
                                        Text(item.name)
                                            .font(DS.fontBodySemibold)
                                            .foregroundStyle(DS.ink)
                                        Text(isCurrent ? "当前连接" : "已保存")
                                            .font(DS.fontResetTimeSemibold)
                                            .foregroundStyle(isCurrent ? DS.accent : DS.muted)
                                            .padding(.horizontal, 8)
                                            .padding(.vertical, 2)
                                            .background(isCurrent ? DS.accentBg : DS.surfaceSubtle)
                                            .clipShape(Capsule())
                                    }
                                    Text(verbatim: item.base_url)
                                        .font(DS.fontPriorityMeta).monospacedDigit()
                                        .foregroundStyle(DS.muted)
                                        .lineLimit(1)
                                }
                                Spacer()
                                HStack(spacing: 6) {
                                    if !isCurrent {
                                        Button(isSwitching ? "切换中…" : "切换连接") {
                                            Task { await store.switchConnection(item) }
                                        }
                                        .buttonStyle(LinearButtonStyle(variant: .secondary, compact: true))
                                        .disabled(store.switchingUrl != nil)
                                    }

                                    Button("更新 Key / 重命名") {
                                        store.connectionModal = ConnectionModalTarget(
                                            baseUrl: item.base_url,
                                            name: item.name,
                                            requireKey: false
                                        )
                                    }
                                    .buttonStyle(LinearButtonStyle(variant: .secondary, compact: true))

                                    Button {
                                        requestRemoveInstance(item)
                                    } label: {
                                        HStack(spacing: 4) {
                                            Image(systemName: "trash")
                                                .font(DS.iconFont(11))
                                            Text("删除实例")
                                        }
                                    }
                                    .buttonStyle(LinearButtonStyle(variant: .danger, compact: true))
                                    .disabled(isCurrent || store.switchingUrl != nil)
                                    .help(isCurrent ? "当前实例正在使用中，请先切换到其他实例或断开连接后再删除" : "删除此实例并清除对应的本机 Key")
                                }
                            }
                            .padding(.horizontal, 14)
                            .padding(.vertical, 12)
                            .background(DS.surface)
                            .overlay(
                                RoundedRectangle(cornerRadius: DS.panelRadius)
                                    .strokeBorder(isCurrent ? DS.accent.opacity(0.45) : DS.line, lineWidth: 1)
                            )
                            .clipShape(RoundedRectangle(cornerRadius: DS.panelRadius))
                        }
                    }
                }
            }
        }
    }

    private var clientPreferencesCard: some View {
        CardSection(padding: 20) {
            VStack(alignment: .leading, spacing: 0) {
                Text("客户端")
                    .font(DS.fontSectionTitle)
                    .foregroundStyle(DS.ink)
                    .padding(.bottom, 12)

                Rectangle().fill(DS.line).frame(height: 1)

                LinearSettingRow("开机启动") {
                    LinearSwitch(
                        isOn: store.state.preferences.launch_at_login,
                        label: "开机启动"
                    ) {
                        Task {
                            await store.updatePreferences(launchAtLogin: !store.state.preferences.launch_at_login)
                        }
                    }
                }

                LinearSettingRow("当前版本", showDivider: false) {
                    Button {
                        Task { await checkUpdates() }
                    } label: {
                        HStack(spacing: 5) {
                            Text("\(clientVersionString) · \(checkingUpdates ? "检查中…" : "检查更新")")
                                .monospacedDigit()
                            if checkingUpdates {
                                ProgressView().controlSize(.mini)
                            } else {
                                Image(systemName: "arrow.up.right.square")
                                    .font(DS.iconFont(11))
                            }
                        }
                    }
                    .buttonStyle(LinearButtonStyle(variant: .secondary, compact: true))
                    .disabled(checkingUpdates)
                }
            }
        }
    }

    private var barkConfigCard: some View {
        CardSection(padding: 20) {
            VStack(alignment: .leading, spacing: 0) {
                HStack {
                    Text("Bark 事件推送")
                        .font(DS.fontSectionTitle)
                        .foregroundStyle(DS.ink)
                    Spacer()
                    Button {
                        Task { await saveBark() }
                    } label: {
                        HStack(spacing: 4) {
                            Image(systemName: "checkmark")
                                .font(DS.iconFont(11, weight: .semibold))
                            Text("保存")
                        }
                    }
                    .buttonStyle(LinearButtonStyle(variant: .primary, compact: true))
                    .disabled(!store.state.online || barkBusy || barkChanges.isEmpty || barkConflict || serverBarkRevision.isEmpty)
                }
                .padding(.bottom, 12)

                Rectangle().fill(DS.line).frame(height: 1)

                if barkDraft.isEmpty {
                    ConfigUnavailableRow(store: store)
                } else {
                    barkForm
                }

                if barkConflict {
                    HStack {
                        Text("云端配置已变化。")
                            .font(DS.fontCompactMedium)
                            .foregroundStyle(DS.warn)
                        Spacer()
                        Button("放弃本地修改并刷新") {
                            Task {
                                await store.reloadConfig()
                                syncBarkFromServer(force: true)
                            }
                        }
                        .buttonStyle(LinearButtonStyle(variant: .secondary, compact: true))
                    }
                    .padding(10)
                    .background(DS.warnBg)
                    .overlay(RoundedRectangle(cornerRadius: DS.cornerRadius).strokeBorder(DS.warn, lineWidth: 1))
                    .clipShape(RoundedRectangle(cornerRadius: DS.cornerRadius))
                    .padding(.top, 10)
                }
            }
        }
    }

    private var barkForm: some View {
        VStack(alignment: .leading, spacing: 0) {
            let isEnabled = barkDraft["enabled"]?.boolValue ?? false
            LinearSettingRow("启用推送") {
                LinearSwitch(isOn: isEnabled, label: "启用推送") {
                    setBarkField("enabled", .bool(!isEnabled))
                }
            }

            let keySet = serverBark["device_key_set"]?.boolValue == true
            LinearSettingRow("Device Key\(keySet ? "（已保存，留空保留）" : "")") {
                LinearSecureField(
                    text: $barkDeviceKey,
                    prompt: keySet ? "留空保留现有 Device Key" : "输入 Bark Device Key",
                    height: DS.controlHeight,
                    disabled: !store.state.online || barkBusy
                )
                .frame(width: 260)
                .onChange(of: barkDeviceKey) { _, next in
                    if (barkDraft["device_key"]?.stringValue ?? "") != next {
                        setBarkField("device_key", .string(next))
                    }
                }
            }

            HStack {
                Button(barkTesting ? "发送中…" : "发送测试消息") {
                    Task { await sendBarkTest() }
                }
                .buttonStyle(LinearButtonStyle(variant: .secondary, compact: true))
                .disabled(!store.state.online || barkBusy || barkTesting)
                Spacer()
            }
            .padding(.top, 12)
        }
        .disabled(!store.state.online || barkBusy)
    }

    private var connectionManagementCard: some View {
        CardSection(padding: 20) {
            VStack(alignment: .leading, spacing: 14) {
                ConnectionOnboardingView(store: store, embeddedInSettings: true)

                Rectangle().fill(DS.line).frame(height: 1)

                HStack {
                    Button {
                        Task { await disconnect() }
                    } label: {
                        HStack(spacing: 5) {
                            Image(systemName: "bolt.slash")
                                .font(DS.iconFont(12))
                            Text(disconnecting ? "断开中…" : "断开连接并删除本机 Key")
                        }
                    }
                    .buttonStyle(LinearButtonStyle(variant: .danger, compact: true))
                    .disabled(disconnecting)
                    Spacer()
                }
            }
        }
    }

    private func syncBarkFromServer(force: Bool) {
        let cur = serverBark
        guard !cur.isEmpty else { return }
        if force || barkChanges.isEmpty {
            barkDraft = cur
            barkDeviceKey = cur["device_key"]?.stringValue ?? ""
            barkChanges = [:]
            barkConflict = false
            seededBarkRev = serverBarkRevision
        } else if seededBarkRev != serverBarkRevision {
            barkConflict = true
        }
    }

    private func setBarkField(_ key: String, _ val: JSONValue) {
        barkDraft[key] = val
        barkChanges[key] = val
    }

    private func saveBark() async {
        let rev = barkDraft["revision"]?.stringValue ?? serverBarkRevision
        guard store.state.online, !barkBusy, !barkChanges.isEmpty, !barkConflict, !rev.isEmpty else { return }
        barkBusy = true
        defer { barkBusy = false }
        do {
            let updated: [String: JSONValue] = try await RustBridge.shared.api(
                "PUT",
                "/config/bark",
                encodable: ConfigUpdateBody(expected_revision: rev, changes: barkChanges)
            )
            barkDraft = updated
            barkChanges = [:]
            barkConflict = false
            var nextCfg = store.config ?? [:]
            nextCfg["bark"] = .object(updated)
            store.config = nextCfg
            seededBarkRev = serverBarkRevision
            store.showToast("设置已保存")
        } catch {
            store.report(error)
            if (error as? RustBridgeError)?.failure.status == 409 {
                barkConflict = true
            }
        }
    }

    private func checkUpdates() async {
        guard !checkingUpdates else { return }
        checkingUpdates = true
        defer { checkingUpdates = false }
        await store.checkUpdatesAndNotify()
    }

    private func disconnect() async {
        guard !disconnecting, await store.beforeConnectionChange(), !disconnecting else { return }
        disconnecting = true
        defer { disconnecting = false }
        do {
            try await RustBridge.shared.commandVoid("disconnect")
            store.showToast("已断开当前连接并删除本机 Key")
        } catch {
            store.report(error)
        }
    }

    private func sendBarkTest() async {
        guard !barkTesting else { return }
        barkTesting = true
        defer { barkTesting = false }
        do {
            let res: MessageReply = try await RustBridge.shared.api("POST", "/actions/bark-test")
            store.showToast(res.message.isEmpty ? "操作完成" : res.message)
        } catch {
            store.report(error)
        }
    }

    /// Removing a saved instance also deletes its local admin key, so it waits for confirmation.
    func requestRemoveInstance(_ item: SavedConnection) {
        let store = store
        let backdropGuard = ModalBackdropGuard()
        store.presentWindowModal(onBackdrop: {
            backdropGuard.attemptDismiss(defaultClose: { store.dismissWindowModal() })
        }) {
            RemoveInstanceConfirmCard(item: item, store: store)
                .environment(\.modalBackdropGuard, backdropGuard)
        }
    }

    @discardableResult
    static func removeInstance(_ item: SavedConnection, store: AppStore) async -> Bool {
        do {
            try await RustBridge.shared.commandVoid(
                "remove_connection",
                args: .object(["baseUrl": .string(item.base_url)])
            )
            store.showToast("已删除实例 \(item.name)")
            return true
        } catch {
            store.report(error)
            return false
        }
    }
}

private struct RemoveInstanceConfirmCard: View {
    let item: SavedConnection
    let store: AppStore
    @State private var removing = false

    var body: some View {
        LinearModalCard(title: "删除实例「\(item.name)」？", width: 440, closeDisabled: removing, onClose: cancel) {
            Text(verbatim: "将从本机移除 \(item.base_url) 及其保存的管理员 Key。")
                .font(DS.fontBody)
                .foregroundStyle(DS.muted)
                .fixedSize(horizontal: false, vertical: true)
        } footer: {
            Spacer()
            Button("取消", action: cancel)
                .buttonStyle(LinearButtonStyle(variant: .secondary))
                .disabled(removing)
            Button(removing ? "删除中…" : "确认删除") {
                Task { await confirm() }
            }
            .buttonStyle(LinearButtonStyle(variant: .solidDanger))
            .disabled(removing)
        }
        .sub2opsDialogFocus(canBackdropDismiss: !removing, onEscape: cancel)
    }

    private func cancel() {
        guard !removing else { return }
        store.dismissWindowModal()
    }

    private func confirm() async {
        guard !removing else { return }
        removing = true
        let removed = await SettingsPageView.removeInstance(item, store: store)
        removing = false
        if removed {
            store.dismissWindowModal()
        }
    }
}
