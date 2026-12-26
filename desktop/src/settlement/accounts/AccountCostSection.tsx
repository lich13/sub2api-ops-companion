import { ChevronRight, CircleAlert } from "lucide-react";
import { useSettlement } from "../context";
import {
  date,
  money,
  pendingShare,
  ratio,
  shareMoney,
  sharePercent,
} from "../format";
import { labelOf, upstreamStatusNames, upstreamWeighted } from "../labels";
import type { Account, Cycle, UpstreamSummary } from "../types";
import { Empty, Status } from "../ui";
import "./accounts.css";

const kindNames: Record<string, string> = {
  unconfigured: "待配置",
  free: "免费",
};

function Period({ account: a, cycle }: { account: Account; cycle: Cycle }) {
  const estimated = !a.start_confirmed ? a.start_mode : undefined;
  return (
    <>
      {estimated === "date_estimate" ? (
        <>
          约 <time>{date(a.start_lower)}</time> —{" "}
          <time>{date(a.start_upper)}</time>
        </>
      ) : estimated === "minute_estimate" ? (
        <>
          约 <time>{date(a.start_lower, "minute")}</time>
        </>
      ) : (
        <time>{date(cycle.start)}</time>
      )}
      {cycle.end ? (
        <>
          {" "}
          — <time>{date(cycle.end)}</time>
        </>
      ) : (
        " 起"
      )}
    </>
  );
}

function AccountStatus({ account: a }: { account: Account }) {
  if (a.kind !== "paid")
    return (
      <span className="settlement-status">{kindNames[a.kind] ?? a.kind}</span>
    );
  const warning = a.data_error
    ? "记录不完整"
    : a.start_warning
      ? "起点未确认"
      : a.cost_warning || (a.drift ? "记录有差异" : "");
  if (!warning) return <Status value={a.cycle?.status || "open"} />;
  return (
    <span className="settlement-status account-cost-warning">
      <CircleAlert size={12} />
      {warning}
    </span>
  );
}

function upstreamText(value: UpstreamSummary) {
  if (value.basis === "local") return "本地消费比例（已手动切换）";
  return [
    upstreamWeighted(value) ? value.label : "本地消费比例",
    value.status && labelOf(upstreamStatusNames, value.status),
    value.ratio != null && `平均倍率 ${ratio(value.ratio)}`,
  ]
    .filter(Boolean)
    .join(" · ");
}

function Costs({
  account: a,
  cycle,
  syncError,
}: {
  account: Account;
  cycle: Cycle;
  syncError: string | null;
}) {
  const pending = a.allocation_pending;
  const share =
    a.data_error || pending
      ? "—"
      : a.mine
        ? sharePercent(a.mine)
        : sharePercent({ amount_fen: 0, share: "0" });
  const amount = pending
    ? "待账单拆分"
    : a.data_error || (syncError && cycle.status === "open")
      ? "—"
      : a.mine
        ? shareMoney(a.mine)
        : money(0);
  const width =
    a.mine && !a.data_error && !pending && !pendingShare(a.mine)
      ? Math.min(100, Number(a.mine.share) * 100)
      : 0;
  return (
    <dl className="account-cost-facts">
      <div>
        <dt>成本</dt>
        <dd>
          {pending ? "待账单拆分" : money(cycle.cost_fen)}
          {cycle.cost_kind === "estimated" && (
            <small className="account-cost-note">待重新配置</small>
          )}
        </dd>
      </div>
      <div>
        <dt>垫付人</dt>
        <dd>{a.creditor_name || "—"}</dd>
      </div>
      <div>
        <dt>我的占比</dt>
        <dd>
          {share}
          <span className="account-cost-meter" aria-hidden="true">
            <span style={{ width: `${width}%` }} />
          </span>
        </dd>
      </div>
      <div>
        <dt>预计分摊</dt>
        <dd>
          {amount}
          {a.mine?.self_covered && <small>自行承担</small>}
        </dd>
      </div>
      {a.upstream && (
        <div className="account-cost-upstream">
          <dt>分摊依据</dt>
          <dd>{upstreamText(a.upstream)}</dd>
        </div>
      )}
    </dl>
  );
}

/** 账号成本 › 账号费用：不在账号组内的账号，及其周期、起点确认与结算入口。 */
export function AccountCostSection() {
  const {
    online,
    overview,
    vendors,
    filteredAccounts,
    selected,
    toggle,
    confirmStart,
    upgradeAccount,
    editCycle,
    beginSettlement,
    showCycle,
  } = useSettlement();
  if (!filteredAccounts.length)
    return (
      <Empty
        text={
          vendors.some((v) => !v.archived_at) ? "暂无独立账号" : "暂无账号成本"
        }
      />
    );
  return (
    <ul className="account-costs" aria-label="独立账号">
      {filteredAccounts.map((a) => {
        const { cycle } = a;
        const open = cycle?.status === "open" ? cycle : undefined;
        const paid = a.kind === "paid" && cycle ? cycle : undefined;
        const payable = paid && open;
        const name = (
          <span>
            <strong>{a.name}</strong>
            <small>
              {a.kind === "free" ? (
                "免费资源"
              ) : paid ? (
                <Period account={a} cycle={paid} />
              ) : (
                a.platform || "—"
              )}
            </small>
            {a.deleted && (
              <small className="account-cost-note">
                主站已删除 · 待结清本期
              </small>
            )}
            <AccountStatus account={a} />
          </span>
        );
        return (
          <li key={a.id}>
            <div className="account-cost-head">
              {payable && (
                <label className="account-cost-check">
                  <input
                    type="checkbox"
                    aria-label={`选择 ${a.name}`}
                    checked={selected.includes(payable.id)}
                    onChange={() => toggle(payable.id)}
                  />
                </label>
              )}
              {cycle ? (
                <button
                  type="button"
                  className="account-cost-name"
                  aria-label={`${a.name} 周期明细`}
                  onClick={() => void showCycle(cycle.id)}
                >
                  {name}
                  <ChevronRight size={16} />
                </button>
              ) : (
                <div className="account-cost-name">{name}</div>
              )}
            </div>
            {paid && (
              <Costs account={a} cycle={paid} syncError={overview.sync_error} />
            )}
            <div className="account-cost-actions">
              {open && !a.start_confirmed && (
                <button
                  type="button"
                  disabled={!online}
                  onClick={() => confirmStart(open)}
                >
                  确认起点
                </button>
              )}
              {a.kind === "free" ? (
                <button
                  type="button"
                  disabled={!online}
                  onClick={() => upgradeAccount(a)}
                >
                  升级付费
                </button>
              ) : !a.deleted || open ? (
                <button
                  type="button"
                  disabled={!online}
                  onClick={() => editCycle(a, open)}
                >
                  {open
                    ? "修改成本"
                    : a.kind === "unconfigured"
                      ? "配置"
                      : "新周期"}
                </button>
              ) : null}
              {payable && (
                <button
                  type="button"
                  disabled={!online}
                  onClick={() => beginSettlement([payable.id])}
                >
                  结算
                </button>
              )}
            </div>
          </li>
        );
      })}
    </ul>
  );
}
