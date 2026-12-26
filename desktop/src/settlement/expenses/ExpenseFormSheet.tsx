import { useRef, useState, type FormEvent } from "react";
import { errorMessage } from "../../bridgeError";
import { api, failureStatus } from "../api";
import { useSettlement } from "../context";
import { amountPattern } from "../format";
import { SettlementSheet } from "../SettlementSheet";
import type { Catalog, ExpenseCalculation } from "../types";
import { FormError } from "../ui";
import { CreditorField } from "./CreditorField";
import {
  equalPercents,
  expenseBody,
  expenseValues,
  percentTotal,
  type ExpenseValues,
} from "./draft";
import "./expenses.css";

/** 新增或修改固定费用。保存后调用 `done`。 */
export function ExpenseFormSheet({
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
  const { online, refresh } = useSettlement();
  const source = expense?.expense;
  // Read once: polling must not make an untouched form dirty or drop a chosen user.
  const [initial] = useState(() => expenseValues(source, catalog.users));
  const [users] = useState(() => [
    ...catalog.users,
    ...(source?.members ?? [])
      .filter((m) => !catalog.users.some((u) => u.id === m.user_id))
      .map((m) => ({
        id: m.user_id,
        name:
          expense?.allocations.find((a) => a.user_id === m.user_id)
            ?.user_name || `用户 #${m.user_id}`,
      })),
  ]);
  const [payers] = useState(catalog.users);
  const [values, setValues] = useState(initial);
  const [busy, setBusy] = useState(false);
  const saving = useRef(false);
  const [error, setError] = useState("");
  const dirty = JSON.stringify(values) !== JSON.stringify(initial);

  const { cost, mode, members } = values;
  const custom = mode === "custom";
  const chosen = Object.keys(members).length;
  const total = percentTotal(members);
  const set = (patch: Partial<ExpenseValues>) =>
    setValues((prev) => ({ ...prev, ...patch }));
  const setMember = (id: number, percent: string | null) => {
    const next = { ...members };
    if (percent === null) delete next[id];
    else next[id] = percent;
    set({ members: next });
  };

  async function save(event: FormEvent) {
    event.preventDefault();
    if (saving.current) return;
    saving.current = true;
    setBusy(true);
    setError("");
    try {
      const body = expenseBody(values);
      if (source)
        await api(`/expenses/${source.id}`, "PATCH", {
          ...body,
          version: source.version,
        });
      else await api("/expenses", "POST", body);
      done();
    } catch (e) {
      setError(errorMessage(e));
      // Settled or edited elsewhere: the list behind the form is out of date.
      if (failureStatus(e) === 409) void refresh();
    } finally {
      saving.current = false;
      setBusy(false);
    }
  }

  return (
    <SettlementSheet
      title={source ? "修改固定费用" : "新增固定费用"}
      eyebrow={source?.name}
      busy={busy}
      dirty={dirty}
      close={close}
    >
      <form onSubmit={save}>
        <label className="settlement-field">
          <span>名称</span>
          <input
            required
            maxLength={120}
            disabled={busy}
            value={values.name}
            onChange={(e) => set({ name: e.target.value })}
          />
        </label>
        <div className="expense-columns">
          <label className="settlement-field">
            <span>金额（元）</span>
            <input
              required
              inputMode="decimal"
              placeholder="0.00"
              disabled={busy}
              value={cost}
              onChange={(e) => set({ cost: e.target.value })}
              onBlur={() => {
                if (amountPattern.test(cost))
                  set({ cost: Number(cost).toFixed(2) });
              }}
            />
          </label>
          <label className="settlement-field">
            <span>日期</span>
            <input
              required
              type="date"
              disabled={busy}
              value={values.incurredOn}
              onChange={(e) => set({ incurredOn: e.target.value })}
            />
          </label>
        </div>
        <CreditorField
          label="垫付人"
          value={values.creditor}
          users={payers}
          saved={
            source && { id: source.creditor_id, name: expense?.creditor_name }
          }
          disabled={busy}
          onChange={(creditor) => set({ creditor })}
        />
        <div className="settlement-segments" role="group" aria-label="分摊方式">
          <button
            type="button"
            aria-pressed={!custom}
            disabled={busy}
            onClick={() => set({ mode: "equal" })}
          >
            等额
          </button>
          <button
            type="button"
            aria-pressed={custom}
            disabled={busy}
            onClick={() => {
              if (custom) return;
              set({
                mode: "custom",
                members: equalPercents(Object.keys(members).map(Number)),
              });
            }}
          >
            自定义比例
          </button>
        </div>
        <fieldset className="expense-members" disabled={busy}>
          <legend>参与人 · 已选 {chosen}</legend>
          <div className="settlement-actions">
            <button
              type="button"
              disabled={busy || chosen === users.length}
              onClick={() => {
                const ids = users.map((u) => u.id);
                set({
                  members: custom
                    ? equalPercents(ids)
                    : Object.fromEntries(ids.map((id) => [id, ""])),
                });
              }}
            >
              全选
            </button>
            <button
              type="button"
              disabled={busy || !chosen}
              onClick={() => set({ members: {} })}
            >
              清空
            </button>
          </div>
          {users.map((u) => {
            const percent = members[u.id];
            const checked = percent !== undefined;
            return (
              <div className="expense-member" key={u.id}>
                <label>
                  <input
                    type="checkbox"
                    checked={checked}
                    onChange={(e) =>
                      setMember(
                        u.id,
                        e.target.checked ? (custom ? "0.00" : "") : null,
                      )
                    }
                  />
                  <span>{u.name}</span>
                </label>
                {custom && checked && (
                  <span className="expense-percent">
                    <input
                      inputMode="decimal"
                      aria-label={`${u.name}比例`}
                      value={percent}
                      onChange={(e) => setMember(u.id, e.target.value)}
                    />
                    %
                  </span>
                )}
              </div>
            );
          })}
        </fieldset>
        {custom && (
          <p
            className={
              total === 10_000 ? "expense-total good-text" : "expense-total"
            }
            role="status"
          >
            {total === null
              ? "请输入有效比例（最多两位小数）"
              : `合计 ${(total / 100).toFixed(2)}%`}
          </p>
        )}
        <FormError error={error} />
        <footer>
          <button type="button" disabled={busy} onClick={close}>
            取消
          </button>
          <button className="primary" disabled={busy || !online}>
            {busy ? "保存中…" : "保存"}
          </button>
        </footer>
      </form>
    </SettlementSheet>
  );
}
