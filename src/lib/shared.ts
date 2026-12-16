// Rust shared with the backend and the TUI (crates/shared), compiled to WebAssembly by `pnpm wasm`.
// main.tsx starts loading it without waiting (the app renders even if it fails), Storybook awaits it in a loader,
// vitest initializes it in its setup file. Then call it synchronously through shared(); callers must handle it not being ready.
import { useSyncExternalStore } from "react";
import init, * as wasm from "../wasm/pkg/qurry_shared_wasm";
import wasmUrl from "../wasm/pkg/qurry_shared_wasm_bg.wasm?url";
import type { Cell, ColumnLayout, CompletionTable, DbKind, JoinEdit, QueryResult, RedisReply, ResultEditTarget } from "./api";
import type { ExecPlan, ExecSettings, Stmt } from "./execPlan";
import type { Extractor } from "./extract";
import type { Segment } from "./sqlSplit";
import type { TableTabKey } from "./tabLabels";
import type { CustomTheme, ThemeWarning } from "./theme";

export interface PingResponse {
  text: string;
  /** Characters, not bytes */
  chars: number;
}

/** An error as the apps show it (qurry_shared::error_text::ErrorView, with details_text) */
export interface ErrorView {
  /** The one line: `[42P01] ERROR: …`, `[42S02][1146] …`, or Qurry's first sentence (cut at a clause when long) */
  summary: string;
  /** What to do, kept after the summary while it fits */
  action?: string | null;
  /** Qurry's first sentence whole, when the summary is Qurry's */
  head?: string | null;
  explanation?: string | null;
  /** The server's message line with its codes */
  server?: string | null;
  /** Detail, Hint, Where, Position */
  fields: [string, string][];
  statement?: string | null;
  /** What Details shows and Copy copies */
  details: string;
}

/** qurry_shared::sql::SplitOptions: editor rules where the GUI splits differently from the server (absent = the server's rule) */
export interface SplitOptions {
  dollarAfterName?: boolean;
}

/** A quote / bracket edit (qurry_shared::pairs::Edit), UTF-16 offsets: selStart..selEnd are in the text after it */
export interface PairEdit {
  start: number;
  end: number;
  insert: string;
  selStart: number;
  selEnd: number;
}

/** An unclosed quote or bracket, or a closing bracket without an opener (qurry_shared::pairs::Unbalanced) */
export interface Unbalanced {
  start: number;
  end: number;
  message: string;
}

/** A piece of a field's SQL and how it is drawn (qurry_shared::highlight::Span), UTF-16 offsets */
export interface HighlightSpan {
  start: number;
  end: number;
  class: "keyword" | "function" | "number" | "string" | "comment" | "other";
}

/** A completion candidate (qurry_shared::complete::Item) */
export interface CompletionItem {
  label: string;
  detail: string;
  insert: string;
  /** function and snippet: `insert` is a snippet (`${1:placeholder}`, `$0` the caret) */
  kind: "column" | "table" | "schema" | "keyword" | "value" | "join" | "function" | "snippet";
}

/** The function call around the caret (qurry_shared::complete::Signature): its signatures and the parameter the caret is at */
export interface SignatureHelp {
  signatures: { label: string; params: string[] }[];
  active: number;
}

/** A table or column its statement's scope lacks (qurry_shared::complete::Mark): UTF-16 offsets into the console, the closest names */
export interface NameMark {
  start: number;
  end: number;
  message: string;
  fixes: string[];
}

/** Candidates and the range they replace on the caret's line: 1-based UTF-16 columns, as Monaco counts */
export interface Suggestions {
  startColumn: number;
  endColumn: number;
  items: CompletionItem[];
}

/** Candidates in a table tab's WHERE / ORDER BY field, replacing the field's text from `from` (UTF-16) to the caret */
export interface FilterSuggestions {
  from: number;
  items: CompletionItem[];
}

