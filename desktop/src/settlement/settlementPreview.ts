import type {
  Account,
  AccountState,
  Actor,
  Audit,
  BillPreview,
  Calculation,
  Catalog,
  Cycle,
  DeletionJob,
  Expense,
  ExpenseCalculation,
  NetBalance,
  NetDetail,
  NetPayment,
  OperationStatus,
  Order,
  Overview,
  Preview,
  Share,
  Vendor,
  VendorBillPreview,
  VendorPeriod,
} from "./types";

// A small settlement server held in memory, for the browser preview and for
// tests of the settlement page. Every name and amount here is made up.

type Body = Record<string, unknown>;
type FakeAccount = {
  id: number;
  name: string;
  platform: string;
  kind: "paid" | "free" | "unconfigured";
  profile_version: number | null;
  deleted: boolean;
  created_days: number;
  /** Consumption in USD by user ID, over the open cycle. */
  usage: Record<number, number>;
  records: number;
};
type FakePeriod = Omit<VendorPeriod, "members"> & { member_ids: number[] };
type FakeVendor = Omit<Vendor, "periods" | "current_members"> & {
  periods: FakePeriod[];
  account_ids: number[];
};
type FakePayment = NetPayment & {
  order_ids: number[];
  note?: string;
  reference?: string;
};

const DAY = 86_400_000;
const at = (daysAgo: number) =>
  new Date(Date.now() - daysAgo * DAY).toISOString();
const day = (daysAgo: number) => at(daysAgo).slice(0, 10);
const fen = (cost: unknown) => Math.round(Number(cost) * 100);

/** An HTTP failure in the shape the bridge reports one. */
function reject(status: number, message: string): never {
  throw {
    code: status === 409 ? "conflict" : "http_error",
    status,
    message: `${message} [${status}]`,
  };
}

const me: Actor = {
  id: 1,
  name: "预览管理员",
  role: "admin",
  version: "0.2.0",
};
const users = [
  { id: 1, name: "预览管理员" },
  { id: 2, name: "林夏" },
  { id: 3, name: "周航" },
];
const userName = (id: number) =>
  users.find((u) => u.id === id)?.name ?? `用户 #${id}`;

