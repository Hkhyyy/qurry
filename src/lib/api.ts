import { invoke } from "@tauri-apps/api/core";
import { openUrl } from "@tauri-apps/plugin-opener";
import { sharedOr, type Align, type Alignments, type KeywordCase, type StatusItemId, type ValueClass } from "./shared";
import type { DataFormat } from "./transfer";
import type { CustomTheme, ThemeSettings, ThemeSync } from "./theme";

export type DbKind = "postgres" | "mysql" | "redis" | "sqlite" | "duckdb" | "mssql" | "clickhouse" | "mongodb" | "oracle" | "qdrant" | "chroma" | "milvus";
/** DBs connected via a separately downloaded driver plugin */
export const PLUGIN_KINDS: DbKind[] = ["sqlite", "duckdb", "mssql", "clickhouse", "mongodb", "oracle", "qdrant", "chroma", "milvus"];
/** Vector DB: the console speaks REST (METHOD /path + JSON body) */
export const VECTOR_KINDS: DbKind[] = ["qdrant", "chroma", "milvus"];
/** The DB is a single file (file path instead of host·port) */
export const isFileKind = (k: DbKind) => k === "sqlite" || k === "duckdb";
/** Start of the backend error when the driver is missing */
export const DRIVER_MISSING = "Driver not installed:";
/** A delete_connection error that still removed the data source (only its saved password stayed: AppState::delete_connection) */
export const removedDespite = (e: unknown) => String(e).includes("The data source was removed, but its saved password couldn't be");

export interface ConnectionConfig {
  id: string;
  name: string;
  kind: DbKind;
  host: string;
  port: number;
  user: string;
  database: string;
  color?: string | null;
  ssh?: SshConfig | null;
  /** AWS SSM Session Manager tunnel (instead of SSH) */
  ssm?: SsmConfig | null;
  /** DBs·schemas shown in the tree. No databases = all; no schemas[db] = all schemas of that DB */
  scope?: { databases?: string[] | null; schemas?: Record<string, string[]> };
  /** Options → Read-only */
  readOnly?: boolean;
  /** Options → remaining Connection settings */
  options?: ConnOptions;
  /** SSL on the SSH/SSL tab */
  ssl?: SslConfig | null;
  /** Redis connection mode */
  redis?: RedisMode | null;
  /** A program whose output is the password at each login (RDS / Cloud SQL IAM tokens). Never exported */
  passwordCommand?: string;
  /** Seconds the command's output is used again (empty = every login) */
  passwordReuseSecs?: number | null;
}

export interface SslConfig {
  enabled: boolean;
  /** require | verify-ca | verify-full */
  mode: string;
  caFile: string;
  certFile: string;
  keyFile: string;
}
export interface RedisMode {
  mode: "standalone" | "sentinel" | "cluster";
  sentinelMaster: string;
  /** host:port, comma-separated */
  nodes: string;
}

export interface ConnOptions {
  txManual?: boolean;
  isolation?: string | null;
  switchSchema?: "auto" | "manual" | "disable" | null;
  timeZone?: string | null;
  keepAliveSecs?: number | null;
  autoDisconnectSecs?: number | null;
  singleDb?: boolean;
  /** Production: modifying statements show the affected row count and ask for confirmation */
  confirmChanges?: boolean;
  /** Production: consoles start in Manual transaction mode (unset = on; core ConnectionConfig::production_starts_manual) */
  productionManual?: boolean | null;
  /** Remote MySQL with SSL unset may connect in plain text if it can't do TLS */
  allowPlaintext?: boolean;
  /** Whether it is visible to the MCP server (missing on older sources: Production hidden, others read·write) */
  mcp?: "off" | "read" | "write" | null;
  /** Production: MCP's dba_report may read its Database Admin reports (core ConnectionConfig::mcp_dba_report_allowed; off when missing) */
  mcpDbaReports?: boolean;
  startupScript?: string;
  /** Oracle Instant Client folder */
  oracleClient?: string | null;
}

export interface SshConfig {
  enabled: boolean;
  host: string;
  port: number;
  user: string;
  auth: "password" | "key";
  keyPath: string;
}

/** No AWS secrets: the aws CLI uses the user's AWS config or SSO login */
export interface SsmConfig {
  enabled: boolean;
  /** Empty = the CLI's default profile */
  profile: string;
  /** Empty = the profile's region */
  region: string;
  /** Instance id (i-… / mi-…) */
  target: string;
}

export interface ConnectionView extends ConnectionConfig {
  hasPassword: boolean;
  connected: boolean;
  /** A new console starts in Manual transaction mode (core ConnectionConfig::starts_manual) */
  startsManual?: boolean;
  /** Manual only because it is Production: the console says so once (core ConnectionConfig::production_starts_manual) */
  productionStartsManual?: boolean;
}

export interface ColumnInfo {
  name: string;
  typeName: string;
}

export type Cell = string | number | boolean | null;

/** Counting all rows of a result (api.countRows): under way since a time (ms), or done */
export type RowCountState = { since: number } | { total: number };

export interface QueryResult {
  columns: ColumnInfo[];
  rows: Cell[][];
  rowsAffected: number;
  truncated: boolean;
  elapsedMs: number;
  hasResultSet: boolean;
  inTransaction?: boolean;
  /** It ran, but something after it failed (e.g. the Production log couldn't record the result): show it, don't run it again */
  warning?: string;
  /** GUI only: loading more rows failed, and why (the grid shows it, and stops loading more until the query runs again) */
  moreError?: string;
  /** GUI only: all its rows counted (the row count's +, #233): while it runs (since, Date.now()) or the total; cleared when it runs again */
  count?: RowCountState;
  /** A console SELECT's result whose rows can be edited like a table tab's: in this table (not sent on load more) */
  edit?: ResultEditTarget;
  /** A console SELECT's join result (#102): per column, the table it is edited in or why it can't be (instead of `edit`) */
  editJoin?: JoinEdit;
  /** A console result whose rows can't be edited, and why (instead of `edit`). None of the three: not checked */
  readOnlyReason?: string;
  /** What the server said while it ran (PostgreSQL NOTICE / WARNING / INFO), in order; level "" is the "… N more" line after the cap */
  notices?: Notice[];
  /** Cells cut at gridCutChars, as [row, column] of this page (a PostgreSQL console result; api.fetchValues reads the whole value) */
  cut?: [number, number][];
  /** A console result with more rows to load: api.fetchMore and api.countRows find it by this id, also after later statements ran (#239) */
  resultId?: number;
  /** It has more rows (truncated), but they can't be loaded: why (the grid shows it at once, as a failed load-more) */
  noMore?: string;
  /** This statement ended the cursor of an earlier result of the console, and that one can't load more: its resultId, and why */
  ended?: { id: number; why: string };
}

/** The whole values of cut cells, read by the table's key (AppState::fetch_values): rows = each row's key values as the grid holds them */
export interface FullValues {
  schema: string;
  table: string;
  key: string[];
  columns: string[];
  rows: (string | null)[][];
}

