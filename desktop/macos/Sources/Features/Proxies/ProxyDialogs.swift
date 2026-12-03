import OSLog
import SwiftUI

/// Dialog sheets for IP/Proxy management (`ProxyDialogs.tsx`).
public struct ProxyEditorSheet: View {
    private static let logger = Logger(subsystem: DS.logSubsystem, category: "proxy")
    public let row: ProxyManagedRow?
    public let online: Bool
    public let onSaved: () -> Void
    public let onClose: () -> Void

    @State private var name: String
    @State private var proto: String
    @State private var host: String
    @State private var port: String
    @State private var status: String
    @State private var username: String = ""
    @State private var password: String = ""
    @State private var showPassword: Bool = false
    @State private var usernameDirty: Bool = false
    @State private var clearAuth: Bool = false
    @State private var expiryText: String
    @State private var expiryDirty: Bool = false
    @State private var warnDays: String
    @State private var fallbackMode: String
    @State private var backupProxyId: Int = 0
    @State private var backupOptions: [ProxyManagedRow] = []
    @State private var busy: Bool = false
    @State private var errorText: String = ""
    @State private var confirmDiscard: Bool = false

    public init(row: ProxyManagedRow?, online: Bool, onSaved: @escaping () -> Void, onClose: @escaping () -> Void) {
        self.row = row
        self.online = online
        self.onSaved = onSaved
        self.onClose = onClose
        self._name = State(initialValue: row?.name ?? "")
        self._proto = State(initialValue: row?.protocolName ?? "socks5")
        self._host = State(initialValue: row?.host ?? "")
        self._port = State(initialValue: "\(row?.port ?? 1080)")
        self._status = State(initialValue: row?.status == "inactive" ? "inactive" : "active")
        self._expiryText = State(initialValue: Self.formatBeijingExpiry(row?.expires_at))
        self._warnDays = State(initialValue: "\(row?.expiry_warn_days ?? 7)")
        self._fallbackMode = State(initialValue: row?.fallback_mode ?? "none")
        self._backupProxyId = State(initialValue: row?.backup_proxy_id ?? 0)
    }

    private static func formatBeijingExpiry(_ raw: String?) -> String {
        guard let raw, let d = BeijingTime.parseISO(raw) else { return "" }
        return BeijingTime.formatBeijingDateTime(d, includeSeconds: false)
    }

    private static func parseBeijingExpiry(_ raw: String) -> Date? {
        BeijingTime.parseBeijingLocal(raw, requireSeconds: false)
    }

