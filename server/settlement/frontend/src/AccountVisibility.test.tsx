// @vitest-environment jsdom

import { act } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { APP_VERSION } from "./api";
import { App } from "./main";
import {
  advance,
  click,
  deferred,
  flush,
  jsonResponse as response,
  renderWithDialog,
  setInputValue,
} from "./test-utils";
import type { Account, Actor, Catalog, Cycle, Overview, Order, Preview } from "./types";

const dom = renderWithDialog();

const actor: Actor = { id: 9, name: "Admin", role: "admin", csrf: "csrf-fixture" };

function cycle(overrides: Partial<Cycle> = {}): Cycle {
  return {
    id: 101,
    account_id: 1,
    name: "Removed account",
    cost_fen: 5_000,
    creditor_id: 9,
    start: "2026-09-01T00:00:00Z",
    end: null,
    status: "open",
    version: 1,
    settlement_id: null,
    cost_kind: "exact",
    ...overrides,
  };
}

const removedCycle = cycle();
const activeCycle = cycle({ id: 202, account_id: 2, name: "Active account" });

function account(value: Cycle): Account {
  return {
    id: value.account_id,
    name: value.name,
    platform: "claude",
    kind: "paid",
    deleted: false,
    profile_version: 1,
    cycle: value,
    mine: { user_id: 9, user_name: "Admin", consumption: "1.00", amount_fen: 500, share: "0.1", self_covered: false },
    creditor_name: "Admin",
    total_consumption: "1.00",
    record_count: 2,
    can_settle: true,
  };
}

const overview: Overview = {
  account_revision: "2026-10-01T00:00:00.000Z",
  accounts: [account(removedCycle), account(activeCycle)],
  estimated_fen: 0,
  pending_fen: 0,
  receivable_fen: 0,
  last_sync: "2026-10-01T00:00:00Z",
  sync_error: null,
  coverage_from: "2026-01-01T00:00:00Z",
};

const catalog: Catalog = {
  accounts: [removedCycle, activeCycle].map(value => ({
    id: value.account_id,
    name: value.name,
    platform: "claude",
    status: "active",
    deleted: false,
    created_at: "2026-01-01T00:00:00Z",
  })),
  users: [{ id: 9, name: "Admin" }],
  coverage_from: "2026-01-01T00:00:00Z",
};

const historicalOrder: Order = {
  id: 700,
  settlement_id: 77,
  cycle_id: 101,
  payer_id: 9,
  creditor_id: 8,
  payer_name: "Admin",
  creditor_name: "Former creditor",
  account_name: "Removed account historical bill",
  amount_fen: 500,
  status: "submitted",
  batch_id: null,
  version: 1,
  start: "2026-09-01T00:00:00Z",
  end: "2026-10-01T00:00:00Z",
  created_at: "2026-10-01T00:00:00Z",
  netting_payment_id: null,
  drift: false,
};

function settlementPreview(value: Cycle = removedCycle): Preview {
  return {
    id: `preview-${value.id}`,
    expires_at: new Date(Date.now() + 120_000).toISOString(),
    cycles: [{
      cycle: value,
      end: "2026-10-01T00:00:00Z",
      total_consumption: "1.00",
      allocations: [],
      record_count: 2,
      can_settle: true,
      start_confirmed: true,
    }],
  };
}

function summarizedAccount(
  id: number,
  name: string,
  kind: string,
  overrides: Partial<Account> = {},
): Account {
  return {
    id,
    name,
    platform: "claude",
    kind,
    deleted: false,
    profile_version: kind === "unconfigured" ? null : 1,
    cycle: null,
    mine: null,
    creditor_name: "Admin",
    total_consumption: "0",
    record_count: 0,
    can_settle: false,
    ...overrides,
  };
}

function stateSnapshot(accounts: { id: number; name: string }[], revision = "2026-10-01T00:00:00.000Z") {
  return {
    revision,
    accounts,
    active_ids: accounts.map(value => value.id),
    checked_at: revision,
    error: null,
  };
}

function catalogFor(accounts: Account[]): Catalog {
  return {
    accounts: accounts.map(value => ({
      id: value.id,
      name: value.name,
      platform: value.platform,
      status: "active",
      deleted: value.deleted,
      created_at: "2026-01-01T00:00:00Z",
    })),
    users: [{ id: 9, name: "Admin" }],
    coverage_from: "2026-01-01T00:00:00Z",
  };
}

function setupFetch(options: {
  currentActor?: Actor;
  initialState?: unknown;
  stateUpdates?: Array<Response | Promise<Response>>;
  initialOverview?: Overview;
  overviewUpdates?: Array<Response | Promise<Response>>;
  initialCatalog?: Catalog;
  catalogUpdates?: Array<Response | Promise<Response>>;
  initialVendors?: unknown[];
  cycleDetail?: unknown;
  previewCycle?: Cycle;
} = {}) {
  let bootstrapCalls = 0;
  let stateCalls = 0;
  let overviewCalls = 0;
  let catalogCalls = 0;
  const nextState = deferred<Response>();
  const initialAccountState =
    options.initialState ||
    stateSnapshot([
      { id: 1, name: "Removed account" },
      { id: 2, name: "Active account" },
    ]);
  const fetcher = vi.fn<typeof fetch>(async input => {
    const path = String(input);
    if (path.endsWith("/bootstrap")) {
      bootstrapCalls += 1;
      return response({
        me: options.currentActor || actor,
        overview: options.initialOverview || overview,
        vendors: { vendors: options.initialVendors || [] },
        account_state: initialAccountState,
      });
    }
    if (path.endsWith("/me")) return response(options.currentActor || actor);
    if (path.endsWith("/accounts/state")) {
      stateCalls += 1;
      return options.stateUpdates?.[stateCalls - 1] || nextState.promise;
    }
    if (path.endsWith("/overview")) {
      overviewCalls += 1;
      return options.overviewUpdates?.[overviewCalls - 1] || response(options.initialOverview || overview);
    }
    if (path.endsWith("/catalog")) {
      catalogCalls += 1;
      return options.catalogUpdates?.[catalogCalls - 2] || response(options.initialCatalog || catalog);
    }
    if (path.endsWith("/inbox")) return response({ items: [], unread: 0 });
    if (path.endsWith("/vendors") || path.endsWith("/vendors?view=summary")) {
      return response({ vendors: options.initialVendors || [] });
    }
    if (path.endsWith("/expenses")) return response({ expenses: [] });
    if (path.endsWith("/previews")) return response(settlementPreview(options.previewCycle));
    if (path.endsWith("/history")) return response({ cycles: [removedCycle, activeCycle] });
    if (path.endsWith("/account-deletions")) return response({ items: [] });
    if (path.endsWith("/orders?scope=mine")) return response({ orders: [historicalOrder] });
    if (/\/cycles\/\d+$/.test(path)) return response(options.cycleDetail || {
      cycle: removedCycle,
      end: "2026-10-01T00:00:00Z",
      total_consumption: "1.00",
      allocations: [],
      record_count: 2,
    });
    if (path.includes("/netting/balances")) return response({ balances: [] });
    if (path.includes("/netting/payments")) return response({ payments: [] });
    return response({});
  });
  vi.stubGlobal("fetch", fetcher);
  return {
    fetcher,
    nextState,
    bootstrapCalls: () => bootstrapCalls,
    stateCalls: () => stateCalls,
    overviewCalls: () => overviewCalls,
    catalogCalls: () => catalogCalls,
  };
}

async function renderApp() {
  await dom.render(<App />);
  await flush();
}

function rowFor(name: string) {
  const row = Array.from(dom.host!.querySelectorAll("tbody tr"))
    .find(element => element.textContent?.includes(name));
  if (!row) throw new Error(`row not found: ${name}`);
  return row;
}

function buttonIn(element: Element, text: string) {
  const button = Array.from(element.querySelectorAll("button"))
    .find(value => value.textContent?.trim() === text);
  if (!button) throw new Error(`button not found: ${text}`);
  return button as HTMLButtonElement;
}

function topButton(text: string) {
  const button = Array.from(dom.host!.querySelectorAll("button"))
    .find(value => value.textContent?.trim() === text);
  if (!button) throw new Error(`button not found: ${text}`);
  return button as HTMLButtonElement;
}

function inputForLabel(labelText: string) {
  const label = Array.from(dom.host!.querySelectorAll("label"))
    .find(element => element.textContent?.includes(labelText));
  const input = label?.querySelector("input");
  if (!input) throw new Error(`input not found for label: ${labelText}`);
  return input as HTMLInputElement;
}

