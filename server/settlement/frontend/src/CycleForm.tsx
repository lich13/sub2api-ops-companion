import React, { useRef, useState } from "react";
import { api, errorMessage } from "./api";
import {
  amountPattern,
  costInput,
  date,
  fromInput,
  inputDate,
} from "./format";
import { Modal, Select } from "./Modal";
import { FormError } from "./ui";
import type { Account, Catalog, Cycle, StartMode } from "./types";

export function CycleForm({
  account,
  cycle,
  upgrade = false,
  catalog,
  done,
  close,
}: {
  account?: Account;
  cycle?: Cycle;
  upgrade?: boolean;
  catalog: Catalog;
  done: () => void;
  close: () => void;
}) {
  const [aid] = useState(
    account?.id ||
      cycle?.account_id ||
      catalog.accounts.find((a) => !a.deleted)?.id ||
      0,
  );
  const name =
    catalog.accounts.find((a) => a.id === aid)?.name ||
    account?.name ||
    cycle?.name ||
    "";
  // Freeze initial baselines at mount so background 5s/10s polling never flips dirty=true.
  const [initial] = useState(() => ({
    cost: !upgrade && cycle ? costInput(cycle.cost_fen) : "",
    creditor: (!upgrade && cycle?.creditor_id) || catalog.users[0]?.id || 0,
    start: inputDate(
      cycle?.start || account?.cycle?.end || new Date().toISOString(),
    ),
    startMode: (cycle?.start_mode || "exact") as StartMode,
    free: !upgrade && !cycle && account?.kind === "free",
  }));
  const [cost, setCost] = useState(initial.cost);
  const [creditor, setCreditor] = useState(initial.creditor);
  const [start, setStart] = useState(initial.start);
  const [startMode, setStartMode] = useState<StartMode>(initial.startMode);
  const [free, setFree] = useState(initial.free);
  const [busy, setBusy] = useState(false);
  const busyRef = useRef(false);
  const [error, setError] = useState("");
  const dirty = upgrade
    ? cost !== "" || creditor !== initial.creditor
    : cost !== initial.cost ||
      creditor !== initial.creditor ||
      start !== initial.start ||
      startMode !== initial.startMode ||
      free !== initial.free;

  async function save(e: React.FormEvent) {
    e.preventDefault();
    if (busyRef.current) return;
    if ((upgrade || !free) && !amountPattern.test(cost)) {
      setError("金额最多保留两位小数");
      return;
    }
    busyRef.current = true;
    setBusy(true);
    setError("");
    try {
      if (upgrade) {
        await api(`/accounts/${aid}/upgrade-paid`, "POST", {
          name: name.trim(),
          cost,
          cost_kind: "exact",
          creditor_id: creditor,
          version: account?.profile_version,
        });
        done();
        return;
      }
      const body = {
        account_id: aid,
        name: name.trim(),
        cost,
        cost_kind: "exact",
        creditor_id: creditor,
        start:
          startMode === "earliest_usage"
            ? null
            : cycle &&
                startMode === cycle.start_mode &&
                start === inputDate(cycle.start)
              ? cycle.start
              : fromInput(
                  startMode === "minute_estimate" ? start.slice(0, 16) : start,
                ),
        start_mode: startMode,
      };
      if (free)
        await api(`/accounts/${aid}/free`, "PUT", {
          name: name.trim(),
          version: account?.profile_version ?? null,
        });
      else if (cycle)
        await api(`/cycles/${cycle.id}`, "PATCH", {
          ...body,
          version: cycle.version,
        });
      else await api("/cycles", "POST", body);
      done();
    } catch (e) {
      setError(errorMessage(e));
    } finally {
      busyRef.current = false;
      setBusy(false);
    }
  }

  return (
    <Modal
      title={upgrade ? "升级付费" : cycle ? "修改周期成本" : "配置账号"}
      busy={busy}
      dirty={dirty}
      close={() => !busy && close()}
    >
      <form onSubmit={save} className="form">
        <label>
          账号
          <input value={name} readOnly />
        </label>
        {!upgrade && !cycle && (
          <label className="checkline">
            <input
              type="checkbox"
              checked={free}
              onChange={(e) => setFree(e.target.checked)}
            />
            免费资源
          </label>
        )}
        {(upgrade || !free) && (
          <>
            <div className="form-columns">
              <label>
                成本（元）
                <input
                  required
                  inputMode="decimal"
                  placeholder="0.00"
                  value={cost}
                  onChange={(e) => setCost(e.target.value)}
                  onBlur={() =>
                    amountPattern.test(cost) && setCost(Number(cost).toFixed(2))
                  }
                />
              </label>
              <label>
                垫付人
                <Select
                  value={creditor}
                  onChange={(e) => setCreditor(Number(e.target.value))}
                >
                  {!upgrade &&
                    cycle &&
                    !catalog.users.some((u) => u.id === cycle.creditor_id) && (
                      <option value={cycle.creditor_id}>
                        {account?.creditor_name ||
                          cycle.creditor_name ||
                          `用户 #${cycle.creditor_id}`}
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
            {!upgrade && (
              <>
                <label>
                  起点方式
                  <Select
                    value={startMode}
                    onChange={(e) =>
                      setStartMode(e.target.value as typeof startMode)
                    }
                  >
                    <option value="exact">精确时间</option>
                    <option value="minute_estimate">按分钟估算</option>
                    {cycle?.start_mode === "date_estimate" && (
                      <option value="date_estimate">按日期估算</option>
                    )}
                    <option value="earliest_usage">从最早使用开始</option>
                  </Select>
                </label>
                {startMode !== "earliest_usage" ? (
                  <label>
                    {startMode === "date_estimate"
                      ? "周期日期（北京时间）"
                      : "周期开始（北京时间）"}
                    <input
                      type={
                        startMode === "date_estimate"
                          ? "date"
                          : "datetime-local"
                      }
                      step={startMode === "minute_estimate" ? 60 : 1}
                      required
                      value={
                        startMode === "date_estimate"
                          ? start.slice(0, 10)
                          : startMode === "minute_estimate"
                            ? start.slice(0, 16)
                            : start
                      }
                      onChange={(e) =>
                        setStart(
                          startMode === "date_estimate"
                            ? e.target.value
                              ? `${e.target.value}T00:00:00`
                              : ""
                            : e.target.value,
                        )
                      }
                    />
                  </label>
                ) : (
                  <p className="field-hint">
                    最早已采集使用：
                    {date(
                      catalog.accounts.find((a) => a.id === aid)
                        ?.earliest_usage_at,
                    )}
                  </p>
                )}
              </>
            )}
          </>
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
            <button
              className="button primary"
              disabled={busy || (upgrade && !account?.profile_version)}
            >
              {busy ? "保存中…" : upgrade ? "升级付费" : "保存"}
            </button>
          </footer>
        </div>
      </form>
    </Modal>
  );
}

export default CycleForm;
