// Counting all rows of a result (#233): the row count's + in a table tab and in a console result (AppState::count_rows)
import { api, type QueryResult, type RowCountState } from "../../lib/api";
import { updTab } from "../tabs/ops";
import { useTabsStore } from "../tabs/store";
import type { Tab } from "../tabs/types";
import { ofRun, sameRun } from "./shared";

/** Kinds whose results can be counted: PostgreSQL and MySQL. A driver's result comes all at once, with nothing kept to count */
export const countsRows = (kind?: string) => kind === "postgres" || kind === "mysql";

/** The tab's result a count is for: a table tab's, else the console's shown result tab (the core keeps each by its resultId, #239) */
export const countedResult = (t: Tab) => (t.kind === "table" ? t.result : t.results.find((x) => x.id === t.activeResult)?.result) ?? undefined;

/** The tab's result can be counted now (⇧⌘A › Count Rows): more rows to load on a result the core keeps, none counted or counting
 *  yet, a kind that counts. Not while the grid says why it can't load more: that reason holds for the count too (the TUI's rule) */
export const countable = (t: Tab, kind?: string) => {
  const r = countedResult(t);
  return countsRows(kind) && !!r?.truncated && !r.count && !r.moreError && (t.kind === "table" || r.resultId !== undefined);
};

/** The tab counts rows (any of its results): the status bar shows it as a run, and ⌘F2 or its ✕ stops it */
export const counting = (t: Tab) => (t.kind === "table" ? [t.result] : t.results.map((x) => x.result)).some((r) => !!r?.count && "since" in r.count);

/** `count` on the result of tab `tabId` that `sent` is (or a load-more of it), unless a run replaced it. → whether it was there */
function setCount(tabId: string, sent: QueryResult, count?: RowCountState): boolean {
  const t = useTabsStore.getState().tabs.find((x) => x.id === tabId);
  const cur = t?.kind === "table" ? t.result : t?.results.find((x) => x.result && sameRun(x.result, sent))?.result;
  if (!cur || !sameRun(cur, sent)) return false;
  const next = ofRun({ ...cur, count }, cur);
  updTab(tabId, (x) => (x.kind === "table" ? { ...x, result: next } : { ...x, results: x.results.map((e) => (e.result === cur ? { ...e, result: next } : e)) }));
  return true;
}

/** Count all rows of the tab's result: a table tab's table with its filter (not its ORDER BY), a console result's statement. The
 *  total stays on the result until it runs again; a failure says why in the status bar, and the + stays */
export async function countRows(tab: Tab, setStatus: (s: string) => void) {
  const t = useTabsStore.getState().tabs.find((x) => x.id === tab.id);
  const sent = t && countedResult(t);
  if (!t || !sent?.truncated || sent.count) return;
  setCount(t.id, sent, { since: Date.now() });
  try {
    const table = t.kind === "table" && t.edit ? { schema: t.edit.schema, table: t.edit.table, filter: t.where } : undefined;
    const total = await api.countRows(t.id, table, sent.resultId);
    if (setCount(t.id, sent, { total })) setStatus(`${total.toLocaleString("en-US")} rows counted`);
  } catch (e) {
    if (setCount(t.id, sent, undefined)) setStatus(String(e));
  }
}

/** ■: the server stops the count (its countRows then says "Count cancelled") */
export const stopCount = (t: Tab) => void api.cancelCount(t.id).catch(() => {});
