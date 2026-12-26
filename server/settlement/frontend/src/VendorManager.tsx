import React, { memo, useEffect, useMemo, useRef, useState } from "react";
import { ApiError, api, errorMessage } from "./api";
import { amountPattern, costInput, date, fromInput, inputDate, money } from "./format";
import { Modal, Select } from "./Modal";
import { FormError } from "./ui";
import {
  currentPeriod,
  groupCandidates,
  type GroupAction,
} from "./VendorGroups";
import type { Account, Catalog, StartMode, Vendor, VendorPeriod } from "./types";

type MemberVersion = {
  cycle_id: number;
  version: number;
};

type EditingDraft = {
  vendorId?: number;
  vendorVersion?: number;
  periodId?: number;
  periodVersion?: number | null;
  memberVersions?: MemberVersion[];
  action: GroupAction;
};

type FormBaseline = {
  name: string;
  cost: string;
  creditor: number;
  start: string;
  mode: StartMode;
};

function buildDraft(
  v: Vendor,
  nextAction: Exclude<GroupAction, "create">,
  defaultCreditor: number,
  p?: VendorPeriod,
): { editing: EditingDraft; baseline: FormBaseline; originalStart: string } {
  const current = p || currentPeriod(v);
  const last = current || v.periods[0];
  const baseline: FormBaseline = {
    name: "",
    cost: costInput(last?.cost_fen ?? v.cost_fen),
    creditor: last?.creditor_id || v.creditor_id || defaultCreditor,
    start: inputDate(current?.start),
    mode: current?.start_mode || "exact",
  };
  let editing: EditingDraft;
  if (nextAction === "edit") {
    editing = {
      vendorId: v.id,
      vendorVersion: v.version,
      periodId: current?.id,
      periodVersion: current?.version,
      memberVersions: current?.members?.map((c) => ({
        cycle_id: c.id,
        version: c.version,
      })),
      action: "edit",
    };
  } else if (nextAction === "add") {
    editing = {
      vendorId: v.id,
      vendorVersion: v.version,
      periodId: current?.id,
      periodVersion: current?.end ? null : (current?.version ?? null),
      action: "add",
    };
  } else {
    editing = {
      vendorId: v.id,
      vendorVersion: v.version,
      periodId: v.periods[0]?.id,
      periodVersion: v.periods[0]?.version,
      action: "renew",
    };
  }
  return { editing, baseline, originalStart: current?.start || "" };
}

function draftSignature(d: EditingDraft, b: FormBaseline): string {
  return JSON.stringify({
    v: d.vendorVersion,
    pid: d.periodId,
    pv: d.periodVersion,
    m: d.memberVersions,
    cost: b.cost,
    creditor: b.creditor,
    start: b.start,
    mode: b.mode,
  });
}