function seed() {
  const accounts: FakeAccount[] = [
    {
      id: 101,
      name: "Claude Max 甲",
      platform: "anthropic",
      kind: "paid",
      profile_version: 3,
      deleted: false,
      created_days: 80,
      usage: { 1: 182.4, 2: 96.15, 3: 41.02 },
      records: 4210,
    },
    {
      id: 102,
      name: "Claude Max 乙",
      platform: "anthropic",
      kind: "paid",
      profile_version: 1,
      deleted: false,
      created_days: 9,
      usage: { 1: 12.5, 2: 60.75 },
      records: 880,
    },
    {
      id: 103,
      name: "Codex 团队 1 号",
      platform: "openai",
      kind: "paid",
      profile_version: 2,
      deleted: false,
      created_days: 45,
      usage: { 1: 55.2, 3: 20.4 },
      records: 1502,
    },
    {
      id: 104,
      name: "Codex 团队 2 号",
      platform: "openai",
      kind: "paid",
      profile_version: 2,
      deleted: false,
      created_days: 45,
      usage: { 2: 31.9, 3: 64.3 },
      records: 1977,
    },
    {
      id: 105,
      name: "Gemini 试用号",
      platform: "gemini",
      kind: "free",
      profile_version: 1,
      deleted: false,
      created_days: 30,
      usage: { 3: 4.8 },
      records: 96,
    },
    {
      id: 106,
      name: "新导入账号",
      platform: "openai",
      kind: "unconfigured",
      profile_version: null,
      deleted: false,
      created_days: 1,
      usage: {},
      records: 0,
    },
    {
      id: 107,
      name: "Claude Max 旧号",
      platform: "anthropic",
      kind: "paid",
      profile_version: 4,
      deleted: true,
      created_days: 120,
      usage: { 1: 70.1, 2: 30.6 },
      records: 2333,
    },
  ];
  const open = {
    end: null,
    status: "open",
    settlement_id: null,
    cost_kind: "exact" as const,
  };
  const cycles: Cycle[] = [
    {
      ...open,
      id: 201,
      account_id: 101,
      name: "Claude Max 甲",
      cost_fen: 145000,
      creditor_id: 1,
      start: at(18),
      version: 3,
      start_mode: "exact",
      start_confirmed: true,
      cost_source: "upstream_feed",
    },
    {
      ...open,
      id: 202,
      account_id: 102,
      name: "Claude Max 乙",
      cost_fen: 145000,
      creditor_id: 2,
      start: at(9),
      version: 1,
      start_mode: "date_estimate",
      start_lower: at(9.5),
      start_upper: at(8.5),
      start_confirmed: false,
    },
    {
      ...open,
      id: 203,
      account_id: 103,
      name: "Codex 团队 1 号",
      cost_fen: 0,
      creditor_id: 1,
      start: at(12),
      version: 2,
      start_mode: "exact",
      start_confirmed: true,
    },
    {
      ...open,
      id: 204,
      account_id: 104,
      name: "Codex 团队 2 号",
      cost_fen: 0,
      creditor_id: 1,
      start: at(12),
      version: 2,
      start_mode: "exact",
      start_confirmed: true,
    },
    {
      id: 205,
      account_id: 107,
      name: "Claude Max 旧号",
      cost_fen: 145000,
      creditor_id: 2,
      start: at(50),
      end: at(20),
      status: "settled",
      version: 5,
      settlement_id: 401,
      start_mode: "exact",
      start_confirmed: true,
      start_locked: true,
    },
    {
      id: 206,
      account_id: 101,
      name: "Claude Max 甲",
      cost_fen: 145000,
      creditor_id: 1,
      start: at(48),
      end: at(18),
      status: "settled",
      version: 4,
      settlement_id: 402,
      start_mode: "exact",
      start_confirmed: true,
      start_locked: true,
    },
    {
      id: 207,
      account_id: 103,
      name: "Codex 团队 1 号",
      cost_fen: 0,
      creditor_id: 1,
      start: at(42),
      end: at(12),
      status: "settled",
      version: 3,
      settlement_id: 403,
      start_confirmed: true,
    },
    {
      id: 208,
      account_id: 104,
      name: "Codex 团队 2 号",
      cost_fen: 0,
      creditor_id: 1,
      start: at(42),
      end: at(12),
      status: "settled",
      version: 3,
      settlement_id: 403,
      start_confirmed: true,
    },
  ];
  const vendors: FakeVendor[] = [
    {
      id: 301,
      name: "Codex 团队",
      cost_fen: 60000,
      creditor_id: 1,
      version: 4,
      archived_at: null,
      account_ids: [103, 104],
      periods: [
        {
          id: 311,
          vendor_id: 301,
          name: "Codex 团队",
          cost_fen: 60000,
          creditor_id: 1,
          start: at(12),
          end: null,
          start_mode: "exact",
          start_confirmed: true,
          version: 2,
          status: "open",
          member_ids: [203, 204],
        },
        {
          id: 310,
          vendor_id: 301,
          name: "Codex 团队",
          cost_fen: 60000,
          creditor_id: 1,
          start: at(42),
          end: at(12),
          start_mode: "exact",
          start_confirmed: true,
          version: 3,
          status: "settled",
          member_ids: [207, 208],
          bill_import_id: 1,
          basis: "matched_upstream",
        },
      ],
    },
    {
      id: 302,
      name: "已停用的账号组",
      cost_fen: 30000,
      creditor_id: 2,
      version: 2,
      archived_at: at(30),
      account_ids: [],
      periods: [],
    },
  ];
  const expenses: Expense[] = [
    {
      id: 501,
      name: "代理线路月费",
      cost_fen: 9900,
      incurred_on: day(5),
      creditor_id: 1,
      allocation_mode: "equal",
      members: [{ user_id: 1 }, { user_id: 2 }, { user_id: 3 }],
      status: "open",
      version: 1,
      settlement_id: null,
    },
    {
      id: 502,
      name: "域名续费",
      cost_fen: 12000,
      incurred_on: day(25),
      creditor_id: 2,
      allocation_mode: "custom",
      members: [
        { user_id: 1, weight: 5000 },
        { user_id: 2, weight: 5000 },
      ],
      status: "settled",
      version: 2,
      settlement_id: 404,
    },
  ];
  const order = (
    id: number,
    settlement_id: number,
    cycle_id: number | null,
    payer_id: number,
    creditor_id: number,
    account_name: string,
    amount_fen: number,
    status: string,
    daysAgo: number,
  ): Order => ({
    id,
    settlement_id,
    cycle_id,
    source_type: cycle_id === null ? "fixed_expense" : "account_cycle",
    payer_id,
    creditor_id,
    payer_name: userName(payer_id),
    creditor_name: userName(creditor_id),
    account_name,
    amount_fen,
    status,
    batch_id: null,
    version: 1,
    start: at(daysAgo + 30),
    end: at(daysAgo),
    created_at: at(daysAgo),
    drift: false,
  });
  const orders: Order[] = [
    order(601, 402, 206, 2, 1, "Claude Max 甲", 43600, "pending", 18),
    order(602, 402, 206, 3, 1, "Claude Max 甲", 18500, "pending", 18),
    order(603, 401, 205, 1, 2, "Claude Max 旧号", 21000, "pending", 20),
    {
      ...order(604, 403, 207, 3, 1, "Codex 团队 1 号", 12000, "paid", 12),
      paid_at: at(10),
      netting_payment_id: 701,
    },
    {
      ...order(605, 404, null, 1, 2, "域名续费", 6000, "pending", 25),
      incurred_on: day(25),
    },
    {
      ...order(606, 401, 205, 3, 2, "Claude Max 旧号", 8800, "submitted", 20),
      submitted_at: at(19),
    },
  ];
  const payments: FakePayment[] = [
    {
      id: 701,
      created_at: at(10),
      user_a: 1,
      user_b: 3,
      name_a: userName(1),
      name_b: userName(3),
      a_to_b_fen: 0,
      b_to_a_fen: 12000,
      offset_fen: 0,
      amount_fen: 12000,
      payer_id: 3,
      creditor_id: 1,
      order_count: 1,
      digest: "preview-701",
      order_ids: [604],
      note: "微信转账",
      reference: "PREVIEW-0001",
    },
  ];
  const deletions: DeletionJob[] = [
    {
      id: 801,
      account_id: 107,
      account_name: "Claude Max 旧号",
      settlement_id: 401,
      status: "failed",
      version: 2,
      error: "Sub2API 暂时不可用",
      updated_at: at(19),
    },
  ];
  const auditActions = [
    "settle",
    "edit_cycle",
    "create_cycle",
    "netting_payment",
    "confirm_cycle_start",
    "create_expense",
    "settle_vendor",
    "import_bill",
  ];
  // Enough rows for two pages of the audit log.
  const audits: Audit[] = Array.from({ length: 64 }, (_, i) => ({
    id: 964 - i,
    actor_name: userName((i % 3) + 1),
    action: auditActions[i % auditActions.length],
    entity_id: 200 + (i % 8),
    created_at: at(i / 2),
    payload:
      i % auditActions.length === 1
        ? { before: { cost_fen: 140000 }, after: { cost_fen: 145000 } }
        : {},
  }));
  return {
    accounts,
    cycles,
    vendors,
    expenses,
    orders,
    payments,
    deletions,
    audits,
    billPreviews: new Map<
      string,
      { cost_fen: number; mode?: Cycle["bill_allocation_mode"] }
    >(),
    previews: new Map<string, { ids: number[]; expenseIds: number[] }>(),
    revision: 1,
    nextId: 1000,
  };
}

let db = seed();

/** Starts the fake server over; tests call it between cases. */
export function resetSettlementPreview() {
  db = seed();
}

const revision = () => String(db.revision).padStart(8, "0");
const nextId = () => (db.nextId += 1);
const account = (id: number) => db.accounts.find((a) => a.id === id);

function cycle(id: number) {
  return (
    db.cycles.find((c) => c.id === id) ?? reject(404, "周期不存在或已被删除")
  );
}
function checkVersion(current: number, body: Body) {
  if (body.version !== current)
    reject(409, "数据已被其他操作修改，请刷新后重试");
}
function record(
  action: string,
  entity_id: number,
  payload: Audit["payload"] = {},
) {
  db.audits.unshift({
    id: nextId(),
    actor_name: me.name,
    action,
    entity_id,
    created_at: at(0),
    payload: { ...payload, via: "app" },
  });
}