/** A server notice (qurry_core::notice::Notice) */
export interface Notice {
  level: string;
  message: string;
}

/** A join result's edits (qurry_shared::result_edit::JoinEdit): tables = the ones that can be edited, each found by its key (result
 *  column pkAt[j] holds pk[j]); columns = one per result column. Rows can't be added or deleted */
export interface JoinEdit {
  tables: { schema: string; table: string; pk: string[]; pkAt: number[] }[];
  columns: ({ table: number; column: string } | { readOnly: string })[];
}

/** Where a console result's edits go: result column i is the table's column `columns[i]`; `pk` is the table's primary key */
export interface ResultEditTarget {
  schema: string;
  table: string;
  pk: string[];
  columns: string[];
}

/** Statements run in one transaction: rows changed; warning = committed, but the Production log couldn't record the result */
export interface BatchResult {
  rows: number;
  warning?: string;
}

/** password: undefined → keep existing, "" → delete */
/** Latest GitHub release (new version check) */
export interface ReleaseInfo {
  version: string;
  url: string;
  notes: string;
  assets: { name: string; url: string }[];
}
/** The table a table tab shows, which its column widths are kept for (qurry_core::store::TableRef) */
export interface TableRef {
  source: string;
  /** The tab's database; empty: the source's default (the core names it) */
  database: string;
  schema: string;
  table: string;
}

/** Column widths a user set, by column name, in characters (qurry_shared::format::ColumnWidths) */
export type ColumnWidths = Record<string, number>;
/** The columns a user hid and pinned in a table tab, by the keys widths are kept under; pinned in the order they show (qurry_shared::format::ColumnLayout) */
export interface ColumnLayout {
  hidden: string[];
  pinned: string[];
}

export interface UpdateInfo {
  current: string;
  /** The update channel the check was for */
  channel: UpdateChannel;
  latest: ReleaseInfo | null;
  /** Changes in versions newer than the current one (newest first) */
  changes?: { version: string; changes: string[] }[];
}
/** Whether this is a release URL of this repo (current name · old name). The update window opens only these (even if the cache in the config folder changes) */
export const isReleaseUrl = (u: string) => /^https:\/\/github\.com\/Hkhyyy\/(qurry|dbtool)\/releases(\/|$)/.test(u);

/** Opens a web address in the browser (window.open where the opener plugin isn't there: the mock, Storybook) */
export const openExternal = (url: string) => void openUrl(url).catch(() => window.open(url, "_blank"));

/** Automatic new-version check (at startup + every hour; turn off in Settings) */
const UPDATE_PREF = "dbtool.updateCheck";
export const updateCheckEnabled = () => {
  try {
    return localStorage.getItem(UPDATE_PREF) !== "off";
  } catch {
    return true;
  }
};
export const setUpdateCheckEnabled = (on: boolean) => {
  try {
    localStorage.setItem(UPDATE_PREF, on ? "on" : "off");
  } catch {
    /* ignore */
  }
};

/** stable: releases from a version tag only; beta: also the pre-release built from every merge to main. Kept in the config folder, shared with the TUI */
export type UpdateChannel = "stable" | "beta";
/** Search Everywhere's scope (qurry_core::search_cache::SearchScope) */
export type SearchScope = "workspace" | "all" | "context";

/** An installed font family (Settings › Appearance fonts); mono: every face is monospaced */
export type FontFamily = { name: string; mono: boolean };
/** A font file added in Settings (copied into the config folder's fonts/), registered with FontFace as the family `name` */
export type CustomFont = { name: string; file: string };

