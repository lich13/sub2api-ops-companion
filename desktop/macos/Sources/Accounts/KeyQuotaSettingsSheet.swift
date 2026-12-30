import AppKit
import SwiftUI

/// Matches `KeyQuotaSettingsDialog` in `desktop/src/KeyQuotaSettings.tsx`.
public struct KeyQuotaSettingsSheet: View {
    @Bindable public var store: AppStore
    public let targetAccount: Account?
    public let onClose: () -> Void

    @State private var autoRefresh: Bool = true
    @State private var secondsText: String = "60"
    @State private var loadedAutoRefresh: Bool = true
    @State private var loadedSecondsText: String = "60"
    @State private var globalRevision: String = ""
    @State private var accountRevision: String = ""
    @State private var hasToken: Bool = false
    @State private var tokenInput: String = ""
    @State private var revealedToken: String = ""
    @State private var copied: Bool = false
    @State private var revealing: Bool = false
    @State private var loading: Bool = false
    @State private var saving: Bool = false
    @State private var error: String = ""
    @State private var confirmDiscard: Bool = false

    public init(store: AppStore, targetAccount: Account?, onClose: @escaping () -> Void) {
        self.store = store
        self.targetAccount = targetAccount
        self.onClose = onClose
    }

    private var busy: Bool {
        saving || revealing
    }