function rosterAccounts(names: { paid?: string; free?: string; unconfigured?: string; incomplete?: string } = {}): Account[] {
  const paidName = names.paid || "Paid Alpha";
  const freeName = names.free || "Free Beta";
  const unconfiguredName = names.unconfigured || "No profile Gamma";
  const incompleteName = names.incomplete || "Incomplete Delta";
  const paidCycle = cycle({ id: 301, account_id: 1, name: paidName });
  const incompleteCycle = cycle({ id: 304, account_id: 4, name: incompleteName, cost_kind: "estimated" });
  return [
    account(paidCycle),
    summarizedAccount(2, freeName, "free", { can_settle: false }),
    summarizedAccount(3, unconfiguredName, "unconfigured", { profile_version: null }),
    summarizedAccount(4, incompleteName, "paid", {
      cycle: incompleteCycle,
      mine: { user_id: 9, user_name: "Admin", consumption: "1.00", amount_fen: 500, share: "0.1", self_covered: false },
      total_consumption: "1.00",
      record_count: 2,
      can_settle: false,
      data_error: "usage records are incomplete",
    }),
  ];
}

function overviewFor(accounts: Account[]): Overview {
  return { ...overview, accounts };
}

function namesFor(accounts: Account[]) {
  return accounts.map(({ id, name }) => ({ id, name }));
}

async function removeAccount(setup: ReturnType<typeof setupFetch>) {
  await act(async () => {
    document.dispatchEvent(new Event("visibilitychange"));
    await Promise.resolve();
  });
  expect(setup.stateCalls()).toBe(1);
  await act(async () => {
    setup.nextState.resolve(response(stateSnapshot([{ id: 2, name: "Active account" }], "2026-10-02T00:00:00.000Z")));
    await Promise.resolve();
  });
  await flush();
}

beforeEach(() => {
  Object.defineProperty(document, "hidden", { configurable: true, value: false });
});

afterEach(() => {
  Reflect.deleteProperty(document, "hidden");
});

