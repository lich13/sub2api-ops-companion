import {
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
  type Dispatch,
  type SetStateAction,
} from "react";
import { errorMessage, ignoredFailure } from "../bridgeError";
import { useDocumentVisible } from "../useDocumentVisible";
import { deepSameJson } from "../viewState";
import { api, failureStatus } from "./api";
import type {
  ConfirmState,
  CostView,
  DetailState,
  FormState,
  ManageTab,
  PaymentMemo,
  Settlement,
  SettlementTab,
} from "./context";
import {
  accountView,
  collectCycles,
  filterAccounts,
  filterExpenses,
  liveCatalog,
  liveHistory,
  liveOverview,
  liveVendors,
  mergeVendorPeriods,
} from "./derive";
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
  HistoryReply,
  NetBalance,
  NetDetail,
  NetPayment,
  Order,
  OrderDetail,
  Overview,
  Vendor,
  VendorsReply,
} from "./types";
import { useAccountState } from "./useAccountState";
import {
  currentPeriod,
  expandVendorSelection,
  visibleVendorGroups,
  type GroupAction,
} from "./vendors";

/** Keeps the previous object when a poll returns the same data, so nothing re-renders. */
function setIfChanged<T>(
  setter: Dispatch<SetStateAction<T>>,
  next: NoInfer<T>,
) {
  setter((prev) => (deepSameJson(prev, next) ? prev : next));
}

/**
 * State of the settlement page: what the shell loads and keeps fresh, the tabs
 * and toolbar, and which sheet is open. Loading and polling stop while the page
 * is hidden, in the background or offline, and resume with a reload.
 */
