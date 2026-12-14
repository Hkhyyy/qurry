// Before closing a tab, reloading a table, running a console again or quitting drops a grid's pending edits (#251): one question,
// Submit · Discard · Cancel, for every tab it concerns (the TUI asks the same in app/pending.rs)
import type { QueryResult } from "../../lib/api";
import { ask, notice } from "../../lib/dialogs";
import { choose } from "../../ui";
import { useTabsStore } from "../tabs/store";
import type { Tab } from "../tabs/types";
import { stash } from "../workspaces/store";
import { sameRun } from "./shared";
import { type EditTo, forgetEdits, pendingCount, pendingStatements } from "./pending";

/** What the question needs from the app: Submit as the grid's own (Production asks first; false when that was declined), the rows
 *  shown again after it, and the tab's dialect. Registered by useConsole */
export interface PendingDeps {
  submit: (tab: Tab, statements: string[], result: QueryResult) => Promise<boolean>;
  reload: (tab: Tab, entry?: string) => Promise<unknown>;
  quoting: (tab: Tab) => EditTo["quoting"];
}
let deps: PendingDeps | null = null;
export const registerPendingDeps = (d: PendingDeps) => void (deps = d);

/** A result with pending edits: a table tab's, or one of a console's result tabs (entry) */
export interface PendingItem {
  tab: Tab;
  entry?: string;
  result: QueryResult;
  n: number;
}

/** The results with pending edits in these tabs */
export function pendingItems(tabs: Tab[]): PendingItem[] {
  const all = tabs.flatMap((tab): Omit<PendingItem, "n">[] => {
    if (tab.kind === "table") return tab.result ? [{ tab, result: tab.result }] : [];
    if (tab.kind === "console") return tab.results.flatMap((e) => (e.result ? [{ tab, entry: e.id, result: e.result }] : []));
    return [];
  });
  return all.map((x) => ({ ...x, n: pendingCount(x.result) })).filter((x) => x.n > 0);
}

const changes = (n: number) => `${n} pending change${n === 1 ? "" : "s"}`;

/** The question's words: what isn't saved, then (when `rollback` consoles close) that their transactions roll back, then `also`
 *  (quitting: the statements still running, features/workspaces/quit.ts) */
export function pendingText(items: PendingItem[], verb: string, submit: boolean, rollback: number, also = ""): string {
  const n = items.reduce((s, x) => s + x.n, 0);
  const them = n === 1 ? "it" : "them";
  const lead = `${changes(n)} ${n === 1 ? "is" : "are"} not saved to the database. ${submit ? `Submit or discard ${them}` : `Discard ${them}`} before ${verb}?`;
  const tx = rollback ? `${rollback === 1 ? "A console has" : `${rollback} consoles have`} uncommitted changes: ${verb} rolls them back.` : "";
  return [lead, tx, also].filter(Boolean).join("\n\n");
}

/** Where a result's edits go */
const editTo = (x: PendingItem): EditTo => {
  const quoting = deps!.quoting(x.tab);
  if (x.tab.kind === "table") return { edit: x.tab.edit && x.tab.lastSql === x.tab.tableSql ? x.tab.edit : undefined, quoting };
  return { edit: x.result.edit, join: x.result.editJoin, quoting };
};

/** The item as it is now (a question waited for another): its tab and its result's newest object (a load-more's rows), and the
 *  count; gone when its tab closed */
function now(x: PendingItem): PendingItem | null {
  const tab = [...useTabsStore.getState().tabs, ...[...stash.values()].flatMap((l) => l.tabs)].find((t) => t.id === x.tab.id);
  const result = tab && (tab.kind === "table" ? tab.result : tab.results.find((e) => e.id === x.entry)?.result);
  return tab && result && sameRun(result, x.result) ? { ...x, tab, result, n: pendingCount(result) } : null;
}

type PendingOpts = { close?: { rollback: Tab[] }; reload?: boolean; also?: string };

/** A question (and its Submit) at a time: another one (⌘q over ⌘w's question, a second ⌘w while the first one saves) waits for it,
 *  then asks only about what is still pending, so nothing is submitted twice */
let asking: Promise<unknown> = Promise.resolve();

/**
 * Ask about these pending edits before `verb` ("closing", "quitting", …): "none" when there are none (the caller asks what it asked
 * before, e.g. about an open transaction), "go" once they are submitted or discarded, "stop" on Cancel or when a Submit fails (said
 * in a notice; the ones saved before it show their rows again). `close`: the tabs close, with these consoles' transactions rolled
 * back: a console's edits that would run in such a transaction are rolled back with it, so Submit leaves them out and the question
 * says so. `reload`: the results stay open, so Submit shows their rows again before going on.
 * `also`: said in the same question (pendingText)
 */
export function settlePending(items: PendingItem[], verb: string, opts: PendingOpts = {}): Promise<"none" | "go" | "stop"> {
  if (!items.length) return Promise.resolve("none");
  const turn = asking.then(() => settle(items.flatMap((x) => now(x) ?? []).filter((x) => x.n > 0), verb, opts));
  asking = turn.catch(() => {});
  return turn;
}

async function settle(items: PendingItem[], verb: string, { close, reload, also }: PendingOpts): Promise<"none" | "go" | "stop"> {
  if (!items.length) return "none";
  const rolledBack = (x: PendingItem) => !!close && x.tab.kind === "console" && (x.tab.txManual || x.tab.inTx);
  const toSubmit = deps ? items.filter((x) => !rolledBack(x)) : [];
  const message = pendingText(items, verb, toSubmit.length > 0, close?.rollback.length ?? 0, also);
  const several = new Set(items.map((x) => x.tab.id)).size > 1;
  const detail = several ? items.map((x) => (rolledBack(x) ? { text: x.tab.title, value: `${changes(x.n)} · rolled back`, tone: "warn" as const } : { text: x.tab.title, value: changes(x.n) })) : undefined;
  const title = "Pending changes";
  const answer = toSubmit.length
    ? await choose({ title, message, detail, okLabel: "Submit", altLabel: "Discard" })
    : (await ask(message, { title, detail, okLabel: "Discard", danger: true }))
      ? "alt"
      : null;
  if (!answer) return "stop";
  if (answer === "alt") {
    items.forEach((x) => forgetEdits(x.result));
    return "go";
  }
  const saved: PendingItem[] = [];
  const stop = () => (saved.forEach((x) => void deps!.reload(x.tab, x.entry)), "stop" as const);
  for (const x of toSubmit) {
    try {
      const statements = pendingStatements(x.result, editTo(x));
      if (statements.length && !(await deps!.submit(x.tab, statements, x.result))) return stop();
    } catch (e) {
      stop();
      await notice(`${x.tab.title}: ${e instanceof Error ? e.message : String(e)}`, "Submit failed");
      return "stop";
    }
    forgetEdits(x.result);
    saved.push(x);
  }
  // The rest roll back with their console's transaction as it closes
  items.filter(rolledBack).forEach((x) => forgetEdits(x.result));
  if (reload) await Promise.all(saved.map((x) => deps!.reload(x.tab, x.entry)));
  return "go";
}
