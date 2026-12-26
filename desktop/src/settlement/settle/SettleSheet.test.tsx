// @vitest-environment jsdom
import { act, type ComponentProps } from "react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import {
  buttonIn,
  fieldIn,
  InSettlement,
  settlement,
  testCatalog,
  testCycle,
} from "../accounts/testContext";
import { api as request } from "../../bridge";
import { BridgeError } from "../../bridgeError";
import { pickCsvFile } from "../files";
import {
  advance,
  click,
  deferred,
  flush,
  renderRoot,
  setInputValue,
  setSelectValue,
} from "../test-utils";
import type {
  Calculation,
  Cycle,
  Expense,
  Preview,
  UpstreamSummary,
  VendorPeriod,
} from "../types";
import type { SettlementPayload } from "./choices";
import { SettleSheet } from "./SettleSheet";

vi.mock("../../bridge", () => ({ api: vi.fn(), preview: true }));
vi.mock("../files", async (original) => ({
  ...(await original<typeof import("../files")>()),
  pickCsvFile: vi.fn(),
}));

const bridge = vi.mocked(request);
const dom = renderRoot();
const NOW = "2026-10-01T00:00:00.000Z";
const done = vi.fn();
const close = vi.fn();

const calculation = (
  cycle: Cycle,
  overrides: Partial<Calculation> = {},
): Calculation => ({
  cycle,
  end: NOW,
  total_consumption: "1.25",
  allocations: [],
  record_count: 3,
  can_settle: true,
  start_confirmed: true,
  ...overrides,
});
const previewOf = (
  id: string,
  cycles: Calculation[],
  expenses: Preview["expenses"] = [],
): Preview => ({
  id,
  expires_at: new Date(Date.now() + 120_000).toISOString(),
  cycles,
  expenses,
});
const member = (id: number, overrides: Partial<Cycle> = {}) =>
  testCycle({
    id,
    account_id: id + 1000,
    name: `成员 ${id}`,
    cost_fen: 6_000,
    vendor_id: 9,
    vendor_period_id: 55,
    version: 1,
    ...overrides,
  });
const periodOf = (
  members: Cycle[],
  overrides: Partial<VendorPeriod> = {},
): VendorPeriod => ({
  id: 55,
  vendor_id: 9,
  name: "示例组",
  cost_fen: 12_000,
  creditor_id: 1,
  start: "2026-09-01T00:00:00Z",
  end: null,
  status: "open",
  start_confirmed: true,
  version: 4,
  members,
  ...overrides,
});
const failure = (status: number | undefined, message: string) =>
  new BridgeError({
    code: status === 409 ? "conflict" : "http_error",
    message,
    ...(status === undefined ? {} : { status }),
  });

/** What the server answers, by the end of the path; a function gets the body. */
let routes: Record<string, unknown>;
type Props = Partial<ComponentProps<typeof SettleSheet>> & {
  online?: boolean;
  enabled?: boolean;
};
async function show({ online = true, enabled = online, ...props }: Props = {}) {
  await dom.render(
    <InSettlement value={settlement({ online, enabled })}>
      <SettleSheet
        ids={[10]}
        expenseIds={[]}
        expenseRevision=""
        cycles={[testCycle()]}
        vendorPeriods={[]}
        archivedVendorIds={noVendors}
        catalog={testCatalog}
        done={done}
        close={close}
        {...props}
      />
    </InSettlement>,
  );
  await advance(0);
}
const noVendors = new Set<number>();
const bodies = <T,>(path: string) =>
  bridge.mock.calls
    .filter((call) => call[1].endsWith(path))
    .map((call) => call[2] as T);
const settlements = () => bodies<SettlementPayload>("/settlements");
const text = () => dom.host!.textContent!;
const alerts = () =>
  [...dom.host!.querySelectorAll('[role="alert"]')].map(
    (node) => node.textContent,
  );
const button = (label: string) => buttonIn(dom.host!, label);
const has = (label: string) =>
  [...dom.host!.querySelectorAll("button")].some(
    (node) => node.textContent === label,
  );
const check = (label: string, index = 0) =>
  [...dom.host!.querySelectorAll("label")]
    .filter((node) => node.textContent === label)
    [index]?.querySelector("input") as HTMLInputElement;
const item = (name: string) =>
  dom.host!.querySelector<HTMLElement>(`section[aria-label="${name}"]`)!;
/** Both taps: 确认结算, then the review. */
async function confirmSettlement(label = "确认出单") {
  await click(button("确认结算"));
  await click(button(label));
}

