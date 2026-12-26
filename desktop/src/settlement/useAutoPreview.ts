import { useCallback, useEffect, useRef, useState } from "react";
import { errorMessage } from "../bridgeError";
import { api } from "./api";
import { fromInput } from "./format";
import type { Preview } from "./types";

/**
 * Keeps a settlement preview current for the selected cycles, fixed expenses
 * and cutoff: recalculates when they change (debounced while the cutoff is
 * being typed) and when the preview expires.
 */
export function useAutoPreview({
  ids,
  expenseIds,
  end,
  revision,
  paused = false,
}: {
  ids: number[];
  expenseIds: number[];
  end: string;
  revision: string;
  paused?: boolean;
}) {
  let cutoff = "";
  try {
    if (end) cutoff = fromInput(end);
  } catch {
    /* Incomplete date input. */
  }
  // The key stands for everything a preview is calculated from.
  const key = JSON.stringify([ids, expenseIds, cutoff, revision]);
  const latestKey = useRef(key);
  latestKey.current = key;
  const inputs = useRef({ ids, expenseIds, end, cutoff });
  inputs.current = { ids, expenseIds, end, cutoff };
  const [state, setState] = useState<{
    key: string;
    preview: Preview | null;
    lastPreview: Preview | null;
    error: string;
    loading: boolean;
  }>({ key: "", preview: null, lastPreview: null, error: "", loading: true });
  const [attempt, setAttempt] = useState(0);
  const stateRef = useRef(state);
  stateRef.current = state;
  const completedAttempt = useRef(-1);
  const generation = useRef(0);
  const previousEnd = useRef(end);
  const pausedRef = useRef(paused);
  pausedRef.current = paused;
  const waiters = useRef<Array<(preview: Preview | null) => void>>([]);

  const resolveWaiters = useCallback((result: Preview | null) => {
    if (!waiters.current.length) return;
    const list = waiters.current.splice(0, waiters.current.length);
    for (const resolve of list) resolve(result);
  }, []);

  useEffect(() => () => resolveWaiters(null), [resolveWaiters]);

  const refresh = useCallback(
    () =>
      new Promise<Preview | null>((resolve) => {
        if (pausedRef.current) {
          resolve(null);
          return;
        }
        waiters.current.push(resolve);
        generation.current += 1;
        setState((s) => ({ ...s, loading: true, error: "" }));
        setAttempt((x) => x + 1);
      }),
    [],
  );

  useEffect(() => {
    const { ids, expenseIds, end, cutoff } = inputs.current;
    const token = ++generation.current;
    let expiry: ReturnType<typeof setTimeout> | undefined;
    let expiredWhileHidden = false;
    const changedEnd = previousEnd.current !== end;
    previousEnd.current = end;
    if (paused) {
      resolveWaiters(null);
      return;
    }
    if (!cutoff) {
      setState((s) => ({
        key,
        preview: null,
        lastPreview: s.lastPreview,
        error: "请填写有效的结束时间",
        loading: false,
      }));
      resolveWaiters(null);
      return;
    }
    const armExpiry = (expiresAt: string) => {
      expiry = setTimeout(
        () => {
          if (token !== generation.current) return;
          if (document.hidden) {
            expiredWhileHidden = true;
          } else {
            void refresh();
          }
        },
        Math.max(0, Date.parse(expiresAt) - Date.now()),
      );
    };
    const onVisible = () => {
      if (
        !document.hidden &&
        expiredWhileHidden &&
        token === generation.current
      ) {
        expiredWhileHidden = false;
        void refresh();
      }
    };
    const current = stateRef.current;
    if (
      current.key === key &&
      !current.loading &&
      current.preview &&
      completedAttempt.current === attempt &&
      Date.parse(current.preview.expires_at) > Date.now()
    ) {
      resolveWaiters(current.preview);
      document.addEventListener("visibilitychange", onVisible);
      armExpiry(current.preview.expires_at);
      return () => {
        generation.current += 1;
        clearTimeout(expiry);
        document.removeEventListener("visibilitychange", onVisible);
      };
    }
    setState((s) => ({
      key,
      preview: null,
      lastPreview: s.lastPreview,
      error: "",
      loading: true,
    }));
    document.addEventListener("visibilitychange", onVisible);
    const timer = setTimeout(
      async () => {
        try {
          const result = await api<Preview>("/previews", "POST", {
            ids,
            expense_ids: expenseIds,
            end: cutoff,
          });
          if (token !== generation.current || latestKey.current !== key) return;
          completedAttempt.current = attempt;
          setState({
            key,
            preview: result,
            lastPreview: result,
            error: "",
            loading: false,
          });
          resolveWaiters(result);
          armExpiry(result.expires_at);
        } catch (error) {
          if (token === generation.current && latestKey.current === key) {
            setState((s) => ({
              key,
              preview: null,
              lastPreview: s.lastPreview,
              error: errorMessage(error),
              loading: false,
            }));
            resolveWaiters(null);
          }
        }
      },
      changedEnd ? 300 : 0,
    );
    return () => {
      generation.current += 1;
      clearTimeout(timer);
      clearTimeout(expiry);
      document.removeEventListener("visibilitychange", onVisible);
    };
  }, [key, attempt, paused, refresh, resolveWaiters]);

  const freshPreview =
    state.key === key && !state.loading ? state.preview : null;
  return {
    preview: freshPreview,
    lastPreview: freshPreview ?? state.lastPreview,
    stale: state.lastPreview !== null && freshPreview === null,
    loading: state.key !== key || state.loading,
    error: state.key === key ? state.error : "",
    refresh,
  };
}
