// @vitest-environment jsdom
import { act } from "react";
import { describe, expect, it, vi } from "vitest";
import { VendorBillPanel } from "./VendorBillPanel";
import { VendorGroups, expandVendorSelection } from "./VendorGroups";
import { VendorManager } from "./VendorManager";
import {
  click,
  jsonResponse as response,
  renderWithDialog,
  setInputValue,
  setSelectValue,
} from "./test-utils";
import type { Account, Catalog, Cycle, Vendor, VendorBillPreview, VendorPeriod } from "./types";

const dom = renderWithDialog();
const render = dom.render;

function button(text: string) {
  const found = Array.from(dom.host!.querySelectorAll<HTMLButtonElement>("button"))
    .find(element => element.textContent?.trim() === text);
  if (!found) throw new Error(`button not found: ${text}`);
  return found;
}

function inputForLabel(labelText: string) {
  const label = Array.from(dom.host!.querySelectorAll("label"))
    .find(element => element.textContent?.includes(labelText));
  const input = label?.querySelector<HTMLInputElement>("input");
  if (!input) throw new Error(`input not found for label: ${labelText}`);
  return input;
}

function selectForLabel(labelText: string) {
  const label = Array.from(dom.host!.querySelectorAll("label"))
    .find(element => element.textContent?.includes(labelText));
  const select = label?.querySelector<HTMLSelectElement>("select");
  if (!select) throw new Error(`select not found for label: ${labelText}`);
  return select;
}

function candidateCheckbox(name: string) {
  const checkbox = Array.from(dom.host!.querySelectorAll<HTMLInputElement>("fieldset input[type=checkbox]"))
    .find(input => input.closest("label")?.textContent?.includes(name));
  if (!checkbox) throw new Error(`candidate checkbox not found: ${name}`);
  return checkbox;
}

function cycle(overrides: Partial<Cycle> = {}): Cycle {
  return {
    id: 11,
    account_id: 101,
    name: "Visible account",
    cost_fen: 1_000,
    creditor_id: 7,
    start: "2026-09-01T00:00:00Z",
    end: null,
    status: "open",
    version: 3,
    settlement_id: null,
    cost_kind: "exact",
    ...overrides,
  };
}

function period(overrides: Partial<VendorPeriod> = {}): VendorPeriod {
  return {
    id: 21,
    vendor_id: 5,
    name: "Shared provider",
    cost_fen: 12_345,
    creditor_id: 7,
    creditor_name: "Alice",
    start: "2026-09-01T00:00:00Z",
    end: null,
    start_confirmed: true,
    version: 4,
    status: "open",
    members: [],
    ...overrides,
  };
}

function vendor(value: VendorPeriod): Vendor {
  return {
    id: 5,
    name: "Shared provider",
    cost_fen: 12_345,
    creditor_id: 7,
    creditor_name: "Alice",
    version: 2,
    archived_at: null,
    periods: [value],
  };
}

function account(id: number, name: string, value: Cycle, overrides: Partial<Account> = {}): Account {
  return {
    id,
    name,
    platform: "claude",
    kind: "paid",
    deleted: false,
    profile_version: 1,
    cycle: value,
    ...overrides,
  };
}

function unconfiguredAccount(id: number, name: string, overrides: Partial<Account> = {}): Account {
  return {
    id,
    name,
    platform: "claude",
    kind: "unconfigured",
    deleted: false,
    profile_version: null,
    cycle: null,
    ...overrides,
  };
}

function catalog(): Catalog {
  return {
    accounts: [],
    users: [{ id: 7, name: "Alice" }],
    coverage_from: "2026-01-01T00:00:00Z",
  };
}

function billPreview(overrides: Partial<VendorBillPreview> = {}): VendorBillPreview {
  return {
    id: "vendor-bill-preview",
    cost_fen: 10_000,
    bill_total_fen: 10_000,
    total: "100.00",
    matched_amount: "100.00",
    unmatched_amount: "0",
    matched_count: 1,
    unmatched_count: 0,
    outside_count: 0,
    outside_amount: "0",
    local_unmatched_count: 0,
    record_count: 1,
    file_name: "usage.csv",
    end: "2026-10-01T00:00:00Z",
    version: 1,
    allocations: [],
    can_confirm: true,
    accounts: [{
      account_id: 101,
      cycle_id: 11,
      name: "Visible account",
      amount_fen: 10_000,
      total_consumption: "1.00",
      allocations: [],
    }],
    basis: "matched_upstream",
    coverage_warnings: [],
    ...overrides,
  };
}

function setFile(input: HTMLInputElement, name: string, text: string) {
  const file = { name, size: text.length, text: async () => text } as File;
  Object.defineProperty(input, "files", { configurable: true, value: [file] });
}

