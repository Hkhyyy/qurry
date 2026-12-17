//! Statement checks: read-only (MCP · Read-only Data Source) and risky-statement confirmation (UPDATE/DELETE without WHERE, DROP, TRUNCATE).
//! Reads words while skipping strings and comments with the same rules as the server (same rules as sql::split_statements).
//! The last line of defense is the server's READ ONLY transaction; this blocks what leaks past it (multiple statements, file writes, admin functions)
//!
//! The GUI also gets these checks as WASM (qurry-shared-wasm), for UI decisions only (badges, confirm dialogs, which statement
//! is a read). Enforcement never trusts that copy: read-only Data Sources and MCP run these checks in the backend on every statement.
use crate::kind::DbKind;
use regex::Regex;
use std::sync::LazyLock;

/// db.collection.method(args) or db.getCollection("name").method(args), read as the MongoDB driver reads it
static MONGO_CALL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(?s)^db\.(?:getCollection\(\s*["']([^"']+)["']\s*\)|([A-Za-z_][\w.-]*?))\.(\w+)\((.*)\)$"#).unwrap());

/// Words (lowercased) and symbols outside strings and comments. depth = parenthesis depth
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Tok {
    pub(crate) text: String,
    pub(crate) word: bool,
    pub(crate) depth: i32,
    /// Name wrapped in "…" / `…` (not a keyword)
    pub(crate) quoted: bool,
    /// Position in the original text (bytes)
    pub(crate) start: usize,
    pub(crate) end: usize,
}

pub(crate) struct Scan {
    pub(crate) toks: Vec<Tok>,
    /// Whether there was a MySQL /*! … */ · MariaDB /*M! … */ (executable comment)
    pub(crate) exec_comment: bool,
    /// MySQL optimizer hints, the text of every /*+ … */ lowercased (the server reads them where a statement takes hints)
    pub(crate) hints: String,
}

pub(crate) fn scan(sql: &str, kind: DbKind) -> Scan {
    scan_as(sql, kind, Quotes::Default)
}

/// How a server setting can make the server read quotes once there is a backslash
#[derive(Clone, Copy)]
enum Quotes {
    /// The kind's default (crate::sql::backslash_escapes)
    Default,
    /// The other backslash rule: MySQL NO_BACKSLASH_ESCAPES (\ is a plain char), PostgreSQL standard_conforming_strings = off (\ escapes in '…' too)
    OtherBackslash,
    /// MySQL ANSI_QUOTES: "…" is a name where \ is a plain char, while \ still escapes in '…'
    Ansi,
}

fn scan_as(sql: &str, kind: DbKind, quotes: Quotes) -> Scan {
    let b = sql.as_bytes();
    let n = b.len();
    let (mut toks, mut i, mut depth, mut exec_comment, mut hints) = (Vec::new(), 0usize, 0i32, false, String::new());
    let my = kind == DbKind::Mysql;
    let backslash = crate::sql::backslash_escapes(kind);
    let escapes = |q: u8| match (quotes, kind) {
        (Quotes::OtherBackslash, DbKind::Mysql) => false,
        (Quotes::OtherBackslash, DbKind::Postgres) | (Quotes::Ansi, DbKind::Mysql) => q == b'\'',
        _ => backslash && crate::sql::escapes_in(kind, q),
    };
    while i < n {
        let c = b[i];
        let d = if i + 1 < n { b[i + 1] } else { 0 };
        if c.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if c == b'-' && d == b'-' && (!my || i + 2 >= n || b[i + 2].is_ascii_whitespace() || b[i + 2].is_ascii_control()) {
            i = sql[i..].find('\n').map(|j| i + j + 1).unwrap_or(n);
            continue;
        }
        // MySQL # comment, ClickHouse "# " · "#!" comment
        if c == b'#' && crate::sql::hash_comment(kind, d) {
            i = sql[i..].find('\n').map(|j| i + j + 1).unwrap_or(n);
            continue;
        }
        if c == b'/' && d == b'*' {
            // The server executes MySQL /*! … */ · MariaDB /*M! … */
            let bang = if my && i + 2 < n && b[i + 2] == b'!' { 3 } else if my && i + 3 < n && b[i + 2] == b'M' && b[i + 3] == b'!' { 4 } else { 0 };
            if bang > 0 {
                exec_comment = true;
                i += bang;
                while i < n && b[i].is_ascii_digit() {
                    i += 1;
                }
                continue;
            }
            let (mut dep, mut j) = (1, i + 2);
            while j < n && dep > 0 {
                if b[j] == b'/' && j + 1 < n && b[j + 1] == b'*' && kind == DbKind::Postgres {
                    dep += 1;
                    j += 2;
                } else if b[j] == b'*' && j + 1 < n && b[j + 1] == b'/' {
                    dep -= 1;
                    j += 2;
                } else {
                    j += 1;
                }
            }
            if my && b.get(i + 2) == Some(&b'+') {
                hints.push_str(&sql[i + 2..j.min(n)].to_lowercase());
            }
            i = j;
            continue;
        }
        // String / quoted identifier: one whole token (identifiers can be used as names, so they stay as words)
        if c == b'\'' || c == b'"' || c == b'`' {
            // In PG E'…', \ is an escape. Not an e at the end of a word like name' (same rules as sql::split_statements)
            let e_string = crate::sql::e_strings(kind) && c == b'\'' && crate::sql::is_e_string(b, i);
            let mut j = i + 1;
            while j < n {
                // \ inside a MySQL backtick name is not an escape
                if (escapes(c) || e_string) && b[j] == b'\\' {
                    j += 2;
                    continue;
                }
                if b[j] == c {
                    if j + 1 < n && b[j + 1] == c {
                        j += 2;
                        continue;
                    }
                    break;
                }
                j += 1;
            }
            let inner = &sql[i + 1..j.min(n)];
            let (start, end) = (i, (j + 1).min(n));
            toks.push(if c == b'\'' { Tok { text: "'".into(), word: false, depth, quoted: false, start, end } } else { Tok { text: inner.to_lowercase(), word: true, depth, quoted: true, start, end } });
            i = (j + 1).min(n);
            continue;
        }
        // SQL Server [name] (]] is a single ])
        if c == b'[' && crate::sql::bracket_names(kind) {
            let mut j = i + 1;
            while j < n && !(b[j] == b']' && !(j + 1 < n && b[j + 1] == b']')) {
                j += if b[j] == b']' { 2 } else { 1 };
            }
            toks.push(Tok { text: sql[i + 1..j.min(n)].to_lowercase(), word: true, depth, quoted: true, start: i, end: (j + 1).min(n) });
            i = (j + 1).min(n);
            continue;
        }
        if c == b'$' && crate::sql::dollar_quotes(kind) && crate::sql::dollar_opens(b, i) {
            let rest = &sql[i..];
            if let Some(te) = rest[1..].find('$').map(|j| j + 2) {
                let tag = &rest[..te];
                if crate::sql::is_dollar_tag(tag) {
                    let start = i;
                    i = sql[i + te..].find(tag).map(|j| i + te + j + te).unwrap_or(n);
                    toks.push(Tok { text: "'".into(), word: false, depth, quoted: false, start, end: i });
                    continue;
                }
            }
        }
        if c.is_ascii_alphanumeric() || c == b'_' || c >= 0x80 {
            let start = i;
            while i < n && (b[i].is_ascii_alphanumeric() || b[i] == b'_' || b[i] == b'$' || b[i] >= 0x80) {
                i += 1;
            }
            toks.push(Tok { text: sql[start..i].to_lowercase(), word: true, depth, quoted: false, start, end: i });
            continue;
        }
        if c == b'(' {
            depth += 1;
        }
        toks.push(Tok { text: (c as char).to_string(), word: false, depth, quoted: false, start: i, end: i + 1 });
        if c == b')' {
            depth -= 1;
        }
        i += 1;
    }
    Scan { toks, exec_comment, hints }
}

/// Shape of a single simple UPDATE / DELETE statement (PROD safeguard: counting affected rows · undo SQL).
/// Only statements that change one table by a condition (None if there is a CTE, UPDATE … FROM, DELETE … USING, multiple tables, ORDER BY / LIMIT)
#[derive(Debug, Clone, PartialEq)]
pub struct SimpleDml {
    pub delete: bool,
    /// Table name (as written, without alias): public."Order Items"
    pub table: String,
    /// Text for FROM (with alias): public."Order Items" o
    pub from: String,
    /// WHERE condition (all rows if absent)
    pub cond: Option<String>,
    /// Columns the UPDATE changes (quotes stripped, unquoted PostgreSQL names lowercased)
    pub set_cols: Vec<String>,
}

pub fn simple_dml(sql: &str, kind: DbKind) -> Option<SimpleDml> {
    if kind == DbKind::Redis {
        return None;
    }
    let sc = scan(sql, kind);
    if sc.exec_comment {
        return None;
    }
    // First statement only (up to the top-level ;)
    let end = sc.toks.iter().position(|x| x.text == ";" && x.depth == 0).unwrap_or(sc.toks.len());
    let t = &sc.toks[..end];
    let first = t.iter().position(|x| x.word)?;
    let is = |i: usize, w: &str| t[i].word && !t[i].quoted && t[i].depth == 0 && t[i].text == w;
    let find = |w: &str, from: usize| (from..t.len()).find(|&i| is(i, w));
    let verb = t[first].text.clone();
    let has = |w: &str| find(w, first + 1).is_some();
    // Shapes that can't be counted: joined with other tables or changing only part
    if has("using") || has("join") || has("order") || has("limit") {
        return None;
    }
    let where_i = find("where", first + 1);
    let (a, b, set) = match verb.as_str() {
        "delete" => {
            let from = find("from", first + 1)?;
            if from != first + 1 {
                return None;
            }
            (from + 1, where_i.or(find("returning", from)).unwrap_or(t.len()), None)
        }
        "update" => {
            let set = find("set", first + 1)?;
            // UPDATE … FROM (PG) · multiple tables (MySQL a, b)
            if find("from", set).is_some_and(|f| where_i.is_none_or(|w| f < w)) || (first + 1..set).any(|i| t[i].text == "," && t[i].depth == 0) {
                return None;
            }
            (first + 1, set, Some(set))
        }
        _ => return None,
    };
    if a >= b || !t[a].word {
        return None;
    }
    // Name: a.b.c (up to the alias)
    let mut name_end = a;
    while name_end + 2 < b && t[name_end + 1].text == "." && t[name_end + 2].word {
        name_end += 2;
    }
    let table = sql[t[a].start..t[name_end].end].to_string();
    let from = sql[t[a].start..t[b - 1].end].to_string();
    // Condition: from after WHERE to before RETURNING (trailing comments excluded)
    let cond = match where_i {
        Some(w) => {
            let stop = find("returning", w).unwrap_or(t.len());
            if w + 1 >= stop {
                return None;
            }
            Some(sql[t[w + 1].start..t[stop - 1].end].to_string())
        }
        None => None,
    };
    // SET a = 1, o.b = 2, (c, d) = (…): the names before = (last part if dotted)
    let mut set_cols = Vec::new();
    if let Some(set) = set {
        let stop = where_i.or(find("returning", set)).unwrap_or(t.len());
        let name = |x: &Tok| {
            let raw = &sql[x.start..x.end];
            match raw.chars().next() {
                Some(q @ ('"' | '`')) => raw[1..raw.len() - 1].replace(&format!("{q}{q}"), &q.to_string()),
                _ if kind == DbKind::Postgres => raw.to_lowercase(),
                _ => raw.to_string(),
            }
        };
        let mut i = set + 1;
        let mut left = true;
        let mut last: Option<&Tok> = None;
        while i < stop {
            let x = &t[i];
            if x.depth == 0 && x.text == "," {
                left = true;
            } else if left && x.depth == 0 && x.text == "=" {
                if let Some(l) = last.take() {
                    set_cols.push(name(l));
                }
                left = false;
            } else if left && x.word {
                last = Some(x);
            } else if left && x.text == "," && x.depth == 1
                && let Some(l) = last.take()
            {
                set_cols.push(name(l));
            }
            i += 1;
        }
    }
    Some(SimpleDml { delete: verb == "delete", table, from, cond, set_cols })
}

/// PROD safeguard: SELECT count(*) counting the rows an UPDATE / DELETE would change. None if the statement can't be counted
pub fn impact_count_sql(sql: &str, kind: DbKind) -> Option<String> {
    let d = simple_dml(sql, kind)?;
    Some(match d.cond {
        Some(c) => format!("SELECT count(*) FROM {} WHERE {c}", d.from),
        None => format!("SELECT count(*) FROM {}", d.from),
    })
}

/// First words allowed in read-only mode
const READ_WORDS: &[&str] = &["select", "with", "values", "table", "show", "explain", "describe", "desc"];
/// The console of a read-only Data Source also allows transaction control and session settings. SAVEPOINT · RELEASE change no
/// data, and Explain Analyse inside an open transaction wraps the statement in SAVEPOINT qurry_explain … ROLLBACK TO SAVEPOINT
const SESSION_WORDS: &[&str] = &["begin", "start", "commit", "rollback", "end", "abort", "set", "use", "savepoint", "release"];

/// Functions with side effects outside the transaction even in read-only mode (blocked when someone else writes the query, as with
/// MCP): the names matched whole. Their families are in SIDE_EFFECT_PREFIXES (side_effect_call reads both)
const SIDE_EFFECT_FUNCS: &[&str] = &[
    // PostgreSQL: other sessions · server files, logs and config · WAL, backups and promotion
    "pg_terminate_backend", "pg_cancel_backend", "pg_reload_conf", "pg_rotate_logfile", "pg_logfile_rotate", "pg_stat_file", "pg_logdir_ls",
    "lo_import", "lo_export", "set_config", "pg_promote", "pg_start_backup", "pg_stop_backup", "pg_export_snapshot",
    "pg_log_backend_memory_contexts", "pg_log_standby_snapshot", "pg_sync_replication_slots", "pg_prewarm", "setval",
    // assign a transaction id, which a read doesn't use up
    "txid_current", "pg_current_xact_id",
    // sends a message to other sessions' LISTEN on commit
    "pg_notify",
    // run SQL given as a string (the name checks can't see inside it)
    "ts_stat", "ts_rewrite", "xpath_table", "connectby",
    // MySQL · MariaDB: reading server files · delays and waits · locks · the lib_mysqludf_sys functions that run shell commands
    "load_file", "sleep", "benchmark", "get_lock", "release_lock", "release_all_locks", "master_pos_wait", "source_pos_wait",
    "wait_for_executed_gtid_set", "wait_until_sql_thread_after_gtids", "master_gtid_wait", "sys_exec", "sys_eval",
];

/// Families of such functions, by the start of the name: a server version or an extension adds members (pg_advisory_lock_shared and
/// pg_try_advisory_xact_lock_shared next to pg_advisory_lock, #265)
const SIDE_EFFECT_PREFIXES: &[&str] = &[
    // PostgreSQL: advisory locks (session ones outlive a rollback) · delays · reading and writing server files
    "pg_advisory_", "pg_try_advisory_", "pg_sleep", "pg_read_", "pg_ls_", "pg_file_",
    // replication slots and origins, logical decoding, restore points, WAL switch and replay, backups
    "pg_replication_", "pg_logical_", "pg_create_", "pg_drop_", "pg_copy_", "pg_switch_", "pg_wal_replay_", "pg_xlog_replay_", "pg_backup_",
    // other servers · SQL given as a string
    "dblink", "query_to_", "cursor_to_", "crosstab",
];

/// Whether a function of this name (lowercased, without its schema) has side effects a read-only transaction doesn't stop
fn side_effect_call(name: &str) -> bool {
    SIDE_EFFECT_FUNCS.contains(&name) || SIDE_EFFECT_PREFIXES.iter().any(|p| name.starts_with(p)) || resets_statistics(name)
}

/// PostgreSQL's statistics resets, the extensions' too: pg_stat_reset, pg_stat_reset_shared, pg_stat_statements_reset,
/// pg_stat_kcache_reset, pg_qualstats_reset, pg_replication_origin_session_reset …
fn resets_statistics(name: &str) -> bool {
    name.starts_with("pg_") && name.contains("reset")
}

/// Functions that change data although the statement reads like a SELECT: sequences and large objects (is_read only: an INSERT
/// over MCP execute may call nextval, and a read-only transaction refuses them anyway)
const WRITE_FUNCS: &[&str] = &["nextval", "lo_create", "lo_creat", "lo_unlink", "lo_put", "lo_from_bytea", "lowrite", "lo_truncate", "lo_truncate64"];

/// SQL Server can chain statements without ; (SELECT 1 DROP TABLE t is one batch). If one of these words follows a read statement, it's another statement
const MSSQL_STATEMENT_WORDS: &[&str] = &[
    "drop", "alter", "create", "exec", "execute", "truncate", "grant", "revoke", "deny", "declare", "waitfor", "backup", "restore", "kill", "use",
    "dbcc", "shutdown", "reconfigure", "bulk", "set", "begin", "commit", "rollback", "save", "checkpoint", "if", "while", "goto", "print", "raiserror", "throw",
    "end", "setuser", "revert", "open", "close", "fetch", "deallocate", "add", "updatetext", "writetext",
];
/// MSSQL_STATEMENT_WORDS that are common column names (stock prices' open · close) and change no data as a statement of their own:
/// is_read doesn't count them as a chained statement (read_only_violation still refuses them, with the [name] hint)
const MSSQL_HARMLESS_STATEMENT_WORDS: &[&str] = &["open", "close", "add", "save", "use", "print", "end"];
/// SQL Server: functions that read other servers · files
const MSSQL_EXTERNAL_FUNCS: &[&str] = &["openrowset", "opendatasource", "openquery"];
/// ClickHouse table functions: read outside the server (other servers · files · URLs) (MCP)
const CLICKHOUSE_EXTERNAL_FUNCS: &[&str] = &[
    "url", "urlcluster", "file", "filecluster", "s3", "s3cluster", "gcs", "azureblobstorage", "azureblobstoragecluster", "hdfs", "hdfscluster", "remote",
    "remotesecure", "cluster", "clusterallreplicas", "mysql", "postgresql", "mongodb", "redis", "sqlite", "jdbc", "odbc", "executable", "iceberg", "icebergs3",
    "deltalake", "hudi", "input", "icebergaz", "icebergazure", "iceberghdfs", "iceberglocal", "icebergcluster", "icebergs3cluster", "deltalakecluster",
    "hudicluster", "hive", "arrowflight", "azureblob", "cosn", "oss", "ytsaurus",
];
/// ClickHouse table function families that keep growing new members (deltaLakeS3, icebergAzureCluster, paimonS3 …)
const CLICKHOUSE_EXTERNAL_PREFIXES: &[&str] = &["deltalake", "iceberg", "hudi", "paimon", "azureblob"];

fn clickhouse_external(name: &str) -> bool {
    CLICKHOUSE_EXTERNAL_FUNCS.contains(&name) || CLICKHOUSE_EXTERNAL_PREFIXES.iter().any(|p| name.starts_with(p))
}

/// SQL Server words that can start another statement but aren't reserved, so a read can't be judged by them (the driver rolls reads back).
/// MCP execute runs without that transaction, so it refuses them too
const MSSQL_UNRESERVED_STATEMENT_WORDS: &[&str] = &["disable", "enable", "receive", "send", "move", "get"];

/// DuckDB: functions that read files · URLs (MCP. The driver also opens with external access disabled — qurry_core::SANDBOX)
const DUCKDB_EXTERNAL_FUNCS: &[&str] = &[
    "read_text", "read_blob", "read_csv", "read_csv_auto", "read_json", "read_json_auto", "read_json_objects", "read_json_objects_auto", "read_ndjson",
    "read_ndjson_auto", "read_ndjson_objects", "read_parquet", "parquet_scan", "parquet_metadata", "parquet_schema", "parquet_file_metadata", "parquet_kv_metadata",
    "read_xlsx", "sniff_csv", "glob", "iceberg_scan", "delta_scan", "getenv", "query_table",
];

/// SQL Server runs a whole batch and needs no `;` between statements: the first bare word after the first word (at `fi`) that starts
/// another statement. CASE … END and OFFSET … ROWS FETCH NEXT are part of a SELECT. (Non-reserved words like RECEIVE or DISABLE are left
/// to the driver, which runs reads in a transaction it always rolls back). `skip`: words not to count
fn mssql_next_statement<'a>(toks: &'a [Tok], fi: usize, skip: &[&str]) -> Option<&'a Tok> {
    let mut case_depth = 0i32;
    let mut prev = "";
    toks.iter().skip(fi + 1).filter(|t| t.word && !t.quoted).find(|t| {
        let w = t.text.as_str();
        let hit = match w {
            "case" => {
                case_depth += 1;
                false
            }
            "end" if case_depth > 0 => {
                case_depth -= 1;
                false
            }
            "fetch" => !matches!(prev, "row" | "rows"),
            _ => MSSQL_STATEMENT_WORDS.contains(&w) && !skip.contains(&w),
        };
        prev = w;
        hit
    })
}

