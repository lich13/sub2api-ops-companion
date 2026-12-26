// @vitest-environment jsdom
import { beforeEach, expect, it, vi } from "vitest";
import { api as request } from "../../bridge";
import { click } from "../test-utils";
import type { DeletionJob } from "../types";
import { DeletionsSection } from "./DeletionsSection";
import { renderBlock } from "./test-settlement";

vi.mock("../../bridge", () => ({ api: vi.fn(), preview: true }));
const bridge = vi.mocked(request);
beforeEach(() => {
  bridge.mockReset();
});

const block = renderBlock();
const job = (id: number, status: string, error: string | null = null) =>
  ({
    id,
    account_id: 100 + id,
    account_name: `账号 ${status}`,
    settlement_id: 7,
    status,
    version: 3,
    error,
    updated_at: "2026-10-01T00:00:00Z",
  }) satisfies DeletionJob;
const show = (state = {}) =>
  block.render(<DeletionsSection />, {
    deletionsLoaded: true,
    deletions: [
      job(1, "failed", "Sub2API 暂时不可用"),
      job(2, "queued"),
      job(3, "running"),
      job(4, "verify"),
      job(5, "done"),
      job(6, "cancelled"),
      job(7, "paused"),
    ],
    ...state,
  });

it("lists unfinished jobs with what each still allows", async () => {
  await show();
  const rows = block.rows();
  expect(rows).toHaveLength(5);
  expect(rows[0]).toContain("删除未完成");
  expect(rows[0]).toContain("Sub2API 暂时不可用");
  expect(rows[0]).toContain("账号 #101 · 2026/10/01 08:00:00");
  expect(rows[1]).toContain("等待删除");
  expect(rows[4]).toContain("paused");
  expect(block.labels()).toEqual(["取消删除", "重试删除", "取消删除"]);

  await show({ online: false });
  expect(block.button("重试删除").disabled).toBe(true);
  await show({ busy: true });
  expect(block.button("取消删除").disabled).toBe(true);
  await show({ deletions: [job(5, "done")] });
  expect(block.host.textContent).toContain("暂无待处理删除");
});

it("names the account before retrying or cancelling and sends the job version", async () => {
  await show();
  await click(block.button("重试删除"));
  expect(bridge).not.toHaveBeenCalled();
  expect(block.confirm.mock.lastCall![0].text).toBe(
    "重新删除账号「账号 failed」（#101）？删除后无法恢复。",
  );
  expect(block.confirm.mock.lastCall![0].message).toBe("已重新加入删除队列");
  await block.confirm.mock.lastCall![0].action();
  await click(block.button("取消删除", "账号 queued"));
  expect(block.confirm.mock.lastCall![0].text).toContain("（#102）");
  expect(block.confirm.mock.lastCall![0].message).toBe("已取消删除任务");
  await block.confirm.mock.lastCall![0].action();
  expect(bridge.mock.calls.map((call) => call.slice(0, 3))).toEqual([
    ["POST", "/settlement/account-deletions/1/retry", { version: 3 }],
    ["POST", "/settlement/account-deletions/2/cancel", { version: 3 }],
  ]);
});
