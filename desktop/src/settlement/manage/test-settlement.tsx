import type { ReactElement } from "react";
import { vi } from "vitest";
import {
  SettlementContext,
  type ConfirmState,
  type Settlement,
} from "../context";
import { accountView } from "../derive";
import type { Cycle, NetBalance, Order, UpstreamSource } from "../types";
import { flush, renderRoot } from "../test-utils";

/** Renders one block with the parts of the shared state it reads; actions are spies. */
export function renderBlock() {
  const dom = renderRoot();
  const confirm = vi.fn<(next: ConfirmState) => void>();
  const actions = {
    confirm,
    notify: vi.fn(),
    toggle: vi.fn(),
    toggleGroup: vi.fn(),
    clearSelection: vi.fn(),
    beginSettlement: vi.fn(),
    editCycle: vi.fn(),
    manageVendor: vi.fn(),
    voidCycle: vi.fn(),
    voidVendorPeriod: vi.fn(),
    showCycle: vi.fn(async () => {}),
    showOrder: vi.fn(async () => {}),
    showNetting: vi.fn(async () => {}),
  };
  const base = {
    ...actions,
    me: { id: 1, name: "管理员", role: "admin" },
    online: true,
    enabled: true,
    busy: false,
    reloadCount: 0,
    query: "",
    filter: "all",
    selected: [],
    archivedVendorIds: new Set(),
    accountView: accountView(null),
  };
  const buttons = () => [...dom.host!.querySelectorAll("button")];
  return {
    ...actions,
    get host() {
      return dom.host!;
    },
    async render(block: ReactElement, state: Partial<Settlement> = {}) {
      await dom.render(
        <SettlementContext.Provider
          value={{ ...base, ...state } as unknown as Settlement}
        >
          {block}
        </SettlementContext.Provider>,
      );
      await flush();
    },
    labels: () => buttons().map((b) => b.textContent),
    /** The rows of the block's lists, as text. */
    rows: () =>
      [...dom.host!.querySelectorAll<HTMLElement>(".manage-row")].map(
        (row) => row.textContent ?? "",
      ),
    button(label: string, row?: string) {
      const found = buttons().find(
        (b) =>
          b.textContent === label &&
          (!row || b.closest(".manage-row")?.textContent?.includes(row)),
      );
      if (!found) throw new Error(`no button ${label}`);
      return found;
    },
  };
}

export const cycle = (overrides: Partial<Cycle>): Cycle => ({
  id: 1,
  account_id: 10,
  name: "独立账号",
  cost_fen: 145_000,
  creditor_id: 1,
  creditor_name: "林夏",
  start: "2026-09-01T00:00:00Z",
  end: null,
  status: "open",
  version: 1,
  settlement_id: null,
  start_confirmed: true,
  ...overrides,
});

export const order = (overrides: Partial<Order>): Order => ({
  id: 11,
  settlement_id: 7,
  cycle_id: 3,
  payer_id: 1,
  creditor_id: 2,
  payer_name: "周航",
  creditor_name: "林夏",
  account_name: "共享账号",
  amount_fen: 1_200,
  status: "paid",
  batch_id: null,
  version: 1,
  start: "2026-09-01T00:00:00Z",
  end: "2026-10-01T00:00:00Z",
  created_at: "2026-10-01T00:30:00Z",
  drift: false,
  ...overrides,
});

export const balance = (overrides: Partial<NetBalance> = {}): NetBalance => ({
  user_a: 1,
  user_b: 2,
  name_a: "周航",
  name_b: "林夏",
  a_to_b_fen: 1_200,
  b_to_a_fen: 800,
  offset_fen: 800,
  amount_fen: 400,
  payer_id: 1,
  creditor_id: 2,
  order_count: 2,
  digest: "digest-fixture",
  ...overrides,
});

export const source = (overrides: Partial<UpstreamSource>): UpstreamSource => ({
  account_id: 1,
  account_name: null,
  kind: null,
  auth: null,
  discovery: "pending",
  discovery_error: null,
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
  ...overrides,
});