export const api = {
  /** Installed font families, sorted (listed afresh on each call; empty where the OS isn't supported) */
  fontFamilies: () => invoke<FontFamily[]>("font_families"),
  customFonts: () => invoke<CustomFont[]>("custom_fonts"),
  /** Opens the file dialog and copies the picked font into the fonts folder; null if cancelled */
  addFontFile: () => invoke<CustomFont | null>("add_font_file"),
  /** Deletes the copy in the fonts folder */
  removeFontFile: (file: string) => invoke<void>("remove_font_file", { file }),
  fontFile: (file: string) => invoke<ArrayBuffer>("font_file", { file }),
  checkUpdate: (force = false) => invoke<UpdateInfo>("check_update", { force }),
  updateChannel: () => invoke<UpdateChannel>("update_channel"),
  /** Saves the channel; what it offers from the saved check (no request), null if nothing was checked yet */
  setUpdateChannel: (channel: UpdateChannel) => invoke<UpdateInfo | null>("set_update_channel", { channel }),
  /** Grid alignment per value class: only the classes the user changed. Kept in the config folder, shared with the TUI */
  gridAlign: () => invoke<Alignments>("grid_align"),
  setGridAlign: (cls: ValueClass, align: Align) => invoke<Alignments>("set_grid_align", { class: cls, align }),
  /** Characters of a long text / JSON / XML value a PostgreSQL console result reads (QueryResult.cut), 0 = never cut. settings.json "gridCutChars", shared with the TUI */
  gridCutChars: () => invoke<number>("grid_cut_chars"),
  setGridCutChars: (n: number) => invoke<void>("set_grid_cut_chars", { n }),
  /** Status bar items on (settings.json, shared with the TUI); each change returns what is saved */
  statusBarItems: () => invoke<StatusItemId[]>("status_bar_items"),
  setStatusBarItem: (item: StatusItemId, on: boolean) => invoke<StatusItemId[]>("set_status_bar_item", { item, on }),
  resetStatusBarItems: () => invoke<StatusItemId[]>("reset_status_bar_items"),
  /** Keyword case as you type and in Reformat Code (settings.json, shared with the TUI) */
  keywordCase: () => invoke<KeywordCase>("keyword_case"),
  setKeywordCase: (keywordCase: KeywordCase) => invoke<void>("set_keyword_case", { case: keywordCase }),
  /** Result tabs kept per console (settings.json, shared with the TUI) */
  resultTabs: () => invoke<number>("result_tabs"),
  setResultTabs: (n: number) => invoke<void>("set_result_tabs", { n }),
  /** Search Everywhere's scope, the last one picked (settings.json, shared with the TUI) */
  searchScope: () => invoke<SearchScope>("search_scope"),
  setSearchScope: (scope: SearchScope) => invoke<void>("set_search_scope", { scope }),
  /** Theme pick, Sync with OS and custom themes, shared with the TUI (settings.json) */
  themeSettings: () => invoke<ThemeSettings>("theme_settings"),
  setTheme: (id: string) => invoke<void>("set_theme", { id }),
  setThemeSync: (sync: ThemeSync) => invoke<void>("set_theme_sync", { sync }),
  /** Checked first (known base and colors, #rrggbb); an empty id adds one. The saved theme */
  saveCustomTheme: (theme: CustomTheme) => invoke<CustomTheme>("save_custom_theme", { theme }),
  deleteCustomTheme: (id: string) => invoke<void>("delete_custom_theme", { id }),
  /** The picked theme file, checked (not saved); null if cancelled. Throws why a file is refused */
  importTheme: () => invoke<{ theme: CustomTheme; dropped: string[] } | null>("import_theme"),
  /** The path written, null if cancelled */
  exportTheme: (theme: CustomTheme) => invoke<string | null>("export_theme", { theme }),
  /** Settings › Theme › Images › Choose…: the picker, then the image copied into the config folder; its file name, null if cancelled */
  importThemeImage: () => invoke<string | null>("import_theme_image"),
  /** A theme image's bytes */
  themeImage: (file: string) => invoke<ArrayBuffer>("theme_image", { file }),
  /** Column widths a user gave a table tab's columns, shared with the TUI; setting merges into what is saved and returns it */
  columnWidths: (table: TableRef) => invoke<ColumnWidths>("column_widths", { table }),
  setColumnWidths: (table: TableRef, widths: ColumnWidths) => invoke<ColumnWidths>("set_column_widths", { table, widths }),
  resetColumnWidths: (table: TableRef) => invoke<void>("reset_column_widths", { table }),
  /** A table tab's hidden and pinned columns (settings.json "columnLayout", shared with the TUI) */
  columnLayout: (table: TableRef) => invoke<ColumnLayout>("column_layout", { table }),
  /** Replaces them; the default layout (nothing hidden or pinned) removes the table's entry */
  setColumnLayout: (table: TableRef, layout: ColumnLayout) => invoke<void>("set_column_layout", { table, layout }),
  /** Download the new version, swap it in, and restart the app (progress via the "update-progress" event) */
  /** Download and verify the update (progress: "update-progress"), then installUpdate replaces the app and restarts */
  downloadUpdate: () => invoke<void>("download_update"),
  installUpdate: () => invoke<void>("install_update"),
  /** Help › Show Log: reveals the log file in Finder (its folder until the file exists) */
  showLog: () => invoke<void>("show_log"),
  /** Help › Copy Diagnostics: versions, OS, driver plugins, data source counts and the log's end, redacted (no names, hosts or secrets) */
  diagnostics: () => invoke<string>("diagnostics"),
  /** A front-end error into qurry.log (message and stacks only; the backend redacts, cuts and rate limits it) */
  logFrontendError: (e: { source: "boundary" | "error" | "unhandledrejection"; message: string; stack?: string; componentStack?: string }) => invoke<void>("log_frontend_error", e),
  /** Open tabs·splits (restored on restart) */
  loadWorkspace: () => invoke<unknown>("load_workspace"),
  saveWorkspace: (ws: unknown) => invoke<void>("save_workspace", { ws }),
  /** The workspace list (name · Data Source) is shared with the TUI */
  sharedWorkspaces: () => invoke<WsInfo[] | null>("shared_workspaces"),
  adoptWorkspaces: (local: WsInfo[], synced: boolean) => invoke<{ list: WsInfo[]; renamed: [string, string][] }>("adopt_workspaces", { local, synced }),
  syncWorkspaces: (prev: WsInfo[], next: WsInfo[]) => invoke<WsInfo[]>("sync_workspaces", { prev, next }),
  listConnections: () => invoke<ConnectionView[]>("list_connections"),
  saveConnection: (config: ConnectionConfig, password?: string, sshSecret?: string) =>
    invoke<ConnectionConfig>("save_connection", { config, password: password ?? null, sshSecret: sshSecret ?? null }),
  setConnectionColor: (id: string, color: string | null) => invoke<ConnectionConfig>("set_connection_color", { id, color }),
  setConnectionScope: (id: string, scope: NonNullable<ConnectionConfig["scope"]>) => invoke<ConnectionConfig>("set_connection_scope", { id, scope }),
  /** After a TLS connect error (wasm tlsOptIn): turn on "Allow unencrypted connection", keeping the saved password */
  allowPlaintext: (id: string) => invoke<ConnectionConfig>("allow_plaintext", { id }),
  deleteConnection: (id: string) => invoke<void>("delete_connection", { id }),
  /** `testId`: cancelCall(testId) stops it (an AWS SSM session can take up to 30 s); it then fails with "Test cancelled" */
  testConnection: (config: ConnectionConfig, password?: string, sshSecret?: string, testId?: string) =>
    invoke<string>("test_connection", { config, password: password ?? null, sshSecret: sshSecret ?? null, testId: testId ?? null }),
  testSsh: (config: ConnectionConfig, sshSecret?: string, testId?: string) => invoke<string>("test_ssh", { config, sshSecret: sshSecret ?? null, testId: testId ?? null }),
  /** Stops a call started with this id (a test, or a table's or the explorer's load that waits on a reconnecting source) */
  cancelCall: (callId: string) => invoke<void>("cancel_call", { callId }),
  /** The data sources whose tunnel Qurry waits for or replaces (asked about once a second while a load waits on a source) */
  reconnecting: () => invoke<Reconnecting[]>("reconnecting"),
  /** Schemas tab of a data source that isn't saved yet: listed with the form's settings, connecting as testConnection does (cancelCall(testId) stops it) */
  formDatabases: (config: ConnectionConfig, password?: string, sshSecret?: string, testId?: string) =>
    invoke<string[]>("form_databases", { config, password: password ?? null, sshSecret: sshSecret ?? null, testId: testId ?? null }),
  formSchemas: (config: ConnectionConfig, database: string, password?: string, sshSecret?: string, testId?: string) =>
    invoke<SchemaInfo[]>("form_schemas", { config, database, password: password ?? null, sshSecret: sshSecret ?? null, testId: testId ?? null }),
  connect: (id: string) => invoke<string>("connect", { id }),
  disconnect: (id: string) => invoke<void>("disconnect", { id }),
  runQuery: (id: string, sql: string, tabId?: string, limit = 500) => invoke<QueryResult>("run_query", { id, sql, limit, tabId: tabId ?? null }),
  /** The next rows of the tab's result `result` (its resultId; none: the tab's latest) */
  fetchMore: (tabId: string, result?: number, limit = 500) => invoke<QueryResult>("fetch_more", { tabId, result: result ?? null, limit }),
  /** The whole values of `req.columns` per row of `req.rows`, in the console's session (its uncommitted edits too); null for a key no row has */
  fetchValues: (id: string, tabId: string, req: FullValues) => invoke<(Cell[] | null)[]>("fetch_values", { id, tabId, req }),
  cancelQuery: (tabId: string) => invoke<boolean>("cancel_query", { tabId }),
  /** All rows of the tab's result, which has more to load: a table tab's table with its filter (no ORDER BY), else its statement.
   *  Fails with why (not a plain read, …), or "Count cancelled" after cancelCount */
  countRows: (tabId: string, table?: { schema: string; table: string; filter: string }, result?: number) => invoke<number>("count_rows", { tabId, table: table ?? null, result: result ?? null }),
  cancelCount: (tabId: string) => invoke<boolean>("cancel_count", { tabId }),
  setTxMode: (id: string, tabId: string, manual: boolean) => invoke<void>("set_tx_mode", { id, tabId, manual }),
  /** → a warning when it committed but couldn't be logged */
  commitTx: (tabId: string) => invoke<string | null>("commit_tx", { tabId }),
  rollbackTx: (tabId: string) => invoke<string | null>("rollback_tx", { tabId }),
  closeSession: (tabId: string) => invoke<void>("close_session", { tabId }),
  /** At page start: close the console sessions of the page before (a reload), rolling back their transactions */
  closeAllSessions: () => invoke<{ tabId: string; name: string; rolledBack: boolean }[]>("close_all_sessions"),
  /** A grid's Submit: none is saved unless each UPDATE / DELETE changes exactly 1 row. tabId = the console the result is in: in Manual
   *  mode or with a transaction open, the edits run in it and stay pending until Commit / Roll back */
  submitEdits: (id: string, tabId: string | undefined, statements: string[]) => invoke<BatchResult>("submit_edits", { id, tabId, statements }),
  // For file writes the backend opens the save dialog itself (the webview doesn't pick the path). null if canceled
  exportConnections: () => invoke<[number, string] | null>("export_connections"),
  /** Import Data Sources ▸ the DataGrip / IntelliJ / DBeaver locations found on this computer */
  importLocations: () => invoke<ImportLocation[]>("import_locations"),
  /** A found location → its preview. importPicked on confirm */
  importLocation: (path: string) => invoke<ImportPlan>("import_location", { path }),
  /** File… / Folder… (the backend opens the native picker) → the preview. null if canceled */
  pickImport: (folder: boolean) => invoke<ImportPlan | null>("pick_import", { folder }),
  /** Import the rows left checked (picked[i] for row i of the preview) */
  importPicked: (picked: boolean[]) => invoke<{ added: number; updated: number; message: string }>("import_picked", { picked }),
  saveTextFile: (defaultName: string, text: string) => invoke<string | null>("save_text_file", { defaultName, text }),
  /** Data export: file (save dialog) or clipboard text. null if the save dialog is closed. Progress via the "transfer-progress" event */
  exportData: (a: { id: string; sql: string; format: DataFormat; options: ExportOptions; path: string | null; defaultName: string; table: [string, string] | null; rows: ExportRows | null; open: boolean }, job: string) =>
    invoke<{ rows: number; path: string | null; text: string | null; openError: string | null }>("export_data", { ...a, job }),
  /** The Export dialog's remembered choices and each format's options (settings.json "export", shared with the TUI) */
  exportPrefs: () => invoke<ExportPrefs>("export_prefs"),
  saveExportPrefs: (prefs: ExportPrefs) => invoke<void>("save_export_prefs", { prefs }),
  /** The first rows as the format writes them (the export's own writer) */
  exportPreview: (id: string, format: DataFormat, options: ExportOptions, rows: ExportRows) => invoke<ExportPreview>("export_preview", { id, format, options, columns: rows.columns, rows: rows.rows }),
  /** The first rows of a source no grid holds (an export from the Database Explorer), read only */
  exportSample: (id: string, sql: string) => invoke<QueryResult>("export_sample", { id, sql }),
  /** Choose…: the save dialog → the path, null if closed */
  pickExportPath: (path: string, format: DataFormat) => invoke<string | null>("pick_export_path", { path, format }),
  /** Whether the file the export would write is there already; rejects a path the export refuses (not a full path or ~/…) */
  exportPathExists: (path: string, format: DataFormat) => invoke<boolean>("export_path_exists", { path, format }),
  cancelJob: (job: string) => invoke<void>("cancel_job", { job }),
  /** Pick a file to import → (path, preview). The backend remembers the picked file */
  pickDataFile: () => invoke<[string, DataPreview] | null>("pick_data_file"),
  importData: (id: string, spec: ImportSpec, job: string) => invoke<number>("import_data", { id, spec, job }),
  txState: (tabId: string) => invoke<boolean>("tx_state", { tabId }),
  /** Explain Analyse: [before, after] the statement, a savepoint when a transaction may be open (core AppState::explain_wrap) */
  explainWrap: (id: string, tabId: string) => invoke<[string, string]>("explain_wrap", { id, tabId }),
  trustSshHost: (host: string, port: number) => invoke<string>("trust_ssh_host", { host, port }),
  /** Reason if the statement is dangerous and needs confirmation before running (UPDATE/DELETE without WHERE, DROP, TRUNCATE, Redis FLUSH*·DEL) */
  /** Whether the driver plugin is installed (null for built-in DBs) · download and install */
  driverStatus: (kind: DbKind) => invoke<boolean | null>("driver_status", { kind }),
  installDriver: (kind: DbKind) => invoke<string>("install_driver", { kind }),
};

