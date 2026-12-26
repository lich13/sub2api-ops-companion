import { inputDate } from "../format";
import type {
  Calculation,
  Catalog,
  Cycle,
  Preview,
  SettlementResult,
  VendorPeriod,
} from "../types";
import type { SettleGroup } from "./choices";

/** Where a settlement starts out ending: at the bill or period end everything shares, or now. */
export function initialEnd(
  ids: number[],
  cycles: Cycle[],
  vendorPeriods: VendorPeriod[],
) {
  const ends = new Set<string>();
  const periods = vendorPeriods.filter((p) =>
    p.members?.some((c) => ids.includes(c.id)),
  );
  for (const value of [...cycles, ...periods]) {
    const bound = value.bill_end || value.end;
    if (bound) ends.add(bound);
  }
  return inputDate(ends.size === 1 ? [...ends][0] : undefined);
}

/** The newest known version of every cycle being settled, under the current account names. */
export function settleCycles(
  cycles: Cycle[],
  preview: Preview | null,
  catalog: Catalog,
) {
  const map = new Map(cycles.map((c) => [c.id, c]));
  for (const { cycle } of preview?.cycles || []) {
    const known = map.get(cycle.id);
    if (known && known.version > cycle.version) continue;
    // The live account list can know of a deletion before the preview does.
    const account_deleted = !!cycle.account_deleted || !!known?.account_deleted;
    map.set(cycle.id, { ...cycle, account_deleted });
  }
  const names = new Map(catalog.accounts.map((a) => [a.id, a.name]));
  for (const [id, cycle] of map) {
    const name = names.get(cycle.account_id);
    if (name) map.set(id, { ...cycle, name });
  }
  return map;
}

/** The account groups being settled, each in its newest known version. */
export function settleGroups(
  ids: number[],
  cycles: Map<number, Cycle>,
  preview: Preview | null,
  vendorPeriods: VendorPeriod[],
  archivedVendorIds: Set<number>,
): SettleGroup[] {
  const periods = new Map(
    vendorPeriods
      .filter((p) => p.members?.some((c) => ids.includes(c.id)))
      .map((p) => [p.id, p]),
  );
  for (const { vendor_period } of preview?.cycles || []) {
    const known = vendor_period && periods.get(vendor_period.id);
    if (vendor_period && (!known || known.version <= vendor_period.version))
      periods.set(vendor_period.id, vendor_period);
  }
  const all = [...cycles.values()];
  return [...periods.values()].map((period) => {
    const members = all.filter((c) => c.vendor_period_id === period.id);
    return {
      period,
      members,
      live: members.filter((c) => !c.account_deleted),
      // A reopened older period already has its successor.
      renewable:
        !archivedVendorIds.has(period.vendor_id) &&
        !vendorPeriods.some(
          (p) => p.vendor_id === period.vendor_id && p.id > period.id,
        ),
    };
  });
}

/** What a cycle is charged for; null while a group bill still has to be split. */
export function chargedFen(calculation: Calculation) {
  return calculation.allocation_pending
    ? null
    : (calculation.bill?.billable_cost_fen ?? calculation.cycle.cost_fen);
}

/** The sum of everything in the preview; null while part of it is undecided. */
export function totalFen(preview: Preview) {
  let total = 0;
  for (const calculation of preview.cycles) {
    const charged = chargedFen(calculation);
    if (charged == null) return null;
    total += charged;
  }
  for (const { expense } of preview.expenses || []) total += expense.cost_fen;
  return total;
}

/** What to tell after a settlement; undefined when nothing but the settlement happened. */
export function resultMessage({ deletions = [] }: SettlementResult) {
  if (!deletions.length) return undefined;
  if (
    deletions.some((job) =>
      ["failed", "verify", "cancelled"].includes(job.status),
    )
  )
    return "已出单，删除未完成。请在管理视图中查看。";
  return deletions.every((job) => job.status === "done")
    ? "已出单并删除账号"
    : "已出单，正在删除账号";
}
