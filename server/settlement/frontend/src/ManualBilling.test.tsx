// @vitest-environment jsdom

import { act } from "react";
import { describe, expect, it, vi } from "vitest";
import { SettleForm } from "./SettleForm";
import { VendorBillPanel } from "./VendorBillPanel";
import {
  advance,
  click,
  deferred,
  jsonResponse as response,
  renderWithDialog,
  setInputValue,
  setSelectValue,
} from "./test-utils";
import type {
  BillPreview,
  Calculation,
  Catalog,
  Cycle,
  Preview,
  VendorBillPreview,
  VendorPeriod,
} from "./types";

const dom = renderWithDialog();
const render = dom.render;

function button(text: string) {
  const value = Array.from(dom.host!.querySelectorAll<HTMLButtonElement>("button"))
    .find(element => element.textContent?.trim() === text);
  if (!value) throw new Error(`button not found: ${text}`);
  return value;
}

function optionalButton(text: string) {
  return Array.from(dom.host!.querySelectorAll<HTMLButtonElement>("button"))
    .find(element => element.textContent?.trim() === text);
}

function selectForLabel(text: string) {
  const label = Array.from(dom.host!.querySelectorAll("label"))
    .find(element => element.textContent?.includes(text));
  const select = label?.querySelector<HTMLSelectElement>("select");
  if (!select) throw new Error(`select not found for label: ${text}`);
  return select;
}

function rateInput(name: string) {
  const input = dom.host!.querySelector<HTMLInputElement>(`input[aria-label="${name} 补计倍率"]`);
  if (!input) throw new Error(`rate input not found: ${name}`);
  return input;
}

function checkbox(text: string) {
  const value = Array.from(dom.host!.querySelectorAll<HTMLInputElement>("input[type=checkbox]"))
    .find(input => input.closest("label")?.textContent?.includes(text));
  if (!value) throw new Error(`checkbox not found: ${text}`);
  return value;
}

function setFile(input: HTMLInputElement, name: string, text: string) {
  const file = { name, size: text.length, text: async () => text } as File;
  Object.defineProperty(input, "files", { configurable: true, value: [file] });
}

function cycle(overrides: Partial<Cycle> = {}): Cycle {
  return {
    id: 7,
    account_id: 101,
    name: "Synthetic account",
    cost_fen: 10_000,
    creditor_id: 1,
    start: "2026-09-01T00:00:00Z",
    end: null,
    status: "open",
    version: 3,
    settlement_id: null,
    cost_kind: "exact",
    cost_source: "upstream_bill",
    ...overrides,
  };
}

function secondCycle(overrides: Partial<Cycle> = {}): Cycle {
  return cycle({ id: 8, account_id: 102, name: "Second account", ...overrides });
}

function catalog(): Catalog {
  return {
    accounts: [
      { id: 101, name: "Synthetic account", platform: "claude", status: "active", deleted: false, created_at: "2026-01-01T00:00:00Z" },
      { id: 102, name: "Second account", platform: "claude", status: "active", deleted: false, created_at: "2026-01-01T00:00:00Z" },
    ],
    users: [{ id: 1, name: "Fixture Admin" }],
    coverage_from: "2026-01-01T00:00:00Z",
  };
}

function calculation(value: Cycle, overrides: Partial<Calculation> = {}): Calculation {
  return {
    cycle: value,
    end: "2026-10-01T00:00:00Z",
    total_consumption: "2.00",
    allocations: [],
    record_count: 2,
    can_settle: true,
    start_confirmed: true,
    ...overrides,
  };
}

function settlementPreview(value: Cycle, overrides: Partial<Calculation> = {}): Preview {
  return {
    id: "settlement-preview",
    expires_at: new Date(Date.now() + 120_000).toISOString(),
    cycles: [calculation(value, overrides)],
  };
}