/// Whether it may run as read-only. strict = MCP (also blocks side-effect functions). Returns the reason when blocked
pub fn read_only_violation(sql: &str, kind: DbKind, strict: bool) -> Option<String> {
    if kind == DbKind::Redis {
        return None;
    }
    let head = sql.trim_start().split(|c: char| c.is_whitespace() || c == '(').next().unwrap_or("").to_lowercase();
    // SELECT * FROM … sent by the explorer goes through the SQL rules below
    if kind.is_vector() && head != "select" {
        if crate::sql::split_statements(sql, kind).len() != 1 {
            return Some("Read-only mode runs exactly one request".into());
        }
        return rest_read_violation(sql, kind);
    }
    if kind == DbKind::Mongodb && head != "select" {
        return mongo_read_violation(sql);
    }
    if crate::sql::split_statements(sql, kind).len() != 1 {
        return Some("Read-only mode runs exactly one statement".into());
    }
    let sc = scan(sql, kind);
    if sc.exec_comment {
        return Some("MySQL executable comments (/*! … */, /*M! … */) are not allowed in read-only mode".into());
    }
    let first = sc.toks.iter().find(|t| t.word).map(|t| t.text.as_str()).unwrap_or("");
    let allowed = READ_WORDS.contains(&first) || (!strict && SESSION_WORDS.contains(&first));
    if !allowed {
        return Some(format!("Read-only mode: '{first}' statements are not allowed"));
    }
    // SQL Server reads run inside a transaction the driver rolls back. COMMIT would end it and let the rest of the batch autocommit
    if kind == DbKind::Mssql && SESSION_WORDS.contains(&first) && !["set", "use"].contains(&first) {
        return Some(format!("Read-only mode: '{first}' is not allowed on SQL Server (reads run in a transaction Qurry rolls back)"));
    }
    let words: Vec<&str> = sc.toks.iter().map(|t| t.text.as_str()).collect();
    let bare = |t: &Tok| t.word && !t.quoted;
    if kind == DbKind::Mssql {
        let fi = sc.toks.iter().position(|t| t.word).unwrap_or(0);
        // Starting with [name], SQL Server treats it as a procedure call (without EXEC)
        if sc.toks.get(fi).is_some_and(|t| t.quoted) {
            return Some("Read-only mode: a statement can't start with a [name] (SQL Server runs it as a procedure)".into());
        }
        if let Some(t) = mssql_next_statement(&sc.toks, fi, &[]) {
            return Some(format!("Read-only mode: '{}' starts another statement (SQL Server runs the whole batch; write [{}] for a column)", t.text, t.text));
        }
    }
    // SELECT … INTO a new table (PostgreSQL · SQL Server)
    if matches!(kind, DbKind::Postgres | DbKind::Mssql) && sc.toks.iter().any(|t| bare(t) && t.text == "into") {
        return Some("Read-only mode: SELECT … INTO creates a table".into());
    }
    if kind == DbKind::Postgres {
        // U&"…" names can hide characters with \XXXX (U&"default_transaction_read\005fonly"). Only U& right before a quote (u&4 is a bitwise AND)
        let quote_after = |t: &Tok| matches!(sql.as_bytes().get(t.end), Some(b'\'' | b'"'));
        if sc.toks.windows(2).any(|w| w[0].word && !w[0].quoted && w[0].text == "u" && w[1].text == "&" && w[1].start == w[0].end && quote_after(&w[1])) {
            return Some("Read-only mode: U&\"…\" / U&'…' escapes are not allowed".into());
        }
        // Changing how \ is interpreted in strings makes the check and the server see string ends differently
        // (SHOW only reads them)
        if first != "show" && words.iter().any(|w| w.contains("standard_conforming_strings") || w.contains("backslash_quote")) {
            return Some("Read-only mode: changing how strings are read is not allowed".into());
        }
    }
    // Turning off read-only via session settings (SET default_transaction_read_only = off, SET SESSION TRANSACTION READ WRITE, START TRANSACTION READ WRITE)
    if words.iter().any(|w| w.contains("read_only")) || words.windows(2).any(|w| w == ["read", "write"]) {
        return Some("Read-only mode: changing the read-only setting is not allowed".into());
    }
    // SELECT … INTO OUTFILE / DUMPFILE (writing files on the MySQL server), SELECT … INTO new_table (PG)
    if words.windows(2).any(|w| w[0] == "into" && (w[1] == "outfile" || w[1] == "dumpfile")) {
        return Some("Read-only mode: SELECT … INTO OUTFILE/DUMPFILE is not allowed".into());
    }
    // Writes inside a statement (WITH d AS (DELETE …) SELECT …)
    if let Some(w) = dml_words(&sc.toks).next() {
        return Some(format!("Read-only mode: {} inside the statement is not allowed", sc.toks[w].text.to_uppercase()));
    }
    if strict {
        // A read that locks its rows blocks other sessions' writes while it runs; MySQL lets FOR SHARE into a READ ONLY transaction (#261)
        if locks_rows(sql, kind) {
            return Some("Read-only mode: a read that locks rows (FOR UPDATE, FOR SHARE, LOCK IN SHARE MODE …) is not allowed".into());
        }
        // Under every way the server may read the quotes (locks_rows does the same)
        let why = std::cell::RefCell::new(None);
        if !every_reading(sql, kind, |sc| {
            *why.borrow_mut() = strict_violation(&sc, kind);
            why.borrow().is_none()
        }) {
            return why.into_inner();
        }
    }
    for (i, t) in sc.toks.iter().enumerate() {
        // Quoted names like "set_config"(…) · `file`(…) are function names too
        let call = t.word && sc.toks.get(i + 1).is_some_and(|n| n.text == "(");
        // set_config can turn off the read-only setting, so it's blocked even for read-only Data Sources. Other side-effect functions only in MCP (strict_violation)
        if call && t.text == "set_config" {
            return Some(format!("Read-only mode: {}() is not allowed (it has side effects outside the transaction)", t.text));
        }
        let external = match kind {
            DbKind::Mssql => MSSQL_EXTERNAL_FUNCS.contains(&t.text.as_str()),
            DbKind::Clickhouse => strict && clickhouse_external(&t.text),
            DbKind::Duckdb => strict && DUCKDB_EXTERNAL_FUNCS.contains(&t.text.as_str()),
            _ => false,
        };
        if call && external {
            return Some(format!("Read-only mode: {}() reads files or other servers", t.text));
        }
    }
    None
}

/// What MCP's read-only mode refuses on top of a read-only Data Source's rules, in one reading of the statement: calls with side
/// effects a READ ONLY transaction doesn't stop, and what would stay on the pooled connection or lift the time limit
fn strict_violation(sc: &Scan, kind: DbKind) -> Option<String> {
    let bare = |t: &Tok| t.word && !t.quoted;
    for (i, t) in sc.toks.iter().enumerate() {
        // Quoted names like "pg_sleep"(…) are function names too
        let call = t.word && sc.toks.get(i + 1).is_some_and(|n| n.text == "(");
        if call && (side_effect_call(&t.text) || WRITE_FUNCS.contains(&t.text.as_str())) {
            return Some(format!("Read-only mode: {}() is not allowed (it has side effects outside the transaction)", t.text));
        }
    }
    if kind == DbKind::Mysql {
        // The hint overrides the session's max_execution_time, and SET_VAR any session variable, for the statement (#261)
        if sc.hints.contains("max_execution_time") || sc.hints.contains("set_var") {
            return Some("Read-only mode: the optimizer hints MAX_EXECUTION_TIME and SET_VAR are not allowed (a read has 60 s)".into());
        }
        // A user variable stays on the pooled connection: @v := 1, SELECT … INTO @v (INTO OUTFILE / DUMPFILE write server files)
        if sc.toks.windows(2).any(|w| w[0].text == ":" && w[1].text == "=" && w[1].start == w[0].end) || sc.toks.iter().any(|t| bare(t) && t.text == "into") {
            return Some("Read-only mode: setting a variable (@v := …, SELECT … INTO) is not allowed".into());
        }
    }
    // SQL Server's table hints that take update or exclusive locks, or keep shared ones to the end of the transaction
    if kind == DbKind::Mssql && sc.toks.iter().any(|t| bare(t) && ["updlock", "xlock", "tablockx", "holdlock"].contains(&t.text.as_str())) {
        return Some("Read-only mode: locking hints (UPDLOCK, XLOCK, TABLOCKX, HOLDLOCK) are not allowed".into());
    }
    // A sequence's next value isn't rolled back (SQL Server, MariaDB)
    let words: Vec<&str> = sc.toks.iter().filter(|t| bare(t)).map(|t| t.text.as_str()).collect();
    if words.windows(3).any(|w| w == ["next", "value", "for"]) {
        return Some("Read-only mode: NEXT VALUE FOR changes a sequence".into());
    }
    None
}

/// Vector DB REST: only GET and read POSTs (search · query · scroll · get · count · describe · list …)
/// The Milvus driver sends POST regardless of method, so only the path is checked
fn rest_read_violation(sql: &str, kind: DbKind) -> Option<String> {
    let first = sql.trim().lines().next().unwrap_or("");
    let mut parts = first.split_whitespace();
    let method = parts.next().unwrap_or("").to_uppercase();
    let raw = parts.next().unwrap_or("");
    let raw_path = raw.split('?').next().unwrap_or("");
    // Characters that can make the checked path differ from what the server receives (nothing after # is sent, the server decodes %2F · ..)
    if raw_path.contains(['#', '%', '\\']) || raw_path.split('/').any(|s| s == "." || s == "..") || raw.chars().any(|c| c.is_control()) {
        return Some(format!("Read-only mode: {raw} is not a plain request path"));
    }
    let path = raw_path.trim_end_matches('/').to_lowercase();
    let last = path.rsplit('/').next().unwrap_or("");
    const READS: &[&str] = &["search", "query", "scroll", "get", "count", "recommend", "discover", "facet", "groups", "describe", "list", "has", "get_stats", "get_load_state", "points", "hybrid_search"];
    let read_path = READS.contains(&last) || (last == "batch" && (path.contains("/search/") || path.contains("/query/") || path.contains("/recommend/")));
    let ok = if kind == DbKind::Milvus { read_path && last != "points" } else { method == "GET" || (method == "POST" && read_path) };
    (!ok).then(|| format!("Read-only mode: {method} {path} may change data (only GET and search/query requests run)"))
}

/// Text with JSON5 escapes (\uXXXX · \xXX · \n …, line continuations) decoded. Also decodes \uXXXX in unquoted names
fn json5_unescape(t: &str) -> String {
    let mut out = String::with_capacity(t.len());
    let mut it = t.chars().peekable();
    let hex = |it: &mut std::iter::Peekable<std::str::Chars>, n: usize| -> Option<char> {
        let h: String = (0..n).filter_map(|_| it.next()).collect();
        u32::from_str_radix(&h, 16).ok().and_then(char::from_u32)
    };
    while let Some(c) = it.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match it.next() {
            Some('u') => out.extend(hex(&mut it, 4)),
            Some('x') => out.extend(hex(&mut it, 2)),
            Some('\n' | '\r' | '\u{2028}' | '\u{2029}') => {}
            Some(o) => out.push(o),
            None => {}
        }
    }
    out
}

/// MongoDB shell: only single-line reads (find · aggregate (without \$out/\$merge) · count …)
fn mongo_read_violation(sql: &str) -> Option<String> {
    let t = sql.trim().trim_end_matches(';');
    const READS: &[&str] = &["find", "findone", "aggregate", "countdocuments", "estimateddocumentcount", "count", "distinct", "getindexes", "stats"];
    // db.<coll>.<method>( …  — collection names can contain dots, so look at the word before the last '('
    let call = t.strip_prefix("db.").and_then(|r| r.split_once('(')).map(|(head, _)| head.rsplit('.').next().unwrap_or("").to_lowercase());
    // The driver reads JSON5: "$out" · '\x24merge' are also $out · $merge. Decode escapes before checking
    let plain = json5_unescape(t);
    let writes_stage = ["$out", "$merge", "$function", "$accumulator"].iter().any(|k| plain.contains(k));
    // Chained calls (.sort().limit()) are fine, but not multiple statements
    let one = !t.contains(';');
    match call {
        Some(m) if READS.contains(&m.as_str()) && !writes_stage && one => None,
        _ => Some("Read-only mode: only find / aggregate / count / distinct queries run".into()),
    }
}

/// Positions of write verbs (INSERT/UPDATE/DELETE/MERGE). Excludes quoted names and non-write uses
/// (SELECT … FOR [NO KEY] UPDATE, ON CONFLICT DO UPDATE, ON DUPLICATE KEY UPDATE)
fn dml_words(toks: &[Tok]) -> impl Iterator<Item = usize> + '_ {
    toks.iter().enumerate().filter_map(move |(i, t)| {
        let dml = t.word && !t.quoted && ["insert", "update", "delete", "merge"].contains(&t.text.as_str());
        let prev = i.checked_sub(1).and_then(|p| toks.get(p)).map(|p| p.text.as_str()).unwrap_or("");
        (dml && !(t.text == "update" && ["for", "key", "do"].contains(&prev))).then_some(i)
    })
}

/// Number of elements a single Redis command may return in MCP
pub const REDIS_STRICT_MAX: i64 = 1000;
/// Number of elements a single Redis command may walk on the server in MCP without returning them (MEMORY USAGE … SAMPLES,
/// LPOS … MAXLEN, the smallest set of SINTERCARD, a GEOSEARCH without ANY), and the size up to which MCP's byte budget measures a
/// collection exactly (#270: 200,000 elements walked block the server for 2–25 ms)
pub const REDIS_WALK_MAX: i64 = 10_000;

/// Options of the Redis reads the MCP limits check: how many leading arguments (key · range …) come first, and each option with
/// how many values it takes
fn redis_opt_spec(cmd: &str) -> (usize, &'static [(&'static str, usize)]) {
    match cmd {
        "ZRANGE" => (3, &[("BYSCORE", 0), ("BYLEX", 0), ("REV", 0), ("LIMIT", 2), ("WITHSCORES", 0)]),
        "ZRANGEBYSCORE" | "ZREVRANGEBYSCORE" | "ZRANGEBYLEX" | "ZREVRANGEBYLEX" | "ZREVRANGE" => (3, &[("LIMIT", 2), ("WITHSCORES", 0)]),
        "XRANGE" | "XREVRANGE" => (3, &[("COUNT", 1)]),
        "LPOS" => (2, &[("RANK", 1), ("COUNT", 1), ("MAXLEN", 1)]),
        "SCAN" => (1, &[("MATCH", 1), ("COUNT", 1), ("TYPE", 1)]),
        "HSCAN" | "SSCAN" | "ZSCAN" => (2, &[("MATCH", 1), ("COUNT", 1), ("NOVALUES", 0)]),
        "GEOSEARCH" => (1, &[("FROMMEMBER", 1), ("FROMLONLAT", 2), ("BYRADIUS", 2), ("BYBOX", 3), ("ASC", 0), ("DESC", 0), ("COUNT", 1), ("ANY", 0),
            ("WITHCOORD", 0), ("WITHDIST", 0), ("WITHHASH", 0)]),
        "XINFO" => (2, &[("FULL", 0), ("COUNT", 1)]),
        "MEMORY" => (2, &[("SAMPLES", 1)]),
        _ => (3, &[]),
    }
}

/// Options in a Redis command's arguments as Redis reads them: (name, position), in order. Skips each option's values
/// (so in SCAN 0 MATCH COUNT, COUNT is the pattern) and the leading arguments (so a key named LIMIT · COUNT doesn't fool it).
/// Unknown words are skipped (Redis refuses them)
fn redis_opts(cmd: &str, args: &[String]) -> Vec<(&'static str, usize)> {
    let (fixed, spec) = redis_opt_spec(cmd);
    let mut out = Vec::new();
    let mut i = fixed;
    while i < args.len() {
        match spec.iter().find(|(n, _)| args[i].eq_ignore_ascii_case(n)) {
            Some(&(n, arity)) => {
                out.push((n, i));
                i += 1 + arity;
            }
            None => i += 1,
        }
    }
    out
}

/// Position of an option (LIMIT, COUNT, BYSCORE …) in a Redis command's arguments. The last one when repeated, as Redis reads it
/// (redis_strict_violation refuses repeats anyway)
fn redis_opt(cmd: &str, args: &[String], name: &str) -> Option<usize> {
    redis_opts(cmd, args).into_iter().rev().find(|(n, _)| *n == name).map(|(_, i)| i)
}

/// Elements LRANGE / ZRANGE start stop returns, from the indexes alone (both from the start, or both from the end).
/// None when one counts from the start and the other from the end: that depends on the length
fn redis_range_len(start: i64, stop: i64) -> Option<i64> {
    ((start >= 0) == (stop >= 0)).then(|| stop.saturating_sub(start).saturating_add(1).max(0))
}

/// A read of a whole key (or of whole sets) that MCP runs only when it is small: count the elements with `count` on each key first
/// (at most REDIS_STRICT_MAX in all), otherwise suggest `instead`
#[derive(Debug, PartialEq)]
pub struct RedisSizeCheck {
    pub count: &'static str,
    /// Positions of the keys in the arguments, so the caller counts the exact bytes it will send (a key may not be UTF-8)
    pub keys: Vec<usize>,
    pub instead: &'static str,
}

/// Whether a Redis read command needs a size check before it runs in MCP (redis_strict_violation lets these through). args as in redis_strict_violation
pub fn redis_size_check(cmd: &str, args: &[String]) -> Option<RedisSizeCheck> {
    let num = |i: usize| args.get(i).and_then(|a| a.parse::<i64>().ok());
    let opt = |name: &str| redis_opt(cmd, args, name);
    let unbounded = matches!((num(1), num(2)), (Some(a), Some(b)) if redis_range_len(a, b).is_none());
    let by = opt("BYSCORE").or(opt("BYLEX")).is_some();
    let check = |count, instead| Some(RedisSizeCheck { count, keys: if args.is_empty() { vec![] } else { vec![0] }, instead });
    match cmd {
        "HGETALL" | "HKEYS" | "HVALS" => check("HLEN", "HSCAN"),
        "SMEMBERS" => check("SCARD", "SSCAN"),
        "SINTER" | "SUNION" | "SDIFF" => Some(RedisSizeCheck { count: "SCARD", keys: (0..args.len()).collect(), instead: "SSCAN on each set" }),
        "LRANGE" if unbounded => check("LLEN", "a bounded range such as LRANGE key 0 99"),
        "ZREVRANGE" if unbounded => check("ZCARD", "ZSCAN or a bounded range"),
        "ZRANGE" if !by && unbounded => check("ZCARD", "ZSCAN or a bounded range"),
        "ZRANGE" if by && opt("LIMIT").is_none() => check("ZCARD", "LIMIT offset count"),
        "ZRANGEBYSCORE" | "ZRANGEBYLEX" | "ZREVRANGEBYSCORE" | "ZREVRANGEBYLEX" if opt("LIMIT").is_none() => check("ZCARD", "LIMIT offset count"),
        "XRANGE" | "XREVRANGE" if opt("COUNT").is_none() => check("XLEN", "COUNT"),
        _ => None,
    }
}

/// Whether a Redis read walks a collection on the server without returning it, so MCP runs it only when the collection it walks
/// (the smallest of `keys`, counted with `count`) has at most REDIS_WALK_MAX elements, otherwise suggests `instead`. LPOS without
/// MAXLEN compares the whole list; SINTERCARD walks its smallest set, LIMIT or not (it stops early only when members match);
/// GEOSEARCH without ANY sorts every member in the area before COUNT. args as in redis_strict_violation
pub fn redis_walk_check(cmd: &str, args: &[String]) -> Option<RedisSizeCheck> {
    let opt = |name: &str| redis_opt(cmd, args, name);
    let one = |count, instead| Some(RedisSizeCheck { count, keys: vec![0], instead });
    match cmd {
        _ if args.is_empty() => None,
        "LPOS" if opt("MAXLEN").is_none() => one("LLEN", "MAXLEN up to that, which searches only that many elements"),
        "GEOSEARCH" if opt("ANY").is_none() => one("ZCARD", "ANY, which returns the first COUNT members found in the area rather than the nearest"),
        "SINTERCARD" => {
            let n = args[0].parse::<usize>().ok()?;
            let keys = (1..args.len().min(n.saturating_add(1))).collect();
            Some(RedisSizeCheck { count: "SCARD", keys, instead: "SSCAN on the smallest set with SMISMEMBER on the others" })
        }
        _ => None,
    }
}

/// A read of part of a collection key: `elements` of the key at `key` (counted with `count`), so MCP can estimate its bytes from the
/// key's memory before it runs (qurry_core's byte budget). Whole-key reads are redis_size_check's
#[derive(Debug, PartialEq)]
pub struct RedisPartRead {
    pub count: &'static str,
    pub key: usize,
    pub elements: i64,
    /// The elements may repeat (a negative count of ZRANDMEMBER, SRANDMEMBER, HRANDFIELD): the read can return more than the key holds
    pub repeats: bool,
}