describe("App account visibility", () => {
  it("filters removed unconfigured/free accounts and closes their config window while retaining open-cycle deleted accounts for settlement", async () => {
    const unconfiguredRemoved = summarizedAccount(1, "Removed unconfigured", "unconfigured", { profile_version: null });
    const setup = setupFetch({
      initialOverview: { ...overview, accounts: [unconfiguredRemoved, account(activeCycle)] },
      initialCatalog: catalogFor([unconfiguredRemoved, account(activeCycle)]),
      initialState: stateSnapshot([
        { id: 1, name: "Removed unconfigured" },
        { id: 2, name: "Active account" },
      ]),
    });
    await renderApp();
    await flush();

    const row = rowFor("Removed unconfigured");
    await click(buttonIn(row, "配置"));
    await flush();
    expect(dom.host!.textContent).toContain("配置账号");

    await removeAccount(setup);
    expect(dom.host!.textContent).not.toContain("Removed unconfigured");
    expect(dom.host!.textContent).not.toContain("配置账号");
    expect(dom.host!.textContent).toContain("账号已删除，请选择其他账号");
  });

  it("retains open-cycle deleted accounts without force-closing an open settlement window, and supports archived-group void in history", async () => {
    const archivedGroupCycle = cycle({
      id: 505,
      account_id: 1,
      name: "Archived Group Member",
      status: "settled",
      end: "2026-10-01T00:00:00Z",
      settlement_id: 88,
      vendor_id: 31,
      vendor_period_id: 41,
      vendor_period_version: 6,
      vendor_period_name: "Archived Pool",
    });
    const setup = setupFetch();
    const baseImpl = setup.fetcher.getMockImplementation()!;
    setup.fetcher.mockImplementation(async (input, init) => {
      const path = String(input);
      if (path.endsWith("/vendors")) {
        return response({
          vendors: [{
            id: 31,
            name: "Archived Pool",
            cost_fen: 6000,
            creditor_id: 9,
            version: 2,
            archived_at: "2026-10-01T00:00:00Z",
            periods: [{ id: 41, vendor_id: 31, name: "Archived Pool", cost_fen: 6000, creditor_id: 9, start: "2026-09-01T00:00:00Z", end: "2026-10-01T00:00:00Z", start_confirmed: true, version: 6, status: "settled", members: [archivedGroupCycle] }],
          }],
        });
      }
      if (path.endsWith("/history")) {
        return response({ cycles: [archivedGroupCycle, activeCycle] });
      }
      if (path.endsWith("/vendor-periods/41/void") && init?.method === "POST") {
        return response({ ok: true });
      }
      return baseImpl(input, init);
    });
    await renderApp();
    await flush();

    const row = rowFor("Removed account");
    await click(buttonIn(row, "结算"));
    await flush();
    expect(dom.host!.textContent).toContain("结算预览 · 1 项");

    await removeAccount(setup);
    expect(dom.host!.textContent).toContain("结算预览 · 1 项");
    expect(dom.host!.textContent).toContain("主站已删除");

    await click(dom.host!.querySelector<HTMLButtonElement>('dialog[open] button[aria-label="关闭"]')!);
    await click(topButton("我的账单"));
    await flush();
    expect(dom.host!.textContent).toContain("Removed account historical bill");

    await click(topButton("管理"));
    await flush();
    const archivedRow = rowFor("Archived Group Member");
    expect(archivedRow.textContent).not.toContain("整组管理");
    await click(buttonIn(archivedRow, "整组作废"));
    const confirmDialog = dom.host!.querySelector<HTMLDialogElement>("dialog[open]")!;
    expect(confirmDialog.textContent).toContain("Archived Pool");
    await click(buttonIn(confirmDialog, "确认"));
    await flush();
    const voidCall = setup.fetcher.mock.calls.find(([input]) => String(input).endsWith("/vendor-periods/41/void"));
    expect(JSON.parse(String(voidCall?.[1]?.body))).toEqual({ version: 6 });
  });

  it("shows the full account roster to admins and exposes batch settlement only for paid-cycle selection", async () => {
    const accounts = rosterAccounts();
    const setup = setupFetch({
      initialState: stateSnapshot(namesFor(accounts)),
      initialOverview: overviewFor(accounts),
      initialCatalog: catalogFor(accounts),
    });
    await renderApp();
    await flush();

    const paidRow = rowFor("Paid Alpha");
    const freeRow = rowFor("Free Beta");
    const unconfiguredRow = rowFor("No profile Gamma");
    const incompleteRow = rowFor("Incomplete Delta");
    expect(freeRow.querySelector('input[type="checkbox"]')).toBeNull();
    expect(unconfiguredRow.querySelector('input[type="checkbox"]')).toBeNull();
    expect(buttonIn(freeRow, "升级付费")).toBeTruthy();
    expect(buttonIn(unconfiguredRow, "配置")).toBeTruthy();
    expect(incompleteRow.querySelector('[data-label="预计分摊"]')?.textContent?.trim()).toBe("—");

    const toolbarButtons = Array.from(dom.host!.querySelectorAll(".toolbar-actions button"));
    expect(toolbarButtons.some(value => value.textContent?.trim() === "配置账号")).toBe(false);
    expect(toolbarButtons.some(value => value.textContent?.includes("批量结算"))).toBe(false);

    const paidSelection = paidRow.querySelector<HTMLInputElement>('input[type="checkbox"]');
    expect(paidSelection).not.toBeNull();
    expect(paidSelection!.disabled).toBe(false);
    await act(async () => {
      paidSelection!.click();
      await Promise.resolve();
    });
    const batchButton = Array.from(dom.host!.querySelectorAll(".toolbar-actions button"))
      .find(value => value.textContent?.trim().startsWith("批量结算"));
    expect(batchButton?.textContent).toContain("批量结算");
  });

  it("shows only paid accounts to an ordinary user", async () => {
    const accounts = rosterAccounts();
    const setup = setupFetch({
      currentActor: { ...actor, role: "user" },
      initialState: stateSnapshot(namesFor(accounts)),
      initialOverview: overviewFor(accounts),
      initialCatalog: catalogFor(accounts),
    });
    await renderApp();
    await flush();

    const rows = Array.from(dom.host!.querySelectorAll("tbody tr"));
    const rowText = rows.map(value => value.textContent || "").join(" ");
    expect(rowText).toContain("Paid Alpha");
    expect(rowText).toContain("Incomplete Delta");
    expect(rowText).not.toContain("Free Beta");
    expect(rowText).not.toContain("No profile Gamma");
    expect(dom.host!.querySelector('input[type="checkbox"]')).toBeNull();
    expect(Array.from(dom.host!.querySelectorAll("button")).some(value => value.textContent?.trim() === "升级付费")).toBe(false);
  });

  it("never shows upstream sources to an ordinary user", async () => {
    const setup = setupFetch({ currentActor: { ...actor, role: "user" } });
    await renderApp();
    await flush();

    const buttons = Array.from(dom.host!.querySelectorAll("button")).map(value => value.textContent?.trim());
    expect(buttons).not.toContain("管理");
    expect(dom.host!.querySelector(".upstream-sources")).toBeNull();
    expect(setup.fetcher.mock.calls.some(([input]) => String(input).includes("/operations/status"))).toBe(false);
  });

  it("shows discovered upstream sources to an admin as a read-only list", async () => {
    const setup = setupFetch();
    const base = setup.fetcher.getMockImplementation()!;
    setup.fetcher.mockImplementation(async (input, init) =>
      String(input).endsWith("/operations/status")
        ? response({
          last_sync: null,
          sync_error: null,
          accounts: { checked_at: null, error: null },
          pending_deletions: 0,
          checkpoint: null,
          upstream_sources: [{
            account_id: 1,
            account_name: "Active account",
            kind: "new_api",
            auth: "access_token",
            discovery: "pending",
            discovery_error: null,
            origin: "https://ai.example.invalid",
            generation: 1,
            covered_from: null,
            covered_until: null,
            covered_all: false,
            last_success_at: null,
            last_error_code: null,
            latest_rate: null,
            latest_record_at: null,
            refunds_available: true,
            daily_days: null,
            checked_at: null,
          }],
        })
        : base(input, init),
    );
    await renderApp();
    await click(topButton("管理"));
    await flush();
    await flush();

    const section = dom.host!.querySelector(".upstream-sources")!;
    expect(section.textContent).toContain("来源由 Sub2Ops 自动识别，无需手动设置");
    expect(section.textContent).toContain("Active account");
    expect(section.textContent).toContain("状态 尚无数据");
    expect(section.textContent).toContain("凭据 访问令牌（含退款）");
    expect(section.querySelectorAll("button, input, select")).toHaveLength(0);
    expect(setup.fetcher.mock.calls.some(([input]) => String(input).includes("/upstream-sources"))).toBe(false);
  });

  it("keeps an unconfigured account editable while polling a new name without losing its cost draft", async () => {
    vi.useFakeTimers();
    const accounts = rosterAccounts();
    const renamedAccounts = rosterAccounts({ unconfigured: "No profile renamed" });
    const setup = setupFetch({
      initialState: stateSnapshot(namesFor(accounts)),
      stateUpdates: [response(stateSnapshot(namesFor(renamedAccounts), "2026-10-02T00:00:00.000Z"))],
      initialOverview: overviewFor(accounts),
      initialCatalog: catalogFor(accounts),
    });
    await renderApp();
    await flush();

    await click(buttonIn(rowFor("No profile Gamma"), "配置"));
    expect(dom.host!.textContent).toContain("配置账号");
    expect(dom.host!.textContent).not.toContain("公开名称");
    const accountName = inputForLabel("账号");
    expect(accountName.readOnly).toBe(true);
    expect(accountName.value).toBe("No profile Gamma");
    const cost = inputForLabel("成本（元）");
    setInputValue(cost, "66.60");
    expect(cost.value).toBe("66.60");

    await act(async () => { await vi.advanceTimersByTimeAsync(5_000); });
    await flush();

    expect(dom.host!.textContent).toContain("配置账号");
    expect(inputForLabel("账号").value).toBe("No profile renamed");
    expect(inputForLabel("账号").readOnly).toBe(true);
    expect(inputForLabel("成本（元）").value).toBe("66.60");
  });

  it("updates the searchable account and open-cycle title from the five-second account poll", async () => {
    vi.useFakeTimers();
    const accounts = rosterAccounts();
    const renamedAccounts = rosterAccounts({ paid: "Paid Alpha renamed" });
    const paidCycle = accounts[0].cycle!;
    const setup = setupFetch({
      initialState: stateSnapshot(namesFor(accounts)),
      stateUpdates: [response(stateSnapshot(namesFor(renamedAccounts), "2026-10-02T00:00:00.000Z"))],
      initialOverview: overviewFor(accounts),
      initialCatalog: catalogFor(accounts),
      previewCycle: paidCycle,
    });
    await renderApp();
    await flush();

    const search = dom.host!.querySelector<HTMLInputElement>('input[aria-label="搜索"]');
    if (!search) throw new Error("account search input not found");
    setInputValue(search, "Paid Alpha renamed");
    expect(Array.from(dom.host!.querySelectorAll("tbody tr"))).toHaveLength(0);

    await act(async () => { await vi.advanceTimersByTimeAsync(5_000); });
    await flush();

    const renamedRow = rowFor("Paid Alpha renamed");
    const selection = renamedRow.querySelector<HTMLInputElement>('input[type="checkbox"]');
    if (!selection) throw new Error("renamed paid account selection not found");
    await act(async () => { selection.click(); await Promise.resolve(); });
    const batchButton = Array.from(dom.host!.querySelectorAll(".toolbar-actions button"))
      .find(value => value.textContent?.trim().startsWith("批量结算"));
    if (!batchButton) throw new Error("batch settlement button not found after selection");
    await click(batchButton as HTMLButtonElement);
    await act(async () => { await vi.advanceTimersByTimeAsync(0); });
    await flush();

    expect(dom.host!.querySelector(".allocation-head strong")?.textContent).toBe("Paid Alpha renamed");
    expect(setup.stateCalls()).toBe(1);
  });

  it("does not let an older overview response replace a newer account name", async () => {
    const accounts = rosterAccounts();
    const renamedAccounts = rosterAccounts({ paid: "Paid Alpha current" });
    const staleOverview = deferred<Response>();
    setupFetch({
      initialState: stateSnapshot(namesFor(accounts)),
      stateUpdates: [response(stateSnapshot(namesFor(renamedAccounts), "2026-10-02T00:00:00.000Z"))],
      initialOverview: overviewFor(accounts),
      overviewUpdates: [staleOverview.promise],
      initialCatalog: catalogFor(accounts),
    });
    await renderApp();
    await flush();

    await act(async () => {
      document.dispatchEvent(new Event("visibilitychange"));
      await Promise.resolve();
      await Promise.resolve();
    });
    await flush();
    expect(rowFor("Paid Alpha current")).toBeTruthy();

    await act(async () => {
      staleOverview.resolve(response(overviewFor(accounts)));
      await Promise.resolve();
    });
    await flush();
    expect(rowFor("Paid Alpha current")).toBeTruthy();
    expect(Array.from(dom.host!.querySelectorAll("tbody tr")).some(value => value.querySelector(".account-title strong")?.textContent === "Paid Alpha")).toBe(false);
  });

  it("refreshes catalog and overview when the account-state roster gains an account", async () => {
    vi.useFakeTimers();
    const initialAccounts = [rosterAccounts()[0]];
    const addedAccount = summarizedAccount(5, "New account without profile", "unconfigured", { profile_version: null });
    const updatedAccounts = [...initialAccounts, addedAccount];
    const setup = setupFetch({
      initialState: stateSnapshot(namesFor(initialAccounts)),
      stateUpdates: [response(stateSnapshot(namesFor(updatedAccounts), "2026-10-02T00:00:00.000Z"))],
      initialOverview: overviewFor(initialAccounts),
      overviewUpdates: [response(overviewFor(updatedAccounts))],
      initialCatalog: catalogFor(initialAccounts),
      catalogUpdates: [response(catalogFor(updatedAccounts))],
    });
    await renderApp();
    await flush();
    expect(Array.from(dom.host!.querySelectorAll("tbody tr")).some(value => value.textContent?.includes("New account without profile"))).toBe(false);

    await act(async () => { await vi.advanceTimersByTimeAsync(5_000); });
    await flush();

    expect(setup.overviewCalls()).toBeGreaterThanOrEqual(1);
    expect(setup.catalogCalls()).toBeGreaterThanOrEqual(2);
    expect(rowFor("New account without profile")).toBeTruthy();
  });

  it("does not render numeric zero when a cycle detail has start_locked set to zero", async () => {
    const detailCycle = cycle({ start_locked: 0 as unknown as boolean });
    const setup = setupFetch({
      cycleDetail: {
        cycle: detailCycle,
        end: "2026-10-01T00:00:00Z",
        total_consumption: "1.00",
        allocations: [],
        record_count: 2,
      },
    });
    await renderApp();
    await flush();

    const row = rowFor("Removed account");
    const detailButton = row.querySelector<HTMLButtonElement>('button[aria-label="Removed account 周期明细"]');
    if (!detailButton) throw new Error("cycle detail button not found");
    await click(detailButton);

    const dialog = dom.host!.querySelector<HTMLDialogElement>("dialog[open]");
    expect(dialog?.textContent).not.toContain("付费起点已锁定");
    const directText = Array.from(dialog?.querySelector(".form")?.childNodes || [])
      .filter(node => node.nodeType === Node.TEXT_NODE)
      .map(node => node.textContent?.trim())
      .filter(Boolean);
    expect(directText).not.toContain("0");
  });

  it("supports header select-all, batch settle-and-renew, filter selection retention, and default-selected expense participants", async () => {
    const accounts = rosterAccounts();
    setupFetch({
      initialState: stateSnapshot(namesFor(accounts)),
      initialOverview: overviewFor(accounts),
      initialCatalog: {
        ...catalogFor(accounts),
        users: [
          { id: 9, name: "Admin" },
          { id: 10, name: "Member Two" },
        ],
      },
    });
    await renderApp();
    await flush();

    const selectAll = dom.host!.querySelector<HTMLInputElement>(
      'input[aria-label="全选当前可结算项"]',
    )!;
    expect(selectAll.checked).toBe(false);
    await act(async () => {
      selectAll.click();
    });
    expect(selectAll.checked).toBe(true);
    expect(dom.host!.textContent).toContain("批量结算 (2)");
    expect(dom.host!.textContent).not.toContain("批量结算并续费");

    const filterSelect = dom.host!.querySelector<HTMLSelectElement>(
      'select[aria-label="状态筛选"]',
    )!;
    await act(async () => {
      filterSelect.value = "open";
      filterSelect.dispatchEvent(new Event("change", { bubbles: true }));
    });
    expect(dom.host!.textContent).toContain("批量结算 (2)");

    await click(topButton("清空"));
    expect(dom.host!.textContent).not.toContain("批量结算 (");

    await click(topButton("固定费用"));
    await click(topButton("新增固定费用"));
    await flush();
    const dialog = dom.host!.querySelector<HTMLDialogElement>("dialog[open]")!;
    const participantChecks = Array.from(
      dialog.querySelectorAll<HTMLInputElement>(".member-list input[type=checkbox]"),
    );
    expect(participantChecks).toHaveLength(2);
    expect(participantChecks.every((c) => c.checked)).toBe(true);

    await click(buttonIn(dialog, "清空"));
    expect(participantChecks.every((c) => !c.checked)).toBe(true);
    await click(buttonIn(dialog, "全选"));
    expect(participantChecks.every((c) => c.checked)).toBe(true);
  });

  it("displays fallback version before login, updates from /bootstrap, skips redundant polling on manage subtabs, and cancels stale detail requests on navigation or close", async () => {
    vi.useFakeTimers();
    const bootstrapDeferred = deferred<Response>();
    const cycle1Deferred = deferred<Response>();
    const cycle2Deferred = deferred<Response>();
    const cycle3Deferred = deferred<Response>();
    let bootstrapCalls = 0;
    let overviewCalls = 0;
    let catalogCalls = 0;
    let vendorCalls = 0;
    let inboxCalls = 0;
    let detailCalls = 0;
    let includeExtraAccount = false;

    const fetcher = vi.fn<typeof fetch>(async (input) => {
      const path = String(input);
      if (path.endsWith("/bootstrap")) {
        bootstrapCalls += 1;
        return bootstrapDeferred.promise;
      }
      if (path.endsWith("/accounts/state")) {
        return response({
          ...stateSnapshot([
            { id: 1, name: "Removed account" },
            { id: 2, name: "Active account" },
            ...(includeExtraAccount ? [{ id: 77, name: "Discovered later" }] : []),
          ]),
          error: includeExtraAccount ? null : "账号同步受阻",
        });
      }
      if (path.endsWith("/overview")) {
        overviewCalls += 1;
        return response({
          ...overview,
          sync_error: "消费同步异常",
        });
      }
      if (path.endsWith("/catalog")) {
        catalogCalls += 1;
        return response(catalog);
      }
      if (path.endsWith("/vendors") || path.endsWith("/vendors?view=summary")) {
        vendorCalls += 1;
        return response({ vendors: [] });
      }
      if (path.endsWith("/operations/status")) {
        return response({
          last_sync: null,
          sync_error: "消费同步异常",
          accounts: { checked_at: null, error: "账号同步受阻" },
          pending_deletions: 0,
          checkpoint: null,
        });
      }
      if (path.endsWith("/inbox")) {
        inboxCalls += 1;
        return response({ items: [], unread: 0 });
      }
      if (path.endsWith("/expenses")) return response({ expenses: [] });
      if (path.endsWith("/history")) {
        return response({ cycles: [removedCycle, activeCycle] });
      }
      if (path.endsWith("/account-deletions")) {
        return response({ items: [] });
      }
      if (path.includes("/audit")) {
        return response({ items: [], next_before: null });
      }
      if (path.includes("/orders")) return response({ orders: [] });
      if (path.includes("/netting/balances")) return response({ balances: [] });
      if (path.includes("/netting/payments")) return response({ payments: [] });
      if (/\/cycles\/\d+$/.test(path)) {
        detailCalls += 1;
        if (detailCalls === 1) return cycle1Deferred.promise;
        if (detailCalls === 2) return cycle2Deferred.promise;
        return cycle3Deferred.promise;
      }
      return response({});
    });
    vi.stubGlobal("fetch", fetcher);

    await dom.render(<App />);
    expect(dom.host!.querySelector(".app-version")?.textContent).toBe(
      `v${APP_VERSION}`,
    );

    await act(async () => {
      bootstrapDeferred.resolve(
        response({
          me: { ...actor, version: "0.99.1" },
          overview: { ...overview, sync_error: "消费同步异常" },
          vendors: { vendors: [] },
          account_state: {
            ...stateSnapshot([
              { id: 1, name: "Removed account" },
              { id: 2, name: "Active account" },
            ]),
            error: "账号同步受阻",
          },
        }),
      );
    });
    await flush();

    expect(dom.host!.querySelector(".app-version")?.textContent).toBe(
      "v0.99.1",
    );
    expect(bootstrapCalls).toBe(1);
    expect(overviewCalls).toBe(0);
    expect(catalogCalls).toBe(0);
    expect(vendorCalls).toBe(0);
    expect(dom.host!.querySelectorAll('[role="alert"]').length).toBe(2);

    // Start an async cycle detail request, then navigate away before it resolves
    const detailBtn = rowFor("Removed account").querySelector<HTMLButtonElement>(
      'button[aria-label="Removed account 周期明细"]',
    )!;
    await click(detailBtn);
    expect(dom.host!.querySelector("dialog[open]")).toBeNull();

    // Switch to bills tab: overview updates, catalog and vendors are not re-fetched
    await click(topButton("我的账单"));
    await flush();
    expect(overviewCalls).toBe(1);
    expect(catalogCalls).toBe(0);
    expect(vendorCalls).toBe(0);

    // Stale detail from previous tab must not pop open after tab navigation
    await act(async () => {
      cycle1Deferred.resolve(
        response({
          cycle: removedCycle,
          end: "2026-10-01T00:00:00Z",
          total_consumption: "1.00",
          allocations: [],
          record_count: 1,
        }),
      );
    });
    await flush();
    expect(dom.host!.querySelector("dialog[open]")).toBeNull();

    // Switch to manage tab: top-level sync alerts are deduplicated while OperationStatus preserves both distinct errors
    await click(topButton("管理"));
    await flush();
    await flush();
    expect(
      Array.from(dom.host!.querySelectorAll('[role="alert"]')).map((el) =>
        el.textContent?.trim(),
      ),
    ).toEqual(["消费同步异常", "账号同步受阻"]);

    // On manage -> cycles, start two overlapping detail requests, open the newer one, close it, then resolve the older one
    const historyButtons = Array.from(
      dom.host!.querySelectorAll<HTMLButtonElement>(".history-table button"),
    ).filter((btn) => btn.textContent?.trim() === "明细");
    await click(historyButtons[0]!);
    await click(historyButtons[1]!);
    await act(async () => {
      cycle3Deferred.resolve(
        response({
          cycle: activeCycle,
          end: "2026-10-01T00:00:00Z",
          total_consumption: "2.00",
          allocations: [],
          record_count: 1,
        }),
      );
    });
    await flush();
    await flush();
    const openedDialog = dom.host!.querySelector<HTMLDialogElement>("dialog[open]")!;
    expect(openedDialog.textContent).toContain("周期明细");
    await click(openedDialog.querySelector<HTMLButtonElement>('button[aria-label="关闭"]')!);
    expect(dom.host!.querySelector("dialog[open]")).toBeNull();

    await act(async () => {
      cycle2Deferred.resolve(
        response({
          cycle: removedCycle,
          end: "2026-10-01T00:00:00Z",
          total_consumption: "1.00",
          allocations: [],
          record_count: 1,
        }),
      );
    });
    await flush();
    expect(dom.host!.querySelector("dialog[open]")).toBeNull();

    // Switch to manage -> deletions: cached overview/catalog/vendors are preserved without redundant fetches,
    // and account-state roster additions do not trigger pointless refreshes while overview is inactive
    const beforeDeletions = { overviewCalls, catalogCalls, vendorCalls };
    await click(topButton("账号删除"));
    await flush();
    expect({ overviewCalls, catalogCalls, vendorCalls }).toEqual(
      beforeDeletions,
    );
    const inboxBeforeDiscovery = inboxCalls;
    includeExtraAccount = true;
    await act(async () => {
      await vi.advanceTimersByTimeAsync(5_000);
    });
    await flush();
    expect(overviewCalls).toBe(beforeDeletions.overviewCalls);
    expect(inboxCalls).toBe(inboxBeforeDiscovery);
  });

  it("preserves checked accounts without global busy reload when opening unread notifications, and scopes 10-second background polls by costView", async () => {
    vi.useFakeTimers();
    const accounts = rosterAccounts();
    const markReadDeferred = deferred<Response>();
    let overviewCalls = 0;
    let catalogCalls = 0;
    let vendorCalls = 0;
    let expenseCalls = 0;
    let inboxCalls = 0;
    let inboxReadPosts = 0;

    const fetcher = vi.fn<typeof fetch>(async (input, init) => {
      const path = String(input);
      if (path.endsWith("/bootstrap")) {
        return response({
          me: actor,
          overview: {
            ...overviewFor(accounts),
            unread_count: inboxReadPosts > 0 ? 0 : 2,
          },
          vendors: { vendors: [] },
          account_state: stateSnapshot(namesFor(accounts)),
        });
      }
      if (path.endsWith("/me")) return response(actor);
      if (path.endsWith("/accounts/state")) {
        return response(stateSnapshot(namesFor(accounts)));
      }
      if (path.endsWith("/overview")) {
        overviewCalls += 1;
        return response({
          ...overviewFor(accounts),
          unread_count: inboxReadPosts > 0 ? 0 : 2,
        });
      }
      if (path.endsWith("/catalog")) {
        catalogCalls += 1;
        return response(catalogFor(accounts));
      }
      if (path.endsWith("/vendors") || path.endsWith("/vendors?view=summary")) {
        vendorCalls += 1;
        return response({ vendors: [] });
      }
      if (path.endsWith("/expenses")) {
        expenseCalls += 1;
        return response({ expenses: [] });
      }
      if (path.endsWith("/inbox")) {
        inboxCalls += 1;
        return response({
          items: [
            {
              id: 11,
              title: "账单待确认",
              body: "请核对本月账单",
              created_at: "2026-10-01T00:00:00Z",
              read: inboxReadPosts > 0,
            },
          ],
          unread: inboxReadPosts > 0 ? 0 : 2,
        });
      }
      if (path.endsWith("/inbox/read") && init?.method === "POST") {
        inboxReadPosts += 1;
        return markReadDeferred.promise;
      }
      return response({});
    });
    vi.stubGlobal("fetch", fetcher);

    await renderApp();
    await flush();
    // Let one-time idle /catalog prefetch finish before checking 10s poll behavior.
    await act(async () => {
      await vi.advanceTimersByTimeAsync(400);
    });
    await flush();
    expect(catalogCalls).toBe(1);

    const paidRow = rowFor("Paid Alpha");
    const paidCheckbox = paidRow.querySelector<HTMLInputElement>(
      'input[type="checkbox"]',
    )!;
    await act(async () => {
      paidCheckbox.click();
      await Promise.resolve();
    });
    expect(paidCheckbox.checked).toBe(true);
    const batchBtn = () =>
      Array.from(dom.host!.querySelectorAll<HTMLButtonElement>(".toolbar-actions button")).find(
        (btn) => btn.textContent?.trim().startsWith("批量结算"),
      );
    expect(batchBtn()?.disabled).toBe(false);

    const bell = dom.host!.querySelector<HTMLButtonElement>(
      'button[aria-label="通知"]',
    )!;
    expect(bell.querySelector("span")?.textContent).toBe("2");
    expect(inboxCalls).toBe(0);
    const overviewBeforeBell = overviewCalls;

    await click(bell);
    // Opening the bell lazily fetches /inbox, optimistically clears the badge,
    // preserves checked accounts, and does not re-fetch /overview.
    expect(bell.querySelector("span")).toBeNull();
    expect(inboxCalls).toBe(1);
    expect(inboxReadPosts).toBe(1);
    expect(paidCheckbox.checked).toBe(true);
    expect(batchBtn()?.disabled).toBe(false);
    expect(overviewCalls).toBe(overviewBeforeBell);
    const inboxDialog = dom.host!.querySelector<HTMLDialogElement>("dialog[open]")!;
    expect(inboxDialog.textContent).toContain("账单待确认");

    await act(async () => {
      markReadDeferred.resolve(response({ ok: true }));
      await Promise.resolve();
    });
    await click(
      inboxDialog.querySelector<HTMLButtonElement>('button[aria-label="关闭"]')!,
    );
    expect(paidCheckbox.checked).toBe(true);

    // Switching costView to "固定费用" foreground-refreshes /expenses immediately
    const expensesBeforeSwitch = expenseCalls;
    await click(topButton("固定费用"));
    await flush();
    expect(expenseCalls).toBeGreaterThan(expensesBeforeSwitch);

    // A 10-second background poll on "固定费用" refreshes /overview, /inbox, and /expenses,
    // while skipping /catalog and /vendors when no modal requires them.
    const beforeIdleTick = {
      overviewCalls,
      catalogCalls,
      vendorCalls,
      expenseCalls,
      inboxCalls,
    };
    await act(async () => {
      await vi.advanceTimersByTimeAsync(10_000);
    });
    await flush();
    expect(overviewCalls).toBe(beforeIdleTick.overviewCalls + 1);
    expect(expenseCalls).toBe(beforeIdleTick.expenseCalls + 1);
    expect(inboxCalls).toBe(beforeIdleTick.inboxCalls);
    expect(catalogCalls).toBe(beforeIdleTick.catalogCalls);
    expect(vendorCalls).toBe(beforeIdleTick.vendorCalls);
  });

  it("exposes 整组结算 in ManageCyclesTable for open cycles of an archived vendor group and settles the whole period", async () => {
    const p1MemberA = cycle({
      id: 41,
      account_id: 201,
      name: "Archived A",
      vendor_id: 9,
      vendor_period_id: 901,
      vendor_period_name: "Archived Group",
      vendor_period_version: 2,
      status: "open",
      end: "2026-09-15T00:00:00Z",
    });
    const p1MemberB = cycle({
      id: 42,
      account_id: 202,
      name: "Archived B",
      vendor_id: 9,
      vendor_period_id: 901,
      vendor_period_name: "Archived Group",
      vendor_period_version: 2,
      status: "open",
      end: "2026-09-15T00:00:00Z",
    });
    const p2MemberA = cycle({
      id: 51,
      account_id: 201,
      name: "Archived A",
      vendor_id: 9,
      vendor_period_id: 902,
      vendor_period_name: "Archived Group",
      vendor_period_version: 1,
      status: "settled",
      settlement_id: 801,
      start: "2026-09-15T00:00:00Z",
      end: "2026-09-30T00:00:00Z",
    });
    let previewedIds: number[] = [];
    let settledBody: Record<string, unknown> | null = null;
    const setup = setupFetch();
    const baseImpl = setup.fetcher.getMockImplementation()!;
    setup.fetcher.mockImplementation(async (input, init) => {
      const path = String(input);
      if (path.endsWith("/vendors")) {
        return response({
          account_revision: "2026-10-01T00:00:00.000Z",
          vendors: [
            {
              id: 9,
              name: "Archived Group",
              cost_fen: 6_000,
              creditor_id: 9,
              version: 3,
              archived_at: "2026-10-01T00:00:00Z",
              current_members: [],
              periods: [
                {
                  id: 902,
                  vendor_id: 9,
                  name: "Archived Group",
                  cost_fen: 6_000,
                  creditor_id: 9,
                  start: "2026-09-15T00:00:00Z",
                  end: "2026-09-30T00:00:00Z",
                  status: "settled",
                  version: 1,
                  members: [p2MemberA],
                },
                {
                  id: 901,
                  vendor_id: 9,
                  name: "Archived Group",
                  cost_fen: 6_000,
                  creditor_id: 9,
                  start: "2026-09-01T00:00:00Z",
                  end: "2026-09-15T00:00:00Z",
                  status: "open",
                  version: 2,
                  start_confirmed: true,
                  members: [p1MemberA, p1MemberB],
                },
              ],
            },
          ],
        });
      }
      if (path.endsWith("/history")) {
        return response({
          account_revision: "2026-10-01T00:00:00.000Z",
          cycles: [p2MemberA, p1MemberA, p1MemberB],
        });
      }
      if (path.endsWith("/previews")) {
        const body = JSON.parse(String(init?.body));
        previewedIds = body.ids;
        const vp = {
          id: 901,
          vendor_id: 9,
          name: "Archived Group",
          cost_fen: 6_000,
          creditor_id: 9,
          start: "2026-09-01T00:00:00Z",
          end: "2026-09-15T00:00:00Z",
          status: "open",
          version: 2,
          start_confirmed: true,
        };
        return response({
          id: "archived-open-preview",
          expires_at: new Date(Date.now() + 120_000).toISOString(),
          expenses: [],
          cycles: [
            {
              cycle: { ...p1MemberA, cost_fen: 3_000 },
              vendor_period: vp,
              end: "2026-09-15T00:00:00Z",
              total_consumption: "10.00",
              allocations: [],
              record_count: 1,
              can_settle: true,
            },
            {
              cycle: { ...p1MemberB, cost_fen: 3_000 },
              vendor_period: vp,
              end: "2026-09-15T00:00:00Z",
              total_consumption: "10.00",
              allocations: [],
              record_count: 1,
              can_settle: true,
            },
          ],
        });
      }
      if (path.endsWith("/settlements") && init?.method === "POST") {
        settledBody = JSON.parse(String(init?.body));
        return response({ settlements: [{ cycle_id: 41, settlement_id: 901 }] });
      }
      return baseImpl(input, init);
    });

    await renderApp();
    await flush();
    await click(topButton("管理"));
    await flush();

    const openRow = rowFor("Archived B");
    expect(openRow.textContent).not.toContain("整组管理");
    await click(buttonIn(openRow, "整组结算"));
    await act(async () => {
      await new Promise((r) => setTimeout(r, 0));
    });
    await flush();

    expect(previewedIds).toEqual([41, 42]);
    const dialog = dom.host!.querySelector<HTMLElement>("dialog[open]")!;
    expect(dialog.textContent).not.toContain("结算后整组续费");
    await click(buttonIn(dialog, "确认结算"));
    await flush();
    expect(settledBody).toMatchObject({
      preview_id: "archived-open-preview",
      renewals: [],
      vendor_renewals: [],
    });
  });

  it("does not let stale cached /history cycles overwrite newer /overview cycle version or account_deleted when opening SettleForm", async () => {
    let onAccountsTabAgain = false;
    const setup = setupFetch();
    const baseImpl = setup.fetcher.getMockImplementation()!;
    setup.fetcher.mockImplementation(async (input, init) => {
      const path = String(input);
      if (path.endsWith("/accounts/state")) {
        return response({
          revision: "2026-10-01T00:00:00.000Z",
          checked_at: "2026-10-01T00:00:00.000Z",
          error: "临时超时",
          active_ids: [1, 2],
          accounts: [
            { id: 1, name: "Removed account" },
            { id: 2, name: "Active account" },
          ],
        });
      }
      if (path.endsWith("/history")) {
        return response({
          account_revision: "2026-10-01T00:00:00.000Z",
          cycles: [{ ...activeCycle, version: 1, account_deleted: false }],
        });
      }
      if (path.endsWith("/overview") && onAccountsTabAgain) {
        return response({
          ...overview,
          account_revision: "2026-10-02T00:00:00.000Z",
          accounts: [
            account(removedCycle),
            {
              ...account({ ...activeCycle, version: 2, account_deleted: true }),
              deleted: true,
            },
          ],
        });
      }
      if (path.endsWith("/previews")) {
        return response({
          id: "fresh-overview-preview",
          expires_at: new Date(Date.now() + 120_000).toISOString(),
          expenses: [],
          cycles: [
            {
              cycle: { ...activeCycle, version: 2, account_deleted: 0 },
              end: "2026-10-15T00:00:00Z",
              total_consumption: "10.00",
              allocations: [],
              record_count: 1,
              can_settle: true,
            },
          ],
        });
      }
      return baseImpl(input, init);
    });

    await renderApp();
    await flush();
    await click(topButton("管理"));
    await flush();

    onAccountsTabAgain = true;
    await click(topButton("账号成本"));
    await flush();

    const row = rowFor("Active account");
    await click(buttonIn(row, "结算"));
    await act(async () => {
      await new Promise((r) => setTimeout(r, 0));
    });
    await flush();

    const dialog = dom.host!.querySelector<HTMLElement>("dialog[open]")!;
    expect(dialog.textContent).toContain("主站已删除");
    expect(dialog.textContent).not.toContain("结算后续期");
  });

  it("prevents cross-scope order flashing when switching from 管理→全部订单 to 我的账单, reverts unread on /inbox/read error, supports balance-card jump and ManageCyclesTable search/status filter", async () => {
    const mineOrdersDeferred = deferred<Response>();
    const allOrder = {
      ...historicalOrder,
      id: 901,
      payer_id: 99,
      payer_name: "Other User Secret",
      account_name: "Other User Cycle",
    };
    const mineOrder = {
      ...historicalOrder,
      id: 902,
      payer_id: 9,
      payer_name: "Admin",
      account_name: "My Own Cycle",
    };
    const setup = setupFetch({
      initialOverview: {
        ...overview,
        pending_fen: 1_200,
        receivable_fen: 3_400,
        unread_count: 3,
      },
    });
    const baseImpl = setup.fetcher.getMockImplementation()!;
    setup.fetcher.mockImplementation(async (input, init) => {
      const path = String(input);
      if (path.endsWith("/orders?scope=all")) return response({ orders: [allOrder] });
      if (path.endsWith("/orders?scope=mine")) return mineOrdersDeferred.promise;
      if (path.endsWith("/inbox")) return response({ items: [], unread: 3 });
      if (path.endsWith("/inbox/read") && init?.method === "POST") {
        return response({ detail: "mark read failed" }, 503);
      }
      return baseImpl(input, init);
    });

    await renderApp();
    await flush();

    // Clicking /inbox/read failure reverts unread count back to 3 and displays error.
    const bell = dom.host!.querySelector<HTMLButtonElement>('button[aria-label="通知"]')!;
    expect(bell.querySelector("span")?.textContent).toBe("3");
    await click(bell);
    await flush();
    expect(bell.querySelector("span")?.textContent).toBe("3");
    expect(dom.host!.textContent).toContain("mark read failed");
    await click(dom.host!.querySelector<HTMLButtonElement>('dialog[open] button[aria-label="关闭"]')!);

    // Clicking receivable balance card navigates straight to 收款 tab.
    const receivableCard = Array.from(dom.host!.querySelectorAll<HTMLButtonElement>(".balance-card"))
      .find((el) => el.textContent?.includes("待收款"))!;
    await click(receivableCard);
    await flush();
    expect(dom.host!.querySelector('button[aria-current="page"]')?.textContent?.trim()).toBe("收款");

    // Navigate to 管理 → 周期 and test search + status filter (UI 4b).
    await click(topButton("管理"));
    await flush();
    expect(dom.host!.textContent).toContain("Removed account");
    expect(dom.host!.textContent).toContain("Active account");
    const cycleSearch = dom.host!.querySelector<HTMLInputElement>('input[aria-label="搜索"]')!;
    setInputValue(cycleSearch, "Active");
    expect(dom.host!.textContent).toContain("Active account");
    expect(dom.host!.textContent).not.toContain("Removed account");
    setInputValue(cycleSearch, "");

    // Switch to 管理 → 全部订单 (loads scope="all"), then jump straight to 我的账单 while scope="mine" is still pending.
    await click(topButton("全部订单"));
    await flush();
    const rawToggle = dom.host!.querySelector<HTMLElement>(".raw-orders summary");
    if (rawToggle) await click(rawToggle);
    expect(dom.host!.textContent).toContain("Other User Cycle");

    await click(topButton("我的账单"));
    await flush();
    // Scope="all" orders MUST NOT flash under 我的账单 while scope="mine" is loading!
    expect(dom.host!.textContent).not.toContain("Other User Cycle");
    expect(dom.host!.textContent).not.toContain("Other User Secret");

    await act(async () => {
      mineOrdersDeferred.resolve(response({ orders: [mineOrder] }));
      await Promise.resolve();
    });
    await flush();
    const mineRawToggle = dom.host!.querySelector<HTMLElement>(".raw-orders summary");
    if (mineRawToggle) await click(mineRawToggle);
    expect(dom.host!.textContent).toContain("My Own Cycle");
    expect(dom.host!.textContent).not.toContain("Other User Cycle");
  });

  it("polls /vendors?view=summary on the default accounts tab and loads full /vendors when opening VendorManager", async () => {
    vi.useFakeTimers();
    const memberCycle = cycle({
      id: 301,
      account_id: 2,
      name: "Active account",
      vendor_id: 15,
      vendor_period_id: 1502,
      vendor_period_name: "Pooled Provider",
      vendor_period_version: 2,
    });
    const openPeriod = {
      id: 1502,
      vendor_id: 15,
      name: "Pooled Provider",
      cost_fen: 8_000,
      creditor_id: 9,
      creditor_name: "Admin",
      start: "2026-10-01T00:00:00Z",
      end: null,
      bill_end: null,
      start_confirmed: true,
      version: 2,
      status: "open",
      members: [memberCycle],
    };
    const oldSettledPeriod = {
      id: 1501,
      vendor_id: 15,
      name: "Pooled Provider",
      cost_fen: 7_000,
      creditor_id: 9,
      creditor_name: "Admin",
      start: "2026-09-01T00:00:00Z",
      end: "2026-10-01T00:00:00Z",
      bill_end: null,
      start_confirmed: true,
      version: 3,
      status: "settled",
      members: [cycle({ id: 300, account_id: 2, status: "settled", end: "2026-10-01T00:00:00Z" })],
    };
    const slimVendor = {
      id: 15,
      name: "Pooled Provider",
      cost_fen: 8_000,
      creditor_id: 9,
      creditor_name: "Admin",
      version: 2,
      archived_at: null,
      current_members: [{ account_id: 2, name: "Active account", account_deleted: false, profile_version: 1 }],
      periods: [openPeriod],
    };
    const fullVendor = {
      ...slimVendor,
      periods: [openPeriod, oldSettledPeriod],
    };

    const vendorPaths: string[] = [];
    const setup = setupFetch({
      initialOverview: {
        ...overview,
        accounts: [account(removedCycle), account(memberCycle)],
      },
      initialVendors: [slimVendor],
    });
    const baseImpl = setup.fetcher.getMockImplementation()!;
    setup.fetcher.mockImplementation(async (input, init) => {
      const path = String(input);
      if (path.endsWith("/vendors?view=summary")) {
        vendorPaths.push("summary");
        return response({ vendors: [slimVendor] });
      }
      if (path.endsWith("/vendors")) {
        vendorPaths.push("full");
        return response({ vendors: [fullVendor] });
      }
      return baseImpl(input, init);
    });

    await renderApp();
    await flush();
    expect(vendorPaths).toEqual([]);

    // 10s background poll on default accounts tab MUST use /vendors?view=summary, not full /vendors.
    await act(async () => {
      await vi.advanceTimersByTimeAsync(10_000);
    });
    await flush();
    expect(vendorPaths).toEqual(["summary"]);

    // Opening VendorManager MUST still fetch full /vendors because summary kept vendorsFullLoaded=false.
    await click(topButton("管理账号组"));
    await flush();
    expect(vendorPaths).toEqual(["summary", "full"]);
    const dialog = dom.host!.querySelector<HTMLDialogElement>("dialog[open]")!;
    expect(dialog.textContent).toContain("已结算");

    // While VendorManager is open, a 10s poll reads neither: the full groups are there already.
    await act(async () => {
      await vi.advanceTimersByTimeAsync(10_000);
    });
    await flush();
    expect(vendorPaths).toEqual(["summary", "full"]);

    // Closing VendorManager and running another 10s poll returns to summary and resets vendorsFullLoaded.
    await click(dialog.querySelector<HTMLButtonElement>('button[aria-label="关闭"]')!);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(10_000);
    });
    await flush();
    expect(vendorPaths).toEqual(["summary", "full", "summary"]);

    // Re-opening VendorManager fetches full /vendors again rather than showing truncated summary history.
    await click(topButton("管理账号组"));
    await flush();
    expect(vendorPaths).toEqual(["summary", "full", "summary", "full"]);

    // Race check: close VendorManager (vendorsFullLoaded is still true), start a 10s summary poll,
    // then reopen VendorManager BEFORE the summary poll resolves -> stale summary MUST NOT truncate full history.
    const slowSummary = deferred<Response>();
    const prevImpl = setup.fetcher.getMockImplementation()!;
    setup.fetcher.mockImplementation(async (input, init) => {
      if (String(input).endsWith("/vendors?view=summary")) {
        vendorPaths.push("summary-deferred");
        return slowSummary.promise;
      }
      return prevImpl(input, init);
    });
    const dialog2 = dom.host!.querySelector<HTMLDialogElement>("dialog[open]")!;
    await click(dialog2.querySelector<HTMLButtonElement>('button[aria-label="关闭"]')!);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(10_000);
    });
    expect(vendorPaths.at(-1)).toBe("summary-deferred");

    // Reopen VendorManager while summary poll is still in flight.
    await click(topButton("管理账号组"));
    await flush();
    const dialog3 = dom.host!.querySelector<HTMLDialogElement>("dialog[open]")!;
    expect(dialog3.textContent).toContain("已结算");

    // Resolve the slower summary poll: VendorManager MUST keep its full historical settled period!
    await act(async () => {
      slowSummary.resolve(response({ vendors: [slimVendor] }));
      await Promise.resolve();
    });
    await flush();
    expect(dialog3.textContent).toContain("已结算");
  });

  it("leaves the history and the full groups out of a poll, and lets a poll make up for one that failed", async () => {
    vi.useFakeTimers();
    const setup = setupFetch();
    const baseImpl = setup.fetcher.getMockImplementation()!;
    let failHistory = false;
    setup.fetcher.mockImplementation(async (input, init) =>
      failHistory && String(input).endsWith("/history")
        ? response({ detail: "历史读取失败" }, 503)
        : baseImpl(input, init),
    );
    const reads = async (action: () => Promise<void>) => {
      setup.fetcher.mockClear();
      await action();
      await flush();
      const paths = setup.fetcher.mock.calls.map(([input]) => String(input).split("/api/v1")[1]);
      return ["/overview", "/vendors", "/history"].filter(path => paths.includes(path));
    };
    const poll = () => advance(10_000);
    const reopen = () => act(async () => {
      document.dispatchEvent(new Event("visibilitychange"));
    });
    await renderApp();

    expect(await reads(() => click(topButton("管理")))).toEqual(["/overview", "/vendors", "/history"]);
    expect(await reads(poll)).toEqual(["/overview"]);
    failHistory = true;
    expect(await reads(reopen)).toEqual(["/overview", "/vendors", "/history"]);
    expect(dom.host!.textContent).toContain("历史读取失败");
    failHistory = false;
    expect(await reads(poll)).toEqual(["/overview", "/vendors", "/history"]);
    expect(dom.host!.textContent).not.toContain("历史读取失败");
    expect(await reads(poll)).toEqual(["/overview"]);
  });

  it("ends a read error with the next good poll but keeps the error of an operation", async () => {
    vi.useFakeTimers();
    const setup = setupFetch({
      overviewUpdates: [response({ detail: "总览读取失败" }, 503)],
    });
    const baseImpl = setup.fetcher.getMockImplementation()!;
    setup.fetcher.mockImplementation(async (input, init) =>
      String(input).endsWith("/cycles/101")
        ? response({ detail: "明细打开失败" }, 409)
        : baseImpl(input, init),
    );
    const alerts = () =>
      Array.from(dom.host!.querySelectorAll('[role="alert"]')).map(el => el.textContent?.trim());
    await renderApp();
    await click(dom.host!.querySelector<HTMLButtonElement>('button[aria-label="Removed account 周期明细"]')!);
    expect(alerts()).toEqual(["明细打开失败"]);
    await advance(10_000);
    expect(alerts()).toEqual(["明细打开失败", "总览读取失败"]);
    await advance(10_000);
    expect(alerts()).toEqual(["明细打开失败"]);
  });

  it("offers a retry when the first read fails, and the way back in only when the session has ended", async () => {
    vi.useFakeTimers();
    const setup = setupFetch();
    const baseImpl = setup.fetcher.getMockImplementation()!;
    let failure: Response | null = response({ detail: "服务暂时不可用" }, 503);
    setup.fetcher.mockImplementation(async (input, init) => failure || baseImpl(input, init));
    await renderApp();
    expect(dom.host!.textContent).toContain("服务暂时不可用");
    expect(dom.host!.textContent).not.toContain("从 Sub2API 菜单重新进入");

    failure = null;
    await click(topButton("重试"));
    await flush();
    expect(dom.host!.textContent).not.toContain("服务暂时不可用");
    expect(rowFor("Active account")).toBeTruthy();

    failure = response({ detail: "登录已过期" }, 401);
    await advance(10_000);
    expect(dom.host!.textContent).toContain("从 Sub2API 菜单重新进入");
    expect(dom.host!.textContent).not.toContain("重试");
  });

  it("ignores stale /overview unread_count responses started before or during /inbox/read", async () => {
    vi.useFakeTimers();
    const overviewBeforeRead = deferred<Response>();
    const overviewDuringRead = deferred<Response>();
    const markRead1Deferred = deferred<Response>();
    const markRead2Deferred = deferred<Response>();
    let overviewCalls = 0;
    let markReadCalls = 0;

    const setup = setupFetch({
      initialOverview: { ...overview, unread_count: 3 },
    });
    const baseImpl = setup.fetcher.getMockImplementation()!;
    setup.fetcher.mockImplementation(async (input, init) => {
      const path = String(input);
      if (path.endsWith("/overview")) {
        overviewCalls += 1;
        if (overviewCalls === 1) return overviewBeforeRead.promise;
        if (overviewCalls === 2) return response({ ...overview, unread_count: 2 });
        if (overviewCalls === 3) return overviewDuringRead.promise;
        return response({ ...overview, unread_count: 1 });
      }
      if (path.endsWith("/inbox")) {
        return response({ items: [], unread: 3 });
      }
      if (path.endsWith("/inbox/read") && init?.method === "POST") {
        markReadCalls += 1;
        return markReadCalls === 1 ? markRead1Deferred.promise : markRead2Deferred.promise;
      }
      return baseImpl(input, init);
    });

    await renderApp();
    await flush();
    const bell = dom.host!.querySelector<HTMLButtonElement>('button[aria-label="通知"]')!;
    expect(bell.querySelector("span")?.textContent).toBe("3");

    // Case A: /overview #1 starts BEFORE markInboxAsRead runs, and remains the ONLY active refresh
    // (no tab switch bumping refreshSequence), so ONLY unreadGeneration guards unread_count!
    await act(async () => {
      await vi.advanceTimersByTimeAsync(10_000);
    });
    expect(overviewCalls).toBe(1);

    // Open inbox -> triggers markInboxAsRead #1 -> badge clears to 0 while POST /inbox/read is in flight.
    await click(bell);
    expect(bell.querySelector("span")).toBeNull();

    // Complete POST /inbox/read #1 FIRST (clears markingRead=false and bumps unreadGeneration).
    await act(async () => {
      markRead1Deferred.resolve(response({ ok: true }));
      await Promise.resolve();
    });
    await flush();
    expect(bell.querySelector("span")).toBeNull();

    // Now stale /overview #1 (started BEFORE markInboxAsRead, still latest refreshSequence!) resolves
    // with old unread_count: 3 -> MUST BE IGNORED by unreadGeneration (not resurrect badge).
    await act(async () => {
      overviewBeforeRead.resolve(response({ ...overview, unread_count: 3 }));
      await Promise.resolve();
    });
    await flush();
    expect(bell.querySelector("span")).toBeNull();
    const inboxDialog1 = dom.host!.querySelector<HTMLDialogElement>("dialog[open]")!;
    await click(inboxDialog1.querySelector<HTMLButtonElement>('button[aria-label="关闭"]')!);

    // Fresh /overview #2 started AFTER /inbox/read #1 completes DOES update badge to 2.
    await act(async () => {
      await vi.advanceTimersByTimeAsync(10_000);
    });
    await flush();
    expect(overviewCalls).toBe(2);
    expect(bell.querySelector("span")?.textContent).toBe("2");

    // Case B: /overview #3 starts DURING in-flight POST /inbox/read #2 and resolves AFTER it completes.
    await click(bell);
    expect(bell.querySelector("span")).toBeNull();
    const inboxDialog2 = dom.host!.querySelector<HTMLDialogElement>("dialog[open]")!;
    await click(inboxDialog2.querySelector<HTMLButtonElement>('button[aria-label="关闭"]')!);
    await click(topButton("固定费用"));
    expect(overviewCalls).toBe(3);

    await act(async () => {
      markRead2Deferred.resolve(response({ ok: true }));
      await Promise.resolve();
    });
    await flush();
    expect(bell.querySelector("span")).toBeNull();

    await act(async () => {
      overviewDuringRead.resolve(response({ ...overview, unread_count: 2 }));
      await Promise.resolve();
    });
    await flush();
    expect(bell.querySelector("span")).toBeNull();

    // Fresh /overview #4 started AFTER /inbox/read #2 completes DOES update unread badge to 1.
    await act(async () => {
      await vi.advanceTimersByTimeAsync(10_000);
    });
    await flush();
    expect(overviewCalls).toBe(4);
    expect(bell.querySelector("span")?.textContent).toBe("1");
  });

  it("passes authoritative open vendor period bill_end to SettleForm instead of stale member bill_end", async () => {
    const staleMemberCycle = cycle({
      id: 401,
      account_id: 2,
      name: "Active account",
      vendor_id: 19,
      vendor_period_id: 1901,
      vendor_period_name: "Legacy Stale Pool",
      vendor_period_version: 2,
      bill_end: "2025-01-15T00:00:00Z",
    });
    const overviewMemberCycle = { ...staleMemberCycle, bill_end: null };
    const vendorWithNullPeriodBillEnd = {
      id: 19,
      name: "Legacy Stale Pool",
      cost_fen: 6_000,
      creditor_id: 9,
      creditor_name: "Admin",
      version: 2,
      archived_at: null,
      current_members: [{ account_id: 2, name: "Active account", account_deleted: false, profile_version: 1 }],
      periods: [
        {
          id: 1901,
          vendor_id: 19,
          name: "Legacy Stale Pool",
          cost_fen: 6_000,
          creditor_id: 9,
          creditor_name: "Admin",
          start: "2025-01-01T00:00:00Z",
          end: null,
          bill_end: null,
          start_confirmed: true,
          version: 2,
          status: "open",
          members: [staleMemberCycle],
        },
      ],
    };

    setupFetch({
      initialOverview: {
        ...overview,
        accounts: [account(overviewMemberCycle)],
      },
      initialVendors: [vendorWithNullPeriodBillEnd],
      previewCycle: overviewMemberCycle,
    });

    await renderApp();
    await flush();

    await click(topButton("整组结算"));
    await flush();
    const dialog = dom.host!.querySelector<HTMLDialogElement>("dialog[open]")!;
    const endInput = dialog.querySelector<HTMLInputElement>('input[type="datetime-local"]')!;
    // Must NOT initialize to the stale member bill_end (2025-01-15T08:00 Beijing time).
    expect(endInput.value).not.toBe("2025-01-15T08:00");
  });
});