function billPreview(overrides: Partial<BillPreview> = {}): BillPreview {
  return {
    id: "bill-preview",
    cost_fen: 10_000,
    total: "100.00",
    matched_amount: "100.00",
    unmatched_amount: "0",
    matched_count: 2,
    unmatched_count: 0,
    outside_count: 0,
    outside_amount: "0",
    local_unmatched_count: 0,
    record_count: 2,
    file_name: "usage.csv",
    end: "2026-10-01T00:00:00Z",
    version: 3,
    allocations: [],
    can_confirm: true,
    ...overrides,
  };
}

function vendorPeriod(overrides: Partial<VendorPeriod> = {}): VendorPeriod {
  return {
    id: 21,
    vendor_id: 5,
    name: "Synthetic provider",
    cost_fen: 20_000,
    creditor_id: 1,
    start: "2026-09-01T00:00:00Z",
    end: null,
    status: "open",
    start_confirmed: true,
    version: 4,
    members: [],
    ...overrides,
  };
}

function vendorPreview(overrides: Partial<VendorBillPreview> = {}): VendorBillPreview {
  return {
    ...billPreview({
      id: "vendor-bill-preview",
      cost_fen: 20_000,
      total: "200.00",
      matched_amount: "200.00",
      matched_count: 2,
      file_name: "usage.csv",
    }),
    bill_total_fen: 20_000,
    accounts: [
      { account_id: 101, cycle_id: 7, name: "Synthetic account", amount_fen: 10_000, total_consumption: "1.00", allocations: [] },
      { account_id: 102, cycle_id: 8, name: "Second account", amount_fen: 10_000, total_consumption: "1.00", allocations: [] },
    ],
    basis: "manual_supplement",
    coverage_warnings: [],
    ...overrides,
  };
}