    private var isDirty: Bool {
        let initialName = row?.name ?? ""
        let initialProto = row?.protocolName ?? "socks5"
        let initialHost = row?.host ?? ""
        let initialPort = "\(row?.port ?? 1080)"
        let initialStatus = row?.status == "inactive" ? "inactive" : "active"
        let initialExpiry = Self.formatBeijingExpiry(row?.expires_at)
        let initialWarn = "\(row?.expiry_warn_days ?? 7)"
        let initialFallback = row?.fallback_mode ?? "none"
        let initialBackup = row?.backup_proxy_id ?? 0
        return name != initialName
            || proto != initialProto
            || host != initialHost
            || port != initialPort
            || status != initialStatus
            || (usernameDirty && !username.isEmpty)
            || !password.isEmpty
            || clearAuth
            || expiryText != initialExpiry
            || warnDays != initialWarn
            || fallbackMode != initialFallback
            || backupProxyId != initialBackup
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
                title: row == nil ? "新增 IP" : "编辑 IP",
                subtitle: row.map { "\($0.name) · #\($0.id)" },
                width: 500,
                closeDisabled: busy,
                onClose: requestDismiss
            ) {
            VStack(alignment: .leading, spacing: 10) {
                labeledField("名称", text: $name, prompt: "节点备注名")

                HStack(spacing: 10) {
                    VStack(alignment: .leading, spacing: 5) {
                        Text("协议").font(DS.fontCompactMedium).foregroundStyle(DS.muted)
                        LinearSelect(
                            label: proto.uppercased(),
                            accessibilityTitle: "协议",
                            height: DS.controlHeight,
                            expandWidth: true,
                            entries: ["http", "https", "socks5", "socks5h"].map { p in
                                LinearMenuEntry(id: p, title: p.uppercased(), checked: proto == p) {
                                    proto = p
                                }
                            }
                        )
                    }

                    if row != nil {
                        VStack(alignment: .leading, spacing: 5) {
                            Text("状态").font(DS.fontCompactMedium).foregroundStyle(DS.muted)
                            LinearSelect(
                                label: status == "active" ? "启用" : "停用",
                                accessibilityTitle: "状态",
                                height: DS.controlHeight,
                                expandWidth: true,
                                entries: [
                                    LinearMenuEntry(id: "active", title: "启用", checked: status == "active") { status = "active" },
                                    LinearMenuEntry(id: "inactive", title: "停用", checked: status == "inactive") { status = "inactive" },
                                ]
                            )
                        }
                    }
                }

                HStack(spacing: 10) {
                    labeledField("主机地址", text: $host, prompt: "proxy.example.invalid")
                    labeledField("端口", text: $port, prompt: "1080", width: 104)
                }

                HStack(spacing: 10) {
                    labeledField(
                        row?.username_set == true ? "用户名（已保存，留空保留）" : "用户名（可选）",
                        text: $username,
                        prompt: "username",
                        mono: true,
                        disabled: clearAuth
                    )
                    .onChange(of: username) { _, _ in usernameDirty = true }

                    VStack(alignment: .leading, spacing: 5) {
                        Text(row?.password_set == true ? "密码（留空保留）" : "密码（可选）")
                            .font(DS.fontCompactMedium)
                            .foregroundStyle(DS.muted)
                        HStack(spacing: 6) {
                            SwiftUI.Group {
                                if showPassword {
                                    TextField(text: $password, prompt: Text(verbatim: "password")) { EmptyView() }
                                } else {
                                    SecureField(text: $password, prompt: Text(verbatim: "password")) { EmptyView() }
                                }
                            }
                            .textFieldStyle(.plain)
                            .font(DS.fontBody)
                            .foregroundStyle(DS.ink)
                            .disabled(clearAuth)

                            Button {
                                showPassword.toggle()
                            } label: {
                                Image(systemName: showPassword ? "eye.slash" : "eye")
                                    .font(DS.iconFont(12))
                                    .foregroundStyle(DS.muted)
                                    .frame(width: 24, height: 24)
                            }
                            .buttonStyle(.linearPlain)
                            .disabled(clearAuth)
                            .accessibilityLabel(showPassword ? "隐藏密码" : "显示密码")
                        }
                        .padding(.horizontal, 10)
                        .frame(height: DS.controlHeight)
                        .background(DS.surface)
                        .overlay(RoundedRectangle(cornerRadius: DS.cornerRadius).strokeBorder(DS.line, lineWidth: 1))
                        .clipShape(RoundedRectangle(cornerRadius: DS.cornerRadius))
                    }
                }

                if row != nil && (row?.username_set == true || row?.password_set == true) {
                    LinearCheckbox(isChecked: clearAuth, label: "清除已保存的用户名和密码") {
                        clearAuth.toggle()
                    }
                }

                HStack(spacing: 10) {
                    labeledField("到期时间（可选）", text: $expiryText, prompt: "YYYY-MM-DD HH:mm")
                        .onChange(of: expiryText) { _, _ in expiryDirty = true }
                    labeledField("到期提醒天数", text: $warnDays, prompt: "7", width: 112)
                }

                VStack(alignment: .leading, spacing: 5) {
                    Text("到期回退方式").font(DS.fontCompactMedium).foregroundStyle(DS.muted)
                    let fallbackLabel = fallbackMode == "proxy" ? "切换备用代理" : (fallbackMode == "direct" ? "切换直连" : "不切换（保持原代理）")
                    LinearSelect(
                        label: fallbackLabel,
                        accessibilityTitle: "到期回退方式",
                        height: DS.controlHeight,
                        expandWidth: true,
                        entries: [
                            LinearMenuEntry(id: "none", title: "不切换（保持原代理）", checked: fallbackMode == "none") { fallbackMode = "none" },
                            LinearMenuEntry(id: "direct", title: "切换直连", checked: fallbackMode == "direct") { fallbackMode = "direct" },
                            LinearMenuEntry(id: "proxy", title: "切换备用代理", checked: fallbackMode == "proxy") { fallbackMode = "proxy" },
                        ]
                    )
                }

                if fallbackMode == "proxy" {
                    let cur = backupOptions.first(where: { $0.id == backupProxyId })
                    VStack(alignment: .leading, spacing: 5) {
                        Text("备用代理").font(DS.fontCompactMedium).foregroundStyle(DS.muted)
                        LinearSelect(
                            label: cur.map { "\($0.name) (\($0.formattedAddress))" } ?? "请选择备用代理",
                            accessibilityTitle: "备用代理",
                            height: DS.controlHeight,
                            expandWidth: true,
                            mutedLabel: cur == nil,
                            entries: backupOptions.map { opt in
                                LinearMenuEntry(
                                    id: "\(opt.id)",
                                    title: "\(opt.name) (\(opt.formattedAddress))",
                                    checked: backupProxyId == opt.id
                                ) {
                                    backupProxyId = opt.id
                                }
                            }
                        )
                    }
                }
            }
            .disabled(!online || busy)

            if !errorText.isEmpty {
                Text(errorText).font(DS.fontCompact).foregroundStyle(DS.bad)
            }
        } footer: {
            Spacer()
            Button("取消", action: requestDismiss)
                .buttonStyle(LinearButtonStyle(variant: .secondary))
                .disabled(busy)
            Button(busy ? "保存中…" : (row == nil ? "新增" : "保存")) {
                Task { await submit() }
            }
            .buttonStyle(LinearButtonStyle(variant: .primary))
            .disabled(!online || busy)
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
        .task(id: fallbackMode) {
            guard fallbackMode == "proxy", online else { return }
            do {
                let p: ProxyManagedPage = try await RustBridge.shared.api("GET", "/proxy-management?page=1&page_size=200&status=active")
                backupOptions = p.items.filter { $0.id != row?.id }
            } catch {
                Self.logger.error("Failed to load backup proxies: \(error.localizedDescription, privacy: .public)")
                if !Task.isCancelled {
                    errorText = error.localizedDescription
                }
            }
        }
    }

