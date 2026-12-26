import Foundation
import os
@testable import Sub2OpsMacOS

/// Synthetic settlement data in the wire shapes the settlement service produces: raw SQLite
/// rows carry `0`/`1` flags and every column, computed fields carry JSON booleans.
/// All names, amounts and hosts are made up.
enum SettlementFixtures {
    // MARK: - Fragments

    static let shareUpstream = """
    {"user_id":2,"user_name":"成员乙","consumption":"12.500000","amount_fen":6250,"share":"0.6250000000","self_covered":false,"upstream_amount":"10.2000","estimated_amount":"0.5000","tool_amount":"0.1000","tool_count":2}
    """
    static let shareSelf = """
    {"user_id":10,"user_name":"成员甲","consumption":"7.500000","amount_fen":3750,"share":"0.3750000000","self_covered":true}
    """
    static let sharePending = """
    {"user_id":3,"user_name":"成员丙","consumption":"1.000000","amount_fen":null,"share":null,"pending":true,"self_covered":false}
    """

    static let upstream = """
    {"kind":"new_api","label":"上游甲","status":"partial","basis":"auto","auth":"access_token","available":true,"refunds_available":true,"covered_until":"2026-03-01T00:00:00.000000+00:00","matched_count":40,"matched_local_amount":"18.000000","matched_upstream_amount":"9.600000","unmatched_local_count":2,"unmatched_local_amount":"2.000000","upstream_only_count":1,"upstream_only_amount":"0.300000","refund_amount":"0.200000","over_refund_count":0,"tool_amount":"0.100000","tool_count":2,"daily_matched_count":null,"ratio":"0.5333"}
    """

    /// A `cycles` row as SQLite returns it.
    static func cycleRow(
        id: Int,
        account: Int,
        name: String,
        cost: String = "10000",
        status: String = "open",
        end: String = "null",
        settlement: String = "null",
        startConfirmed: Int = 1,
        startLocked: Int = 0,
        vendor: String = "null",
        vendorPeriod: String = "null",
        extra: String = ""
    ) -> String {
        """
        {"id":\(id),"account_id":\(account),"name":"\(name)","cost_fen":\(cost),"creditor_id":10,"start":"2026-02-01T00:00:00.000000+00:00","end":\(end),"status":"\(status)","version":3,"settlement_id":\(settlement),"start_mode":"exact","start_lower":null,"start_upper":null,"start_confirmed":\(startConfirmed),"start_confirmed_by":10,"start_confirmed_at":"2026-02-01T00:05:00.000000+00:00","start_source_usage_id":null,"renewed_from_cycle_id":null,"start_locked":\(startLocked),"start_anchor":null,"cost_kind":"exact","cost_source":"manual","bill_import_id":null,"bill_end":null,"bill_digest":null,"bill_allocation_mode":"proportional","billable_cost_fen":null,"vendor_id":\(vendor),"vendor_period_id":\(vendorPeriod),"manual_basis_id":null,"upstream_basis":"auto","bill_difference_confirmed":0\(extra)}
        """
    }

    static let openCycle = cycleRow(id: 2001, account: 101, name: "示例账号 A")
    static let groupCycle = cycleRow(
        id: 2004, account: 104, name: "示例账号 D", cost: "null", vendor: "7", vendorPeriod: "70"
    )

    /// A `vendor_periods` row; `members` are cycle rows.
    static let vendorPeriodRow = """
    {"id":70,"vendor_id":7,"name":"示例账号组","cost_fen":30000,"creditor_id":10,"start":"2026-02-01T00:00:00.000000+00:00","end":null,"status":"open","version":2,"start_mode":"exact","start_upper":null,"start_confirmed":1,"bill_import_id":null,"bill_end":null,"bill_digest":null,"bill_difference_confirmed":0,"manual_basis_id":null,"renewed_from_period_id":null,"created_at":"2026-02-01T00:00:00.000000+00:00","creditor_name":"成员甲","members":[\(cycleRow(id: 2004, account: 104, name: "示例账号 D", vendor: "7", vendorPeriod: "70", extra: #","account_deleted":0,"current_name":"示例账号 D""#))],"manual_basis":null}
    """

