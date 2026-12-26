import { memo, useEffect, useMemo, useRef, useState } from "react";
import { ChevronDown } from "./Icons";
import {
  api,
  ApiError,
  errorMessage,
  exportUnmatchedCsv,
  readCsvFile,
  setCycleCostSource,
  type CycleCostSource,
} from "./api";
import {
  amountPattern,
  billedMoney,
  costInput,
  fromInput,
  inputDate,
  money,
} from "./format";
import type {
  BillMode,
  BillPreview,
  Calculation,
  Catalog,
  Cycle,
  DeletionJob,
  VendorPeriod,
} from "./types";
import { useAutoPreview } from "./useAutoPreview";
import { VendorBillPanel } from "./VendorBillPanel";
import { Modal, Select } from "./Modal";
import {
  Allocation,
  AllocationRows,
  FormError,
  upstreamBlockingMessage,
} from "./ui";
import { StartConfirmation } from "./StartConfirmation";

function BillAllocation({
  cycle,
  preview,
}: {
  cycle: Cycle;
  preview: BillPreview;
}) {
  return (
    <section className="allocation bill-allocation">
      <div className="allocation-head">
        <div>
          <strong>{cycle.name}</strong>
          <span>上游账单分摊</span>
        </div>
        <strong className="amount">
          {money(preview.billable_cost_fen ?? preview.cost_fen)}
        </strong>
      </div>
      <AllocationRows allocations={preview.allocations} />
    </section>
  );
}