/** A status bar item the user turns on or off (qurry_shared::statusbar::Item, the ids settings.json keeps) */
export type StatusItemId = "notNull" | "sum" | "avg" | "min" | "max" | "size" | "shownColumns" | "position";
/** What a status bar segment shows: an item, or the column limit that goes with Size (qurry_shared::statusbar::Part) */
export type StatusPart = StatusItemId | "limit";
/** The items, as the checklists list them, the defaults, and which segment goes first when the bar is narrow */
export interface StatusBarInfo {
  items: { id: StatusItemId; label: string; hint: string; group: string }[];
  defaults: StatusItemId[];
  drop: StatusPart[];
  /** The most selected cells Not null, Sum, Avg, Min and Max go over */
  maxCells: number;
}
/** Rows or columns of a selection, 1-based (qurry_shared::statusbar::Span) */
export interface StatusSpan {
  first: number;
  last: number;
  count: number;
}
/** Not null, Sum, Avg, Min, Max of the selected cells (qurry_shared::statusbar::Stats) */
export interface SelectionStats {
  notNull: number;
  nums: number;
  sum: number;
  min: number;
  max: number;
}
/** What a focused grid tells the status bar (qurry_shared::statusbar::Status) */
export interface GridStatus {
  kind?: DbKind;
  /** The selected rows and columns, or the current cell */
  pos?: [StatusSpan, StatusSpan];
  /** 2+ cells selected */
  stats?: SelectionStats;
  /** The current cell when it is the only one; column: its table column's declared type, when known */
  cell?: { typeName: string; value: Cell; column?: { dataType: string; charset?: string | null } };
  /** Shown columns: first, last, total (1-based) of the columns not hidden */
  shown?: [number, number, number];
  /** How many columns the layout hides (ColumnView.hidden); absent: none */
  hidden?: number;
}
/** The order a grid shows its columns in (qurry_shared::format::ColumnView): display position → result column index, the first
 *  `pinned` of them pinned, `hidden` of the result's columns left out */
export interface ColumnView {
  view: number[];
  pinned: number;
  hidden: number;
}
/** One part of the status bar: a muted label and its value */
export interface StatusSegment {
  id: StatusPart;
  label?: string;
  value: string;
}

/** A value spot read from the text before the cursor (qurry_shared::complete::Ctx) */
export interface HintContext {
  /** alias or table (if absent, find the column among the statement's tables) */
  ref?: string;
  column: string;
  path: string[];
  mode: "values" | "keys" | "pairs";
  /** Typing inside quotes (don't add quotes when inserting) */
  quoted: boolean;
  /** Already typed text (range to replace) */
  typed: string;
  /** keys: from the operator to the cursor (`->> '` + typed) — for replacing with an @> condition */
  op?: string;
}

/** A value spot with its table and column, to ask meta.hints for (qurry_shared::complete::HintAt) */
export interface HintAt {
  schema: string;
  table: string;
  column: string;
  typeName: string;
  path: string[];
  mode: "values" | "keys" | "pairs";
  quoted: boolean;
  typed: string;
  op: string;
  /** MySQL: a backslash in a value is doubled when inserted */
  mysql: boolean;
}

/** One connection's completion metadata, indexed once (CompletionIndex in crates/shared-wasm). Carets are UTF-16 offsets into `text` */
export interface Completion {
  suggest(text: string, caret: number, db: string, mysql: boolean): Suggestions;
  hintAt(text: string, caret: number, db: string, mysql: boolean): HintAt | undefined;
  hintItems(text: string, caret: number, hint: HintAt, hints: { value: string; count: number }[], asPairs: boolean): Suggestions;
  signatureAt(text: string, caret: number, mysql: boolean): SignatureHelp | undefined;
  /** Unknown tables and columns of every statement of the console (none before the metadata loads) */
  marks(text: string, db: string, mysql: boolean): NameMark[];
  /** A table tab's WHERE / ORDER BY field (qurry_shared::complete::suggest_filter), `explicit` when asked for (⌃Space): the word from `from` to `caret` is replaced */
  suggestFilter(schema: string, table: string, orderBy: boolean, field: string, caret: number, db: string, mysql: boolean, explicit: boolean): FilterSuggestions;
  /** Release the WASM memory now (not when GC finalizes it). Calls after this find no candidates */
  free(): void;
}