describe("billing for an individual cycle", () => {
  it("settles the configured cost from local consumption without a CSV or multiplier", async () => {
    vi.useFakeTimers();
    const value = cycle({ cost_source: "manual" });
    const fetcher = vi.fn<typeof fetch>(async input => {
      if (String(input).endsWith("/previews")) return response(settlementPreview(value));
      return response({});
    });
    vi.stubGlobal("fetch", fetcher);

    await render(<SettleForm ids={[7]} cycles={[value]} catalog={catalog()} done={vi.fn()} close={vi.fn()} />);
    await advance(0);

    expect(dom.host!.querySelector('input[aria-label$="补计倍率"]')).toBeNull();
    expect(dom.host!.textContent).not.toContain("缺失请求补计");
    expect(button("确认结算").disabled).toBe(false);
    await click(button("确认结算"));

    expect(fetcher.mock.calls.some(([input]) => String(input).endsWith("/settlements"))).toBe(true);
    expect(fetcher.mock.calls.some(([input]) => String(input).endsWith("/bill-previews"))).toBe(false);
    expect(fetcher.mock.calls.some(([, init]) => init?.method === "PATCH")).toBe(false);
  });

  it("keeps an optional upstream bill free of manual multipliers", async () => {
    vi.useFakeTimers();
    vi.setSystemTime(new Date("2026-10-01T00:00:00.000Z"));
    const csv = "timestamp,cost\n2026-09-20T00:00:00Z,100\n";
    const fetcher = vi.fn<typeof fetch>(async input => {
      const path = String(input);
      if (path.endsWith("/previews")) return response(settlementPreview(cycle()));
      if (path.endsWith("/bill-previews")) return response(billPreview());
      return response({});
    });
    vi.stubGlobal("fetch", fetcher);

    await render(<SettleForm ids={[7]} cycles={[cycle()]} catalog={catalog()} done={vi.fn()} close={vi.fn()} />);
    await advance(0);
    expect(dom.host!.querySelector('input[aria-label$="补计倍率"]')).toBeNull();
    const fileInput = dom.host!.querySelector<HTMLInputElement>(".bill-import input[type=file]");
    if (!fileInput) throw new Error("bill CSV input not found");
    setFile(fileInput, "usage.csv", csv);
    await act(async () => {
      fileInput.dispatchEvent(new Event("change", { bubbles: true }));
      await Promise.resolve();
      await Promise.resolve();
      await Promise.resolve();
    });
    await click(button("账单预览"));

    const billCall = fetcher.mock.calls.find(([input]) => String(input).endsWith("/bill-previews"));
    const body = JSON.parse(String(billCall?.[1]?.body));
    expect(body).toMatchObject({ csv, file_name: "usage.csv" });
    expect(body).not.toHaveProperty("manual_basis");
  });

  it("returns a blocked legacy manual cycle to local consumption without changing its cost", async () => {
    vi.useFakeTimers();
    let value = cycle({ cost_source: "manual_bill", bill_allocation_mode: "matched_only" });
    let local = false;
    const fetcher = vi.fn<typeof fetch>(async (input, init) => {
      const path = String(input);
      if (path.endsWith("/previews")) return response(settlementPreview(value, { can_settle: local }));
      if (path.endsWith("/bill-previews")) return response(billPreview());
      if (path.endsWith("/cycles/7") && init?.method === "PATCH") {
        local = true;
        value = { ...value, cost_source: "manual", version: 4, bill_allocation_mode: "proportional" };
        return response({ id: 7, version: 4 });
      }
      return response({});
    });
    vi.stubGlobal("fetch", fetcher);

    await render(<SettleForm ids={[7]} cycles={[value]} catalog={catalog()} done={vi.fn()} close={vi.fn()} />);
    await advance(0);
    expect(button("确认结算").disabled).toBe(true);

    const fileInput = dom.host!.querySelector<HTMLInputElement>(".bill-import input[type=file]")!;
    setFile(fileInput, "unused.csv", "timestamp,cost\n2026-09-20T00:00:00Z,100\n");
    await act(async () => {
      fileInput.dispatchEvent(new Event("change", { bubbles: true }));
      await Promise.resolve();
    });
    expect(button("账单预览").disabled).toBe(false);
    await click(button("按本地消费比例分摊"));
    await advance(0);

    const reset = fetcher.mock.calls.find(([, init]) => init?.method === "PATCH");
    expect(JSON.parse(String(reset?.[1]?.body))).toMatchObject({
      account_id: 101, version: 3, cost: "100.00", creditor_id: 1,
      start: "2026-09-01T00:00:00Z", cost_source: "manual", cost_kind: "exact",
    });
    expect(button("确认结算").disabled).toBe(false);
    expect(button("账单预览").disabled).toBe(true);
    expect(dom.host!.querySelector(".bill-stats")).toBeNull();
    expect(dom.host!.querySelector('input[aria-label$="补计倍率"]')).toBeNull();
    expect(fetcher.mock.calls.some(([input]) => String(input).endsWith("/bill-previews"))).toBe(true);
    expect(fetcher.mock.calls.some(([input]) => String(input).endsWith("/bill-confirm"))).toBe(false);
    expect(fetcher.mock.calls.some(([input]) => String(input).endsWith("/settlements"))).toBe(false);
  });

  it("keeps settlement blocked when returning to local consumption is rejected", async () => {
    vi.useFakeTimers();
    const value = cycle({ cost_source: "manual_bill" });
    const fetcher = vi.fn<typeof fetch>(async (input, init) => {
      if (String(input).endsWith("/previews")) return response(settlementPreview(value, { can_settle: false }));
      if (init?.method === "PATCH") return response({ detail: "周期已更新，请刷新" }, 409);
      return response({});
    });
    vi.stubGlobal("fetch", fetcher);

    await render(<SettleForm ids={[7]} cycles={[value]} catalog={catalog()} done={vi.fn()} close={vi.fn()} />);
    await advance(0);
    await click(button("按本地消费比例分摊"));

    expect(dom.host!.textContent).toContain("周期已更新，请刷新");
    expect(button("确认结算").disabled).toBe(true);
    expect(fetcher.mock.calls.some(([input]) => String(input).endsWith("/settlements"))).toBe(false);
  });
});

