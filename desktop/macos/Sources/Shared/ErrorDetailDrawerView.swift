import AppKit
import SwiftUI

/// Matches right-side `.drawer` error detail in `desktop/src/main.tsx` (including DegradationMark action per DESIGN.md line 45).
public struct ErrorDetailDrawerView: View {
    public let error: OpsError?
    public let busy: Bool
    public var account: Account?
    public var store: AppStore?
    public let onClose: () -> Void

    public init(
        error: OpsError?,
        busy: Bool,
        account: Account? = nil,
        store: AppStore? = nil,
        onClose: @escaping () -> Void
    ) {
        self.error = error
        self.busy = busy
        self.account = account
        self.store = store
        self.onClose = onClose
    }

    public var body: some View {
        LinearDrawer(closeLabel: "关闭错误详情", onClose: onClose) {
            VStack(alignment: .leading, spacing: 3) {
                Text(error.map { "HTTP \($0.upstream_status_code ?? $0.statusCodeValue) · 错误详情" } ?? "错误详情")
                    .font(DS.fontPriorityMeta)
                    .monospacedDigit()
                    .foregroundStyle(DS.muted)
                Text(error?.accountNameText.isEmpty == false ? error!.accountNameText : (error?.account_id.map { "账号 #\($0)" } ?? "读取中…"))
                    .font(DS.fontDialogTitle)
                    .foregroundStyle(DS.ink)
            }
            if let account, let store, account.platform == "openai", ["oauth", "apikey"].contains(account.type) {
                let marked = account.degradation_mark?.marked == true
                Spacer(minLength: 8)
                Button(marked ? "取消标记" : "标记降智") {
                    Task { await DegradationMarkActions.toggle(account: account, store: store) }
                }
                .buttonStyle(LinearButtonStyle(variant: .secondary, compact: true))
                .disabled(!store.state.online || (account.degradation_mark?.version ?? "").isEmpty)
            }
        } content: {
            if busy && error == nil {
                HStack(spacing: 8) {
                    ProgressView().controlSize(.small)
                    Text("正在读取错误原文…")
                        .font(DS.fontCompact)
                        .foregroundStyle(DS.muted)
                }
            } else if let error {
                VStack(alignment: .leading, spacing: 18) {
                    HStack(alignment: .top, spacing: 10) {
                        Image(systemName: "exclamationmark.circle")
                            .font(DS.iconFont(15, weight: .semibold))
                            .foregroundStyle(DS.bad)
                            .padding(.top, 1)
                        VStack(alignment: .leading, spacing: 5) {
                            Text(verbatim: error.providerErrorCodeText.isEmpty ? "HTTP \(error.upstream_status_code ?? error.statusCodeValue)" : error.providerErrorCodeText)
                                .font(DS.fontBodySemibold)
                                .foregroundStyle(DS.bad)
                            if !error.messageText.isEmpty {
                                Text(verbatim: error.messageText)
                                    .font(DS.fontCompact)
                                    .foregroundStyle(DS.bad)
                                    .textSelection(.enabled)
                            }
                        }
                        Spacer(minLength: 0)
                    }
                    .padding(14)
                    .background(DS.badBg)
                    .clipShape(RoundedRectangle(cornerRadius: DS.panelRadius))

                    VStack(alignment: .leading, spacing: 10) {
                        metaRow("发生时间", value: BeijingTime.fullTime(error.created_at))
                        metaRow("关联账号", value: error.accountNameText.isEmpty ? (error.account_id.map { "#\($0)" } ?? "—") : "\(error.accountNameText)\(error.account_id.map { " #\($0)" } ?? "")")
                        metaRow("所属分组", value: error.groupNameText.isEmpty ? (error.group_id.map { "#\($0)" } ?? "—") : "\(error.groupNameText)\(error.group_id.map { " #\($0)" } ?? "")")
                        metaRow("HTTP 状态", value: Self.httpStatusText(upstream: error.upstream_status_code, status: error.status_code))
                        metaRow("请求模型", value: error.requestedModelText.isEmpty ? (error.modelText.isEmpty ? "—" : error.modelText) : error.requestedModelText, code: true)
                        metaRow("上游模型", value: error.upstreamModelText.isEmpty ? "未知" : error.upstreamModelText, code: !error.upstreamModelText.isEmpty)
                        metaRow("来源", value: error.sourceLabel)
                        metaRow("阶段", value: error.phaseLabel)
                        if !error.requestIdText.isEmpty {
                            HStack(spacing: 10) {
                                Text("请求 ID")
                                    .font(DS.fontCompact)
                                    .foregroundStyle(DS.muted)
                                    .frame(width: 82, alignment: .leading)
                                LinearInlineCode(error.requestIdText)
                                    .lineLimit(1)
                                    .truncationMode(.middle)
                                LinearCopyIconButton(value: error.requestIdText, label: "复制请求 ID")
                                Spacer(minLength: 0)
                            }
                        }
                        if let clue = error.clueLabel {
                            metaRow("检测线索", value: clue)
                        }
                        if let disposition = error.dispositionLabel {
                            metaRow("处置通知", value: disposition)
                        }
                    }

                    let content = error.detailContent
                    let hasContent = !(error.content ?? "").isEmpty || !error.messageText.isEmpty
                    VStack(alignment: .leading, spacing: 6) {
                        HStack(spacing: 8) {
                            Text("错误内容")
                                .font(DS.fontCompactSemibold)
                                .foregroundStyle(DS.ink)
                            Spacer()
                            if error.content_limited == true {
                                Text("内容已截断")
                                    .font(DS.fontResetTime)
                                    .foregroundStyle(DS.warn)
                            }
                            if hasContent {
                                LinearCopyIconButton(value: content, label: "复制错误内容")
                            }
                        }
                        Text(verbatim: content)
                            .font(DS.fontMono11)
                            .foregroundStyle(hasContent ? DS.ink : DS.muted)
                            .textSelection(.enabled)
                            .fixedSize(horizontal: false, vertical: true)
                            .frame(maxWidth: .infinity, alignment: .leading)
                            .padding(10)
                            .background(DS.surfaceSubtle)
                            .clipShape(RoundedRectangle(cornerRadius: DS.insetRadius))
                            .overlay(RoundedRectangle(cornerRadius: DS.insetRadius).stroke(DS.line, lineWidth: 1))
                    }

                    if let store {
                        HStack(spacing: 8) {
                            Text("账号近期错误")
                                .font(DS.fontCompactSemibold)
                                .foregroundStyle(DS.ink)
                            Spacer()
                            Button {
                                Self.showRecords(store: store)
                            } label: {
                                HStack(spacing: 3) {
                                    Text("查看记录")
                                    Image(systemName: "chevron.right")
                                        .font(DS.iconFont(10, weight: .semibold))
                                }
                            }
                            .buttonStyle(LinearButtonStyle(variant: .ghost, compact: true))
                        }
                    }
                }
            }
        }
    }

    /// `upstream_status_code || status_code || "未知"` from the web drawer.
    nonisolated static func httpStatusText(upstream: Int?, status: Int?) -> String {
        if let upstream, upstream != 0 { return String(upstream) }
        if let status, status != 0 { return String(status) }
        return "未知"
    }

    /// "查看记录" in the web drawer: switch to the events page and close the drawer.
    @MainActor
    static func showRecords(store: AppStore) {
        store.page = .events
        store.closeDetail()
    }

    private func metaRow(_ label: String, value: String, code: Bool = false) -> some View {
        HStack(alignment: .firstTextBaseline, spacing: 10) {
            Text(label)
                .font(DS.fontCompact)
                .foregroundStyle(DS.muted)
                .frame(width: 82, alignment: .leading)
            if code && value != "—" {
                LinearInlineCode(value)
                    .textSelection(.enabled)
            } else {
                Text(verbatim: value)
                    .font(DS.fontCompactMedium)
                    .monospacedDigit()
                    .foregroundStyle(DS.ink)
                    .textSelection(.enabled)
            }
            Spacer(minLength: 0)
        }
    }
}