export const VendorManager = memo(function VendorManager({
  vendors,
  accounts,
  catalog,
  close,
  refresh,
  initialVendorId,
  initialAction,
}: {
  vendors: Vendor[];
  accounts: Account[];
  catalog: Catalog;
  close: () => void;
  refresh: () => Promise<void>;
  initialVendorId?: number;
  initialAction?: GroupAction;
}) {
  const defaultCreditor = catalog.users[0]?.id || 0;
  const [initialState] = useState<{
    editing: EditingDraft | null;
    baseline: FormBaseline;
    originalStart: string;
  }>(() => {
    if (initialAction === "create") {
      return {
        editing: { action: "create" },
        baseline: {
          name: "",
          cost: costInput(0),
          creditor: defaultCreditor,
          start: inputDate(),
          mode: "exact",
        },
        originalStart: "",
      };
    }
    const initialVendor = vendors.find(
      (v) => v.id === initialVendorId && !v.archived_at,
    );
    if (initialAction && initialVendor) {
      return buildDraft(initialVendor, initialAction, defaultCreditor);
    }
    return {
      editing: null,
      baseline: {
        name: "",
        cost: costInput(0),
        creditor: defaultCreditor,
        start: inputDate(),
        mode: "exact",
      },
      originalStart: "",
    };
  });

  const [editing, setEditing] = useState<EditingDraft | null>(
    initialState.editing,
  );
  const baselineRef = useRef<FormBaseline>(initialState.baseline);
  const [name, setName] = useState(initialState.baseline.name);
  const [cost, setCost] = useState(initialState.baseline.cost);
  const [creditor, setCreditor] = useState(initialState.baseline.creditor);
  const [start, setStart] = useState(initialState.baseline.start);
  const [originalStart, setOriginalStart] = useState(
    initialState.originalStart,
  );
  const [mode, setMode] = useState<StartMode>(initialState.baseline.mode);
  const [selected, setSelected] = useState<number[]>([]);
  const [search, setSearch] = useState("");
  const [busy, setBusy] = useState(false);
  const busyRef = useRef(false);
  const [error, setError] = useState("");
  const [conflict, setConflict] = useState(false);
  const [reloadRequested, setReloadRequested] = useState(false);
  const [voidTarget, setVoidTarget] = useState<{
    vendorId: number;
    periodId: number;
    version: number;
  } | null>(null);
  const [archiveTarget, setArchiveTarget] = useState<{
    vendorId: number;
    version: number;
  } | null>(null);

  // Look up live vendor/period by ID for display and clean resync, while submitting
  // the draft's captured opening versions so concurrent edits never clobber silently.
  const editingVendor = useMemo(
    () =>
      editing?.vendorId != null
        ? vendors.find((v) => v.id === editing.vendorId)
        : undefined,
    [vendors, editing?.vendorId],
  );
  const period = useMemo(() => {
    if (!editingVendor) return undefined;
    if (editing?.action === "edit" && editing.periodId != null) {
      return editingVendor.periods.find((p) => p.id === editing.periodId);
    }
    return currentPeriod(editingVendor);
  }, [editingVendor, editing?.action, editing?.periodId]);
  const voidCandidate = useMemo(
    () =>
      voidTarget
        ? vendors
            .find((v) => v.id === voidTarget.vendorId)
            ?.periods.find((p) => p.id === voidTarget.periodId) || null
        : null,
    [vendors, voidTarget],
  );
  const archiveCandidate = useMemo(
    () =>
      archiveTarget
        ? vendors.find((v) => v.id === archiveTarget.vendorId) || null
        : null,
    [vendors, archiveTarget],
  );

  const action = editing?.action;
  const activeVendors = useMemo(
    () =>
      vendors.filter(
        (v) => !v.archived_at && (!initialVendorId || v.id === initialVendorId),
      ),
    [vendors, initialVendorId],
  );
  const selectedSet = useMemo(() => new Set(selected), [selected]);
  const accountById = useMemo(
    () => new Map(accounts.map((a) => [a.id, a])),
    [accounts],
  );
  const searchQuery = search.trim().toLowerCase();
  const available = useMemo(
    () =>
      groupCandidates(accounts).filter(
        (a) =>
          !searchQuery ||
          `${a.name} ${a.id}`.toLowerCase().includes(searchQuery),
      ),
    [accounts, searchQuery],
  );
  const allAvailableSelected =
    available.length > 0 && available.every((a) => selectedSet.has(a.id));

  const dirty = Boolean(
    editing &&
      (name !== baselineRef.current.name ||
        cost !== baselineRef.current.cost ||
        creditor !== baselineRef.current.creditor ||
        start !== baselineRef.current.start ||
        mode !== baselineRef.current.mode ||
        selected.length > 0),
  );

  const liveCreditorName =
    period?.creditor_name ||
    editingVendor?.periods[0]?.creditor_name ||
    editingVendor?.creditor_name;

  function applyDraft(
    v: Vendor,
    nextAction: Exclude<GroupAction, "create">,
    p?: VendorPeriod,
  ) {
    const next = buildDraft(v, nextAction, defaultCreditor, p);
    baselineRef.current = next.baseline;
    setEditing(next.editing);
    setName(next.baseline.name);
    setCost(next.baseline.cost);
    setCreditor(next.baseline.creditor);
    setOriginalStart(next.originalStart);
    setStart(next.baseline.start);
    setMode(next.baseline.mode);
    setSelected([]);
    setSearch("");
    setError("");
    setConflict(false);
    setReloadRequested(false);
  }

  function edit(
    v: Vendor,
    nextAction: Exclude<GroupAction, "create"> = "edit",
    p?: VendorPeriod,
  ) {
    applyDraft(v, nextAction, p);
  }

  function syncFromLive(force: boolean) {
    if (!editing || editing.action === "create") return;
    if (!editingVendor || editingVendor.archived_at) {
      if (force) {
        setEditing(null);
        setConflict(false);
        setReloadRequested(false);
        setError("账号组状态已变化，请刷新重试");
      }
      return;
    }
    if (editing.action === "edit" && (!period || period.status !== "open")) {
      if (force) {
        setEditing(null);
        setConflict(false);
        setReloadRequested(false);
        setError("当前没有开放账期，请使用整组续费入口");
      }
      return;
    }
    if (editing.action === "add" && !editingVendor.periods.length) {
      if (force) {
        setEditing(null);
        setConflict(false);
        setReloadRequested(false);
        setError("账号组状态已变化，请刷新重试");
      }
      return;
    }
    const hasOpenPeriod = editingVendor.periods.some(
      (item) => item.status === "open",
    );
    if (
      editing.action === "renew" &&
      (!editingVendor.periods[0] ||
        editingVendor.periods[0].status !== "settled" ||
        hasOpenPeriod)
    ) {
      if (force) {
        setEditing(null);
        setConflict(false);
        setReloadRequested(false);
        setError(
          hasOpenPeriod
            ? "账号组已有开放账期，请刷新重试"
            : "账号组状态已变化，请刷新重试",
        );
      }
      return;
    }
    const targetPeriod = editing.action === "edit" ? period : undefined;
    const live = buildDraft(
      editingVendor,
      editing.action,
      defaultCreditor,
      targetPeriod,
    );
    if (
      force ||
      draftSignature(live.editing, live.baseline) !==
        draftSignature(editing, baselineRef.current)
    ) {
      baselineRef.current = live.baseline;
      setEditing(live.editing);
      setCost(live.baseline.cost);
      setCreditor(live.baseline.creditor);
      setOriginalStart(live.originalStart);
      setStart(live.baseline.start);
      setMode(live.baseline.mode);
      if (force) {
        setSelected([]);
        setError("");
        setConflict(false);
        setReloadRequested(false);
      }
    }
  }

  // While the user has not made any local edits (and is not reviewing a conflict),
  // keep both the visible form inputs and opening draft versions synced with live polling.
  useEffect(() => {
    if (reloadRequested && !busy) {
      syncFromLive(true);
      return;
    }
    if (!dirty && !busy && !conflict) {
      syncFromLive(false);
    }
  }, [vendors, editingVendor, period, dirty, busy, conflict, reloadRequested]);

  async function reloadLatest() {
    if (busyRef.current || !editing || editing.action === "create") return;
    const liveValid = Boolean(
      editingVendor &&
        !editingVendor.archived_at &&
        (editing.action !== "edit" || (period && period.status === "open")) &&
        (editing.action !== "add" || editingVendor.periods.length > 0) &&
        (editing.action !== "renew" ||
          (editingVendor.periods[0]?.status === "settled" &&
            !editingVendor.periods.some((item) => item.status === "open"))),
    );
    if (!liveValid) {
      syncFromLive(true);
      return;
    }
    const live = buildDraft(
      editingVendor!,
      editing.action,
      defaultCreditor,
      editing.action === "edit" ? period : undefined,
    );
    if (
      draftSignature(live.editing, live.baseline) !==
      draftSignature(editing, baselineRef.current)
    ) {
      syncFromLive(true);
      return;
    }
    busyRef.current = true;
    setBusy(true);
    try {
      await refresh();
      setReloadRequested(true);
    } catch (e) {
      setError(errorMessage(e));
    } finally {
      busyRef.current = false;
      setBusy(false);
    }
  }

  async function save(e: React.FormEvent) {
    e.preventDefault();
    if (busyRef.current) return;
    if (action !== "add" && !amountPattern.test(cost)) {
      setError("金额最多保留两位小数");
      return;
    }
    if ((action === "create" || action === "add") && !selected.length) {
      setError("请选择待配置账号");
      return;
    }
    busyRef.current = true;
    setBusy(true);
    setError("");
    try {
      if (action === "create") {
        await api("/vendors", "POST", {
          name,
          cost,
          creditor_id: creditor,
          start: fromInput(start),
          start_mode: mode,
          account_ids: selected,
        });
      } else if (
        action === "add" &&
        editing?.vendorId != null &&
        editing.vendorVersion != null
      ) {
        await api(`/vendors/${editing.vendorId}/members`, "POST", {
          version: editing.vendorVersion,
          period_version: editing.periodVersion ?? null,
          account_ids: selected,
        });
      } else if (
        action === "renew" &&
        editing?.vendorId != null &&
        editing.vendorVersion != null &&
        editing.periodVersion != null
      ) {
        await api(`/vendors/${editing.vendorId}/renew`, "POST", {
          version: editing.vendorVersion,
          period_version: editing.periodVersion,
          cost,
          creditor_id: creditor,
        });
      } else if (
        action === "edit" &&
        editing?.periodId != null &&
        editing.periodVersion != null
      ) {
        await api(`/vendor-periods/${editing.periodId}`, "PATCH", {
          version: editing.periodVersion,
          cost,
          creditor_id: creditor,
          start:
            originalStart && start === inputDate(originalStart)
              ? originalStart
              : fromInput(start),
          start_mode: mode,
          members: editing.memberVersions,
        });
      } else {
        throw new Error(
          action === "edit"
            ? "当前没有开放账期，请使用整组续费入口"
            : "账号组状态已变化，请刷新重试",
        );
      }
      try {
        await refresh();
      } catch {
        // Mutation already succeeded; top-level refresh surfaced any reload error.
      }
      close();
    } catch (e) {
      setError(errorMessage(e));
      if (e instanceof ApiError && e.status === 409) {
        setConflict(true);
        try {
          await refresh();
        } catch {
          // Keep the conflict error visible; user can retry reloading explicitly.
        }
      }
    } finally {
      busyRef.current = false;
      setBusy(false);
    }
  }

  async function archive(vendorId: number, version: number) {
    if (busyRef.current) return;
    busyRef.current = true;
    setBusy(true);
    setError("");
    try {
      await api(`/vendors/${vendorId}/archive`, "POST", { version });
      try {
        await refresh();
      } catch {
        // Mutation already succeeded; top-level refresh surfaced any reload error.
      }
      setArchiveTarget(null);
      if (initialVendorId === vendorId) close();
    } catch (e) {
      setError(errorMessage(e));
      if (e instanceof ApiError && e.status === 409) {
        setArchiveTarget(null);
        try {
          await refresh();
        } catch {
          // Ignore refresh error on conflict recovery.
        }
      }
    } finally {
      busyRef.current = false;
      setBusy(false);
    }
  }

  async function voidPeriod(periodId: number, version: number) {
    if (busyRef.current) return;
    busyRef.current = true;
    setBusy(true);
    setError("");
    try {
      await api(`/vendor-periods/${periodId}/void`, "POST", { version });
      try {
        await refresh();
      } catch {
        // Mutation already succeeded; top-level refresh surfaced any reload error.
      }
      setVoidTarget(null);
    } catch (e) {
      setError(errorMessage(e));
      if (e instanceof ApiError && e.status === 409) {
        setVoidTarget(null);
        try {
          await refresh();
        } catch {
          // Ignore refresh error on conflict recovery.
        }
      }
    } finally {
      busyRef.current = false;
      setBusy(false);
    }
  }

  const title =
    action === "create"
      ? "新建账号组"
      : action === "add"
        ? "添加账号"
        : action === "renew"
          ? "整组续费"
          : action === "edit"
            ? "整组配置"
            : "账号组管理";

  return (
    <Modal title={title} wide busy={busy} dirty={dirty} close={close}>
      <div className="form">
        {!editing && <FormError error={error} />}
        {voidCandidate && voidTarget && (
          <section className="vendor-confirm-panel">
            <strong>作废 {voidCandidate.name} 的整组结算？</strong>
            <div className="row-actions">
              <button
                type="button"
                className="button"
                disabled={busy}
                onClick={() => setVoidTarget(null)}
              >
                取消
              </button>
              <button
                type="button"
                className="button danger"
                disabled={busy}
                onClick={() =>
                  void voidPeriod(voidTarget.periodId, voidTarget.version)
                }
              >
                确认整组作废
              </button>
            </div>
          </section>
        )}
        {archiveCandidate && archiveTarget && (
          <section className="vendor-confirm-panel">
            <strong>归档 {archiveCandidate.name}？</strong>
            <p>
              {archiveCandidate.current_members
                ?.filter((a) => !a.account_deleted)
                .map((a) => accountById.get(a.account_id)?.name || a.name)
                .join("、") || "无存续成员"}
            </p>
            <div className="row-actions">
              <button
                type="button"
                className="button"
                disabled={busy}
                onClick={() => setArchiveTarget(null)}
              >
                取消
              </button>
              <button
                type="button"
                className="button danger"
                disabled={busy}
                onClick={() =>
                  void archive(archiveTarget.vendorId, archiveTarget.version)
                }
              >
                确认归档
              </button>
            </div>
          </section>
        )}
        {!editing ? (
          <>
            {activeVendors.map((v) => {
              const p = currentPeriod(v);
              return (
                <section className="allocation" key={v.id}>
                  <div className="allocation-head">
                    <div>
                      <strong>{v.name}</strong>
                    </div>
                    <strong className="amount">
                      {money(
                        p?.cost_fen ?? v.periods[0]?.cost_fen ?? v.cost_fen,
                      )}
                    </strong>
                  </div>
                  <div className="row-actions">
                    {!!v.periods.length && (
                      <button
                        className="text-button"
                        onClick={() => edit(v, "add")}
                      >
                        添加账号
                      </button>
                    )}
                    {!v.periods.some((item) => item.status === "open") && (
                      <>
                        {!!v.periods.length && (
                          <button
                            className="text-button"
                            onClick={() => edit(v, "renew")}
                          >
                            整组续费
                          </button>
                        )}
                        <button
                          className="text-button"
                          disabled={busy}
                          onClick={() =>
                            setArchiveTarget({
                              vendorId: v.id,
                              version: v.version,
                            })
                          }
                        >
                          归档
                        </button>
                      </>
                    )}
                  </div>
                  {v.periods.map((item) => (
                    <div className="vendor-period-row" key={item.id}>
                      <span>
                        {date(item.start)} ·{" "}
                        {item.status === "open" ? "进行中" : "已结算"} ·{" "}
                        {money(item.cost_fen)}
                      </span>
                      {item.status === "open" ? (
                        <button
                          className="text-button"
                          onClick={() => edit(v, "edit", item)}
                        >
                          整组配置
                        </button>
                      ) : (
                        <button
                          className="text-button"
                          disabled={busy}
                          onClick={() =>
                            setVoidTarget({
                              vendorId: v.id,
                              periodId: item.id,
                              version: item.version,
                            })
                          }
                        >
                          整组作废
                        </button>
                      )}
                    </div>
                  ))}
                </section>
              );
            })}
            {!activeVendors.length && (
              <p className="field-hint">暂无可管理的账号组</p>
            )}
          </>
        ) : (
          <form onSubmit={save}>
            {action === "create" && (
              <label>
                账号组名称
                <input
                  required
                  maxLength={120}
                  value={name}
                  onChange={(e) => setName(e.target.value)}
                />
              </label>
            )}
            {editingVendor && (
              <strong className="vendor-edit-title">{editingVendor.name}</strong>
            )}
            {action !== "add" && (
              <div className="form-columns">
                <label>
                  {action === "renew"
                    ? "下期准确总成本（元）"
                    : "本期准确总成本（元）"}
                  <input
                    required
                    inputMode="decimal"
                    placeholder="0.00"
                    value={cost}
                    onChange={(e) => setCost(e.target.value)}
                    onBlur={() =>
                      amountPattern.test(cost) &&
                      setCost(Number(cost).toFixed(2))
                    }
                  />
                </label>
                <label>
                  统一垫付人
                  <Select
                    value={creditor}
                    onChange={(e) => setCreditor(Number(e.target.value))}
                  >
                    {creditor > 0 &&
                      !catalog.users.some((u) => u.id === creditor) && (
                        <option value={creditor}>
                          {liveCreditorName || `用户 #${creditor}`}（历史用户）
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
            {(action === "create" || action === "edit") && (
              <div className="form-columns">
                <label>
                  共同起点（北京时间）
                  <input
                    required
                    type="datetime-local"
                    step="1"
                    value={start}
                    onChange={(e) => setStart(e.target.value)}
                  />
                </label>
                <label>
                  起点方式
                  <Select
                    value={mode}
                    onChange={(e) => setMode(e.target.value as StartMode)}
                  >
                    <option value="exact">精确时间</option>
                    <option value="minute_estimate">按分钟估算</option>
                    {mode === "date_estimate" && (
                      <option value="date_estimate">按日期估算</option>
                    )}
                  </Select>
                </label>
              </div>
            )}
            {(action === "create" || action === "add") && (
              <fieldset className="member-picker">
                <legend className="picker-head">
                  <span>待配置账号 · 已选 {selected.length}</span>
                  {!!available.length && (
                    <span className="picker-actions">
                      <button
                        type="button"
                        className="text-button"
                        disabled={busy || allAvailableSelected}
                        onClick={() =>
                          setSelected((prev) => [
                            ...new Set([
                              ...prev,
                              ...available.map((a) => a.id),
                            ]),
                          ])
                        }
                      >
                        全选
                      </button>
                      <button
                        type="button"
                        className="text-button"
                        disabled={busy || !selected.length}
                        onClick={() => setSelected([])}
                      >
                        清空
                      </button>
                    </span>
                  )}
                </legend>
                <input
                  type="search"
                  aria-label="搜索待配置账号"
                  placeholder="搜索待配置账号"
                  value={search}
                  onChange={(e) => setSearch(e.target.value)}
                />
                <div className="group-candidate-list">
                  {available.map((a) => (
                    <label className="checkline" key={a.id}>
                      <input
                        type="checkbox"
                        checked={selectedSet.has(a.id)}
                        onChange={(e) =>
                          setSelected((prev) =>
                            e.target.checked
                              ? [...prev, a.id]
                              : prev.filter((id) => id !== a.id),
                          )
                        }
                      />
                      {a.name}
                    </label>
                  ))}
                  {!available.length && (
                    <p className="field-hint">暂无可选的待配置账号</p>
                  )}
                </div>
              </fieldset>
            )}
            {action === "add" && !period && (
              <p className="field-hint">
                新增成员从下一期生效，已结算账期保持不变。
              </p>
            )}
            {action === "edit" && (
              <div className="group-member-names">
                {period?.members?.map((c) => (
                  <span className="muted" key={c.id}>
                    {c.current_name || c.name}
                    {c.account_deleted ? " · 已删除，保留本期账务" : ""}
                  </span>
                ))}
              </div>
            )}
            <div className="modal-footer">
              <FormError error={error} />
              <footer>
                <button
                  type="button"
                  className="button"
                  disabled={busy}
                  onClick={close}
                >
                  取消
                </button>
                {conflict && action !== "create" && (
                  <button
                    type="button"
                    className="button"
                    disabled={busy}
                    onClick={() => void reloadLatest()}
                  >
                    加载最新配置
                  </button>
                )}
                <button className="button primary" disabled={busy}>
                  {busy
                    ? "保存中…"
                    : action === "renew"
                      ? "确认整组续费"
                      : "保存"}
                </button>
              </footer>
            </div>
          </form>
        )}
      </div>
    </Modal>
  );
});

export default VendorManager;
