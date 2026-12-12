import Foundation
import Testing
@testable import Sub2OpsMacOS

extension Sub2OpsMacOSTestRoot {
@Suite("Account status parity", .serialized)
struct AccountStatusParityTests {
    private static let rateLimit = AccountBlockerRecord(
        code: "rate_limit_reset_at",
        label: "限流中",
        until: "2026-12-12T10:00:00Z"
    )

    @Test("Status label lists every blocker and falls back to 暂不可调度")
    func statusLabelListsEveryBlocker() {
        let ready = Account(id: 1, name: "A", available: true)
        #expect(AccountStatusView.statusLabel(ready) == "可调度")

        let both = Account(
            id: 2,
            name: "B",
            available: false,
            blockers: [
                Self.rateLimit,
                AccountBlockerRecord(code: "schedulable", label: "调度关闭", until: nil),
            ]
        )
        #expect(AccountStatusView.statusLabel(both) == "限流中 / 调度关闭")

        let none = Account(id: 3, name: "C", status: "error", available: false)
        #expect(AccountStatusView.statusLabel(none) == "暂不可调度")
    }

    @Test("Rate-limit reason and 429 entry need a 429 with no later success")
    func rateLimitReasonAnd429Entry() {
        let limited = Account(
            id: 4,
            name: "D",
            available: false,
            blockers: [Self.rateLimit],
            last_error_at: "2026-12-12T01:02:03Z",
            last_error_id: 71,
            last_error_status: 429,
            error_message: "Too Many Requests"
        )
        #expect(AccountStatusView.showsRecentRateError(limited))
        #expect(AccountStatusView.rateLimitReason(limited)
            == "限流中；最近上游错误：HTTP 429 · 12-12 09:02:03；Too Many Requests")

        let recovered = Account(
            id: 5,
            name: "E",
            available: false,
            blockers: [Self.rateLimit],
            last_error_id: 72,
            last_error_status: 429,
            error_message: "Too Many Requests",
            success_after_error: true
        )
        #expect(!AccountStatusView.showsRecentRateError(recovered))
        #expect(AccountStatusView.rateLimitReason(recovered) == "限流中")

        let otherStatus = Account(
            id: 6,
            name: "F",
            available: false,
            blockers: [Self.rateLimit],
            last_error_id: 73,
            last_error_status: 500
        )
        #expect(!AccountStatusView.showsRecentRateError(otherStatus))

        let notLimited = Account(id: 7, name: "G", available: false, last_error_id: 74, last_error_status: 429)
        #expect(!AccountStatusView.showsRecentRateError(notLimited))
    }

    @Test("Rate-limit countdown reports unknown and elapsed times")
    func rateLimitCountdownFallbacks() {
        let now = Date(timeIntervalSince1970: 1_700_000_000)
        #expect(AccountStatusView.rateLimitRemaining(until: nil, now: now) == "时间未知")
        #expect(AccountStatusView.rateLimitRemaining(until: "not-a-time", now: now) == "时间未知")
        #expect(AccountStatusView.rateLimitRemaining(until: "2023-11-14T22:13:20Z", now: now) == "等待状态刷新")
        #expect(AccountStatusView.rateLimitRemaining(until: "2023-11-14T22:23:20Z", now: now) == "10分0秒后自动解除")
    }

    @Test("Recent error label prefers code, then status, then 上游错误")
    func recentErrorLabelFallback() {
        #expect(AccountsPageView.recentErrorLabel(Account(id: 1, name: "A", last_error_id: 1, last_error_code: "invalid_grant", last_error_status: 401)) == "invalid_grant")
        #expect(AccountsPageView.recentErrorLabel(Account(id: 2, name: "B", last_error_id: 2, last_error_code: "", last_error_status: 403)) == "HTTP 403")
        #expect(AccountsPageView.recentErrorLabel(Account(id: 3, name: "C", last_error_id: 3)) == "上游错误")
    }

    @Test("Pending badge flags confirmation before counting open work")
    func pendingBadgeLabel() {
        let queued = Operation(id: "op-1", account_id: 9, account_name: "A", action: "test", status: "queued")
        let running = Operation(id: "op-2", account_id: 9, account_name: "A", action: "proxy", status: "running")
        let confirm = Operation(id: "op-3", account_id: 9, account_name: "A", action: "proxy", status: "needs_confirmation")
        let repeatConfirm = Operation(
            id: "op-4",
            account_id: 9,
            account_name: "A",
            action: "test",
            status: "queued",
            repeat_mode: "quota_cycle",
            repeat_state: "needs_confirmation"
        )
        #expect(AccountsPageView.pendingBadgeLabel([]) == nil)
        #expect(AccountsPageView.pendingBadgeLabel([queued, running]) == "2 项待办")
        #expect(AccountsPageView.pendingBadgeLabel([queued, confirm]) == "操作需确认")
        #expect(AccountsPageView.pendingBadgeLabel([repeatConfirm]) == "操作需确认")
    }

    @Test("Scheduling parameters accept the server ranges and only explicit verification")
    func schedulingParameterRangesAndVerification() throws {
        func parsed(_ raw: String, _ action: String) -> Int? {
            try? SchedulingParametersView.parseParameter(raw, action: action).get()
        }
        #expect(parsed("10000", "load_factor") == 10_000)
        #expect(parsed("10001", "load_factor") == nil)
        #expect(parsed(" 2147483647 ", "concurrency") == 2_147_483_647)
        #expect(parsed("2147483648", "concurrency") == nil)
        #expect(parsed("0", "concurrency") == nil)
        #expect(parsed("+5", "concurrency") == nil)
        if case .failure(let error) = SchedulingParametersView.parseParameter("abc", action: "load_factor") {
            #expect(error.message == "负载因子必须是 1–10000 的整数")
        } else {
            Issue.record("non-numeric input must be rejected")
        }

        func receipt(_ json: String) throws -> OperationReceipt {
            try JSONDecoder().decode(OperationReceipt.self, from: Data(json.utf8))
        }
        #expect(SchedulingParametersView.unconfirmedWriteError(try receipt(#"{"verified":true}"#), action: "concurrency") == nil)
        #expect(SchedulingParametersView.unconfirmedWriteError(try receipt(#"{"verified":false}"#), action: "concurrency")?.message == "并发写入未确认，请刷新核对")
        #expect(SchedulingParametersView.unconfirmedWriteError(try receipt("{}"), action: "load_factor")?.message == "负载因子写入未确认，请刷新核对")
        #expect(SchedulingParametersView.unconfirmedWriteError(nil, action: "load_factor") != nil)
    }
}
}
