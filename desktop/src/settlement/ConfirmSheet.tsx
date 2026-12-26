import { useState } from "react";
import type { ConfirmState, PaymentMemo } from "./context";
import { SettlementSheet } from "./SettlementSheet";
import { FormError } from "./ui";

/** The second tap before a write; a payment also takes a note and a transfer reference. */
export function ConfirmSheet({
  confirm,
  online,
  busy,
  error,
  close,
  submit,
}: {
  confirm: ConfirmState;
  online: boolean;
  busy: boolean;
  error: string;
  close: () => void;
  submit: (memo?: PaymentMemo) => void;
}) {
  const [note, setNote] = useState("");
  const [reference, setReference] = useState("");
  return (
    <SettlementSheet
      title="确认操作"
      busy={busy}
      dirty={!!(note || reference)}
      close={close}
    >
      <p className="settlement-confirm-text">{confirm.text}</p>
      {confirm.payment && (
        <>
          <label className="settlement-field">
            <span>备注（选填）</span>
            <textarea
              maxLength={500}
              value={note}
              disabled={busy}
              onChange={(e) => setNote(e.target.value)}
            />
          </label>
          <label className="settlement-field">
            <span>转账凭证编号（选填）</span>
            <input
              maxLength={128}
              value={reference}
              disabled={busy}
              onChange={(e) => setReference(e.target.value)}
            />
          </label>
        </>
      )}
      <FormError error={error} />
      <footer>
        <button type="button" disabled={busy} onClick={close}>
          取消
        </button>
        <button
          type="button"
          className="primary"
          disabled={busy || !online}
          onClick={() =>
            submit(
              confirm.payment
                ? {
                    ...(note ? { note } : {}),
                    ...(reference ? { reference } : {}),
                  }
                : undefined,
            )
          }
        >
          {busy ? "处理中…" : "确认"}
        </button>
      </footer>
    </SettlementSheet>
  );
}
