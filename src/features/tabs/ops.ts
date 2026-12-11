import { api, ConnectionView, defaultDbOf, targetId } from "../../lib/api";
import { sharedOr } from "../../lib/shared";
import type { OutputLine } from "../../components/ConsolePane";
import { ask } from "../../lib/dialogs";
import { forgetConsoleModel } from "../../lib/monaco";
import { leaves, Pane, prunePanes } from "../../lib/panes";
import { ddlView } from "../../lib/structure";
import type { EditTarget } from "../../components/ResultGrid";
import { stash } from "../workspaces/store";
import { editorApis, liveSql, setActiveIds, setFocused, setPanes, setTabs, useTabsStore } from "./store";
import { DdlOf, Group, snapKey, Tab, TabSnapshot } from "./types";
import { pendingItems, settlePending } from "../grid/askPending";

// ───────── Tab and pane operations on the tabs store (and on the workspaces stash, for tabs in another workspace) ─────────
const last = <T,>(a: T[]): T | undefined => a[a.length - 1];
/** If the tab is in another workspace, change it there (so query results that finished meanwhile are not lost) */
const updStashed = (id: string, fn: (t: Tab) => Tab) => {
  for (const w of stash.values()) {
    if (w.tabs.some((t) => t.id === id)) {
      w.tabs = w.tabs.map((t) => (t.id === id ? fn(t) : t));
      return true;
    }
  }
  return false;
};
/** Tabs of all workspaces */
const allTabs = () => [...useTabsStore.getState().tabs, ...[...stash.values()].flatMap((w) => w.tabs)];
const patch = (id: string, p: Partial<Tab>) => {
  if (!updStashed(id, (t) => ({ ...t, ...p }))) setTabs((ts) => ts.map((t) => (t.id === id ? { ...t, ...p } : t)));
};
const updTab = (id: string, fn: (t: Tab) => Tab) => {
  if (!updStashed(id, fn)) setTabs((ts) => ts.map((t) => (t.id === id ? fn(t) : t)));
};
const sqlOf = (t: Tab) => liveSql.get(t.id) ?? t.sql;
/** DDL tab: the object Reload fetches (a table's DDL tab saved before tabs kept ddlOf still has its edit) */
const ddlObject = (t: Tab): DdlOf | undefined => t.ddlOf ?? (t.edit && { schema: t.edit.schema, name: t.edit.table });
const snapshot = (t: Tab): TabSnapshot => ({
  key: snapKey(t),
  kind: t.kind,
  title: t.title,
  connId: t.connId,
  database: t.database,
  sql: sqlOf(t),
  edit: t.edit,
  where: t.where,
  orderBy: t.orderBy,
  objKind: t.objKind,
  ddlOf: t.ddlOf,
});
const remember = (t: Tab) => {
  const snap = snapshot(t);
  useTabsStore.setState({ recent: [snap, ...useTabsStore.getState().recent.filter((r) => r.key !== snap.key)].slice(0, 50) });
};

/** One tab (state only; does not open or run anything). A table's DDL tab opens in the last chosen view and keeps its own from then on */
const buildTab = (
  c: ConnectionView,
  kind: Tab["kind"],
  opts: { sql?: string; database?: string; tableSql?: string; edit?: EditTarget; where?: string; orderBy?: string; objKind?: string; ddlOf?: DdlOf },
  group: Group,
  title: string,
): Tab => {
  const database = opts.database && opts.database !== defaultDbOf(c) ? opts.database : undefined;
  return {
    id: crypto.randomUUID(),
    kind,
    group,
    connId: c.id,
    database,
    target: targetId(c.id, database),
    title,
    sql: opts.sql ?? "",
    running: false,
    result: null,
    error: null,
    lastSql: null,
    loadingMore: false,
    where: opts.where ?? "",
    orderBy: opts.orderBy ?? "",
    tableSql: opts.tableSql,
    edit: opts.edit,
    ddlView: kind === "ddl" && opts.edit ? ddlView() : undefined,
    objKind: opts.objKind,
    ddlOf: opts.ddlOf,
    results: [],
    activeResult: "output",
    output: kind !== "console" ? [] : productionStartsManual(c) ? productionManualNote(c.id) : startsManual(c) && !c.options?.confirmChanges ? manualReadsNote(c.id) : [],
    txManual: kind === "console" && startsManual(c),
    inTx: false,
  };
};

/** Whether a new console starts in Manual transaction mode, and whether only because it is Production (#106): the core decides
 *  (ConnectionView startsManual / productionStartsManual, from ConnectionConfig::starts_manual, the TUI's rule). A view without the
 *  fields (a mock or a test; the app's own backend always sends them) is taken as Manual when it is Production, so a Production
 *  console never starts in Auto for want of a field; a Redis or driver console the core can't put in Manual says so when it opens */