/// The part of a collection a Redis read returns, from its arguments: a bounded range, a LIMIT, COUNT (SCAN-like commands return
/// about COUNT, 10 by default) or a random count. None for reads of whole keys (redis_size_check), of strings and of numbers.
/// args as in redis_strict_violation
pub fn redis_part_read(cmd: &str, args: &[String]) -> Option<RedisPartRead> {
    if args.is_empty() || redis_size_check(cmd, args).is_some() {
        return None;
    }
    let num = |i: usize| args.get(i).and_then(|a| a.parse::<i64>().ok());
    let opt = |name: &str| redis_opt(cmd, args, name);
    let range = || match (num(1), num(2)) {
        (Some(a), Some(b)) => redis_range_len(a, b),
        _ => None,
    };
    let limit = || opt("LIMIT").and_then(|i| num(i + 2));
    let count = |default: i64| opt("COUNT").map_or(Some(default), |i| num(i + 1));
    let random = || if args.len() > 1 { num(1).map(i64::abs) } else { Some(1) };
    let (len, elements) = match cmd {
        "LRANGE" => ("LLEN", range()),
        "LINDEX" => ("LLEN", Some(1)),
        "ZRANGE" if opt("BYSCORE").or(opt("BYLEX")).is_some() => ("ZCARD", limit()),
        "ZRANGE" | "ZREVRANGE" => ("ZCARD", range()),
        "ZRANGEBYSCORE" | "ZRANGEBYLEX" | "ZREVRANGEBYSCORE" | "ZREVRANGEBYLEX" => ("ZCARD", limit()),
        "ZRANDMEMBER" => ("ZCARD", random()),
        "SRANDMEMBER" => ("SCARD", random()),
        "HRANDFIELD" => ("HLEN", random()),
        "HSCAN" => ("HLEN", count(10)),
        "SSCAN" => ("SCARD", count(10)),
        "ZSCAN" => ("ZCARD", count(10)),
        "XRANGE" | "XREVRANGE" => ("XLEN", count(10)),
        "GEOSEARCH" => ("ZCARD", count(10)),
        // XINFO STREAM key: its first and last entries; FULL: COUNT entries (10 by default)
        "XINFO" if args.len() > 1 && args[0].eq_ignore_ascii_case("STREAM") => {
            return Some(RedisPartRead { count: "XLEN", key: 1, elements: if opt("FULL").is_some() { count(10)? } else { 2 }, repeats: false });
        }
        _ => return None,
    };
    let repeats = matches!(cmd, "ZRANDMEMBER" | "SRANDMEMBER" | "HRANDFIELD") && num(1).is_some_and(|n| n < 0);
    Some(RedisPartRead { count: len, key: 0, elements: elements?.max(0), repeats })
}

/// Read commands additionally blocked in Redis read-only (MCP): ones that expose config · passwords (CONFIG GET) or can stall the server (KEYS),
/// reads of more than REDIS_STRICT_MAX elements (with millions of elements the server stalls and MCP runs out of memory), commands
/// with more than REDIS_STRICT_MAX arguments (MGET, EXISTS, HMGET of thousands of keys or fields), walks of more than
/// REDIS_WALK_MAX elements that the arguments alone show (MEMORY USAGE … SAMPLES 0, LPOS … MAXLEN 0) and Qurry's own DBTOOL.VIEW.
/// Whole-key reads (HGETALL, LRANGE 0 -1, XRANGE without COUNT …) and other walks (LPOS without MAXLEN, SINTERCARD) pass here: they
/// also need redis_size_check or redis_walk_check at run time. args = arguments after the command (not uppercased)
pub fn redis_strict_violation(cmd: &str, args: &[String]) -> Option<String> {
    if cmd == "DBTOOL.VIEW" {
        return Some("DBTOOL.VIEW is the Qurry app's value viewer, not a Redis command — use redis_get".into());
    }
    if args.len() as i64 > REDIS_STRICT_MAX {
        return Some(format!("{cmd} takes at most {REDIS_STRICT_MAX} arguments (keys or fields) in read-only mode"));
    }
    let num = |i: usize| args.get(i).and_then(|a| a.parse::<i64>().ok());
    let opt = |name: &str| redis_opt(cmd, args, name);
    // LIMIT · COUNT must be 1 or more (some commands treat 0 · negative as "all")
    let too_many = |n: Option<i64>| n.is_none_or(|n| n <= 0 || n > REDIS_STRICT_MAX);
    let too_many_walked = |n: Option<i64>| n.is_none_or(|n| n <= 0 || n > REDIS_WALK_MAX);
    // Unbounded ranges (0 -1) are left to the size check
    let range = |start: Option<i64>, stop: Option<i64>| match (start, stop) {
        (Some(a), Some(b)) => redis_range_len(a, b).is_some_and(|n| n > REDIS_STRICT_MAX),
        _ => true,
    };
    let need_limit = |what: &str| Some(format!("{cmd} needs {what} of at most {REDIS_STRICT_MAX} in read-only mode"));
    // Redis takes the last of a repeated option (LIMIT 0 1 LIMIT 0 -1 reads everything)
    let opts = redis_opts(cmd, args);
    if let Some((n, _)) = opts.iter().enumerate().find_map(|(k, o)| opts[..k].iter().any(|p| p.0 == o.0).then_some(o)) {
        return Some(format!("{cmd}: {n} given more than once — not allowed in read-only mode"));
    }
    match cmd {
        "CONFIG" => Some("CONFIG is not allowed in read-only mode (it can reveal passwords)".into()),
        "KEYS" => Some("KEYS is not allowed in read-only mode (it blocks the server on large databases) — use redis_scan".into()),
        "LRANGE" | "ZREVRANGE" if range(num(1), num(2)) => need_limit("a start..stop range"),
        // ZRANGE key start stop [BYSCORE | BYLEX] [REV] [LIMIT offset count]
        "ZRANGE" if opt("BYSCORE").or(opt("BYLEX")).is_some() && opt("LIMIT").is_some_and(|i| too_many(num(i + 2))) => need_limit("LIMIT offset count"),
        "ZRANGE" if opt("BYSCORE").or(opt("BYLEX")).is_none() && range(num(1), num(2)) => need_limit("a start..stop range"),
        "ZRANGEBYSCORE" | "ZRANGEBYLEX" | "ZREVRANGEBYSCORE" | "ZREVRANGEBYLEX" if opt("LIMIT").is_some_and(|i| too_many(num(i + 2))) => need_limit("LIMIT offset count"),
        "XRANGE" | "XREVRANGE" if opt("COUNT").is_some_and(|i| too_many(num(i + 1))) => need_limit("COUNT"),
        // A negative count returns that many (with repeats)
        "SRANDMEMBER" | "HRANDFIELD" | "ZRANDMEMBER" if args.len() > 1 && num(1).is_none_or(|n| n.unsigned_abs() > REDIS_STRICT_MAX as u64) => need_limit("a count"),
        "SCAN" | "HSCAN" | "SSCAN" | "ZSCAN" if opt("COUNT").is_some_and(|i| too_many(num(i + 1))) => need_limit("COUNT"),
        "LPOS" if opt("COUNT").is_some_and(|i| too_many(num(i + 1))) => need_limit("COUNT"),
        "GEOSEARCH" if opt("COUNT").is_none_or(|i| too_many(num(i + 1))) => need_limit("COUNT"),
        "XINFO" if opt("FULL").is_some() && opt("COUNT").is_some_and(|i| too_many(num(i + 1))) => need_limit("COUNT"),
        // XPENDING key group [[IDLE ms] start end count [consumer]]: the extended form returns count entries
        "XPENDING" if args.len() > 2 && {
            let count = if args[2].eq_ignore_ascii_case("IDLE") { 6 } else { 4 };
            args.len() > count && too_many(num(count))
        } =>
        {
            need_limit("a count")
        }
        // Walks: SAMPLES 0 is every element; LPOS MAXLEN 0 the whole list (without MAXLEN: redis_walk_check)
        "MEMORY" if opt("SAMPLES").is_some_and(|i| too_many_walked(num(i + 1))) => {
            Some(format!("MEMORY USAGE needs SAMPLES from 1 to {REDIS_WALK_MAX} in read-only mode (SAMPLES 0 walks every element; up to {REDIS_WALK_MAX} it is exact for a key that small)"))
        }
        "LPOS" if opt("MAXLEN").is_some_and(|i| too_many_walked(num(i + 1))) => Some(format!("LPOS needs MAXLEN from 1 to {REDIS_WALK_MAX} in read-only mode (MAXLEN 0 compares the whole list)")),
        // Its drawing options take up to 50 ms of the server; the plain form is the version line
        "LOLWUT" if !args.is_empty() => Some("LOLWUT runs without options in read-only mode".into()),
        _ => None,
    }
}

/// Reason if the statement is risky and needs confirmation before running: UPDATE/DELETE without WHERE (including inside a CTE), DROP, TRUNCATE.
/// EXPLAIN ANALYZE actually runs, so check the statement after it (plain EXPLAIN does not run)
pub fn unsafe_statement(sql: &str, kind: DbKind) -> Option<String> {
    if kind == DbKind::Redis {
        // Read it the same way as when running (quoting like "FLUSHALL" is the same command)
        let cmd = redis_args(sql).into_iter().next().unwrap_or_default().to_uppercase();
        return match cmd.as_str() {
            "FLUSHALL" | "FLUSHDB" | "DEL" | "UNLINK" | "SHUTDOWN" | "SWAPDB" | "REPLICAOF" | "SLAVEOF" => Some(format!("{cmd} deletes or replaces data")),
            "EVAL" | "EVALSHA" | "EVAL_RO" | "EVALSHA_RO" | "FCALL" | "FUNCTION" | "SCRIPT" => Some(format!("{cmd} runs a script that can change anything")),
            _ => None,
        };
    }
    if kind == DbKind::Mongodb {
        return mongo_unsafe(sql);
    }
    if kind.is_vector() && !sql.trim_start().to_lowercase().starts_with("select") {
        return rest_unsafe(sql);
    }
    let sc = scan(sql, kind);
    let mut toks: &[Tok] = &sc.toks;
    if toks.first().is_some_and(|t| t.word && t.text == "explain") {
        // Skip options (ANALYZE, (ANALYZE, BUFFERS), FORMAT …) up to the first verb
        let body = toks.iter().position(|t| t.word && t.depth == 0 && ["select", "with", "insert", "update", "delete", "merge", "values", "table"].contains(&t.text.as_str()))?;
        if !toks[..body].iter().any(|t| t.word && (t.text == "analyze" || t.text == "analyse")) {
            return None;
        }
        toks = &toks[body..];
    }
    let first = toks.iter().find(|t| t.word).map(|t| t.text.as_str()).unwrap_or("");
    match first {
        "drop" => return Some(format!("DROP {} removes the object and its data", toks.iter().filter(|t| t.word).nth(1).map(|t| t.text.to_uppercase()).unwrap_or_default())),
        "truncate" => return Some("TRUNCATE deletes every row".into()),
        // UPDATE/DELETE inside trigger · privilege definitions are not writes
        "create" | "alter" | "grant" | "revoke" | "comment" => return None,
        _ => {}
    }
    // For each UPDATE/DELETE: whether a WHERE exists at the same paren depth (top level up to the end of the statement, CTE up to its closing paren)
    for i in dml_words(toks) {
        let v = &toks[i];
        if v.text != "update" && v.text != "delete" {
            continue;
        }
        let d = v.depth;
        let scope = toks[i + 1..].iter().take_while(|t| t.depth >= d && !(t.text == ")" && t.depth == d));
        if !scope.filter(|t| t.depth == d).any(|t| t.word && !t.quoted && t.text == "where") {
            return Some(format!("{} without WHERE changes every row", v.text.to_uppercase()));
        }
    }
    None
}

/// Arguments of a Redis command line (same rules as running: redis_cmd::parse_command). Empty list if unreadable
fn redis_args(line: &str) -> Vec<String> {
    crate::redis_cmd::parse_command(line.trim().trim_end_matches(';')).map(|a| a.iter().map(|x| String::from_utf8_lossy(x).into_owned()).collect()).unwrap_or_default()
}

/// MongoDB: dropping collections · DBs, deleting or updating all documents with an empty filter
fn mongo_unsafe(sql: &str) -> Option<String> {
    let plain: String = json5_unescape(sql).chars().filter(|c| !c.is_whitespace()).collect::<String>().to_lowercase();
    if plain.starts_with('{') {
        let first = plain.trim_start_matches('{').trim_start_matches(['"', '\'']).split(['"', '\'', ':']).next().unwrap_or("").to_string();
        return ["drop", "dropdatabase", "dropindexes", "delete", "renamecollection", "update", "converttocapped", "applyops", "emptycapped", "dropallusersfromdatabase", "dropallrolesfromdatabase"]
            .contains(&first.as_str()).then(|| format!("the {first} command can remove or change every document"));
    }
    if plain.contains(".drop(") || plain.contains(".dropdatabase(") || plain.contains(".dropindexes(") || plain.contains(".renamecollection(") {
        return Some("drop removes the collection and its documents".into());
    }
    if plain.contains("$out") || plain.contains("$merge") {
        return Some("$out / $merge overwrite a collection".into());
    }
    // Commands that rewrite or drop data whichever way they are sent (runCommand, adminCommand, a command document)
    for c in ["converttocapped", "applyops", "emptycapped", "dropallusersfromdatabase", "dropallrolesfromdatabase"] {
        let c = c.to_lowercase();
        if plain.contains(&format!("{c}\"")) || plain.contains(&format!("{c}'")) || plain.contains(&format!("{c}:")) || plain.contains(&format!(".{c}(")) {
            return Some(format!("{c} can rewrite or remove data"));
        }
    }
    // Read the filter like the driver does: missing, null, {} or {/* comment */} all match every document
    if let Some(c) = MONGO_CALL.captures(sql.trim().trim_end_matches(';').trim()) {
        let m = c[3].to_lowercase();
        if ["deletemany", "updatemany", "remove", "replaceone", "deleteone", "updateone"].contains(&m.as_str()) {
            let filter = mongo_args(&c[4]).and_then(|a| a.into_iter().next());
            if !filter.as_ref().is_some_and(mongo_filter_doc) {
                return Some(format!("{} with an empty filter changes every document", &c[3]));
            }
        }
    }
    None
}

/// Vector DB REST: dropping collections · indexes (DELETE, …/drop), deleting points without a filter
fn rest_unsafe(sql: &str) -> Option<String> {
    let (first, body) = sql.trim().split_once('\n').unwrap_or((sql.trim(), ""));
    let mut parts = first.split_whitespace();
    let method = parts.next().unwrap_or("").to_uppercase();
    let raw = parts.next().unwrap_or("");
    // An encoded or relative path (%64rop, ../) could be anything once the server decodes it
    if raw.contains(['%', '#', '\\']) || raw.split('/').any(|s| s == "." || s == "..") {
        return Some(format!("{raw} is not a plain path — check what it does"));
    }
    let path = raw.split('?').next().unwrap_or("").trim_end_matches('/').to_lowercase();
    let inline: String = parts.collect::<Vec<_>>().join(" ");
    if method == "DELETE" {
        return Some(format!("DELETE {path} removes it and everything in it"));
    }
    let last = path.rsplit('/').next().unwrap_or("");
    if last == "drop" || last == "drop_index" || last == "release" {
        return Some(format!("{path} removes it and everything in it"));
    }
    // Snapshot recovery replaces the collection (and fetches a URL the server chooses to trust)
    if path.split('/').any(|s| s == "snapshots") && method != "GET" {
        return Some(format!("{path} can replace the collection"));
    }
    if last == "batch" {
        return Some(format!("{path} can delete points or whole payloads"));
    }
    if last == "delete" {
        // Only deleting listed ids is clearly bounded. A filter (even {"must": []}) may match every point
        let v = json5::from_str::<serde_json::Value>(&format!("{inline}{body}")).ok();
        let listed = |k: &str| v.as_ref().and_then(|v| v.get(k)).and_then(|x| x.as_array()).is_some_and(|a| !a.is_empty());
        let filtered = v.as_ref().is_some_and(|v| v.get("filter").is_some_and(|f| !f.is_string()) || v.get("where").is_some() || v.get("where_document").is_some());
        // Milvus deletes only by a filter expression ("id in [1, 2]"); an empty one matches everything
        let expr = v.as_ref().and_then(|v| v.get("filter")).and_then(|f| f.as_str()).is_some_and(|f| !f.trim().is_empty());
        if !(listed("points") || listed("ids") || expr) || filtered {
            return Some(format!("{path} with a filter or without ids may delete every point — check the filter"));
        }
    }
    None
}

/// MCP execute is an allow-list: everything else is refused with "run it in Qurry".
/// SQL: one INSERT, or UPDATE / DELETE with a WHERE (no DDL, no MERGE, no functions with side effects or external reads).
/// MongoDB: insertOne / insertMany, and updateOne / updateMany / replaceOne / deleteOne / deleteMany with a non-empty filter.
/// Vector DBs: adding / upserting points, and deleting points by id. Redis: redis_mcp_write_violation
pub fn mcp_execute_violation(sql: &str, kind: DbKind) -> Option<String> {
    let refuse = |why: &str| Some(format!("{why} — over MCP only INSERT, and UPDATE / DELETE with a WHERE, are allowed; ask the user to run it in Qurry"));
    match kind {
        DbKind::Redis => return redis_mcp_write_violation(sql),
        DbKind::Mongodb => return mongo_mcp_write_violation(sql),
        k if k.is_vector() => return rest_mcp_write_violation(sql, k),
        _ => {}
    }
    if crate::sql::split_statements(sql, kind).len() != 1 {
        return refuse("one statement per item");
    }
    let sc = scan(sql, kind);
    if sc.exec_comment {
        return refuse("MySQL executable comments");
    }
    let fi = sc.toks.iter().position(|t| t.word)?;
    let first = sc.toks[fi].text.as_str();
    if sc.toks[fi].quoted || !["insert", "update", "delete"].contains(&first) {
        return refuse(&format!("'{first}' statements are not allowed"));
    }
    if let Some(why) = unsafe_statement(sql, kind) {
        return refuse(&why);
    }
    let bare = |t: &Tok| t.word && !t.quoted;
    // SQL Server runs a whole batch: no second statement after the first one. UPDATE gets one SET, INSERT one INTO and one SELECT
    // (plus UNION branches); any other INTO (SELECT … INTO, OUTPUT … INTO) writes another table
    if kind == DbKind::Mssql {
        let mut case_depth = 0i32;
        let (mut sets, mut selects, mut prev) = (0, 0, "");
        for (n, t) in sc.toks.iter().skip(fi + 1).filter(|t| bare(t)).enumerate() {
            let w = t.text.as_str();
            let bad = match w {
                "case" => {
                    case_depth += 1;
                    false
                }
                "end" if case_depth > 0 => {
                    case_depth -= 1;
                    false
                }
                "set" if first == "update" && t.depth == 0 => {
                    sets += 1;
                    sets > 1
                }
                "into" => !(first == "insert" && n == 0),
                "select" if t.depth == 0 => {
                    selects += 1;
                    first != "insert" || (selects > 1 && !matches!(prev, "union" | "all" | "except" | "intersect"))
                }
                "select" => false,
                "merge" | "insert" | "update" | "delete" => true,
                _ => MSSQL_STATEMENT_WORDS.contains(&w) || MSSQL_UNRESERVED_STATEMENT_WORDS.contains(&w),
            };
            if bad {
                return refuse(&format!("'{w}' starts another statement or writes another table"));
            }
            prev = w;
        }
    }
    if sc.toks.iter().any(|t| bare(t) && t.text == "merge") {
        return refuse("MERGE is not allowed");
    }
    for (i, t) in sc.toks.iter().enumerate() {
        let call = t.word && sc.toks.get(i + 1).is_some_and(|n| n.text == "(");
        let name = t.text.as_str();
        let external = match kind {
            DbKind::Mssql => MSSQL_EXTERNAL_FUNCS.contains(&name),
            DbKind::Clickhouse => clickhouse_external(name),
            DbKind::Duckdb => DUCKDB_EXTERNAL_FUNCS.contains(&name),
            _ => false,
        };
        if call && (side_effect_call(name) || external) {
            return refuse(&format!("{name}() is not allowed"));
        }
    }
    None
}

/// MongoDB writes over MCP: single-collection insert / update / delete with a real filter (no drop, aggregate, commands or empty filters)
fn mongo_mcp_write_violation(sql: &str) -> Option<String> {
    let refuse = |why: &str| Some(format!("{why} — over MCP only insert, and update / delete with a filter, are allowed; ask the user to run it in Qurry"));
    let t = sql.trim().trim_end_matches(';').trim();
    let Some(c) = MONGO_CALL.captures(t) else { return refuse("only db.collection.method(…)") };
    let method = &c[3];
    let args = mongo_args(&c[4]);
    let Some(args) = args else { return refuse("can't read the arguments") };
    if ["$out", "$merge", "$function", "$accumulator", "$where"].iter().any(|k| json_has_key(&serde_json::Value::Array(args.clone()), k)) {
        return refuse("$out, $merge, $function, $accumulator and $where are not allowed");
    }
    let filter_ok = || args.first().is_some_and(mongo_filter_doc);
    match method {
        "insertOne" | "insertMany" => None,
        "updateOne" | "updateMany" | "replaceOne" | "deleteOne" | "deleteMany" if filter_ok() => None,
        "updateOne" | "updateMany" | "replaceOne" | "deleteOne" | "deleteMany" => refuse(&format!("{method} needs a non-empty filter")),
        m => refuse(&format!("{m} is not allowed")),
    }
}

