import { useEffect, useRef, useState } from "react";
import { errorMessage, ignoredFailure } from "../../bridgeError";
import { api, withQuery } from "../api";
import { useSettlement } from "../context";
import { date, fromInput, inputDate } from "../format";
import type { Cycle, StartCandidate } from "../types";
import { FormError } from "../ui";
import "./accounts.css";

type Method = "provided_time" | "first_usage_after";

/** 把估算的周期起点改为精确起点：直接填写，或取充值后的首个请求。 */
export function StartConfirmation({
  cycle,
  startLower,
  disabled = false,
  onConfirmed,
  onStateChange,
}: {
  cycle: Cycle;
  /** The earliest the cycle can have started, when it is only estimated. */
  startLower?: string | null;
  disabled?: boolean;
  onConfirmed: () => Promise<void>;
  onStateChange?: (state: { busy: boolean; dirty: boolean }) => void;
}) {
  const { online, enabled } = useSettlement();
  const [initial] = useState(() => inputDate(startLower || cycle.start));
  const [value, setValue] = useState(initial);
  const [method, setMethod] = useState<Method>("provided_time");
  const [attempt, setAttempt] = useState(0);
  const [lookup, setLookup] = useState<{
    key: string;
    candidate?: StartCandidate;
    error?: string;
  } | null>(null);
  const [confirming, setConfirming] = useState(false);
  const confirmingRef = useRef(false);
  const [error, setError] = useState("");
  const dirty = value !== initial || method !== "provided_time";
  const stateCallback = useRef(onStateChange);
  stateCallback.current = onStateChange;

  useEffect(() => {
    stateCallback.current?.({ busy: confirming, dirty });
  }, [confirming, dirty]);
  useEffect(
    () => () => stateCallback.current?.({ busy: false, dirty: false }),
    [],
  );

  const byUsage = method === "first_usage_after";
  // A lookup answers one cycle version, time and attempt; anything else is a new lookup.
  const key = `${cycle.version}|${value}|${attempt}`;
  const found = byUsage && lookup?.key === key ? lookup : null;
  const candidate = found?.candidate;
  const searching = byUsage && !!value && enabled && !found;
  useEffect(() => {
    if (!searching) return;
    let current = true;
    const timer = setTimeout(async () => {
      try {
        const result = await api<StartCandidate>(
          withQuery(`/cycles/${cycle.id}/start-candidate`, {
            after: fromInput(value),
          }),
        );
        if (current) setLookup({ key, candidate: result });
      } catch (e) {
        if (current && !ignoredFailure(e))
          setLookup({ key, error: errorMessage(e) });
      }
    }, 250);
    return () => {
      current = false;
      clearTimeout(timer);
    };
  }, [searching, key, value, cycle.id]);

  async function confirm() {
    if (confirmingRef.current) return;
    confirmingRef.current = true;
    setConfirming(true);
    setError("");
    try {
      await api(`/cycles/${cycle.id}/start-confirm`, "POST", {
        version: candidate?.version ?? cycle.version,
        start: candidate?.anchor ?? fromInput(value),
        method,
        ...(candidate?.usage ? { source_usage_id: candidate.usage.id } : {}),
      });
      await onConfirmed();
    } catch (e) {
      setError(errorMessage(e));
    } finally {
      confirmingRef.current = false;
      setConfirming(false);
    }
  }

  const locked = disabled || confirming;
  return (
    <div className="start-confirm">
      <label className="settlement-field">
        <span>确认方式</span>
        <select
          value={method}
          disabled={locked}
          onChange={(e) => {
            setMethod(e.target.value as Method);
            setError("");
          }}
        >
          <option value="provided_time">直接填写精确时间</option>
          <option value="first_usage_after">充值后的首个请求</option>
        </select>
      </label>
      <label className="settlement-field">
        <span>{byUsage ? "充值时间（北京时间）" : "精确起点（北京时间）"}</span>
        <input
          type="datetime-local"
          step={1}
          disabled={locked}
          value={value}
          onChange={(e) => {
            setValue(e.target.value);
            setError("");
          }}
        />
      </label>
      {candidate && (
        <p className="start-confirm-result" role="status">
          {candidate.usage
            ? `首请求：${date(candidate.usage.created_at)}`
            : "充值时间后没有已采集请求"}
        </p>
      )}
      <FormError error={error || found?.error || ""} />
      <div className="start-confirm-actions">
        {byUsage && (
          <button
            type="button"
            disabled={locked || !online || searching || !value}
            onClick={() => setAttempt((n) => n + 1)}
          >
            {searching ? "查询中…" : "查询首请求"}
          </button>
        )}
        <button
          type="button"
          className="primary"
          disabled={
            locked || !online || !value || (byUsage && !candidate?.usage)
          }
          onClick={() => void confirm()}
        >
          {confirming ? "处理中…" : "确认起点"}
        </button>
      </div>
    </div>
  );
}
