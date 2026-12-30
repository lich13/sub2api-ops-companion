import AppKit
import SwiftUI
import UniformTypeIdentifiers

extension ProxyManagementTabView {
    func presentModal(_ kind: ModalKind) {
        let backdropGuard = ModalBackdropGuard()
        store.presentWindowModal(onBackdrop: {
            backdropGuard.attemptDismiss(defaultClose: { store.dismissWindowModal() })
        }) {
            // A dialog that finishes late closes only itself, and one opened next starts with state of its own.
            let token = store.windowModalToken
            modalView(kind, dismiss: { store.dismissWindowModal(matching: token) })
                .environment(\.modalBackdropGuard, backdropGuard)
                .id(token)
        }
    }

    /// Shows what a finished request found, once this tab is on screen without a dialog. The request ran
    /// on the view as it was when it began, so only `body` can tell whether that is now.
    func presentResult(_ kind: ModalKind) { waitingResults.append(kind) }

    var canPresentResult: Bool { active && store.windowModalView == nil && !waitingResults.isEmpty }

    @ViewBuilder
    func modalView(_ kind: ModalKind, dismiss: @escaping () -> Void) -> some View {
        switch kind {
        case .edit(let row):
            ProxyEditorSheet(
                row: row,
                online: online,
                onSaved: {
                    dismiss()
                    messageText = "已保存"
                    Task { await loadPage() }
                },
                onClose: dismiss
            )
        case .batchAdd:
            ProxyBatchAddSheet(
                online: online,
                onSaved: { msg in
                    dismiss()
                    messageText = msg
                    Task { await loadPage() }
                },
                onClose: dismiss
            )
        case .confirmDelete(let rows):
            ProxyDeleteSheet(rows: rows, store: store, onDelete: { await deleteRows(rows, close: dismiss) }, onClose: dismiss)

        case .confirmExport(let scope):
            LinearModalCard(title: "导出 IP", width: 440, onClose: dismiss) {
                Text(scope.prompt)
                    .font(DS.fontBody)
                    .foregroundStyle(DS.ink)
                    .fixedSize(horizontal: false, vertical: true)
            } footer: {
                Spacer()
                Button("取消", action: dismiss)
                    .buttonStyle(LinearButtonStyle(variant: .secondary))
                Button("选择保存位置") {
                    dismiss()
                    Task { await exportJSON(scope) }
                }
                .buttonStyle(LinearButtonStyle(variant: .primary))
                .disabled(!online)
            }
            .sub2opsDialogFocus(onEscape: dismiss)

        case .confirmImport(let data):
            let count = data.objectValue?["proxies"]?.arrayValue?.count ?? 0
            LinearModalCard(title: "导入 IP", width: 440, onClose: dismiss) {
                Text("文件包含 \(count) 个代理，将按网页端规则新增或复用已有代理。")
                    .font(DS.fontBody)
                    .foregroundStyle(DS.ink)
                    .fixedSize(horizontal: false, vertical: true)
            } footer: {
                Spacer()
                Button("取消", action: dismiss)
                    .buttonStyle(LinearButtonStyle(variant: .secondary))
                Button("导入") {
                    dismiss()
                    Task { await submitImport(data) }
                }
                .buttonStyle(LinearButtonStyle(variant: .primary))
                .disabled(!online)
            }
            .sub2opsDialogFocus(onEscape: dismiss)

        case .quality(let row, let q):
            LinearModalCard(
                title: "\(row.name) · 质量检测",
                subtitle: "\(q.grade) · \(Int(q.score.rounded()))/100",
                width: 600,
                onClose: dismiss
            ) {
                VStack(alignment: .leading, spacing: 6) {
                    if !q.summary.isEmpty {
                        DiagnosticTextView(text: q.summary)
                    }
                    let metaParts = [
                        q.exit_ip,
                        q.country,
                        q.base_latency_ms.map { "\(Int($0.rounded())) ms" } ?? "",
                    ].filter { !$0.isEmpty }
                    HStack(spacing: 8) {
                        if !metaParts.isEmpty {
                            Text(metaParts.joined(separator: " · "))
                                .font(DS.fontResetTime)
                                .monospacedDigit()
                                .foregroundStyle(DS.muted)
                        }
                        Spacer()
                        if let ts = q.checked_at, ts > 0 {
                            Text(BeijingTime.unixSeconds(Int64(ts)))
                                .font(DS.fontResetTime)
                                .monospacedDigit()
                                .foregroundStyle(DS.muted)
                        }
                    }
                }

                LinearBoundedScrollView(maxHeight: 280) {
                    VStack(spacing: 0) {
                        HStack(spacing: 8) {
                            Text("目标").frame(width: 112, alignment: .leading)
                            Text("状态").frame(width: 54, alignment: .leading)
                            Text("HTTP").frame(width: 44, alignment: .trailing)
                            Text("延迟").frame(width: 64, alignment: .trailing)
                            Text("详情").frame(maxWidth: .infinity, alignment: .leading)
                        }
                        .font(DS.fontTableHeader)
                        .foregroundStyle(DS.muted)
                        .padding(.horizontal, 10)
                        .frame(height: 28)
                        .background(DS.surfaceSubtle)

                        Rectangle().fill(DS.line).frame(height: 1)

                        ForEach(Array(q.items.enumerated()), id: \.offset) { idx, item in
                            HStack(alignment: .top, spacing: 8) {
                                Text(verbatim: item.target)
                                    .font(DS.fontPriorityMeta).monospacedDigit()
                                    .foregroundStyle(DS.ink)
                                    .frame(width: 112, alignment: .leading)

                                let isPass = item.status == "pass"
                                let isFail = item.status == "fail" || item.status == "failed"
                                Text(Self.qualityTargetLabels[item.status] ?? item.status)
                                    .font(DS.fontResetTimeSemibold)
                                    .foregroundStyle(isPass ? DS.good : (isFail ? DS.bad : DS.warn))
                                    .padding(.horizontal, 5)
                                    .padding(.vertical, 1)
                                    .background(isPass ? DS.goodBg : (isFail ? DS.badBg : DS.warnBg))
                                    .clipShape(RoundedRectangle(cornerRadius: DS.badgeRadius))
                                    .frame(width: 54, alignment: .leading)

                                Text(item.http_status.map(String.init) ?? "—")
                                    .font(DS.fontPriorityMeta).monospacedDigit()
                                    .foregroundStyle(DS.muted)
                                    .frame(width: 44, alignment: .trailing)

                                Text(item.latency_ms.map { "\(Int($0.rounded())) ms" } ?? "—")
                                    .font(DS.fontResetTime)
                                    .monospacedDigit()
                                    .foregroundStyle(DS.muted)
                                    .frame(width: 64, alignment: .trailing)

                                SwiftUI.Group {
                                    if item.message.isEmpty {
                                        Text("—")
                                            .font(DS.fontCompact)
                                            .foregroundStyle(DS.muted)
                                    } else {
                                        DiagnosticTextView(text: item.message)
                                    }
                                }
                                .frame(maxWidth: .infinity, alignment: .leading)
                            }
                            .padding(.horizontal, 10)
                            .padding(.vertical, 7)

                            if idx < q.items.count - 1 {
                                Rectangle().fill(DS.line).frame(height: 1)
                            }
                        }
                    }
                    .overlay(RoundedRectangle(cornerRadius: DS.insetRadius).strokeBorder(DS.line, lineWidth: 1))
                    .clipShape(RoundedRectangle(cornerRadius: DS.insetRadius))
                }
            } footer: {
                Spacer()
                Button("关闭", action: dismiss).buttonStyle(LinearButtonStyle(variant: .secondary))
            }
            .sub2opsDialogFocus(onEscape: dismiss)

        case .credentials(let row):
            ProxyCredentialsSheet(row: row, store: store, onCopied: { messageText = "已复制认证地址" }, onClose: dismiss)

        case .accounts(let row):
            ProxyAccountsSheet(row: row, store: store, onClose: dismiss)

        case .results(let title, let rows):
            LinearModalCard(title: title, width: 500, onClose: dismiss) {
                LinearBoundedScrollView(maxHeight: 240) {
                    VStack(alignment: .leading, spacing: 8) {
                        ForEach(Array(rows.enumerated()), id: \.offset) { _, r in
                            VStack(alignment: .leading, spacing: 3) {
                                Text(r.name).font(DS.fontCompactSemibold).foregroundStyle(DS.ink)
                                if r.ok {
                                    Text(r.message)
                                        .font(DS.fontResetTime)
                                        .foregroundStyle(DS.good)
                                } else {
                                    DiagnosticTextView(text: r.message)
                                }
                            }
                            .frame(maxWidth: .infinity, alignment: .leading)
                        }
                    }
                }
            } footer: {
                Spacer()
                Button("关闭", action: dismiss).buttonStyle(LinearButtonStyle(variant: .secondary))
            }
            .sub2opsDialogFocus(onEscape: dismiss)
        }
    }
}

