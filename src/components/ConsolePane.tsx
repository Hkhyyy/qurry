import { ReactNode, useEffect, useLayoutEffect, useRef, useState } from "react";
import type { GridRows } from "../lib/exportRows";
import { Group, Panel, Separator, useDefaultLayout } from "react-resizable-panels";
import { QueryResult, Dialect, DbKind, currentFirst } from "../lib/api";
import { splitScript } from "../lib/sqlSplit";
import { DEFAULT_EXEC, ExecSettings, planExecution, planSelection, type Stmt } from "../lib/execPlan";
import { initShared, sharedReady } from "../lib/shared";
import { cmd, eventSpec, keyTitle, runKey } from "../lib/shortcuts";
import { ConsoleEditor, EditorApi, RunRequest } from "./ConsoleEditor";
import type { MarkStmt } from "../lib/stmtMark";
import { bare, type RunStmt } from "../lib/resultTabs";
import { ContextMenu, MenuItem } from "./Explorer";
import { CONSOLE_READ_ONLY, ResultGrid } from "./ResultGrid";
import { planText } from "../lib/planText";
import { explainSql } from "../lib/explain";
import { IcClock, IcGear, IcReload, IcStop } from "../ui/icons";
import { ThemeBackground } from "../features/settings/ThemeImages";
import { ErrorText } from "./ErrorText";
import { EmptyState, IconButton, modArrow, Select, Spacer, TabItem, TabStrip, Table, Td, Th, ToolButton, Toolbar, ToolbarSep, TxPending } from "../ui";

const SETTINGS_KEY = "dbtool.execSettings";
export function loadExecSettings(): ExecSettings {
  try {
    return { ...DEFAULT_EXEC, ...JSON.parse(localStorage.getItem(SETTINGS_KEY) ?? "{}") };
  } catch {
    return DEFAULT_EXEC;
  }
}

export interface PlanNode {
  op: string;
  detail: string;
  startup?: number;
  total?: number;
  rows?: number;
  width?: number;
  actualTime?: number;
  actualRows?: number;
  loops?: number;
  /** Time (ms) / cost of this node alone, excluding children */
  selfTime?: number;
  selfCost?: number;
  /** This node's share of the total (%): time with ANALYZE, otherwise cost */
  pct: number;
  warnings: string[];
  props: [string, string][];
  children: PlanNode[];
}

export interface ResultEntry {
  id: string;
  /** The statement's place in the script (0-based) the tab follows (lib/resultTabs); null once it stopped following (pinned, or the
   *  run wasn't one of the script's statements) */
  stmt: number | null;
  /** The number in its label ("2: customers"): its statement's place + 1, kept as it was once the tab stops following */
  num: number;
  /** When it last ran or was shown: past Settings › Appearance › Console › Result tabs the least recently shown unpinned tab closes */
  used: number;
  title: string;
  sql: string;
  kind: "result" | "plan";
  result: QueryResult | null;
  plan?: PlanNode;
  /** Raw plan from the DB (JSON) — Copy JSON */
  planJson?: string;
  pinned: boolean;
}

export interface OutputLine {
  ts: string;
  text: string;
  level: "sql" | "info" | "warn" | "error";
  /** The echo line of a run statement: the id its gutter mark points to */
  stmt?: string;
  /** An error line: the statement that failed, for its Details */
  sql?: string;
}

/** The editor's API plus the ⌘↩ waiting for the WebAssembly module, which ⌘F2 cancels like a run */
export interface ConsoleApi extends EditorApi {
  loading: () => boolean;
  cancelPending: () => void;
}

/** A result tab's label: its statement's number and title ("2: customers") */
const resultLabel = (r: ResultEntry) => (r.kind === "plan" ? "Plan: " : "") + `${r.num}: ${r.title}`;

/** Output when the module failed to load, so ⌘↩ couldn't plan the console */
export const SPLITTER_FAILED =
  "Couldn't split the console into statements: Qurry couldn't load its WebAssembly module, usually because the system WebView is too old (update macOS, or webkit2gtk on Linux). Until then, select the statement and set Query Execution Settings › For selection execute › Exactly as a single statement.";

