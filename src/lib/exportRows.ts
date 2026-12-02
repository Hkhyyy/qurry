/** Export Data (#241): which rows a scope writes, and the file's path for a format */
import type { Cell, ColumnInfo, ExportRows } from "./api";

/** All rows runs the query again; loaded and selection write what the grid holds */
export type RowsScope = "all" | "loaded" | "selection";

/** What a grid hands the Export dialog: its loaded rows and the selection (data rows × result columns), if any */
export interface GridRows {
  columns: ColumnInfo[];
  rows: Cell[][];
  pick: { rows: number[]; cols: number[] } | null;
}

/** The rows a scope writes: null for all (the query runs again). A selection keeps the grid's order of its rows and columns and
 *  skips rows the result doesn't hold (added, not yet saved) */
export function scopedRows(g: GridRows | null, scope: RowsScope): ExportRows | null {
  if (!g || scope === "all") return null;
  if (scope === "loaded" || !g.pick) return { columns: g.columns, rows: g.rows };
  const cols = g.pick.cols.filter((c) => c < g.columns.length);
  const rows = g.pick.rows.filter((r) => r < g.rows.length);
  return { columns: cols.map((c) => g.columns[c]), rows: rows.map((r) => cols.map((c) => g.rows[r][c])) };
}

/** The path with the format's extension in place of the one it has */
export const withExt = (path: string, ext: string) => path.replace(/(\.[^./\\]*)?$/, "." + ext);

/** The folder of a path, as the prefs keep it; null when it names none (the last folder stays) */
export const dirOf = (path: string): string | null => (/[/\\]/.test(path) ? path.replace(/[/\\][^/\\]*$/, "") || "/" : null);