// MARK: - Dialogs with requests of their own

struct ProxyDeleteSheet: View {
    let rows: [ProxyManagedRow]
    let store: AppStore
    /// Closes the dialog once the IPs are deleted, or returns why they were not.
    let onDelete: @MainActor () async -> String?
    let onClose: () -> Void
    @State private var deleting = false
    @State private var errorText = ""

    var body: some View {
        LinearModalCard(title: "删除 \(rows.count) 个 IP", width: 440, closeDisabled: deleting, onClose: onClose) {
            Text("确认删除以下 IP？有关联账号或被用作备用代理的项目将由上游拒绝删除。")
                .font(DS.fontBody)
                .foregroundStyle(DS.ink)
                .fixedSize(horizontal: false, vertical: true)
            LinearBoundedScrollView(maxHeight: 200) {
                VStack(alignment: .leading, spacing: 4) {
                    ForEach(rows) { r in
                        HStack(spacing: 6) {
                            Text(r.name).font(DS.fontCompactSemibold).foregroundStyle(DS.ink)
                            Text("#\(r.id)").font(DS.fontPriorityMeta).monospacedDigit().foregroundStyle(DS.muted)
                        }
                    }
                }
                .frame(maxWidth: .infinity, alignment: .leading)
            }
            if !errorText.isEmpty {
                Text(errorText).font(DS.fontCompact).foregroundStyle(DS.bad)
            }
        } footer: {
            Spacer()
            Button("取消", action: onClose)
                .buttonStyle(LinearButtonStyle(variant: .secondary))
                .disabled(deleting)
            Button(deleting ? "删除中…" : "删除") {
                Task { await confirm() }
            }
            .buttonStyle(LinearButtonStyle(variant: .solidDanger))
            .disabled(deleting || !store.state.online)
        }
        .sub2opsDialogFocus(canBackdropDismiss: !deleting, onEscape: { if !deleting { onClose() } })
    }

