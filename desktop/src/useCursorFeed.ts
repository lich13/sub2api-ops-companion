import { useCallback, useEffect, useRef, useState } from "react";
import { api } from "./bridge";
import { errorMessage } from "./bridgeError";

type CursorPage<T, C> = {
  items: T[];
  next_cursor: C | null;
};

type CursorFeedOptions<T, C> = {
  active: boolean;
  online: boolean;
  connectionKey: string;
  scopeKey?: string;
  path: (before: C | null) => string;
  keyOf: (item: T) => string | number;
  sort?: (a: T, b: T) => number;
  serialize?: boolean;
  onError?: (error: unknown) => void;
  /** Reads one page, for a list whose reply has another shape. */
  read?: (path: string) => Promise<CursorPage<T, C>>;
};

/**
 * Shared cursor-paginated feed with generation guards, dedup-by-key, and
 * connectionKey reset isolation.
 */
export function useCursorFeed<T, C extends string | number>({
  active,
  online,
  connectionKey,
  scopeKey = "",
  path,
  keyOf,
  sort,
  serialize = false,
  onError,
  read = (page) => api<CursorPage<T, C>>("GET", page),
}: CursorFeedOptions<T, C>) {
  const feedKey = scopeKey ? `${connectionKey}:${scopeKey}` : connectionKey;
  const emptyRef = useRef<T[]>([]);
  const [feed, setFeed] = useState<{
    key: string;
    items: T[];
    cursor: C | null;
    error: string;
  }>({ key: feedKey, items: emptyRef.current, cursor: null, error: "" });
  const [loading, setLoading] = useState(false);
  const cursorState = useRef<{ key: string; cursor: C | null }>({
    key: feedKey,
    cursor: null,
  });
  const generation = useRef(0);
  const queue = useRef<Promise<unknown>>(Promise.resolve());
  const latest = useRef({
    active,
    online,
    feedKey,
    path,
    keyOf,
    sort,
    onError,
    read,
  });
  useEffect(() => {
    latest.current = {
      active,
      online,
      feedKey,
      path,
      keyOf,
      sort,
      onError,
      read,
    };
  });

  const load = useCallback(
    (mode: "replace" | "more" = "replace") => {
      if (!latest.current.active || !latest.current.online) {
        return Promise.resolve(false);
      }
      const before =
        mode === "more" && cursorState.current.key === feedKey
          ? cursorState.current.cursor
          : null;
      if (mode === "more" && before === null) return Promise.resolve(false);
      const epoch = ++generation.current;
      setLoading(true);
      setFeed((prev) =>
        prev.key === feedKey
          ? prev.error
            ? { ...prev, error: "" }
            : prev
          : {
              key: feedKey,
              items: emptyRef.current,
              cursor: null,
              error: "",
            },
      );
      const valid = () =>
        epoch === generation.current &&
        latest.current.active &&
        latest.current.online &&
        latest.current.feedKey === feedKey;

      const execute = async () => {
        if (!valid()) return false;
        try {
          const response = await latest.current.read(
            latest.current.path(before),
          );
          if (!valid()) return false;
          cursorState.current = {
            key: feedKey,
            cursor: response.next_cursor,
          };
          const getKey = latest.current.keyOf;
          const compare = latest.current.sort;
          setFeed((prev) => {
            const combined =
              mode === "more" && prev.key === feedKey
                ? [...prev.items, ...response.items]
                : response.items;
            const merged = [
              ...new Map(combined.map((item) => [getKey(item), item])).values(),
            ];
            if (compare) merged.sort(compare);
            return {
              key: feedKey,
              items: merged,
              cursor: response.next_cursor,
              error: "",
            };
          });
          return true;
        } catch (reason) {
          if (valid()) {
            latest.current.onError?.(reason);
            setFeed((prev) => ({
              key: feedKey,
              items: prev.key === feedKey ? prev.items : emptyRef.current,
              cursor: prev.key === feedKey ? prev.cursor : null,
              error: errorMessage(reason),
            }));
          }
          return false;
        } finally {
          if (valid()) {
            setLoading(false);
          }
        }
      };

      if (serialize) {
        const next = queue.current.then(execute, execute);
        queue.current = next.catch(() => {});
        return next;
      }
      return execute();
    },
    [feedKey, serialize],
  );

  useEffect(() => {
    if (active && online) void load();
    else setLoading(false);
    return () => {
      generation.current = generation.current + 1;
    };
  }, [active, online, feedKey, load]);

  const current = feed.key === feedKey;
  return {
    items: current ? feed.items : emptyRef.current,
    cursor: current ? feed.cursor : null,
    error: current ? feed.error : "",
    loading,
    load,
    refresh: useCallback(() => load("replace"), [load]),
    loadMore: useCallback(() => load("more"), [load]),
  };
}
