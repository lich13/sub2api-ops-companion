// @vitest-environment jsdom
import { act, type ComponentProps } from "react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { api as request } from "../../bridge";
import { BridgeError } from "../../bridgeError";
import { SettlementContext, type Settlement } from "../context";
import {
  click,
  deferred,
  flush,
  renderRoot,
  setInputValue,
  setSelectValue,
} from "../test-utils";
import type { Catalog, Expense, ExpenseCalculation } from "../types";
import {
  equalPercents,
  expenseBody,
  expenseValues,
  percentTotal,
} from "./draft";
import { ExpenseFormSheet } from "./ExpenseFormSheet";
import { FixedExpensesSection } from "./FixedExpensesSection";

vi.mock("../../bridge", () => ({ api: vi.fn(), preview: true }));

const bridge = vi.mocked(request);
const dom = renderRoot();

const users = [
  { id: 1, name: "Alice" },
  { id: 2, name: "Bob" },
  { id: 3, name: "Carol" },
];
const catalog = (overrides: Partial<Catalog> = {}): Catalog => ({
  accounts: [],
  users,
  coverage_from: "2026-01-01T00:00:00Z",
  ...overrides,
});
function calculation(
  overrides: Partial<Expense> = {},
  rest: Partial<ExpenseCalculation> = {},
): ExpenseCalculation {
  return {
    source_type: "fixed_expense",
    expense: {
      id: 501,
      name: "线路月费",
      cost_fen: 9_900,
      incurred_on: "2026-12-20",
      creditor_id: 2,
      allocation_mode: "equal",
      members: [
        { user_id: 1, weight: 1 },
        { user_id: 2, weight: 1 },
      ],
      status: "open",
      version: 4,
      settlement_id: null,
      ...overrides,
    },
    allocations: [
      {
        user_id: 1,
        user_name: "Alice",
        consumption: "0",
        amount_fen: 4_950,
        share: "0.5",
        self_covered: false,
      },
      {
        user_id: 2,
        user_name: "Bob",
        consumption: "0",
        amount_fen: 4_950,
        share: "0.5",
        self_covered: true,
      },
    ],
    creditor_name: "Bob",
    can_settle: true,
    ...rest,
  };
}

function button(text: string) {
  const found = [...dom.host!.querySelectorAll("button")].find(
    (node) => node.textContent?.trim() === text,
  );
  if (!found) throw new Error(`no button ${text}`);
  return found;
}
function field<T extends HTMLInputElement | HTMLSelectElement>(text: string) {
  const label = [...dom.host!.querySelectorAll("label")].find(
    (node) => node.querySelector("span")?.textContent === text,
  );
  const control = label?.querySelector<T>("input, select");
  if (!control) throw new Error(`no field ${text}`);
  return control;
}
const buttons = () =>
  [...dom.host!.querySelectorAll("article button")].map(
    (node) => node.textContent,
  );

describe("fixed expense request", () => {
  it("splits evenly to exactly 100.00 and totals only valid percents", () => {
    expect(equalPercents([1, 2, 3])).toEqual({
      1: "33.34",
      2: "33.33",
      3: "33.33",
    });
    expect(percentTotal(equalPercents([1, 2, 3, 4, 5, 6, 7]))).toBe(10_000);
    expect(percentTotal({ 1: "50.5", 2: "abc" })).toBeNull();
    expect(equalPercents([])).toEqual({});
  });

  it("names the field to correct before anything is sent", () => {
    const values = { ...expenseValues(undefined, users), name: "费用" };
    expect(Object.keys(values.members)).toEqual(["1", "2", "3"]);
    for (const cost of ["", "0", "1.234", "-1"])
      expect(() => expenseBody({ ...values, cost })).toThrow(
        "金额最多保留两位小数，且必须大于零",
      );
    expect(() => expenseBody({ ...values, cost: "1.00", members: {} })).toThrow(
      "请选择参与人",
    );
    expect(() =>
      expenseBody({
        ...values,
        cost: "1.00",
        mode: "custom",
        members: { 1: "60.00", 2: "30.00" },
      }),
    ).toThrow("比例最多两位小数，合计须为 100.00%");
  });

  it("reads the percents of a custom split back from its weights", () => {
    const { expense } = calculation({
      allocation_mode: "custom",
      members: [
        { user_id: 1, weight: 6_250 },
        { user_id: 2, weight: 3_750 },
      ],
    });
    expect(expenseBody(expenseValues(expense, users))).toEqual({
      name: "线路月费",
      cost: "99.00",
      incurred_on: "2026-12-20",
      creditor_id: 2,
      allocation_mode: "custom",
      members: [
        { user_id: 1, percent: "62.50" },
        { user_id: 2, percent: "37.50" },
      ],
    });
  });
});

