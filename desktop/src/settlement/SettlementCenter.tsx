import { memo } from "react";
import {
  ArrowLeft,
  Layers3,
  Plus,
  RefreshCw,
  Search,
  Settings2,
  X,
} from "lucide-react";
import { AccountCostSection } from "./accounts/AccountCostSection";
import { CycleFormSheet } from "./accounts/CycleFormSheet";
import { StartConfirmSheet } from "./accounts/StartConfirmSheet";
import { ConfirmSheet } from "./ConfirmSheet";
import {
  SettlementContext,
  type CostView,
  type ManageTab,
  type Settlement,
  type SettlementTab,
} from "./context";
import { expenseRevision } from "./derive";
import { ExpenseFormSheet } from "./expenses/ExpenseFormSheet";
import { FixedExpensesSection } from "./expenses/FixedExpensesSection";
import { VendorGroupsSection } from "./groups/VendorGroupsSection";
import { VendorManagerSheet } from "./groups/VendorManagerSheet";
import { AuditSection } from "./manage/AuditSection";
import { CycleHistorySection } from "./manage/CycleHistorySection";
import { DeletionsSection } from "./manage/DeletionsSection";
import { DetailSheet } from "./manage/DetailSheet";
import { OperationStatusSection } from "./manage/OperationStatusSection";
import { OrdersSection } from "./manage/OrdersSection";
import { SettleSheet } from "./settle/SettleSheet";
import { SettlementSheet } from "./SettlementSheet";
import { Empty, FormError, Loading } from "./ui";
import {
  useSettlementCenter,
  type SettlementCenterState,
} from "./useSettlementCenter";
import "./settlement.css";

const tabs: [SettlementTab, string, typeof Layers3][] = [
  ["accounts", "账号成本", Layers3],
  ["manage", "管理", Settings2],
];
const costViews: [CostView, string][] = [
  ["accounts", "账号费用"],
  ["expenses", "固定费用"],
];
const manageTabs: [ManageTab, string][] = [
  ["cycles", "周期"],
  ["orders", "全部订单"],
  ["audit", "操作记录"],
  ["deletions", "账号删除"],
  ["status", "运行状态"],
];
const accountFilters = [
  ["all", "全部账号"],
  ["open", "进行中"],
  ["unconfigured", "待配置"],
  ["free", "免费资源"],
];
const cycleFilters = [
  ["all", "全部周期"],
  ["open", "进行中"],
  ["settled", "已结算"],
];
const orderFilters = [
  ["all", "全部状态"],
  ["pending", "待付款"],
  ["submitted", "待管理员处理"],
  ["paid", "已结清"],
  ["void", "已作废"],
];

function Segments<T extends string>({
  label,
  options,
  value,
  select,
}: {
  label: string;
  options: [T, string][];
  value: T;
  select: (next: T) => void;
}) {
  return (
    <div className="settlement-segments" role="group" aria-label={label}>
      {options.map(([key, text]) => (
        <button
          key={key}
          type="button"
          aria-pressed={value === key}
          onClick={() => select(key)}
        >
          {text}
        </button>
      ))}
    </div>
  );
}

