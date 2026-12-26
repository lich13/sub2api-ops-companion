// @vitest-environment jsdom
import type { ComponentProps } from "react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { api as request } from "../../bridge";
import { BridgeError } from "../../bridgeError";
import { SettlementContext, type ConfirmState } from "../context";
import {
  click,
  renderRoot,
  setInputValue,
  setSelectValue,
} from "../test-utils";
import type { Vendor } from "../types";
import {
  account,
  catalog,
  cycle,
  period,
  settledPeriod,
  vendor,
} from "./fixtures";
import { VendorManagerSheet } from "./VendorManagerSheet";

vi.mock("../../bridge", () => ({ api: vi.fn(), preview: true }));

const bridge = vi.mocked(request);
const dom = renderRoot();
const close = vi.fn();
const refresh = vi.fn(async () => {});
const shell = {
  notify: vi.fn(),
  confirm: vi.fn(),
  beginSettlement: vi.fn(),
  voidVendorPeriod: vi.fn(),
};
const conflict = (message: string) =>
  new BridgeError({ code: "conflict", status: 409, message });

beforeEach(() => {
  bridge.mockReset();
  bridge.mockResolvedValue({ ok: true });
  close.mockClear();
  refresh.mockReset();
  refresh.mockResolvedValue(undefined);
  for (const entry of Object.values(shell)) entry.mockClear();
});

async function show(
  props: Partial<ComponentProps<typeof VendorManagerSheet>> = {},
  online = true,
) {
  await dom.render(
    <SettlementContext.Provider value={{ ...shell, online } as never}>
      <VendorManagerSheet
        key={`${props.initialVendorId}:${props.initialAction}`}
        vendors={[]}
        accounts={[]}
        catalog={catalog()}
        close={close}
        refresh={refresh}
        {...props}
      />
    </SettlementContext.Provider>,
  );
}
const text = () => dom.host!.textContent!;
const labels = () =>
  [...dom.host!.querySelectorAll(".settlement-actions button")].map(
    (node) => node.textContent,
  );
function button(label: string) {
  const found = [...dom.host!.querySelectorAll("button")].find(
    (node) => node.textContent?.trim() === label,
  );
  if (!found) throw new Error(`no button ${label}`);
  return found;
}
function field<T extends HTMLInputElement | HTMLSelectElement>(name: string) {
  const label = [...dom.host!.querySelectorAll("label")].find(
    (node) => node.querySelector("span")?.textContent === name,
  );
  const control = label?.querySelector<T>("input, select");
  if (!control) throw new Error(`no field ${name}`);
  return control;
}
/** The writes sent so far, as method, settlement path and body. */
const sent = () =>
  bridge.mock.calls.map(([method, path, body]) => [
    method,
    path.replace("/settlement", ""),
    body,
  ]);
const COST = "本期准确总成本（元）";
const NEXT_COST = "下期准确总成本（元）";