    /// The period as a calculation presents it: computed fields, real booleans.
    static let vendorPeriodView = """
    {"id":70,"vendor_id":7,"name":"示例账号组","version":2,"cost_fen":30000,"creditor_id":10,"start":"2026-02-01T00:00:00.000000+00:00","end":null,"bill_end":null,"start_confirmed":true,"member_ids":[104],"basis":"local_consumption","bill_import_id":null,"pending_bill":false,"manual_basis_id":null}
    """

    static let vendors = """
    {"vendors":[{"id":7,"name":"示例账号组","cost_fen":30000,"creditor_id":10,"version":4,"created_at":"2026-01-01T00:00:00.000000+00:00","archived_at":null,"creditor_name":"成员甲","current_members":[{"account_id":104,"name":"示例账号 D","account_deleted":0,"profile_version":2,"renewal_excluded":0},{"account_id":106,"name":"示例账号 F","account_deleted":1,"profile_version":null,"renewal_excluded":1}],"periods":[\(vendorPeriodRow)]}],"account_revision":"000042"}
    """

    static let accountState = """
    {"revision":"000042","checked_at":"2026-03-01T08:00:00.000000+00:00","error":null,"active_ids":[101,102,103,104],"accounts":[{"id":101,"name":"示例账号 A"},{"id":102,"name":"示例账号 B"},{"id":103,"name":"示例账号 C"},{"id":104,"name":"示例账号 D"}]}
    """

    static let overview = """
    {"accounts":[
      {"id":101,"name":"示例账号 A","platform":"anthropic","kind":"paid","deleted":false,"profile_version":2,"cycle":\(openCycle),"drift":false,"start_mode":"exact","start_lower":null,"start_upper":null,"start_confirmed":true,"start_confirmed_by":10,"start_confirmed_at":"2026-02-01T00:05:00.000000+00:00","start_source_usage_id":null,"start_warning":null,"can_settle":true,"cost_warning":null,"upstream":\(upstream),"mine":null,"display":{"cost_multiplier":"5.00","settled":false},"total_consumption":"20.000000","creditor_name":"成员甲","record_count":42},
      {"id":102,"name":"示例账号 B","platform":"openai","kind":"free","deleted":false,"profile_version":1,"cycle":null},
      {"id":103,"name":"示例账号 C","platform":"gemini","kind":"unconfigured","deleted":false,"profile_version":null,"cycle":null},
      {"id":104,"name":"示例账号 D","platform":"anthropic","kind":"paid","deleted":false,"profile_version":2,"cycle":\(groupCycle),"vendor_id":7,"vendor_period":\(vendorPeriodView),"allocation_pending":true,"can_settle":false,"start_confirmed":true,"display":{"cost_multiplier":null,"settled":false},"total_consumption":"3.000000","creditor_name":"成员甲","record_count":12},
      {"id":105,"name":"示例账号 E","platform":"anthropic","kind":"paid","deleted":true,"profile_version":2,"cycle":\(cycleRow(id: 2005, account: 105, name: "示例账号 E", startConfirmed: 0)),"data_error":"消费记录暂不可用","total_consumption":null,"record_count":null,"creditor_name":"成员甲"}
    ],"account_revision":"000042","account_sync_error":null,"estimated_fen":null,"pending_fen":0,"receivable_fen":0,"unread_count":0,"last_sync":"2026-03-01T08:00:00.000000+00:00","sync_error":null,"coverage_from":"2026-01-01T00:00:00.000000+00:00","vendor_totals":[{"id":7,"members":[{"cycle_id":2004,"amount_fen":null,"allocation_pending":true}]}]}
    """

    static let bootstrap = """
    {"me":{"id":10,"name":"成员甲","role":"admin"},"overview":\(overview),"vendors":\(vendors),"account_state":\(accountState)}
    """