describe("manual billing for a vendor group", () => {
  const alpha = cycle({ id: 7, account_id: 101, name: "Alpha" });
  const beta = secondCycle({ name: "Beta" });

  it("posts independent rates for each account in a local-only preview", async () => {
    const fetcher = vi.fn<typeof fetch>(async input => {
      if (String(input).endsWith("/bill-previews")) return response(vendorPreview({
        manual_basis: { source: "local_only", rates: [{ account_id: 101, rate: "1.25" }, { account_id: 102, rate: "0.5" }], ambiguous_usage_ids: [] },
        manual_summary: {
          source: "local_only",
          amount: "3.00",
          accounts: [
            { account_id: 101, rate: "1.25", request_count: 2, excluded_count: 0, local_amount: "2.00", amount: "2.50" },
            { account_id: 102, rate: "0.5", request_count: 1, excluded_count: 0, local_amount: "1.00", amount: "0.50" },
          ],
        },
      }));
      return response({});
    });
    vi.stubGlobal("fetch", fetcher);

    await render(<VendorBillPanel
      period={vendorPeriod()}
      cycles={[alpha, beta]}
      end="2026-10-01T00:00:00Z"
      onConfirmed={vi.fn(async () => {})}
    />);
    setSelectValue(selectForLabel("账单来源"), "local_only");
    setInputValue(rateInput("Alpha"), "1.25");
    setInputValue(rateInput("Beta"), "0.5");
    await click(button("账单预览"));

    const billCall = fetcher.mock.calls.find(([input]) => String(input).endsWith("/bill-previews"));
    const body = JSON.parse(String(billCall?.[1]?.body));
    expect(body.manual_basis.source).toBe("local_only");
    expect(body.manual_basis.rates).toEqual(expect.arrayContaining([
      { account_id: 101, rate: "1.25" },
      { account_id: 102, rate: "0.5" },
    ]));
    expect(body).not.toHaveProperty("csv");
    expect(body).not.toHaveProperty("file_name");
  });

  it("invalidates an old confirmation when a rate, source, or ambiguity selection changes, and supports select-all/clear", async () => {
    let billCalls = 0;
    const fetcher = vi.fn<typeof fetch>(async input => {
      if (String(input).endsWith("/bill-previews")) {
        billCalls += 1;
        return response(vendorPreview({
          id: `manual-preview-${billCalls}`,
          manual_basis: { source: "local_only", rates: [{ account_id: 101, rate: billCalls === 1 ? "1" : "2" }], ambiguous_usage_ids: [] },
          manual_summary: { source: "local_only", amount: `${billCalls}.00`, accounts: [] },
          local_unmatched: [
            { usage_id: 9001, account_id: 101, user_id: 1, created_at: "2026-09-20T00:00:00Z", model: "fixture-model", local_amount: "1.00", rate: "2", amount: "2.00", reason: "ambiguous" },
            { usage_id: 9002, account_id: 101, user_id: 1, created_at: "2026-09-20T00:00:01Z", model: "fixture-model", local_amount: "1.00", rate: "2", amount: "2.00", reason: "ambiguous" },
          ],
        }));
      }
      if (String(input).endsWith("/bill-confirm")) return response({});
      return response({});
    });
    vi.stubGlobal("fetch", fetcher);

    await render(<VendorBillPanel
      period={vendorPeriod()}
      cycles={[alpha]}
      end="2026-10-01T00:00:00Z"
      onConfirmed={vi.fn(async () => {})}
    />);
    setSelectValue(selectForLabel("账单来源"), "local_only");
    setInputValue(rateInput("Alpha"), "1");
    await click(button("账单预览"));
    expect(optionalButton("确认分摊依据")?.disabled).toBe(false);

    setInputValue(rateInput("Alpha"), "2");
    expect(optionalButton("确认分摊依据")).toBeUndefined();

    await click(button("账单预览"));
    setSelectValue(selectForLabel("账单来源"), "upstream");
    expect(optionalButton("确认分摊依据")).toBeUndefined();

    setSelectValue(selectForLabel("账单来源"), "local_only");
    await click(button("账单预览"));
    await click(button("全选"));
    expect(dom.host!.querySelector<HTMLInputElement>('input[aria-label="补计请求 9001"]')?.checked).toBe(true);
    expect(dom.host!.querySelector<HTMLInputElement>('input[aria-label="补计请求 9002"]')?.checked).toBe(true);
    expect(optionalButton("确认分摊依据")).toBeUndefined();
    await click(button("清空"));
    expect(dom.host!.querySelector<HTMLInputElement>('input[aria-label="补计请求 9001"]')?.checked).toBe(false);
    expect(fetcher.mock.calls.filter(([input]) => String(input).endsWith("/bill-confirm"))).toHaveLength(0);
  });

  it("activates upstream supplement directly from rate input without a separate toggle checkbox and keeps drafts across refresh", async () => {
    const fetcher = vi.fn<typeof fetch>(async input => String(input).endsWith("/bill-previews") ? response(vendorPreview()) : response({}));
    vi.stubGlobal("fetch", fetcher);
    const props = {
      period: vendorPeriod(),
      cycles: [alpha],
      end: "2026-10-01T00:00:00Z",
      onConfirmed: vi.fn(async () => {}),
    };

    await render(<VendorBillPanel {...props} />);
    expect(dom.host!.textContent).not.toContain("缺失请求补计");
    setInputValue(rateInput("Alpha"), "1.75");
    const fileInput = dom.host!.querySelector<HTMLInputElement>(".vendor-bill input[type=file]");
    if (!fileInput) throw new Error("vendor CSV input not found");
    setFile(fileInput, "draft.csv", "timestamp,cost\n2026-09-20T00:00:00Z,100\n");
    await act(async () => {
      fileInput.dispatchEvent(new Event("change", { bubbles: true }));
      await Promise.resolve();
      await Promise.resolve();
      await Promise.resolve();
    });

    await render(<VendorBillPanel {...props} cycles={[...props.cycles]} period={{ ...props.period }} />);
    expect(rateInput("Alpha").value).toBe("1.75");
    expect(dom.host!.querySelector<HTMLInputElement>(".vendor-bill input[type=file]")?.files?.[0]?.name).toBe("draft.csv");
    await click(button("账单预览"));
    const billCall = fetcher.mock.calls.find(([input]) => String(input).endsWith("/bill-previews"));
    expect(JSON.parse(String(billCall?.[1]?.body)).manual_basis).toEqual({
      source: "upstream",
      rates: [{ account_id: 101, rate: "1.75" }],
      ambiguous_usage_ids: [],
    });
  });

  it("preserves confirmed ambiguity choices on reopen and only resets them when the cutoff window changes", async () => {
    const fetcher = vi.fn<typeof fetch>(async input => String(input).endsWith("/bill-previews") ? response(vendorPreview()) : response({}));
    vi.stubGlobal("fetch", fetcher);
    const props = {
      period: vendorPeriod({ bill_import_id: 4, manual_basis: { source: "upstream", rates: [{ account_id: 101, rate: "0.5" }], ambiguous_usage_ids: [9001] } }),
      cycles: [alpha], end: "2026-10-01T00:00:00Z", onConfirmed: vi.fn(async () => {}),
    };
    await render(<VendorBillPanel {...props} />);
    await click(button("沿用已导入账单"));
    let calls = fetcher.mock.calls.filter(([input]) => String(input).endsWith("/bill-previews"));
    expect(JSON.parse(String(calls[0][1]?.body)).manual_basis.ambiguous_usage_ids).toEqual([9001]);
    await render(<VendorBillPanel {...props} end="2026-10-02T00:00:00Z" />);
    await click(button("沿用已导入账单"));
    calls = fetcher.mock.calls.filter(([input]) => String(input).endsWith("/bill-previews"));
    expect(JSON.parse(String(calls[1][1]?.body)).manual_basis.ambiguous_usage_ids).toEqual([]);
  });

  it("ignores stale preview errors and results after a newer manual request", async () => {
    const staleResult = deferred<Response>();
    const staleError = deferred<Response>();
    let billCalls = 0;
    const fetcher = vi.fn<typeof fetch>(async input => {
      if (String(input).endsWith("/bill-previews")) {
        billCalls += 1;
        if (billCalls === 1) return staleResult.promise;
        if (billCalls === 2) return staleError.promise;
        return response(vendorPreview({ id: "new-preview", manual_summary: { source: "local_only", amount: "2.00", accounts: [] } }));
      }
      return response({});
    });
    vi.stubGlobal("fetch", fetcher);

    await render(<VendorBillPanel
      period={vendorPeriod()}
      cycles={[alpha]}
      end="2026-10-01T00:00:00Z"
      onConfirmed={vi.fn(async () => {})}
    />);
    setSelectValue(selectForLabel("账单来源"), "local_only");
    setInputValue(rateInput("Alpha"), "1");
    await click(button("账单预览"));

    setInputValue(rateInput("Alpha"), "2");
    await act(async () => {
      staleResult.resolve(response(vendorPreview({ id: "stale-preview", manual_summary: { source: "local_only", amount: "1.00", accounts: [] } })));
      await Promise.resolve();
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(optionalButton("确认分摊依据")).toBeUndefined();

    await click(button("账单预览"));
    setInputValue(rateInput("Alpha"), "3");
    await act(async () => {
      staleError.reject(new Error("stale fixture failure"));
      await Promise.resolve();
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(dom.host!.textContent).not.toContain("stale fixture failure");

    await click(button("账单预览"));
    expect(dom.host!.textContent).toContain("¥2.00");
    expect(dom.host!.textContent).not.toContain("stale fixture failure");
  });

  it("drops checked ambiguous requests for an account when its supplement rate is cleared", async () => {
    const fetcher = vi.fn<typeof fetch>(async input => {
      if (String(input).endsWith("/bill-previews")) {
        return response(vendorPreview({
          local_unmatched: [
            { usage_id: 9001, account_id: 101, user_id: 1, created_at: "2026-09-20T00:00:00Z", model: "fixture-model", local_amount: "1.00", rate: "0.5", amount: "0.50", reason: "ambiguous" },
            { usage_id: 9002, account_id: 102, user_id: 1, created_at: "2026-09-20T00:00:01Z", model: "fixture-model", local_amount: "1.00", rate: "0.2", amount: "0.20", reason: "ambiguous" },
          ],
        }));
      }
      return response({});
    });
    vi.stubGlobal("fetch", fetcher);

    await render(<VendorBillPanel
      period={vendorPeriod()}
      cycles={[alpha, beta]}
      end="2026-10-01T00:00:00Z"
      onConfirmed={vi.fn(async () => {})}
    />);
    setSelectValue(selectForLabel("账单来源"), "local_only");
    setInputValue(rateInput("Alpha"), "0.5");
    setInputValue(rateInput("Beta"), "0.2");
    await click(button("账单预览"));
    expect(dom.host!.querySelector(".manual-ambiguous > summary > svg")).not.toBeNull();
    await click(button("全选"));
    expect(dom.host!.querySelector<HTMLInputElement>('input[aria-label="补计请求 9001"]')?.checked).toBe(true);
    expect(dom.host!.querySelector<HTMLInputElement>('input[aria-label="补计请求 9002"]')?.checked).toBe(true);

    setInputValue(rateInput("Alpha"), "");
    expect(dom.host!.querySelector<HTMLInputElement>('input[aria-label="补计请求 9001"]')?.checked).toBe(false);
    expect(dom.host!.querySelector<HTMLInputElement>('input[aria-label="补计请求 9002"]')?.checked).toBe(true);

    await click(button("账单预览"));
    const calls = fetcher.mock.calls.filter(([input]) => String(input).endsWith("/bill-previews"));
    const lastBody = JSON.parse(String(calls[calls.length - 1][1]?.body));
    expect(lastBody.manual_basis).toEqual({
      source: "local_only",
      rates: [{ account_id: 102, rate: "0.2" }],
      ambiguous_usage_ids: [9002],
    });
  });
});
