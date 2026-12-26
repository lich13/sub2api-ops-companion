import SwiftUI

/// 管理 › 运行状态: sync health, account check, pending deletions, full reconciliation and the
/// upstream sources with the last credential read (`settlement.status`).
/// Web reference: `OperationStatus` in `Operations.tsx` and `UpstreamSources.tsx`.
public struct SettlementOperationStatusView: View {
    @Bindable public var store: AppStore
    public var settlement: SettlementStore
    /// False while the block is hidden behind another tab or page, or the connection is offline.
    public var active: Bool

    /// Shared reads this block shows; the page shell re-reads them while the block is visible.
    public nonisolated static let resources: Set<SettlementStore.Resource> = [.status]

    @State private var idleExpanded = false

    public init(store: AppStore, settlement: SettlementStore, active: Bool) {
        self.store = store
        self.settlement = settlement
        self.active = active
    }

    public var body: some View {
        SettlementResourceView(settlement: settlement, resources: Self.resources, active: active) {
            if let status = settlement.status {
                VStack(alignment: .leading, spacing: 18) {
                    syncSection(status)
                    if let sources = status.upstream_sources {
                        sourcesSection(sources, companion: status.upstream_companion)
                    }
                }
            }
        }
    }

    // MARK: - Sync

    private func syncSection(_ status: SettlementOperationStatus) -> some View {
        VStack(alignment: .leading, spacing: 10) {
            HStack(alignment: .top, spacing: 16) {
                ForEach(Self.syncFacts(status), id: \.label) { fact in
                    VStack(alignment: .leading, spacing: 4) {
                        Text(fact.label)
                            .font(DS.fontCompact)
                            .foregroundStyle(DS.muted)
                        Text(fact.value)
                            .font(DS.fontBodyMedium)
                            .monospacedDigit()
                            .foregroundStyle(fact.warns ? DS.bad : DS.ink)
                    }
                    .frame(maxWidth: .infinity, alignment: .leading)
                }
            }
            .padding(14)
            .linearSurface(.flat, radius: DS.cardRadius, background: DS.surface)
            ForEach(Self.alerts(status), id: \.self) { SettlementManageNotice(text: $0) }
        }
    }

    nonisolated static func syncFacts(_ status: SettlementOperationStatus) -> [SettlementManageFact] {
        func fact(_ label: String, error: String?, failed: String, time: String?, empty: String) -> SettlementManageFact {
            guard error?.isEmpty ?? true else { return SettlementManageFact(label: label, value: failed, warns: true) }
            return SettlementManageFact(label: label, value: SettlementFormat.time(time, empty: empty))
        }
        var facts = [
            fact("消费同步", error: status.sync_error, failed: "同步异常", time: status.last_sync, empty: "尚未同步"),
            fact(
                "账号核对",
                error: status.accounts.error,
                failed: "核对异常",
                time: status.accounts.checked_at,
                empty: "尚未核对"
            ),
            SettlementManageFact(label: "待处理删除", value: "\(status.pending_deletions)"),
        ]
        if let checkpoint = status.checkpoint {
            facts.append(SettlementManageFact(
                label: "全量对账",
                value: SettlementFormat.time(checkpoint.last_reconciled, empty: "尚未对账")
            ))
        }
        return facts
    }

    /// Sync and account check errors; the same message is shown once.
    nonisolated static func alerts(_ status: SettlementOperationStatus) -> [String] {
        let sync = status.sync_error ?? ""
        let accounts = status.accounts.error ?? ""
        return (sync == accounts ? [sync] : [sync, accounts]).filter { !$0.isEmpty }
    }

    // MARK: - Upstream sources