    private func confirm() async {
        guard !deleting else { return }
        deleting = true
        errorText = ""
        errorText = await onDelete() ?? ""
        deleting = false
    }
}

/// What a dialog that is already open reads. The reply lives and goes with that dialog, so it
/// cannot land in one opened later, and one for a connection that is gone is dropped.
@MainActor
@Observable
final class ProxyDialogReader<Value: Decodable & Sendable> {
    private(set) var value: Value?
    private(set) var errorText = ""

    func read(_ path: String, store: AppStore) async {
        let capturedKey = store.connectionKey
        errorText = ""
        do {
            let reply: Value = try await RustBridge.shared.api("GET", path)
            guard !Task.isCancelled, store.connectionKey == capturedKey else { return }
            value = reply
        } catch {
            guard !Task.isCancelled, store.connectionKey == capturedKey else { return }
            errorText = error.localizedDescription
        }
    }
}

/// Stands in for the content of a dialog until it has been read.
private struct ProxyDialogReadState: View {
    let errorText: String
    let retry: () -> Void

    var body: some View {
        HStack(spacing: 8) {
            if errorText.isEmpty {
                ProgressView().controlSize(.small)
                Text("正在读取…").font(DS.fontCompact).foregroundStyle(DS.muted)
            } else {
                Text(errorText).font(DS.fontCompact).foregroundStyle(DS.bad)
                Button("重试", action: retry)
                    .buttonStyle(LinearButtonStyle(variant: .secondary, compact: true))
            }
        }
    }
}

