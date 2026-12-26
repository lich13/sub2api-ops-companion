import { describe, expect, it } from "vitest";
import type { Cycle, VendorPeriod } from "../types";
import {
  chooseDeletion,
  chooseGroupDeletion,
  chooseGroupRenewal,
  chooseRenewal,
  noChoices,
  settlementPayload,
  type SettleGroup,
} from "./choices";

const cycle = (id: number, overrides: Partial<Cycle> = {}): Cycle => ({
  id,
  account_id: id + 100,
  name: `账号 ${id}`,
  cost_fen: 5_000,
  creditor_id: 1,
  start: "2026-09-01T00:00:00Z",
  end: null,
  status: "open",
  version: 1,
  settlement_id: null,
  ...overrides,
});
function group(members: Cycle[], renewable = true): SettleGroup {
  const period: VendorPeriod = {
    id: 55,
    vendor_id: 9,
    name: "示例组",
    cost_fen: 12_345,
    creditor_id: 2,
    start: "2026-09-01T00:00:00Z",
    end: null,
    start_confirmed: true,
    version: 4,
  };
  return {
    period,
    members,
    live: members.filter((c) => !c.account_deleted),
    renewable,
  };
}
const known = (...cycles: Cycle[]) => new Map(cycles.map((c) => [c.id, c]));

describe("choices after a settlement", () => {
  it("lets a renewal and a deletion of the same account replace each other", () => {
    const one = cycle(1);
    let choices = chooseRenewal(noChoices, one, true);
    expect(choices.renew[1]).toEqual({ cost: "50.00", creditor_id: 1 });
    choices = chooseDeletion(choices, one, undefined, true);
    expect(choices).toEqual({ ...noChoices, deleteIds: [1] });
    choices = chooseRenewal(choices, one, true);
    expect(choices.deleteIds).toEqual([]);
    expect(chooseRenewal(choices, one, false)).toEqual(noChoices);
  });

  it("renews a group with the members left, and not one that is deleted whole", () => {
    const members = [cycle(1), cycle(2), cycle(3, { account_deleted: true })];
    const target = group(members);
    let choices = chooseGroupRenewal(noChoices, target, true);
    expect(choices.renewGroup[55]).toEqual({ cost: "123.45", creditor_id: 2 });
    choices = chooseDeletion(choices, members[0], target, true);
    expect(choices.renewGroup[55]).toBeDefined();
    choices = chooseDeletion(choices, members[1], target, true);
    expect(choices.renewGroup).toEqual({});

    // Renewing again keeps the accounts; a partial deletion would have stayed.
    choices = chooseGroupRenewal(choices, target, true);
    expect(choices.deleteIds).toEqual([]);
    choices = chooseGroupDeletion(choices, target, true);
    expect(choices).toEqual({ ...noChoices, deleteIds: [1, 2] });
    expect(chooseGroupDeletion(choices, target, false)).toEqual(noChoices);
  });

  it("builds the request from what still applies", () => {
    const members = [cycle(1), cycle(2)].map((c) => ({
      ...c,
      vendor_period_id: 55,
    }));
    const target = group(members);
    const gone = cycle(3, { account_deleted: true });
    const single = cycle(4);
    const cycles = known(...members, gone, single);
    const choices = {
      renew: {
        3: { cost: "1.00", creditor_id: 1 },
        4: { cost: "66.6", creditor_id: 2 },
      },
      renewGroup: { 55: { cost: "99.99", creditor_id: 2 } },
      deleteIds: [1, 3],
    };
    expect(settlementPayload("p1", choices, cycles, [target])).toEqual({
      payload: {
        preview_id: "p1",
        renewals: [{ cycle_id: 4, cost: "66.6", creditor_id: 2 }],
        vendor_renewals: [
          { period_id: 55, version: 4, cost: "99.99", creditor_id: 2 },
        ],
        delete_cycle_ids: [1],
      },
    });
    // A reopened older period cannot be renewed; without groups the field is left out.
    expect(
      settlementPayload("p1", choices, cycles, [group(members, false)]),
    ).toMatchObject({ payload: { vendor_renewals: [] } });
    expect(settlementPayload("p1", noChoices, cycles, [])).toEqual({
      payload: { preview_id: "p1", renewals: [] },
    });
  });

  it("refuses a malformed cost and a group renewal without members", () => {
    const bad = {
      ...noChoices,
      renew: { 4: { cost: "1.234", creditor_id: 1 } },
    };
    expect(settlementPayload("p1", bad, known(cycle(4)), [])).toEqual({
      error: "续期成本最多保留两位小数",
    });
    const empty = group([cycle(1, { account_deleted: true })]);
    expect(
      settlementPayload(
        "p1",
        chooseGroupRenewal(noChoices, empty, true),
        known(...empty.members),
        [empty],
      ),
    ).toEqual({ error: "没有可续费成员，请取消整组续费" });
  });
});
