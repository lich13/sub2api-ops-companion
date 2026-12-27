import { useEffectEvent } from "react";
import {
  memo,
  useEffect,
  useMemo,
  useRef,
  useState,
  type ReactNode,
} from "react";
import {
  ArrowLeft,
  ArrowRight,
  Check,
  ChevronDown,
  GripVertical,
  Layers3,
  RefreshCw,
  Search,
  Undo2,
  X,
} from "lucide-react";
import {
  followAccountBatch,
  operationEpoch,
  operationTerminal,
  submitAccountBatch,
} from "./accountOperations";
import { accountTypeLabel, type Account, type Group } from "./types";
import { command } from "./bridge";
import { errorMessage } from "./bridgeError";
import { DegradationBadge } from "./DegradationMark";
import AccountActions, { type AccountActionItem } from "./AccountActions";
import {
  draftConflict,
  membershipZone,
  moveAccount,
  platformGroups,
  type Drafts,
  type Zone,
} from "./groupDraft";
import { isCleanEscape } from "./dialogFocus";
import "./group-manager.css";
import { priorityPlatformName, sortPriorityPlatforms } from "./priorities";

type Props = {
  accounts: Account[];
  groups: Group[];
  active: boolean;
  online: boolean;
  connectionKey: string;
  back: () => void;
  report: (error: unknown) => void;
  accountActions: (account: Account) => AccountActionItem[];
  schedule: (account: Account, disabled?: boolean) => ReactNode;
  changed: (count: number, busy: boolean) => void;
};
type Drag = { id: number; zone?: Zone };
function GroupManagerImpl(props: Props) {
  const { accounts, groups, online, active } = props;
  const [platform, setPlatform] = useState("openai"),
    [query, setQuery] = useState("");
  const [drafts, setDrafts] = useState<Drafts>({}),
    [history, setHistory] = useState<Drafts[]>([]);
  const [drag, setDrag] = useState<Drag | null>(null);
  const [busy, setBusy] = useState(false),
    [expanded, setExpanded] = useState(false),
    [message, setMessage] = useState("");
  const mounted = useRef(true),
    latest = useRef(props),
    draftRef = useRef(drafts),
    dragRef = useRef<Drag | null>(null),
    dragCoordsRef = useRef({ x: 0, y: 0 }),
    ghostRef = useRef<HTMLDivElement>(null);
  const pointer = useRef<{
    id: number;
    x: number;
    y: number;
    ready: boolean;
    timer?: ReturnType<typeof setTimeout>;
  } | null>(null);
  const batchRequest = useRef<{ signature: string; id: string } | null>(null);
  latest.current = props;
  draftRef.current = drafts;
  dragRef.current = drag;
  const accountById = useMemo(
    () => new Map(accounts.map((a) => [a.id, a])),
    [accounts],
  );
  const groupById = useMemo(
    () => new Map(groups.map((g) => [g.id, g])),
    [groups],
  );
  const platforms = useMemo(
    () =>
      active
        ? sortPriorityPlatforms(
            [
              ...new Set([...accounts, ...groups].map((item) => item.platform)),
            ].map((platform) => ({ platform })),
          )
        : [],
    [active, accounts, groups],
  );
  useEffect(() => {
    if (
      active &&
      !platforms.some((item) => item.platform === platform) &&
      platforms.length
    )
      setPlatform(platforms[0].platform);
  }, [active, platform, platforms]);
  const available = useMemo(
    () => (active ? platformGroups(groups, platform) : []),
    [active, groups, platform],
  );
  const pair = useMemo(
    () => available.slice(0, 2).map((group) => group.id),
    [available],
  );
  const pairRef = useRef(pair);
  pairRef.current = pair;
  const pending = useMemo(() => Object.values(drafts), [drafts]);
  const conflictIds = useMemo(() => {
    const out = new Set<number>();
    if (!active) return out;
    for (const d of pending) {
      if (draftConflict(d, accountById, groupById)) {
        out.add(d.id);
      }
    }
    return out;
  }, [active, pending, accountById, groupById]);
  const conflicts = useMemo(
    () => (active ? pending.filter((d) => conflictIds.has(d.id)) : []),
    [active, pending, conflictIds],
  );
  const candidates = useMemo(
    () =>
      active
        ? accounts
            .filter((a) => a.platform === platform)
            .sort(
              (a, b) => a.name.localeCompare(b.name, "zh-CN") || a.id - b.id,
            )
        : [],
    [active, accounts, platform],
  );
  const normalizedQuery = query.trim().toLocaleLowerCase();
  const matches = (a: Account) =>
    !normalizedQuery ||
    `${a.name} #${a.id}`.toLocaleLowerCase().includes(normalizedQuery);
  const notifyChanges = useEffectEvent(props.changed);
  useEffect(() => {
    notifyChanges(pending.length, busy);
  }, [pending.length, busy]);
  useEffect(() => {
    mounted.current = true;
    return () => {
      mounted.current = false;
      clearTimeout(pointer.current?.timer);
    };
  }, []);
  useEffect(() => {
    if (!active) {
      clearTimeout(pointer.current?.timer);
      pointer.current = null;
      setDrag(null);
    }
  }, [active]);
  useEffect(() => {
    const ids = new Set(accounts.map((account) => account.id));
    const keepLive = (value: Drafts): Drafts =>
      Object.values(value).every((draft) => ids.has(draft.id))
        ? value
        : Object.fromEntries(
            Object.entries(value).filter(([, draft]) => ids.has(draft.id)),
          );
    if (Object.values(draftRef.current).some((draft) => !ids.has(draft.id)))
      setMessage("已删除账号的分组草稿已失效");
    setDrafts(keepLive);
    setHistory((values) =>
      values.some((item) =>
        Object.values(item).some((draft) => !ids.has(draft.id)),
      )
        ? values.map(keepLive)
        : values,
    );
  }, [accounts]);

  function move(id: number, zone: Zone) {
    const account = accountById.get(id);
    if (!account || !latest.current.online || busy) return;
    const before = draftRef.current,
      next = moveAccount(before, account, pairRef.current, zone);
    if (next !== before) {
      setHistory((h) => [...h, before]);
      setDrafts(next);
    }
    setMessage("");
  }
  useEffect(() => {
    const escape = (event: KeyboardEvent) => {
      if (active && isCleanEscape(event)) {
        clearTimeout(pointer.current?.timer);
        pointer.current = null;
        setDrag(null);
      }
    };
    window.addEventListener("keydown", escape);
    return () => window.removeEventListener("keydown", escape);
  }, [active]);
  const dragging = !!drag;
  useEffect(() => {
    if (!dragging) return;
    let frame = 0;
    const scroll = () => {
      const surface = document.querySelector(".content") as HTMLElement | null;
      if (dragRef.current && surface) {
        const bounds = surface.getBoundingClientRect();
        const y = dragCoordsRef.current.y;
        if (y < bounds.top + 60) surface.scrollTop -= 9;
        if (y > bounds.bottom - 70) surface.scrollTop += 9;
      }
      frame = requestAnimationFrame(scroll);
    };
    frame = requestAnimationFrame(scroll);
    return () => cancelAnimationFrame(frame);
  }, [dragging]);
  const moveFrameRef = useRef<number | null>(null);
  function cancelMoveFrame() {
    if (moveFrameRef.current !== null) {
      cancelAnimationFrame(moveFrameRef.current);
      moveFrameRef.current = null;
    }
  }
  useEffect(() => () => cancelMoveFrame(), []);
  function updateGhostCoords(x: number, y: number) {
    dragCoordsRef.current = { x, y };
    if (ghostRef.current) {
      ghostRef.current.style.transform = `translate3d(${x + 12}px, ${y + 12}px, 0)`;
    }
  }
  function pointerDown(event: React.PointerEvent, id: number) {
    if (!online || busy || event.button !== 0) return;
    event.stopPropagation();
    event.currentTarget.setPointerCapture(event.pointerId);
    const item = {
      id,
      x: event.clientX,
      y: event.clientY,
      ready: event.pointerType !== "touch",
      timer: undefined as ReturnType<typeof setTimeout> | undefined,
    };
    pointer.current = item;
    updateGhostCoords(item.x, item.y);
    if (!item.ready)
      item.timer = setTimeout(() => {
        item.ready = true;
        updateGhostCoords(item.x, item.y);
        setDrag({ id });
      }, 350);
  }
  function applyHoveredZone(id: number, x: number, y: number) {
    const zone = document
      .elementFromPoint(x, y)
      ?.closest<HTMLElement>("[data-drop-zone]")?.dataset.dropZone as
      Zone | undefined;
    const prev = dragRef.current;
    if (!prev || prev.id !== id || prev.zone !== zone) {
      setDrag({ id, zone });
    }
  }
  function pointerMove(event: React.PointerEvent) {
    const item = pointer.current;
    if (!item) return;
    if (
      !item.ready &&
      Math.hypot(event.clientX - item.x, event.clientY - item.y) > 9
    ) {
      clearTimeout(item.timer);
      cancelMoveFrame();
      pointer.current = null;
      return;
    }
    if (
      !item.ready ||
      (Math.hypot(event.clientX - item.x, event.clientY - item.y) < 5 &&
        !dragRef.current)
    )
      return;
    updateGhostCoords(event.clientX, event.clientY);
    if (!dragRef.current) {
      applyHoveredZone(item.id, event.clientX, event.clientY);
      return;
    }
    if (moveFrameRef.current === null) {
      moveFrameRef.current = requestAnimationFrame(() => {
        moveFrameRef.current = null;
        const activeItem = pointer.current;
        if (!activeItem) return;
        const { x, y } = dragCoordsRef.current;
        applyHoveredZone(activeItem.id, x, y);
      });
    }
  }
  function pointerUp(event: React.PointerEvent) {
    const item = pointer.current;
    clearTimeout(item?.timer);
    cancelMoveFrame();
    pointer.current = null;
    const current = dragRef.current;
    const zone = document
      .elementFromPoint(event.clientX, event.clientY)
      ?.closest<HTMLElement>("[data-drop-zone]")?.dataset.dropZone as
      Zone | undefined;
    if (current && item && zone) move(item.id, zone);
    setDrag(null);
  }
  async function apply() {
    if (busy || !online || !pending.length) return;
    if (conflicts.length) {
      setMessage("账号或分组已变化，请先处理冲突");
      setExpanded(true);
      return;
    }
    const epoch = operationEpoch(),
      connection = props.connectionKey;
    const current = () =>
      mounted.current &&
      operationEpoch() === epoch &&
      latest.current.connectionKey === connection;
    setBusy(true);
    setMessage("");
    try {
      const targets = pending.map((draft) => ({
        account_id: draft.id,
        expected_version: draft.version,
        payload: {
          scope_group_ids: draft.scope,
          group_ids: draft.target.filter((id) => draft.scope.includes(id)),
        },
      }));
      const signature = JSON.stringify(targets);
      if (batchRequest.current?.signature !== signature)
        batchRequest.current = { signature, id: crypto.randomUUID() };
      const batch = await submitAccountBatch(
        "groups",
        targets,
        batchRequest.current.id,
      );
      await followAccountBatch(
        batch,
        (value) => {
          const finished = value.items.every((j) =>
            operationTerminal.has(j.status),
          );
          // Retrying what failed is a new batch; the same ID only returns this one.
          if (finished) batchRequest.current = null;
          const completed = value.items.filter(
            (j) => j.status === "completed" && j.result?.verified,
          );
          const pendingById = new Map(pending.map((d) => [d.id, d]));
          setDrafts((all) => {
            const next = { ...all };
            for (const job of completed) {
              const original = pendingById.get(job.account_id);
              if (
                original &&
                JSON.stringify(next[job.account_id]) ===
                  JSON.stringify(original)
              )
                delete next[job.account_id];
            }
            return next;
          });
          if (completed.length) setHistory([]);
          const failed = value.items.filter(
            (j) => operationTerminal.has(j.status) && j.status !== "completed",
          );
          setMessage(
            `已保存 ${completed.length} 个账号${failed.length ? `；${failed.map((j) => `${j.account_name}：${j.reason}`).join("；")}` : finished ? "" : "；其余已排队"}`,
          );
          if (completed.length === value.items.length) setExpanded(false);
        },
        current,
      );
    } catch (error) {
      if (current()) setMessage(errorMessage(error));
    } finally {
      if (current()) {
        setBusy(false);
        void command("refresh").catch(props.report);
      }
    }
  }
  function card(a: Account) {
    const dirty = drafts[a.id],
      conflict = !!dirty && conflictIds.has(a.id);
    return (
      <article
        key={a.id}
        className={`group-account${dirty ? " dirty" : ""}${drag?.id === a.id ? " dragging" : ""}`}
      >
        <button
          className="group-grip"
          aria-label={`拖动 ${a.name} #${a.id}`}
          disabled={!online || busy}
          onPointerDown={(e) => pointerDown(e, a.id)}
          onPointerMove={pointerMove}
          onPointerUp={pointerUp}
          onPointerCancel={() => {
            clearTimeout(pointer.current?.timer);
            pointer.current = null;
            setDrag(null);
          }}
          onClick={(e) => e.stopPropagation()}
        >
          <GripVertical size={16} />
        </button>
        <div className="group-account-identity">
          <strong>{a.name}</strong>
          <span className="group-account-meta">
            <span>#{a.id}</span>
            <span>{accountTypeLabel(a.type)}</span>
            <DegradationBadge account={a} />
            {!a.available && (
              <span className="group-account-status">
                {a.blockers[0]?.label || "不可调度"}
              </span>
            )}
            {dirty && (
              <span className={conflict ? "bad-text" : "group-dirty-label"}>
                {conflict ? "冲突" : "待应用"}
              </span>
            )}
          </span>
        </div>
        {props.schedule(a, busy || !!drag)}
        <AccountActions
          items={props.accountActions(a)}
          label={`${a.name}操作`}
          active={active}
          contextKey={`${props.connectionKey}:${platform}:${pair.join(",")}`}
          disabled={busy || !!drag}
        />
      </article>
    );
  }
  function zone(zone: Zone, label: string, values: Account[], extra = "") {
    const matched = normalizedQuery ? values.filter(matches) : values;
    return (
      <section
        className={`membership-zone zone-${zone} ${extra}${drag?.zone === zone ? " drop-over" : ""}`}
        data-drop-zone={pair.length ? zone : undefined}
        role="group"
        aria-label={label}
      >
        <header>
          <h3>{label}</h3>
          <span>{values.length}</span>
        </header>
        <div className="membership-accounts">
          {matched.map(card)}
          {!matched.length && (
            <span className="group-empty">
              {query ? "无匹配账号" : "暂无账号"}
            </span>
          )}
        </div>
      </section>
    );
  }
  if (!active) return null;
  const groupName = (id: number) => groupById.get(id)?.name || `#${id}`;
  const regionLeft: Account[] = [];
  const regionBoth: Account[] = [];
  const regionRight: Account[] = [];
  const unassigned: Account[] = [];
  const others: Account[] = [];
  const pairCounts = new Map<number, number>();
  for (const a of candidates) {
    const memberIds = drafts[a.id]?.target ?? a.group_ids;
    for (const pid of pair) {
      if (memberIds.includes(pid)) {
        pairCounts.set(pid, (pairCounts.get(pid) ?? 0) + 1);
      }
    }
    const z = membershipZone(memberIds, pair);
    if (z === "left") regionLeft.push(a);
    else if (z === "both") regionBoth.push(a);
    else if (z === "right") regionRight.push(a);
    else if (memberIds.some((id) => groupById.has(id))) others.push(a);
    else unassigned.push(a);
  }
  return (
    <section className="group-manager">
      <div className="group-manager-toolbar">
        <button
          className="icon-button"
          aria-label="返回账号"
          onClick={props.back}
        >
          <ArrowLeft size={20} />
        </button>
        <div className="group-platforms" role="tablist" aria-label="分组平台">
          {platforms.map(({ platform: id }) => (
            <button
              key={id}
              role="tab"
              aria-selected={platform === id}
              className={platform === id ? "active" : ""}
              disabled={busy || !!drag}
              onClick={() => {
                setPlatform(id);
                setQuery("");
              }}
            >
              {priorityPlatformName(id)}
            </button>
          ))}
        </div>
        <label className="group-search">
          <Search size={16} />
          <input
            value={query}
            placeholder="搜索名称或账号 ID"
            aria-label="搜索分组账号"
            onChange={(e) => setQuery(e.target.value)}
          />
        </label>
        <button
          className="icon-button"
          aria-label="刷新分组"
          disabled={!online || busy}
          onClick={() => void command("refresh").catch(props.report)}
        >
          <RefreshCw size={17} />
        </button>
      </div>
      {available.length > 0 && (
        <>
          <div className="group-map-heading">
            {pair.map((id, index) => (
              <div
                key={id}
                className={index ? "group-heading-right" : "group-heading-left"}
              >
                <i />
                <div>
                  <strong>{groupName(id)}</strong>
                  <span>#{id}</span>
                </div>
                <b>{pairCounts.get(id) ?? 0}</b>
              </div>
            ))}
          </div>
          <div className={`group-map${pair.length === 1 ? " single" : ""}`}>
            {zone(
              "left",
              pair.length > 1 ? `仅 ${groupName(pair[0])}` : groupName(pair[0]),
              regionLeft,
            )}
            {pair.length > 1 && (
              <>
                {zone("both", "两组共有", regionBoth)}
                {zone("right", `仅 ${groupName(pair[1])}`, regionRight)}
              </>
            )}
          </div>
        </>
      )}
      {!available.length && (
        <div className="group-no-groups">
          <Layers3 size={24} />
          <span>此平台没有分组</span>
        </div>
      )}
      <div className="group-pool">
        {zone("none", "待分组", unassigned, "unassigned")}
        {others.length > 0 && zone("none", "其他分组", others, "other-groups")}
      </div>
      {!!pending.length && (
        <div className="group-draft-panel">
          <div className="group-draft-toolbar">
            <button
              className="text-button"
              onClick={() => setExpanded(!expanded)}
            >
              <span>{pending.length} 个账号待应用</span>
              <ChevronDown size={15} />
            </button>
            <div>
              <button
                disabled={busy || !history.length}
                onClick={() => {
                  const before = history.at(-1);
                  if (before) {
                    setDrafts(before);
                    setHistory(history.slice(0, -1));
                    setMessage("");
                  }
                }}
              >
                <Undo2 size={15} />
                撤销
              </button>
              <button
                disabled={busy}
                onClick={() => {
                  setDrafts({});
                  setHistory([]);
                  setMessage("");
                }}
              >
                放弃全部
              </button>
              <button
                className="primary"
                disabled={!online || busy || !!conflicts.length}
                onClick={() => void apply()}
              >
                <Check size={16} />
                {busy ? "正在保存" : `应用变更 ${pending.length}`}
              </button>
            </div>
          </div>
          {expanded && (
            <ul className="group-draft-list">
              {pending.map((d) => (
                <li key={d.id}>
                  <strong>
                    {d.name} #{d.id}
                  </strong>
                  <span>
                    {d.original.map(groupName).join("、") || "待分组"}
                    <ArrowRight size={14} />
                    {d.target.map(groupName).join("、") || "待分组"}
                  </span>
                  {conflictIds.has(d.id) && (
                    <button
                      onClick={() => {
                        setDrafts((all) => {
                          const next = { ...all };
                          delete next[d.id];
                          return next;
                        });
                        setHistory([]);
                      }}
                    >
                      放弃冲突项
                    </button>
                  )}
                </li>
              ))}
            </ul>
          )}
        </div>
      )}
      {message && (
        <div className="group-result" role="status">
          {message}
          <button
            className="icon-button"
            aria-label="关闭结果"
            onClick={() => setMessage("")}
          >
            <X size={14} />
          </button>
        </div>
      )}
      {drag && (
        <div
          ref={ghostRef}
          className="group-drag-ghost"
          style={{
            left: 0,
            top: 0,
            transform: `translate3d(${dragCoordsRef.current.x + 12}px, ${dragCoordsRef.current.y + 12}px, 0)`,
          }}
        >
          {accountById.get(drag.id)?.name}
          <span>#{drag.id}</span>
        </div>
      )}
    </section>
  );
}

const GroupManager = memo(
  GroupManagerImpl,
  (prev, next) =>
    !prev.active && !next.active && prev.connectionKey === next.connectionKey,
);
export default GroupManager;
