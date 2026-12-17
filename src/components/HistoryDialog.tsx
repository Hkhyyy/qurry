import { useEffect, useMemo, useState } from "react";
import { ask, askTextChoice } from "../lib/dialogs";
import { Button, List, ListItem, Modal, modArrow, SearchField, Tabs } from "../ui";
import { DbKind, history, HistoryItem, Snippet } from "../lib/api";
import { SqlBlock } from "./SqlBlock";

/**
 * DataGrip "Browse Query History" (⌥⌘e) + snippets (named saved queries). History lives in the config folder, shared with the TUI.
 * Typing = filter, double-click/↩ = paste into the console, ⌦ = delete
 */
const OLD_KEY = "dbtool.queryHistory";

/** Migrate the old history (localStorage) once and delete it (called after the app is up: once the backend is ready) */
export function migrateOldHistory() {
  try {
    const raw = localStorage.getItem(OLD_KEY);
    if (!raw) return;
    const items: HistoryItem[] = JSON.parse(raw);
    history.import(items).then(() => localStorage.removeItem(OLD_KEY), () => {});
  } catch {
    /* The app runs even if migration fails */
  }
}

/** Record a statement that was run (the backend masks passwords); asWritten: with its :name parameters, when values were put in */
export function pushHistory(h: { connId: string; database?: string; sql: string; asWritten?: string }) {
  history.add(h.connId, h.database, h.sql, h.asWritten).catch(() => {});
}

/** Save the current console's query as a snippet (asks for a name), and whether to use it only in this Data Source */
export async function saveSnippet(sql: string, connId: string, connName: string): Promise<string | null> {
  const text = sql.trim();
  if (!text) return null;
  const r = await askTextChoice("Snippet name", text.replace(/\s+/g, " ").slice(0, 40), [`Only for "${connName}"`, "For all data sources"]);
  if (!r?.text) return null;
  await history.saveSnippet({ id: "", name: r.text, sql: text, connId: r.choice === 0 ? connId : null });
  return r.text;
}

/** Save as Snippet… from a console (its editor's context menu, ⌘k): `sql` is the selection, or the statement at the caret, as written */
export async function saveConsoleSnippet(sql: string, c: { id: string; name: string } | undefined, setStatus: (s: string) => void) {
  if (!c) return;
  if (!sql.trim()) return setStatus("Nothing to save — write or select a query");
  if (await saveSnippet(sql, c.id, c.name)) setStatus("Snippet saved (⌘k › Snippets…)");
}

/** written: a history entry's statement with its :name parameters (what Save as Snippet keeps) */
type Row = { id: string; title: string; sql: string; written?: string; sub: string };

export function HistoryDialog({ connId, kind, title, initialTab = "history", onPick, onClose }: { connId: string; kind: DbKind; title: string; initialTab?: "history" | "snippets"; onPick: (sql: string) => void; onClose: () => void }) {
  const [tab, setTab] = useState<"history" | "snippets">(initialTab);
  const [items, setItems] = useState<HistoryItem[]>([]);
  const [snips, setSnips] = useState<Snippet[]>([]);
  const [q, setQ] = useState("");
  const [idx, setIdx] = useState(0);
  const reload = () => {
    history.list(connId, "", 2000).then(setItems, () => {});
    history.snippets(connId).then(setSnips, () => {});
  };
  useEffect(reload, [connId]);

  const fmt = (ts: number) => new Date(ts).toLocaleString();
  const list: Row[] = useMemo(() => {
    const f = q.toLowerCase();
    if (tab === "history") return items.filter((h) => !f || h.sql.toLowerCase().includes(f)).map((h) => ({ id: h.id, title: h.sql.replace(/\s+/g, " ").slice(0, 120), sql: h.sql, written: h.asWritten, sub: fmt(h.ts) }));
    return snips.filter((s) => !f || s.name.toLowerCase().includes(f) || s.sql.toLowerCase().includes(f)).map((s) => ({ id: s.id, title: s.name, sql: s.sql, sub: s.connId ? "this data source" : "everywhere" }));
  }, [tab, items, snips, q]);
  const cur = list[Math.min(idx, list.length - 1)];
  const del = async (r: Row) => {
    if (tab === "history") await history.remove(r.id);
    else if (await ask(`Delete snippet "${r.title}"?`, { okLabel: "Delete", danger: true })) await history.deleteSnippet(r.id);
    reload();
  };
  const toSnippet = async (r: Row) => {
    if (await saveSnippet(r.written ?? r.sql, connId, title.replace(/ Query History$/, ""))) {
      reload();
      setTab("snippets");
    }
  };

  return (
    <Modal
      title={title}
      size="xl"
      className="history"
      fixed
      bodyClassName="fill"
      onClose={onClose}
      onKeyDown={(e) => {
        if (modArrow(e)) return;
        if (e.key === "ArrowDown") setIdx((i) => Math.min(i + 1, list.length - 1));
        else if (e.key === "ArrowUp") setIdx((i) => Math.max(i - 1, 0));
        else if (e.key === "Enter" && cur && !(e.target as HTMLElement).closest("button")) onPick(cur.sql);
        else if ((e.key === "Delete" || (e.metaKey && e.key === "Backspace")) && cur && (e.target as HTMLElement).tagName !== "INPUT") del(cur);
        else return;
        e.preventDefault();
      }}
      footer={
        <>
          <span className="ui-modal-foot-hint">Double-click or ↩ to paste into the console · ⌦ to delete</span>
          {tab === "history" && (
            <Button disabled={!cur} onClick={() => cur && toSnippet(cur)}>
              Save as Snippet…
            </Button>
          )}
          <Button onClick={onClose}>Close</Button>
          <Button variant="primary" disabled={!cur} onClick={() => cur && onPick(cur.sql)}>
            Paste to Console
          </Button>
        </>
      }
    >
      <Tabs
        items={[
          { id: "history", label: "History" },
          { id: "snippets", label: `Snippets (${snips.length})` },
        ]}
        value={tab}
        onChange={(t) => (setTab(t), setIdx(0))}
      />
      <SearchField autoFocus className="hist-filter" placeholder="Type to filter" value={q} onChange={(e) => (setQ(e.target.value), setIdx(0))} />
      <div className="hist-body">
        <List boxed className="hist-list" empty={tab === "history" ? "No queries yet." : "No snippets yet. Save one from the history, or ⌘k › Save Query as Snippet."}>
          {list.map((r, i) => (
            <ListItem key={r.id} mono title={r.title} trailing={r.sub} selected={r === cur} onClick={() => setIdx(i)} onDoubleClick={() => onPick(r.sql)} />
          ))}
        </List>
        <SqlBlock className="hist-preview" sql={cur?.sql ?? ""} kind={kind} />
      </div>
    </Modal>
  );
}
