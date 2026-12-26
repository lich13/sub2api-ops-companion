import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { errorMessage } from "../../bridgeError";
import { api, failureStatus, outcomeUnknown } from "../api";
import { useSettlement } from "../context";
import { fromInput, money } from "../format";
import { SettlementSheet } from "../SettlementSheet";
import type {
  Calculation,
  Catalog,
  Cycle,
  SettlementResult,
  VendorPeriod,
} from "../types";
import { FormError } from "../ui";
import { useAutoPreview } from "../useAutoPreview";
import { Allocation } from "./Allocation";
import {
  noChoices,
  settlementPayload,
  type Choices,
  type SettlementPayload,
} from "./choices";
import {
  initialEnd,
  resultMessage,
  settleCycles,
  settleGroups,
  totalFen,
} from "./model";
import { CycleItem, GroupItem, type ItemContext } from "./SettleItems";
import { SettleReview } from "./SettleReview";

const byId = (calculations: Calculation[] = []) =>
  new Map(calculations.map((c) => [c.cycle.id, c]));
const anyOf = (flags: Record<string, boolean>) =>
  Object.values(flags).some(Boolean);

/** Flags reported by panels, by panel. */
function useFlags() {
  const [flags, setFlags] = useState<Record<string, boolean>>({});
  const set = useCallback(
    (key: string, value: boolean) =>
      setFlags((prev) =>
        !!prev[key] === value ? prev : { ...prev, [key]: value },
      ),
    [],
  );
  return [anyOf(flags), set] as const;
}

/**
 * 结算预览与出单：选中的周期（含整组账号组）或固定费用。
 * 账单导入的 `CycleBillPanel`、`VendorBillPanel` 挂在这里。出单后调用 `done`。
 */