describe("vendor group selection and presentation", () => {
  it("expands a selected member to every cycle in its period, including deleted financial members", () => {
    const deleted = cycle({ id: 12, account_id: 102, name: "Deleted account", account_deleted: true });
    const other = cycle({ id: 13, account_id: 103, name: "Another account" });
    expect(expandVendorSelection([11], [period({ members: [cycle(), deleted, other] })]))
      .toEqual([11, 12, 13]);
  });

  it("hides deleted members, shows pending bill splits instead of zero, and keeps group cost singular", async () => {
    const deleted = cycle({ id: 12, account_id: 102, name: "Deleted account", account_deleted: true });
    const visible = cycle({ id: 11, account_id: 101, name: "Visible account" });
    const value = period({ members: [visible, deleted] });
    const onSettle = vi.fn();

    await render(<VendorGroups
      vendors={[vendor(value)]}
      accounts={[account(101, "Visible account", visible, { allocation_pending: true })]}
      admin
      query=""
      filter="all"
      onSettle={onSettle}
      onManage={vi.fn()}
      onDetail={vi.fn()}
    />);

    expect(dom.host!.textContent).toContain("1 个账号");
    expect(dom.host!.textContent).toContain("待账单拆分");
    expect(dom.host!.textContent).not.toContain("Deleted account");
    expect(dom.host!.textContent).not.toContain("¥0.00");
    expect(dom.host!.textContent!.match(/¥123\.45/g)).toHaveLength(1);

    await click(button("整组结算"));
    expect(onSettle).toHaveBeenCalledWith([11, 12]);
  });
});

describe("vendor group manager v0.11.1 flows", () => {
  it("creates one group and its first period in one atomic request", async () => {
    const first = unconfiguredAccount(101, "Unconfigured Alpha");
    const second = unconfiguredAccount(102, "Cancelled draft Beta", {
      profile_version: null,
      cycle: cycle({ id: 12, account_id: 102, name: "Cancelled draft Beta", status: "cancelled", end: "2026-08-31T00:00:00Z" }),
    });
    const fetcher = vi.fn<typeof fetch>(async () => response({ id: 5 }));
    const refresh = vi.fn(async () => {});
    const close = vi.fn();
    vi.stubGlobal("fetch", fetcher);

    await render(<VendorManager
      vendors={[]}
      accounts={[first, second]}
      catalog={catalog()}
      close={close}
      refresh={refresh}
      initialAction="create"
    />);

    setInputValue(inputForLabel("账号组名称"), "Shared provider");
    setInputValue(inputForLabel("本期准确总成本（元）"), "12.34");
    setInputValue(inputForLabel("共同起点（北京时间）"), "2026-09-01T08:00:00");
    setSelectValue(selectForLabel("起点方式"), "exact");
    await click(button("全选"));
    expect(candidateCheckbox("Unconfigured Alpha").checked).toBe(true);
    expect(candidateCheckbox("Cancelled draft Beta").checked).toBe(true);
    await click(button("清空"));
    expect(candidateCheckbox("Unconfigured Alpha").checked).toBe(false);
    await click(button("全选"));
    await click(button("保存"));

    expect(fetcher).toHaveBeenCalledTimes(1);
    const [path, options] = fetcher.mock.calls[0];
    expect(String(path)).toBe("/settlement/api/v1/vendors");
    expect(options?.method).toBe("POST");
    expect(JSON.parse(String(options?.body))).toEqual({
      name: "Shared provider",
      cost: "12.34",
      creditor_id: 7,
      start: "2026-09-01T00:00:00.000Z",
      start_mode: "exact",
      account_ids: [101, 102],
    });
    expect(refresh).toHaveBeenCalledTimes(1);
    expect(close).toHaveBeenCalledTimes(1);
  });

  it("offers only unconfigured, live, unassigned accounts, including cancelled no-profile drafts", async () => {
    const eligible = unconfiguredAccount(101, "Eligible");
    const cancelledDraft = unconfiguredAccount(102, "Cancelled no-profile draft", {
      cycle: cycle({ id: 12, account_id: 102, status: "cancelled", end: "2026-08-31T00:00:00Z" }),
    });
    const deleted = unconfiguredAccount(103, "Deleted", { deleted: true });
    const assigned = unconfiguredAccount(104, "Already assigned", { vendor_id: 5 });
    const configured = account(105, "Configured", cycle({ id: 15, account_id: 105 }));

    await render(<VendorManager
      vendors={[]}
      accounts={[eligible, cancelledDraft, deleted, assigned, configured]}
      catalog={catalog()}
      close={vi.fn()}
      refresh={vi.fn(async () => {})}
      initialAction="create"
    />);
    expect(dom.host!.textContent).toContain("Eligible");
    expect(dom.host!.textContent).toContain("Cancelled no-profile draft");
    expect(dom.host!.textContent).not.toContain("Deleted");
    expect(dom.host!.textContent).not.toContain("Already assigned");
    expect(dom.host!.textContent).not.toContain("Configured");
  });

  it("adds members to an open period with its active period version", async () => {
    const value = period({ members: [cycle()] });
    const fetcher = vi.fn<typeof fetch>(async () => response({}));
    vi.stubGlobal("fetch", fetcher);

    await render(<VendorManager
      vendors={[vendor(value)]}
      accounts={[unconfiguredAccount(102, "New member")]}
      catalog={catalog()}
      close={vi.fn()}
      refresh={vi.fn(async () => {})}
      initialVendorId={5}
      initialAction="add"
    />);
    await act(async () => { candidateCheckbox("New member").click(); });
    await click(button("保存"));

    const [path, options] = fetcher.mock.calls[0];
    expect(String(path)).toBe("/settlement/api/v1/vendors/5/members");
    expect(JSON.parse(String(options?.body))).toEqual({
      version: 2,
      period_version: 4,
      account_ids: [102],
    });
  });

  it("adds members to a settled group as a next-period draft with a null period version", async () => {
    const settled = period({ status: "settled", end: "2026-10-01T00:00:00Z", members: [cycle({ status: "settled", end: "2026-10-01T00:00:00Z" })] });
    const fetcher = vi.fn<typeof fetch>(async () => response({}));
    vi.stubGlobal("fetch", fetcher);

    await render(<VendorManager
      vendors={[vendor(settled)]}
      accounts={[unconfiguredAccount(102, "Next period member")]}
      catalog={catalog()}
      close={vi.fn()}
      refresh={vi.fn(async () => {})}
      initialVendorId={5}
      initialAction="add"
    />);
    expect(dom.host!.textContent).toContain("新增成员从下一期生效，已结算账期保持不变。");
    await act(async () => { candidateCheckbox("Next period member").click(); });
    await click(button("保存"));

    const [path, options] = fetcher.mock.calls[0];
    expect(String(path)).toBe("/settlement/api/v1/vendors/5/members");
    expect(JSON.parse(String(options?.body))).toEqual({
      version: 2,
      period_version: null,
      account_ids: [102],
    });
  });

  it("renews the whole settled group without a member selection payload", async () => {
    const settled = period({ status: "settled", end: "2026-10-01T00:00:00Z", members: [cycle({ status: "settled", end: "2026-10-01T00:00:00Z" })] });
    const fetcher = vi.fn<typeof fetch>(async () => response({}));
    vi.stubGlobal("fetch", fetcher);

    await render(<VendorManager
      vendors={[vendor(settled)]}
      accounts={[]}
      catalog={catalog()}
      close={vi.fn()}
      refresh={vi.fn(async () => {})}
      initialVendorId={5}
      initialAction="renew"
    />);
    expect(dom.host!.querySelectorAll('input[type="checkbox"]')).toHaveLength(0);
    setInputValue(inputForLabel("下期准确总成本（元）"), "15.00");
    await click(button("确认整组续费"));

    const [path, options] = fetcher.mock.calls[0];
    expect(String(path)).toBe("/settlement/api/v1/vendors/5/renew");
    const body = JSON.parse(String(options?.body));
    expect(body).toEqual({
      version: 2,
      period_version: 4,
      cost: "15.00",
      creditor_id: 7,
    });
    expect(body).not.toHaveProperty("account_ids");
    expect(body).not.toHaveProperty("members");
  });

  it("keeps settled groups and current members visible with one group cost", async () => {
    const settledCycle = cycle({ id: 11, status: "settled", end: "2026-10-01T00:00:00Z", settlement_id: 9 });
    const settled = period({ status: "settled", end: "2026-10-01T00:00:00Z", members: [settledCycle] });
    const settledVendor = {
      ...vendor(settled),
      current_members: [{ account_id: 101, name: "Visible account", account_deleted: false, profile_version: 2 }],
    };
    const onManage = vi.fn();

    await render(<VendorGroups
      vendors={[settledVendor]}
      accounts={[account(101, "Visible account", settledCycle, { mine: null })]}
      admin
      query=""
      filter="all"
      onSettle={vi.fn()}
      onManage={onManage}
      onDetail={vi.fn()}
    />);

    expect(dom.host!.textContent).toContain("Shared provider");
    expect(dom.host!.textContent).toContain("Visible account");
    expect(dom.host!.textContent).toContain("已结算／待续费");
    expect(dom.host!.textContent!.match(/¥123\.45/g)).toHaveLength(1);
    expect(dom.host!.textContent).not.toContain("修改组成本");
    expect(dom.host!.textContent).not.toContain("整组结算");

    await click(button("整组续费"));
    expect(onManage).toHaveBeenCalledWith(5, "renew");
  });
});

