export const adaptivePollDelaysMs = [35, 80, 180, 350, 500] as const;

export function nextAdaptiveDelay(step: number): number {
  return adaptivePollDelaysMs[
    Math.min(Math.max(0, step), adaptivePollDelaysMs.length - 1)
  ];
}

/** Ramps through the adaptive steps while `active()` holds, otherwise waits `idleMs` and restarts the ramp. */
export function activePollDelay(active: () => boolean, idleMs = 2000) {
  let step = 0;
  return () => {
    if (active()) return nextAdaptiveDelay(step++);
    step = 0;
    return idleMs;
  };
}

/** Statuses of a server job that has been accepted but has not reached a terminal state. */
export const statusActive = (status: string) =>
  status === "queued" || status === "running" || status === "checking";
