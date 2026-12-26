import React, { useMemo, useRef, useState } from "react";
import { api, errorMessage } from "./api";
import { amountPattern, costInput, inputDate, percentPattern } from "./format";
import { Modal, Select } from "./Modal";
import { FormError } from "./ui";
import type { Catalog, ExpenseCalculation } from "./types";

function equalPercents(users: { id: number }[]): Record<number, string> {
  return Object.fromEntries(
    users.map((u, i) => [
      u.id,
      (
        (Math.floor(10000 / users.length) +
          (i < 10000 % users.length ? 1 : 0)) /
        100
      ).toFixed(2),
    ]),
  );
}

export function ExpenseForm({
  expense,
  catalog,
  done,
  close,
}: {
  expense?: ExpenseCalculation;
  catalog: Catalog;
  done: () => void;
  close: () => void;
}) {
  const source = expense?.expense;
  // Freeze initial baselines at mount so background polling never flips dirty=true.
  const [initial] = useState(() => {
    const membersMap: Record<number, string> = Object.fromEntries(
      source
        ? (source.members || []).map((m) => [
            m.user_id,
            m.weight !== undefined ? (Number(m.weight) / 100).toFixed(2) : "",
          ])
        : catalog.users.map((u) => [u.id, ""]),
    );
    return {
      name: source?.name || "",
      cost: source ? costInput(source.cost_fen) : "",
      incurredOn: source?.incurred_on || inputDate().slice(0, 10),
      creditor: source?.creditor_id || catalog.users[0]?.id || 0,
      mode: (source?.allocation_mode || "equal") as "equal" | "custom",
      members: membersMap,
      membersJson: JSON.stringify(membersMap),
    };
  });
  const [name, setName] = useState(initial.name);
  const [cost, setCost] = useState(initial.cost);
  const [incurredOn, setIncurredOn] = useState(initial.incurredOn);
  const [creditor, setCreditor] = useState(initial.creditor);
  const [mode, setMode] = useState<"equal" | "custom">(initial.mode);
  const [members, setMembers] = useState<Record<number, string>>(
    initial.members,
  );
  const [busy, setBusy] = useState(false);
  const busyRef = useRef(false);
  const [error, setError] = useState("");
  const dirty =
    name !== initial.name ||
    cost !== initial.cost ||
    incurredOn !== initial.incurredOn ||
    creditor !== initial.creditor ||
    mode !== initial.mode ||
    JSON.stringify(members) !== initial.membersJson;

  const availableUsers = useMemo(
    () => [
      ...catalog.users,
      ...(source?.members || [])
        .filter((m) => !catalog.users.some((u) => u.id === m.user_id))
        .map((m) => ({
          id: m.user_id,
          name:
            expense?.allocations.find((a) => a.user_id === m.user_id)
              ?.user_name || `用户 #${m.user_id}`,
        })),
    ],
    [catalog.users, source?.members, expense?.allocations],
  );
  const selected = useMemo(
    () =>
      availableUsers.filter((u) =>
        Object.prototype.hasOwnProperty.call(members, u.id),
      ),
    [availableUsers, members],
  );
  const validRatios = selected.every((u) => percentPattern.test(members[u.id]));
  const totalBps = validRatios
    ? selected.reduce(
        (sum, u) => sum + Math.round(Number(members[u.id] || 0) * 100),
        0,
      )
    : 0;
  const total = totalBps / 100;

  async function save(e: React.FormEvent) {
    e.preventDefault();
    if (busyRef.current) return;
    if (!amountPattern.test(cost) || Number(cost) <= 0) {
      setError("金额最多保留两位小数，且必须大于零");
      return;
    }
    if (!selected.length) {
      setError("请选择参与人");
      return;
    }
    if (mode === "custom" && (!validRatios || totalBps !== 10000)) {
      setError("比例最多两位小数，合计须为 100.00%");
      return;
    }
    busyRef.current = true;
    setBusy(true);
    setError("");
    try {
      const body = {
        name: name.trim(),
        cost,
        incurred_on: incurredOn,
        creditor_id: creditor,
        allocation_mode: mode,
        members: selected.map((u) => ({
          user_id: u.id,
          ...(mode === "custom"
            ? { percent: Number(members[u.id] || 0).toFixed(2) }
            : {}),
        })),
      };
      if (source)
        await api(`/expenses/${source.id}`, "PATCH", {
          ...body,
          version: source.version,
        });
      else await api("/expenses", "POST", body);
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
      title={source ? "修改固定费用" : "新增固定费用"}
      busy={busy}
      dirty={dirty}
      close={() => !busy && close()}
    >
      <form className="form" onSubmit={save}>
        <label>
          名称
          <input
            required
            maxLength={120}
            value={name}
            onChange={(e) => setName(e.target.value)}
          />
        </label>
        <div className="form-columns">
          <label>
            金额（元）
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
            日期
            <input
              required
              type="date"
              value={incurredOn}
              onChange={(e) => setIncurredOn(e.target.value)}
            />
          </label>
        </div>
        <label>
          垫付人
          <Select
            value={creditor}
            onChange={(e) => setCreditor(Number(e.target.value))}
          >
            {source &&
              !catalog.users.some((u) => u.id === source.creditor_id) && (
                <option value={source.creditor_id}>
                  {expense?.creditor_name || `用户 #${source.creditor_id}`}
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
        <fieldset className="member-picker">
          <legend className="picker-head">
            <span>参与人 · 已选 {selected.length}</span>
            {!!availableUsers.length && (
              <span className="picker-actions">
                <button
                  type="button"
                  className="text-button"
                  disabled={busy || selected.length === availableUsers.length}
                  onClick={() =>
                    setMembers(
                      mode === "custom"
                        ? equalPercents(availableUsers)
                        : Object.fromEntries(
                            availableUsers.map((u) => [u.id, ""]),
                          ),
                    )
                  }
                >
                  全选
                </button>
                <button
                  type="button"
                  className="text-button"
                  disabled={busy || !selected.length}
                  onClick={() => setMembers({})}
                >
                  清空
                </button>
              </span>
            )}
          </legend>
          <div className="member-list">
            {availableUsers.map((u) => {
              const checked = Object.prototype.hasOwnProperty.call(
                members,
                u.id,
              );
              return (
                <div key={u.id} className="member-row">
                  <label className="checkline">
                    <input
                      type="checkbox"
                      checked={checked}
                      onChange={(e) =>
                        setMembers((prev) => {
                          const next = { ...prev };
                          if (e.target.checked)
                            next[u.id] = mode === "custom" ? "0.00" : "";
                          else delete next[u.id];
                          return next;
                        })
                      }
                    />
                    <span>{u.name}</span>
                  </label>
                  {mode === "custom" && checked && (
                    <input
                      className="percent-input"
                      inputMode="decimal"
                      aria-label={`${u.name}比例`}
                      value={members[u.id]}
                      onChange={(e) =>
                        setMembers((prev) => ({
                          ...prev,
                          [u.id]: e.target.value,
                        }))
                      }
                    />
                  )}
                  {mode === "custom" && checked && <span>%</span>}
                </div>
              );
            })}
          </div>
        </fieldset>
        <div
          className="segments allocation-mode"
          role="group"
          aria-label="分摊方式"
        >
          <button
            type="button"
            className={mode === "equal" ? "active" : ""}
            onClick={() => setMode("equal")}
          >
            等额
          </button>
          <button
            type="button"
            className={mode === "custom" ? "active" : ""}
            onClick={() => {
              if (mode === "equal" && selected.length)
                setMembers(equalPercents(selected));
              setMode("custom");
            }}
          >
            自定义比例
          </button>
        </div>
        {mode === "custom" && (
          <p
            className={
              validRatios && totalBps === 10000
                ? "field-hint valid-hint"
                : "field-hint"
            }
          >
            {validRatios
              ? `合计 ${total.toFixed(2)}%`
              : "请输入有效比例（最多两位小数）"}
          </p>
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
            <button className="button primary" disabled={busy}>
              {busy ? "保存中…" : "保存"}
            </button>
          </footer>
        </div>
      </form>
    </Modal>
  );
}

export default ExpenseForm;
