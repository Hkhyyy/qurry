/** Export Data (#241): which rows a scope writes, and the file's path for a format */
import type { Cell, ColumnInfo, ExportRows } from "./api";
import { shared } from "./shared";

/** All rows runs the query again; loaded and selection write what the grid holds */
export type RowsScope = "all" | "loaded" | "selection";

/** What a grid hands the Export dialog: its loaded rows and the selection (data rows × result columns), if any */
export interface GridRows {
  columns: ColumnInfo[];
  rows: Cell[][];
  pick: { rows: number[]; cols: number[] } | null;
  /** Cells the grid holds cut (QueryResult.cut: data row, column) */
  cut: [number, number][];
}

/** The rows a scope writes: null for all (the query runs again). A selection keeps the grid's order of its rows and columns and
 *  skips rows the result doesn't hold (added, not yet saved) */
export function scopedRows(g: GridRows | null, scope: RowsScope): ExportRows | null {
  if (!g || scope === "all") return null;
  if (scope === "loaded" || !g.pick) return { columns: g.columns, rows: g.rows, cut: g.cut.filter(([r]) => r < g.rows.length) };
  const cols = g.pick.cols.filter((c) => c < g.columns.length);
  const rows = g.pick.rows.filter((r) => r < g.rows.length);
  const cut = g.cut.flatMap(([r, c]): [number, number][] => (rows.includes(r) && cols.includes(c) ? [[rows.indexOf(r), cols.indexOf(c)]] : []));
  return { columns: cols.map((c) => g.columns[c]), rows: rows.map((r) => cols.map((c) => g.rows[r][c])), cut };
}

/** A binary value the grid holds cut at 64 bytes (qurry_shared::guard::cut_binary). Without the WASM module: none (the core checks) */
const cutBinary = (v: Cell) => {
  try {
    return typeof v === "string" && shared().cutBinary(v);
  } catch {
    return false;
  }
};

/** The scope would write a value the grid holds cut (#243): Loaded and Selection are then off, All rows reads it whole */
export function cutIn(g: GridRows | null, scope: RowsScope): boolean {
  const r = scopedRows(g, scope);
  return !!r && (!!r.cut?.length || r.rows.some((row) => row.some(cutBinary)));
}

/** The path with the format's extension in place of the one it has */
export const withExt = (path: string, ext: string) => path.replace(/(\.[^./\\]*)?$/, "." + ext);

/** The folder of a path, as the prefs keep it; null when it names none (the last folder stays) */
export const dirOf = (path: string): string | null => (/[/\\]/.test(path) ? path.replace(/[/\\][^/\\]*$/, "") || "/" : null);
