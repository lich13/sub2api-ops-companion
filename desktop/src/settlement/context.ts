import { createContext, useContext } from "react";
import type { AccountView } from "./derive";
import type {
  Account,
  AccountState,
  Actor,
  Calculation,
  Catalog,
  Cycle,
  DeletionJob,
  ExpenseCalculation,
  NetBalance,
  NetDetail,
  NetPayment,
  Order,
  Overview,
  Vendor,
  VendorPeriod,
} from "./types";
import type { GroupAction, VisibleVendorGroup } from "./vendors";

export type SettlementTab = "accounts" | "manage";
export type CostView = "accounts" | "expenses";
export type ManageTab = "cycles" | "orders" | "audit" | "deletions" | "status";

export type PaymentMemo = { note?: string; reference?: string };

/** A write that needs a second tap; `payment` also asks for a note and a transfer reference. */
export type ConfirmState = {
  text: string;
  action: (memo?: PaymentMemo) => Promise<unknown>;
  payment?: boolean;
  /** Shown once the write succeeds, instead of the usual note. */
  message?: string;
};

export type DetailState =
  | { netting: NetDetail }
  | {
      snapshot: Calculation | ExpenseCalculation;
      order?: Order;
      drift?: boolean;
    };

/** What the cycle form or the fixed-expense form is editing. */
export type FormState = {
  account?: Account;
  cycle?: Cycle;
  upgrade?: Account;
  expense?: ExpenseCalculation;
  newExpense?: boolean;
};

/**
 * Everything the settlement page shares between its blocks: the data the shell
 * loads, the view state of the tabs and toolbar, and the actions that open a
 * sheet or write. Blocks read it with `useSettlement()`.
 */
export type Settlement = {
  /** The administrator the server records App operations under. */
  me: Actor;
  online: boolean;
  /** The page is on screen and connected: blocks that load their own data fetch only while true. */
  enabled: boolean;
  /** Goes up on every manual refresh, for blocks that load their own data (操作记录, 运行状态). */
  reloadCount: number;
  /** A write started by `run` is in flight. */
  busy: boolean;

  overview: Overview;
  accountState: AccountState | null;
  accountView: AccountView;
  /** Users and Sub2API accounts for the forms; null until a sheet asks for it. */
  catalog: Catalog | null;
  vendors: Vendor[];
  /** Every account-group period, including open ones only the cycle history knows. */
  vendorPeriods: VendorPeriod[];
  archivedVendorIds: Set<number>;
  /** The newest known version of every cycle, by ID. */
  cycles: Map<number, Cycle>;
  /** Loaded on the fixed-expense view and while a sheet needs them. */
  expenses: ExpenseCalculation[];
  expensesLoaded: boolean;
  /** Loaded on 管理 › 周期. */
  history: Cycle[];
  historyLoaded: boolean;
  /** Loaded on 管理 › 全部订单, for every user. */
  orders: Order[];
  balances: NetBalance[];
  payments: NetPayment[];
  ordersLoaded: boolean;
  /** Loaded on 管理 › 账号删除. */
  deletions: DeletionJob[];
  deletionsLoaded: boolean;

  tab: SettlementTab;
  costView: CostView;
  manageTab: ManageTab;
  /** The toolbar search and status filter; both reset when the view changes. */
  query: string;
  filter: string;
  /** Selected open cycle IDs on the account view. */
  selected: number[];
  /** Standalone accounts matching the search and filter. */
  filteredAccounts: Account[];
  /** Account groups matching the search and filter. */
  visibleVendors: VisibleVendorGroup[];
  filteredExpenses: ExpenseCalculation[];
  selectableCycleIds: number[];
  allVisibleSelected: boolean;

  /** Reloads what the current view shows. Rejects on failure only with `throwOnError`. */
  refresh: (throwOnError?: boolean) => Promise<void>;
  refreshAccountState: () => Promise<void>;
  /**
   * Runs a write with the shared busy state: on success it toasts `message`
   * and reloads; a conflict (409) also closes the confirmation and the detail.
   */
  run: (action: () => Promise<unknown>, message?: string) => Promise<void>;
  /** A form or the settlement sheet saved: closes it, toasts and reloads. */
  saved: (message?: string) => Promise<void>;
  /** Shows a toast. */
  notify: (message: string) => void;
  /** Shows an error above the page content and as a toast. */
  fail: (error: unknown) => void;

  toggle: (cycleId: number) => void;
  toggleGroup: (cycleIds: number[]) => void;
  toggleAllVisible: () => void;
  clearSelection: () => void;

  /** Opens the cycle form: a new cycle for `account`, or `cycle` to edit. */
  editCycle: (account?: Account, cycle?: Cycle) => void;
  /** Opens the cycle form to turn a free or unconfigured account into a paid one. */
  upgradeAccount: (account: Account) => void;
  confirmStart: (cycle: Cycle) => void;
  newExpense: () => void;
  editExpense: (expense: ExpenseCalculation) => void;
  manageVendor: (vendorId?: number, action?: GroupAction) => void;
  /** Opens the settlement sheet for these cycles; a grouped cycle brings its whole group. */
  beginSettlement: (cycleIds: number[]) => void;
  settleExpense: (expenseId: number) => void;
  /** Asks, then voids the settlement of a standalone cycle. */
  voidCycle: (cycle: Cycle) => void;
  /** Asks, then voids the settlement of the whole account group `cycle` belongs to. */
  voidVendorPeriod: (cycle: Cycle) => void;
  voidExpense: (expense: ExpenseCalculation) => void;
  showCycle: (cycleId: number) => Promise<void>;
  showOrder: (orderId: number) => Promise<void>;
  showNetting: (value: NetBalance | NetPayment) => Promise<void>;
  showExpense: (item: ExpenseCalculation) => void;
  closeDetail: () => void;
  /** Asks for confirmation, then runs the action through `run`. */
  confirm: (next: ConfirmState) => void;
};

export const SettlementContext = createContext<Settlement | null>(null);

export function useSettlement() {
  const value = useContext(SettlementContext);
  if (!value) throw new Error("useSettlement 需要在结算中心内使用");
  return value;
}
