// @vitest-environment jsdom

import { act } from "react";
import { afterEach, describe, expect, it, vi } from "vitest";
import {
  advance,
  deferred,
  jsonResponse as response,
  renderWithDialog,
} from "./test-utils";
import { useAutoPreview } from "./useAutoPreview";
import type { Preview } from "./types";

type HookInput = Parameters<typeof useAutoPreview>[0];
type HookValue = ReturnType<typeof useAutoPreview>;

const dom = renderWithDialog();
let value: HookValue | undefined;

function Probe(props: HookInput) {
  value = useAutoPreview(props);
  return null;
}

async function mount(input: HookInput) {
  await dom.render(<Probe {...input} />);
}

async function rerender(input: HookInput) {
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

afterEach(() => {
  value = undefined;
});

describe("useAutoPreview", () => {
  it("previews on open with the Beijing cutoff and refresh() resolves with the fresh preview", async () => {
    vi.useFakeTimers();
    vi.setSystemTime(new Date("2026-09-30T00:00:00.000Z"));
    const firstResult = preview("preview-1");
    const refreshedDeferred = deferred<Response>();
    const refreshedResult = preview("preview-2");
    const fetcher = vi.fn()
      .mockResolvedValueOnce(response(firstResult))
      .mockReturnValueOnce(refreshedDeferred.promise);
    vi.stubGlobal("fetch", fetcher);
    const input: HookInput = {
      ids: [4, 9],
      expenseIds: [12],
      end: "2026-10-01T00:30",
      revision: "r1",
    };

    await mount(input);
    expect(current().loading).toBe(true);
    await advance(0);

    expect(fetcher).toHaveBeenCalledTimes(1);
    expect(fetcher.mock.calls[0][0]).toBe("/settlement/api/v1/previews");
    expect(fetcher.mock.calls[0][1]?.method).toBe("POST");
    expect(JSON.parse(String(fetcher.mock.calls[0][1]?.body))).toEqual({
      ids: [4, 9],
      expense_ids: [12],
      end: "2026-09-30T16:30:00.000Z",
    });
    expect(current()).toMatchObject({ preview: firstResult, loading: false, error: "" });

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
    expect(fetcher).toHaveBeenCalledTimes(2);
    expect(settled).toBeUndefined();

    await act(async () => {
      refreshedDeferred.resolve(response(refreshedResult));
      await Promise.resolve();
    });
    await expect(refreshPromise).resolves.toEqual(refreshedResult);
    expect(settled).toEqual(refreshedResult);
    expect(current()).toMatchObject({ preview: refreshedResult, loading: false, error: "" });
  });

  it("debounces a changed end time and ignores a response for the previous inputs", async () => {
    vi.useFakeTimers();
    const oldResponse = deferred<Response>();
    const newResponse = deferred<Response>();
    const fetcher = vi.fn()
      .mockReturnValueOnce(oldResponse.promise)
      .mockReturnValueOnce(newResponse.promise);
    vi.stubGlobal("fetch", fetcher);
    const first: HookInput = {
      ids: [1], expenseIds: [], end: "2026-10-01T10:00", revision: "r1",
    };
    await mount(first);
    await advance(0);
    expect(fetcher).toHaveBeenCalledTimes(1);

    const changed = { ...first, end: "2026-10-02T10:00" };
    await rerender(changed);
    expect(current()).toMatchObject({ preview: null, loading: true });
    await advance(299);
    expect(fetcher).toHaveBeenCalledTimes(1);
    await advance(1);
    expect(fetcher).toHaveBeenCalledTimes(2);

    await act(async () => {
      oldResponse.resolve(response(preview("stale")));
    });
    expect(current().preview).toBeNull();

    const fresh = preview("fresh");
    await act(async () => {
      newResponse.resolve(response(fresh));
    });
    expect(current()).toMatchObject({ preview: fresh, loading: false });
  });

  it("recomputes on revision changes and retries after a request error", async () => {
    vi.useFakeTimers();
    const success = preview("after-retry");
    const fetcher = vi.fn()
      .mockRejectedValueOnce(new Error("temporary failure"))
      .mockResolvedValueOnce(response(success))
      .mockResolvedValueOnce(response(preview("new-revision")));
    vi.stubGlobal("fetch", fetcher);
    const input: HookInput = {
      ids: [2], expenseIds: [3], end: "2026-10-01T12:00", revision: "r1",
    };

    await mount(input);
    await advance(0);
    expect(current()).toMatchObject({ preview: null, loading: false, error: "temporary failure" });

    let retryPromise!: Promise<Preview | null>;
    await act(async () => {
      retryPromise = current().refresh();
    });
    await advance(0);
    await expect(retryPromise).resolves.toEqual(success);
    expect(current()).toMatchObject({ preview: success, loading: false, error: "" });
    expect(fetcher).toHaveBeenCalledTimes(2);

    await rerender({ ...input, revision: "r2" });
    await advance(0);
    expect(fetcher).toHaveBeenCalledTimes(3);
    expect(JSON.parse(String(fetcher.mock.calls[2][1]?.body))).toEqual(
      JSON.parse(String(fetcher.mock.calls[1][1]?.body)),
    );
    expect(current().preview?.id).toBe("new-revision");
  });

  it("refreshes when a preview expires using the same cutoff", async () => {
    vi.useFakeTimers();
    vi.setSystemTime(new Date("2026-10-01T00:00:00.000Z"));
    const fetcher = vi.fn()
      .mockResolvedValueOnce(response(preview("short-lived", 1_000)))
      .mockResolvedValueOnce(response(preview("renewed")));
    vi.stubGlobal("fetch", fetcher);
    const input: HookInput = {
      ids: [5], expenseIds: [6], end: "2026-10-01T09:00", revision: "r1",
    };

    await mount(input);
    await advance(0);
    await advance(999);
    expect(fetcher).toHaveBeenCalledTimes(1);
    await advance(1);
    await advance(0);

    expect(fetcher).toHaveBeenCalledTimes(2);
    expect(JSON.parse(String(fetcher.mock.calls[0][1]?.body))).toEqual(
      JSON.parse(String(fetcher.mock.calls[1][1]?.body)),
    );
    expect(current().preview?.id).toBe("renewed");
  });

  it("does not calculate while paused and uses the latest inputs after resuming", async () => {
    vi.useFakeTimers();
    const result = preview("resumed");
    const fetcher = vi.fn().mockResolvedValue(response(result));
    vi.stubGlobal("fetch", fetcher);
    const input: HookInput = {
      ids: [1], expenseIds: [], end: "2026-10-01T10:00", revision: "r1", paused: true,
    };

    await mount(input);
    await advance(1_000);
    await rerender({ ...input, ids: [8], end: "2026-10-02T10:00", revision: "r2" });
    await advance(1_000);
    expect(fetcher).not.toHaveBeenCalled();

    await rerender({ ...input, ids: [8], end: "2026-10-02T10:00", revision: "r2", paused: false });
    await advance(0);
    expect(fetcher).toHaveBeenCalledTimes(1);
    expect(JSON.parse(String(fetcher.mock.calls[0][1]?.body))).toEqual({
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
    const fetcher = vi.fn()
      .mockResolvedValueOnce(response(first))
      .mockResolvedValueOnce(response(second));
    vi.stubGlobal("fetch", fetcher);
    const input: HookInput = {
      ids: [1], expenseIds: [], end: "2026-10-01T10:00", revision: "r1",
    };

    await mount(input);
    await advance(0);
    expect(current()).toMatchObject({ preview: first, lastPreview: first, stale: false });

    // Transient pause/resume while unexpired does not refetch or clear preview.
    await rerender({ ...input, paused: true });
    await advance(200);
    await rerender({ ...input, paused: false });
    await advance(0);
    expect(fetcher).toHaveBeenCalledTimes(1);
    expect(current().preview).toEqual(first);

    // Expiry while document.hidden defers refresh until visibilitychange.
    Object.defineProperty(document, "hidden", { configurable: true, value: true });
    try {
      await advance(900);
      expect(fetcher).toHaveBeenCalledTimes(1);
      Object.defineProperty(document, "hidden", { configurable: true, value: false });
      await act(async () => {
        document.dispatchEvent(new Event("visibilitychange"));
      });
      expect(current().lastPreview).toEqual(first);
      expect(current().stale).toBe(true);
      await advance(0);
      expect(fetcher).toHaveBeenCalledTimes(2);
      expect(current()).toMatchObject({ preview: second, lastPreview: second, stale: false });
    } finally {
      Object.defineProperty(document, "hidden", { configurable: true, value: false });
    }
  });
});
