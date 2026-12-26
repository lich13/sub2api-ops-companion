import { useEffect, useRef, useState } from "react";
import { ChevronDown } from "./Icons";
import {
  ManualBillingEditor,
  canonicalManualBasis,
  useManualBilling,
} from "./ManualBilling";
import {
  api,
  ApiError,
  errorMessage,
  exportUnmatchedCsv,
  readCsvFile,
} from "./api";
import { billedMoney, costInput, fromInput, inputDate, money } from "./format";
import { FormError } from "./ui";
import type {
  Cycle,
  LocalUnmatched,
  VendorBillPreview,
  VendorPeriod,
} from "./types";

export function VendorBillPanel({
  period,
  cycles,
  end,
  onConfirmed,
  onDraftChange,
}: {
  period: VendorPeriod;
  cycles: Cycle[];
  end: string;
  onConfirmed: () => Promise<void>;
  onDraftChange?: (dirty: boolean) => void;
}) {
  const [confirmedLocally, setConfirmedLocally] = useState(false);
  const startConfirmed = confirmedLocally || Boolean(period.start_confirmed);
  const hasSavedBasis = Boolean(
    period.bill_import_id || period.manual_basis || period.manual_basis_id,
  );
  const [open, setOpen] = useState(!startConfirmed || hasSavedBasis);
  const [csv, setCsv] = useState("");
  const [fileName, setFileName] = useState("");
  const [preview, setPreview] = useState<VendorBillPreview | null>(null);
  const [ambiguous, setAmbiguous] = useState<LocalUnmatched[]>([]);
  const [busy, setBusy] = useState(false);
  const [confirming, setConfirming] = useState(false);
  const [error, setError] = useState("");
  const [start, setStart] = useState(() => inputDate(period.start));
  const seq = useRef(0);
  const reads = useRef(0);
  const confirmingRef = useRef(false);
  const mounted = useRef(true);
  const csvInput = useRef<HTMLInputElement>(null);
  const manual = useManualBilling(period.manual_basis);
  const [committedBasis, setCommittedBasis] = useState(() =>
    canonicalManualBasis(period.manual_basis),
  );

  useEffect(() => {
    if (!startConfirmed || hasSavedBasis) {
      setOpen(true);
    }
  }, [startConfirmed, hasSavedBasis]);

  useEffect(() => {
    if (period.manual_basis && !manual.touched.current) {
      setCommittedBasis(canonicalManualBasis(period.manual_basis));
    }
  }, [period.manual_basis]);

  const hasDraft =
    preview !== null ||
    csv.trim() !== "" ||
    canonicalManualBasis(manual.basis) !== committedBasis;
  const draftCallback = useRef(onDraftChange);
  draftCallback.current = onDraftChange;
  useEffect(() => {
    draftCallback.current?.(hasDraft);
  }, [hasDraft]);
  useEffect(() => () => draftCallback.current?.(false), []);

  useEffect(() => {
    setConfirmedLocally(false);
    setStart(inputDate(period.start));
  }, [period.id, period.start]);

  function invalidate() {
    if (confirmingRef.current) return;
    ++seq.current;
    setPreview(null);
    setBusy(false);
  }

  const prevEnd = useRef(end);
  useEffect(() => {
    invalidate();
    setAmbiguous([]);
    if (prevEnd.current !== end) {
      prevEnd.current = end;
      manual.resetSelection();
    }
  }, [end, period.id, period.version]);

  useEffect(() => {
    mounted.current = true;
    return () => {
      mounted.current = false;
      ++seq.current;
      ++reads.current;
    };
  }, []);

  async function inspect(
    existing = false,
    override?: { csv: string; fileName: string },
  ) {
    if (confirmingRef.current) return;
    if (!startConfirmed) {
      setError("请先确认共同起点后再匹配账单");
      return;
    }
    if (!manual.valid) {
      setError("倍率须为非负数，最多六位小数");
      return;
    }
    const nextCsv = override ? override.csv : csv;
    const nextFileName = override ? override.fileName : fileName;
    const token = ++seq.current;
    setBusy(true);
    setError("");
    try {
      const p = await api<VendorBillPreview>(
        `/vendor-periods/${period.id}/bill-previews`,
        "POST",
        {
          version: period.version,
          end,
          ...(manual.source === "local_only"
            ? {}
            : existing
              ? { import_id: period.bill_import_id }
              : { csv: nextCsv, file_name: nextFileName }),
          ...(manual.basis ? { manual_basis: manual.basis } : {}),
        },
      );
      if (token !== seq.current) return;
      setPreview(p);
      setAmbiguous(
        p.local_unmatched?.filter((r) => r.reason === "ambiguous") || [],
      );
    } catch (e) {
      if (token === seq.current) {
        setPreview(null);
        setError(errorMessage(e));
      }
    } finally {
      if (token === seq.current) setBusy(false);
    }
  }

  async function confirm() {
    if (!preview || confirmingRef.current) return;
    ++seq.current;
    confirmingRef.current = true;
    setConfirming(true);
    setBusy(true);
    setError("");
    try {
      await api(`/vendor-periods/${period.id}/bill-confirm`, "POST", {
        version: period.version,
        preview_id: preview.id,
      });
      if (mounted.current) {
        setCommittedBasis(canonicalManualBasis(manual.basis));
        setCsv("");
        setFileName("");
        if (csvInput.current) csvInput.current.value = "";
        setPreview(null);
        setAmbiguous([]);
        await onConfirmed();
      }
    } catch (e) {
      if (mounted.current) {
        if (e instanceof ApiError && (e.status === 404 || e.status === 409)) {
          setPreview(null);
        }
        setError(errorMessage(e));
      }
    } finally {
      confirmingRef.current = false;
      if (mounted.current) {
        setConfirming(false);
        setBusy(false);
      }
    }
  }

  async function useLocalConsumption() {
    if (confirmingRef.current) return;
    invalidate();
    ++reads.current;
    if (!hasSavedBasis) {
      setCsv("");
      setFileName("");
      if (csvInput.current) csvInput.current.value = "";
      manual.reset();
      setCommittedBasis("");
      setAmbiguous([]);
      setError("");
      return;
    }
    ++seq.current;
    confirmingRef.current = true;
    setConfirming(true);
    setBusy(true);
    setError("");
    try {
      await api(`/vendor-periods/${period.id}`, "PATCH", {
        version: period.version,
        cost: costInput(period.cost_fen),
        creditor_id: period.creditor_id,
        start: period.start,
        start_mode: period.start_mode || "exact",
        cost_source: "manual",
        members: cycles.map((c) => ({ cycle_id: c.id, version: c.version })),
      });
      if (mounted.current) {
        setCsv("");
        setFileName("");
        if (csvInput.current) csvInput.current.value = "";
        manual.reset();
        setCommittedBasis("");
        setAmbiguous([]);
        await onConfirmed();
      }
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

  async function confirmStart() {
    if (confirmingRef.current) return;
    let startIso: string;
    try {
      startIso =
        start === inputDate(period.start) ? period.start : fromInput(start);
    } catch (e) {
      setError(errorMessage(e));
      return;
    }
    ++seq.current;
    confirmingRef.current = true;
    setConfirming(true);
    setBusy(true);
    setError("");
    try {
      await api(`/vendor-periods/${period.id}/start-confirm`, "POST", {
        version: period.version,
        start: startIso,
        members: cycles.map((c) => ({ cycle_id: c.id, version: c.version })),
      });
      if (mounted.current) {
        setConfirmedLocally(true);
        await onConfirmed();
      }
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
    <details
      className="bill-import vendor-bill"
      open={open}
      onToggle={(e) => setOpen(e.currentTarget.open)}
    >
      <summary className="bill-import-summary">
        <div>
          <strong>{period.name} · 上游账单 / 补计（可选）</strong>
          <span>
            {hasSavedBasis ? "已设账单依据" : "默认按本地消费分摊"} ·{" "}
            {money(period.cost_fen)}
          </span>
        </div>
        <ChevronDown size={16} />
      </summary>
      {!startConfirmed && (
        <div className="start-confirm">
          <label>
            确认共同起点
            <input
              type="datetime-local"
              step="1"
              disabled={busy}
              value={start}
              onChange={(e) => setStart(e.target.value)}
            />
          </label>
          <button
            type="button"
            className="button primary"
            disabled={busy}
            onClick={confirmStart}
          >
            确认起点
          </button>
        </div>
      )}
      <button
        type="button"
        className="button"
        disabled={busy || (!hasSavedBasis && !hasDraft)}
        onClick={useLocalConsumption}
      >
        按本地消费比例分摊
      </button>
      <ManualBillingEditor
        disabled={confirming || (busy && !!preview)}
        manual={manual}
        accounts={cycles}
        summary={preview?.manual_summary}
        ambiguous={ambiguous}
        onResetAmbiguous={() => setAmbiguous([])}
        changed={invalidate}
      />
      {manual.source !== "local_only" && (
        <label>
          CSV 文件
          <input
            ref={csvInput}
            type="file"
            accept=".csv,text/csv"
            disabled={busy}
            onChange={async (e) => {
              const r = await readCsvFile(e.target.files?.[0], reads, () => {
                invalidate();
                setAmbiguous([]);
              });
              if (r.status === "empty") {
                setCsv("");
                setFileName("");
              } else if (r.status === "too_large") {
                setError(r.error);
              } else if (r.status === "ok") {
                setCsv(r.content);
                setFileName(r.name);
                if (startConfirmed && manual.valid && end) {
                  void inspect(false, { csv: r.content, fileName: r.name });
                }
              }
            }}
          />
        </label>
      )}
      <div className="start-actions">
        <button
          type="button"
          className="button"
          disabled={
            busy ||
            !startConfirmed ||
            !manual.valid ||
            (manual.source !== "local_only" && !csv.trim()) ||
            !end
          }
          onClick={() => void inspect()}
        >
          {busy ? "处理中…" : "账单预览"}
        </button>
        {manual.source !== "local_only" && !!period.bill_import_id && (
          <button
            type="button"
            className="button"
            disabled={busy || !startConfirmed || !manual.valid || !end}
            onClick={() => void inspect(true)}
          >
            沿用已导入账单
          </button>
        )}
      </div>
      {preview && (
        <div className="bill-stats">
          <div>
            <span>组准确成本</span>
            <b>{money(preview.cost_fen)}</b>
          </div>
          <div>
            <span>账单总额</span>
            <b>
              {preview.bill_total_fen == null
                ? "未提供"
                : money(preview.bill_total_fen)}
            </b>
          </div>
          {preview.bill_total_fen != null && (
            <div>
              <span>差额</span>
              <b>
                {preview.difference_amount &&
                Number(preview.difference_amount) !== 0 &&
                Math.abs(Number(preview.difference_amount)) < 0.005
                  ? "差异不足 ¥0.01"
                  : money(preview.cost_fen - preview.bill_total_fen)}
              </b>
            </div>
          )}
          {preview.manual_summary && (
            <div>
              <span>手动补计权重</span>
              <b>{billedMoney(preview.manual_summary.amount)}</b>
            </div>
          )}
          <div>
            <span>未匹配上游</span>
            <b>
              {preview.unmatched_count} 条 ·{" "}
              {billedMoney(preview.unmatched_amount)}
            </b>
          </div>
          <p className="field-hint">
            {preview.basis === "manual_supplement"
              ? "按已匹配扣费与手动补计权重拆分，组总成本不变。"
              : preview.basis === "local_consumption"
                ? "无正金额匹配，按各账号本地原始消费分摊。"
                : "未匹配费用按各账号已匹配上游扣费比例分摊。"}
          </p>
          {preview.coverage_warnings.map((g) => (
            <FormError key={g.account_id} error={g.warning} />
          ))}
          {preview.accounts.map((a) => (
            <div key={a.account_id}>
              <span>{a.name}</span>
              <b className="amount">
                {a.amount_fen == null ? "—" : money(a.amount_fen)}
              </b>
            </div>
          ))}
          {!!preview.outside_count && (
            <div>
              <span>范围外（已自动排除）</span>
              <b>
                {preview.outside_count} 条 ·{" "}
                {billedMoney(preview.outside_amount)}
              </b>
            </div>
          )}
          {(preview.unmatched_count > 0 ||
            preview.outside_count > 0 ||
            !!preview.local_unmatched?.length) && (
            <button
              type="button"
              className="text-button"
              disabled={busy}
              onClick={() =>
                void exportUnmatchedCsv(
                  `/vendor-periods/${period.id}/bill-previews/${preview.id}/unmatched.csv`,
                  "账号组未匹配账单.csv",
                  seq,
                  setBusy,
                  setError,
                )
              }
            >
              导出未匹配明细
            </button>
          )}
          {!preview.can_confirm && (
            <FormError
              error={
                preview.manual_basis
                  ? "请确认本地消费覆盖及正金额分摊依据"
                  : "没有正金额匹配或本地消费依据，无法分摊"
              }
            />
          )}
          <button
            type="button"
            className="button primary"
            disabled={busy || !preview.can_confirm || !startConfirmed}
            onClick={confirm}
          >
            确认分摊依据
          </button>
        </div>
      )}
      <FormError error={error} />
    </details>
  );
}
