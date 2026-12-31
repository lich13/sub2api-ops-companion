import { afterEach, beforeEach, describe, it, expect, vi } from "vitest";
vi.mock("./bridge", () => ({ api: vi.fn() }));
import { api } from "./bridge";
import { renderToStaticMarkup } from "react-dom/server";
import UsageCell, {
  hasReset,
  readingAge,
  snapshotCaughtUp,
  usageColor,
  windowTitle,
} from "./UsageCell";
import type { Account, UsageSummary, UsageWindow } from "./types";

const makeAccount = (overrides: Partial<Account> = {}): Account => ({
  id: 1,
  name: "test",
  priority: 1,
  platform: "openai",
  type: "oauth",
  status: "active",
  schedulable: true,
  available: true,
  group_ids: [],
  blockers: [],
  version: "a".repeat(64),
  operation_versions: {},
  last_success_at: null,
  last_error_at: null,
  last_error_id: null,
  last_error_code: null,
  last_error_status: null,
  error_message: "",
  success_after_error: false,
  ...overrides,
});

beforeEach(() => {
  vi.clearAllMocks();
  vi.useFakeTimers({ now: new Date("2026-09-24T05:00:00Z") });
});
afterEach(() => vi.useRealTimers());
describe("Sub2API usage cell", () => {
  it("uses 75 and 90 percent boundaries", () => {
    expect([74.9, 75, 89.9, 90, 100].map(usageColor)).toEqual([
      "green",
      "amber",
      "amber",
      "red",
      "red",
    ]);
  });
  it("renders stats, absolute reset time and only supported actions", () => {
    const account = makeAccount({
      usage: {
        branch: "openai_oauth",
        today: null,
        windows: [
          {
            key: "codex_7d",
            label: "7d",
            used_percent: 99,
            reset_at: "2026-09-25T16:05:02Z",
            observed_at: "2026-09-24T00:00:00Z",
            status: "stale",
            source: "passive",
            stats: {
              requests: 313,
              tokens: 46900000,
              cost: 76.8,
              standard_cost: 50,
              user_cost: 25,
            },
            estimated_total_cost: 77.58,
          },
        ],
        actions: ["query_usage", "query_reset_credits", "reset_quota"],
        reset_credits: {
          available: 1,
          expires_at: ["2026-10-23T02:52:00+08:00"],
          observed_at: null,
        },
      },
    });
    const html = renderToStaticMarkup(
      <UsageCell
        account={account}
        online
        refresh={async () => {}}
        report={() => {}}
      />,
    );
    for (const text of [
      "313",
      "46.9M",
      "76.80",
      "25.00",
      "77.58",
      "09-26 00:05:02",
      "10-23 02:52:00",
      "99%",
      "5 小时前",
      "次数",
    ])
      expect(html).toContain(text);
    for (const text of ["2026-", "点数", "可邀请", "邀请用户", "探测"])
      expect(html).not.toContain(text);
  });
  it("drops the percentage of a window past its reset time and says how old a stale reading is", () => {
    const now = Date.now();
    const w = (overrides: Partial<UsageWindow> = {}): UsageWindow => ({
      key: "codex_5h",
      label: "5h",
      used_percent: 99,
      reset_at: "2026-09-24T04:00:00Z",
      observed_at: "2026-09-24T02:00:00Z",
      status: "stale",
      source: "passive",
      ...overrides,
    });
    expect(hasReset(w({ reset_at: "2026-09-24T05:00:00Z" }), now)).toBe(true);
    expect(hasReset(w({ reset_at: "2026-09-24T05:00:01Z" }), now)).toBe(false);
    expect(hasReset(w({ reset_at: null }), now)).toBe(false);
    expect(windowTitle(w(), now)).toBe(
      "已重置 · 采集 09-24 10:00:00 · 原用量 99% · 重置 09-24 12:00:00",
    );
    expect(windowTitle(w({ reset_at: null }), now)).toBe(
      "3 小时前 · 采集 09-24 10:00:00",
    );
    const cell = (window: UsageWindow) =>
      renderToStaticMarkup(
        <UsageCell
          account={makeAccount({
            usage: {
              branch: "openai_oauth",
              today: null,
              actions: [],
              reset_credits: null,
              windows: [window],
            },
          })}
          online
          refresh={async () => {}}
          report={() => {}}
        />,
      );
    const over = cell(w());
    expect(over).toContain('<span class="usage-percent ">已重置</span>');
    expect(over).not.toContain("usage-state");
    expect(over).not.toContain("aria-valuenow");
    expect(over).not.toContain("<i");
    expect(cell(w({ status: "error" }))).toContain(
      '<span class="usage-state">异常</span>',
    );
  });
  it.each([
    [null, "历史"],
    ["2026-09-24T05:00:30Z", "1 分钟前"],
    ["2026-09-24T04:00:01Z", "59 分钟前"],
    ["2026-09-24T04:00:00Z", "1 小时前"],
    ["2026-09-23T05:00:01Z", "23 小时前"],
    ["2026-09-23T05:00:00Z", "1 天前"],
    ["2026-09-20T17:00:00Z", "3 天前"],
  ])("gives the age of a reading from %s as %s", (at, label) => {
    expect(readingAge(at, Date.now())).toBe(label);
  });
  it("compares the reset-credit count of a receipt as well as its windows", () => {
    const credits = (observed_at: string): UsageSummary => ({
      branch: "openai_oauth",
      windows: [],
      today: null,
      actions: [],
      reset_credits: { available: 1, expires_at: [], observed_at },
    });
    const receipt = credits("2026-09-24T04:00:00Z");
    expect(snapshotCaughtUp(undefined, receipt)).toBe(false);
    expect(snapshotCaughtUp(credits("2026-09-24T03:00:00Z"), receipt)).toBe(
      false,
    );
    expect(snapshotCaughtUp(receipt, receipt)).toBe(true);
  });
  it("does not invent a percentage or OAuth actions for a Key without quota", () => {
    const account = makeAccount({
      type: "apikey",
      usage: {
        branch: "apikey",
        windows: [],
        today: {
          requests: 0,
          tokens: 0,
          cost: 0,
          standard_cost: 0,
          user_cost: 0,
        },
        actions: [],
        reset_credits: null,
      },
    });
    const html = renderToStaticMarkup(
      <UsageCell
        account={account}
        online
        refresh={async () => {}}
        report={() => {}}
      />,
    );
    expect(html).toContain("req");
    expect(html).toContain("上游余额");
    expect(html).not.toContain("progressbar");
    expect(html).not.toContain("usage-actions");
    expect(html).not.toContain("次数");
    expect(html).not.toContain("重置");
  });

  it.each([undefined, null])(
    "omits automatic reset status when no task is supplied (%s)",
    (status) => {
      const html = renderToStaticMarkup(
        <UsageCell
          account={makeAccount({ auto_reset_credit: status })}
          online
          refresh={async () => {}}
          report={vi.fn()}
        />,
      );
      expect(html).not.toContain("auto-reset-status");
      expect(html).not.toContain("下次");
      expect(api).not.toHaveBeenCalled();
    },
  );

  it("shows an active recovery monitor wait with its next time", () => {
    const html = renderToStaticMarkup(
      <UsageCell
        account={makeAccount({
          recovery_monitor: {
            status: "waiting",
            label: "等待额度恢复时间",
            reason: "waiting_reset",
            attempt_count: 2,
            next_at: "2026-09-30T16:05:02Z",
          },
        })}
        online
        refresh={async () => {}}
        report={vi.fn()}
      />,
    );
    expect(html).toContain(
      '<details class="auto-reset-status"><summary>等待额度恢复时间</summary>',
    );
    expect(html).toContain("下次 10-01 00:05:02");
    expect(html).toContain("已尝试 2 次");
    expect(api).not.toHaveBeenCalled();
  });

  it.each(["recovered", "cancelled"])(
    "does not keep a terminal recovery monitor status visible (%s)",
    (status) => {
      const html = renderToStaticMarkup(
        <UsageCell
          account={makeAccount({
            recovery_monitor: {
              status,
              label: "恢复已结束",
              reason: "",
              next_at: "2026-09-30T16:05:02Z",
            },
          })}
          online
          refresh={async () => {}}
          report={vi.fn()}
        />,
      );
      expect(html).not.toContain("auto-reset-status");
      expect(html).not.toContain("恢复已结束");
      expect(html).not.toContain("下次");
      expect(api).not.toHaveBeenCalled();
    },
  );

  it("keeps failure and retry information in a closed disclosure with Beijing timestamps", () => {
    const html = renderToStaticMarkup(
      <UsageCell
        account={makeAccount({
          auto_reset_credit: {
            stage: "retry",
            label: "等待重试",
            error: "暂时无法确认重置结果",
            next_at: "2026-09-30T16:05:02Z",
            attempt_at: "2026-09-30T15:00:00Z",
            test_completed_at: null,
            recovered_at: null,
          },
        })}
        online
        refresh={async () => {}}
        report={vi.fn()}
      />,
    );
    expect(html).toContain(
      '<details class="auto-reset-status"><summary>等待重试</summary>',
    );
    expect(html).toContain('<span role="status">暂时无法确认重置结果</span>');
    expect(html).toContain("下次 10-01 00:05:02");
    expect(html).toContain("用卡 09-30 23:00:00");
    expect(html).not.toContain("<time>测活");
    expect(html).not.toContain("<time>恢复");
    expect(html).not.toContain(" open=");
    expect(html).not.toContain(">retry<");
    expect(api).not.toHaveBeenCalled();
  });

  it.each([
    ["manual", "已转人工"],
    ["recovered", "已恢复"],
    ["closed", "已关闭"],
  ])(
    "hides obsolete %s recovery status even when the snapshot retains timestamps and an error",
    (stage, label) => {
      const html = renderToStaticMarkup(
        <UsageCell
          account={makeAccount({
            auto_reset_credit: {
              stage,
              label,
              error: "旧任务错误",
              next_at: "2026-09-30T16:00:00Z",
              attempt_at: "2026-09-30T15:00:00Z",
              test_completed_at: "2026-09-30T15:00:10Z",
              recovered_at: "2026-09-30T15:00:20Z",
            },
          })}
          online={false}
          refresh={async () => {}}
          report={vi.fn()}
        />,
      );
      expect(html).not.toContain("auto-reset-status");
      expect(html).not.toContain(label);
      expect(html).not.toContain("旧任务错误");
      expect(html).not.toContain("用卡");
      expect(html).not.toContain("测活");
      expect(html).not.toContain("恢复");
      expect(html).not.toContain('role="status"');
      expect(html).not.toContain("下次");
      expect(html).not.toContain("暂无记录");
      expect(api).not.toHaveBeenCalled();
    },
  );
});

it("shows actual OAuth duration and distinguishes failed statistics from zero usage", () => {
  const usage: UsageSummary = {
    branch: "openai_oauth",
    actions: [],
    today: null,
    reset_credits: null,
    windows: [
      {
        key: "codex_7d",
        label: "30d",
        window_minutes: 43200,
        used_percent: 32,
        reset_at: null,
        observed_at: null,
        status: "known",
        source: "passive",
        stats: {
          requests: 0,
          tokens: 0,
          cost: 0,
          standard_cost: 0,
          user_cost: 0,
        },
      },
    ],
  };
  const render = (stats_status?: "ok" | "error") =>
    renderToStaticMarkup(
      <UsageCell
        account={makeAccount({
          usage: { ...usage, stats_status },
        })}
        online
        refresh={async () => {}}
        report={() => {}}
      />,
    );
  expect(render("error")).toContain("统计暂不可用，请重试");
  for (const status of [undefined, "ok"] as const) {
    expect(render(status)).toContain("30d");
    expect(render(status)).not.toContain("统计暂不可用");
    expect(render(status)).not.toContain("A $");
  }
});