const productionStartsManual = (c: ConnectionView) => c.productionStartsManual ?? !!c.options?.confirmChanges;
const startsManual = (c: ConnectionView) => c.startsManual ?? !!c.options?.confirmChanges;
/** Data sources whose console said it starts in Manual because it is Production: once per source while the app runs */
const toldManual = new Set<string>();
const productionManualNote = (connId: string): OutputLine[] => {
  if (toldManual.has(connId)) return [];
  toldManual.add(connId);
  const text = sharedOr("Production: this console starts in Tx: Manual, so changes stay pending until you Commit or Roll back.", (s) => s.productionManual());
  return [{ ts: new Date().toLocaleString("sv").slice(0, 19), level: "info", text }];
};
/** Data sources whose Manual console said that a plain SELECT doesn't open the transaction (#267): once per source while the app
 *  runs, when a console of a source that isn't Production starts in Manual or is switched to it */
const toldReads = new Set<string>();
export const manualReadsNote = (connId: string): OutputLine[] => {
  if (toldReads.has(connId)) return [];
  toldReads.add(connId);
  const text = sharedOr("Tx: Manual: a plain SELECT run before the first change doesn't open the transaction. Run BEGIN first when several reads must see one snapshot.", (s) => s.manualReads());
  return [{ ts: new Date().toLocaleString("sv").slice(0, 19), level: "info", text }];
};

// ───────── Closing tabs / splits ─────────
const closeTabs = async (ids: string[]) => {
  if (!ids.length) return;
  // A grid's pending edits are asked about (Submit · Discard · Cancel), and in the same question that closing rolls back an open
  // transaction; with no edits, only the transaction is asked about
  const closing = useTabsStore.getState().tabs.filter((t) => ids.includes(t.id));
  const pending = closing.filter((t) => t.inTx);
  const edits = await settlePending(pendingItems(closing), "closing", { close: { rollback: pending } });
  if (edits === "stop") return;
  if (edits === "none" && pending.length && !(await ask(`${pending.length === 1 ? `"${pending[0].title}" has` : `${pending.length} consoles have`} uncommitted changes. Roll them back and close?`, { okLabel: "Roll Back and Close", danger: true }))) return;
  for (const t of useTabsStore.getState().tabs.filter((x) => ids.includes(x.id))) useTabsStore.setState({ closedStack: [snapshot(t), ...useTabsStore.getState().closedStack].slice(0, 30) });
  useTabsStore.setState({ mru: useTabsStore.getState().mru.filter((x) => !ids.includes(x)) });
  for (const id of ids) {
    forgetConsoleModel(id);
    editorApis.delete(id);
    liveSql.delete(id);
    api.closeSession(id).catch(() => {});
  }
  setTabs((ts) => {
    const rest = ts.filter((t) => !ids.includes(t.id));
    settle(rest, useTabsStore.getState().panes);
    return rest;
  });
};

/** Tab limit: the tabs to close now that `added` is in its pane, the least recently used unpinned ones past `limit` (null: off, none).
 *  A tab never shown (restored from a workspace, not in mru) counts as the least recently used */
const overLimit = (tabs: Tab[], added: Tab, mru: string[], limit: number | null): string[] => {
  if (limit === null) return [];
  const others = tabs.filter((t) => t.group === added.group && !t.pinned && t.id !== added.id);
  const over = others.length + 1 - limit;
  if (over <= 0) return [];
  const age = (t: Tab) => (mru.includes(t.id) ? mru.indexOf(t.id) : mru.length);
  return [...others].sort((a, b) => age(b) - age(a)).slice(0, over).map((t) => t.id);
};

/** After tabs change: remove empty panes (a neighbor fills in) and sync each pane's shown tab and focus. show = show that tab in that pane */
const settle = (next: Tab[], pane: Pane, show?: { g: Group; id: string }) => {
  const p = prunePanes(pane, new Set(next.map((t) => t.group)));
  const ls = leaves(p);
  setPanes(p);
  setActiveIds((a) =>
    a.map((cur, g) => {
      if (!ls.includes(g)) return null;
      if (show?.g === g) return show.id;
      if (cur && next.some((t) => t.id === cur && t.group === g)) return cur;
      return useTabsStore.getState().mru.find((id) => next.some((t) => t.id === id && t.group === g)) ?? last(next.filter((t) => t.group === g))?.id ?? null;
    }),
  );
  setFocused((f) => (show && ls.includes(show.g) ? show.g : ls.includes(f) ? f : ls[0]));
};

/** Restored tabs not loaded yet that a pane shows: they load however they became shown (click, close, move, tab limit, layout
 *  restore), hidden ones wait (#187) */
const shownStale = (s: { tabs: Tab[]; activeIds: (string | null)[] }): Tab[] => s.tabs.filter((t) => t.stale && s.activeIds.includes(t.id));

/** Move a tab to another pane */
const moveTo = (id: string, g: Group) =>
  setTabs((ts) => {
    const next = ts.map((t) => (t.id === id ? { ...t, group: g } : t));
    settle(next, useTabsStore.getState().panes, { g, id });
    return next;
  });

const togglePin = (t: Tab) => {
  setTabs((ts) => {
    const flipped = ts.map((x) => (x.id === t.id ? { ...x, pinned: !x.pinned } : x));
    // Pinned tabs go to the left within the group (Keep pinned tabs on the left)
    return [...flipped.filter((x) => x.pinned), ...flipped.filter((x) => !x.pinned)];
  });
};

export { allTabs, buildTab, closeTabs, ddlObject, moveTo, overLimit, patch, remember, settle, shownStale, snapshot, sqlOf, togglePin, updStashed, updTab };