describe("account group forms", () => {
  it("creates a group and its first period in one request", async () => {
    await show({
      accounts: [
        account(101, "Unconfigured Alpha"),
        account(102, "Cancelled draft Beta", {
          cycle: cycle({ id: 12, account_id: 102, status: "cancelled" }),
        }),
        account(103, "Deleted", { deleted: true }),
        account(104, "Already assigned", { vendor_id: 5 }),
        account(105, "Configured", { kind: "paid" }),
      ],
      initialVendorId: 5,
      vendors: [vendor([period({ start_mode: "date_estimate" })])],
      initialAction: "create",
    });
    // Nothing of the group behind it leaks into a new one.
    expect(field(COST).value).toBe("0.00");
    expect(field("统一垫付人").value).toBe("7");
    expect(
      [...field<HTMLSelectElement>("起点方式").options].map((o) => o.value),
    ).toEqual(["exact", "minute_estimate"]);
    for (const hidden of ["Deleted", "Already assigned", "Configured"])
      expect(text()).not.toContain(hidden);

    setInputValue(field("账号组名称"), "Shared provider");
    setInputValue(field(COST), "12.34");
    setInputValue(field("共同起点（北京时间）"), "2026-09-01T08:00:00");
    await click(button("保存"));
    expect(bridge).not.toHaveBeenCalled();
    expect(text()).toContain("请选择待配置账号");

    await click(button("全选"));
    expect(text()).toContain("已选 2");
    await click(button("清空"));
    expect(field<HTMLInputElement>("Unconfigured Alpha").checked).toBe(false);
    await click(button("全选"));
    await click(button("保存"));
    expect(sent()).toEqual([
      [
        "POST",
        "/vendors",
        {
          name: "Shared provider",
          cost: "12.34",
          creditor_id: 7,
          start: "2026-09-01T00:00:00.000Z",
          start_mode: "exact",
          account_ids: [101, 102],
        },
      ],
    ]);
    expect(shell.notify).toHaveBeenCalledWith("账号组已新建");
    expect(refresh).toHaveBeenCalledTimes(1);
    expect(close).toHaveBeenCalledTimes(1);
  });

  it("searches the candidates, adds them to the search result only and drops one configured elsewhere", async () => {
    const accounts = [account(102, "New member"), account(203, "Other seat")];
    const props = {
      vendors: [vendor([period()])],
      initialVendorId: 5,
      initialAction: "add" as const,
    };
    await show({ ...props, accounts });
    setInputValue(
      dom.host!.querySelector<HTMLInputElement>("input[type=search]")!,
      "203",
    );
    expect(text()).not.toContain("New member");
    await click(button("全选"));
    setInputValue(
      dom.host!.querySelector<HTMLInputElement>("input[type=search]")!,
      "",
    );
    await click(field("New member"));
    expect(text()).toContain("已选 2");

    await show({
      ...props,
      accounts: [accounts[0], { ...accounts[1], kind: "paid" }],
    });
    expect(text()).toContain("已选 1");
    await click(button("保存"));
    expect(sent()).toEqual([
      [
        "POST",
        "/vendors/5/members",
        { version: 2, period_version: 4, account_ids: [102] },
      ],
    ]);
  });

  it("adds members to a settled group from its next period on", async () => {
    await show({
      vendors: [vendor([settledPeriod()])],
      accounts: [account(102, "Next period member")],
      initialVendorId: 5,
      initialAction: "add",
    });
    expect(text()).toContain("新增成员从下一期生效，已结算账期保持不变。");
    await click(field("Next period member"));
    await click(button("保存"));
    expect(sent()[0][2]).toEqual({
      version: 2,
      period_version: null,
      account_ids: [102],
    });
  });

  it("renews the whole settled group without a member list", async () => {
    await show({
      vendors: [
        vendor([settledPeriod()], {
          current_members: [
            {
              account_id: 101,
              name: "Staying seat",
              account_deleted: false,
              profile_version: 1,
            },
            {
              account_id: 102,
              name: "Leaving seat",
              account_deleted: false,
              profile_version: 1,
              renewal_excluded: true,
            },
          ],
        }),
      ],
      initialVendorId: 5,
      initialAction: "renew",
    });
    expect(dom.host!.querySelector("input[type=checkbox]")).toBeNull();
    expect(text()).toContain("上期总成本¥123.45");
    expect(text()).toContain("2026/10/01 08:00:00");
    expect(text()).toContain("续费账号 1 个Staying seat");
    setInputValue(field(NEXT_COST), "15.00");
    await click(button("确认整组续费"));
    expect(sent()).toEqual([
      [
        "POST",
        "/vendors/5/renew",
        { version: 2, period_version: 4, cost: "15.00", creditor_id: 7 },
      ],
    ]);
  });

  it("saves the whole period with its deleted members and the exact original start", async () => {
    const start = "2026-09-01T00:00:00.250Z";
    await show({
      vendors: [
        vendor([
          period({
            start,
            start_mode: "date_estimate",
            creditor_id: 99,
            creditor_name: "Former payer",
            bill_import_id: 3,
            members: [
              cycle(),
              cycle({
                id: 12,
                account_id: 102,
                name: "Deleted account",
                account_deleted: true,
              }),
            ],
          }),
        ]),
      ],
      initialVendorId: 5,
    });
    await click(button("整组配置"));
    expect(text()).toContain("Deleted account · 已删除，保留本期账务");
    expect(text()).toContain("保存后需重新确认账单依据。");
    expect(
      field<HTMLSelectElement>("统一垫付人").selectedOptions[0].textContent,
    ).toBe("Former payer（历史用户）");
    setInputValue(field(COST), "1.234");
    await click(button("保存"));
    expect(bridge).not.toHaveBeenCalled();
    expect(text()).toContain("金额最多保留两位小数");
    setInputValue(field(COST), "150");
    await click(button("保存"));
    expect(sent()).toEqual([
      [
        "PATCH",
        "/vendor-periods/21",
        {
          version: 4,
          cost: "150",
          creditor_id: 99,
          start,
          start_mode: "date_estimate",
          members: [
            { cycle_id: 11, version: 3 },
            { cycle_id: 12, version: 3 },
          ],
        },
      ],
    ]);
  });

  it("confirms an estimated start for every member", async () => {
    await show({
      vendors: [
        vendor([
          period({ start_confirmed: false, start_mode: "minute_estimate" }),
        ]),
      ],
      initialVendorId: 5,
    });
    expect(text()).toContain("起点待确认");
    await click(button("确认起点"));
    expect(text()).toContain("当期总成本¥123.45");
    setInputValue(field("共同起点（北京时间）"), "2026-09-01T09:30:00");
    await click(button("确认起点"));
    expect(sent()).toEqual([
      [
        "POST",
        "/vendor-periods/21/start-confirm",
        {
          version: 4,
          start: "2026-09-01T01:30:00.000Z",
          members: [{ cycle_id: 11, version: 3 }],
        },
      ],
    ]);
    expect(shell.notify).toHaveBeenCalledWith("起点已确认");
  });

  it("asks before dropping edits and cannot save offline", async () => {
    const props = {
      vendors: [vendor([period()])],
      initialVendorId: 5,
      initialAction: "edit" as const,
    };
    await show(props);
    const backdrop = () =>
      dom.host!.querySelector<HTMLElement>(".modal-backdrop")!;
    setInputValue(field(COST), "95.00");
    await click(backdrop());
    expect(close).not.toHaveBeenCalled();
    setInputValue(field(COST), "123.45");
    await click(backdrop());
    expect(close).toHaveBeenCalledTimes(1);
    await show(props, false);
    expect(button("保存").disabled).toBe(true);
  });
});

