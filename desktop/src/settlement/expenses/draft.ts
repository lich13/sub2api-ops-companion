import { amountPattern, costInput, inputDate, percentPattern } from "../format";
import type { Catalog, Expense } from "../types";

/** The fields of the fixed-expense form. */
export type ExpenseValues = {
  name: string;
  cost: string;
  incurredOn: string;
  creditor: number;
  mode: Expense["allocation_mode"];
  /** The percent of every participant, by user ID; blank while the split is equal. */
  members: Record<number, string>;
};

/** An existing expense, or a new one paid today and shared by every user. */
export function expenseValues(
  expense: Expense | undefined,
  users: Catalog["users"],
): ExpenseValues {
  const mode = expense?.allocation_mode ?? "equal";
  return {
    name: expense?.name ?? "",
    cost: expense ? costInput(expense.cost_fen) : "",
    incurredOn: expense?.incurred_on ?? inputDate().slice(0, 10),
    creditor: expense?.creditor_id ?? users[0]?.id ?? 0,
    mode,
    members: Object.fromEntries(
      expense
        ? (expense.members ?? []).map((m) => [
            m.user_id,
            mode === "custom" ? ((m.weight ?? 0) / 100).toFixed(2) : "",
          ])
        : users.map((u) => [u.id, ""]),
    ),
  };
}

/** An even split in percent that adds up to exactly 100.00. */
export function equalPercents(ids: number[]): Record<number, string> {
  const each = Math.floor(10_000 / ids.length);
  const rest = 10_000 % ids.length;
  return Object.fromEntries(
    ids.map((id, i) => [id, ((each + (i < rest ? 1 : 0)) / 100).toFixed(2)]),
  );
}

/** The sum in hundredths of a percent; null while a percent is not a valid number. */
export function percentTotal(members: Record<number, string>) {
  const percents = Object.values(members);
  return percents.every((value) => percentPattern.test(value))
    ? percents.reduce((sum, value) => sum + Math.round(Number(value) * 100), 0)
    : null;
}

/** The request body for the form, or an error naming the field to correct. */
export function expenseBody(values: ExpenseValues) {
  const { cost, mode, members } = values;
  if (!amountPattern.test(cost) || Number(cost) <= 0)
    throw new Error("金额最多保留两位小数，且必须大于零");
  const ids = Object.keys(members).map(Number);
  if (!ids.length) throw new Error("请选择参与人");
  if (mode === "custom" && percentTotal(members) !== 10_000)
    throw new Error("比例最多两位小数，合计须为 100.00%");
  return {
    name: values.name.trim(),
    cost,
    incurred_on: values.incurredOn,
    creditor_id: values.creditor,
    allocation_mode: mode,
    members: ids.map((user_id) => ({
      user_id,
      ...(mode === "custom"
        ? { percent: Number(members[user_id]).toFixed(2) }
        : {}),
    })),
  };
}