/** The search, the status filter and the actions of the view on screen. */
function Toolbar({
  center,
  value,
}: {
  center: SettlementCenterState;
  value: Settlement;
}) {
  const { tab, costView, manageTab, query, filter } = center;
  const accountsView = tab === "accounts" && costView === "accounts";
  const expensesView = tab === "accounts" && costView === "expenses";
  const cyclesView = tab === "manage" && manageTab === "cycles";
  const ordersView = tab === "manage" && manageTab === "orders";
  if (!accountsView && !expensesView && !cyclesView && !ordersView) return null;
  const filters = accountsView
    ? accountFilters
    : cyclesView
      ? cycleFilters
      : ordersView
        ? orderFilters
        : null;
  return (
    <div className="settlement-toolbar">
      <label className="settlement-search">
        <Search size={16} />
        <input
          placeholder={
            accountsView
              ? "搜索账号"
              : expensesView
                ? "搜索固定费用"
                : cyclesView
                  ? "搜索周期或账号"
                  : "搜索订单、账号或用户"
          }
          aria-label="搜索"
          value={query}
          onChange={(e) => center.setQuery(e.target.value)}
        />
        {query && (
          <button
            type="button"
            className="icon-button"
            aria-label="清空搜索"
            onClick={() => center.setQuery("")}
          >
            <X size={16} />
          </button>
        )}
      </label>
      {filters && (
        <select
          aria-label="状态筛选"
          value={filter}
          onChange={(e) => center.changeFilter(e.target.value)}
        >
          {filters.map(([key, text]) => (
            <option value={key} key={key}>
              {text}
            </option>
          ))}
        </select>
      )}
      {accountsView && (
        <div className="settlement-actions">
          {value.selectableCycleIds.length > 0 && !value.allVisibleSelected && (
            <button type="button" onClick={value.toggleAllVisible}>
              全选
            </button>
          )}
          <button
            type="button"
            disabled={!value.online}
            onClick={() => value.manageVendor(undefined, "create")}
          >
            新建账号组
          </button>
          {value.selected.length > 0 && (
            <>
              <button
                type="button"
                className="primary"
                disabled={!value.online}
                onClick={() => value.beginSettlement(value.selected)}
              >
                批量结算 ({value.selected.length})
              </button>
              <button type="button" onClick={value.clearSelection}>
                清空
              </button>
            </>
          )}
        </div>
      )}
      {expensesView && (
        <div className="settlement-actions">
          <button
            type="button"
            className="primary"
            disabled={!value.online}
            onClick={value.newExpense}
          >
            <Plus size={16} />
            新增固定费用
          </button>
        </div>
      )}
    </div>
  );
}

/** The sheets the shell opens for the blocks, one at a time per kind. */
function Sheets({
  center,
  value,
}: {
  center: SettlementCenterState;
  value: Settlement;
}) {
  const { form, vendorManager, settlement, startCycle, detail, confirmState } =
    center;
  const { catalog } = value;
  return (
    <>
      {(form || vendorManager || settlement) && !catalog && (
        <SettlementSheet
          title={center.catalogError ? "基础数据加载失败" : "正在加载基础数据"}
          close={center.closeCatalogPending}
        >
          {center.catalogError ? (
            <>
              <FormError error={center.catalogError} />
              <footer>
                <button type="button" onClick={center.closeCatalogPending}>
                  关闭
                </button>
                <button
                  type="button"
                  className="primary"
                  disabled={center.catalogLoading}
                  onClick={() => void center.ensureCatalog()}
                >
                  重试
                </button>
              </footer>
            </>
          ) : (
            <Loading text="正在读取基础数据" />
          )}
        </SettlementSheet>
      )}
      {form && (form.expense || form.newExpense) && catalog && (
        <ExpenseFormSheet
          expense={form.expense}
          catalog={catalog}
          done={() => void value.saved()}
          close={center.closeForm}
        />
      )}
      {form && !form.expense && !form.newExpense && catalog && (
        <CycleFormSheet
          account={form.upgrade || form.account}
          cycle={form.cycle}
          upgrade={!!form.upgrade}
          catalog={catalog}
          done={center.cycleSaved}
          close={center.closeForm}
        />
      )}
      {vendorManager && catalog && (
        <VendorManagerSheet
          key={`${vendorManager.id ?? "all"}:${vendorManager.action ?? "manage"}`}
          initialVendorId={vendorManager.id}
          initialAction={vendorManager.action}
          vendors={value.vendors}
          accounts={value.overview.accounts}
          catalog={catalog}
          close={center.closeVendorManager}
          refresh={() => value.refresh(true)}
        />
      )}
      {settlement && catalog && (
        <SettleSheet
          ids={center.settleSelection}
          expenseIds={settlement.expenseIds}
          expenseRevision={expenseRevision(
            value.expenses,
            settlement.expenseIds,
          )}
          cycles={center.settleCycles}
          vendorPeriods={value.vendorPeriods}
          archivedVendorIds={value.archivedVendorIds}
          catalog={catalog}
          done={(message) => void value.saved(message)}
          close={center.closeSettlement}
        />
      )}
      {startCycle && (
        <StartConfirmSheet
          key={startCycle.id}
          cycle={startCycle}
          close={center.closeStart}
          confirmed={center.startConfirmed}
        />
      )}
      {detail && <DetailSheet detail={detail} close={value.closeDetail} />}
      {confirmState && (
        <ConfirmSheet
          key={confirmState.text}
          confirm={confirmState}
          online={value.online}
          busy={value.busy}
          error={center.error}
          close={center.closeConfirm}
          submit={center.submitConfirm}
        />
      )}
    </>
  );
}