interface Props {
  tabId: string;
  target: string;
  initialSql: string;
  connName: string;
  /** The data source's kind: how its statements are split and planned */
  kind?: DbKind;
  dialect?: Dialect;
  database: string;
  schema: string;
  dbList: string[];
  schemaList: string[];
  running: boolean;
  loadingMore: boolean;
  results: ResultEntry[];
  activeResult: string;
  output: OutputLine[];
  txManual: boolean;
  inTx: boolean;
  /** A Production data source: the pending-transaction badge is red */
  production?: boolean;
  /** The reminder the backend sent while the transaction sat open (tx_reminders), until it ends or the next statement */
  txIdle?: string;
  /** Read-only data source: its results can't be edited */
  readOnly?: boolean;
  onChange: (sql: string) => void;
  /** Actual execution: the statements, each with its place in the script (its result tab follows it). Resolves when the run ends (a
   * result's Run again gives the keys to its new grid then) */
  onExecute: (statements: RunStmt[], explain?: "plan" | "analyze", mark?: MarkStmt) => void | Promise<void>;
  /** The caret moved into statement `stmt` (its place in the script; null: between statements): its result tab is shown */
  onCaret: (stmt: number | null) => void;
  /** The script was edited: its statements' texts before and after, so the result tabs follow their statements; `keep`: the shown
   *  tab, whose grid has pending edits (it stays even if its statement is gone) */
  onStatements: (before: string[], after: string[], keep?: string) => void;
  onCancel: () => void;
  onSetActiveResult: (id: string) => void;
  onPin: (id: string, pinned: boolean) => void;
  onCloseResult: (id: string) => void;
  onFetchMore: (entryId: string) => void;
  /** The result tab whose rows can be counted now (the shown one, when rowCount's countable), its count and ■ */
  countEntry?: string;
  onCountRows?: () => void;
  onStopCount?: () => void;
  /** The whole values of a result tab's cut cells (useConsole fetchFull) */
  onFetchFull?: (entryId: string, cells: [number, number][]) => Promise<QueryResult | undefined>;
  /** Save a result's grid edits (the table tab's path), then run its statement again */
  onSubmit: (entryId: string, statements: string[]) => Promise<void>;
  onExport: (sql: string, grid: GridRows) => void;
  onHistory: () => void;
  /** The editor's context menu › Save as Snippet…: the selection, or the statement at the caret, as written */
  onSaveSnippet?: (sql: string) => void;
  onTxMode: (manual: boolean) => void;
  onCommit: () => void;
  onRollback: () => void;
  onLoadDbs: () => void;
  onLoadSchemas: () => void;
  onSwitchDb: (db: string) => void;
  onSwitchSchema: (schema: string) => void;
  /** Data Source Options → Switch schema: Disable */
  schemaSwitchDisabled?: boolean;
  registerApi: (tabId: string, api: ConsoleApi) => void;
  onClearOutput: () => void;
  /** Under the Output log: a way out of its last error (the TLS opt-in), or nothing */
  errorAction?: ReactNode;
  /** The run couldn't start (the statement splitter failed): show why in Output */
  onError: (message: string) => void;
  /** A ⌘↩ started or stopped waiting for the module (the status bar's running indicator follows it) */
  onLoadingChange: () => void;
  /** Before its grid's pending edits are dropped (`verb`: "running", …): asks, submits or discards them; false to stay. `reload`: the
   *  result stays open, so a Submit shows its rows again first */
  onPendingEdits?: (verb: string, reload?: boolean) => Promise<boolean>;
  /** The tab's Value Editor panel is open (one for its result tabs) · open or close it */
  valuePanel?: boolean;
  onValuePanel?: (open: boolean) => void;
}

