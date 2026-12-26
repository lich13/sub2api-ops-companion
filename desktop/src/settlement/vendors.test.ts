import { describe, expect, it } from "vitest";
import type { Account, Cycle, Vendor, VendorPeriod } from "./types";
import {
  currentPeriod,
  expandVendorSelection,
  groupCandidates,
  visibleVendorGroups,
} from "./vendors";

function cycle(overrides: Partial<Cycle> = {}): Cycle {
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
    ...overrides,
  };
}

function period(overrides: Partial<VendorPeriod> = {}): VendorPeriod {
  return {
    id: 21,
    vendor_id: 5,
    name: "Shared provider",
    cost_fen: 12_345,
    creditor_id: 7,
    start: "2026-09-01T00:00:00Z",
    end: null,
    start_confirmed: true,
    version: 4,
    status: "open",
    members: [],
    ...overrides,
  };
}

function vendor(overrides: Partial<Vendor> = {}): Vendor {
  return {
    id: 5,
    name: "Shared provider",
    cost_fen: 12_345,
    creditor_id: 7,
    version: 2,
    archived_at: null,
    periods: [period()],
    ...overrides,
  };
}

function account(overrides: Partial<Account> = {}): Account {
  return {
    id: 101,
    name: "Visible account",
    platform: "claude",
    kind: "unconfigured",
    deleted: false,
    profile_version: null,
    cycle: null,
    ...overrides,
  };
}

describe("account group selection", () => {
  it("expands a selected member to every cycle in its period, including deleted financial members", () => {
    const deleted = cycle({ id: 12, account_id: 102, account_deleted: true });
    const other = cycle({ id: 13, account_id: 103 });
    expect(
      expandVendorSelection(
        [11],
        [period({ members: [cycle(), deleted, other] })],
      ),
    ).toEqual([11, 12, 13]);
  });

  it("falls back to member IDs of a summary period and leaves unrelated periods alone", () => {
    expect(
      expandVendorSelection(
        [40, 31],
        [
          period({ members: undefined, member_ids: [30, 31] }),
          period({ id: 22, members: [cycle({ id: 50 }), cycle({ id: 51 })] }),
        ],
      ),
    ).toEqual([30, 31, 40]);
  });

  it("prefers the open period without an end as the current one", () => {
    const ending = period({ id: 1, end: "2026-10-01T00:00:00Z" });
    const running = period({ id: 2 });
    expect(currentPeriod(vendor({ periods: [ending, running] }))).toBe(running);
    expect(currentPeriod(vendor({ periods: [ending] }))).toBe(ending);
    expect(
      currentPeriod(vendor({ periods: [period({ status: "settled" })] })),
    ).toBeUndefined();
  });

  it("offers only unconfigured, live, ungrouped accounts without an open cycle", () => {
    const candidates = groupCandidates([
      account({ id: 1 }),
      account({ id: 2, kind: "paid" }),
      account({ id: 3, deleted: true }),
      account({ id: 4, vendor_id: 5 }),
      account({ id: 5, cycle: cycle() }),
      account({ id: 6, cycle: cycle({ status: "settled" }) }),
    ]);
    expect(candidates.map((a) => a.id)).toEqual([1, 6]);
  });
});

describe("visible account groups", () => {
  const members = [
    cycle(),
    cycle({ id: 12, account_id: 102, name: "Gone", account_deleted: true }),
  ];
  const open = vendor({ periods: [period({ members })] });
  const archived = vendor({ id: 6, archived_at: "2026-09-10T00:00:00Z" });
  const settled = vendor({
    id: 7,
    name: "Settled provider",
    periods: [period({ id: 23, status: "settled", members: [] })],
  });

  it("hides archived groups and deleted members", () => {
    const groups = visibleVendorGroups(
      [open, archived, settled],
      [],
      "",
      "all",
    );
    expect(groups.map((g) => g.vendor.id)).toEqual([5, 7]);
    expect(groups[0].members.map((m) => m.account_id)).toEqual([101]);
    expect(groups[0].period?.id).toBe(21);
    expect(groups[1].period).toBeUndefined();
    expect(groups[1].last?.id).toBe(23);
  });

  it("keeps only groups with an open period under the open filter and none under other kinds", () => {
    const all = [open, settled];
    expect(
      visibleVendorGroups(all, [], "", "open").map((g) => g.vendor.id),
    ).toEqual([5]);
    expect(visibleVendorGroups(all, [], "", "free")).toEqual([]);
  });

  it("searches the group name and the current names of its members", () => {
    const accounts = [account({ id: 101, name: "Renamed seat" })];
    expect(
      visibleVendorGroups([open], accounts, " renamed ", "all"),
    ).toHaveLength(1);
    expect(visibleVendorGroups([open], accounts, "shared", "all")).toHaveLength(
      1,
    );
    expect(visibleVendorGroups([open], accounts, "gone", "all")).toEqual([]);
  });

  it("uses current members of a summary reply instead of period cycles", () => {
    const summary = vendor({
      periods: [period({ members: undefined, member_ids: [11] })],
      current_members: [
        {
          account_id: 101,
          name: "Visible account",
          account_deleted: false,
          profile_version: 1,
        },
        {
          account_id: 102,
          name: "Gone",
          account_deleted: 1,
          profile_version: 1,
        },
      ],
    });
    expect(
      visibleVendorGroups([summary], [], "", "all")[0].members.map(
        (m) => m.account_id,
      ),
    ).toEqual([101]);
  });
});