describe("fixed expense list", () => {
  const entries = {
    showExpense: vi.fn(),
    editExpense: vi.fn(),
    settleExpense: vi.fn(),
    voidExpense: vi.fn(),
  };
  async function show(
    items: ExpenseCalculation[],
    overrides: Partial<Settlement> = {},
  ) {
    await dom.render(
      <SettlementContext.Provider
        value={
          {
            me: { id: 1, name: "Alice", role: "admin" },
            online: true,
            expenses: items,
            filteredExpenses: items,
            expensesLoaded: true,
            ...entries,
            ...overrides,
          } as Settlement
        }
      >
        <FixedExpensesSection />
      </SettlementContext.Provider>,
    );
  }
  beforeEach(() => {
    for (const entry of Object.values(entries)) entry.mockClear();
  });

  it("offers editing and settling while open and voiding once settled", async () => {
    const open = calculation();
    await show([open]);
    const text = dom.host!.textContent!;
    for (const part of [
      "线路月费",
      "进行中",
      "¥99.00",
      "2026-12-20",
      "Bob",
      "2 人参与",
      "等额",
      "50.00% · ¥49.50",
    ])
      expect(text).toContain(part);
    expect(buttons()).toEqual(["明细", "修改", "结算"]);
    await click(button("明细"));
    await click(button("修改"));
    await click(button("结算"));
    expect(entries.showExpense).toHaveBeenCalledWith(open);
    expect(entries.editExpense).toHaveBeenCalledWith(open);
    expect(entries.settleExpense).toHaveBeenCalledWith(501);

    const settled = calculation({ status: "settled", settlement_id: 9 });
    await show([settled]);
    expect(buttons()).toEqual(["明细", "作废重算"]);
    await click(button("作废重算"));
    expect(entries.voidExpense).toHaveBeenCalledWith(settled);
  });

  it("shows an unknown status as it is and follows the server on settling", async () => {
    await show([calculation({ status: "frozen" })]);
    expect(dom.host!.textContent).toContain("frozen");
    expect(buttons()).toEqual(["明细"]);
    await show([calculation({}, { can_settle: false })]);
    expect(button("结算").disabled).toBe(true);
    expect(button("修改").disabled).toBe(false);
  });

  it("keeps only the detail offline and tells an empty search from an empty list", async () => {
    await show([calculation()], { online: false });
    expect(button("明细").disabled).toBe(false);
    expect(button("修改").disabled).toBe(true);
    expect(button("结算").disabled).toBe(true);
    await show([], { expenses: [calculation()] });
    expect(dom.host!.textContent).toContain("没有匹配的固定费用");
    await show([]);
    expect(dom.host!.textContent).toContain("暂无固定费用");
  });
});