export function ConsolePane(p: Props) {
  const [settings, setSettingsState] = useState<ExecSettings>(loadExecSettings);
  const [menu, setMenu] = useState<{ x: number; y: number; items: MenuItem[] } | null>(null);
  const [chooser, setChooser] = useState<{ options: { label: string; stmts: RunStmt[]; ranges: { start: number; end: number }[] }[]; idx: number; req: RunRequest } | null>(null);
  const [api, setApi] = useState<EditorApi | null>(null);
  /** The Output line of the gutter mark last clicked: selected, and scrolled to on each click */
  const [markedOut, setMarkedOut] = useState<{ out: string } | null>(null);
  const layout = useDefaultLayout({ id: "dbtool-console", panelIds: ["editor", "results"] });
  const outputRef = useRef<HTMLDivElement>(null);
  useEffect(() => {
    outputRef.current?.querySelector(".ol.on")?.scrollIntoView({ block: "nearest" });
  }, [markedOut]);
  /** A ⌘↩ waiting for the WebAssembly module, as the editor was at the press (null once it ran or was cancelled) */
  const pending = useRef<RunRequest | null>(null);
  const [loading, setLoadingState] = useState(false);
  const setLoading = (on: boolean) => {
    setLoadingState(on);
    p.onLoadingChange();
  };
  const cancelPending = () => {
    pending.current = null;
    setLoading(false);
  };
  // A closed console never runs what was waiting
  useEffect(() => () => void (pending.current = null), []);
  /** Pending edits in the shown result's grid, the only one that has them (showing another result tab asks first) */
  const edits = useRef(0);
  /** A run, or showing or closing a result tab, would drop them: Submit, Discard or Cancel (features/grid/askPending) */
  const dropEdits = async (verb: string, reload = false) => !p.onPendingEdits || (await p.onPendingEdits(verb, reload));
  const execute = async (stmts: RunStmt[], explain?: "plan" | "analyze", mark?: MarkStmt) => {
    if (await dropEdits("running")) await p.onExecute(stmts, explain, mark);
  };
  const showResult = async (id: string) => {
    if (id === p.activeResult || (await dropEdits("showing another result", true))) p.onSetActiveResult(id);
  };
  const closeResult = async (id: string) => {
    if (id !== p.activeResult || (await dropEdits("closing the result"))) p.onCloseResult(id);
  };

  const setSettings = (s: ExecSettings) => {
    setSettingsState(s);
    try {
      localStorage.setItem(SETTINGS_KEY, JSON.stringify(s));
    } catch {
      /* Ignore save failures */
    }
  };

  /** ⌘↩ execution rules (DataGrip Query Execution settings) */
  const splitFn = p.dialect?.split ?? ((t: string) => splitScript(t, p.kind));
  /** The script statement each range (in `text`) runs; null for part of one (a subquery, part of one selected). `whole`: the range is
   *  all of it (a selection; its `;` or not); else it may leave out the notes above it, as ⌘↩ plans it, but not its end */
  const places = (text: string, ranges: { start: number; end: number }[], whole: boolean): (number | null)[] => {
    if (!sharedReady()) return ranges.map(() => null);
    const segs = splitFn(text);
    return ranges.map((r) => {
      const i = segs.findIndex((s) => s.start <= r.start && r.start < s.end);
      return i >= 0 && bare(text.slice(whole ? segs[i].start : r.start, segs[i].end)) === bare(text.slice(r.start, r.end)) ? i : null;
    });
  };
  // The run waiting for the module calls the latest render's run, and is skipped if a run started meanwhile
  const running = useRef(p.running);
  running.current = p.running;
  const latestRun = useRef<(req: RunRequest) => void>(() => {});
  const onRun = (req: RunRequest) => {
    // Splitting and planning run in the shared WebAssembly module; a selection run as one statement doesn't need it
    const single = !!req.selection?.text.trim() && settings.selection === "single";
    if (single || sharedReady()) {
      if (pending.current) cancelPending();
      return run(req);
    }
    // Still loading at startup: show it like a run, and once it is there run what the last press asked for (one pending run)
    const waiting = pending.current;
    pending.current = req;
    if (waiting) return;
    setLoading(true);
    const done = () => {
      const last = pending.current;
      pending.current = null;
      setLoading(false);
      return last;
    };
    // Failed (main.tsx logs why): say what the user can do
    initShared().then(
      () => {
        const last = done();
        if (last && !running.current) latestRun.current(last);
      },
      () => done() && p.onError(SPLITTER_FAILED),
    );
  };
  const run = (req: RunRequest) => {
    const { text, offset, selection } = req;
    if (selection && selection.text.trim()) {
      const sel = selection.text;
      // As one statement without the module too (the way to run while it failed to load)
      const stmts = settings.selection === "single" && !sharedReady() ? [{ start: 0, end: sel.length, sql: sel.trim() }] : planSelection(sel, splitFn(sel), settings, p.kind);
      if (!stmts.length) return;
      const ranges = stmts.map((s) => ({ start: selection.start + s.start, end: selection.start + s.end }));
      const at = places(text, ranges, true);
      return void execute(stmts.map((s, i) => ({ sql: s.sql, stmt: at[i] })), req.explain, req.begin(ranges));
    }
    const plan = planExecution(text, offset, splitFn(text), settings, p.kind);
    if (!plan) return;
    const toRun = (stmts: Stmt[]) => {
      const at = places(text, stmts, false);
      return stmts.map((x, i) => ({ sql: x.sql, stmt: at[i] }));
    };
    if ("run" in plan) {
      const mark = req.begin(plan.run.map((x) => ({ start: x.start, end: x.end })));
      return void execute(toRun(plan.run), req.explain, mark);
    }
    // Ask what to execute: Statements popup
    setChooser({ options: plan.ask.map((o) => ({ label: o.label, stmts: toRun(o.stmts), ranges: o.stmts })), idx: 0, req });
  };

  latestRun.current = run;

  const pickChoice = (i: number) => {
    if (!chooser) return;
    const o = chooser.options[i];
    void execute(o.stmts, chooser.req.explain, chooser.req.begin(o.ranges));
    setChooser(null);
    api?.focus();
  };
  // The editor shows what the highlighted option would run, until the popup closes
  const previewed = chooser?.options[chooser.idx].ranges;
  useEffect(() => api?.preview(previewed ?? []), [api, previewed]);

  const dropdown = (e: React.MouseEvent, items: MenuItem[]) => {
    e.stopPropagation();
    const r = (e.currentTarget as HTMLElement).getBoundingClientRect();
    setMenu({ x: r.left, y: r.bottom + 2, items });
  };
  const radio = <T extends string>(cur: T, val: T, label: string, set: (v: T) => void): MenuItem => ({ label: (cur === val ? "● " : "　") + label, action: () => set(val) });

  const active = p.results.find((r) => r.id === p.activeResult);
  /** A result tab's context menu; its commands' keys act on the shown result tab (and Clear All's on the output) */
  const resultMenu = (r: { id: string; pinned?: boolean }): MenuItem[] => [
    { label: r.pinned ? "Unpin Tab" : "Pin Tab", ...cmd("result.pin"), action: () => p.onPin(r.id, !r.pinned) },
    { label: "Close", ...cmd("result.close"), action: () => void closeResult(r.id) },
    { label: "Close All Unpinned", ...cmd("result.closeUnpinned"), action: () => void dropEdits("closing the results").then((ok) => ok && p.results.filter((x) => !x.pinned).forEach((x) => p.onCloseResult(x.id))) },
  ];
  // If the selected result tab is gone (cleared by a rerun), show Output — instead of an empty pane
  const shown = active ? p.activeResult : "output";
  // Output follows new lines while scrolled to the bottom; scrolled up, it keeps the position. Clear All and coming back to Output follow again.
  const follow = useRef(true);
  /** Where following last put the scroll position: a scroll away from it whose scroll event hasn't come yet (it comes a frame later)
   * still means the user scrolled up, so lines arriving in between don't pull the view back down */
  const followedTop = useRef(0);
  const keepFollowing = (el: HTMLElement) => {
    if (follow.current && el.scrollTop < followedTop.current - 4 && el.scrollHeight - el.scrollTop - el.clientHeight > 4) follow.current = false;
    if (!follow.current) return;
    el.scrollTop = el.scrollHeight;
    followedTop.current = el.scrollTop;
  };
  useLayoutEffect(() => {
    follow.current = true;
    followedTop.current = 0;
  }, [shown]);
  useLayoutEffect(() => {
    const el = outputRef.current;
    if (p.output.length === 0) {
      follow.current = true;
      followedTop.current = 0;
    }
    if (el) keepFollowing(el);
  }, [p.output, p.errorAction, shown]);
  // A shorter or narrower log (divider dragged, window resized) fires no scroll: keep the newest line in view while following
  useLayoutEffect(() => {
    const el = outputRef.current;
    if (!el) return;
    const ro = new ResizeObserver(() => keepFollowing(el));
    ro.observe(el);
    return () => ro.disconnect();
  }, [shown]);

  return (
    <div
      className="console-pane"
      onKeyDown={(e) => {
        if (runKey(eventSpec(e.nativeEvent), "editor", () => [...(active ? resultMenu(active) : []), { label: "Clear All", ...cmd("output.clear"), action: p.onClearOutput }])) {
          e.preventDefault();
          e.stopPropagation();
        }
      }}
    >
      {/* ── Console toolbar (DataGrip) ── */}
      <Toolbar className="console-toolbar" onMouseDown={(e) => e.stopPropagation()}>
        {/* One button (DataGrip): ▶ runs, and is ■ in the same spot while this console runs a statement (or its ⌘↩ waits for the module); a
            result's load-more is the grid's ■ */}
        {p.running || loading ? (
          <IconButton tone="danger" title={keyTitle("Cancel", "editor.cancel")} onClick={loading ? cancelPending : p.onCancel}><IcStop /></IconButton>
        ) : (
          <IconButton tone="ok" title={keyTitle("Execute", "editor.run")} onClick={() => api?.run()}>▶</IconButton>
        )}
        <ToolButton
          title="Explain Plan"
          onClick={(e) => {
            // A kind without Explain: its words instead of the items; one without Explain Analyse: that item greyed out with them
            const [plan, analyse] = [false, true].map((analyze) => explainSql("", p.kind ?? "postgres", analyze, false));
            dropdown(
              e,
              "err" in plan
                ? [{ label: plan.err, action: () => {}, disabled: true }]
                : [
                    { label: "Explain Plan", ...cmd("editor.explain"), action: () => api?.run("plan") },
                    { label: "Explain Analyse", ...cmd("editor.explainAnalyze"), action: () => api?.run("analyze"), ...("err" in analyse ? { disabled: true, title: analyse.err } : {}) },
                  ],
            );
          }}
        >
          Explain ▾
        </ToolButton>
        <IconButton title={keyTitle("Browse Query History", "editor.history")} onClick={p.onHistory}><IcClock /></IconButton>
        <IconButton
          title="Query Execution Settings"
          onClick={(e) =>
            dropdown(e, [
              { label: "When caret inside statement execute", submenu: [
                radio(settings.inside, "ask", "Ask what to execute", (v) => setSettings({ ...settings, inside: v })),
                radio(settings.inside, "smallest", "Smallest statement", (v) => setSettings({ ...settings, inside: v })),
                radio(settings.inside, "whole", "Whole script", (v) => setSettings({ ...settings, inside: v })),
                radio(settings.inside, "fromCaret", "Everything from caret", (v) => setSettings({ ...settings, inside: v })),
              ] },
              { label: "When caret outside statement execute", submenu: [
                radio(settings.outside, "nothing", "Nothing", (v) => setSettings({ ...settings, outside: v })),
                radio(settings.outside, "whole", "Whole script", (v) => setSettings({ ...settings, outside: v })),
                radio(settings.outside, "below", "Everything below caret", (v) => setSettings({ ...settings, outside: v })),
              ] },
              { label: "For selection execute", submenu: [
                radio(settings.selection, "single", "Exactly as a single statement", (v) => setSettings({ ...settings, selection: v })),
                radio(settings.selection, "separate", "Exactly as separate statements", (v) => setSettings({ ...settings, selection: v })),
              ] },
            ])
          }
        >
          <IcGear />
        </IconButton>
        <ToolbarSep />
        <ToolButton active={p.txManual}
          title="Transaction Mode"
          onClick={(e) =>
            dropdown(e, [
              { label: (!p.txManual ? "● " : "　") + "Auto", ...cmd("tx.auto"), action: () => p.onTxMode(false) },
              { label: (p.txManual ? "● " : "　") + "Manual", ...cmd("tx.manual"), action: () => p.onTxMode(true) },
            ])
          }
        >
          Tx: {p.txManual ? "Manual" : "Auto"} ▾
        </ToolButton>
        {/* Manual mode, or a BEGIN typed in Auto: Commit / Roll back end it */}
        {(p.txManual || p.inTx) && (
          <>
            <ToolButton accent={p.inTx} title={keyTitle("Commit", "tx.commit")} onClick={p.onCommit} disabled={!p.inTx}>✓ Commit</ToolButton>
            <ToolButton title={keyTitle("Roll back", "tx.rollback")} onClick={p.onRollback} disabled={!p.inTx}>↶ Roll back</ToolButton>
          </>
        )}
        {p.inTx && <TxPending production={p.production} idle={p.txIdle} />}
        <Spacer />
        <span className="cb-ds">{p.connName}</span>
        <Select className="cb-sel" value={p.database} onFocus={p.onLoadDbs} onMouseDown={p.onLoadDbs} onChange={(e) => p.onSwitchDb(e.target.value)} title="Database">
          {currentFirst(p.database, p.dbList).map((d) => (
            <option key={d} value={d} title={d}>{d}</option>
          ))}
        </Select>
        <Select className="cb-sel" value={p.schema} onFocus={p.onLoadSchemas} onMouseDown={p.onLoadSchemas} onChange={(e) => p.onSwitchSchema(e.target.value)} disabled={p.schemaSwitchDisabled} title={p.schemaSwitchDisabled ? "Schema switching is disabled for this data source" : "Switch current schema"}>
          {currentFirst(p.schema, p.schemaList).map((x) => (
            <option key={x} value={x}>{x}</option>
          ))}
        </Select>
      </Toolbar>

      {/* The theme's Background image: behind the editor and the results, as one picture */}
      <ThemeBackground className="console-images">
        <Group orientation="vertical" defaultLayout={layout.defaultLayout} onLayoutChanged={layout.onLayoutChanged}>
          <Panel id="editor" defaultSize="58%" minSize="15%">
            <div className="editor-area">
              <ConsoleEditor
                tabId={p.tabId}
                connId={p.target}
                database={p.database}
                initialSql={p.initialSql}
                language={p.dialect?.monaco ?? "pgsql"}
                kind={p.dialect?.quoting ?? "postgres"}
                onChange={p.onChange}
                onRun={onRun}
                split={splitFn}
                // A caret move never asks to discard a grid's pending edits: the tab stays until it is picked (or the edits are done)
                onCaret={(stmt) => edits.current === 0 && p.onCaret(stmt)}
                onStatements={(before, after) => p.onStatements(before, after, edits.current > 0 ? shown : undefined)}
                onMarkClick={(out) => {
                  p.onSetActiveResult("output");
                  setMarkedOut({ out });
                }}
                onSaveSnippet={p.onSaveSnippet}
                registerApi={(id, a) => {
                  setApi(a);
                  p.registerApi(id, { ...a, loading: () => pending.current !== null, cancelPending });
                }}
              />
              {chooser && (
                // A menu: it has the keys while open (↑↓ Enter; any other key, Esc included, closes it and does nothing else; a modifier
                // alone or an arrow with ⌃ ⌘ ⌥, ⌃← ⌃→ switching the macOS Space, is left alone #291), and focus leaving it (a click
                // outside, another tab) closes it without running
                <div className="stmt-chooser" role="menu" tabIndex={-1} ref={(el) => el?.focus()} onBlur={(e) => !e.currentTarget.contains(e.relatedTarget) && setChooser(null)} onKeyDown={(e) => {
                  if (["Shift", "Control", "Alt", "Meta"].includes(e.key) || modArrow(e)) return;
                  e.preventDefault();
                  e.stopPropagation();
                  if (e.key === "ArrowDown") setChooser({ ...chooser, idx: Math.min(chooser.idx + 1, chooser.options.length - 1) });
                  else if (e.key === "ArrowUp") setChooser({ ...chooser, idx: Math.max(chooser.idx - 1, 0) });
                  else if (e.key === "Enter") pickChoice(chooser.idx);
                  else { setChooser(null); api?.focus(); }
                }}>
                  <div className="sc-title">Statements</div>
                  {chooser.options.map((o, i) => (
                    <div key={i} className={"sc-item" + (i === chooser.idx ? " on" : "")} onMouseEnter={() => setChooser({ ...chooser, idx: i })} onClick={() => pickChoice(i)}>
                      {o.label}
                    </div>
                  ))}
                </div>
              )}
            </div>
          </Panel>
          <Separator className="resize-v" />
          <Panel id="results" defaultSize="42%" minSize="10%">
            <div className="panel results-panel">
              {/* Result tabs: Output + result sets (Services results area) */}
              <div className="result-tabs">
                <TabStrip
                  activeKey={shown}
                  overflow={[{ key: "output", label: "Output", active: shown === "output", onSelect: () => void showResult("output") }, ...p.results.map((r) => ({ key: r.id, label: resultLabel(r), active: shown === r.id, onSelect: () => void showResult(r.id) }))]}
                  style={{ flex: 1, minWidth: 0 }}
                >
                <TabItem variant="result" label="Output" active={shown === "output"} onClick={() => void showResult("output")} />
                {p.results.map((r) => (
                  <TabItem
                    key={r.id}
                    variant="result"
                    label={resultLabel(r)}
                    active={shown === r.id}
                    pinned={r.pinned}
                    onPin={() => p.onPin(r.id, false)}
                    onClose={() => void closeResult(r.id)}
                    onClick={() => void showResult(r.id)}
                    onContextMenu={(e) => {
                      e.preventDefault();
                      setMenu({
                        x: e.clientX,
                        y: e.clientY,
                        items: resultMenu(r),
                      });
                    }}
                    title={r.sql}
                    data-result={r.id}
                  />
                ))}
                </TabStrip>
                {shown === "output" && (
                  <IconButton title={keyTitle("Clear All", "output.clear")} onClick={p.onClearOutput}><IcReload /></IconButton>
                )}
              </div>
              <div className="result-area">
                {shown === "output" && (
                  <div
                    className="output-log"
                    ref={outputRef}
                    onScroll={(e) => {
                      const el = e.currentTarget;
                      follow.current = el.scrollHeight - el.scrollTop - el.clientHeight <= 4;
                      if (follow.current) followedTop.current = el.scrollTop;
                    }}
                  >
                    {p.output.length === 0 && <EmptyState>Execute a statement{cmd("editor.run").shortcut ? ` (${cmd("editor.run").shortcut})` : ""} to see the output.</EmptyState>}
                    {p.output.map((l, i) => (
                      <div key={i} className={"ol " + l.level + (l.stmt && l.stmt === markedOut?.out ? " on" : "")}>
                        <span className="ts">[{l.ts}]</span> {l.level === "error" ? <ErrorText error={l.text} statement={l.sql} look="line" /> : l.text}
                      </div>
                    ))}
                    {p.errorAction}
                  </div>
                )}
                {active?.kind === "result" && active.result && (
                  <ResultGrid
                    result={active.result}
                    // One table with its key, or a join per table (the backend says so). In Manual mode or an open transaction Submit
                    // runs in it, and the edits stay pending until Commit / Roll back (useConsole submitEdits)
                    edit={active.result.edit}
                    editJoin={active.result.editJoin}
                    readOnly={p.readOnly}
                    readOnlyReason={!active.result.edit && !active.result.editJoin ? (active.result.readOnlyReason ?? CONSOLE_READ_ONLY) : "Data source is read-only"}
                    onPendingChange={(n) => (edits.current = n)}
                    running={p.running}
                    loadingMore={p.loadingMore}
                    query={active.sql}
                    onFetchMore={() => p.onFetchMore(active.id)}
                    onCountRows={active.id === p.countEntry ? p.onCountRows : undefined}
                    onStopCount={p.onStopCount}
                    onFetchFull={p.onFetchFull && ((cells) => p.onFetchFull!(active.id, cells))}
                    onSubmit={(st) => p.onSubmit(active.id, st)}
                    onReload={() => execute([{ sql: active.sql, stmt: active.stmt, into: active.id }])}
                    onCancel={p.onCancel}
                    onExport={(g) => p.onExport(active.sql, g)}
                    dialect={p.dialect}
                    widthsOf={active.id}
                    target={p.target}
                    valuePanel={p.valuePanel}
                    onValuePanel={p.onValuePanel}
                  />
                )}
                {active?.kind === "plan" && active.plan && <PlanView plan={active.plan} json={active.planJson} />}
              </div>
            </div>
          </Panel>
        </Group>
      </ThemeBackground>
      {menu && <ContextMenu menu={menu} onClose={() => setMenu(null)} />}
    </div>
  );
}

