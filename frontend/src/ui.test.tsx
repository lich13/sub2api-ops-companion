// @vitest-environment jsdom

import { describe, expect, it, vi } from "vitest";
import { DetailDialog } from "./DetailDialogs";
import { Allocation } from "./ui";
import { renderWithDialog } from "./test-utils";
import type { Calculation, Cycle } from "./types";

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

    await dom.render(<Allocation value={{ ...withUpstream, upstream: undefined }} />);
    text = dom.host!.textContent ?? "";
    expect(text).not.toContain("分摊依据");
    expect(text).not.toContain("等效倍率");
    expect(text).not.toContain("Zero share user");
  });
});
