import type { ReactNode } from "react";
import "./settle.css";

/** 名称与数值成对的列表，数值靠右，过长时换行。 */
export function Facts({ children }: { children: ReactNode }) {
  return <dl className="settle-facts">{children}</dl>;
}

export function Fact({
  label,
  warning = false,
  children,
}: {
  label: ReactNode;
  warning?: boolean;
  children: ReactNode;
}) {
  return (
    <div>
      <dt>{label}</dt>
      <dd className={warning ? "is-warning" : undefined}>{children}</dd>
    </div>
  );
}