beforeEach(() => {
  vi.useFakeTimers();
  vi.setSystemTime(new Date(NOW));
  let previews = 0;
  routes = {
    "/previews": () =>
      previewOf(`preview-${++previews}`, [calculation(testCycle())]),
  };
  bridge.mockReset();
  bridge.mockImplementation(async (_method, path, body) => {
    const route = Object.entries(routes).find(([end]) => path.endsWith(end));
    const reply = route?.[1];
    return typeof reply === "function" ? reply(body) : (reply ?? {});
  });
  vi.mocked(pickCsvFile).mockReset();
  vi.mocked(pickCsvFile).mockResolvedValue({
    name: "usage.csv",
    content: "timestamp,cost\n",
  });
  done.mockClear();
  close.mockClear();
});

describe("settling", () => {
  it("settles from local consumption after a second look, without touching the bill", async () => {
    await show();
    expect(bodies("/previews")).toEqual([
      { ids: [10], expense_ids: [], end: NOW },
    ]);
    await click(button("确认结算"));
    // Nothing is written before the review is confirmed.
    expect(settlements()).toEqual([]);
    const review = dom.host!.querySelector('[aria-label="确认出单"]')!;
    expect(review.textContent).toContain("截止时间2026-10-01 08:00:00");
    expect(review.textContent).toContain("Shared Alpha¥50.00");
    expect(review.textContent).not.toContain("删除");
    await click(button("返回"));
    expect(dom.host!.querySelector('[aria-label="确认出单"]')).toBeNull();

    await confirmSettlement();
    expect(settlements()).toEqual([{ preview_id: "preview-1", renewals: [] }]);
    expect(done).toHaveBeenCalledWith(undefined);
    expect(bridge.mock.calls.some(([method]) => method === "PATCH")).toBe(
      false,
    );
    expect(bodies("/bill-previews")).toEqual([]);
  });

  it("keeps an edited renewal when a newer preview arrives", async () => {
    let version = 2;
    routes["/previews"] = () =>
      previewOf(`v${version}`, [
        calculation(testCycle({ version, cost_fen: version * 3_550 })),
      ]);
    await show();
    await click(check("结算后续期"));
    expect(fieldIn(dom.host!, "新周期成本（元）").value).toBe("71.00");
    setInputValue(fieldIn(dom.host!, "新周期成本（元）"), "66.6");
    setSelectValue(fieldIn(dom.host!, "垫付人"), "2");

    version = 3;
    await show({ cycles: [testCycle({ version: 3 })] });
    expect(bodies("/previews")).toHaveLength(2);
    expect(fieldIn(dom.host!, "新周期成本（元）").value).toBe("66.6");
    await click(button("确认结算"));
    expect(text()).toContain("¥66.60 · Bob垫付");
    await click(button("确认出单"));
    expect(settlements()).toEqual([
      {
        preview_id: "v3",
        renewals: [{ cycle_id: 10, cost: "66.6", creditor_id: 2 }],
      },
    ]);
  });

  it("refuses a malformed renewal cost and an incomplete end time", async () => {
    await show();
    await click(check("结算后续期"));
    setInputValue(fieldIn(dom.host!, "新周期成本（元）"), "1.234");
    await click(button("确认结算"));
    expect(alerts()).toEqual(["续期成本最多保留两位小数"]);
    setInputValue(fieldIn(dom.host!, "结束时间"), "");
    await advance(300);
    expect(alerts()[0]).toContain("请填写有效的结束时间");
    expect(button("确认结算").disabled).toBe(true);
    expect(settlements()).toEqual([]);
  });

  it("deletes accounts only after naming them, and reports a deletion that failed", async () => {
    routes["/settlements"] = {
      deletions: [{ id: 12, account_id: 1, status: "failed" }],
    };
    await show();
    await click(check("结算后续期"));
    await click(check("出单后删除账号"));
    expect(check("结算后续期").checked).toBe(false);
    await click(check("结算后续期"));
    expect(check("出单后删除账号").checked).toBe(false);
    await click(check("出单后删除账号"));

    await click(button("确认结算"));
    expect(alerts()).toEqual([
      "出单后从 Sub2API 永久删除 1 个账号，无法恢复Shared Alpha",
    ]);
    await click(button("确认出单并删除账号"));
    expect(settlements()).toEqual([
      { preview_id: "preview-1", renewals: [], delete_cycle_ids: [10] },
    ]);
    expect(done).toHaveBeenCalledWith(
      "已出单，删除未完成。请在管理视图中查看。",
    );
  });

  it("drops the choices of an account deleted in Sub2API meanwhile", async () => {
    await show();
    await click(check("结算后续期"));
    await show({ cycles: [testCycle({ account_deleted: true })] });
    expect(text()).toContain("主站已删除");
    expect(text()).not.toContain("结算后续期");
    await confirmSettlement();
    expect(settlements()).toEqual([{ preview_id: "preview-1", renewals: [] }]);
  });

  it("totals a batch and keeps a former creditor on the renewal", async () => {
    const cycles = [
      testCycle({ creditor_id: 88, creditor_name: "Former Payer" }),
      testCycle({ id: 11, name: "Beta", cost_fen: 4_500 }),
    ];
    const expense: Expense = {
      id: 3,
      name: "服务器",
      cost_fen: 1_000,
      incurred_on: "2026-09-08",
      creditor_id: 1,
      allocation_mode: "equal",
      version: 1,
    };
    routes["/previews"] = previewOf(
      "batch",
      [
        calculation(cycles[0], {
          bill: {
            billable_cost_fen: 4_000,
            unmatched_count: 0,
            unmatched_amount: "0",
          },
        }),
        calculation(cycles[1]),
      ],
      [{ source_type: "fixed_expense", expense, allocations: [] }],
    );
    const batch = { ids: [10, 11], expenseIds: [3], cycles };
    await show(batch);
    expect(bodies("/previews")).toEqual([
      { ids: [10, 11], expense_ids: [3], end: NOW },
    ]);
    expect(text()).toContain("结算预览 · 3 项");
    expect(text()).toContain("本次合计 · 3 项¥95.00");
    await click(check("结算后续期"));
    expect(fieldIn<HTMLSelectElement>(dom.host!, "垫付人").value).toBe("88");
    await click(button("确认结算"));
    expect(text()).toContain("¥50.00 · Former Payer垫付");
    expect(text()).toContain("服务器¥10.00");
  });

  it("settles a fixed expense without an end time", async () => {
    routes["/previews"] = previewOf(
      "expense",
      [],
      [
        {
          source_type: "fixed_expense",
          expense: {
            id: 3,
            name: "服务器",
            cost_fen: 1_000,
            incurred_on: "2026-09-08",
            creditor_id: 1,
            allocation_mode: "equal",
            version: 1,
          },
          allocations: [],
        },
      ],
    );
    await show({ ids: [], cycles: [], expenseIds: [3] });
    expect(text()).not.toContain("结束时间");
    await confirmSettlement();
    expect(settlements()).toEqual([{ preview_id: "expense", renewals: [] }]);
  });
});

