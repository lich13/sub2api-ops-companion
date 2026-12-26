import { useEffect, useRef, useState } from "react";
import { api, errorMessage, isAbortError } from "./api";
import { date, fromInput, inputDate } from "./format";
import { Select } from "./Modal";
import { FormError } from "./ui";
import type { Calculation } from "./types";

export function StartConfirmation({
  calculation,
  onConfirmed,
  onStateChange,
}: {
  calculation: Calculation;
  onConfirmed: () => Promise<void>;
  onStateChange?: (state: { busy: boolean; dirty: boolean }) => void;
}) {
  const [initialValue] = useState(() =>
    inputDate(calculation.start_lower || calculation.cycle.start),
  );
  const [value, setValue] = useState(initialValue);
  const [candidate, setCandidate] = useState<{
    version: number;
    anchor: string;
    usage: { id: number; created_at: string } | null;
  } | null>(null);
  const [method, setMethod] = useState<"provided_time" | "first_usage_after">(
    "provided_time",
  );
  const [busy, setBusy] = useState(false);
  const [confirming, setConfirming] = useState(false);
  const confirmingRef = useRef(false);
  const [error, setError] = useState("");
  const dirty =
    value !== initialValue || method !== "provided_time" || candidate !== null;
  const stateCallback = useRef(onStateChange);
  stateCallback.current = onStateChange;
  const requestSeq = useRef(0);
  const mounted = useRef(true);

  useEffect(() => {
    stateCallback.current?.({ busy, dirty });
  }, [busy, dirty]);

  useEffect(() => {
    mounted.current = true;
    return () => {
      mounted.current = false;
      ++requestSeq.current;
      stateCallback.current?.({ busy: false, dirty: false });
    };
  }, []);

  async function findCandidate(targetValue = value, signal?: AbortSignal) {
    if (confirmingRef.current) return;
    let afterIso: string;
    try {
      afterIso = fromInput(targetValue);
    } catch (e) {
      setError(errorMessage(e));
      return;
    }
    const token = ++requestSeq.current;
    setBusy(true);
    setError("");
    setCandidate(null);
    try {
      const result = await api<{
        version: number;
        anchor: string;
        usage: { id: number; created_at: string } | null;
      }>(
        `/cycles/${calculation.cycle.id}/start-candidate?after=${encodeURIComponent(afterIso)}`,
        "GET",
        undefined,
        signal,
      );
      if (token === requestSeq.current) setCandidate(result);
    } catch (e) {
      if (isAbortError(e)) return;
      if (token === requestSeq.current) setError(errorMessage(e));
    } finally {
      if (token === requestSeq.current) setBusy(false);
    }
  }

  useEffect(() => {
    if (method !== "first_usage_after" || !value || confirmingRef.current)
      return;
    const controller = new AbortController();
    const timer = setTimeout(() => {
      void findCandidate(value, controller.signal);
    }, 250);
    return () => {
      clearTimeout(timer);
      controller.abort();
    };
  }, [method, value]);

  async function confirm() {
    if (confirmingRef.current) return;
    let startIso: string;
    try {
      startIso =
        method === "first_usage_after" && candidate
          ? candidate.anchor
          : fromInput(value);
    } catch (e) {
      setError(errorMessage(e));
      return;
    }
    ++requestSeq.current;
    confirmingRef.current = true;
    setConfirming(true);
    setBusy(true);
    setError("");
    try {
      await api(`/cycles/${calculation.cycle.id}/start-confirm`, "POST", {
        version:
          method === "first_usage_after" && candidate
            ? candidate.version
            : calculation.cycle.version,
        start: startIso,
        method,
        ...(method === "first_usage_after" && candidate?.usage
          ? { source_usage_id: candidate.usage.id }
          : {}),
      });
      if (mounted.current) await onConfirmed();
    } catch (e) {
      if (mounted.current) setError(errorMessage(e));
    } finally {
      confirmingRef.current = false;
      if (mounted.current) {
        setConfirming(false);
        setBusy(false);
      }
    }
  }

  return (
    <div className="start-confirm">
      <div className="form-columns">
        <label>
          确认方式
          <Select
            value={method}
            disabled={busy}
            onChange={(e) => {
              if (confirmingRef.current) return;
              ++requestSeq.current;
              setBusy(false);
              setMethod(e.target.value as typeof method);
              setCandidate(null);
            }}
          >
            <option value="provided_time">直接填写精确时间</option>
            <option value="first_usage_after">充值后的首个请求</option>
          </Select>
        </label>
        <label>
          {method === "first_usage_after"
            ? "充值时间（北京时间）"
            : "精确起点（北京时间）"}
          <input
            type="datetime-local"
            step="1"
            disabled={confirming}
            value={value}
            onChange={(e) => {
              if (confirmingRef.current) return;
              ++requestSeq.current;
              setBusy(false);
              setValue(e.target.value);
              setCandidate(null);
            }}
          />
        </label>
      </div>
      {candidate && (
        <p className="candidate-result">
          {candidate.usage
            ? `首请求：${date(candidate.usage.created_at)}`
            : "充值时间后没有已采集请求"}
        </p>
      )}
      <FormError error={error} />
      <div className="start-actions">
        {method === "first_usage_after" && (
          <button
            type="button"
            className="button"
            disabled={busy || !value}
            onClick={() => void findCandidate()}
          >
            查询首请求
          </button>
        )}
        <button
          type="button"
          className="button primary"
          disabled={
            busy ||
            !value ||
            (method === "first_usage_after" &&
              candidate !== null &&
              !candidate.usage)
          }
          onClick={confirm}
        >
          {busy ? "处理中…" : "确认起点"}
        </button>
      </div>
    </div>
  );
}