function periodOf(c: Cycle) {
  for (const vendor of db.vendors) {
    const period = vendor.periods.find((p) => p.member_ids.includes(c.id));
    if (period) return { vendor, period };
  }
  return null;
}
/** A cycle as the API returns it: with its creditor, its account group and its part of the group cost. */
function decorate(c: Cycle): Cycle {
  const group = periodOf(c);
  return {
    ...c,
    cost_fen: cycleCost(c),
    start_lower: c.start_lower ?? c.start,
    creditor_name: userName(c.creditor_id),
    account_deleted: account(c.account_id)?.deleted ?? false,
    ...(group
      ? {
          vendor_id: group.vendor.id,
          vendor_period_id: group.period.id,
          vendor_period_version: group.period.version,
          vendor_period_name: group.period.name,
        }
      : {}),
  };
}

/** Splits a cost among users by their consumption; the largest share takes the rounding remainder. */
function allocate(
  cost_fen: number,
  usage: Record<number, number>,
  creditor_id: number,
): Share[] {
  const entries = Object.entries(usage).map(
    ([id, amount]) => [Number(id), amount] as const,
  );
  const total = entries.reduce((sum, [, amount]) => sum + amount, 0);
  const shares = entries.map(([user_id, amount]) => ({
    user_id,
    user_name: userName(user_id),
    consumption: amount.toFixed(6),
    amount_fen: total ? Math.floor((cost_fen * amount) / total) : 0,
    share: total ? (amount / total).toFixed(6) : "0.000000",
    self_covered: user_id === creditor_id,
  }));
  const largest = shares.reduce(
    (best, s) => (best && best.amount_fen >= s.amount_fen ? best : s),
    shares[0],
  );
  if (largest && total)
    largest.amount_fen +=
      cost_fen - shares.reduce((sum, s) => sum + s.amount_fen, 0);
  return shares;
}
const usageTotal = (usage: Record<number, number>) =>
  Object.values(usage).reduce((sum, amount) => sum + amount, 0);

function cycleCost(c: Cycle) {
  const group = periodOf(c);
  if (!group) return c.cost_fen;
  // A group bill is split among its accounts by consumption.
  const members = group.period.member_ids.map((id) => cycle(id));
  const total = members.reduce(
    (sum, m) => sum + usageTotal(account(m.account_id)?.usage ?? {}),
    0,
  );
  const own = usageTotal(account(c.account_id)?.usage ?? {});
  return total ? Math.round((group.period.cost_fen * own) / total) : 0;
}

function calculation(c: Cycle, end = c.end ?? at(0)): Calculation {
  const source = account(c.account_id);
  const usage = source?.usage ?? {};
  const cost_fen = cycleCost(c);
  const total = usageTotal(usage);
  const group = periodOf(c);
  const settled = c.status !== "open";
  return {
    cycle: decorate(c),
    end,
    total_consumption: total.toFixed(6),
    record_count: source?.records ?? 0,
    allocations: allocate(cost_fen, usage, c.creditor_id),
    creditor_name: userName(c.creditor_id),
    display: {
      cost_multiplier: total ? (cost_fen / 100 / total).toFixed(2) : null,
      settled,
    },
    start_mode: c.start_mode,
    start_lower: c.start_lower ?? c.start,
    start_upper: c.start_upper,
    start_confirmed: c.start_confirmed !== false,
    start_warning: c.start_confirmed === false ? "周期起点未确认" : null,
    can_settle: !settled && c.start_confirmed !== false,
    cost_kind: "exact",
    ...(group ? { vendor_period: period(group.period) } : {}),
    ...(c.cost_source === "upstream_feed" && !group
      ? {
          upstream: {
            kind: "new_api",
            label: "预览上游",
            status: "partial",
            basis: "auto",
            available: true,
            covered_until: at(0.1),
            matched_count: Math.round((source?.records ?? 0) * 0.9),
            matched_local_amount: (total * 0.9).toFixed(6),
            matched_upstream_amount: (total * 0.72).toFixed(6),
            unmatched_local_count: Math.round((source?.records ?? 0) * 0.1),
            unmatched_local_amount: (total * 0.1).toFixed(6),
            attributed_count: 3,
            attributed_amount: "0.42",
            attributed_applied: true,
            context_count: 1,
            context_amount: "0.12",
            upstream_only_count: 1,
            upstream_only_amount: "0.05",
            own_request_count: 2,
            own_request_amount: "0.03",
            ratio: "0.8",
            auth: "access_token",
            refunds_available: true,
          },
        }
      : {}),
  };
}

function period(p: FakePeriod): VendorPeriod {
  return {
    ...p,
    creditor_name: userName(p.creditor_id),
    members: p.member_ids.map((id) => decorate(cycle(id))),
  };
}
function vendorsReply(summary: boolean) {
  return {
    account_revision: revision(),
    vendors: db.vendors.map(({ account_ids, periods, ...vendor }): Vendor => ({
      ...vendor,
      creditor_name: userName(vendor.creditor_id),
      // The summary carries only what the account view draws: the open period and the latest one.
      periods: periods
        .filter((p, i) => !summary || p.status === "open" || i === 0)
        .map(period),
      current_members: account_ids.map((id) => ({
        account_id: id,
        name: account(id)?.name ?? `账号 #${id}`,
        account_deleted: account(id)?.deleted ?? true,
        profile_version: account(id)?.profile_version ?? 1,
      })),
    })),
  };
}

