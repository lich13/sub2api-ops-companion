import { useCursorFeed } from "./useCursorFeed";
import type { OpsError } from "./types";

export type ErrorCategory = "degradation" | "other";

/** Each category owns its cursor and generation; snapshots never seed history. */
export function useErrorFeed(
  category: ErrorCategory,
  active: boolean,
  online: boolean,
  connectionKey: string,
) {
  return useCursorFeed<OpsError, number>({
    active,
    online,
    connectionKey,
    scopeKey: category,
    path: (before) =>
      `/errors?category=${category}${before === null ? "" : `&before_id=${before}`}`,
    keyOf: (item) => item.id,
    sort: (a, b) => b.id - a.id,
    serialize: true,
  });
}
