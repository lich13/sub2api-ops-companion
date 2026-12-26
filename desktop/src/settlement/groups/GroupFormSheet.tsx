import {
  useEffect,
  useMemo,
  useRef,
  useState,
  type FormEvent,
  type ReactNode,
} from "react";
import { errorMessage } from "../../bridgeError";
import { api, failureStatus } from "../api";
import { useSettlement } from "../context";
import { CreditorField } from "../expenses/CreditorField";
import { amountPattern, date, money } from "../format";
import { SettlementSheet } from "../SettlementSheet";
import type { Account, Catalog, StartMode, Vendor } from "../types";
import { FormError } from "../ui";
import { groupCandidates } from "../vendors";
import {
  draftRequest,
  hasSavedBasis,
  liveDraft,
  type DraftAction,
  type GroupDraft,
  type GroupValues,
} from "./draft";
import "./groups.css";

const titles: Record<DraftAction, string> = {
  create: "新建账号组",
  edit: "整组配置",
  add: "添加账号",
  renew: "整组续费",
  "confirm-start": "确认共同起点",
};
const submitLabels: Partial<Record<DraftAction, string>> = {
  renew: "确认整组续费",
  "confirm-start": "确认起点",
};
const savedMessages: Record<DraftAction, string> = {
  create: "账号组已新建",
  edit: "账号组已修改",
  add: "账号已添加",
  renew: "账号组已续费",
  "confirm-start": "起点已确认",
};

const same = (a: unknown, b: unknown) =>
  JSON.stringify(a) === JSON.stringify(b);

function Fact({ name, children }: { name: string; children: ReactNode }) {
  return (
    <div>
      <dt>{name}</dt>
      <dd>{children}</dd>
    </div>
  );
}

