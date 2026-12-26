// @vitest-environment jsdom
import { describe, expect, it } from "vitest";
import { testCycle } from "../accounts/testContext";
import { renderRoot } from "../test-utils";
import type { Calculation, Share, UpstreamSummary } from "../types";
import { Allocation } from "./Allocation";

const dom = renderRoot();
const share = (overrides: Partial<Share> = {}): Share => ({
  user_id: 1,
  user_name: "Alice",
  consumption: "10",
  amount_fen: 3_000,
  share: "0.6",
  self_covered: false,
  ...overrides,
});
const calculation = (overrides: Partial<Calculation> = {}): Calculation => ({
  cycle: testCycle(),
  end: "2026-10-01T00:00:00Z",
  total_consumption: "16.5",
  record_count: 1234,
  allocations: [share()],
  display: { cost_multiplier: "3.03", settled: false },
  ...overrides,
});
const upstream: UpstreamSummary = {
  kind: "new_api",
  label: "示例上游",
  status: "partial",
  basis: "auto",
  matched_count: 90,
  matched_local_amount: "14",
  matched_upstream_amount: "11.2",
  unmatched_local_count: 3,
  unmatched_local_amount: "2.5",
  upstream_only_count: 2,
  upstream_only_amount: "0.4",
  refund_amount: "0.5",
  ratio: "0.8",
  auth: "api_key",
  tool_count: 4,
  tool_amount: "0.04",
};
const text = () => dom.host!.textContent!;
const rows = () =>
  [...dom.host!.querySelectorAll(".allocation-rows > li")].map(
    (node) => node.textContent,
  );