/** A data source that reconnects (core app::Reconnecting): what to say meanwhile, after 10 s (`slow`), when its load fails and after Cancel */
export interface Reconnecting { id: string; message: string; slow: string; failed: string; cancelled: string }
export interface SchemaInfo { name: string; isSystem: boolean }
export interface RelationInfo { name: string; kind: "table" | "partitioned" | "view" | "matview" | "foreign" | "sequence" | "key"; comment: string | null; rowEstimate: number | null }
export interface RoutineInfo { name: string; args: string; returns: string | null; kind: string }
export interface SchemaObjects { relations: RelationInfo[]; routines: RoutineInfo[] }
export interface ColumnMeta { name: string; dataType: string; nullable: boolean; defaultValue: string | null; comment: string | null; isPk: boolean; /** MySQL: a text column's character set */ charset?: string; /** The database numbers it (a nextval default, identity, AUTO_INCREMENT) */ autoIncrement?: boolean }
export interface IndexMeta { name: string; definition: string; isUnique: boolean; isPrimary: boolean; columns: string[] }
export interface ConstraintMeta { name: string; kind: "p" | "f" | "u" | "c"; definition: string }
export interface TableDetail { columns: ColumnMeta[]; indexes: IndexMeta[]; constraints: ConstraintMeta[] }
/** One foreign key, either direction: schema.table(columns) references refSchema.refTable(refColumns) */
export interface ForeignKeyMeta { name: string; schema: string; table: string; columns: string[]; refSchema: string; refTable: string; refColumns: string[]; onUpdate: string; onDelete: string }
export interface TriggerMeta { name: string; timing: string; events: string; definition: string }
/** The DDL tab's Structure view. A null section isn't available for that kind of data source */
export interface TableStructure extends TableDetail {
  foreignKeys: ForeignKeyMeta[] | null;
  referencedBy: ForeignKeyMeta[] | null;
  triggers: TriggerMeta[] | null;
  options: [string, string][] | null;
  comment: string | null;
  /** Referenced by and Triggers list only what this account has privileges on (MySQL), so empty doesn't mean there are none */
  onlyVisible: boolean;
}
/** One row of the workspace list (shared by GUI · TUI) */
export interface WsInfo { id: string; name: string; connIds: string[] }
/** Completion metadata (qurry_shared::complete::CompletionTable): a table with its columns and foreign keys, or a user function (`routine`, no columns) */
export interface CompletionTable {
  schema: string;
  name: string;
  columns: [string, string][];
  fks?: { columns: string[]; refSchema: string; refTable: string; refColumns: string[] }[];
  routine?: { args: string; returns: string };
}