function overview(): Overview {
  const accounts = db.accounts
    .filter((a) => !a.deleted)
    .map((a): Account => {
      // The open cycle, or the last one settled.
      const latest = db.cycles
        .filter((c) => c.account_id === a.id && a.kind === "paid")
        .sort((x, y) => y.start.localeCompare(x.start))[0];
      const calc = latest && calculation(latest);
      const group = latest && periodOf(latest);
      const pending = !!group && !group.period.start_confirmed;
      return {
        id: a.id,
        name: a.name,
        platform: a.platform,
        kind: a.kind,
        deleted: false,
        profile_version: a.profile_version,
        cycle: calc?.cycle ?? null,
        mine: calc?.allocations.find((s) => s.user_id === me.id) ?? null,
        total_consumption: usageTotal(a.usage).toFixed(6),
        record_count: a.records,
        creditor_name: calc?.creditor_name,
        vendor_id:
          db.vendors.find((v) => !v.archived_at && v.account_ids.includes(a.id))
            ?.id ?? null,
        ...(group
          ? {
              vendor_period: {
                ...period(group.period),
                basis: group.period.bill_import_id
                  ? ("matched_upstream" as const)
                  : ("local_consumption" as const),
              },
              allocation_pending: pending,
              cost_warning: pending ? "请先确认账号组起点" : null,
            }
          : {}),
        display: calc?.display,
        start_mode: calc?.start_mode,
        start_lower: calc?.start_lower,
        start_upper: calc?.start_upper,
        start_confirmed: calc?.start_confirmed,
        start_warning: calc?.start_warning,
        can_settle: calc?.can_settle,
        cost_kind: "exact",
      };
    });
  const owed = (payer: boolean) =>
    db.orders
      .filter(
        (o) =>
          o.status === "pending" &&
          (payer ? o.payer_id : o.creditor_id) === me.id,
      )
      .reduce((sum, o) => sum + o.amount_fen, 0);
  return {
    accounts,
    account_revision: revision(),
    account_sync_error: null,
    estimated_fen: accounts.reduce(
      (sum, a) =>
        sum + (a.cycle?.status === "open" ? (a.mine?.amount_fen ?? 0) : 0),
      0,
    ),
    pending_fen: owed(true),
    receivable_fen: owed(false),
    last_sync: at(0.002),
    sync_error: null,
    coverage_from: at(120),
    vendor_totals: db.vendors.flatMap((v) =>
      v.periods
        .filter((p) => p.status === "open")
        .map((p) => ({
          id: p.id,
          members: p.member_ids.map((id) => ({
            cycle_id: id,
            amount_fen: p.start_confirmed
              ? (calculation(cycle(id)).allocations.find(
                  (s) => s.user_id === me.id,
                )?.amount_fen ?? 0)
              : null,
            allocation_pending: !p.start_confirmed,
          })),
        })),
    ),
  };
}

function accountState(): AccountState {
  const live = db.accounts.filter((a) => !a.deleted);
  return {
    revision: revision(),
    active_ids: live.map((a) => a.id),
    accounts: live.map((a) => ({ id: a.id, name: a.name })),
    checked_at: at(0),
    error: null,
  };
}

function catalog(): Catalog {
  return {
    account_revision: revision(),
    account_sync_error: null,
    accounts: db.accounts.map((a) => ({
      id: a.id,
      name: a.name,
      platform: a.platform,
      status: a.deleted ? "deleted" : "active",
      deleted: a.deleted,
      created_at: at(a.created_days),
      earliest_usage_at: a.records ? at(a.created_days - 0.5) : null,
    })),
    users,
    coverage_from: at(120),
  };
}

function expenseCalculation(expense: Expense): ExpenseCalculation {
  const members = expense.members ?? [];
  const usage = Object.fromEntries(
    members.map((m) => [m.user_id, m.weight ?? 1]),
  );
  return {
    source_type: "fixed_expense",
    expense,
    allocations: allocate(expense.cost_fen, usage, expense.creditor_id).map(
      (s) => ({ ...s, consumption: "0" }),
    ),
    creditor_name: userName(expense.creditor_id),
    can_settle: expense.status === "open",
    digest: `expense-${expense.id}-${expense.version}`,
  };
}

/** Pending orders between each pair of users, netted against each other. */
function balances(): (NetBalance & { order_ids: number[] })[] {
  const pairs = new Map<string, Order[]>();
  for (const o of db.orders.filter((o) => o.status === "pending")) {
    const key = [o.payer_id, o.creditor_id].sort((a, b) => a - b).join(":");
    pairs.set(key, [...(pairs.get(key) ?? []), o]);
  }
  return [...pairs.entries()].map(([key, orders]) => {
    const [user_a, user_b] = key.split(":").map(Number);
    const owed = (payer: number) =>
      orders
        .filter((o) => o.payer_id === payer)
        .reduce((sum, o) => sum + o.amount_fen, 0);
    const a_to_b_fen = owed(user_a);
    const b_to_a_fen = owed(user_b);
    const net = a_to_b_fen - b_to_a_fen;
    return {
      user_a,
      user_b,
      name_a: userName(user_a),
      name_b: userName(user_b),
      a_to_b_fen,
      b_to_a_fen,
      offset_fen: Math.min(a_to_b_fen, b_to_a_fen),
      amount_fen: Math.abs(net),
      payer_id: net === 0 ? null : net > 0 ? user_a : user_b,
      creditor_id: net === 0 ? null : net > 0 ? user_b : user_a,
      order_count: orders.length,
      digest: `preview-${orders.map((o) => `${o.id}.${o.version}`).join("-")}`,
      order_ids: orders.map((o) => o.id),
    };
  });
}
function netDetail<T extends NetBalance & { order_ids: number[] }>({
  order_ids,
  ...value
}: T): NetDetail {
  return {
    ...value,
    orders: db.orders.filter((o) => order_ids.includes(o.id)),
  };
}

function operationStatus(): OperationStatus {
  return {
    last_sync: at(0.002),
    sync_error: null,
    accounts: { checked_at: at(0), error: null },
    pending_deletions: db.deletions.length,
    checkpoint: {
      mode: "incremental",
      watermark: 482_113,
      last_reconciled: at(0.3),
    },
    upstream_sources: [
      {
        account_id: 101,
        account_name: "Claude Max 甲",
        kind: "new_api",
        auth: "access_token",
        discovery: "ok",
        discovery_error: null,
        origin: "https://upstream.example.invalid",
        generation: 2,
        covered_from: at(48),
        covered_all: false,
        covered_until: at(0.1),
        last_success_at: at(0.1),
        last_error_code: null,
        latest_rate: null,
        latest_record_at: at(0.12),
        refunds_available: true,
        daily_days: null,
        checked_at: at(0.1),
      },
      {
        account_id: 103,
        account_name: "Codex 团队 1 号",
        kind: "sub2api_rate",
        auth: "api_key",
        discovery: "ok",
        discovery_error: null,
        origin: "https://relay.example.invalid",
        generation: 1,
        covered_from: null,
        covered_all: true,
        covered_until: at(0.4),
        last_success_at: at(0.4),
        last_error_code: null,
        latest_rate: "0.62",
        latest_record_at: at(0.5),
        refunds_available: false,
        daily_days: 30,
        checked_at: at(0.4),
      },
      {
        account_id: 102,
        account_name: "Claude Max 乙",
        kind: null,
        auth: null,
        discovery: "error",
        discovery_error: "http_5xx",
        origin: "https://upstream.example.invalid",
        generation: null,
        covered_from: null,
        covered_all: false,
        covered_until: null,
        last_success_at: null,
        last_error_code: null,
        latest_rate: null,
        latest_record_at: null,
        refunds_available: false,
        daily_days: null,
        checked_at: at(0.2),
      },
      {
        account_id: 107,
        account_name: "Claude Max 旧号",
        kind: null,
        auth: null,
        discovery: "disabled",
        discovery_error: "not_listed",
        origin: null,
        generation: null,
        covered_from: null,
        covered_all: false,
        covered_until: null,
        last_success_at: null,
        last_error_code: null,
        latest_rate: null,
        latest_record_at: null,
        refunds_available: false,
        daily_days: null,
        checked_at: null,
      },
    ],
    upstream_companion: {
      enabled: true,
      last_attempt_at: at(0.05),
      last_success_at: at(0.05),
      last_error_code: null,
      accounts: 3,
    },
  };
}

