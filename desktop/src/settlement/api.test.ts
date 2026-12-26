import { beforeEach, describe, expect, it, vi } from "vitest";
import { api as request } from "../bridge";
import { BridgeError } from "../bridgeError";
import {
  api,
  apiFile,
  auditExportPath,
  failureStatus,
  setCycleCostSource,
  unmatchedExportPath,
  withQuery,
} from "./api";
import type { Cycle } from "./types";

vi.mock("../bridge", () => ({ api: vi.fn(), preview: true }));

const bridge = vi.mocked(request);
const failure = (code: string, status?: number) =>
  new BridgeError({ code, status, message: `${code} fixture` });
const keys = () => bridge.mock.calls.map((call) => call[3]);

beforeEach(() => {
  bridge.mockReset();
});

describe("settlement requests", () => {
  it("reads under the settlement prefix with the query passed through and no idempotency key", async () => {
    bridge.mockResolvedValue({ orders: [] });
    await expect(api("/orders?scope=all")).resolves.toEqual({ orders: [] });
    expect(bridge.mock.calls).toEqual([
      ["GET", "/settlement/orders?scope=all"],
    ]);
  });

  it("reuses the key of a write after a lost response and starts a new key after success", async () => {
    bridge
      .mockRejectedValueOnce(failure("network_unavailable"))
      .mockResolvedValue({ ok: true });
    const write = () => api("/cycles/42", "PATCH", { cost: "120.50" });
    await expect(write()).rejects.toThrow("network_unavailable fixture");
    await write();
    await write();
    expect(bridge.mock.calls[0].slice(0, 3)).toEqual([
      "PATCH",
      "/settlement/cycles/42",
      { cost: "120.50" },
    ]);
    const [first, second, third] = keys();
    expect(first).toMatch(/^[0-9a-f-]{36}$/);
    expect(second).toBe(first);
    expect(third).not.toBe(first);
  });

  it("keeps the key while the outcome is unknown and drops it once the server answered", async () => {
    const write = () => api("/cycles/9", "PATCH", { cost: "88.00" });
    bridge
      .mockRejectedValueOnce(failure("http_error", 502))
      .mockRejectedValueOnce(failure("body_interrupted", 200))
      .mockRejectedValueOnce(failure("http_error", 429))
      .mockRejectedValueOnce(new Error("bridge unavailable"))
      .mockRejectedValueOnce(failure("conflict", 409))
      .mockResolvedValue({ ok: true });
    for (let attempt = 0; attempt < 5; attempt++)
      await expect(write()).rejects.toThrow();
    await write();
    const [gateway, interrupted, limited, unknown, conflict, afterConflict] =
      keys();
    expect(interrupted).toBe(gateway);
    expect(limited).toBe(gateway);
    expect(unknown).toBe(gateway);
    expect(conflict).toBe(gateway);
    expect(afterConflict).not.toBe(gateway);
  });

  it("keys each distinct write separately and sends an empty object for a bodiless write", async () => {
    bridge.mockRejectedValue(failure("network_timeout"));
    await expect(api("/settlements/5/void", "POST")).rejects.toThrow();
    await expect(api("/settlements/5/void", "POST", {})).rejects.toThrow();
    await expect(api("/settlements/6/void", "POST")).rejects.toThrow();
    await expect(
      api("/expenses/3", "PATCH", { cost: "1.00", version: 1 }),
    ).rejects.toThrow();
    await expect(
      api("/expenses/3", "PATCH", { cost: "1.00", version: 2 }),
    ).rejects.toThrow();
    expect(bridge.mock.calls[0][2]).toEqual({});
    const [bare, empty, otherPath, version1, version2] = keys();
    expect(empty).toBe(bare);
    expect(new Set([bare, otherPath, version1, version2]).size).toBe(4);
  });

  it("exposes the HTTP status of a failure", () => {
    expect(failureStatus(failure("conflict", 409))).toBe(409);
    expect(failureStatus(failure("network_unavailable"))).toBeUndefined();
    expect(failureStatus(new Error("plain"))).toBeUndefined();
  });
});

describe("settlement paths", () => {
  it("builds a query from the non-empty parameters only", () => {
    expect(withQuery("/audit", {})).toBe("/audit");
    expect(
      withQuery("/audit", {
        action: "settle",
        from: "2026-09-29T16:00:00.000Z",
        to: "",
        before: 40,
        skipped: null,
      }),
    ).toBe("/audit?action=settle&from=2026-09-29T16%3A00%3A00.000Z&before=40");
  });

  it("uses the dot-free aliases for the three CSV exports", async () => {
    expect(auditExportPath({ action: "void", from: undefined })).toBe(
      "/audit-export?action=void",
    );
    expect(unmatchedExportPath("cycle", 7, "preview-1")).toBe(
      "/cycles/7/bill-previews/preview-1/unmatched-export",
    );
    expect(unmatchedExportPath("vendor-period", 3, "preview-2")).toBe(
      "/vendor-periods/3/bill-previews/preview-2/unmatched-export",
    );
    const file = { file_name: "settlement-audit.csv", content: "id\n1\n" };
    bridge.mockResolvedValue(file);
    await expect(apiFile(auditExportPath({}))).resolves.toEqual(file);
    expect(bridge.mock.calls).toEqual([["GET", "/settlement/audit-export"]]);
  });

  it("switches the cost source of a cycle without touching its other fields", async () => {
    bridge.mockResolvedValue({ id: 11, version: 4 });
    const cycle: Cycle = {
      id: 11,
      account_id: 101,
      name: "Fixture cycle",
      cost_fen: 12_050,
      creditor_id: 7,
      start: "2026-09-01T00:00:00Z",
      end: null,
      status: "open",
      version: 3,
      settlement_id: null,
    };
    await setCycleCostSource(cycle, "manual");
    expect(bridge.mock.calls[0].slice(0, 3)).toEqual([
      "PATCH",
      "/settlement/cycles/11",
      {
        account_id: 101,
        version: 3,
        name: "Fixture cycle",
        cost: "120.50",
        creditor_id: 7,
        start: "2026-09-01T00:00:00Z",
        start_mode: "exact",
        cost_kind: "exact",
        cost_source: "manual",
      },
    ]);
  });
});
