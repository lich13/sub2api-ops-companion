import Foundation

public typealias OpsError = OpsErrorRecord
public typealias Recovery = RecoveryRecord
public typealias Snapshot = SnapshotRecord

public struct CursorPage<Item: Codable & Sendable & Equatable, Cursor: Codable & Sendable & Equatable>: Codable, Sendable, Equatable {
    public var items: [Item]
    public var next_cursor: Cursor?

    public init(items: [Item], next_cursor: Cursor? = nil) {
        self.items = items
        self.next_cursor = next_cursor
    }
}

extension OpsErrorRecord: Identifiable {
    public var recordId: Int { id ?? 0 }
    public var accountNameText: String { account_name ?? "" }
    public var groupNameText: String { group_name ?? "" }
    public var modelText: String { model ?? "" }
    public var requestedModelText: String { requested_model ?? "" }
    public var upstreamModelText: String { upstream_model ?? "" }
    public var statusCodeValue: Int { status_code ?? 0 }
    public var providerErrorCodeText: String { provider_error_code ?? "" }
    public var messageText: String { message ?? "" }
    public var requestIdText: String { request_id ?? "" }
    public var isResolved: Bool { resolved ?? false }
}

/// Labels shared by the event error rows and the error detail drawer, mirroring
/// `errorRow`, `errorState` and the `.drawer` detail in `desktop/src/main.tsx`.
extension OpsErrorRecord {
    private static func firstNonEmpty(_ values: String?...) -> String? {
        values.lazy.compactMap { $0 }.first { !$0.isEmpty }
    }

    public var statusCodeLabel: String {
        if let code = upstream_status_code, code != 0 { return String(code) }
        if let code = status_code, code != 0 { return String(code) }
        return "ERR"
    }

    public var accountTitle: String {
        if !accountNameText.isEmpty { return accountNameText }
        if let accountId = account_id, accountId != 0 { return "账号 #\(accountId)" }
        return "未关联账号"
    }

    public var eventModelLabel: String {
        Self.firstNonEmpty(requested_model, model) ?? "未知模型"
    }

    public var eventSummary: String {
        Self.firstNonEmpty(provider_error_code, message) ?? "查看错误详情"
    }

    /// "当前" only while this is the account's latest error and no success followed it.
    public func eventStateLabel(account: Account?) -> String {
        if let account, let errorId = id, account.last_error_id == errorId,
           !isResolved, !account.isSuccessAfterError {
            return "当前"
        }
        return isResolved ? "已解决" : "历史"
    }

    public var sourceLabel: String { Self.firstNonEmpty(error_source, error_owner) ?? "未知" }
    public var phaseLabel: String { Self.firstNonEmpty(error_phase) ?? "未知" }
    public var detailContent: String { Self.firstNonEmpty(content, message) ?? "没有额外错误内容" }

    public var clueLabel: String? {
        guard let notification else { return nil }
        if notification.status == "suppressed" {
            return notification.reason == "degradation_mark" ? "降智标记静默" : "已抑制"
        }
        let labels = [
            "delivered": "历史预警已推送",
            "retired": "历史预警已停发",
            "clue": "已采集",
            "testing": "检测中",
            "ignored": "已忽略",
            "failed": "检测未完成",
            "confirmed": "已确认降智",
            "unavailable": "状态暂不可读取",
        ]
        return labels[notification.status] ?? "—"
    }

    public var dispositionLabel: String? {
        guard let disposition_notification else { return nil }
        let labels = [
            "delivered": "已推送",
            "queued": "待推送",
            "retry": "待重试",
            "suppressed": "已取消",
            "failed": "投递失败",
        ]
        return labels[disposition_notification.status] ?? "—"
    }
}

extension RecoveryRecord: Identifiable {
    public var recordId: Int { id ?? 0 }
    public var accountNameText: String { account_name ?? "" }
    public var modelIdText: String { model_id ?? "" }
}

extension SnapshotRecord {
    public init(
        observed_at: String,
        accounts: [AccountRecord] = [],
        groups: [GroupRecord] = [],
        errors: [OpsErrorRecord] = [],
        recoveries: [RecoveryRecord] = []
    ) {
        self.init(
            observed_at: observed_at,
            accounts: accounts,
            groups: groups,
            errors: errors,
            recoveries: recoveries,
            schema_version: nil
        )
    }
}