export type DbaAction = { kind: "kill"; label: string; terminate: boolean } | { kind: "sql"; label: string; template: string } | { kind: "explain"; label: string };
export interface DbaReportInfo { id: string; title: string; group: string; help: string; actions: DbaAction[] }
/** Execution plan analysis (core): shares·warnings. PlanNode is in components/ConsolePane */
export const analyzePlan = (json: string) => invoke<import("../components/ConsolePane").PlanNode>("analyze_plan", { json });
/** A DataGrip / IntelliJ / DBeaver location found on this computer (core import::Location) */
export interface ImportLocation { label: string; path: string; shown: string; count: number }
/** One row of the import confirm: added / updated rows can be left out, skipped ones can't (core import::ImportRow) */
export interface ImportRow { text: string; note: string; value: string; tone: "warn" | null; checkable: boolean }
/** What an import would do; importable 0 = a notice instead of the confirm (core import::ImportPlan) */
export interface ImportPlan { title: string; message: string; rows: ImportRow[]; importable: number }

export interface HistoryItem { id: string; connId: string; database?: string; sql: string; /** The statement with its :name parameters, when values were put in for the run */ asWritten?: string; ts: number }
export interface Snippet { id: string; name: string; sql: string; connId?: string | null }
/** Test data generation: fill method per column · sample rows · warnings */
export interface FakePreview { plan: { name: string; dataType: string; how: string }[]; result: QueryResult; warnings: string[] }
export const fake = {
  preview: (id: string, schema: string, table: string, rows = 8) => invoke<FakePreview>("fake_preview", { id, schema, table, rows }),
  fill: (id: string, schema: string, table: string, rows: number) => invoke<BatchResult>("fake_fill", { id, schema, table, rows }),
};
/** Copy a slice of production data: start rows + rows linked by FK → another Data Source (personal data is masked) */
export interface SubsetSpec { schema: string; table: string; filter: string; depth: number; mask: boolean }
export interface SubsetPlan { tables: { schema: string; table: string; rows: number; masked: { column: string; mask: string }[]; reason: string }[]; total: number; warning?: string }
export const subset = {
  preview: (source: string, spec: SubsetSpec) => invoke<SubsetPlan>("subset_preview", { source, spec }),
  copy: (source: string, spec: SubsetSpec, target: string) => invoke<SubsetPlan>("subset_copy", { source, spec, target }),
};
/** Create · modify objects (New ▸ · Modify Table… · Rename…) */
export interface ColumnDef { name: string; orig?: string | null; dataType: string; nullable: boolean; default?: string | null; autoIncrement: boolean; comment?: string | null }
export interface IndexDef { name: string; orig?: string | null; columns: string[]; unique: boolean; constraint?: boolean; definition?: string | null }
export interface ForeignKeyDef { name: string; orig?: string | null; columns: string[]; refSchema: string; refTable: string; refColumns: string[]; onDelete: string; onUpdate: string }
export interface TableDef { schema: string; name: string; columns: ColumnDef[]; primaryKey: string[]; primaryKeyName?: string | null; indexes: IndexDef[]; foreignKeys: ForeignKeyDef[]; comment?: string | null }
export type NewObject =
  | { kind: "database"; name: string; charset: string }
  | { kind: "schema"; name: string }
  | { kind: "view"; schema: string; name: string; query: string; materialized: boolean }
  | { kind: "sequence"; schema: string; name: string; start: number | null; increment: number | null };
