// @vitest-environment jsdom
import { expect, it } from "vitest";
import { click } from "../test-utils";
import { CycleHistorySection } from "./CycleHistorySection";
import { cycle, renderBlock } from "./test-settlement";

const block = renderBlock();
const group = {
  vendor_id: 5,
  vendor_period_id: 50,
  vendor_period_version: 2,
  vendor_period_name: "团队",
};
const settled = {
  status: "settled",
  end: "2026-10-01T00:00:00Z",
  settlement_id: 7,
};
const history = [
  cycle({ id: 1 }),
  cycle({ id: 2, name: "已结账号", ...settled, start_locked: true }),
  cycle({ id: 3, name: "团队 1 号", ...group }),
  cycle({ id: 4, name: "团队 2 号", ...group, allocation_pending: true }),
  cycle({ id: 5, name: "旧组成员", ...group, ...settled, vendor_id: 6 }),
  cycle({
    id: 6,
    name: "来历不明",
    status: "frozen",
    start_confirmed: false,
    drift: true,
  }),
];
const show = (state = {}) =>
  block.render(<CycleHistorySection />, {
    history,
    historyLoaded: true,
    archivedVendorIds: new Set([6]),
    ...state,
  });
const actions = (name: string) =>
  [...block.host.querySelectorAll(".manage-row")]
    .filter((row) => row.textContent!.includes(name))
    .map((row) => [...row.querySelectorAll("button")].map((b) => b.textContent))
    .at(0);

it("offers each cycle what its state and its account group allow", async () => {
  await show();
  expect(actions("独立账号")).toEqual(["明细", "修改", "结算"]);
  expect(actions("已结账号")).toEqual(["明细", "作废"]);
  expect(actions("团队 1 号")).toEqual(["明细", "整组管理", "整组结算"]);
  // Its group is archived: it can still be voided, but no longer managed.
  expect(actions("旧组成员")).toEqual(["明细", "整组作废"]);
  expect(actions("来历不明")).toEqual(["明细"]);

  const rows = block.rows();
  expect(rows[0]).toContain("¥1,450.00");
  expect(rows[0]).toContain("2026-09-01 08:00:00 — 进行中");
  expect(rows[1]).toContain("起点已锁定");
  expect(rows[3]).toContain("待账单拆分");
  expect(rows[5]).toContain("frozen");
  expect(rows[5]).toContain("消费记录有差异");

  await click(block.button("明细", "独立账号"));
  expect(block.showCycle).toHaveBeenCalledWith(1);
  await click(block.button("修改", "独立账号"));
  expect(block.editCycle).toHaveBeenCalledWith(undefined, history[0]);
  await click(block.button("整组管理", "团队 1 号"));
  expect(block.manageVendor).toHaveBeenCalledWith(5);
  await click(block.button("整组结算", "团队 1 号"));
  expect(block.beginSettlement).toHaveBeenCalledWith([3]);
  await click(block.button("作废", "已结账号"));
  expect(block.voidCycle).toHaveBeenCalledWith(history[1]);
  await click(block.button("整组作废", "旧组成员"));
  expect(block.voidVendorPeriod).toHaveBeenCalledWith(history[4]);
});

it("filters by status and by account, group, creditor or cycle number", async () => {
  await show({ filter: "settled" });
  expect(block.rows()).toHaveLength(2);
  await show({ query: " 团队 " });
  expect(block.rows()).toHaveLength(3);
  await show({ query: "没有这个" });
  expect(block.host.textContent).toContain("暂无周期");
});

it("ticks open cycles, a group as a whole, and settles only those still open", async () => {
  await show();
  const boxes = block.host.querySelectorAll<HTMLElement>("input");
  expect(boxes).toHaveLength(3);
  await click(boxes[0]);
  expect(block.toggle).toHaveBeenCalledWith(1);
  await click(boxes[1]);
  expect(block.toggleGroup).toHaveBeenCalledWith([3, 4]);
  expect(block.labels()).not.toContain("批量结算");

  // Cycle 2 was settled by someone else after it had been ticked.
  await show({ selected: [1, 2, 3, 4], query: "独立" });
  expect(block.host.textContent).toContain("已选 3 个周期");
  await click(block.button("批量结算"));
  expect(block.beginSettlement).toHaveBeenLastCalledWith([1, 3, 4]);
  await click(block.button("清空"));
  expect(block.clearSelection).toHaveBeenCalled();
});

it("keeps the list but blocks every action while offline", async () => {
  await show({ online: false, selected: [1] });
  expect(block.rows()).toHaveLength(6);
  const enabled = [...block.host.querySelectorAll("button")].filter(
    (b) => !b.disabled,
  );
  expect(enabled.map((b) => b.textContent)).toEqual(["清空"]);
});
