// @vitest-environment jsdom
import { act } from "react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import {
  buttonIn,
  fieldIn,
  InSettlement,
  settlement,
  testCycle,
} from "../accounts/testContext";
import { api as request } from "../../bridge";
import { pickCsvFile } from "../files";
import {
  click,
  deferred,
  flush,
  renderRoot,
  setInputValue,
  setSelectValue,
} from "../test-utils";
import type {
  LocalUnmatched,
  ManualBasis,
  VendorBillPreview,
  VendorPeriod,
} from "../types";
import { VendorBillPanel } from "./VendorBillPanel";

vi.mock("../../bridge", () => ({ api: vi.fn(), preview: true }));
vi.mock("../files", async (original) => ({
  ...(await original<typeof import("../files")>()),
  pickCsvFile: vi.fn(),
}));

const bridge = vi.mocked(request);
const pick = vi.mocked(pickCsvFile);
const dom = renderRoot();
const END = "2026-10-01T00:00:00.000Z";
const alpha = testCycle({ id: 7, account_id: 101, name: "Alpha", version: 3 });
const beta = testCycle({ id: 8, account_id: 102, name: "Beta", version: 5 });
const onConfirmed = vi.fn(async () => {});
const onDraftChange = vi.fn();

const period = (overrides: Partial<VendorPeriod> = {}): VendorPeriod => ({
  id: 21,
  vendor_id: 5,
  name: "示例组",
  cost_fen: 20_000,
  creditor_id: 1,
  start: "2026-09-01T00:00:00.500Z",
  end: null,
  status: "open",
  start_confirmed: true,
  version: 4,
  ...overrides,
});
const ambiguous = (usage_id: number, account_id: number): LocalUnmatched => ({
  usage_id,
  account_id,
  user_id: 1,
  created_at: "2026-09-20T00:00:00Z",
  model: "fixture-model",
  local_amount: "1.00",
  rate: null,
  amount: "0",
  reason: "ambiguous",
});
const groupPreview = (
  overrides: Partial<VendorBillPreview> = {},
): VendorBillPreview => ({
  id: "group-bill",
  cost_fen: 20_000,
  bill_total_fen: 19_000,
  total: "190",
  matched_amount: "190",
  unmatched_amount: "0",
  matched_count: 2,
  unmatched_count: 0,
  outside_count: 0,
  outside_amount: "0",
  local_unmatched_count: 0,
  record_count: 2,
  file_name: "usage.csv",
  end: END,
  version: 4,
  allocations: [],
  can_confirm: true,
  basis: "manual_supplement",
  coverage_warnings: [],
  accounts: [
    {
      account_id: 101,
      cycle_id: 7,
      name: "Alpha",
      amount_fen: 12_000,
      total_consumption: "1",
      allocations: [],
    },
    {
      account_id: 102,
      cycle_id: 8,
      name: "Beta",
      amount_fen: null,
      total_consumption: "1",
      allocations: [],
    },
  ],
  ...overrides,
});

async function show(overrides: Partial<VendorPeriod> = {}, end = END) {
  await dom.render(
    <InSettlement value={settlement()}>
      <VendorBillPanel
        period={period(overrides)}
        cycles={[alpha, beta]}
        end={end}
        onConfirmed={onConfirmed}
        onDraftChange={onDraftChange}
      />
    </InSettlement>,
  );
}
const calls = () => bridge.mock.calls.map((call) => call.slice(0, 3));
const lastBody = () =>
  bridge.mock.lastCall![2] as {
    manual_basis?: ManualBasis;
    [key: string]: unknown;
  };
const has = (label: string) =>
  [...dom.host!.querySelectorAll("button")].some(
    (node) => node.textContent === label,
  );
const box = (id: number) =>
  dom.host!.querySelector<HTMLInputElement>(
    `input[aria-label="补计请求 ${id}"]`,
  )!;
const rate = (name: string, value: string) =>
  setInputValue(
    dom.host!.querySelector<HTMLInputElement>(
      `input[aria-label="${name} 补计倍率"]`,
    )!,
    value,
  );
const source = (value: ManualBasis["source"]) =>
  setSelectValue(fieldIn(dom.host!, "账单来源"), value);

beforeEach(() => {
  bridge.mockReset();
  bridge.mockImplementation(async (_method, path) =>
    path.endsWith("/bill-previews") ? groupPreview() : {},
  );
  pick.mockReset();
  pick.mockResolvedValue({ name: "draft.csv", content: "timestamp,cost\n" });
  onConfirmed.mockClear();
  onDraftChange.mockClear();
});

