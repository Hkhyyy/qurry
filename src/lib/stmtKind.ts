// What kind of statement it is, by the core guard's rules (qurry_shared::guard through WASM), so the GUI decides like the TUI.
// UI decisions only (the Production confirmation, Explain Analyse's rollback, the explorer reload): the backend enforces read-only itself.
import type { DbKind } from "./api";
import { shared } from "./shared";

/**
 * The statement doesn't change data (with several statements in the text, none does). False while the WASM module isn't loaded, so a statement is then treated as a write:
 * Production asks first and Explain Analyse rolls it back
 */
export function isRead(kind: DbKind, sql: string): boolean {
  try {
    return shared().isRead(sql, kind);
  } catch {
    return false;
  }
}

/** Stopping a run of the statement may roll back a change (the quit question, #262): not a read, sleeps and file reads aside. True
 *  while the WASM module isn't loaded */
export function changesData(kind: DbKind, sql: string): boolean {
  try {
    return shared().changesData(sql, kind);
  } catch {
    return true;
  }
}

/**
 * Why Explain Analyse asks before it runs the statement (qurry_shared::guard::explain_analyze_ask, the TUI's words), or undefined.
 * Without the WASM module nothing can be checked, so it asks
 */
export function explainAnalyzeAsk(kind: DbKind, sql: string): string | undefined {
  try {
    return shared().explainAnalyzeAsk(sql, kind);
  } catch {
    return "it can't be checked without the statement splitter";
  }
}

/** What Output says after Explain Analyse rolled the statement back (PostgreSQL · MySQL; the words after "Explain Analyse "), or undefined */
export function explainAnalyzeNote(kind: DbKind, sql: string): { level: "info" | "warn"; text: string } | undefined {
  try {
    const n = shared().explainAnalyzeNote(sql, kind);
    return n && { level: n[0] ? "warn" : "info", text: n[1] };
  } catch {
    return { level: "info", text: "ran the statement in a transaction and rolled it back; it couldn't be checked for effects a rollback doesn't undo" };
  }
}

/**
 * The statement changes structure (CREATE, ALTER, DROP …; leading comments skipped). Null while the WASM module isn't loaded:
 * it may, so the explorer reloads and Production says so
 */
export function isDdl(kind: DbKind, sql: string): boolean | null {
  try {
    return shared().isDdl(sql, kind);
  } catch {
    return null;
  }
}

/**
 * Why the statement needs a confirmation before it runs (UPDATE/DELETE without WHERE, DROP, TRUNCATE, FLUSHALL …;
 * qurry_shared::guard::unsafe_statement, the TUI's rule and words), or undefined. Without the WASM module nothing can be checked,
 * so it asks
 */
export function unsafeReason(kind: DbKind, sql: string): string | undefined {
  try {
    return shared().unsafeStatement(sql, kind);
  } catch {
    return "Qurry can't check this statement for changes to every row or lost data";
  }
}

/**
 * The statements of a run the Production confirmation lists: the writes, none for Explain (qurry_shared::production::asked_statements,
 * the TUI's rule). Without the WASM module nothing can be checked, so every statement is asked
 */
export function askedStatements(kind: DbKind, stmts: string[], explain: boolean): string[] {
  try {
    return shared().askedStatements(stmts, kind, explain);
  } catch {
    return explain ? [] : stmts;
  }
}

/**
 * What the Production confirmation says of a statement from its count (rows, null when it can't be counted, or why counting failed)
 * and its tone (qurry_shared::production::impact_line, the TUI's words and thresholds). Without the WASM module a statement that
 * can't be counted may change the schema; counted lines keep their tone by number
 */
export function impactLine(kind: DbKind, sql: string, count: { Ok: number | null } | { Err: string }): { value: string; tone?: "warn" | "danger" } {
  try {
    const [value, tone] = shared().impactLine(sql, kind, count);
    return { value, tone: tone === "none" ? undefined : tone };
  } catch {
    if ("Err" in count) return { value: `can't count: ${count.Err.split("\n")[0]}`, tone: "danger" };
    const n = count.Ok;
    if (n === null) return { value: "can't count · may change the schema", tone: "danger" };
    return { value: `${n.toLocaleString("en-US")} row${n === 1 ? "" : "s"}`, tone: n >= 100 ? "danger" : n > 0 ? "warn" : undefined };
  }
}

/**
 * Export Data's All rows may run the statement again: a plain read (qurry_shared::guard::reruns_as_read; core refuses the rest too).
 * Without the WASM module it can't be checked, so not
 */
export function rerunsAsRead(kind: DbKind, sql: string): boolean {
  try {
    return shared().rerunsAsRead(sql, kind);
  } catch {
    return false;
  }
}

/** Why All rows isn't offered (qurry_shared::guard::RERUN_NOT_READ) */
export function rerunNotRead(): string {
  try {
    return shared().rerunNotRead();
  } catch {
    return "All rows would run it again, and it isn't a plain read. Export the loaded rows, or run a SELECT.";
  }
}

/** Why Loaded or Selection isn't offered: a value they'd write is cut in the grid (qurry_shared::guard::CUT_NOT_WHOLE) */
export function cutNotWhole(): string {
  try {
    return shared().cutNotWhole();
  } catch {
    return "Some values are cut in the grid (text past Settings › Data grid's Long values, binary past 64 bytes): export All rows, which reads them whole.";
  }
}
