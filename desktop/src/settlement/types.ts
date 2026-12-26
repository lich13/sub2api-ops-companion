// Wire types of the settlement API, as passed through unchanged by the desktop API.
export type StartMode =
  "exact" | "date_estimate" | "minute_estimate" | "earliest_usage";
type CostKind = "exact" | "estimated";
export type BillMode = "proportional" | "matched_only";
export type ManualBasis = {
  source: "upstream" | "local_only";
  rates: { account_id: number; rate: string }[];
  ambiguous_usage_ids: number[];
};
export type LocalUnmatched = {
  usage_id: number;
  account_id: number;
  user_id: number;
  created_at: string;
  model: string;
  local_amount: string;
  rate: string | null;
  amount: string;
  reason: "missing" | "ambiguous";
};
export type ManualSummary = {
  source: "upstream" | "local_only";
  amount: string;
  accounts: {
    account_id: number;
    rate: string | null;
    request_count: number;
    excluded_count: number;
    local_amount: string;
    amount: string;
  }[];
};
export type AccountState = {
  revision: string;
  active_ids: number[];
  accounts?: { id: number; name: string }[];
  checked_at: string | null;
  error: string | null;
};
export type DeletionJob = {
  id: number;
  account_id: number;
  account_name: string;
  settlement_id: number;
  status: string;
  version: number;
  error: string | null;
  updated_at: string;
};
/** The administrator the server records App operations under. */
export type Actor = {
  id: number;
  name: string;
  role: "admin" | "user";
  version?: string;
};
/** amount_fen/share are null with pending=true while an upstream-blocked cycle cannot be allocated yet. */
export type Share = {
  user_id: number;
  user_name: string;
  consumption: string;
  amount_fen: number | null;
  share: string | null;
  pending?: boolean;
  self_covered: boolean;
  upstream_amount?: string | null;
  estimated_amount?: string | null;
  /** Upstream tool-call fees of this user's requests, already included in upstream_amount. */
  tool_amount?: string | null;
  /** Number of this user's requests with tool-call fees; null like tool_amount. */
  tool_count?: number | null;
  /** Upstream deductions of this user's failed requests, apart from upstream_amount; only when the cycle has any. */
  attributed_amount?: string;
};
export type UpstreamKind = "new_api" | "sub2api_rate";
export type UpstreamAuth = "access_token" | "api_key";
export type UpstreamDiscovery =
  "ok" | "unsupported" | "error" | "pending" | "disabled";
export type UpstreamBasis = "auto" | "local";
export type UpstreamStatus =
  | "ok"
  | "partial"
  | "backfilling"
  | "stale"
  | "no_match"
  | "zero_upstream"
  | "blocked";
