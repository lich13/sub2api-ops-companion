import type {
  Account,
  AccountState,
  Catalog,
  Cycle,
  ExpenseCalculation,
  HistoryReply,
  Overview,
  Vendor,
  VendorPeriod,
} from "./types";

/**
 * The live account list, as a lens over data fetched earlier: accounts deleted
 * or renamed in Sub2API since then show their current state without a refetch.
 */
export type AccountView = {
  /** IDs of accounts that still exist; null until the list has been read. */
  active: Set<number> | null;
  /** Whether the list is at least as new as data stamped with `revision`. */
  covers: (revision?: string) => boolean;
  /** The current name of an account, or `fallback` when the list is older than the data. */
  name: (id: number, fallback: string, revision?: string) => string;
  /** An open cycle under the current name of its account; settled cycles keep theirs. */
  cycle: (cycle: Cycle, revision?: string) => Cycle;
};

export function accountView(state: AccountState | null): AccountView {
  const active = state?.revision ? new Set(state.active_ids) : null;
  const names = new Map((state?.accounts || []).map((a) => [a.id, a.name]));
  const covers = (revision = "") => !!state && state.revision >= revision;
  const name = (id: number, fallback: string, revision = "") =>
    covers(revision) ? (names.get(id) ?? fallback) : fallback;
  return {
    active,
    covers,
    name,
    cycle: (c, revision = "") =>
      c.status === "open"
        ? { ...c, name: name(c.account_id, c.name, revision) }
        : c,
  };
}

export function liveOverview(source: Overview, view: AccountView): Overview {
  const { active } = view;
  const revision = source.account_revision;
  return {
    ...source,
    accounts: source.accounts
      .filter((a) => !active || active.has(a.id) || a.cycle?.status === "open")
      .map((a) => {
        const deleted =
          active && view.covers(revision) ? !active.has(a.id) : a.deleted;
        return {
          ...a,
          deleted,
          name: view.name(a.id, a.name, revision),
          cycle: a.cycle
            ? {
                ...view.cycle(a.cycle, revision),
                account_deleted: deleted ? true : a.cycle.account_deleted,
              }
            : null,
        };
      }),
  };
}

export function liveCatalog(source: Catalog, view: AccountView): Catalog {
  const { active } = view;
  return {
    ...source,
    accounts: source.accounts
      .filter((a) => !active || active.has(a.id))
      .map((a) => ({
        ...a,
        name: view.name(a.id, a.name, source.account_revision),
      })),
  };
}

export function liveHistory(source: HistoryReply, view: AccountView): Cycle[] {
  const { active } = view;
  const revision = source.account_revision;
  return source.cycles.map((c) => {
    const updated = view.cycle(c, revision);
    return active && view.covers(revision) && !active.has(c.account_id)
      ? { ...updated, account_deleted: true }
      : updated;
  });
}

export function liveVendors(
  source: Vendor[],
  revision: string,
  view: AccountView,
): Vendor[] {
  const { active } = view;
  // Undefined while the list is older than the group data, which then stands.
  const gone = (id: number) =>
    active && view.covers(revision) ? !active.has(id) : undefined;
  return source.map((v) => ({
    ...v,
    current_members: v.current_members?.map((a) => ({
      ...a,
      name: view.name(a.account_id, a.name, revision),
      account_deleted: gone(a.account_id) ?? a.account_deleted,
    })),
    periods: v.periods.map((p) => ({
      ...p,
      members: p.members?.map((c) => ({
        ...view.cycle(c, revision),
        current_name: view.name(
          c.account_id,
          c.current_name || c.name,
          revision,
        ),
        account_deleted: gone(c.account_id) ?? c.account_deleted,
      })),
    })),
  }));
}

/**
 * Every account-group period known from the group list, plus open periods the
 * cycle history knows in a newer version (or that the summary list left out).
 */
export function mergeVendorPeriods(
  vendors: Vendor[],
  history: Cycle[],
): VendorPeriod[] {
  const byId = new Map<number, VendorPeriod>(
    vendors.flatMap((v) => v.periods).map((p) => [p.id, p]),
  );
  const open = new Map<number, Cycle[]>();
  for (const c of history) {
    if (c.status === "open" && c.vendor_period_id != null) {
      const list = open.get(c.vendor_period_id);
      if (list) list.push(c);
      else open.set(c.vendor_period_id, [c]);
    }
  }
  for (const [id, members] of open) {
    const existing = byId.get(id);
    const first = members[0];
    const version = first.vendor_period_version ?? 1;
    if (!existing || existing.version < version) {
      byId.set(id, {
        id,
        vendor_id: first.vendor_id ?? existing?.vendor_id ?? 0,
        name: first.vendor_period_name || existing?.name || first.name,
        cost_fen: existing?.cost_fen ?? first.cost_fen,
        creditor_id: existing?.creditor_id ?? first.creditor_id,
        start: first.start,
        end: first.end,
        start_confirmed:
          first.start_confirmed ?? existing?.start_confirmed ?? true,
        status: "open",
        version,
        members,
      });
    }
  }
  return [...byId.values()];
}

/** The newest known version of every cycle, by ID; a deletion seen in any source sticks. */
export function collectCycles(
  accounts: Account[],
  history: Cycle[],
  vendors: Vendor[],
  view: AccountView,
) {
  const map = new Map<number, Cycle>();
  const put = (cycle: Cycle) => {
    const existing = map.get(cycle.id);
    if (!existing || existing.version <= cycle.version) {
      map.set(
        cycle.id,
        existing?.account_deleted && !cycle.account_deleted
          ? { ...cycle, account_deleted: true }
          : cycle,
      );
    } else if (cycle.account_deleted && !existing.account_deleted) {
      map.set(cycle.id, { ...existing, account_deleted: true });
    }
  };
  for (const account of accounts) {
    if (account.cycle) put(account.cycle);
  }
  for (const cycle of history) put(cycle);
  for (const v of vendors)
    for (const p of v.periods)
      for (const c of p.members || [])
        put(
          view.cycle(
            p.status === "open" && "bill_end" in p
              ? { ...c, bill_end: p.bill_end ?? null }
              : c,
          ),
        );
  return map;
}

/** Standalone accounts of the account list; grouped accounts are listed under their group. */
export function filterAccounts(
  accounts: Account[],
  query: string,
  filter: string,
) {
  const q = query.trim().toLowerCase();
  return accounts.filter(
    (a) =>
      (!a.deleted || a.cycle?.status === "open") &&
      !a.vendor_id &&
      (!q || `${a.name} ${a.id}`.toLowerCase().includes(q)) &&
      (filter === "all" ||
        (filter === "open"
          ? a.kind === "paid" && a.cycle?.status === "open"
          : a.kind === filter)),
  );
}

export function filterExpenses(expenses: ExpenseCalculation[], query: string) {
  const q = query.trim().toLowerCase();
  return expenses.filter(
    (item) =>
      !q ||
      `${item.expense.name} ${item.expense.id} ${item.creditor_name || ""}`
        .toLowerCase()
        .includes(q),
  );
}

/** Versions of the fixed expenses being settled, so an edit elsewhere recalculates the preview. */
export function expenseRevision(
  expenses: ExpenseCalculation[],
  expenseIds: number[],
) {
  return expenseIds.length
    ? JSON.stringify(
        expenses
          .filter((e) => expenseIds.includes(e.expense.id))
          .map((e) => [e.expense.id, e.expense.version]),
      )
    : "";
}
