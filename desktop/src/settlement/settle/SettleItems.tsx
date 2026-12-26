import type { ReactNode } from "react";
import { CostInput, CreditorSelect } from "../accounts/fields";
import { StartConfirmation } from "../accounts/StartConfirmation";
import { CycleBillPanel } from "../bill/CycleBillPanel";
import { VendorBillPanel } from "../bill/VendorBillPanel";
import { money } from "../format";
import { upstreamBlockingMessage } from "../labels";
import type { Calculation, Catalog, Cycle } from "../types";
import { FormError } from "../ui";
import { Allocation } from "./Allocation";
import {
  chooseDeletion,
  chooseGroupDeletion,
  chooseGroupRenewal,
  chooseRenewal,
  groupDeleted,
  type Choices,
  type Renewal,
  type SettleGroup,
} from "./choices";

/** What every settled item shares with the sheet around it. */
export type ItemContext = {
  catalog: Catalog;
  /** The cutoff; empty while the date is incomplete. */
  cutoff: string;
  /** A newer preview is loading. */
  loading: boolean;
  choices: Choices;
  choose: (update: (choices: Choices) => Choices) => void;
  recalculate: () => void;
  /** A bill or a start was confirmed. */
  onConfirmed: () => Promise<void>;
  /** Reports what a panel still has open, by panel. */
  onDraft: (key: string, value: boolean) => void;
  onWriting: (key: string, value: boolean) => void;
  onStartDirty: (key: string, value: boolean) => void;
};

function Check({
  checked,
  danger = false,
  onChange,
  children,
}: {
  checked: boolean;
  danger?: boolean;
  onChange: (checked: boolean) => void;
  children: ReactNode;
}) {
  return (
    <label className={danger ? "settle-check danger-text" : "settle-check"}>
      <input
        type="checkbox"
        checked={checked}
        onChange={(e) => onChange(e.target.checked)}
      />
      {children}
    </label>
  );
}

function RenewalFields({
  costLabel,
  creditorLabel,
  value,
  from,
  users,
  onChange,
}: {
  costLabel: string;
  creditorLabel: string;
  value: Renewal;
  from: { creditor_id: number; creditor_name?: string };
  users: Catalog["users"];
  onChange: (value: Renewal) => void;
}) {
  return (
    <div className="settle-renewal">
      <CostInput
        label={costLabel}
        value={value.cost}
        onChange={(cost) => onChange({ ...value, cost })}
      />
      <CreditorSelect
        label={creditorLabel}
        users={users}
        value={value.creditor_id}
        current={{ id: from.creditor_id, name: from.creditor_name }}
        onChange={(creditor_id) => onChange({ ...value, creditor_id })}
      />
    </div>
  );
}

/** The allocation of one cycle with the reasons it cannot be settled yet. */
function CycleResult({
  cycle,
  calculation,
  costWarning,
  context,
}: {
  cycle: Cycle;
  calculation?: Calculation;
  /** Left out for a group member: the group shows it once. */
  costWarning?: string | null;
  context: ItemContext;
}) {
  if (!calculation)
    return (
      <div className="allocation-head">
        <strong>{cycle.name}</strong>
      </div>
    );
  const { start_warning, start_confirmed, data_quality } = calculation;
  const blocked =
    !calculation.bill && !calculation.vendor_period
      ? upstreamBlockingMessage(calculation.upstream)
      : null;
  return (
    <>
      <Allocation
        busy={context.loading}
        value={{
          ...calculation,
          cycle: { ...calculation.cycle, name: cycle.name },
        }}
      />
      {(start_confirmed !== false || data_quality === "incomplete") && (
        <FormError error={start_warning || ""} />
      )}
      <FormError error={costWarning || blocked || ""} />
      {blocked && (
        <button
          type="button"
          disabled={context.loading}
          onClick={context.recalculate}
        >
          重新抓取并核算
        </button>
      )}
    </>
  );
}