/** Amounts are decimal strings in upstream USD quota units, not CNY. */
export type UpstreamSummary = {
  kind: UpstreamKind;
  label: string;
  status: UpstreamStatus | null;
  basis: UpstreamBasis;
  covered_until?: string | null;
  available?: boolean;
  matched_count?: number;
  matched_local_amount?: string;
  matched_upstream_amount?: string;
  unmatched_local_count?: number;
  unmatched_local_amount?: string;
  upstream_only_count?: number;
  upstream_only_amount?: string;
  refund_amount?: string;
  ratio?: string | null;
  // Added with automatic source discovery; snapshots computed before that lack them.
  auth?: UpstreamAuth | null;
  // null when the cycle uses local consumption (basis "local").
  tool_amount?: string | null;
  tool_count?: number | null;
  refunds_available?: boolean;
  daily_matched_count?: number | null;
  // Upstream deductions without a local record that a failed request or the
  // conversation they continue (context_*, a part of them) assigns to a user, only
  // when there are any; attributed_applied tells whether the split uses them.
  attributed_count?: number;
  attributed_amount?: string;
  attributed_applied?: boolean;
  context_count?: number;
  context_amount?: string;
  // Upstream deductions of the model tests of Sub2Ops, only when there are any.
  own_request_count?: number;
  own_request_amount?: string;
};
/** Read-only admin view of an automatically discovered upstream source. */
export type UpstreamSource = {
  account_id: number;
  account_name: string | null;
  kind: UpstreamKind | null;
  auth: UpstreamAuth | null;
  discovery: UpstreamDiscovery;
  discovery_error: string | null;
  origin: string | null;
  generation: number | null;
  covered_from: string | null;
  covered_until: string | null;
  /** Coverage has no lower bound; covered_from is null then. */
  covered_all: boolean;
  last_success_at: string | null;
  last_error_code: string | null;
  latest_rate: string | null;
  latest_record_at: string | null;
  refunds_available: boolean;
  daily_days: number | null;
  checked_at: string | null;
};
/** Where the API-key credentials for upstream discovery were last read from. */
export type UpstreamCompanion = {
  enabled: boolean;
  last_attempt_at: string | null;
  last_success_at: string | null;
  last_error_code: string | null;
  accounts: number | null;
};
export type Cycle = {
  allocation_pending?: boolean;
  vendor_id?: number | null;
  vendor_period_id?: number | null;
  vendor_period_version?: number | null;
  vendor_period_name?: string | null;
  account_deleted?: boolean | number;
  current_name?: string;
  id: number;
  account_id: number;
  name: string;
  cost_fen: number;
  creditor_id: number;
  start: string;
  end: string | null;
  status: string;
  version: number;
  settlement_id: number | null;
  creditor_name?: string;
  drift?: boolean;
  start_mode?: StartMode;
  start_lower?: string | null;
  start_upper?: string | null;
  start_confirmed?: boolean;
  start_locked?: boolean;
  cost_kind?: CostKind;
  cost_warning?: string | null;
  cost_source?: string | null;
  bill_import_id?: number | null;
  bill_end?: string | null;
  bill_allocation_mode?: BillMode;
  billable_cost_fen?: number | null;
  start_warning?: string | null;
  can_settle?: boolean;
  upstream_basis?: UpstreamBasis;
};
export type Account = {
  vendor_id?: number | null;
  display?: { cost_multiplier: string | null; settled: boolean };
  vendor_period?: VendorPeriod;
  allocation_pending?: boolean;
  id: number;
  name: string;
  platform: string;
  kind: string;
  deleted: boolean;
  profile_version: number | null;
  cycle: Cycle | null;
  mine?: Share | null;
  total_consumption?: string | null;
  data_error?: string | null;
  creditor_name?: string;
  drift?: boolean;
  record_count?: number | null;
  start_mode?: StartMode;
  start_lower?: string | null;
  start_upper?: string | null;
  start_confirmed?: boolean;
  start_warning?: string | null;
  can_settle?: boolean;
  cost_kind?: CostKind;
  cost_warning?: string | null;
  upstream?: UpstreamSummary;
};
export type Overview = {
  vendor_totals?: {
    id: number;
    members: {
      cycle_id: number;
      amount_fen: number | null;
      allocation_pending: boolean;
    }[];
  }[];
  unread_count?: number;
  account_revision?: string;
  account_sync_error?: string | null;
  accounts: Account[];
  estimated_fen: number | null;
  pending_fen: number;
  receivable_fen: number;
  last_sync: string;
  sync_error: string | null;
  coverage_from: string;
};
export type Catalog = {
  account_revision?: string;
  account_sync_error?: string | null;
  accounts: {
    id: number;
    name: string;
    platform: string;
    status: string;
    deleted: boolean;
    created_at: string;
    earliest_usage_at?: string | null;
  }[];
  users: { id: number; name: string }[];
  coverage_from: string;
};
export type Order = {
  id: number;
  settlement_id: number;
  cycle_id: number | null;
  incurred_on?: string | null;
  source_type?: "account_cycle" | "fixed_expense";
  payer_id: number;
  creditor_id: number;
  payer_name: string;
  creditor_name: string;
  account_name: string;
  amount_fen: number;
  status: string;
  batch_id: number | null;
  version: number;
  start: string;
  end: string;
  created_at: string;
  submitted_at?: string;
  paid_at?: string;
  netting_payment_id?: number | null;
  drift: boolean;
};
export type Calculation = {
  vendor_period?: VendorPeriod;
  allocation_pending?: boolean;
  display?: { cost_multiplier: string | null; settled: boolean };
  cycle: Cycle;
  end: string;
  total_consumption: string;
  allocations: Share[];
  record_count: number;
  creditor_name?: string;
  drift?: boolean;
  data_quality?: string;
  start_mode?: StartMode;
  start_lower?: string | null;
  start_upper?: string | null;
  start_confirmed?: boolean;
  start_warning?: string | null;
  can_settle?: boolean;
  cost_kind?: CostKind;
  cost_warning?: string | null;
  upstream?: UpstreamSummary;
  bill?: {
    manual_basis?: ManualBasis;
    manual_summary?: ManualSummary;
    upstream_total_fen?: number | null;
    allocation_mode?: BillMode;
    cost_fen?: number;
    billable_cost_fen?: number;
    import_id?: number;
    file_name?: string;
    unmatched_count: number;
    unmatched_amount: string;
    outside_count?: number;
    outside_amount?: string;
    matched_count?: number;
    matched_amount?: string;
    local_unmatched_count?: number;
  };
};
export type VendorPeriod = {
  manual_basis?: ManualBasis;
  manual_basis_id?: number | null;
  id: number;
  vendor_id: number;
  name: string;
  cost_fen: number;
  creditor_id: number;
  creditor_name?: string;
  start: string;
  end: string | null;
  bill_end?: string | null;
  start_mode?: StartMode;
  start_confirmed: boolean | number;
  version: number;
  status?: string;
  members?: Cycle[];
  member_ids?: number[];
  bill_import_id?: number | null;
  basis?: "matched_upstream" | "local_consumption" | "manual_supplement";
};
export type Vendor = {
  id: number;
  name: string;
  cost_fen: number;
  creditor_id: number;
  creditor_name?: string;
  version: number;
  archived_at: string | null;
  periods: VendorPeriod[];
  current_members?: {
    account_id: number;
    name: string;
    account_deleted: boolean | number;
    profile_version: number;
    renewal_excluded?: boolean | number;
  }[];
};
export type VendorBillPreview = BillPreview & {
  manual_basis?: ManualBasis;
  manual_summary?: ManualSummary;
  local_unmatched?: LocalUnmatched[];
  upstream_total_fen?: number | null;
  difference_amount?: string;
  bill_total_fen: number | null;
  accounts: {
    account_id: number;
    cycle_id: number;
    name: string;
    amount_fen: number | null;
    total_consumption: string;
    allocations: Share[];
  }[];
  basis: "matched_upstream" | "local_consumption" | "manual_supplement";
  coverage_warnings: { account_id: number; warning: string }[];
};
export type Expense = {
  id: number;
  name: string;
  cost_fen: number;
  incurred_on: string;
  creditor_id: number;
  allocation_mode: "equal" | "custom";
  members?: {
    user_id: number;
    weight?: number;
  }[];
  status?: string;
  version: number;
  settlement_id?: number | null;
};
export type ExpenseCalculation = {
  source_type: "fixed_expense";
  expense: Expense;
  allocations: Share[];
  creditor_name?: string;
  can_settle?: boolean;
  digest?: string;
};
export type BillPreview = {
  allocation_mode?: BillMode;
  billable_cost_fen?: number;
  coverage_warning?: string | null;
  id: string;
  cost_fen: number;
  total: string | null;
  matched_amount: string;
  unmatched_amount: string;
  matched_count: number;
  unmatched_count: number;
  outside_count: number;
  outside_amount: string;
  local_unmatched_count: number;
  record_count: number;
  file_name: string;
  end: string;
  version: number;
  allocations: Share[];
  can_confirm: boolean;
};
export type Preview = {
  id: string;
  expires_at: string;
  cycles: Calculation[];
  expenses?: ExpenseCalculation[];
};

