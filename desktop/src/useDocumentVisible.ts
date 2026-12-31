import { useCallback, useRef, useSyncExternalStore } from "react";

function subscribeVisibility(onChange: () => void) {
  if (typeof document === "undefined") return () => {};
  document.addEventListener("visibilitychange", onChange);
  return () => document.removeEventListener("visibilitychange", onChange);
}

function getVisibilitySnapshot(): boolean {
  if (typeof document === "undefined") return true;
  return document.visibilityState !== "hidden";
}

/** Shared single-listener subscription for document visibility state. */
export function useDocumentVisible(): boolean {
  return useSyncExternalStore(
    subscribeVisibility,
    getVisibilitySnapshot,
    () => true,
  );
}

const minuteListeners = new Set<() => void>();
let minuteTimer: ReturnType<typeof setInterval> | undefined;
let minutes = 0;
function tickMinute() {
  minutes += 1;
  minuteListeners.forEach((listener) => listener());
}
function subscribeMinute(onChange: () => void) {
  if (!minuteListeners.size) {
    minuteTimer = setInterval(tickMinute, 60_000);
    document.addEventListener("visibilitychange", tickMinute);
  }
  minuteListeners.add(onChange);
  return () => {
    minuteListeners.delete(onChange);
    if (minuteListeners.size) return;
    clearInterval(minuteTimer);
    document.removeEventListener("visibilitychange", tickMinute);
  };
}

/** Draws the caller again every minute and on coming back to the page, all from one timer. */
export function useEveryMinute() {
  useSyncExternalStore(
    subscribeMinute,
    () => minutes,
    () => minutes,
  );
}

type CountdownListener = () => void;
const countdownListeners = new Set<CountdownListener>();
const activeTargets = new Map<symbol, number>();
let countdownTimer: ReturnType<typeof setTimeout> | null = null;
let countdownNow = Date.now();
let visibilityAttached = false;

function scheduleNextCountdownTick() {
  if (countdownTimer !== null) {
    clearTimeout(countdownTimer);
    countdownTimer = null;
  }
  if (!countdownListeners.size || !getVisibilitySnapshot()) return;
  const now = Date.now();
  let minDelay = Number.POSITIVE_INFINITY;
  for (const target of activeTargets.values()) {
    const seconds = Math.ceil((target - now) / 1000);
    if (!Number.isFinite(seconds) || seconds <= 0) continue;
    const unit = seconds >= 86400 ? 3600 : seconds >= 60 ? 60 : 1;
    const next = Math.floor(seconds / unit) * unit - 1;
    const delay = Math.max(1, target - now - next * 1000);
    if (delay < minDelay) minDelay = delay;
  }
  if (!Number.isFinite(minDelay)) return;
  countdownTimer = setTimeout(() => {
    countdownTimer = null;
    countdownNow = Date.now();
    countdownListeners.forEach((listener) => listener());
    scheduleNextCountdownTick();
  }, minDelay);
}

function handleCountdownWake() {
  if (!getVisibilitySnapshot()) {
    if (countdownTimer !== null) {
      clearTimeout(countdownTimer);
      countdownTimer = null;
    }
    return;
  }
  countdownNow = Date.now();
  countdownListeners.forEach((listener) => listener());
  scheduleNextCountdownTick();
}

function attachCountdownWakeListeners() {
  if (visibilityAttached || typeof document === "undefined") return;
  visibilityAttached = true;
  document.addEventListener("visibilitychange", handleCountdownWake);
  if (typeof window !== "undefined") {
    window.addEventListener("focus", handleCountdownWake);
  }
}

function detachCountdownWakeListenersIfIdle() {
  if (!visibilityAttached || countdownListeners.size > 0) return;
  visibilityAttached = false;
  if (typeof document !== "undefined") {
    document.removeEventListener("visibilitychange", handleCountdownWake);
  }
  if (typeof window !== "undefined") {
    window.removeEventListener("focus", handleCountdownWake);
  }
  if (countdownTimer !== null) {
    clearTimeout(countdownTimer);
    countdownTimer = null;
  }
}

/**
 * Shared single-timer clock for expiring rate-limit blockers.
 * Only schedules a timer while at least one mounted card has a future target timestamp.
 */
export function useSharedCountdownNow(targetMs: number | null): number {
  const tokenRef = useRef<symbol | null>(null);
  const subscribe = useCallback(
    (onStoreChange: () => void) => {
      if (targetMs === null) return () => {};
      if (!tokenRef.current) tokenRef.current = Symbol("countdown");
      const token = tokenRef.current;
      activeTargets.set(token, targetMs);
      countdownListeners.add(onStoreChange);
      attachCountdownWakeListeners();
      countdownNow = Date.now();
      scheduleNextCountdownTick();
      return () => {
        activeTargets.delete(token);
        countdownListeners.delete(onStoreChange);
        if (countdownListeners.size === 0) {
          detachCountdownWakeListenersIfIdle();
        } else {
          scheduleNextCountdownTick();
        }
      };
    },
    [targetMs],
  );
  return useSyncExternalStore(
    subscribe,
    () => countdownNow,
    () => countdownNow,
  );
}