/** Rust reads a missing op as "", but not an op set to undefined */
const wire = (ctx: HintContext) => ({ ...ctx, op: ctx.op ?? "" });

/** qurry_shared::extract::Options: where the GUI writes values differently from the TUI (absent = the TUI's rule) */
export interface ExtractOptions {
  strictNumbers?: boolean;
  jsNumbers?: boolean;
}

/** qurry_shared::format::ValueClass: what a grid cell holds, for its alignment */
export type ValueClass = "string" | "number" | "dateTime" | "boolean" | "null" | "jsonBinary";
/** qurry_shared::format::Align: "column" (NULL only) = where its column's type sits */
export type Align = "left" | "right" | "center" | "column";
/** Where a cell sits: "column" resolved to its column's */
export type CellAlign = Exclude<Align, "column">;
/** qurry_shared::format::Alignments: only the classes the user changed */
export type Alignments = Partial<Record<ValueClass, Align>>;
/** qurry_shared::format::KeywordCase: SQL keywords' letter case as you type and in Reformat Code (off: typing left alone, Reformat Code upper case) */
export type KeywordCase = "off" | "upper" | "lower";

/** qurry_shared::keytree::Options */
export interface KeyTreeOptions {
  utf16Order?: boolean;
}

/** qurry_shared::extract::Rows */
export interface ExtractRowsInput {
  names: string[];
  types: string[];
  vals: Cell[][];
  keys: [string, Cell][][];
  tableRef: string;
  header: boolean;
}

/** qurry_shared::keytree::KeyNode: a key is its index in the names passed in */
export type SharedKeyNode = { kind: "folder"; name: string; path: string; count: number; children: SharedKeyNode[] } | { kind: "key"; item: number };

/** A row of the Redis Terminal's bundled command table (qurry_shared::redis_cmd::CommandDoc) */
export interface RedisCommandDoc {
  name: string;
  args: string;
  summary: string;
}
/** What the Redis Terminal offers for the text before the caret (qurry_shared::redis_cmd::Assist) */
export interface RedisAssist {
  /** The typed part of the current word: a pick replaces it */
  prefix: string;
  commands: { insert: string; doc: RedisCommandDoc; read: boolean }[];
  /** The word is a key name (completed from a bounded SCAN) */
  key: boolean;
  /** The arguments from the current one on */
  hint: string;
}
/** A Redis Terminal reply shown by type (qurry_shared::redis_cmd::ReplyTable) */
export interface RedisReplyTable {
  heads: string[];
  rows: string[][];
}

/** Chart data (crates/shared/src/chart.rs): one label per X value, one series per Y */
export interface ChartData {
  labels: string[];
  series: { name: string; values: number[] }[];
}

type Columns = QueryResult["columns"];

