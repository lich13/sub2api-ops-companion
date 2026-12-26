// @vitest-environment jsdom
import { expect, it, vi } from "vitest";
import type { DetailState } from "../context";
import { accountView } from "../derive";
import type { Calculation, ExpenseCalculation, NetDetail } from "../types";
import { DetailSheet } from "./DetailSheet";
import { balance, cycle, order, renderBlock } from "./test-settlement";

// The allocation belongs to another block; here it only names what it was handed.
vi.mock("../settle/Allocation", () => ({
  Allocation: ({ value }: { value: Calculation | ExpenseCalculation }) => (
    <p data-allocation>
      {"cycle" in value ? value.cycle.name : value.expense.name}
    </p>
  ),
}));

const block = renderBlock();
const show = (detail: DetailState, state = {}) =>
  block.render(<DetailSheet detail={detail} close={vi.fn()} />, state);
const title = () => block.host.querySelector("h2")!.textContent;
const allocation = () =>
  block.host.querySelector("[data-allocation]")!.textContent;
const calculation = (
  settled: boolean,
  overrides: Partial<Calculation["cycle"]> = {},
): Calculation => ({
  cycle: cycle({ account_id: 10, name: "旧名称", ...overrides }),
  end: "2026-10-01T00:00:00Z",
  total_consumption: "1",
  allocations: [],
  record_count: 1,
  display: { cost_multiplier: null, settled },
});

it("shows a cycle under the current name of its account until it is settled", async () => {
  const state = {
    accountView: accountView({
      revision: "2",
      active_ids: [10],
      accounts: [{ id: 10, name: "新名称" }],
      checked_at: null,
      error: null,
    }),
  };
  await show({ snapshot: calculation(false) }, state);
  expect(title()).toBe("周期明细");
  expect(allocation()).toBe("新名称");
  await show(
    {
      snapshot: calculation(true, { status: "settled", start_locked: true }),
    },
    state,
  );
  expect(allocation()).toBe("旧名称");
  expect(block.host.textContent).toContain(
    "付费起点已锁定 · 2026-09-01 08:00:00",
  );
});

it("shows an order with its parties, amount, times and a warning about changed records", async () => {
  await show({
    snapshot: calculation(true),
    drift: true,
    order: order({
      submitted_at: "2026-10-02T00:00:00Z",
      paid_at: "2026-10-03T00:00:00Z",
    }),
  });
  expect(title()).toBe("订单明细");
  const text = block.host.textContent!;
  for (const part of [
    "周航 → 林夏",
    "¥12.00",
    "已结清",
    "付款时间 2026-10-02 08:00:00",
    "结清时间 2026-10-03 08:00:00",
  ])
    expect(text).toContain(part);
  expect(block.host.querySelector('[role="alert"]')!.textContent).toBe(
    "结算后消费记录发生变化，原订单金额已保留",
  );
});

it("shows a fixed expense", async () => {
  await show({
    snapshot: {
      source_type: "fixed_expense",
      expense: {
        id: 1,
        name: "线路月费",
        cost_fen: 9900,
        incurred_on: "2026-10-01",
        creditor_id: 1,
        allocation_mode: "equal",
        version: 1,
      },
      allocations: [],
    },
  });
  expect(title()).toBe("固定费用明细");
  expect(allocation()).toBe("线路月费");
});

it("shows both directions of a netting, the offset, the transfer and its memo", async () => {
  const netting: NetDetail = {
    ...balance(),
    id: 42,
    created_at: "2026-10-01T00:30:00Z",
    note: "十月账单",
    reference: "BANK-2026-10",
    orders: [
      order({ id: 11, batch_id: 90 }),
      order({ id: 12, payer_id: 2, creditor_id: 1, amount_fen: 800 }),
    ],
  };
  await show({ netting });
  expect(title()).toBe("对冲明细");
  const totals = [...block.host.querySelectorAll(".manage-totals > div")].map(
    (row) => row.textContent,
  );
  expect(totals).toEqual([
    "周航 应付 林夏¥12.00",
    "林夏 应付 周航¥8.00",
    "相互抵扣¥8.00",
    "周航 → 林夏¥4.00",
  ]);
  const text = block.host.textContent!;
  for (const part of [
    "周航 的原始订单",
    "订单 #11 · 合并单 #90",
    "林夏 的原始订单",
    "订单 #12",
    "结清时间 2026-10-01 08:30:00",
    "凭证编号：BANK-2026-10",
    "备注：十月账单",
  ])
    expect(text).toContain(part);

  await show({
    netting: {
      ...balance({ amount_fen: 0, payer_id: null, creditor_id: null }),
      orders: [order({})],
    },
  });
  expect(block.host.textContent).toContain("无需付款¥0.00");
  expect(block.host.textContent).toContain("无待抵扣订单");
});