export type NetBalance = {
  user_a: number;
  user_b: number;
  name_a: string;
  name_b: string;
  a_to_b_fen: number;
  b_to_a_fen: number;
  offset_fen: number;
  amount_fen: number;
  payer_id: number | null;
  creditor_id: number | null;
  order_count: number;
  digest: string;
};
export type NetPayment = NetBalance & { id: number; created_at: string };
export type NetDetail = NetBalance & {
  orders: Order[];
  id?: number;
  created_at?: string;
  note?: string;
  reference?: string;
};
export type VendorsReply = { vendors: Vendor[]; account_revision?: string };
export type HistoryReply = { cycles: Cycle[]; account_revision?: string };
export type BootstrapData = {
  me: Actor;
  overview: Overview;
  vendors: VendorsReply;
  account_state: AccountState;
};

// Replies the settlement web app types next to the component that reads them.
export type OrderDetail = {
  snapshot: Calculation | ExpenseCalculation;
  order: Order;
  drift?: boolean;
};
export type Audit = {
  id: number;
  actor_name: string;
  action: string;
  entity_id: number;
  created_at: string;
  payload: {
    before?: { cost_fen?: number };
    after?: { cost_fen?: number };
    [key: string]: unknown;
  };
};
export type AuditPage = { items: Audit[]; next_before: number | null };
export type OperationStatus = {
  last_sync: string | null;
  sync_error: string | null;
  accounts: { checked_at: string | null; error: string | null };
  pending_deletions: number;
  checkpoint: null | {
    mode: string;
    watermark: number;
    last_reconciled: string;
  };
  upstream_sources?: UpstreamSource[];
  upstream_companion?: UpstreamCompanion | null;
};
export type StartCandidate = {
  version: number;
  anchor: string;
  usage: { id: number; created_at: string } | null;
};
export type SettlementResult = { deletions?: DeletionJob[] };
/** A CSV export, returned as text because the bridge only carries JSON. */
export type SettlementFile = { file_name: string; content: string };