function auditRows(query: URLSearchParams) {
  const action = query.get("action");
  const from = query.get("from");
  const to = query.get("to");
  return db.audits.filter(
    (a) =>
      (!action || a.action === action) &&
      (!from || a.created_at >= from) &&
      (!to || a.created_at < to),
  );
}
const csvCell = (value: unknown) => `"${String(value).replaceAll('"', '""')}"`;
function csv(rows: unknown[][]) {
  return rows.map((row) => row.map(csvCell).join(",")).join("\r\n") + "\r\n";
}

function billPreview(c: Cycle, body: Body): BillPreview {
  const usage = account(c.account_id)?.usage ?? {};
  const cost_fen = Math.round(usageTotal(usage) * 0.74 * 720);
  const matchedOnly = body.allocation_mode === "matched_only";
  const billable = matchedOnly ? Math.round(cost_fen * 0.94) : cost_fen;
  const id = `bill-${nextId()}`;
  const mode = matchedOnly ? "matched_only" : "proportional";
  const file_name = String(body.file_name ?? "usage.csv");
  db.billPreviews.set(id, { cost_fen: billable, mode });
  return {
    id,
    allocation_mode: mode,
    cost_fen,
    billable_cost_fen: billable,
    total: (cost_fen / 720).toFixed(6),
    matched_amount: ((cost_fen / 720) * 0.94).toFixed(6),
    unmatched_amount: ((cost_fen / 720) * 0.06).toFixed(6),
    matched_count: 812,
    unmatched_count: 37,
    outside_count: 4,
    outside_amount: "1.250000",
    local_unmatched_count: 12,
    record_count: 853,
    file_name,
    end: String(body.end ?? at(0)),
    version: c.version,
    allocations: allocate(billable, usage, c.creditor_id),
    can_confirm: true,
    coverage_warning: null,
  };
}

function vendorBillPreview(p: FakePeriod, body: Body): VendorBillPreview {
  const members = p.member_ids.map((id) => cycle(id));
  const manual = body.manual_basis as VendorBillPreview["manual_basis"];
  const localOnly = manual?.source === "local_only";
  const id = `bill-${nextId()}`;
  const file_name = String(body.file_name ?? "group-usage.csv");
  db.billPreviews.set(id, { cost_fen: p.cost_fen });
  const total = members.reduce(
    (sum, m) => sum + usageTotal(account(m.account_id)?.usage ?? {}),
    0,
  );
  return {
    id,
    cost_fen: p.cost_fen,
    bill_total_fen: localOnly ? null : p.cost_fen,
    upstream_total_fen: localOnly ? null : p.cost_fen,
    total: localOnly ? null : (p.cost_fen / 720).toFixed(6),
    matched_amount: (total * 0.7).toFixed(6),
    unmatched_amount: (total * 0.05).toFixed(6),
    difference_amount: "0.420000",
    matched_count: 3120,
    unmatched_count: 58,
    outside_count: 9,
    outside_amount: "2.100000",
    local_unmatched_count: 2,
    record_count: 3187,
    file_name,
    end: String(body.end ?? at(0)),
    version: p.version,
    allocations: [],
    can_confirm: true,
    basis: localOnly
      ? "local_consumption"
      : manual
        ? "manual_supplement"
        : "matched_upstream",
    coverage_warnings: [],
    ...(manual ? { manual_basis: manual } : {}),
    local_unmatched: members.slice(0, 2).map((m, i) => ({
      usage_id: 9000 + i,
      account_id: m.account_id,
      user_id: (i % 3) + 1,
      created_at: at(3 + i),
      model: i ? "gpt-5.2-codex" : "gpt-5.2",
      local_amount: "0.350000",
      rate: i ? null : "0.62",
      amount: i ? "0" : "0.217000",
      reason: i ? "ambiguous" : "missing",
    })),
    accounts: members.map((m) => {
      const cost_fen = cycleCost(m);
      const usage = account(m.account_id)?.usage ?? {};
      return {
        account_id: m.account_id,
        cycle_id: m.id,
        name: m.name,
        amount_fen: cost_fen,
        total_consumption: usageTotal(usage).toFixed(6),
        allocations: allocate(cost_fen, usage, m.creditor_id),
      };
    }),
  };
}

/** Closes cycles and fixed expenses and writes one pending order per payer. */
function settle(ids: number[], expenseIds: number[], body: Body) {
  const settlement_id = nextId();
  const end = at(0);
  const bill = (
    allocations: Share[],
    creditor_id: number,
    cycle_id: number | null,
    account_name: string,
    start: string,
  ) => {
    for (const share of allocations) {
      if (share.user_id === creditor_id || !share.amount_fen) continue;
      db.orders.unshift({
        id: nextId(),
        settlement_id,
        cycle_id,
        source_type: cycle_id === null ? "fixed_expense" : "account_cycle",
        payer_id: share.user_id,
        creditor_id,
        payer_name: share.user_name,
        creditor_name: userName(creditor_id),
        account_name,
        amount_fen: share.amount_fen,
        status: "pending",
        batch_id: null,
        version: 1,
        start,
        end,
        created_at: end,
        drift: false,
      });
    }
  };
  const deleteIds = new Set((body.delete_cycle_ids as number[]) ?? []);
  const deletions: DeletionJob[] = [];
  for (const id of ids) {
    const c = cycle(id);
    if (c.status !== "open") reject(409, "周期已结算，请刷新后重试");
    bill(calculation(c, end).allocations, c.creditor_id, c.id, c.name, c.start);
    Object.assign(c, {
      status: "settled",
      end,
      settlement_id,
      version: c.version + 1,
      start_locked: true,
    });
    const group = periodOf(c);
    if (group && group.period.status === "open")
      Object.assign(group.period, {
        status: "settled",
        end,
        version: group.period.version + 1,
      });
    if (deleteIds.has(id)) {
      const job: DeletionJob = {
        id: nextId(),
        account_id: c.account_id,
        account_name: c.name,
        settlement_id,
        status: "queued",
        version: 1,
        error: null,
        updated_at: end,
      };
      deletions.push(job);
      db.deletions.unshift(job);
    }
    record(group ? "settle_vendor" : "settle", c.id);
  }
  for (const id of expenseIds) {
    const expense = db.expenses.find((e) => e.id === id);
    if (!expense || expense.status !== "open")
      reject(409, "固定费用已结算，请刷新后重试");
    bill(
      expenseCalculation(expense).allocations,
      expense.creditor_id,
      null,
      expense.name,
      expense.incurred_on,
    );
    Object.assign(expense, {
      status: "settled",
      settlement_id,
      version: expense.version + 1,
    });
    record("settle_expense", expense.id);
  }
  return deletions.length ? { deletions } : {};
}

