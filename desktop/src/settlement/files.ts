import { preview } from "../bridge";
import { apiFile } from "./api";

const MAX_CSV_BYTES = 10 * 1024 * 1024;
const TOO_LARGE = "CSV 不能超过 10 MB";

export type CsvFile = { name: string; content: string };

/** A document picker may return an opaque URI; the server only needs a readable `.csv` name. */
export function csvFileName(path: string) {
  let name = path.split(/[\\/]/).pop() ?? "";
  try {
    name = decodeURIComponent(name);
  } catch {
    /* Not percent-encoded. */
  }
  return /\.csv$/i.test(name) ? name : "usage.csv";
}

/** Asks for a bill CSV to upload as a JSON string field; null when the picker is dismissed. */
export async function pickCsvFile(): Promise<CsvFile | null> {
  if (preview)
    return new Promise((resolve, reject) => {
      const input = document.createElement("input");
      input.type = "file";
      input.accept = ".csv,text/csv";
      input.onchange = () => {
        const file = input.files?.[0];
        if (!file) resolve(null);
        else if (file.size > MAX_CSV_BYTES) reject(new Error(TOO_LARGE));
        else
          void file
            .text()
            .then((content) => resolve({ name: file.name, content }), reject);
      };
      input.oncancel = () => resolve(null);
      input.click();
    });
  const [{ open }, { readTextFile }] = await Promise.all([
    import("@tauri-apps/plugin-dialog"),
    import("@tauri-apps/plugin-fs"),
  ]);
  const path = await open({
    multiple: false,
    directory: false,
    filters: [{ name: "CSV", extensions: ["csv"] }],
  });
  if (!path) return null;
  const content = await readTextFile(path);
  if (new Blob([content]).size > MAX_CSV_BYTES) throw new Error(TOO_LARGE);
  return { name: csvFileName(path), content };
}

/**
 * Fetches one of the CSV exports and saves it where the user chooses.
 * Resolves false when the save is dismissed or `valid` no longer holds.
 */
export async function exportCsv(
  path: string,
  valid: () => boolean = () => true,
): Promise<boolean> {
  const file = await apiFile(path);
  if (!valid()) return false;
  if (preview) {
    const url = URL.createObjectURL(
      new Blob([file.content], { type: "text/csv" }),
    );
    const a = document.createElement("a");
    a.href = url;
    a.download = file.file_name;
    a.click();
    URL.revokeObjectURL(url);
    return true;
  }
  const [{ save }, { writeTextFile }] = await Promise.all([
    import("@tauri-apps/plugin-dialog"),
    import("@tauri-apps/plugin-fs"),
  ]);
  const target = await save({
    defaultPath: file.file_name,
    filters: [{ name: "CSV", extensions: ["csv"] }],
  });
  if (!target || !valid()) return false;
  await writeTextFile(target, file.content);
  return true;
}