    private func sourcesSection(
        _ sources: [SettlementUpstreamSource],
        companion: SettlementUpstreamCompanion?
    ) -> some View {
        let used = sources.filter(Self.isInUse)
        let idle = sources.filter { !Self.isInUse($0) }
        return VStack(alignment: .leading, spacing: 10) {
            HStack(alignment: .firstTextBaseline, spacing: 10) {
                Text("上游来源").font(DS.fontSectionTitle).foregroundStyle(DS.ink)
                if let companion {
                    let state = Self.companionFact(companion)
                    if state.warns {
                        SettlementManageNotice(text: "\(state.label) \(state.value)", tone: DS.warn)
                    } else {
                        SettlementManageFacts(facts: [state])
                    }
                }
            }
            SettlementManageList(
                items: used,
                emptyText: sources.isEmpty ? "尚未识别到上游来源" : "没有使用中的上游来源"
            ) { usedRow($0) }
            if !idle.isEmpty {
                Button {
                    idleExpanded.toggle()
                } label: {
                    HStack(spacing: 5) {
                        Text("未启用 · \(idle.count) 个")
                            .font(DS.fontCompactSemibold)
                            .monospacedDigit()
                            .foregroundStyle(DS.muted)
                        Image(systemName: idleExpanded ? "chevron.down" : "chevron.right")
                            .font(DS.iconFont(10, weight: .semibold))
                            .foregroundStyle(DS.muted)
                    }
                    .frame(height: DS.controlHeightDense)
                }
                .buttonStyle(.linearPlain)
                .accessibilityValue(idleExpanded ? "已展开" : "已折叠")
                if idleExpanded {
                    SettlementManageList(items: idle, emptyText: "") { idleRow($0) }
                }
            }
        }
    }

    private func usedRow(_ source: SettlementUpstreamSource) -> some View {
        VStack(alignment: .leading, spacing: 7) {
            HStack(spacing: 8) {
                Text(verbatim: Self.name(source))
                    .font(DS.fontBodySemibold)
                    .foregroundStyle(DS.ink)
                    .lineLimit(1)
                HStack(spacing: 4) {
                    Image(systemName: Self.symbol(source.discovery)).font(DS.iconFont(10, weight: .semibold))
                    Text(SettlementFormat.upstreamDiscoveryLabel(source.discovery)).font(DS.fontCompactMedium)
                }
                .foregroundStyle(Self.tone(source.discovery))
                .accessibilityElement(children: .combine)
            }
            SettlementManageFacts(facts: Self.sourceFacts(source))
            if let error = source.discovery_error, !error.isEmpty {
                SettlementManageNotice(text: "识别：\(Self.errorLabel(error))", tone: DS.warn)
            }
            if let error = source.last_error_code, !error.isEmpty {
                SettlementManageNotice(text: "读取：\(Self.errorLabel(error))", tone: DS.warn)
            }
        }
    }

    /// A source that is not read shows only why; its last figures and errors no longer say anything.
    private func idleRow(_ source: SettlementUpstreamSource) -> some View {
        HStack(spacing: 10) {
            Text(verbatim: Self.name(source))
                .font(DS.fontCompactMedium)
                .foregroundStyle(DS.ink)
                .lineLimit(1)
            Text(verbatim: Self.idleReason(source))
                .font(DS.fontCompact)
                .foregroundStyle(DS.muted)
                .lineLimit(2)
            Spacer(minLength: 0)
        }
    }

    nonisolated static func name(_ source: SettlementUpstreamSource) -> String {
        guard let name = source.account_name, !name.isEmpty else { return "账号 #\(source.account_id)" }
        return name
    }

    /// Sources that are read, or that should be but could not be identified. Every other state,
    /// including ones this version does not know, is not in use.
    nonisolated static func isInUse(_ source: SettlementUpstreamSource) -> Bool {
        ["ok", "pending", "error"].contains(source.discovery)
    }

    private nonisolated static func symbol(_ discovery: String) -> String {
        switch discovery {
        case "ok": return "checkmark.circle"
        case "error": return "exclamationmark.triangle"
        default: return "clock"
        }
    }

    private nonisolated static func tone(_ discovery: String) -> Color {
        switch discovery {
        case "ok": return DS.good
        case "error": return DS.warn
        default: return DS.muted
        }
    }

    nonisolated static func idleReason(_ source: SettlementUpstreamSource) -> String {
        let state = SettlementFormat.upstreamDiscoveryLabel(source.discovery)
        guard let error = source.discovery_error, !error.isEmpty else { return state }
        return "\(state) · \(errorLabel(error))"
    }

