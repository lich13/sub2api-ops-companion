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
import { BridgeError } from "../../bridgeError";
import { pickCsvFile } from "../files";
import {
  click,
  deferred,
  flush,
  renderRoot,
  setSelectValue,
} from "../test-utils";
import type { BillPreview, Calculation, Cycle } from "../types";
import { CycleBillPanel } from "./CycleBillPanel";

vi.mock("../../bridge", () => ({ api: vi.fn(), preview: true }));
vi.mock("../files", async (original) => ({
  ...(await original<typeof import("../files")>()),
  pickCsvFile: vi.fn(),
}));

const bridge = vi.mocked(request);
const pick = vi.mocked(pickCsvFile);
const dom = renderRoot();
const END = "2026-10-01T00:00:00.000Z";
const CSV = { name: "usage.csv", content: "timestamp,cost\n" };
const onConfirmed = vi.fn(async () => {});
const onDraftChange = vi.fn();
const onWriting = vi.fn();

const billPreview = (overrides: Partial<BillPreview> = {}): BillPreview => ({
  id: "bill-1",
  cost_fen: 12_500,
  total: "125",
  matched_amount: "100",
  unmatched_amount: "25",
  matched_count: 3,
  unmatched_count: 1,
  outside_count: 0,
  outside_amount: "0",
  local_unmatched_count: 2,
  record_count: 4,
  file_name: "usage.csv",
  end: END,
  version: 2,
  allocations: [],
  can_confirm: true,
  ...overrides,
});
const calculation = (
  cycle: Cycle,
  overrides: Partial<Calculation> = {},
): Calculation => ({
  cycle,
  end: END,
  total_consumption: "2",
  allocations: [],
  record_count: 2,
  can_settle: true,
  start_confirmed: true,
  ...overrides,
});

async function show({
  cycle = testCycle(),
  detail,
  end = END,
  online = true,
  enabled = online,
}: {
  cycle?: Cycle;
  detail?: Partial<Calculation>;
  end?: string;
  online?: boolean;
  enabled?: boolean;
} = {}) {
  await dom.render(
    <InSettlement value={settlement({ online, enabled })}>
      <CycleBillPanel
        cycle={cycle}
        calculation={detail && calculation(cycle, detail)}
        end={end}
        onConfirmed={onConfirmed}
        onDraftChange={onDraftChange}
        onWriting={onWriting}
      />
    </InSettlement>,
  );
}
const calls = () => bridge.mock.calls.map((call) => call.slice(0, 3));
const alerts = () =>
  [...dom.host!.querySelectorAll('[role="alert"]')].map(
    (node) => node.textContent,
  );
const has = (label: string) =>
  [...dom.host!.querySelectorAll("button")].some(
    (node) => node.textContent === label,
  );
async function choose() {
  await click(
    buttonIn(
      dom.host!,
      dom.host!.textContent!.includes("更换") ? "更换" : "选择文件",
    ),
  );
  await flush();
}

beforeEach(() => {
  bridge.mockReset();
  bridge.mockImplementation(async (method, path) =>
    method === "GET"
      ? { file_name: "unmatched.csv", content: "id\r\n" }
      : path.endsWith("/bill-previews")
        ? billPreview()
        : {},
  );
  pick.mockReset();
  pick.mockResolvedValue(CSV);
  for (const mock of [onConfirmed, onDraftChange, onWriting]) mock.mockClear();
});

