import { X } from "lucide-react";
import { useState, type ReactNode } from "react";
import { ConfirmDiscardDialog } from "../ConfirmDiscardDialog";
import { Sheet } from "../Sheet";

/**
 * The frame every settlement sheet uses: a title, a close button and the body.
 *
 * `busy` is a write in flight: nothing closes the sheet until it ends.
 * `dirty` is unsaved input: closing asks before discarding it, and a tap on
 * the backdrop does nothing.
 */
export function SettlementSheet({
  title,
  eyebrow,
  close,
  busy = false,
  dirty = false,
  children,
}: {
  title: string;
  eyebrow?: string;
  close: () => void;
  busy?: boolean;
  dirty?: boolean;
  children: ReactNode;
}) {
  const [confirmDiscard, setConfirmDiscard] = useState(false);
  const dismiss = () => {
    if (dirty) setConfirmDiscard(true);
    else close();
  };
  return (
    <>
      <Sheet
        label={title}
        backdropClassName="modal-backdrop modal-backdrop--sheet"
        className="settlement-sheet"
        tabIndex={-1}
        inert={confirmDiscard}
        focusActive={!confirmDiscard}
        locked={busy}
        onEscape={dismiss}
        onBack={() => {
          if (confirmDiscard) setConfirmDiscard(false);
          else dismiss();
        }}
        onBackdrop={() => {
          if (!dirty) close();
        }}
      >
        <header>
          <div>
            {eyebrow && <span className="eyebrow">{eyebrow}</span>}
            <h2>{title}</h2>
          </div>
          <button
            type="button"
            className="icon-button"
            aria-label={`关闭${title}`}
            disabled={busy}
            onClick={dismiss}
          >
            <X size={19} />
          </button>
        </header>
        {children}
      </Sheet>
      <ConfirmDiscardDialog
        open={confirmDiscard}
        onCancel={() => setConfirmDiscard(false)}
        onConfirm={close}
      />
    </>
  );
}