describe("bill of an account group", () => {
  it("previews local records with a rate per account and confirms the split", async () => {
    await show();
    source("local_only");
    expect(dom.host!.textContent).not.toContain("CSV 文件");
    rate("Alpha", "1.25");
    rate("Beta", "0.5");
    bridge.mockResolvedValueOnce(
      groupPreview({
        bill_total_fen: null,
        manual_summary: {
          source: "local_only",
          amount: "3.00",
          accounts: [
            {
              account_id: 101,
              rate: "1.25",
              request_count: 2,
              excluded_count: 1,
              local_amount: "2.00",
              amount: "2.50",
            },
          ],
        },
      }),
    );
    await click(buttonIn(dom.host!, "账单预览"));
    expect(calls()).toEqual([
      [
        "POST",
        "/settlement/vendor-periods/21/bill-previews",
        {
          version: 4,
          end: END,
          manual_basis: {
            source: "local_only",
            rates: [
              { account_id: 101, rate: "1.25" },
              { account_id: 102, rate: "0.5" },
            ],
            ambiguous_usage_ids: [],
          },
        },
      ],
    ]);
    const text = dom.host!.textContent!;
    expect(text).toContain("组准确成本¥200.00");
    expect(text).toContain("账单总额未提供");
    expect(text).toContain("手动补计权重¥3.00");
    expect(text).toContain("2 条 · 原始消费 $2.00 · 补计 ¥2.50 · 排除 1 条");
    expect(text).toContain("Alpha¥120.00");
    expect(text).toContain("Beta—");
    expect(onDraftChange).toHaveBeenLastCalledWith(true);

    await click(buttonIn(dom.host!, "确认分摊依据"));
    expect(calls().at(-1)).toEqual([
      "POST",
      "/settlement/vendor-periods/21/bill-confirm",
      { version: 4, preview_id: "group-bill" },
    ]);
    expect(onConfirmed).toHaveBeenCalledTimes(1);
    expect(onDraftChange).toHaveBeenLastCalledWith(false);
  });

  it("drops the confirmation when a rate, the source or the ambiguous requests change", async () => {
    bridge.mockImplementation(async () =>
      groupPreview({
        local_unmatched: [ambiguous(9001, 101), ambiguous(9002, 102)],
      }),
    );
    await show();
    source("local_only");
    rate("Alpha", "0.5");
    rate("Beta", "0.2");
    await click(buttonIn(dom.host!, "账单预览"));
    expect(has("确认分摊依据")).toBe(true);

    rate("Alpha", "0.6");
    expect(has("确认分摊依据")).toBe(false);
    await click(buttonIn(dom.host!, "账单预览"));
    await click(buttonIn(dom.host!, "全选"));
    expect([box(9001).checked, box(9002).checked]).toEqual([true, true]);
    expect(has("确认分摊依据")).toBe(false);

    // Requests of an account without a rate cannot be included.
    rate("Alpha", "");
    expect([box(9001).checked, box(9002).checked]).toEqual([false, true]);
    expect(box(9001).disabled).toBe(true);
    await click(buttonIn(dom.host!, "账单预览"));
    expect(lastBody().manual_basis).toEqual({
      source: "local_only",
      rates: [{ account_id: 102, rate: "0.2" }],
      ambiguous_usage_ids: [9002],
    });

    await click(buttonIn(dom.host!, "清空"));
    expect(box(9002).checked).toBe(false);
    source("upstream");
    expect(box(9002)).toBeNull();
    expect(
      calls().filter(([, path]) => String(path).endsWith("/bill-confirm")),
    ).toEqual([]);
  });

  it("refuses a malformed rate and draws a long list of ambiguous requests a page at a time", async () => {
    await show();
    source("local_only");
    rate("Alpha", "-1");
    expect(dom.host!.textContent).toContain("倍率须为非负数，最多六位小数");
    expect(buttonIn(dom.host!, "账单预览").disabled).toBe(true);
    rate("Alpha", "1");

    const requests = Array.from({ length: 50_000 }, (_, i) =>
      ambiguous(i + 1, 101),
    );
    bridge.mockResolvedValueOnce(groupPreview({ local_unmatched: requests }));
    await click(buttonIn(dom.host!, "账单预览"));
    expect(dom.host!.textContent).toContain("歧义请求 · 50000 条");
    const rows = () => dom.host!.querySelectorAll(".manual-request").length;
    expect(rows()).toBe(50);
    await click(buttonIn(dom.host!, "显示更多（还有 49950 条）"));
    expect(rows()).toBe(100);
    await click(buttonIn(dom.host!, "全选"));
    expect(dom.host!.textContent).toContain("已选 50000 条");
    expect(rows()).toBe(100);
  });

  it("supplements an upstream bill and keeps the draft while the period is polled", async () => {
    await show();
    rate("Alpha", "1.75");
    await click(buttonIn(dom.host!, "选择文件"));
    await flush();
    expect(lastBody()).toEqual({
      version: 4,
      end: END,
      csv: "timestamp,cost\n",
      file_name: "draft.csv",
      manual_basis: {
        source: "upstream",
        rates: [{ account_id: 101, rate: "1.75" }],
        ambiguous_usage_ids: [],
      },
    });
    expect(dom.host!.textContent).toContain("差额¥10.00");

    await show();
    expect(has("确认分摊依据")).toBe(true);
    // A newer version needs a new preview, but the file and the rates stay.
    await show({ version: 5 });
    expect(has("确认分摊依据")).toBe(false);
    expect(dom.host!.textContent).toContain("draft.csv");
    await click(buttonIn(dom.host!, "账单预览"));
    expect(lastBody()).toMatchObject({
      version: 5,
      manual_basis: { rates: [{ account_id: 101, rate: "1.75" }] },
    });
  });

  it("restores the confirmed ambiguous requests and forgets them for another cutoff", async () => {
    const saved = {
      bill_import_id: 4,
      manual_basis: {
        source: "upstream" as const,
        rates: [{ account_id: 101, rate: "0.5" }],
        ambiguous_usage_ids: [9001],
      },
    };
    await show(saved);
    expect(dom.host!.querySelector("details")!.open).toBe(true);
    expect(onDraftChange).toHaveBeenLastCalledWith(false);
    await click(buttonIn(dom.host!, "沿用已导入账单"));
    expect(lastBody()).toMatchObject({
      import_id: 4,
      manual_basis: { ambiguous_usage_ids: [9001] },
    });
    await show(saved, "2026-10-02T00:00:00.000Z");
    await click(buttonIn(dom.host!, "沿用已导入账单"));
    expect(lastBody().manual_basis!.ambiguous_usage_ids).toEqual([]);
  });

  it("ignores the result and the error of an outdated preview", async () => {
    await show();
    source("local_only");
    rate("Alpha", "1");
    const first = deferred<VendorBillPreview>();
    bridge.mockReturnValueOnce(first.promise);
    await click(buttonIn(dom.host!, "账单预览"));
    rate("Alpha", "2");
    await act(async () => first.resolve(groupPreview()));
    expect(has("确认分摊依据")).toBe(false);

    const second = deferred<VendorBillPreview>();
    bridge.mockReturnValueOnce(second.promise);
    await click(buttonIn(dom.host!, "账单预览"));
    rate("Alpha", "3");
    await act(async () => second.reject(new Error("过期的错误")));
    expect(dom.host!.textContent).not.toContain("过期的错误");
    await click(buttonIn(dom.host!, "账单预览"));
    expect(has("确认分摊依据")).toBe(true);
  });

  it("drops the saved basis only after asking, with the members' versions", async () => {
    await show({ bill_import_id: 4, start_mode: "exact" });
    await click(buttonIn(dom.host!, "按本地消费比例分摊"));
    expect(dom.host!.textContent).toContain("组成本保持 ¥200.00");
    expect(bridge).not.toHaveBeenCalled();
    await click(buttonIn(dom.host!, "确认放弃"));
    expect(calls()).toEqual([
      [
        "PATCH",
        "/settlement/vendor-periods/21",
        {
          version: 4,
          cost: "200.00",
          creditor_id: 1,
          start: "2026-09-01T00:00:00.500Z",
          start_mode: "exact",
          cost_source: "manual",
          members: [
            { cycle_id: 7, version: 3 },
            { cycle_id: 8, version: 5 },
          ],
        },
      ],
    ]);
    expect(onConfirmed).toHaveBeenCalledTimes(1);
  });

  it("clears an unsaved draft without a request", async () => {
    await show();
    expect(buttonIn(dom.host!, "按本地消费比例分摊").disabled).toBe(true);
    rate("Alpha", "1");
    expect(onDraftChange).toHaveBeenLastCalledWith(true);
    await click(buttonIn(dom.host!, "按本地消费比例分摊"));
    expect(onDraftChange).toHaveBeenLastCalledWith(false);
    expect(bridge).not.toHaveBeenCalled();
  });

  it("confirms the common start before any bill can be matched", async () => {
    await show({ start_confirmed: false });
    expect(dom.host!.querySelector("details")!.open).toBe(true);
    source("local_only");
    expect(buttonIn(dom.host!, "账单预览").disabled).toBe(true);
    await click(buttonIn(dom.host!, "确认起点"));
    const members = [
      { cycle_id: 7, version: 3 },
      { cycle_id: 8, version: 5 },
    ];
    expect(calls().at(-1)).toEqual([
      "POST",
      "/settlement/vendor-periods/21/start-confirm",
      { version: 4, start: "2026-09-01T00:00:00.500Z", members },
    ]);
    setInputValue(fieldIn(dom.host!, "确认共同起点"), "2026-09-01T09:00:00");
    await click(buttonIn(dom.host!, "确认起点"));
    expect(lastBody().start).toBe("2026-09-01T01:00:00.000Z");
    expect(onConfirmed).toHaveBeenCalledTimes(2);
  });
});
