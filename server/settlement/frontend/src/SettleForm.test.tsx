// @vitest-environment jsdom

import { act, type ComponentProps } from "react";
import { describe, expect, it, vi } from "vitest";
import { SettleForm } from "./SettleForm";
import { StartConfirmation } from "./StartConfirmation";
import {
  advance,
  click,
  deferred,
  jsonResponse as response,
  renderWithDialog,
  setInputValue,
  setSelectValue,
} from "./test-utils";
import type { Calculation, Catalog, Cycle, Preview, Share, UpstreamSummary, VendorPeriod } from "./types";

const dom = renderWithDialog();
const render = dom.render;

function button(text: string) {
  const found = Array.from(dom.host!.querySelectorAll("button"))
    .find(element => element.textContent?.trim() === text);
  if (!found) throw new Error(`button not found: ${text}`);
  return found;
}

function inputForLabel(labelText: string) {
  const label = Array.from(dom.host!.querySelectorAll("label"))
    .find(element => element.textContent?.includes(labelText));
  const input = label?.querySelector("input");
  if (!input) throw new Error(`input not found for label: ${labelText}`);
  return input as HTMLInputElement;
}

function selectForLabel(labelText: string) {
  const label = Array.from(dom.host!.querySelectorAll("label"))
    .find(element => element.textContent?.includes(labelText));
  const select = label?.querySelector<HTMLSelectElement>("select");
  if (!select) throw new Error(`select not found for label: ${labelText}`);
  return select;
}

const catalog: Catalog = {
  accounts: [],
  users: [{ id: 1, name: "Alice" }, { id: 2, name: "Bob" }],
  coverage_from: "2026-01-01T00:00:00Z",
};

function cycle(overrides: Partial<Cycle> = {}): Cycle {
  return {
    id: 7,
    account_id: 1,
    name: "Shared account",
    cost_fen: 5_000,
    creditor_id: 1,
    start: "2026-09-01T00:00:00Z",
    end: null,
    status: "open",
    version: 1,
    settlement_id: null,
    cost_kind: "exact",
    ...overrides,
  };
}

function groupCycle(id: number, accountId: number, overrides: Partial<Cycle> = {}): Cycle {
  return cycle({
    id,
    account_id: accountId,
    name: `Group account ${accountId}`,
    cost_fen: 12_345,
    vendor_id: 9,
    vendor_period_id: 55,
    ...overrides,
  });
}

function groupPeriod(members: Cycle[], overrides: Partial<VendorPeriod> = {}): VendorPeriod {
  return {
    id: 55,
    vendor_id: 9,
    name: "Shared provider",
    cost_fen: 12_345,
    creditor_id: 1,
    start: "2026-09-01T00:00:00Z",
    end: null,
    status: "open",
    start_confirmed: true,
    version: 4,
    members,
    ...overrides,
  };
}

function groupPreview(period: VendorPeriod, members: Cycle[], id: string): Preview {
  return {
    id,
    expires_at: new Date(Date.now() + 120_000).toISOString(),
    cycles: members.map(member => calculation(member, { vendor_period: period })),
  };
}

function calculation(value: Cycle, overrides: Partial<Calculation> = {}): Calculation {
  return {
    cycle: value,
    end: "2026-10-01T00:00:00Z",
    total_consumption: "1.25",
    allocations: [],
    record_count: 3,
    can_settle: true,
    start_confirmed: true,
    ...overrides,
  };
}

function preview(value: Cycle, id: string): Preview {
  return {
    id,
    expires_at: new Date(Date.now() + 120_000).toISOString(),
    cycles: [calculation(value)],
  };
}

function formProps(overrides: Partial<ComponentProps<typeof SettleForm>> = {}): ComponentProps<typeof SettleForm> {
  return {
    ids: [7],
    cycles: [cycle()],
    catalog,
    done: vi.fn(),
    close: vi.fn(),
    ...overrides,
  };
}

function checkbox(labelText: string) {
  const found = Array.from(dom.host!.querySelectorAll<HTMLInputElement>("input[type=checkbox]"))
    .find(input => input.closest("label")?.textContent?.includes(labelText));
  if (!found) throw new Error(`checkbox not found: ${labelText}`);
  return found;
}