/// The login of an IP. It is held by this dialog alone and goes with it, also when the connection drops.
struct ProxyCredentialsSheet: View {
    let row: ProxyManagedRow
    let store: AppStore
    let onCopied: () -> Void
    let onClose: () -> Void
    @State private var reader = ProxyDialogReader<ProxyCredentialsDTO>()
    @State private var attempt = 0

    var body: some View {
        LinearModalCard(title: "认证凭据", subtitle: row.name, width: 480, onClose: onClose) {
            if let login = reader.value {
                Text(verbatim: row.fullURL(credentials: login))
                    .font(DS.fontMono12)
                    .foregroundStyle(DS.ink)
                    .textSelection(.enabled)
                    .padding(10)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .background(DS.surfaceSubtle)
                    .clipShape(RoundedRectangle(cornerRadius: DS.insetRadius))
            } else {
                ProxyDialogReadState(errorText: reader.errorText, retry: { attempt += 1 })
            }
        } footer: {
            Button("复制完整地址") {
                guard let login = reader.value else { return }
                NSPasteboard.general.clearContents()
                NSPasteboard.general.setString(row.fullURL(credentials: login), forType: .string)
                onCopied()
                onClose()
            }
            .buttonStyle(LinearButtonStyle(variant: .secondary))
            .disabled(reader.value == nil)
            Spacer()
            Button("关闭", action: onClose).buttonStyle(LinearButtonStyle(variant: .primary))
        }
        .sub2opsDialogFocus(onEscape: onClose)
        .task(id: attempt) { await reader.read("/proxy-management/\(row.id)/credentials", store: store) }
        .onChange(of: store.state.online, initial: true) { _, online in
            if !online { onClose() }
        }
    }
}

struct ProxyAccountsSheet: View {
    let row: ProxyManagedRow
    let store: AppStore
    let onClose: () -> Void
    @State private var reader = ProxyDialogReader<[AccountIdentity]>()
    @State private var attempt = 0

    var body: some View {
        LinearModalCard(
            title: "关联账号",
            subtitle: reader.value.map { "\(row.name) · \($0.count) 个账号" } ?? row.name,
            width: 460,
            onClose: onClose
        ) {
            if let accounts = reader.value {
                if accounts.isEmpty {
                    Text("当前无关联账号").font(DS.fontCompact).foregroundStyle(DS.muted)
                } else {
                    LinearBoundedScrollView(maxHeight: 220) {
                        VStack(alignment: .leading, spacing: 6) {
                            ForEach(accounts) { acc in
                                HStack {
                                    Text(acc.name).font(DS.fontCompactSemibold).foregroundStyle(DS.ink)
                                    Text("#\(acc.id)").font(DS.fontPriorityMeta).monospacedDigit().foregroundStyle(DS.muted)
                                    Spacer()
                                    Text("\(PlatformMeta.priorityName(acc.platform)) · \(PlatformMeta.typeLabel(acc.type))").font(DS.fontResetTime).foregroundStyle(DS.muted)
                                }
                            }
                        }
                    }
                }
            } else {
                ProxyDialogReadState(errorText: reader.errorText, retry: { attempt += 1 })
            }
        } footer: {
            Spacer()
            Button("关闭", action: onClose).buttonStyle(LinearButtonStyle(variant: .secondary))
        }
        .sub2opsDialogFocus(onEscape: onClose)
        .task(id: attempt) { await reader.read("/proxy-management/\(row.id)/accounts", store: store) }
    }
}
