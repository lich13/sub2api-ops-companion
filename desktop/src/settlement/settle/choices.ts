import { amountPattern, costInput } from "../format";
import type { Cycle, VendorPeriod } from "../types";

export type Renewal = { cost: string; creditor_id: number };

/** What happens after the settlement: renewals by cycle or group period, and cycles whose account is deleted. */
export type Choices = {
  renew: Record<number, Renewal>;
  renewGroup: Record<number, Renewal>;
  deleteIds: number[];
};
export const noChoices: Choices = { renew: {}, renewGroup: {}, deleteIds: [] };

/** An account group being settled, with its member cycles. */
export type SettleGroup = {
  period: VendorPeriod;
  members: Cycle[];
  /** Members whose account still exists. */
  live: Cycle[];
  /** Whether the group can start its next period after this one. */
  renewable: boolean;
};

export type SettlementPayload = {
  preview_id: string;
  renewals: (Renewal & { cycle_id: number })[];
  vendor_renewals?: (Renewal & { period_id: number; version: number })[];
  delete_cycle_ids?: number[];
};

const renewal = (from: Cycle | VendorPeriod): Renewal => ({
  cost: costInput(from.cost_fen),
  creditor_id: from.creditor_id,
});
function without<T>(record: Record<number, T>, id: number) {
  const { [id]: _, ...rest } = record;
  return rest;
}

export function groupDeleted({ live }: SettleGroup, deleteIds: number[]) {
  return live.length > 0 && live.every((c) => deleteIds.includes(c.id));
}

// A deleted account cannot be renewed and a renewed one is not deleted, so each choice clears its opposite.

export function chooseRenewal(
  choices: Choices,
  cycle: Cycle,
  on: boolean,
): Choices {
  if (!on) return { ...choices, renew: without(choices.renew, cycle.id) };
  return {
    ...choices,
    renew: { ...choices.renew, [cycle.id]: renewal(cycle) },
    deleteIds: choices.deleteIds.filter((id) => id !== cycle.id),
  };
}

export function chooseDeletion(
  choices: Choices,
  cycle: Cycle,
  group: SettleGroup | undefined,
  on: boolean,
): Choices {
  if (!on)
    return {
      ...choices,
      deleteIds: choices.deleteIds.filter((id) => id !== cycle.id),
    };
  const deleteIds = [...new Set([...choices.deleteIds, cycle.id])];
  return {
    renew: without(choices.renew, cycle.id),
    // A group renews with the members that are left, unless none is.
    renewGroup:
      group && groupDeleted(group, deleteIds)
        ? without(choices.renewGroup, group.period.id)
        : choices.renewGroup,
    deleteIds,
  };
}

export function chooseGroupRenewal(
  choices: Choices,
  group: SettleGroup,
  on: boolean,
): Choices {
  const { period, live } = group;
  if (!on)
    return { ...choices, renewGroup: without(choices.renewGroup, period.id) };
  return {
    ...choices,
    renewGroup: { ...choices.renewGroup, [period.id]: renewal(period) },
    deleteIds: groupDeleted(group, choices.deleteIds)
      ? choices.deleteIds.filter((id) => !live.some((c) => c.id === id))
      : choices.deleteIds,
  };
}

export function chooseGroupDeletion(
  choices: Choices,
  { period, members, live }: SettleGroup,
  on: boolean,
): Choices {
  if (!on)
    return {
      ...choices,
      deleteIds: choices.deleteIds.filter(
        (id) => !members.some((c) => c.id === id),
      ),
    };
  return {
    ...choices,
    renewGroup: without(choices.renewGroup, period.id),
    deleteIds: [...new Set([...choices.deleteIds, ...live.map((c) => c.id)])],
  };
}

/** The settlement request for these choices, or why it cannot be sent. */
export function settlementPayload(
  previewId: string,
  choices: Choices,
  cycles: Map<number, Cycle>,
  groups: SettleGroup[],
): { payload: SettlementPayload } | { error: string } {
  // Accounts can disappear in Sub2API after the choice was made.
  const gone = (id: number) => !!cycles.get(id)?.account_deleted;
  const renewals = Object.entries(choices.renew)
    .map(([id, value]) => ({ cycle_id: Number(id), ...value }))
    .filter(
      ({ cycle_id }) =>
        !gone(cycle_id) && !cycles.get(cycle_id)?.vendor_period_id,
    );
  const renewedGroups = groups.filter(
    (g) => g.renewable && choices.renewGroup[g.period.id],
  );
  const vendor_renewals = renewedGroups.map(({ period }) => ({
    period_id: period.id,
    version: period.version,
    ...choices.renewGroup[period.id],
  }));
  if (
    [...renewals, ...vendor_renewals].some((r) => !amountPattern.test(r.cost))
  )
    return { error: "续期成本最多保留两位小数" };
  if (
    renewedGroups.some(({ live }) =>
      live.every((c) => choices.deleteIds.includes(c.id)),
    )
  )
    return { error: "没有可续费成员，请取消整组续费" };
  const delete_cycle_ids = choices.deleteIds.filter((id) => !gone(id));
  return {
    payload: {
      preview_id: previewId,
      renewals,
      ...(groups.length ? { vendor_renewals } : {}),
      ...(delete_cycle_ids.length ? { delete_cycle_ids } : {}),
    },
  };
}
