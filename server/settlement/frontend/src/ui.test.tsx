// @vitest-environment jsdom

import { describe, expect, it, vi } from "vitest";
import { AccountsTable } from "./AccountsView";
import { DetailDialog } from "./DetailDialogs";
import { Allocation } from "./ui";
import { renderWithDialog } from "./test-utils";
import type { Account, Calculation, Cycle, Share } from "./types";

const dom = renderWithDialog();

const cycle: Cycle = {
  id: 29,
  account_id: 468,
  name: "Upstream account",
  cost_fen: 10_000,
  creditor_id: 1,
  start: "2026-12-16T03:07:50Z",
  end: null,
  status: "open",
  version: 3,
  settlement_id: null,
  cost_source: "manual",
  upstream_basis: "auto",
};

describe("Allocation with an upstream basis", () => {
  it("renders the redacted non-admin view without counts and keeps the viewer's zero-share row", async () => {
    // Non-admin responses only carry kind/label/status/basis/covered_until, and only the viewer's own upstream_amount.
    const snapshot: Calculation = {
      cycle,
      end: "2026-12-18T00:00:00Z",
      total_consumption: "3.00",
      record_count: 9,
      display: { cost_multiplier: null, settled: false },
      upstream: {
        kind: "new_api",
        label: "上游实扣",
        status: "partial",
        basis: "auto",
        covered_until: "2026-12-17T23:59:00Z",
      },
      allocations: [
        { user_id: 1, user_name: "Other user", consumption: "2.50", amount_fen: 10_000, share: "1", self_covered: false },
        { user_id: 2, user_name: "Viewer", consumption: "0.50", amount_fen: 0, share: "0", self_covered: false, upstream_amount: "0" },
      ],
    };

    await dom.render(<DetailDialog detail={{ snapshot }} currentCycle={value => value} onClose={vi.fn()} />);

    const allocation = dom.host!.querySelector<HTMLElement>(".allocation")!;
    const text = allocation.textContent ?? "";
    expect(text).toContain("分摊依据 上游实扣");
    expect(text).toContain("上游状态 部分按平均倍率估算");
    expect(text).toContain("上游覆盖至");
    for (const absent of ["已匹配", "未匹配本地", "仅在上游", "上游退款", "上游平均倍率", "undefined", "NaN"]) {
      expect(text).not.toContain(absent);
    }
    const rows = Array.from(allocation.querySelectorAll<HTMLElement>(".allocation-list > div"));
    expect(rows).toHaveLength(2);
    expect(rows[0].querySelector(".upstream-detail")).toBeNull();
    expect(rows[1].querySelector(".upstream-detail")?.textContent).toBe("本地 $0.50 · 上游实扣 $0.00 · 等效倍率 0×");
  });

  it("shows estimates for unmatched local usage and keeps existing filtering for cycles without an upstream source", async () => {
    const allocations = [
      { user_id: 1, user_name: "Matched user", consumption: "4.00", amount_fen: 6_000, share: "0.6", self_covered: false, upstream_amount: "0.5", estimated_amount: "0.1" },
      { user_id: 2, user_name: "Zero share user", consumption: "1.00", amount_fen: 0, share: "0", self_covered: false },
    ];
    const withUpstream: Calculation = {
      cycle,
      end: "2026-12-18T00:00:00Z",
      total_consumption: "5.00",
      record_count: 4,
      allocations,
      upstream: {
        kind: "sub2api_rate",
        label: "倍率估算",
        status: "partial",
        basis: "auto",
        covered_until: null,
        available: true,
        matched_count: 3,
        matched_local_amount: "3.5",
        matched_upstream_amount: "0.21",
        unmatched_local_count: 1,
        unmatched_local_amount: "0.5",
        upstream_only_count: 2,
        upstream_only_amount: "0.04",
        refund_amount: "0.012",
        ratio: "0.06",
      },
    };

    await dom.render(<Allocation value={withUpstream} />);
    let text = dom.host!.textContent ?? "";
    expect(text).toContain("分摊依据 倍率估算");
    expect(text).toContain("已匹配 3 条 · 本地 $3.50 → 倍率估算 $0.21");
    expect(text).toContain("未匹配本地（按平均倍率估算） 1 条 · $0.50");
    expect(text).toContain("仅在上游（不计入） 2 条 · $0.04");
    expect(text).toContain("上游退款 $0.012");
    expect(text).toContain("上游平均倍率 0.06×");
    expect(text).toContain("本地 $4.00 · 倍率估算 $0.50 · 估算 $0.10 · 等效倍率 0.15×");
    expect(text).toContain("Zero share user");
    // Snapshots computed before automatic discovery lack tool/refund/daily fields.
    for (const absent of ["工具调用", "按日倍率", "未含退款", "undefined", "NaN"]) {
      expect(text).not.toContain(absent);
    }

    await dom.render(<Allocation value={{ ...withUpstream, upstream: undefined }} />);
    text = dom.host!.textContent ?? "";
    expect(text).not.toContain("分摊依据");
    expect(text).not.toContain("等效倍率");
    expect(text).not.toContain("Zero share user");
  });

  it("shows tool-call fees, daily-rate matches and missing refunds, and excludes tool fees from the multiplier", async () => {
    const share = (
      userId: number,
      name: string,
      consumption: string,
      upstream: string,
      tool: string | null,
      toolCount?: number | null,
    ): Share => ({
      user_id: userId,
      user_name: name,
      consumption,
      amount_fen: 1_000 * userId,
      share: String(userId / 10),
      self_covered: false,
      upstream_amount: upstream,
      estimated_amount: "0",
      tool_amount: tool,
      ...(toolCount !== undefined ? { tool_count: toolCount } : {}),
    });
    const withTools: Calculation = {
      cycle,
      end: "2026-12-18T00:00:00Z",
      total_consumption: "6.00",
      record_count: 6,
      allocations: [
        share(1, "Tool user", "4.00", "0.80", "0.20", 2),
        share(2, "Plain user", "1.00", "0.15", "0", 0),
        share(3, "Old row user", "1.00", "0.15", null, null),
        // Rows computed before per-user tool_count existed only carry the amount.
        share(4, "Pre-count user", "1.00", "0.25", "0.10"),
      ],
      upstream: {
        kind: "new_api",
        label: "上游实扣",
        status: "ok",
        basis: "auto",
        covered_until: "2026-12-17T23:59:00Z",
        available: true,
        auth: "api_key",
        matched_count: 6,
        matched_local_amount: "6",
        matched_upstream_amount: "1.1",
        ratio: "0.15",
        tool_amount: "0.2",
        tool_count: 2,
        refunds_available: false,
        daily_matched_count: 0,
      },
    };

    await dom.render(<Allocation value={withTools} />);
    let text = dom.host!.textContent ?? "";
    expect(text).toContain("工具调用 2 笔，$0.20（计入发起人）");
    expect(text).not.toContain("按日倍率");
    expect(dom.host!.querySelector(".upstream-notice")?.textContent).toBe("此来源只取得消耗记录，未含退款");
    const details = Array.from(dom.host!.querySelectorAll(".upstream-detail")).map(el => el.textContent);
    expect(details).toEqual([
      "本地 $4.00 · 上游实扣 $0.80（含工具调用 2 笔 $0.20） · 等效倍率 0.15×",
      "本地 $1.00 · 上游实扣 $0.15 · 等效倍率 0.15×",
      "本地 $1.00 · 上游实扣 $0.15 · 等效倍率 0.15×",
      "本地 $1.00 · 上游实扣 $0.25（含工具调用 $0.10） · 等效倍率 0.15×",
    ]);

    await dom.render(
      <Allocation
        value={{
          ...withTools,
          upstream: {
            ...withTools.upstream!,
            kind: "sub2api_rate",
            label: "倍率估算",
            tool_amount: "0",
            tool_count: 0,
            // A rate source also reports api_key without refunds; that is not a consumption-log limit.
            auth: "api_key",
            refunds_available: false,
            daily_matched_count: 3,
          },
        }}
      />,
    );
    text = dom.host!.textContent ?? "";
    expect(text).toContain("按日倍率 3 笔");
    expect(text).not.toContain("工具调用 0");
    expect(text).not.toContain("未含退款");

    await dom.render(<Allocation value={{ ...withTools, upstream: { ...withTools.upstream!, auth: "access_token", refunds_available: true } }} />);
    expect(dom.host!.textContent).not.toContain("未含退款");

    await dom.render(<Allocation value={{ ...withTools, upstream: { ...withTools.upstream!, basis: "local", status: null } }} />);
    expect(dom.host!.textContent).not.toContain("未含退款");
  });

  it("separates attributed failed requests from upstream-only records and marks unused ones", async () => {
    const share = (userId: number, name: string, consumption: string, upstream: string, attributed: string, fen: number): Share => ({
      user_id: userId, user_name: name, consumption, amount_fen: fen, share: String(fen / 10_000), self_covered: false,
      upstream_amount: upstream, estimated_amount: "0", tool_amount: "0", tool_count: 0, attributed_amount: attributed,
    });
    const applied: Calculation = {
      cycle,
      end: "2026-12-18T00:00:00Z",
      total_consumption: "4.00",
      record_count: 1,
      allocations: [
        share(1, "Matched user", "4.00", "0.40", "0.10", 8_000),
        share(2, "Failed user", "0", "0", "0.10", 2_000),
      ],
      upstream: {
        kind: "new_api", label: "上游实扣", status: "ok", basis: "auto", covered_until: null, available: true,
        matched_count: 1, upstream_only_count: 3, upstream_only_amount: "0.30",
        attributed_count: 2, attributed_amount: "0.20", attributed_applied: true,
        context_count: 1, context_amount: "0.10", own_request_count: 4, own_request_amount: "0.05",
      },
    };
    const details = () => Array.from(dom.host!.querySelectorAll(".upstream-detail")).map(el => el.textContent);

    await dom.render(<Allocation value={applied} />);
    let text = dom.host!.textContent ?? "";
    expect(text).toContain("推定归属 2 条 · $0.20，其中按上下文 1 条 · $0.10");
    expect(text).toContain("仅在上游（不计入） 3 条 · $0.30");
    expect(text).toContain("Sub2Ops 检测（不计入） 4 条 · $0.05");
    expect(text).not.toContain("未采用");
    expect(details()).toEqual([
      "本地 $4.00 · 上游实扣 $0.40 · 推定归属 $0.10 · 等效倍率 0.1×",
      "本地 $0.00 · 上游实扣 $0.00 · 推定归属 $0.10",
    ]);

    // The fallback to local consumption keeps the user and says the amount is unused.
    await dom.render(
      <Allocation
        value={{
          ...applied,
          allocations: [share(1, "Local user", "4.00", "0", "0", 10_000), share(2, "Failed user", "0", "0", "0.20", 0)],
          upstream: { ...applied.upstream!, status: "no_match", matched_count: 0, attributed_applied: false },
        }}
      />,
    );
    text = dom.host!.textContent ?? "";
    expect(text).toContain("推定归属 2 条 · $0.20（未采用），其中按上下文 1 条 · $0.10");
    expect(text).toContain("Failed user");
    expect(details()).toEqual(["推定归属 $0.20（未采用）"]);
  });

  it("renders a local-basis cycle of a CSV-only source with null auth and null tool/daily fields", async () => {
    const local: Calculation = {
      cycle: { ...cycle, upstream_basis: "local" },
      end: "2026-12-18T00:00:00Z",
      total_consumption: "2.00",
      record_count: 2,
      allocations: [
        { user_id: 1, user_name: "Local user", consumption: "2.00", amount_fen: 10_000, share: "1", self_covered: false, upstream_amount: null, estimated_amount: null, tool_amount: null },
      ],
      upstream: {
        kind: "new_api",
        label: "上游实扣",
        status: null,
        basis: "local",
        covered_until: null,
        available: true,
        auth: null,
        tool_amount: null,
        tool_count: null,
        refunds_available: true,
        daily_matched_count: null,
      },
    };

    await dom.render(<Allocation value={local} />);
    const text = dom.host!.textContent ?? "";
    expect(text).toContain("分摊依据 本地消费比例（已手动切换）");
    expect(text).toContain("¥100.00");
    for (const absent of ["工具调用", "按日倍率", "未含退款", "等效倍率", "undefined", "null", "NaN"]) {
      expect(text).not.toContain(absent);
    }
  });
});

