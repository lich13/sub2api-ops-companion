import {
  ArrowUpRight,
  CircleAlert,
  CircleCheck,
  Clock3,
  LoaderCircle,
  ReceiptText,
  X,
} from "lucide-react";
import type { ReactNode } from "react";
import { statusNames } from "./labels";

const statusIcons: Record<string, typeof Clock3> = {
  pending: Clock3,
  submitted: ArrowUpRight,
  paid: CircleCheck,
  void: X,
  open: Clock3,
  settled: CircleCheck,
};

/** An order or cycle status, always as an icon with its name. */
export function Status({ value, label }: { value: string; label?: string }) {
  const Icon = statusIcons[value] || Clock3;
  return (
    <span className={`settlement-status ${value}`}>
      <Icon size={12} />
      {label || statusNames[value] || value}
    </span>
  );
}

export function Empty({
  text,
  children,
}: {
  text: string;
  children?: ReactNode;
}) {
  return (
    <div className="empty">
      <ReceiptText size={26} strokeWidth={1.4} />
      <p>{text}</p>
      {children}
    </div>
  );
}

export function Loading({ text = "正在读取" }: { text?: string }) {
  return (
    <div className="empty" role="status">
      <LoaderCircle size={22} className="spin" />
      <p>{text}</p>
    </div>
  );
}

/** Stands in for a block that is not built yet; `children` is what the shell already hands it. */
export function Placeholder({
  title,
  children,
}: {
  title: string;
  children?: ReactNode;
}) {
  return (
    <section className="settlement-placeholder" aria-label={title}>
      <strong>{title}</strong>
      <span>{children ?? "尚未实现"}</span>
    </section>
  );
}

/** An error shown where it happened; `retry` adds a 重试 button beside it. */
export function FormError({
  error,
  retry,
}: {
  error: string;
  retry?: () => void;
}) {
  return error ? (
    <p className="settlement-error bad-text" role="alert">
      <CircleAlert size={16} />
      <span>{error}</span>
      {retry && (
        <button type="button" onClick={retry}>
          重试
        </button>
      )}
    </p>
  ) : null;
}
