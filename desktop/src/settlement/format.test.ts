import { describe, expect, it } from "vitest";
import {
  amountPattern,
  billedMoney,
  consumption,
  date,
  fromInput,
  inputDate,
  money,
  ratePattern,
  ratio,
  shareMoney,
  sharePercent,
  usd,
} from "./format";

describe("amount presentation", () => {
  it("retains exact cents including zero and large amounts", () => {
    expect(money(0)).toBe("¥0.00");
    expect(money(12050)).toBe("¥120.50");
    expect(money(-5)).toBe("-¥0.05");
    expect(money(100000000001)).toBe("¥1,000,000,000.01");
    expect(consumption("0.0000000001")).toBe("$0.00");
    expect(consumption("2.675")).toBe("$2.68");
  });
  it("distinguishes a nonzero sub-cent bill difference from zero", () => {
    expect(billedMoney("0")).toBe("¥0.00");
    expect(billedMoney("0.00264773")).toBe("不足 ¥0.01");
    expect(billedMoney("1.58407997")).toBe("¥1.58");
  });
  it("keeps small upstream amounts and ratios readable", () => {
    expect(usd("0.00264773")).toBe("$0.0026");
    expect(usd("12")).toBe("$12.00");
    expect(ratio("1.250000")).toBe("1.25×");
    expect(ratio(12345.6)).toBe("12345.6×");
  });
  it("never shows an undecided share as a zero amount", () => {
    const pending = { amount_fen: null, share: null, pending: true };
    expect(shareMoney(pending)).toBe("待定");
    expect(sharePercent(pending)).toBe("待定");
    const decided = { amount_fen: 500, share: "0.125" };
    expect(shareMoney(decided)).toBe("¥5.00");
    expect(sharePercent(decided)).toBe("12.50%");
  });
  it("accepts at most two decimals without rounding input", () => {
    for (const s of ["0", "100", "120.50", "0.01"])
      expect(amountPattern.test(s)).toBe(true);
    for (const s of ["-1", "1.001", "NaN", "1e2", ""])
      expect(amountPattern.test(s)).toBe(false);
    for (const s of ["0", "1.5", "0.000001"])
      expect(ratePattern.test(s)).toBe(true);
    for (const s of ["01", "1.0000001", "-1", ""])
      expect(ratePattern.test(s)).toBe(false);
  });
});

describe("Beijing time", () => {
  it("interprets an entered date in Beijing regardless of local timezone", () => {
    expect(fromInput("2026-09-30T00:00:00")).toBe("2026-09-29T16:00:00.000Z");
  });
  it("rejects empty or malformed datetime input with a Chinese validation message", () => {
    for (const invalid of ["", "   ", "not-a-date", "2026-13-45T99:99"]) {
      expect(() => fromInput(invalid)).toThrow("请填写有效的时间");
    }
  });
  it("roundtrips a minute input across the Beijing day boundary without seconds", () => {
    const input = inputDate("2026-09-29T16:00:59.999Z").slice(0, 16);
    expect(input).toBe("2026-09-30T00:00");
    expect(fromInput(input)).toBe("2026-09-29T16:00:00.000Z");
    expect(date(fromInput(input), "minute")).toBe("2026-09-30 00:00");
  });
  it("shows the year and names an open end", () => {
    expect(date("2026-09-29T16:00:59Z")).toBe("2026-09-30 00:00:59");
    expect(date(null)).toBe("进行中");
  });
});
