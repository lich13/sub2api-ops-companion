import {
  lazy,
  Suspense,
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
  type Dispatch,
  type SetStateAction,
} from "react";
import { createRoot } from "react-dom/client";
import {
  ArrowDownLeft,
  Bell,
  CircleCheck,
  Layers3,
  Plus,
  Search,
  Settings2,
  SettlementLogo,
  Wallet,
  X,
} from "./Icons";
import { api, ApiError, errorMessage, isAbortError, setCsrf } from "./api";
import { formatVersion, money } from "./format";
import type {
  Account,
  AccountState,
  Actor,
  BootstrapData,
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
import { useAccountState } from "./useAccountState";
import {
  VendorGroups,
  currentPeriod,
  expandVendorSelection,
  visibleVendorGroups,
  type GroupAction,
} from "./VendorGroups";
import { AccountsTable } from "./AccountsView";
import { Modal, Select } from "./Modal";
import {
  Empty,
  FormError,
  SkeletonCards,
  SkeletonList,
  SkeletonTable,
} from "./ui";
import type { ConfirmState, DetailState, InboxItem } from "./DetailDialogs";
import "./style.css";

const CycleForm = lazy(() => import("./CycleForm"));
const ExpenseForm = lazy(() => import("./ExpenseForm"));
const VendorManager = lazy(() => import("./VendorManager"));
const SettleForm = lazy(() => import("./SettleForm"));
const ExpensesList = lazy(() => import("./ExpensesList"));
const DetailDialog = lazy(() =>
  import("./DetailDialogs").then((m) => ({ default: m.DetailDialog })),
);
const InboxDialog = lazy(() =>
  import("./DetailDialogs").then((m) => ({ default: m.InboxDialog })),
);
const StartConfirmDialog = lazy(() =>
  import("./DetailDialogs").then((m) => ({ default: m.StartConfirmDialog })),
);
const ConfirmActionDialog = lazy(() =>
  import("./DetailDialogs").then((m) => ({ default: m.ConfirmActionDialog })),
);
const NettingList = lazy(() =>
  import("./Netting").then((m) => ({ default: m.NettingList })),
);
const NettingReceivables = lazy(() =>
  import("./Netting").then((m) => ({ default: m.NettingReceivables })),
);
const ManageCyclesTable = lazy(() =>
  import("./ManageView").then((m) => ({ default: m.ManageCyclesTable })),
);
const DeletionsList = lazy(() =>
  import("./ManageView").then((m) => ({ default: m.DeletionsList })),
);
const AuditLog = lazy(() =>
  import("./Operations").then((m) => ({ default: m.AuditLog })),
);
const OperationStatus = lazy(() =>
  import("./Operations").then((m) => ({ default: m.OperationStatus })),
);

function applyThemeFromLocation() {
  if (typeof window === "undefined" || typeof document === "undefined") return;
  const theme = new URLSearchParams(window.location.search).get("theme");
  if (theme === "dark" || theme === "light") {
    document.documentElement.dataset.theme = theme;
  } else {
    delete document.documentElement.dataset.theme;
  }
}

// Synchronously apply ?theme= before first paint to avoid theme FOUC (CSP-safe).
applyThemeFromLocation();

function setIfChanged<T>(setter: Dispatch<SetStateAction<T>>, next: NoInfer<T>) {
  setter((prev) =>
    prev !== null &&
    prev !== undefined &&
    JSON.stringify(prev) === JSON.stringify(next)
      ? prev
      : next,
  );
}

type ScopedData<T> = {
  scope: string | null;
  items: T[];
};

export function App() {
  const [me, setMe] = useState<Actor | null>(null);
  const [overviewSource, setOverview] = useState<Overview | null>(null);
  const [catalogSource, setCatalog] = useState<Catalog | null>(null);
  const [catalogLoading, setCatalogLoading] = useState(false);
  const [catalogError, setCatalogError] = useState("");
  const [bootstrapAccountState, setBootstrapAccountState] =
    useState<AccountState | null>(null);
  const [tab, setTab] = useState("accounts");
  const [costView, setCostView] = useState<"accounts" | "expenses">("accounts");
  const [manageTab, setManageTab] = useState("cycles");
  const [query, setQuery] = useState("");
  const [filter, setFilter] = useState("all");
  const [ordersData, setOrdersData] = useState<ScopedData<Order>>({
    scope: null,
    items: [],
  });
  const [balancesData, setBalancesData] = useState<ScopedData<NetBalance>>({
    scope: null,
    items: [],
  });
  const [paymentsData, setPaymentsData] = useState<ScopedData<NetPayment>>({
    scope: null,
    items: [],
  });
  const [expenses, setExpenses] = useState<ExpenseCalculation[]>([]);
  const [expensesLoaded, setExpensesLoaded] = useState(false);
  const [historySource, setHistory] = useState<{
    cycles: Cycle[];
    account_revision?: string;
  }>({
    cycles: [],
  });
  const [historyLoaded, setHistoryLoaded] = useState(false);
  const [deletions, setDeletions] = useState<DeletionJob[]>([]);
  const [deletionsLoaded, setDeletionsLoaded] = useState(false);
  const [inboxItems, setInboxItems] = useState<InboxItem[]>([]);
  const [inboxLoading, setInboxLoading] = useState(false);
  const [unread, setUnread] = useState(0);
  const markingRead = useRef(false);
  const unreadGeneration = useRef(0);
  const [selected, setSelected] = useState<number[]>([]);
  const [form, setForm] = useState<{
    account?: Account;
    cycle?: Cycle;
    expense?: ExpenseCalculation;
    newExpense?: boolean;
    upgrade?: Account;
  } | null>(null);
  const [vendorsSource, setVendors] = useState<Vendor[]>([]);
  const [vendorRevision, setVendorRevision] = useState("");
  const vendorsFullLoaded = useRef(false);
  const vendorsSequence = useRef(0);
  const [vendorManager, setVendorManager] = useState<{
    id?: number;
    action?: GroupAction;
  } | null>(null);
  const needFullVendorsRef = useRef(false);
  needFullVendorsRef.current =
    me?.role === "admin" &&
    (Boolean(vendorManager) || (tab === "manage" && manageTab === "cycles"));
  const [settlement, setSettlement] = useState<{
    ids: number[];
    expenseIds: number[];
  } | null>(null);
  const [detail, setDetail] = useState<DetailState | null>(null);
  const [showInbox, setShowInbox] = useState(false);
  const [startCycle, setStartCycle] = useState<Cycle | null>(null);
  const [confirm, setConfirm] = useState<ConfirmState | null>(null);
  const [busy, setBusy] = useState(false);
  const busyRef = useRef(false);
  const [error, setError] = useState("");
  // Kept apart from the errors of what the user did: the next good read ends it.
  const [readError, setReadError] = useState("");
  const [expired, setExpired] = useState(false);
  const [bootstrapAttempt, setBootstrapAttempt] = useState(0);
  const [toast, setToast] = useState("");
  const isAdmin = me?.role === "admin";
  const bootstrappedRef = useRef(false);
  const catalogPromiseRef = useRef<Promise<Catalog | null> | null>(null);

  const accountPollPaused =
    tab !== "accounts" && !form && !vendorManager && !settlement;
  const { state: accountState, refresh: refreshAccountState } = useAccountState(
    me?.id,
    {
      initialState: bootstrapAccountState,
      paused: accountPollPaused,
    },
  );
  const active = useMemo(
    () => (accountState?.revision ? new Set(accountState.active_ids) : null),
    [accountState?.revision, accountState?.active_ids],
  );
  const latestNames = useMemo(
    () => new Map((accountState?.accounts || []).map((a) => [a.id, a.name])),
    [accountState?.accounts],
  );
  const currentName = useCallback(
    (id: number, fallback: string, revision = "") =>
      accountState && accountState.revision >= revision
        ? (latestNames.get(id) ?? fallback)
        : fallback,
    [accountState, latestNames],
  );
  const currentCycle = useCallback(
    (c: Cycle, revision = "") =>
      c.status === "open"
        ? { ...c, name: currentName(c.account_id, c.name, revision) }
        : c,
    [currentName],
  );
  const overview = useMemo(
    () =>
      overviewSource && {
        ...overviewSource,
        accounts: overviewSource.accounts
          .filter(
            (a) => !active || active.has(a.id) || a.cycle?.status === "open",
          )
          .map((a) => {
            const isDeleted =
              active &&
              accountState &&
              accountState.revision >= (overviewSource.account_revision || "")
                ? !active.has(a.id)
                : a.deleted;
            return {
              ...a,
              deleted: isDeleted,
              name: currentName(a.id, a.name, overviewSource.account_revision),
              cycle: a.cycle
                ? {
                    ...currentCycle(
                      a.cycle,
                      overviewSource.account_revision,
                    ),
                    account_deleted: isDeleted ? true : a.cycle.account_deleted,
                  }
                : null,
            };
          }),
      },
    [overviewSource, active, accountState, currentName, currentCycle],
  );
  const catalog = useMemo(
    () =>
      catalogSource && {
        ...catalogSource,
        accounts: catalogSource.accounts
          .filter((a) => !active || active.has(a.id))
          .map((a) => ({
            ...a,
            name: currentName(a.id, a.name, catalogSource.account_revision),
          })),
      },
    [catalogSource, active, currentName],
  );
  const history = useMemo(
    () => ({
      ...historySource,
      cycles: historySource.cycles.map((c) => {
        const updated = currentCycle(c, historySource.account_revision);
        return active &&
          accountState &&
          accountState.revision >= (historySource.account_revision || "") &&
          !active.has(c.account_id)
          ? { ...updated, account_deleted: true }
          : updated;
      }),
    }),
    [historySource, active, accountState, currentCycle],
  );
  const vendors = useMemo(
    () =>
      vendorsSource.map((v) => ({
        ...v,
        current_members: v.current_members?.map((a) => ({
          ...a,
          name: currentName(a.account_id, a.name, vendorRevision),
          account_deleted:
            active && accountState && accountState.revision >= vendorRevision
              ? !active.has(a.account_id)
              : a.account_deleted,
        })),
        periods: v.periods.map((p) => ({
          ...p,
          members: p.members?.map((c) => ({
            ...currentCycle(c, vendorRevision),
            current_name: currentName(
              c.account_id,
              c.current_name || c.name,
              vendorRevision,
            ),
            account_deleted:
              active && accountState && accountState.revision >= vendorRevision
                ? !active.has(c.account_id)
                : c.account_deleted,
          })),
        })),
      })),
    [
      vendorsSource,
      vendorRevision,
      active,
      accountState,
      currentName,
      currentCycle,
    ],
  );
  const refreshSequence = useRef(0);
  const detailSequence = useRef(0);
  const inboxSequence = useRef(0);
  const mountedRef = useRef(true);
  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);

  function closeDetail() {
    ++detailSequence.current;
    setDetail(null);
  }

  const ensureCatalog = useCallback(async (): Promise<Catalog | null> => {
    if (!isAdmin) return null;
    if (catalogSource) return catalogSource;
    if (catalogPromiseRef.current) return catalogPromiseRef.current;
    setCatalogLoading(true);
    setCatalogError("");
    const promise = api<Catalog>("/catalog")
      .then((res) => {
        if (mountedRef.current) {
          setCatalog(res);
          setCatalogError("");
        }
        return res;
      })
      .catch((e) => {
        if (mountedRef.current) setCatalogError(errorMessage(e));
        return null;
      })
      .finally(() => {
        catalogPromiseRef.current = null;
        if (mountedRef.current) setCatalogLoading(false);
      });
    catalogPromiseRef.current = promise;
    return promise;
  }, [isAdmin, catalogSource]);

  const loadFullVendors = useCallback(async () => {
    // Counted only when it reads: a refresh in flight keeps its answer otherwise.
    if (vendorsFullLoaded.current) return;
    const seq = ++vendorsSequence.current;
    try {
      const supplierData = await api<{
        vendors: Vendor[];
        account_revision?: string;
      }>("/vendors");
      if (!mountedRef.current || seq !== vendorsSequence.current) return;
      vendorsFullLoaded.current = true;
      setIfChanged(setVendors, supplierData.vendors);
      setVendorRevision(supplierData.account_revision || "");
    } catch (e) {
      if (mountedRef.current && seq === vendorsSequence.current) {
        setReadError(errorMessage(e));
      }
    }
  }, []);

  useEffect(() => {
    if (!active) return;
    const editedNewAccount =
      form?.upgrade?.id ?? (!form?.cycle ? form?.account?.id : undefined);
    if (editedNewAccount && !active.has(editedNewAccount)) {
      setForm(null);
      setError("账号已删除，请选择其他账号");
    }
  }, [active, form]);

  // Single-hop bootstrap on mount: loads { me, overview, vendors, account_state } in 1 request.
  useEffect(() => {
    applyThemeFromLocation();
    const controller = new AbortController();
    const unreadGen = unreadGeneration.current;
    const vendorsSeq = ++vendorsSequence.current;
    api<BootstrapData>("/bootstrap", "GET", undefined, controller.signal)
      .then((data) => {
        if (controller.signal.aborted) return;
        setCsrf(data.me.csrf, data.me.id);
        bootstrappedRef.current = true;
        setBootstrapAccountState(data.account_state);
        setOverview(data.overview);
        if (vendorsSeq === vendorsSequence.current) {
          vendorsFullLoaded.current = false;
          setVendors(data.vendors.vendors);
          setVendorRevision(data.vendors.account_revision || "");
        }
        if (
          !markingRead.current &&
          unreadGen === unreadGeneration.current &&
          typeof data.overview.unread_count === "number"
        ) {
          setUnread(data.overview.unread_count);
        }
        setMe(data.me);
      })
      .catch((e) => {
        if (!isAbortError(e)) setReadError(errorMessage(e));
      });
    return () => controller.abort();
  }, [bootstrapAttempt]);

  // Idle-prefetch /catalog for admins after first paint so modals open instantly.
  useEffect(() => {
    if (!isAdmin || catalogSource) return;
    let cancelled = false;
    const start = () => {
      if (!cancelled) void ensureCatalog();
    };
    const ric = (
      window as Window & {
        requestIdleCallback?: (
          cb: () => void,
          opts?: { timeout: number },
        ) => number;
        cancelIdleCallback?: (id: number) => void;
      }
    ).requestIdleCallback;
    const cic = (
      window as Window & { cancelIdleCallback?: (id: number) => void }
    ).cancelIdleCallback;
    if (typeof ric === "function") {
      const id = ric(start, { timeout: 1500 });
      return () => {
        cancelled = true;
        cic?.(id);
      };
    }
    const timer = setTimeout(start, 400);
    return () => {
      cancelled = true;
      clearTimeout(timer);
    };
  }, [isAdmin, catalogSource, ensureCatalog]);

  useEffect(() => {
    const clear = () => {
      setCsrf("");
      setExpired(true);
      setMe(null);
      setBootstrapAccountState(null);
      setOverview(null);
      setVendors([]);
      vendorsFullLoaded.current = false;
      ++vendorsSequence.current;
      setVendorManager(null);
      setCatalog(null);
      setCatalogError("");
      setCatalogLoading(false);
      catalogPromiseRef.current = null;
      setHistory({ cycles: [] });
      setHistoryLoaded(false);
      setDeletions([]);
      setDeletionsLoaded(false);
      ++refreshSequence.current;
      ++inboxSequence.current;
      setOrdersData({ scope: null, items: [] });
      setBalancesData({ scope: null, items: [] });
      setPaymentsData({ scope: null, items: [] });
      setExpenses([]);
      setExpensesLoaded(false);
      setInboxItems([]);
      setInboxLoading(false);
      setUnread(0);
      markingRead.current = false;
      ++unreadGeneration.current;
      setForm(null);
      setSettlement(null);
      closeDetail();
      setConfirm(null);
      setShowInbox(false);
      setStartCycle(null);
    };
    window.addEventListener("settlement:expired", clear);
    return () => window.removeEventListener("settlement:expired", clear);
  }, []);

  const refreshing = useRef(false);
  // From a write, a change of view or a return to the page until it is
  // answered; a poll makes up for one that failed.
  const fullReadDue = useRef(false);
  async function refresh(background = false, throwOnError = false) {
    if (!me) return;
    if (background && refreshing.current) return;
    refreshing.current = true;
    if (!background) fullReadDue.current = true;
    const sequence = ++refreshSequence.current;
    const unreadGen = unreadGeneration.current;
    const scope = tab === "bills" ? "mine" : "all";
    const needOverview =
      !overviewSource || tab !== "manage" || manageTab === "cycles";
    const needCatalog =
      !!isAdmin &&
      (!!form ||
        !!vendorManager ||
        !!settlement ||
        (!!catalogSource &&
          !background &&
          (tab === "accounts" ||
            (tab === "manage" && manageTab === "cycles"))));
    const needFullVendors =
      !!isAdmin &&
      (!!vendorManager || (tab === "manage" && manageTab === "cycles"));
    // The history and the full groups are large, so a poll leaves them out.
    const needVendors = needFullVendors
      ? fullReadDue.current || !vendorsFullLoaded.current
      : (tab === "accounts" && costView === "accounts") ||
        (!!isAdmin && !!settlement);
    const vendorsPath = needFullVendors ? "/vendors" : "/vendors?view=summary";
    const vendorsSeq = needVendors ? ++vendorsSequence.current : 0;
    const needOrders =
      tab === "bills" || (tab === "manage" && manageTab === "orders");
    const needReceivable = tab === "receivable";
    const needExpenses =
      (tab === "accounts" && costView === "expenses") ||
      !!form?.expense ||
      !!form?.newExpense ||
      !!settlement?.expenseIds.length;
    const needHistory =
      isAdmin &&
      tab === "manage" &&
      manageTab === "cycles" &&
      fullReadDue.current;
    const needDeletions =
      isAdmin && tab === "manage" && manageTab === "deletions";
    try {
      const [
        data,
        accounts,
        supplierData,
        receivableNet,
        orderBundle,
        expenseResult,
        past,
        jobs,
      ] = await Promise.all([
        needOverview ? api<Overview>("/overview") : Promise.resolve(null),
        needCatalog ? api<Catalog>("/catalog") : Promise.resolve(null),
        needVendors
          ? api<{ vendors: Vendor[]; account_revision?: string }>(vendorsPath)
          : Promise.resolve(null),
        needReceivable
          ? api<{ balances: NetBalance[] }>(
              "/netting/balances?scope=receivable",
            )
          : Promise.resolve(null),
        needOrders
          ? Promise.all([
              api<{ orders: Order[] }>("/orders?scope=" + scope),
              api<{ balances: NetBalance[] }>(
                "/netting/balances?scope=" + scope,
              ),
              api<{ payments: NetPayment[] }>(
                "/netting/payments?scope=" + scope,
              ),
            ])
          : Promise.resolve(null),
        needExpenses
          ? api<{ expenses: ExpenseCalculation[] }>("/expenses")
          : Promise.resolve(null),
        needHistory
          ? api<{ cycles: Cycle[]; account_revision?: string }>("/history")
          : Promise.resolve(null),
        needDeletions
          ? api<{ items: DeletionJob[] }>("/account-deletions")
          : Promise.resolve(null),
      ]);
      if (sequence !== refreshSequence.current) return;
      fullReadDue.current = false;
      setReadError("");
      if (data) {
        setIfChanged(setOverview, data);
        if (
          !markingRead.current &&
          unreadGen === unreadGeneration.current &&
          typeof data.unread_count === "number"
        ) {
          setUnread(data.unread_count);
        }
      }
      if (accounts) setIfChanged(setCatalog, accounts);
      if (
        supplierData &&
        vendorsSeq === vendorsSequence.current &&
        (needFullVendors || !needFullVendorsRef.current)
      ) {
        vendorsFullLoaded.current = needFullVendors;
        setIfChanged(setVendors, supplierData.vendors);
        setVendorRevision(supplierData.account_revision || "");
      }
      if (receivableNet) {
        setIfChanged(setBalancesData, {
          scope: "receivable",
          items: receivableNet.balances,
        });
      }
      if (orderBundle) {
        const [raw, net, paid] = orderBundle;
        setIfChanged(setOrdersData, { scope, items: raw.orders });
        setIfChanged(setBalancesData, { scope, items: net.balances });
        setIfChanged(setPaymentsData, { scope, items: paid.payments });
      }
      if (expenseResult) {
        setIfChanged(setExpenses, expenseResult.expenses);
        setExpensesLoaded(true);
      }
      if (past) {
        setIfChanged(setHistory, past);
        setHistoryLoaded(true);
      }
      if (jobs) {
        setIfChanged(setDeletions, jobs.items);
        setDeletionsLoaded(true);
      }
    } catch (e) {
      if (sequence === refreshSequence.current && !isAbortError(e)) {
        setReadError(errorMessage(e));
      }
      if (throwOnError) throw e;
    } finally {
      if (sequence === refreshSequence.current) refreshing.current = false;
    }
  }

  const latestRefresh = useRef(refresh);
  latestRefresh.current = refresh;
  useEffect(() => {
    if (!me) return;
    const skipInitialFetch =
      bootstrappedRef.current && tab === "accounts" && costView === "accounts";
    if (skipInitialFetch) {
      bootstrappedRef.current = false;
    } else if (!(tab === "manage" && manageTab === "audit" && overviewSource)) {
      void latestRefresh.current(false);
    }
    const poll = (background: boolean) => {
      if (!document.hidden && !refreshing.current) {
        void latestRefresh.current(background);
      }
    };
    const onVisible = () => {
      if (!document.hidden) {
        poll(false);
      }
    };
    const timer = setInterval(() => poll(true), 10_000);
    document.addEventListener("visibilitychange", onVisible);
    return () => {
      refreshing.current = false;
      ++refreshSequence.current;
      clearInterval(timer);
      document.removeEventListener("visibilitychange", onVisible);
    };
  }, [me, tab, manageTab, costView]);

  const discoveredAccounts = useRef("");
  useEffect(() => {
    const canRefreshOverview =
      !overviewSource || tab !== "manage" || manageTab === "cycles";
    if (
      !canRefreshOverview ||
      !accountState?.accounts ||
      !overviewSource ||
      accountState.error
    )
      return;
    const known = new Set(overviewSource.accounts.map((a) => a.id));
    const added = accountState.active_ids
      .filter((id) => !known.has(id))
      .sort((a, b) => a - b)
      .join(",");
    if (added && added !== discoveredAccounts.current)
      void latestRefresh.current(false);
    discoveredAccounts.current = added;
  }, [accountState, overviewSource, tab, manageTab]);

  useEffect(() => {
    if (!toast) return;
    const timer = setTimeout(() => setToast(""), 3500);
    return () => clearTimeout(timer);
  }, [toast]);

  function move(next: string) {
    closeDetail();
    setTab(next);
    setSelected([]);
    setQuery("");
    setFilter("all");
    setError("");
    setReadError("");
  }

  const allVendorPeriods = useMemo(
    () => vendors.flatMap((v) => v.periods),
    [vendors],
  );
  const mergedVendorPeriods = useMemo(() => {
    const byId = new Map<number, VendorPeriod>(
      allVendorPeriods.map((p) => [p.id, p]),
    );
    const historyBuckets = new Map<number, Cycle[]>();
    for (const c of history.cycles) {
      if (c.status === "open" && c.vendor_period_id != null) {
        let list = historyBuckets.get(c.vendor_period_id);
        if (!list) {
          list = [];
          historyBuckets.set(c.vendor_period_id, list);
        }
        list.push(c);
      }
    }
    for (const [pid, members] of historyBuckets) {
      const existing = byId.get(pid);
      const first = members[0];
      const nextVersion = first.vendor_period_version ?? 1;
      if (!existing || existing.version < nextVersion) {
        byId.set(pid, {
          id: pid,
          vendor_id: first.vendor_id ?? existing?.vendor_id ?? 0,
          name: first.vendor_period_name || existing?.name || first.name,
          cost_fen: existing?.cost_fen ?? first.cost_fen,
          creditor_id: existing?.creditor_id ?? first.creditor_id,
          start: first.start,
          end: first.end,
          start_confirmed:
            first.start_confirmed ?? existing?.start_confirmed ?? true,
          status: "open",
          version: nextVersion,
          members,
        });
      }
    }
    return [...byId.values()];
  }, [allVendorPeriods, history.cycles]);
  const openVendorPeriods = useMemo(
    () => mergedVendorPeriods.filter((p) => p.status === "open"),
    [mergedVendorPeriods],
  );
  const archivedVendorIds = useMemo(
    () => new Set(vendors.filter((v) => !!v.archived_at).map((v) => v.id)),
    [vendors],
  );
  const beginSettlement = useCallback(
    (ids: number[]) => {
      void ensureCatalog();
      setSettlement({
        ids: expandVendorSelection(ids, openVendorPeriods),
        expenseIds: [],
      });
    },
    [openVendorPeriods, ensureCatalog],
  );
  const toggle = useCallback((id: number) => {
    setSelected((s) =>
      s.includes(id) ? s.filter((x) => x !== id) : [...s, id],
    );
  }, []);
  const toggleVendorGroup = useCallback((ids: number[]) => {
    const groupSet = new Set(ids);
    setSelected((prev) =>
      prev.some((id) => groupSet.has(id))
        ? prev.filter((id) => !groupSet.has(id))
        : [...new Set([...prev, ...ids])],
    );
  }, []);
  const handleManageVendor = useCallback(
    (id?: number, action?: GroupAction) => {
      needFullVendorsRef.current = true;
      void ensureCatalog();
      void loadFullVendors();
      setVendorManager({ id, action });
    },
    [ensureCatalog, loadFullVendors],
  );
  const handleUpgradeAccount = useCallback(
    (upgrade: Account) => {
      void ensureCatalog();
      setForm({ upgrade });
    },
    [ensureCatalog],
  );
  const handleEditAccountCycle = useCallback(
    (account: Account, cycle?: Cycle) => {
      void ensureCatalog();
      setForm({ account, ...(cycle ? { cycle } : {}) });
    },
    [ensureCatalog],
  );

  async function run(action: () => Promise<unknown>, message = "已保存") {
    if (busyRef.current) return;
    busyRef.current = true;
    setBusy(true);
    setError("");
    try {
      await action();
      setConfirm(null);
      setSelected([]);
      setToast(message);
      await refresh(false);
    } catch (e) {
      setError(errorMessage(e));
      if (e instanceof ApiError && e.status === 409) {
        setConfirm(null);
        closeDetail();
        await refresh(false);
      }
    } finally {
      busyRef.current = false;
      setBusy(false);
    }
  }
  const latestRun = useRef(run);
  latestRun.current = run;

  async function saved(message?: string) {
    setError("");
    setForm(null);
    setSettlement(null);
    setSelected([]);
    setToast(message || "已保存");
    await Promise.all([refreshAccountState(), refresh(false)]);
  }

  function markInboxAsRead(previousUnread: number) {
    if (markingRead.current) return;
    markingRead.current = true;
    const gen = ++unreadGeneration.current;
    setUnread(0);
    void api("/inbox/read", "POST")
      .then(() => {
        if (gen !== unreadGeneration.current) return;
        markingRead.current = false;
        ++unreadGeneration.current;
      })
      .catch((e) => {
        if (gen !== unreadGeneration.current) return;
        markingRead.current = false;
        if (!mountedRef.current) return;
        setUnread(previousUnread);
        setError(errorMessage(e));
        void latestRefresh.current(false);
      });
  }

  function openInbox() {
    setShowInbox(true);
    const ticket = ++inboxSequence.current;
    setInboxLoading(true);
    const initialUnread = unread;
    if (initialUnread > 0) {
      markInboxAsRead(initialUnread);
    }
    void api<{ items: InboxItem[]; unread: number }>("/inbox")
      .then((res) => {
        if (ticket !== inboxSequence.current) return;
        setInboxItems(res.items);
        if (res.unread > 0 && initialUnread === 0) {
          markInboxAsRead(res.unread);
        }
      })
      .catch((e) => {
        if (ticket === inboxSequence.current) setError(errorMessage(e));
      })
      .finally(() => {
        if (ticket === inboxSequence.current) setInboxLoading(false);
      });
  }

  const showOrder = useCallback(async (id: number) => {
    const ticket = ++detailSequence.current;
    try {
      const value = await api<{
        snapshot: Calculation | ExpenseCalculation;
        order: Order;
        drift?: boolean;
      }>(`/orders/${id}`);
      if (ticket === detailSequence.current) setDetail(value);
    } catch (e) {
      if (ticket === detailSequence.current) setError(errorMessage(e));
    }
  }, []);
  const showCycle = useCallback(async (id: number) => {
    const ticket = ++detailSequence.current;
    try {
      const snapshot = await api<Calculation>(`/cycles/${id}`);
      if (ticket === detailSequence.current) setDetail({ snapshot });
    } catch (e) {
      if (ticket === detailSequence.current) setError(errorMessage(e));
    }
  }, []);
  const openConfirm = useCallback((next: ConfirmState) => {
    setError("");
    setConfirm(next);
  }, []);
  const billScope = tab === "bills" ? "mine" : "all";
  const scopedOrders = useMemo(
    () => (ordersData.scope === billScope ? ordersData.items : []),
    [ordersData, billScope],
  );
  const scopedBalances = useMemo(
    () => (balancesData.scope === billScope ? balancesData.items : []),
    [balancesData, billScope],
  );
  const scopedPayments = useMemo(
    () => (paymentsData.scope === billScope ? paymentsData.items : []),
    [paymentsData, billScope],
  );
  const receivableBalances = useMemo(
    () => (balancesData.scope === "receivable" ? balancesData.items : []),
    [balancesData],
  );
  const billsLoading =
    ordersData.scope !== billScope ||
    balancesData.scope !== billScope ||
    paymentsData.scope !== billScope;
  const receivableLoading = balancesData.scope !== "receivable";

  const orderAction = useCallback(
    (o: Order) => {
      const group = scopedOrders.filter((row) =>
        o.batch_id ? row.batch_id === o.batch_id : row.id === o.id,
      );
      openConfirm({
        text: `标记 ${group.length} 张历史待处理订单已结清 ${money(group.reduce((sum, row) => sum + row.amount_fen, 0))}`,
        action: () =>
          api(`/orders/${o.id}/actions`, "POST", {
            action: "mark_paid",
            version: o.version,
          }),
      });
    },
    [scopedOrders, openConfirm],
  );
  const showNetting = useCallback(async (value: NetBalance | NetPayment) => {
    const ticket = ++detailSequence.current;
    try {
      const path =
        "id" in value
          ? `/netting/payments/${value.id}`
          : `/netting/balances/${value.user_a}/${value.user_b}`;
      const netting = await api<NetDetail>(path);
      if (ticket === detailSequence.current) setDetail({ netting });
    } catch (e) {
      if (ticket === detailSequence.current) setError(errorMessage(e));
    }
  }, []);
  const payNetting = useCallback(
    (value: NetBalance) => {
      const payerName =
        value.payer_id === value.user_a ? value.name_a : value.name_b;
      const creditorName =
        value.creditor_id === value.user_a ? value.name_a : value.name_b;
      const text = value.amount_fen
        ? `${payerName} 向 ${creditorName} 转账 ${money(value.amount_fen)}，结清双方 ${value.order_count} 张订单`
        : `确认 ${value.name_a} 与 ${value.name_b} 的 ${value.order_count} 张订单相互抵消，无需转账`;
      const payload = {
        user_a: value.user_a,
        user_b: value.user_b,
        digest: value.digest,
      };
      openConfirm({
        text,
        payment: true,
        action: (memo) =>
          api("/netting/payments", "POST", { ...payload, ...memo }),
      });
    },
    [openConfirm],
  );
  const retryDeletion = useCallback((job: DeletionJob) => {
    void latestRun.current(
      () =>
        api(`/account-deletions/${job.id}/retry`, "POST", {
          version: job.version,
        }),
      "已重新加入删除队列",
    );
  }, []);
  const cancelDeletion = useCallback((job: DeletionJob) => {
    void latestRun.current(
      () =>
        api(`/account-deletions/${job.id}/cancel`, "POST", {
          version: job.version,
        }),
      "已取消删除任务",
    );
  }, []);
  const showExpenseDetail = useCallback((item: ExpenseCalculation) => {
    ++detailSequence.current;
    setDetail({ snapshot: item });
  }, []);
  const voidExpense = useCallback(
    (item: ExpenseCalculation) =>
      openConfirm({
        text: `作废「${item.expense.name}」本次结算？已报已付或结清的账目无法作废。`,
        action: () =>
          api(`/settlements/${item.expense.settlement_id}/void`, "POST", {}),
      }),
    [openConfirm],
  );
  const editExpense = useCallback(
    (expense: ExpenseCalculation) => {
      void ensureCatalog();
      setForm({ expense });
    },
    [ensureCatalog],
  );
  const settleExpense = useCallback(
    (expenseId: number) => {
      void ensureCatalog();
      setSettlement({
        ids: [],
        expenseIds: [expenseId],
      });
    },
    [ensureCatalog],
  );
  const handleManageCycleEdit = useCallback(
    (cycle: Cycle) => {
      void ensureCatalog();
      setForm({ cycle });
    },
    [ensureCatalog],
  );
  const voidCycle = useCallback(
    (c: Cycle) =>
      openConfirm({
        text: `作废「${c.name}」本次结算，并恢复为待重算周期`,
        action: () => api(`/settlements/${c.settlement_id}/void`, "POST"),
      }),
    [openConfirm],
  );
  const voidVendorCycle = useCallback(
    (c: Cycle) => {
      if (!c.vendor_period_id || c.vendor_period_version == null) return;
      const periodVersion =
        allVendorPeriods.find((p) => p.id === c.vendor_period_id)?.version ??
        c.vendor_period_version;
      const label = c.vendor_period_name || c.name;
      openConfirm({
        text: `作废「${label}」整组结算？待处理删号将取消，已归档空组将自动恢复。`,
        action: () =>
          api(`/vendor-periods/${c.vendor_period_id}/void`, "POST", {
            version: periodVersion,
          }),
      });
    },
    [allVendorPeriods, openConfirm],
  );
  const normalizedQuery = query.trim().toLowerCase();
  const selectedSet = useMemo(() => new Set(selected), [selected]);
  const filteredAccounts = useMemo(
    () =>
      (overview?.accounts || []).filter(
        (a) =>
          (!a.deleted || a.cycle?.status === "open") &&
          !a.vendor_id &&
          (isAdmin || a.kind === "paid") &&
          (!normalizedQuery ||
            `${a.name} ${a.id}`.toLowerCase().includes(normalizedQuery)) &&
          (filter === "all" || filter === "open"
            ? filter === "all" ||
              (a.kind === "paid" && a.cycle?.status === "open")
            : a.kind === filter),
      ),
    [overview, isAdmin, normalizedQuery, filter],
  );
  const visibleVendors = useMemo(
    () =>
      visibleVendorGroups(vendors, overview?.accounts || [], query, filter),
    [vendors, overview, query, filter],
  );
  const visibleVendorCycleIds = useMemo(
    () =>
      visibleVendors.flatMap(
        ({ period }) => period?.members?.map((c) => c.id) || [],
      ),
    [visibleVendors],
  );
  const selectableCycleIds = useMemo(
    () => [
      ...new Set([
        ...visibleVendorCycleIds,
        ...filteredAccounts.flatMap((a) =>
          a.kind === "paid" && a.cycle?.status === "open" ? [a.cycle.id] : [],
        ),
      ]),
    ],
    [visibleVendorCycleIds, filteredAccounts],
  );
  const allVisibleSelected =
    selectableCycleIds.length > 0 &&
    selectableCycleIds.every((id) => selectedSet.has(id));
  const toggleAllVisible = useCallback(() => {
    const visibleSet = new Set(selectableCycleIds);
    setSelected((prev) =>
      allVisibleSelected
        ? prev.filter((id) => !visibleSet.has(id))
        : [...new Set([...prev, ...selectableCycleIds])],
    );
  }, [allVisibleSelected, selectableCycleIds]);
  const filteredExpenses = useMemo(
    () =>
      expenses.filter(
        (item) =>
          !normalizedQuery ||
          `${item.expense.name} ${item.expense.id} ${item.creditor_name || ""}`
            .toLowerCase()
            .includes(normalizedQuery),
      ),
    [expenses, normalizedQuery],
  );
  const billPage =
    tab === "bills" || (tab === "manage" && manageTab === "orders");
  const manageCyclesPage = tab === "manage" && manageTab === "cycles";
  const receivablePage = tab === "receivable";
  const availableCycles = useMemo(() => {
    const map = new Map<number, Cycle>();
    const put = (cycle: Cycle) => {
      const existing = map.get(cycle.id);
      if (!existing || existing.version <= cycle.version) {
        map.set(
          cycle.id,
          existing?.account_deleted && !cycle.account_deleted
            ? { ...cycle, account_deleted: true }
            : cycle,
        );
      } else if (cycle.account_deleted && !existing.account_deleted) {
        map.set(cycle.id, { ...existing, account_deleted: true });
      }
    };
    for (const account of overview?.accounts || []) {
      if (account.cycle) put(account.cycle);
    }
    for (const cycle of history.cycles) put(cycle);
    for (const v of vendors)
      for (const p of v.periods)
        for (const c of p.members || [])
          put(
            currentCycle(
              p.status === "open" && "bill_end" in p
                ? { ...c, bill_end: p.bill_end ?? null }
                : c,
            ),
          );
    return map;
  }, [overview, history.cycles, vendors, currentCycle]);
  const settleSelection = useMemo(
    () => expandVendorSelection(settlement?.ids || [], openVendorPeriods),
    [settlement?.ids, openVendorPeriods],
  );
  const settleCycles = useMemo(
    () =>
      settleSelection
        .map((id) => availableCycles.get(id))
        .filter((cycle): cycle is Cycle => !!cycle),
    [settleSelection, availableCycles],
  );
  const hasActiveVendors = useMemo(
    () => vendors.some((v) => !v.archived_at),
    [vendors],
  );
  const topAlerts = [
    ...new Set(
      [
        !confirm ? error : "",
        readError,
        tab !== "manage" ? overview?.sync_error : "",
        tab !== "manage"
          ? accountState?.error || overview?.account_sync_error
          : "",
      ].filter((msg): msg is string => !!msg),
    ),
  ];

  const waitingForCatalog =
    Boolean(form || vendorManager || settlement) && !catalog;
  const closeCatalogPending = () => {
    setForm(null);
    setVendorManager(null);
    setSettlement(null);
    setCatalogError("");
  };

  return (
    <div className="app-shell">
      <div className="app-header">
        <header className="topbar">
          <div className="topbar-inner">
            <div className="brand">
              <div className="brand-icon" aria-hidden="true">
                <SettlementLogo size={21} />
              </div>
              <h1>结算中心</h1>
              <span className="app-version">{formatVersion(me?.version)}</span>
            </div>
            <div className="header-right">
              {me && (
                <span className="identity">
                  <span className="identity-name">{me.name}</span>
                  <small>{isAdmin ? "管理员" : "成员"}</small>
                </span>
              )}
              <button
                className="icon-button bell"
                aria-label="通知"
                onClick={openInbox}
              >
                <Bell size={19} />
                {unread > 0 && <span>{Math.min(unread, 99)}</span>}
              </button>
            </div>
          </div>
        </header>
        <nav className="tabs" aria-label="结算导航">
          <div className="tabs-inner">
            {[
              { key: "accounts", title: "账号成本", icon: Layers3 },
              { key: "bills", title: "我的账单", icon: Wallet },
              { key: "receivable", title: "收款", icon: ArrowDownLeft },
              ...(isAdmin
                ? [{ key: "manage", title: "管理", icon: Settings2 }]
                : []),
            ].map((t) => (
              <button
                key={t.key}
                className={tab === t.key ? "active" : ""}
                aria-current={tab === t.key ? "page" : undefined}
                onClick={() => move(t.key)}
              >
                <t.icon size={16} />
                {t.title}
              </button>
            ))}
          </div>
        </nav>
      </div>
      <div className="app">
        <main>
          {topAlerts.map((msg) => (
            <FormError key={msg} error={msg} />
          ))}
          {!me ? (
            expired ? (
              <Empty text="从 Sub2API 菜单重新进入" />
            ) : readError ? (
              <div className="empty">
                <button
                  type="button"
                  className="button"
                  onClick={() => {
                    setReadError("");
                    setBootstrapAttempt((n) => n + 1);
                  }}
                >
                  重试
                </button>
              </div>
            ) : (
              <SkeletonTable rows={4} />
            )
          ) : !overview ? (
            <SkeletonTable rows={4} />
          ) : (
            <>
              {tab !== "manage" && !receivablePage && (
                <section className="balance-strip">
                  <button
                    type="button"
                    className="balance-card balance-main"
                    onClick={() => move("bills")}
                  >
                    <span>待付款</span>
                    <strong
                      className={
                        overview.pending_fen === 0 ? "amount-zero" : undefined
                      }
                    >
                      {money(overview.pending_fen)}
                    </strong>
                  </button>
                  <div className="balance-card">
                    <span>预计待付</span>
                    <strong
                      className={
                        overview.estimated_fen === 0 ? "amount-zero" : undefined
                      }
                    >
                      {overview.estimated_fen === null
                        ? "—"
                        : money(overview.estimated_fen)}
                    </strong>
                    {overview.vendor_totals?.some((p) =>
                      p.members.some((m) => m.allocation_pending),
                    ) && <small>待账单拆分</small>}
                  </div>
                  <button
                    type="button"
                    className="balance-card"
                    onClick={() => move("receivable")}
                  >
                    <span>待收款</span>
                    <strong
                      className={
                        overview.receivable_fen === 0
                          ? "amount-zero"
                          : undefined
                      }
                    >
                      {money(overview.receivable_fen)}
                    </strong>
                  </button>
                </section>
              )}
              {tab === "accounts" && (
                <div
                  className="segments cost-tabs"
                  role="group"
                  aria-label="成本类型"
                >
                  <button
                    className={costView === "accounts" ? "active" : ""}
                    onClick={() => {
                      closeDetail();
                      setCostView("accounts");
                      setQuery("");
                      setSelected([]);
                    }}
                    aria-pressed={costView === "accounts"}
                  >
                    账号费用
                  </button>
                  <button
                    className={costView === "expenses" ? "active" : ""}
                    onClick={() => {
                      closeDetail();
                      setCostView("expenses");
                      setQuery("");
                      setSelected([]);
                    }}
                    aria-pressed={costView === "expenses"}
                  >
                    固定费用
                  </button>
                </div>
              )}
              {tab === "manage" && (
                <Suspense fallback={null}>
                  <OperationStatus />
                </Suspense>
              )}
              {tab === "manage" && (
                <div
                  className="segments manage-tabs"
                  role="group"
                  aria-label="管理视图"
                >
                  {[
                    ["cycles", "周期"],
                    ["orders", "全部订单"],
                    ["audit", "操作记录"],
                    ["deletions", "账号删除"],
                  ].map(([key, text]) => (
                    <button
                      key={key}
                      aria-pressed={manageTab === key}
                      className={manageTab === key ? "active" : ""}
                      onClick={() => {
                        closeDetail();
                        setManageTab(key);
                        setSelected([]);
                        setFilter("all");
                        setQuery("");
                      }}
                    >
                      {text}
                    </button>
                  ))}
                </div>
              )}
              {(tab === "accounts" || billPage || manageCyclesPage) && (
                <div className="toolbar">
                  <div className="search">
                    <Search size={16} />
                    <input
                      placeholder={
                        tab === "accounts"
                          ? costView === "expenses"
                            ? "搜索固定费用"
                            : "搜索账号"
                          : manageCyclesPage
                            ? "搜索周期或账号"
                            : "搜索订单、账号或用户"
                      }
                      aria-label="搜索"
                      value={query}
                      onChange={(e) => setQuery(e.target.value)}
                    />
                    {query && (
                      <button
                        type="button"
                        className="search-clear"
                        aria-label="清空搜索"
                        onClick={() => setQuery("")}
                      >
                        <X size={14} />
                      </button>
                    )}
                  </div>
                  {(tab !== "accounts" || costView === "accounts") && (
                    <Select
                      className="filter"
                      aria-label="状态筛选"
                      value={filter}
                      onChange={(e) => {
                        setFilter(e.target.value);
                        if (tab === "accounts") {
                          const openIds = new Set([
                            ...(overview?.accounts.flatMap((a) =>
                              a.cycle?.status === "open" ? [a.cycle.id] : [],
                            ) || []),
                            ...vendors.flatMap(
                              (v) =>
                                currentPeriod(v)?.members?.map((c) => c.id) ||
                                [],
                            ),
                          ]);
                          setSelected((prev) =>
                            prev.filter((id) => openIds.has(id)),
                          );
                        } else {
                          setSelected([]);
                        }
                      }}
                    >
                      {(tab === "accounts"
                        ? [
                            ["all", "全部账号"],
                            ["open", "进行中"],
                            ...(isAdmin
                              ? [
                                  ["unconfigured", "待配置"],
                                  ["free", "免费资源"],
                                ]
                              : []),
                          ]
                        : manageCyclesPage
                          ? [
                              ["all", "全部周期"],
                              ["open", "进行中"],
                              ["settled", "已结算"],
                            ]
                          : [
                              ["all", "全部状态"],
                              ["pending", "待付款"],
                              ["submitted", "待管理员处理"],
                              ["paid", "已结清"],
                              ["void", "已作废"],
                            ]
                      ).map(([v, label]) => (
                        <option value={v} key={v}>
                          {label}
                        </option>
                      ))}
                    </Select>
                  )}
                  <div className="toolbar-actions">
                    {tab === "accounts" &&
                      costView === "accounts" &&
                      isAdmin &&
                      selectableCycleIds.length > 0 &&
                      !allVisibleSelected && (
                        <button
                          type="button"
                          className={
                            filteredAccounts.length > 0
                              ? "text-button toolbar-select-all"
                              : "text-button"
                          }
                          onClick={() =>
                            setSelected((prev) => [
                              ...new Set([...prev, ...selectableCycleIds]),
                            ])
                          }
                        >
                          全选
                        </button>
                      )}
                    {tab === "accounts" &&
                      costView === "accounts" &&
                      isAdmin && (
                        <button
                          className="button"
                          onClick={() =>
                            handleManageVendor(undefined, "create")
                          }
                        >
                          新建账号组
                        </button>
                      )}
                    {tab === "accounts" &&
                      costView === "accounts" &&
                      isAdmin &&
                      selected.length > 0 && (
                        <>
                          <button
                            className="button primary"
                            onClick={() => beginSettlement(selected)}
                          >
                            批量结算 ({selected.length})
                          </button>
                          <button
                            type="button"
                            className="text-button"
                            onClick={() => setSelected([])}
                          >
                            清空
                          </button>
                        </>
                      )}
                    {tab === "accounts" &&
                      costView === "expenses" &&
                      isAdmin && (
                        <button
                          className="button primary"
                          onClick={() => {
                            void ensureCatalog();
                            setForm({ newExpense: true });
                          }}
                        >
                          <Plus size={16} />
                          新增固定费用
                        </button>
                      )}
                  </div>
                </div>
              )}
              {tab === "accounts" && costView === "accounts" && (
                <>
                  <VendorGroups
                    vendors={vendors}
                    accounts={overview?.accounts || []}
                    groups={visibleVendors}
                    admin={!!isAdmin}
                    totals={overview?.vendor_totals}
                    selected={selected}
                    onToggle={toggleVendorGroup}
                    query={query}
                    filter={filter}
                    onSettle={beginSettlement}
                    onManage={handleManageVendor}
                    onDetail={showCycle}
                  />
                  <AccountsTable
                    accounts={filteredAccounts}
                    isAdmin={!!isAdmin}
                    syncError={overview.sync_error}
                    hasActiveVendors={hasActiveVendors}
                    selected={selected}
                    selectableCycleIds={selectableCycleIds}
                    allVisibleSelected={allVisibleSelected}
                    onToggleAll={toggleAllVisible}
                    onToggle={toggle}
                    onConfirmStart={setStartCycle}
                    onUpgrade={handleUpgradeAccount}
                    onEditCycle={handleEditAccountCycle}
                    onSettle={beginSettlement}
                    onDetail={showCycle}
                  />
                </>
              )}
              {tab === "accounts" && costView === "expenses" && (
                <Suspense fallback={<SkeletonList rows={3} />}>
                  <ExpensesList
                    items={filteredExpenses}
                    actorId={me.id}
                    isAdmin={!!isAdmin}
                    loading={!expensesLoaded}
                    onDetail={showExpenseDetail}
                    onVoid={voidExpense}
                    onEdit={editExpense}
                    onSettle={settleExpense}
                  />
                </Suspense>
              )}
              {receivablePage && (
                <Suspense fallback={<SkeletonList rows={3} />}>
                  <NettingReceivables
                    balances={receivableBalances.filter(
                      (b) => b.creditor_id === me.id && b.amount_fen > 0,
                    )}
                    loading={receivableLoading}
                  />
                </Suspense>
              )}
              {billPage && (
                <Suspense fallback={<SkeletonCards count={2} />}>
                  <NettingList
                    me={me}
                    balances={scopedBalances}
                    payments={scopedPayments}
                    orders={scopedOrders}
                    adminView={tab === "manage"}
                    filter={filter}
                    query={query}
                    busy={busy}
                    loading={billsLoading}
                    onPay={payNetting}
                    onDetail={showNetting}
                    onOrder={showOrder}
                    onLegacyPaid={orderAction}
                  />
                </Suspense>
              )}
              {manageCyclesPage && (
                <Suspense fallback={<SkeletonTable rows={4} />}>
                  <ManageCyclesTable
                    cycles={history.cycles}
                    loading={!historyLoaded}
                    query={query}
                    filter={filter}
                    archivedVendorIds={archivedVendorIds}
                    onDetail={showCycle}
                    onManageVendor={handleManageVendor}
                    onEditCycle={handleManageCycleEdit}
                    onSettle={beginSettlement}
                    onVoid={voidCycle}
                    onVoidVendor={voidVendorCycle}
                  />
                </Suspense>
              )}
              {tab === "manage" && manageTab === "deletions" && (
                <Suspense fallback={<SkeletonList rows={3} />}>
                  <DeletionsList
                    deletions={deletions}
                    loading={!deletionsLoaded}
                    busy={busy}
                    onRetry={retryDeletion}
                    onCancel={cancelDeletion}
                  />
                </Suspense>
              )}
              {tab === "manage" && manageTab === "audit" && (
                <Suspense fallback={<SkeletonList rows={4} />}>
                  <AuditLog />
                </Suspense>
              )}
            </>
          )}
        </main>
        {toast && (
          <div className="toast" role="status">
            <CircleCheck size={17} />
            {toast}
          </div>
        )}
        {waitingForCatalog && (
          <Modal
            title={catalogError ? "基础数据加载失败" : "正在加载基础数据"}
            close={closeCatalogPending}
          >
            <div className="form">
              {catalogError ? (
                <>
                  <FormError error={catalogError} />
                  <div className="modal-footer">
                    <footer>
                      <button
                        type="button"
                        className="button"
                        onClick={closeCatalogPending}
                      >
                        关闭
                      </button>
                      <button
                        type="button"
                        className="button primary"
                        disabled={catalogLoading}
                        onClick={() => void ensureCatalog()}
                      >
                        重试
                      </button>
                    </footer>
                  </div>
                </>
              ) : (
                <SkeletonList rows={3} />
              )}
            </div>
          </Modal>
        )}
        <Suspense fallback={null}>
          {(form?.expense || form?.newExpense) && catalog && (
            <ExpenseForm
              expense={form?.expense}
              catalog={catalog}
              done={saved}
              close={() => setForm(null)}
            />
          )}
          {form && !form.expense && !form.newExpense && catalog && (
            <CycleForm
              account={form.upgrade || form.account}
              cycle={form.cycle}
              upgrade={!!form.upgrade}
              catalog={catalog}
              done={() => {
                if (form.upgrade) setFilter("all");
                void saved();
              }}
              close={() => setForm(null)}
            />
          )}
          {vendorManager && catalog && (
            <VendorManager
              key={`${vendorManager.id ?? "all"}:${vendorManager.action ?? "manage"}`}
              initialVendorId={vendorManager.id}
              initialAction={vendorManager.action}
              vendors={vendors}
              accounts={overview?.accounts || []}
              catalog={catalog}
              close={() => setVendorManager(null)}
              refresh={() => refresh(false, true)}
            />
          )}
          {settlement && catalog && (
            <SettleForm
              ids={settleSelection}
              expenseIds={settlement.expenseIds}
              expenseRevision={
                settlement.expenseIds.length
                  ? JSON.stringify(
                      expenses
                        .filter((e) =>
                          settlement.expenseIds.includes(e.expense.id),
                        )
                        .map((e) => [e.expense.id, e.expense.version]),
                    )
                  : ""
              }
              cycles={settleCycles}
              vendorPeriods={mergedVendorPeriods}
              archivedVendorIds={archivedVendorIds}
              catalog={catalog}
              done={saved}
              close={() => setSettlement(null)}
            />
          )}
          {startCycle && (
            <StartConfirmDialog
              key={startCycle.id}
              cycle={startCycle}
              onClose={() => setStartCycle(null)}
              onConfirmed={async () => {
                setStartCycle(null);
                await refresh(false);
                setToast("起点已确认");
              }}
            />
          )}
          {detail && (
            <DetailDialog
              detail={detail}
              currentCycle={currentCycle}
              onClose={closeDetail}
            />
          )}
          {showInbox && (
            <InboxDialog
              items={inboxItems}
              loading={inboxLoading}
              onClose={() => setShowInbox(false)}
              onOpenOrder={(orderId) => void showOrder(orderId)}
            />
          )}
          {confirm && (
            <ConfirmActionDialog
              key={confirm.text}
              confirm={confirm}
              busy={busy}
              error={error}
              onClose={() => {
                setConfirm(null);
                setError("");
              }}
              onSubmit={(memo) => void run(() => confirm.action(memo))}
            />
          )}
        </Suspense>
      </div>
    </div>
  );
}

const rootElement = document.getElementById("root");
if (rootElement) createRoot(rootElement).render(<App />);