function voidSettlement(settlement_id: number) {
  const orders = db.orders.filter((o) => o.settlement_id === settlement_id);
  if (orders.some((o) => o.status === "paid" || o.status === "submitted"))
    reject(409, "已报已付或结清的账目无法作废");
  for (const o of orders)
    Object.assign(o, { status: "void", version: o.version + 1 });
  for (const c of db.cycles.filter((c) => c.settlement_id === settlement_id)) {
    Object.assign(c, {
      status: "open",
      end: null,
      settlement_id: null,
      version: c.version + 1,
      start_locked: false,
    });
    const group = periodOf(c);
    if (group)
      Object.assign(group.period, {
        status: "open",
        end: null,
        version: group.period.version + 1,
      });
  }
  for (const e of db.expenses.filter((e) => e.settlement_id === settlement_id))
    Object.assign(e, {
      status: "open",
      settlement_id: null,
      version: e.version + 1,
    });
  db.deletions = db.deletions.filter((j) => j.settlement_id !== settlement_id);
}

function openCycle(a: FakeAccount, body: Body): Cycle {
  const mode = (body.start_mode ?? "exact") as Cycle["start_mode"];
  const start =
    typeof body.start === "string" ? body.start : at(a.created_days);
  const created: Cycle = {
    id: nextId(),
    account_id: a.id,
    name: String(body.name || a.name),
    cost_fen: fen(body.cost ?? 0),
    creditor_id: Number(body.creditor_id ?? me.id),
    start,
    end: null,
    status: "open",
    version: 1,
    settlement_id: null,
    start_mode: mode,
    start_confirmed: mode === "exact",
    cost_kind: "exact",
  };
  db.cycles.push(created);
  a.kind = "paid";
  a.profile_version = (a.profile_version ?? 0) + 1;
  return created;
}

function read(parts: string[], query: URLSearchParams): unknown {
  const [root, a, b, c, d] = parts;
  const id = Number(a);
  switch (root) {
    case "me":
      return me;
    case "bootstrap":
      return {
        me,
        overview: overview(),
        vendors: vendorsReply(true),
        account_state: accountState(),
      };
    case "overview":
      return overview();
    case "catalog":
      return catalog();
    case "history":
      return {
        account_revision: revision(),
        cycles: [...db.cycles]
          .sort((x, y) => y.start.localeCompare(x.start))
          .map(decorate),
      };
    case "audit": {
      const before = Number(query.get("before")) || Infinity;
      const rows = auditRows(query).filter((row) => row.id < before);
      const items = rows.slice(0, 50);
      return {
        items,
        next_before:
          rows.length > items.length ? items[items.length - 1].id : null,
      };
    }
    case "audit-export":
      return {
        file_name: "settlement-audit.csv",
        content: csv([
          ["时间", "操作人", "操作", "对象"],
          ...auditRows(query).map((row) => [
            row.created_at,
            row.actor_name,
            row.action,
            row.entity_id,
          ]),
        ]),
      };
    case "operations":
      return operationStatus();
    case "accounts":
      return accountState();
    case "account-deletions":
      return { items: db.deletions };
    case "vendors":
      return vendorsReply(query.get("view") === "summary");
    case "cycles":
      if (b === "start-candidate")
        return {
          version: cycle(id).version,
          anchor: query.get("after") ?? cycle(id).start,
          usage: {
            id: 73_001,
            created_at: query.get("after") ?? cycle(id).start,
          },
        };
      if (b === "bill-previews" && d === "unmatched-export")
        return unmatchedFile(c, cycle(id).name);
      return calculation(cycle(id));
    case "vendor-periods":
      if (b === "bill-previews" && d === "unmatched-export")
        return unmatchedFile(c, `period-${id}`);
      break;
    case "expenses": {
      const all = db.expenses.map(expenseCalculation);
      if (!a) return { expenses: all };
      return (
        all.find((e) => e.expense.id === id) ?? reject(404, "固定费用不存在")
      );
    }
    case "netting":
      if (a === "balances" && !b)
        return {
          balances: balances().map(({ order_ids: _, ...rest }) => rest),
        };
      if (a === "balances") {
        const pair = balances().find(
          (x) => x.user_a === Number(b) && x.user_b === Number(c),
        );
        return pair ? netDetail(pair) : reject(404, "没有待结清的订单");
      }
      if (a === "payments" && !b)
        return {
          payments: db.payments.map(
            ({ order_ids: _, note: _n, reference: _r, ...rest }) => rest,
          ),
        };
      if (a === "payments") {
        const payment = db.payments.find((p) => p.id === Number(b));
        return payment ? netDetail(payment) : reject(404, "转账记录不存在");
      }
      break;
    case "orders": {
      if (!a) return { orders: db.orders };
      const order = db.orders.find((o) => o.id === id);
      if (!order) return reject(404, "订单不存在");
      const expense = db.expenses.find(
        (e) => e.settlement_id === order.settlement_id,
      );
      return {
        order,
        drift: order.drift,
        snapshot:
          order.cycle_id === null && expense
            ? expenseCalculation(expense)
            : calculation(cycle(order.cycle_id ?? 0)),
      };
    }
  }
  return reject(404, "预览未提供此结算接口");
}

function unmatchedFile(previewId: string, name: string) {
  if (!db.billPreviews.has(previewId))
    reject(404, "账单预览已过期，请重新上传");
  return {
    file_name: `unmatched-${name}.csv`,
    content: csv([
      ["时间", "模型", "上游金额", "原因"],
      [at(2), "claude-opus-4-5", "0.412000", "本地无对应请求"],
      [at(1), "claude-sonnet-4-5", "0.088000", "本地无对应请求"],
    ]),
  };
}

