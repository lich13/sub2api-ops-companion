// @vitest-environment jsdom
import { beforeEach, describe, expect, it, vi } from "vitest";
import { api as request } from "../../bridge";
import { BridgeError } from "../../bridgeError";
import SettlementCenter from "../SettlementCenter";
import {
  resetSettlementPreview,
  settlementPreview,
} from "../settlementPreview";
import { click, flush, renderRoot, setInputValue } from "../test-utils";
import { OrdersSection } from "./OrdersSection";
import { balance, order, renderBlock } from "./test-settlement";

vi.mock("../../bridge", () => ({ api: vi.fn(), preview: true }));
vi.mock("../accounts/AccountCostSection", () => ({
  AccountCostSection: () => null,
}));
vi.mock("../groups/VendorGroupsSection", () => ({
  VendorGroupsSection: () => null,
}));
const bridge = vi.mocked(request);
beforeEach(() => {
  bridge.mockReset();
});

describe("orders", () => {
  const block = renderBlock();
  const batch = [
    order({ id: 21, status: "submitted", batch_id: 90, version: 4 }),
    order({ id: 22, status: "submitted", batch_id: 90, amount_fen: 800 }),
  ];
  const state = {
    ordersLoaded: true,
    balances: [
      balance(),
      balance({
        user_b: 3,
        name_b: "陈默",
        payer_id: null,
        creditor_id: null,
        amount_fen: 0,
        digest: "even",
      }),
      balance({
        user_a: 2,
        user_b: 3,
        name_a: "林夏",
        name_b: "陈默",
        payer_id: 2,
        creditor_id: 3,
      }),
    ],
    payments: [{ ...balance(), id: 42, created_at: "2026-10-01T00:30:00Z" }],
    orders: [
      ...batch,
      order({ id: 23, status: "submitted", account_name: "单张旧单" }),
      order({ id: 24, netting_payment_id: 42 }),
      order({ id: 25, status: "pending" }),
      order({ id: 26, status: "void", account_name: "作废旧单" }),
    ],
  };
  const show = (overrides = {}) =>
    block.render(<OrdersSection />, { ...state, ...overrides });
  /** Runs the write behind the last confirmation. */
  const submit = (memo?: { note?: string; reference?: string }) =>
    block.confirm.mock.lastCall![0].action(memo);

  it("lists balances, payments and the orders from before netting, with every order below", async () => {
    await show();
    const rows = block.rows();
    expect(rows).toHaveLength(8);
    expect(rows[0]).toContain("周航 与 林夏");
    expect(rows[0]).toContain("2 张订单 · 已抵扣 ¥8.00");
    expect(rows[0]).toContain("周航 应付 林夏");
    expect(rows[1]).toContain("无需付款");
    expect(rows[3]).toContain("周航 → 林夏");
    expect(rows[3]).toContain("转账结清 · 2026/10/01 08:30:00");
    expect(rows[4]).toContain("订单 #21 · 合并单 #90");
    expect(rows[7]).toContain("已作废");
    expect(block.host.querySelector("summary")!.textContent).toBe(
      "原始订单 · 6 张",
    );
    await click(block.host.querySelectorAll<HTMLElement>("details button")[4]);
    expect(block.showOrder).toHaveBeenCalledWith(25);

    await show({ filter: "pending" });
    expect(block.rows()).toHaveLength(3);
    await show({ filter: "submitted" });
    expect(block.rows()).toHaveLength(3);
    await show({ filter: "paid" });
    expect(block.rows()).toHaveLength(1);
    await show({ query: "陈默" });
    expect(block.rows()).toHaveLength(2);
    await show({ query: "没有这个" });
    expect(block.host.textContent).toContain("暂无账单");
  });

  it("confirms a transfer or an even offset with both names, the orders and the amount", async () => {
    await show();
    // The administrator owes this one himself.
    await click(block.button("确认转账"));
    expect(block.confirm).toHaveBeenLastCalledWith(
      expect.objectContaining({
        text: "周航 向 林夏 转账 ¥4.00，结清双方 2 张订单",
        payment: true,
      }),
    );
    await submit({ note: "十月账单", reference: "BANK-2026-10" });
    expect(bridge.mock.calls[0].slice(0, 3)).toEqual([
      "POST",
      "/settlement/netting/payments",
      {
        user_a: 1,
        user_b: 2,
        digest: "digest-fixture",
        note: "十月账单",
        reference: "BANK-2026-10",
      },
    ]);

    await click(block.button("确认对冲"));
    expect(block.confirm.mock.lastCall![0].text).toBe(
      "确认 周航 与 陈默 的 2 张订单相互抵消，无需转账",
    );
    await click(block.button("标记已结清", "林夏 与"));
    expect(block.confirm.mock.lastCall![0].text).toContain("林夏 向 陈默");
  });

  it("settles a merged batch as a whole, whichever filter is on, and a single order alone", async () => {
    await show({ query: "21" });
    await click(block.button("标记已结清"));
    expect(block.confirm.mock.lastCall![0].text).toBe(
      "标记 周航 → 林夏 的 2 张历史待处理订单已结清 ¥20.00",
    );
    await submit();
    expect(bridge.mock.calls[0].slice(0, 3)).toEqual([
      "POST",
      "/settlement/orders/21/actions",
      { action: "mark_paid", version: 4 },
    ]);

    await show();
    await click(block.button("标记已结清", "单张旧单"));
    expect(block.confirm.mock.lastCall![0].text).toContain(
      "1 张历史待处理订单已结清 ¥12.00",
    );
  });

  it("blocks writes while another one runs and everything while offline", async () => {
    await show({ busy: true });
    expect(block.button("确认转账").disabled).toBe(true);
    expect(block.button("标记已结清", "单张旧单").disabled).toBe(true);
    expect(block.button("明细").disabled).toBe(false);
    await show({ online: false });
    expect(
      [...block.host.querySelectorAll("button")].every((b) => b.disabled),
    ).toBe(true);
  });
});

