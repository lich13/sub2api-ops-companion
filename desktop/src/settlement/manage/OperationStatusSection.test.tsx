// @vitest-environment jsdom
import { beforeEach, expect, it, vi } from "vitest";
import { api as request } from "../../bridge";
import { BridgeError } from "../../bridgeError";
import { advance, click } from "../test-utils";
import type { OperationStatus, UpstreamCompanion } from "../types";
import { OperationStatusSection } from "./OperationStatusSection";
import { renderBlock, source } from "./test-settlement";

vi.mock("../../bridge", () => ({ api: vi.fn(), preview: true }));
const bridge = vi.mocked(request);
beforeEach(() => {
  bridge.mockReset();
});

const block = renderBlock();
const status = (overrides: Partial<OperationStatus> = {}): OperationStatus => ({
  last_sync: "2026-10-01T00:00:00Z",
  sync_error: null,
  accounts: { checked_at: "2026-10-01T00:01:00Z", error: null },
  pending_deletions: 2,
  checkpoint: null,
  ...overrides,
});
const show = (state = {}) => block.render(<OperationStatusSection />, state);
const alerts = () =>
  [...block.host.querySelectorAll('[role="alert"]')].map((e) => e.textContent);
const facts = (root: ParentNode = block.host) =>
  Object.fromEntries(
    [...root.querySelectorAll("dt")].map((dt) => [
      dt.textContent,
      dt.nextElementSibling!.textContent,
    ]),
  );

it("polls while the page is on screen and keeps the last status when a read fails", async () => {
  vi.useFakeTimers();
  bridge.mockResolvedValue(
    status({
      checkpoint: {
        mode: "full",
        watermark: 4,
        last_reconciled: "2026-10-01T00:02:00Z",
      },
    }),
  );
  await show();
  expect(facts()).toEqual({
    消费同步: "2026/10/01 08:00:00",
    账号核对: "2026/10/01 08:01:00",
    待处理删除: "2",
    全量对账: "2026/10/01 08:02:00",
  });

  bridge.mockRejectedValueOnce(
    new BridgeError({ code: "http_error", status: 503, message: "服务不可用" }),
  );
  await advance(15_000);
  expect(alerts()).toEqual(["服务不可用重试"]);
  expect(facts()["待处理删除"]).toBe("2");
  await click(block.button("重试"));
  expect(alerts()).toEqual([]);

  bridge.mockClear();
  await show({ reloadCount: 1 });
  expect(bridge).toHaveBeenCalledTimes(1);
  await show({ reloadCount: 1, enabled: false });
  await advance(60_000);
  expect(bridge).toHaveBeenCalledTimes(1);
});

it("says what has not run yet and reports each distinct failure once", async () => {
  bridge.mockResolvedValue(
    status({
      last_sync: null,
      accounts: { checked_at: null, error: null },
      checkpoint: { mode: "full", watermark: 0, last_reconciled: "" },
    }),
  );
  await show();
  expect(Object.values(facts())).toEqual([
    "尚未同步",
    "尚未核对",
    "2",
    "尚未对账",
  ]);
  expect(block.host.textContent).not.toContain("上游来源");

  bridge.mockResolvedValue(
    status({
      sync_error: "消费同步异常",
      accounts: { checked_at: null, error: "账号同步受阻" },
    }),
  );
  await show({ reloadCount: 1 });
  expect(facts()["消费同步"]).toBe("同步异常");
  expect(alerts()).toEqual(["消费同步异常", "账号同步受阻"]);
  bridge.mockResolvedValue(
    status({
      sync_error: "源库不可用",
      accounts: { checked_at: null, error: "源库不可用" },
    }),
  );
  await show({ reloadCount: 2 });
  expect(alerts()).toEqual(["源库不可用"]);
});

