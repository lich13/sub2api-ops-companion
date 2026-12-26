import { useEffect, useState } from "react";
import {
  api,
  setCycleCostSource,
  unmatchedExportPath,
  type CycleCostSource,
} from "../api";
import { useSettlement } from "../context";
import { billedMoney, money } from "../format";
import { AllocationRows } from "../settle/Allocation";
import { Fact, Facts } from "../settle/Facts";
import type { BillMode, BillPreview, Calculation, Cycle } from "../types";
import { FormError } from "../ui";
import { BillDisclosure, CsvField, UseLocalBasis } from "./BillParts";
import { useBillDraft, useReport } from "./useBillDraft";

/**
 * 单个账号周期的账单导入：选 CSV、预览、确认，以及未匹配记录导出。
 * 确认后调用 `onConfirmed`；有未确认的草稿时用 `onDraftChange` 告知结算面板，
 * 正在写入时用 `onWriting`。
 */
export function CycleBillPanel({
  cycle: known,
  calculation,
  end,
  onConfirmed,
  onDraftChange,
  onWriting,
}: {
  cycle: Cycle;
  /** The settlement preview of this cycle, once there is one. */
  calculation?: Calculation;
  /** The cutoff the bill is matched up to. */
  end: string;
  onConfirmed: () => Promise<void>;
  onDraftChange?: (dirty: boolean) => void;
  onWriting?: (writing: boolean) => void;
}) {
  const { online } = useSettlement();
  const current =
    calculation && calculation.cycle.version >= known.version
      ? calculation
      : undefined;
  const cycle = current?.cycle ?? known;
  const startConfirmed = (calculation ?? cycle).start_confirmed !== false;
  const savedMode = cycle.bill_allocation_mode || "proportional";
  const savedBill =
    cycle.cost_source === "upstream_bill" ||
    cycle.cost_source === "manual_bill";
  // A saved bill takes precedence; the upstream toggle only applies to cycles without one.
  const upstream =
    !savedBill && current?.upstream?.available ? current.upstream : undefined;
  const upstreamAuto = upstream?.basis === "auto";
  const estimated = cycle.cost_kind === "estimated";

  const [open, setOpen] = useState(savedBill);
  const [mode, setMode] = useState<BillMode>(savedMode);
  const [committedMode, setCommittedMode] = useState<BillMode>(savedMode);
  const bill = useBillDraft<BillPreview>((source, file) =>
    api<BillPreview>(`/cycles/${cycle.id}/bill-previews`, "POST", {
      version: cycle.version,
      end,
      allocation_mode: mode,
      ...(source === "imported"
        ? { import_id: cycle.bill_import_id }
        : { csv: file?.content, file_name: file?.name }),
    }),
  );
  const { preview, busy, invalidate, setError } = bill;
  const hasDraft =
    preview !== null ||
    bill.file !== null ||
    (!!cycle.bill_import_id && mode !== committedMode);
  useReport(onDraftChange, hasDraft);
  useReport(onWriting, bill.task === "write");

  useEffect(() => {
    setMode(savedMode);
    setCommittedMode(savedMode);
    if (savedBill) setOpen(true);
  }, [cycle.id, savedMode, savedBill]);
  useEffect(() => {
    invalidate();
    setError("");
  }, [invalidate, setError, end, cycle.id, cycle.version]);

  const ready = online && startConfirmed && !!end;
  function confirm(value: BillPreview) {
    void bill.write(
      () =>
        api(`/cycles/${cycle.id}/bill-confirm`, "POST", {
          version: cycle.version,
          preview_id: value.id,
        }),
      async () => {
        setCommittedMode(mode);
        bill.setFile(null);
        bill.setPreview(null);
        await onConfirmed();
      },
    );
  }
  function discard() {
    bill.discard();
    setMode(committedMode);
  }
  function changeSource(source: CycleCostSource) {
    // Nothing is saved yet: only the draft goes.
    if (source === "manual" && !savedBill && !upstreamAuto) {
      discard();
      return;
    }
    invalidate();
    void bill.write(
      () => setCycleCostSource(cycle, source),
      async () => {
        bill.setFile(null);
        setMode("proportional");
        setCommittedMode("proportional");
        await onConfirmed();
      },
    );
  }

  const hint = savedBill
    ? cycle.cost_source === "upstream_bill"
      ? "替换账单"
      : "旧版补计依据"
    : upstream
      ? upstreamAuto
        ? `按${upstream.label}比例分摊`
        : "已改按本地消费比例分摊"
      : "默认按本地消费分摊";
  const matchedOnly = preview?.allocation_mode === "matched_only";
  return (
    <BillDisclosure
      title="上游账单（可选）"
      hint={hint}
      open={open}
      setOpen={setOpen}
    >
      <div className="settlement-actions">
        <UseLocalBasis
          disabled={
            busy ||
            !online ||
            estimated ||
            (!savedBill && !upstreamAuto && !hasDraft)
          }
          warning={
            savedBill
              ? `放弃「${cycle.name}」已确认的账单依据，改按本地消费比例分摊？周期成本保持 ${money(cycle.cost_fen)}。`
              : undefined
          }
          onConfirm={() => changeSource("manual")}
        />
        {upstream && !upstreamAuto && (
          <button
            type="button"
            disabled={busy || !online || estimated}
            onClick={() => changeSource("upstream_feed")}
          >
            改按上游实扣比例
          </button>
        )}
      </div>
      <label className="settlement-field">
        <span>分摊方式</span>
        <select
          value={mode}
          disabled={busy}
          onChange={(e) => {
            setMode(e.target.value as BillMode);
            invalidate();
            if (startConfirmed && end) {
              if (bill.file) bill.queue("file");
              else if (cycle.bill_import_id) bill.queue("imported");
            }
          }}
        >
          <option value="proportional">比例分摊</option>
          <option value="matched_only">精准匹配</option>
        </select>
      </label>
      <CsvField
        file={bill.file}
        disabled={busy}
        onError={setError}
        onChange={(file) => {
          invalidate();
          setError("");
          bill.setFile(file);
          if (file && startConfirmed && end) bill.queue("file");
        }}
      />
      {!startConfirmed && (
        <p className="settle-notice">请先确认周期起点后再匹配账单</p>
      )}
      <div className="settlement-actions">
        <button
          type="button"
          disabled={busy || !ready || !bill.file}
          onClick={() => void bill.inspect("file")}
        >
          {bill.task === "preview" ? "匹配中…" : "账单预览"}
        </button>
        {!!cycle.bill_import_id && (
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
            {preview.file_name && <Fact label="文件">{preview.file_name}</Fact>}
            <Fact label="上游总扣费">{money(preview.cost_fen)}</Fact>
            <Fact label="本次计费">
              {money(preview.billable_cost_fen ?? preview.cost_fen)}
            </Fact>
            <Fact label="已匹配">
              {preview.matched_count} 条 · {billedMoney(preview.matched_amount)}
            </Fact>
            <Fact label={matchedOnly ? "未匹配不计费" : "未匹配"}>
              {preview.unmatched_count} 条 ·{" "}
              {billedMoney(preview.unmatched_amount)}
            </Fact>
            {!!preview.local_unmatched_count && (
              <Fact label="本地未列入账单">
                {preview.local_unmatched_count} 条
              </Fact>
            )}
            {!!preview.outside_count && (
              <Fact label="范围外（已自动排除）">
                {preview.outside_count} 条 ·{" "}
                {billedMoney(preview.outside_amount)}
              </Fact>
            )}
          </Facts>
          <FormError error={preview.coverage_warning || ""} />
          <AllocationRows allocations={preview.allocations} />
          {!preview.can_confirm && (
            <FormError error="请确认起点、消费覆盖及正金额计费依据" />
          )}
          <div className="settlement-actions">
            {(preview.unmatched_count > 0 || preview.outside_count > 0) && (
              <button
                type="button"
                disabled={busy || !online}
                onClick={() =>
                  void bill.exportRows(
                    unmatchedExportPath("cycle", cycle.id, preview.id),
                  )
                }
              >
                导出未匹配明细
              </button>
            )}
            <button type="button" disabled={busy} onClick={discard}>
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
            disabled={busy || !online || !preview.can_confirm}
            onClick={() => confirm(preview)}
          >
            {bill.task === "write"
              ? "确认中…"
              : matchedOnly
                ? "确认仅按匹配金额计费"
                : "确认替换成本"}
          </button>
        </section>
      )}
      <FormError error={bill.error} />
    </BillDisclosure>
  );
}