describe("bill of a single cycle", () => {
  it("previews the chosen file at once, without manual multipliers, and confirms it", async () => {
    await show({ detail: {} });
    expect(dom.host!.textContent).toContain("默认按本地消费分摊");
    expect(buttonIn(dom.host!, "账单预览").disabled).toBe(true);
    expect(buttonIn(dom.host!, "按本地消费比例分摊").disabled).toBe(true);

    await choose();
    expect(calls()).toEqual([
      [
        "POST",
        "/settlement/cycles/10/bill-previews",
        {
          version: 2,
          end: END,
          allocation_mode: "proportional",
          csv: CSV.content,
          file_name: "usage.csv",
        },
      ],
    ]);
    expect(onDraftChange).toHaveBeenLastCalledWith(true);
    expect(dom.host!.textContent).toContain("上游总扣费¥125.00");
    expect(dom.host!.textContent).toContain("未匹配1 条 · ¥25.00");
    expect(dom.host!.textContent).toContain("本地未列入账单2 条");

    const reply = deferred<unknown>();
    bridge.mockReturnValueOnce(reply.promise);
    await act(async () => {
      buttonIn(dom.host!, "确认替换成本").click();
      buttonIn(dom.host!, "确认替换成本").click();
    });
    expect(onWriting).toHaveBeenLastCalledWith(true);
    await act(async () => reply.resolve({}));
    await flush();
    expect(calls().slice(1)).toEqual([
      [
        "POST",
        "/settlement/cycles/10/bill-confirm",
        { version: 2, preview_id: "bill-1" },
      ],
    ]);
    expect(onConfirmed).toHaveBeenCalledTimes(1);
    expect(onDraftChange).toHaveBeenLastCalledWith(false);
    expect(onWriting).toHaveBeenLastCalledWith(false);
    expect(dom.host!.textContent).toContain("未选择文件");
  });

  it("waits for the page to return from the file picker before previewing", async () => {
    await show({ detail: {} });
    await show({ detail: {}, enabled: false });
    await choose();
    expect(bridge).not.toHaveBeenCalled();
    await show({ detail: {} });
    await flush();
    expect(bridge).toHaveBeenCalledTimes(1);
    expect(has("确认替换成本")).toBe(true);
  });

  it("keeps the file when the picker is dismissed and drops it on request", async () => {
    await show({ detail: {} });
    await choose();
    pick.mockResolvedValueOnce(null);
    await choose();
    expect(dom.host!.textContent).toContain("usage.csv");
    expect(has("确认替换成本")).toBe(true);

    pick.mockRejectedValueOnce(new Error("CSV 不能超过 10 MB"));
    await choose();
    expect(alerts()).toEqual(["CSV 不能超过 10 MB"]);

    await click(buttonIn(dom.host!, "移除 CSV 文件"));
    expect(dom.host!.textContent).toContain("未选择文件");
    expect(has("确认替换成本")).toBe(false);
    expect(onDraftChange).toHaveBeenLastCalledWith(false);
  });

  it("previews again in the chosen mode and ignores the reply for the old one", async () => {
    const imported = testCycle({
      cost_source: "upstream_bill",
      bill_import_id: 4,
    });
    await show({ cycle: imported, detail: {} });
    expect(dom.host!.querySelector("details")!.open).toBe(true);
    expect(dom.host!.textContent).toContain("替换账单");

    const first = deferred<BillPreview>();
    bridge.mockReturnValueOnce(first.promise);
    await click(buttonIn(dom.host!, "沿用已导入账单"));
    // The cutoff changes while the preview is on its way.
    await show({
      cycle: imported,
      detail: {},
      end: "2026-10-02T00:00:00.000Z",
    });
    await act(async () => first.resolve(billPreview()));
    expect(has("确认替换成本")).toBe(false);

    bridge.mockResolvedValueOnce(
      billPreview({
        allocation_mode: "matched_only",
        billable_cost_fen: 10_000,
      }),
    );
    setSelectValue(fieldIn(dom.host!, "分摊方式"), "matched_only");
    await flush();
    expect(calls().at(-1)![2]).toEqual({
      version: 2,
      end: "2026-10-02T00:00:00.000Z",
      allocation_mode: "matched_only",
      import_id: 4,
    });
    expect(dom.host!.textContent).toContain("本次计费¥100.00");
    expect(dom.host!.textContent).toContain("未匹配不计费");
    expect(has("确认仅按匹配金额计费")).toBe(true);
  });

  it("asks before dropping a saved bill, and keeps the cost", async () => {
    const legacy = testCycle({
      cost_source: "manual_bill",
      bill_allocation_mode: "matched_only",
    });
    await show({ cycle: legacy, detail: { can_settle: false } });
    await choose();
    await click(buttonIn(dom.host!, "按本地消费比例分摊"));
    expect(dom.host!.textContent).toContain("周期成本保持 ¥50.00");
    const before = bridge.mock.calls.length;
    await click(buttonIn(dom.host!, "保留"));
    expect(bridge.mock.calls).toHaveLength(before);

    await click(buttonIn(dom.host!, "按本地消费比例分摊"));
    await click(buttonIn(dom.host!, "确认放弃"));
    expect(calls().at(-1)).toEqual([
      "PATCH",
      "/settlement/cycles/10",
      {
        account_id: 1,
        version: 2,
        name: "Shared Alpha",
        cost: "50.00",
        creditor_id: 1,
        start: "2026-09-01T00:00:00Z",
        start_mode: "exact",
        cost_kind: "exact",
        cost_source: "manual",
      },
    ]);
    expect(onConfirmed).toHaveBeenCalledTimes(1);
    expect(dom.host!.textContent).toContain("未选择文件");

    bridge.mockRejectedValueOnce(
      new BridgeError({
        code: "conflict",
        status: 409,
        message: "周期已更新，请刷新",
      }),
    );
    await click(buttonIn(dom.host!, "按本地消费比例分摊"));
    await click(buttonIn(dom.host!, "确认放弃"));
    expect(alerts()).toEqual(["周期已更新，请刷新"]);
    expect(onConfirmed).toHaveBeenCalledTimes(1);
  });

  it("switches an upstream cycle to local consumption and back", async () => {
    const cycle = testCycle({ cost_source: "upstream_feed" });
    const upstream = {
      kind: "new_api",
      label: "示例上游",
      status: "ok",
      basis: "auto",
      available: true,
    } as const;
    await show({ cycle, detail: { upstream } });
    expect(dom.host!.textContent).toContain("按示例上游比例分摊");
    await click(buttonIn(dom.host!, "按本地消费比例分摊"));
    expect(calls().at(-1)![2]).toMatchObject({ cost_source: "manual" });

    await show({
      cycle,
      detail: { upstream: { ...upstream, basis: "local" } },
    });
    expect(dom.host!.textContent).toContain("已改按本地消费比例分摊");
    expect(buttonIn(dom.host!, "按本地消费比例分摊").disabled).toBe(true);
    await click(buttonIn(dom.host!, "改按上游实扣比例"));
    expect(calls().at(-1)![2]).toMatchObject({ cost_source: "upstream_feed" });

    // A cost that still has to be set up again cannot change its source.
    await show({
      cycle: { ...cycle, cost_kind: "estimated" },
      detail: { upstream: { ...upstream, basis: "local" } },
    });
    expect(buttonIn(dom.host!, "改按上游实扣比例").disabled).toBe(true);
  });

  it("exports the unmatched rows of the preview on screen and reports a refusal", async () => {
    const createObjectURL = vi.fn(() => "blob:fixture");
    Object.assign(URL, { createObjectURL, revokeObjectURL: vi.fn() });
    vi.spyOn(HTMLAnchorElement.prototype, "click").mockImplementation(() => {});
    await show({ detail: {} });
    await choose();
    await click(buttonIn(dom.host!, "导出未匹配明细"));
    await flush();
    expect(calls().at(-1)).toEqual([
      "GET",
      "/settlement/cycles/10/bill-previews/bill-1/unmatched-export",
    ]);
    expect(createObjectURL).toHaveBeenCalledTimes(1);
    expect(dom.host!.textContent).toContain("已导出未匹配明细");

    bridge.mockRejectedValueOnce(
      new BridgeError({ code: "conflict", status: 409, message: "预览已过期" }),
    );
    await click(buttonIn(dom.host!, "导出未匹配明细"));
    await flush();
    expect(alerts()).toEqual(["预览已过期"]);
    expect(dom.host!.textContent).not.toContain("已导出未匹配明细");
    expect(createObjectURL).toHaveBeenCalledTimes(1);
  });

  it("drops an expired preview but keeps the file, and blocks what cannot be confirmed", async () => {
    await show({ detail: {} });
    await choose();
    bridge.mockRejectedValueOnce(
      new BridgeError({
        code: "http_error",
        status: 404,
        message: "账单预览已过期，请重新上传",
      }),
    );
    await click(buttonIn(dom.host!, "确认替换成本"));
    expect(alerts()).toEqual(["账单预览已过期，请重新上传"]);
    expect(has("确认替换成本")).toBe(false);

    bridge.mockResolvedValueOnce(billPreview({ can_confirm: false }));
    await click(buttonIn(dom.host!, "账单预览"));
    expect(buttonIn(dom.host!, "确认替换成本").disabled).toBe(true);
    expect(alerts()).toEqual(["请确认起点、消费覆盖及正金额计费依据"]);

    await show({ detail: {}, online: false });
    expect(buttonIn(dom.host!, "账单预览").disabled).toBe(true);
    await show({ detail: { start_confirmed: false } });
    expect(buttonIn(dom.host!, "账单预览").disabled).toBe(true);
    expect(dom.host!.textContent).toContain("请先确认周期起点后再匹配账单");
  });
});
