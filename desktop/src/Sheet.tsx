import { useRef, type FormEventHandler, type ReactNode } from "react";
import {
  isCleanEscape,
  useBackdropDismiss,
  useDialogFocus,
} from "./dialogFocus";
import { useBackAction } from "./mobile";

/**
 * Modal shell shared by the dialogs: backdrop, focus trap, Escape and Android
 * Back. Each dialog still renders its own header and close button.
 *
 * `locked` is for a write that cannot be interrupted: Escape, Back and the
 * backdrop all do nothing, and the dialog disables its own close button.
 */
export function Sheet({
  as = "section",
  role = "dialog",
  label,
  labelledBy,
  className,
  backdropClassName = "modal-backdrop",
  tabIndex,
  inert,
  focusActive = true,
  locked = false,
  onEscape,
  onBack,
  onBackdrop,
  onSubmit,
  children,
}: {
  as?: "section" | "div" | "aside" | "form";
  role?: "dialog" | "alertdialog";
  label?: string;
  labelledBy?: string;
  className: string;
  backdropClassName?: string;
  tabIndex?: -1;
  inert?: boolean;
  focusActive?: boolean;
  locked?: boolean;
  onEscape?: () => void;
  onBack?: () => void;
  onBackdrop: () => void;
  onSubmit?: FormEventHandler<HTMLElement>;
  children: ReactNode;
}) {
  // Every allowed tag takes the props used here.
  const Body = as as "section";
  const body = useRef<HTMLElement>(null);
  useDialogFocus(body, focusActive);
  const backdrop = useBackdropDismiss(() => {
    if (!locked) onBackdrop();
  });
  useBackAction(!!onBack, () => {
    if (!locked) onBack?.();
  });
  return (
    <div className={backdropClassName} inert={inert} {...backdrop}>
      <Body
        ref={body}
        className={className}
        role={role}
        aria-modal="true"
        aria-label={label}
        aria-labelledby={labelledBy}
        tabIndex={tabIndex}
        onClick={(event) => event.stopPropagation()}
        onSubmit={onSubmit}
        onKeyDown={
          onEscape &&
          ((event) => {
            if (isCleanEscape(event)) {
              event.preventDefault();
              event.stopPropagation();
              if (!locked) onEscape();
            }
          })
        }
      >
        {children}
      </Body>
    </div>
  );
}
