import type { Catalog } from "../types";

/** Who paid. A saved creditor missing from the user list stays selectable as a former user. */
export function CreditorField({
  label,
  value,
  users,
  saved,
  disabled,
  onChange,
}: {
  label: string;
  value: number;
  users: Catalog["users"];
  saved?: { id: number; name?: string };
  disabled: boolean;
  onChange: (id: number) => void;
}) {
  const former =
    saved && saved.id > 0 && !users.some((u) => u.id === saved.id) && saved;
  return (
    <label className="settlement-field">
      <span>{label}</span>
      <select
        value={value}
        disabled={disabled}
        onChange={(e) => onChange(Number(e.target.value))}
      >
        {former && (
          <option value={former.id}>
            {former.name || `用户 #${former.id}`}（历史用户）
          </option>
        )}
        {users.map((u) => (
          <option key={u.id} value={u.id}>
            {u.name}
          </option>
        ))}
      </select>
    </label>
  );
}