describe("settling a whole account group", () => {
  const members = [member(201), member(202)];
  const props = (period = periodOf(members)) => ({
    ids: [201, 202],
    cycles: members,
    vendorPeriods: [period],
  });
  const groupReply = (period = periodOf(members), cycles = members) =>
    previewOf(
      "group",
      cycles.map((c) => calculation(c, { vendor_period: period })),
    );

  it("renews the group once, without listing its members", async () => {
    routes["/previews"] = () => groupReply();
    await show(props());
    expect(text()).toContain("整组结算 · 2 个账号");
    expect(text()).not.toContain("结算后续期");
    // The bill is optional here, so its panel stays out of the way.
    expect(item("示例组").querySelector("details")!.open).toBe(false);
    await click(check("结算后整组续费"));
    setInputValue(fieldIn(dom.host!, "下期组成本（元）"), "99.99");
    await show(props(periodOf(members, { version: 5 })));
    expect(fieldIn(dom.host!, "下期组成本（元）").value).toBe("99.99");
    await click(button("确认结算"));
    expect(text()).toContain("示例组 · 成员 201¥60.00");
    expect(text()).toContain("示例组¥99.99 · Alice垫付");
    await click(button("确认出单"));
    expect(settlements()).toEqual([
      {
        preview_id: "group",
        renewals: [],
        vendor_renewals: [
          { period_id: 55, version: 5, cost: "99.99", creditor_id: 1 },
        ],
      },
    ]);
  });

  it("deletes one member and renews the rest", async () => {
    routes["/previews"] = groupReply();
    routes["/settlements"] = { deletions: [{ id: 1, status: "queued" }] };
    await show(props());
    await click(check("结算后整组续费"));
    await click(check("出单后删除整组账号"));
    expect(check("结算后整组续费").checked).toBe(false);
    expect(check("出单后删除账号", 1).checked).toBe(true);
    await click(check("出单后删除账号", 1));
    await click(check("结算后整组续费"));
    expect(check("出单后删除整组账号").checked).toBe(false);
    await confirmSettlement("确认出单并删除账号");
    expect(settlements()).toEqual([
      {
        preview_id: "group",
        renewals: [],
        vendor_renewals: [
          { period_id: 55, version: 4, cost: "120.00", creditor_id: 1 },
        ],
        delete_cycle_ids: [201],
      },
    ]);
    expect(done).toHaveBeenCalledWith("已出单，正在删除账号");
  });

  it("does not renew a group without accounts, nor a period that has a successor", async () => {
    const gone = members.map((c) => ({ ...c, account_deleted: true }));
    routes["/previews"] = groupReply(periodOf(gone), gone);
    await show({ ...props(periodOf(gone)), cycles: gone });
    expect(text()).toContain("组内账号主站均已删除");
    await click(check("结算后整组续费"));
    await click(button("确认结算"));
    expect(alerts()).toEqual(["没有可续费成员，请取消整组续费"]);

    await show({
      ...props(periodOf(gone)),
      cycles: gone,
      vendorPeriods: [
        periodOf([], { id: 56, status: "settled" }),
        periodOf(gone),
      ],
    });
    expect(text()).not.toContain("结算后整组续费");
    await confirmSettlement();
    expect(settlements()).toMatchObject([{ vendor_renewals: [] }]);
  });

  it("shows a warning about the group once and names what blocks the settlement", async () => {
    const period = periodOf(members);
    routes["/previews"] = previewOf(
      "group",
      members.map((c) =>
        calculation(c, {
          vendor_period: period,
          can_settle: false,
          allocation_pending: true,
          cost_warning: "组账单需要重新确认",
        }),
      ),
    );
    await show(props());
    expect(alerts()).toEqual(["组账单需要重新确认"]);
    expect(text()).toContain("请先确认起点、成本或账单：示例组");
    expect(text()).toContain("本次合计 · 2 项含待拆分项");
    expect(button("确认结算").disabled).toBe(true);
  });

  it("keeps the bill draft of one group while the start of another is confirmed", async () => {
    let startConfirmed = false;
    let version = 1;
    const [a, b] = [
      member(11),
      member(12, { vendor_id: 10, vendor_period_id: 56 }),
    ];
    const first = () =>
      periodOf([a], {
        name: "甲组",
        start_confirmed: startConfirmed,
        version,
      });
    const second = periodOf([b], { id: 56, vendor_id: 10, name: "乙组" });
    routes = {
      "/bill-previews": {
        id: "bill-b",
        cost_fen: 12_000,
        bill_total_fen: 12_000,
        unmatched_count: 0,
        unmatched_amount: "0",
        outside_count: 0,
        can_confirm: true,
        accounts: [],
        coverage_warnings: [],
        basis: "matched_upstream",
      },
      "/start-confirm": () => {
        startConfirmed = true;
        version = 2;
        return {};
      },
      "/previews": () =>
        previewOf(`p${version}`, [
          calculation(a, {
            vendor_period: first(),
            start_confirmed: startConfirmed,
            can_settle: startConfirmed,
          }),
          calculation(b, { vendor_period: second }),
        ]),
    };
    await show({
      ids: [11, 12],
      cycles: [a, b],
      vendorPeriods: [first(), second],
    });
    await click(buttonIn(item("乙组"), "选择文件"));
    await flush();
    expect(item("乙组").textContent).toContain("确认分摊依据");
    await click(buttonIn(item("甲组"), "确认起点"));
    await advance(0);
    expect(item("甲组").textContent).not.toContain("确认共同起点");
    expect(item("乙组").textContent).toContain("确认分摊依据");
    // An unconfirmed bill holds the settlement back until it is confirmed or given up.
    expect(text()).toContain("请先预览并确认已修改的计费依据");
    expect(button("确认结算").disabled).toBe(true);
    await click(buttonIn(item("乙组"), "放弃本次预览"));
    expect(button("确认结算").disabled).toBe(false);

    const rate = item("乙组").querySelector<HTMLInputElement>(
      'input[aria-label="成员 12 补计倍率"]',
    )!;
    setInputValue(rate, "0.25");
    expect(button("确认结算").disabled).toBe(true);
    setInputValue(rate, "");
    expect(button("确认结算").disabled).toBe(false);
  });
});