describe("in the settlement page", () => {
  const dom = renderRoot();
  const button = (label: string) => {
    const found = [...dom.host!.querySelectorAll("button")].find(
      (b) => b.textContent === label,
    );
    if (!found) throw new Error(`no button ${label}`);
    return found;
  };
  const writes = () =>
    bridge.mock.calls.filter(([method]) => method === "POST");

  it("keeps the memo after a failure, and closes and reloads when the orders have changed", async () => {
    resetSettlementPreview();
    bridge.mockImplementation(async (method, path, body) =>
      settlementPreview(method, path, (body ?? {}) as Record<string, unknown>),
    );
    await dom.render(
      <SettlementCenter online active back={vi.fn()} notify={vi.fn()} />,
    );
    await flush();
    await click(button("管理"));
    await click(button("全部订单"));
    await click(button("标记已结清"));
    setInputValue(dom.host!.querySelector("textarea")!, "十月账单");

    const answer = bridge.getMockImplementation()!;
    const refuse = (status: number, message: string) =>
      bridge.mockImplementation(async (method, path, body) => {
        if (method === "GET") return answer(method, path, body);
        throw new BridgeError({ code: "http_error", status, message });
      });
    refuse(503, "结算服务暂不可用");
    await click(button("确认"));
    expect(dom.host!.querySelector('[role="alert"]')!.textContent).toContain(
      "结算服务暂不可用",
    );
    expect(dom.host!.querySelector("textarea")!.value).toBe("十月账单");
    expect(writes()[0][2]).toMatchObject({ note: "十月账单" });

    refuse(409, "订单已变化，请刷新后重试");
    bridge.mockClear();
    await click(button("确认"));
    expect(dom.host!.querySelector('[role="dialog"]')).toBeNull();
    expect(dom.host!.textContent).toContain("订单已变化，请刷新后重试");
    expect(bridge.mock.calls.map(([, path]) => path)).toContain(
      "/settlement/orders?scope=all",
    );
  });
});
