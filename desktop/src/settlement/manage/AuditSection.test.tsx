// @vitest-environment jsdom
import { act } from "react";
import { beforeEach, expect, it, vi } from "vitest";
import { api as request } from "../../bridge";
import { BridgeError } from "../../bridgeError";
import { exportCsv } from "../files";
import {
  click,
  deferred,
  flush,
  setInputValue,
  setSelectValue,
} from "../test-utils";
import type { Audit, AuditPage } from "../types";
import { AuditSection } from "./AuditSection";
import { renderBlock } from "./test-settlement";

vi.mock("../../bridge", () => ({ api: vi.fn(), preview: true }));
vi.mock("../files", () => ({ exportCsv: vi.fn() }));
const bridge = vi.mocked(request);
const save = vi.mocked(exportCsv);
beforeEach(() => {
  bridge.mockReset();
  save.mockReset();
});

const block = renderBlock();
const audit = (
  id: number,
  action: string,
  payload: Audit["payload"] = {},
): Audit => ({
  id,
  actor_name: "林夏",
  action,
  entity_id: id * 10,
  created_at: "2026-10-01T00:00:00Z",
  payload,
});
const page = (
  items: Audit[],
  next_before: number | null = null,
): AuditPage => ({
  items,
  next_before,
});
const show = (state = {}) => block.render(<AuditSection />, state);
const paths = () =>
  bridge.mock.calls.map(([, path]) => path.replace("/settlement", ""));
const select = () => block.host.querySelector("select")!;
const times = () => block.host.querySelectorAll<HTMLInputElement>("input");
const alerts = () =>
  [...block.host.querySelectorAll('[role="alert"]')].map((e) => e.textContent);

it("names every action, shows a cost change and keeps unknown actions as they are", async () => {
  bridge.mockResolvedValue(
    page([
      audit(4, "edit_cycle", {
        before: { cost_fen: 140_000 },
        after: { cost_fen: 145_000 },
      }),
      audit(3, "merge", { marker: "旧记录" }),
      audit(2, "future_action", { via: "app" }),
    ]),
  );
  await show();
  const rows = block.rows();
  expect(rows[0]).toContain("修改成本与周期");
  expect(rows[0]).toContain("林夏 · 2026-10-01 08:00:00");
  expect(rows[0]).toContain("¥1,400.00 → ¥1,450.00");
  expect(rows[1]).toContain("合并订单");
  expect(rows[1]).toContain("旧记录");
  expect(rows[2]).toContain("future_action");
  // Changes made in the App are kept under one administrator, so they say so.
  expect(rows[2]).toContain("· 经 App · 2026-10-01");
  expect(rows[0]).not.toContain("经 App");
  // Actions the server no longer records are not offered as a filter.
  const options = [...select().options].map((o) => o.value);
  expect(options).toContain("settle");
  expect(options).not.toContain("merge");
});

it("loads older rows with the cursor, keeps the list when that fails and reloads on refresh", async () => {
  bridge.mockResolvedValueOnce(page([audit(10, "settle")], 10));
  await show();
  expect(paths()).toEqual(["/audit"]);

  bridge.mockRejectedValueOnce(
    new BridgeError({ code: "timeout", message: "请求超时" }),
  );
  await click(block.button("加载更多"));
  expect(alerts()).toEqual(["请求超时"]);
  expect(block.rows()).toHaveLength(1);

  bridge.mockResolvedValue(page([audit(9, "void")]));
  await click(block.button("加载更多"));
  expect(paths().slice(1)).toEqual(["/audit?before=10", "/audit?before=10"]);
  expect(block.rows()).toHaveLength(2);
  expect(alerts()).toEqual([]);
  expect(block.labels()).not.toContain("加载更多");

  bridge.mockClear();
  await show({ reloadCount: 1 });
  expect(paths()).toEqual(["/audit"]);
});

it("drops the reply of a replaced filter", async () => {
  const old = deferred<AuditPage>();
  bridge.mockImplementation(async (_, path) =>
    path === "/settlement/audit"
      ? old.promise
      : page([audit(2, "settle", { marker: "新结果" })]),
  );
  await show();
  setSelectValue(select(), "settle");
  await flush();
  expect(block.host.textContent).toContain("新结果");
  await act(async () =>
    old.resolve(page([audit(1, "void", { marker: "旧结果" })])),
  );
  expect(block.host.textContent).toContain("新结果");
  expect(block.host.textContent).not.toContain("旧结果");
});

it("filters and exports by Beijing time and reports a refused export", async () => {
  bridge.mockResolvedValue(page([]));
  await show();
  expect(block.host.textContent).toContain("暂无操作记录");
  setSelectValue(select(), "settle");
  setInputValue(times()[0], "2026-10-01T00:00");
  setInputValue(times()[1], "2026-10-02T00:00");
  await flush();
  const query =
    "action=settle&from=2026-09-30T16%3A00%3A00.000Z&to=2026-10-01T16%3A00%3A00.000Z";
  expect(paths().at(-1)).toBe(`/audit?${query}`);

  save.mockResolvedValueOnce(false);
  await click(block.button("导出 CSV"));
  expect(save.mock.calls[0][0]).toBe(`/audit-export?${query}`);
  // The save dialog was dismissed.
  expect(block.notify).not.toHaveBeenCalled();
  save.mockResolvedValueOnce(true);
  await click(block.button("导出 CSV"));
  expect(block.notify).toHaveBeenCalledWith("操作记录已导出");
  save.mockRejectedValueOnce(
    new BridgeError({
      code: "http_error",
      status: 413,
      message: "记录超过十万条，请缩小导出时间范围",
    }),
  );
  await click(block.button("导出 CSV"));
  expect(alerts()).toEqual(["记录超过十万条，请缩小导出时间范围"]);
});

it("neither reads nor exports an empty range, and reads nothing while paused", async () => {
  bridge.mockResolvedValue(page([audit(1, "settle")]));
  await show({ enabled: false });
  expect(bridge).not.toHaveBeenCalled();
  expect(block.host.textContent).not.toContain("暂无操作记录");
  expect(block.button("导出 CSV").disabled).toBe(true);

  await show();
  setInputValue(times()[0], "2026-10-02T00:00");
  await flush();
  bridge.mockClear();
  setInputValue(times()[1], "2026-10-02T00:00");
  await flush();
  expect(alerts()).toEqual(["请检查起止时间"]);
  expect(block.rows()).toEqual([]);
  expect(block.button("导出 CSV").disabled).toBe(true);
  expect(bridge).not.toHaveBeenCalled();
});
