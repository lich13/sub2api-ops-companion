import { useCallback, useEffect, useRef, useState } from "react";
import { api } from "./api";
import type { AccountState } from "./types";

function sameAccountState(a: AccountState, b: AccountState) {
  if (a.revision !== b.revision || a.error !== b.error) return false;
  if (a.active_ids.length !== b.active_ids.length) return false;
  for (let i = 0; i < a.active_ids.length; i++) {
    if (a.active_ids[i] !== b.active_ids[i]) return false;
  }
  const aa = a.accounts || [];
  const bb = b.accounts || [];
  if (aa.length !== bb.length) return false;
  for (let i = 0; i < aa.length; i++) {
    if (aa[i].id !== bb[i].id || aa[i].name !== bb[i].name) return false;
  }
  return true;
}

/** Polls which Sub2API accounts still exist and their current names, every 5 seconds while visible. */
export function useAccountState(
  userId?: number,
  options?: { initialState?: AccountState | null; paused?: boolean },
) {
  const initialState = options?.initialState ?? null;
  const paused = options?.paused ?? false;
  const [state, setState] = useState<AccountState | null>(initialState);
  const generation = useRef(0);
  const latest = useRef<AccountState | null>(initialState);
  const inFlight = useRef(0);
  const hydratedUser = useRef<number | undefined>(
    userId && initialState ? userId : undefined,
  );

  // Sync externally hydrated bootstrap snapshot without triggering a redundant fetch.
  useEffect(() => {
    if (!userId) {
      hydratedUser.current = undefined;
      latest.current = null;
      setState(null);
      return;
    }
    if (initialState && hydratedUser.current !== userId) {
      hydratedUser.current = userId;
      latest.current = initialState;
      setState(initialState);
    }
  }, [userId, initialState]);

  const refresh = useCallback(
    async (background = false) => {
      if (!userId) return;
      if (background && inFlight.current > 0) return;
      const stamp = generation.current;
      inFlight.current += 1;
      try {
        const next = await api<AccountState>("/accounts/state");
        if (
          stamp !== generation.current ||
          (latest.current &&
            latest.current.revision &&
            next.revision < latest.current.revision)
        ) {
          return;
        }
        latest.current = next;
        setState((prev) =>
          prev && sameAccountState(prev, next) ? prev : next,
        );
      } catch {
        if (stamp === generation.current) {
          setState((prev) =>
            prev
              ? { ...prev, error: "账号状态核对失败，暂保留最近列表" }
              : {
                  revision: "",
                  active_ids: [],
                  accounts: [],
                  checked_at: null,
                  error: "账号状态核对失败，暂保留最近列表",
                },
          );
        }
      } finally {
        inFlight.current = Math.max(0, inFlight.current - 1);
      }
    },
    [userId],
  );

  useEffect(() => {
    generation.current += 1;
    if (!userId) {
      latest.current = null;
      setState(null);
      return;
    }
    if (hydratedUser.current !== userId) {
      latest.current = null;
      setState(null);
      if (!paused) {
        void refresh(false);
      }
    }
    if (paused) return;
    const poll = () => {
      if (!document.hidden) void refresh(true);
    };
    const timer = setInterval(poll, 5_000);
    document.addEventListener("visibilitychange", poll);
    return () => {
      generation.current += 1;
      clearInterval(timer);
      document.removeEventListener("visibilitychange", poll);
    };
  }, [userId, paused, refresh]);

  const manualRefresh = useCallback(() => refresh(false), [refresh]);
  return { state, refresh: manualRefresh };
}
