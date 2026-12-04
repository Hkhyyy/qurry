import { api, ConnectionView, defaultDbOf, searchPathSql } from "../../lib/api";
import { leaves } from "../../lib/panes";
import type { EditTarget } from "../../components/ResultGrid";
import { tabLimit } from "../../lib/tabLimit";
import { buildTab, closeTabs, overLimit, patch, remember } from "./ops";
import { setActiveIds, setFocused, setTabs, useTabsStore } from "./store";
import { DdlOf, Group, Tab } from "./types";
import { pendingItems } from "../grid/askPending";

/** Showing a tab, and opening new ones (in the focused pane unless told otherwise) */
export function useTabs({ setStatus }: { setStatus: (s: string) => void }) {
  const focused = useTabsStore((s) => s.focused);
  const activate = (t: Tab) => {
    setFocused(t.group);
    setActiveIds((a) => a.map((x, g) => (g === t.group ? t.id : x)));
    useTabsStore.setState({ mru: [t.id, ...useTabsStore.getState().mru.filter((x) => x !== t.id)] });
    remember(t);
  };

  // ───────── Opening tabs ─────────
  const addTab = (
    c: ConnectionView,
    kind: Tab["kind"],
    opts: { title?: string; sql?: string; database?: string; tableSql?: string; edit?: EditTarget; group?: Group; where?: string; orderBy?: string; objKind?: string; ddlOf?: DdlOf },
  ) => {
    const database = opts.database && opts.database !== defaultDbOf(c) ? opts.database : undefined;
    const base = database ? `${c.name}/${database}` : c.name;
    // The next number after the highest one taken (by count, a closed console_2 would give a second console_3)
    const taken = useTabsStore.getState().tabs.filter((t) => t.kind === "console" && t.connId === c.id && t.database === database);
    const n = taken.reduce((hi, t) => Math.max(hi, /^console_(\d+) /.exec(t.title)?.[1] ? Number(/^console_(\d+) /.exec(t.title)![1]) : /^console /.test(t.title) ? 1 : 0), 0);
    const ls = leaves(useTabsStore.getState().panes);
    const group: Group = opts.group ?? (ls.includes(focused) ? focused : ls[0]);
    // If the name already starts with brackets like [DEV], don't wrap it again ("console [[DEV] shop]" → "console [DEV] shop")
    const where = base.startsWith("[") ? base : `[${base}]`;
    const tab = buildTab(c, kind, opts, group, opts.title ?? (n === 0 ? `console ${where}` : `console_${n + 1} ${where}`));
    // Transaction control: if Manual is the default, open the session as Manual too
    if (tab.txManual) api.setTxMode(tab.target, tab.id, true).catch((e) => setStatus(String(e)));
    setTabs((ts) => [...ts, tab]);
    activate(tab);
    // Tab limit (Settings › Appearance › Editor tabs; off by default): past it, the least recently used unpinned tab of the pane closes
    // (DataGrip), unless its grid has pending edits: that one stays open
    setTimeout(() => {
      const { tabs, mru } = useTabsStore.getState();
      closeTabs(overLimit(tabs, tab, mru, tabLimit()).filter((id) => !pendingItems(tabs.filter((t) => t.id === id)).length));
    });
    return tab;
  };

  /** schema: where it was opened from (a schema, or an object in it). On PostgreSQL the console starts there, as if picked top right,
   *  unless the data source's Switch schema is Manual or Disable (#191) */
  const openConsole = (c: ConnectionView, db?: string, sql?: string, schema?: string) => {
    const tab = addTab(c, "console", { database: db, sql });
    if (schema && c.kind === "postgres" && (c.options?.switchSchema ?? "auto") === "auto") {
      patch(tab.id, { schema });
      api.runQuery(tab.target, searchPathSql(schema), tab.id).catch((e) => (patch(tab.id, { schema: undefined }), setStatus(String(e))));
    }
    return tab;
  };
  return { activate, addTab, openConsole };
}
