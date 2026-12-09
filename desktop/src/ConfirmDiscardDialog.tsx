import { Sheet } from "./Sheet";

export function ConfirmDiscardDialog({
  open,
  onCancel,
  onConfirm,
}: {
  open: boolean;
  onCancel: () => void;
  onConfirm: () => void;
}) {
  if (!open) return null;
  return (
    <Sheet
      role="alertdialog"
      label="放弃未保存的更改？"
      backdropClassName="modal-backdrop modal-backdrop--center"
      className="discard-groups-dialog"
      tabIndex={-1}
      onEscape={onCancel}
      onBackdrop={onCancel}
    >
      <h2>放弃未保存的更改？</h2>
      <div>
        <button type="button" onClick={onCancel}>
          继续编辑
        </button>
        <button type="button" className="primary" onClick={onConfirm}>
          放弃修改
        </button>
      </div>
    </Sheet>
  );
}
