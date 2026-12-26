// @vitest-environment jsdom
import { describe, expect, it, vi } from "vitest";
import type { Settlement } from "../context";
import { click, renderRoot } from "../test-utils";
import type { Share, UpstreamSummary, Vendor } from "../types";
import { AccountCostSection } from "./AccountCostSection";
import {
  buttonIn,
  InSettlement,
  settlement,
  testAccount,
  testCycle,
} from "./testContext";

vi.mock("../../bridge", () => ({ api: vi.fn(), preview: true }));

const dom = renderRoot();
const mine: Share = {
  user_id: 1,
  user_name: "Alice",
  consumption: "12",
  amount_fen: 1_234,
  share: "0.2468",
  self_covered: false,
};
const upstream: UpstreamSummary = {
  kind: "new_api",
  label: "示例上游",
  status: "partial",
  basis: "auto",
  ratio: "0.8",
};

async function show(overrides: Partial<Settlement>) {
  const value = settlement(overrides);
  await dom.render(
    <InSettlement value={value}>
      <AccountCostSection />
    </InSettlement>,
  );
  return value;
}
const cards = () => [...dom.host!.querySelectorAll<HTMLElement>("li")];
const buttons = (card: HTMLElement) =>
  [...card.querySelectorAll("button")].map(
    (node) => node.getAttribute("aria-label") ?? node.textContent,
  );

describe("account costs", () => {
  it("lists cost, share, upstream basis and the actions each kind of account allows", async () => {
    const open = testCycle({ id: 11, start_confirmed: false });
    const settled = testCycle({
      id: 12,
      status: "settled",
      end: "2026-09-30T00:00:00Z",
    });
    const accounts = [
      testAccount({
        id: 1,
        name: "估算起点",
        kind: "paid",
        cycle: open,
        creditor_name: "Alice",
        mine: { ...mine, self_covered: true },
        upstream,
        start_mode: "date_estimate",
        start_lower: "2026-09-01T00:00:00Z",
        start_upper: "2026-09-02T00:00:00Z",
        start_warning: "起点仅为估算",
      }),
      testAccount({ id: 2, name: "免费号", kind: "free" }),
      testAccount({ id: 3, name: "新账号" }),
      testAccount({
        id: 4,
        name: "已结算",
        kind: "paid",
        cycle: settled,
        start_confirmed: true,
      }),
      testAccount({ id: 5, name: "未知类型", kind: "trial" }),
    ];
    const value = await show({ filteredAccounts: accounts, selected: [11] });
    const [paid, free, fresh, done, unknown] = cards();

    expect(paid.textContent).toContain("约 2026-09-01 08:00:00");
    expect(paid.textContent).toContain("起点未确认");
    expect(paid.textContent).toContain("¥50.00");
    expect(paid.textContent).toContain("24.68%");
    expect(paid.textContent).toContain("¥12.34");
    expect(paid.textContent).toContain("自行承担");
    expect(paid.textContent).toContain(
      "示例上游 · 部分按平均倍率估算 · 平均倍率 0.8×",
    );
    expect(buttons(paid)).toEqual([
      "估算起点 周期明细",
      "确认起点",
      "修改成本",
      "结算",
    ]);
    expect(free.textContent).toContain("免费资源");
    expect(buttons(free)).toEqual(["升级付费"]);
    expect(fresh.textContent).toContain("待配置");
    expect(buttons(fresh)).toEqual(["配置"]);
    expect(done.textContent).toContain("已结算");
    expect(buttons(done)).toEqual(["已结算 周期明细", "新周期"]);
    expect(unknown.textContent).toContain("trial");

    const boxes = dom.host!.querySelectorAll<HTMLInputElement>("input");
    expect(boxes).toHaveLength(1);
    expect(boxes[0].checked).toBe(true);
    await click(boxes[0]);
    expect(value.toggle).toHaveBeenCalledWith(11);

    await click(buttonIn(paid, "确认起点"));
    expect(value.confirmStart).toHaveBeenCalledWith(open);
    await click(buttonIn(paid, "修改成本"));
    expect(value.editCycle).toHaveBeenLastCalledWith(accounts[0], open);
    await click(buttonIn(paid, "结算"));
    expect(value.beginSettlement).toHaveBeenCalledWith([11]);
    await click(buttonIn(paid, "估算起点 周期明细"));
    expect(value.showCycle).toHaveBeenCalledWith(11);
    await click(buttonIn(free, "升级付费"));
    expect(value.upgradeAccount).toHaveBeenCalledWith(accounts[1]);
    // A settled cycle starts a new one instead of being edited.
    await click(buttonIn(done, "新周期"));
    expect(value.editCycle).toHaveBeenLastCalledWith(accounts[3], undefined);
  });

  it("never shows an undecided or unreadable share as an amount", async () => {
    const cycle = testCycle();
    const base = { kind: "paid", cycle, start_confirmed: true, mine };
    await show({
      overview: { sync_error: "同步失败" } as Settlement["overview"],
      filteredAccounts: [
        testAccount({ ...base, id: 1, name: "待定" }),
        testAccount({
          ...base,
          id: 2,
          name: "待拆分",
          allocation_pending: true,
          cost_warning: "成本已失效，请重新配置",
        }),
        testAccount({ ...base, id: 3, name: "缺记录", data_error: "缺少记录" }),
      ],
    });
    const [sync, pending, broken] = cards();
    // Without a finished sync the estimate of an open cycle is out of date.
    expect(sync.textContent).toContain("24.68%");
    expect(sync.textContent).not.toContain("¥12.34");
    expect(pending.textContent).toContain("待账单拆分");
    expect(pending.textContent).not.toContain("¥50.00");
    expect(pending.textContent).toContain("成本已失效，请重新配置");
    expect(broken.textContent).toContain("记录不完整");
    expect(broken.textContent).not.toContain("24.68%");

    await show({
      filteredAccounts: [
        testAccount({
          ...base,
          mine: { ...mine, amount_fen: null, share: null, pending: true },
        }),
      ],
    });
    expect(cards()[0].textContent).toContain("我的占比待定");
    expect(cards()[0].textContent).toContain("预计分摊待定");
  });

  it("keeps the details readable offline but blocks every write", async () => {
    await show({
      online: false,
      filteredAccounts: [
        testAccount({
          kind: "paid",
          cycle: testCycle({ start_confirmed: false }),
          deleted: true,
        }),
      ],
    });
    expect(cards()[0].textContent).toContain("主站已删除 · 待结清本期");
    for (const label of ["确认起点", "修改成本", "结算"])
      expect(buttonIn(dom.host!, label).disabled).toBe(true);
    expect(buttonIn(dom.host!, "Shared Alpha 周期明细").disabled).toBe(false);
  });

  it("names the empty list after what else there is", async () => {
    await show({});
    expect(dom.host!.textContent).toContain("暂无账号成本");
    await show({ vendors: [{ id: 1, archived_at: null } as Vendor] });
    expect(dom.host!.textContent).toContain("暂无独立账号");
  });
});
