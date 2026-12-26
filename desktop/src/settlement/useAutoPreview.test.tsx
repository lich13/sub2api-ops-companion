// @vitest-environment jsdom
import { act } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { api as request } from "../bridge";
import { advance, deferred, renderRoot } from "./test-utils";
import type { Preview } from "./types";
import { useAutoPreview } from "./useAutoPreview";

vi.mock("../bridge", () => ({ api: vi.fn(), preview: true }));

type HookInput = Parameters<typeof useAutoPreview>[0];
type HookValue = ReturnType<typeof useAutoPreview>;

const bridge = vi.mocked(request);
const dom = renderRoot();
let value: HookValue | undefined;

function Probe(props: HookInput) {
  value = useAutoPreview(props);
  return null;
}

async function mount(input: HookInput) {
  await dom.render(<Probe {...input} />);
}

function current() {
  if (!value) throw new Error("hook has not rendered");
  return value;
}

function preview(id: string, lifetimeMs = 60_000): Preview {
  return {
    id,
    expires_at: new Date(Date.now() + lifetimeMs).toISOString(),
    cycles: [],
  };
}

beforeEach(() => {
  bridge.mockReset();
});

afterEach(() => {
  value = undefined;
});

describe("useAutoPreview", () => {
  it("previews on open with the Beijing cutoff and refresh() resolves with the fresh preview", async () => {
    vi.useFakeTimers();
    vi.setSystemTime(new Date("2026-09-30T00:00:00.000Z"));
    const firstResult = preview("preview-1");
    const refreshedDeferred = deferred<Preview>();
    const refreshedResult = preview("preview-2");
    bridge
      .mockResolvedValueOnce(firstResult)
      .mockReturnValueOnce(refreshedDeferred.promise);
    const input: HookInput = {
      ids: [4, 9],
      expenseIds: [12],
      end: "2026-10-01T00:30",
      revision: "r1",
    };

    await mount(input);
    expect(current().loading).toBe(true);
    await advance(0);

    expect(bridge).toHaveBeenCalledTimes(1);
    expect(bridge.mock.calls[0].slice(0, 3)).toEqual([
      "POST",
      "/settlement/previews",
      { ids: [4, 9], expense_ids: [12], end: "2026-09-30T16:30:00.000Z" },
    ]);
    expect(current()).toMatchObject({
      preview: firstResult,
      loading: false,
      error: "",
    });

    // refresh() returns a real promise that stays pending until the new preview resolves.
    let settled: Preview | null | undefined;
    let refreshPromise!: Promise<Preview | null>;
    await act(async () => {
      refreshPromise = current().refresh();
      void refreshPromise.then((res) => {
        settled = res;
      });
    });
    await advance(0);
    expect(bridge).toHaveBeenCalledTimes(2);
    expect(settled).toBeUndefined();

    await act(async () => {
      refreshedDeferred.resolve(refreshedResult);
      await Promise.resolve();
    });
    await expect(refreshPromise).resolves.toEqual(refreshedResult);
    expect(settled).toEqual(refreshedResult);
    expect(current()).toMatchObject({
      preview: refreshedResult,
      loading: false,
      error: "",
    });
  });

  it("debounces a changed end time and ignores a response for the previous inputs", async () => {
    vi.useFakeTimers();
    const oldResponse = deferred<Preview>();
    const newResponse = deferred<Preview>();
    bridge
      .mockReturnValueOnce(oldResponse.promise)
      .mockReturnValueOnce(newResponse.promise);
    const first: HookInput = {
      ids: [1],
      expenseIds: [],
      end: "2026-10-01T10:00",
      revision: "r1",
    };
    await mount(first);
    await advance(0);
    expect(bridge).toHaveBeenCalledTimes(1);

    await mount({ ...first, end: "2026-10-02T10:00" });
    expect(current()).toMatchObject({ preview: null, loading: true });
    await advance(299);
    expect(bridge).toHaveBeenCalledTimes(1);
    await advance(1);
    expect(bridge).toHaveBeenCalledTimes(2);

    await act(async () => {
      oldResponse.resolve(preview("stale"));
    });
    expect(current().preview).toBeNull();

    const fresh = preview("fresh");
    await act(async () => {
      newResponse.resolve(fresh);
    });
    expect(current()).toMatchObject({ preview: fresh, loading: false });
  });

  it("recomputes on revision changes and retries after a request error", async () => {
    vi.useFakeTimers();
    const success = preview("after-retry");
    bridge
      .mockRejectedValueOnce(new Error("temporary failure"))
      .mockResolvedValueOnce(success)
      .mockResolvedValueOnce(preview("new-revision"));
    const input: HookInput = {
      ids: [2],
      expenseIds: [3],
      end: "2026-10-01T12:00",
      revision: "r1",
    };

    await mount(input);
    await advance(0);
    expect(current()).toMatchObject({
      preview: null,
      loading: false,
      error: "temporary failure",
    });

    let retryPromise!: Promise<Preview | null>;
    await act(async () => {
      retryPromise = current().refresh();
    });
    await advance(0);
    await expect(retryPromise).resolves.toEqual(success);
    expect(current()).toMatchObject({
      preview: success,
      loading: false,
      error: "",
    });
    expect(bridge).toHaveBeenCalledTimes(2);
    // The failed attempt's outcome was unknown, so the retry repeats its key.
    expect(bridge.mock.calls[1][3]).toBe(bridge.mock.calls[0][3]);

    await mount({ ...input, revision: "r2" });
    await advance(0);
    expect(bridge).toHaveBeenCalledTimes(3);
    expect(bridge.mock.calls[2][2]).toEqual(bridge.mock.calls[1][2]);
    expect(current().preview?.id).toBe("new-revision");
  });

  it("refreshes when a preview expires using the same cutoff", async () => {
    vi.useFakeTimers();
    vi.setSystemTime(new Date("2026-10-01T00:00:00.000Z"));
    bridge
      .mockResolvedValueOnce(preview("short-lived", 1_000))
      .mockResolvedValueOnce(preview("renewed"));
    const input: HookInput = {
      ids: [5],
      expenseIds: [6],
      end: "2026-10-01T09:00",
      revision: "r1",
    };

    await mount(input);
    await advance(0);
    await advance(999);
    expect(bridge).toHaveBeenCalledTimes(1);
    await advance(1);
    await advance(0);

    expect(bridge).toHaveBeenCalledTimes(2);
    expect(bridge.mock.calls[0][2]).toEqual(bridge.mock.calls[1][2]);
    expect(current().preview?.id).toBe("renewed");
  });

  it("does not calculate while paused and uses the latest inputs after resuming", async () => {
    vi.useFakeTimers();
    bridge.mockResolvedValue(preview("resumed"));
    const input: HookInput = {
      ids: [1],
      expenseIds: [],
      end: "2026-10-01T10:00",
      revision: "r1",
      paused: true,
    };
    const changed = {
      ...input,
      ids: [8],
      end: "2026-10-02T10:00",
      revision: "r2",
    };

    await mount(input);
    await advance(1_000);
    await mount(changed);
    await advance(1_000);
    expect(bridge).not.toHaveBeenCalled();

    await mount({ ...changed, paused: false });
    await advance(0);
    expect(bridge).toHaveBeenCalledTimes(1);
    expect(bridge.mock.calls[0][2]).toEqual({
      ids: [8],
      expense_ids: [],
      end: "2026-10-02T02:00:00.000Z",
    });
  });

  it("retains lastPreview during reloads, preserves fresh preview across transient pause, and defers hidden-tab expiry until visible", async () => {
    vi.useFakeTimers();
    vi.setSystemTime(new Date("2026-10-01T00:00:00.000Z"));
    const first = preview("p1", 1_000);
    const second = preview("p2", 60_000);
    bridge.mockResolvedValueOnce(first).mockResolvedValueOnce(second);
    const input: HookInput = {
      ids: [1],
      expenseIds: [],
      end: "2026-10-01T10:00",
      revision: "r1",
    };

    await mount(input);
    await advance(0);
    expect(current()).toMatchObject({
      preview: first,
      lastPreview: first,
      stale: false,
    });

    // Transient pause/resume while unexpired does not refetch or clear preview.
    await mount({ ...input, paused: true });
    await advance(200);
    await mount({ ...input, paused: false });
    await advance(0);
    expect(bridge).toHaveBeenCalledTimes(1);
    expect(current().preview).toEqual(first);

    // Expiry while document.hidden defers refresh until visibilitychange.
    Object.defineProperty(document, "hidden", {
      configurable: true,
      value: true,
    });
    try {
      await advance(900);
      expect(bridge).toHaveBeenCalledTimes(1);
      Object.defineProperty(document, "hidden", {
        configurable: true,
        value: false,
      });
      await act(async () => {
        document.dispatchEvent(new Event("visibilitychange"));
      });
      expect(current().lastPreview).toEqual(first);
      expect(current().stale).toBe(true);
      await advance(0);
      expect(bridge).toHaveBeenCalledTimes(2);
      expect(current()).toMatchObject({
        preview: second,
        lastPreview: second,
        stale: false,
      });
    } finally {
      Reflect.deleteProperty(document, "hidden");
    }
  });
});