describe("vendor manager", () => {
  it("keeps deleted period members in the complete group save payload", async () => {
    const deleted = cycle({ id: 12, account_id: 102, name: "Deleted account", account_deleted: true });
    const value = period({ members: [cycle(), deleted] });
    const fetcher = vi.fn<typeof fetch>(async () => response({}));
    vi.stubGlobal("fetch", fetcher);

    await render(<VendorManager
      vendors={[vendor(value)]}
      accounts={[]}
      catalog={catalog()}
      close={vi.fn()}
      refresh={vi.fn(async () => {})}
    />);
    await click(button("整组配置"));

    expect(dom.host!.querySelectorAll("dialog .form")).toHaveLength(1);
    expect(dom.host!.textContent).toContain("Deleted account · 已删除，保留本期账务");
    await click(button("保存"));

    const saveCall = fetcher.mock.calls.find(([input]) => String(input).endsWith("/vendor-periods/21"));
    expect(saveCall).toBeDefined();
    expect(JSON.parse(String(saveCall?.[1]?.body))).toMatchObject({
      version: 4,
      members: [
        { cycle_id: 11, version: 3 },
        { cycle_id: 12, version: 3 },
      ],
    });
  });

  it("renews settled groups from the overview and never offers retired first-period setup", async () => {
    const settled = period({ status: "settled", end: "2026-10-01T00:00:00Z", members: [cycle({ status: "settled", end: "2026-10-01T00:00:00Z" })] });
    const emptyVendor: Vendor = { ...vendor(settled), id: 6, name: "Boundary group", periods: [] };
    const fetcher = vi.fn<typeof fetch>(async () => response({}));
    vi.stubGlobal("fetch", fetcher);

    await render(<VendorGroups
      vendors={[vendor(settled), emptyVendor]}
      accounts={[]}
      admin
      query=""
      filter="all"
      onSettle={vi.fn()}
      onManage={vi.fn()}
      onDetail={vi.fn()}
    />);
    expect(dom.host!.textContent).not.toContain("待配置首期");
    expect(dom.host!.textContent).not.toContain("配置首期");

    await render(<VendorManager
      vendors={[vendor(settled), emptyVendor]}
      accounts={[]}
      catalog={catalog()}
      close={vi.fn()}
      refresh={vi.fn(async () => {})}
    />);
    expect(dom.host!.textContent).not.toContain("配置首期");
    await click(button("整组续费"));
    await click(button("确认整组续费"));

    expect(fetcher).toHaveBeenCalledTimes(1);
    expect(String(fetcher.mock.calls[0]?.[0])).toBe("/settlement/api/v1/vendors/5/renew");
  });

  it("isolates create defaults from initialVendorId, blocks stale non-create fallthrough, and closes after scoped archive", async () => {
    const legacyOpen = period({
      cost_fen: 54_321,
      creditor_id: 99,
      start: "2026-08-15T00:00:00Z",
      start_mode: "date_estimate",
      members: [cycle()],
    });
    const fetcher = vi.fn<typeof fetch>(async () => response({ ok: true }));
    vi.stubGlobal("fetch", fetcher);

    await render(<VendorManager
      key="create-with-stale-vendor-id"
      vendors={[vendor(legacyOpen)]}
      accounts={[unconfiguredAccount(102, "Fresh candidate")]}
      catalog={catalog()}
      close={vi.fn()}
      refresh={vi.fn(async () => {})}
      initialVendorId={5}
      initialAction="create"
    />);
    expect(inputForLabel("本期准确总成本（元）").value).toBe("0.00");
    expect(selectForLabel("统一垫付人").value).toBe("7");
    expect(selectForLabel("起点方式").value).toBe("exact");
    expect(Array.from(selectForLabel("起点方式").options).map(o => o.value)).not.toContain("date_estimate");

    await render(<VendorManager
      key="renew-archived-vendor"
      vendors={[{ ...vendor(legacyOpen), archived_at: "2026-10-02T00:00:00Z" }]}
      accounts={[unconfiguredAccount(102, "Fresh candidate")]}
      catalog={catalog()}
      close={vi.fn()}
      refresh={vi.fn(async () => {})}
      initialVendorId={5}
      initialAction="renew"
    />);
    expect(dom.host!.textContent).toContain("暂无可管理的账号组");
    expect(dom.host!.querySelector("form")).toBeNull();

    const emptyVendor: Vendor = { ...vendor(legacyOpen), id: 6, name: "Empty periods", periods: [] };
    await render(<VendorManager
      key="renew-empty-periods-vendor"
      vendors={[emptyVendor]}
      accounts={[]}
      catalog={catalog()}
      close={vi.fn()}
      refresh={vi.fn(async () => {})}
      initialVendorId={6}
      initialAction="renew"
    />);
    await click(button("确认整组续费"));
    expect(fetcher).not.toHaveBeenCalled();
    expect(dom.host!.textContent).toContain("账号组状态已变化，请刷新重试");

    const settled = period({ status: "settled", end: "2026-10-01T00:00:00Z", members: [cycle({ status: "settled", end: "2026-10-01T00:00:00Z" })] });
    const close = vi.fn();
    const refresh = vi.fn(async () => {});
    await render(<VendorManager
      key="archive-scoped-vendor"
      vendors={[vendor(settled)]}
      accounts={[]}
      catalog={catalog()}
      close={close}
      refresh={refresh}
      initialVendorId={5}
    />);
    await click(button("归档"));
    await click(button("确认归档"));
    expect(fetcher).toHaveBeenCalledTimes(1);
    expect(String(fetcher.mock.calls[0]?.[0])).toBe("/settlement/api/v1/vendors/5/archive");
    expect(refresh).toHaveBeenCalledTimes(1);
    expect(close).toHaveBeenCalledTimes(1);
  });
});

