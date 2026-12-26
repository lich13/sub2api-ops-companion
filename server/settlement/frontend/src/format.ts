export const APP_VERSION =
  typeof __APP_VERSION__ !== "undefined" ? __APP_VERSION__ : "";

export function formatVersion(value = APP_VERSION) {
  const trimmed = value.trim();
  if (!trimmed) return "";
  return trimmed.startsWith("v") ? trimmed : `v${trimmed}`;
}

const integerFormat = new Intl.NumberFormat("zh-CN");
const decimal2Format = new Intl.NumberFormat("zh-CN", {
  minimumFractionDigits: 2,
  maximumFractionDigits: 2,
});
const dateSecondFormat = new Intl.DateTimeFormat("zh-CN", {
  timeZone: "Asia/Shanghai",
  year: "numeric",
  month: "2-digit",
  day: "2-digit",
  hour: "2-digit",
  minute: "2-digit",
  second: "2-digit",
  hour12: false,
});
const dateMinuteFormat = new Intl.DateTimeFormat("zh-CN", {
  timeZone: "Asia/Shanghai",
  year: "numeric",
  month: "2-digit",
  day: "2-digit",
  hour: "2-digit",
  minute: "2-digit",
  hour12: false,
});

export function money(fen: number) {
  const n = Math.abs(fen);
  return (
    (fen < 0 ? "-" : "") +
    "¥" +
    integerFormat.format(Math.floor(n / 100)) +
    "." +
    String(n % 100).padStart(2, "0")
  );
}

type ShareAmount = {
  amount_fen: number | null;
  share: string | null;
  pending?: boolean;
};

/** A share whose amount is not decided yet (e.g. upstream records blocked); never show it as ¥0.00. */
export function pendingShare(value: ShareAmount) {
  return !!value.pending || value.amount_fen == null || value.share == null;
}

export function shareMoney(value: ShareAmount) {
  return pendingShare(value) ? "待定" : money(value.amount_fen!);
}

export function sharePercent(value: ShareAmount) {
  return pendingShare(value)
    ? "待定"
    : `${(Number(value.share) * 100).toFixed(2)}%`;
}

export function costInput(fen: number) {
  return (fen / 100).toFixed(2);
}

export function consumption(value: string) {
  return "$" + decimal2Format.format(Number(value));
}

const usdFormat = new Intl.NumberFormat("zh-CN", {
  minimumFractionDigits: 2,
  maximumFractionDigits: 4,
});

/** Upstream quota amounts are USD-denominated and often tiny, so keep up to 4 decimals. */
export function usd(value: string) {
  return "$" + usdFormat.format(Number(value));
}

const ratioFormat = new Intl.NumberFormat("en-US", {
  maximumFractionDigits: 4,
  useGrouping: false,
});

export function ratio(value: number | string) {
  return ratioFormat.format(Number(value)) + "×";
}

export function billedMoney(value: string) {
  const number = Number(value);
  if (number > 0 && number < 0.005) return "不足 ¥0.01";
  return "¥" + decimal2Format.format(number);
}

export function date(
  value?: string | null,
  precision: "second" | "minute" = "second",
) {
  if (!value) return "进行中";
  return (precision === "second" ? dateSecondFormat : dateMinuteFormat).format(
    new Date(value),
  );
}

export function inputDate(value = new Date().toISOString()) {
  return new Date(new Date(value).getTime() + 8 * 3600_000)
    .toISOString()
    .slice(0, 19);
}

export function fromInput(value: string) {
  const trimmed = value.trim();
  if (!trimmed) throw new Error("请填写有效的时间");
  const parsed = new Date(trimmed + "+08:00");
  if (Number.isNaN(parsed.getTime())) throw new Error("请填写有效的时间");
  return parsed.toISOString();
}

export function errorMessage(error: unknown) {
  return error instanceof Error ? error.message : String(error);
}

export function isAbortError(error: unknown) {
  return error instanceof DOMException
    ? error.name === "AbortError"
    : error instanceof Error && error.name === "AbortError";
}

export const amountPattern = /^(0|[1-9][0-9]{0,9})(\.[0-9]{1,2})?$/;
export const percentPattern = /^(0|[1-9][0-9]{0,2})(\.[0-9]{1,2})?$/;
export const ratePattern = /^(?:0|[1-9][0-9]*)(?:\.[0-9]{1,6})?$/;