export const ddl = {
  tableDef: (id: string, schema: string, table: string) => invoke<TableDef>("table_def", { id, schema, table }),
  table: (id: string, before: TableDef | null, after: TableDef) => invoke<string[]>("table_ddl", { id, before, after }),
  newObject: (id: string, object: NewObject) => invoke<string[]>("new_object_ddl", { id, object }),
  rename: (id: string, what: string, schema: string, old: string, newName: string) => invoke<string>("rename_ddl", { id, what, schema, old, new: newName }),
  /** Drop… of objects of one database, in an order that runs: views, then tables (one statement), then sequences */
  drop: (id: string, objects: { kind: string; schema: string; name: string }[]) => invoke<string[]>("drop_ddl", { id, objects }),
  /** A warning when it ran but the Production log couldn't record it */
  run: (id: string, statements: string[]) => invoke<string | null>("run_ddl", { id, statements }),
};
/** Production log: changes run on Production Data Sources (shared with the TUI) */
export interface AuditEntry { id: string; ts: number; connId: string; connName: string; database?: string; sql: string; rows?: number; error?: string; inTx: boolean; undo?: string; note?: string; /** Logged before it ran, no result recorded: still running, or Qurry stopped (outcome unknown) */ started?: boolean }
export const auditLog = (connId: string | null, filter: string, limit = 500) => invoke<AuditEntry[]>("audit_log", { connId, filter, limit });
/** Query history·snippets (config folder, shared with the TUI) */
export const history = {
  add: (connId: string, database: string | undefined, sql: string, asWritten?: string) => invoke<void>("history_add", { connId, database: database ?? null, sql, asWritten: asWritten ?? null }),
  list: (connId: string | null, filter: string, limit = 500) => invoke<HistoryItem[]>("history_list", { connId, filter, limit }),
  remove: (id: string) => invoke<void>("history_delete", { id }),
  import: (items: HistoryItem[]) => invoke<number>("history_import", { items }),
  snippets: (connId: string | null) => invoke<Snippet[]>("snippets", { connId }),
  saveSnippet: (snippet: Snippet) => invoke<Snippet>("snippet_save", { snippet }),
  deleteSnippet: (id: string) => invoke<void>("snippet_delete", { id }),
};
/** Production confirmation: rows this statement will change (null if they can't be counted) */
export const previewImpact = (id: string, sql: string) => invoke<number | null>("preview_impact", { id, sql });
export interface ErdColumn { name: string; dataType: string; pk: boolean; nullable: boolean }
export interface ErdTable { schema: string; name: string; columns: ErdColumn[] }
export interface ErdRelation { name: string; fromSchema: string; fromTable: string; fromColumns: string[]; toSchema: string; toTable: string; toColumns: string[] }
/** ERD (tables·foreign keys) + Mermaid text */
export const erd = (id: string, schemas: string[]) => invoke<[{ tables: ErdTable[]; relations: ErdRelation[] }, string]>("erd", { id, schemas });
/** Save text to a file (save dialog). null if canceled */
export const saveFile = (defaultName: string, text: string, filter: string, ext: string) => invoke<string | null>("save_file", { defaultName, text, filter, ext });
export interface BackupOptions { format: "custom" | "plain"; schemaOnly: boolean; dataOnly: boolean; schemas: string[]; stripDefiners: boolean }
/** Backup·restore (pg_dump / mysqldump). Progress via "transfer-progress" */
export const backup = {
  run: (id: string, opts: BackupOptions, defaultName: string, job: string) => invoke<[number, string] | null>("backup_db", { id, opts, defaultName, job }),
  restore: (id: string, clean: boolean, job: string) => invoke<string | null>("restore_db", { id, opts: { clean }, job }),
};
export interface SchemaChange { kind: string; object: string; sql: string; destructive: boolean }
export interface DataDiff { same: number; onlySource: number; onlyTarget: number; different: number; sql: string; truncated: boolean }
export interface Migration { version: string; description: string; file: string; checksum: string; status: "pending" | "applied" | "changed" | "missing"; appliedAt: string | null }
/** Schema·data compare, migration files (folders only as picked via pickFolder) */
export const migrate = {
  compareSchemas: (sourceId: string, sourceSchema: string, targetId: string, targetSchema: string) => invoke<SchemaChange[]>("compare_schemas", { sourceId, sourceSchema, targetId, targetSchema }),
  compareData: (sourceId: string, sourceSchema: string, sourceTable: string, targetId: string, targetSchema: string, targetTable: string) =>
    invoke<DataDiff>("compare_data", { sourceId, sourceSchema, sourceTable, targetId, targetSchema, targetTable }),
  pickFolder: () => invoke<string | null>("pick_folder"),
  status: (id: string, dir: string) => invoke<Migration[]>("migration_status", { id, dir }),
  apply: (id: string, dir: string) => invoke<string[]>("apply_migrations", { id, dir }),
  save: (dir: string, description: string, sql: string) => invoke<string>("save_migration", { dir, description, sql }),
};
/** RAG index: text column of a source table → embeddings → store (pgvector table · vector DB collection) */
export interface RagIndex {
  id: string;
  name: string;
  source: string;
  schema: string;
  table: string;
  idColumn: string;
  textColumns: string[];
  provider: "openai" | "ollama";
  model: string;
  baseUrl: string;
  dest: string;
  collection: string;
  dim?: number | null;
  rows?: number;
  builtAt?: string | null;
}
/** Where the password file's master key is kept */
export const secretKey = {
  location: () => invoke<"file" | "keychain">("secret_key_location"),
  move: (keychain: boolean) => invoke<"file" | "keychain">("set_secret_key_location", { keychain }),
};
export const RAG_DEFAULT_MODEL = { openai: "text-embedding-3-small", ollama: "nomic-embed-text" } as const;
export const rag = {
  list: () => invoke<RagIndex[]>("rag_indexes"),
  save: (index: RagIndex) => invoke<RagIndex>("rag_save", { index }),
  remove: (id: string) => invoke<void>("rag_delete", { id }),
  hasKey: () => invoke<boolean>("rag_has_key"),
  setKey: (key: string | null) => invoke<void>("rag_set_key", { key }),
  /** Progress via "transfer-progress" */
  build: (id: string, job: string) => invoke<number>("rag_build", { id, job }),
  search: (id: string, query: string, limit = 20) => invoke<QueryResult>("rag_search", { id, query, limit }),
};
export const dba = {
  reports: (id: string) => invoke<DbaReportInfo[]>("dba_reports", { id }),
  run: (id: string, report: string) => invoke<QueryResult>("dba_report", { id, report }),
  kill: (id: string, pid: number, terminate: boolean) => invoke<boolean>("kill_session", { id, pid, terminate }),
  actionSql: (id: string, template: string, row: Record<string, string>) => invoke<string>("dba_action_sql", { id, template, row }),
  explain: (id: string, query: string) => invoke<string>("dba_explain", { id, query }),
};

/** One format's options (core export::ExportOptions); each format reads its own. Empty table / sheet: the source's */
export interface ExportOptions {
  header: boolean;
  nullText: string;
  separator: string;
  quote: "needed" | "always";
  eol: "lf" | "crlf";
  bom: boolean;
  leadingZeros: boolean;
  sheet: string;
  pretty: boolean;
  table: string;
  multiRow: boolean;
}
export interface ExportPrefs { format: DataFormat; clipboard: boolean; openAfter: boolean; dir: string; formats: Partial<Record<DataFormat, ExportOptions>> }
/** Rows to write as they are (the grid's loaded rows or its selection), or to preview */
export interface ExportRows {
  columns: ColumnInfo[];
  rows: Cell[][];
  /** Cells of `rows` the grid holds cut ([row, column]): the core refuses to write them (#243) */
  cut?: [number, number][];
}
export interface SheetCell { text: string; kind: "text" | "number" | "date" | "bool" | "empty" | "header" }
export interface ExportPreview { text: string | null; sheet: SheetCell[][] | null }

export interface DataPreview { format: DataFormat; columns: string[]; rows: (string | null)[][]; bytes: number }
/** columns: [file column index, table column]. create = new table (all columns text) */
export interface ImportSpec { path: string; schema: string; table: string; create: boolean; columns: [number, string][] }

/** The last forget_completion sent: a completion read waits for it, as Tauri may run two calls in either order (#270) */
let forgot: Promise<unknown> = Promise.resolve();

export const meta = {
  databases: (id: string) => invoke<string[]>("list_databases", { id }),
  schemas: (id: string) => invoke<SchemaInfo[]>("list_schemas", { id }),
  /** `callId`: api.cancelCall(callId) stops it; it then fails with "Cancelled" */
  objects: (id: string, schema: string, callId?: string) => invoke<SchemaObjects>("list_objects", { id, schema, callId: callId ?? null }),
  table: (id: string, schema: string, table: string, callId?: string) => invoke<TableDetail>("table_detail", { id, schema, table, callId: callId ?? null }),
  structure: (id: string, schema: string, table: string) => invoke<TableStructure>("table_structure", { id, schema, table }),
  /** pgvector: SQL finding rows near this row (pk = [column, value]) */
  similarRowsSql: (id: string, schema: string, table: string, column: string, pk: [string, string | null][]) => invoke<string>("similar_rows_sql", { id, schema, table, column, pk }),
  /** Kept per database by the core until forgetCompletion or a disconnect */
  completion: (id: string) => forgot.then(() => invoke<CompletionTable[]>("completion_meta", { id })),
  forgetCompletion: (id: string) => void (forgot = invoke<void>("forget_completion", { id }).catch(() => {})),
  /** Autocomplete value suggestions: column values · json keys (first rows only, most frequent first) */
  hints: (id: string, req: { schema: string; table: string; column: string; path: string[]; keys: boolean; pairs?: boolean }) => invoke<{ value: string; count: number }[]>("column_hints", { id, req }),
  ddl: (id: string, schema: string, name: string, kind: string) => invoke<string>("object_ddl", { id, schema, name, kind }),
  objectIndex: (id: string) => invoke<IndexEntry[]>("object_index", { id }),
  /** Last known object·column list of a disconnected Data Source (saved each time it is read while connected) */
  cachedIndex: () => invoke<CachedIndex[]>("cached_index"),
  warmSearchCache: (id: string) => invoke<void>("warm_search_cache", { id }),
  fullTextSearch: (id: string, req: FtsRequest) => invoke<FtsReport>("full_text_search", { id, req }),
};
/** Redis DB name: "" / "3" / "db3" → "db3" (qurry_shared::kind::default_db; before the module has loaded, a rough copy) */
export const redisDb = (database?: string | null) =>
  sharedOr(`db${String(database ?? "").trim().replace(/^db/, "") || "0"}`, (s) => s.defaultDb("redis", database ?? ""));