/**
 * The settlement page of the mobile view: the administrator's side of the
 * settlement web app. The shell owns the tabs, the toolbar, loading and the
 * sheets; each block fills its own file and reads `useSettlement()`.
 */
function SettlementCenter({
  online,
  active,
  back,
  notify,
}: {
  online: boolean;
  /** The page is on screen and the app is in the foreground. */
  active: boolean;
  back: () => void;
  notify: (message: string) => void;
}) {
  const center = useSettlementCenter({ online, active, notify });
  const { value, tab, costView, manageTab } = center;
  return (
    <section className="settlement-center" aria-label="结算中心">
      <header className="settlement-heading">
        <button className="icon-button" aria-label="返回账号" onClick={back}>
          <ArrowLeft size={20} />
        </button>
        <div className="settlement-tabs" role="tablist" aria-label="结算导航">
          {tabs.map(([key, title, Icon]) => (
            <button
              key={key}
              role="tab"
              id={`settlement-tab-${key}`}
              aria-selected={tab === key}
              aria-controls="settlement-panel"
              onClick={() => center.move(key)}
            >
              <Icon size={16} />
              {title}
            </button>
          ))}
        </div>
        <button
          className="icon-button"
          aria-label="刷新结算数据"
          disabled={!online || center.loading}
          onClick={center.retry}
        >
          <RefreshCw size={17} className={center.loading ? "spin" : ""} />
        </button>
      </header>
      {!online && (
        <p className="muted" role="status">
          当前离线，连接恢复后继续读取。
        </p>
      )}
      <FormError
        error={center.loadError}
        retry={online ? center.retry : undefined}
      />
      {center.alerts.map((message) => (
        <FormError key={message} error={message} />
      ))}
      <div
        className="settlement-panel"
        role="tabpanel"
        id="settlement-panel"
        aria-labelledby={`settlement-tab-${tab}`}
      >
        {!value ? (
          center.loadError ? (
            <Empty text="结算数据暂不可用" />
          ) : online ? (
            <Loading text="正在读取结算数据" />
          ) : (
            <Empty text="连接恢复后读取结算数据" />
          )
        ) : (
          <SettlementContext.Provider value={value}>
            {tab === "accounts" && (
              <Segments
                label="成本类型"
                options={costViews}
                value={costView}
                select={center.selectCostView}
              />
            )}
            {tab === "manage" && (
              <Segments
                label="管理视图"
                options={manageTabs}
                value={manageTab}
                select={center.selectManageTab}
              />
            )}
            <Toolbar center={center} value={value} />
            {tab === "accounts" && costView === "accounts" && (
              <>
                <VendorGroupsSection />
                <AccountCostSection />
              </>
            )}
            {tab === "accounts" && costView === "expenses" && (
              <FixedExpensesSection />
            )}
            {tab === "manage" && manageTab === "cycles" && (
              <CycleHistorySection />
            )}
            {tab === "manage" && manageTab === "orders" && <OrdersSection />}
            {tab === "manage" && manageTab === "audit" && <AuditSection />}
            {tab === "manage" && manageTab === "deletions" && (
              <DeletionsSection />
            )}
            {tab === "manage" && manageTab === "status" && (
              <OperationStatusSection />
            )}
            <Sheets center={center} value={value} />
          </SettlementContext.Provider>
        )}
      </div>
    </section>
  );
}

// Off screen the page keeps its state and waits for the props of its return.
export default memo(
  SettlementCenter,
  (prev, next) => !prev.active && !next.active,
);
