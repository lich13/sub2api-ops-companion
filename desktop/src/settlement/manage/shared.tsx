import { CircleAlert, CircleCheck } from "lucide-react";
import { useState } from "react";
import { useSettlement } from "../context";
import { date } from "../format";
import type { NetBalance, Order } from "../types";
import { Status } from "../ui";
import "./manage.css";

export const person = (value: NetBalance, id: number | null) =>
  id === value.user_a ? value.name_a : value.name_b;

export const orderNumber = (o: Order) =>
  `订单 #${o.id}${o.batch_id ? ` · 合并单 #${o.batch_id}` : ""}`;

/** The state of a deletion job or an upstream source; the ones that only wait look like any other status. */
export function StateBadge({
  value,
  label,
}: {
  value: string;
  label?: string;
}) {
  const Icon =
    value === "ok"
      ? CircleCheck
      : value === "error" || value === "failed"
        ? CircleAlert
        : null;
  if (!Icon) return <Status value={value} label={label} />;
  return (
    <span className={`settlement-status ${value}`}>
      <Icon size={12} />
      {label}
    </span>
  );
}

/** 开始 — 结束; each timestamp stays on one line when the range wraps. */
export function Range({ start, end }: { start: string; end: string | null }) {
  return (
    <>
      <time>{date(start)}</time> — <time>{date(end)}</time>
    </>
  );
}

/** Opens a detail sheet, which appears once the server has answered. */
export function DetailButton({
  open,
  label = "明细",
}: {
  open: () => Promise<void>;
  label?: string;
}) {
  const { online } = useSettlement();
  const [loading, setLoading] = useState(false);
  return (
    <button
      type="button"
      disabled={!online || loading}
      onClick={() => {
        setLoading(true);
        void open().finally(() => setLoading(false));
      }}
    >
      {loading ? "读取中…" : label}
    </button>
  );
}
