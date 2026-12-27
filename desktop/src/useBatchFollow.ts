import { useEffect, useEffectEvent } from "react";
import { followAccountBatch, type OperationBatch } from "./accountOperations";
import { ignoredFailure } from "./bridgeError";
import { statusActive } from "./pollBackoff";

/**
 * Follows a submitted batch until none of its items is queued, running or
 * checking. Stops while `enabled` is false and resumes from the latest batch.
 * A read cut off by the background is no failure; `enabled` has to follow the
 * foreground for it to resume.
 */
export function useBatchFollow(
  batch: OperationBatch | null,
  enabled: boolean,
  accept: (batch: OperationBatch) => void,
  fail: (error: unknown) => void,
) {
  const onAccept = useEffectEvent(accept);
  const onFail = useEffectEvent(fail);
  const follow = useEffectEvent((alive: () => boolean) => {
    if (!batch) return;
    void followAccountBatch(
      batch,
      (next) => {
        if (next !== batch) onAccept(next);
      },
      alive,
    ).catch((error) => {
      if (alive() && !ignoredFailure(error)) onFail(error);
    });
  });
  const following =
    enabled && !!batch?.items.some((job) => statusActive(job.status));
  const batchId = batch?.batch_id;
  useEffect(() => {
    if (!following) return;
    let alive = true;
    follow(() => alive);
    return () => {
      alive = false;
    };
  }, [following, batchId]);
}