describe("SettleForm preview integration", () => {
  it("keeps an edited renewal draft when a newer preview arrives", async () => {
    vi.useFakeTimers();
    vi.setSystemTime(new Date("2026-10-01T00:00:00.000Z"));
    let previewCalls = 0;
    const fetcher = vi.fn<typeof fetch>(async input => {
      if (String(input).endsWith("/previews")) {
        previewCalls += 1;
        const version = previewCalls;
        return response(preview(cycle({ version, cost_fen: version === 1 ? 7_100 : 7_500 }), `preview-${version}`));
      }
      return response({});
    });
    vi.stubGlobal("fetch", fetcher);
    const props = formProps();

    await render(<SettleForm {...props} />);
    await advance(0);

    expect(previewCalls).toBe(1);
    const renewalToggle = checkbox("结算后续期");
    expect(renewalToggle.checked).toBe(false);
    await act(async () => {
      renewalToggle.click();
      await Promise.resolve();
    });
    const renewalCost = Array.from(dom.host!.querySelectorAll<HTMLInputElement>("input"))
      .find(input => input.closest("label")?.textContent?.includes("新周期成本（元）"));
    expect(renewalCost?.value).toBe("71.00");
    expect(renewalToggle.checked).toBe(true);

    setInputValue(renewalCost!, "66.60");
    expect(renewalCost!.value).toBe("66.60");
    await render(<SettleForm {...props} cycles={[cycle({ version: 2 })]} />);
    await advance(0);

    expect(previewCalls).toBe(2);
    const updatedRenewalCost = Array.from(dom.host!.querySelectorAll<HTMLInputElement>("input"))
      .find(input => input.closest("label")?.textContent?.includes("新周期成本（元）"));
    expect(updatedRenewalCost?.value).toBe("66.60");
  });

  it("uses one group renewal control for two members and preserves the edited group draft", async () => {
    vi.useFakeTimers();
    vi.setSystemTime(new Date("2026-10-01T00:00:00.000Z"));
    const initialMembers = [groupCycle(101, 1001), groupCycle(102, 1002)];
    const initialPeriod = groupPeriod(initialMembers);
    let previewCalls = 0;
    const fetcher = vi.fn<typeof fetch>(async input => {
      if (String(input).endsWith("/previews")) {
        previewCalls += 1;
        const members = initialMembers.map(member => ({ ...member, version: previewCalls }));
        const period = groupPeriod(members, {
          cost_fen: previewCalls === 1 ? 12_345 : 23_456,
          version: initialPeriod.version + previewCalls,
          members,
        });
        return response(groupPreview(period, members, `group-preview-${previewCalls}`));
      }
      return response({});
    });
    vi.stubGlobal("fetch", fetcher);
    const props = formProps({
      ids: initialMembers.map(member => member.id),
      cycles: initialMembers,
      vendorPeriods: [initialPeriod],
    });

    await render(<SettleForm {...props} />);
    await advance(0);

    expect(previewCalls).toBe(1);
    const groupRenewalLabels = Array.from(dom.host!.querySelectorAll("label"))
      .filter(label => label.textContent?.trim() === "结算后整组续费");
    expect(groupRenewalLabels).toHaveLength(1);
    const groupRenewalInput = groupRenewalLabels[0].querySelector("input") as HTMLInputElement;
    expect(groupRenewalInput.checked).toBe(false);
    await act(async () => {
      groupRenewalInput.click();
      await Promise.resolve();
    });
    expect(groupRenewalInput.checked).toBe(true);
    expect(Array.from(dom.host!.querySelectorAll("label"))
      .filter(label => label.textContent?.trim() === "结算后续期")).toHaveLength(0);
    expect(inputForLabel("下期组成本（元）").value).toBe("123.45");

    setInputValue(inputForLabel("下期组成本（元）"), "99.99");
    const updatedMembers = initialMembers.map(member => ({ ...member, version: 2 }));
    const updatedPeriod = groupPeriod(updatedMembers, { version: initialPeriod.version + 1 });
    await render(<SettleForm {...props} cycles={updatedMembers} vendorPeriods={[updatedPeriod]} />);
    await advance(0);

    expect(previewCalls).toBe(2);
    expect(inputForLabel("下期组成本（元）").value).toBe("99.99");
  });

  it("submits one vendor renewal for the whole group without member cycle ids", async () => {
    vi.useFakeTimers();
    vi.setSystemTime(new Date("2026-10-01T00:00:00.000Z"));
    const members = [groupCycle(201, 2001, { vendor_period_id: 66 }), groupCycle(202, 2002, { vendor_period_id: 66 })];
    const period = groupPeriod(members, { id: 66, cost_fen: 23_456, version: 8 });
    const fetcher = vi.fn<typeof fetch>(async input => {
      const path = String(input);
      if (path.endsWith("/previews")) return response(groupPreview(period, members, "group-settle-preview"));
      if (path.endsWith("/settlements")) return response({});
      return response({});
    });
    vi.stubGlobal("fetch", fetcher);

    await render(<SettleForm {...formProps({
      ids: members.map(member => member.id),
      cycles: members,
      vendorPeriods: [period],
    })} />);
    await advance(0);
    const groupRenewal = checkbox("结算后整组续费");
    expect(groupRenewal.checked).toBe(false);
    await act(async () => {
      groupRenewal.click();
      await Promise.resolve();
    });
    expect(groupRenewal.checked).toBe(true);

    await click(button("确认结算"));
    const settlementCall = fetcher.mock.calls.find(([input]) => String(input).endsWith("/settlements"));
    const payload = JSON.parse(String(settlementCall?.[1]?.body));
    expect(payload).toMatchObject({
      preview_id: "group-settle-preview",
      renewals: [],
      vendor_renewals: [{ period_id: 66, version: 8, cost: "234.56", creditor_id: 1 }],
    });
    expect(payload).not.toHaveProperty("cycle_ids");
    expect(payload.vendor_renewals[0]).not.toHaveProperty("cycle_ids");
  });

  it("blocks an empty group renewal when every member is deleted", async () => {
    vi.useFakeTimers();
    vi.setSystemTime(new Date("2026-10-01T00:00:00.000Z"));
    const members = [
      groupCycle(301, 3001, { account_deleted: true, vendor_period_id: 77 }),
      groupCycle(302, 3002, { account_deleted: true, vendor_period_id: 77 }),
    ];
    const period = groupPeriod(members, { id: 77, version: 9 });
    const fetcher = vi.fn<typeof fetch>(async input => {
      if (String(input).endsWith("/previews")) return response(groupPreview(period, members, "group-deleted-preview"));
      return response({});
    });
    vi.stubGlobal("fetch", fetcher);

    await render(<SettleForm {...formProps({
      ids: members.map(member => member.id),
      cycles: members,
      vendorPeriods: [period],
    })} />);
    await advance(0);
    const groupRenewal = checkbox("结算后整组续费");
    expect(groupRenewal.checked).toBe(false);
    await act(async () => {
      groupRenewal.click();
      await Promise.resolve();
    });
    expect(groupRenewal.checked).toBe(true);

    await click(button("确认结算"));
    expect(fetcher.mock.calls.some(([input]) => String(input).endsWith("/settlements"))).toBe(false);
    expect(dom.host!.textContent).toContain("没有可续费成员，请取消整组续费");
  });

  it("keeps renewal and bill-import drafts when the open cycle is renamed", async () => {
    vi.useFakeTimers();
    vi.setSystemTime(new Date("2026-10-01T00:00:00.000Z"));
    const cycleValue = cycle({ cost_source: "upstream_bill", bill_import_id: 33, cost_kind: "estimated" });
    const csv = "timestamp,cost\n2026-09-20T00:00:00Z,1.25\n";
    let previewCalls = 0;
    const fetcher = vi.fn<typeof fetch>(async input => {
      const path = String(input);
      if (path.endsWith("/previews")) {
        previewCalls += 1;
        return response(preview(cycle({ ...cycleValue, version: previewCalls }), `rename-preview-${previewCalls}`));
      }
      if (path.endsWith("/bill-previews")) return response({
        allocation_mode: "proportional",
        id: "bill-draft-preview",
        cost_fen: 5_000,
        billable_cost_fen: 5_000,
        total: "50.00",
        matched_amount: "50.00",
        unmatched_amount: "0",
        matched_count: 1,
        unmatched_count: 0,
        outside_count: 0,
        outside_amount: "0",
        local_unmatched_count: 0,
        record_count: 1,
        file_name: "draft.csv",
        end: "2026-10-01T00:00:00Z",
        version: 1,
        allocations: [],
        can_confirm: true,
      });
      return response({});
    });
    vi.stubGlobal("fetch", fetcher);
    const initialProps = formProps({ cycles: [cycleValue] });

    await render(<SettleForm {...initialProps} />);
    await advance(0);
    await act(async () => {
      checkbox("结算后续期").click();
      await Promise.resolve();
    });
    const renewal = inputForLabel("新周期成本（元）");
    setInputValue(renewal, "66.60");

    const fileInput = dom.host!.querySelector<HTMLInputElement>(".bill-import input[type=file]");
    if (!fileInput) throw new Error("bill import file input not found");
    const file = { name: "draft.csv", size: csv.length, text: async () => csv } as File;
    Object.defineProperty(fileInput, "files", { configurable: true, value: [file] });
    await act(async () => {
      fileInput.dispatchEvent(new Event("change", { bubbles: true }));
      await Promise.resolve();
      await Promise.resolve();
      await Promise.resolve();
      await Promise.resolve();
    });

    const renamedCycle = { ...cycleValue, name: "Renamed billing account" };
    const renamedCatalog: Catalog = {
      ...catalog,
      accounts: [{ id: 1, name: "Renamed billing account", platform: "claude", status: "active", deleted: false, created_at: "2026-01-01T00:00:00Z" }],
    };
    await render(<SettleForm {...initialProps} cycles={[renamedCycle]} catalog={renamedCatalog} />);
    await advance(0);

    expect(dom.host!.textContent).toContain("Renamed billing account");
    expect(inputForLabel("新周期成本（元）").value).toBe("66.60");
    const importButton = Array.from(dom.host!.querySelectorAll<HTMLButtonElement>(".bill-import button"))
      .find(value => value.textContent?.trim() === "账单预览");
    expect(importButton?.disabled).toBe(false);
    if (!importButton) throw new Error("bill preview button not found");
    await click(importButton as HTMLButtonElement);
    const importCall = fetcher.mock.calls.find(([input]) => String(input).endsWith("/bill-previews"));
    expect(JSON.parse(String(importCall?.[1]?.body))).toMatchObject({ csv, file_name: "draft.csv" });
    expect(previewCalls).toBe(1);
  });

  it("renders multiplier metadata with its status and preserves backend precision", async () => {
    vi.useFakeTimers();
    vi.setSystemTime(new Date("2026-10-01T00:00:00.000Z"));
    let previewCalls = 0;
    const fetcher = vi.fn<typeof fetch>(async input => {
      if (String(input).endsWith("/previews")) {
        previewCalls += 1;
        const value = cycle({ version: previewCalls });
        const metadata = previewCalls === 1
          ? { cost_multiplier: "0.1367", settled: false }
          : previewCalls === 2
            ? { cost_multiplier: "<0.0001", settled: true }
            : { cost_multiplier: null, settled: false };
        const result = preview(value, `multiplier-preview-${previewCalls}`);
        return response({
          ...result,
          cycles: [{ ...calculation(value), display: metadata }],
        });
      }
      return response({});
    });
    vi.stubGlobal("fetch", fetcher);
    const props = formProps();

    await render(<SettleForm {...props} />);
    await advance(0);
    expect(dom.host!.textContent).toContain("预估倍率");
    expect(dom.host!.textContent).toContain("0.1367×");

    await render(<SettleForm {...props} cycles={[cycle({ version: 2 })]} />);
    await advance(0);
    expect(dom.host!.textContent).toContain("结算倍率");
    expect(dom.host!.textContent).toContain("<0.0001×");

    await render(<SettleForm {...props} cycles={[cycle({ version: 3 })]} />);
    await advance(0);
    const multiplier = Array.from(dom.host!.querySelectorAll(".detail-facts span"))
      .find(value => value.textContent?.includes("倍率"));
    expect(multiplier?.textContent).toContain("预估倍率");
    expect(multiplier?.textContent).toContain("—");
    expect(multiplier?.textContent).not.toContain("×");
    expect(previewCalls).toBe(3);
  });

  it("shows the bill import entry on the first preview and refreshes after confirming an imported bill", async () => {
    vi.useFakeTimers();
    vi.setSystemTime(new Date("2026-10-01T00:00:00.000Z"));
    let previewCalls = 0;
    const fetcher = vi.fn<typeof fetch>(async input => {
      const path = String(input);
      if (path.endsWith("/bill-previews")) {
        return response({
          id: "bill-preview-1",
          cost_fen: 6_000,
          total: "60.00",
          matched_amount: "60.00",
          unmatched_amount: "0",
          matched_count: 2,
          unmatched_count: 0,
          outside_count: 0,
          outside_amount: "0",
          local_unmatched_count: 0,
          record_count: 2,
          file_name: "usage.csv",
          end: "2026-10-01T00:00:00Z",
          version: 1,
          allocations: [],
          can_confirm: true,
        });
      }
      if (path.endsWith("/previews")) {
        previewCalls += 1;
        return response(preview(cycle({ cost_source: "upstream_bill", bill_import_id: 33 }), `preview-${previewCalls}`));
      }
      return response({});
    });
    vi.stubGlobal("fetch", fetcher);

    await render(<SettleForm {...formProps({ cycles: [cycle({ cost_source: "upstream_bill", bill_import_id: 33 })] })} />);
    await advance(0);

    expect(dom.host!.textContent).toContain("上游账单");
    await click(button("沿用已导入账单"));
    expect(fetcher.mock.calls.some(([input]) => String(input).endsWith("/bill-previews"))).toBe(true);
    expect(dom.host!.textContent).toContain("确认替换成本");

    await click(button("确认替换成本"));
    await advance(0);
    expect(fetcher.mock.calls.some(([input]) => String(input).endsWith("/bill-confirm"))).toBe(true);
    expect(previewCalls).toBe(2);
  });

  it("posts the selected bill allocation mode, invalidates the old result, and hides proportional confirmation for exact matching", async () => {
    vi.useFakeTimers();
    vi.setSystemTime(new Date("2026-10-01T00:00:00.000Z"));
    let billCalls = 0;
    let settlementPreviewCalls = 0;
    const matchedOnlyResponse = deferred<Response>();
    const fetcher = vi.fn<typeof fetch>(async input => {
      const path = String(input);
      if (path.endsWith("/bill-previews")) {
        billCalls += 1;
        if (billCalls === 1) {
          return response({
            allocation_mode: "proportional",
            id: "bill-preview-proportional",
            cost_fen: 6_000,
            billable_cost_fen: 6_000,
            total: "60.00",
            matched_amount: "50.00",
            unmatched_amount: "10.00",
            matched_count: 2,
            unmatched_count: 1,
            outside_count: 0,
            outside_amount: "0",
            local_unmatched_count: 0,
            record_count: 3,
            file_name: "usage.csv",
            end: "2026-10-01T00:00:00Z",
            version: 1,
            allocations: [],
            can_confirm: true,
          });
        }
        return matchedOnlyResponse.promise;
      }
      if (path.endsWith("/previews")) {
        settlementPreviewCalls += 1;
        return response(preview(cycle({ cost_source: "upstream_bill", bill_import_id: 33, cost_kind: "estimated" }), "settlement-preview-1"));
      }
      return response({});
    });
    vi.stubGlobal("fetch", fetcher);

    await render(<SettleForm {...formProps({ cycles: [cycle({ cost_source: "upstream_bill", bill_import_id: 33, cost_kind: "estimated" })] })} />);
    await advance(0);
    expect(selectForLabel("分摊方式").value).toBe("proportional");

    await click(button("沿用已导入账单"));
    const proportionalCall = fetcher.mock.calls.find(([input]) => String(input).endsWith("/bill-previews"));
    expect(JSON.parse(String(proportionalCall?.[1]?.body))).toMatchObject({ allocation_mode: "proportional" });
    expect(dom.host!.textContent).not.toContain("确认本地差异，按已匹配扣费比例分摊");
    expect(button("确认替换成本").disabled).toBe(false);

    const mode = selectForLabel("分摊方式");
    await act(async () => {
      setSelectValue(mode, "matched_only");
      await Promise.resolve();
    });
    await advance(0);

    expect(billCalls).toBe(2);
    expect(dom.host!.textContent).not.toContain("确认替换成本");
    expect(dom.host!.textContent).toContain("匹配中…");
    const matchedOnlyCall = fetcher.mock.calls.filter(([input]) => String(input).endsWith("/bill-previews"))[1];
    expect(JSON.parse(String(matchedOnlyCall?.[1]?.body))).toMatchObject({ allocation_mode: "matched_only" });

    await act(async () => {
      matchedOnlyResponse.resolve(response({
        allocation_mode: "matched_only",
        id: "bill-preview-matched",
        cost_fen: 6_000,
        billable_cost_fen: 5_000,
        total: "60.00",
        matched_amount: "50.00",
        unmatched_amount: "10.00",
        matched_count: 2,
        unmatched_count: 1,
        outside_count: 0,
        outside_amount: "0",
        local_unmatched_count: 0,
        record_count: 3,
        file_name: "usage.csv",
        end: "2026-10-01T00:00:00Z",
        version: 1,
        allocations: [],
        can_confirm: true,
      }));
      await Promise.resolve();
      await Promise.resolve();
    });

    expect(dom.host!.textContent).toContain("上游总扣费");
    expect(dom.host!.textContent).toContain("本次计费");
    expect(dom.host!.textContent).toContain("未匹配不计费");
    expect(dom.host!.textContent).toContain("确认仅按匹配金额计费");

    await click(button("确认仅按匹配金额计费"));
    await advance(0);
    const billConfirmCall = fetcher.mock.calls.find(([input]) => String(input).endsWith("/bill-confirm"));
    expect(JSON.parse(String(billConfirmCall?.[1]?.body))).toEqual({
      version: 1,
      preview_id: "bill-preview-matched",
    });
    expect(settlementPreviewCalls).toBe(2);
  });

  it("switches smoothly between renewal and one-step deletion without locking checkboxes or fetching deletion-scope", async () => {
    vi.useFakeTimers();
    vi.setSystemTime(new Date("2026-10-01T00:00:00.000Z"));
    const fetcher = vi.fn<typeof fetch>(async input => {
      const path = String(input);
      if (path.endsWith("/previews")) return response(preview(cycle(), "settlement-preview-delete"));
      if (path.endsWith("/settlements")) return response({ deletions: [{ id: 12, account_id: 1, account_name: "Shared account", settlement_id: 88, status: "failed", version: 1, error: "upstream unavailable", updated_at: "2026-10-01T00:00:00Z" }] });
      return response({});
    });
    vi.stubGlobal("fetch", fetcher);
    const done = vi.fn();

    await render(<SettleForm {...formProps({ done })} />);
    await advance(0);
    const renewal = checkbox("结算后续期");
    const deletion = checkbox("出单后删除账号");
    expect(renewal.checked).toBe(false);
    await act(async () => {
      renewal.click();
      await Promise.resolve();
    });
    expect(renewal.checked).toBe(true);
    expect(deletion.disabled).toBe(false);

    // Checking deletion automatically unchecks renewal without disabling either checkbox or calling /deletion-scope.
    await act(async () => {
      deletion.click();
      await Promise.resolve();
    });
    expect(deletion.checked).toBe(true);
    expect(renewal.checked).toBe(false);
    expect(renewal.disabled).toBe(false);
    expect(fetcher.mock.calls.some(([input]) => String(input).includes("deletion-scope"))).toBe(false);
    expect(button("确认结算").disabled).toBe(false);

    // Clicking renewal unchecks deletion, and clicking deletion again switches back cleanly.
    await act(async () => {
      renewal.click();
      await Promise.resolve();
    });
    expect(renewal.checked).toBe(true);
    expect(deletion.checked).toBe(false);

    await act(async () => {
      deletion.click();
      await Promise.resolve();
    });
    expect(deletion.checked).toBe(true);
    expect(renewal.checked).toBe(false);

    await click(button("确认结算"));
    const settlementCall = fetcher.mock.calls.find(([input]) => String(input).endsWith("/settlements"));
    const body = JSON.parse(String(settlementCall?.[1]?.body));
    expect(body).toEqual({
      preview_id: "settlement-preview-delete",
      renewals: [],
      delete_cycle_ids: [7],
    });
    expect(body).not.toHaveProperty("delete_scopes");
    expect(done).toHaveBeenCalledWith("已出单，删除未完成。请在管理视图中查看。");
  });

  it("supports group-wide delete mutual exclusion with group renewal, hides zero-share rows, and unlocks 5xx retry on edit", async () => {
    vi.useFakeTimers();
    vi.setSystemTime(new Date("2026-10-01T00:00:00.000Z"));
    const m1 = groupCycle(201, 2001, { name: "Group Member 1", vendor_period_id: 66 });
    const m2 = groupCycle(202, 2002, { name: "Group Member 2", vendor_period_id: 66 });
    const period = groupPeriod([m1, m2], { id: 66, cost_fen: 10_000, version: 3 });
    let settleAttempts = 0;
    const fetcher = vi.fn<typeof fetch>(async input => {
      const path = String(input);
      if (path.endsWith("/previews")) {
        return response({
          id: "group-5xx-preview",
          expires_at: new Date(Date.now() + 120_000).toISOString(),
          cycles: [
            calculation(m1, {
              vendor_period: period,
              allocations: [
                { user_id: 1, user_name: "Active User", consumption: "10.00", amount_fen: 10_000, share: "1", self_covered: false },
                { user_id: 2, user_name: "Zero Noise User", consumption: "0", amount_fen: 0, share: "0", self_covered: false },
              ],
            }),
            calculation(m2, { vendor_period: period, allocations: [] }),
          ],
        });
      }
      if (path.endsWith("/settlements")) {
        settleAttempts += 1;
        if (settleAttempts === 1) {
          return response({ detail: "upstream timeout" }, 503);
        }
        return response({ deletions: [{ id: 1, account_id: 2001, account_name: "Group Member 1", settlement_id: 9, status: "queued", version: 1, error: null, updated_at: "2026-10-01T00:00:00Z" }] });
      }
      return response({});
    });
    vi.stubGlobal("fetch", fetcher);
    const done = vi.fn();

    await render(<SettleForm {...formProps({
      ids: [201, 202],
      cycles: [m1, m2],
      vendorPeriods: [period],
      done,
    })} />);
    await advance(0);

    // Zero-share allocation row is hidden while positive row is rendered.
    expect(dom.host!.textContent).toContain("Active User");
    expect(dom.host!.textContent).not.toContain("Zero Noise User");

    // VendorBillPanel <details> starts collapsed when start is confirmed and no CSV/manual basis exists.
    const vendorDetails = dom.host!.querySelector<HTMLDetailsElement>("details.vendor-bill")!;
    expect(vendorDetails.open).toBe(false);

    const groupRenewal = checkbox("结算后整组续费");
    const groupDelete = checkbox("出单后删除整组账号");
    expect(groupRenewal.checked).toBe(false);
    await act(async () => {
      groupRenewal.click();
      await Promise.resolve();
    });
    expect(groupRenewal.checked).toBe(true);
    expect(groupDelete.checked).toBe(false);

    // Checking "出单后删除整组账号" automatically unchecks group renewal and checks all live members.
    await act(async () => {
      groupDelete.click();
      await Promise.resolve();
    });
    expect(groupDelete.checked).toBe(true);
    expect(groupRenewal.checked).toBe(false);

    // Trigger a 503 failure: button offers "重试结算", but fieldset is NOT disabled!
    await click(button("确认结算"));
    expect(dom.host!.textContent).toContain("upstream timeout");
    expect(button("重试结算").disabled).toBe(false);
    expect(dom.host!.querySelector("fieldset")!.disabled).toBe(false);

    // Unchecking one member's delete unlocks pendingPayload immediately ("确认结算") and allows partial delete + group renewal!
    const memberDeleteChecks = Array.from(
      dom.host!.querySelectorAll<HTMLInputElement>(".cycle-post-actions input[type=checkbox]"),
    );
    expect(memberDeleteChecks).toHaveLength(2);
    await act(async () => {
      memberDeleteChecks[1].click();
      groupRenewal.click();
      await Promise.resolve();
    });
    expect(groupDelete.checked).toBe(false);
    expect(groupRenewal.checked).toBe(true);
    expect(button("确认结算").disabled).toBe(false);

    await click(button("确认结算"));
    const settleCalls = fetcher.mock.calls.filter(([input]) => String(input).endsWith("/settlements"));
    expect(settleCalls).toHaveLength(2);
    expect(JSON.parse(String(settleCalls[1][1]?.body))).toEqual({
      preview_id: "group-5xx-preview",
      renewals: [],
      vendor_renewals: [{ period_id: 66, version: 3, cost: "100.00", creditor_id: 1 }],
      delete_cycle_ids: [201],
    });
    expect(done).toHaveBeenCalledWith("已出单，正在删除账号");
  });

  it("renders start confirmation above bill import, defaults end to unique bill_end, collapses optional single-account bill panel, and does not lock drafts on mode switch without CSV", async () => {
    vi.useFakeTimers();
    vi.setSystemTime(new Date("2026-10-15T00:00:00.000Z"));
    let previewCalls = 0;
    const confirmedEnd = "2026-10-01T00:00:05Z";
    const fetcher = vi.fn<typeof fetch>(async input => {
      const path = String(input);
      if (path.endsWith("/previews")) {
        previewCalls += 1;
        const value = cycle({
          start_mode: "minute_estimate",
          bill_end: confirmedEnd,
          version: previewCalls,
          start_confirmed: previewCalls > 1,
        });
        return response({
          id: `preview-${previewCalls}`,
          expires_at: new Date(Date.now() + 120_000).toISOString(),
          cycles: [calculation(value, { start_mode: "minute_estimate", start_confirmed: previewCalls > 1 })],
        });
      }
      return response({});
    });
    vi.stubGlobal("fetch", fetcher);

    await render(<SettleForm {...formProps({ cycles: [cycle({ start_mode: "minute_estimate", bill_end: confirmedEnd, start_confirmed: false })] })} />);
    await advance(0);
    expect(previewCalls).toBe(1);
    expect(inputForLabel("结束时间（北京时间）").value).toBe("2026-10-01T08:00:05");
    const details = dom.host!.querySelector<HTMLDetailsElement>("details.bill-import")!;
    expect(details.open).toBe(false);
    const startEl = dom.host!.querySelector(".start-confirm")!;
    expect(startEl.compareDocumentPosition(details) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();

    setSelectValue(selectForLabel("分摊方式"), "matched_only");
    await click(button("确认起点"));
    await advance(0);

    expect(fetcher.mock.calls.some(([input]) => String(input).endsWith("/start-confirm"))).toBe(true);
    expect(previewCalls).toBe(2);
    expect(dom.host!.textContent).not.toContain("确认起点");
    expect(button("确认结算").disabled).toBe(false);
  });

  it("keeps group B's bill preview intact when confirming group A's start, unlocks settle when reverted to clean, and guards existing-bill preview", async () => {
    vi.useFakeTimers();
    vi.setSystemTime(new Date("2026-10-01T00:00:00.000Z"));
    const memberA = groupCycle(11, 101, { name: "Group A Member", vendor_id: 9, vendor_period_id: 55, start_confirmed: false });
    const memberB = groupCycle(12, 102, { name: "Group B Member", vendor_id: 10, vendor_period_id: 56, start_confirmed: true });
    let startAConfirmed = false;
    let groupBConfirmed = false;
    const periodA = () => groupPeriod([memberA], { id: 55, vendor_id: 9, name: "Group A", start_confirmed: startAConfirmed, version: startAConfirmed ? 2 : 1, bill_import_id: 88 });
    const periodB = () => groupPeriod([memberB], { id: 56, vendor_id: 10, name: "Group B", start_confirmed: true, version: groupBConfirmed ? 2 : 1 });

    const fetcher = vi.fn<typeof fetch>(async input => {
      const path = String(input);
      if (path.endsWith("/previews")) {
        const curA = { ...memberA, start_confirmed: startAConfirmed, version: startAConfirmed ? 2 : 1 };
        const curB = { ...memberB, version: groupBConfirmed ? 2 : 1 };
        return response({
          id: `multi-preview-${Number(startAConfirmed)}-${Number(groupBConfirmed)}`,
          expires_at: new Date(Date.now() + 120_000).toISOString(),
          cycles: [
            calculation(curA, { vendor_period: periodA(), start_confirmed: startAConfirmed, can_settle: startAConfirmed }),
            calculation(curB, { vendor_period: periodB(), start_confirmed: true, can_settle: groupBConfirmed }),
          ],
        });
      }
      if (path.endsWith("/vendor-periods/55/start-confirm")) {
        startAConfirmed = true;
        return response({ id: 55, version: 2 });
      }
      if (path.endsWith("/vendor-periods/56/bill-previews")) {
        return response({
          id: "group-b-bill-preview",
          cost_fen: 12_345,
          bill_total_fen: 12_345,
          total: "123.45",
          matched_amount: "123.45",
          unmatched_amount: "0",
          matched_count: 1,
          unmatched_count: 0,
          outside_count: 0,
          outside_amount: "0",
          local_unmatched_count: 0,
          record_count: 1,
          file_name: "b.csv",
          end: "2026-10-01T00:00:00Z",
          version: 1,
          allocations: [],
          can_confirm: true,
          accounts: [{ account_id: 102, cycle_id: 12, name: "Group B Member", amount_fen: 12_345, total_consumption: "1.00", allocations: [] }],
          basis: "matched_upstream",
          coverage_warnings: [],
        });
      }
      if (path.endsWith("/vendor-periods/56/bill-confirm")) {
        groupBConfirmed = true;
        return response({ id: 56, version: 2, import_id: 99 });
      }
      if (path.endsWith("/vendor-periods/55/bill-previews")) {
        return response({
          id: "group-a-existing-preview",
          cost_fen: 12_345,
          bill_total_fen: 12_345,
          total: "123.45",
          matched_amount: "123.45",
          unmatched_amount: "0",
          matched_count: 1,
          unmatched_count: 0,
          outside_count: 0,
          outside_amount: "0",
          local_unmatched_count: 0,
          record_count: 1,
          file_name: "a.csv",
          end: "2026-10-01T00:00:00Z",
          version: 2,
          allocations: [],
          can_confirm: true,
          accounts: [{ account_id: 101, cycle_id: 11, name: "Group A Member", amount_fen: 12_345, total_consumption: "1.00", allocations: [] }],
          basis: "matched_upstream",
          coverage_warnings: [],
        });
      }
      return response({});
    });
    vi.stubGlobal("fetch", fetcher);
    const close = vi.fn();

    await render(<SettleForm {...formProps({
      ids: [11, 12],
      cycles: [memberA, memberB],
      vendorPeriods: [periodA(), periodB()],
      close,
    })} />);
    await advance(0);

    // Group B uploads CSV and runs bill preview while Group A's start is still unconfirmed.
    const panels = dom.host!.querySelectorAll<HTMLElement>(".vendor-bill");
    expect(panels).toHaveLength(2);
    const fileInputB = panels[1].querySelector<HTMLInputElement>('input[type="file"]')!;
    const csv = "timestamp,cost\n2026-09-20T00:00:00Z,123.45\n";
    Object.defineProperty(fileInputB, "files", { configurable: true, value: [{ name: "b.csv", size: csv.length, text: async () => csv }] });
    await act(async () => {
      fileInputB.dispatchEvent(new Event("change", { bubbles: true }));
      await Promise.resolve();
      await Promise.resolve();
    });
    const previewBtnB = Array.from(panels[1].querySelectorAll("button")).find(b => b.textContent?.trim() === "账单预览")!;
    await click(previewBtnB);
    expect(panels[1].textContent).toContain("确认分摊依据");

    // Confirming Group A's start must NOT wipe Group B's unconfirmed bill preview.
    const confirmStartA = Array.from(panels[0].querySelectorAll("button")).find(b => b.textContent?.trim() === "确认起点")!;
    await click(confirmStartA);
    await advance(0);
    expect(panels[1].textContent).toContain("确认分摊依据");

    // Confirm Group B's bill; now both groups can settle.
    const confirmBillB = Array.from(panels[1].querySelectorAll("button")).find(b => b.textContent?.trim() === "确认分摊依据")!;
    await click(confirmBillB);
    await advance(0);
    expect(button("确认结算").disabled).toBe(false);

    // Typing a supplement rate locks settle, and reverting it back to empty unlocks settle without closing the modal.
    const rateB = panels[1].querySelector<HTMLInputElement>('input[aria-label="Group B Member 补计倍率"]')!;
    setInputValue(rateB, "0.25");
    expect(button("确认结算").disabled).toBe(true);
    setInputValue(rateB, "");
    expect(button("确认结算").disabled).toBe(false);

    // Clicking "沿用已导入账单" on Group A marks draft dirty, blocking settle and backdrop close until confirmed.
    const reuseBtnA = Array.from(panels[0].querySelectorAll("button")).find(b => b.textContent?.trim() === "沿用已导入账单")!;
    await click(reuseBtnA);
    expect(button("确认结算").disabled).toBe(true);
    await act(async () => {
      dom.host!.querySelector("dialog")!.dispatchEvent(new MouseEvent("click", { bubbles: true }));
    });
    expect(close).not.toHaveBeenCalled();

    // Clicking "按本地消费比例分摊" on Group A resets its saved bill basis via PATCH cost_source:"manual" and unlocks settle.
    const localBtnA = Array.from(panels[0].querySelectorAll("button")).find(b => b.textContent?.trim() === "按本地消费比例分摊")!;
    await click(localBtnA);
    await advance(0);
    expect(button("确认结算").disabled).toBe(false);
  });

  it("clears stale 5xx pendingPayload when confirming a sub-panel so settle uses the refreshed preview", async () => {
    vi.useFakeTimers();
    let startConfirmed = true;
    let billConfirmed = false;
    let settleCalls = 0;
    const submittedPayloads: Record<string, unknown>[] = [];
    const single = () => cycle({
      id: 9,
      version: billConfirmed ? 2 : 1,
      start_confirmed: startConfirmed,
      bill_import_id: billConfirmed ? 77 : null,
    });

    const fetcher = vi.fn<typeof fetch>(async (input, init) => {
      const path = String(input);
      if (path.endsWith("/previews")) {
        const current = single();
        return response({
          id: billConfirmed ? "preview-after-subconfirm" : "preview-before-503",
          expires_at: new Date(Date.now() + 120_000).toISOString(),
          cycles: [calculation(current, { can_settle: true })],
        });
      }
      if (path.endsWith("/cycles/9/bill-previews")) {
        return response({
          id: "bill-preview-9",
          cost_fen: 12_345,
          total: "123.45",
          matched_amount: "123.45",
          unmatched_amount: "0",
          matched_count: 1,
          unmatched_count: 0,
          outside_count: 0,
          outside_amount: "0",
          local_unmatched_count: 0,
          record_count: 1,
          file_name: "c9.csv",
          end: "2026-10-01T00:00:00Z",
          version: 1,
          allocations: [],
          can_confirm: true,
        });
      }
      if (path.endsWith("/cycles/9/bill-confirm")) {
        billConfirmed = true;
        return response({ id: 9, version: 2, import_id: 77 });
      }
      if (path.endsWith("/settlements")) {
        settleCalls += 1;
        submittedPayloads.push(JSON.parse(String(init?.body || "{}")));
        if (settleCalls === 1) {
          return response({ error: "上游暂时不可用" }, 503);
        }
        return response({ ok: true });
      }
      return response({});
    });
    vi.stubGlobal("fetch", fetcher);

    await render(<SettleForm {...formProps({ ids: [9], cycles: [single()] })} />);
    await advance(0);
    await click(button("确认结算"));
    expect(button("重试结算").disabled).toBe(false);

    // Confirming an upstream bill mutates cycle version and refreshes preview -> must clear stale 5xx pendingPayload!
    const billPanel = dom.host!.querySelector<HTMLElement>(".bill-import")!;
    const fileInput = billPanel.querySelector<HTMLInputElement>('input[type="file"]')!;
    const csv = "timestamp,cost\n2026-09-20T00:00:00Z,123.45\n";
    Object.defineProperty(fileInput, "files", {
      configurable: true,
      value: [{ name: "c9.csv", size: csv.length, text: async () => csv }],
    });
    await act(async () => {
      fileInput.dispatchEvent(new Event("change", { bubbles: true }));
      await Promise.resolve();
      await Promise.resolve();
    });
    await advance(0);
    const confirmBill = Array.from(billPanel.querySelectorAll("button")).find(b => b.textContent?.trim() === "确认替换成本")!;
    await click(confirmBill);
    await advance(0);

    expect(
      Array.from(dom.host!.querySelectorAll("button")).some(b => b.textContent?.trim() === "重试结算"),
    ).toBe(false);
    await click(button("确认结算"));
    expect(submittedPayloads).toHaveLength(2);
    expect(submittedPayloads[0].preview_id).toBe("preview-before-503");
    expect(submittedPayloads[1].preview_id).toBe("preview-after-subconfirm");
  });

  it("disables start-confirm inputs during in-flight POST mutations and always delivers onConfirmed", async () => {
    const cycleStartDeferred = deferred<Response>();
    const vendorStartDeferred = deferred<Response>();
    let cycleConfirmed = false;
    let vendorConfirmed = false;
    const member = groupCycle(21, 201, { name: "Group Member", vendor_id: 12, vendor_period_id: 66, start_confirmed: false });
    const period = () => groupPeriod([member], { id: 66, vendor_id: 12, name: "Group C", start_confirmed: vendorConfirmed, version: vendorConfirmed ? 2 : 1 });

    const fetcher = vi.fn<typeof fetch>(async input => {
      const path = String(input);
      if (path.endsWith("/previews")) {
        const single = cycle({ id: 7, start_mode: "minute_estimate", start_confirmed: cycleConfirmed, version: cycleConfirmed ? 2 : 1 });
        const grp = { ...member, start_confirmed: vendorConfirmed, version: vendorConfirmed ? 2 : 1 };
        return response({
          id: `flight-${Number(cycleConfirmed)}-${Number(vendorConfirmed)}`,
          expires_at: new Date(Date.now() + 120_000).toISOString(),
          cycles: [
            calculation(single, { start_mode: "minute_estimate", start_confirmed: cycleConfirmed, can_settle: cycleConfirmed }),
            calculation(grp, { vendor_period: period(), start_confirmed: vendorConfirmed, can_settle: vendorConfirmed }),
          ],
        });
      }
      if (path.endsWith("/cycles/7/start-confirm")) return cycleStartDeferred.promise;
      if (path.endsWith("/vendor-periods/66/start-confirm")) return vendorStartDeferred.promise;
      return response({});
    });
    vi.stubGlobal("fetch", fetcher);

    await render(<SettleForm {...formProps({
      ids: [7, 21],
      cycles: [cycle({ id: 7, start_mode: "minute_estimate", start_confirmed: false }), member],
      vendorPeriods: [period()],
    })} />);

    // 1. Single-cycle StartConfirmation locks its datetime input and submit button while POST /start-confirm is in flight.
    const singleConfirm = dom.host!.querySelectorAll<HTMLElement>(".start-confirm")[0];
    const singleInput = singleConfirm.querySelector<HTMLInputElement>('input[type="datetime-local"]')!;
    const singleBtn = Array.from(singleConfirm.querySelectorAll("button")).find(b => b.textContent?.trim() === "确认起点")!;
    await click(singleBtn);
    expect(singleInput.disabled).toBe(true);
    expect(singleBtn.disabled).toBe(true);
    // Attempting a synthetic input change mid-flight must not unlock busy or drop onConfirmed.
    setInputValue(singleInput, "2026-09-02T09:00:00");
    expect(singleBtn.disabled).toBe(true);

    cycleConfirmed = true;
    await act(async () => {
      cycleStartDeferred.resolve(response({ id: 7, version: 2 }));
      await Promise.resolve();
      await Promise.resolve();
    });

    // 2. VendorBillPanel locks both its start input and ManualBillingEditor while POST /vendor-periods/:id/start-confirm is in flight.
    const vendorPanel = dom.host!.querySelector<HTMLElement>(".vendor-bill")!;
    const vendorStartInput = vendorPanel.querySelector<HTMLInputElement>('.start-confirm input[type="datetime-local"]')!;
    const vendorRateInput = vendorPanel.querySelector<HTMLInputElement>('input[aria-label="Group Member 补计倍率"]')!;
    const vendorStartBtn = Array.from(vendorPanel.querySelectorAll("button")).find(b => b.textContent?.trim() === "确认起点")!;
    await click(vendorStartBtn);
    expect(vendorStartInput.disabled).toBe(true);
    expect(vendorRateInput.disabled).toBe(true);
    expect(vendorStartBtn.disabled).toBe(true);
    setInputValue(vendorRateInput, "1.5");
    expect(vendorStartBtn.disabled).toBe(true);

    vendorConfirmed = true;
    await act(async () => {
      vendorStartDeferred.resolve(response({ id: 66, version: 2 }));
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(vendorPanel.querySelector(".start-confirm")).toBeNull();
  });

  it("confirms a start by the first request only once that request is known", async () => {
    vi.useFakeTimers();
    const lookup = deferred<Response>();
    const posted: Record<string, unknown>[] = [];
    vi.stubGlobal("fetch", vi.fn<typeof fetch>(async (input, init) => {
      if (String(input).includes("/start-candidate?")) return lookup.promise;
      posted.push(JSON.parse(String(init?.body)));
      return response({ id: 7, version: 4 });
    }));
    await render(
      <StartConfirmation calculation={calculation(cycle())} onConfirmed={async () => {}} />,
    );
    expect(button("确认起点").disabled).toBe(false);
    setSelectValue(selectForLabel("确认方式"), "first_usage_after");
    expect(button("确认起点").disabled).toBe(true);
    await click(button("确认起点"));
    expect(posted).toEqual([]);

    await advance(250);
    await act(async () => lookup.resolve(response({
      version: 3,
      anchor: "2026-09-01T00:00:00Z",
      usage: { id: 91, created_at: "2026-09-01T00:05:00Z" },
    })));
    await click(button("确认起点"));
    expect(posted).toEqual([{
      version: 3,
      start: "2026-09-01T00:00:00Z",
      method: "first_usage_after",
      source_usage_id: 91,
    }]);
  });

  it("propagates account_deleted for independent cycles from /previews and live cycle props and excludes deleted accounts from renewals", async () => {
    vi.useFakeTimers();
    vi.setSystemTime(new Date("2026-10-15T00:00:00.000Z"));
    let settlePayload: Record<string, unknown> | null = null;
    const liveCycle = cycle({ id: 7, account_id: 1 });
    const fetcher = vi.fn<typeof fetch>(async (input, init) => {
      const path = String(input);
      if (path.endsWith("/previews")) {
        return response(preview({ ...liveCycle, account_deleted: 0 }, "ind-del-preview"));
      }
      if (path.endsWith("/settlements")) {
        settlePayload = JSON.parse(String(init?.body));
        return response({ settlements: [{ cycle_id: 7, settlement_id: 91 }] });
      }
      return response({});
    });
    vi.stubGlobal("fetch", fetcher);

    const props = formProps({ ids: [7], cycles: [liveCycle] });
    await render(<SettleForm {...props} />);
    await advance(0);
    expect(dom.host!.textContent).toContain("结算后续期");
    await act(async () => {
      checkbox("结算后续期").click();
      await Promise.resolve();
    });
    expect(inputForLabel("新周期成本（元）").value).toBe("50.00");

    // 5s live accountState marks the open cycle's account as deleted while the preview is still fresh.
    await render(<SettleForm {...props} cycles={[{ ...liveCycle, account_deleted: true }]} />);
    expect(dom.host!.textContent).toContain("主站已删除");
    expect(dom.host!.textContent).not.toContain("结算后续期");
    expect(dom.host!.textContent).not.toContain("新周期成本（元）");

    await click(button("确认结算"));
    await advance(0);
    expect(settlePayload).toMatchObject({
      preview_id: "ind-del-preview",
      renewals: [],
    });
  });

  it("clears stale single-account bill preview on 404/409 confirm failure and re-runs explicit preview button clicks without editing inputs", async () => {
    vi.useFakeTimers();
    vi.setSystemTime(new Date("2026-10-15T00:00:00.000Z"));
    let billPreviewCount = 0;
    let confirmCount = 0;
    const fetcher = vi.fn<typeof fetch>(async input => {
      const path = String(input);
      if (path.endsWith("/previews")) {
        return response(preview(cycle({ id: 7, cost_source: "upstream_bill", bill_import_id: 12 }), "sp-1"));
      }
      if (path.endsWith("/bill-previews")) {
        billPreviewCount += 1;
        return response({
          allocation_mode: "proportional",
          id: `bp-${billPreviewCount}`,
          cost_fen: 5_000,
          billable_cost_fen: 5_000,
          total: "50.00",
          matched_amount: "50.00",
          unmatched_amount: "0",
          matched_count: 1,
          unmatched_count: 0,
          outside_count: 0,
          outside_amount: "0",
          local_unmatched_count: 0,
          record_count: 1,
          file_name: "usage.csv",
          end: "2026-10-15T00:00:00Z",
          version: 1,
          allocations: [],
          can_confirm: true,
        });
      }
      if (path.endsWith("/bill-confirm")) {
        confirmCount += 1;
        if (confirmCount === 1) {
          return response({ detail: "账单预览已过期" }, 409);
        }
        return response({ id: 7, version: 2, bill_import_id: 12 });
      }
      return response({});
    });
    vi.stubGlobal("fetch", fetcher);

    await render(
      <SettleForm
        {...formProps({
          ids: [7],
          cycles: [cycle({ id: 7, cost_source: "upstream_bill", bill_import_id: 12 })],
        })}
      />,
    );
    await advance(0);

    await click(button("沿用已导入账单"));
    expect(billPreviewCount).toBe(1);
    await click(button("沿用已导入账单"));
    expect(billPreviewCount).toBe(2);

    await click(button("确认替换成本"));
    expect(dom.host!.textContent).toContain("账单预览已过期");
    expect(dom.host!.textContent).not.toContain("确认替换成本");

    await click(button("沿用已导入账单"));
    expect(billPreviewCount).toBe(3);
    await click(button("确认替换成本"));
    expect(confirmCount).toBe(2);
  });

  it("hides 结算后整组续费 when re-settling a reopened historical period of an unarchived vendor that already has a newer period", async () => {
    vi.useFakeTimers();
    vi.setSystemTime(new Date("2026-10-15T00:00:00.000Z"));
    const reopenedMember = cycle({
      id: 31,
      account_id: 1,
      vendor_id: 5,
      vendor_period_id: 501,
      end: "2026-09-15T00:00:00Z",
    });
    const olderPeriod: VendorPeriod = {
      id: 501,
      vendor_id: 5,
      name: "Active Group",
      cost_fen: 5_000,
      creditor_id: 1,
      start: "2026-09-01T00:00:00Z",
      end: "2026-09-15T00:00:00Z",
      status: "open",
      version: 2,
      start_confirmed: true,
      members: [reopenedMember],
    };
    const newerPeriod: VendorPeriod = {
      id: 502,
      vendor_id: 5,
      name: "Active Group",
      cost_fen: 5_000,
      creditor_id: 1,
      start: "2026-09-15T00:00:00Z",
      end: "2026-09-30T00:00:00Z",
      status: "settled",
      version: 1,
      start_confirmed: true,
      members: [],
    };
    let settledPayload: Record<string, unknown> | null = null;
    vi.stubGlobal(
      "fetch",
      vi.fn<typeof fetch>(async (input, init) => {
        const path = String(input);
        if (path.endsWith("/previews")) {
          return response({
            id: "active-historical-vp",
            expires_at: new Date(Date.now() + 120_000).toISOString(),
            expenses: [],
            cycles: [
              {
                cycle: { ...reopenedMember, cost_fen: 5_000 },
                vendor_period: olderPeriod,
                end: "2026-09-15T00:00:00Z",
                total_consumption: "10.00",
                allocations: [],
                record_count: 1,
                can_settle: true,
              },
            ],
          });
        }
        if (path.endsWith("/settlements")) {
          settledPayload = JSON.parse(String(init?.body));
          return response({ settlements: [{ cycle_id: 31, settlement_id: 99 }] });
        }
        return response({});
      }),
    );

    await render(
      <SettleForm
        {...formProps({
          ids: [31],
          cycles: [reopenedMember],
          vendorPeriods: [newerPeriod, olderPeriod],
          archivedVendorIds: new Set(),
        })}
      />,
    );
    await advance(0);

    expect(dom.host!.textContent).not.toContain("结算后整组续费");
    await click(button("确认结算"));
    await advance(0);
    expect(settledPayload).toMatchObject({
      preview_id: "active-historical-vp",
      renewals: [],
      vendor_renewals: [],
    });
  });

  it("renders a compact total bar for batch settlements and preserves a historical creditor option on renewal", async () => {
    vi.useFakeTimers();
    vi.setSystemTime(new Date("2026-10-15T00:00:00.000Z"));
    const c1 = cycle({ id: 70, account_id: 10, name: "Batch A", cost_fen: 3_000, creditor_id: 88, creditor_name: "Former Payer" });
    const c2 = cycle({ id: 71, account_id: 11, name: "Batch B", cost_fen: 4_500, creditor_id: 1, creditor_name: "Creditor" });
    vi.stubGlobal(
      "fetch",
      vi.fn<typeof fetch>(async (input) => {
        if (String(input).endsWith("/previews")) {
          return response({
            id: "batch-total-preview",
            expires_at: new Date(Date.now() + 120_000).toISOString(),
            cycles: [calculation(c1), calculation(c2)],
            expenses: [],
          });
        }
        return response({});
      }),
    );

    await render(<SettleForm {...formProps({ ids: [70, 71], cycles: [c1, c2] })} />);
    await advance(0);

    const totalBar = dom.host!.querySelector(".settle-total-bar");
    expect(totalBar).not.toBeNull();
    expect(totalBar?.textContent).toContain("本次合计 · 2 项");
    expect(totalBar?.textContent).toContain("¥75.00");

    // Enable renewal on first cycle whose historical creditor (88) is not in catalog.users.
    const renewalChecks = Array.from(
      dom.host!.querySelectorAll<HTMLInputElement>("input[type=checkbox]"),
    ).filter((input) => input.closest("label")?.textContent?.includes("结算后续期"));
    await act(async () => {
      renewalChecks[0].click();
      await Promise.resolve();
    });
    const creditorSelect = Array.from(dom.host!.querySelectorAll("label"))
      .find((label) => label.textContent?.includes("垫付人"))
      ?.querySelector<HTMLSelectElement>("select")!;
    expect(creditorSelect.value).toBe("88");
    expect(Array.from(creditorSelect.options).some((opt) => opt.value === "88" && opt.textContent?.includes("Former Payer"))).toBe(true);
  });
});

function upstreamSummary(overrides: Partial<UpstreamSummary> = {}): UpstreamSummary {
  return {
    kind: "new_api",
    label: "上游实扣",
    status: "ok",
    basis: "auto",
    covered_until: "2026-10-01T00:00:00Z",
    available: true,
    matched_count: 12,
    matched_local_amount: "2.5",
    matched_upstream_amount: "0.375",
    unmatched_local_count: 0,
    unmatched_local_amount: "0",
    upstream_only_count: 0,
    upstream_only_amount: "0",
    refund_amount: "0",
    ratio: "0.15",
    ...overrides,
  };
}

const upstreamAllocations: Share[] = [
  { user_id: 1, user_name: "Alice", consumption: "2.00", amount_fen: 5_000, share: "1", self_covered: false, upstream_amount: "0.3", estimated_amount: "0" },
  { user_id: 2, user_name: "Refunded Bob", consumption: "0.50", amount_fen: 0, share: "0", self_covered: false, upstream_amount: "0", estimated_amount: "0" },
  { user_id: 3, user_name: "Idle Carol", consumption: "0", amount_fen: 0, share: "0", self_covered: false },
];

function upstreamPreview(value: Cycle, id: string, overrides: Partial<Calculation> = {}): Preview {
  return {
    id,
    expires_at: new Date(Date.now() + 120_000).toISOString(),
    cycles: [calculation(value, { allocations: upstreamAllocations, upstream: upstreamSummary(), ...overrides })],
  };
}

function patchBodies(fetcher: { mock: { calls: Parameters<typeof fetch>[] } }) {
  return fetcher.mock.calls
    .filter(([, init]) => init?.method === "PATCH")
    .map(([, init]) => JSON.parse(String(init?.body)));
}

describe("SettleForm upstream feed basis", () => {
  it("shows upstream coverage and per-user amounts, keeps zero-share consumers, and switches basis both ways", async () => {
    vi.useFakeTimers();
    vi.setSystemTime(new Date("2026-10-01T00:00:00.000Z"));
    let basis: "auto" | "local" = "auto";
    let version = 1;
    let previewCalls = 0;
    const fetcher = vi.fn<typeof fetch>(async (input, init) => {
      const path = String(input);
      if (path.endsWith("/previews")) {
        previewCalls += 1;
        const value = cycle({ version, cost_source: "manual", upstream_basis: basis });
        return response(upstreamPreview(value, `upstream-preview-${previewCalls}`, {
          upstream: upstreamSummary({ basis, status: basis === "local" ? null : "ok" }),
        }));
      }
      if (path.endsWith("/cycles/7") && init?.method === "PATCH") {
        const body = JSON.parse(String(init.body));
        basis = body.cost_source === "upstream_feed" ? "auto" : "local";
        version += 1;
        return response({ id: 7, version });
      }
      return response({});
    });
    vi.stubGlobal("fetch", fetcher);

    await render(<SettleForm {...formProps({ cycles: [cycle({ cost_source: "manual", upstream_basis: "auto" })] })} />);
    await advance(0);

    const allocation = dom.host!.querySelector<HTMLElement>(".allocation")!;
    expect(allocation.textContent).toContain("分摊依据 上游实扣");
    expect(allocation.textContent).toContain("上游状态 已全部匹配");
    expect(allocation.textContent).toContain("上游平均倍率 0.15×");
    expect(allocation.textContent).toContain("已匹配 12 条 · 本地 $2.50 → 上游实扣 $0.375");
    const rows = Array.from(allocation.querySelectorAll<HTMLElement>(".allocation-list > div"));
    expect(rows.map(row => row.querySelector("span")?.firstChild?.textContent)).toEqual(["Alice", "Refunded Bob"]);
    expect(rows[0].textContent).toContain("本地 $2.00 · 上游实扣 $0.30 · 等效倍率 0.15×");
    expect(rows[1].textContent).toContain("本地 $0.50 · 上游实扣 $0.00 · 等效倍率 0×");
    expect(rows[1].textContent).toContain("¥0.00");
    expect(allocation.textContent).not.toContain("Idle Carol");
    expect(dom.host!.querySelector(".bill-import-summary")?.textContent).toContain("按上游实扣比例分摊");
    expect(() => button("改按上游实扣比例")).toThrow();
    expect(button("按本地消费比例分摊").disabled).toBe(false);
    expect(button("确认结算").disabled).toBe(false);

    await click(button("按本地消费比例分摊"));
    await advance(0);
    expect(patchBodies(fetcher)[0]).toEqual({
      account_id: 1,
      version: 1,
      name: "Shared account",
      cost: "50.00",
      creditor_id: 1,
      start: "2026-09-01T00:00:00Z",
      start_mode: "exact",
      cost_kind: "exact",
      cost_source: "manual",
    });
    expect(previewCalls).toBe(2);
    expect(dom.host!.querySelector(".allocation")?.textContent).toContain("分摊依据 本地消费比例（已手动切换）");
    expect(dom.host!.querySelector(".allocation")?.textContent).not.toContain("等效倍率");
    expect(dom.host!.querySelector(".bill-import-summary")?.textContent).toContain("已改按本地消费比例分摊");
    expect(button("按本地消费比例分摊").disabled).toBe(true);

    await click(button("改按上游实扣比例"));
    await advance(0);
    expect(patchBodies(fetcher)[1]).toMatchObject({ version: 2, cost: "50.00", cost_kind: "exact", cost_source: "upstream_feed" });
    expect(previewCalls).toBe(3);
    expect(() => button("改按上游实扣比例")).toThrow();
    expect(dom.host!.querySelector(".allocation")?.textContent).toContain("分摊依据 上游实扣");
  });

  it.each([
    ["no_match", "上游无覆盖，按本地消费比例分摊"],
    ["zero_upstream", "上游命中记录扣费合计为 0，按本地消费比例分摊"],
  ] as const)("falls back to local consumption for %s with a hint and keeps settlement open", async (status, hint) => {
    vi.useFakeTimers();
    vi.setSystemTime(new Date("2026-10-01T00:00:00.000Z"));
    vi.stubGlobal("fetch", vi.fn<typeof fetch>(async input => {
      if (String(input).endsWith("/previews")) {
        return response(upstreamPreview(cycle({ cost_source: "manual" }), `fallback-${status}`, {
          upstream: upstreamSummary({ status, matched_count: status === "no_match" ? 0 : 3, ratio: null }),
        }));
      }
      return response({});
    }));

    await render(<SettleForm {...formProps({ cycles: [cycle({ cost_source: "manual" })] })} />);
    await advance(0);

    const allocation = dom.host!.querySelector<HTMLElement>(".allocation")!;
    expect(allocation.querySelector(".upstream-notice")?.textContent).toBe(hint);
    expect(allocation.textContent).toContain("分摊依据 本地消费比例");
    expect(allocation.textContent).not.toContain("等效倍率");
    expect(allocation.textContent).not.toContain("上游平均倍率");
    expect(() => button("重新抓取并核算")).toThrow();
    expect(button("确认结算").disabled).toBe(false);
  });

  it.each([
    ["stale", "上游记录尚未覆盖到截止时间，请重新抓取（服务端）"],
    ["backfilling", null],
    ["blocked", null],
  ] as const)("blocks %s cycles and force re-fetches the preview with the same cutoff", async (status, warning) => {
    vi.useFakeTimers();
    vi.setSystemTime(new Date("2026-10-01T00:00:00.000Z"));
    let previewCalls = 0;
    const fetcher = vi.fn<typeof fetch>(async input => {
      if (String(input).endsWith("/previews")) {
        previewCalls += 1;
        const blocked = previewCalls === 1;
        return response(upstreamPreview(cycle({ cost_source: "manual" }), `blocked-${status}-${previewCalls}`, {
          can_settle: !blocked,
          cost_warning: blocked ? warning : null,
          upstream: upstreamSummary({ status: blocked ? status : "ok" }),
        }));
      }
      return response({});
    });
    vi.stubGlobal("fetch", fetcher);

    await render(<SettleForm {...formProps({ cycles: [cycle({ cost_source: "manual" })] })} />);
    await advance(0);

    const fallback = {
      stale: "上游记录尚未覆盖到截止时间，请重新抓取并核算",
      backfilling: "正在回补上游记录，完成前不能出单，请稍后重新抓取并核算",
      blocked: "上游记录无法用于分摊，暂不能出单",
    }[status];
    const alert = dom.host!.querySelector(".upstream-refresh [role=alert]");
    expect(alert?.textContent).toBe(warning ?? fallback);
    expect(dom.host!.querySelectorAll("[role=alert]")).toHaveLength(1);
    expect(dom.host!.querySelector(".allocation .is-warning")).not.toBeNull();
    expect(button("确认结算").disabled).toBe(true);

    await click(button("重新抓取并核算"));
    await advance(0);

    const previewBodies = fetcher.mock.calls
      .filter(([input]) => String(input).endsWith("/previews"))
      .map(([, init]) => JSON.parse(String(init?.body)));
    expect(previewBodies).toHaveLength(2);
    expect(previewBodies[1]).toEqual(previewBodies[0]);
    expect(() => button("重新抓取并核算")).toThrow();
    expect(dom.host!.querySelector(".upstream-refresh")).toBeNull();
    expect(button("确认结算").disabled).toBe(false);
  });

  it("re-previews with the same cutoff after a settlement conflict and requires a fresh confirmation", async () => {
    vi.useFakeTimers();
    vi.setSystemTime(new Date("2026-10-01T00:00:00.000Z"));
    let previewCalls = 0;
    let settleCalls = 0;
    const fetcher = vi.fn<typeof fetch>(async input => {
      const path = String(input);
      if (path.endsWith("/previews")) {
        previewCalls += 1;
        return response(upstreamPreview(cycle({ cost_source: "manual" }), `refund-preview-${previewCalls}`));
      }
      if (path.endsWith("/settlements")) {
        settleCalls += 1;
        return settleCalls === 1
          ? response({ detail: "上游实扣记录已更新，请重新预览" }, 409)
          : response({});
      }
      return response({});
    });
    vi.stubGlobal("fetch", fetcher);
    const done = vi.fn();

    await render(<SettleForm {...formProps({ cycles: [cycle({ cost_source: "manual" })], done })} />);
    await advance(0);
    await click(button("确认结算"));
    await advance(0);

    const previewBodies = fetcher.mock.calls
      .filter(([input]) => String(input).endsWith("/previews"))
      .map(([, init]) => JSON.parse(String(init?.body)));
    expect(previewBodies).toHaveLength(2);
    expect(previewBodies[1]).toEqual(previewBodies[0]);
    expect(dom.host!.querySelector(".modal-footer [role=alert]")?.textContent)
      .toContain("上游实扣记录已更新，请重新预览（已自动重新核算，请核对后再次确认）");
    expect(done).not.toHaveBeenCalled();
    expect(settleCalls).toBe(1);
    expect(button("确认结算").disabled).toBe(false);

    await click(button("确认结算"));
    const settleBodies = fetcher.mock.calls
      .filter(([input]) => String(input).endsWith("/settlements"))
      .map(([, init]) => JSON.parse(String(init?.body)));
    expect(settleBodies.map(body => body.preview_id)).toEqual(["refund-preview-1", "refund-preview-2"]);
    expect(done).toHaveBeenCalledTimes(1);
  });

  it("leaves CSV bill cycles on their existing bill switch even when an upstream source exists", async () => {
    vi.useFakeTimers();
    vi.setSystemTime(new Date("2026-10-01T00:00:00.000Z"));
    const value = cycle({ cost_source: "upstream_bill", bill_import_id: 33, upstream_basis: "local" });
    const fetcher = vi.fn<typeof fetch>(async input => {
      if (String(input).endsWith("/previews")) {
        return response(upstreamPreview(value, "csv-with-upstream", { upstream: upstreamSummary({ basis: "local", status: null }) }));
      }
      return response({ id: 7, version: 2 });
    });
    vi.stubGlobal("fetch", fetcher);

    await render(<SettleForm {...formProps({ cycles: [value] })} />);
    await advance(0);

    expect(dom.host!.querySelector(".bill-import-summary")?.textContent).toContain("替换账单");
    expect(() => button("改按上游实扣比例")).toThrow();
    await click(button("按本地消费比例分摊"));
    expect(patchBodies(fetcher)).toEqual([expect.objectContaining({ cost_source: "manual" })]);
  });
});
