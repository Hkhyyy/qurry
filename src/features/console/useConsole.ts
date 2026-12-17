import { useEffect, useRef, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { analyzePlan, api, auditLog, ConnectionView, defaultDbOf, dialectOf, DbKind, meta, previewImpact, QueryResult, searchPathSql, targetId, useSql } from "../../lib/api";
import { ask, askParams, notice } from "../../lib/dialogs";
import { findParams, substituteParams } from "../../lib/params";
import { pushHistory } from "../../components/HistoryDialog";
import type { OutputLine } from "../../components/ConsolePane";
import { ran, type Content, type RunStmt } from "../../lib/resultTabs";
import { resultTabs } from "../../lib/resultTabsSetting";
import type { MarkStmt } from "../../lib/stmtMark";
import { schemaChanged } from "../../components/SchemaTree";
import { commitNoticeTitle } from "../../lib/commitNotice";
import { sharedOr } from "../../lib/shared";
import { errorView } from "../../lib/errorText";
import { cancelTableLoad, loadTableTab } from "../explorer/tableTab";
import { askedStatements, changesData, explainAnalyzeAsk, explainAnalyzeNote, impactLine, isDdl, isRead, unsafeReason } from "../../lib/stmtKind";
import { explainSql } from "../../lib/explain";
import { withoutComments } from "../../lib/sqlSplit";
import { noticeLines } from "./notices";
import { manualReadsNote, patch, shownStale, updTab } from "../tabs/ops";
import { editorApis, setTabs, useTabsStore } from "../tabs/store";
import type { Tab } from "../tabs/types";
import { appendRows, applyFull, fullRequest, ofRun, sameRun } from "../grid/shared";
import { counting, stopCount } from "../grid/rowCount";
import { pendingItems, registerPendingDeps, settlePending } from "../grid/askPending";
import { otherTarget, readFrom } from "../grid/pending";

/** Max rows kept in the result grid (same as the TUI). Beyond that, export to CSV */
const MAX_ROWS = 100_000;
const capMsg = (n: number) => `Showing the first ${n.toLocaleString()} rows — export to CSV for all of them`;
/** Explain Analyse: ask before the statements qurry_shared::guard::explain_analyze_ask names (the TUI's words). True = go on */
async function askExplainAnalyze(name: string | undefined, kind: DbKind, stmts: string[]): Promise<boolean> {
  const asks = stmts.flatMap((s) => {
    const why = explainAnalyzeAsk(kind, s);
    return why ? [{ s, why }] : [];
  });
  if (!asks.length) return true;
  // Several: each statement with its own reason (as the TUI lists them)
  const one = asks.length === 1;
  const detail = asks.map(({ s, why }) => ({ text: withoutComments(s, kind).slice(0, 300), note: one ? undefined : why }));
  const text = one ? `Explain Analyse really runs the statement, and ${asks[0].why}. Run it anyway?` : `Explain Analyse really runs the statements, and ${asks.length} of them need a look. Run them anyway?`;
  return ask(text, { title: name ? `${name}: Explain Analyse` : "Explain Analyse", detail, okLabel: "Run Anyway", danger: true });
}

/** Query consoles and table tabs: running, Explain, transactions, loading more rows, the database / schema switch */
export function useConsole({ conns, setStatus, refresh }: { conns: ConnectionView[]; setStatus: (s: string) => void; refresh: () => Promise<void> }) {
  /** When a restored tab is first shown: tables load their data, consoles set their transaction mode (Redis views load themselves) */
  const loadStale = async (t: Tab) => {
    patch(t.id, { stale: false });
    if (t.kind === "console" && t.txManual) api.setTxMode(t.target, t.id, true).catch((e) => setStatus(String(e)));
    if (t.kind === "table") loadTable(t);
  };
  // One place for every way a tab becomes shown (#187): loadStale clears stale first, so each tab loads once
  const staleShown = useTabsStore((s) => shownStale(s).map((t) => t.id).join(" "));
  useEffect(() => {
    for (const t of shownStale(useTabsStore.getState())) loadStale(t);
  }, [staleShown]);
  /** Load a table tab's PK, then its data: the same load as a tab just opened (loadTableTab: a reconnect it waits on shows with
   *  Cancel, a metadata error is said) */
  const loadTable = (t: Tab) => {
    if (t.edit && t.tableSql) void loadTableTab(t, t.target, t.tableSql, run, setStatus);
  };
  // Data Source just connected: reload table tabs left empty by a failed connection
  const wasConnected = useRef(new Set<string>());
  useEffect(() => {
    const now = new Set(conns.filter((c) => c.connected).map((c) => c.id));
    const back = [...now].filter((id) => !wasConnected.current.has(id));
    wasConnected.current = now;
    if (!back.length) return;
    for (const t of useTabsStore.getState().tabs) {
      if (t.kind === "table" && back.includes(t.connId) && t.error && !t.running && !t.stale) loadTable(t);
    }
  }, [conns]);

  // ───────── Console DB / schema selection (top right of the DataGrip console) ─────────
  const [dbCache, setDbCache] = useState<Record<string, string[]>>({});
  const [schemaCache, setSchemaCache] = useState<Record<string, string[]>>({});
  const loadDbList = (connId: string) => {
    if (dbCache[connId]) return;
    meta.databases(connId).then((d) => setDbCache((c) => ({ ...c, [connId]: d })), () => {});
  };
  const loadSchemaList = (target: string) => {
    if (schemaCache[target]) return;
    meta.schemas(target).then((d) => setSchemaCache((c) => ({ ...c, [target]: d.filter((x) => !x.isSystem).map((x) => x.name) })), () => {});
  };
  const switchDatabase = async (tab: Tab, db: string) => {
    const c = conns.find((x) => x.id === tab.connId);
    if (!c) return;
    // Its grids' edits were read from this database and go only there: asked about first, in one question with the transaction
    const edits = await settlePending(pendingItems([tab]), "switching the database", { close: { rollback: tab.inTx ? [tab] : [] } });
    if (edits === "stop") return;
    if (edits === "none" && tab.inTx && !(await ask("This console has uncommitted changes. Switching the database rolls them back. Continue?", { okLabel: "Switch and Roll Back", danger: true }))) return;
    const database = db !== defaultDbOf(c) ? db : undefined;
    api.closeSession(tab.id).catch(() => {}); // The next run opens a session on the new DB
    patch(tab.id, { database, target: targetId(c.id, database), schema: undefined, inTx: false });
    setStatus(`Console switched to database ${db}`);
  };
  const switchSchema = async (tab: Tab, schema: string) => {
    try {
      const c = conns.find((x) => x.id === tab.connId);
      if (c?.kind === "mysql") {
        // In MySQL, schema = database
        await api.runQuery(tab.target, useSql(schema), tab.id);
        patch(tab.id, { schema });
        setStatus(`USE ${schema}`);
        return;
      }
      await api.runQuery(tab.target, searchPathSql(schema), tab.id);
      patch(tab.id, { schema });
      setStatus(`search_path = ${schema}, public`);
    } catch (e) {
      setStatus(String(e));
    }
  };

  // ───────── Running ─────────
  const run = async (tab: Tab, sql: string) => {
    if (!sql.trim()) return;
    patch(tab.id, { running: true, error: null, lastSql: sql });
    setStatus("Executing…");
    try {
      const r = await api.runQuery(tab.target, sql, tab.id);
      patch(tab.id, { running: false, result: r });
      setStatus(r.hasResultSet ? `${r.rows.length}${r.truncated ? "+" : ""} rows retrieved in ${r.elapsedMs} ms` : `${r.rowsAffected} rows affected in ${r.elapsedMs} ms`);
      refresh();
    } catch (e) {
      patch(tab.id, { running: false, error: String(e), result: null });
      setStatus("Query failed");
    }
  };

  // ───────── Console run (multiple statements → multiple result tabs, Output log) ─────────
  const nowTs = () => {
    const d = new Date();
    const p2 = (n: number) => String(n).padStart(2, "0");
    return `${d.getFullYear()}-${p2(d.getMonth() + 1)}-${p2(d.getDate())} ${p2(d.getHours())}:${p2(d.getMinutes())}:${p2(d.getSeconds())}`;
  };
  const log = (id: string, level: OutputLine["level"], text: string, stmt?: string, sql?: string) =>
    updTab(id, (t) => ({ ...t, output: [...t.output.slice(-999), { ts: nowTs(), text, level, stmt, sql }] }));
  /**
   * After "Allow unencrypted" under a console's or table tab's connect error: only reconnect. A console never runs the statement again (it may write);
   * a table tab reloads once connected, as after any failed connection
   */
  const reconnectAfterTls = async (connId: string, consoleTab?: string) => {
    setStatus(`Connecting to ${conns.find((c) => c.id === connId)?.name ?? connId}…`);
    try {
      await api.connect(connId);
      if (consoleTab) log(consoleTab, "info", "Connected. Run again.");
      setStatus(consoleTab ? "Connected. Run again." : "Connected");
    } catch (e) {
      if (consoleTab) log(consoleTab, "error", String(e));
      setStatus(`Connection failed: ${String(e)}`);
    }
    refresh();
  };
  /** The table tab's grid takes the keys (the error and its button are about to go away) */
  const focusTableGrid = (tabId: string) => document.querySelector<HTMLElement>(`.work-layer[data-tab="${tabId}"] .grid-scroll`)?.focus();
  /** Result tab title: leading comment of the query → table name → Result N (DataGrip) */
  const resultTitle = (sql: string, n: number) => {
    const c = /^\s*(?:--\s*(.+)|\/\*\s*([\s\S]*?)\*\/)/.exec(sql);
    if (c) return (c[1] ?? c[2]).trim().split("\n")[0].slice(0, 40);
    const f = /\bfrom\s+((?:"[^"]+"|\w+)(?:\.(?:"[^"]+"|\w+))?)/i.exec(sql);
    return f ? f[1].replace(/"/g, "") : `Result ${n}`;
  };
  /** `run`: each statement with its place in the script (its result tab follows it: lib/resultTabs). `mark`: the gutter marks of the
   *  statements (running, then done or failed; none for those after a failure) */
  const executeConsole = async (tabId: string, run: RunStmt[], explain?: "plan" | "analyze", mark?: MarkStmt) => {
    const tab = useTabsStore.getState().tabs.find((t) => t.id === tabId);
    let stmts = run.map((r) => r.sql);
    if (!tab || !stmts.length) return;
    // The script may be edited until the results come (while rows are counted, while it runs): their places follow it (edited)
    updTab(tabId, (t) => ({ ...t, pending: run }));
    const drop = () => updTab(tabId, (t) => ({ ...t, pending: undefined }));
    const c = conns.find((x) => x.id === tab.connId);
    const kind = c?.kind ?? "postgres";
    // User parameters (:name, lib/params): asked once, then every check below, the run, History and Output see the final SQL (the
    // editor keeps its text); Cancel runs nothing. The values are the console's, offered again next time. History also keeps a
    // statement as written, for Save as Snippet (#288)
    const written = stmts;
    const found = stmts.map((s) => findParams(s, kind));
    const names = [...new Set(found.flat().map((p) => p.name))];
    if (names.length) {
      const values = await askParams(names, tab.params ?? {}, stmts.filter((_, i) => found[i].length).join("\n"), kind);
      if (!values) return drop();
      updTab(tabId, (t) => ({ ...t, params: { ...t.params, ...values } }));
      stmts = stmts.map((s) => substituteParams(s, kind, values));
    }
    // Confirm dangerous statements (UPDATE/DELETE without WHERE, DROP, TRUNCATE — same rules as the core guard). Not for Explain:
    // Explain Analyse asks its own question below, with this reason when there is one (one dialog, as in the TUI)
    if (!explain) {
      for (const s of stmts) {
        const why = unsafeReason(kind, s);
        if (why && !(await ask(`${why}. Run it anyway?`, { title: c ? `${c.name}: dangerous statement` : "Dangerous statement", detail: [{ text: withoutComments(s, kind).slice(0, 300), tone: "danger" }], okLabel: "Run Anyway", danger: true }))) return drop();
      }
    }
    // Explain Analyse really runs the statement: PostgreSQL · MySQL roll it back (below), other kinds don't. Ask first when the rollback
    // may not undo it all or nothing does (qurry_shared::guard::explain_analyze_ask, the TUI's rule and words)
    const wraps = kind === "postgres" || kind === "mysql";
    // Each statement's Explain (qurry_shared::explain, the TUI's): PostgreSQL as JSON for the plan tree, other kinds' rows as a grid.
    // A kind without it says so in Output and on the statement's mark, and nothing is sent
    const [analyze, json] = [explain === "analyze", kind === "postgres"];
    const built = explain ? stmts.map((s) => explainSql(s, kind, analyze, json)) : [];
    const no = built.findIndex((b) => "err" in b);
    if (no >= 0) {
      const err = (built[no] as { err: string }).err;
      const out = crypto.randomUUID();
      const ts = nowTs();
      log(tabId, "sql", `${c?.name ?? ""}> ${stmts[no]}`, out);
      log(tabId, "error", err);
      mark?.(no, { state: "error", out, ts, text: err });
      updTab(tabId, (t) => ({ ...t, activeResult: "output", pending: undefined }));
      setStatus(err);
      return;
    }
    // What Explain puts before each statement (the error mark below takes it off)
    const pre = explain ? (explainSql("", kind, analyze, json) as { sql: string }).sql.length : 0;
    if (explain === "analyze" && !(await askExplainAnalyze(c?.name, kind, stmts))) return drop();
    // Production: for data-changing statements, count the rows that will change, show it and ask (counted with SELECT count(*))
    if (c?.options?.confirmChanges && !explain) {
      // The TUI's rule and words (qurry_shared::production): a write keyword only inside a string or a comment (MySQL # too) doesn't
      // make a read a write; 0 rows normal, 1~99 warning, 100+ · uncountable · DDL danger
      const writes = askedStatements(kind, stmts, !!explain);
      if (writes.length) {
        setStatus("Counting the rows this will change…");
        const detail: { text: string; value: string; tone?: "danger" | "warn" }[] = [];
        for (const w of writes) {
          const n = await previewImpact(tab.target, w).then((n): { Ok: number | null } => ({ Ok: n }), (e): { Err: string } => ({ Err: String(e) }));
          detail.push({ text: withoutComments(w, kind).slice(0, 300), ...impactLine(kind, w, n) });
        }
        setStatus("Ready");
        if (!(await ask("These statements change data. Run them?", { title: `Production: ${c.name}`, detail, okLabel: "Run", danger: true }))) return drop();
      }
    }
    // Each statement's result goes to its own tab (lib/resultTabs). While running, Output shows the statements as they run (a pinned
    // tab being viewed stays)
    const runWrites = !explain && stmts.some((s) => changesData(kind, s));
    updTab(tabId, (t) => ({ ...t, running: true, runWrites, activeResult: t.results.some((r) => r.id === t.activeResult && r.pinned) ? t.activeResult : "output" }));
    setStatus("Executing…");
    const cap = resultTabs();
    /** Put statement i's result in its tab (shown once the run ends); the entry it went to */
    const toTab = (i: number, content: Content) => {
      let id = "";
      updTab(tabId, (t) => {
        const at = t.pending?.[i] ?? run[i];
        const s = ran(t, cap, at.stmt, crypto.randomUUID(), content, at.into);
        id = s.activeResult;
        return { ...s, activeResult: t.activeResult };
      });
      return id;
    };
    /** A statement ended the cursor of an earlier result that can't be read again (#239): that grid says why at once, as a failed
     *  load-more does (the TUI's words) */
    const ended = (r?: QueryResult) => {
      const e = r?.ended;
      if (!e) return r;
      updTab(tabId, (t) => ({ ...t, results: t.results.map((x) => (x.result?.resultId === e.id ? { ...x, result: ofRun({ ...x.result, moreError: moreRowsFailed(e.why) }, x.result) } : x)) }));
      return r;
    };
    let lastActive = "output";
    // Number of changing statements already committed in Auto mode (reported if a later one fails)
    let committed = 0;
    // Statements that ran but whose result the Production log couldn't record (a warning, not a failure: running them again would repeat them)
    let warned = 0;
    for (const [i, sql0] of stmts.entries()) {
      const sql = explain ? (built[i] as { sql: string }).sql : sql0;
      const out = crypto.randomUUID();
      const ts = nowTs();
      log(tabId, "sql", `${c?.name ?? ""}> ${sql0}`, out);
      mark?.(i, { state: "running", out, ts });
      const ok = (text: string) => (log(tabId, "info", text), mark?.(i, { state: "ok", out, ts, text }));
      // Explain Analyse actually runs the statement → run it in a transaction and always roll back (a savepoint when one may be
      // open, so nothing pending is committed: core's explain_wrap, the TUI's rule). Reads too: a function a SELECT calls may write
      const dry = explain === "analyze" && wraps;
      const inTx0 = !!useTabsStore.getState().tabs.find((t) => t.id === tabId)?.inTx;
      try {
        let r: QueryResult;
        if (dry) {
          const [begin, back] = await api.explainWrap(tab.target, tabId);
          ended(await api.runQuery(tab.target, begin, tabId));
          let after: QueryResult | undefined;
          try {
            r = ended(await api.runQuery(tab.target, sql, tabId))!;
          } finally {
            after = ended(await api.runQuery(tab.target, back, tabId).catch((e) => (log(tabId, "error", `Roll back after Explain Analyse failed: ${String(e)}`), undefined)));
          }
          r = { ...r, inTransaction: after?.inTransaction ?? inTx0 };
          const note = explainAnalyzeNote(kind, sql0);
          if (note) log(tabId, note.level, `Explain Analyse ${note.text}`);
        } else {
          r = ended(await api.runQuery(tab.target, sql, tabId))!;
        }
        pushHistory({ connId: tab.connId, database: tab.database, sql: sql0, asWritten: found[i].length ? written[i] : undefined });
        updTab(tabId, (t) => ({ ...t, inTx: !!r.inTransaction, txIdle: undefined }));
        if (!r.inTransaction && !isRead(kind, sql0) && !dry) committed++;
        for (const n of noticeLines(r.notices)) log(tabId, n.level, n.text);
        if (r.warning) {
          warned++;
          log(tabId, "warn", `Warning: ${r.warning}`);
        }
        if (explain && kind === "postgres") {
          const raw = String(r.rows[0]?.[0] ?? "");
          const plan = await analyzePlan(raw).catch(() => null);
          const pretty = (() => {
            try {
              return JSON.stringify(JSON.parse(raw), null, 2);
            } catch {
              return raw;
            }
          })();
          lastActive = toTab(i, { title: resultTitle(sql0, i + 1), sql: sql0, kind: "plan", result: null, plan: plan ?? undefined, planJson: pretty });
          ok(`Plan retrieved in ${r.elapsedMs} ms`);
        } else if (r.hasResultSet) {
          // One that can't load more says why at once
          const shown = r.noMore ? { ...r, moreError: moreRowsFailed(r.noMore) } : r;
          // Its edits go only to the database it was read from (the console may switch to another)
          readFrom(shown, tab.target);
          lastActive = toTab(i, { title: resultTitle(sql0, i + 1), sql: sql0, kind: "result", result: shown });
          ok(`${r.rows.length}${r.truncated ? "+" : ""} row${r.rows.length === 1 ? "" : "s"} retrieved starting from 1 in ${r.elapsedMs} ms`);
        } else {
          ok(`${r.rowsAffected} row${r.rowsAffected === 1 ? "" : "s"} affected in ${r.elapsedMs} ms`);
          // Production: notify if an undo SQL was recorded (production operation log)
          if (c?.options?.confirmChanges && r.rowsAffected > 0 && !dry) {
            const last = (await auditLog(tab.connId, "", 1).catch(() => []))[0];
            if (last?.undo) log(tabId, "info", "Undo saved — ⇧⌘A › Production Log…");
          }
        }
      } catch (e) {
        log(tabId, "error", String(e), undefined, sql);
        // The server's spot, in the statement's own text (Explain sent it after its EXPLAIN …); past a parameter's value it no longer
        // matches the editor's text, so only the statement is marked
        const pos = sharedOr(undefined, (s) => s.errorPosition(String(e), sql));
        const at = pos !== undefined && pos >= pre && pos - pre < (found[i][0]?.start ?? Infinity) ? pos - pre : undefined;
        mark?.(i, { state: "error", out, ts, text: errorView(e).summary, at });
        if (committed > 0) log(tabId, "error", `Note: ${committed} earlier statement${committed > 1 ? "s" : ""} of this run ${committed > 1 ? "were" : "was"} already committed (Auto mode) and ${committed > 1 ? "were" : "was"} not rolled back`);
        // Even on error a transaction may be open (e.g. first statement fails in Manual) → sync the Commit/Roll back buttons
        syncTx(tabId);
        // DDL among the earlier statements may already be applied
        if (!explain && stmts.some((s) => isDdl(kind, s) !== false)) schemaChanged(tab.connId, tab.database ?? (c ? defaultDbOf(c) : ""));
        lastActive = "output";
        updTab(tabId, (t) => ({ ...t, running: false, activeResult: "output", pending: undefined }));
        setStatus(mark ? "Query failed: the error is marked in the editor and kept in Output — fix the statement and run it again" : "Query failed (see Output)");
        refresh();
        return;
      }
    }
    updTab(tabId, (t) => ({ ...t, running: false, activeResult: lastActive, lastSql: stmts[stmts.length - 1], pending: undefined }));
    setStatus(`${stmts.length} statement${stmts.length > 1 ? "s" : ""} executed${warned ? ` · ${warned} with a warning (see Output)` : ""}`);
    // If tables or columns were created, altered, or dropped, show it in the explorer right away
    if (!explain && stmts.some((s) => isDdl(kind, s) !== false)) schemaChanged(tab.connId, tab.database ?? (c ? defaultDbOf(c) : ""));
    refresh();
  };

  /** The grid's line for a failed load-more (the TUI's words: qurry_shared::errors::more_rows_failed) */
  const moreRowsFailed = (e: unknown) => sharedOr(String(e), (s) => s.moreRowsFailed(String(e)));
  /** Load more rows of a console's result tab: each result by its own id (#239), the last one on its cursor, an earlier one read
   *  again by the core (or why it can't be) */
  const fetchMoreEntry = async (tabId: string, entryId: string) => {
    const tab = useTabsStore.getState().tabs.find((t) => t.id === tabId);
    // A run in the tab is replacing the results: a load-more now would be answered for the old one (the new grid asks for its own)
    if (!tab || tab.running) return;
    const sent = tab.results.find((x) => x.id === entryId)?.result;
    const shown = sent?.rows.length ?? 0;
    if (shown >= MAX_ROWS) return setStatus(capMsg(shown));
    updTab(tabId, (t) => ({ ...t, loadingMore: true }));
    // A rerun put a new result in this entry (it keeps the entry's id): this answer is for the old one, so it is dropped
    const asked = (t?: Tab) => sameRun(t?.results.find((x) => x.id === entryId)?.result, sent);
    const answer = (f: (t: Tab) => Tab) => updTab(tabId, (t) => (asked(t) ? f({ ...t, loadingMore: false }) : { ...t, loadingMore: false }));
    try {
      const r = await api.fetchMore(tabId, sent?.resultId);
      answer((t) => ({ ...t, results: t.results.map((x) => (x.id === entryId && x.result ? { ...x, result: appendRows(x.result, r) } : x)) }));
    } catch (e) {
      // The result isn't complete: keep its "+" and say in the grid why no more rows came
      const moreError = moreRowsFailed(e);
      const current = asked(useTabsStore.getState().tabs.find((t) => t.id === tabId));
      answer((t) => ({ ...t, results: t.results.map((x) => (x.id === entryId && x.result ? { ...x, result: ofRun({ ...x.result, moreError }, x.result) } : x)) }));
      if (current) setStatus(moreError);
    }
  };

  /** Read the console's transaction state into the tab (after an error the Commit / Roll back buttons may be stale) */
  const syncTx = (tabId: string) => api.txState(tabId).then((inTx) => updTab(tabId, (t) => ({ ...t, inTx, txIdle: inTx ? t.txIdle : undefined })), () => {});
  // A Production console's transaction left open (core tx_reminders, on the housekeeping beat): in its Output, on its pending badge
  // and in the status bar
  useEffect(() => {
    let off: (() => void) | undefined;
    listen<{ tabId: string; message: string }>("tx-idle", (e) => {
      const { tabId, message } = e.payload;
      log(tabId, "warn", message);
      updTab(tabId, (t) => ({ ...t, txIdle: message }));
      setStatus(message);
    })
      .then((u) => (off = u))
      .catch(() => {});
    return () => off?.();
  }, []);
  /** Commit / Roll back failed: in Output (the status bar cuts it off) and the status bar; a failed COMMIT also in a notice, since it
   * may say the changes were not saved, or that it is unknown whether they were and the data needs a check */
  const txFailed = (tab: Tab, e: unknown, commit: boolean) => {
    log(tab.id, "error", String(e));
    setStatus(String(e));
    patch(tab.id, { activeResult: "output" });
    syncTx(tab.id);
    if (commit) void notice(errorView(e).details, commitNoticeTitle(String(e)));
  };
  const setTxMode = async (tab: Tab, manual: boolean) => {
    let commit = false;
    try {
      // Ask first if there are uncommitted changes (it used to commit silently)
      if (!manual && tab.inTx) {
        if (!(await ask("This console has uncommitted changes.", { title: "Switch to Auto", okLabel: "Commit and Switch", cancelLabel: "Stay in Manual" }))) return;
        commit = true;
        const warning = await api.commitTx(tab.id);
        commit = false;
        log(tab.id, "info", "Transaction committed");
        if (warning) log(tab.id, "warn", `Warning: ${warning}`);
      }
      await api.setTxMode(tab.target, tab.id, manual);
      updTab(tab.id, (t) => ({ ...t, txManual: manual, inTx: manual ? t.inTx : false, txIdle: manual ? t.txIdle : undefined }));
      log(tab.id, "info", `Transaction mode: ${manual ? "Manual" : "Auto"}`);
      // Why a SELECT won't show as pending (Production's first console says its own note)
      if (manual && !conns.find((c) => c.id === tab.connId)?.options?.confirmChanges) for (const l of manualReadsNote(tab.connId)) log(tab.id, "info", l.text);
    } catch (e) {
      txFailed(tab, e, commit);
    }
  };
  const txEnd = async (tab: Tab, what: "commit" | "rollback") => {
    try {
      const warning = what === "commit" ? await api.commitTx(tab.id) : await api.rollbackTx(tab.id);
      updTab(tab.id, (t) => ({ ...t, inTx: false, txIdle: undefined }));
      log(tab.id, "info", what === "commit" ? "Transaction committed" : "Transaction rolled back");
      if (warning) {
        log(tab.id, "warn", `Warning: ${warning}`);
        setStatus(`Warning: ${warning}`);
      }
    } catch (e) {
      txFailed(tab, e, what === "commit");
    }
  };

  /** Reload a table tab with this filter (Reload, WHERE / ORDER BY, a sort): its grid's pending edits are asked about first */
  const applyTableFilter = async (tab: Tab, where: string, orderBy: string) => {
    if (!tab.edit) return;
    const items = pendingItems([tab]);
    if (items.length && (await settlePending(items, "reloading")) === "stop") return;
    const { q } = dialectOf(conns.find((x) => x.id === tab.connId)?.kind);
    let sql = `SELECT * FROM ${q(tab.edit.schema)}.${q(tab.edit.table)}`;
    if (where) sql += ` WHERE ${where}`;
    if (orderBy) sql += ` ORDER BY ${orderBy}`;
    sql += ";";
    patch(tab.id, { where, orderBy, tableSql: sql });
    // Also reload the PK for tabs that didn't get one (tabs opened during a failed connection)
    if (tab.edit.pk.length) run({ ...tab, tableSql: sql }, sql);
    else loadTable({ ...tab, tableSql: sql });
  };

  const fetchMore = async (tab: Tab) => {
    if (useTabsStore.getState().tabs.find((t) => t.id === tab.id)?.running) return;
    const shown = tab.result?.rows.length ?? 0;
    if (shown >= MAX_ROWS) return setStatus(capMsg(shown));
    // The result asked for: a run meanwhile (reload, filter) replaced it, and the answer for the old one is dropped
    const sent = useTabsStore.getState().tabs.find((t) => t.id === tab.id)?.result;
    const answer = (f: (r: QueryResult) => QueryResult, status: string) => {
      const current = sameRun(useTabsStore.getState().tabs.find((t) => t.id === tab.id)?.result, sent);
      setTabs((ts) => ts.map((t) => (t.id !== tab.id ? t : t.result && sameRun(t.result, sent) ? { ...t, loadingMore: false, result: f(t.result) } : { ...t, loadingMore: false })));
      if (current) setStatus(status);
    };
    patch(tab.id, { loadingMore: true });
    try {
      const r = await api.fetchMore(tab.id, sent?.resultId);
      answer((x) => appendRows(x, r), `${(sent?.rows.length ?? 0) + r.rows.length}${r.truncated ? "+" : ""} rows retrieved`);
    } catch (e) {
      const moreError = moreRowsFailed(e);
      answer((x) => ofRun({ ...x, moreError }, x), moreError);
    }
  };

  /** The whole values of cut cells ([data row, col]) of a table tab's result, or of a console's result entry: read by the result's key
   *  on the tab's session and written into its rows (one store patch). → the result as it is then; undefined when a run replaced it
   *  or the read failed (said in the status bar) */
  const fetchFull = async (tabId: string, entryId: string | undefined, cells: [number, number][]): Promise<QueryResult | undefined> => {
    const find = (t?: Tab) => (entryId ? t?.results.find((x) => x.id === entryId)?.result : t?.result) ?? undefined;
    const tab = useTabsStore.getState().tabs.find((t) => t.id === tabId);
    const sent = find(tab);
    const edit = entryId ? sent?.edit : tab?.edit;
    if (!tab || !sent || !edit || !cells.length) return sent;
    const { rows, cols, req } = fullRequest(sent, edit, cells);
    let got: (unknown[] | null)[];
    try {
      got = await api.fetchValues(tab.target, tab.id, req);
    } catch (e) {
      setStatus(`Couldn't read the whole value: ${String(e)}`);
      return undefined;
    }
    // A load-more meanwhile is the same run (its rows come after these); a run that replaced the result gets nothing
    const now = find(useTabsStore.getState().tabs.find((t) => t.id === tabId));
    if (!now || !sameRun(now, sent)) return undefined;
    const { result, missing } = applyFull(now, cells, rows, cols, got);
    updTab(tabId, (t) => (entryId ? { ...t, results: t.results.map((x) => (x.id === entryId ? { ...x, result } : x)) } : { ...t, result }));
    if (missing) setStatus(`${missing} row${missing === 1 ? " isn't" : "s aren't"} in ${edit.schema}.${edit.table} any more: ${missing === 1 ? "its" : "their"} values stay cut. Run the query again to see the rows as they are now.`);
    return result;
  };

  const cancel = async (tab: Tab) => {
    // Counting all rows (on a connection of its own): ⌘F2 and the status bar's ✕ stop that when nothing else runs
    if (!tab.running && !tab.loadingMore && counting(tab)) return stopCount(tab);
    // A table tab still waiting for its metadata: no statement runs on its session yet
    if (cancelTableLoad(tab.id)) return;
    try {
      await api.cancelQuery(tab.id);
      setStatus("Cancel requested");
    } catch (e) {
      setStatus(String(e));
    }
  };

  // Renders the status bar again when a ⌘↩ starts or stops waiting for the module (the wait lives in ConsolePane)
  const [, setPendingRuns] = useState(0);
  /** ⌘F2, the toolbars' ■ and the status bar's ✕: cancel the running statement or load-more (it reads on the tab's session, so the same cancel
   * stops it), or the ⌘↩ still waiting for the WebAssembly module */
  const canCancel = (t?: Tab | null) => !!t && (t.running || t.loadingMore || counting(t) || !!editorApis.get(t.id)?.loading());
  /** What the status bar says while a console or table tab is busy (its RunningBar), or undefined */
  const busyLabel = (t: Tab) =>
    t.kind !== "console" && t.kind !== "table"
      ? undefined
      : editorApis.get(t.id)?.loading()
        ? "Loading the statement splitter"
        : t.running
          ? t.kind === "console" ? "Executing" : `Loading ${t.title}`
          : t.loadingMore
            ? "Loading more rows"
            : counting(t)
              ? "Counting rows"
              : undefined;
  const cancelRun = (t: Tab) => {
    const ed = editorApis.get(t.id);
    if (ed?.loading()) ed.cancelPending();
    else cancel(t);
  };

  /** Save a grid's edits, for a table tab and a console result alike. then = show the saved rows (run the grid's statement again).
   *  A console in Manual mode or with a transaction open runs them in it: they stay pending until Commit / Roll back (#106) */
  /** Save a grid's edits (of `result`), then `then` (the rows again); false when Production's question was declined; throws why it
   *  failed, or that the console switched to another database since the result was read */
  const submitEdits = async (tab: Tab, statements: string[], result: QueryResult | null | undefined, then = () => void (tab.lastSql && run(tab, tab.lastSql))): Promise<boolean> => {
    const elsewhere = result && otherTarget(result, tab.target);
    if (elsewhere) throw elsewhere;
    const console_ = tab.kind === "console";
    const inTx = console_ && (tab.txManual || tab.inTx);
    // Production asks first, listing the statements (each changes exactly one row)
    const c = conns.find((x) => x.id === tab.connId);
    if (c?.options?.confirmChanges) {
      const detail = statements.map((s) => ({ text: s.replace(/\s+/g, " ").slice(0, 300), value: /^\s*insert/i.test(s) ? "new row" : "1 row", tone: "warn" as const }));
      const n = statements.length;
      const what = `${n} change${n === 1 ? "" : "s"}`;
      const text = inTx ? `Run ${what} in this console's transaction? They stay pending until you Commit or Roll back.` : `Save ${what} to this data source?`;
      if (!(await ask(text, { title: `Production: ${c.name}`, detail, okLabel: inTx ? "Run" : "Save", danger: true }))) return false;
    }
    // None is saved unless each UPDATE/DELETE affects exactly 1 row
    const r = await api.submitEdits(tab.target, console_ ? tab.id : undefined, statements).catch((e) => {
      // A failure may have ended the transaction (a deadlock, a lost connection): the Commit / Roll back buttons follow
      if (console_) syncTx(tab.id);
      throw e;
    });
    if (inTx) updTab(tab.id, (t) => ({ ...t, inTx: true, txIdle: undefined }));
    // A warning means it was saved (only the Production log couldn't record it): reload as on success, so it isn't submitted twice
    const pending = inTx ? " · pending until Commit / Roll back" : "";
    setStatus(`Submitted ${statements.length} statements, ${r.rows} rows affected${pending}${r.warning ? ` · Warning: ${r.warning}` : ""}`);
    if (inTx) log(tab.id, "info", `Submitted ${statements.length} grid edit${statements.length === 1 ? "" : "s"} in the transaction (${r.rows} row${r.rows === 1 ? "" : "s"}): pending until Commit / Roll back`);
    then();
    // The reload replaces the status line right away, and a table tab has no Output: tell them in a dialog (as the TUI does)
    if (r.warning) void notice(r.warning, "Submitted, with a warning");
    return true;
  };
  // The question before closing, reloading or quitting drops pending edits submits them as the grid's Submit does
  registerPendingDeps({
    submit: (tab, statements, result) => submitEdits(tab, statements, result, () => {}),
    reload: async (tab, entry) => {
      const e = tab.results.find((x) => x.id === entry);
      if (e) await executeConsole(tab.id, [{ sql: e.sql, stmt: e.stmt, into: e.id }]);
      else if (tab.kind === "table" && tab.lastSql) await run(tab, tab.lastSql);
    },
    quoting: (tab) => dialectOf(conns.find((c) => c.id === tab.connId)?.kind).quoting,
  });
  return { dbCache, schemaCache, loadDbList, loadSchemaList, switchDatabase, switchSchema, run, log, reconnectAfterTls, focusTableGrid, executeConsole, fetchMoreEntry, setTxMode, txEnd, applyTableFilter, fetchMore, fetchFull, cancel, setPendingRuns, canCancel, busyLabel, cancelRun, submitEdits };
}
