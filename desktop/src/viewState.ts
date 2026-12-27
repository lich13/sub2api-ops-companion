import { syncServerCapabilities } from "./capabilities";
import { connectionIdentity, type Account, type ViewState } from "./types";

let latestObservedAt = "";
const observedSubscribers = new Set<() => void>();
export function publishObservedAt(next: string | null | undefined) {
  const value = next ?? "";
  if (value !== latestObservedAt) {
    latestObservedAt = value;
    for (const cb of observedSubscribers) cb();
  }
}
export function subscribeObservedStore(cb: () => void) {
  observedSubscribers.add(cb);
  return () => {
    observedSubscribers.delete(cb);
  };
}
export function getObservedSnapshot() {
  return latestObservedAt;
}

export function deepSameJson(a: unknown, b: unknown): boolean {
  if (Object.is(a, b)) return true;
  if (a == null || b == null) return false;
  if (typeof a !== "object" || typeof b !== "object") return false;
  if (Array.isArray(a) || Array.isArray(b)) {
    if (!Array.isArray(a) || !Array.isArray(b) || a.length !== b.length)
      return false;
    for (let i = 0; i < a.length; i++) {
      if (!deepSameJson(a[i], b[i])) return false;
    }
    return true;
  }
  const objA = a as Record<string, unknown>;
  const objB = b as Record<string, unknown>;
  const keysA = Object.keys(objA);
  const keysB = Object.keys(objB);
  if (keysA.length !== keysB.length) return false;
  for (let i = 0; i < keysA.length; i++) {
    const key = keysA[i];
    if (!Object.prototype.hasOwnProperty.call(objB, key)) return false;
    if (!deepSameJson(objA[key], objB[key])) return false;
  }
  return true;
}

function shareSnapshotAccounts(
  prevAccounts: Account[],
  nextAccounts: Account[],
): Account[] {
  if (prevAccounts === nextAccounts || !prevAccounts.length)
    return nextAccounts;
  const prevById = new Map<number, Account>();
  for (let i = 0; i < prevAccounts.length; i++) {
    const item = prevAccounts[i];
    prevById.set(item.id, item);
  }
  let allSameOrderAndRef = prevAccounts.length === nextAccounts.length;
  const shared = new Array<Account>(nextAccounts.length);
  for (let i = 0; i < nextAccounts.length; i++) {
    const nextItem = nextAccounts[i];
    const prevItem = prevById.get(nextItem.id);
    if (prevItem && deepSameJson(prevItem, nextItem)) {
      shared[i] = prevItem;
      if (allSameOrderAndRef && prevAccounts[i] !== prevItem) {
        allSameOrderAndRef = false;
      }
    } else {
      shared[i] = nextItem;
      allSameOrderAndRef = false;
    }
  }
  return allSameOrderAndRef ? prevAccounts : shared;
}

function keepSame<T>(prev: T, next: T): T {
  return deepSameJson(prev, next) ? prev : next;
}

export function noteIncomingState(next: ViewState) {
  publishObservedAt(next.snapshot?.observed_at);
  syncServerCapabilities(
    connectionIdentity(next),
    next.connected,
    next.key_quota_fast_read,
    next.operation_long_poll,
    next.settlement,
  );
}

export function mergeIncomingState(
  prev: ViewState,
  next: ViewState,
): ViewState {
  if (connectionIdentity(prev) !== connectionIdentity(next)) return next;
  const preferences = keepSame(prev.preferences, next.preferences);
  if (!prev.snapshot || !next.snapshot) return { ...next, preferences };
  if (
    prev.snapshot_revision &&
    prev.snapshot_revision === next.snapshot_revision
  ) {
    return deepSameJson(
      { ...prev, snapshot: null },
      { ...next, snapshot: null },
    )
      ? prev
      : { ...next, preferences, snapshot: prev.snapshot };
  }
  return {
    ...next,
    preferences,
    snapshot: {
      ...next.snapshot,
      accounts: shareSnapshotAccounts(
        prev.snapshot.accounts,
        next.snapshot.accounts,
      ),
      groups: keepSame(prev.snapshot.groups, next.snapshot.groups),
      recoveries: keepSame(prev.snapshot.recoveries, next.snapshot.recoveries),
    },
  };
}