export function SettleSheet({
  ids,
  expenseIds,
  expenseRevision,
  cycles,
  vendorPeriods,
  archivedVendorIds,
  catalog,
  done,
  close,
}: {
  /** Cycle IDs, already expanded to whole account groups. */
  ids: number[];
  expenseIds: number[];
  /** Changes when a fixed expense being settled is edited elsewhere. */
  expenseRevision: string;
  /** The cycles behind `ids`, in their newest known version. */
  cycles: Cycle[];
  vendorPeriods: VendorPeriod[];
  archivedVendorIds: Set<number>;
  catalog: Catalog;
  done: (message?: string) => void;
  close: () => void;
}) {
  const { online, enabled, refresh: reload } = useSettlement();
  const [end, setEnd] = useState(() => initialEnd(ids, cycles, vendorPeriods));
  const [choices, setChoices] = useState<Choices>(noChoices);
  const [touched, setTouched] = useState(false);
  const [hasDraft, onDraft] = useFlags();
  const [writing, onWriting] = useFlags();
  const [startDirty, onStartDirty] = useFlags();
  const [busy, setBusy] = useState(false);
  const busyRef = useRef(false);
  const [error, setError] = useState("");
  // A settlement whose outcome is unknown: sent again unchanged, it is not applied twice.
  const [pending, setPending] = useState<SettlementPayload | null>(null);
  const [review, setReview] = useState<SettlementPayload | null>(null);
  // The preview is known to be outdated; recalculated as soon as nothing holds it back.
  const [repreview, setRepreview] = useState(false);

  const paused = busy || !enabled;
  const revision = JSON.stringify([
    cycles.map((c) => [c.id, c.version]),
    expenseRevision,
    vendorPeriods
      .filter((p) => p.members?.some((c) => ids.includes(c.id)))
      .map((p) => [p.id, p.version]),
  ]);
  const {
    preview,
    lastPreview: shown,
    loading,
    error: previewError,
    refresh,
  } = useAutoPreview({ ids, expenseIds, end, revision, paused });
  const pausedRef = useRef(paused);
  pausedRef.current = paused;
  const recalculate = useCallback(async () => {
    if (pausedRef.current) setRepreview(true);
    else await refresh();
  }, [refresh]);
  useEffect(() => {
    if (!repreview || paused) return;
    setRepreview(false);
    void refresh();
  }, [repreview, paused, refresh]);

  let cutoff = "";
  try {
    if (end) cutoff = fromInput(end);
  } catch {
    /* The date is still being typed. */
  }
  const current = useMemo(
    () => settleCycles(cycles, shown, catalog),
    [cycles, shown, catalog],
  );
  const groups = useMemo(
    () => settleGroups(ids, current, shown, vendorPeriods, archivedVendorIds),
    [ids, current, shown, vendorPeriods, archivedVendorIds],
  );
  const fresh = useMemo(() => byId(preview?.cycles), [preview]);
  const drawn = useMemo(() => byId(shown?.cycles), [shown]);
  const single = [...current.values()].filter(
    (c) => !groups.some((g) => g.period.id === c.vendor_period_id),
  );

  const edited = () => {
    setTouched(true);
    setPending(null);
    setError("");
  };
  const context: ItemContext = {
    catalog,
    cutoff,
    loading: loading && !!shown,
    choices,
    choose: (update) => {
      edited();
      setChoices(update);
    },
    recalculate: () => void recalculate(),
    onConfirmed: async () => {
      setPending(null);
      setError("");
      // Without the versions this write made, the next poll would bring them and close the review.
      await reload();
      await recalculate();
    },
    onDraft,
    onWriting,
    onStartDirty,
  };

  // What was reviewed is no longer what would be settled.
  if (review && preview?.id !== review.preview_id) {
    setReview(null);
    setError("核算结果已更新，请核对后再次确认");
  }
  const blocked = [
    ...new Set(
      (preview?.cycles || [])
        .filter((c) => c.can_settle === false)
        .map(
          (c) =>
            groups.find((g) => g.period.id === c.cycle.vendor_period_id)?.period
              .name ??
            current.get(c.cycle.id)?.name ??
            c.cycle.name,
        ),
    ),
  ];
  const waiting = loading || repreview;
  const hint = !online
    ? "当前离线，连接恢复后继续核算"
    : hasDraft
      ? "请先预览并确认已修改的计费依据"
      : waiting && !previewError
        ? "正在核算分摊…"
        : blocked.length
          ? `请先确认起点、成本或账单：${blocked.join("、")}`
          : "";
  const canSubmit =
    online &&
    !busy &&
    !writing &&
    !hasDraft &&
    !repreview &&
    (!!pending || (!loading && !!preview && !blocked.length));

  function confirm() {
    if (pending) {
      void settle(pending);
      return;
    }
    if (!preview) return;
    if (Date.parse(preview.expires_at) <= Date.now()) {
      void recalculate();
      return;
    }
    const next = settlementPayload(preview.id, choices, current, groups);
    if ("error" in next) setError(next.error);
    else {
      setError("");
      setReview(next.payload);
    }
  }
  async function settle(payload: SettlementPayload) {
    if (busyRef.current) return;
    busyRef.current = true;
    setReview(null);
    setBusy(true);
    setError("");
    setPending(payload);
    try {
      const result = await api<SettlementResult>(
        "/settlements",
        "POST",
        payload,
      );
      setPending(null);
      done(resultMessage(result));
    } catch (e) {
      // A conflict means the settlement would differ from the preview, e.g. after an upstream refund.
      const conflict = failureStatus(e) === 409;
      setError(
        conflict
          ? `${errorMessage(e)}（已自动重新核算，请核对后再次确认）`
          : errorMessage(e),
      );
      if (!outcomeUnknown(e)) setPending(null);
      if (conflict) setRepreview(true);
    } finally {
      busyRef.current = false;
      setBusy(false);
    }
  }

  const count = ids.length + expenseIds.length;
  const total = shown && totalFen(shown);
  return (
    <>
      <SettlementSheet
        title={`结算预览 · ${count} 项`}
        busy={busy || writing}
        dirty={touched || hasDraft || startDirty}
        close={close}
      >
        {ids.length > 0 && (
          <label className="settlement-field">
            <span>结束时间（北京时间）</span>
            <input
              type="datetime-local"
              step={1}
              value={end}
              disabled={busy}
              onChange={(e) => {
                edited();
                setEnd(e.target.value);
              }}
            />
          </label>
        )}
        <fieldset className="settle-items" disabled={busy}>
          {groups.map((group) => (
            <GroupItem
              key={`group-${group.period.id}`}
              group={group}
              shown={drawn}
              context={context}
            />
          ))}
          {single.map((cycle) => (
            <CycleItem
              key={`cycle-${cycle.id}`}
              cycle={cycle}
              calculation={fresh.get(cycle.id)}
              shown={drawn.get(cycle.id)}
              context={context}
            />
          ))}
          {shown?.expenses?.map((expense) => (
            <section
              className="settle-item"
              key={`expense-${expense.expense.id}`}
              aria-label={expense.expense.name}
            >
              <Allocation value={expense} busy={context.loading} />
            </section>
          ))}
        </fieldset>
        <div className="settle-bar">
          <FormError
            error={previewError}
            retry={paused ? undefined : () => void recalculate()}
          />
          <FormError error={error} />
          {count > 1 && shown && (
            <div className="settle-total">
              <span>本次合计 · {count} 项</span>
              <strong>{total == null ? "含待拆分项" : money(total)}</strong>
            </div>
          )}
          {hint && (
            <p className="muted" role="status">
              {hint}
            </p>
          )}
          <footer>
            <button type="button" disabled={busy || writing} onClick={close}>
              取消
            </button>
            <button
              type="button"
              className="primary"
              disabled={!canSubmit}
              onClick={confirm}
            >
              {busy ? "结算中…" : pending ? "重试结算" : "确认结算"}
            </button>
          </footer>
        </div>
      </SettlementSheet>
      {review && preview && (
        <SettleReview
          payload={review}
          preview={preview}
          cycles={current}
          groups={groups}
          catalog={catalog}
          online={online}
          close={() => setReview(null)}
          submit={() => void settle(review)}
        />
      )}
    </>
  );
}