function write(method: string, parts: string[], body: Body): unknown {
  const [root, a, b] = parts;
  const id = Number(a);
  switch (root) {
    case "cycles": {
      if (!a) {
        const target = account(Number(body.account_id));
        if (!target || target.deleted)
          return reject(409, "账号已删除，请选择其他账号");
        const created = openCycle(target, body);
        record("create_cycle", created.id);
        return { id: created.id, version: created.version };
      }
      const c = cycle(id);
      if (b === "bill-previews") {
        checkVersion(c.version, body);
        return billPreview(c, body);
      }
      checkVersion(c.version, body);
      if (b === "bill-confirm") {
        const preview = db.billPreviews.get(String(body.preview_id));
        if (!preview) return reject(404, "账单预览已过期，请重新上传");
        Object.assign(c, {
          cost_fen: preview.cost_fen,
          cost_source: "upstream_bill",
          bill_allocation_mode: preview.mode,
          bill_import_id: nextId(),
          bill_end: at(0),
        });
        record("import_bill", c.id);
      } else if (b === "start-confirm") {
        Object.assign(c, {
          start: String(body.start),
          start_lower: null,
          start_upper: null,
          start_mode: "exact",
          start_confirmed: true,
        });
        record("confirm_cycle_start", c.id);
      } else if (!b && method === "PATCH") {
        const before = c.cost_fen;
        if (typeof body.start === "string" && body.start !== c.start)
          Object.assign(c, {
            start_lower: null,
            start_upper: null,
            start_confirmed: body.start_mode === "exact",
          });
        Object.assign(c, {
          name: String(body.name ?? c.name),
          cost_fen: body.cost === undefined ? c.cost_fen : fen(body.cost),
          creditor_id: Number(body.creditor_id ?? c.creditor_id),
          start: typeof body.start === "string" ? body.start : c.start,
          start_mode: body.start_mode ?? c.start_mode,
          ...(body.cost_source === undefined
            ? {}
            : {
                cost_source: body.cost_source,
                bill_import_id: null,
                bill_end: null,
              }),
        });
        record("edit_cycle", c.id, {
          before: { cost_fen: before },
          after: { cost_fen: c.cost_fen },
        });
      } else break;
      c.version += 1;
      return { id: c.id, version: c.version };
    }
    case "accounts": {
      const target = account(id);
      if (!target || target.deleted)
        return reject(409, "账号已删除，请选择其他账号");
      if (b === "free") {
        target.kind = "free";
        target.name = String(body.name || target.name);
        target.profile_version = (target.profile_version ?? 0) + 1;
        record("mark_free", id);
        return { ok: true };
      }
      if (b === "upgrade-paid") {
        const created = openCycle(target, body);
        record("upgrade_paid", id);
        return { id: created.id, version: created.version };
      }
      break;
    }
    case "account-deletions": {
      const job = db.deletions.find((j) => j.id === id);
      if (!job) return reject(404, "删除任务不存在");
      checkVersion(job.version, body);
      if (b === "retry") {
        Object.assign(job, {
          status: "queued",
          error: null,
          version: job.version + 1,
          updated_at: at(0),
        });
        record("retry_account_deletion", job.account_id);
        return { ok: true };
      }
      if (b === "cancel") {
        db.deletions = db.deletions.filter((j) => j !== job);
        record("cancel_account_deletion", job.account_id);
        return { ok: true };
      }
      break;
    }
    case "vendors": {
      const accountIds = (body.account_ids as number[]) ?? [];
      const join = (period: FakePeriod, creditor_id: number) => {
        for (const accountId of accountIds) {
          const target = account(accountId);
          if (!target || target.deleted)
            reject(409, "账号已删除，请选择其他账号");
          let open = db.cycles.find(
            (c) => c.account_id === accountId && c.status === "open",
          );
          if (!open)
            open = openCycle(target, {
              cost: 0,
              creditor_id,
              start: period.start,
            });
          period.member_ids.push(open.id);
        }
      };
      if (!a) {
        const vendorId = nextId();
        const created: FakeVendor = {
          id: vendorId,
          name: String(body.name),
          cost_fen: fen(body.cost),
          creditor_id: Number(body.creditor_id),
          version: 1,
          archived_at: null,
          account_ids: accountIds,
          periods: [
            {
              id: nextId(),
              vendor_id: vendorId,
              name: String(body.name),
              cost_fen: fen(body.cost),
              creditor_id: Number(body.creditor_id),
              start: String(body.start ?? at(0)),
              end: null,
              start_mode: (body.start_mode ?? "exact") as Cycle["start_mode"],
              start_confirmed: (body.start_mode ?? "exact") === "exact",
              version: 1,
              status: "open",
              member_ids: [],
            },
          ],
        };
        join(created.periods[0], created.creditor_id);
        db.vendors.unshift(created);
        record("save_vendor", vendorId);
        return { id: vendorId, version: 1 };
      }
      const vendor = db.vendors.find((v) => v.id === id);
      if (!vendor) return reject(404, "账号组不存在");
      checkVersion(vendor.version, body);
      const open = vendor.periods.find((p) => p.status === "open");
      if (b === "members" && open) {
        join(open, open.creditor_id);
        vendor.account_ids.push(...accountIds);
        open.version += 1;
        record("add_vendor_members", id);
      } else if (b === "members") {
        // A settled group takes them in from its next period on.
        for (const accountId of accountIds) {
          const target = account(accountId);
          if (target) target.kind = "paid";
        }
        vendor.account_ids.push(...accountIds);
        record("add_vendor_members", id);
      } else if (b === "renew" && !open) {
        const previous = vendor.periods[0];
        const renewed: FakePeriod = {
          id: nextId(),
          vendor_id: id,
          name: vendor.name,
          cost_fen: fen(body.cost),
          creditor_id: Number(body.creditor_id),
          start: previous?.end ?? at(0),
          end: null,
          start_mode: "exact",
          start_confirmed: true,
          version: 1,
          status: "open",
          member_ids: [],
        };
        vendor.periods.unshift(renewed);
        // Every live member starts a new cycle where the last period ended.
        for (const accountId of vendor.account_ids) {
          const target = account(accountId);
          if (target && !target.deleted)
            renewed.member_ids.push(
              openCycle(target, {
                cost: 0,
                creditor_id: renewed.creditor_id,
                start: renewed.start,
              }).id,
            );
        }
        record("renew_vendor", id);
      } else if (b === "archive") {
        if (open) return reject(409, "账号组还有进行中的周期，不能归档");
        vendor.archived_at = at(0);
        for (const accountId of vendor.account_ids) {
          const target = account(accountId);
          if (target)
            Object.assign(target, {
              kind: "unconfigured",
              profile_version: null,
            });
        }
        vendor.account_ids = [];
        record("archive_vendor", id);
      } else break;
      vendor.version += 1;
      return { id, version: vendor.version };
    }
    case "vendor-periods": {
      const owner = db.vendors.find((v) => v.periods.some((p) => p.id === id));
      const target = owner?.periods.find((p) => p.id === id);
      if (!owner || !target) return reject(404, "账号组周期不存在");
      checkVersion(target.version, body);
      if (b === "bill-previews") return vendorBillPreview(target, body);
      if (b === "bill-confirm") {
        if (!db.billPreviews.has(String(body.preview_id)))
          return reject(404, "账单预览已过期，请重新上传");
        Object.assign(target, { bill_import_id: nextId(), bill_end: at(0) });
        record("confirm_vendor_bill", id);
      } else if (b === "start-confirm") {
        Object.assign(target, {
          start: String(body.start),
          start_mode: "exact",
          start_confirmed: true,
        });
        record("confirm_vendor_start", id);
      } else if (b === "void") {
        const settlementId = cycle(target.member_ids[0]).settlement_id;
        if (target.status === "open" || settlementId === null)
          return reject(409, "账号组周期尚未结算");
        voidSettlement(settlementId);
        owner.archived_at = null;
        record("void_vendor", id);
        return { ok: true };
      } else if (!b && method === "PATCH") {
        Object.assign(target, {
          cost_fen: body.cost === undefined ? target.cost_fen : fen(body.cost),
          creditor_id: Number(body.creditor_id ?? target.creditor_id),
          start: typeof body.start === "string" ? body.start : target.start,
          start_mode: body.start_mode ?? target.start_mode,
          start_confirmed:
            body.start === target.start && body.start_mode === target.start_mode
              ? target.start_confirmed
              : body.start_mode === "exact",
          ...(body.cost_source === "manual"
            ? { bill_import_id: null, bill_end: null, manual_basis: undefined }
            : {}),
        });
        record("save_vendor_period", id);
      } else break;
      target.version += 1;
      return { id, version: target.version };
    }
    case "expenses": {
      const fields = {
        name: String(body.name),
        cost_fen: fen(body.cost),
        incurred_on: String(body.incurred_on),
        creditor_id: Number(body.creditor_id),
        allocation_mode: body.allocation_mode as Expense["allocation_mode"],
        members: (
          (body.members as { user_id: number; percent?: string }[]) ?? []
        ).map((m) => ({
          user_id: m.user_id,
          ...(m.percent ? { weight: Math.round(Number(m.percent) * 100) } : {}),
        })),
      };
      if (!a) {
        const created: Expense = {
          ...fields,
          id: nextId(),
          status: "open",
          version: 1,
          settlement_id: null,
        };
        db.expenses.unshift(created);
        record("create_expense", created.id);
        return { id: created.id, version: 1 };
      }
      const expense = db.expenses.find((e) => e.id === id);
      if (!expense) return reject(404, "固定费用不存在");
      checkVersion(expense.version, body);
      Object.assign(expense, fields, { version: expense.version + 1 });
      record("edit_expense", id);
      return { id, version: expense.version };
    }
    case "previews": {
      const ids = (body.ids as number[]) ?? [];
      const expenseIds = (body.expense_ids as number[]) ?? [];
      const end = typeof body.end === "string" && body.end ? body.end : at(0);
      const preview: Preview = {
        id: `preview-${nextId()}`,
        expires_at: new Date(Date.now() + 10 * 60_000).toISOString(),
        cycles: ids.map((cycleId) => calculation(cycle(cycleId), end)),
        expenses: db.expenses
          .filter((e) => expenseIds.includes(e.id))
          .map(expenseCalculation),
      };
      db.previews.set(preview.id, { ids, expenseIds });
      return preview;
    }
    case "settlements": {
      if (b === "void") {
        voidSettlement(id);
        record("void", id);
        return { ok: true };
      }
      const preview = db.previews.get(String(body.preview_id));
      if (!preview) return reject(409, "预览已过期，请重新核算");
      db.previews.delete(String(body.preview_id));
      return settle(preview.ids, preview.expenseIds, body);
    }
    case "netting": {
      if (a !== "payments") break;
      const pair = balances().find(
        (x) => x.user_a === body.user_a && x.user_b === body.user_b,
      );
      if (!pair || pair.digest !== body.digest)
        return reject(409, "订单已变化，请刷新后重试");
      const paymentId = nextId();
      for (const o of db.orders.filter((o) => pair.order_ids.includes(o.id)))
        Object.assign(o, {
          status: "paid",
          paid_at: at(0),
          netting_payment_id: paymentId,
          version: o.version + 1,
        });
      db.payments.unshift({
        ...pair,
        id: paymentId,
        created_at: at(0),
        ...(body.note ? { note: String(body.note) } : {}),
        ...(body.reference ? { reference: String(body.reference) } : {}),
      });
      record("netting_payment", paymentId);
      return { id: paymentId };
    }
    case "orders": {
      const order = db.orders.find((o) => o.id === id);
      if (!order || b !== "actions") break;
      checkVersion(order.version, body);
      if (body.action !== "mark_paid") return reject(400, "不支持的操作");
      const batch = db.orders.filter((o) =>
        order.batch_id ? o.batch_id === order.batch_id : o === order,
      );
      for (const o of batch)
        Object.assign(o, {
          status: "paid",
          paid_at: at(0),
          version: o.version + 1,
        });
      record("mark_paid", id);
      return { ok: true };
    }
  }
  return reject(404, "预览未提供此结算接口");
}

/** Answers one `/settlement/...` request of the browser preview. */
export function settlementPreview(method: string, path: string, body: Body) {
  const [pathname, search = ""] = path
    .replace(/^\/settlement\//, "")
    .split("?");
  const parts = pathname.split("/").filter(Boolean);
  const result =
    method === "GET"
      ? read(parts, new URLSearchParams(search))
      : write(method, parts, body);
  // A write changes what the account list is derived from.
  if (method !== "GET") db.revision += 1;
  return structuredClone(result);
}