    static let catalog = """
    {"accounts":[{"id":101,"name":"示例账号 A","root_id":101,"platform":"anthropic","status":"active","deleted":0,"created_at":"2026-01-10T00:00:00.000000+00:00","earliest_usage_at":"2026-01-11T03:00:00.000000+00:00"},{"id":106,"name":"示例账号 F","root_id":106,"platform":"openai","status":"inactive","deleted":1,"created_at":"2026-01-12T00:00:00.000000+00:00","earliest_usage_at":null}],"account_revision":"000042","account_sync_error":null,"users":[{"id":2,"name":"成员乙"},{"id":3,"name":"成员丙"},{"id":10,"name":"成员甲"}],"coverage_from":"2026-01-01T00:00:00.000000+00:00"}
    """

    static let history = """
    {"cycles":[
      \(cycleRow(id: 2001, account: 101, name: "示例账号 A", extra: #","account_deleted":0,"drift":null,"vendor_period_version":null,"vendor_period_name":null,"vendor_period_bill_end":null,"vendor_period_end":null,"creditor_name":"成员甲""#)),
      \(cycleRow(id: 1990, account: 101, name: "示例账号 A", status: "settled", end: #""2026-02-01T00:00:00.000000+00:00""#, settlement: "501", startLocked: 1, extra: #","account_deleted":0,"drift":1,"vendor_period_version":null,"vendor_period_name":null,"vendor_period_bill_end":null,"vendor_period_end":null,"creditor_name":"成员甲""#)),
      \(cycleRow(id: 2004, account: 104, name: "示例账号 D", cost: "null", vendor: "7", vendorPeriod: "70", extra: #","account_deleted":true,"drift":null,"vendor_period_version":2,"vendor_period_name":"示例账号组","vendor_period_bill_end":null,"vendor_period_end":null,"allocation_pending":true,"creditor_name":"成员甲""#))
    ],"account_revision":"000042","coverage_from":"2026-01-01T00:00:00.000000+00:00"}
    """

    /// An `orders` row joined with its cycle, expense and settlement.
    static func orderRow(id: Int, status: String, drift: Int = 0, expense: Bool = false) -> String {
        """
        {"id":\(id),"settlement_id":501,"cycle_id":\(expense ? "null" : "1990"),"expense_id":\(expense ? "31" : "null"),"payer_id":2,"creditor_id":10,"payer_name":"成员乙","creditor_name":"成员甲","account_name":"\(expense ? "示例固定费用" : "示例账号 A")","amount_fen":6250,"status":"\(status)","batch_id":null,"version":1,"created_at":"2026-02-01T00:10:00.000000+00:00","submitted_at":null,"paid_at":\(status == "paid" ? #""2026-02-03T00:00:00.000000+00:00""# : "null"),"netting_payment_id":null,"start":\(expense ? "null" : #""2026-01-01T00:00:00.000000+00:00""#),"end":\(expense ? "null" : #""2026-02-01T00:00:00.000000+00:00""#),"incurred_on":\(expense ? #""2026-02-15""# : "null"),"drift":\(drift),"source_type":"\(expense ? "fixed_expense" : "account_cycle")"}
        """
    }

    static let orders = """
    {"orders":[\(orderRow(id: 9003, status: "pending", expense: true)),\(orderRow(id: 9002, status: "submitted", drift: 1)),\(orderRow(id: 9001, status: "paid"))]}
    """