describe("a settlement that cannot go through at once", () => {
  it("repeats an unknown outcome unchanged, and starts over once anything is edited", async () => {
    routes["/settlements"] = () => {
      throw failure(503, "结算服务暂不可用");
    };
    await show();
    await confirmSettlement();
    expect(alerts()).toEqual(["结算服务暂不可用"]);
    await click(button("重试结算"));
    const calls = bridge.mock.calls.filter(([, path]) =>
      path.endsWith("/settlements"),
    );
    expect(calls).toHaveLength(2);
    // The same body under the same key, so the server never settles twice.
    expect(calls[1].slice(2)).toEqual(calls[0].slice(2));

    await click(check("出单后删除账号"));
    expect(has("重试结算")).toBe(false);
    expect(alerts()).toEqual([]);
    // No reply at all is just as uncertain; a refusal is not.
    routes["/settlements"] = () => {
      throw failure(undefined, "读取超时");
    };
    await confirmSettlement("确认出单并删除账号");
    expect(has("重试结算")).toBe(true);
    routes["/settlements"] = () => {
      throw failure(400, "删除范围无效");
    };
    await click(button("重试结算"));
    expect(alerts()).toEqual(["删除范围无效"]);
    expect(has("重试结算")).toBe(false);
  });

  it("recalculates after a conflict and asks again", async () => {
    let settled = 0;
    routes["/settlements"] = () => {
      if (settled++ === 0) throw failure(409, "上游实扣记录已更新，请重新预览");
      return {};
    };
    await show();
    await confirmSettlement();
    await advance(0);
    const [first, second] = bodies("/previews");
    expect(second).toEqual(first);
    expect(alerts()).toEqual([
      "上游实扣记录已更新，请重新预览（已自动重新核算，请核对后再次确认）",
    ]);
    expect(done).not.toHaveBeenCalled();
    await confirmSettlement();
    expect(settlements().map((body) => body.preview_id)).toEqual([
      "preview-1",
      "preview-2",
    ]);
    expect(done).toHaveBeenCalledTimes(1);
  });

  it("closes the review when the preview it shows is replaced", async () => {
    await show();
    await click(button("确认结算"));
    await show({ cycles: [testCycle({ version: 3 })] });
    expect(has("确认出单")).toBe(false);
    expect(alerts()).toEqual(["核算结果已更新，请核对后再次确认"]);
    expect(settlements()).toEqual([]);
    await confirmSettlement();
    expect(settlements()).toMatchObject([{ preview_id: "preview-2" }]);
  });

  it("locks the sheet while a settlement or a bill is being written", async () => {
    await show();
    const reply = deferred<unknown>();
    routes["/settlements"] = () => reply.promise;
    await click(button("确认结算"));
    await act(async () => {
      button("确认出单").click();
    });
    expect(button("结算中…").disabled).toBe(true);
    expect(button("关闭结算预览 · 1 项").disabled).toBe(true);
    expect(dom.host!.querySelector("fieldset")!.disabled).toBe(true);
    await act(async () => reply.reject(failure(400, "已取消")));
    await flush();

    const patch = deferred<unknown>();
    routes["/bill-previews"] = {
      id: "bill",
      cost_fen: 5_000,
      matched_count: 1,
      matched_amount: "50",
      unmatched_count: 0,
      unmatched_amount: "0",
      outside_count: 0,
      allocations: [],
      can_confirm: true,
    };
    routes["/bill-confirm"] = () => patch.promise;
    await click(button("选择文件"));
    await flush();
    await click(button("确认替换成本"));
    expect(button("关闭结算预览 · 1 项").disabled).toBe(true);
    expect(button("确认结算").disabled).toBe(true);
    await act(async () => patch.resolve({}));
    await advance(0);
    // The confirmed bill is recalculated before anything can be settled.
    expect(bodies("/previews").length).toBeGreaterThan(1);
    expect(button("确认结算").disabled).toBe(false);
  });

  it("waits while the page is in the background or offline", async () => {
    await show({ enabled: false });
    expect(bridge).not.toHaveBeenCalled();
    await show();
    expect(bodies("/previews")).toHaveLength(1);

    await show({ online: false });
    expect(text()).toContain("当前离线，连接恢复后继续核算");
    expect(text()).toContain("¥50.00");
    expect(button("确认结算").disabled).toBe(true);
    await show();
    // The preview is still valid, so nothing is recalculated.
    expect(bodies("/previews")).toHaveLength(1);
    expect(button("确认结算").disabled).toBe(false);
  });

  it("retries a failed preview in place", async () => {
    const answer = routes["/previews"];
    routes["/previews"] = () => {
      throw failure(400, "结束时间不能晚于当前时间");
    };
    await show();
    expect(alerts()[0]).toContain("结束时间不能晚于当前时间");
    expect(button("确认结算").disabled).toBe(true);
    routes["/previews"] = answer;
    await click(button("重试"));
    await advance(0);
    expect(alerts()).toEqual([]);
    expect(button("确认结算").disabled).toBe(false);
  });
});

