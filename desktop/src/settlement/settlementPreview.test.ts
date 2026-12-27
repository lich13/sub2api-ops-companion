import { beforeEach, describe, expect, it } from "vitest";
import { resetSettlementPreview, settlementPreview } from "./settlementPreview";

beforeEach(resetSettlementPreview);

describe("settlement preview", () => {
  it("answers every GET the settlement page sends", () => {
    for (const path of [
      "/me",
      "/bootstrap",
      "/overview",
      "/catalog",
      "/history",
      "/audit",
      "/audit-export?action=settle",
      "/operations/status",
      "/accounts/state",
      "/account-deletions",
      "/vendors",
      "/vendors?view=summary",
      "/cycles/201",
      "/cycles/202/start-candidate?after=2026-12-01T00%3A00%3A00.000Z",
      "/expenses",
      "/expenses/501",
      "/netting/balances?scope=all",
      "/netting/balances/1/2",
      "/netting/payments?scope=all",
      "/netting/payments/701",
      "/orders?scope=all",
      "/orders/601",
      "/orders/605",
    ])
      expect(
        settlementPreview("GET", `/settlement${path}`, {}),
        path,
      ).toBeTruthy();
  });

  it("walks a bill through preview, export, confirmation and settlement", () => {
    const send = <T>(method: string, path: string, body = {}) =>
      settlementPreview(method, `/settlement${path}`, body) as T;
    const bill = send<{ id: string }>("POST", "/cycles/201/bill-previews", {
      version: 3,
      csv: "id\n1",
      file_name: "usage.csv",
    });
    expect(
      send<{ file_name: string; content: string }>(
        "GET",
        `/cycles/201/bill-previews/${bill.id}/unmatched-export`,
      ).content,
    ).toContain("本地无对应请求");
    const confirmed = send<{ version: number }>(
      "POST",
      "/cycles/201/bill-confirm",
      { version: 3, preview_id: bill.id },
    );
    expect(confirmed.version).toBe(4);
    const preview = send<{ id: string; cycles: unknown[] }>(
      "POST",
      "/previews",
      { ids: [201], expense_ids: [501] },
    );
    expect(preview.cycles).toHaveLength(1);
    send("POST", "/settlements", { preview_id: preview.id });
    expect(
      send<{ cycle: { status: string } }>("GET", "/cycles/201").cycle.status,
    ).toBe("settled");
    expect(() => send("PATCH", "/cycles/201", { version: 1 })).toThrow(
      expect.objectContaining({ status: 409 }),
    );
  });
});
