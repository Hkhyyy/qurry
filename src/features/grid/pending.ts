// A grid's pending edits, kept by its result (#250) so they outlive the grid (a workspace switch, a pane move), and read from here by
// the questions before closing, reloading, running or quitting drops them (#251), whether the grid is shown or not
import type { EditTarget } from "../../components/ResultGrid";
import type { Cell, DbKind, JoinEdit, QueryResult } from "../../lib/api";
import { raw } from "../../lib/extract";
import { type Changes, editStatements, joinStatements, type NewRow } from "../../lib/gridEdit";
import type { Selection } from "../../lib/gridSelection";
import { draftToApply, type PanelDraft } from "../../lib/valuePanel";
import { runOf } from "./shared";

/** What a grid holds for its result until it is run again: the cell it is on, its pending edits and the Value Editor's unapplied text */
export interface Kept {
  sel: Selection | null;
  changes: Changes;
  deleted: Set<number>;
  added: NewRow[];
  draft: PanelDraft | null;
}
// By the run (grid/shared runOf): a load-more or values read whole make a new object of the same run, maybe while no grid shows it
const kept = new WeakMap<QueryResult, Kept>();
const forgot = new Set<(run: QueryResult) => void>();
/** The data source (target id) each run was read from: its edits are submitted there or not at all */
const origin = new WeakMap<QueryResult, string>();

export const keptOf = (r: QueryResult): Kept => kept.get(runOf(r)) ?? { sel: null, changes: {}, deleted: new Set(), added: [], draft: null };
/** A console result was read from `target` (a console can switch its database; a table tab's target never changes) */
export const readFrom = (r: QueryResult, target: string) => void origin.set(runOf(r), target);
/** Why these edits can't be submitted to `target` (the console switched to another database since they were read), or null */
export function otherTarget(r: QueryResult, target: string): string | null {
  const from = origin.get(runOf(r));
  return from && from !== target ? `These edits were read from ${dbOf(from)}, and the console now uses ${dbOf(target)}: switch it back to submit them.` : null;
}
const dbOf = (target: string) => target.split("::")[1] ?? "the data source's default database";

/** A draft that would change its cell (one that a json column refuses still counts: it is typed text that isn't saved) */
const drafted = (d: PanelDraft | null) => !!d && d.editable && d.text !== d.base;

/** Keep the grid's state for its result (nothing to keep forgets it) */
export function keep(r: QueryResult, k: Kept) {
  if (k.sel || k.draft || Object.keys(k.changes).length || k.deleted.size || k.added.length) kept.set(runOf(r), k);
  else kept.delete(runOf(r));
}

/** Changed rows, deleted rows, added rows, and an unapplied Value Editor text, as Submit would send them */
export function pendingCount(r: QueryResult): number {
  const k = kept.get(runOf(r));
  if (!k) return 0;
  // A draft in a row already counted (changed, deleted or added) adds nothing
  const d = k.draft;
  const own = drafted(d) && d!.r < r.rows.length && !(d!.r in k.changes) && !k.deleted.has(d!.r);
  return Object.keys(k.changes).length + k.deleted.size + k.added.length + (own ? 1 : 0);
}

/** Drop a result's pending edits (submitted or discarded); a grid showing it lets them go too */
export function forgetEdits(r: QueryResult) {
  const k = kept.get(runOf(r));
  if (k) keep(r, { ...k, changes: {}, deleted: new Set(), added: [], draft: null });
  forgot.forEach((f) => f(runOf(r)));
}
/** A grid follows forgetEdits for its result's run. Returns the unsubscribe function */
export const onForget = (f: (run: QueryResult) => void) => (forgot.add(f), () => void forgot.delete(f));

/** Where a result's edits go: a table's key (a table tab, a console result from one table) or a join's tables, in a dialect */
export interface EditTo {
  edit?: EditTarget;
  join?: JoinEdit;
  quoting: DbKind;
}

/** Submit's statements for these edits (lib/gridEdit: the TUI's rules); throws when the table has no key */
export function statementsOf(result: QueryResult, e: { changes: Changes; deleted: Set<number>; added: NewRow[] }, to: EditTo): string[] {
  if (to.join) return joinStatements(to.quoting, to.join, result.rows, e.changes);
  if (!to.edit) return [];
  const columns = result.columns.map((c, i) => to.edit!.columns?.[i] ?? c.name);
  return editStatements(to.quoting, { ...to.edit, columns }, result.rows, e.changes, e.deleted, e.added);
}

/** The statements that save a result's kept edits, its Value Editor text applied first; throws why one can't be (a json column refuses
 *  the text, a table without a key) */
export function pendingStatements(result: QueryResult, to: EditTo): string[] {
  const k = keptOf(result);
  let { changes, added } = k;
  const d = k.draft;
  if (d && drafted(d)) {
    const base = result.rows.length;
    const value: Cell = d.r < base ? (changes[d.r] && d.c in changes[d.r] ? changes[d.r][d.c] : result.rows[d.r][d.c]) : added[d.r - base]?.[d.c] ?? null;
    const res = draftToApply(d, result.columns[d.c].typeName, raw(value));
    if (res && "error" in res) throw new Error(`${result.columns[d.c].name} not changed: ${res.error}`);
    if (res && d.r < base) changes = { ...changes, [d.r]: { ...changes[d.r], [d.c]: res.text } };
    else if (res) added = added.map((row, i) => (i === d.r - base ? row.map((v, c) => (c === d.c ? res.text : v)) : row));
  }
  return statementsOf(result, { changes, deleted: k.deleted, added }, to);
}