function BillImportPanel({
  cycle,
  calculation,
  end,
  onConfirmed,
  onDraftChange,
}: {
  cycle: Cycle;
  calculation?: Calculation;
  end: string;
  onConfirmed: () => Promise<void>;
  onDraftChange?: (dirty: boolean) => void;
}) {
  const [csv, setCsv] = useState("");
  const [fileName, setFileName] = useState("");
  const [preview, setPreview] = useState<BillPreview | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const effectiveCycle =
    calculation && calculation.cycle.version >= cycle.version
      ? calculation.cycle
      : cycle;
  const startConfirmed = calculation
    ? calculation.start_confirmed !== false
    : effectiveCycle.start_confirmed !== false;
  const csvBasis =
    effectiveCycle.cost_source === "upstream_bill" ||
    effectiveCycle.cost_source === "manual_bill";
  // A saved CSV bill takes precedence; the upstream-feed toggle only applies to cycles without one.
  const upstream =
    !csvBasis &&
    calculation &&
    effectiveCycle === calculation.cycle &&
    calculation.upstream?.available
      ? calculation.upstream
      : undefined;
  const upstreamAuto = upstream?.basis === "auto";
  const [open, setOpen] = useState(
    effectiveCycle.cost_source === "upstream_bill" ||
      effectiveCycle.cost_source === "manual_bill",
  );
  const [mode, setMode] = useState<BillMode>(
    effectiveCycle.bill_allocation_mode || "proportional",
  );
  const [committedMode, setCommittedMode] = useState<BillMode>(
    effectiveCycle.bill_allocation_mode || "proportional",
  );
  function invalidate() {
    if (confirming.current) return;
    ++requestVersion.current;
    setPreview(null);
    setBusy(false);
  }
  const requestVersion = useRef(0);
  const fileRead = useRef(0);
  const confirming = useRef(false);
  const mounted = useRef(true);
  const csvInput = useRef<HTMLInputElement>(null);
  const draftCallback = useRef(onDraftChange);
  draftCallback.current = onDraftChange;
  const hasDraft =
    preview !== null ||
    csv.trim() !== "" ||
    (!!effectiveCycle.bill_import_id && mode !== committedMode);
  useEffect(() => {
    draftCallback.current?.(hasDraft);
  }, [hasDraft]);
  useEffect(() => () => draftCallback.current?.(false), []);

  useEffect(() => {
    const nextMode = effectiveCycle.bill_allocation_mode || "proportional";
    setMode(nextMode);
    setCommittedMode(nextMode);
    if (
      effectiveCycle.cost_source === "upstream_bill" ||
      effectiveCycle.cost_source === "manual_bill"
    ) {
      setOpen(true);
    }
  }, [
    effectiveCycle.id,
    effectiveCycle.bill_allocation_mode,
    effectiveCycle.cost_source,
  ]);

  useEffect(() => {
    if (confirming.current) return;
    ++requestVersion.current;
    setPreview(null);
    setBusy(false);
    setError("");
  }, [end, effectiveCycle.id, effectiveCycle.version]);

  useEffect(() => {
    mounted.current = true;
    return () => {
      mounted.current = false;
      ++requestVersion.current;
      ++fileRead.current;
    };
  }, []);

  async function inspect(
    useExisting = false,
    selectedMode = mode,
    override?: { csv: string; fileName: string },
  ) {
    if (confirming.current) return;
    if (!startConfirmed) {
      setError("请先确认周期起点后再匹配账单");
      return;
    }
    if (!end) {
      setError("请填写有效的结束时间");
      return;
    }
    const nextCsv = override ? override.csv : csv;
    const nextFileName = override ? override.fileName : fileName;
    if (!useExisting && !nextCsv.trim()) {
      setError("请选择 CSV 文件");
      return;
    }
    setBusy(true);
    setError("");
    const token = ++requestVersion.current;
    try {
      const result = await api<BillPreview>(
        `/cycles/${effectiveCycle.id}/bill-previews`,
        "POST",
        {
          version: effectiveCycle.version,
          end,
          allocation_mode: selectedMode,
          ...(useExisting
            ? { import_id: effectiveCycle.bill_import_id }
            : { csv: nextCsv, file_name: nextFileName || "usage.csv" }),
        },
      );
      if (token !== requestVersion.current) return;
      setPreview(result);
    } catch (e) {
      if (token !== requestVersion.current) return;
      setError((e as Error).message);
      setPreview(null);
    } finally {
      if (token === requestVersion.current) setBusy(false);
    }
  }

  async function confirm() {
    if (!preview || !preview.can_confirm || confirming.current) return;
    ++requestVersion.current;
    confirming.current = true;
    setBusy(true);
    setError("");
    try {
      await api(`/cycles/${effectiveCycle.id}/bill-confirm`, "POST", {
        version: effectiveCycle.version,
        preview_id: preview.id,
      });
      if (!mounted.current) return;
      setCommittedMode(mode);
      setCsv("");
      setFileName("");
      if (csvInput.current) csvInput.current.value = "";
      setPreview(null);
      await onConfirmed();
    } catch (e) {
      if (mounted.current) {
        if (e instanceof ApiError && (e.status === 404 || e.status === 409)) {
          setPreview(null);
        }
        setError((e as Error).message);
      }
    } finally {
      confirming.current = false;
      if (mounted.current) setBusy(false);
    }
  }

  async function switchCostSource(costSource: CycleCostSource) {
    if (confirming.current) return;
    invalidate();
    ++fileRead.current;
    if (costSource === "manual" && !csvBasis && !upstreamAuto) {
      setCsv("");
      setFileName("");
      if (csvInput.current) csvInput.current.value = "";
      setMode(committedMode);
      setError("");
      return;
    }
    ++requestVersion.current;
    confirming.current = true;
    setBusy(true);
    setError("");
    try {
      await setCycleCostSource(effectiveCycle, costSource);
      if (!mounted.current) return;
      setCsv("");
      setFileName("");
      if (csvInput.current) csvInput.current.value = "";
      setMode("proportional");
      setCommittedMode("proportional");
      await onConfirmed();
    } catch (e) {
      if (mounted.current) setError((e as Error).message);
    } finally {
      confirming.current = false;
      if (mounted.current) setBusy(false);
    }
  }

  return (
    <details
      className="bill-import"
      open={open}
      onToggle={(e) => setOpen(e.currentTarget.open)}
    >
      <summary className="bill-import-summary">
        <div>
          <strong>上游账单（可选）</strong>
          <span>
            {effectiveCycle.name} ·{" "}
            {effectiveCycle.cost_source === "upstream_bill"
              ? "替换账单"
              : upstream
                ? upstreamAuto
                  ? `按${upstream.label}比例分摊`
                  : "已改按本地消费比例分摊"
                : "默认按本地消费分摊"}
          </span>
        </div>
        <ChevronDown size={16} />
      </summary>
      <div className="start-actions">
        <button
          type="button"
          className="button"
          disabled={
            busy ||
            effectiveCycle.cost_kind === "estimated" ||
            (!csvBasis && !upstreamAuto && !hasDraft)
          }
          onClick={() => void switchCostSource("manual")}
        >
          按本地消费比例分摊
        </button>
        {upstream && !upstreamAuto && (
          <button
            type="button"
            className="button"
            disabled={busy || effectiveCycle.cost_kind === "estimated"}
            onClick={() => void switchCostSource("upstream_feed")}
          >
            改按上游实扣比例
          </button>
        )}
      </div>
      <label>
        分摊方式
        <Select
          value={mode}
          disabled={busy}
          onChange={(e) => {
            const next = e.target.value as BillMode;
            const hasSource = !!csv.trim() || !!effectiveCycle.bill_import_id;
            setMode(next);
            invalidate();
            if (hasSource) void inspect(!csv.trim(), next);
          }}
        >
          <option value="proportional">比例分摊</option>
          <option value="matched_only">精准匹配</option>
        </Select>
      </label>
      <label>
        CSV 文件
        <input
          ref={csvInput}
          type="file"
          accept=".csv,text/csv"
          disabled={busy}
          onChange={async (e) => {
            const result = await readCsvFile(
              e.target.files?.[0],
              fileRead,
              invalidate,
            );
            if (result.status === "empty") {
              setFileName("");
              setCsv("");
            } else if (result.status === "too_large") {
              setError(result.error);
            } else if (result.status === "ok") {
              setFileName(result.name);
              setCsv(result.content);
              if (startConfirmed && end) {
                void inspect(false, mode, {
                  csv: result.content,
                  fileName: result.name,
                });
              }
            }
          }}
        />
      </label>
      <div className="start-actions">
        <button
          type="button"
          className="button"
          disabled={busy || !startConfirmed || !csv.trim() || !end}
          onClick={() => void inspect()}
        >
          {busy && !preview ? "匹配中…" : "账单预览"}
        </button>
        {!!effectiveCycle.bill_import_id && (
          <button
            type="button"
            className="button"
            disabled={busy || !startConfirmed}
            onClick={() => void inspect(true)}
          >
            沿用已导入账单
          </button>
        )}
      </div>
      {preview && (
        <div className="bill-stats">
          {preview.file_name && (
            <div>
              <span>文件</span>
              <b>{preview.file_name}</b>
            </div>
          )}
          <div>
            <span>上游总扣费</span>
            <b>{money(preview.cost_fen)}</b>
          </div>
          <div>
            <span>本次计费</span>
            <b>{money(preview.billable_cost_fen ?? preview.cost_fen)}</b>
          </div>
          <div>
            <span>已匹配</span>
            <b>
              {preview.matched_count} 条 · {billedMoney(preview.matched_amount)}
            </b>
          </div>
          <div>
            <span>
              {preview.allocation_mode === "matched_only"
                ? "未匹配不计费"
                : "未匹配"}
            </span>
            <b>
              {preview.unmatched_count} 条 ·{" "}
              {billedMoney(preview.unmatched_amount)}
            </b>
          </div>
          {preview.coverage_warning && (
            <FormError error={preview.coverage_warning} />
          )}
          {!!preview.local_unmatched_count && (
            <div>
              <span>本地未列入账单</span>
              <b>{preview.local_unmatched_count} 条</b>
            </div>
          )}
          {!!preview.outside_count && (
            <div>
              <span>范围外（已自动排除）</span>
              <b>
                {preview.outside_count} 条 ·{" "}
                {billedMoney(preview.outside_amount)}
              </b>
            </div>
          )}
          {(preview.unmatched_count > 0 || preview.outside_count > 0) && (
            <button
              type="button"
              className="text-button"
              disabled={busy}
              onClick={() =>
                void exportUnmatchedCsv(
                  `/cycles/${effectiveCycle.id}/bill-previews/${preview.id}/unmatched.csv`,
                  "未匹配账单.csv",
                  requestVersion,
                  setBusy,
                  setError,
                )
              }
            >
              导出未匹配明细
            </button>
          )}
          <BillAllocation cycle={effectiveCycle} preview={preview} />
          {!preview.can_confirm && (
            <FormError error="请确认起点、消费覆盖及正金额计费依据" />
          )}
          <button
            type="button"
            className="button primary"
            disabled={busy || !preview.can_confirm}
            onClick={confirm}
          >
            {busy
              ? "确认中…"
              : preview.allocation_mode === "matched_only"
                ? "确认仅按匹配金额计费"
                : "确认替换成本"}
          </button>
        </div>
      )}
      <FormError error={error} />
    </details>
  );
}