export interface RedisKeyRow { key: string; type: string; ttl: number }
export interface RedisKeyDetail { type: string; ttl: number; length: number; memory: number | null; encoding: string | null; value: unknown; truncated: boolean }
export type RedisReply = null | number | string | boolean | { status: string } | RedisReply[];
export interface RedisDbInfo { name: string; keys: number }
/** The databases with their key counts, and whether CONFIG works (checked on connect: managed Redis refuses it) */
export interface RedisOverview { configAllowed: boolean; databases: RedisDbInfo[] }
/** `callId` (the Redis browser's loads and runs, through waitOn): api.cancelCall(callId) stops it; it then fails with "Cancelled" */
export const redis = {
  overview: (id: string, callId?: string) => invoke<RedisOverview>("redis_overview", { id, callId: callId ?? null }),
  /** Key names starting with `prefix`, from a bounded SCAN (Terminal completion) */
  keyNames: (id: string, prefix: string, max = 50) => invoke<string[]>("redis_key_names", { id, prefix, max }),
  scan: (id: string, cursor: string, pattern: string, count: number, typeFilter?: string, callId?: string) =>
    invoke<{ cursor: string; keys: RedisKeyRow[] }>("redis_scan", { id, cursor, pattern, count, typeFilter: typeFilter || null, callId: callId ?? null }),
  /** A key's value: a collection's first `limit` elements; a long string as its beginning (truncated) unless `whole` */
  key: (id: string, key: string, limit?: number, callId?: string, whole = false) => invoke<RedisKeyDetail>("redis_key", { id, key, limit: limit ?? null, whole, callId: callId ?? null }),
  exec: (id: string, args: string[], callId?: string) => invoke<RedisReply>("redis_exec", { id, args, callId: callId ?? null }),
  execLine: (id: string, line: string, callId?: string) => invoke<RedisReply>("redis_exec_line", { id, line, callId: callId ?? null }),
};
export interface IndexEntry { schema: string; name: string; kind: string }
export interface CachedIndex { target: string; objects: IndexEntry[]; columns: CompletionTable[] }
export interface FtsRequest {
  text: string;
  mode: "contains" | "starts" | "ends" | "matches" | "like";
  matchCase: boolean;
  columns: "text" | "numeric" | "all";
  schemas: string[];
  tables: [string, string][];
  limit: number;
}
export interface FtsHit { schema: string; table: string; whereClause: string; result: QueryResult }
/** meta::FtsReport: the hits and every table not searched to its end (schema.table), with why. The apps' search has no limits,
 * so skipped and notSearched stay empty there (MCP's full_text_search fills them) */
export interface FtsReport {
  hits: FtsHit[];
  searched: number;
  timedOut: string[];
  failed: [string, string][];
  skipped: [string, number | null][];
  notSearched: string[];
}

/** Reserved words that break syntax unless quoted (same list as RESERVED in core sql.rs) */
const RESERVED = new Set(
  ("all analyse analyze and any array as asc asymmetric between both by case cast change check collate column condition constraint create cross " +
    "current_date current_role current_time current_timestamp current_user database default deferrable delete desc distinct do drop else end except " +
    "exists false fetch for foreign from full grant group having in index initially inner insert interval intersect into is join key keys lateral " +
    "leading left like limit localtime localtimestamp match natural not null offset on only or order outer placing primary range rank read references " +
    "returning right row rows select session_user set some symmetric table then to trailing true union unique update usage user using values variadic " +
    "when where window with write").split(" "),
);
export const quoteIdent = (s: string) => (/^[a-z_][a-z0-9_]*$/.test(s) && !RESERVED.has(s) ? s : `"${s.replace(/"/g, '""')}"`);

/** Colors to tell connections apart, like DataGrip (for dark backgrounds) */
export const COLOR_PRESETS: { name: string; value: string | null }[] = [
  { name: "No color", value: null },
  { name: "Red", value: "#6e2a2a" },
  { name: "Orange", value: "#6e4a22" },
  { name: "Yellow", value: "#5f5b24" },
  { name: "Green", value: "#2f5634" },
  { name: "Teal", value: "#22524f" },
  { name: "Blue", value: "#28406e" },
  { name: "Violet", value: "#4f2f68" },
  { name: "Gray", value: "#45474d" },
];

/** A new data source's port (qurry_shared::kind::DbKind::default_port; read synchronously by the dialog, so a copy: defaultDb.test.ts pins it) */
export const DEFAULT_PORT: Record<DbKind, number> = { postgres: 5432, mysql: 3306, redis: 6379, sqlite: 0, duckdb: 0, mssql: 1433, clickhouse: 8123, mongodb: 27017, oracle: 1521, qdrant: 6333, chroma: 8000, milvus: 19530 };
export const KIND_LABEL: Record<DbKind, string> = {
  postgres: "PostgreSQL",
  mysql: "MySQL / MariaDB",
  redis: "Redis",
  sqlite: "SQLite",
  duckdb: "DuckDB",
  mssql: "SQL Server",
  clickhouse: "ClickHouse",
  mongodb: "MongoDB",
  oracle: "Oracle",
  qdrant: "Qdrant",
  chroma: "Chroma",
  milvus: "Milvus",
};

/** Plain '…' literal (no backslash rule): MongoDB and REST consoles */
export const sqlLiteral = (v: Cell) => (v === null ? "NULL" : `'${String(v).replace(/'/g, "''")}'`);

/**
 * A string literal as `kind` reads it, for the grid's filters and edit SQL: qurry_shared::sql::literal, the rule its copy formats use
 * (PostgreSQL E'…' when the value has a \, so standard_conforming_strings doesn't matter; MySQL · ClickHouse double \). PG casts it to the column type.
 * Without the WASM module the same rule in TS (literal.nowasm.test.ts), so editing still works
 */
const literalOf =
  (kind: DbKind) =>
  (v: Cell): string => {
    if (v === null) return "NULL";
    const s = String(v);
    return sharedOr(literalTs(kind, s), (x) => x.sqlLiteral(kind, s));
  };