/// The arguments of a MongoDB shell call, read like the driver (shell helpers → extended JSON, then JSON5)
fn mongo_args(s: &str) -> Option<Vec<serde_json::Value>> {
    static OID: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"ObjectId\(\s*["']([0-9a-fA-F]{24})["']\s*\)"#).unwrap());
    static DATE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"(?:ISODate|new Date)\(\s*["']([^"']+)["']\s*\)"#).unwrap());
    static LONG: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"Number(?:Long|Int)\(\s*["']?(-?\d+)["']?\s*\)"#).unwrap());
    let s = OID.replace_all(s, r#"{"$$oid": "$1"}"#);
    let s = DATE.replace_all(&s, r#"{"$$date": "$1"}"#);
    let s = LONG.replace_all(&s, "$1");
    json5::from_str::<serde_json::Value>(&format!("[{s}]")).ok()?.as_array().cloned()
}

/// A filter the driver keeps as a non-empty document. Extended JSON such as {"$oid": …} or {"$numberLong": …}
/// becomes a scalar in the driver, which then refuses it; it must never count as a real filter here.
fn mongo_filter_doc(v: &serde_json::Value) -> bool {
    const SCALAR_KEYS: &[&str] = &[
        "$oid", "$date", "$numberlong", "$numberint", "$numberdouble", "$numberdecimal", "$binary", "$uuid", "$regularexpression",
        "$regex", "$timestamp", "$minkey", "$maxkey", "$undefined", "$symbol", "$code", "$dbpointer",
    ];
    v.as_object().is_some_and(|o| !o.is_empty() && !o.keys().any(|k| SCALAR_KEYS.contains(&k.to_lowercase().as_str())))
}

fn json_has_key(v: &serde_json::Value, key: &str) -> bool {
    match v {
        serde_json::Value::Object(o) => o.iter().any(|(k, v)| k == key || json_has_key(v, key)),
        serde_json::Value::Array(a) => a.iter().any(|v| json_has_key(v, key)),
        _ => false,
    }
}

/// Vector DB writes over MCP: add / upsert points, delete points by id (no collection changes, filters that may match everything, snapshots …)
fn rest_mcp_write_violation(sql: &str, kind: DbKind) -> Option<String> {
    let refuse = |why: &str| Some(format!("{why} — over MCP only adding points and deleting points by id are allowed; ask the user to run it in Qurry"));
    let (first, rest) = sql.trim().split_once('\n').unwrap_or((sql.trim(), ""));
    let mut parts = first.split_whitespace();
    let method = parts.next().unwrap_or("").to_uppercase();
    let raw = parts.next().unwrap_or("");
    let inline: String = parts.collect::<Vec<_>>().join(" ");
    if raw.contains(['#', '%', '\\', '?']) || raw.split('/').any(|s| s == "." || s == "..") {
        return refuse("not a plain request path");
    }
    let path = raw.trim_end_matches('/').to_lowercase();
    let seg: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    let body: serde_json::Value = json5::from_str(format!("{inline}\n{rest}").trim()).unwrap_or(serde_json::Value::Null);
    let ids = |k: &str| body.get(k).and_then(|v| v.as_array()).is_some_and(|a| !a.is_empty());
    static IDS_IN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\s*\w+\s+in\s*\[[^\]]+\]\s*$").unwrap());
    let ok = match kind {
        // PUT /collections/c/points (upsert), POST /collections/c/points/delete {points: [ids]}
        DbKind::Qdrant => matches!((method.as_str(), seg.as_slice()), ("PUT", ["collections", _, "points"])) || (method == "POST" && matches!(seg.as_slice(), ["collections", _, "points", "delete"]) && ids("points") && body.get("filter").is_none()),
        // POST …/collections/c/add | upsert | update, …/delete {ids: [...]} (no where)
        DbKind::Chroma => {
            method == "POST"
                && match seg.last() {
                    Some(&("add" | "upsert" | "update")) => true,
                    Some(&"delete") => ids("ids") && body.get("where").is_none() && body.get("where_document").is_none(),
                    _ => false,
                }
        }
        // POST /entities/insert | upsert, /entities/delete {filter: "id in [..]"}
        DbKind::Milvus => match seg.as_slice() {
            [.., "entities", "insert" | "upsert"] => true,
            [.., "entities", "delete"] => body.get("filter").and_then(|f| f.as_str()).is_some_and(|f| IDS_IN.is_match(f)),
            _ => false,
        },
        _ => false,
    };
    if ok { None } else { refuse(&format!("{method} {path}")) }
}

/// What MCP execute can do on Redis: reads and writes that change one or a few keys only (not scripts · config · replication · deletes · renames · range deletes)
/// Largest SETRANGE byte offset (SETBIT: bits) an MCP client may write at
const REDIS_MCP_MAX_OFFSET: u64 = 1 << 20;

pub fn redis_mcp_write_violation(line: &str) -> Option<String> {
    let args = redis_args(line);
    let cmd = args.first().map(|c| c.to_uppercase()).unwrap_or_default();
    let sub = args.get(1).map(|c| c.to_uppercase()).unwrap_or_default();
    const WRITES: &[&str] = &[
        "SET", "SETNX", "MSET", "MSETNX", "APPEND", "SETRANGE", "SETBIT", "INCR", "INCRBY", "INCRBYFLOAT", "DECR", "DECRBY", "GETSET",
        "HSET", "HSETNX", "HMSET", "HDEL", "HINCRBY", "HINCRBYFLOAT", "LPUSH", "RPUSH", "LPUSHX", "RPUSHX", "LSET", "LINSERT", "LPOP", "RPOP", "LREM",
        "SADD", "SREM", "SMOVE", "ZADD", "ZREM", "ZINCRBY", "XADD", "XDEL", "XACK", "PFADD", "GEOADD", "PERSIST",
        "JSON.SET", "JSON.NUMINCRBY", "JSON.ARRAPPEND", "JSON.ARRINSERT", "JSON.STRAPPEND", "JSON.TOGGLE",
    ];
    if crate::redis_cmd::is_read_command(&cmd, &sub) {
        return redis_strict_violation(&cmd, &args[1.min(args.len())..]);
    }
    if !WRITES.contains(&cmd.as_str()) {
        return Some(format!("{cmd} is not allowed over MCP — ask the user to run it in Qurry"));
    }
    // An expiry (even 1 ms), popping many elements, removing every match (LREM count 0) or trimming a stream amounts to deleting data
    let expiry = cmd == "SET" && args.iter().skip(3).any(|a| ["EX", "PX", "EXAT", "PXAT"].contains(&a.to_uppercase().as_str()));
    let many = matches!(cmd.as_str(), "LPOP" | "RPOP") && args.get(2).is_some_and(|n| n.parse::<i64>() != Ok(1));
    let every_match = cmd == "LREM" && args.get(2).is_none_or(|n| n.parse::<i64>().map_or(true, |n| n == 0));
    if expiry || many || every_match || (cmd == "XADD" && xadd_trims(&args[1..])) {
        return Some(format!("{cmd} with that option can delete data — refused over MCP; ask the user to run it in Qurry"));
    }
    // A far offset makes Redis allocate the whole value up to it (up to 512 MB per key)
    let limit = match cmd.as_str() {
        "SETRANGE" => Some(REDIS_MCP_MAX_OFFSET),
        "SETBIT" => Some(REDIS_MCP_MAX_OFFSET * 8),
        _ => None,
    };
    let far = limit.is_some_and(|max| args.get(2).is_none_or(|o| o.parse::<u64>().map_or(true, |o| o >= max)));
    far.then(|| format!("{cmd} offset must be below {} bytes over MCP", REDIS_MCP_MAX_OFFSET))
}

/// XADD key [NOMKSTREAM] [MAXLEN | MINID [= | ~] threshold] [LIMIT count] id field value …: whether it trims the stream.
/// Reads the options before the id as Redis does (in any order), so a field named MAXLEN after the id doesn't count
fn xadd_trims(args: &[String]) -> bool {
    let mut i = 1;
    while let Some(a) = args.get(i) {
        match a.to_uppercase().as_str() {
            "NOMKSTREAM" => i += 1,
            "LIMIT" => i += 2,
            "MAXLEN" | "MINID" => return true,
            _ => return false,
        }
    }
    false
}

/// A Redis write that takes elements out of a key: MCP counts the key's elements with `count` first and refuses it when `removes`
/// (distinct fields, members or entries, or how many it pops) would take every one — Redis then deletes the key (a stream stays, empty)
#[derive(Debug, PartialEq)]
pub struct RedisEmptyCheck {
    pub count: &'static str,
    pub key: Vec<u8>,
    pub removes: u64,
}

/// Whether a write redis_mcp_write_violation lets through needs a RedisEmptyCheck. cmd uppercased, args = the raw arguments after it
/// (bytes: members and keys that aren't UTF-8 must stay distinct, as Redis sees them)
pub fn redis_empty_check(cmd: &str, args: &[Vec<u8>]) -> Option<RedisEmptyCheck> {
    let key = args.first()?.clone();
    let distinct = |from: usize| args.get(from..).unwrap_or(&[]).iter().collect::<std::collections::HashSet<_>>().len() as u64;
    let num = |i: usize| args.get(i).and_then(|n| std::str::from_utf8(n).ok()).and_then(|n| n.parse::<i64>().ok());
    let (count, removes) = match cmd {
        "HDEL" => ("HLEN", distinct(1)),
        "SREM" => ("SCARD", distinct(1)),
        "ZREM" => ("ZCARD", distinct(1)),
        "XDEL" => ("XLEN", distinct(1)),
        "SMOVE" => ("SCARD", 1),
        "LPOP" | "RPOP" => ("LLEN", num(1).map_or(1, |n| n.unsigned_abs())),
        "LREM" => ("LLEN", num(1).map_or(0, |n| n.unsigned_abs())),
        _ => return None,
    };
    Some(RedisEmptyCheck { count, key, removes })
}

/// Writes MCP allows that would replace a key of another type whole (SET on a hash turns it into a string): the type the keys
/// must have when they exist, and their positions in the arguments. The other allowed writes fail with WRONGTYPE on another type.
/// cmd uppercased, args = arguments after it
pub fn redis_type_check(cmd: &str, args_len: usize) -> Option<(&'static str, Vec<usize>)> {
    match cmd {
        "SET" | "SETNX" | "GETSET" | "SETRANGE" | "APPEND" if args_len > 0 => Some(("string", vec![0])),
        "MSET" | "MSETNX" => Some(("string", (0..args_len).step_by(2).collect())),
        "JSON.SET" if args_len > 0 => Some(("ReJSON-RL", vec![0])),
        _ => None,
    }
}

/// Whether the statement doesn't change data (Production confirmation, Explain Analyse rollback, the Production log, and
/// counting "already committed changes" in script failure notes). A call to a side-effect function (dblink_exec, setval, nextval …) is not a read,
/// nor is SELECT … INTO (a new table in PostgreSQL · SQL Server, a file on the MySQL server, or variables).
/// Text with several statements (a selection run as one statement) is a read only if every statement is: `select 1; do $$ … $$` is not.
/// With a backslash the server's settings decide where strings end (MySQL NO_BACKSLASH_ESCAPES and ANSI_QUOTES,
/// PostgreSQL standard_conforming_strings), so the statement must be a read under every rule
pub fn is_read(sql: &str, kind: DbKind) -> bool {
    // Redis: one line = one command, read as redis_cmd::is_read_command reads it (the Terminal's command table agrees)
    if kind == DbKind::Redis {
        let lines = crate::sql::split_statements(sql, kind);
        return !lines.is_empty()
            && lines.iter().all(|&(a, b)| {
                let args = redis_args(&sql[a..b]);
                let up = |i: usize| args.get(i).map(|s| s.to_uppercase()).unwrap_or_default();
                !args.is_empty() && crate::redis_cmd::is_read_command(&up(0), &up(1))
            });
    }
    reads(sql, kind, side_effect_call)
}

/// Calls that only wait or read the server's files: a statement whose only side effects are these changes no data
fn waits_or_reads(name: &str) -> bool {
    ["sleep", "benchmark", "load_file", "pg_stat_file", "pg_logdir_ls"].contains(&name) || ["pg_sleep", "pg_read_", "pg_ls_"].iter().any(|p| name.starts_with(p))
}

/// Whether stopping a run of it may roll back a change (the quit question, #262): it isn't a read, not counting calls that only
/// wait or read files (select pg_sleep(60) changes nothing)
pub fn changes_data(sql: &str, kind: DbKind) -> bool {
    if kind == DbKind::Redis {
        return !is_read(sql, kind);
    }
    !reads(sql, kind, |w| side_effect_call(w) && !waits_or_reads(w))
}

/// is_read with `effect` saying which calls make a statement more than a read
fn reads(sql: &str, kind: DbKind, effect: fn(&str) -> bool) -> bool {
    let pieces = statements(sql, kind);
    // Each statement as the server splits them, and the whole text read at once (where another quote rule ends the strings)
    let read = |sc: Scan| read_one(sc, kind, effect);
    !pieces.is_empty() && pieces.iter().all(|p| every_reading(p, kind, read)) && every_reading(sql, kind, read)
}

/// The statements in the text as the server splits them, without the ones that are only comments
fn statements(sql: &str, kind: DbKind) -> Vec<&str> {
    crate::sql::split_statements(sql, kind).into_iter().map(|(a, b)| &sql[a..b]).filter(|p| !crate::sql::is_comment_only(p, kind)).collect()
}

fn read_one(sc: Scan, kind: DbKind, effect: fn(&str) -> bool) -> bool {
    let call = |i: usize| sc.toks.get(i + 1).is_some_and(|n| n.text == "(");
    // The first word of each statement in this reading: under another quote rule a `;` can end a string early and start one
    let mut firsts = vec![];
    let mut next = true;
    for t in &sc.toks {
        if !t.word && t.text == ";" {
            next = true;
        } else if next && t.word {
            firsts.push(t.text.as_str());
            next = false;
        }
    }
    // SQL Server also starts a statement without `;` (`select 1 exec purge`)
    let chained = kind == DbKind::Mssql && sc.toks.iter().position(|t| t.word).is_some_and(|fi| mssql_next_statement(&sc.toks, fi, MSSQL_HARMLESS_STATEMENT_WORDS).is_some());
    !firsts.is_empty()
        && !chained
        && firsts.iter().all(|w| READ_WORDS.contains(w))
        && !sc.toks.iter().enumerate().any(|(i, t)| {
            let w = t.text.as_str();
            t.word
                && (["insert", "update", "delete", "merge"].contains(&w)
                    || (!t.quoted && w == "into")
                    || (call(i) && (effect(w) || WRITE_FUNCS.contains(&w))))
        })
}

/// Whether a read locks the rows it returns: FOR UPDATE / FOR NO KEY UPDATE / FOR SHARE / FOR KEY SHARE, MySQL LOCK IN SHARE MODE.
/// Running it again (loading more after a reconnect) would take those locks again; under every quote reading, like is_read
pub fn locks_rows(sql: &str, kind: DbKind) -> bool {
    !every_reading(sql, kind, |sc| {
        let words: Vec<&str> = sc.toks.iter().filter(|t| t.word && !t.quoted).map(|t| t.text.as_str()).collect();
        !words.windows(2).any(|w| matches!(w, ["for", "update" | "share" | "no" | "key"] | ["lock", "in"]))
    })
}

/// Whether a SELECT only calls functions, with no FROM (`select app.set_tenant(42)`): what the function leaves for the rest of
/// the transaction can't be seen (a `set_config(…, true)` the next statement relies on), so Manual mode doesn't run it in a
/// transaction of its own (#267). Under every quote reading, like locks_rows
pub fn calls_only(sql: &str, kind: DbKind) -> bool {
    // Words before a parenthesis that aren't a function's name
    const SYNTAX: &[&str] = &["select", "distinct", "all", "and", "or", "not", "in", "is", "as", "when", "then", "else", "any", "some"];
    !every_reading(sql, kind, |sc| {
        let unquoted = |w: &str| sc.toks.iter().any(|t| t.word && !t.quoted && t.depth == 0 && t.text == w);
        let first = sc.toks.iter().find(|t| t.word).is_some_and(|t| !t.quoted && t.text == "select");
        let call = sc.toks.windows(2).any(|w| w[0].word && !SYNTAX.contains(&w[0].text.as_str()) && !w[1].word && w[1].text == "(");
        !(first && call && !unquoted("from"))
    })
}

/// Export Data's All rows runs the result's statement again to the end: only a plain read may (#241), as a result is read again on
/// reopen: no change, no side effect, no row lock
pub fn reruns_as_read(sql: &str, kind: DbKind) -> bool {
    is_read(sql, kind) && unsafe_statement(sql, kind).is_none() && !locks_rows(sql, kind)
}

/// Why All rows isn't offered (the GUI's ⓘ, the TUI's line, and core's refusal when it is asked anyway)
pub const RERUN_NOT_READ: &str = "All rows would run it again, and it isn't a plain read. Export the loaded rows, or run a SELECT.";

/// Why Loaded or Selection isn't offered (#243): the grid holds the start of some of their values only
pub const CUT_NOT_WHOLE: &str = "Some values are cut in the grid (text past Settings › Data grid's Long values, binary past 64 bytes): export All rows, which reads them whole.";

