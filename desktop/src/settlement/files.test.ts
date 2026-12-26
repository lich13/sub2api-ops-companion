import { expect, it, vi } from "vitest";
import { api as request } from "../bridge";
import { csvFileName, exportCsv } from "./files";

vi.mock("../bridge", () => ({ api: vi.fn(), preview: true }));

it("names an upload after the picked file, or generically when the picker returns an opaque URI", () => {
  expect(csvFileName("/storage/emulated/0/Download/bill-2026-09.csv")).toBe(
    "bill-2026-09.csv",
  );
  expect(csvFileName("C:\\exports\\%E8%B4%A6%E5%8D%95.CSV")).toBe("账单.CSV");
  expect(csvFileName("content://media/document/1042")).toBe("usage.csv");
  expect(csvFileName("content://media/document/100%.csv")).toBe("100%.csv");
});

it("does not save an export that is no longer wanted when it arrives", async () => {
  vi.mocked(request).mockResolvedValue({
    file_name: "settlement-audit.csv",
    content: "id\n1\n",
  });
  await expect(exportCsv("/audit-export", () => false)).resolves.toBe(false);
  expect(vi.mocked(request).mock.calls).toEqual([
    ["GET", "/settlement/audit-export"],
  ]);
});
