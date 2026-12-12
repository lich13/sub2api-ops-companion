import AppKit
import Foundation
import SwiftUI

/// Matches `ReauthorizeAccountDialog.tsx` (using real `/account-creation/auth/openai/{authorize|exchange}` + `tokenIdentity`).
public struct ReauthorizeAccountSheet: View {
    public let account: Account
    @Bindable public var store: AppStore
    public let onClose: () -> Void

    private struct AuthSessionInfo: Sendable {
        var auth_url: String
        var session_id: String
        var state: String?
        var proxy_id: Int?
    }

    @State private var session: AuthSessionInfo? = nil
    @State private var rawInput: String = ""
    @State private var parsedCode: String = ""
    @State private var parsedState: String? = nil
    @State private var inputError: String = ""
    @State private var busy: Bool = false
    @State private var submitted: Bool = false
    @State private var error: String = ""
    @State private var copied: Bool = false
    @State private var confirmDiscard: Bool = false

    public init(account: Account, store: AppStore, onClose: @escaping () -> Void) {
        self.account = account
        self.store = store
        self.onClose = onClose
    }

    private var isDirty: Bool {
        session != nil || !rawInput.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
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

    public static func parseAuthorizationInput(_ raw: String) throws -> (code: String, state: String?) {
        let value = raw.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !value.isEmpty else { return ("", nil) }
        let looksLikeQuery = value.range(of: #"(?:^|[?&])(?:code|state|error)="#, options: .regularExpression) != nil
        let looksLikeURL = value.range(of: #"^https?:"#, options: [.regularExpression, .caseInsensitive]) != nil
        if !looksLikeQuery && !looksLikeURL {
            return (value, nil)
        }
        let items: [URLQueryItem]
        if looksLikeURL {
            guard let comps = URLComponents(string: value) else {
                throw RustBridgeError("回调地址格式无效")
            }
            items = comps.queryItems ?? []
        } else {
            let stripped = value.hasPrefix("?") ? String(value.dropFirst()) : value
            guard let comps = URLComponents(string: "https://example.invalid/?\(stripped)") else {
                throw RustBridgeError("回调地址格式无效")
            }
            items = comps.queryItems ?? []
        }
        if items.contains(where: { $0.name == "error" }) {
            throw RustBridgeError("浏览器授权未完成，请重新授权")
        }
        let codes = items.filter { $0.name == "code" }.compactMap(\.value).filter { !$0.isEmpty }
        let states = items.filter { $0.name == "state" }.compactMap(\.value)
        guard codes.count == 1, states.count <= 1 else {
            throw RustBridgeError("回调地址缺少有效授权码")
        }
        return (codes[0], states.first?.isEmpty == false ? states.first : nil)
    }

    public var body: some View {
        ZStack {
            LinearModalCard(
                title: "重新授权",
                subtitle: "\(account.name) #\((account.id))",
                width: 520,
                closeDisabled: busy,
                onClose: requestDismiss
            ) {
            HStack {
                Text("OpenAI OAuth 授权")
                    .font(DS.fontCompact)
                    .foregroundStyle(DS.muted)
                Spacer()
                Button {
                    Task { await generateLink() }
                } label: {
                    HStack(spacing: 5) {
                        Image(systemName: "link")
                            .font(DS.iconFont(12, weight: .medium))
                        Text(session == nil ? "生成授权链接" : "重新生成")
                    }
                }
                .buttonStyle(LinearButtonStyle(variant: .secondary, compact: true))
                .disabled(!store.state.online || busy)
            }

            if let session {
                VStack(alignment: .leading, spacing: 8) {
                    Text("授权链接")
                        .font(DS.fontCompactMedium)
                        .foregroundStyle(DS.ink)

                    HStack(spacing: 8) {
                        Text(verbatim: session.auth_url)
                            .font(DS.fontMono11)
                            .foregroundStyle(DS.muted)
                            .lineLimit(1)
                            .truncationMode(.middle)
                            .padding(.horizontal, 10)
                            .frame(maxWidth: .infinity, minHeight: DS.controlHeightCompact, alignment: .leading)
                            .linearSurface(.flat, radius: DS.insetRadius, background: DS.surface)

                        Button(copied ? "已复制" : "复制链接") {
                            NSPasteboard.general.clearContents()
                            NSPasteboard.general.setString(session.auth_url, forType: .string)
                            copied = true
                        }
                        .buttonStyle(LinearButtonStyle(variant: .secondary, compact: true))
                        .disabled(busy)

                        Button("浏览器授权") {
                            Task {
                                do {
                                    try await RustBridge.shared.commandVoid(
                                        "open_authorization_url",
                                        args: .object(["url": .string(session.auth_url)])
                                    )
                                } catch {
                                    self.error = "无法打开浏览器，请复制授权链接后打开"
                                }
                            }
                        }
                        .buttonStyle(LinearButtonStyle(variant: .primary, compact: true))
                        .disabled(!store.state.online || busy)
                    }
                }
                .padding(12)
                .linearSurface(.flat, radius: DS.cornerRadius, background: DS.surfaceSubtle)

                VStack(alignment: .leading, spacing: 6) {
                    Text("授权码或回调地址")
                        .font(DS.fontCompactMedium)
                        .foregroundStyle(DS.ink)
                    LinearTextEditor(
                        text: $rawInput,
                        font: DS.fontMono12,
                        minHeight: 68,
                        maxHeight: 68,
                        disabled: busy || submitted
                    )
                    .onChange(of: rawInput) { _, next in
                        error = ""
                        do {
                            let parsed = try Self.parseAuthorizationInput(next)
                            parsedCode = parsed.code
                            parsedState = parsed.state
                            inputError = ""
                        } catch {
                            parsedCode = ""
                            parsedState = nil
                            inputError = error.localizedDescription
                        }
                    }
                }
            }

            if !error.isEmpty || !inputError.isEmpty {
                Text(error.isEmpty ? inputError : error)
                    .font(DS.fontCompact)
                    .foregroundStyle(DS.bad)
            }
        } footer: {
            Spacer()
            Button("取消", action: requestDismiss)
                .buttonStyle(LinearButtonStyle(variant: .secondary))
                .disabled(busy)
            Button(busy && submitted ? "正在验证…" : "完成授权") {
                Task { await submitExchange() }
            }
            .buttonStyle(LinearButtonStyle(variant: .primary))
            .disabled(!store.state.online || busy || submitted || session == nil || parsedCode.isEmpty || !inputError.isEmpty)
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
    }

    private func generateLink() async {
        guard store.state.online, !busy else { return }
        busy = true
        error = ""
        inputError = ""
        rawInput = ""
        parsedCode = ""
        parsedState = nil
        submitted = false
        copied = false
        session = nil
        defer { busy = false }
        do {
            let settings: AccountSettingsReply = try await RustBridge.shared.api("GET", "/accounts/\(account.id)/settings")
            let pid = settings.proxy_id
            var authBody: [String: JSONValue] = [:]
            if let pid, pid > 0 { authBody["proxy_id"] = .int(Int64(pid)) }
            let raw: TokenAuthorization = try await RustBridge.shared.api(
                "POST",
                "/account-creation/auth/openai/authorize",
                body: .object(authBody)
            )
            let urlStr = raw.auth_url
            let sid = raw.session_id
            let st = Self.authorizationState(raw.state, authURL: urlStr)
            session = AuthSessionInfo(auth_url: urlStr, session_id: sid, state: st, proxy_id: pid)
        } catch {
            self.error = "无法生成授权链接，请重新尝试"
        }
    }

    /// The reply's state, or the one inside the authorization URL when the reply leaves it empty.
    static func authorizationState(_ reply: String?, authURL: String) -> String? {
        if let reply, !reply.isEmpty { return reply }
        let fromURL = URLComponents(string: authURL)?.queryItems?.first(where: { $0.name == "state" })?.value
        return fromURL?.isEmpty == false ? fromURL : nil
    }

    static let saveErrors = [
        "授权保存被拒绝，请重新生成链接后授权",
        "授权保存结果未确认，请刷新账号核对；未重放请求",
        "授权结果已变化或未确认，请刷新账号核对；未重放请求",
        "仅 OpenAI OAuth 账号支持重新授权，请刷新账号核对",
    ]

    /// Fixed wording for a failed authorization; raw codes such as `missing_token` never reach the user.
    static func submitErrorMessage(_ message: String, applying: Bool) -> String {
        guard applying else { return "授权码交换失败，请重新生成链接后授权" }
        return saveErrors.first { message.hasPrefix($0) } ?? saveErrors[1]
    }

    private func submitExchange() async {
        guard let curSession = session, !parsedCode.isEmpty, inputError.isEmpty, store.state.online, !busy else { return }
        if let cbState = parsedState, let expectedState = curSession.state, cbState != expectedState {
            error = "回调地址不属于本次授权，请重新粘贴"
            return
        }
        busy = true
        submitted = true
        error = ""
        var applying = false
        defer {
            session = nil
            busy = false
        }
        do {
            var exchangeBody: [String: JSONValue] = [
                "session_id": .string(curSession.session_id),
                "code": .string(parsedCode),
            ]
            if let st = parsedState ?? curSession.state, !st.isEmpty {
                exchangeBody["state"] = .string(st)
            }
            if let pid = curSession.proxy_id, pid > 0 {
                exchangeBody["proxy_id"] = .int(Int64(pid))
            }
            let token: [String: JSONValue] = try await RustBridge.shared.api(
                "POST",
                "/account-creation/auth/openai/exchange",
                body: .object(exchangeBody)
            )
            let identity = AccountCreationFormDraft.extractTokenIdentity(platform: "openai", token: token)
            guard identity.credentials["access_token"]?.stringValue?.isEmpty == false else {
                throw RustBridgeError("missing_token")
            }
            applying = true
            let applied: VerifiedAccountReply = try await RustBridge.shared.api(
                "POST",
                "/accounts/\(account.id)/apply-oauth-credentials",
                body: .object([
                    "credentials": .object(identity.credentials),
                    "extra": .object(identity.extra),
                ])
            )
            guard applied.verified else {
                throw RustBridgeError("授权保存结果未确认，请刷新账号核对；未重放请求")
            }
            let status = applied.status.isEmpty ? "active" : applied.status
            store.refresh()
            store.showToast(status == "active" ? "\(account.name)：重新授权完成" : "\(account.name)：授权已保存，账号状态 \(status)")
            onClose()
        } catch {
            self.error = Self.submitErrorMessage(error.localizedDescription, applying: applying)
        }
    }
}
