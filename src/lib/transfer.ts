/** Data export / import (format, column mapping, progress display) */
import { sharedOr } from "./shared";

export type DataFormat = "csv" | "tsv" | "xlsx" | "json" | "sql" | "markdown";

/** Export formats in the dialog's order (core transfer::Format::ALL), with the file extension */
export const FORMATS: { id: DataFormat; label: string; ext: string }[] = [
  { id: "csv", label: "CSV", ext: "csv" },
  { id: "tsv", label: "TSV", ext: "tsv" },
  { id: "xlsx", label: "Excel", ext: "xlsx" },
  { id: "json", label: "JSON", ext: "json" },
  { id: "sql", label: "SQL INSERT", ext: "sql" },
  { id: "markdown", label: "Markdown", ext: "md" },
];
export const formatOf = (id: DataFormat) => FORMATS.find((f) => f.id === id) ?? FORMATS[0];

/**
 * Column to insert for each file column ("" = skip), matched ignoring case, spaces, _ and - (qurry_shared::automap through WASM, as the
 * TUI matches them). table = null means a new table (column names as is). Until the module is loaded nothing is matched (map by hand)
 */
export function autoMap(file: string[], table: string[] | null): string[] {
  return sharedOr(table ? file.map(() => "") : [...file], (s) => s.autoMap(file, table));
}

/** Progress bar: % if the total is known (an estimate, so capped at 99% if exceeded), otherwise just the row count */
export function progressText(p: { rows: number; done: number; total: number }): { pct: number | null; text: string } {
  // Backup / restore progress in bytes instead of rows
  const rows = p.rows === 0 && p.done > 0 ? `${(p.done / 1048576).toFixed(1)} MB` : `${p.rows.toLocaleString("en-US")} rows`;
  if (!p.total) return { pct: null, text: rows };
  const pct = Math.min(99, Math.floor((p.done / p.total) * 100));
  return { pct, text: `${rows} · ${pct}%` };
}