it("separates the sources in use from the others and explains their errors", async () => {
  bridge.mockResolvedValue(
    status({
      upstream_sources: [
        source({
          account_id: 1,
          account_name: "实扣来源",
          kind: "new_api",
          auth: "access_token",
          discovery: "ok",
          origin: "https://upstream.example.invalid",
          covered_all: true,
          covered_until: "2026-10-01T00:00:00Z",
          last_success_at: "2026-10-01T00:00:30Z",
          latest_record_at: "2026-09-30T23:59:58Z",
        }),
        source({
          account_id: 2,
          account_name: "倍率来源",
          kind: "sub2api_rate",
          auth: "api_key",
          discovery: "ok",
          discovery_error: "token_rejected:http_401",
          last_error_code: "daily:http_5xx",
          latest_rate: "0.06",
          daily_days: 14,
        }),
        source({
          account_id: 3,
          discovery: "error",
          discovery_error: "brand_new_code",
        }),
        source({ account_id: 4, account_name: "待识别来源" }),
        source({
          account_id: 5,
          account_name: "不支持的账号",
          discovery: "unsupported",
        }),
        source({
          account_id: 6,
          account_name: "停用的账号",
          discovery: "disabled",
          discovery_error: "not_listed",
          // Left over from before it was disabled: no longer worth showing.
          last_error_code: "http_429",
          last_success_at: "2026-01-01T00:00:00Z",
        }),
        source({ account_id: 7, discovery: "idle" }),
        source({ account_id: 8, discovery: "retired" as "idle" }),
      ],
    }),
  );
  await show();
  const used = [
    ...block.host.querySelectorAll(
      '[aria-label="使用中的上游来源"] .manage-row',
    ),
  ];
  expect(used).toHaveLength(4);
  expect(facts(used[0])).toEqual({
    类型: "上游实扣",
    凭据: "访问令牌（含退款）",
    地址: "https://upstream.example.invalid",
    覆盖: "全部历史 — 2026/10/01 08:00:00",
    最后成功: "2026/10/01 08:00:30",
    最新记录: "2026/10/01 07:59:58",
  });
  expect(used[0].querySelector(".warn")).toBeNull();
  expect(facts(used[1])).toEqual({
    类型: "倍率估算",
    凭据: "API Key",
    覆盖: "尚未覆盖",
    最后成功: "尚未成功",
    最新倍率: "0.06×",
    每日倍率: "14 天",
  });
  expect(used[1].textContent).toContain(
    "识别：访问令牌被拒绝（凭据无效 401），已改用 API Key",
  );
  expect(used[1].textContent).toContain("读取：每日汇总：上游服务错误 5xx");
  expect(used[2].textContent).toContain("账号 #3");
  expect(used[2].textContent).toContain("识别：brand_new_code");
  expect(used[3].textContent).toContain("待识别");

  const idle = block.host.querySelector("details")!;
  expect(idle.open).toBe(false);
  expect(idle.querySelector("summary")!.textContent).toBe("未启用 · 4 个");
  expect([...idle.querySelectorAll("small")].map((e) => e.textContent)).toEqual(
    [
      "不支持",
      "已停用 · 账号已删除或缺少可用的地址与密钥",
      "未启用",
      "retired",
    ],
  );
  expect(idle.querySelector(".warn, .bad, [role='alert']")).toBeNull();
  for (const broken of ["undefined", "null", "NaN", "Invalid Date"])
    expect(block.host.textContent).not.toContain(broken);
});

it("tells when no source is in use or known at all", async () => {
  bridge.mockResolvedValue(status({ upstream_sources: [] }));
  await show();
  expect(block.host.textContent).toContain("尚未识别到上游来源");
  bridge.mockResolvedValue(
    status({ upstream_sources: [source({ discovery: "disabled" })] }),
  );
  await show({ reloadCount: 1 });
  expect(block.host.textContent).toContain("没有使用中的上游来源");
});

it.each<[string, Partial<UpstreamCompanion>, string, boolean]>([
  ["disabled", { enabled: false }, "自动识别未启用", false],
  [
    "failing",
    { last_error_code: "http_5xx", last_attempt_at: "2026-10-01T00:05:00Z" },
    "读取账号凭据失败：上游服务错误 5xx（2026/10/01 08:05:00）",
    true,
  ],
  ["not run yet", {}, "尚未自动识别", false],
  [
    "done",
    { last_success_at: "2026-10-01T00:00:00Z", accounts: 4 },
    "上次识别 2026/10/01 08:00:00 · 4 个 API Key 账号",
    false,
  ],
])(
  "shows the last discovery round when it is %s",
  async (_, overrides, text, warns) => {
    bridge.mockResolvedValue(
      status({
        upstream_sources: [],
        upstream_companion: {
          enabled: true,
          last_attempt_at: null,
          last_success_at: null,
          last_error_code: null,
          accounts: null,
          ...overrides,
        },
      }),
    );
    await show();
    const line = block.host.querySelector(".manage-sources-heading p")!;
    expect(line.textContent).toBe(text);
    expect(line.classList.contains("warn")).toBe(warns);
  },
);