    private func labeledField(_ title: String, text: Binding<String>, prompt: String, mono: Bool = false, width: CGFloat? = nil, disabled: Bool = false) -> some View {
        VStack(alignment: .leading, spacing: 5) {
            Text(title).font(DS.fontCompactMedium).foregroundStyle(DS.muted)
            LinearTextField(
                text: text,
                prompt: prompt,
                font: mono ? DS.fontMono12 : DS.fontBody,
                height: DS.controlHeight,
                disabled: disabled
            )
            .frame(width: width)
        }
    }

    private func submit() async {
        let trimmedName = name.trimmingCharacters(in: .whitespacesAndNewlines)
        let trimmedHost = host.trimmingCharacters(in: .whitespacesAndNewlines)
            .replacingOccurrences(of: "^\\[|\\]$", with: "", options: .regularExpression)
        guard !trimmedName.isEmpty, !trimmedHost.isEmpty,
              let portInt = Int(port), (1...65535).contains(portInt),
              let warnInt = Int(warnDays), warnInt >= 0
        else {
            errorText = "请填写名称、地址、有效端口和非负提醒天数"
            return
        }
        if fallbackMode == "proxy" && (backupProxyId <= 0 || backupProxyId == row?.id) {
            errorText = "请选择备用代理"
            return
        }
        let trimmedExpiry = expiryText.trimmingCharacters(in: .whitespacesAndNewlines)
        let parsedExpiry: Date?
        if trimmedExpiry.isEmpty {
            parsedExpiry = nil
        } else {
            guard let d = Self.parseBeijingExpiry(trimmedExpiry) else {
                errorText = "到期时间格式应为 YYYY-MM-DD HH:mm"
                return
            }
            parsedExpiry = d
        }
        var body: [String: JSONValue] = [
            "name": .string(trimmedName),
            "protocol": .string(proto),
            "host": .string(trimmedHost),
            "port": .int(Int64(portInt)),
            "fallback_mode": .string(fallbackMode),
            "backup_proxy_id": fallbackMode == "proxy" ? .int(Int64(backupProxyId)) : .null,
            "expiry_warn_days": .int(Int64(warnInt)),
        ]
        if row != nil {
            body["status"] = .string(status)
        }
        if row == nil || expiryDirty {
            body["expires_at"] = parsedExpiry.map { .int(Int64(floor($0.timeIntervalSince1970))) } ?? .null
        }
        if clearAuth {
            body["username"] = .string("")
            body["password"] = .string("")
        } else {
            if row == nil || usernameDirty { body["username"] = .string(username) }
            if row == nil || !password.isEmpty { body["password"] = .string(password) }
        }
        busy = true
        errorText = ""
        defer { busy = false }
        do {
            try await RustBridge.shared.apiVoid(
                row == nil ? "POST" : "PUT",
                row.map { "/proxy-management/\($0.id)" } ?? "/proxy-management",
                body: .object(body)
            )
            onSaved()
        } catch {
            errorText = error.localizedDescription
        }
    }
}

public struct ProxyBatchAddSheet: View {
    public let online: Bool
    public let onSaved: (String) -> Void
    public let onClose: () -> Void

    private struct BatchResultItem: Identifiable, Equatable {
        let id: Int
        let address: String
        var ok: Bool?
        var message: String
    }

    @State private var text: String = ""
    @State private var parsed: ProxyLineParseOutput = ProxyDataParser.parseProxyLines("")
    @State private var busy: Bool = false
    @State private var results: [BatchResultItem] = []