describe("what a cycle needs before it can be settled", () => {
  it("ends at the confirmed bill, and asks for the start before the bill", async () => {
    let start_confirmed = false;
    const cycle = () =>
      testCycle({
        start_mode: "minute_estimate",
        start_confirmed,
        bill_end: "2026-09-20T00:00:05Z",
        version: start_confirmed ? 3 : 2,
      });
    routes = {
      "/start-confirm": () => {
        start_confirmed = true;
        return {};
      },
      "/previews": () =>
        previewOf("start", [
          calculation(cycle(), {
            start_mode: "minute_estimate",
            start_confirmed,
            can_settle: start_confirmed,
            start_warning: "起点仅为估算",
          }),
        ]),
    };
    await show({ cycles: [cycle()] });
    expect(bodies("/previews")).toMatchObject([
      { end: "2026-09-20T00:00:05.000Z" },
    ]);
    const start = dom.host!.querySelector(".start-confirm")!;
    const bill = dom.host!.querySelector("details")!;
    expect(
      start.compareDocumentPosition(bill) & Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();
    expect(bill.open).toBe(false);
    // The confirmation above already says what is missing.
    expect(alerts()).toEqual([]);
    expect(button("确认结算").disabled).toBe(true);

    setSelectValue(fieldIn(dom.host!, "分摊方式"), "matched_only");
    await click(button("确认起点"));
    await advance(0);
    expect(text()).not.toContain("确认周期起点");
    expect(button("确认结算").disabled).toBe(false);
  });

  it("keeps the renewal and the bill draft when the account is renamed", async () => {
    await show();
    await click(check("结算后续期"));
    setInputValue(fieldIn(dom.host!, "新周期成本（元）"), "66.60");
    routes["/bill-previews"] = () => {
      throw failure(400, "账单列无法识别");
    };
    await click(button("选择文件"));
    await flush();
    await show({
      catalog: {
        ...testCatalog,
        accounts: [{ ...testCatalog.accounts[0], name: "改名后的账号" }],
      },
    });
    expect(item("改名后的账号")).not.toBeNull();
    expect(fieldIn(dom.host!, "新周期成本（元）").value).toBe("66.60");
    expect(text()).toContain("usage.csv");
    expect(bodies("/previews")).toHaveLength(1);
  });

  const upstream = (
    overrides: Partial<UpstreamSummary> = {},
  ): UpstreamSummary => ({
    kind: "new_api",
    label: "示例上游",
    status: "ok",
    basis: "auto",
    available: true,
    ...overrides,
  });

  it.each([
    ["stale", "上游记录尚未覆盖到截止时间，请重新抓取（服务端）"],
    ["backfilling", "正在回补上游记录，完成前不能出单，请稍后重新抓取并核算"],
    ["blocked", "上游记录无法用于分摊，暂不能出单"],
  ] as const)(
    "holds back a cycle whose upstream records are %s until they are fetched again",
    async (status, warning) => {
      let blocked = true;
      routes["/previews"] = () =>
        previewOf(`p-${blocked}`, [
          calculation(testCycle(), {
            can_settle: !blocked,
            cost_warning: blocked && status === "stale" ? warning : null,
            upstream: upstream({ status: blocked ? status : "ok" }),
          }),
        ]);
      await show();
      expect(alerts()).toEqual([warning]);
      expect(button("确认结算").disabled).toBe(true);
      blocked = false;
      await click(button("重新抓取并核算"));
      await advance(0);
      const [first, second] = bodies("/previews");
      expect(second).toEqual(first);
      expect(alerts()).toEqual([]);
      expect(has("重新抓取并核算")).toBe(false);
      expect(button("确认结算").disabled).toBe(false);
    },
  );

  it("settles on local consumption when upstream has nothing to match", async () => {
    routes["/previews"] = previewOf("fallback", [
      calculation(testCycle(), { upstream: upstream({ status: "no_match" }) }),
    ]);
    await show();
    expect(text()).toContain("上游无覆盖，按本地消费比例分摊");
    expect(button("确认结算").disabled).toBe(false);
  });
});