// Offsets are UTF-16 code units (JS string indices); the wrapper converts them. Statement checks are UI decisions only: the backend enforces read-only
const api = {
  ping: (text: string): PingResponse => wasm.ping({ text }),
  /** Title of the notice for a failed Commit's error: "Commit outcome unknown" when the connection was lost during it */
  commitFailedTitle: (msg: string): string => wasm.commitFailedTitle(msg),
  /** A join result's cell where no row of `table` matched (outer join): why it is read-only (qurry_shared::errors::edit_no_row) */
  editNoRow: (table: string): string => wasm.editNoRow(table),
  /** Why Add / Delete / Clone Row are greyed out on a join result (qurry_shared::errors::EDIT_JOIN_ROWS) */
  editJoinRows: (): string => wasm.editJoinRows(),
  /** Submit's statements for one table (qurry_shared::result_edit::edit_statements): rows = raw text, edits = [row, column, value],
   *  added = per new row the [column, value] of each cell set */
  editStatements: (kind: DbKind, to: ResultEditTarget, rows: (string | null)[][], edits: [number, number, string | null][], deleted: number[], added: [number, string | null][][]): { Ok: string[] } | { Err: string } =>
    wasm.editStatements(kind, to, rows, edits, deleted, added),
  /** Submit's statements for a join result (qurry_shared::result_edit::join_statements) */
  joinStatements: (kind: DbKind, edit: JoinEdit, rows: (string | null)[][], edits: [number, number, string | null][]): string[] => wasm.joinStatements(kind, edit, rows, edits),
  /** Under a failed Submit: what happened and the SQL to copy when its new row's key sequence is behind (qurry_shared::errors::sequence_behind) */
  sequenceBehind: (kind: DbKind, error: string, schema: string, table: string, filled: string[]): { text: string; sql: string } | undefined => wasm.sequenceBehind(kind, error, schema, table, filled),
  /** A load's error that says its data source couldn't be reconnected: [heading, reason], else undefined (qurry_shared::errors::reconnect_failure) */
  reconnectFailure: (e: string): [string, string] | undefined => wasm.reconnectFailure(e),
  /** What a Production console that starts in Manual mode says the first time (qurry_shared::errors::PRODUCTION_MANUAL) */
  productionManual: (): string => wasm.productionManual(),
  /** What the first Manual console of a data source that isn't Production says (qurry_shared::errors::MANUAL_READS) */
  manualReads: (): string => wasm.manualReads(),
  /** The result grid's line when loading more rows failed (qurry_shared::errors::more_rows_failed, the TUI's words) */
  moreRowsFailed: (msg: string): string => wasm.moreRowsFailed(msg),
  /** Where a failed statement's error points in `sql` (the text sent), or undefined when it doesn't say (qurry_shared::errors::error_position) */
  errorPosition: (msg: string, sql: string): number | undefined => wasm.errorPosition(msg, sql),
  /** The error without the position the core adds to it, for its mark in the editor (qurry_shared::errors::without_position) */
  withoutPosition: (msg: string): string => wasm.withoutPosition(msg),
  /** The status bar's items, their defaults and the order they go when narrow (qurry_shared::statusbar) */
  statusBarInfo: (): StatusBarInfo => wasm.statusBarInfo(),
  /** The status bar's segments for the items on (qurry_shared::statusbar::segments, the TUI's words) */
  statusSegments: (on: StatusItemId[], status: GridStatus): StatusSegment[] => wasm.statusSegments(on, status),
  /** Not null, Sum, Avg, Min, Max of the selected cells' values */
  selectionStats: (cells: Cell[]): SelectionStats => wasm.selectionStats(cells),
  /** The DBA report's database picker when the databases can't be listed (qurry_shared::errors::db_list_failed, the TUI's words) */
  dbListFailed: (msg: string): string => wasm.dbListFailed(msg),
  /** Result word of a Production log entry ("outcome unknown", "failed", "committed" …), or undefined when its rows say it */
  auditStatus: (started: boolean, sql: string, failed: boolean): string | undefined => wasm.auditStatus(started, sql, failed),
  /** An error as the apps show it: its one line, Details' parts and text (qurry_shared::error_text, the TUI's) */
  errorView: (text: string, statement?: string): ErrorView => wasm.errorView(text, statement),
  /** What the status bar shows of a message: an error's summary (qurry_shared::error_text::status_text) */
  statusText: (text: string): string => wasm.statusText(text),
  /** The data source form's hint for a local Host with AWS SSM, or undefined (qurry_shared::errors::ssm_local_host, the TUI's words) */
  ssmLocalHost: (host: string): string | undefined => wasm.ssmLocalHost(host),
  /** The connect error is one where "Allow unencrypted connection" for the source is the way forward (qurry_shared::errors::tls_opt_in) */
  tlsOptIn: (msg: string): boolean => wasm.tlsOptIn(msg),
  /** The database a target without "::db" connects to (qurry_shared::kind::default_db) */
  defaultDb: (kind: DbKind, database: string): string => wasm.defaultDb(kind, database),
  /** A new data source's port for the kind, 0 for file DBs (qurry_shared::kind::DbKind::default_port) */
  defaultPort: (kind: DbKind): number => wasm.defaultPort(kind),
  /** Databases the server keeps for itself (qurry_shared::kind::system_databases) */
  systemDatabases: (kind: DbKind): string[] => wasm.systemDatabases(kind),
  isRead: (sql: string, kind: DbKind): boolean => wasm.isRead(sql, kind),
  changesData: (sql: string, kind: DbKind): boolean => wasm.changesData(sql, kind),
  isDdl: (sql: string, kind: DbKind): boolean => wasm.isDdl(sql, kind),
  unsafeStatement: (sql: string, kind: DbKind): string | undefined => wasm.unsafeStatement(sql, kind),
  askedStatements: (stmts: string[], kind: DbKind, explain: boolean): string[] => wasm.askedStatements(stmts, kind, explain),
  impactLine: (sql: string, kind: DbKind, count: { Ok: number | null } | { Err: string }): [string, "none" | "warn" | "danger"] => wasm.impactLine(sql, kind, count),
  explainAnalyzeAsk: (sql: string, kind: DbKind): string | undefined => wasm.explainAnalyzeAsk(sql, kind),
  rerunsAsRead: (sql: string, kind: DbKind): boolean => wasm.rerunsAsRead(sql, kind),
  rerunNotRead: (): string => wasm.rerunNotRead(),
  cutBinary: (s: string): boolean => wasm.cutBinary(s),
  cutNotWhole: (): string => wasm.cutNotWhole(),
  /** [warn, text after "Explain Analyse "] */
  explainAnalyzeNote: (sql: string, kind: DbKind): [boolean, string] | undefined => wasm.explainAnalyzeNote(sql, kind),
  /** The Explain statement for the kind (qurry_shared::explain::explain_sql), or why the kind has none */
  explainSql: (sql: string, kind: DbKind, analyze: boolean, json: boolean): { Ok: string } | { Err: string } => wasm.explainSql(sql, kind, analyze, json),
  splitStatements: (text: string, kind: DbKind, opts: SplitOptions): [number, number][] => wasm.splitStatements(text, kind, opts),
  splitScript: (text: string, kind: DbKind, opts: SplitOptions): [number, number][] => wasm.splitScript(text, kind, opts),
  planExecution: (text: string, offset: number, segs: Segment[], kind: DbKind, settings: ExecSettings): ExecPlan | undefined => wasm.planExecution(text, offset, segs, kind, settings),
  planSelection: (sel: string, segs: Segment[], kind: DbKind, settings: ExecSettings): Stmt[] => wasm.planSelection(sel, segs, kind, settings),
  /** A statement as the confirm dialogs show it: comments left out as the server reads them, whitespace collapsed */
  withoutComments: (sql: string, kind: DbKind): string => wasm.withoutComments(sql, kind),
  statementAt: (text: string, offset: number, kind: DbKind): string | undefined => wasm.statementAt(text, offset, kind),
  /** Every `:name` user parameter in code (qurry_shared::params::find_params) */
  findParams: (sql: string, kind: DbKind): { name: string; start: number; end: number }[] => wasm.findParams(sql, kind),
  substituteParams: (sql: string, kind: DbKind, values: Record<string, string>): string => wasm.substituteParams(sql, kind, values),
  /** Reformat Code: the selection (selStart < selEnd) or the statement at the caret; text[start, end) becomes `text`, undefined when nothing changes */
  reformat: (text: string, selStart: number, selEnd: number, caret: number, kind: DbKind, keywordCase: KeywordCase): { start: number; end: number; text: string } | undefined =>
    wasm.reformat(text, selStart, selEnd, caret, kind, keywordCase),
  /** Keyword case as you type: the keyword the character typed at `end` ends, re-cased (text[start, end) becomes `text`), or undefined */
  keywordCaseAt: (text: string, end: number, kind: DbKind, keywordCase: KeywordCase): { start: number; text: string } | undefined => wasm.keywordCaseAt(text, end, kind, keywordCase),
  completionIndex: (tables: CompletionTable[]): Completion => {
    let idx: wasm.CompletionIndex | undefined = new wasm.CompletionIndex(JSON.stringify(tables));
    // A request can still hold this index after free() (it awaited the backend for hints)
    const none: Suggestions = { startColumn: 1, endColumn: 1, items: [] };
    return {
      suggest(text, caret, db, mysql) {
        if (!idx) return none;
        const s = idx.suggest(text, caret, db, mysql);
        return { startColumn: s.startColumn, endColumn: s.endColumn, items: s.lead.concat(s.rest) };
      },
      hintAt: (text, caret, db, mysql) => idx?.hintAt(text, caret, db, mysql),
      hintItems: (text, caret, hint, hints, asPairs) => idx?.hintItems(text, caret, hint, hints, asPairs) ?? none,
      signatureAt: (text, caret, mysql) => idx?.signatureAt(text, caret, mysql) ?? undefined,
      marks: (text, db, mysql) => idx?.marks(text, db, mysql) ?? [],
      suggestFilter: (schema, table, orderBy, field, caret, db, mysql, explicit) => idx?.suggestFilter(schema, table, orderBy, field, caret, db, mysql, explicit) ?? { from: caret, items: [] },
      free() {
        idx?.free();
        idx = undefined;
      },
    };
  },
  hintContext: (before: string, mysql: boolean): HintContext | undefined => wasm.hintContext(before, mysql),
  hintable: (ctx: HintContext, typeName: string): boolean => wasm.hintable(wire(ctx), typeName),
  hintInsert: (value: string, ctx: HintContext, typeName: string, mysql: boolean): string => wasm.hintInsert(value, wire(ctx), typeName, mysql),
  pairsInsert: wasm.pairsInsert,
  isTimeType: (typeName: string): boolean => wasm.isTimeType(typeName),
  fracWidth: (values: string[]): number => wasm.fracWidth(values),
  padFrac: (s: string, width: number): string => wasm.padFrac(s, width),
  columnWidth: (width: number, steps: number): number => wasm.columnWidth(width, steps),
  /** The characters the widest of `values` takes, East Asian wide characters and emoji counting 2 (qurry_shared::format::text_width) */
  textWidth: (values: string[]): number => wasm.textWidth(values),
  /** The keys a result's columns keep their set widths under: the name, `id#2` for a repeated one (qurry_shared::format::column_keys) */
  columnKeys: (names: string[]): string[] => wasm.columnKeys(names),
  /** The order a result with column `keys` shows under a layout (qurry_shared::format::column_view) */
  columnView: (keys: string[], layout: ColumnLayout): ColumnView => wasm.columnView(keys, layout),
  valueClass: (typeName: string, value: Cell): ValueClass => wasm.valueClass(typeName, value),
  /** The Value Editor panel's text for a cell: JSON (json / jsonb, or a JSON object or array) pretty-printed (qurry_shared::value) */
  panelText: (typeName: string, value: string): { json: boolean; text: string } => wasm.panelText(typeName, value),
  /** The panel's "{ }" toggle: valid JSON between pretty and one line, undefined for anything else */
  toggleJsonLayout: (text: string): string | undefined => wasm.toggleJsonLayout(text),
  /** What a panel edit writes to the cell, or why a json / jsonb column refuses it */
  valueToApply: (typeName: string, original: string, edited: string): { Ok: string } | { Err: string } => wasm.valueToApply(typeName, original, edited),
  alignOf: (cls: ValueClass, overrides: Alignments): Align => wasm.alignOf(cls, overrides),
  /** Where a cell of `cls` sits in a column of `typeName` whose first non-null value is `first` (an untyped column goes by it) */
  cellAlign: (typeName: string, first: Cell, cls: ValueClass, overrides: Alignments): CellAlign => wasm.cellAlign(typeName, first, cls, overrides),
  isJsonType: (typeName: string): boolean => wasm.isJsonType(typeName),
  /** [start, end, kind, …]: UTF-16 ranges, kind an index of qurry_shared::format::JsonKind */
  jsonSpans: (text: string, maxChars: number): Uint32Array => wasm.jsonSpans(text, maxChars),
  /** A label per tab, undefined where the table name is unique */
  tableTabLabels: (tabs: TableTabKey[]): (string | undefined)[] => wasm.tableTabLabels(tabs),
  isNumericType: (typeName: string): boolean => wasm.isNumericType(typeName),
  /** What a key does to quotes and brackets in a field outside Monaco (qurry_shared::pairs): `key` the typed character or "Backspace",
   *  start..end the selection. Replace start..end with `insert`, then select selStart..selEnd; undefined: the key edits as usual */
  pairEdit: (text: string, start: number, end: number, key: string, kind: DbKind): PairEdit | undefined => wasm.pairEdit(text, start, end, key, kind),
  /** The quotes and brackets `text` leaves open, and closing brackets without an opener, in text order */
  unbalanced: (text: string, kind: DbKind): Unbalanced[] => wasm.unbalanced(text, kind),
  /** SQL coloring of a one-line field (the table tab's WHERE / ORDER BY, the TUI's too), in text order */
  highlight: (text: string, kind: DbKind): HighlightSpan[] => wasm.highlight(text, kind),
  /** null → NULL */
  sqlLiteral: (kind: DbKind, value: string | null): string => wasm.sqlLiteral(kind, value),
  /** A console's schema switch: PostgreSQL's search_path (public stays on it), MySQL's USE */
  searchPathSql: (schema: string): string => wasm.searchPathSql(schema),
  useSql: (schema: string): string => wasm.useSql(schema),
  inList: (rows: Cell[][], types: string[], kind: DbKind, opts: ExtractOptions): string => wasm.inList(rows, types, kind, opts),
  extractRows: (fmt: Extractor, rows: ExtractRowsInput, kind: DbKind, opts: ExtractOptions): string => wasm.extractRows(fmt, rows, kind, opts),
  pasteCells: (text: string, format: "auto" | "CSV" | "TSV"): (string | null)[][] => wasm.pasteCells(text, format),
  fuzzyScore: (query: string, text: string, wordStarts: boolean): number | undefined => wasm.fuzzyScore(query, text, wordStarts),
  keyTree: (names: string[], opts: KeyTreeOptions): SharedKeyNode[] => wasm.keyTree(names, opts),
  redisAssist: (before: string): RedisAssist => wasm.redisAssist(before),
  /** What HELP <command> prints, undefined when the line isn't a HELP */
  redisHelp: (line: string): string | undefined => wasm.redisHelp(line),
  /** The line's reply as a table (a hash as field / value, a list numbered …), undefined to print it as redis-cli does */
  redisReplyTable: (line: string, reply: RedisReply): RedisReplyTable | undefined => wasm.redisReplyTable(line, reply) ?? undefined,
  /** The key names listed for the typed prefix: the typed key first, `insert` quoted as redis-cli reads it ("user 1" → "\"user 1\"") */
  redisKeyChoices: (prefix: string, names: string[]): { label: string; insert: string }[] => wasm.redisKeyChoices(prefix, names),
  /** "db0 · 1,500 keys", the name alone when the count is unknown (< 0) */
  redisDbLabel: (name: string, keys: number): string => wasm.redisDbLabel(name, keys),
  /** A key's TTL in ms → "1d 4h", "—" without expiry */
  redisTtl: (ms: number): string => wasm.redisTtl(ms),
  autoMap: (file: string[], table: string[] | null): string[] => wasm.autoMap(file, table),
  numericColumns: (columns: Columns, rows: Cell[][]): number[] => wasm.numericColumns(columns, rows),
  /** y undefined = the row count */
  defaultAxes: (columns: Columns, rows: Cell[][]): { x: number; y?: number } => wasm.defaultAxes(columns, rows),
  /** A negative Y is the row count */
  aggregate: (columns: Columns, rows: Cell[][], x: number, ys: number[]): ChartData => wasm.aggregate(columns, rows, x, ys),
  pie: (data: ChartData, maxSlices: number): ChartData => wasm.pie(data, maxSlices),
  niceTicks: (min: number, max: number, count: number): number[] => wasm.niceTicks(min, max, count),
  shortNumber: (n: number): string => wasm.shortNumber(n),
  keyLabel: (s: string): string => wasm.keyLabel(s),
  formatSpec: (spec: string, mac: boolean): string => wasm.formatSpec(spec, mac),
  // bindable, bindableIn and keyConflicts: shortcuts.ts has TS copies (the keymap editor works without the module); these check them in tests
  bindable: (spec: string): boolean => wasm.bindable(spec),
  bindableIn: (spec: string, scope: string): boolean => wasm.bindableIn(spec, scope),
  /** Ids of the other commands using `spec` in a scope overlapping `scope` */
  keyConflicts: (id: string, scope: string, spec: string, bound: { id: string; scope: string; keys: string[] }[]): string[] => wasm.keyConflicts(id, scope, spec, bound),
  /** The tokens of a palette whose contrast pair is below its minimum (qurry_shared::theme::warnings) */
  themeWarnings: (colors: Record<string, string>): ThemeWarning[] => wasm.themeWarnings(colors),
  /** A theme file → the theme (id ""); throws the reason it is refused (qurry_shared::theme::parse_file) */
  /** A theme file: the theme (without images) and, version 2, its images as in the file (type, base64 data, settings) */
  parseThemeFile: (text: string): { theme: CustomTheme; images: { background?: Record<string, unknown> & { type: string; data: string }; corner?: Record<string, unknown> & { type: string; data: string } } } => wasm.parseThemeFile(text),
  /** Version 1, or with images (each slot's type, base64 data and settings) version 2 */
  themeFileText: (theme: CustomTheme, images?: Record<string, unknown>): string => wasm.themeFileText(theme, images ?? null),
};