type SettlementPayload = {
  preview_id: string;
  renewals: {
    cycle_id: number;
    cost: string;
    creditor_id: number;
  }[];
  delete_cycle_ids?: number[];
  vendor_renewals?: {
    period_id: number;
    version: number;
    cost: string;
    creditor_id: number;
  }[];
};

export const SettleForm = memo(function SettleForm({
  ids,
  expenseIds = [],
  expenseRevision = "",
  cycles = [],
  vendorPeriods = [],
  archivedVendorIds,
  catalog,
  done,
  close,
}: {
  ids: number[];
  expenseIds?: number[];
  expenseRevision?: string;
  cycles?: Cycle[];
  vendorPeriods?: VendorPeriod[];
  archivedVendorIds?: Set<number>;
  catalog: Catalog;
  done: (message?: string) => void;
  close: () => void;
}) {
  const idSet = useMemo(() => new Set(ids), [ids]);
  const [end, setEnd] = useState(() => {
    const initialIds = new Set(ids);
    const confirmedEnds = new Set<string>();
    for (const c of cycles) {
      const bound = c.bill_end || c.end;
      if (bound) confirmedEnds.add(bound);
    }
    for (const p of vendorPeriods) {
      const bound = p.bill_end || p.end;
      if (p.members?.some((m) => initialIds.has(m.id)) && bound) {
        confirmedEnds.add(bound);
      }
    }
    if (confirmedEnds.size === 1) {
      return inputDate([...confirmedEnds][0]);
    }
    return inputDate();
  });
  const [touched, setTouched] = useState(false);
  const [renew, setRenew] = useState<
    Record<number, { cost: string; creditor_id: number }>
  >({});
  const [vendorRenew, setVendorRenew] = useState<
    Record<number, { cost: string; creditor_id: number }>
  >({});
  const [deleteIds, setDeleteIds] = useState<number[]>([]);
  const [billDrafts, setBillDrafts] = useState<Record<string, boolean>>({});
  const hasBillDraft = Object.values(billDrafts).some(Boolean);
  const [pendingPayload, setPendingPayload] =
    useState<SettlementPayload | null>(null);
  const [busy, setBusy] = useState(false);
  const busyRef = useRef(false);
  const [error, setError] = useState("");
  // Set when the server rejected the preview as outdated; re-preview once the form is no longer busy.
  const [repreview, setRepreview] = useState(false);

  function markEdited() {
    setTouched(true);
    setPendingPayload(null);
    setError("");
  }

  const scopedVendorRevision = useMemo(
    () =>
      JSON.stringify(
        vendorPeriods
          .filter((p) => p.members?.some((m) => idSet.has(m.id)))
          .map((p) => [p.id, p.version]),
      ),
    [vendorPeriods, idSet],
  );

  const cycleRevision = useMemo(
    () => JSON.stringify(cycles.map((c) => [c.id, c.version])),
    [cycles],
  );

  const {
    preview,
    lastPreview: displayPreview,
    loading,
    error: previewError,
    refresh: inspect,
  } = useAutoPreview({
    ids,
    expenseIds,
    end,
    paused: busy,
    revision: cycleRevision + expenseRevision + scopedVendorRevision,
  });

  let cutoff = "";
  try {
    if (end) cutoff = fromInput(end);
  } catch {
    /* Date input may be incomplete. */
  }
  const deleteIdSet = useMemo(() => new Set(deleteIds), [deleteIds]);
  const catalogNameById = useMemo(
    () => new Map(catalog.accounts.map((a) => [a.id, a.name])),
    [catalog.accounts],
  );
  const cycleMap = useMemo(() => {
    const map = new Map<number, Cycle>();
    for (const cycle of cycles) map.set(cycle.id, cycle);
    for (const calculation of displayPreview?.cycles || []) {
      const current = map.get(calculation.cycle.id);
      if (!current || current.version <= calculation.cycle.version) {
        map.set(
          calculation.cycle.id,
          current?.account_deleted || calculation.cycle.account_deleted != null
            ? {
                ...calculation.cycle,
                account_deleted:
                  Boolean(calculation.cycle.account_deleted) ||
                  Boolean(current?.account_deleted),
              }
            : calculation.cycle,
        );
      }
    }
    for (const [id, cycle] of map) {
      const name = catalogNameById.get(cycle.account_id);
      if (name) map.set(id, { ...cycle, name });
    }
    return map;
  }, [cycles, displayPreview?.cycles, catalogNameById]);
  const allCycles = useMemo(() => [...cycleMap.values()], [cycleMap]);
  const billCycles = useMemo(
    () => allCycles.filter((c) => !c.vendor_period_id),
    [allCycles],
  );
  const cyclesByVendorPeriod = useMemo(() => {
    const map = new Map<number, Cycle[]>();
    for (const c of allCycles) {
      if (c.vendor_period_id) {
        let bucket = map.get(c.vendor_period_id);
        if (!bucket) {
          bucket = [];
          map.set(c.vendor_period_id, bucket);
        }
        bucket.push(c);
      }
    }
    return map;
  }, [allCycles]);
  const groups = useMemo(() => {
    const groupMap = new Map(
      vendorPeriods
        .filter((p) => p.members?.some((c) => idSet.has(c.id)))
        .map((p) => [p.id, p]),
    );
    for (const c of displayPreview?.cycles || []) {
      if (
        c.vendor_period &&
        (!groupMap.has(c.vendor_period.id) ||
          groupMap.get(c.vendor_period.id)!.version <= c.vendor_period.version)
      ) {
        groupMap.set(c.vendor_period.id, c.vendor_period);
      }
    }
    return [...groupMap.values()];
  }, [vendorPeriods, idSet, displayPreview?.cycles]);
  const canRenewGroup = (g: VendorPeriod) =>
    !archivedVendorIds?.has(g.vendor_id) &&
    !vendorPeriods.some((p) => p.vendor_id === g.vendor_id && p.id > g.id);
  const calculations = useMemo(
    () =>
      new Map(
        (preview?.cycles || []).map((calculation) => [
          calculation.cycle.id,
          calculation,
        ]),
      ),
    [preview?.cycles],
  );
  const unconfirmedStarts = useMemo(
    () =>
      (displayPreview?.cycles || []).filter(
        (c) =>
          !c.cycle.vendor_period_id &&
          !c.start_confirmed &&
          (c.start_mode === "date_estimate" ||
            c.start_mode === "minute_estimate"),
      ),
    [displayPreview?.cycles],
  );
  const batchTotal = useMemo(() => {
    const itemCount = ids.length + expenseIds.length;
    if (itemCount <= 1 || !displayPreview) return null;
    const hasPending = displayPreview.cycles.some((c) => c.allocation_pending);
    const cycleSum = displayPreview.cycles.reduce(
      (sum, c) => sum + (c.bill?.billable_cost_fen ?? c.cycle.cost_fen ?? 0),
      0,
    );
    const expenseSum = (displayPreview.expenses || []).reduce(
      (sum, e) => sum + e.expense.cost_fen,
      0,
    );
    return {
      count: itemCount,
      pending: hasPending,
      totalFen: cycleSum + expenseSum,
    };
  }, [ids.length, expenseIds.length, displayPreview]);

  async function handleSubConfirmed() {
    setPendingPayload(null);
    setError("");
    await inspect();
  }

  useEffect(() => {
    if (!repreview || busy) return;
    setRepreview(false);
    void inspect();
  }, [repreview, busy]);

  async function settle() {
    if (busyRef.current || repreview) return;
    if (hasBillDraft) {
      setError("请先预览并确认已修改的计费依据");
      return;
    }
    if ((!preview || loading) && !pendingPayload) return;
    if (
      !pendingPayload &&
      preview &&
      preview.cycles.some((c) => c.can_settle === false)
    ) {
      setError("请先确认起点、成本或账单");
      return;
    }
    if (
      !pendingPayload &&
      preview &&
      Date.parse(preview.expires_at) <= Date.now()
    ) {
      await inspect();
      return;
    }
    const activeRenewals = Object.entries(renew).filter(([id]) => {
      const c = cycleMap.get(Number(id));
      return !c?.vendor_period_id && !c?.account_deleted;
    });
    const activeVendorRenewals = groups.filter(
      (g) => vendorRenew[g.id] && canRenewGroup(g),
    );
    const activeDeleteIds = deleteIds.filter(
      (id) => !cycleMap.get(id)?.account_deleted,
    );
    if (
      !pendingPayload &&
      [
        ...activeRenewals.map(([, x]) => x),
        ...activeVendorRenewals.map((g) => vendorRenew[g.id]),
      ].some((x) => !amountPattern.test(x.cost))
    ) {
      setError("续期成本最多保留两位小数");
      return;
    }
    if (
      !pendingPayload &&
      activeVendorRenewals.some(
        (g) =>
          !(cyclesByVendorPeriod.get(g.id) || []).some(
            (c) => !c.account_deleted && !deleteIdSet.has(c.id),
          ),
      )
    ) {
      setError("没有可续费成员，请取消整组续费");
      return;
    }
    busyRef.current = true;
    setBusy(true);
    setError("");
    try {
      const payload: SettlementPayload = pendingPayload || {
        preview_id: preview!.id,
        renewals: activeRenewals.map(([id, r]) => ({
          cycle_id: Number(id),
          ...r,
        })),
        ...(groups.length
          ? {
              vendor_renewals: activeVendorRenewals.map((g) => ({
                period_id: g.id,
                version: g.version,
                cost: vendorRenew[g.id]?.cost ?? costInput(g.cost_fen),
                creditor_id: vendorRenew[g.id]?.creditor_id ?? g.creditor_id,
              })),
            }
          : {}),
        ...(activeDeleteIds.length ? { delete_cycle_ids: activeDeleteIds } : {}),
      };
      setPendingPayload(payload);
      const result = await api<{ deletions?: DeletionJob[] }>(
        "/settlements",
        "POST",
        payload,
      );
      setPendingPayload(null);
      done(
        result.deletions?.some((j) =>
          ["failed", "verify", "cancelled"].includes(j.status),
        )
          ? "已出单，删除未完成。请在管理视图中查看。"
          : result.deletions?.some((j) => j.status !== "done")
            ? "已出单，正在删除账号"
            : result.deletions?.length
              ? "已出单并删除账号"
              : undefined,
      );
    } catch (e) {
      const conflict = e instanceof ApiError && e.status === 409;
      setError(
        conflict
          ? `${errorMessage(e)}（已自动重新核算，请核对后再次确认）`
          : errorMessage(e),
      );
      if (e instanceof ApiError && e.status < 500) {
        setPendingPayload(null);
      }
      // The preview id is spent: a conflict means its basis changed (e.g. an upstream refund).
      if (conflict) setRepreview(true);
    } finally {
      busyRef.current = false;
      setBusy(false);
    }
  }

  return (
    <Modal
      title={`结算预览 · ${ids.length + expenseIds.length} 项`}
      wide
      busy={busy}
      dirty={touched || hasBillDraft}
      close={() => !busy && close()}
    >
      <div className="form">
        {previewError && (
          <div className="start-actions">
            <FormError error={previewError} />
            <button
              type="button"
              className="button"
              disabled={busy}
              onClick={() => void inspect()}
            >
              重试
            </button>
          </div>
        )}
        {loading && (
          <p className="preview-progress" role="status">
            正在核算分摊…
          </p>
        )}
        {ids.length > 0 && (
          <div className="end-picker">
            <label>
              结束时间（北京时间）
              <input
                type="datetime-local"
                step="1"
                value={end}
                disabled={busy}
                onChange={(e) => {
                  markEdited();
                  setEnd(e.target.value);
                }}
              />
            </label>
          </div>
        )}
        <fieldset className="settlement-fields" disabled={busy}>
          {unconfirmedStarts.map((c) => (
            <div key={`start-${c.cycle.id}`}>
              <strong>
                {cycleMap.get(c.cycle.id)?.name || c.cycle.name} · 确认周期起点
              </strong>
              <StartConfirmation
                calculation={c}
                onConfirmed={handleSubConfirmed}
              />
            </div>
          ))}
          {groups.map((g) => {
            const groupCycles = cyclesByVendorPeriod.get(g.id) || [];
            const liveCycles = groupCycles.filter((c) => !c.account_deleted);
            const allGroupDeleted =
              liveCycles.length > 0 &&
              liveCycles.every((c) => deleteIdSet.has(c.id));
            return (
              <div key={g.id}>
                <VendorBillPanel
                  onDraftChange={(dirty) =>
                    setBillDrafts((prev) => ({
                      ...prev,
                      [`group-${g.id}`]: dirty,
                    }))
                  }
                  period={g}
                  cycles={groupCycles}
                  end={g.end || groupCycles.find((c) => c.end)?.end || cutoff}
                  onConfirmed={handleSubConfirmed}
                />
                <div className="group-post-actions">
                  {canRenewGroup(g) && (
                    <label className="checkline renewal">
                      <input
                        type="checkbox"
                        checked={!!vendorRenew[g.id]}
                        onChange={(e) => {
                          markEdited();
                          if (e.target.checked) {
                            setVendorRenew((prev) => ({
                              ...prev,
                              [g.id]: {
                                cost: costInput(g.cost_fen),
                                creditor_id: g.creditor_id,
                              },
                            }));
                            if (allGroupDeleted) {
                              const groupIdSet = new Set(
                                liveCycles.map((c) => c.id),
                              );
                              setDeleteIds((prev) =>
                                prev.filter((id) => !groupIdSet.has(id)),
                              );
                            }
                          } else {
                            setVendorRenew((prev) => {
                              const next = { ...prev };
                              delete next[g.id];
                              return next;
                            });
                          }
                        }}
                      />
                      结算后整组续费
                    </label>
                  )}
                  {liveCycles.length > 0 ? (
                    <label className="checkline deletion-option">
                      <input
                        type="checkbox"
                        checked={allGroupDeleted}
                        onChange={(e) => {
                          markEdited();
                          const liveIds = liveCycles.map((c) => c.id);
                          const groupAllSet = new Set(
                            groupCycles.map((c) => c.id),
                          );
                          if (e.target.checked) {
                            setDeleteIds((prev) => [
                              ...new Set([...prev, ...liveIds]),
                            ]);
                            setVendorRenew((prev) => {
                              const next = { ...prev };
                              delete next[g.id];
                              return next;
                            });
                          } else {
                            setDeleteIds((prev) =>
                              prev.filter((id) => !groupAllSet.has(id)),
                            );
                          }
                        }}
                      />
                      出单后删除整组账号
                    </label>
                  ) : (
                    <span className="muted deletion-status">
                      组内账号主站均已删除
                    </span>
                  )}
                </div>
                {vendorRenew[g.id] && canRenewGroup(g) && (
                  <div className="form-columns vendor-renewal">
                    <label>
                      下期组成本（元）
                      <input
                        inputMode="decimal"
                        placeholder="0.00"
                        value={vendorRenew[g.id]?.cost ?? costInput(g.cost_fen)}
                        onChange={(e) => {
                          markEdited();
                          setVendorRenew((prev) => ({
                            ...prev,
                            [g.id]: {
                              creditor_id:
                                prev[g.id]?.creditor_id ?? g.creditor_id,
                              cost: e.target.value,
                            },
                          }));
                        }}
                        onBlur={() => {
                          const raw =
                            vendorRenew[g.id]?.cost ?? costInput(g.cost_fen);
                          if (amountPattern.test(raw)) {
                            setVendorRenew((prev) => ({
                              ...prev,
                              [g.id]: {
                                creditor_id:
                                  prev[g.id]?.creditor_id ?? g.creditor_id,
                                cost: Number(raw).toFixed(2),
                              },
                            }));
                          }
                        }}
                      />
                    </label>
                    <label>
                      下期统一垫付人
                      <Select
                        value={vendorRenew[g.id]?.creditor_id ?? g.creditor_id}
                        onChange={(e) => {
                          markEdited();
                          setVendorRenew((prev) => ({
                            ...prev,
                            [g.id]: {
                              cost: prev[g.id]?.cost ?? costInput(g.cost_fen),
                              creditor_id: Number(e.target.value),
                            },
                          }));
                        }}
                      >
                        {!catalog.users.some(
                          (u) =>
                            u.id ===
                            (vendorRenew[g.id]?.creditor_id ?? g.creditor_id),
                        ) && (
                          <option
                            value={
                              vendorRenew[g.id]?.creditor_id ?? g.creditor_id
                            }
                          >
                            {g.creditor_name ||
                              `用户 #${vendorRenew[g.id]?.creditor_id ?? g.creditor_id}`}
                            （历史用户）
                          </option>
                        )}
                        {catalog.users.map((u) => (
                          <option key={u.id} value={u.id}>
                            {u.name}
                          </option>
                        ))}
                      </Select>
                    </label>
                  </div>
                )}
              </div>
            );
          })}
          {!!billCycles.length && (
            <div className="bill-import-list">
              {billCycles.map((cycle) => (
                <BillImportPanel
                  key={cycle.id}
                  onDraftChange={(dirty) =>
                    setBillDrafts((prev) => ({
                      ...prev,
                      [`cycle-${cycle.id}`]: dirty,
                    }))
                  }
                  cycle={cycle}
                  calculation={calculations.get(cycle.id)}
                  end={cycle.end || cutoff}
                  onConfirmed={handleSubConfirmed}
                />
              ))}
            </div>
          )}
          {displayPreview?.cycles.map((c) => {
            const mergedCycle = cycleMap.get(c.cycle.id);
            const isDeleted = Boolean(
              mergedCycle?.account_deleted || c.cycle.account_deleted,
            );
            const upstreamBlock =
              !c.bill && !c.vendor_period
                ? upstreamBlockingMessage(c.upstream)
                : null;
            return (
              <div key={c.cycle.id}>
                <Allocation
                  busy={loading}
                  value={{
                    ...c,
                    cycle: {
                      ...c.cycle,
                      name: mergedCycle?.name || c.cycle.name,
                    },
                  }}
                />
                {c.start_warning &&
                  (c.start_confirmed !== false ||
                    c.data_quality === "incomplete") && (
                    <FormError error={c.start_warning} />
                  )}
                {upstreamBlock ? (
                  <div className="start-actions upstream-refresh">
                    <FormError error={c.cost_warning || upstreamBlock} />
                    <button
                      type="button"
                      className="button"
                      disabled={busy || loading}
                      onClick={() => void inspect()}
                    >
                      重新抓取并核算
                    </button>
                  </div>
                ) : (
                  c.cost_warning && <FormError error={c.cost_warning} />
                )}
                {isDeleted ? (
                  <p className="muted deletion-status">主站已删除</p>
                ) : (
                  <div className="cycle-post-actions">
                    {!c.cycle.vendor_period_id && (
                      <label className="checkline renewal">
                        <input
                          type="checkbox"
                          checked={!!renew[c.cycle.id]}
                          onChange={(e) => {
                            markEdited();
                            if (e.target.checked) {
                              setRenew((prev) => ({
                                ...prev,
                                [c.cycle.id]: {
                                  cost: costInput(c.cycle.cost_fen),
                                  creditor_id: c.cycle.creditor_id,
                                },
                              }));
                              setDeleteIds((prev) =>
                                prev.filter((id) => id !== c.cycle.id),
                              );
                            } else {
                              setRenew((prev) => {
                                const next = { ...prev };
                                delete next[c.cycle.id];
                                return next;
                              });
                            }
                          }}
                        />
                        结算后续期
                      </label>
                    )}
                    <label className="checkline deletion-option">
                      <input
                        type="checkbox"
                        checked={deleteIdSet.has(c.cycle.id)}
                        onChange={(e) => {
                          markEdited();
                          if (e.target.checked) {
                            setDeleteIds((prev) => [
                              ...new Set([...prev, c.cycle.id]),
                            ]);
                            if (!c.cycle.vendor_period_id) {
                              setRenew((prev) => {
                                const next = { ...prev };
                                delete next[c.cycle.id];
                                return next;
                              });
                            } else {
                              const pid = c.cycle.vendor_period_id;
                              const peers = (
                                cyclesByVendorPeriod.get(pid) || []
                              ).filter((m) => !m.account_deleted);
                              const nextDeleted = new Set([
                                ...deleteIds,
                                c.cycle.id,
                              ]);
                              if (
                                peers.length > 0 &&
                                peers.every((m) => nextDeleted.has(m.id))
                              ) {
                                setVendorRenew((prev) => {
                                  const next = { ...prev };
                                  delete next[pid];
                                  return next;
                                });
                              }
                            }
                          } else {
                            setDeleteIds((prev) =>
                              prev.filter((id) => id !== c.cycle.id),
                            );
                          }
                        }}
                      />
                      出单后删除账号
                    </label>
                  </div>
                )}
                {!isDeleted && renew[c.cycle.id] && !c.cycle.vendor_period_id && (
                  <div className="form-columns">
                    <label>
                      新周期成本（元）
                      <input
                        inputMode="decimal"
                        placeholder="0.00"
                        value={renew[c.cycle.id].cost}
                        onChange={(e) => {
                          const val = e.target.value;
                          markEdited();
                          setRenew((prev) => ({
                            ...prev,
                            [c.cycle.id]: {
                              ...prev[c.cycle.id],
                              cost: val,
                            },
                          }));
                        }}
                        onBlur={() => {
                          const raw = renew[c.cycle.id]?.cost;
                          if (raw && amountPattern.test(raw)) {
                            setRenew((prev) => ({
                              ...prev,
                              [c.cycle.id]: {
                                ...prev[c.cycle.id],
                                cost: Number(raw).toFixed(2),
                              },
                            }));
                          }
                        }}
                      />
                    </label>
                    <label>
                      垫付人
                      <Select
                        value={renew[c.cycle.id].creditor_id}
                        onChange={(e) => {
                          const cid = Number(e.target.value);
                          markEdited();
                          setRenew((prev) => ({
                            ...prev,
                            [c.cycle.id]: {
                              ...prev[c.cycle.id],
                              creditor_id: cid,
                            },
                          }));
                        }}
                      >
                        {!catalog.users.some(
                          (u) => u.id === renew[c.cycle.id].creditor_id,
                        ) && (
                          <option value={renew[c.cycle.id].creditor_id}>
                            {c.cycle.creditor_name ||
                              `用户 #${renew[c.cycle.id].creditor_id}`}
                            （历史用户）
                          </option>
                        )}
                        {catalog.users.map((u) => (
                          <option key={u.id} value={u.id}>
                            {u.name}
                          </option>
                        ))}
                      </Select>
                    </label>
                  </div>
                )}
              </div>
            );
          })}
          {displayPreview?.expenses?.map((expense) => (
            <div key={expense.expense.id}>
              <Allocation busy={loading} value={expense} />
            </div>
          ))}
        </fieldset>
        <div className="modal-footer">
          <FormError error={error} />
          {batchTotal && (
            <div className="settle-total-bar">
              <span>本次合计 · {batchTotal.count} 项</span>
              <strong className="amount">
                {batchTotal.pending
                  ? "含待拆分项"
                  : money(batchTotal.totalFen)}
              </strong>
            </div>
          )}
          <footer>
            <button
              type="button"
              className="button"
              disabled={busy}
              onClick={close}
            >
              取消
            </button>
            <button
              type="button"
              className="button primary"
              disabled={
                hasBillDraft ||
                busy ||
                repreview ||
                (!pendingPayload &&
                  (loading ||
                    !preview ||
                    preview.cycles.some((c) => c.can_settle === false)))
              }
              onClick={settle}
            >
              {busy ? "结算中…" : pendingPayload ? "重试结算" : "确认结算"}
            </button>
          </footer>
        </div>
      </div>
    </Modal>
  );
});

export default SettleForm;