/** One account-group form: 新建、整组配置、添加账号、整组续费 or 确认共同起点. */
export function GroupFormSheet({
  opened,
  vendors,
  accounts,
  catalog,
  leave,
  close,
  refresh,
}: {
  opened: GroupDraft;
  vendors: Vendor[];
  accounts: Account[];
  catalog: Catalog;
  /** Back to the group list, saying why the form no longer applies. */
  leave: (reason: string) => void;
  close: () => void;
  refresh: () => Promise<void>;
}) {
  const { online, notify } = useSettlement();
  const [draft, setDraft] = useState(opened);
  const [values, setValues] = useState(opened.initial);
  const [picked, setPicked] = useState<number[]>([]);
  const [search, setSearch] = useState("");
  const [busy, setBusy] = useState(false);
  const saving = useRef(false);
  const [error, setError] = useState("");
  const [conflict, setConflict] = useState(false);
  const [reload, setReload] = useState(false);

  const { action } = draft;
  const vendor = vendors.find((v) => v.id === draft.vendorId);
  const period = vendor?.periods.find((p) => p.id === draft.periodId);
  const live = useMemo(
    () => liveDraft(draft, vendor, catalog.users[0]?.id ?? 0),
    [draft, vendor, catalog.users],
  );
  const set = (patch: Partial<GroupValues>) =>
    setValues((prev) => ({ ...prev, ...patch }));

  const candidates = useMemo(() => groupCandidates(accounts), [accounts]);
  const query = search.trim().toLowerCase();
  const available = candidates.filter((a) =>
    `${a.name} ${a.id}`.toLowerCase().includes(query),
  );
  // An account configured or deleted elsewhere since it was ticked drops out.
  const chosen = picked.filter((id) => candidates.some((a) => a.id === id));
  const dirty = picked.length > 0 || !same(values, draft.initial);

  // An untouched form follows the group; an edited one keeps the versions it was
  // opened on until the user asks for the newest data.
  useEffect(() => {
    if (busy || (!reload && (dirty || conflict))) return;
    if (typeof live === "string") {
      if (reload) leave(live);
      return;
    }
    if (reload) {
      setReload(false);
      setConflict(false);
      setError("");
      setPicked([]);
    }
    if (reload || !same(live, draft)) {
      setDraft(live);
      setValues(live.initial);
    }
  }, [live, draft, dirty, busy, conflict, reload, leave]);

  /** One request at a time; it keeps the sheet open and its buttons disabled. */
  async function exclusive(task: () => Promise<void>) {
    if (saving.current) return;
    saving.current = true;
    setBusy(true);
    setError("");
    try {
      await task();
    } catch (e) {
      setError(errorMessage(e));
      if (failureStatus(e) === 409) {
        setConflict(true);
        await refresh().catch(() => {});
      }
    } finally {
      saving.current = false;
      setBusy(false);
    }
  }
  function save(event: FormEvent) {
    event.preventDefault();
    void exclusive(async () => {
      const { path, method, body } = draftRequest(draft, values, chosen);
      await api(path, method, body);
      notify(savedMessages[action]);
      // The write is done; the page itself reports a reload that fails.
      await refresh().catch(() => {});
      close();
    });
  }
  const loadLatest = () =>
    void exclusive(async () => {
      await refresh();
      setReload(true);
    });

  const costed = action === "create" || action === "edit" || action === "renew";
  const picking = action === "create" || action === "add";
  const last = vendor?.periods[0];
  const renewing = vendor?.current_members?.filter(
    (m) => !m.account_deleted && !m.renewal_excluded,
  );
  return (
    <SettlementSheet
      title={titles[action]}
      eyebrow={vendor?.name}
      busy={busy}
      dirty={dirty}
      close={close}
    >
      <form onSubmit={save}>
        {action === "create" && (
          <label className="settlement-field">
            <span>账号组名称</span>
            <input
              required
              maxLength={120}
              disabled={busy}
              value={values.name}
              onChange={(e) => set({ name: e.target.value })}
            />
          </label>
        )}
        {action === "renew" && last && (
          <dl className="group-facts">
            <Fact name="上期总成本">{money(last.cost_fen)}</Fact>
            {last.end && <Fact name="下期起点">{date(last.end)}</Fact>}
            {renewing && (
              <Fact name={`续费账号 ${renewing.length} 个`}>
                {renewing.map((m) => m.name).join("、") || "无存续成员"}
              </Fact>
            )}
          </dl>
        )}
        {costed && (
          <>
            <label className="settlement-field">
              <span>
                {action === "renew"
                  ? "下期准确总成本（元）"
                  : "本期准确总成本（元）"}
              </span>
              <input
                required
                inputMode="decimal"
                placeholder="0.00"
                disabled={busy}
                value={values.cost}
                onChange={(e) => set({ cost: e.target.value })}
                onBlur={() => {
                  if (amountPattern.test(values.cost))
                    set({ cost: Number(values.cost).toFixed(2) });
                }}
              />
            </label>
            <CreditorField
              label="统一垫付人"
              value={values.creditor}
              users={catalog.users}
              saved={{
                id: draft.initial.creditor,
                name:
                  period?.creditor_name ||
                  last?.creditor_name ||
                  vendor?.creditor_name,
              }}
              disabled={busy}
              onChange={(creditor) => set({ creditor })}
            />
          </>
        )}
        {(action === "create" ||
          action === "edit" ||
          action === "confirm-start") && (
          <label className="settlement-field">
            <span>共同起点（北京时间）</span>
            <input
              required
              type="datetime-local"
              step="1"
              disabled={busy}
              value={values.start}
              onChange={(e) => set({ start: e.target.value })}
            />
          </label>
        )}
        {(action === "create" || action === "edit") && (
          <label className="settlement-field">
            <span>起点方式</span>
            <select
              value={values.mode}
              disabled={busy}
              onChange={(e) => set({ mode: e.target.value as StartMode })}
            >
              <option value="exact">精确时间</option>
              <option value="minute_estimate">按分钟估算</option>
              {draft.initial.mode === "date_estimate" && (
                <option value="date_estimate">按日期估算</option>
              )}
            </select>
          </label>
        )}
        {picking && (
          <fieldset className="group-picker" disabled={busy}>
            <legend>待配置账号 · 已选 {chosen.length}</legend>
            <input
              type="search"
              aria-label="搜索待配置账号"
              placeholder="搜索待配置账号"
              value={search}
              onChange={(e) => setSearch(e.target.value)}
            />
            <div className="settlement-actions">
              <button
                type="button"
                disabled={busy || available.every((a) => picked.includes(a.id))}
                onClick={() =>
                  setPicked((prev) => [
                    ...new Set([...prev, ...available.map((a) => a.id)]),
                  ])
                }
              >
                全选
              </button>
              <button
                type="button"
                disabled={busy || !picked.length}
                onClick={() => setPicked([])}
              >
                清空
              </button>
            </div>
            <div className="group-candidates">
              {available.map((a) => (
                <label key={a.id}>
                  <input
                    type="checkbox"
                    checked={picked.includes(a.id)}
                    onChange={(e) =>
                      setPicked((prev) =>
                        e.target.checked
                          ? [...prev, a.id]
                          : prev.filter((id) => id !== a.id),
                      )
                    }
                  />
                  <span>{a.name}</span>
                  <small>#{a.id}</small>
                </label>
              ))}
              {!available.length && (
                <p className="muted">暂无可选的待配置账号</p>
              )}
            </div>
          </fieldset>
        )}
        {action === "add" && !period && (
          <p className="muted">新增成员从下一期生效，已结算账期保持不变。</p>
        )}
        {(action === "edit" || action === "confirm-start") && period && (
          <dl className="group-facts">
            {action === "confirm-start" && (
              <Fact name="当期总成本">{money(period.cost_fen)}</Fact>
            )}
            <Fact name={`组内账号 ${period.members?.length ?? 0} 个`}>
              {(period.members ?? []).map((c) => (
                <span key={c.id}>
                  {c.current_name || c.name}
                  {c.account_deleted ? " · 已删除，保留本期账务" : ""}
                </span>
              ))}
            </Fact>
          </dl>
        )}
        {(action === "edit" || action === "add") &&
          period?.status === "open" &&
          hasSavedBasis(period) && (
            <p className="group-warning">保存后需重新确认账单依据。</p>
          )}
        <FormError error={error} />
        <footer>
          <button type="button" disabled={busy} onClick={close}>
            取消
          </button>
          {conflict && action !== "create" && (
            <button
              type="button"
              disabled={busy || !online}
              onClick={loadLatest}
            >
              加载最新配置
            </button>
          )}
          <button className="primary" disabled={busy || !online}>
            {busy ? "保存中…" : (submitLabels[action] ?? "保存")}
          </button>
        </footer>
      </form>
    </SettlementSheet>
  );
}