function literalTs(kind: DbKind, s: string): string {
  const q = (t: string) => t.replace(/'/g, "''");
  const bs = (t: string) => t.replace(/\\/g, "\\\\");
  if (kind === "mysql" || kind === "clickhouse") return `'${q(bs(s))}'`;
  if (kind === "postgres" && s.includes("\\")) return `E'${q(bs(s))}'`;
  return `'${q(s)}'`;
}

/** SQL dialect per DB kind: identifier quoting, string literals, text cast */
export interface Dialect {
  q: (s: string) => string;
  lit: (v: Cell) => string;
  text: (expr: string) => string;
  monaco: string;
  /** Console statement splitting (semicolon-based if absent) */
  split?: (text: string) => { start: number; end: number }[];
  /** The kind the Data Extractors (qurry_shared::extract) write identifiers and literals for: the connection's own kind */
  quoting: DbKind;
}
const PG: Dialect = { q: quoteIdent, lit: literalOf("postgres"), text: (e) => `${e}::text`, monaco: "pgsql", quoting: "postgres" };
const MY: Dialect = {
  q: (s) => (/^[A-Za-z_][A-Za-z0-9_]*$/.test(s) && !RESERVED.has(s.toLowerCase()) ? s : "`" + s.replace(/`/g, "``") + "`"),
  // In MySQL strings backslash is also an escape char
  lit: literalOf("mysql"),
  text: (e) => `CAST(${e} AS CHAR)`,
  monaco: "mysql",
  quoting: "mysql",
};
/** Redis: one line = one command (# comments) */
const RD: Dialect = {
  q: (s) => s,
  lit: (v) => (v === null ? '""' : JSON.stringify(String(v))),
  text: (e) => e,
  monaco: "redis",
  quoting: "redis",
  split: (text) => {
    const out: { start: number; end: number }[] = [];
    let pos = 0;
    for (const line of text.split("\n")) {
      const t = line.trim();
      if (t && !t.startsWith("#") && !t.startsWith("//")) out.push({ start: pos, end: pos + line.length });
      pos += line.length + 1;
    }
    return out;
  },
};
/** Driver DBs: standard SQL quoting, text conversion via CAST (no PG ::text). Literals and the extractors as the driver's kind (no PG E'';
 *  ClickHouse doubles \ as MySQL does) */
const GEN = Object.fromEntries(PLUGIN_KINDS.map((k) => [k, { ...PG, lit: literalOf(k), text: (e: string) => `CAST(${e} AS VARCHAR(4000))`, monaco: "sql", quoting: k }])) as Record<DbKind, Dialect>;
/** ClickHouse reads \ as an escape inside "names" too, so it is doubled: the rule of qurry_shared::sql::quote_ident(Clickhouse) */
GEN.clickhouse.q = (s) => (/^[a-z_][a-z0-9_]*$/.test(s) && !RESERVED.has(s) ? s : `"${s.replace(/\\/g, "\\\\").replace(/"/g, '""')}"`);
const MONGO: Dialect = { q: (s) => s, lit: sqlLiteral, text: (e) => e, monaco: "javascript", split: RD.split, quoting: "mongodb" };
/** One REST request = from a method line up to the next method line (including JSON body). Same rule as core's sql::split_rest */
const REST: Dialect = {
  q: (s) => s,
  lit: sqlLiteral,
  text: (e) => e,
  monaco: "javascript",
  quoting: "qdrant",
  split: (text) => {
    const out: { start: number; end: number }[] = [];
    let pos = 0;
    let cur: { start: number; end: number } | null = null;
    for (const line of text.split("\n")) {
      const t = line.trim();
      if (/^(GET|POST|PUT|PATCH|DELETE|SELECT)\s/i.test(t + " ")) {
        if (cur) out.push(cur);
        cur = { start: pos, end: pos + line.length };
      } else if (t && !t.startsWith("#") && !t.startsWith("//")) {
        if (cur) cur.end = pos + line.length;
        else cur = { start: pos, end: pos + line.length };
      }
      pos += line.length + 1;
    }
    if (cur) out.push(cur);
    return out;
  },
};
export const dialectOf = (kind?: DbKind) => (kind === "mysql" ? MY : kind === "redis" ? RD : kind === "mongodb" ? MONGO : kind && VECTOR_KINDS.includes(kind) ? REST : kind && PLUGIN_KINDS.includes(kind) ? GEN[kind] : PG);
/** A PostgreSQL console's schema: the picker's switch, and a console opened from a schema (#191) */
export const searchPathSql = (schema: string) => sharedOr(`SET search_path TO ${PG.q(schema)}, public`, (s) => s.searchPathSql(schema));
/** A MySQL console's schema, which is a database there */
export const useSql = (schema: string) => sharedOr(`USE ${MY.q(schema)}`, (s) => s.useSql(schema));

/** Backend connection target: Data Source id + DB name */
export const targetId = (connId: string, database?: string | null) => (database ? `${connId}::${database}` : connId);

/** Schema selection rules (DataGrip "N of M" popup). Special values: "*" = all, "@default" = default DB / default schema (public) */
export type Scope = NonNullable<ConnectionConfig["scope"]>;
export const SCOPE_ALL = "*";
export const SCOPE_DEFAULT = "@default";

export function dbVisible(scope: Scope | undefined, db: string, defaultDb: string) {
  const d = scope?.databases;
  if (!d || d.length === 0) return true;
  return d.includes(SCOPE_ALL) || d.includes(db) || (d.includes(SCOPE_DEFAULT) && db === defaultDb);
}

/** The database a target without "::db" connects to (qurry_shared::kind::default_db: PostgreSQL postgres when blank, MySQL none, Redis db<n>,
 *  file DBs main). Before the module has loaded, or if it failed, the PostgreSQL rule only: the tree and tabs call this while they
 *  draw, which must not throw */
export const defaultDbOf = (c: Pick<ConnectionView, "database" | "kind">) =>
  sharedOr(c.database || (c.kind === "postgres" ? "postgres" : ""), (s) => s.defaultDb(c.kind, c.database ?? ""));

/** A database the server keeps for itself (qurry_shared::kind::system_databases). Before the module has loaded, or if it failed,
 *  none is: the tree and pickers call this while they draw, which must not throw */
export const systemDatabases = (kind: DbKind): string[] => sharedOr([], (s) => s.systemDatabases(kind));
/** A system database the explorer hides unless asked (MySQL's system schemas) */
export const isSystemDb = (kind: DbKind, d: string) => kind === "mysql" && systemDatabases(kind).includes(d);
/** A database the explorer lists: one fixed database, or the shown-database scope (MySQL system schemas only with showSystem) */
export const dbShown = (c: ConnectionView, d: string, defaultDb: string, showSystem = false) =>
  c.options?.singleDb ? d === defaultDb : (showSystem || !isSystemDb(c.kind, d) || d === defaultDb) && dbVisible(c.scope, d, defaultDb);

/** A database or schema picker's list (console, Redis browser, Database Admin report): the current one first, then every one of the server in its order */
export const currentFirst = (current: string, dbs: string[]) => [...new Set([current, ...dbs])];

export function schemaVisible(scope: Scope | undefined, db: string, schema: string, isSystem: boolean, showSystem: boolean) {
  const s = scope?.schemas?.[db];
  if (!s || s.length === 0 || s.includes(SCOPE_ALL)) return showSystem || !isSystem;
  return s.includes(schema) || (s.includes(SCOPE_DEFAULT) && schema === "public");
}