/// A binary value as the grid holds it when it is longer than 64 bytes: its start in hex, then … (db::pg_value, mysql::value)
pub fn cut_binary(s: &str) -> bool {
    s.strip_prefix("0x").and_then(|h| h.strip_suffix('…')).is_some_and(|h| h.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// `f` holds for the text under every way the server may read its quotes once there is a backslash (see is_read)
fn every_reading(sql: &str, kind: DbKind, f: impl Fn(Scan) -> bool) -> bool {
    let backslash = crate::sql::quotes_vary(sql, kind);
    let ansi = backslash && kind == DbKind::Mysql && sql.contains('"');
    f(scan(sql, kind)) && (!backslash || f(scan_as(sql, kind, Quotes::OtherBackslash))) && (!ansi || f(scan_as(sql, kind, Quotes::Ansi)))
}

/// Calls whose effect a ROLLBACK doesn't undo (a narrower question than SIDE_EFFECT_FUNCS: set_config, pg_advisory_xact_lock and
/// lo_import are undone; sleeping and reading files change nothing)
const ROLLBACK_SURVIVES: &[&str] = &[
    // PostgreSQL: sequences · other sessions · server files and config · other servers · session locks · WAL, statistics and replication
    "nextval", "setval", "pg_terminate_backend", "pg_cancel_backend", "pg_reload_conf", "pg_rotate_logfile", "pg_file_write", "lo_export",
    "dblink", "dblink_exec", "dblink_connect", "dblink_connect_u", "dblink_send_query", "pg_advisory_lock", "pg_try_advisory_lock",
    "pg_switch_wal", "pg_create_restore_point", "pg_promote", "pg_stat_reset", "pg_stat_reset_shared", "pg_stat_reset_single_table_counters",
    "pg_stat_reset_single_function_counters", "pg_stat_reset_slru", "pg_stat_reset_replication_slot", "pg_stat_reset_subscription_stats",
    "pg_drop_replication_slot", "pg_create_logical_replication_slot", "pg_create_physical_replication_slot", "pg_logical_emit_message",
    "pg_replication_origin_create", "pg_replication_origin_drop", "pg_replication_slot_advance",
    // run SQL given as a string (the name checks can't see inside it)
    "query_to_xml", "query_to_xmlschema", "query_to_xml_and_xmlschema", "ts_stat",
    // MySQL: session locks
    "get_lock", "release_lock", "release_all_locks",
];

/// ROLLBACK_SURVIVES and its families: every session-level advisory lock (the _shared ones too; the _xact_ ones end with the
/// transaction) and every statistics reset
fn rollback_survives(name: &str) -> bool {
    ROLLBACK_SURVIVES.contains(&name) || name.starts_with("pg_advisory_lock") || name.starts_with("pg_try_advisory_lock") || resets_statistics(name)
}

/// Whether rolling back the transaction Explain Analyse wraps a write in undoes all it did. Not for calls whose effects live outside
/// the transaction (nextval and setval, dblink_exec, server files, advisory locks, other sessions …) nor SELECT … INTO OUTFILE / DUMPFILE:
/// the GUI and the TUI ask before running those and say afterwards that the rollback didn't undo them. Nor for text with several
/// statements (a selection run as one statement): only the first is explained, and a COMMIT or a MySQL DDL among the others ends the transaction
pub fn rollback_undoes(sql: &str, kind: DbKind) -> bool {
    statements(sql, kind).len() <= 1
        && every_reading(sql, kind, |sc| {
            let call = |i: usize| sc.toks.get(i + 1).is_some_and(|n| n.text == "(");
            !sc.toks.iter().enumerate().any(|(i, t)| t.word && call(i) && rollback_survives(&t.text))
                && !sc.toks.windows(2).any(|w| w[0].word && !w[0].quoted && w[0].text == "into" && w[1].word && !w[1].quoted && ["outfile", "dumpfile"].contains(&w[1].text.as_str()))
        })
}

/// Explain Analyse of a write a rollback can't undo (rollback_undoes): why the GUI and the TUI ask first
const ANALYZE_UNDONE_ASK: &str =
    "a rollback can't undo what it does outside the transaction: sequence values, other servers, files, locks, or a COMMIT · MySQL DDL among several statements";
/// What a trigger or function may do that a rollback doesn't undo (their bodies can't be checked by name)
const FUNCTION_EFFECTS: &str = "sequence values, other servers, files, locks";

/// Why Explain Analyse should ask before it runs `sql` (it really runs the statement), or None to run it without asking.
/// PostgreSQL · MySQL run it in a transaction they roll back, reads too: they ask for a statement the rollback doesn't fully undo
/// by what it names (rollback_undoes), and for an UPDATE / DELETE without WHERE (it locks every row until the rollback, and a MySQL
/// MyISAM or MEMORY table keeps the change). What a user-defined function does outside the transaction can't be seen by its name,
/// so that isn't asked (docs/safety.md says so). Other kinds aren't wrapped (drivers may not support transactions), so they ask
/// for every write. GUI and TUI ask with these words
pub fn explain_analyze_ask(sql: &str, kind: DbKind) -> Option<String> {
    let read = is_read(sql, kind);
    if !matches!(kind, DbKind::Postgres | DbKind::Mysql) {
        return (!read).then(|| unsafe_statement(sql, kind).unwrap_or_else(|| "it changes data".into()));
    }
    if !read && !rollback_undoes(sql, kind) {
        return Some(ANALYZE_UNDONE_ASK.into());
    }
    let my = if kind == DbKind::Mysql { "; a MyISAM or MEMORY table keeps the change" } else { "" };
    unsafe_statement(sql, kind).filter(|_| !read).map(|why| format!("{why}, holding their locks until the rollback undoes it{my}"))
}

/// What Output says after Explain Analyse ran `sql` in the transaction it rolled back (PostgreSQL · MySQL), as the words after
/// "Explain Analyse ": (warn, text). None for a read (nothing to say)
pub fn explain_analyze_note(sql: &str, kind: DbKind) -> Option<(bool, String)> {
    const RAN: &str = "ran the statement in a transaction and rolled it back";
    if is_read(sql, kind) {
        return None;
    }
    Some(match rollback_undoes(sql, kind) {
        false => (true, format!("{RAN}, but what it did outside the transaction stays ({FUNCTION_EFFECTS}, or a COMMIT · MySQL DDL among several statements)")),
        // A trigger, or a function the statement calls, can still reach outside the transaction: no name check sees inside them
        true => (false, format!("{RAN}: its table changes were undone, but not what a trigger or function did outside the transaction ({FUNCTION_EFFECTS})")),
    })
}

/// Whether the statement changes structure (the explorer tree is reloaded after running). Skips leading comments
pub fn is_ddl(sql: &str, kind: DbKind) -> bool {
    if kind == DbKind::Redis {
        return false;
    }
    let sc = scan(sql, kind);
    let first = sc.toks.iter().find(|t| t.word).map(|t| t.text.as_str()).unwrap_or("");
    ["create", "alter", "drop", "truncate", "comment", "rename", "grant", "revoke"].contains(&first)
}

#[cfg(test)]
mod tests {

    #[test]
    fn ddl_statements() {
        let pg = |q: &str| is_ddl(q, DbKind::Postgres);
        assert!(pg("ALTER TABLE users ADD COLUMN email text"));
        assert!(pg("-- add_column: users.email\nALTER TABLE users ADD COLUMN email text"));
        assert!(pg("/* x */ create index i on t(a)"));
        assert!(pg("drop table t"));
        assert!(!pg("select 1"));
        assert!(!pg("update t set a = 1 where id = 2"));
        assert!(!pg("with x as (select 1) select * from x"));
        assert!(is_ddl("RENAME TABLE a TO b", DbKind::Mysql));
        assert!(!is_ddl("DEL key", DbKind::Redis));
    }

    /// PROD safeguard: query counting rows to change. Simple UPDATE / DELETE only (None otherwise)
    #[test]
    fn impact_count_queries() {
        let pg = |q: &str| impact_count_sql(q, DbKind::Postgres);
        assert_eq!(pg("UPDATE orders SET status = 'paid' WHERE id = 42;").as_deref(), Some("SELECT count(*) FROM orders WHERE id = 42"));
        assert_eq!(pg("update public.\"Order Items\" o set qty = qty + 1 where o.qty < 0 returning *").as_deref(), Some("SELECT count(*) FROM public.\"Order Items\" o WHERE o.qty < 0"));
        assert_eq!(pg("DELETE FROM logs.user_activity_log WHERE ts < now() - interval '30 days'").as_deref(), Some("SELECT count(*) FROM logs.user_activity_log WHERE ts < now() - interval '30 days'"));
        assert_eq!(pg("delete from t").as_deref(), Some("SELECT count(*) FROM t"));
        assert_eq!(pg("delete from t returning id").as_deref(), Some("SELECT count(*) FROM t"));
        // Keywords inside parens · strings in the condition stay as is
        assert_eq!(pg("update t set a = 'where' where b in (select x from y where z) -- c").as_deref(), Some("SELECT count(*) FROM t WHERE b in (select x from y where z)"));
        // Not countable
        assert_eq!(pg("UPDATE t SET a = s.a FROM s WHERE t.id = s.id"), None);
        assert_eq!(pg("DELETE FROM t USING s WHERE t.id = s.id"), None);
        assert_eq!(pg("WITH x AS (SELECT 1) DELETE FROM t"), None);
        assert_eq!(pg("select 1"), None);
        assert_eq!(pg("insert into t values (1)"), None);
        let my = |q: &str| impact_count_sql(q, DbKind::Mysql);
        assert_eq!(my("UPDATE `order` SET a = 1 WHERE b = 2").as_deref(), Some("SELECT count(*) FROM `order` WHERE b = 2"));
        assert_eq!(my("DELETE FROM t WHERE a = 1 ORDER BY id LIMIT 10"), None);
        assert_eq!(my("UPDATE a JOIN b ON a.id = b.id SET a.x = 1"), None);
        assert_eq!(my("UPDATE a, b SET a.x = b.x WHERE a.id = b.id"), None);
    }

    /// Shape used for undo SQL: table name (without alias) · changed columns
    #[test]
    fn simple_dml_shape() {
        let d = simple_dml("update public.\"Order Items\" o set qty = qty + 1, o.\"Note\" = 'x', (a, B) = (1, 2) where o.qty < 0", DbKind::Postgres).unwrap();
        assert_eq!(d.table, "public.\"Order Items\"");
        assert_eq!(d.from, "public.\"Order Items\" o");
        assert_eq!(d.cond.as_deref(), Some("o.qty < 0"));
        assert_eq!(d.set_cols, vec!["qty", "Note", "a", "b"]);
        assert!(!d.delete);
        let d = simple_dml("DELETE FROM `Shop`.`Order` WHERE id = 1", DbKind::Mysql).unwrap();
        assert!(d.delete && d.set_cols.is_empty());
        assert_eq!(d.table, "`Shop`.`Order`");
        assert_eq!(simple_dml("update t set a = (select max(x) from y where z = 1), b = 2", DbKind::Postgres).unwrap().set_cols, vec!["a", "b"]);
    }
    use super::*;
    use DbKind::{Chroma, Milvus, Mongodb, Mysql, Postgres, Qdrant};

    /// The MongoDB driver reads commands with Unicode \w \s (drivers/mongodb): the guard must too, or it stops warning about
    /// commands the driver runs. Fails if shared's regex loses Unicode classes or case folding (regex-lite, a feature cut)
    #[test]
    fn regex_stays_unicode() {
        assert!(regex::Regex::new(r"^\w+$").unwrap().is_match("users_한"));
        assert!(regex::Regex::new(r"^\s$").unwrap().is_match("\u{3000}"));
        assert!(regex::Regex::new(r"(?i)^like$").unwrap().is_match("li\u{212A}e")); // Kelvin sign folds to k
        for q in ["db.users_한.deleteMany({})", "db.getCollection(\u{3000}\"users\").deleteMany({})", "db.getCollection(\u{a0}\"users\").updateMany({}, {$set: {a: 1}})"] {
            assert!(unsafe_statement(q, Mongodb).is_some_and(|w| w.contains("empty filter")), "{q:?}");
        }
        assert_eq!(mcp_execute_violation("db.users_한.deleteMany({a: 1})", Mongodb), None);
        assert_eq!(unsafe_statement("db.users.deleteMany({_id: ObjectId(\u{3000}\"5f1d7f0b2c3e4a5b6c7d8e9f\")})", Mongodb), None);
        // Value hints on non-ASCII columns
        assert!(crate::complete::context("select * from t where 상태 = '", false).is_some());
    }

    #[test]
    fn read_only_rest_and_mongo() {
        let ok = |s: &str, k| read_only_violation(s, k, false).is_none();
        assert!(ok("GET /collections", Qdrant));
        assert!(ok("POST /collections/x/points/search\n{vector: [1]}", Qdrant));
        assert!(ok("POST /collections/x/points/search/batch\n{}", Qdrant));
        assert!(ok("POST /entities/query\n{collectionName: 'x'}", Milvus));
        assert!(ok("SELECT * FROM qdrant.x", Qdrant));
        assert!(!ok("PUT /collections/x/points\n{points: []}", Qdrant));
        assert!(!ok("POST /collections/x/points/delete\n{}", Qdrant));
        assert!(!ok("DELETE /collections/x", Chroma));
        assert!(!ok("POST /collections/x/add\n{}", Chroma));
        assert!(!ok("POST /entities/insert\n{}", Milvus));
        assert!(!ok("GET /collections\nDELETE /collections/x", Qdrant));
        assert!(ok("db.users.find({age: {$gt: 1}}).sort({age: -1}).limit(5)", Mongodb));
        assert!(ok("db.users.aggregate([{$group: {_id: null}}])", Mongodb));
        assert!(ok("SELECT * FROM shop.users", Mongodb));
        assert!(!ok("db.users.aggregate([{$out: 'x'}])", Mongodb));
        assert!(!ok("db.users.deleteMany({})", Mongodb));
        assert!(!ok("db.users.find({}); db.users.drop()", Mongodb));
        assert!(!ok("{\"dropDatabase\": 1}", Mongodb));
    }

    #[test]
    fn read_only_blocks_known_bypasses() {
        let bad = |s: &str, k| read_only_violation(s, k, true).is_some();
        // MySQL forms that actually got through
        assert!(bad("select 1 --1; COMMIT; DELETE FROM t WHERE id=1", Mysql));
        assert!(bad("/*! COMMIT; DELETE FROM t; */ select 1", Mysql));
        assert!(bad("select /*!50000 1 */", Mysql));
        assert!(bad("select * from t into outfile '/tmp/x'", Mysql));
        assert!(bad("select load_file('/etc/passwd')", Mysql));
        assert!(bad("select 1; delete from t", Postgres));
        assert!(bad("delete from t", Postgres));
        assert!(bad("/* /* */ select */ delete from t", Postgres));
        assert!(bad("select pg_terminate_backend(123)", Postgres));
        assert!(bad("select pg_catalog.pg_read_file('/etc/passwd')", Postgres));
        assert!(bad("select set_config('transaction_read_only','off',true)", Postgres));
        assert!(bad("set default_transaction_read_only = off", Postgres));
        // Words inside strings · comments don't matter
        assert!(!bad("select 'pg_terminate_backend(1); delete'", Postgres));
        assert!(!bad("select $$; delete from t; $$", Postgres));
        assert!(!bad("select 1 -- x; delete", Mysql));
        assert!(!bad("with a as (select 1) select * from a", Postgres));
        assert!(!bad("explain select 1", Postgres));
        assert!(!bad("show tables", Mysql));
    }

    /// Bypasses found in the security review (2026-10)
    #[test]
    fn read_only_blocks_review_findings() {
        let bad = |s: &str, k| read_only_violation(s, k, true).is_some();
        // MariaDB executable comment /*M! … */ too, like /*! … */
        assert!(bad("select 1 /*M!100000 into outfile '/tmp/x' */", Mysql));
        assert!(bad("/*M! commit; delete from t */ select 1", Mysql));
        // \ inside MySQL backticks is not an escape: the server sees two statements
        assert!(bad("select 1 as `a\\`, 1 as `b`; delete from t; -- `", Mysql));
        // Writes inside a CTE (the first word alone is with)
        assert!(bad("with d as (delete from t returning *) select * from d", Postgres));
        // Read-only Data Sources (non-strict) also block turning off read-only via set_config
        let ds = |s: &str| read_only_violation(s, Postgres, false).is_some();
        assert!(ds("select set_config('default_transaction_read_only','off',false)"));
        assert!(ds("select pg_catalog.set_config('transaction_read_only', 'off', true)"));
        assert!(ds("with d as (update t set a = 1 returning *) select * from d"));
        // Admin functions that work even in a read-only transaction (MCP)
        assert!(bad("select pg_stat_reset()", Postgres));
        assert!(bad("select pg_drop_replication_slot('s')", Postgres));
        assert!(bad("select pg_logical_emit_message(true, 'p', 'x')", Postgres));
        // Reads pass as is
        assert!(!ds("select * from t for update"));
        assert!(!ds("select * from t for no key update"));
        assert!(!ds("select \"delete\" from t"));
        assert!(!bad("select `update` from t", Mysql));
    }

    /// MCP refuses every read that locks rows, on every kind (#261: MySQL lets FOR SHARE into a READ ONLY transaction); a read-only
    /// Data Source's console keeps them (the person's own transaction)
    #[test]
    fn mcp_refuses_locking_reads() {
        use DbKind::{Mssql, Oracle};
        let why = |s: &str, k| read_only_violation(s, k, true);
        for (s, k) in [
            ("select * from events for share", Mysql),
            ("select * from events FOR  SHARE", Mysql),
            ("select * from events for share of events", Mysql),
            ("select * from events for share nowait", Mysql),
            ("select * from events for share skip locked", Mysql),
            ("select * from events lock in share mode", Mysql),
            ("select * from events LOCK\n IN /* x */ SHARE MODE", Mysql),
            ("select * from events for update", Mysql),
            ("select * from events for update skip locked", Mysql),
            ("explain analyze select * from events for share", Mysql),
            ("with x as (select 1) select * from events, x for share", Mysql),
            ("select * from (select * from events for share) e", Mysql),
            ("select * from events for update", Postgres),
            ("select * from events for update nowait", Postgres),
            ("select * from events for no key update", Postgres),
            ("select * from events for share", Postgres),
            ("select * from events for key share", Postgres),
            ("select * from events for key share of events skip locked", Postgres),
            ("table events for update", Postgres),
            ("select * from events for update", Oracle),
            ("select * from events with (updlock, holdlock)", Mssql),
            ("select * from events with (XLOCK)", Mssql),
            ("select * from events with (tablockx)", Mssql),
        ] {
            let w = why(s, k).unwrap_or_else(|| panic!("{s} passed"));
            assert!(w.contains("lock"), "{s}: {w}");
        }
        // Hidden in an executable comment: the comment itself is refused
        assert!(why("select * from events /*! for share */", Mysql).unwrap().contains("executable comments"));
        assert!(why("select * from events /*!80000 lock in share mode */", Mysql).is_some());
        // A backslash: the clause outside a string under another quote rule counts
        assert!(why(r"select 'a\' for share -- '", Mysql).is_some());
        // The words alone lock nothing: in a string, a comment, a quoted name, another clause
        for (s, k) in [
            ("select 'for share', `for`, `share` from events -- for update", Mysql),
            ("select * from events /* lock in share mode */", Mysql),
            ("select \"for\", \"update\" from events", Postgres),
            ("select substring(note for 3) from events", Postgres),
            ("select * from events with (nolock)", Mssql),
        ] {
            assert_eq!(why(s, k), None, "{s}");
        }
        // Not MCP: a read-only Data Source runs them, as before
        for s in ["select * from events for share", "select * from events for update", "select * from events lock in share mode"] {
            assert_eq!(read_only_violation(s, Mysql, false), None, "{s}");
        }
    }

    /// The hints that lift the time limit or set a session variable for the statement (#261); other hints stay
    #[test]
    fn mcp_refuses_the_hints_that_lift_its_limits() {
        let why = |s: &str| read_only_violation(s, Mysql, true);
        for s in [
            "select /*+ MAX_EXECUTION_TIME(90000) */ count(*) from events",
            "select /*+ max_execution_time(0) */ 1",
            "select /*+BKA(t1) Max_Execution_Time (600000) */ 1",
            "select /*+ SET_VAR(max_execution_time = 0) */ 1",
            "select /*+ set_var(join_buffer_size = 4294967295) */ 1",
            "explain analyze select /*+ MAX_EXECUTION_TIME(600000) */ 1",
            "with x as (select /*+ MAX_EXECUTION_TIME(600000) */ 1) select * from x",
            r"select 'a\' /*+ MAX_EXECUTION_TIME(600000) */ -- '",
        ] {
            assert!(why(s).is_some_and(|w| w.contains("MAX_EXECUTION_TIME")), "{s}: {:?}", why(s));
        }
        for s in [
            "select /*+ NO_INDEX_MERGE(t) */ 1",
            "select /*+ BKA(t1) NO_BKA(t2) */ 1",
            "select /* max_execution_time */ 1",
            "select '/*+ MAX_EXECUTION_TIME(1) */'",
            "select max_execution_time from t -- /*+ set_var */",
        ] {
            assert_eq!(why(s), None, "{s}");
        }
        // MariaDB lifts its max_statement_time for one statement with SET STATEMENT … FOR (#271): MCP runs no SET, in a comment
        // only MariaDB runs neither
        for s in ["SET STATEMENT max_statement_time = 0 FOR select 1", "set statement max_statement_time=600 for select count(*) from events", "/*M!100108 SET STATEMENT max_statement_time = 0 FOR */ select 1"] {
            assert!(why(s).is_some(), "{s}");
        }
        // A read-only Data Source's console takes the hint (its statements have no limit of Qurry's)
        assert_eq!(read_only_violation("select /*+ MAX_EXECUTION_TIME(90000) */ 1", Mysql, false), None);
        // PostgreSQL has no such hints: a comment
        assert_eq!(read_only_violation("select /*+ MAX_EXECUTION_TIME(90000) */ 1", Postgres, true), None);
    }

    /// The functions MCP refuses, by name and by family (#265), however the name is written
    #[test]
    fn mcp_refuses_side_effect_functions_by_family() {
        let why = |s: &str, k| read_only_violation(s, k, true);
        let pg = [
            // advisory locks: session and transaction, exclusive and shared, waiting and trying, and their unlocks
            "pg_advisory_lock", "pg_advisory_lock_shared", "pg_try_advisory_lock", "pg_try_advisory_lock_shared", "pg_advisory_xact_lock",
            "pg_advisory_xact_lock_shared", "pg_try_advisory_xact_lock", "pg_try_advisory_xact_lock_shared", "pg_advisory_unlock",
            "pg_advisory_unlock_shared", "pg_advisory_unlock_all",
            // statistics resets, the extensions' too
            "pg_stat_reset", "pg_stat_reset_shared", "pg_stat_reset_slru", "pg_stat_reset_single_table_counters",
            "pg_stat_reset_single_function_counters", "pg_stat_reset_replication_slot", "pg_stat_reset_subscription_stats",
            "pg_stat_reset_backend_stats", "pg_stat_statements_reset", "pg_stat_kcache_reset", "pg_stat_monitor_reset", "pg_qualstats_reset",
            "pg_wait_sampling_reset_profile",
            // other sessions · config, logs, WAL, backups, promotion
            "pg_terminate_backend", "pg_cancel_backend", "pg_reload_conf", "pg_rotate_logfile", "pg_logfile_rotate", "pg_switch_wal",
            "pg_switch_xlog", "pg_create_restore_point", "pg_promote", "pg_wal_replay_pause", "pg_wal_replay_resume", "pg_backup_start",
            "pg_backup_stop", "pg_start_backup", "pg_stop_backup", "pg_export_snapshot", "pg_log_backend_memory_contexts", "pg_log_standby_snapshot",
            // replication slots and origins, logical decoding
            "pg_create_logical_replication_slot", "pg_create_physical_replication_slot", "pg_drop_replication_slot",
            "pg_copy_logical_replication_slot", "pg_copy_physical_replication_slot", "pg_replication_slot_advance", "pg_sync_replication_slots",
            "pg_replication_origin_create", "pg_replication_origin_drop", "pg_replication_origin_advance", "pg_replication_origin_session_setup",
            "pg_replication_origin_session_reset", "pg_logical_emit_message", "pg_logical_slot_get_changes", "pg_logical_slot_peek_changes",
            "pg_logical_slot_get_binary_changes",
            // large objects
            "lo_import", "lo_export", "lo_unlink", "lo_put", "lo_create", "lo_creat", "lo_from_bytea", "lowrite", "lo_truncate", "lo_truncate64",
            // server files
            "pg_read_file", "pg_read_binary_file", "pg_ls_dir", "pg_ls_logdir", "pg_ls_waldir", "pg_ls_tmpdir", "pg_ls_archive_statusdir",
            "pg_ls_logicalsnapdir", "pg_ls_replslotdir", "pg_stat_file", "pg_logdir_ls", "pg_file_write", "pg_file_rename", "pg_file_unlink",
            "pg_file_sync",
            // other servers · messages · sequences · settings · transaction ids · delays
            "dblink", "dblink_exec", "dblink_connect", "dblink_connect_u", "dblink_send_query", "dblink_open", "dblink_fetch", "dblink_disconnect",
            "pg_notify", "nextval", "setval", "set_config", "txid_current", "pg_current_xact_id", "pg_sleep", "pg_sleep_for", "pg_sleep_until",
            // SQL given as a string
            "query_to_xml", "query_to_xmlschema", "query_to_xml_and_xmlschema", "cursor_to_xml", "cursor_to_xmlschema", "ts_stat", "ts_rewrite",
            "xpath_table", "crosstab", "crosstab2", "connectby", "pg_prewarm",
        ];
        for f in pg {
            let refused = |s: String| assert!(why(&s, Postgres).is_some_and(|w| w.contains(&format!("{f}()"))), "{s}: {:?}", why(&s, Postgres));
            refused(format!("select {f}(4242)"));
            refused(format!("SELECT {}(4242)", f.to_uppercase()));
            refused(format!("select {f} (4242)"));
            refused(format!("select {f}\n\t(4242)"));
            refused(format!("select {f}/* c */(4242) -- x"));
            refused(format!("select pg_catalog.{f}(4242)"));
            refused(format!("select pg_catalog . {f} (4242)"));
            refused(format!("select \"pg_catalog\".\"{f}\"(4242)"));
            refused(format!("select \"{f}\"(4242)"));
            refused(format!("select * from {f}(4242) as t"));
            refused(format!("with x as (select {f}(4242)) select * from x"));
            refused(format!("explain analyze select {f}(4242)"));
            refused(format!("select 1 where exists (select {f}(4242))"));
            // The name alone is no call: a column, a string, a comment, a dollar quote
            for s in [format!("select {f} from t"), format!("select '{f}(1)'"), format!("select 1 /* {f}(1) */"), format!("select $${f}(1)$$"), format!("select 1 -- {f}(1)")] {
                assert_eq!(why(&s, Postgres), None, "{s}");
            }
        }
        let my = [
            "get_lock", "release_lock", "release_all_locks", "sleep", "benchmark", "load_file", "master_pos_wait", "source_pos_wait",
            "wait_for_executed_gtid_set", "wait_until_sql_thread_after_gtids", "master_gtid_wait", "sys_exec", "sys_eval", "nextval", "setval",
        ];
        for f in my {
            let refused = |s: String| assert!(why(&s, Mysql).is_some_and(|w| w.contains(&format!("{f}()"))), "{s}: {:?}", why(&s, Mysql));
            refused(format!("select {f}('a', 1)"));
            refused(format!("SELECT {}('a', 1)", f.to_uppercase()));
            refused(format!("select {f} ('a', 1)"));
            refused(format!("select {f}/* c */('a', 1) # x"));
            refused(format!("select `{f}`('a', 1)"));
            refused(format!("select mysql.{f}('a', 1)"));
            refused(format!("select 1 from dual where {f}('a', 1) = 1"));
            // A backslash: the call outside a string when the server runs with NO_BACKSLASH_ESCAPES
            refused(format!(r"select 'a\', {f}('x', 1) -- '"));
            for s in [format!("select {f} from t"), format!("select '{f}(1)'"), format!("select 1 /* {f}(1) */"), format!("select `{f}` from t")] {
                assert_eq!(why(&s, Mysql), None, "{s}");
            }
            // In an executable comment: the comment is refused
            assert!(why(&format!("select /*! {f}('a', 1) */"), Mysql).is_some(), "{f}");
        }
        // A PostgreSQL call outside a string under standard_conforming_strings = off (MCP sets it on; the check doesn't count on it)
        assert!(why(r"select 'a\', pg_advisory_lock_shared(1) -- '", Postgres).is_some());
        // Reads next to the families stay: lock and slot views, sizes, the current snapshot and lsn, sequence reads, reading a large object
        for s in [
            "select * from pg_locks where locktype = 'advisory'",
            "select * from pg_replication_slots",
            "select * from pg_stat_statements",
            "select * from pg_stat_activity",
            "select pg_stat_get_numscans(1), pg_stat_get_backend_pid(1)",
            "select pg_database_size('shop'), pg_total_relation_size('events'), pg_relation_size('events')",
            "select pg_current_wal_lsn(), pg_is_in_recovery(), pg_backend_pid(), pg_current_snapshot()",
            "select txid_current_if_assigned(), pg_current_xact_id_if_assigned(), txid_current_snapshot()",
            "select currval('s'), lastval()",
            "select lo_get(16400), loread(0, 10)",
            "select pg_get_viewdef('v'), pg_get_indexdef(1), pg_table_is_visible(1)",
            "select pg_size_pretty(1), pg_typeof(1), pg_column_size(1)",
        ] {
            assert_eq!(why(s, Postgres), None, "{s}");
        }
        for s in ["select is_free_lock('a'), is_used_lock('a')", "select connection_id(), database(), version(), now()", "show processlist", "select * from performance_schema.data_locks"] {
            assert_eq!(why(s, Mysql), None, "{s}");
        }
    }

    /// What would stay on the pooled connection after the rollback, or change a sequence (#265)
    #[test]
    fn mcp_refuses_session_state_and_sequences() {
        use DbKind::Mssql;
        let why = |s: &str, k| read_only_violation(s, k, true);
        for s in ["select @v := 1", "select @v:=id from events", "select 1 into @v", "select id from events limit 1 into @a", "select id into @a from events limit 1", r"select 'a\', @v := 1 -- '"] {
            assert!(why(s, Mysql).is_some_and(|w| w.contains("variable")), "{s}: {:?}", why(s, Mysql));
        }
        assert!(why("select * from events into outfile '/tmp/x'", Mysql).is_some());
        assert!(why("select * from events into dumpfile '/tmp/x'", Mysql).is_some());
        assert!(why("set @v = 1", Mysql).unwrap().contains("'set' statements"));
        // Reading a variable, a JSON path with a colon, a named argument on PostgreSQL
        for (s, k) in [("select @v, @@max_execution_time", Mysql), ("select `into` from events", Mysql), ("select a::int, f(x := 1) from t", Postgres)] {
            assert_eq!(why(s, k), None, "{s}");
        }
        for (s, k) in [("select next value for seq", Mysql), ("select NEXT VALUE FOR dbo.seq", Mssql)] {
            assert!(why(s, k).is_some_and(|w| w.contains("NEXT VALUE FOR")), "{s}");
        }
        assert_eq!(why("select next, value from t", Mysql), None);
    }

    /// The families count wherever a statement is asked what it is: Production asks before them (is_read), MCP execute refuses them,
    /// and Explain Analyse knows the rollback leaves a session's shared advisory lock and a statistics reset
    #[test]
    fn side_effect_families_in_the_other_checks() {
        for s in ["select pg_advisory_lock_shared(1)", "select pg_try_advisory_lock_shared(1)", "select pg_stat_statements_reset()", "select pg_catalog.pg_advisory_unlock_all()"] {
            assert!(!is_read(s, Postgres), "{s}");
        }
        assert!(is_read("select * from pg_locks", Postgres));
        assert!(mcp_execute_violation("insert into t select pg_advisory_lock_shared(1)", Postgres).is_some());
        assert!(mcp_execute_violation("update t set a = pg_stat_statements_reset()::text where id = 1", Postgres).is_some());
        assert!(mcp_execute_violation("insert into t values (nextval('s'))", Postgres).is_none());
        for s in ["insert into t select pg_advisory_lock_shared(1)", "insert into t select pg_try_advisory_lock_shared(1)", "insert into t select pg_stat_statements_reset()"] {
            assert!(!rollback_undoes(s, Postgres), "{s}");
        }
        for s in ["insert into t select pg_advisory_xact_lock_shared(1)", "insert into t select pg_try_advisory_xact_lock(1)"] {
            assert!(rollback_undoes(s, Postgres), "{s}");
        }
    }

    /// Driver DBs and lexer edge cases (2026-10 review, round 2)
    #[test]
    fn read_only_plugin_and_lexer_edges() {
        use DbKind::{Clickhouse, Duckdb, Mssql};
        let bad = |s: &str, k| read_only_violation(s, k, true).is_some();
        let ds = |s: &str, k| read_only_violation(s, k, false).is_some();
        // SQL Server: statements chained without ; · SELECT INTO · external reads
        assert!(bad("SELECT 1 DROP TABLE dbo.orders", Mssql));
        assert!(ds("SELECT 1 EXEC xp_cmdshell 'whoami'", Mssql));
        assert!(ds("select 1\nexec('drop table t')", Mssql));
        assert!(ds("SELECT * INTO dbo.x FROM dbo.y", Mssql));
        assert!(ds("SELECT * FROM OPENROWSET('SQLNCLI', 'Server=x;', 'select 1')", Mssql));
        assert!(!ds("SELECT name, create_date FROM sys.tables WHERE name <> 'drop'", Mssql));
        assert!(!ds("SELECT [drop], [use] FROM dbo.t", Mssql));
        assert!(!ds("SELECT TOP 10 * FROM dbo.t ORDER BY id", Mssql));
        // REST: Milvus uses POST regardless of method, # · % · .. in the path
        assert!(bad("GET /collections/drop\n{\"collectionName\": \"prod\"}", Milvus));
        assert!(bad("GET /entities/delete\n{}", Milvus));
        assert!(!bad("POST /collections/list\n{}", Milvus));
        assert!(!bad("POST /entities/search\n{}", Milvus));
        assert!(bad("POST /collections/prod/points/delete#/search\n{}", Qdrant));
        assert!(bad("POST /api/v1/collections/x/delete#/query\n{}", Chroma));
        assert!(bad("POST /collections/x/points/delete%2F..%2Fsearch\n{}", Qdrant));
        assert!(bad("POST /collections/x/points/delete/../search\n{}", Qdrant));
        assert!(!bad("POST /collections/x/points/search?timeout=5 {\"limit\": 3}", Qdrant));
        // MongoDB: $out / $merge hidden with JSON5 escapes
        assert!(bad("db.users.aggregate([{\"\\u0024out\": \"users\"}])", Mongodb));
        assert!(bad("db.users.aggregate([{'\\x24merge': {into: 'x'}}])", Mongodb));
        assert!(bad("db.users.aggregate([{$o\\u0075t: 'users'}])", Mongodb));
        assert!(bad("db.users.aggregate([{$facet: {a: [{$merge: 'x'}]}}])", Mongodb));
        assert!(bad("db.users.find({$expr: {$function: {body: 'x', args: [], lang: 'js'}}})", Mongodb));
        assert!(!bad("db.users.find({name: {$regex: '\\\\d+'}})", Mongodb));
        // PostgreSQL: e' at the end of a word is not an E-string (so the next token isn't hidden)
        assert!(bad("select name'\\', pg_terminate_backend(pid) from pg_stat_activity --'", Postgres));
        assert!(ds("select name'\\', set_config('default_transaction_read_only','off',false) --'", Postgres));
        assert!(bad("select é'\\'; delete from t; --'", Postgres));
        assert!(!bad("select E'it\\'s', 1", Postgres));
        // PostgreSQL: U& names · changing string interpretation · SELECT INTO
        assert!(ds("SET U&\"default_transaction_read\\005fonly\" = off", Postgres));
        assert!(ds("set standard_conforming_strings = off", Postgres));
        assert!(bad("select u&'\\0041', 1", Postgres) && bad("SELECT U&\"x\" FROM t", Postgres) && bad("select 1 from t where U&'a' = 'a'", Postgres));
        for s in ["SELECT u&4 FROM t", "select u & 4, u&b from t", "show standard_conforming_strings", "SHOW backslash_quote", "select '--U&''x'''"] {
            assert!(!bad(s, Postgres) && !ds(s, Postgres), "{s}");
        }
        assert!(ds("reset standard_conforming_strings", Postgres) && ds("set session backslash_quote = on", Postgres));
        assert!(ds("select * into t2 from t", Postgres));
        assert!(!ds("select 'into', \"into\" from t", Postgres));
        // DuckDB · ClickHouse (MCP): reading files · other servers
        assert!(bad("SELECT * FROM read_text('/Users/x/.ssh/id_rsa')", Duckdb));
        assert!(bad("select getenv('HOME')", Duckdb));
        assert!(bad("SELECT * FROM url('http://169.254.169.254/', 'RawBLOB', 'x String')", Clickhouse));
        assert!(bad("select * from file('/etc/passwd', 'LineAsString')", Clickhouse));
        assert!(!bad("SELECT count() FROM system.tables", Clickhouse));
        assert!(!ds("SELECT * FROM read_csv('local.csv')", Duckdb), "the user's own read-only data source may read local files");
    }

    /// Bypasses found in re-review (2026-10 review, round 3)
    #[test]
    fn read_only_quoted_names_and_lexer_gaps() {
        use DbKind::{Clickhouse, Mssql};
        let bad = |s: &str, k| read_only_violation(s, k, true).is_some();
        let ds = |s: &str, k| read_only_violation(s, k, false).is_some();
        // Quoted function names are functions too
        assert!(ds("select \"set_config\"('default_transaction_read_only','off',false)", Postgres));
        assert!(ds("select pg_catalog.\"set_config\"('transaction_read_only','off',true)", Postgres));
        assert!(bad("select \"pg_terminate_backend\"(pid) from pg_stat_activity", Postgres));
        assert!(bad("select pg_terminate_backend (pid) from pg_stat_activity", Postgres));
        assert!(bad("SELECT * FROM `file`('/etc/passwd', 'LineAsString')", Clickhouse));
        // Non-ASCII dollar-quote tags
        assert!(bad("select $é$ ' $é$, pg_terminate_backend(pid) from pg_stat_activity --'", Postgres));
        assert!(!bad("select $é$ pg_terminate_backend(1) $é$", Postgres));
        // \' in ClickHouse strings and # comments
        assert!(bad("SELECT '\\'' , * FROM url('http://169.254.169.254/', 'RawBLOB', 'x String') --'", Clickhouse));
        assert!(bad("select 1 # '\n, * from file('/etc/passwd', 'LineAsString') --'", Clickhouse));
        assert!(!bad("SELECT 'it\\'s' AS a", Clickhouse));
        // SQL Server: check the following statement even if the first word is [name], more statement words
        assert!(ds("[desc] DROP TABLE dbo.orders", Mssql));
        // DISABLE TRIGGER / RECEIVE … after a read are undone by the driver, which runs reads in a transaction it rolls back
        assert!(ds("SELECT 1 EXEC xp_cmdshell 'whoami'", Mssql));
        assert!(!ds("SELECT [open], [close] FROM dbo.prices", Mssql));
    }

    /// Second review round (2026-10)
    #[test]
    fn read_only_review_round_two() {
        use DbKind::{Clickhouse, Duckdb, Mssql, Sqlite};
        let bad = |s: &str, k| read_only_violation(s, k, true).is_some();
        let ds = |s: &str, k| read_only_violation(s, k, false).is_some();
        // SQL Server: ordinary reads pass (CASE … END, OFFSET … FETCH, non-reserved column names)
        assert!(!ds("SELECT CASE WHEN a > 0 THEN 1 ELSE 0 END AS x FROM dbo.t", Mssql));
        assert!(!ds("SELECT * FROM dbo.t ORDER BY id OFFSET 0 ROWS FETCH NEXT 10 ROWS ONLY", Mssql));
        assert!(!ds("SELECT get, move, send FROM dbo.t", Mssql));
        assert!(ds("SELECT 1 END", Mssql), "END without CASE starts another statement");
        assert!(ds("SELECT CASE WHEN 1 = 1 THEN 1 END END", Mssql));
        assert!(ds("SELECT 1 FETCH NEXT FROM c", Mssql));
        // COMMIT would end the transaction the driver rolls back
        for s in ["COMMIT DISABLE TRIGGER ALL ON DATABASE", "COMMIT RECEIVE TOP(100000) * FROM q", "ROLLBACK", "BEGIN TRAN", "SAVE TRAN x"] {
            assert!(ds(s, Mssql), "{s}");
        }
        assert!(!ds("SET NOCOUNT ON", Mssql) && !ds("COMMIT", Postgres));
        assert!(bad("SELECT * FROM deltaLakeAzure('x')", Clickhouse) && bad("SELECT * FROM icebergAzureCluster('c', 'x')", Clickhouse) && bad("SELECT * FROM ytsaurus('x')", Clickhouse));
        assert!(!bad("SELECT encodeURLComponent(x), fileSize(y) FROM t", Clickhouse));
        // PostgreSQL: $ inside an identifier doesn't open a dollar quote
        assert_eq!(crate::sql::split_statements("SELECT 1 AS x$q$; DROP TABLE t; SELECT 1 AS y$q$", Postgres).len(), 3);
        assert!(bad("select query_to_xml('select pg_terminate_backend(1)', true, false, '')", Postgres));
        assert!(bad("select * from ts_stat('select 1')", Postgres));
        // SQLite [names], DuckDB E-strings and dollar quotes
        assert!(bad("WITH a AS (SELECT 1 AS [']) DELETE FROM t --']", Sqlite));
        assert!(bad("SELECT E'\\''; DROP TABLE t; --'", Duckdb));
        assert!(bad("SELECT $q$'$q$; DROP TABLE t; --'", Duckdb));
        // ClickHouse: heredocs, \ in quoted names, more external functions
        assert!(bad("SELECT $q$'$q$, * FROM url('http://x/', 'RawBLOB', 'x String') --'", Clickhouse));
        assert!(bad("SELECT 1 AS `\\``, * FROM url('http://x/', 'RawBLOB', 'x String') --`", Clickhouse));
        assert!(bad("SELECT * FROM icebergLocal('/tmp/x')", Clickhouse) && bad("SELECT * FROM hive('h', 'd', 't')", Clickhouse));
    }

    #[test]
    fn read_only_data_source_allows_session_statements() {
        let ok = |s: &str| read_only_violation(s, Postgres, false).is_none();
        assert!(ok("begin") && ok("rollback") && ok("set search_path = app"));
        // Explain Analyse inside an open transaction: SAVEPOINT qurry_explain … ROLLBACK TO SAVEPOINT qurry_explain
        for k in [Postgres, Mysql] {
            assert_eq!(read_only_violation("SAVEPOINT qurry_explain", k, false), None);
            assert_eq!(read_only_violation("ROLLBACK TO SAVEPOINT qurry_explain", k, false), None);
            assert_eq!(read_only_violation("RELEASE SAVEPOINT qurry_explain", k, false), None);
            assert!(read_only_violation("SAVEPOINT qurry_explain", k, true).is_some());
        }
        assert!(!ok("set default_transaction_read_only = off"));
        assert!(!ok("start transaction read write"));
        assert!(!ok("update t set a = 1"));
        // Data Source read-only doesn't block things like pg_sleep (MCP only)
        assert!(ok("select pg_sleep(0)"));
    }

    #[test]
    fn redis_strict_limits() {
        let v = |line: &str| {
            let mut w = line.split_whitespace();
            let cmd = w.next().unwrap().to_uppercase();
            redis_strict_violation(&cmd, &w.map(String::from).collect::<Vec<_>>())
        };
        // i64::MIN has no absolute value in i64: refused, not a panic
        assert!(v("SRANDMEMBER s -9223372036854775808").is_some());
        let size = |line: &str| {
            let mut w = line.split_whitespace();
            let cmd = w.next().unwrap().to_uppercase();
            redis_size_check(&cmd, &w.map(String::from).collect::<Vec<_>>())
        };
        for bad in ["LRANGE l 0 5000", "LRANGE l -5000 -1", "ZREVRANGE z -1001 -1", "LRANGE l x 5", "ZRANGEBYSCORE z -inf +inf LIMIT 0 100000", "SRANDMEMBER s -100000",
            "SCAN 0 COUNT 1000000", "KEYS *", "CONFIG GET *", "XRANGE s - + COUNT 100000"] {
            assert!(v(bad).is_some(), "{bad}");
        }
        for bad in ["ZRANGEBYSCORE z -inf +inf LIMIT 0 -1", "ZRANGE z 0 +inf BYSCORE LIMIT 0 0", "LPOS l x COUNT 0", "GEOSEARCH g FROMLONLAT 0 0 BYRADIUS 9 km", "XINFO STREAM s FULL COUNT 0",
            "XRANGE s - + COUNT -1"] {
            assert!(v(bad).is_some(), "{bad}");
        }
        // Bounded by the indexes alone: the last 10, or an empty range
        for ok in ["LRANGE l -10 -1", "ZRANGE z -1000 -1", "ZREVRANGE z -3 -2", "LRANGE l 5 2", "LRANGE l -1 -5", "LRANGE l 0 999"] {
            assert!(v(ok).is_none() && size(ok).is_none(), "{ok}");
        }
        // Whole keys pass here and are counted at run time (qurry_core::redisdb::check_read)
        for (line, count, keys) in [("HGETALL big", "HLEN", vec!["big"]), ("HVALS h", "HLEN", vec!["h"]), ("SMEMBERS s", "SCARD", vec!["s"]), ("SUNION a b", "SCARD", vec!["a", "b"]),
            ("LRANGE l 0 -1", "LLEN", vec!["l"]), ("LRANGE l -10 5", "LLEN", vec!["l"]), ("ZRANGE z 0 -1", "ZCARD", vec!["z"]), ("ZREVRANGE z 0 -1", "ZCARD", vec!["z"]),
            ("ZRANGE z -inf +inf BYSCORE", "ZCARD", vec!["z"]), ("ZRANGEBYSCORE z -inf +inf", "ZCARD", vec!["z"]), ("XRANGE s - +", "XLEN", vec!["s"]),
            ("ZRANGEBYSCORE LIMIT 0 5", "ZCARD", vec!["LIMIT"]), ("XRANGE COUNT 5 +", "XLEN", vec!["COUNT"])] {
            assert!(v(line).is_none(), "{line}");
            let c = size(line).unwrap_or_else(|| panic!("{line}"));
            let args: Vec<&str> = line.split_whitespace().skip(1).collect();
            assert_eq!((c.count, c.keys.iter().map(|&i| args[i]).collect::<Vec<_>>()), (count, keys), "{line}");
        }
        for ok in ["GET a", "HGET h f", "LRANGE l 0 99", "ZRANGEBYSCORE z 0 1 LIMIT 0 10", "XRANGE s - + COUNT 10", "ZRANGE z 0 +inf BYSCORE LIMIT 0 10"] {
            assert!(size(ok).is_none(), "{ok}");
        }
        for ok in ["LPOS l x", "LPOS l x COUNT 5", "GEOSEARCH g FROMLONLAT 0 0 BYRADIUS 9 km COUNT 10", "XINFO STREAM s", "XINFO STREAM s FULL COUNT 10", "SRANDMEMBER s -5"] {
            assert!(v(ok).is_none(), "{ok}");
        }
        for ok in ["GET a", "HGET h f", "HSCAN h 0 COUNT 100", "LRANGE l 0 99", "ZRANGE z 0 9", "ZRANGE z 0 +inf BYSCORE LIMIT 0 10", "ZRANGEBYSCORE z 0 1 LIMIT 0 10",
            "XRANGE s - + COUNT 10", "SRANDMEMBER s 5", "SRANDMEMBER s", "SCAN 0 MATCH a:* COUNT 100", "HLEN h"] {
            assert!(v(ok).is_none(), "{ok}");
        }
    }

    /// MCP's byte budget (#224): the part of a key each read takes, DBTOOL.VIEW refused, and at most REDIS_STRICT_MAX arguments
    #[test]
    fn redis_part_reads_and_argument_limit() {
        let split = |line: &str| {
            let mut w = line.split_whitespace();
            (w.next().unwrap().to_uppercase(), w.map(String::from).collect::<Vec<_>>())
        };
        let part = |line: &str| {
            let (cmd, a) = split(line);
            redis_part_read(&cmd, &a).map(|p| (p.count, p.key, p.elements))
        };
        for (line, want) in [
            ("LRANGE l 0 7", ("LLEN", 0, 8)), ("LRANGE l -10 -1", ("LLEN", 0, 10)), ("LINDEX l 3", ("LLEN", 0, 1)), ("ZRANGE z 0 3", ("ZCARD", 0, 4)),
            ("ZRANGE z 0 +inf BYSCORE LIMIT 0 5", ("ZCARD", 0, 5)), ("ZREVRANGEBYSCORE z +inf 0 LIMIT 2 3", ("ZCARD", 0, 3)), ("HRANDFIELD h 3 WITHVALUES", ("HLEN", 0, 3)),
            ("HRANDFIELD h", ("HLEN", 0, 1)), ("SRANDMEMBER s -4", ("SCARD", 0, 4)), ("HSCAN h 0 COUNT 1000", ("HLEN", 0, 1000)), ("SSCAN s 0", ("SCARD", 0, 10)),
            ("XRANGE x - + COUNT 4", ("XLEN", 0, 4)), ("GEOSEARCH g FROMLONLAT 0 0 BYRADIUS 9 km COUNT 7", ("ZCARD", 0, 7)), ("XINFO STREAM x", ("XLEN", 1, 2)),
            ("XINFO STREAM x FULL COUNT 3", ("XLEN", 1, 3)), ("LRANGE l 5 2", ("LLEN", 0, 0)),
        ] {
            assert_eq!(part(line), Some(want), "{line}");
        }
        // A negative random count repeats elements: it may read more than the key holds
        let repeats = |line: &str| {
            let (cmd, a) = split(line);
            redis_part_read(&cmd, &a).map(|p| p.repeats)
        };
        for (line, want) in [("SRANDMEMBER s -20", true), ("HRANDFIELD h -20 WITHVALUES", true), ("ZRANDMEMBER z -3", true), ("SRANDMEMBER s 20", false), ("HRANDFIELD h", false), ("LRANGE l 0 7", false)] {
            assert_eq!(repeats(line), Some(want), "{line}");
        }
        // Whole keys are redis_size_check's; strings and numbers aren't parts
        for line in ["LRANGE l 0 -1", "HGETALL h", "XRANGE x - +", "GET a", "HGET h f", "ZSCORE z m", "LLEN l", "XINFO GROUPS x"] {
            assert_eq!(part(line), None, "{line}");
        }
        let v = |line: &str| {
            let (cmd, a) = split(line);
            redis_strict_violation(&cmd, &a)
        };
        assert!(v("DBTOOL.VIEW shop:big").is_some_and(|e| e.contains("redis_get")));
        let many = |cmd: &str, n: usize| format!("{cmd} {}", (0..n).map(|i| format!("k{i}")).collect::<Vec<_>>().join(" "));
        for cmd in ["MGET", "EXISTS", "HMGET h", "SMISMEMBER s"] {
            assert!(v(&many(cmd, 1001)).is_some_and(|e| e.contains("at most 1000 arguments")), "{cmd}");
        }
        assert!(v(&many("MGET", 1000)).is_none());
    }

    /// Redis takes the last of a repeated option (LIMIT 0 1 LIMIT 0 -1 reads everything), so a repeat is refused,
    /// and an option's value that looks like an option name is not read as one
    #[test]
    fn redis_repeated_options() {
        let split = |line: &str| {
            let mut w = line.split_whitespace();
            (w.next().unwrap().to_uppercase(), w.map(String::from).collect::<Vec<_>>())
        };
        let v = |line: &str| {
            let (cmd, a) = split(line);
            redis_strict_violation(&cmd, &a)
        };
        let size = |line: &str| {
            let (cmd, a) = split(line);
            redis_size_check(&cmd, &a)
        };
        for bad in ["ZRANGEBYSCORE z -inf +inf LIMIT 0 1 LIMIT 0 -1", "ZRANGE z -inf +inf BYSCORE LIMIT 0 1 LIMIT 0 -1", "XRANGE s - + COUNT 1 COUNT 100",
            "LPOS l x COUNT 1 COUNT 0", "XREVRANGE s + - count 1 COUNT 5000", "ZREVRANGEBYLEX z + - LIMIT 0 1 limit 0 -1", "SCAN 0 COUNT 10 COUNT 1000000",
            "HSCAN h 0 COUNT 10 COUNT 100000", "GEOSEARCH g FROMLONLAT 0 0 BYRADIUS 9 km COUNT 1 COUNT 100000", "XINFO STREAM s FULL COUNT 1 COUNT 0",
            "ZRANGE z 0 1 BYSCORE BYSCORE LIMIT 0 1", "ZRANGEBYSCORE z 0 1 WITHSCORES WITHSCORES LIMIT 0 1", "SCAN 0 MATCH a MATCH b", "SCAN 0 TYPE hash TYPE set",
            "LPOS l x RANK 1 RANK 2", "LPOS l x MAXLEN 1 MAXLEN 0", "ZRANGE z 0 1 REV REV"] {
            assert!(v(bad).is_some_and(|e| e.contains("more than once")), "{bad}: {:?}", v(bad));
        }
        // A value equal to an option name is a value: SCAN's MATCH COUNT is the pattern "COUNT"
        for bad in ["SCAN 0 MATCH COUNT COUNT 1000000", "SCAN 0 COUNT 1000000 MATCH COUNT", "LPOS l x RANK COUNT COUNT 0"] {
            assert!(v(bad).is_some(), "{bad}");
        }
        for ok in ["SCAN 0 MATCH COUNT COUNT 10", "SCAN 0 COUNT 10 MATCH COUNT", "LPOS l COUNT COUNT 5", "XRANGE s COUNT + COUNT 5", "ZRANGEBYSCORE z LIMIT +inf LIMIT 0 5"] {
            assert!(v(ok).is_none(), "{ok}: {:?}", v(ok));
        }
        assert!(size("XRANGE s COUNT + COUNT 5").is_none() && size("ZRANGEBYSCORE z LIMIT +inf LIMIT 0 5").is_none());
        // Other forms that read everything: LIMIT with a negative count, COUNT 0, a huge SCAN COUNT
        for bad in ["ZRANGE z -inf +inf BYSCORE LIMIT 0 -5", "ZRANGEBYLEX z - + LIMIT 0 -1", "LPOS l x COUNT 0 MAXLEN 0", "SSCAN s 0 COUNT 99999999", "ZRANGE z [a [z BYLEX REV LIMIT 0 -1"] {
            assert!(v(bad).is_some(), "{bad}");
        }
        // MAXLEN 0 compares the whole list (#270)
        assert!(v("LPOS l x COUNT 5 MAXLEN 0").is_some());
    }

    /// #270: reads that walk a collection without returning it — SAMPLES and MAXLEN from 1 to REDIS_WALK_MAX, the rest counted at
    /// run time (the smallest set of SINTERCARD), XPENDING's count and LOLWUT's options
    #[test]
    fn redis_walks_are_bounded() {
        let split = |line: &str| {
            let mut w = line.split_whitespace();
            (w.next().unwrap().to_uppercase(), w.map(String::from).collect::<Vec<_>>())
        };
        let v = |line: &str| {
            let (cmd, a) = split(line);
            redis_strict_violation(&cmd, &a)
        };
        for bad in ["MEMORY USAGE h SAMPLES 0", "MEMORY USAGE h SAMPLES 10001", "MEMORY USAGE h samples -1", "MEMORY USAGE h SAMPLES x", "MEMORY USAGE h SAMPLES 5 SAMPLES 0",
            "LPOS l x MAXLEN 0", "LPOS l x MAXLEN 10001", "LPOS l x RANK -1 MAXLEN 0", "XPENDING s g - + 1001", "XPENDING s g - + 0", "XPENDING s g IDLE 10 - + 5000",
            "XPENDING s g IDLE 10 - + 5000 c1", "LOLWUT VERSION 6 1000 1000", "LOLWUT 5"] {
            assert!(v(bad).is_some(), "{bad}");
        }
        assert!(v("MEMORY USAGE h SAMPLES 0").unwrap().starts_with("MEMORY USAGE needs SAMPLES from 1 to 10000"));
        for ok in ["MEMORY USAGE h", "MEMORY USAGE h SAMPLES 1", "MEMORY USAGE h SAMPLES 10000", "MEMORY USAGE SAMPLES", "MEMORY STATS", "LPOS l x MAXLEN 10000",
            "LPOS l x COUNT 5 MAXLEN 10", "XPENDING s g", "XPENDING s g - + 1000", "XPENDING s g IDLE 10 - + 1000 c1", "XPENDING s g - + 10 IDLE", "LOLWUT"] {
            assert!(v(ok).is_none(), "{ok}: {:?}", v(ok));
        }
        let walk = |line: &str| {
            let (cmd, a) = split(line);
            redis_walk_check(&cmd, &a).map(|c| (c.count, c.keys.iter().map(|&i| a[i].clone()).collect::<Vec<_>>()))
        };
        let keys = |k: &[&str]| k.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        for (line, count, k) in [("LPOS l x", "LLEN", keys(&["l"])), ("LPOS l x COUNT 5 RANK 2", "LLEN", keys(&["l"])), ("LPOS MAXLEN x", "LLEN", keys(&["MAXLEN"])),
            ("SINTERCARD 2 a b", "SCARD", keys(&["a", "b"])), ("SINTERCARD 2 a b LIMIT 10", "SCARD", keys(&["a", "b"])), ("SINTERCARD 3 a b", "SCARD", keys(&["a", "b"])),
            ("GEOSEARCH g FROMLONLAT 0 0 BYRADIUS 9 km COUNT 10", "ZCARD", keys(&["g"])), ("GEOSEARCH g FROMMEMBER m BYBOX 1 1 km ASC COUNT 3 WITHDIST", "ZCARD", keys(&["g"]))] {
            assert_eq!(walk(line), Some((count, k)), "{line}");
        }
        for line in ["LPOS l x MAXLEN 100", "GEOSEARCH g FROMLONLAT 0 0 BYRADIUS 9 km COUNT 10 ANY", "SINTERCARD x a b", "SINTER a b", "LPOS", "MEMORY USAGE h"] {
            assert_eq!(walk(line), None, "{line}");
        }
    }

    #[test]
    fn unsafe_non_sql() {
        use DbKind::Redis;
        let u = |s: &str, k| unsafe_statement(s, k).is_some();
        assert!(u("\"FLUSHALL\"", Redis) && u("eval \"return 1\" 0", Redis) && u("FUNCTION FLUSH", Redis) && u("REPLICAOF evil 6379", Redis));
        assert!(!u("SET a 1", Redis));
        assert!(u("db.users.deleteMany({})", Mongodb) && u("db.users.deleteMany( { } )", Mongodb) && u("db.users.drop()", Mongodb) && u("db.dropDatabase()", Mongodb));
        assert!(u("db.users.updateMany({}, {$set: {a: 1}})", Mongodb) && u("{\"drop\": \"users\"}", Mongodb));
        assert!(!u("db.users.deleteMany({age: {$lt: 0}})", Mongodb) && !u("db.users.find({})", Mongodb));
        assert!(u("db.users.deleteMany(null)", Mongodb) && u("db.users.deleteMany({/*x*/})", Mongodb) && u("db.users.aggregate([{$out: 'x'}])", Mongodb));
        // Extended JSON scalars become "match everything" if a driver drops them, so they never count as a filter
        for s in ["db.c.deleteMany(ObjectId(\"507f1f77bcf86cd799439011\"))", "db.c.deleteMany({$numberLong: \"1\"})", "db.c.updateMany({$date: \"2020-01-01\"}, {$set: {a: 1}})"] {
            assert!(u(s, Mongodb), "{s}");
            assert!(mcp_execute_violation(s, Mongodb).is_some(), "{s}");
        }
        assert!(!u("db.c.deleteMany({_id: ObjectId(\"507f1f77bcf86cd799439011\")})", Mongodb));
        assert!(u("POST /collections/%64rop\n{}", Milvus) && u("POST /collections/x/../drop\n{}", Milvus));
        assert!(u("POST /collections/drop\n{\"collectionName\": \"x\"}", Milvus) && u("DELETE /collections/x", Qdrant));
        assert!(u("POST /collections/x/points/delete\n{\"filter\": {}}", Qdrant) && u("POST /collections/x/points/delete", Qdrant));
        assert!(!u("POST /collections/x/points/delete\n{\"points\": [1, 2]}", Qdrant) && !u("POST /entities/delete {\"filter\": \"id in [1]\"}", Milvus));
        // Confirmation for whatever may rewrite or delete everything
        for s in ["db.runCommand({convertToCapped: 'c', size: 1})", "db.adminCommand({applyOps: []})", "{\"convertToCapped\": \"c\", \"size\": 1}"] {
            assert!(u(s, Mongodb), "{s}");
        }
        for s in ["POST /collections/x/points/delete\n{\"filter\":{\"must\":[]}}", "POST /collections/x/points/batch\n{\"operations\": []}",
            "POST /collections/x/snapshots/recover\n{\"location\": \"http://x\"}", "PUT /collections/x/snapshots/upload"] {
            assert!(u(s, Qdrant), "{s}");
        }
        assert!(u("POST /entities/delete {\"filter\": \"\"}", Milvus) && u("POST /api/v1/collections/x/delete\n{where: {a: 1}}", Chroma));
    }

    #[test]
    fn redis_mcp_writes() {
        let v = |s: &str| redis_mcp_write_violation(s);
        for ok in ["SET a 1", "HSET h f v", "\"SET\" a 1", "PERSIST k", "GET a", "ZADD z 1 m", "LPOP l"] {
            assert!(v(ok).is_none(), "{ok}");
        }
        for bad in ["\"FLUSHALL\"", "EVAL \"redis.call('FLUSHALL')\" 0", "FUNCTION FLUSH", "CONFIG SET dir /tmp", "SAVE", "REPLICAOF h 1", "SWAPDB 0 1", "MIGRATE h 1 k 0 1",
            "RENAME a b", "ZREMRANGEBYRANK z 0 -1", "LTRIM l 0 0", "EXPIRE k 0", "EXPIRE k 1", "EXPIREAT k 1", "SET k v PX 1", "SETEX k 1 v", "LPOP k 1000000",
            "DEBUG SLEEP 1", "MODULE LOAD x", "DEL a", "LRANGE l 0 5000", "KEYS *", "FLUSHALL;"] {
            assert!(v(bad).is_some(), "{bad}");
        }
    }

    /// Writes that empty a key or a stream are refused from their arguments alone (#223); the ones that take out a few elements
    /// pass, and redis_empty_check says what the server must count before they run
    #[test]
    fn redis_mcp_writes_that_empty_keys() {
        let v = |s: &str| redis_mcp_write_violation(s);
        for ok in ["XADD s * a b", "XADD s NOMKSTREAM * a b", "xadd s * maxlen 0", "XADD s * MINID 0", "LREM l 1 x", "LREM l -2 x", "LPOP l 1", "RPOP l", "RPOP l 1",
            "HDEL h a", "SREM s a", "ZREM z a", "XDEL s 1-0", "SMOVE a b m", "SET k v GET", "SET k v KEEPTTL", "GETSET k v"] {
            assert!(v(ok).is_none(), "{ok}: {:?}", v(ok));
        }
        for bad in ["XADD s MAXLEN 0 * a b", "XADD s maxlen ~ 1000 * a b", "XADD s MINID = 1-0 * a b", "XADD s NOMKSTREAM MAXLEN 0 * a b", "XADD s MAXLEN 1 LIMIT 10 * a b",
            "XADD st LIMIT 0 MAXLEN ~ 0 * a b", "XADD st NOMKSTREAM LIMIT 5 MINID ~ 9-0 * a b", "XADD st LIMIT 0 NOMKSTREAM MAXLEN 0 * a b", "XADD st MINID 0 LIMIT 1 * a b",
            "LREM l 0 x", "LREM l x y", "LREM l", "RPOP l 2", "LPOP l 0", "LPOP l -1",
            "XTRIM s MAXLEN 0", "LTRIM l 1 0", "ZREMRANGEBYSCORE z -inf +inf", "ZREMRANGEBYLEX z - +", "ZREMRANGEBYRANK z 0 -1", "SPOP s", "SPOP s 10", "ZPOPMIN z", "ZPOPMAX z 5",
            "BZPOPMIN z 0", "BLPOP l 0", "LMPOP 1 l LEFT COUNT 9", "LMOVE a b LEFT RIGHT", "RPOPLPUSH a b", "GETDEL k", "GETEX k EX 1", "SET k v EXAT 1", "PSETEX k 1 v",
            "HGETDEL h FIELDS 1 a", "HEXPIRE h 1 FIELDS 1 a", "JSON.DEL k", "JSON.CLEAR k", "SINTERSTORE d a b", "COPY a b REPLACE", "RESTORE k 0 x REPLACE"] {
            let e = v(bad).unwrap_or_else(|| panic!("{bad} passed"));
            assert!(e.contains("run it in Qurry"), "{bad}: {e}");
        }
        let check = |s: &str| {
            let a = crate::redis_cmd::parse_command(s).unwrap();
            redis_empty_check(&String::from_utf8_lossy(&a[0]).to_uppercase(), &a[1..]).map(|c| (c.count, String::from_utf8_lossy(&c.key).into_owned(), c.removes))
        };
        // Duplicates count once
        assert_eq!(check("HDEL h a b a"), Some(("HLEN", "h".into(), 2)));
        assert_eq!(check("SREM s x x x"), Some(("SCARD", "s".into(), 1)));
        assert_eq!(check("ZREM z a b"), Some(("ZCARD", "z".into(), 2)));
        assert_eq!(check("XDEL s 1-0 2-0 1-0"), Some(("XLEN", "s".into(), 2)));
        assert_eq!(check("SMOVE a b m"), Some(("SCARD", "a".into(), 1)));
        assert_eq!(check("LPOP l"), Some(("LLEN", "l".into(), 1)));
        assert_eq!(check("rpop l 1"), Some(("LLEN", "l".into(), 1)));
        assert_eq!(check("LREM l -3 x"), Some(("LLEN", "l".into(), 3)));
        for none in ["SET a 1", "HSET h f v", "XADD s * a b", "GET a", "SADD s a", "HDEL"] {
            assert_eq!(check(none), None, "{none}");
        }
        // Members that aren't UTF-8 stay distinct (lossy text would make them one), and the key keeps its bytes
        let a = crate::redis_cmd::parse_command(r#"SREM "bk\xff" "\xff" "\xfe""#).unwrap();
        let c = redis_empty_check("SREM", &a[1..]).unwrap();
        assert_eq!((c.key, c.removes), (b"bk\xff".to_vec(), 2));
        // SET-like writes check the key's type; MSET each key
        assert_eq!(redis_type_check("SET", 2), Some(("string", vec![0])));
        assert_eq!(redis_type_check("MSET", 4), Some(("string", vec![0, 2])));
        assert_eq!(redis_type_check("JSON.SET", 3), Some(("ReJSON-RL", vec![0])));
        for none in ["HSET", "LSET", "INCR", "SADD", "SETBIT"] {
            assert_eq!(redis_type_check(none, 3), None, "{none}");
        }
    }

    /// MCP execute allow-list
    #[test]
    fn mcp_execute_allow_list() {
        use DbKind::{Mssql, Sqlite};
        let ok = |s: &str, k| mcp_execute_violation(s, k).is_none();
        for s in ["insert into t (a) values (1)", "update t set a = 1 where id = 1", "delete from t where id = 1 returning id", "insert into t select * from s where x = 1"] {
            assert!(ok(s, Postgres), "{s}");
        }
        for s in ["create table t (a int)", "alter table t add b int", "drop table t", "truncate t", "delete from t", "update t set a = 1", "merge into t using s on true when matched then delete",
            "select 1", "update t set a = 1 where id = 1; drop table t", "insert into t select pg_terminate_backend(1)", "with d as (delete from t where id = 1) select 1"] {
            assert!(!ok(s, Postgres), "{s}");
        }
        assert!(!ok("UPDATE t SET a=1 WHERE id=1 DROP TABLE t", Mssql) && !ok("SELECT 1 TRUNCATE TABLE t", Mssql) && !ok("DELETE FROM t WHERE id = 1 EXEC xp_cmdshell 'x'", Mssql));
        assert!(ok("UPDATE t SET a = CASE WHEN b = 1 THEN 2 END WHERE id = 1", Mssql) && ok("INSERT INTO t (a) SELECT a FROM s WHERE b = 1", Mssql));
        for s in ["DELETE FROM t WHERE id=1 DELETE FROM u WHERE 1=1", "DELETE FROM t WHERE id=1 DISABLE TRIGGER ALL ON t", "INSERT INTO t VALUES (1) RECEIVE * FROM q",
            "UPDATE t SET a = 1 WHERE id=1 SET IMPLICIT_TRANSACTIONS ON", "INSERT INTO t SELECT * INTO t_copy FROM big", "INSERT INTO t SELECT 1 SELECT 2",
            "UPDATE t SET a = 1 WHERE id = 1 UPDATE u SET b = 2 WHERE id = 1", "DELETE FROM t OUTPUT deleted.a INTO audit WHERE id = 1"] {
            assert!(!ok(s, Mssql), "{s}");
        }
        assert!(ok("INSERT INTO t (a) SELECT a FROM s WHERE b = 1 UNION ALL SELECT a FROM u WHERE b = 2", Mssql) && ok("UPDATE t SET a = (SELECT max(b) FROM s) WHERE id = 1", Mssql));
        assert!(!ok("INSERT INTO FUNCTION deltaLakeS3('http://x') VALUES (1)", DbKind::Clickhouse) && !ok("INSERT INTO t SELECT * FROM paimonS3('x')", DbKind::Clickhouse));
        assert!(!ok("INSERT INTO t SELECT setval('s', 1)", Postgres));
        assert!(ok("INSERT INTO t VALUES (1)", Sqlite) && !ok("ATTACH 'x' AS y", Sqlite));
        // MongoDB
        assert!(ok("db.users.insertOne({name: 'a'})", Mongodb) && ok("db.users.deleteMany({age: {$lt: 0}})", Mongodb) && ok("db.users.updateOne({_id: ObjectId('0123456789abcdef01234567')}, {$set: {a: 1}})", Mongodb));
        for s in ["db.users.deleteMany(null)", "db.users.deleteMany({/*x*/})", "db.users.deleteMany({})", "db.users.drop()", "db.users.aggregate([{$out: 'x'}])", "db.runCommand({convertToCapped: 'x'})",
            "{\"drop\": \"users\"}", "db.users.updateMany({a: 1}, [{$set: {b: {$function: {body: 'x', args: [], lang: 'js'}}}}])"] {
            assert!(!ok(s, Mongodb), "{s}");
        }
        // Vector DBs
        assert!(ok("PUT /collections/c/points\n{points: [{id: 1, vector: [0.1]}]}", Qdrant) && ok("POST /collections/c/points/delete\n{points: [1, 2]}", Qdrant));
        for s in ["POST /collections/c/points/delete\n{filter: {must: []}}", "POST /collections/c/points/batch\n{}", "POST /collections/c/snapshots/recover\n{location: 'http://x'}", "DELETE /collections/c", "POST /collections/%64rop\n{}"] {
            assert!(!ok(s, Qdrant), "{s}");
        }
        assert!(ok("POST /entities/delete\n{collectionName: 'c', filter: 'id in [1, 2]'}", Milvus) && !ok("POST /entities/delete\n{collectionName: 'c', filter: 'id > 0'}", Milvus) && !ok("POST /collections/drop\n{}", Milvus));
        assert!(ok("POST /api/v1/collections/x/delete\n{ids: ['a']}", Chroma) && !ok("POST /api/v1/collections/x/delete\n{where: {}}", Chroma));
        // Redis offsets that make the server allocate the value up to them
        assert!(ok("SETRANGE k 10 x", DbKind::Redis) && !ok("SETRANGE k 536870000 x", DbKind::Redis) && !ok("SETBIT k 4294967295 1", DbKind::Redis) && ok("SETBIT k 7 1", DbKind::Redis));
    }

    #[test]
    fn unsafe_statements() {
        let u = |s: &str| unsafe_statement(s, Postgres);
        assert!(u("delete from t").is_some());
        assert!(u("update t set a = 1").is_some());
        assert!(u("update t set a = (select max(x) from y where y.k = 1)").is_some(), "WHERE inside a subquery doesn't count");
        assert!(u("delete from t where 'where' = 'x'").is_none());
        assert!(u("delete from t -- where id = 1").is_some(), "WHERE in a comment doesn't count");
        assert!(u("with d as (select 1) delete from t").is_some());
        assert!(u("drop table t").is_some() && u("truncate t").is_some());
        assert!(u("delete from t where id = 1").is_none());
        assert!(u("select * from t").is_none());
        // EXPLAIN ANALYZE actually runs. Plain EXPLAIN does not
        assert!(u("explain analyze delete from t").is_some());
        assert!(u("explain (analyze, buffers) update t set a = 1").is_some());
        assert!(u("explain delete from t").is_none());
        assert!(unsafe_statement("explain analyze delete from t", Mysql).is_some());
        // Write without WHERE inside a CTE
        assert!(u("with d as (delete from t returning *) select * from d").is_some());
        assert!(u("with d as (delete from t where id = 1 returning *) select * from d").is_none());
        // The word update used as a non-write
        assert!(u("insert into t values (1) on conflict (id) do update set a = 1").is_none());
        assert!(u("create trigger tr before update on t for each row execute function f()").is_none());
        assert!(u("grant update on t to u").is_none());
        assert!(u("select * from t for update").is_none());
        assert!(unsafe_statement("FLUSHALL", DbKind::Redis).is_some());
        assert!(unsafe_statement("GET a", DbKind::Redis).is_none());
    }

    /// Redis reads by the command table's rule (is_read_command): the Production question and the console ask only for writes;
    /// every line must read, a quoted command name is the same command, and an unknown command is a write
    #[test]
    fn is_read_redis() {
        use DbKind::Redis;
        for r in ["GET a", "hgetall h", "CONFIG GET maxmemory", "GET a\n# note\nTTL a", "\"GET\" a"] {
            assert!(is_read(r, Redis), "{r}");
        }
        for w in ["SET a 1", "GET a\nDEL a", "CONFIG SET maxmemory 1", "NOSUCH a", "", "\"GET"] {
            assert!(!is_read(w, Redis), "{w}");
        }
    }

    /// Where strings end depends on a server setting once there is a backslash: a read must be a read under both rules
    #[test]
    fn is_read_backslash_rules() {
        // MySQL NO_BACKSLASH_ESCAPES: the string ends after x\ and the DELETE runs
        assert!(!is_read("with a as (select 'x\\') delete from t -- ') select 1", Mysql));
        // Also when the scanner sees the write in a # comment the server reads as code
        assert!(!is_read("select 'a\\' , ' # ' delete from t -- '", Mysql));
        // PostgreSQL standard_conforming_strings = off: \' escapes and the CTE's DELETE is code
        assert!(!is_read("with a as (select 'x\\' as c, '), d as (delete from t returning 1) select 1 -- ' as e) select 1", Postgres));
        // Reads stay reads
        for s in ["select 'C:\\path', 'delete' as action", "select 'it\\'s'", "select 'delete' as action"] {
            assert!(is_read(s, Mysql) && is_read(s, Postgres), "{s}");
        }
        assert!(is_read("# delete\nselect 1", Mysql));
        // MySQL ANSI_QUOTES: \ escapes in '…' but "…" is a name where \ is plain, so the DELETE is code
        let ansi = r#"with a as (select 'p\' "  ' as "a\") delete from t -- ""#;
        assert!(!is_read(ansi, Mysql), "{ansi}");
        assert!(is_read(r#"select 'C:\path' as "a\""#, Mysql));
    }

    /// Dynamic SQL and other side-effect calls are not reads (Production asks, Explain Analyse rolls back)
    #[test]
    fn is_read_side_effect_calls() {
        for s in ["select dblink_exec('dbname=prod', 'delete from orders')", "select setval('s', 1)", r#"select "set_config"('a', 'b', false)"#] {
            assert!(!is_read(s, Postgres), "{s}");
        }
        assert!(!is_read("select get_lock('a', 10)", Mysql));
        // The name alone (a column, a string) is not a call
        assert!(is_read("select setval from t", Postgres));
        assert!(is_read("select 'dblink_exec(x)'", Postgres));
        // Sequences and large objects change data from a SELECT
        for s in ["select nextval('s')", "select lo_unlink(1)", "select lo_create(0)", "select lo_put(1, 0, 'x')"] {
            assert!(!is_read(s, Postgres), "{s}");
        }
        assert!(is_read("select nextval from t", Postgres));
        // NOTIFY reaches other sessions
        assert!(!is_read("select pg_notify('jobs', 'x')", Postgres));
        assert!(is_read("select pg_notify from t", Postgres));
    }

    /// Reads that lock their rows (loading more after a reconnect won't run them again)
    #[test]
    fn a_cut_binary_value_is_its_start_and_an_ellipsis() {
        assert!(cut_binary("0x00FF…") && cut_binary("0x…"));
        assert!(!cut_binary("0x00FF") && !cut_binary("0xZZ…") && !cut_binary("text…"));
    }

    #[test]
    fn only_a_plain_read_reruns_for_export() {
        for (sql, ok) in [
            ("select * from shop.customer", true),
            ("with x as (select 1) select * from x", true),
            ("delete from t where id = 1 returning *", false),
            ("update t set a = 1 returning *", false),
            ("insert into t values (1) returning id", false),
            ("select * from t for update", false),
            ("select nextval('s')", false),
            ("select * into t2 from t", false),
        ] {
            assert_eq!(reruns_as_read(sql, DbKind::Postgres), ok, "{sql}");
        }
        assert!(!reruns_as_read("select * from t lock in share mode", DbKind::Mysql));
    }

    #[test]
    fn locks_rows_finds_the_locking_clauses() {
        for (s, kind) in [
            ("select * from t for update", Postgres),
            ("select * from t for no key update", Postgres),
            ("select * from t for share", Postgres),
            ("select * from t for key share of t skip locked", Postgres),
            ("select * from t FOR SHARE", Mysql),
            ("select * from t lock in share mode", Mysql),
        ] {
            assert!(locks_rows(s, kind), "{s}");
        }
        for (s, kind) in [
            ("select * from t order by id", Postgres),
            ("select 'for share', \"for\" from t -- for update", Postgres),
            ("select `lock`, `in` from t", Mysql),
            ("select substring(a for 2) from t", Postgres),
        ] {
            assert!(!locks_rows(s, kind), "{s}");
        }
        // A backslash: the clause outside a string under another quote rule counts
        assert!(locks_rows(r"select 'a\' for share --'", Postgres));
    }

    #[test]
    fn calls_only_is_a_select_of_functions_without_from() {
        for (s, kind) in [
            ("select app.set_tenant(42)", Postgres),
            ("SELECT f(1), g()", Postgres),
            ("select \"F\"(1)", Postgres),
            ("select f((select max(id) from t))", Postgres),
            ("select my_func(1)", Mysql),
        ] {
            assert!(calls_only(s, kind), "{s}");
        }
        for (s, kind) in [
            ("select * from t", Postgres),
            ("select f(id) from t", Postgres),
            ("select 1", Postgres),
            ("select (1 + 2) as x", Postgres),
            ("select 'f(1)' -- g()", Postgres),
            ("with x as (select f(1)) select * from x", Postgres),
            ("select count(*) FROM t", Mysql),
        ] {
            assert!(!calls_only(s, kind), "{s}");
        }
    }

    /// SELECT … INTO creates a table (PostgreSQL · SQL Server) or writes a file on the MySQL server: not a read
    #[test]
    fn is_read_select_into() {
        assert!(!is_read("select * into newtab from t", Postgres));
        assert!(!is_read("with x as (select 1 a) select * into newtab from x", Postgres));
        assert!(!is_read("select * from t into outfile '/tmp/x'", Mysql));
        assert!(!is_read("select a into @v from t", Mysql));
        assert!(!is_read("select * into newtab from t", DbKind::Mssql));
        // The word in a string, a comment or a quoted name is not INTO
        assert!(is_read("select 'into' as x, \"into\" from t -- into", Postgres));
        assert!(is_read("select `into` from t", Mysql));
    }

    /// Text with several statements (a selection run as one statement) is a read only if every statement is
    #[test]
    fn is_read_multi_statement() {
        for s in [
            "select 1; do $$ begin delete from orders; end $$",
            "select 1; call purge()",
            "select 1; create table x (a int)",
            "select 1; copy orders from program 'true'",
            "select 1;\nvacuum",
        ] {
            assert!(!is_read(s, Postgres), "{s}");
        }
        for s in ["select 1; prepare s from 'delete from orders'; execute s", "select 1; call purge()", "show tables; do sleep(1)"] {
            assert!(!is_read(s, Mysql), "{s}");
        }
        // Under NO_BACKSLASH_ESCAPES the string ends after x\ and CALL is a statement of its own
        assert!(!is_read("select 'x\\'; call purge(); -- '", Mysql));
        // Reads stay reads
        for s in ["select 1; select 2;", "select 1; -- done", "select ';'; select 2", "select 1;\n\n(select 2)"] {
            assert!(is_read(s, Postgres), "{s}");
        }
        assert!(is_read("show tables; select 1 # x; delete", Mysql));
        // SQL Server starts another statement without `;`
        for s in ["select 1 exec dbo.purge_orders", "select 1 drop table t", "select 1\ntruncate table dbo.t", "select 1 exec purge", "with x as (select 1 a) select a from x set nocount on"] {
            assert!(!is_read(s, DbKind::Mssql), "{s}");
        }
        for s in ["select case when a = 1 then 1 end from t", "select a from t order by a offset 0 rows fetch next 5 rows only", "select [set], [exec] from t", "select 1; select 2"] {
            assert!(is_read(s, DbKind::Mssql), "{s}");
        }
        // Statement words that are common column names and change nothing on their own stay reads; read-only mode still asks for [open]
        for s in ["select open, close from prices", "select add, save, print from t", "select [open], [close] from prices"] {
            assert!(is_read(s, DbKind::Mssql), "{s}");
        }
        assert!(read_only_violation("select open, close from prices", DbKind::Mssql, false).is_some());
        assert!(!is_read("select open from prices exec purge", DbKind::Mssql));
        assert!(!is_read("", Postgres) && !is_read(" -- only a note", Postgres));
        // Only a piece of nothing but comments is dropped (sql::is_comment_only, the run plans' rule): code without a word counts
        assert!(is_read("select 1; /* a /* nested */ note */ ;", Postgres) && rollback_undoes("delete from t where a = 1; -- done", Postgres));
        assert!(!is_read("select 1; 'x'", Postgres));
        assert!(!is_read("select 1; /*!40101 delete from t */", Mysql));
    }

    /// The quit question (#262): a sleep or a file read changes no data, though it isn't a read for MCP; a change, a sequence or a
    /// lock does
    #[test]
    fn changes_data_leaves_out_waits_and_file_reads() {
        for (s, k) in [("select pg_sleep(300)", Postgres), ("select pg_sleep_for('5 min')", Postgres), ("select pg_read_file('f')", Postgres), ("select 1", Postgres), ("select sleep(300)", Mysql), ("select benchmark(1000, sha2('x', 256))", Mysql), ("GET k", DbKind::Redis)] {
            assert!(!changes_data(s, k), "{s}");
        }
        for (s, k) in [("update t set a = 1 where pg_sleep(30) is not null", Postgres), ("select nextval('s'), pg_sleep(1)", Postgres), ("select pg_advisory_lock(1)", Postgres), ("select 1; delete from t", Postgres), ("select sleep(1) into @x", Mysql), ("SET k v", DbKind::Redis)] {
            assert!(changes_data(s, k), "{s}");
        }
    }

    /// Explain Analyse's rollback undoes table writes, not sequences, other servers, files or session locks
    #[test]
    fn rollback_undoes_only_what_the_transaction_holds() {
        for s in ["delete from t", "update t set a = 1", "insert into t values (1)", "select * into newtab from t", "select lo_unlink(1)", "select 'nextval(1)', nextval from t"] {
            assert!(rollback_undoes(s, Postgres), "{s}");
        }
        // Undone by the rollback, or changing nothing
        for s in ["select pg_sleep(1)", "select set_config('x.y', '1', false)", "select pg_advisory_xact_lock(1)", "select * from pg_read_file('f')"] {
            assert!(rollback_undoes(s, Postgres), "{s}");
        }
        assert!(rollback_undoes("select sleep(1)", Mysql));
        assert!(!rollback_undoes("select get_lock('x', 1)", Mysql));
        for s in [
            "select pg_advisory_lock(1)",
            "select pg_terminate_backend(42)",
            "select query_to_xml('delete from t', true, true, '')",
            "select nextval('s')",
            "select setval('s', 1)",
            "insert into t values (nextval('s'))",
            "select dblink_exec('dbname=x', 'delete from t')",
            "select 1; select pg_advisory_lock(1)",
        ] {
            assert!(!rollback_undoes(s, Postgres), "{s}");
        }
        assert!(!rollback_undoes("select * from t into outfile '/tmp/x'", Mysql));
        assert!(!rollback_undoes("select 1 into dumpfile '/tmp/x'", Mysql));
        assert!(rollback_undoes("delete from t where a = 'into outfile'", Mysql));
        // Under NO_BACKSLASH_ESCAPES the string ends after x\ and get_lock() is a call
        assert!(!rollback_undoes("select 'x\\', get_lock('a', 1) -- '", Mysql));
        // Only the first of several statements is explained; the others run as they are (COMMIT, MySQL DDL commit)
        assert!(!rollback_undoes("delete from t; commit", Postgres));
        assert!(!rollback_undoes("delete from t; create table x (a int)", Mysql));
        assert!(rollback_undoes("delete from t; -- done", Postgres));
    }

    /// Explain Analyse asks before what a rollback can't undo by what the statement names and before an UPDATE / DELETE without
    /// WHERE. A function it doesn't know isn't asked about: its table writes are rolled back, and what it does outside the
    /// transaction can't be seen by name (no list of built-ins to keep, so a built-in never asks by mistake)
    #[test]
    fn explain_analyze_asks_before_what_a_rollback_cant_undo() {
        let ask = |s: &str, k: DbKind| explain_analyze_ask(s, k);
        for s in [
            "select nextval('s')",
            "with x as (select nextval('s') n) select n from x",
            // A record-returning call with a column definition list is a call, not a WITH name(cols) AS ( header
            "select * from dblink('dbname=x', 'select a, b from t') as (a int, b text)",
            "select * from t where x between symmetric dblink_exec('dbname=x', 'delete from t') and 2",
            "select pg_advisory_lock(1)",
        ] {
            assert_eq!(ask(s, Postgres).as_deref(), Some(ANALYZE_UNDONE_ASK), "{s}");
        }
        for s in ["select * from t into outfile '/tmp/x'", "select get_lock('a', 1)"] {
            assert_eq!(ask(s, Mysql).as_deref(), Some(ANALYZE_UNDONE_ASK), "{s}");
        }
        for s in [
            "select count(*), max(created_at), coalesce(name, '') from t where id in (1, 2) and exists (select 1 from u)",
            "select archive_old_orders()",
            "select * from archive_rows() as (a int, b text)",
            "select trim(both archive() from x) from t",
            "select * from t offset 0 rows fetch next archive_rows() rows only",
            // Built-ins a rollback undoes or that change nothing
            "select pg_sleep(1)",
            "select set_config('a.b', 'c', false)",
            "select xmlelement(name a), range_merge(int4range(1, 2), int4range(3, 4))",
            "update orders set note = archive_old_orders() where id = 1",
            "update t set (a, b) = (1, 2) where id = 1",
            "insert into t (a, b) values (1, lower('x')) on conflict (a) do nothing",
        ] {
            assert_eq!(ask(s, Postgres), None, "{s}");
        }
        assert_eq!(ask("select g()", Mysql), None);
        assert_eq!(ask("insert into t (a) value (1)", Mysql), None);
        // Writes: an UPDATE / DELETE without WHERE (every row locked until the rollback)
        assert_eq!(ask("delete from t where id = 1", Postgres), None);
        assert_eq!(ask("delete from t", Postgres).as_deref(), Some("DELETE without WHERE changes every row, holding their locks until the rollback undoes it"));
        assert_eq!(ask("delete t from t", Mysql).as_deref(), Some("DELETE without WHERE changes every row, holding their locks until the rollback undoes it; a MyISAM or MEMORY table keeps the change"));
        // Not wrapped in a transaction: every write, as before
        assert_eq!(ask("delete from t where id = 1", DbKind::Sqlite).as_deref(), Some("it changes data"));
        assert_eq!(ask("delete from t", DbKind::Sqlite).as_deref(), Some("DELETE without WHERE changes every row"));
        assert_eq!(ask("select f()", DbKind::Sqlite), None);
    }

    /// What Output says after the rolled-back run: nothing for a read, a caveat for a write, a warning for what stays
    #[test]
    fn explain_analyze_note_says_what_the_rollback_left() {
        assert_eq!(explain_analyze_note("select * from t", Postgres), None);
        assert_eq!(explain_analyze_note("select archive()", Mysql), None);
        for s in ["update t set a = 1", "update t set a = f(1) where id = 1"] {
            let (warn, text) = explain_analyze_note(s, Postgres).unwrap();
            assert!(!warn && text.contains("its table changes were undone, but not what a trigger or function did"), "{text}");
        }
        let (warn, text) = explain_analyze_note("select nextval('s')", Postgres).unwrap();
        assert!(warn && text.contains("what it did outside the transaction stays"), "{text}");
    }
}
