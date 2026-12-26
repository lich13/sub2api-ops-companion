import { useCallback, useEffect, useRef, useState } from "react";
import { errorMessage } from "../../bridgeError";
import { failureStatus } from "../api";
import { useSettlement } from "../context";
import { exportCsv, type CsvFile } from "../files";

export type BillSource = "file" | "imported";

/** Tells the parent about a value now, on every change, and that it is gone on unmount. */
export function useReport(
  report: ((value: boolean) => void) | undefined,
  value: boolean,
) {
  const latest = useRef(report);
  latest.current = report;
  useEffect(() => {
    latest.current?.(value);
  }, [value]);
  useEffect(() => () => latest.current?.(false), []);
}

/**
 * What the bill panels share: the chosen CSV, the server's preview of it and
 * the one request in flight. A preview belongs to the inputs it was made from,
 * so changing any of them drops it and ignores a reply still on the way.
 */
export function useBillDraft<T>(
  /** Posts a preview of the chosen file, or of the bill already imported. */
  load: (source: BillSource, file: CsvFile | null) => Promise<T>,
) {
  const { enabled } = useSettlement();
  const [file, setFile] = useState<CsvFile | null>(null);
  const [preview, setPreview] = useState<T | null>(null);
  const [task, setTask] = useState<"" | "preview" | "export" | "write">("");
  const [error, setError] = useState("");
  const [queued, setQueued] = useState<"" | BillSource>("");
  const [exportedOf, setExportedOf] = useState<T | null>(null);
  const sequence = useRef(0);
  const writing = useRef(false);
  const latest = useRef({ load, file, preview });
  latest.current = { load, file, preview };

  const invalidate = useCallback(() => {
    if (writing.current) return;
    sequence.current += 1;
    setQueued("");
    setPreview(null);
    setTask("");
  }, []);
  useEffect(
    () => () => {
      sequence.current += 1;
    },
    [],
  );
  /** Gives up the chosen file and its preview. */
  const discard = useCallback(() => {
    invalidate();
    setFile(null);
    setError("");
  }, [invalidate]);

  const inspect = useCallback(async (source: BillSource) => {
    if (writing.current) return;
    const token = ++sequence.current;
    setQueued("");
    setTask("preview");
    setError("");
    try {
      const result = await latest.current.load(source, latest.current.file);
      if (token === sequence.current) setPreview(result);
    } catch (e) {
      if (token !== sequence.current) return;
      setPreview(null);
      setError(errorMessage(e));
    } finally {
      if (token === sequence.current) setTask("");
    }
  }, []);
  // Android's file picker puts the page in the background, where requests are refused.
  useEffect(() => {
    if (queued && enabled) void inspect(queued);
  }, [queued, enabled, inspect]);

  /** Runs a write nothing may interrupt; `after` updates the panel and reloads the settlement. */
  const write = useCallback(
    async (action: () => Promise<unknown>, after: () => Promise<void>) => {
      if (writing.current) return;
      writing.current = true;
      sequence.current += 1;
      setTask("write");
      setError("");
      try {
        await action();
        await after();
      } catch (e) {
        const status = failureStatus(e);
        // The preview expired, or what it was made from has changed.
        if (status === 404 || status === 409) setPreview(null);
        setError(errorMessage(e));
      } finally {
        writing.current = false;
        setTask("");
      }
    },
    [],
  );

  const exportRows = useCallback(async (path: string) => {
    const token = sequence.current;
    const current = () => token === sequence.current;
    const { preview } = latest.current;
    setTask("export");
    setError("");
    setExportedOf(null);
    try {
      if (await exportCsv(path, current)) setExportedOf(preview);
    } catch (e) {
      if (current()) setError(errorMessage(e));
    } finally {
      if (current()) setTask("");
    }
  }, []);

  return {
    file,
    setFile,
    preview,
    setPreview,
    task,
    busy: task !== "",
    error,
    setError,
    invalidate,
    discard,
    inspect,
    /** Asks for a preview as soon as the page is on screen, with the state of the next render. */
    queue: setQueued,
    write,
    exportRows,
    /** The rows of this preview were saved. Said in the panel: a toast is hidden behind the sheet. */
    exported: preview !== null && preview === exportedOf,
  };
}