export function useSettlementCenter({
  online,
  active,
  notify,
}: {
  online: boolean;
  active: boolean;
  notify: (message: string) => void;
}) {
  const visible = useDocumentVisible();
  const enabled = online && active && visible;

  const [me, setMe] = useState<Actor | null>(null);
  const [overviewSource, setOverview] = useState<Overview | null>(null);
  const [bootstrapAccountState, setBootstrapAccountState] =
    useState<AccountState | null>(null);
  const [attempt, setAttempt] = useState(0);
  const [reloadCount, setReloadCount] = useState(0);
  const [loading, setLoading] = useState(false);
  const [loadError, setLoadError] = useState("");
  const [error, setError] = useState("");

  const [catalogSource, setCatalog] = useState<Catalog | null>(null);
  const [catalogLoading, setCatalogLoading] = useState(false);
  const [catalogError, setCatalogError] = useState("");
  const catalogPromise = useRef<Promise<Catalog | null> | null>(null);

  const [vendorsSource, setVendors] = useState<Vendor[]>([]);
  const [vendorRevision, setVendorRevision] = useState("");
  const vendorsFullLoaded = useRef(false);
  const vendorsSequence = useRef(0);

  const [orders, setOrders] = useState<Order[]>([]);
  const [balances, setBalances] = useState<NetBalance[]>([]);
  const [payments, setPayments] = useState<NetPayment[]>([]);
  const [ordersLoaded, setOrdersLoaded] = useState(false);
  const [expenses, setExpenses] = useState<ExpenseCalculation[]>([]);
  const [expensesLoaded, setExpensesLoaded] = useState(false);
  const [historySource, setHistory] = useState<HistoryReply>({ cycles: [] });
  const [historyLoaded, setHistoryLoaded] = useState(false);
  const [deletions, setDeletions] = useState<DeletionJob[]>([]);
  const [deletionsLoaded, setDeletionsLoaded] = useState(false);

  const [tab, setTab] = useState<SettlementTab>("accounts");
  const [costView, setCostView] = useState<CostView>("accounts");
  const [manageTab, setManageTab] = useState<ManageTab>("cycles");
  const [query, setQuery] = useState("");
  const [filter, setFilter] = useState("all");
  const [selected, setSelected] = useState<number[]>([]);

  const [form, setForm] = useState<FormState | null>(null);
  const [vendorManager, setVendorManager] = useState<{
    id?: number;
    action?: GroupAction;
  } | null>(null);
  const [settlement, setSettlement] = useState<{
    ids: number[];
    expenseIds: number[];
  } | null>(null);
  const [startCycle, setStartCycle] = useState<Cycle | null>(null);
  const [detail, setDetail] = useState<DetailState | null>(null);
  const detailSequence = useRef(0);
  const [confirmState, setConfirm] = useState<ConfirmState | null>(null);
  const [busy, setBusy] = useState(false);
  const busyRef = useRef(false);

  const manageCycles = tab === "manage" && manageTab === "cycles";
  // Read by a refresh that was already in flight when the group sheet opened.
  const needFullVendorsRef = useRef(false);
  needFullVendorsRef.current = !!vendorManager || manageCycles;

  const { state: accountState, refresh: refreshAccountState } = useAccountState(
    me?.id,
    {
      initialState: bootstrapAccountState,
      paused:
        !enabled ||
        (tab !== "accounts" && !form && !vendorManager && !settlement),
    },
  );
  const view = useMemo(() => accountView(accountState), [accountState]);
  const overview = useMemo(
    () => overviewSource && liveOverview(overviewSource, view),
    [overviewSource, view],
  );
  const catalog = useMemo(
    () => catalogSource && liveCatalog(catalogSource, view),
    [catalogSource, view],
  );
  const history = useMemo(
    () => liveHistory(historySource, view),
    [historySource, view],
  );
  const vendors = useMemo(
    () => liveVendors(vendorsSource, vendorRevision, view),
    [vendorsSource, vendorRevision, view],
  );
  const vendorPeriods = useMemo(
    () => mergeVendorPeriods(vendors, history),
    [vendors, history],
  );
  const openVendorPeriods = useMemo(
    () => vendorPeriods.filter((p) => p.status === "open"),
    [vendorPeriods],
  );
  const archivedVendorIds = useMemo(
    () => new Set(vendors.filter((v) => !!v.archived_at).map((v) => v.id)),
    [vendors],
  );
  const cycles = useMemo(
    () => collectCycles(overview?.accounts || [], history, vendors, view),
    [overview, history, vendors, view],
  );

  // The page says it at the top, which a scrolled list hides, so a toast says it too.
  const fail = useCallback(
    (e: unknown) => {
      if (ignoredFailure(e)) return;
      setError(errorMessage(e));
      notify(errorMessage(e));
    },
    [notify],
  );

  const closeDetail = useCallback(() => {
    detailSequence.current += 1;
    setDetail(null);
  }, []);

  const ensureCatalog = useCallback(async (): Promise<Catalog | null> => {
    if (catalogSource) return catalogSource;
    if (catalogPromise.current) return catalogPromise.current;
    setCatalogLoading(true);
    setCatalogError("");
    const promise = api<Catalog>("/catalog")
      .then((res) => {
        setCatalog(res);
        return res;
      })
      .catch((e: unknown) => {
        // Cut off by going to the background: the reload on return reads it.
        if (!ignoredFailure(e)) setCatalogError(errorMessage(e));
        return null;
      })
      .finally(() => {
        catalogPromise.current = null;
        setCatalogLoading(false);
      });
    catalogPromise.current = promise;
    return promise;
  }, [catalogSource]);

  const loadFullVendors = useCallback(async () => {
    // Counted only when it reads: a reload in flight keeps its answer otherwise.
    if (vendorsFullLoaded.current) return;
    vendorsSequence.current += 1;
    const seq = vendorsSequence.current;
    try {
      const reply = await api<VendorsReply>("/vendors");
      if (seq !== vendorsSequence.current) return;
      vendorsFullLoaded.current = true;
      setIfChanged(setVendors, reply.vendors);
      setVendorRevision(reply.account_revision || "");
    } catch (e) {
      if (seq === vendorsSequence.current && !ignoredFailure(e))
        setError(errorMessage(e));
    }
  }, []);

  // The account being set up was deleted in Sub2API meanwhile.
  useEffect(() => {
    if (!view.active) return;
    const editedNewAccount =
      form?.upgrade?.id ?? (!form?.cycle ? form?.account?.id : undefined);
    if (editedNewAccount && !view.active.has(editedNewAccount)) {
      setForm(null);
      fail("账号已删除，请选择其他账号");
    }
  }, [view, form, fail]);

  // One request for the first screen: the actor, the overview, the account groups and the live account list.
  const loaded = !!me;
  const bootstrapped = useRef(false);
  useEffect(() => {
    if (!enabled || loaded) return;
    let cancelled = false;
    setLoading(true);
    api<BootstrapData>("/bootstrap")
      .then((data) => {
        if (cancelled) return;
        bootstrapped.current = true;
        vendorsFullLoaded.current = false;
        setLoadError("");
        setBootstrapAccountState(data.account_state);
        setOverview(data.overview);
        setVendors(data.vendors.vendors);
        setVendorRevision(data.vendors.account_revision || "");
        setMe(data.me);
      })
      .catch((e: unknown) => {
        if (!cancelled && !ignoredFailure(e)) setLoadError(errorMessage(e));
      })
      .finally(() => {
        if (!cancelled) setLoading(false);
      });
    return () => {
      cancelled = true;
    };
  }, [enabled, loaded, attempt]);

  const refreshing = useRef(false);
  const refreshSequence = useRef(0);
  // From a write, a manual refresh or a change of view until it is answered; a
  // poll makes up for one that failed.
  const fullReadDue = useRef(false);
  async function refresh(background = false, throwOnError = false) {
    if (!me) return;
    if (background && refreshing.current) return;
    refreshing.current = true;
    if (!background) fullReadDue.current = true;
    refreshSequence.current += 1;
    const sequence = refreshSequence.current;
    const needOverview = !overviewSource || tab !== "manage" || manageCycles;
    const needCatalog =
      !!form ||
      !!vendorManager ||
      !!settlement ||
      (!!catalogSource && !background && (tab === "accounts" || manageCycles));
    // The history and the full groups are large, so a poll leaves them out.
    const needHistory = manageCycles && fullReadDue.current;
    const needFullVendors = !!vendorManager || manageCycles;
    const needVendors = needFullVendors
      ? fullReadDue.current || !vendorsFullLoaded.current
      : (tab === "accounts" && costView === "accounts") || !!settlement;
    let vendorsSeq = 0;
    if (needVendors) {
      vendorsSequence.current += 1;
      vendorsSeq = vendorsSequence.current;
    }
    const needOrders = tab === "manage" && manageTab === "orders";
    const needExpenses =
      (tab === "accounts" && costView === "expenses") ||
      !!form?.expense ||
      !!form?.newExpense ||
      !!settlement?.expenseIds.length;
    const needDeletions = tab === "manage" && manageTab === "deletions";
    if (!background) setLoading(true);
    try {
      const [
        nextOverview,
        nextCatalog,
        nextVendors,
        orderBundle,
        nextExpenses,
        past,
        jobs,
      ] = await Promise.all([
        needOverview ? api<Overview>("/overview") : null,
        needCatalog ? api<Catalog>("/catalog") : null,
        needVendors
          ? api<VendorsReply>(
              needFullVendors ? "/vendors" : "/vendors?view=summary",
            )
          : null,
        // The App acts for the administrator, so orders cover every user.
        needOrders
          ? Promise.all([
              api<{ orders: Order[] }>("/orders?scope=all"),
              api<{ balances: NetBalance[] }>("/netting/balances?scope=all"),
              api<{ payments: NetPayment[] }>("/netting/payments?scope=all"),
            ])
          : null,
        needExpenses
          ? api<{ expenses: ExpenseCalculation[] }>("/expenses")
          : null,
        needHistory ? api<HistoryReply>("/history") : null,
        needDeletions
          ? api<{ items: DeletionJob[] }>("/account-deletions")
          : null,
      ]);
      if (sequence !== refreshSequence.current) return;
      fullReadDue.current = false;
      setLoadError("");
      if (nextOverview) setIfChanged(setOverview, nextOverview);
      if (nextCatalog) setIfChanged(setCatalog, nextCatalog);
      if (
        nextVendors &&
        vendorsSeq === vendorsSequence.current &&
        (needFullVendors || !needFullVendorsRef.current)
      ) {
        vendorsFullLoaded.current = needFullVendors;
        setIfChanged(setVendors, nextVendors.vendors);
        setVendorRevision(nextVendors.account_revision || "");
      }
      if (orderBundle) {
        const [raw, net, paid] = orderBundle;
        setIfChanged(setOrders, raw.orders);
        setIfChanged(setBalances, net.balances);
        setIfChanged(setPayments, paid.payments);
        setOrdersLoaded(true);
      }
      if (nextExpenses) {
        setIfChanged(setExpenses, nextExpenses.expenses);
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
      if (sequence === refreshSequence.current && !ignoredFailure(e)) {
        setLoadError(errorMessage(e));
      }
      if (throwOnError) throw e;
    } finally {
      if (sequence === refreshSequence.current) {
        refreshing.current = false;
        setLoading(false);
      }
    }
  }

  async function run(action: () => Promise<unknown>, message = "已保存") {
    if (busyRef.current) return;
    busyRef.current = true;
    setBusy(true);
    setError("");
    try {
      await action();
      setConfirm(null);
      setSelected([]);
      notify(message);
      await refresh(false);
    } catch (e) {
      // A conflict closes the confirmation, which is where other failures are shown.
      if (failureStatus(e) === 409) {
        fail(e);
        setConfirm(null);
        closeDetail();
        await refresh(false);
      } else setError(errorMessage(e));
    } finally {
      busyRef.current = false;
      setBusy(false);
    }
  }

  async function saved(message = "已保存") {
    setError("");
    setForm(null);
    setSettlement(null);
    setSelected([]);
    notify(message);
    await Promise.all([refreshAccountState(), refresh(false)]);
  }

  // The context hands out stable wrappers; these always see the current state.
  const latest = useRef({ refresh, run, saved });
  latest.current = { refresh, run, saved };
  const stable = useMemo(
    () => ({
      refresh: (throwOnError = false) =>
        latest.current.refresh(false, throwOnError),
      run: (action: () => Promise<unknown>, message?: string) =>
        latest.current.run(action, message),
      saved: (message?: string) => latest.current.saved(message),
    }),
    [],
  );

  // Reload when the view changes or the page comes back, then every 10 seconds.
  useEffect(() => {
    if (!loaded || !enabled) return;
    const fresh = bootstrapped.current;
    bootstrapped.current = false;
    const firstScreen = tab === "accounts" && costView === "accounts";
    // These blocks load their own data and need nothing from the shell.
    const selfLoaded =
      tab === "manage" && (manageTab === "audit" || manageTab === "status");
    if (!(fresh && firstScreen) && !selfLoaded) {
      void latest.current.refresh(false);
    }
    const timer = setInterval(() => {
      if (!refreshing.current) void latest.current.refresh(true);
    }, 10_000);
    return () => {
      refreshing.current = false;
      refreshSequence.current += 1;
      setLoading(false);
      clearInterval(timer);
    };
  }, [loaded, enabled, tab, manageTab, costView]);

  // An account created in Sub2API since the overview was read shows up at once.
  const discoveredAccounts = useRef("");
  useEffect(() => {
    if (
      !enabled ||
      !overviewSource ||
      !(tab !== "manage" || manageTab === "cycles") ||
      !accountState?.accounts ||
      accountState.error
    )
      return;
    const known = new Set(overviewSource.accounts.map((a) => a.id));
    const added = accountState.active_ids
      .filter((id) => !known.has(id))
      .sort((a, b) => a - b)
      .join(",");
    if (added && added !== discoveredAccounts.current)
      void latest.current.refresh(false);
    discoveredAccounts.current = added;
  }, [enabled, accountState, overviewSource, tab, manageTab]);

  function retry() {
    setLoadError("");
    setReloadCount((n) => n + 1);
    if (me) void refresh(false);
    else setAttempt((n) => n + 1);
  }

  function move(next: SettlementTab) {
    closeDetail();
    setTab(next);
    setSelected([]);
    setQuery("");
    setFilter("all");
    setError("");
  }
  function selectCostView(next: CostView) {
    closeDetail();
    setCostView(next);
    setQuery("");
    setSelected([]);
    setError("");
  }
  function selectManageTab(next: ManageTab) {
    closeDetail();
    setManageTab(next);
    setSelected([]);
    setFilter("all");
    setQuery("");
    setError("");
  }
  function changeFilter(next: string) {
    setFilter(next);
    if (tab !== "accounts") {
      setSelected([]);
      return;
    }
    // A selection survives the filter only while its cycle is still open.
    const openIds = new Set([
      ...(overview?.accounts.flatMap((a) =>
        a.cycle?.status === "open" ? [a.cycle.id] : [],
      ) || []),
      ...vendors.flatMap(
        (v) => currentPeriod(v)?.members?.map((c) => c.id) || [],
      ),
    ]);
    setSelected((prev) => prev.filter((id) => openIds.has(id)));
  }

  const filteredAccounts = useMemo(
    () => filterAccounts(overview?.accounts || [], query, filter),
    [overview, query, filter],
  );
  const visibleVendors = useMemo(
    () => visibleVendorGroups(vendors, overview?.accounts || [], query, filter),
    [vendors, overview, query, filter],
  );
  const filteredExpenses = useMemo(
    () => filterExpenses(expenses, query),
    [expenses, query],
  );
  const selectableCycleIds = useMemo(
    () => [
      ...new Set([
        ...visibleVendors.flatMap(
          ({ period }) => period?.members?.map((c) => c.id) || [],
        ),
        ...filteredAccounts.flatMap((a) =>
          a.kind === "paid" && a.cycle?.status === "open" ? [a.cycle.id] : [],
        ),
      ]),
    ],
    [visibleVendors, filteredAccounts],
  );
  const allVisibleSelected =
    selectableCycleIds.length > 0 &&
    selectableCycleIds.every((id) => selected.includes(id));

  const toggle = useCallback((id: number) => {
    setSelected((s) =>
      s.includes(id) ? s.filter((x) => x !== id) : [...s, id],
    );
  }, []);
  const toggleGroup = useCallback((ids: number[]) => {
    const group = new Set(ids);
    setSelected((prev) =>
      prev.some((id) => group.has(id))
        ? prev.filter((id) => !group.has(id))
        : [...new Set([...prev, ...ids])],
    );
  }, []);
  const toggleAllVisible = useCallback(() => {
    const visibleIds = new Set(selectableCycleIds);
    setSelected((prev) =>
      allVisibleSelected
        ? prev.filter((id) => !visibleIds.has(id))
        : [...new Set([...prev, ...selectableCycleIds])],
    );
  }, [allVisibleSelected, selectableCycleIds]);
  const clearSelection = useCallback(() => setSelected([]), []);

  const editCycle = useCallback(
    (account?: Account, cycle?: Cycle) => {
      void ensureCatalog();
      setForm({ ...(account ? { account } : {}), ...(cycle ? { cycle } : {}) });
    },
    [ensureCatalog],
  );
  const upgradeAccount = useCallback(
    (upgrade: Account) => {
      void ensureCatalog();
      setForm({ upgrade });
    },
    [ensureCatalog],
  );
  const newExpense = useCallback(() => {
    void ensureCatalog();
    setForm({ newExpense: true });
  }, [ensureCatalog]);
  const editExpense = useCallback(
    (expense: ExpenseCalculation) => {
      void ensureCatalog();
      setForm({ expense });
    },
    [ensureCatalog],
  );
  const manageVendor = useCallback(
    (id?: number, action?: GroupAction) => {
      needFullVendorsRef.current = true;
      void ensureCatalog();
      void loadFullVendors();
      setVendorManager({ id, action });
    },
    [ensureCatalog, loadFullVendors],
  );
  const beginSettlement = useCallback(
    (ids: number[]) => {
      void ensureCatalog();
      setSettlement({
        ids: expandVendorSelection(ids, openVendorPeriods),
        expenseIds: [],
      });
    },
    [ensureCatalog, openVendorPeriods],
  );
  const settleExpense = useCallback(
    (expenseId: number) => {
      void ensureCatalog();
      setSettlement({ ids: [], expenseIds: [expenseId] });
    },
    [ensureCatalog],
  );

  const showDetail = useCallback(
    async (load: () => Promise<DetailState>) => {
      detailSequence.current += 1;
      const ticket = detailSequence.current;
      try {
        const value = await load();
        if (ticket === detailSequence.current) setDetail(value);
      } catch (e) {
        if (ticket === detailSequence.current) fail(e);
      }
    },
    [fail],
  );
  const showCycle = useCallback(
    (id: number) =>
      showDetail(async () => ({
        snapshot: await api<Calculation>(`/cycles/${id}`),
      })),
    [showDetail],
  );
  const showOrder = useCallback(
    (id: number) => showDetail(() => api<OrderDetail>(`/orders/${id}`)),
    [showDetail],
  );
  const showNetting = useCallback(
    (value: NetBalance | NetPayment) =>
      showDetail(async () => ({
        netting: await api<NetDetail>(
          "id" in value
            ? `/netting/payments/${value.id}`
            : `/netting/balances/${value.user_a}/${value.user_b}`,
        ),
      })),
    [showDetail],
  );
  const showExpense = useCallback((item: ExpenseCalculation) => {
    detailSequence.current += 1;
    setDetail({ snapshot: item });
  }, []);
  const confirm = useCallback((next: ConfirmState) => {
    setError("");
    setConfirm(next);
  }, []);
  const voidCycle = useCallback(
    (cycle: Cycle) =>
      confirm({
        text: `作废「${cycle.name}」本次结算，并恢复为待重算周期`,
        action: () => api(`/settlements/${cycle.settlement_id}/void`, "POST"),
      }),
    [confirm],
  );
  const voidVendorPeriod = useCallback(
    (cycle: Cycle) => {
      const id = cycle.vendor_period_id;
      const version =
        vendorPeriods.find((p) => p.id === id)?.version ??
        cycle.vendor_period_version;
      confirm({
        text: `作废「${cycle.vendor_period_name || cycle.name}」整组结算？待处理删号将取消，已归档空组将自动恢复。`,
        action: () => api(`/vendor-periods/${id}/void`, "POST", { version }),
      });
    },
    [confirm, vendorPeriods],
  );
  const voidExpense = useCallback(
    ({ expense }: ExpenseCalculation) =>
      confirm({
        text: `作废「${expense.name}」本次结算？已报已付或结清的账目无法作废。`,
        action: () => api(`/settlements/${expense.settlement_id}/void`, "POST"),
      }),
    [confirm],
  );

  const settleSelection = useMemo(
    () => expandVendorSelection(settlement?.ids || [], openVendorPeriods),
    [settlement?.ids, openVendorPeriods],
  );
  const settleCycles = useMemo(
    () =>
      settleSelection
        .map((id) => cycles.get(id))
        .filter((cycle): cycle is Cycle => !!cycle),
    [settleSelection, cycles],
  );

  const value: Settlement | null =
    me && overview
      ? {
          me,
          online,
          enabled,
          reloadCount,
          busy,
          overview,
          accountState,
          accountView: view,
          catalog,
          vendors,
          vendorPeriods,
          archivedVendorIds,
          cycles,
          expenses,
          expensesLoaded,
          history,
          historyLoaded,
          orders,
          balances,
          payments,
          ordersLoaded,
          deletions,
          deletionsLoaded,
          tab,
          costView,
          manageTab,
          query,
          filter,
          selected,
          filteredAccounts,
          visibleVendors,
          filteredExpenses,
          selectableCycleIds,
          allVisibleSelected,
          refresh: stable.refresh,
          refreshAccountState,
          run: stable.run,
          saved: stable.saved,
          notify,
          fail,
          toggle,
          toggleGroup,
          toggleAllVisible,
          clearSelection,
          editCycle,
          upgradeAccount,
          confirmStart: setStartCycle,
          newExpense,
          editExpense,
          manageVendor,
          beginSettlement,
          settleExpense,
          voidCycle,
          voidVendorPeriod,
          voidExpense,
          showCycle,
          showOrder,
          showNetting,
          showExpense,
          closeDetail,
          confirm,
        }
      : null;

  const alerts = [
    ...new Set(
      [
        !confirmState ? error : "",
        tab !== "manage" ? overview?.sync_error : "",
        tab !== "manage"
          ? accountState?.error || overview?.account_sync_error
          : "",
      ].filter((message): message is string => !!message),
    ),
  ];

  return {
    /** Null until the first load succeeds. */
    value,
    loading,
    loadError,
    retry,
    alerts,
    error,
    tab,
    costView,
    manageTab,
    query,
    filter,
    move,
    selectCostView,
    selectManageTab,
    setQuery,
    changeFilter,

    catalogLoading,
    catalogError,
    ensureCatalog,
    form,
    vendorManager,
    settlement,
    settleSelection,
    settleCycles,
    startCycle,
    detail,
    confirmState,
    closeForm: () => setForm(null),
    closeVendorManager: () => setVendorManager(null),
    closeSettlement: () => setSettlement(null),
    closeStart: () => setStartCycle(null),
    /** Closes whichever sheet is still waiting for the catalog. */
    closeCatalogPending: () => {
      setForm(null);
      setVendorManager(null);
      setSettlement(null);
      setCatalogError("");
    },
    cycleSaved: () => {
      // The upgraded account is paid now and would drop out of a kind filter.
      if (form?.upgrade) setFilter("all");
      void saved();
    },
    startConfirmed: async () => {
      setStartCycle(null);
      await refresh(false);
      notify("起点已确认");
    },
    closeConfirm: () => {
      setConfirm(null);
      setError("");
    },
    submitConfirm: (memo?: PaymentMemo) => {
      if (confirmState)
        void run(() => confirmState.action(memo), confirmState.message);
    },
  };
}

export type SettlementCenterState = ReturnType<typeof useSettlementCenter>;
