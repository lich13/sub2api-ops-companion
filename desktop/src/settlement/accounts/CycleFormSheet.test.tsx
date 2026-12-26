// @vitest-environment jsdom
import { act } from "react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { api as request } from "../../bridge";
import { BridgeError } from "../../bridgeError";
import {
  click,
  deferred,
  flush,
  renderRoot,
  setInputValue,
  setSelectValue,
} from "../test-utils";
import type { Account, Catalog, Cycle } from "../types";
import { CycleFormSheet } from "./CycleFormSheet";
import {
  buttonIn,
  fieldIn,
  InSettlement,
  settlement,
  testAccount,
  testCatalog,
  testCycle,
} from "./testContext";

vi.mock("../../bridge", () => ({ api: vi.fn(), preview: true }));

const bridge = vi.mocked(request);
const dom = renderRoot();
const done = vi.fn();
const close = vi.fn();

async function show(props: {
  account?: Account;
  cycle?: Cycle;
  upgrade?: boolean;
  catalog?: Catalog;
  online?: boolean;
}) {
  const { online = true, catalog = testCatalog, ...rest } = props;
  await dom.render(
    <InSettlement value={settlement({ online })}>
      <CycleFormSheet {...rest} catalog={catalog} done={done} close={close} />
    </InSettlement>,
  );
}
const lastCall = () => bridge.mock.lastCall!.slice(0, 3);

beforeEach(() => {
  bridge.mockReset();
  bridge.mockResolvedValue({ id: 10 });
  done.mockClear();
  close.mockClear();
});

