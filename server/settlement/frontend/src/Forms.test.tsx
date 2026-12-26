// @vitest-environment jsdom

import { act } from "react";
import { describe, expect, it, vi } from "vitest";
import { CycleForm } from "./CycleForm";
import { ExpenseForm } from "./ExpenseForm";
import {
  click,
  deferred,
  flush,
  jsonResponse as response,
  renderWithDialog,
  setInputValue,
} from "./test-utils";
import type { Account, Catalog, Cycle } from "./types";

const dom = renderWithDialog();

const baseCatalog: Catalog = {
  accounts: [
    {
      id: 1,
      name: "Shared Alpha",
      platform: "claude",
      status: "active",
      deleted: false,
      created_at: "2026-09-01T00:00:00Z",
    },
  ],
  users: [
    { id: 1, name: "Alice" },
    { id: 2, name: "Bob" },
  ],
  coverage_from: "2026-01-01T00:00:00Z",
};

const baseAccount: Account = {
  id: 1,
  name: "Shared Alpha",
  platform: "claude",
  kind: "unconfigured",
  deleted: false,
  profile_version: null,
  cycle: null,
};

function inputForLabel(labelText: string) {
  const label = Array.from(dom.host!.querySelectorAll("label")).find((el) =>
    el.textContent?.includes(labelText),
  );
  const input = label?.querySelector<HTMLInputElement>("input");
  if (!input) throw new Error(`input not found: ${labelText}`);
  return input;
}

function button(text: string) {
  const btn = Array.from(
    dom.host!.querySelectorAll<HTMLButtonElement>("button"),
  ).find((el) => el.textContent?.trim() === text);
  if (!btn) throw new Error(`button not found: ${text}`);
  return btn;
}

describe("CycleForm & ExpenseForm regressions", () => {
  it("freezes CycleForm initial baseline across catalog/polling re-renders, handles clearing date_estimate, preserves historical creditor, and blocks double submit via busyRef", async () => {
    const close = vi.fn();
    const saveDeferred = deferred<Response>();
    const fetcher = vi.fn<typeof fetch>(() => saveDeferred.promise);
    vi.stubGlobal("fetch", fetcher);

    const existingCycle: Cycle = {
      id: 10,
      account_id: 1,
      name: "Shared Alpha",
      cost_fen: 5_000,
      creditor_id: 99,
      creditor_name: "Legacy Creditor",
      start: "2026-09-01T00:00:00Z",
      end: null,
      status: "open",
      settlement_id: null,
      version: 2,
      start_mode: "date_estimate",
    };

    await dom.render(
      <CycleForm
        catalog={baseCatalog}
        account={{ ...baseAccount, kind: "paid", cycle: existingCycle }}
        cycle={existingCycle}
        close={close}
        done={async () => {}}
      />,
    );

    // Historical creditor (99) not in catalog.users is preserved in select.
    const creditorSelect = Array.from(dom.host!.querySelectorAll("label"))
      .find((el) => el.textContent?.includes("垫付人"))
      ?.querySelector<HTMLSelectElement>("select")!;
    expect(creditorSelect.value).toBe("99");
    expect(
      Array.from(creditorSelect.options).some(
        (o) => o.value === "99" && o.textContent?.includes("Legacy Creditor"),
      ),
    ).toBe(true);

    // Re-rendering with a new catalog reference (e.g. from 5s poll) must NOT mark untouched form dirty.
    await dom.render(
      <CycleForm
        catalog={{
          ...baseCatalog,
          users: [{ id: 1, name: "Alice" }],
        }}
        account={{ ...baseAccount, kind: "paid", cycle: existingCycle }}
        cycle={existingCycle}
        close={close}
        done={async () => {}}
      />,
    );
    const dialog = dom.host!.querySelector("dialog")!;
    await act(async () => {
      dialog.dispatchEvent(new MouseEvent("click", { bubbles: true }));
    });
    expect(close).toHaveBeenCalledTimes(1);

    // Clearing the date input in date_estimate mode must set "" (never "T00:00:00").
    const dateInput = dom.host!.querySelector<HTMLInputElement>('input[type="date"]')!;
    setInputValue(dateInput, "");
    expect(dateInput.value).toBe("");

    // Restore valid date and trigger two synchronous clicks before React re-renders: busyRef prevents double POST/PATCH.
    setInputValue(dateInput, "2026-09-02");
    const submitBtn = button("保存");
    await act(async () => {
      submitBtn.click();
      submitBtn.click();
      await Promise.resolve();
    });
    expect(fetcher).toHaveBeenCalledTimes(1);

    await act(async () => {
      saveDeferred.resolve(response({ ok: true }));
      await Promise.resolve();
    });
    await flush();
  });

  it("freezes ExpenseForm baseline across re-renders and shows a clear hint instead of NaN% for invalid ratio input", async () => {
    const close = vi.fn();
    await dom.render(
      <ExpenseForm catalog={baseCatalog} close={close} done={async () => {}} />,
    );

    // Re-render with updated catalog users (simulating poll): untouched form stays clean so backdrop click closes.
    await dom.render(
      <ExpenseForm
        catalog={{
          ...baseCatalog,
          users: [...baseCatalog.users, { id: 3, name: "Charlie" }],
        }}
        close={close}
        done={async () => {}}
      />,
    );
    const dialog = dom.host!.querySelector("dialog")!;
    await act(async () => {
      dialog.dispatchEvent(new MouseEvent("click", { bubbles: true }));
    });
    expect(close).toHaveBeenCalledTimes(1);

    // Switch to custom ratio mode and enter invalid text "abc": must NOT show "NaN%".
    await click(button("自定义比例"));
    const ratioInputs = Array.from(
      dom.host!.querySelectorAll<HTMLInputElement>(".member-list input:not([type=checkbox])"),
    );
    expect(ratioInputs.length).toBeGreaterThanOrEqual(1);
    setInputValue(ratioInputs[0], "abc");

    expect(dom.host!.textContent).not.toContain("NaN%");
    expect(dom.host!.textContent).toContain("请输入有效比例（最多两位小数）");
    expect(inputForLabel("名称")).toBeTruthy();
  });
});
