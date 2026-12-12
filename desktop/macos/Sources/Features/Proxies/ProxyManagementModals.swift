import AppKit
import SwiftUI
import UniformTypeIdentifiers

extension ProxyManagementTabView {
    @discardableResult
    func presentModal(_ kind: ModalKind) -> UInt64 {
        let backdropGuard = ModalBackdropGuard()
        return store.presentWindowModal(onBackdrop: {
            backdropGuard.attemptDismiss(defaultClose: { store.dismissWindowModal() })
        }) {
            modalView(kind, dismiss: { store.dismissWindowModal() })
                .environment(\.modalBackdropGuard, backdropGuard)
        }
    }

    func dismissCurrentModal() {
        store.dismissWindowModal()
    }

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
            let deleting = !busyLabel.isEmpty
            LinearModalCard(title: "删除 \(rows.count) 个 IP", width: 440, closeDisabled: deleting, onClose: dismiss) {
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
            } footer: {
                Spacer()
                Button("取消", action: dismiss)
                    .buttonStyle(LinearButtonStyle(variant: .secondary))
                    .disabled(deleting)
                Button("删除") {
                    Task { await deleteRows(rows) }
                }
                .buttonStyle(LinearButtonStyle(variant: .solidDanger))
                .disabled(deleting || !online)
            }
            .sub2opsDialogFocus(canBackdropDismiss: !deleting, onEscape: { if !deleting { dismiss() } })

        case .confirmExport(let selectedCount):
            LinearModalCard(title: "导出 IP", width: 440, onClose: dismiss) {
                Text("导出\(selectedCount > 0 ? "所选 \(selectedCount) 个 IP" : "当前筛选结果")。文件包含代理认证信息。")
                    .font(DS.fontBody)
                    .foregroundStyle(DS.ink)
                    .fixedSize(horizontal: false, vertical: true)
            } footer: {
                Spacer()
                Button("取消", action: dismiss)
                    .buttonStyle(LinearButtonStyle(variant: .secondary))
                Button("选择保存位置") {
                    dismiss()
                    Task { await exportJSON() }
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

        case .credentials(let row, let cred):
            LinearModalCard(title: "认证凭据", subtitle: row.name, width: 480, onClose: dismiss) {
                Text(verbatim: row.fullURL(credentials: cred))
                    .font(DS.fontMono12)
                    .foregroundStyle(DS.ink)
                    .textSelection(.enabled)
                    .padding(10)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .background(DS.surfaceSubtle)
                    .clipShape(RoundedRectangle(cornerRadius: DS.insetRadius))
            } footer: {
                Button("复制完整地址") {
                    NSPasteboard.general.clearContents()
                    NSPasteboard.general.setString(row.fullURL(credentials: cred), forType: .string)
                    messageText = "已复制认证地址"
                    dismiss()
                }
                .buttonStyle(LinearButtonStyle(variant: .secondary))
                Spacer()
                Button("关闭", action: dismiss).buttonStyle(LinearButtonStyle(variant: .primary))
            }
            .sub2opsDialogFocus(onEscape: dismiss)

        case .accounts(let row, let list):
            LinearModalCard(title: "关联账号", subtitle: "\(row.name) · \(list.count) 个账号", width: 460, onClose: dismiss) {
                if list.isEmpty {
                    Text("当前无关联账号").font(DS.fontCompact).foregroundStyle(DS.muted)
                } else {
                    LinearBoundedScrollView(maxHeight: 220) {
                        VStack(alignment: .leading, spacing: 6) {
                            ForEach(list) { acc in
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
            } footer: {
                Spacer()
                Button("关闭", action: dismiss).buttonStyle(LinearButtonStyle(variant: .secondary))
            }
            .sub2opsDialogFocus(onEscape: dismiss)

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
