import type { Account, Vendor, VendorPeriod } from "./types";

export type GroupAction = "create" | "edit" | "add" | "renew";

/** An account-group period settles as a whole: selecting one member selects them all. */
export function expandVendorSelection(ids: number[], periods: VendorPeriod[]) {
  const selected = new Set(ids);
  for (const p of periods) {
    const members = p.members?.map((c) => c.id) || p.member_ids || [];
    if (members.some((id) => selected.has(id))) {
      for (const id of members) selected.add(id);
    }
  }
  return [...selected].sort((a, b) => a - b);
}

export function currentPeriod(v: Vendor) {
  return (
    v.periods.find((p) => p.status === "open" && !p.end) ||
    v.periods.find((p) => p.status === "open")
  );
}

/** Accounts that can still join an account group. */
export function groupCandidates(accounts: Account[]) {
  return accounts.filter(
    (a) =>
      a.kind === "unconfigured" &&
      !a.deleted &&
      !a.vendor_id &&
      a.cycle?.status !== "open",
  );
}

export function visibleVendorGroups(
  vendors: Vendor[],
  accounts: Account[],
  query: string,
  filter: string,
) {
  const q = query.trim().toLowerCase();
  const accountById = q ? new Map(accounts.map((a) => [a.id, a])) : null;
  return vendors
    .filter(
      (v) =>
        !v.archived_at &&
        (filter === "all" ||
          filter === "paid" ||
          (filter === "open" && currentPeriod(v))),
    )
    .flatMap((vendor) => {
      const period = currentPeriod(vendor);
      const last = period || vendor.periods[0];
      const members = (
        vendor.current_members ||
        last?.members?.map((c) => ({
          account_id: c.account_id,
          name: c.current_name || c.name,
          account_deleted: c.account_deleted,
          renewal_excluded: false,
        })) ||
        []
      ).filter((m) => !m.account_deleted);
      if (
        q &&
        !`${vendor.name} ${members
          .map((m) => accountById!.get(m.account_id)?.name || m.name)
          .join(" ")}`
          .toLowerCase()
          .includes(q)
      ) {
        return [];
      }
      return [{ vendor, period, last, members }];
    });
}

export type VisibleVendorGroup = ReturnType<typeof visibleVendorGroups>[number];