describe("vendor bill panel", () => {
  it("displays difference and outside stats and confirms in one click without dual checkboxes", async () => {
    const fetcher = vi.fn<typeof fetch>(async input => {
      if (String(input).endsWith("/bill-previews")) {
        return response(billPreview({
          id: "difference-preview",
          bill_total_fen: 9_900,
          matched_amount: "99.00",
          unmatched_amount: "1.00",
          unmatched_count: 1,
          outside_count: 1,
          outside_amount: "5.00",
        }));
      }
      return response({});
    });
    const onConfirmed = vi.fn(async () => {});
    vi.stubGlobal("fetch", fetcher);

    await render(<VendorBillPanel
      period={period({ version: 4, start_confirmed: true })}
      cycles={[cycle()]}
      end="2026-10-01T00:00:00Z"
      onConfirmed={onConfirmed}
    />);

    const fileInput = dom.host!.querySelector<HTMLInputElement>("input[type=file]");
    if (!fileInput) throw new Error("bill file input not found");
    setFile(fileInput, "usage.csv", "timestamp,cost\n2026-09-20T00:00:00Z,99\n");
    await act(async () => {
      fileInput.dispatchEvent(new Event("change", { bubbles: true }));
      await Promise.resolve();
      await Promise.resolve();
    });
    await click(button("账单预览"));

    expect(dom.host!.textContent).toContain("差额");
    expect(dom.host!.textContent).toContain("范围外（已自动排除）");
    expect(dom.host!.textContent).not.toContain("确认组成本与账单");
    expect(dom.host!.textContent).not.toContain("确认排除范围外记录");
    const confirmButton = button("确认分摊依据");
    expect(confirmButton.disabled).toBe(false);

    await click(confirmButton);
    const confirmCall = fetcher.mock.calls.find(([input]) => String(input).endsWith("/bill-confirm"));
    expect(JSON.parse(String(confirmCall?.[1]?.body))).toEqual({
      version: 4,
      preview_id: "difference-preview",
    });
    expect(onConfirmed).toHaveBeenCalledTimes(1);
  });

  it("explains the local consumption fallback and refuses a no-match split without a positive basis", async () => {
    const fetcher = vi.fn<typeof fetch>(async input => {
      if (String(input).endsWith("/bill-previews")) {
        return response(billPreview({
          id: "local-fallback",
          cost_fen: 10_000,
          bill_total_fen: 0,
          total: "0.00",
          matched_amount: "0",
          unmatched_amount: "10.00",
          matched_count: 0,
          unmatched_count: 1,
          basis: "local_consumption",
          can_confirm: false,
          accounts: [{
            account_id: 101,
            cycle_id: 11,
            name: "Visible account",
            amount_fen: null,
            total_consumption: "0",
            allocations: [],
          }],
        }));
      }
      return response({});
    });
    vi.stubGlobal("fetch", fetcher);

    await render(<VendorBillPanel
      period={period({ start_confirmed: true })}
      cycles={[cycle()]}
      end="2026-10-01T00:00:00Z"
      onConfirmed={vi.fn(async () => {})}
    />);
    const fileInput = dom.host!.querySelector<HTMLInputElement>("input[type=file]");
    if (!fileInput) throw new Error("bill file input not found");
    setFile(fileInput, "no-match.csv", "timestamp,cost\n2026-09-20T00:00:00Z,10\n");
    await act(async () => {
      fileInput.dispatchEvent(new Event("change", { bubbles: true }));
      await Promise.resolve();
      await Promise.resolve();
    });
    await click(button("账单预览"));

    expect(dom.host!.textContent).toContain("无正金额匹配，按各账号本地原始消费分摊。");
    expect(dom.host!.textContent).toContain("没有正金额匹配或本地消费依据，无法分摊");
    expect(dom.host!.textContent).toContain("Visible account—");
    expect(dom.host!.textContent).not.toContain("Visible account¥0.00");
    expect(button("确认分摊依据").disabled).toBe(true);
  });

  it("keeps the CSV draft while version and cutoff invalidate the old preview", async () => {
    const fetcher = vi.fn<typeof fetch>(async input => {
      if (String(input).endsWith("/bill-previews")) {
        const body = JSON.parse(String(fetcher.mock.calls.at(-1)?.[1]?.body));
        return response(billPreview({
          id: `preview-v${body.version}`,
          file_name: "draft.csv",
          accounts: [{
            account_id: 101,
            cycle_id: 11,
            name: `preview-v${body.version}`,
            amount_fen: 10_000,
            total_consumption: "1.00",
            allocations: [],
          }],
        }));
      }
      return response({});
    });
    vi.stubGlobal("fetch", fetcher);
    const initialPeriod = period({ version: 4, start_confirmed: true });
    const updatedPeriod = period({ version: 5, start_confirmed: true });
    const end = "2026-10-01T00:00:00Z";

    await render(<VendorBillPanel
      period={initialPeriod}
      cycles={[cycle()]}
      end={end}
      onConfirmed={vi.fn(async () => {})}
    />);
    const fileInput = dom.host!.querySelector<HTMLInputElement>("input[type=file]");
    if (!fileInput) throw new Error("bill file input not found");
    setFile(fileInput, "draft.csv", "timestamp,cost\n2026-09-20T00:00:00Z,10\n");
    await act(async () => {
      fileInput.dispatchEvent(new Event("change", { bubbles: true }));
      await Promise.resolve();
      await Promise.resolve();
    });
    await click(button("账单预览"));
    expect(dom.host!.textContent).toContain("preview-v4");

    await render(<VendorBillPanel
      period={updatedPeriod}
      cycles={[cycle()]}
      end="2026-10-02T00:00:00Z"
      onConfirmed={vi.fn(async () => {})}
    />);
    expect(dom.host!.textContent).not.toContain("preview-v4");
    const updatedFileInput = dom.host!.querySelector<HTMLInputElement>("input[type=file]");
    expect(updatedFileInput?.files?.[0]?.name).toBe("draft.csv");

    await click(button("账单预览"));
    const billCalls = fetcher.mock.calls.filter(([input]) => String(input).endsWith("/bill-previews"));
    expect(billCalls).toHaveLength(3);
    expect(JSON.parse(String(billCalls[0][1]?.body))).toMatchObject({ version: 4, end });
    expect(JSON.parse(String(billCalls[1][1]?.body))).toMatchObject({ version: 4, end });
    expect(JSON.parse(String(billCalls[2][1]?.body))).toMatchObject({
      version: 5,
      end: "2026-10-02T00:00:00Z",
      csv: "timestamp,cost\n2026-09-20T00:00:00Z,10\n",
      file_name: "draft.csv",
    });
  });

  it("clears expired or evicted vendor bill preview on 404/409 confirm failure and refreshes on explicit click", async () => {
    let previewSeq = 0;
    let confirmSeq = 0;
    const onConfirmed = vi.fn(async () => {});
    const fetcher = vi.fn<typeof fetch>(async input => {
      const path = String(input);
      if (path.endsWith("/bill-previews")) {
        previewSeq += 1;
        return response(billPreview({ id: `vbp-${previewSeq}` }));
      }
      if (path.endsWith("/bill-confirm")) {
        confirmSeq += 1;
        if (confirmSeq === 1) {
          return response({ detail: "记录不存在" }, 404);
        }
        return response({ ok: true });
      }
      return response({});
    });
    vi.stubGlobal("fetch", fetcher);

    await render(
      <VendorBillPanel
        period={period({ version: 4, start_confirmed: true, bill_import_id: 9 })}
        cycles={[cycle()]}
        end="2026-10-01T00:00:00Z"
        onConfirmed={onConfirmed}
      />,
    );

    await click(button("沿用已导入账单"));
    expect(previewSeq).toBe(1);
    await click(button("确认分摊依据"));
    expect(dom.host!.textContent).toContain("记录不存在");
    expect(dom.host!.textContent).not.toContain("确认分摊依据");

    await click(button("沿用已导入账单"));
    expect(previewSeq).toBe(2);
    await click(button("确认分摊依据"));
    expect(confirmSeq).toBe(2);
    expect(onConfirmed).toHaveBeenCalledTimes(1);
  });

  it("resets VendorBillPanel start input when switching period.id and preserves draft opening versions in VendorManager against concurrent overwrites", async () => {
    const onConfirmed = vi.fn(async () => {});
    const p1 = period({ id: 501, start: "2026-09-01T00:00:00Z", start_confirmed: false });
    const p2 = period({ id: 502, start: "2026-09-15T00:00:00Z", start_confirmed: false });
    await render(
      <VendorBillPanel
        period={p1}
        cycles={[cycle()]}
        end="2026-10-01T00:00:00Z"
        onConfirmed={onConfirmed}
      />,
    );
    const startInput = dom.host!.querySelector<HTMLInputElement>('input[type="datetime-local"]')!;
    setInputValue(startInput, "2026-09-05T12:00");
    expect(startInput.value).toBe("2026-09-05T12:00");

    await render(
      <VendorBillPanel
        period={p2}
        cycles={[cycle()]}
        end="2026-10-01T00:00:00Z"
        onConfirmed={onConfirmed}
      />,
    );
    expect(dom.host!.querySelector<HTMLInputElement>('input[type="datetime-local"]')!.value).toBe(
      "2026-09-15T08:00",
    );

    // VendorManager: dirty reset, clean resync, and optimistic concurrency protection on concurrent admin edit.
    const submittedBodies: Record<string, unknown>[] = [];
    let serverVersion = 3;
    vi.stubGlobal(
      "fetch",
      vi.fn<typeof fetch>(async (input, init) => {
        if (String(input).endsWith("/vendor-periods/70") && init?.method === "PATCH") {
          const body = JSON.parse(String(init.body)) as Record<string, unknown>;
          submittedBodies.push(body);
          if (body.version !== serverVersion) {
            return response({ detail: "账号组周期已变化，请刷新" }, 409);
          }
          return response({ ok: true });
        }
        return response({});
      }),
    );
    const makeVendor = (version: number, costFen: number, memberVersion = version): Vendor => ({
      id: 7,
      name: "Shared Pool",
      cost_fen: costFen,
      creditor_id: 1,
      version,
      archived_at: null,
      current_members: [],
      periods: [
        period({
          id: 70,
          vendor_id: 7,
          cost_fen: costFen,
          creditor_id: 1,
          version,
          members: [cycle({ id: 71, account_id: 101, version: memberVersion })],
        }),
      ],
    });
    const catalogData: Catalog = {
      accounts: [],
      users: [
        { id: 1, name: "Owner" },
        { id: 2, name: "Bob" },
      ],
      coverage_from: "2026-01-01T00:00:00Z",
    };
    const close = vi.fn();
    const refresh = vi.fn(async () => {});
    await render(
      <VendorManager
        vendors={[makeVendor(3, 8_000)]}
        accounts={[]}
        catalog={catalogData}
        initialVendorId={7}
        initialAction="edit"
        close={close}
        refresh={refresh}
      />,
    );
    const costInputEl = inputForLabel("本期准确总成本（元）");
    setInputValue(costInputEl, "95.00");
    // Dirty blocks backdrop close.
    const dialog = dom.host!.querySelector("dialog")!;
    await act(async () => {
      dialog.dispatchEvent(new MouseEvent("click", { bubbles: true }));
    });
    expect(close).not.toHaveBeenCalled();

    // Reverting cost back to baseline resets dirty so clean backdrop close works again.
    setInputValue(costInputEl, "80.00");
    await act(async () => {
      dialog.dispatchEvent(new MouseEvent("click", { bubbles: true }));
    });
    expect(close).toHaveBeenCalledTimes(1);

    // While untouched (!dirty), another admin's polled update cleanly syncs BOTH cost and version.
    serverVersion = 4;
    await render(
      <VendorManager
        vendors={[makeVendor(4, 12_000)]}
        accounts={[]}
        catalog={catalogData}
        initialVendorId={7}
        initialAction="edit"
        close={close}
        refresh={refresh}
      />,
    );
    expect(inputForLabel("本期准确总成本（元）").value).toBe("120.00");

    // Admin A edits creditor (leaving cost at 120.00 -> dirty=true), while Admin B updates cost to 150.00 (v5).
    setSelectValue(selectForLabel("统一垫付人"), "2");
    serverVersion = 5;
    await render(
      <VendorManager
        vendors={[makeVendor(5, 15_000, 5)]}
        accounts={[]}
        catalog={catalogData}
        initialVendorId={7}
        initialAction="edit"
        close={close}
        refresh={refresh}
      />,
    );
    // Live poll MUST NOT overwrite dirty draft input or silently bump draft version to 5.
    expect(inputForLabel("本期准确总成本（元）").value).toBe("120.00");

    await click(button("保存"));
    // Submits opening draft version (4) and member version (4), triggering 409 instead of clobbering 150.00!
    expect(submittedBodies[0]).toMatchObject({
      version: 4,
      cost: "120.00",
      creditor_id: 2,
      members: [{ cycle_id: 71, version: 4 }],
    });
    expect(dom.host!.textContent).toContain("账号组周期已变化，请刷新");
    expect(close).toHaveBeenCalledTimes(1);
    expect(refresh).toHaveBeenCalledTimes(1);

    // Clicking "加载最新配置" cleanly reloads Admin B's 150.00 + v5 and clears the conflict error.
    await click(button("加载最新配置"));
    expect(inputForLabel("本期准确总成本（元）").value).toBe("150.00");
    expect(selectForLabel("统一垫付人").value).toBe("1");
    expect(dom.host!.textContent).not.toContain("账号组周期已变化，请刷新");

    // Re-applying creditor change on top of Admin B's 150.00 succeeds with v5 without losing 150.00.
    setSelectValue(selectForLabel("统一垫付人"), "2");
    await click(button("保存"));
    expect(submittedBodies[1]).toMatchObject({
      version: 5,
      cost: "150.00",
      creditor_id: 2,
      members: [{ cycle_id: 71, version: 5 }],
    });
    expect(close).toHaveBeenCalledTimes(2);
  });

  it("preserves opening vendor and period versions for dirty add and renew drafts when polling updates vendors", async () => {
    const calls: { path: string; body: Record<string, unknown> }[] = [];
    vi.stubGlobal(
      "fetch",
      vi.fn<typeof fetch>(async (input, init) => {
        calls.push({
          path: String(input),
          body: JSON.parse(String(init?.body || "{}")) as Record<string, unknown>,
        });
        return response({ detail: "账号组已变化，请刷新" }, 409);
      }),
    );

    const openPeriodV4 = period({ id: 21, version: 4, members: [cycle()] });
    const openPeriodV5 = period({ id: 21, version: 5, members: [cycle({ version: 4 })] });
    const v2 = { ...vendor(openPeriodV4), version: 2 };
    const v3 = { ...vendor(openPeriodV5), version: 3 };

    // Dirty add draft keeps opening vendor version (2) and period version (4) after poll updates to (3, 5).
    await render(
      <VendorManager
        key="dirty-add-conflict"
        vendors={[v2]}
        accounts={[unconfiguredAccount(102, "New member")]}
        catalog={catalog()}
        close={vi.fn()}
        refresh={vi.fn(async () => {})}
        initialVendorId={5}
        initialAction="add"
      />,
    );
    await act(async () => {
      candidateCheckbox("New member").click();
    });
    await render(
      <VendorManager
        key="dirty-add-conflict"
        vendors={[v3]}
        accounts={[unconfiguredAccount(102, "New member")]}
        catalog={catalog()}
        close={vi.fn()}
        refresh={vi.fn(async () => {})}
        initialVendorId={5}
        initialAction="add"
      />,
    );
    await click(button("保存"));
    expect(calls[0]).toEqual({
      path: "/settlement/api/v1/vendors/5/members",
      body: { version: 2, period_version: 4, account_ids: [102] },
    });

    // Dirty renew draft keeps opening vendor version (2) and settled period version (4) after poll updates to (3, 5).
    const settledV4 = period({
      id: 21,
      status: "settled",
      end: "2026-10-01T00:00:00Z",
      cost_fen: 10_000,
      version: 4,
      members: [cycle({ status: "settled", end: "2026-10-01T00:00:00Z" })],
    });
    const settledV5 = { ...settledV4, cost_fen: 18_000, version: 5 };
    await render(
      <VendorManager
        key="dirty-renew-conflict"
        vendors={[{ ...vendor(settledV4), version: 2 }]}
        accounts={[]}
        catalog={catalog()}
        close={vi.fn()}
        refresh={vi.fn(async () => {})}
        initialVendorId={5}
        initialAction="renew"
      />,
    );
    setInputValue(inputForLabel("下期准确总成本（元）"), "12.00");
    await render(
      <VendorManager
        key="dirty-renew-conflict"
        vendors={[{ ...vendor(settledV5), version: 3 }]}
        accounts={[]}
        catalog={catalog()}
        close={vi.fn()}
        refresh={vi.fn(async () => {})}
        initialVendorId={5}
        initialAction="renew"
      />,
    );
    await click(button("确认整组续费"));
    expect(calls[1]).toEqual({
      path: "/settlement/api/v1/vendors/5/renew",
      body: { version: 2, period_version: 4, cost: "12.00", creditor_id: 7 },
    });
  });

  it("keeps conflict and dirty edits when reloadLatest refresh fails, and exits cleanly when another admin settles or renews concurrently", async () => {
    const v4 = {
      ...vendor(period({ id: 70, vendor_id: 7, cost_fen: 8_000, version: 4, members: [cycle({ id: 71, version: 4 })] })),
      id: 7,
      version: 4,
    };
    const v5 = {
      ...vendor(period({ id: 70, vendor_id: 7, cost_fen: 15_000, version: 5, members: [cycle({ id: 71, version: 5 })] })),
      id: 7,
      version: 5,
    };
    const fetcher = vi.fn<typeof fetch>(async () => response({ detail: "账号组周期已变化，请刷新" }, 409));
    vi.stubGlobal("fetch", fetcher);

    let failRefresh = true;
    let currentVendors = [v4];
    const renderEdit = async () => {
      await render(
        <VendorManager
          key="reload-failure-recovery"
          vendors={currentVendors}
          accounts={[]}
          catalog={catalog()}
          close={vi.fn()}
          refresh={async () => {
            if (failRefresh) throw new Error("网络暂时不可用");
            currentVendors = [v5];
          }}
          initialVendorId={7}
          initialAction="edit"
        />,
      );
    };

    await renderEdit();
    setInputValue(inputForLabel("本期准确总成本（元）"), "99.00");
    await click(button("保存"));
    expect(dom.host!.textContent).toContain("账号组周期已变化，请刷新");
    expect(button("加载最新配置")).toBeDefined();

    // First click on "加载最新配置" fails to refresh: MUST NOT wipe edits or clear conflict.
    await click(button("加载最新配置"));
    expect(dom.host!.textContent).toContain("网络暂时不可用");
    expect(inputForLabel("本期准确总成本（元）").value).toBe("99.00");
    expect(button("加载最新配置")).toBeDefined();

    // Network recovers: clicking "加载最新配置" refreshes and loads v5 cleanly.
    failRefresh = false;
    await click(button("加载最新配置"));
    await renderEdit();
    expect(inputForLabel("本期准确总成本（元）").value).toBe("150.00");
    expect(dom.host!.textContent).not.toContain("网络暂时不可用");
    expect(dom.host!.textContent).not.toContain("加载最新配置");

    // Concurrent renew conflict: Admin B already renewed vendor 8 (new open period).
    const settledP1 = period({
      id: 80,
      vendor_id: 8,
      status: "settled",
      end: "2026-10-01T00:00:00Z",
      cost_fen: 10_000,
      version: 2,
      members: [cycle({ id: 81, status: "settled", end: "2026-10-01T00:00:00Z" })],
    });
    const openP2 = period({
      id: 82,
      vendor_id: 8,
      status: "open",
      end: null,
      cost_fen: 14_000,
      version: 1,
      members: [cycle({ id: 83, status: "open", end: null })],
    });
    const vendorSettled: Vendor = { ...vendor(settledP1), id: 8, version: 2, periods: [settledP1] };
    const vendorAlreadyRenewed: Vendor = { ...vendor(openP2), id: 8, version: 3, periods: [openP2, settledP1] };
    const renewRefresh = vi.fn(async () => {});

    await render(
      <VendorManager
        key="concurrent-renew-already-open"
        vendors={[vendorSettled]}
        accounts={[]}
        catalog={catalog()}
        close={vi.fn()}
        refresh={renewRefresh}
        initialVendorId={8}
        initialAction="renew"
      />,
    );
    // Even while untouched, polling an already-renewed vendor must NOT rebind the renew draft to openP2.
    await render(
      <VendorManager
        key="concurrent-renew-already-open"
        vendors={[vendorAlreadyRenewed]}
        accounts={[]}
        catalog={catalog()}
        close={vi.fn()}
        refresh={renewRefresh}
        initialVendorId={8}
        initialAction="renew"
      />,
    );
    expect(inputForLabel("下期准确总成本（元）").value).toBe("100.00");
    await click(button("确认整组续费"));
    const lastRenewCall = fetcher.mock.calls.at(-1);
    expect(JSON.parse(String(lastRenewCall?.[1]?.body))).toMatchObject({
      version: 2,
      period_version: 2,
    });
    // Clicking "加载最新配置" exits the invalid renew form to list view without an extra redundant refresh.
    const callsBeforeReload = renewRefresh.mock.calls.length;
    await click(button("加载最新配置"));
    expect(renewRefresh.mock.calls.length).toBe(callsBeforeReload);
    expect(dom.host!.querySelector("form")).toBeNull();
    expect(dom.host!.textContent).toContain("账号组已有开放账期，请刷新重试");

    // Concurrent edit conflict where Admin B settles the period: "加载最新配置" exits cleanly to list view.
    const editRefresh = vi.fn(async () => {});
    const openEditVendor: Vendor = { ...vendor(openP2), id: 9, version: 3, periods: [{ ...openP2, vendor_id: 9 }] };
    const settledEditVendor: Vendor = {
      ...openEditVendor,
      version: 4,
      periods: [{ ...openP2, vendor_id: 9, status: "settled", end: "2026-10-15T00:00:00Z", version: 2 }],
    };
    await render(
      <VendorManager
        key="concurrent-edit-settled"
        vendors={[openEditVendor]}
        accounts={[]}
        catalog={catalog()}
        close={vi.fn()}
        refresh={editRefresh}
        initialVendorId={9}
        initialAction="edit"
      />,
    );
    setInputValue(inputForLabel("本期准确总成本（元）"), "160.00");
    await render(
      <VendorManager
        key="concurrent-edit-settled"
        vendors={[settledEditVendor]}
        accounts={[]}
        catalog={catalog()}
        close={vi.fn()}
        refresh={editRefresh}
        initialVendorId={9}
        initialAction="edit"
      />,
    );
    await click(button("保存"));
    const editRefreshCallsBeforeReload = editRefresh.mock.calls.length;
    await click(button("加载最新配置"));
    expect(editRefresh.mock.calls.length).toBe(editRefreshCallsBeforeReload);
    expect(dom.host!.querySelector("form")).toBeNull();
    expect(dom.host!.textContent).toContain("当前没有开放账期，请使用整组续费入口");
  });
});
