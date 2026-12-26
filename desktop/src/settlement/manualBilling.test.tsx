// @vitest-environment jsdom
import { act } from "react";
import { afterEach, describe, expect, it } from "vitest";
import {
  canonicalManualBasis,
  useManualBilling,
  type ManualBilling,
} from "./manualBilling";
import { renderRoot } from "./test-utils";
import type { ManualBasis } from "./types";

const dom = renderRoot();
let value: ManualBilling | undefined;

function Probe({ initial }: { initial?: ManualBasis }) {
  value = useManualBilling(initial);
  return null;
}

function current() {
  if (!value) throw new Error("hook has not rendered");
  return value;
}

afterEach(() => {
  value = undefined;
});

const confirmed: ManualBasis = {
  source: "upstream",
  rates: [
    { account_id: 2, rate: "1.5" },
    { account_id: 1, rate: "0.8" },
  ],
  ambiguous_usage_ids: [30, 10],
};

describe("canonicalManualBasis", () => {
  it("is empty without a basis and for an upstream basis without rates", () => {
    expect(canonicalManualBasis()).toBe("");
    expect(
      canonicalManualBasis({
        source: "upstream",
        rates: [],
        ambiguous_usage_ids: [1],
      }),
    ).toBe("");
    expect(
      canonicalManualBasis({
        source: "local_only",
        rates: [],
        ambiguous_usage_ids: [],
      }),
    ).not.toBe("");
  });

  it("ignores the order of rates and selections, blank rates and duplicates", () => {
    expect(
      canonicalManualBasis({
        source: "upstream",
        rates: [
          { account_id: 1, rate: " 0.8 " },
          { account_id: 3, rate: "  " },
          { account_id: 2, rate: "1.5" },
        ],
        ambiguous_usage_ids: [10, 30, 10],
      }),
    ).toBe(canonicalManualBasis(confirmed));
  });
});

describe("useManualBilling", () => {
  it("offers no basis until a rate is entered and validates the rate format", async () => {
    await dom.render(<Probe />);
    expect(current()).toMatchObject({ source: "upstream", valid: true });
    expect(current().basis).toBeUndefined();

    act(() => current().rateChange(7, " 1.25 "));
    expect(current().basis).toEqual({
      source: "upstream",
      rates: [{ account_id: 7, rate: "1.25" }],
      ambiguous_usage_ids: [],
    });
    expect(current().valid).toBe(true);

    act(() => current().rateChange(7, "1.2345678"));
    expect(current().valid).toBe(false);

    act(() => current().sourceChange("local_only"));
    act(() => current().rateChange(7, ""));
    expect(current().basis).toEqual({
      source: "local_only",
      rates: [],
      ambiguous_usage_ids: [],
    });
  });

  it("adopts a basis that arrives later, but not over the user's own edits", async () => {
    await dom.render(<Probe />);
    await dom.render(<Probe initial={confirmed} />);
    expect(current().rates).toEqual({ 1: "0.8", 2: "1.5" });
    expect(current().selected).toEqual([30, 10]);

    act(() => current().select(40, true));
    await dom.render(
      <Probe initial={{ ...confirmed, ambiguous_usage_ids: [] }} />,
    );
    expect(current().selected).toEqual([30, 10, 40]);

    act(() => current().reset());
    expect(current()).toMatchObject({
      source: "upstream",
      rates: {},
      selected: [],
    });
    expect(current().basis).toBeUndefined();
  });

  it("drops the ambiguous requests of an account whose rate is cleared", async () => {
    await dom.render(<Probe initial={confirmed} />);
    act(() => current().rateChange(1, "", [10]));
    expect(current().selected).toEqual([30]);

    // Without the affected requests, clearing a confirmed rate clears every selection.
    act(() => current().setSelectedIds([30, 50, 50]));
    expect(current().selected).toEqual([30, 50]);
    act(() => current().rateChange(2, ""));
    expect(current().selected).toEqual([]);
    expect(current().basis).toBeUndefined();
  });

  it("clears the selection when the source changes", async () => {
    await dom.render(<Probe initial={confirmed} />);
    act(() => current().select(10, false));
    expect(current().selected).toEqual([30]);
    act(() => current().sourceChange("local_only"));
    expect(current()).toMatchObject({ source: "local_only", selected: [] });
  });
});