/** Query Plan: Operations Tree (DataGrip Explain Plan) + per-node share (%) bar, warnings (⚠), details of the selected node */
function PlanView({ plan, json }: { plan: PlanNode; json?: string }) {
  const [sel, setSel] = useState<PlanNode | null>(plan);
  const [copied, setCopied] = useState("");
  const copy = (what: string, text: string) => {
    navigator.clipboard.writeText(text).then(() => {
      setCopied(what);
      setTimeout(() => setCopied(""), 1500);
    });
  };
  const rows: { n: PlanNode; depth: number }[] = [];
  const walk = (n: PlanNode, depth: number) => {
    rows.push({ n, depth });
    n.children.forEach((c) => walk(c, depth + 1));
  };
  walk(plan, 0);
  const fmt = (v?: number) => (v === undefined || v === null ? "" : Number.isInteger(v) ? v.toLocaleString("en-US") : v.toFixed(2));
  const analyzed = plan.actualTime !== undefined && plan.actualTime !== null;
  const warned = rows.filter((r) => r.n.warnings.length).length;
  return (
    <div className="plan-view">
      <div className="plan-table">
        <Toolbar className="plan-tools">
          <ToolButton title="The plan as indented text (EXPLAIN style, with shares and warnings)" onClick={() => copy("text", planText(plan))}>
            {copied === "text" ? "Copied ✓" : "Copy as Text"}
          </ToolButton>
          {json && (
            <ToolButton title="The plan exactly as the database returned it (EXPLAIN FORMAT JSON)" onClick={() => copy("json", json)}>
              {copied === "json" ? "Copied ✓" : "Copy JSON"}
            </ToolButton>
          )}
        </Toolbar>
        {warned > 0 && <div className="plan-summary">⚠ {warned} node{warned > 1 ? "s" : ""} worth a look — click one for details</div>}
        <Table>
          <thead>
            <tr>
              <Th>Operation</Th>
              <Th>{analyzed ? "Time share" : "Cost share"}</Th>
              <Th>{analyzed ? "Self time" : "Self cost"}</Th>
              <Th>Params</Th>
              <Th>Cost (startup..total)</Th>
              <Th>Rows</Th>
              <Th>Actual rows</Th>
              <Th>Loops</Th>
            </tr>
          </thead>
          <tbody>
            {rows.map(({ n, depth }, i) => (
              <tr key={i} className={(sel === n ? "on " : "") + (n.warnings.length ? "warn" : "")} onClick={() => setSel(n)} title={n.warnings.join("\n")}>
                <Td style={{ paddingLeft: 8 + depth * 16 }}>
                  {depth > 0 ? "└ " : ""}
                  {n.warnings.length ? <span className="plan-warn">⚠ </span> : null}
                  {n.op}
                </Td>
                <Td>
                  <span className="plan-bar">
                    <span style={{ width: `${Math.min(100, n.pct)}%`, background: n.pct >= 50 ? "var(--danger)" : n.pct >= 20 ? "var(--c-e5c07b, #e5c07b)" : "var(--accent)" }} />
                  </span>
                  <span className="plan-pct">{n.pct.toFixed(0)}%</span>
                </Td>
                <Td num>{analyzed ? (n.selfTime !== undefined ? `${fmt(n.selfTime)} ms` : "") : fmt(n.selfCost)}</Td>
                <Td muted>{n.detail}</Td>
                <Td num>{n.total !== undefined && n.total !== null ? `${fmt(n.startup)}..${fmt(n.total)}` : ""}</Td>
                <Td num>{fmt(n.rows)}</Td>
                <Td num>{fmt(n.actualRows)}</Td>
                <Td num>{fmt(n.loops)}</Td>
              </tr>
            ))}
          </tbody>
        </Table>
      </div>
      {sel && (
        <div className="plan-detail">
          <div className="plan-detail-title">{sel.op}</div>
          {sel.warnings.map((w, i) => (
            <div key={i} className="plan-detail-warn">
              ⚠ {w}
            </div>
          ))}
          <Table>
            <tbody>
              {sel.props.map(([k, v]) => (
                <tr key={k}>
                  <Td muted>{k}</Td>
                  <Td>{v}</Td>
                </tr>
              ))}
            </tbody>
          </Table>
        </div>
      )}
    </div>
  );
}
