import { useEffect, useRef, useState } from "react";
import { ratePattern } from "./format";
import type { ManualBasis } from "./types";

/** Order-independent form of a manual basis, to tell a confirmed basis from an edited one. */
export function canonicalManualBasis(basis?: ManualBasis) {
  if (!basis || (basis.source !== "local_only" && !basis.rates.length))
    return "";
  return JSON.stringify({
    source: basis.source,
    rates: [...basis.rates]
      .filter((r) => r.rate.trim() !== "")
      .map((r) => ({ account_id: r.account_id, rate: r.rate.trim() }))
      .sort((a, b) => a.account_id - b.account_id),
    ambiguous_usage_ids: [...new Set(basis.ambiguous_usage_ids)].sort(
      (a, b) => a - b,
    ),
  });
}

/** Draft of the manual supplement: per-account rates and the ambiguous requests to include. */
export function useManualBilling(initial?: ManualBasis) {
  const [source, setSource] = useState<ManualBasis["source"]>(
    initial?.source || "upstream",
  );
  const [rates, setRates] = useState<Record<number, string>>(() =>
    Object.fromEntries(initial?.rates.map((r) => [r.account_id, r.rate]) || []),
  );
  const [selected, setSelected] = useState<number[]>(
    initial?.ambiguous_usage_ids || [],
  );
  const touched = useRef(false);
  useEffect(() => {
    if (initial && !touched.current) {
      setSource(initial.source);
      setRates(
        Object.fromEntries(initial.rates.map((r) => [r.account_id, r.rate])),
      );
      setSelected(initial.ambiguous_usage_ids);
    }
  }, [initial]);
  const activeRates = Object.entries(rates)
    .filter(([, rate]) => rate.trim() !== "")
    .map(([account_id, rate]) => ({
      account_id: Number(account_id),
      rate: rate.trim(),
    }));
  const basis: ManualBasis | undefined =
    source === "local_only" || activeRates.length > 0
      ? {
          source,
          rates: activeRates,
          ambiguous_usage_ids: selected,
        }
      : undefined;
  const valid = activeRates.every((r) => ratePattern.test(r.rate));
  return {
    source,
    rates,
    selected,
    basis,
    valid,
    touched,
    reset() {
      touched.current = false;
      setSource("upstream");
      setRates({});
      setSelected([]);
    },
    sourceChange(next: ManualBasis["source"]) {
      touched.current = true;
      setSource(next);
      setSelected([]);
    },
    rateChange(id: number, rate: string, dropUsageIds?: number[]) {
      touched.current = true;
      setRates((prev) => ({ ...prev, [id]: rate }));
      if (!rate.trim()) {
        if (dropUsageIds && dropUsageIds.length > 0) {
          const drop = new Set(dropUsageIds);
          setSelected((prev) =>
            prev.some((x) => drop.has(x))
              ? prev.filter((x) => !drop.has(x))
              : prev,
          );
        } else if (
          !dropUsageIds &&
          initial?.rates.some(
            (r) => r.account_id === id && r.rate.trim() !== "",
          )
        ) {
          setSelected([]);
        }
      }
    },
    select(id: number, checked: boolean) {
      touched.current = true;
      setSelected((prev) =>
        checked ? [...new Set([...prev, id])] : prev.filter((x) => x !== id),
      );
    },
    setSelectedIds(ids: number[]) {
      touched.current = true;
      setSelected([...new Set(ids)]);
    },
    resetSelection() {
      setSelected([]);
    },
  };
}

export type ManualBilling = ReturnType<typeof useManualBilling>;
