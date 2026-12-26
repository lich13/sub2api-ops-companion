import Foundation

/// Editable state of the fixed-expense form and the `POST /expenses` / `PATCH /expenses/{id}`
/// body it becomes. Mirrors `ExpenseForm.tsx`; the server checks the same fields in `input.rs`.
struct SettlementExpenseDraft: Equatable, Sendable {
    enum Mode: String, Sendable {
        case equal
        case custom
    }

    var name: String
    var cost: String
    /// `YYYY-MM-DD`.
    var incurredOn: String
    var creditorId: Int
    var mode: Mode
    /// Selected participants by user id; the value is the percent text, used by `custom` only.
    var members: [Int: String]

    /// A new expense starts with every active user taking part.
    init(users: [SettlementNamedRef], today: String) {
        name = ""
        cost = ""
        incurredOn = today
        creditorId = users.first?.id ?? 0
        mode = .equal
        members = Dictionary(uniqueKeysWithValues: users.map { ($0.id, "") })
    }

    init(expense: SettlementExpense) {
        name = expense.name
        cost = SettlementFormat.costInput(expense.cost_fen)
        incurredOn = expense.incurred_on
        creditorId = expense.creditor_id
        let mode = Mode(rawValue: expense.allocation_mode) ?? .equal
        self.mode = mode
        members = Dictionary(
            (expense.members ?? []).map { member in
                (member.user_id, mode == .custom ? SettlementFormat.costInput(member.weight ?? 0) : "")
            },
            uniquingKeysWith: { first, _ in first }
        )
    }

    /// Active users, plus participants of the edited expense that are no longer listed.
    static func users(catalog: [SettlementNamedRef], editing item: SettlementExpenseCalculation?) -> [SettlementNamedRef] {
        let known = Set(catalog.map(\.id))
        let former = (item?.expense.members ?? []).filter { !known.contains($0.user_id) }.map { member in
            SettlementNamedRef(
                id: member.user_id,
                name: item?.allocations.first { $0.user_id == member.user_id }?.user_name ?? "用户 #\(member.user_id)"
            )
        }
        return catalog + former
    }

    // MARK: - Participants

    /// Splits 100.00% evenly; the first users take the leftover hundredths.
    static func equalPercents(_ ids: [Int]) -> [Int: String] {
        guard !ids.isEmpty else { return [:] }
        let (base, extra) = 10_000.quotientAndRemainder(dividingBy: ids.count)
        return Dictionary(uniqueKeysWithValues: ids.enumerated().map { index, id in
            (id, SettlementFormat.costInput(base + (index < extra ? 1 : 0)))
        })
    }

    mutating func toggle(_ id: Int) {
        if members[id] == nil {
            members[id] = mode == .custom ? "0.00" : ""
        } else {
            members[id] = nil
        }
    }

    mutating func selectAll(_ users: [SettlementNamedRef]) {
        let ids = users.map(\.id)
        members = mode == .custom ? Self.equalPercents(ids) : Dictionary(uniqueKeysWithValues: ids.map { ($0, "") })
    }

    /// Entering 自定义比例 from 等额 starts from an even split of the selected users.
    mutating func setMode(_ next: Mode, users: [SettlementNamedRef]) {
        if next == .custom, mode == .equal {
            members = Self.equalPercents(users.map(\.id).filter { members[$0] != nil })
        }
        mode = next
    }

    /// Hundredths of a percent, or nil for text the server would refuse.
    static func hundredths(_ percent: String) -> Int? {
        guard SettlementFormat.isPercent(percent) else { return nil }
        let parts = percent.split(separator: ".")
        let fraction = parts.count > 1 ? parts[1].padding(toLength: 2, withPad: "0", startingAt: 0) : "00"
        return Int("\(parts[0])\(fraction)")
    }

    /// Sum of the ratios in hundredths of a percent; nil while one of them is invalid.
    var totalHundredths: Int? {
        var total = 0
        for percent in members.values {
            guard let value = Self.hundredths(percent) else { return nil }
            total += value
        }
        return total
    }