    /// `netting.json` of the settlement golden vectors: the balance of one pair and the orders frozen with it.
    static let goldenNetBalance = """
    {"user_a": 2, "user_b": 10, "name_a": "当前用户 二", "name_b": "当前用户 十", "a_to_b_fen": 401, "b_to_a_fen": 101, "offset_fen": 101, "amount_fen": 300, "payer_id": 2, "creditor_id": 10, "order_count": 3, "digest": "a74072bc37a877e903764208b30056f8a33d9f13a6dbaf60a8fe94214234c2bc"}
    """
    static let goldenNetOrder = """
    {"id": 1, "settlement_id": 1001, "cycle_id": 2001, "expense_id": null, "payer_id": 2, "creditor_id": 10, "payer_name": "历史用户 2", "creditor_name": "历史用户 10", "account_name": "fixture-account", "amount_fen": 301, "status": "pending", "batch_id": null, "version": 1, "created_at": "2025-01-15T00:00:00.000000+00:00"}
    """

    static let netBalances = """
    {"balances":[\(goldenNetBalance),{"user_a":2,"user_b":3,"name_a":"成员乙","name_b":"成员丙","a_to_b_fen":500,"b_to_a_fen":500,"offset_fen":500,"amount_fen":0,"payer_id":null,"creditor_id":null,"order_count":2,"digest":"0000000000000000000000000000000000000000000000000000000000000000"}]}
    """
    static let netPayments = """
    {"payments":[{"user_a":2,"user_b":10,"name_a":"成员乙","name_b":"成员甲","a_to_b_fen":401,"b_to_a_fen":101,"offset_fen":101,"amount_fen":300,"payer_id":2,"creditor_id":10,"order_count":3,"digest":"a74072bc37a877e903764208b30056f8a33d9f13a6dbaf60a8fe94214234c2bc","note":"线下已转账","reference":"TX-0001","id":4,"actor_id":10,"created_at":"2026-02-05T00:00:00.000000+00:00"}]}
    """
    static let netDetail = """
    {"user_a":2,"user_b":10,"name_a":"成员乙","name_b":"成员甲","a_to_b_fen":401,"b_to_a_fen":101,"offset_fen":101,"amount_fen":300,"payer_id":2,"creditor_id":10,"order_count":3,"digest":"a74072bc37a877e903764208b30056f8a33d9f13a6dbaf60a8fe94214234c2bc","orders":[\(goldenNetOrder)]}
    """

    static let expenseOpen = """
    {"source_type":"fixed_expense","expense":{"id":31,"name":"示例固定费用","cost_fen":9900,"incurred_on":"2026-02-15","creditor_id":10,"allocation_mode":"custom","members":[{"user_id":2,"weight":6000},{"user_id":10,"weight":4000}],"status":"open","version":1,"settlement_id":null,"created_at":"2026-02-15T00:00:00.000000+00:00"},"allocations":[{"user_id":2,"user_name":"成员乙","consumption":"0","amount_fen":5940,"share":"0.6","self_covered":false},{"user_id":10,"user_name":"成员甲","consumption":"0","amount_fen":3960,"share":"0.4","self_covered":true}],"can_settle":true,"creditor_name":"成员甲","digest":"1111111111111111111111111111111111111111111111111111111111111111"}
    """
    static let expenses = """
    {"expenses":[\(expenseOpen),{"source_type":"fixed_expense","expense":{"id":30,"name":"示例年费","cost_fen":12000,"incurred_on":"2026-01-05","creditor_id":10,"allocation_mode":"equal","members":[{"user_id":2,"weight":1},{"user_id":10,"weight":1}],"status":"settled","version":2,"settlement_id":480},"allocations":[{"user_id":2,"user_name":"成员乙","consumption":"0","amount_fen":6000,"share":"0.5","self_covered":false},{"user_id":10,"user_name":"成员甲","consumption":"0","amount_fen":6000,"share":"0.5","self_covered":true}],"creditor_name":"成员甲","digest":"2222222222222222222222222222222222222222222222222222222222222222"}]}
    """

