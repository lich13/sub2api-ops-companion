import { useEffect, useRef, useState } from "react";
import { api, unmatchedExportPath } from "../api";
import { useSettlement } from "../context";
import { billedMoney, costInput, fromInput, inputDate, money } from "../format";
import { canonicalManualBasis, useManualBilling } from "../manualBilling";
import { Fact, Facts } from "../settle/Facts";
import type {
  Cycle,
  LocalUnmatched,
  VendorBillPreview,
  VendorPeriod,
} from "../types";
import { FormError } from "../ui";
import { BillDisclosure, CsvField, UseLocalBasis } from "./BillParts";
import { ManualBillingEditor, RATE_ERROR } from "./ManualBillingEditor";
import { useBillDraft, useReport } from "./useBillDraft";

const basisText: Record<string, string> = {
  manual_supplement: "按已匹配扣费与手动补计权重拆分，组总成本不变。",
  local_consumption: "无正金额匹配，按各账号本地原始消费分摊。",
};

type GroupPreview = Omit<VendorBillPreview, "local_unmatched"> & {
  ambiguous: LocalUnmatched[];
  /** There are rows the unmatched export would list. */
  exportable: boolean;
};

/** Keeps the ambiguous requests only: with a large bill the other row lists take megabytes and are never shown. */
function groupPreview(reply: VendorBillPreview): GroupPreview {
  const {
    local_unmatched = [],
    unmatched: _unmatched,
    outside: _outside,
    ...rest
  } = reply as VendorBillPreview & { unmatched?: unknown; outside?: unknown };
  return {
    ...rest,
    ambiguous: local_unmatched.filter((r) => r.reason === "ambiguous"),
    exportable:
      rest.unmatched_count > 0 ||
      rest.outside_count > 0 ||
      local_unmatched.length > 0,
  };
}

function difference({
  cost_fen,
  bill_total_fen,
  difference_amount,
}: GroupPreview) {
  const amount = Math.abs(Number(difference_amount ?? 0));
  return amount > 0 && amount < 0.005
    ? "差异不足 ¥0.01"
    : money(cost_fen - bill_total_fen!);
}

/**
 * 账号组周期的账单导入：起点、CSV 预览与确认、人工补计、未匹配记录导出。
 * 确认后调用 `onConfirmed`；有未确认的草稿时用 `onDraftChange` 告知结算面板，
 * 正在写入时用 `onWriting`。
 */
