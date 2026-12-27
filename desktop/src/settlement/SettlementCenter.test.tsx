// @vitest-environment jsdom
import { act } from "react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { api as request } from "../bridge";
import { BridgeError } from "../bridgeError";
import { useSettlement, type Settlement } from "./context";
import SettlementCenter from "./SettlementCenter";
import { resetSettlementPreview, settlementPreview } from "./settlementPreview";
import { advance, click, flush, renderRoot } from "./test-utils";

vi.mock("../bridge", () => ({ api: vi.fn(), preview: true }));

// The shell is tested apart from its blocks: every block is a stub that names itself.
const shell = vi.hoisted(() => ({ value: undefined as unknown }));
function Block({ name }: { name: string }) {
  shell.value = useSettlement();
  return <p data-block={name} />;
}
const sheets = vi.hoisted(() => new Map<string, Record<string, unknown>>());
function Panel({
  name,
  props,
}: {
  name: string;
  props: Record<string, unknown>;
}) {
  sheets.set(name, props);
  return <p data-sheet={name} />;
}
vi.mock("./accounts/AccountCostSection", () => ({
  AccountCostSection: () => <Block name="accounts" />,
}));
vi.mock("./groups/VendorGroupsSection", () => ({
  VendorGroupsSection: () => <Block name="groups" />,
}));
vi.mock("./expenses/FixedExpensesSection", () => ({
  FixedExpensesSection: () => <Block name="expenses" />,
}));
vi.mock("./manage/CycleHistorySection", () => ({
  CycleHistorySection: () => <Block name="cycles" />,
}));
vi.mock("./manage/OrdersSection", () => ({
  OrdersSection: () => <Block name="orders" />,
}));
vi.mock("./manage/AuditSection", () => ({
  AuditSection: () => <Block name="audit" />,
}));
vi.mock("./manage/DeletionsSection", () => ({
  DeletionsSection: () => <Block name="deletions" />,
}));
vi.mock("./manage/OperationStatusSection", () => ({
  OperationStatusSection: () => <Block name="status" />,
}));
vi.mock("./accounts/CycleFormSheet", () => ({
  CycleFormSheet: (p: object) => <Panel name="cycle" props={{ ...p }} />,
}));
vi.mock("./accounts/StartConfirmSheet", () => ({
  StartConfirmSheet: (p: object) => <Panel name="start" props={{ ...p }} />,
}));
vi.mock("./expenses/ExpenseFormSheet", () => ({
  ExpenseFormSheet: (p: object) => <Panel name="expense" props={{ ...p }} />,
}));
vi.mock("./groups/VendorManagerSheet", () => ({
  VendorManagerSheet: (p: object) => <Panel name="vendor" props={{ ...p }} />,
}));
vi.mock("./settle/SettleSheet", () => ({
  SettleSheet: (p: object) => <Panel name="settle" props={{ ...p }} />,
}));
vi.mock("./manage/DetailSheet", () => ({
  DetailSheet: (p: object) => <Panel name="detail" props={{ ...p }} />,
}));

const bridge = vi.mocked(request);
const dom = renderRoot();
const back = vi.fn();
const notify = vi.fn();
const settlement = () => shell.value as Settlement;

async function show({ online = true, active = true } = {}) {
  await dom.render(
    <SettlementCenter
      online={online}
      active={active}
      back={back}
      notify={notify}
    />,
  );
  await flush();
}
const blocks = () =>
  [...dom.host!.querySelectorAll<HTMLElement>("[data-block]")].map(
    (node) => node.dataset.block,
  );
const openSheets = () =>
  [...dom.host!.querySelectorAll<HTMLElement>("[data-sheet]")].map(
    (node) => node.dataset.sheet,
  );
function button(label: string) {
  const found = [...dom.host!.querySelectorAll("button")].find(
    (node) => (node.getAttribute("aria-label") ?? node.textContent) === label,
  );
  if (!found) throw new Error(`no button ${label}`);
  return found;
}
/** Settlement requests since the last call, without the live account list. */
function requests() {
  const calls = bridge.mock.calls
    .map(([method, path]) => `${method} ${path.replace("/settlement", "")}`)
    .filter((line) => line !== "GET /accounts/state");
  bridge.mockClear();
  return calls;
}
async function run(action: () => void) {
  await act(async () => action());
  await flush();
}

beforeEach(() => {
  resetSettlementPreview();
  shell.value = undefined;
  sheets.clear();
  back.mockClear();
  notify.mockClear();
  bridge.mockReset();
  bridge.mockImplementation(async (method, path, body) =>
    settlementPreview(method, path, (body ?? {}) as Record<string, unknown>),
  );
});

