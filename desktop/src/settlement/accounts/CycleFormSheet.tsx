import { useRef, useState, type FormEvent } from "react";
import { errorMessage } from "../../bridgeError";
import { api } from "../api";
import { useSettlement } from "../context";
import {
  amountPattern,
  costInput,
  date,
  fromInput,
  inputDate,
} from "../format";
import { COST_ERROR, CostInput, CreditorSelect } from "../fields";
import { SettlementSheet } from "../SettlementSheet";
import type { Account, Catalog, Cycle, StartMode } from "../types";
import { FormError } from "../ui";
import "./accounts.css";

/** 开周期、改周期，或把免费／待配置账号改为付费。保存后调用 `done`。 */
export function CycleFormSheet({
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
  const { online } = useSettlement();
  const [accountId] = useState(
    account?.id ||
      cycle?.account_id ||
      catalog.accounts.find((a) => !a.deleted)?.id ||
      0,
  );
  const listed = catalog.accounts.find((a) => a.id === accountId);
  const name = (listed?.name || account?.name || cycle?.name || "").trim();
  // The baseline is read once, so background polling never makes an untouched form dirty.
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
  const [startMode, setStartMode] = useState(initial.startMode);
  const [free, setFree] = useState(initial.free);
  const [busy, setBusy] = useState(false);
  const busyRef = useRef(false);
  const [error, setError] = useState("");
  const startChanged =
    start !== initial.start || startMode !== initial.startMode;
  const dirty =
    cost !== initial.cost ||
    creditor !== initial.creditor ||
    startChanged ||
    free !== initial.free;
  const locked = !!cycle?.start_locked;

  const startValue = () => {
    if (startMode === "earliest_usage") return null;
    // An untouched start goes back exactly as it was read, fractions of a second included.
    if (cycle && !startChanged) return cycle.start;
    return fromInput(
      startMode === "minute_estimate" ? start.slice(0, 16) : start,
    );
  };
  const save = () => {
    if (upgrade)
      return api(`/accounts/${accountId}/upgrade-paid`, "POST", {
        name,
        cost,
        cost_kind: "exact",
        creditor_id: creditor,
        version: account?.profile_version,
      });
    if (free)
      return api(`/accounts/${accountId}/free`, "PUT", {
        name,
        version: account?.profile_version ?? null,
      });
    const body = {
      account_id: accountId,
      name,
      cost,
      cost_kind: "exact",
      creditor_id: creditor,
      start: startValue(),
      start_mode: startMode,
    };
    return cycle
      ? api(`/cycles/${cycle.id}`, "PATCH", { ...body, version: cycle.version })
      : api("/cycles", "POST", body);
  };
  async function submit(e: FormEvent) {
    e.preventDefault();
    if (busyRef.current) return;
    if (!free && !amountPattern.test(cost)) {
      setError(cost.trim() ? COST_ERROR : "请填写成本");
      return;
    }
    busyRef.current = true;
    setBusy(true);
    setError("");
    try {
      await save();
      done();
    } catch (e) {
      setError(errorMessage(e));
    } finally {
      busyRef.current = false;
      setBusy(false);
    }
  }

  return (
    <SettlementSheet
      title={upgrade ? "升级付费" : cycle ? "修改周期成本" : "配置账号"}
      eyebrow={name}
      busy={busy}
      dirty={dirty}
      close={close}
    >
      <form noValidate onSubmit={submit}>
        {!upgrade && !cycle && (
          <label className="settle-check">
            <input
              type="checkbox"
              checked={free}
              disabled={busy}
              onChange={(e) => setFree(e.target.checked)}
            />
            免费资源
          </label>
        )}
        {!free && (
          <>
            <CostInput value={cost} disabled={busy} onChange={setCost} />
            <CreditorSelect
              users={catalog.users}
              value={creditor}
              current={
                !upgrade && cycle
                  ? {
                      id: cycle.creditor_id,
                      name: account?.creditor_name || cycle.creditor_name,
                    }
                  : undefined
              }
              disabled={busy}
              onChange={setCreditor}
            />
          </>
        )}
        {!free && !upgrade && (
          <>
            <label className="settlement-field">
              <span>起点方式</span>
              <select
                value={startMode}
                disabled={busy || locked}
                onChange={(e) => setStartMode(e.target.value as StartMode)}
              >
                <option value="exact">精确时间</option>
                <option value="minute_estimate">按分钟估算</option>
                {cycle?.start_mode === "date_estimate" && (
                  <option value="date_estimate">按日期估算</option>
                )}
                <option value="earliest_usage">从最早使用开始</option>
              </select>
            </label>
            {startMode === "earliest_usage" ? (
              <p className="muted">
                最早已采集使用：
                {listed?.earliest_usage_at
                  ? date(listed.earliest_usage_at)
                  : "暂无记录"}
              </p>
            ) : (
              <label className="settlement-field">
                <span>
                  {startMode === "date_estimate"
                    ? "周期日期（北京时间）"
                    : "周期开始（北京时间）"}
                </span>
                {startMode === "date_estimate" ? (
                  <input
                    type="date"
                    disabled={busy || locked}
                    value={start.slice(0, 10)}
                    onChange={(e) =>
                      setStart(e.target.value && `${e.target.value}T00:00:00`)
                    }
                  />
                ) : (
                  <input
                    type="datetime-local"
                    step={startMode === "minute_estimate" ? 60 : 1}
                    disabled={busy || locked}
                    value={
                      startMode === "minute_estimate"
                        ? start.slice(0, 16)
                        : start
                    }
                    onChange={(e) => setStart(e.target.value)}
                  />
                )}
              </label>
            )}
            {locked && <p className="muted">升级付费起点已锁定，不能修改。</p>}
          </>
        )}
        <FormError error={error} />
        <footer>
          <button type="button" disabled={busy} onClick={close}>
            取消
          </button>
          <button
            type="submit"
            className="primary"
            disabled={
              busy || !online || (upgrade && account?.profile_version == null)
            }
          >
            {busy ? "保存中…" : upgrade ? "升级付费" : "保存"}
          </button>
        </footer>
      </form>
    </SettlementSheet>
  );
}