    // MARK: - Request

    /// Why the form cannot be saved yet, or nil.
    func problem() -> String? {
        let title = name.trimmingCharacters(in: .whitespacesAndNewlines)
        if title.isEmpty { return "请填写费用名称" }
        if title.unicodeScalars.count > 120 { return "名称最多 120 个字符" }
        if !SettlementFormat.isAmount(cost) || !cost.contains(where: { ("1"..."9").contains($0) }) {
            return "金额最多保留两位小数，且必须大于零"
        }
        if BeijingDateLogic.parseYMD(incurredOn) == nil { return "请填写有效的日期（YYYY-MM-DD）" }
        if creditorId < 1 { return "请选择垫付人" }
        if members.isEmpty { return "请选择参与人" }
        if mode == .custom, totalHundredths != 10_000 { return "比例最多两位小数，合计须为 100.00%" }
        return nil
    }

    /// `version` is set when an existing expense is edited.
    func body(version: Int?) -> JSONValue {
        var body: [String: JSONValue] = [
            "name": .string(name.trimmingCharacters(in: .whitespacesAndNewlines)),
            "cost": .string(cost),
            "incurred_on": .string(incurredOn),
            "creditor_id": .int(Int64(creditorId)),
            "allocation_mode": .string(mode.rawValue),
            "members": .array(members.keys.sorted().map { id in
                var member: [String: JSONValue] = ["user_id": .int(Int64(id))]
                if mode == .custom, let share = Self.hundredths(members[id] ?? "") {
                    member["percent"] = .string(SettlementFormat.costInput(share))
                }
                return .object(member)
            }),
        ]
        if let version { body["version"] = .int(Int64(version)) }
        return .object(body)
    }
}

/// What the fixed-expense list offers for one expense.
enum SettlementExpenseRules {
    enum Action: String, Sendable {
        case detail
        case edit
        case settle
        case void
    }

    /// An issued expense can only be voided, an open one edited or settled.
    static func actions(_ item: SettlementExpenseCalculation) -> [Action] {
        switch item.expense.status ?? "open" {
        case "open": return item.can_settle == false ? [.detail, .edit] : [.detail, .edit, .settle]
        case "settled": return item.expense.settlement_id == nil ? [.detail] : [.detail, .void]
        default: return [.detail]
        }
    }

    static func modeLabel(_ mode: String) -> String {
        switch mode {
        case "equal": return "等额"
        case "custom": return "自定义比例"
        default: return mode
        }
    }

    static func filter(_ items: [SettlementExpenseCalculation], query: String) -> [SettlementExpenseCalculation] {
        items.filter {
            SettlementSearch.matches("\($0.expense.name) \($0.expense.id) \($0.creditor_name ?? "")", query: query)
        }
    }

    /// Nil once the expense can no longer be voided.
    static func voidRequest(expenseId: Int, in items: [SettlementExpenseCalculation]) -> SettlementConfirmRequest? {
        guard let item = items.first(where: { $0.id == expenseId }), actions(item).contains(.void),
              let settlementId = item.expense.settlement_id
        else { return nil }
        return SettlementConfirmRequest(
            message: "作废「\(item.expense.name)」本次结算？已报已付或结清的账目无法作废。",
            facts: [
                SettlementFact(label: "金额", value: SettlementFormat.money(item.expense.cost_fen)),
                SettlementFact(label: "垫付人", value: item.creditor_name ?? SettlementFormat.placeholder),
                SettlementFact(label: "参与人", value: "\(item.allocations.count) 人"),
            ],
            path: SettlementPath.settlementVoid(settlementId),
            body: [:]
        )
    }

    /// Other loaded reads that change with a settlement; the visible tab re-reads its own on entry.
    static func voidResources(loaded: Set<SettlementStore.Resource>) -> Set<SettlementStore.Resource> {
        loaded.intersection([.orders, .netting]).union([.expenses])
    }
}