const pendingShare = (userId: number, name: string, consumption: string, upstream: string): Share => ({
  user_id: userId,
  user_name: name,
  consumption,
  amount_fen: null,
  share: null,
  pending: true,
  self_covered: false,
  upstream_amount: upstream,
  estimated_amount: null,
});

describe("pending shares of an upstream-blocked cycle", () => {
  it("shows 待定 for share and amount instead of zero and skips the equivalent multiplier", async () => {
    const blocked: Calculation = {
      cycle,
      end: "2026-12-18T00:00:00Z",
      total_consumption: "2.50",
      record_count: 5,
      can_settle: false,
      upstream: { kind: "new_api", label: "上游实扣", status: "blocked", basis: "auto", covered_until: null, available: true },
      allocations: [
        pendingShare(1, "Pending user", "2.50", "0.375"),
        pendingShare(2, "Pending idle", "0", "0"),
      ],
    };

    await dom.render(<Allocation value={blocked} />);
    const rows = Array.from(dom.host!.querySelectorAll<HTMLElement>(".allocation-list > div"));
    expect(rows.map(row => [row.children[1].textContent, row.children[2].textContent])).toEqual([
      ["待定", "待定"],
      ["待定", "待定"],
    ]);
    expect(rows[0].querySelector(".upstream-detail")?.textContent).toBe("本地 $2.50 · 上游实扣 $0.375");
    const text = dom.host!.textContent ?? "";
    expect(text).toContain("¥100.00");
    expect(text).not.toContain("¥0.00");
    expect(text).not.toContain("0.00%");
    expect(text).not.toContain("NaN");
  });

  it("shows 待定 in the account table instead of a zero estimate", async () => {
    const base: Account = {
      id: 468,
      name: "Blocked account",
      platform: "openai",
      kind: "paid",
      deleted: false,
      profile_version: 1,
      cycle,
      mine: pendingShare(9, "Viewer", "1.00", "0.15"),
      total_consumption: "1.00",
      record_count: 3,
      can_settle: false,
      creditor_name: "Admin",
    };
    const settled: Account = {
      ...base,
      id: 469,
      name: "Allocated account",
      cycle: { ...cycle, id: 30, account_id: 469 },
      mine: { user_id: 9, user_name: "Viewer", consumption: "1.00", amount_fen: 1_234, share: "0.5", self_covered: false },
    };

    await dom.render(
      <AccountsTable
        accounts={[base, settled]}
        isAdmin={false}
        syncError={null}
        hasActiveVendors={false}
        selected={[]}
        selectableCycleIds={[]}
        allVisibleSelected={false}
        onToggleAll={vi.fn()}
        onToggle={vi.fn()}
        onConfirmStart={vi.fn()}
        onUpgrade={vi.fn()}
        onEditCycle={vi.fn()}
        onSettle={vi.fn()}
        onDetail={vi.fn()}
      />,
    );
    const cells = (name: string) => {
      const row = Array.from(dom.host!.querySelectorAll("tbody tr")).find(value => value.textContent?.includes(name))!;
      return [
        row.querySelector('[data-label="我的占比"]')?.textContent,
        row.querySelector('[data-label="预计分摊"]')?.textContent,
      ];
    };
    expect(cells("Blocked account")).toEqual(["待定", "待定"]);
    expect(cells("Allocated account")).toEqual(["50.00%", "¥12.34"]);
  });
});
