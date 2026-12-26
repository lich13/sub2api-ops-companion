import { amountPattern } from "./format";
import type { Catalog } from "./types";

export const COST_ERROR = "金额最多保留两位小数";

/** 成本（元）：离开输入框时补齐两位小数。 */
export function CostInput({
  label = "成本（元）",
  value,
  required,
  disabled,
  onChange,
}: {
  label?: string;
  value: string;
  required?: boolean;
  disabled?: boolean;
  onChange: (value: string) => void;
}) {
  return (
    <label className="settlement-field">
      <span>{label}</span>
      <input
        inputMode="decimal"
        autoComplete="off"
        placeholder="0.00"
        required={required}
        value={value}
        disabled={disabled}
        onChange={(e) => onChange(e.target.value)}
        onBlur={() => {
          const fixed = amountPattern.test(value)
            ? Number(value).toFixed(2)
            : value;
          if (fixed !== value) onChange(fixed);
        }}
      />
    </label>
  );
}

/** 垫付人；`current` 是已保存但不在用户列表里的垫付人，保留为历史用户。 */
export function CreditorSelect({
  label = "垫付人",
  users,
  value,
  current,
  disabled,
  onChange,
}: {
  label?: string;
  users: Catalog["users"];
  value: number;
  current?: { id: number; name?: string };
  disabled?: boolean;
  onChange: (id: number) => void;
}) {
  return (
    <label className="settlement-field">
      <span>{label}</span>
      <select
        value={value}
        disabled={disabled}
        onChange={(e) => onChange(Number(e.target.value))}
      >
        {!!current?.id && !users.some((u) => u.id === current.id) && (
          <option value={current.id}>
            {current.name || `用户 #${current.id}`}（历史用户）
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