describe("fixed expense form", () => {
  const close = vi.fn();
  const done = vi.fn();
  const refresh = vi.fn(async () => {});
  async function show(
    props: Partial<ComponentProps<typeof ExpenseFormSheet>> = {},
    online = true,
  ) {
    await dom.render(
      <SettlementContext.Provider value={{ online, refresh } as never}>
        <ExpenseFormSheet
          catalog={catalog()}
          close={close}
          done={done}
          {...props}
        />
      </SettlementContext.Provider>,
    );
  }
  beforeEach(() => {
    bridge.mockReset();
    bridge.mockResolvedValue({ id: 501, version: 1 });
    close.mockClear();
    done.mockClear();
    refresh.mockClear();
  });

  it("creates an expense shared evenly by everyone", async () => {
    await show();
    expect(field<HTMLInputElement>("Carol").checked).toBe(true);
    setInputValue(field("名称"), " 域名续费 ");
    setInputValue(field("金额（元）"), "120");
    setInputValue(field("日期"), "2026-12-01");
    setSelectValue(field("垫付人"), "3");
    await click(field("Bob"));
    await click(button("保存"));
    expect(bridge).toHaveBeenCalledWith(
      "POST",
      "/settlement/expenses",
      {
        name: "域名续费",
        cost: "120",
        incurred_on: "2026-12-01",
        creditor_id: 3,
        allocation_mode: "equal",
        members: [{ user_id: 1 }, { user_id: 3 }],
      },
      expect.any(String),
    );
    expect(done).toHaveBeenCalledTimes(1);
  });

  it("splits by percent, flags an invalid one and refuses a wrong total", async () => {
    await show();
    setInputValue(field("名称"), "域名续费");
    setInputValue(field("金额（元）"), "1.00");
    await click(button("自定义比例"));
    expect(dom.host!.textContent).toContain("合计 100.00%");
    const percent = (name: string) =>
      dom.host!.querySelector<HTMLInputElement>(
        `input[aria-label="${name}比例"]`,
      )!;
    setInputValue(percent("Alice"), "abc");
    expect(dom.host!.textContent).toContain("请输入有效比例（最多两位小数）");
    expect(dom.host!.textContent).not.toContain("NaN");
    setInputValue(percent("Alice"), "50");
    await click(button("保存"));
    expect(bridge).not.toHaveBeenCalled();
    expect(dom.host!.textContent).toContain("合计须为 100.00%");

    await click(field("Carol"));
    setInputValue(percent("Bob"), "50");
    await click(button("保存"));
    expect(bridge.mock.calls[0][2]).toMatchObject({
      allocation_mode: "custom",
      members: [
        { user_id: 1, percent: "50.00" },
        { user_id: 2, percent: "50.00" },
      ],
    });
  });

  it("selects everyone and nobody, splitting evenly again in the percent mode", async () => {
    await show();
    await click(button("清空"));
    expect(dom.host!.textContent).toContain("已选 0");
    await click(button("保存"));
    expect(bridge).not.toHaveBeenCalled();
    await click(button("自定义比例"));
    await click(button("全选"));
    expect(dom.host!.textContent).toContain("合计 100.00%");
    expect(button("全选").disabled).toBe(true);
  });

  it("stays untouched while the catalog polls and asks before dropping edits", async () => {
    await show();
    await show({
      catalog: catalog({ users: [...users, { id: 4, name: "Dave" }] }),
    });
    const backdrop = () =>
      dom.host!.querySelector<HTMLElement>(".modal-backdrop")!;
    await click(backdrop());
    expect(close).toHaveBeenCalledTimes(1);
    setInputValue(field("名称"), "草稿");
    await click(backdrop());
    expect(close).toHaveBeenCalledTimes(1);
    await click(
      dom.host!.querySelector<HTMLElement>('[aria-label="关闭新增固定费用"]')!,
    );
    expect(dom.host!.textContent).toContain("放弃未保存的更改？");
  });

  it("keeps former users selectable and sends the version it was opened on", async () => {
    const expense = calculation(
      {
        creditor_id: 9,
        members: [
          { user_id: 1, weight: 1 },
          { user_id: 9, weight: 1 },
        ],
      },
      { creditor_name: "Former payer" },
    );
    expense.allocations[1] = {
      ...expense.allocations[1],
      user_id: 9,
      user_name: "Former payer",
    };
    await show({ expense });
    const payer = field<HTMLSelectElement>("垫付人");
    expect(payer.value).toBe("9");
    expect(payer.selectedOptions[0].textContent).toBe(
      "Former payer（历史用户）",
    );
    await click(button("保存"));
    expect(bridge).toHaveBeenCalledWith(
      "PATCH",
      "/settlement/expenses/501",
      {
        name: "线路月费",
        cost: "99.00",
        incurred_on: "2026-12-20",
        creditor_id: 9,
        allocation_mode: "equal",
        members: [{ user_id: 1 }, { user_id: 9 }],
        version: 4,
      },
      expect.any(String),
    );
  });

  it("sends once, stays open on a refusal and rereads the list on a conflict", async () => {
    const reply = deferred<never>();
    bridge.mockReturnValueOnce(reply.promise);
    await show({ expense: calculation() });
    setInputValue(field("金额（元）"), "88.00");
    await act(async () => {
      button("保存").click();
      button("保存").click();
    });
    expect(bridge).toHaveBeenCalledTimes(1);
    expect(button("保存中…").disabled).toBe(true);
    await act(async () =>
      reply.reject(
        new BridgeError({
          code: "conflict",
          status: 409,
          message: "费用已出单或已修改，请刷新",
        }),
      ),
    );
    await flush();
    expect(dom.host!.textContent).toContain("费用已出单或已修改，请刷新");
    expect(field<HTMLInputElement>("金额（元）").value).toBe("88.00");
    expect(refresh).toHaveBeenCalledTimes(1);
    expect(done).not.toHaveBeenCalled();

    await show({ expense: calculation() }, false);
    expect(button("保存").disabled).toBe(true);
  });
});