    static let deletions = """
    {"items":[{"id":5,"account_id":106,"settlement_id":470,"account_name":"示例账号 F","account_created_at":"2026-01-12T00:00:00.000000+00:00","actor_id":10,"session_id":null,"status":"failed","version":2,"error":"上游删除失败","created_at":"2026-02-20T00:00:00.000000+00:00","updated_at":"2026-02-20T00:01:00.000000+00:00"},{"id":4,"account_id":107,"settlement_id":460,"account_name":"示例账号 G","account_created_at":"2026-01-01T00:00:00.000000+00:00","actor_id":10,"session_id":null,"status":"done","version":3,"error":null,"created_at":"2026-02-10T00:00:00.000000+00:00","updated_at":"2026-02-10T00:02:00.000000+00:00"}]}
    """

    static let operationStatus = """
    {"last_sync":"2026-03-01T08:00:00.000000+00:00","sync_error":null,"accounts":\(accountState),"checkpoint":{"id":1,"watermark":98765,"last_incremental":"2026-03-01T08:00:00.000000+00:00","last_reconciled":"2026-03-01T04:00:00.000000+00:00","scanned_rows":1200,"mode":"incremental"},"pending_deletions":1,"upstream_sources":[{"account_id":101,"account_name":"示例账号 A","kind":"new_api","auth":"access_token","discovery":"ok","discovery_error":null,"origin":"https://upstream.example.invalid","generation":3,"covered_all":false,"covered_from":"2026-01-01T00:00:00.000000+00:00","covered_until":"2026-03-01T00:00:00.000000+00:00","last_success_at":"2026-03-01T07:55:00.000000+00:00","last_error_code":null,"latest_rate":"0.5333","latest_record_at":"2026-03-01T07:50:00.000000+00:00","refunds_available":true,"daily_days":null,"checked_at":"2026-03-01T07:55:00.000000+00:00"},{"account_id":102,"account_name":null,"kind":null,"auth":null,"discovery":"pending","discovery_error":null,"origin":null,"generation":null,"covered_all":false,"covered_from":null,"covered_until":null,"last_success_at":null,"last_error_code":null,"latest_rate":null,"latest_record_at":null,"refunds_available":false,"daily_days":null,"checked_at":null}],"upstream_companion":{"enabled":true,"last_attempt_at":"2026-03-01T07:55:00.000000+00:00","last_success_at":"2026-03-01T07:55:00.000000+00:00","last_error_code":null,"accounts":4}}
    """

    static let auditPage = """
    {"items":[{"id":812,"actor_id":10,"action":"cycle_edit","entity_id":2001,"payload":{"before":{"cost_fen":9000},"after":{"cost_fen":10000}},"created_at":"2026-02-02T00:00:00.000000+00:00","actor_name":"成员甲"},{"id":811,"actor_id":10,"action":"audit_export","entity_id":null,"payload":{},"created_at":"2026-02-01T12:00:00.000000+00:00","actor_name":"成员甲"}],"next_before":811}
    """

    /// A live calculation of an open cycle that carries an imported bill.
    static let calculation = """
    {"cycle":\(openCycle),"end":"2026-03-01T00:00:00.000000+00:00","total_consumption":"20.000000","allocations":[\(shareUpstream),\(shareSelf),\(sharePending)],"digest":"3333333333333333333333333333333333333333333333333333333333333333","record_count":42,"data_quality":"complete","can_settle":true,"start_mode":"exact","start_lower":null,"start_upper":null,"start_confirmed":true,"start_warning":null,"cost_warning":null,"upstream":\(upstream),"bill":{"allocation_mode":"proportional","cost_fen":10000,"billable_cost_fen":9800,"upstream_total_fen":10000,"import_id":12,"file_name":"usage.csv","matched_count":40,"matched_amount":"98.000000","unmatched_count":2,"unmatched_amount":"2.000000","outside_count":1,"outside_amount":"2.50","local_unmatched_count":0},"coverage_warnings":[{"warning":"消费记录仅覆盖到 2026-01-01"}],"display":{"cost_multiplier":"4.90","settled":false},"creditor_name":"成员甲"}
    """

