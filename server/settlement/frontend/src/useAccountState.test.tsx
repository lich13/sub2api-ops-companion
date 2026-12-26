// @vitest-environment jsdom

import { act } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { deferred, jsonResponse as response, renderWithDialog } from "./test-utils";
import { useAccountState } from "./useAccountState";

type HookValue = ReturnType<typeof useAccountState>;

const dom = renderWithDialog();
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

beforeEach(() => {
  Object.defineProperty(document, "hidden", { configurable: true, value: false });
});

afterEach(() => {
  value = undefined;
  Reflect.deleteProperty(document, "hidden");
});

describe("useAccountState", () => {
  it("polls only while visible and keeps the last active IDs when a refresh fails", async () => {
    vi.useFakeTimers();
    let calls = 0;
    const fetcher = vi.fn<typeof fetch>(async () => {
      calls += 1;
      if (calls === 1) {
        return response({ revision: "2026-10-01T00:00:00.000Z", accounts: [{ id: 1, name: "Alpha" }], active_ids: [1], checked_at: "2026-10-01T00:00:00.000Z", error: null });
      }
      if (calls === 2) {
        return response({ revision: "2026-10-02T00:00:00.000Z", accounts: [{ id: 1, name: "Alpha renamed" }, { id: 2, name: "Beta" }], active_ids: [1, 2], checked_at: "2026-10-02T00:00:00.000Z", error: null });
      }
      throw new Error("network unavailable");
    });
    vi.stubGlobal("fetch", fetcher);

    await mount(9);
    await act(async () => { await Promise.resolve(); await Promise.resolve(); });
    expect(fetcher).toHaveBeenCalledTimes(1);
    expect(current().state).toMatchObject({
      revision: "2026-10-01T00:00:00.000Z",
      accounts: [{ id: 1, name: "Alpha" }],
      active_ids: [1],
    });

    await act(async () => {
      await vi.advanceTimersByTimeAsync(5_000);
    });
    expect(fetcher).toHaveBeenCalledTimes(2);
    expect(current().state).toMatchObject({
      revision: "2026-10-02T00:00:00.000Z",
      accounts: [{ id: 1, name: "Alpha renamed" }, { id: 2, name: "Beta" }],
      active_ids: [1, 2],
    });

    Object.defineProperty(document, "hidden", { configurable: true, value: true });
    await act(async () => {
      await vi.advanceTimersByTimeAsync(5_000);
    });
    expect(fetcher).toHaveBeenCalledTimes(2);

    Object.defineProperty(document, "hidden", { configurable: true, value: false });
    await act(async () => {
      document.dispatchEvent(new Event("visibilitychange"));
      await Promise.resolve();
    });
    expect(fetcher).toHaveBeenCalledTimes(3);
    expect(current().state).toMatchObject({
      revision: "2026-10-02T00:00:00.000Z",
      accounts: [{ id: 1, name: "Alpha renamed" }, { id: 2, name: "Beta" }],
      active_ids: [1, 2],
      error: "账号状态核对失败，暂保留最近列表",
    });
  });

  it("does not let an older out-of-order revision replace the newest state", async () => {
    vi.useFakeTimers();
    const first = deferred<Response>();
    const second = deferred<Response>();
    const fetcher = vi.fn<typeof fetch>()
      .mockReturnValueOnce(first.promise)
      .mockReturnValueOnce(second.promise);
    vi.stubGlobal("fetch", fetcher);

    await mount(9);
    await act(async () => { await Promise.resolve(); });
    expect(fetcher).toHaveBeenCalledTimes(1);

    const refreshPromise = current().refresh();
    expect(fetcher).toHaveBeenCalledTimes(2);

    await act(async () => {
      second.resolve(response({ revision: "2026-10-02T00:00:00.000Z", accounts: [{ id: 2, name: "Newest" }], active_ids: [2], checked_at: "2026-10-02T00:00:00.000Z", error: null }));
      await refreshPromise;
    });
    expect(current().state).toMatchObject({ revision: "2026-10-02T00:00:00.000Z", accounts: [{ id: 2, name: "Newest" }], active_ids: [2] });

    await act(async () => {
      first.resolve(response({ revision: "2026-10-01T00:00:00.000Z", accounts: [{ id: 1, name: "Older" }], active_ids: [1], checked_at: "2026-10-01T00:00:00.000Z", error: null }));
      await Promise.resolve();
    });
    expect(current().state).toMatchObject({ revision: "2026-10-02T00:00:00.000Z", accounts: [{ id: 2, name: "Newest" }], active_ids: [2] });
  });

  it("clears a transient poll error when the same revision recovers and preserves state reference on unchanged polls", async () => {
    vi.useFakeTimers();
    const snapshot = () => ({
      revision: "2026-10-01T00:00:00.000Z",
      accounts: [{ id: 1, name: "Alpha" }],
      active_ids: [1],
      checked_at: "2026-10-01T00:00:00.000Z",
      error: null,
    });
    const fetcher = vi
      .fn<typeof fetch>()
      .mockResolvedValueOnce(response(snapshot()))
      .mockRejectedValueOnce(new Error("temporary upstream timeout"))
      .mockResolvedValueOnce(response(snapshot()))
      .mockResolvedValueOnce(response(snapshot()));
    vi.stubGlobal("fetch", fetcher);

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
    expect(fetcher).toHaveBeenCalledTimes(4);
    expect(Object.is(current().state, recovered)).toBe(true);
  });

  it("surfaces initial fetch errors and updates state when filtered active_ids change under the same revision", async () => {
    vi.useFakeTimers();
    const fetcher = vi
      .fn<typeof fetch>()
      .mockRejectedValueOnce(new Error("initial network outage"))
      .mockResolvedValueOnce(
        response({
          revision: "2026-10-01T00:00:00.000Z",
          accounts: [{ id: 1, name: "Alpha" }],
          active_ids: [1],
          checked_at: "2026-10-01T00:00:00.000Z",
          error: null,
        }),
      )
      .mockResolvedValueOnce(
        response({
          revision: "2026-10-01T00:00:00.000Z",
          accounts: [
            { id: 1, name: "Alpha" },
            { id: 2, name: "Promoted Paid" },
          ],
          active_ids: [1, 2],
          checked_at: "2026-10-01T00:00:05.000Z",
          error: null,
        }),
      );
    vi.stubGlobal("fetch", fetcher);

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

    // Same revision, different filtered active_ids (e.g., ordinary user gained visibility into a paid account).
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
