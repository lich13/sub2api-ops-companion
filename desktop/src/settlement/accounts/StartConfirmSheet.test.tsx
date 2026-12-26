// @vitest-environment jsdom
import { act } from "react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { api as request } from "../../bridge";
import { BridgeError } from "../../bridgeError";
import type { Settlement } from "../context";
import {
  advance,
  click,
  deferred,
  flush,
  renderRoot,
  setInputValue,
  setSelectValue,
} from "../test-utils";
import type { StartCandidate } from "../types";
import { StartConfirmSheet } from "./StartConfirmSheet";
import {
  buttonIn,
  fieldIn,
  InSettlement,
  settlement,
  testCycle,
} from "./testContext";

vi.mock("../../bridge", () => ({ api: vi.fn(), preview: true }));

const bridge = vi.mocked(request);
const dom = renderRoot();
const close = vi.fn();
const confirmed = vi.fn(async () => {});
const cycle = testCycle({
  start_mode: "date_estimate",
  start_lower: "2026-09-01T00:00:00Z",
  start_confirmed: false,
});

async function show(overrides: Partial<Settlement> = {}) {
  await dom.render(
    <InSettlement value={settlement(overrides)}>
      <StartConfirmSheet cycle={cycle} close={close} confirmed={confirmed} />
    </InSettlement>,
  );
}
const candidate = (second: string, usage = true): StartCandidate => ({
  version: 7,
  anchor: `2026-09-01T00:00:${second}Z`,
  usage: usage ? { id: 73, created_at: `2026-09-01T00:01:${second}Z` } : null,
});

beforeEach(() => {
  vi.useFakeTimers();
  bridge.mockReset();
  bridge.mockResolvedValue({});
  close.mockClear();
  confirmed.mockClear();
});

describe("start confirmation", () => {
  it("confirms a typed start against the newest known version", async () => {
    await show({ cycles: new Map([[10, { ...cycle, version: 5 }]]) });
    expect(dom.host!.textContent).toContain("当前估算：2026/09/01 08:00:00");
    setInputValue(fieldIn(dom.host!, "精确起点"), "2026-09-01T09:30:05");

    const reply = deferred<unknown>();
    bridge.mockReturnValue(reply.promise);
    await act(async () => {
      buttonIn(dom.host!, "确认起点").click();
      buttonIn(dom.host!, "确认起点").click();
    });
    expect(bridge.mock.calls.map((call) => call.slice(0, 3))).toEqual([
      [
        "POST",
        "/settlement/cycles/10/start-confirm",
        {
          version: 5,
          start: "2026-09-01T01:30:05.000Z",
          method: "provided_time",
        },
      ],
    ]);
    // Nothing closes the sheet while the start is being written.
    expect(buttonIn(dom.host!, "关闭确认起点").disabled).toBe(true);
    await act(async () => reply.resolve({}));
    await flush();
    expect(confirmed).toHaveBeenCalledTimes(1);
  });

  it("looks up the first request after a top-up and ignores an outdated answer", async () => {
    await show();
    const first = deferred<StartCandidate>();
    bridge.mockReturnValueOnce(first.promise);
    setSelectValue(fieldIn(dom.host!, "确认方式"), "first_usage_after");
    // The start is not confirmed before the request it is taken from is on screen.
    expect(buttonIn(dom.host!, "确认起点").disabled).toBe(true);
    await advance(250);
    expect(bridge.mock.lastCall!.slice(0, 2)).toEqual([
      "GET",
      "/settlement/cycles/10/start-candidate?after=2026-09-01T00%3A00%3A00.000Z",
    ]);

    bridge.mockResolvedValueOnce(candidate("30"));
    setInputValue(fieldIn(dom.host!, "充值时间"), "2026-09-01T08:00:30");
    await advance(250);
    await act(async () => first.resolve(candidate("00")));
    expect(dom.host!.textContent).toContain("首请求：2026/09/01 08:01:30");

    await click(buttonIn(dom.host!, "确认起点"));
    expect(bridge.mock.lastCall!.slice(1, 3)).toEqual([
      "/settlement/cycles/10/start-confirm",
      {
        version: 7,
        start: "2026-09-01T00:00:30Z",
        method: "first_usage_after",
        source_usage_id: 73,
      },
    ]);
  });

  it("blocks a time without requests, retries a failed lookup and one cut off by the background", async () => {
    await show();
    bridge.mockResolvedValueOnce(candidate("00", false));
    setSelectValue(fieldIn(dom.host!, "确认方式"), "first_usage_after");
    await advance(250);
    expect(dom.host!.textContent).toContain("充值时间后没有已采集请求");
    expect(buttonIn(dom.host!, "确认起点").disabled).toBe(true);

    bridge.mockRejectedValueOnce(
      new BridgeError({ code: "timeout", message: "读取超时" }),
    );
    await click(buttonIn(dom.host!, "查询首请求"));
    await advance(250);
    expect(dom.host!.querySelector('[role="alert"]')?.textContent).toBe(
      "读取超时",
    );

    bridge.mockRejectedValueOnce(
      new BridgeError({ code: "background", message: "应用已进入后台" }),
    );
    await click(buttonIn(dom.host!, "查询首请求"));
    await advance(250);
    expect(dom.host!.querySelector('[role="alert"]')).toBeNull();
    bridge.mockResolvedValueOnce(candidate("10"));
    await show({ enabled: false });
    await show();
    await advance(250);
    expect(dom.host!.textContent).toContain("首请求：2026/09/01 08:01:10");
  });

  it("keeps the input when the server refuses, and asks before discarding it", async () => {
    await show();
    bridge.mockRejectedValueOnce(
      new BridgeError({
        code: "http_error",
        status: 400,
        message: "起点不能晚于首个请求",
      }),
    );
    setInputValue(fieldIn(dom.host!, "精确起点"), "2026-09-01T09:30:05");
    await click(buttonIn(dom.host!, "确认起点"));
    expect(dom.host!.textContent).toContain("起点不能晚于首个请求");
    expect(fieldIn(dom.host!, "精确起点").value).toContain(
      "2026-09-01T09:30:05",
    );
    expect(confirmed).not.toHaveBeenCalled();
    await click(buttonIn(dom.host!, "关闭确认起点"));
    expect(dom.host!.textContent).toContain("放弃未保存的更改？");

    await show({ online: false });
    expect(buttonIn(dom.host!, "确认起点").disabled).toBe(true);
  });
});