/** 一个单独结算的周期：起点、分摊、账单，以及出单后续期或删号。 */
export function CycleItem({
  cycle,
  calculation,
  shown,
  context,
}: {
  cycle: Cycle;
  /** From the current preview only. */
  calculation?: Calculation;
  /** What to draw meanwhile: the last preview, also while a newer one loads. */
  shown?: Calculation;
  context: ItemContext;
}) {
  const { catalog, choices, choose } = context;
  // A member whose group is unknown here can only be deleted: the group itself owns its bill and renewal.
  const grouped = !!cycle.vendor_period_id;
  const renewal = choices.renew[cycle.id];
  const key = `cycle-${cycle.id}`;
  const estimatedStart =
    !grouped &&
    !!shown &&
    !shown.start_confirmed &&
    (shown.start_mode === "date_estimate" ||
      shown.start_mode === "minute_estimate");
  return (
    <section className="settle-item" aria-label={cycle.name}>
      {estimatedStart && (
        <div className="settle-start">
          <strong>{cycle.name} · 确认周期起点</strong>
          <StartConfirmation
            cycle={cycle}
            startLower={shown.start_lower}
            onConfirmed={context.onConfirmed}
            onStateChange={(state) => {
              context.onWriting(`${key}-start`, state.busy);
              context.onStartDirty(key, state.dirty);
            }}
          />
        </div>
      )}
      <CycleResult
        cycle={cycle}
        calculation={shown}
        costWarning={shown?.cost_warning}
        context={context}
      />
      {!grouped && (
        <CycleBillPanel
          cycle={cycle}
          calculation={calculation}
          end={cycle.end || context.cutoff}
          onConfirmed={context.onConfirmed}
          onDraftChange={(value) => context.onDraft(key, value)}
          onWriting={(value) => context.onWriting(key, value)}
        />
      )}
      {cycle.account_deleted ? (
        <p className="muted">主站已删除</p>
      ) : (
        <div className="settle-after">
          {!grouped && (
            <Check
              checked={!!renewal}
              onChange={(on) => choose((c) => chooseRenewal(c, cycle, on))}
            >
              结算后续期
            </Check>
          )}
          {!grouped && renewal && (
            <RenewalFields
              costLabel="新周期成本（元）"
              creditorLabel="垫付人"
              value={renewal}
              from={cycle}
              users={catalog.users}
              onChange={(value) =>
                choose((c) => ({
                  ...c,
                  renew: { ...c.renew, [cycle.id]: value },
                }))
              }
            />
          )}
          <Check
            danger
            checked={choices.deleteIds.includes(cycle.id)}
            onChange={(on) =>
              choose((c) => chooseDeletion(c, cycle, undefined, on))
            }
          >
            出单后删除账号
          </Check>
        </div>
      )}
    </section>
  );
}

/** 整组结算的账号组：组账单、各成员的分摊，以及出单后整组续费或删号。 */
export function GroupItem({
  group,
  shown,
  context,
}: {
  group: SettleGroup;
  shown: Map<number, Calculation>;
  context: ItemContext;
}) {
  const { catalog, choices, choose } = context;
  const { period, members, live } = group;
  const renewal = group.renewable ? choices.renewGroup[period.id] : undefined;
  const key = `group-${period.id}`;
  // The server repeats a warning about the group on every member.
  const warnings = new Set(
    members
      .map((c) => shown.get(c.id)?.cost_warning)
      .filter((warning): warning is string => !!warning),
  );
  return (
    <section className="settle-item" aria-label={period.name}>
      <header className="allocation-head">
        <div>
          <strong>{period.name}</strong>
          <small>整组结算 · {members.length} 个账号</small>
        </div>
        <strong className="allocation-amount">{money(period.cost_fen)}</strong>
      </header>
      <VendorBillPanel
        period={period}
        cycles={members}
        end={period.end || members.find((c) => c.end)?.end || context.cutoff}
        onConfirmed={context.onConfirmed}
        onDraftChange={(value) => context.onDraft(key, value)}
        onWriting={(value) => context.onWriting(key, value)}
      />
      {[...warnings].map((warning) => (
        <FormError key={warning} error={warning} />
      ))}
      {members.map((cycle) => (
        <div className="settle-member" key={cycle.id}>
          <CycleResult
            cycle={cycle}
            calculation={shown.get(cycle.id)}
            context={context}
          />
          {cycle.account_deleted ? (
            <p className="muted">主站已删除</p>
          ) : (
            <Check
              danger
              checked={choices.deleteIds.includes(cycle.id)}
              onChange={(on) =>
                choose((c) => chooseDeletion(c, cycle, group, on))
              }
            >
              出单后删除账号
            </Check>
          )}
        </div>
      ))}
      <div className="settle-after">
        {group.renewable && (
          <Check
            checked={!!renewal}
            onChange={(on) => choose((c) => chooseGroupRenewal(c, group, on))}
          >
            结算后整组续费
          </Check>
        )}
        {renewal && (
          <RenewalFields
            costLabel="下期组成本（元）"
            creditorLabel="下期统一垫付人"
            value={renewal}
            from={period}
            users={catalog.users}
            onChange={(value) =>
              choose((c) => ({
                ...c,
                renewGroup: { ...c.renewGroup, [period.id]: value },
              }))
            }
          />
        )}
        {live.length ? (
          <Check
            danger
            checked={groupDeleted(group, choices.deleteIds)}
            onChange={(on) => choose((c) => chooseGroupDeletion(c, group, on))}
          >
            出单后删除整组账号
          </Check>
        ) : (
          <p className="muted">组内账号主站均已删除</p>
        )}
      </div>
    </section>
  );
}
