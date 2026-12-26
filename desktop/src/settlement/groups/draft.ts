import type { Method } from "../api";
import { amountPattern, costInput, fromInput, inputDate } from "../format";
import type { StartMode, Vendor, VendorPeriod } from "../types";
import { currentPeriod, type GroupAction } from "../vendors";

/** `confirm-start` replaces an estimated start; only the manager itself offers it. */
export type DraftAction = GroupAction | "confirm-start";

export type GroupValues = {
  name: string;
  cost: string;
  creditor: number;
  start: string;
  mode: StartMode;
};

/**
 * What an account-group form was opened on. It keeps the versions read then, so
 * the server refuses the write when someone else changed the group meanwhile.
 */
export type GroupDraft = {
  action: DraftAction;
  vendorId?: number;
  vendorVersion?: number;
  periodId?: number;
  /** Null when members join from the next period on. */
  periodVersion?: number | null;
  members?: { cycle_id: number; version: number }[];
  /** The start as the server sent it, which the input shows only to the second. */
  originalStart?: string;
  initial: GroupValues;
};

const CHANGED = "账号组状态已变化，请刷新重试";
const NO_OPEN_PERIOD = "当前没有开放账期，请使用整组续费入口";

/** Whether the period is split by an imported bill or a manual supplement. */
export function hasSavedBasis(period: VendorPeriod) {
  return !!(
    period.bill_import_id ||
    period.manual_basis ||
    period.manual_basis_id
  );
}

export function createDraft(creditor: number): GroupDraft {
  return {
    action: "create",
    initial: {
      name: "",
      cost: costInput(0),
      creditor,
      start: inputDate(),
      mode: "exact",
    },
  };
}

/** A form on an existing group: on `periodId`, or on its current period. */
export function vendorDraft(
  vendor: Vendor,
  action: Exclude<DraftAction, "create">,
  creditor: number,
  periodId?: number,
): GroupDraft {
  const period =
    periodId === undefined
      ? currentPeriod(vendor)
      : vendor.periods.find((p) => p.id === periodId);
  const last = period ?? vendor.periods[0];
  const draft = {
    action,
    vendorId: vendor.id,
    vendorVersion: vendor.version,
    initial: {
      name: "",
      cost: costInput(last?.cost_fen ?? vendor.cost_fen),
      creditor: last?.creditor_id || vendor.creditor_id || creditor,
      start: period ? inputDate(period.start) : "",
      mode: period?.start_mode ?? "exact",
    },
  };
  if (action === "renew")
    return {
      ...draft,
      periodId: vendor.periods[0]?.id,
      periodVersion: vendor.periods[0]?.version,
    };
  if (action === "add")
    return {
      ...draft,
      periodId: period?.id,
      periodVersion: period && !period.end ? period.version : null,
    };
  return {
    ...draft,
    periodId: period?.id,
    periodVersion: period?.version,
    members: period?.members?.map((c) => ({
      cycle_id: c.id,
      version: c.version,
    })),
    originalStart: period?.start,
  };
}

/** The same form on the group's newest data, or why it no longer applies. */
export function liveDraft(
  draft: GroupDraft,
  vendor: Vendor | undefined,
  creditor: number,
): GroupDraft | string {
  const { action } = draft;
  if (action === "create") return draft;
  if (!vendor || vendor.archived_at) return CHANGED;
  if (action === "renew") {
    if (vendor.periods.some((p) => p.status === "open"))
      return "账号组已有开放账期，请刷新重试";
    if (vendor.periods[0]?.status !== "settled") return CHANGED;
    return vendorDraft(vendor, action, creditor);
  }
  if (action === "add")
    return vendor.periods.length
      ? vendorDraft(vendor, action, creditor)
      : CHANGED;
  const period = vendor.periods.find((p) => p.id === draft.periodId);
  if (period?.status !== "open") return NO_OPEN_PERIOD;
  if (action === "confirm-start" && period.start_confirmed) return "起点已确认";
  return vendorDraft(vendor, action, creditor, period.id);
}

/** The write a form stands for, or an error naming what to correct. */
export function draftRequest(
  draft: GroupDraft,
  values: GroupValues,
  accountIds: number[],
): { path: string; method: Method; body: Record<string, unknown> } {
  const { action, vendorId, vendorVersion, periodId, periodVersion } = draft;
  const { cost, creditor, start, mode } = values;
  if (action === "create" || action === "edit" || action === "renew") {
    if (!amountPattern.test(cost)) throw new Error("金额最多保留两位小数");
  }
  if (action === "create" || action === "add") {
    if (!accountIds.length) throw new Error("请选择待配置账号");
  }
  if (action === "create")
    return {
      path: "/vendors",
      method: "POST",
      body: {
        name: values.name.trim(),
        cost,
        creditor_id: creditor,
        start: fromInput(start),
        start_mode: mode,
        account_ids: accountIds,
      },
    };
  if (vendorId == null || vendorVersion == null) throw new Error(CHANGED);
  if (action === "add")
    return {
      path: `/vendors/${vendorId}/members`,
      method: "POST",
      body: {
        version: vendorVersion,
        period_version: periodVersion ?? null,
        account_ids: accountIds,
      },
    };
  if (action === "renew") {
    if (periodVersion == null) throw new Error(CHANGED);
    return {
      path: `/vendors/${vendorId}/renew`,
      method: "POST",
      body: {
        version: vendorVersion,
        period_version: periodVersion,
        cost,
        creditor_id: creditor,
      },
    };
  }
  if (periodId == null || periodVersion == null)
    throw new Error(NO_OPEN_PERIOD);
  const { originalStart, members } = draft;
  const startIso =
    originalStart && start === inputDate(originalStart)
      ? originalStart
      : fromInput(start);
  if (action === "confirm-start")
    return {
      path: `/vendor-periods/${periodId}/start-confirm`,
      method: "POST",
      body: { version: periodVersion, start: startIso, members },
    };
  return {
    path: `/vendor-periods/${periodId}`,
    method: "PATCH",
    body: {
      version: periodVersion,
      cost,
      creditor_id: creditor,
      start: startIso,
      start_mode: mode,
      members,
    },
  };
}