describe("settlement page shell", () => {
  it("opens on the account view with one request and loads the other views as they are opened", async () => {
    await show();
    expect(requests()).toEqual(["GET /bootstrap"]);
    expect(blocks()).toEqual(["groups", "accounts"]);

    await click(button("固定费用"));
    expect(blocks()).toEqual(["expenses"]);
    expect(requests()).toContain("GET /expenses");

    await click(button("管理"));
    expect(blocks()).toEqual(["cycles"]);
    expect(requests()).toEqual([
      "GET /overview",
      "GET /vendors",
      "GET /history",
    ]);
    expect(
      [...dom.host!.querySelectorAll('[aria-label="管理视图"] button')].map(
        (node) => node.textContent,
      ),
    ).toEqual(["周期", "全部订单", "操作记录", "账号删除", "运行状态"]);

    await click(button("全部订单"));
    expect(blocks()).toEqual(["orders"]);
    expect(requests()).toEqual([
      "GET /orders?scope=all",
      "GET /netting/balances?scope=all",
      "GET /netting/payments?scope=all",
    ]);
    await click(button("账号删除"));
    expect(blocks()).toEqual(["deletions"]);
    expect(requests()).toEqual(["GET /account-deletions"]);
    for (const [label, block] of [
      ["操作记录", "audit"],
      ["运行状态", "status"],
    ]) {
      await click(button(label));
      expect(blocks()).toEqual([block]);
      expect(requests()).toEqual([]);
    }
    const before = settlement().reloadCount;
    await click(button("刷新结算数据"));
    expect(settlement().reloadCount).toBe(before + 1);

    await click(button("返回账号"));
    expect(back).toHaveBeenCalledTimes(1);
  });

  it("stops polling while the page is hidden or offline and reloads when it returns", async () => {
    vi.useFakeTimers();
    await show();
    requests();
    await advance(10_000);
    expect(requests()).toEqual(["GET /overview", "GET /vendors?view=summary"]);

    await show({ active: false });
    expect(settlement().enabled).toBe(false);
    await advance(30_000);
    expect(bridge).not.toHaveBeenCalled();
    await show();
    expect(requests()).toEqual(["GET /overview", "GET /vendors?view=summary"]);

    await show({ online: false });
    await advance(30_000);
    expect(bridge).not.toHaveBeenCalled();
    expect(dom.host!.textContent).toContain("当前离线");
    expect(button("新建账号组").disabled).toBe(true);
    expect(blocks()).toEqual(["groups", "accounts"]);
  });

  it("polls without the history and the full groups once they are read, and reads them after a write", async () => {
    vi.useFakeTimers();
    await show();
    bridge.mockRejectedValueOnce(new Error("fixture failure"));
    await click(button("管理"));
    requests();
    // The view was entered but not read, so the first poll reads all of it.
    await advance(10_000);
    expect(requests()).toEqual([
      "GET /overview",
      "GET /vendors",
      "GET /history",
    ]);
    await advance(20_000);
    expect(requests()).toEqual(["GET /overview", "GET /overview"]);

    await run(() => void settlement().run(async () => {}));
    expect(requests()).toEqual([
      "GET /overview",
      "GET /vendors",
      "GET /history",
    ]);
    await click(button("刷新结算数据"));
    expect(requests()).toContain("GET /history");
  });

  it("reads the data of a sheet on return when going to the background cut it off", async () => {
    await show();
    const answer = bridge.getMockImplementation()!;
    let away = true;
    bridge.mockImplementation(async (method, path, body) => {
      if (away && /\/(catalog|vendors)$/.test(path))
        throw new BridgeError({ code: "background", message: "已转入后台" });
      return answer(method, path, body);
    });
    await run(() => settlement().manageVendor(1));
    expect(openSheets()).toEqual([]);
    expect(dom.host!.textContent).toContain("正在读取基础数据");
    expect(dom.host!.querySelector('[role="alert"]')).toBeNull();
    expect(notify).not.toHaveBeenCalled();

    await show({ active: false });
    away = false;
    requests();
    await show();
    expect(requests()).toEqual(
      expect.arrayContaining(["GET /catalog", "GET /vendors"]),
    );
    expect(openSheets()).toEqual(["vendor"]);
  });

  it("retries the first load in place and keeps the last data when a reload fails", async () => {
    const answer = bridge.getMockImplementation()!;
    const unavailable = new BridgeError({
      code: "network_unavailable",
      message: "网络不可用",
    });
    bridge.mockRejectedValue(unavailable);
    await show();
    expect(dom.host!.textContent).toContain("网络不可用");
    expect(blocks()).toEqual([]);

    bridge.mockImplementation(answer);
    await click(button("重试"));
    expect(blocks()).toEqual(["groups", "accounts"]);
    expect(dom.host!.textContent).not.toContain("网络不可用");

    bridge.mockRejectedValue(unavailable);
    await click(button("刷新结算数据"));
    expect(dom.host!.textContent).toContain("网络不可用");
    expect(blocks()).toEqual(["groups", "accounts"]);
  });
});