describe("changes made by someone else", () => {
  const users = [
    { id: 7, name: "Alice" },
    { id: 8, name: "Bob" },
  ];
  const at = (version: number, cost_fen: number): Vendor =>
    vendor([period({ version, cost_fen, members: [cycle({ version })] })], {
      version,
    });
  const edit = (vendors: Vendor[]) => ({
    vendors,
    catalog: catalog(users),
    initialVendorId: 5,
    initialAction: "edit" as const,
  });

  it("follows the group while untouched and keeps the opened versions once edited", async () => {
    await show(edit([at(3, 8_000)]));
    await show(edit([at(4, 12_000)]));
    expect(field(COST).value).toBe("120.00");

    setSelectValue(field("统一垫付人"), "8");
    await show(edit([at(5, 15_000)]));
    expect(field(COST).value).toBe("120.00");
    bridge.mockRejectedValueOnce(conflict("账号组周期已变化，请刷新"));
    await click(button("保存"));
    expect(sent()[0][2]).toMatchObject({
      version: 4,
      cost: "120.00",
      creditor_id: 8,
      members: [{ cycle_id: 11, version: 4 }],
    });
    expect(text()).toContain("账号组周期已变化，请刷新");
    expect(field("统一垫付人").value).toBe("8");
    expect(refresh).toHaveBeenCalledTimes(1);
    expect(close).not.toHaveBeenCalled();

    await click(button("加载最新配置"));
    expect(field(COST).value).toBe("150.00");
    expect(field("统一垫付人").value).toBe("7");
    expect(text()).not.toContain("账号组周期已变化，请刷新");
    expect(text()).not.toContain("加载最新配置");

    setSelectValue(field("统一垫付人"), "8");
    await click(button("保存"));
    expect(sent()[1][2]).toMatchObject({
      version: 5,
      cost: "150.00",
      creditor_id: 8,
      members: [{ cycle_id: 11, version: 5 }],
    });
    expect(close).toHaveBeenCalledTimes(1);
  });

  it("keeps the edits when loading the newest data fails", async () => {
    await show(edit([at(4, 8_000)]));
    setInputValue(field(COST), "99.00");
    bridge.mockRejectedValueOnce(conflict("账号组周期已变化，请刷新"));
    refresh.mockRejectedValue(new Error("网络暂时不可用"));
    await click(button("保存"));
    expect(text()).toContain("账号组周期已变化，请刷新");
    await click(button("加载最新配置"));
    expect(text()).toContain("网络暂时不可用");
    expect(field(COST).value).toBe("99.00");

    refresh.mockResolvedValue(undefined);
    await click(button("加载最新配置"));
    await show(edit([at(5, 15_000)]));
    expect(field(COST).value).toBe("150.00");
    expect(text()).not.toContain("网络暂时不可用");
  });

  it("sends the opened versions of an edited 添加账号 and 整组续费", async () => {
    const add = (v: Vendor) => ({
      vendors: [v],
      accounts: [account(102, "New member")],
      initialVendorId: 5,
      initialAction: "add" as const,
    });
    await show(add(at(4, 8_000)));
    await click(field("New member"));
    await show(add(at(5, 8_000)));
    await click(button("保存"));
    expect(sent()[0][2]).toEqual({
      version: 4,
      period_version: 4,
      account_ids: [102],
    });

    const renew = (version: number, cost_fen: number) => ({
      vendors: [vendor([settledPeriod({ version, cost_fen })], { version })],
      initialVendorId: 5,
      initialAction: "renew" as const,
    });
    await show(renew(4, 10_000));
    setInputValue(field(NEXT_COST), "12.00");
    await show(renew(5, 18_000));
    await click(button("确认整组续费"));
    expect(sent()[1][2]).toEqual({
      version: 4,
      period_version: 4,
      cost: "12.00",
      creditor_id: 7,
    });
  });

  it("returns to the list when the form no longer applies", async () => {
    const settled = settledPeriod({ version: 2, cost_fen: 10_000 });
    const renew = (periods: Vendor["periods"], version: number) => ({
      vendors: [vendor(periods, { version })],
      initialVendorId: 5,
      initialAction: "renew" as const,
    });
    await show(renew([settled], 2));
    // Renewed elsewhere: the untouched form must not turn to the new open period.
    await show(
      renew([period({ id: 22, version: 1, cost_fen: 14_000 }), settled], 3),
    );
    expect(field(NEXT_COST).value).toBe("100.00");
    bridge.mockRejectedValueOnce(conflict("账号组已变化，请刷新"));
    await click(button("确认整组续费"));
    expect(sent()[0][2]).toMatchObject({ version: 2, period_version: 2 });
    await click(button("加载最新配置"));
    expect(dom.host!.querySelector("form")).toBeNull();
    expect(text()).toContain("账号组已有开放账期，请刷新重试");

    await show(edit([at(4, 8_000)]));
    setInputValue(field(COST), "160.00");
    await show(edit([vendor([settledPeriod({ version: 5 })])]));
    bridge.mockRejectedValueOnce(conflict("账号组周期已变化，请刷新"));
    await click(button("保存"));
    await click(button("加载最新配置"));
    expect(dom.host!.querySelector("form")).toBeNull();
    expect(text()).toContain("当前没有开放账期，请使用整组续费入口");
  });

  it("never sends a renewal without a settled period", async () => {
    await show({
      vendors: [vendor([])],
      initialVendorId: 5,
      initialAction: "renew",
    });
    await click(button("确认整组续费"));
    expect(bridge).not.toHaveBeenCalled();
    expect(text()).toContain("账号组状态已变化，请刷新重试");
  });
});

