// @vitest-environment jsdom
import { act } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { api as request } from "../bridge";
import { deferred, renderRoot } from "./test-utils";
import type { AccountState } from "./types";
import { useAccountState } from "./useAccountState";

vi.mock("../bridge", () => ({ api: vi.fn(), preview: true }));

type HookValue = ReturnType<typeof useAccountState>;

const bridge = vi.mocked(request);
const dom = renderRoot();
let value: HookValue | undefined;

function Probe({ userId }: { userId?: number }) {
  value = useAccountState(userId);
  return null;
}

async function mount(userId?: number) {
  await dom.render(<Probe userId={userId} />);
}

function current() {
  if (!value) throw new Error("hook has not rendered");
  return value;
}

function snapshot(
  day: number,
  accounts: { id: number; name: string }[],
): AccountState {
  const at = `2026-10-0${day}T00:00:00.000Z`;
  return {
    revision: at,
    accounts,
    active_ids: accounts.map((a) => a.id),
    checked_at: at,
    error: null,
  };
}

beforeEach(() => {
  bridge.mockReset();
  Object.defineProperty(document, "hidden", {
    configurable: true,
    value: false,
  });
});

afterEach(() => {
  value = undefined;
  Reflect.deleteProperty(document, "hidden");
});

describe("useAccountState", () => {
  it("polls only while visible and keeps the last active IDs when a refresh fails", async () => {
    vi.useFakeTimers();
    bridge
      .mockResolvedValueOnce(snapshot(1, [{ id: 1, name: "Alpha" }]))
      .mockResolvedValueOnce(
        snapshot(2, [
          { id: 1, name: "Alpha renamed" },
          { id: 2, name: "Beta" },
        ]),
      )
      .mockRejectedValue(new Error("network unavailable"));

    await mount(9);
    await act(async () => {
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(bridge.mock.calls).toEqual([["GET", "/settlement/accounts/state"]]);
    expect(current().state).toMatchObject({
      revision: "2026-10-01T00:00:00.000Z",
      accounts: [{ id: 1, name: "Alpha" }],
      active_ids: [1],
    });

    await act(async () => {
      await vi.advanceTimersByTimeAsync(5_000);
    });
    expect(bridge).toHaveBeenCalledTimes(2);
    expect(current().state).toMatchObject({
      revision: "2026-10-02T00:00:00.000Z",
      accounts: [
        { id: 1, name: "Alpha renamed" },
        { id: 2, name: "Beta" },
      ],
      active_ids: [1, 2],
    });

    Object.defineProperty(document, "hidden", {
      configurable: true,
      value: true,
    });
    await act(async () => {
      await vi.advanceTimersByTimeAsync(5_000);
    });
    expect(bridge).toHaveBeenCalledTimes(2);

    Object.defineProperty(document, "hidden", {
      configurable: true,
      value: false,
    });
    await act(async () => {
      document.dispatchEvent(new Event("visibilitychange"));
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(bridge).toHaveBeenCalledTimes(3);
    expect(current().state).toMatchObject({
      revision: "2026-10-02T00:00:00.000Z",
      accounts: [
        { id: 1, name: "Alpha renamed" },
        { id: 2, name: "Beta" },
      ],
      active_ids: [1, 2],
      error: "账号状态核对失败，暂保留最近列表",
    });
  });

  it("does not let an older out-of-order revision replace the newest state", async () => {
    vi.useFakeTimers();
    const first = deferred<AccountState>();
    const second = deferred<AccountState>();
    bridge
      .mockReturnValueOnce(first.promise)
      .mockReturnValueOnce(second.promise);

    await mount(9);
    await act(async () => {
      await Promise.resolve();
    });
    expect(bridge).toHaveBeenCalledTimes(1);

    const refreshPromise = current().refresh();
    expect(bridge).toHaveBeenCalledTimes(2);

    await act(async () => {
      second.resolve(snapshot(2, [{ id: 2, name: "Newest" }]));
      await refreshPromise;
    });
    expect(current().state).toMatchObject({
      revision: "2026-10-02T00:00:00.000Z",
      accounts: [{ id: 2, name: "Newest" }],
      active_ids: [2],
    });

    await act(async () => {
      first.resolve(snapshot(1, [{ id: 1, name: "Older" }]));
      await Promise.resolve();
    });
    expect(current().state).toMatchObject({
      revision: "2026-10-02T00:00:00.000Z",
      accounts: [{ id: 2, name: "Newest" }],
      active_ids: [2],
    });
  });

  it("clears a transient poll error when the same revision recovers and preserves state reference on unchanged polls", async () => {
    vi.useFakeTimers();
    const same = () => snapshot(1, [{ id: 1, name: "Alpha" }]);
    bridge
      .mockResolvedValueOnce(same())
      .mockRejectedValueOnce(new Error("temporary upstream timeout"))
      .mockResolvedValueOnce(same())
      .mockResolvedValueOnce(same());

    await mount(9);
    await act(async () => {
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(current().state?.error).toBeNull();

    await act(async () => {
      await vi.advanceTimersByTimeAsync(5_000);
    });
    expect(current().state).toMatchObject({
      revision: "2026-10-01T00:00:00.000Z",
      error: "账号状态核对失败，暂保留最近列表",
    });

    await act(async () => {
      await vi.advanceTimersByTimeAsync(5_000);
    });
    const recovered = current().state;
    expect(recovered?.error).toBeNull();

    await act(async () => {
      await vi.advanceTimersByTimeAsync(5_000);
    });
    expect(bridge).toHaveBeenCalledTimes(4);
    expect(Object.is(current().state, recovered)).toBe(true);
  });

  it("surfaces initial fetch errors and updates state when active_ids change under the same revision", async () => {
    vi.useFakeTimers();
    bridge
      .mockRejectedValueOnce(new Error("initial network outage"))
      .mockResolvedValueOnce(snapshot(1, [{ id: 1, name: "Alpha" }]))
      .mockResolvedValueOnce({
        ...snapshot(1, [
          { id: 1, name: "Alpha" },
          { id: 2, name: "Promoted Paid" },
        ]),
        checked_at: "2026-10-01T00:00:05.000Z",
      });

    await mount(9);
    await act(async () => {
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(current().state?.error).toBe("账号状态核对失败，暂保留最近列表");

    await act(async () => {
      await vi.advanceTimersByTimeAsync(5_000);
    });
    expect(current().state?.active_ids).toEqual([1]);

    await act(async () => {
      await vi.advanceTimersByTimeAsync(5_000);
    });
    expect(current().state?.active_ids).toEqual([1, 2]);
    expect(current().state?.accounts?.map((a) => a.name)).toEqual([
      "Alpha",
      "Promoted Paid",
    ]);
  });
});