    static let orderDetail = """
    {"order":{"id":9001,"settlement_id":501,"cycle_id":1990,"expense_id":null,"payer_id":2,"creditor_id":10,"payer_name":"成员乙","creditor_name":"成员甲","account_name":"示例账号 A","amount_fen":6250,"status":"paid","batch_id":null,"version":2,"created_at":"2026-02-01T00:10:00.000000+00:00","submitted_at":null,"paid_at":"2026-02-03T00:00:00.000000+00:00","netting_payment_id":null},"snapshot":\(calculation),"drift":false}
    """

    static let preview = """
    {"id":"pv-0001","cycles":[\(calculation)],"expenses":[\(expenseOpen)],"expires_at":"2026-03-01T08:10:00.000000+00:00"}
    """

    /// `reconcile.json` of the settlement golden vectors (matched rows trimmed), plus what the bill preview route adds.
    static let goldenReconcile = """
    {"total": "2.005000", "cost_fen": 201, "matched_amount": "1.005000", "unmatched_amount": "1.000000", "matched_count": 3, "unmatched_count": 1, "outside_count": 1, "outside_amount": "2.50", "local_unmatched_count": 0, "weights": {"100": "0.335000", "2": "0.3350", "10": "0.335"}, "unmatched": [{"row": 5, "created_at": "2025-01-15T00:00:00.000000+00:00", "amount": "1.000", "model": "missing-model", "request_id": "fixture-missing", "input_tokens": 10, "output_tokens": 20, "cache_read_tokens": 0, "cache_creation_tokens": 0, "reason": "missing"}], "outside": [{"row": 6, "created_at": "2025-02-01T00:00:00.000000+00:00", "amount": "2.50", "model": "fixture-model", "request_id": "fixture-outside", "input_tokens": 10, "output_tokens": 20, "cache_read_tokens": 0, "cache_creation_tokens": 0}], "record_count": 4, "digest": "971799d8926d27e417e6c128f777d9aaaadcd4f35c82815027c122311d851908", "allocation_mode": "proportional", "rules_version": 1, "billable_cost_fen": 201, "excluded_amount": "0"
    """
    static let goldenAllocations = """
    [{"user_id": 2, "consumption": "0.3350", "amount_fen": 67, "share": "0.3333333333333333333333333333", "self_covered": false}, {"user_id": 10, "consumption": "0.335", "amount_fen": 67, "share": "0.3333333333333333333333333333", "self_covered": true}, {"user_id": 100, "consumption": "0.335000", "amount_fen": 67, "share": "0.3333333333333333333333333333", "self_covered": false}]
    """
    static let billPreview = """
    \(goldenReconcile), "allocations": \(goldenAllocations), "id": "bp-0001", "file_name": "usage.csv", "file_hash": "4444444444444444444444444444444444444444444444444444444444444444", "end": "2025-02-01T00:00:00.000000+00:00", "version": 3, "difference_required": false, "coverage_warning": null, "can_confirm": true}
    """

    /// An account-group preview with manual billing for local requests the bill does not cover.
    static let vendorBillPreview = """
    {"vendor_period":\(vendorPeriodView),"version":2,"digest":"5555555555555555555555555555555555555555555555555555555555555555","rules_version":"manual-1","cost_fen":30000,"bill_total_fen":29500,"upstream_total_fen":29500,"billable_cost_fen":29800,"total":"295.000000","matched_amount":"290.000000","unmatched_amount":"5.000000","matched_count":120,"unmatched_count":3,"outside_count":0,"outside_amount":"0","local_unmatched_count":1,"record_count":123,"accounts":[{"account_id":104,"cycle_id":2004,"name":"示例账号 D","amount_fen":29800,"weight":"1","total_consumption":"3.000000","allocations":[\(shareUpstream),\(shareSelf)],"manual_amount":"3.000000"}],"basis":"manual_supplement","can_confirm":true,"difference_required":true,"difference_amount":"2.000000","coverage_warnings":[{"account_id":104,"warning":"消费记录仅覆盖到 2026-01-01"}],"end":"2026-03-01T00:00:00.000000+00:00","file_name":"group.csv","file_hash":"6666666666666666666666666666666666666666666666666666666666666666","id":"vbp-0001","expires_at":"2026-03-01T08:10:00.000000+00:00","manual_basis":{"source":"upstream","rates":[{"account_id":104,"rate":"0.500000"}],"ambiguous_usage_ids":[7002]},"manual_summary":{"source":"upstream","amount":"3.000000","accounts":[{"account_id":104,"rate":"0.500000","request_count":1,"excluded_count":0,"local_amount":"6.000000","amount":"3.000000"}]},"local_unmatched":[{"account_id":104,"amount":"3.000000","created_at":"2026-02-10T00:00:00.000000+00:00","included":true,"local_amount":"6.000000","model":"fixture-model","rate":"0.500000","reason":"missing","source_account_id":104,"usage_id":7001,"user_id":2},{"account_id":104,"amount":"0","created_at":"2026-02-11T00:00:00.000000+00:00","included":false,"local_amount":"1.000000","model":"fixture-model","rate":null,"reason":"ambiguous","source_account_id":104,"usage_id":7002,"user_id":10}]}
    """