describe("account group history", () => {
  it("lists every period with what can be done to it", async () => {
    const settled = settledPeriod({ id: 20, name: "Shared provider" });
    const current = vendor([period({ bill_import_id: 3 }), settled]);
    await show({
      vendors: [
        current,
        vendor([period()], { id: 6, name: "Other group" }),
        vendor([], { id: 7, name: "Archived", archived_at: "2026-10-02" }),
      ],
      initialVendorId: 5,
    });
    expect(text()).not.toContain("Other group");
    expect(text()).toContain("2026/09/01 08:00:00 — 2026/10/01 08:00:00");
    expect(text()).toContain("已设账单依据");
    expect(labels()).toEqual(["添加账号", "整组配置", "整组结算", "整组作废"]);
    await click(button("整组结算"));
    expect(close).toHaveBeenCalledTimes(1);
    expect(shell.beginSettlement).toHaveBeenCalledWith([11]);

    await click(button("整组作废"));
    expect(close).toHaveBeenCalledTimes(2);
    expect(shell.voidVendorPeriod).toHaveBeenCalledWith(
      expect.objectContaining({
        id: 11,
        vendor_period_id: 20,
        vendor_period_version: 4,
        vendor_period_name:
          "Shared provider · 2026/09/01 08:00:00 — 2026/10/01 08:00:00 · ¥123.45",
      }),
    );
  });

  it("archives a settled group after confirming who is released", async () => {
    const current_members = [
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
    ];
    await show({
      vendors: [vendor([settledPeriod()], { current_members })],
      initialVendorId: 5,
    });
    expect(labels()).toEqual(["添加账号", "归档", "整组续费", "整组作废"]);
    await click(button("归档"));
    expect(close).toHaveBeenCalledTimes(1);
    expect(bridge).not.toHaveBeenCalled();
    const { text: question, action } = shell.confirm.mock
      .calls[0][0] as ConfirmState;
    expect(question).toBe(
      "归档「Shared provider」？Visible account 将恢复为待配置，1 期历史账目保留。",
    );
    await action();
    expect(sent()).toEqual([["POST", "/vendors/5/archive", { version: 2 }]]);
  });

  it("shows an archived group as gone and writes nothing offline", async () => {
    await show({
      vendors: [vendor([settledPeriod()], { archived_at: "2026-10-02" })],
      initialVendorId: 5,
      initialAction: "renew",
    });
    expect(text()).toContain("暂无可管理的账号组");
    expect(dom.host!.querySelector("form")).toBeNull();

    await show({ vendors: [vendor([settledPeriod()])] }, false);
    for (const label of labels()) expect(button(label!).disabled).toBe(true);
  });
});