export function VendorBillPanel({
  period,
  cycles,
  end,
  onConfirmed,
  onDraftChange,
  onWriting,
}: {
  period: VendorPeriod;
  /** The member cycles of this period. */
  cycles: Cycle[];
  /** The cutoff the bill is matched up to. */
  end: string;
  onConfirmed: () => Promise<void>;
  onDraftChange?: (dirty: boolean) => void;
  onWriting?: (writing: boolean) => void;
}) {
  const { online } = useSettlement();
  const startConfirmed = !!period.start_confirmed;
  const savedBasis = !!(
    period.bill_import_id ||
    period.manual_basis ||
    period.manual_basis_id
  );
  const [open, setOpen] = useState(!startConfirmed || savedBasis);
  const [start, setStart] = useState(() => inputDate(period.start));
  const [ambiguous, setAmbiguous] = useState<LocalUnmatched[]>([]);
  const manual = useManualBilling(period.manual_basis);
  const { touched, resetSelection } = manual;
  const [committedBasis, setCommittedBasis] = useState(() =>
    canonicalManualBasis(period.manual_basis),
  );
  const localOnly = manual.source === "local_only";
  const bill = useBillDraft<GroupPreview>(async (source, file) =>
    groupPreview(
      await api<VendorBillPreview>(
        `/vendor-periods/${period.id}/bill-previews`,
        "POST",
        {
          version: period.version,
          end,
          ...(localOnly
            ? {}
            : source === "imported"
              ? { import_id: period.bill_import_id }
              : { csv: file?.content, file_name: file?.name }),
          ...(manual.basis ? { manual_basis: manual.basis } : {}),
        },
      ),
    ),
  );
  const { preview, busy, invalidate, setError } = bill;
  const hasDraft =
    preview !== null ||
    bill.file !== null ||
    canonicalManualBasis(manual.basis) !== committedBasis;
  useReport(onDraftChange, hasDraft);
  useReport(onWriting, bill.task === "write");

  useEffect(() => {
    if (!startConfirmed || savedBasis) setOpen(true);
  }, [startConfirmed, savedBasis]);
  useEffect(() => {
    if (period.manual_basis && !touched.current)
      setCommittedBasis(canonicalManualBasis(period.manual_basis));
  }, [period.manual_basis, touched]);
  useEffect(() => {
    setStart(inputDate(period.start));
  }, [period.id, period.start]);
  // The list stays while its requests are being ticked, although each tick drops the preview.
  useEffect(() => {
    if (preview) setAmbiguous(preview.ambiguous);
  }, [preview]);
  const previewed = useRef(end);
  const latest = useRef({ invalidate, resetSelection });
  latest.current = { invalidate, resetSelection };
  useEffect(() => {
    latest.current.invalidate();
    setAmbiguous([]);
    if (previewed.current === end) return;
    // Another cutoff matches other requests, so earlier choices no longer apply.
    previewed.current = end;
    latest.current.resetSelection();
  }, [end, period.id, period.version]);

  const members = cycles.map((c) => ({ cycle_id: c.id, version: c.version }));
  const ready = online && startConfirmed && manual.valid && !!end;

  function clearDraft() {
    bill.discard();
    manual.reset();
    setCommittedBasis("");
    setAmbiguous([]);
  }
  function confirm(value: GroupPreview) {
    void bill.write(
      () =>
        api(`/vendor-periods/${period.id}/bill-confirm`, "POST", {
          version: period.version,
          preview_id: value.id,
        }),
      async () => {
        setCommittedBasis(canonicalManualBasis(manual.basis));
        bill.setFile(null);
        bill.setPreview(null);
        setAmbiguous([]);
        await onConfirmed();
      },
    );
  }
  function dropBasis() {
    // Nothing is saved yet: only the draft goes.
    if (!savedBasis) {
      clearDraft();
      return;
    }
    invalidate();
    void bill.write(
      () =>
        api(`/vendor-periods/${period.id}`, "PATCH", {
          version: period.version,
          cost: costInput(period.cost_fen),
          creditor_id: period.creditor_id,
          start: period.start,
          start_mode: period.start_mode || "exact",
          cost_source: "manual",
          members,
        }),
      async () => {
        clearDraft();
        await onConfirmed();
      },
    );
  }
  function confirmStart() {
    void bill.write(
      async () =>
        api(`/vendor-periods/${period.id}/start-confirm`, "POST", {
          version: period.version,
          // An untouched start goes back exactly as it was read.
          start:
            start === inputDate(period.start) ? period.start : fromInput(start),
          members,
        }),
      onConfirmed,
    );
  }

  return (
    <BillDisclosure
      title={`${period.name} · 上游账单 / 补计（可选）`}
      hint={`${savedBasis ? "已设账单依据" : "默认按本地消费分摊"} · ${money(period.cost_fen)}`}
      open={open}
      setOpen={setOpen}
    >
      {!startConfirmed && (
        <>
          <label className="settlement-field">
            <span>确认共同起点（北京时间）</span>
            <input
              type="datetime-local"
              step={1}
              disabled={busy}
              value={start}
              onChange={(e) => setStart(e.target.value)}
            />
          </label>
          <button
            type="button"
            className="primary"
            disabled={busy || !online || !start}
            onClick={confirmStart}
          >
            确认起点
          </button>
        </>
      )}
      <UseLocalBasis
        disabled={busy || !online || (!savedBasis && !hasDraft)}
        warning={
          savedBasis
            ? `放弃「${period.name}」已确认的账单和补计依据，改按本地消费比例分摊？组成本保持 ${money(period.cost_fen)}。`
            : undefined
        }
        onConfirm={dropBasis}
      />
      <ManualBillingEditor
        manual={manual}
        accounts={cycles}
        summary={preview?.manual_summary}
        ambiguous={ambiguous}
        disabled={bill.task === "write" || bill.task === "export"}
        changed={invalidate}
        onSourceChange={() => setAmbiguous([])}
      />
      {!localOnly && (
        <CsvField
          file={bill.file}
          disabled={busy}
          onError={setError}
          onChange={(file) => {
            invalidate();
            setAmbiguous([]);
            setError("");
            bill.setFile(file);
            if (file && startConfirmed && manual.valid && end)
              bill.queue("file");
          }}
        />
      )}
      <div className="settlement-actions">
        <button
          type="button"
          disabled={busy || !ready || (!localOnly && !bill.file)}
          onClick={() => void bill.inspect("file")}
        >
          {bill.task === "preview" ? "匹配中…" : "账单预览"}
        </button>
        {!localOnly && !!period.bill_import_id && (
          <button
            type="button"
            disabled={busy || !ready}
            onClick={() => void bill.inspect("imported")}
          >
            沿用已导入账单
          </button>
        )}
      </div>
      {preview && (
        <section className="bill-preview" aria-label="账单预览结果">
          <Facts>
            <Fact label="组准确成本">{money(preview.cost_fen)}</Fact>
            <Fact label="账单总额">
              {preview.bill_total_fen == null
                ? "未提供"
                : money(preview.bill_total_fen)}
            </Fact>
            {preview.bill_total_fen != null && (
              <Fact label="差额">{difference(preview)}</Fact>
            )}
            {preview.manual_summary && (
              <Fact label="手动补计权重">
                {billedMoney(preview.manual_summary.amount)}
              </Fact>
            )}
            <Fact label="未匹配上游">
              {preview.unmatched_count} 条 ·{" "}
              {billedMoney(preview.unmatched_amount)}
            </Fact>
            {!!preview.outside_count && (
              <Fact label="范围外（已自动排除）">
                {preview.outside_count} 条 ·{" "}
                {billedMoney(preview.outside_amount)}
              </Fact>
            )}
          </Facts>
          <p className="muted">
            {basisText[preview.basis] ??
              "未匹配费用按各账号已匹配上游扣费比例分摊。"}
          </p>
          {preview.coverage_warnings.map((w) => (
            <FormError key={w.account_id} error={w.warning} />
          ))}
          <Facts>
            {preview.accounts.map((a) => (
              <Fact key={a.account_id} label={a.name}>
                {a.amount_fen == null ? "—" : money(a.amount_fen)}
              </Fact>
            ))}
          </Facts>
          {!preview.can_confirm && (
            <FormError
              error={
                preview.manual_basis
                  ? "请确认本地消费覆盖及正金额分摊依据"
                  : "没有正金额匹配或本地消费依据，无法分摊"
              }
            />
          )}
          <div className="settlement-actions">
            {preview.exportable && (
              <button
                type="button"
                disabled={busy || !online}
                onClick={() =>
                  void bill.exportRows(
                    unmatchedExportPath("vendor-period", period.id, preview.id),
                  )
                }
              >
                导出未匹配明细
              </button>
            )}
            <button
              type="button"
              disabled={busy}
              onClick={() => {
                bill.discard();
                setAmbiguous([]);
              }}
            >
              放弃本次预览
            </button>
          </div>
          {bill.exported && (
            <p className="good-text" role="status">
              已导出未匹配明细
            </p>
          )}
          <button
            type="button"
            className="primary"
            disabled={
              busy || !online || !preview.can_confirm || !startConfirmed
            }
            onClick={() => confirm(preview)}
          >
            {bill.task === "write" ? "确认中…" : "确认分摊依据"}
          </button>
        </section>
      )}
      <FormError error={bill.error} />
    </BillDisclosure>
  );
}
