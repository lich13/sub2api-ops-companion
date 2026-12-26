import type { Account, Catalog, Cycle, Vendor, VendorPeriod } from "../types";

// Made-up account groups shared by the tests of this directory.

export function cycle(overrides: Partial<Cycle> = {}): Cycle {
  return {
    id: 11,
    account_id: 101,
    name: "Visible account",
    cost_fen: 1_000,
    creditor_id: 7,
    start: "2026-09-01T00:00:00Z",
    end: null,
    status: "open",
    version: 3,
    settlement_id: null,
    cost_kind: "exact",
    ...overrides,
  };
}

export function period(overrides: Partial<VendorPeriod> = {}): VendorPeriod {
  return {
    id: 21,
    vendor_id: 5,
    name: "Shared provider",
    cost_fen: 12_345,
    creditor_id: 7,
    creditor_name: "Alice",
    start: "2026-09-01T00:00:00Z",
    end: null,
    start_confirmed: true,
    version: 4,
    status: "open",
    members: [cycle()],
    ...overrides,
  };
}

export const settledPeriod = (overrides: Partial<VendorPeriod> = {}) =>
  period({
    status: "settled",
    end: "2026-10-01T00:00:00Z",
    members: [
      cycle({
        status: "settled",
        end: "2026-10-01T00:00:00Z",
        settlement_id: 9,
      }),
    ],
    ...overrides,
  });

export function vendor(
  periods: VendorPeriod[],
  overrides: Partial<Vendor> = {},
): Vendor {
  return {
    id: 5,
    name: "Shared provider",
    cost_fen: 12_345,
    creditor_id: 7,
    creditor_name: "Alice",
    version: 2,
    archived_at: null,
    periods,
    ...overrides,
  };
}

export function account(
  id: number,
  name: string,
  overrides: Partial<Account> = {},
): Account {
  return {
    id,
    name,
    platform: "claude",
    kind: "unconfigured",
    deleted: false,
    profile_version: null,
    cycle: null,
    ...overrides,
  };
}

export const catalog = (users = [{ id: 7, name: "Alice" }]): Catalog => ({
  accounts: [],
  users,
  coverage_from: "2026-01-01T00:00:00Z",
});
