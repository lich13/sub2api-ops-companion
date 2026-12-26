// @vitest-environment jsdom
import { beforeEach, describe, expect, it, vi } from "vitest";
import { SettlementContext, type Settlement } from "../context";
import { click, renderRoot } from "../test-utils";
import type { Account, Overview, Vendor } from "../types";
import { visibleVendorGroups } from "../vendors";
import { account, cycle, period, settledPeriod, vendor } from "./fixtures";
import { VendorGroupsSection } from "./VendorGroupsSection";

const dom = renderRoot();
const entries = {
  toggleGroup: vi.fn(),
  beginSettlement: vi.fn(),
  manageVendor: vi.fn(),
  showCycle: vi.fn(async () => {}),
};
beforeEach(() => {
  for (const entry of Object.values(entries)) entry.mockClear();
});

async function show(
  vendors: Vendor[],
  accounts: Account[],
  {
    totals,
    ...overrides
  }: Partial<Settlement> & { totals?: Overview["vendor_totals"] } = {},
) {
  await dom.render(
    <SettlementContext.Provider
      value={
        {
          online: true,
          overview: { accounts, vendor_totals: totals } as Overview,
          visibleVendors: visibleVendorGroups(vendors, accounts, "", "all"),
          selected: [],
          ...entries,
          ...overrides,
        } as Settlement
      }
    >
      <VendorGroupsSection />
    </SettlementContext.Provider>,
  );
}
function button(text: string) {
  const found = [...dom.host!.querySelectorAll("button")].find(
    (node) =>
      (node.getAttribute("aria-label") ?? node.textContent?.trim()) === text,
  );
  if (!found) throw new Error(`no button ${text}`);
  return found;
}
const actions = () =>
  [...dom.host!.querySelectorAll(".settlement-actions button")].map(
    (node) => node.textContent,
  );
const stats = (name: string) =>
  Object.fromEntries(
    [
      ...dom.host!.querySelectorAll(`section[aria-label="${name}"] dl > div`),
    ].map((row) => [
      row.querySelector("dt")!.textContent,
      row.querySelector("dd")!.textContent,
    ]),
  );
const text = () => dom.host!.textContent!;

describe("account groups on the account view", () => {
  const deleted = cycle({
    id: 12,
    account_id: 102,
    name: "Deleted account",
    account_deleted: true,
  });
  const open = vendor([period({ members: [cycle(), deleted] })]);

  it("hides deleted members, shows a pending split instead of zero and settles the whole group", async () => {
    await show(
      [open],
      [
        account(101, "Visible account", {
          kind: "paid",
          cycle: cycle(),
          allocation_pending: true,
          cost_warning: "请先确认账号组起点",
          vendor_period: period({ basis: "local_consumption" }),
        }),
      ],
    );
    expect(text()).toContain("1 个账号");
    expect(text()).toContain("请先确认账号组起点");
    expect(text()).toContain("本地消费");
    expect(text()).not.toContain("Deleted account");
    expect(text()).not.toContain("¥0.00");
    expect(text().match(/¥123\.45/g)).toHaveLength(1);
    expect(stats("Visible account")).toMatchObject({
      账号预计成本: "—",
      个人预计分摊: "待账单拆分",
    });
    await click(button("整组结算"));
    expect(entries.beginSettlement).toHaveBeenCalledWith([11, 12]);
  });

  it("shows what each account costs and the administrator's share of it", async () => {
    await show(
      [open],
      [
        account(101, "Renamed seat", {
          kind: "paid",
          cycle: cycle({ cost_fen: 8_000 }),
          total_consumption: "12.5",
          display: { cost_multiplier: "6.40", settled: false },
          mine: {
            user_id: 1,
            user_name: "Alice",
            consumption: "1",
            amount_fen: 9_999,
            share: "1",
            self_covered: false,
          },
        }),
      ],
      {
        totals: [
          {
            id: 21,
            members: [
              { cycle_id: 11, amount_fen: 3_210, allocation_pending: false },
            ],
          },
        ],
      },
    );
    expect(stats("Renamed seat")).toEqual({
      账号预计成本: "¥80.00",
      个人预计分摊: "¥32.10",
      原始消费: "$12.50",
      预估倍率: "6.40×",
    });
    await click(button("Renamed seat明细"));
    expect(entries.showCycle).toHaveBeenCalledWith(11);
  });

  it("expands a card and selects the group as one", async () => {
    await show([open], []);
    const toggle = dom.host!.querySelector<HTMLElement>("[aria-expanded]")!;
    const body = document.getElementById(
      toggle.getAttribute("aria-controls")!,
    )!;
    expect(body.hidden).toBe(true);
    await click(toggle);
    expect(body.hidden).toBe(false);

    const box = () =>
      dom.host!.querySelector<HTMLInputElement>("input[type=checkbox]")!;
    expect(box().checked).toBe(false);
    await click(box());
    expect(entries.toggleGroup).toHaveBeenCalledWith([11, 12]);
    await show([open], [], { selected: [11] });
    expect(box().checked).toBe(false);
    await show([open], [], { selected: [11, 12, 40] });
    expect(box().checked).toBe(true);
  });

  it("keeps a settled group with its members and offers the next period", async () => {
    const settled = vendor([settledPeriod()], {
      current_members: [
        {
          account_id: 101,
          name: "Visible account",
          account_deleted: false,
          profile_version: 2,
        },
        {
          account_id: 103,
          name: "Joining account",
          account_deleted: false,
          profile_version: 1,
        },
        {
          account_id: 104,
          name: "Leaving account",
          account_deleted: false,
          profile_version: 1,
          renewal_excluded: 1,
        },
      ],
    });
    await show([settled], []);
    expect(text()).toContain("已结算／待续费");
    expect(text()).toContain("上期总成本");
    expect(text().match(/¥123\.45/g)).toHaveLength(1);
    expect(stats("Visible account")).toMatchObject({ 账号成本: "¥10.00" });
    expect(stats("Joining account")).toMatchObject({ 个人分摊: "下期生效" });
    expect(stats("Leaving account")).toMatchObject({
      个人分摊: "已选择删除，不续费",
    });
    expect(dom.host!.querySelector("input[type=checkbox]")).toBeNull();
    expect(actions()).toEqual(["管理账号组", "添加账号", "整组续费"]);
    await click(button("整组续费"));
    expect(entries.manageVendor).toHaveBeenCalledWith(5, "renew");
  });

  it("offers only management for a group without any period, and no write offline", async () => {
    await show([vendor([], { name: "Boundary group" })], []);
    expect(actions()).toEqual(["管理账号组"]);
    expect(text()).not.toContain("配置首期");

    await show([vendor([period({ start_confirmed: false })])], [], {
      online: false,
    });
    expect(text()).toContain("起点待确认");
    expect(actions()).toEqual([
      "管理账号组",
      "添加账号",
      "修改组成本",
      "整组结算",
    ]);
    expect(button("管理账号组").disabled).toBe(false);
    for (const label of ["添加账号", "修改组成本", "整组结算"])
      expect(button(label).disabled).toBe(true);
  });
});