    nonisolated static func sourceFacts(_ source: SettlementUpstreamSource) -> [SettlementManageFact] {
        var facts = [
            SettlementManageFact(label: "类型", value: SettlementFormat.upstreamKindLabel(source.kind)),
            SettlementManageFact(label: "凭据", value: authLabel(source)),
        ]
        func add(_ label: String, _ value: String) {
            facts.append(SettlementManageFact(label: label, value: value))
        }
        if let origin = source.origin { add("地址", origin) }
        if let kind = source.kind {
            add("覆盖", coverage(source))
            add("最后成功", SettlementFormat.time(source.last_success_at, empty: "尚未成功"))
            if kind == "sub2api_rate" {
                add("最新倍率", SettlementFormat.ratio(source.latest_rate))
                add("每日倍率", source.daily_days.map { "\($0) 天" } ?? SettlementFormat.placeholder)
            } else {
                add("最新记录", SettlementFormat.time(source.latest_record_at, empty: SettlementFormat.placeholder))
            }
        }
        if let checked = source.checked_at { add("识别于", SettlementFormat.time(checked)) }
        return facts
    }

    private nonisolated static func coverage(_ source: SettlementUpstreamSource) -> String {
        let all = source.covered_all?.value == true
        guard all || source.covered_from != nil else { return "尚未覆盖" }
        let from = all ? "全部历史" : SettlementFormat.time(source.covered_from)
        return "\(from) — \(SettlementFormat.time(source.covered_until, empty: SettlementFormat.placeholder))"
    }

    /// Only new-api sources read a consumption log, whose scope depends on the credential.
    private nonisolated static func authLabel(_ source: SettlementUpstreamSource) -> String {
        switch (source.kind, source.auth) {
        case ("new_api", "access_token"): return "访问令牌（含退款）"
        case ("new_api", "api_key"): return "API Key（仅消耗、最近 1000 笔）"
        default: return SettlementFormat.upstreamAuthLabel(source.auth)
        }
    }

    /// Outcome of the last round that read the account credentials and identified the upstreams.
    nonisolated static func companionFact(_ value: SettlementUpstreamCompanion) -> SettlementManageFact {
        let label = "自动识别"
        guard value.enabled else { return SettlementManageFact(label: label, value: "未启用") }
        if let error = value.last_error_code, !error.isEmpty {
            let time = value.last_attempt_at.map { "（\(SettlementFormat.time($0))）" } ?? ""
            return SettlementManageFact(label: label, value: "读取账号凭据失败：\(errorLabel(error))\(time)", warns: true)
        }
        guard let success = value.last_success_at else { return SettlementManageFact(label: label, value: "尚未读取") }
        let accounts = value.accounts.map { "，\($0) 个 API Key 账号" } ?? ""
        return SettlementManageFact(label: label, value: "\(SettlementFormat.time(success))\(accounts)")
    }

    /// Short error codes of `upstream.rs` and `upstream/discovery.rs`; an unknown code is shown as it is.
    nonisolated static func errorLabel(_ code: String) -> String {
        if let inner = suffix(of: code, after: "daily:") { return "每日汇总\(errorLabel(inner))" }
        if let inner = suffix(of: code, after: "token_rejected:") {
            return "访问令牌被拒绝（\(errorLabel(inner))），已改用 API Key"
        }
        switch code {
        case "timeout": return "请求超时"
        case "network": return "网络错误"
        case "http_401", "token_http_401": return "凭据无效 401"
        case "http_403", "token_http_403": return "无访问权限 403"
        case "http_404": return "接口不存在 404"
        case "http_429": return "请求过于频繁 429"
        case "http_4xx": return "请求被拒绝 4xx"
        case "http_5xx": return "上游服务错误 5xx"
        case "denied", "token_denied": return "未登录或无权限"
        case "too_large": return "响应内容过大"
        case "bad_json": return "响应格式无效"
        case "success_false": return "上游返回失败"
        case "bad_status": return "上游状态信息无效"
        case "missing_request_id": return "上游记录缺少请求标识"
        case "window_too_large": return "单个时间段的记录过多"
        case "incomplete_pages": return "分页记录不完整"
        case "credential_unreadable": return "凭据无法读取"
        case "invalid_base_url": return "上游地址无效"
        case "not_listed": return "账号已删除或缺少可用的地址与密钥"
        case "token_origin_changed": return "上游地址已更换，访问令牌需更新"
        default: return code
        }
    }

    private nonisolated static func suffix(of code: String, after prefix: String) -> String? {
        code.hasPrefix(prefix) ? String(code.dropFirst(prefix.count)) : nil
    }
}