describe("allocation", () => {
  it("shows the cost, the multiplier and everyone who owes something", async () => {
    await dom.render(
      <Allocation
        busy
        value={calculation({
          allocations: [
            share({ self_covered: true }),
            share({
              user_id: 2,
              user_name: "Bob",
              amount_fen: null,
              share: null,
              pending: true,
            }),
            share({
              user_id: 3,
              user_name: "Carol",
              amount_fen: 0,
              share: "0",
            }),
          ],
        })}
      />,
    );
    expect(text()).toContain("¥50.00");
    expect(text()).toContain("周期总消费$16.50");
    expect(text()).toContain("调用1,234");
    expect(text()).toContain("预估倍率3.03×");
    expect(rows()).toEqual(["Alice自行承担60.00%¥30.00", "Bob待定待定"]);
    expect(dom.host!.querySelector('[aria-busy="true"]')).not.toBeNull();
  });

  it("explains an upstream basis and how each share follows from it", async () => {
    await dom.render(
      <Allocation
        value={calculation({
          upstream,
          allocations: [
            share({
              upstream_amount: "8.04",
              estimated_amount: "1",
              tool_amount: "0.04",
              tool_count: 4,
            }),
            // Fully refunded upstream: owes nothing, but stays on the list.
            share({
              user_id: 3,
              user_name: "Carol",
              amount_fen: 0,
              share: "0",
              consumption: "2",
              upstream_amount: "0",
            }),
          ],
        })}
      />,
    );
    for (const part of [
      "分摊依据示例上游",
      "上游状态部分按平均倍率估算",
      "已匹配90 条 · 本地 $14.00 → 示例上游 $11.20",
      "未匹配本地（按平均倍率估算）3 条 · $2.50",
      "仅在上游（不计入）2 条 · $0.40",
      "工具调用（计入发起人）4 笔 · $0.04",
      "上游退款$0.50",
      "此来源只取得消耗记录，未含退款",
    ])
      expect(text()).toContain(part);
    expect(rows()).toEqual([
      "Alice60.00%¥30.00本地 $10.00 · 示例上游 $8.04（含工具调用 4 笔 $0.04） · 估算 $1.00 · 等效倍率 0.9×",
      "Carol0.00%¥0.00本地 $2.00 · 示例上游 $0.00 · 等效倍率 0×",
    ]);
    expect(text()).not.toContain("推定归属");

    // Without upstream coverage the shares follow local consumption.
    await dom.render(
      <Allocation
        value={calculation({
          upstream: { ...upstream, status: "no_match" },
          allocations: [share({ upstream_amount: "1" })],
        })}
      />,
    );
    expect(text()).toContain("分摊依据本地消费比例");
    expect(text()).toContain("上游无覆盖，按本地消费比例分摊");
    expect(rows()).toEqual(["Alice60.00%¥30.00"]);
  });

  it("lists what requests without a local record cost upstream, and whether the split uses it", async () => {
    const attributed = {
      ...upstream,
      attributed_count: 3,
      attributed_amount: "0.75",
      attributed_applied: true,
      context_count: 1,
      context_amount: "0.25",
      own_request_count: 4,
      own_request_amount: "0.05",
    };
    const allocations = [
      share({
        upstream_amount: "8",
        estimated_amount: "1",
        attributed_amount: "0.5",
      }),
      // Nothing but a failed request of their own.
      share({
        user_id: 2,
        user_name: "Bob",
        consumption: "0",
        amount_fen: 0,
        share: "0",
        upstream_amount: "0",
        attributed_amount: "0.25",
      }),
      share({
        user_id: 3,
        user_name: "Carol",
        consumption: "0",
        amount_fen: 0,
        share: "0",
        attributed_amount: "0",
      }),
    ];
    await dom.render(
      <Allocation value={calculation({ upstream: attributed, allocations })} />,
    );
    expect(text()).toContain(
      "推定归属3 条 · $0.75，其中按上下文 1 条 · $0.25仅在上游（不计入）2 条 · $0.40Sub2Ops 检测（不计入）4 条 · $0.05",
    );
    expect(rows()).toEqual([
      "Alice60.00%¥30.00本地 $10.00 · 示例上游 $8.00 · 估算 $1.00 · 推定归属 $0.50 · 等效倍率 0.9×",
      "Bob0.00%¥0.00本地 $0.00 · 示例上游 $0.00 · 推定归属 $0.25",
    ]);

    await dom.render(
      <Allocation
        value={calculation({
          upstream: {
            ...attributed,
            status: "no_match",
            attributed_applied: false,
          },
          allocations,
        })}
      />,
    );
    expect(text()).toContain(
      "推定归属3 条 · $0.75（未采用），其中按上下文 1 条 · $0.25",
    );
    expect(rows()).toEqual([
      "Alice60.00%¥30.00推定归属 $0.50（未采用）",
      "Bob0.00%¥0.00推定归属 $0.25（未采用）",
    ]);
  });

  it("shows a bill instead of the upstream basis, and neither for a group member", async () => {
    const bill = {
      allocation_mode: "matched_only" as const,
      billable_cost_fen: 4_200,
      upstream_total_fen: 4_800,
      matched_count: 5,
      unmatched_count: 2,
      unmatched_amount: "0.001",
      manual_summary: {
        source: "upstream" as const,
        amount: "1.5",
        accounts: [],
      },
    };
    await dom.render(<Allocation value={calculation({ bill, upstream })} />);
    for (const part of [
      "分摊依据精准匹配",
      "上游总扣费¥48.00",
      "手动补计¥1.50",
      "本次计费¥42.00",
      "已匹配5 条",
      "未匹配不计费2 条 · 不足 ¥0.01",
    ])
      expect(text()).toContain(part);
    expect(text()).not.toContain("示例上游");

    await dom.render(
      <Allocation
        value={calculation({
          bill,
          upstream,
          allocation_pending: true,
          vendor_period: {
            id: 1,
            vendor_id: 1,
            name: "组",
            cost_fen: 1,
            creditor_id: 1,
            start: "2026-09-01T00:00:00Z",
            end: null,
            start_confirmed: true,
            version: 1,
          },
        })}
      />,
    );
    expect(text()).toContain("待账单拆分");
    expect(text()).not.toContain("分摊依据");
  });

  it("shows a fixed expense by its date", async () => {
    await dom.render(
      <Allocation
        value={{
          source_type: "fixed_expense",
          expense: {
            id: 1,
            name: "服务器",
            cost_fen: 9_900,
            incurred_on: "2026-09-08",
            creditor_id: 1,
            allocation_mode: "equal",
            version: 1,
          },
          allocations: [share({ amount_fen: 4_950, share: "0.5" })],
        }}
      />,
    );
    expect(text()).toBe("服务器2026-09-08¥99.00Alice50.00%¥49.50");
  });
});
