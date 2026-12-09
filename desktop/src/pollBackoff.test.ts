import { expect, it } from "vitest";
import { nextAdaptiveDelay } from "./pollBackoff";

it("clamps a negative or saturated step to the first and last interval", () => {
  expect(nextAdaptiveDelay(-3)).toBe(nextAdaptiveDelay(0));
  expect(nextAdaptiveDelay(99)).toBe(nextAdaptiveDelay(4));
  expect(nextAdaptiveDelay(0)).toBeGreaterThan(0);
});