describe("cycle form", () => {
  it("keeps an untouched form clean across polling, keeps a former creditor and saves once", async () => {
    const cycle = testCycle({
      creditor_id: 99,
      creditor_name: "Legacy Creditor",
      start_mode: "date_estimate",
    });
    const account = testAccount({ kind: "paid", cycle });
    await show({ account, cycle });

    const creditor = fieldIn<HTMLSelectElement>(dom.host!, "垫付人");
    expect(creditor.value).toBe("99");
    expect(creditor.selectedOptions[0].textContent).toBe(
      "Legacy Creditor（历史用户）",
    );

    await show({
      account,
      cycle,
      catalog: { ...testCatalog, users: [{ id: 1, name: "Alice" }] },
    });
    await click(buttonIn(dom.host!, "关闭修改周期成本"));
    expect(close).toHaveBeenCalledTimes(1);

    const day = fieldIn(dom.host!, "周期日期");
    setInputValue(day, "");
    expect(day.value).toBe("");
    setInputValue(day, "2026-09-02");

    const reply = deferred<unknown>();
    bridge.mockReturnValue(reply.promise);
    await act(async () => {
      buttonIn(dom.host!, "保存").click();
      buttonIn(dom.host!, "保存").click();
      await Promise.resolve();
    });
    expect(bridge).toHaveBeenCalledTimes(1);
    expect(lastCall()).toEqual([
      "PATCH",
      "/settlement/cycles/10",
      {
        account_id: 1,
        name: "Shared Alpha",
        cost: "50.00",
        cost_kind: "exact",
        creditor_id: 99,
        start: "2026-09-01T16:00:00.000Z",
        start_mode: "date_estimate",
        version: 2,
      },
    ]);
    expect(buttonIn(dom.host!, "关闭修改周期成本").disabled).toBe(true);
    await act(async () => reply.resolve({ ok: true }));
    await flush();
    expect(done).toHaveBeenCalledTimes(1);
  });

  it("opens a cycle from where the last one ended", async () => {
    await show({
      account: testAccount({
        cycle: testCycle({ status: "settled", end: "2026-09-30T16:00:00Z" }),
      }),
    });
    expect(fieldIn(dom.host!, "周期开始").value).toContain("2026-10-01T00:00");
    setInputValue(fieldIn(dom.host!, "成本"), "12.5");
    setSelectValue(fieldIn(dom.host!, "垫付人"), "2");
    await click(buttonIn(dom.host!, "保存"));
    expect(lastCall()).toEqual([
      "POST",
      "/settlement/cycles",
      {
        account_id: 1,
        name: "Shared Alpha",
        cost: "12.5",
        cost_kind: "exact",
        creditor_id: 2,
        start: "2026-09-30T16:00:00.000Z",
        start_mode: "exact",
      },
    ]);
    expect(done).toHaveBeenCalledTimes(1);
  });

  it("returns the start of an edited cycle with its fractions of a second", async () => {
    const cycle = testCycle({
      start: "2026-09-01T00:00:00.123Z",
      start_locked: true,
    });
    await show({ account: testAccount({ kind: "paid", cycle }), cycle });
    // The start of an upgraded account can no longer change.
    expect(fieldIn(dom.host!, "起点方式").hasAttribute("disabled")).toBe(true);
    expect(fieldIn(dom.host!, "周期开始").disabled).toBe(true);
    setInputValue(fieldIn(dom.host!, "成本"), "60");
    await click(buttonIn(dom.host!, "保存"));
    expect(lastCall()[2]).toMatchObject({
      cost: "60",
      start: "2026-09-01T00:00:00.123Z",
    });
  });

  it("starts from the earliest usage or a whole minute", async () => {
    await show({ account: testAccount() });
    setInputValue(fieldIn(dom.host!, "成本"), "10");
    setSelectValue(fieldIn(dom.host!, "起点方式"), "minute_estimate");
    setInputValue(fieldIn(dom.host!, "周期开始"), "2026-09-03T10:20");
    await click(buttonIn(dom.host!, "保存"));
    expect(lastCall()[2]).toMatchObject({
      start: "2026-09-03T02:20:00.000Z",
      start_mode: "minute_estimate",
    });
    setSelectValue(fieldIn(dom.host!, "起点方式"), "earliest_usage");
    expect(dom.host!.textContent).toContain(
      "最早已采集使用：2026-09-02 08:00:00",
    );
    await click(buttonIn(dom.host!, "保存"));
    expect(lastCall()[2]).toMatchObject({
      start: null,
      start_mode: "earliest_usage",
    });
  });

  it("marks an account free", async () => {
    await show({ account: testAccount() });
    await click(fieldIn(dom.host!, "免费资源"));
    expect(dom.host!.textContent).not.toContain("成本（元）");
    await click(buttonIn(dom.host!, "保存"));
    expect(lastCall()).toEqual([
      "PUT",
      "/settlement/accounts/1/free",
      { name: "Shared Alpha", version: null },
    ]);
  });

  it("upgrades a free account with its cost and creditor only", async () => {
    const account = testAccount({ kind: "free", profile_version: 4 });
    await show({ account, upgrade: true });
    expect(dom.host!.textContent).not.toContain("免费资源");
    expect(dom.host!.textContent).not.toContain("起点方式");
    setInputValue(fieldIn(dom.host!, "成本"), "145");
    await click(buttonIn(dom.host!, "升级付费"));
    expect(lastCall()).toEqual([
      "POST",
      "/settlement/accounts/1/upgrade-paid",
      {
        name: "Shared Alpha",
        cost: "145",
        cost_kind: "exact",
        creditor_id: 1,
        version: 4,
      },
    ]);
    await show({
      account: { ...account, profile_version: null },
      upgrade: true,
    });
    expect(buttonIn(dom.host!, "升级付费").disabled).toBe(true);
  });

  it("refuses a bad amount, keeps the input after a failure and stops while offline", async () => {
    await show({ account: testAccount() });
    await click(buttonIn(dom.host!, "保存"));
    expect(dom.host!.querySelector('[role="alert"]')?.textContent).toBe(
      "请填写成本",
    );
    setInputValue(fieldIn(dom.host!, "成本"), "1.234");
    await click(buttonIn(dom.host!, "保存"));
    expect(dom.host!.textContent).toContain("金额最多保留两位小数");
    expect(bridge).not.toHaveBeenCalled();

    bridge.mockRejectedValueOnce(
      new BridgeError({
        code: "conflict",
        status: 409,
        message: "数据已变化，请刷新后重试",
      }),
    );
    setInputValue(fieldIn(dom.host!, "成本"), "1.2");
    await click(buttonIn(dom.host!, "保存"));
    expect(dom.host!.textContent).toContain("数据已变化，请刷新后重试");
    expect(fieldIn(dom.host!, "成本").value).toBe("1.2");
    expect(done).not.toHaveBeenCalled();

    await click(buttonIn(dom.host!, "关闭配置账号"));
    expect(dom.host!.textContent).toContain("放弃未保存的更改？");
    expect(close).not.toHaveBeenCalled();

    await show({ account: testAccount(), online: false });
    expect(buttonIn(dom.host!, "保存").disabled).toBe(true);
  });
});