    static let startCandidate = """
    {"version":3,"anchor":"2026-02-01T00:00:00.000Z","usage":{"id":7001,"created_at":"2026-02-01T00:03:00.000000+00:00"}}
    """

    static let auditExport = """
    {"file_name":"settlement-audit.csv","content":"时间,操作人,操作\\n2026-02-02 08:00:00,成员甲,修改周期\\n"}
    """

    // MARK: - Bridge mock

    struct Call: Sendable, Equatable {
        var method: String
        var path: String
        var body: JSONValue
        var idempotencyKey: String?
    }

    static func call(_ payload: String) -> Call? {
        guard let args = try? JSONDecoder().decode([String: JSONValue].self, from: Data(payload.utf8)),
              let method = args["method"]?.stringValue,
              let path = args["path"]?.stringValue
        else { return nil }
        return Call(
            method: method,
            path: path,
            body: args["body"] ?? .null,
            idempotencyKey: args["idempotency_key"]?.stringValue
        )
    }

    /// Fixture answering a settlement read, by request path without the query.
    static func reply(get path: String) -> String? {
        let route = path.split(separator: "?", maxSplits: 1).first.map(String.init) ?? path
        switch route {
        case "/settlement/bootstrap": return bootstrap
        case "/settlement/overview": return overview
        case "/settlement/vendors": return vendors
        case "/settlement/accounts/state": return accountState
        case "/settlement/catalog": return catalog
        case "/settlement/history": return history
        case "/settlement/orders": return orders
        case "/settlement/orders/9001": return orderDetail
        case "/settlement/netting/balances": return netBalances
        case "/settlement/netting/payments": return netPayments
        case "/settlement/netting/balances/2/10", "/settlement/netting/payments/4": return netDetail
        case "/settlement/expenses": return expenses
        case "/settlement/account-deletions": return deletions
        case "/settlement/operations/status": return operationStatus
        case "/settlement/audit": return auditPage
        case "/settlement/audit-export": return auditExport
        case "/settlement/cycles/2001": return calculation
        case "/settlement/cycles/2001/start-candidate": return startCandidate
        default: return nil
        }
    }

    /// Answers settlement reads from the fixtures and every write with `{"id":1,"version":2}`,
    /// handing each request to `record` first. Call `RustBridge.shared.setMockHandler(nil)` when done.
    static func installMock(record: (@Sendable (Call) throws -> Void)? = nil) {
        RustBridge.shared.setMockHandler { command, payload in
            guard command == "api_request", let call = call(payload) else { return "{}" }
            try record?(call)
            if call.method != "GET" { return #"{"id":1,"version":2}"# }
            guard let reply = reply(get: call.path) else {
                throw RustBridgeError(failure: BridgeFailure(
                    code: "http_error", status: 404, message: "记录不存在 [404]", request_id: nil
                ))
            }
            return reply
        }
    }
}