let ready = false;
let loading: Promise<void> | undefined;
const listeners = new Set<() => void>();

function markReady() {
  ready = true;
  listeners.forEach((l) => l());
}

/** Load the module (fetches the .wasm). Safe to call more than once */
export function initShared(): Promise<void> {
  if (!loading && ready) loading = Promise.resolve();
  if (!loading) {
    performance.mark("qurry:shared-wasm-start");
    loading = init({ module_or_path: wasmUrl }).then(() => {
      markReady();
      // Init time, also what the smoke test (scripts/perf/wasm-smoke.mjs) waits for
      performance.measure("qurry:shared-wasm-init", "qurry:shared-wasm-start");
    });
  }
  return loading;
}

/** Same, from the .wasm bytes already in hand (tests) */
export function initSharedSync(bytes: BufferSource) {
  wasm.initSync({ module: bytes });
  markReady();
  loading = Promise.resolve();
}

export function shared(): typeof api {
  if (!ready) throw new Error("Shared WASM is not ready: initShared() has not finished or failed (see the console; run `pnpm wasm` if src/wasm/pkg is missing)");
  return api;
}

/**
 * shared() when the module is loaded, otherwise `fallback`: for display helpers called while rendering, so a grid or tab bar
 * still draws (unformatted) while the module loads or after it failed. The failure itself is logged once at start (main.tsx).
 * A useMemo over these keeps the fallback until its deps change: put useSharedReady() in its deps
 */
export function sharedOr<T>(fallback: T, f: (s: typeof api) => T): T {
  return ready ? f(api) : fallback;
}

/** The module is loaded (shared() won't throw) */
export const sharedReady = () => ready;

const subscribe = (l: () => void) => {
  listeners.add(l);
  return () => listeners.delete(l);
};

/** sharedReady() as React state: the component renders again once the module has loaded (a server render, in tests, reads it as is) */
export const useSharedReady = () => useSyncExternalStore(subscribe, sharedReady, sharedReady);