    private func requestDismiss() {
        switch LinearModalDismissPolicy.resolve(
            busy: busy,
            confirmDiscard: confirmDiscard,
            isDirty: isDirty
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
                title: targetAccount == nil ? "余额刷新设置" : "余额查询设置",
                subtitle: targetAccount.map { "\($0.name) #\($0.id)" },
                width: 460,
                closeDisabled: busy,
                onClose: requestDismiss
            ) {
            if let account = targetAccount {
                VStack(alignment: .leading, spacing: 8) {
                    HStack {
                        Text("账户访问令牌（可选）")
                            .font(DS.fontCompactSemibold)
                            .foregroundStyle(DS.ink)
                        Spacer()
                        Text(hasToken ? "已保存令牌" : "未配置")
                            .font(DS.fontResetTime)
                            .foregroundStyle(hasToken ? DS.good : DS.muted)
                    }

                    LinearSecureField(
                        text: $tokenInput,
                        prompt: hasToken ? "输入新令牌覆盖，留空保持不变" : "粘贴上游账户 Access Token",
                        height: DS.controlHeightField,
                        disabled: !store.state.online || loading || busy
                    )

                    HStack(spacing: 8) {
                        Button(copied ? "已复制" : "显示并复制") {
                            Task { await revealAndCopy(account.id) }
                        }
                        .buttonStyle(LinearButtonStyle(variant: .secondary, compact: true))
                        .disabled(!store.state.online || busy)

                        if !revealedToken.isEmpty {
                            Button("隐藏") {
                                revealedToken = ""
                                copied = false
                            }
                            .buttonStyle(LinearButtonStyle(variant: .secondary, compact: true))
                            .disabled(busy)
                        }

                        if hasToken {
                            Button("清除令牌") {
                                Task { await saveAccountToken(account, token: "") }
                            }
                            .buttonStyle(LinearButtonStyle(variant: .danger, compact: true))
                            .disabled(!store.state.online || loading || busy || accountRevision.isEmpty)
                        }
                    }

                    if !revealedToken.isEmpty {
                        DiagnosticTextView(text: revealedToken, monospaced: true)
                    }
                }
                .onChange(of: tokenInput) { _, _ in
                    revealedToken = ""
                    copied = false
                }
            }

            if targetAccount == nil {
                VStack(alignment: .leading, spacing: 8) {
                    LinearCheckbox(isChecked: autoRefresh, label: "余额自动刷新", disabled: saving || !store.state.online) {
                        autoRefresh.toggle()
                    }
                    if autoRefresh {
                        Text("间隔 / 秒")
                            .font(DS.fontCompactSemibold)
                            .foregroundStyle(DS.ink)
                        LinearTextField(
                            text: $secondsText,
                            prompt: "10–86400",
                            height: DS.controlHeightField,
                            disabled: !store.state.online || loading || saving
                        )
                    }
                }
            }

            if !error.isEmpty {
                HStack(spacing: 8) {
                    Text(error)
                        .font(DS.fontCompact)
                        .foregroundStyle(DS.bad)
                        .fixedSize(horizontal: false, vertical: true)
                    Button("重新读取") {
                        Task { await loadSettings() }
                    }
                    .buttonStyle(LinearButtonStyle(variant: .ghost, compact: true))
                    .disabled(busy || loading)
                }
            }
        } footer: {
            Spacer()
            Button("取消", action: requestDismiss)
                .buttonStyle(LinearButtonStyle(variant: .secondary))
                .disabled(busy)
            Button(saving ? "保存中…" : "保存设置") {
                Task { await submit() }
            }
            .buttonStyle(LinearButtonStyle(variant: .primary))
            .disabled(!store.state.online || loading || busy || loadedRevision.isEmpty)
            }

            if confirmDiscard {
                LinearDiscardConfirmOverlay(
                    onKeep: { confirmDiscard = false },
                    onDiscard: onClose
                )
            }
        }
        .sub2opsDialogFocus(
            canBackdropDismiss: !busy && !isDirty && !confirmDiscard,
            onBackdrop: requestDismiss,
            onEscape: requestDismiss
        )
        .task {
            await loadSettings()
        }
    }

    private var isDirty: Bool {
        if targetAccount != nil {
            return !tokenInput.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
        }
        return autoRefresh != loadedAutoRefresh || secondsText != loadedSecondsText
    }

    private func loadSettings() async {
        guard store.state.online else { return }
        loading = true
        error = ""
        defer { loading = false }
        do {
            if let acc = targetAccount {
                let accSettings: AccountKeyQuotaSettings = try await RustBridge.shared.api("GET", "/accounts/\(acc.id)/key-quota-settings")
                hasToken = accSettings.has_access_token
                accountRevision = accSettings.revision
            } else {
                let global = try await NativeUsageReader.shared.readKeyQuotaSettings()
                let loadedEnabled = global.seconds != 0
                let loadedSecs = String(global.seconds == 0 ? 60 : global.seconds)
                autoRefresh = loadedEnabled
                secondsText = loadedSecs
                loadedAutoRefresh = loadedEnabled
                loadedSecondsText = loadedSecs
                globalRevision = global.revision
            }
            error = ""
        } catch {
            self.error = error.localizedDescription
        }
    }

    /// Shows the typed token, or the saved one from `/access-token`, and copies it.
    private func revealAndCopy(_ accountId: Int) async {
        guard store.state.online, !busy else { return }
        revealing = true
        error = ""
        copied = false
        defer { revealing = false }
        do {
            let typed = tokenInput.trimmingCharacters(in: .whitespacesAndNewlines)
            let text: String
            if typed.isEmpty {
                let res: AccountTokenReply = try await RustBridge.shared.api(
                    "GET",
                    "/accounts/\(accountId)/key-quota-settings/access-token"
                )
                text = res.access_token
            } else {
                text = typed
            }
            guard !text.isEmpty else {
                throw RustBridgeError("尚未配置账户访问令牌")
            }
            revealedToken = text
            let board = NSPasteboard.general
            board.clearContents()
            if board.setString(text, forType: .string) {
                copied = true
            } else {
                error = "已显示，复制失败，请手动复制"
            }
        } catch {
            self.error = error.localizedDescription
        }
    }

    /// A changed token invalidates the cached reading and forces one query, as `UsageCell.tsx` does after saving.
    @MainActor
    static func refreshAfterTokenSave(account: Account, store: AppStore, nativeUsage: NativeUsageReader) async {
        nativeUsage.invalidate(accountId: account.id)
        do {
            try await UsageCellView.runManualQueryUsage(
                account: store.accountById[account.id] ?? account,
                store: store,
                nativeUsage: nativeUsage
            )
        } catch {
            store.report(error)
        }
    }

    private func saveAccountToken(_ account: Account, token: String) async {
        saving = true
        defer { saving = false }
        do {
            let updated: AccountKeyQuotaSettings = try await RustBridge.shared.api(
                "PUT",
                "/accounts/\(account.id)/key-quota-settings",
                encodable: AccountQuotaBody(expected_revision: accountRevision, access_token: token)
            )
            hasToken = updated.has_access_token
            accountRevision = updated.revision
            tokenInput = ""
            revealedToken = ""
            copied = false
            store.showToast("令牌已更新")
            let store = self.store
            Task { await Self.refreshAfterTokenSave(account: account, store: store, nativeUsage: .shared) }
        } catch {
            self.error = error.localizedDescription
        }
    }

    private var loadedRevision: String {
        targetAccount == nil ? globalRevision : accountRevision
    }

    private func submit() async {
        // Server contract: 10–86400 seconds, or 0 to turn automatic refresh off.
        let secs = autoRefresh ? Int(secondsText.trimmingCharacters(in: .whitespacesAndNewlines)) : 0
        if targetAccount == nil {
            guard let secs, !autoRefresh || (10...86400).contains(secs) else {
                error = "余额刷新间隔需为 10–86400 秒"
                return
            }
        }
        saving = true
        error = ""
        defer { saving = false }
        do {
            if let acc = targetAccount {
                let trimmedToken = tokenInput.trimmingCharacters(in: .whitespacesAndNewlines)
                let updatedAcc: AccountKeyQuotaSettings = try await RustBridge.shared.api(
                    "PUT",
                    "/accounts/\(acc.id)/key-quota-settings",
                    encodable: AccountQuotaBody(
                        expected_revision: accountRevision,
                        access_token: trimmedToken.isEmpty ? nil : trimmedToken
                    )
                )
                hasToken = updatedAcc.has_access_token
                accountRevision = updatedAcc.revision
                let store = self.store
                Task { await Self.refreshAfterTokenSave(account: acc, store: store, nativeUsage: .shared) }
            } else {
                let connection = store.connectionKey
                let updatedGlobal: KeyQuotaGlobalConfig = try await RustBridge.shared.api(
                    "PUT",
                    "/config/key-quota",
                    encodable: GlobalQuotaBody(expected_revision: globalRevision, seconds: secs ?? 0)
                )
                // Shared by all pages, and another instance has settings of its own.
                guard store.connectionKey == connection else { return }
                globalRevision = updatedGlobal.revision
                NativeUsageReader.shared.applyKeyQuotaSettings(updatedGlobal)
                store.refresh()
            }
            store.showToast(targetAccount == nil ? "余额刷新设置已保存" : "余额查询设置已保存")
            onClose()
        } catch {
            self.error = error.localizedDescription
        }
    }
}
