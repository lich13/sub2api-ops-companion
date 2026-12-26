import { ChevronDown, X } from "lucide-react";
import { useEffect, useRef, useState, type ReactNode } from "react";
import { errorMessage } from "../../bridgeError";
import { pickCsvFile, type CsvFile } from "../files";
import "../settle/settle.css";
import "./bill.css";

/** 可收起的账单区块。 */
export function BillDisclosure({
  title,
  hint,
  open,
  setOpen,
  children,
}: {
  title: string;
  hint: string;
  open: boolean;
  setOpen: (open: boolean) => void;
  children: ReactNode;
}) {
  return (
    <details
      className="bill-panel"
      open={open}
      onToggle={(e) => setOpen(e.currentTarget.open)}
    >
      <summary>
        <span>
          <strong>{title}</strong>
          <small>{hint}</small>
        </span>
        <ChevronDown size={18} />
      </summary>
      <div className="bill-body">{children}</div>
    </details>
  );
}

/** 选择账单 CSV；取消选择时保留原来的文件。 */
export function CsvField({
  file,
  disabled,
  onChange,
  onError,
}: {
  file: CsvFile | null;
  disabled: boolean;
  onChange: (file: CsvFile | null) => void;
  onError: (error: string) => void;
}) {
  const reads = useRef(0);
  const latest = useRef({ onChange, onError });
  latest.current = { onChange, onError };
  useEffect(
    () => () => {
      reads.current += 1;
    },
    [],
  );
  async function pick() {
    const token = ++reads.current;
    try {
      const picked = await pickCsvFile();
      if (picked && token === reads.current) latest.current.onChange(picked);
    } catch (e) {
      if (token === reads.current) latest.current.onError(errorMessage(e));
    }
  }
  return (
    <div className="settlement-field">
      <span>CSV 文件</span>
      <div className="bill-file">
        <span className={file ? undefined : "muted"}>
          {file?.name ?? "未选择文件"}
        </span>
        {file && (
          <button
            type="button"
            className="icon-button"
            aria-label="移除 CSV 文件"
            disabled={disabled}
            onClick={() => {
              reads.current += 1;
              onChange(null);
            }}
          >
            <X size={16} />
          </button>
        )}
        <button type="button" disabled={disabled} onClick={() => void pick()}>
          {file ? "更换" : "选择文件"}
        </button>
      </div>
    </div>
  );
}

/** 改按本地消费比例分摊；`warning` 说明会丢掉什么，有它时先问一次。 */
export function UseLocalBasis({
  disabled,
  warning,
  onConfirm,
}: {
  disabled: boolean;
  warning?: string;
  onConfirm: () => void;
}) {
  const [asking, setAsking] = useState(false);
  if (asking && warning)
    return (
      <div className="bill-ask" role="group" aria-label="确认放弃账单依据">
        <p>{warning}</p>
        <div className="settlement-actions">
          <button type="button" onClick={() => setAsking(false)}>
            保留
          </button>
          <button
            type="button"
            className="danger-button"
            disabled={disabled}
            onClick={() => {
              setAsking(false);
              onConfirm();
            }}
          >
            确认放弃
          </button>
        </div>
      </div>
    );
  return (
    <button
      type="button"
      disabled={disabled}
      onClick={() => (warning ? setAsking(true) : onConfirm())}
    >
      按本地消费比例分摊
    </button>
  );
}