    public init(online: Bool, onSaved: @escaping (String) -> Void, onClose: @escaping () -> Void) {
        self.online = online
        self.onSaved = onSaved
        self.onClose = onClose
    }

    private var completedResults: [BatchResultItem] {
        results.filter { $0.ok != nil }
    }

    private func handleDismiss() {
        guard !busy else { return }
        if !completedResults.isEmpty {
            let okCount = results.filter { $0.ok == true }.count
            onSaved("批量添加完成：成功 \(okCount) / \(results.count)")
        } else {
            onClose()
        }
    }

    public var body: some View {
        LinearModalCard(
            title: "批量添加 IP",
            width: 540,
            closeDisabled: busy,
            onClose: handleDismiss
        ) {
            LinearTextEditor(
                text: $text,
                prompt: "http://host:port\nsocks5://user:pass@host:port",
                font: DS.fontMono12,
                minHeight: 156,
                maxHeight: 156,
                disabled: busy || !results.isEmpty
            )
            .onChange(of: text) { _, next in
                parsed = ProxyDataParser.parseProxyLines(next)
            }

            HStack(spacing: 10) {
                Text("有效 \(parsed.proxies.count) 个")
                    .foregroundStyle(DS.ink)
                Text("重复 \(parsed.duplicates) 个")
                    .foregroundStyle(DS.muted)
                if !parsed.errors.isEmpty {
                    Text("第 \(parsed.errors.prefix(8).map(String.init).joined(separator: "、")) 行格式无效")
                        .foregroundStyle(DS.bad)
                }
            }
            .font(DS.fontResetTime)
            .monospacedDigit()

            if !completedResults.isEmpty {
                LinearBoundedScrollView(maxHeight: 160) {
                    VStack(alignment: .leading, spacing: 6) {
                        ForEach(results) { item in
                            if let ok = item.ok {
                                VStack(alignment: .leading, spacing: 3) {
                                    Text(verbatim: item.address)
                                        .font(DS.fontPriorityMeta).monospacedDigit()
                                        .foregroundStyle(DS.ink)
                                    if ok {
                                        Text(item.message)
                                            .font(DS.fontResetTime)
                                            .foregroundStyle(DS.good)
                                    } else {
                                        DiagnosticTextView(text: item.message)
                                    }
                                }
                                .frame(maxWidth: .infinity, alignment: .leading)
                            }
                        }
                    }
                }
            }
        } footer: {
            Spacer()
            Button(results.isEmpty ? "取消" : "完成", action: handleDismiss)
                .buttonStyle(LinearButtonStyle(variant: .secondary))
                .disabled(busy)

            if results.isEmpty {
                Button(busy ? "提交中…" : "开始添加") {
                    Task { await runBatch() }
                }
                .buttonStyle(LinearButtonStyle(variant: .primary))
                .disabled(!online || busy || parsed.proxies.isEmpty || !parsed.errors.isEmpty || parsed.proxies.count > 1000)
            }
        }
        .sub2opsDialogFocus(
            canBackdropDismiss: !busy && (text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty || !results.isEmpty),
            onBackdrop: handleDismiss,
            onEscape: handleDismiss
        )
    }

    private func runBatch() async {
        let items = parsed.proxies.map { (address: $0.displayAddress, json: $0.jsonObject) }
        busy = true
        defer { busy = false }
        guard online, !items.isEmpty else { return }
        results = items.enumerated().map { idx, entry in
            BatchResultItem(id: idx, address: entry.address, ok: nil, message: "")
        }
        typealias BatchOutcome = (index: Int, ok: Bool, message: String)
        let maxConcurrency = 5
        await withTaskGroup(of: BatchOutcome.self) { group in
            var nextIndex = 0
            func submitNext() {
                guard nextIndex < items.count, online else { return }
                let idx = nextIndex
                let payload = items[idx].json
                nextIndex += 1
                group.addTask {
                    do {
                        let r: CreateProxyBatchReply = try await RustBridge.shared.api(
                            "POST",
                            "/proxy-management/batch",
                            body: .object(["proxies": .array([payload])])
                        )
                        let ok = r.created == 1
                        return (idx, ok, ok ? "已添加" : "已存在或未添加")
                    } catch {
                        return (idx, false, error.localizedDescription)
                    }
                }
            }
            for _ in 0 ..< min(maxConcurrency, items.count) {
                submitNext()
            }
            for await outcome in group {
                results[outcome.index].ok = outcome.ok
                results[outcome.index].message = outcome.message
                submitNext()
            }
        }
        for idx in results.indices where results[idx].ok == nil {
            results[idx].ok = false
            results[idx].message = "连接已断开，未提交"
        }
    }
}
