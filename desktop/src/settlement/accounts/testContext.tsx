import type { ReactNode } from "react";
import { vi } from "vitest";
import { SettlementContext, type Settlement } from "../context";
import type { Account, Catalog, Cycle } from "../types";

/** The part of the shell the account blocks read, with every entry point stubbed. */
export function settlement(overrides: Partial<Settlement> = {}): Settlement {
  return {
    online: true,
    enabled: true,
    cycles: new Map(),
    vendors: [],
    filteredAccounts: [],
    selected: [],
    overview: { sync_error: null },
    toggle: vi.fn(),
    confirmStart: vi.fn(),
    upgradeAccount: vi.fn(),
    editCycle: vi.fn(),
    beginSettlement: vi.fn(),
    showCycle: vi.fn(),
    notify: vi.fn(),
    refresh: vi.fn(async () => {}),
    ...overrides,
  } as Settlement;
}

export function InSettlement({
  value,
  children,
}: {
  value: Settlement;
  children: ReactNode;
}) {
  return <SettlementContext value={value}>{children}</SettlementContext>;
}

export const testCatalog: Catalog = {
  accounts: [
    {
      id: 1,
      name: "Shared Alpha",
      platform: "anthropic",
      status: "active",
      deleted: false,
      created_at: "2026-09-01T00:00:00Z",
      earliest_usage_at: "2026-09-02T00:00:00Z",
    },
  ],
  users: [
    { id: 1, name: "Alice" },
    { id: 2, name: "Bob" },
  ],
  coverage_from: "2026-01-01T00:00:00Z",
};

export function testCycle(overrides: Partial<Cycle> = {}): Cycle {
  return {
    id: 10,
    account_id: 1,
    name: "Shared Alpha",
    cost_fen: 5_000,
    creditor_id: 1,
    start: "2026-09-01T00:00:00Z",
    end: null,
    status: "open",
    settlement_id: null,
    version: 2,
    start_mode: "exact",
    start_confirmed: true,
    ...overrides,
  };
}

export function testAccount(overrides: Partial<Account> = {}): Account {
  return {
    id: 1,
    name: "Shared Alpha",
    platform: "anthropic",
    kind: "unconfigured",
    deleted: false,
    profile_version: null,
    cycle: null,
    ...overrides,
  };
}

/** Finds a button by its accessible name or its text. */
export function buttonIn(host: ParentNode, label: string) {
  const found = [...host.querySelectorAll("button")].find(
    (node) =>
      (node.getAttribute("aria-label") ?? node.textContent?.trim()) === label,
  );
  if (!found) throw new Error(`no button ${label}`);
  return found;
}

/** Finds the input, select or textarea of a labelled field. */
export function fieldIn<T extends HTMLElement = HTMLInputElement>(
  host: ParentNode,
  label: string,
) {
  const field = [...host.querySelectorAll("label")]
    .find((node) => node.textContent?.includes(label))
    ?.querySelector<T>("input, select, textarea");
  if (!field) throw new Error(`no field ${label}`);
  return field;
}