describe("shared entry points", () => {
  it("opens each sheet with the data it needs", async () => {
    await show();
    const account = settlement().overview.accounts.find((a) => a.id === 102)!;

    await run(() => settlement().editCycle(account, account.cycle!));
    expect(openSheets()).toEqual(["cycle"]);
    expect(sheets.get("cycle")).toMatchObject({
      account: { id: 102 },
      cycle: { id: 202 },
      upgrade: false,
      catalog: { users: expect.any(Array) },
    });
    await run(sheets.get("cycle")!.close as () => void);
    expect(openSheets()).toEqual([]);

    // One member of an account group brings the whole group.
    await run(() => settlement().beginSettlement([203]));
    expect(sheets.get("settle")).toMatchObject({
      ids: [203, 204],
      expenseIds: [],
    });
    await run(() =>
      (sheets.get("settle")!.done as (message?: string) => void)("已出单"),
    );
    expect(openSheets()).toEqual([]);
    expect(notify).toHaveBeenLastCalledWith("已出单");

    await run(() => settlement().confirmStart(account.cycle!));
    expect(sheets.get("start")).toMatchObject({ cycle: { id: 202 } });
    await run(sheets.get("start")!.close as () => void);

    await run(() => settlement().manageVendor(301, "edit"));
    expect(sheets.get("vendor")).toMatchObject({
      initialVendorId: 301,
      initialAction: "edit",
      // Every period, not only the open one of the account view.
      vendors: [{ id: 301, periods: [{ id: 311 }, { id: 310 }] }, { id: 302 }],
    });
    await run(sheets.get("vendor")!.close as () => void);

    await run(() => void settlement().showCycle(201));
    expect(sheets.get("detail")).toMatchObject({
      detail: { snapshot: { cycle: { id: 201 } } },
    });
  });

  it("says where it can be seen that details could not be read, until another view is opened", async () => {
    await show();
    await click(button("管理"));
    const answer = bridge.getMockImplementation()!;
    bridge.mockImplementation(async (method, path, body) => {
      if (path.startsWith("/settlement/cycles/"))
        throw new BridgeError({
          code: "http_error",
          status: 404,
          message: "周期不存在",
        });
      return answer(method, path, body);
    });
    await run(() => void settlement().showCycle(201));
    expect(openSheets()).toEqual([]);
    expect(notify).toHaveBeenLastCalledWith("周期不存在");
    expect(dom.host!.querySelector('[role="alert"]')?.textContent).toContain(
      "周期不存在",
    );
    await click(button("全部订单"));
    expect(dom.host!.querySelector('[role="alert"]')).toBeNull();
  });

  it("asks before a void, then writes and reloads; a refused void stays in the sheet", async () => {
    await show();
    await click(button("管理"));
    const cycle = (id: number) =>
      settlement().history.find((c) => c.id === id)!;

    await run(() => settlement().voidVendorPeriod(cycle(207)));
    expect(dom.host!.textContent).toContain("作废「Codex 团队」整组结算？");
    requests();
    await click(button("取消"));
    expect(requests()).toEqual([]);

    await run(() => settlement().voidCycle(cycle(206)));
    await click(button("确认"));
    const calls = requests();
    expect(calls[0]).toBe("POST /settlements/402/void");
    expect(calls).toContain("GET /history");
    expect(cycle(206).status).toBe("open");
    expect(notify).toHaveBeenLastCalledWith("已保存");
    expect(dom.host!.querySelector('[role="dialog"]')).toBeNull();

    await run(() =>
      settlement().confirm({
        text: "取消删除账号？",
        message: "已取消删除任务",
        action: async () => undefined,
      }),
    );
    await click(button("确认"));
    expect(notify).toHaveBeenLastCalledWith("已取消删除任务");

    bridge.mockRejectedValueOnce(
      new BridgeError({
        code: "http_error",
        status: 500,
        message: "结算服务暂不可用",
      }),
    );
    await run(() => settlement().voidCycle(cycle(205)));
    await click(button("确认"));
    expect(dom.host!.querySelector('[role="dialog"]')?.textContent).toContain(
      "结算服务暂不可用",
    );
  });
});
