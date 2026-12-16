//! Each console tab gets its own dedicated connection (session).
//! - SELECT-like statements fetch 500 rows at a time (fewer when they reach db::PAGE_BYTES) via a server cursor (DECLARE/FETCH) → "load more"
//! - The backend PID is known, so a running query can be cancelled with pg_cancel_backend
use crate::backend::{Backend, dispatch};
use crate::db::{pg_columns, pg_origins, pg_values, query_result, ColumnInfo, QueryResult};
use crate::error::{AppError, AppResult};
use futures::TryStreamExt;
use sqlx::pool::PoolConnection;
use sqlx::postgres::{PgConnection, PgPool, PgRow};
use sqlx::{Column, Either, Executor, Postgres, Row, Statement, TypeInfo};
use serde_json::Value;
use std::time::Instant;

const CURSOR: &str = "dbtool_cur";
/// When switching from Manual → Auto is blocked
pub const PENDING_TX: &str = "There are uncommitted changes — commit or roll back first";
/// Explain Analyse runs the statement between these and rolls it back (Session::explain_wrap): in a transaction of its own, or in a
/// savepoint of the one that is open
pub const EXPLAIN_BEGIN: [&str; 2] = ["BEGIN", "ROLLBACK"];
pub const EXPLAIN_SAVEPOINT: [&str; 2] = ["SAVEPOINT qurry_explain", "ROLLBACK TO SAVEPOINT qurry_explain"];
/// A result grid's edits in the console's transaction (Session::submit): set, undo when one fails, release
const SUBMIT_SAVEPOINT: [&str; 3] = ["SAVEPOINT qurry_submit", "ROLLBACK TO SAVEPOINT qurry_submit", "RELEASE SAVEPOINT qurry_submit"];
/// A read of whole values in the open transaction (PgSession::read_values, MySession::read_values): set, undo when it fails, release
pub(crate) const VALUES_SAVEPOINT: [&str; 3] = ["SAVEPOINT qurry_values", "ROLLBACK TO SAVEPOINT qurry_values", "RELEASE SAVEPOINT qurry_values"];
/// A COMMIT of a PostgreSQL transaction an earlier error aborted: the server rolled it back
const ABORTED_COMMIT: &str =
    "Not committed: an earlier statement in this transaction failed, so PostgreSQL rolled back the whole transaction and none of its changes were saved. Run the changes again (without the failing statement).";

pub struct PgSession {
    conn: PoolConnection<Postgres>,
    pub pid: i32,
    cursor_open: bool,
    cursor_sql: String,
    columns: Vec<ColumnInfo>,
    /// Where the cursor's columns come from (db::pg_origins), for editing the result (crate::editable). Empty for a result read without a cursor
    pub(crate) origins: Vec<Option<(u32, i16)>>,
    /// Tx: Manual mode (DataGrip). Statements accumulate in a transaction until Commit / Roll back
    manual: bool,
    /// Whether a transaction is open in Manual mode
    pub in_tx: bool,
    /// A change ran in the open transaction (audit::is_change, as MySession::changed)
    changed: bool,
    /// Last time the cursor was used (closed when unused for long). By the wall clock: an Instant stops while the Mac sleeps
    cursor_used: std::time::SystemTime,
    /// Whether the cursor was closed for being unused (reopened on load more)
    idle_closed: bool,
    /// Rows read through the cursor for the current result (OFFSET when reopening)
    fetched: usize,
    /// The session's time zone for timestamptz (db::pg_values): read once, again after a statement that may change it (zone_change)
    zone: Option<crate::zone::Zone>,
    /// Such a statement ran since the transaction began: its end may change the zone back
    zone_set: bool,
    /// Session::abandoned
    abandoned: bool,
    /// Characters of a long value a cursor reads from now (store::grid_cut_chars, Session::set_cut), 0 = whole values
    cut: usize,
    /// How the open cursor reads each column (cut_projection), empty when it reads whole values; cut_at = the cut it was declared with
    cut_cols: Vec<CutAs>,
    cut_at: usize,
    /// The cursor reads a result again after rows already read (reopen, #239): in a read-only transaction, so a function in it that
    /// writes can't change anything again. Until the next statement
    reread: bool,
    /// A connection of its own reading an earlier result again (Session::reread `own`): the search_path to set back before it goes
    /// back to the pool
    restore_path: Option<String>,
    /// The cursor was declared as the statement is, with nothing known of its columns (whole values: no describe): its first rows
    /// say whether one needs the server's text, or the server's refusal to send them in binary does (fetch_chunk)
    probing: bool,
    /// The open cursor was declared as the statement is (declare, whole values): a FETCH the server refuses to send in binary may
    /// have it declared through the wrap (fetch_chunk)
    as_is: bool,
    /// The statement the cursor is of has such a column: declared through the wrap, whatever the cut (rewrap). With its text,
    /// so the next run of it is declared so at once
    text_wrap: Option<String>,
    /// The settings set in the session when it opened (SESSION_SETTINGS: the startup script's, the Time zone option's), which
    /// holds_state compares with. None: the server couldn't say (a PostgreSQL-compatible one without pg_settings)
    settings: Option<String>,
}

/// The session's settings with source `session` (SET, set_config(…, false)), but the schema (picked again: app::release_idle)
const SESSION_SETTINGS: &str = "coalesce((select string_agg(name || '=' || setting, E'\\n' order by name) from pg_catalog.pg_settings where source = 'session' and name <> 'search_path'), '')";

/// A custom setting (`app.tenant`) isn't in pg_settings: the names a function of the database sets (`set_config('app.tenant', …)`,
/// `SET app.tenant …`) are read from their bodies, and one with a value in the session counts (PgSession::holds_state)
const CUSTOM_SET: &str = r"(?:set_config\s*\(\s*'|\mset\s+(?:session\s+)?)([a-z_][a-z0-9_$]*\.[a-z0-9_$.]+)";

/// How a cursor wrapped by cut_projection reads a column
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum CutAs {
    /// As it is
    Whole,
    /// Its first cut + 1 characters: more than cut means it was cut
    Text,
    /// Its text form's first cut + 1 characters; one not cut decodes as the whole value does (db::pg_value's compact form)
    Json,
    /// Its first 65 bytes: db::pg_value shows 64 and … after them, so nothing changes and nothing is flagged
    Bytes,
}

/// The statement that reads long values cut (#183) and has the server write as text the values db::pg_value has no decoder for
/// (#242): `SELECT <proj> FROM (<query>) AS qurry_page(c1, c2, …)`, each column named as in the query again. The positional
/// names take duplicate and empty ones. columns = the query's (described). cut 0: whole values, only the server's text. None
/// when no column needs either
pub(crate) fn cut_projection(query: &str, columns: &[ColumnInfo], cut: usize) -> Option<(String, Vec<CutAs>)> {
    let k = cut + 1;
    let mut wrapped = false;
    let (exprs, how): (Vec<String>, Vec<CutAs>) = columns
        .iter()
        .enumerate()
        .map(|(i, c)| {
            let n = format!("c{}", i + 1);
            let (e, how) = match c.type_name.to_uppercase().as_str() {
                // What db::pg_value decodes itself, and shows in its own form (numbers, dates, their arrays); every type when nothing is cut
                _ if cut == 0 && crate::db::decodes(&c.type_name) => (n, CutAs::Whole),
                "TEXT" | "VARCHAR" | "NAME" | "XML" => (format!("pg_catalog.left({n}::text, {k})"), CutAs::Text),
                // An extension's type, known by its name alone: through its output function, never a cast (a cast to text of a
                // type someone else named citext is their function)
                "CITEXT" => (format!("CASE WHEN {n} IS DISTINCT FROM NULL THEN pg_catalog.left(pg_catalog.format('%s', {n}), {k}) END"), CutAs::Text),
                // char(n), which sqlx names CHAR (the one-byte "char" is "CHAR" in quotes, read as any other type below): its cast to text drops the
                // padding db::pg_value shows, its output function keeps it
                "CHAR" | "BPCHAR" => (format!("pg_catalog.left(pg_catalog.textin(pg_catalog.bpcharout({n})), {k})"), CutAs::Text),
                "JSON" | "JSONB" => (format!("pg_catalog.left({n}::text, {k})"), CutAs::Json),
                "BYTEA" => (format!("pg_catalog.substring({n}, 1, 65)"), CutAs::Bytes),
                _ if crate::db::decodes(&c.type_name) => (n, CutAs::Whole),
                // Any other type (arrays, interval, ranges, composites, …) as the server prints it: format's %s is the type's
                // output function (a cast to text is not, for inet), and says '' for NULL
                _ if cut == 0 => (format!("CASE WHEN {n} IS DISTINCT FROM NULL THEN pg_catalog.format('%s', {n}) END"), CutAs::Whole),
                _ => (format!("CASE WHEN {n} IS DISTINCT FROM NULL THEN pg_catalog.left(pg_catalog.format('%s', {n}), {k}) END"), CutAs::Text),
            };
            wrapped |= e != format!("c{}", i + 1);
            let named = match c.name.is_empty() {
                true => e,
                false => format!("{e} AS {}", crate::sql::quote_ident(crate::store::DbKind::Postgres, &c.name)),
            };
            (named, how)
        })
        .unzip();
    if !wrapped {
        return None;
    }
    let names = (1..=columns.len()).map(|i| format!("c{i}")).collect::<Vec<_>>().join(", ");
    Some((format!("SELECT {} FROM (\n{query}\n) AS qurry_page({names})", exprs.join(", ")), how))
}

/// db::row_bound's width of a PostgreSQL column read whole: numbers (not NUMERIC, any length), dates and times, UUID
fn fixed_bytes(ty: &str) -> Option<usize> {
    let fixed = ["BOOL", "INT2", "INT4", "INT8", "OID", "FLOAT4", "FLOAT8", "DATE", "TIME", "TIMETZ", "TIMESTAMP", "TIMESTAMPTZ", "UUID"];
    fixed.contains(&ty.to_uppercase().as_str()).then_some(crate::db::FIXED_BYTES)
}

/// Cut the cells longer than `at` characters (left() counts characters, not bytes) and say which: [row, column]. A JSON cell
/// that isn't cut decodes as the whole value does
pub(crate) fn cut_cells(rows: &mut [Vec<Value>], how: &[CutAs], at: usize) -> Vec<[usize; 2]> {
    let mut cut = Vec::new();
    for (r, row) in rows.iter_mut().enumerate() {
        for (c, v) in row.iter_mut().enumerate() {
            let (Some(h @ (CutAs::Text | CutAs::Json)), Value::String(s)) = (how.get(c), &mut *v) else { continue };
            if let Some((end, _)) = s.char_indices().nth(at) {
                s.truncate(end);
                cut.push([r, c]);
            } else if *h == CutAs::Json
                && let Ok(j) = serde_json::from_str::<Value>(s)
            {
                *s = j.to_string();
            }
        }
    }
    cut
}

/// Why loading more needs a new session: saving the source's settings, Disconnect and the idle drop close the tab sessions (app::drop_pool)
pub const RECONNECTED: &str = "the data source reconnected";
/// Why a data source reconnects: after RECONNECTED's reason and action, for Details
pub const RECONNECTED_WHY: &str = "A data source reconnects when its settings are saved, it is disconnected or dropped for being idle, or its connection is lost; the result's session ended with the old connection.";

/// A result with more rows to load, kept outside its session so loading more can reopen it on a new one after the session was
/// closed (AppState::fetch_more)
#[derive(Clone, Debug)]
pub struct More {
    pub sql: String,
    /// Rows read so far (the OFFSET to reopen at)
    pub fetched: usize,
    /// Read in the user's transaction (Manual, or BEGIN in Auto): it ended with the old session, so the rows may not line up
    pub tx: bool,
    /// The console's schema it ran in: PostgreSQL search_path, MySQL database() ("" when none is selected). None: it couldn't be read
    pub schema: Option<String>,
}

/// In Auto mode, a cursor whose result was not fully read is closed after this long unused.
/// While the cursor is open, the transaction is open too (idle in transaction) and blocks VACUUM/DDL
pub const CURSOR_IDLE: std::time::Duration = std::time::Duration::from_secs(60);

pub fn strip_comments_lead(sql: &str) -> String {
    let mut s = sql.trim_start();
    loop {
        if let Some(rest) = s.strip_prefix("--") {
            s = rest.split_once('\n').map(|x| x.1).unwrap_or("").trim_start();
        } else if let Some(rest) = s.strip_prefix("/*") {
            s = rest.split_once("*/").map(|x| x.1).unwrap_or("").trim_start();
        } else {
            return s.to_lowercase();
        }
    }
}

/// Whether a COMMIT / ROLLBACK / END / ABORT (s = strip_comments_lead(sql)) ends with AND CHAIN, which opens a new transaction
/// right away: `commit and chain`, `rollback work and chain`, `end transaction /* x */ and chain` (not AND NO CHAIN)
pub(crate) fn chains(s: &str) -> bool {
    let mut rest = s;
    let mut words = Vec::new();
    while words.len() < 4 {
        rest = rest.trim_start();
        if let Some(r) = rest.strip_prefix("--").or_else(|| rest.strip_prefix('#')) {
            rest = r.split_once('\n').map_or("", |x| x.1);
        } else if let Some(r) = rest.strip_prefix("/*") {
            rest = r.split_once("*/").map_or("", |x| x.1);
        } else {
            let n = rest.find(|c: char| !c.is_alphanumeric() && c != '_').unwrap_or(rest.len());
            if n == 0 {
                break;
            }
            words.push(&rest[..n]);
            rest = &rest[n..];
        }
    }
    let after = if matches!(words.get(1), Some(&"work" | &"transaction")) { 2 } else { 1 };
    matches!(words.get(after..), Some(["and", "chain", ..]))
}

/// How a statement may change the session's TimeZone: (sets: `SET [LOCAL] TIME ZONE`, `SET timezone`, `set_config('TimeZone', …)`,
/// `RESET`, `DISCARD ALL`, a procedure or DO block; ends: the end of a transaction, which undoes a SET LOCAL or a rolled-back SET).
/// Words in a comment or a string count too: the zone is then only read again
fn zone_change(sql: &str) -> (bool, bool) {
    let s = strip_comments_lead(sql);
    let word = s.split(|c: char| !c.is_ascii_alphabetic()).next().unwrap_or("");
    let sets = ["call", "do", "execute"].contains(&word) || ["zone", "set_config", "reset", "discard"].iter().any(|k| s.contains(k));
    (sets, ["rollback", "commit", "end", "abort"].contains(&word))
}

pub fn is_select_like(sql: &str) -> bool {
    let s = strip_comments_lead(sql);
    ["select", "with", "values", "table", "("].iter().any(|k| s.starts_with(k))
}

/// Whether the text changes the session's settings (SET, RESET, USE: search_path, the database …; a MySQL variable set with
/// `select @v := …`), which a new connection doesn't have
pub fn sets_session(sql: &str, kind: crate::store::DbKind) -> bool {
    crate::sql::split_statements(sql, kind).into_iter().any(|(a, b)| {
        let s = strip_comments_lead(&sql[a..b]);
        let first = s.split(|c: char| !c.is_alphanumeric() && c != '_').next().unwrap_or("");
        // `:=` inside a string counts too: then the user runs it again, which is safe
        ["set", "reset", "use"].contains(&first) || (kind == crate::store::DbKind::Mysql && s.contains(":="))
    })
}

/// A SET (or SET LOCAL / SESSION, PostgreSQL's RESET) of a setting that only limits or tunes how a statement runs, never what it
/// returns: timeouts, memory, the planner, the application name. Running the statement again on a new connection without it gives the
/// same rows, so it doesn't count as a setting a new connection lacks (session_state) nor as a later change (changes_session)
fn tunes_only(sql: &str) -> bool {
    const TUNING: &[&str] = &[
        // PostgreSQL
        "statement_timeout", "lock_timeout", "idle_in_transaction_session_timeout", "idle_session_timeout", "transaction_timeout",
        "work_mem", "maintenance_work_mem", "hash_mem_multiplier", "temp_buffers", "application_name", "jit", "random_page_cost",
        "seq_page_cost", "cpu_tuple_cost", "effective_cache_size", "effective_io_concurrency", "max_parallel_workers_per_gather",
        "parallel_setup_cost", "parallel_tuple_cost", "client_min_messages", "plan_cache_mode", "geqo",
        // MySQL
        "max_execution_time", "max_statement_time", "lock_wait_timeout", "innodb_lock_wait_timeout", "net_read_timeout", "net_write_timeout",
        "sort_buffer_size", "join_buffer_size", "tmp_table_size", "max_heap_table_size", "optimizer_switch",
    ];
    let s = strip_comments_lead(sql);
    let mut words = s.split(|c: char| !c.is_alphanumeric() && c != '_' && c != '@' && c != '.').filter(|w| !w.is_empty());
    if !matches!(words.next(), Some("set" | "reset")) {
        return false;
    }
    let mut name = words.next().unwrap_or("");
    if ["local", "session"].contains(&name) {
        name = words.next().unwrap_or("");
    }
    let name = name.trim_start_matches("@@").trim_start_matches("session.").trim_start_matches("local.");
    // One setting per statement only (MySQL's SET a = 1, b = 2 may set others)
    !s.contains(',') && (TUNING.contains(&name) || name.starts_with("enable_"))
}

/// The kind of the first statement in the text that leaves the session with state a new connection lacks (its first word: SET,
/// CREATE for a temporary table, SELECT for set_config(), CALL …), which then holds for as long as the session (SessionEntry::changed):
/// sets_session, and anything that is neither a read nor a plain change of data or schema. Not transaction control (SET
/// TRANSACTION too: a transaction's own reads and writes are asked of the server, Session::tx_wrote), a statement that only picks
/// the schema (SET search_path, USE: Session::reopen sets it again), a read, a row change or DDL on a table that isn't temporary
/// (the data, not the session), or EXPLAIN
pub(crate) fn session_state(sql: &str, kind: crate::store::DbKind) -> Option<String> {
    crate::sql::split_statements(sql, kind).into_iter().find_map(|(a, b)| {
        let one = &sql[a..b];
        let s = strip_comments_lead(one);
        let mut words = s.split(|c: char| !c.is_alphanumeric() && c != '_').filter(|w| !w.is_empty());
        let (first, second) = (words.next().unwrap_or(""), words.next().unwrap_or(""));
        let tx = ["begin", "start", "commit", "rollback", "end", "abort", "savepoint", "release"].contains(&first) || (first == "set" && second == "transaction");
        let temporary = s.split(|c: char| !c.is_alphanumeric() && c != '_').any(|w| w == "temp" || w == "temporary");
        let data = ["insert", "update", "delete", "merge", "replace", "truncate", "copy", "comment", "grant", "revoke", "analyze", "vacuum", "refresh", "cluster", "reindex", "alter", "drop", "create", "explain"].contains(&first) && !temporary;
        let state = !first.is_empty() && !tx && !picks_schema(one) && !tunes_only(one) && (sets_session(one, kind) || (!data && !crate::guard::is_read(one, kind)));
        state.then(|| first.to_uppercase())
    })
}

/// Whether the text changes data or the session (anything not a read), so an earlier result's next rows read again wouldn't line
/// up (Kept::later). Not transaction control, nor a statement that only picks the schema
pub(crate) fn changes_session(sql: &str, kind: crate::store::DbKind) -> bool {
    crate::sql::split_statements(sql, kind).into_iter().any(|(a, b)| {
        let one = &sql[a..b];
        let s = strip_comments_lead(one);
        let first = s.split(|c: char| !c.is_alphanumeric() && c != '_').find(|w| !w.is_empty()).unwrap_or("");
        let tx = ["begin", "start", "commit", "rollback", "end", "abort", "savepoint", "release"].contains(&first);
        !first.is_empty() && !tx && !picks_schema(one) && !tunes_only(one) && (sets_session(one, kind) || !crate::guard::is_read(one, kind))
    })
}

/// Whether the text may leave the session with something a new connection lacks or can't be given again, so a console that ran
/// it keeps its connection (app::release_idle, #268): anything but a read, transaction control or a schema pick. Wider than
/// session_state: a row change too (currval, LAST_INSERT_ID(), ROW_COUNT() are the connection's), and a setting that only tunes
/// (a statement_timeout the user set must not go away)
pub(crate) fn binds_session(sql: &str, kind: crate::store::DbKind) -> bool {
    crate::sql::split_statements(sql, kind).into_iter().any(|(a, b)| {
        let one = &sql[a..b];
        let s = strip_comments_lead(one);
        let first = s.split(|c: char| !c.is_alphanumeric() && c != '_').find(|w| !w.is_empty()).unwrap_or("");
        let tx = ["begin", "start", "commit", "rollback", "end", "abort", "savepoint", "release"].contains(&first);
        !first.is_empty() && !tx && !picks_schema(one) && (sets_session(one, kind) || !crate::guard::is_read(one, kind))
    })
}

/// Whether a statement of the text picks the schema (picks_schema): the tab's next session after app::release_idle gets it again
pub(crate) fn picks_any_schema(sql: &str, kind: crate::store::DbKind) -> bool {
    crate::sql::split_statements(sql, kind).into_iter().any(|(a, b)| picks_schema(&sql[a..b]))
}

/// One statement that only picks the schema (SET / RESET search_path, USE): Session::reopen sets it again, and Manual mode runs it
/// outside the transaction (PgSession::run_inner), so a Roll back doesn't undo it
fn picks_schema(sql: &str) -> bool {
    let s = strip_comments_lead(sql);
    let mut words = s.split(|c: char| !c.is_alphanumeric() && c != '_').filter(|w| !w.is_empty());
    let (first, second) = (words.next().unwrap_or(""), words.next().unwrap_or(""));
    (first == "use" && words.next().is_none()) || (["set", "reset"].contains(&first) && second == "search_path")
}

/// A read that takes no row locks (guard::is_read: no side-effect call either), and no transaction statement or SET: it doesn't
/// open Manual mode's transaction (PgSession::reading_first)
pub(crate) fn plain_read(sql: &str, kind: crate::store::DbKind) -> bool {
    reads(sql, kind) && !crate::guard::locks_rows(sql, kind)
}

/// A plain read but for the row locks it takes (FOR UPDATE / SHARE)
fn locking_read(sql: &str, kind: crate::store::DbKind) -> bool {
    reads(sql, kind) && crate::guard::locks_rows(sql, kind)
}

/// A read (guard::is_read) that is no transaction statement or SET
fn reads(sql: &str, kind: crate::store::DbKind) -> bool {
    let s = strip_comments_lead(sql);
    let word = s.split(|c: char| !c.is_ascii_alphabetic()).next().unwrap_or("");
    let tx = ["begin", "start", "commit", "rollback", "end", "abort", "savepoint", "release", "set", "xa"].contains(&word);
    !tx && crate::guard::is_read(sql, kind)
}

/// A read that runs before Manual mode's transaction opens, in one of its own (PgSession::reading_first): a plain read, but not a
/// SELECT that only calls functions (guard::calls_only), which may leave something for the transaction
pub(crate) fn reads_first(sql: &str, kind: crate::store::DbKind) -> bool {
    plain_read(sql, kind) && !crate::guard::calls_only(sql, kind)
}

/// A read run outside the console's transaction (PgSession::reading_first) runs in a read-only one, so a function in it that
/// writes can't commit by itself: the server refuses it (PostgreSQL 25006, MySQL 1792), and the error says how to run it
pub(crate) fn read_first_refused(e: AppError) -> AppError {
    read_only_refused(e, qurry_shared::errors::READ_FIRST_WROTE)
}

/// What a result read again after its rows (reopen, #239) says when the statement tried to write in its read-only transaction
pub(crate) const REREAD_WROTE: &str = "Nothing was changed: loading more ran it again in a read-only transaction and it tried to change data (a function that writes?). Run it again on its own to load more rows.";

/// A statement refused in a read-only transaction (PostgreSQL 25006, MySQL 1792), with `why` after the server's words
pub(crate) fn read_only_refused(e: AppError, why: &str) -> AppError {
    let code = match &e {
        AppError::Db(sqlx::Error::Database(d)) => d.code().map(|c| c.to_string()),
        _ => None,
    };
    if code.as_deref() == Some("25006") || crate::mysql::error_number(&e) == Some(1792) {
        e.wrapped(format!("{e}\n{why}"))
    } else {
        e
    }
}

/// EXPLAIN (GENERIC_PLAN) of a statement with $1 … has no values to bind, which the extended protocol expects: it goes over the simple protocol.
/// One statement only (the simple protocol would run everything after a `;` too)
pub fn is_generic_plan(sql: &str) -> bool {
    let s = strip_comments_lead(sql);
    s.starts_with("explain") && s.contains("generic_plan") && !strip_trailing_semicolon(&s).contains(';')
}

fn strip_trailing_semicolon(sql: &str) -> &str {
    sql.trim_end().trim_end_matches(';').trim_end()
}

impl PgSession {
    pub async fn open(pool: &PgPool) -> AppResult<Self> {
        let mut conn = pool.acquire().await?;
        // The settings in the same round trip; a server that can't answer them still opens the session
        let (pid, settings) = match sqlx::query(&format!("select pg_backend_pid(), {SESSION_SETTINGS}")).persistent(false).fetch_one(&mut *conn).await {
            Ok(r) => (r.try_get::<i32, _>(0)?, r.try_get::<String, _>(1).ok()),
            Err(sqlx::Error::Database(_)) => (sqlx::query_scalar("select pg_backend_pid()").fetch_one(&mut *conn).await?, None),
            Err(e) => return Err(e.into()),
        };
        Ok(Self { conn, pid, cursor_open: false, cursor_sql: String::new(), columns: Vec::new(), origins: Vec::new(), manual: false, in_tx: false, changed: false, cursor_used: std::time::SystemTime::now(), idle_closed: false, fetched: 0, zone: None, zone_set: false, abandoned: false, cut: 0, cut_cols: Vec::new(), cut_at: 0, reread: false, restore_path: None, probing: false, as_is: false, text_wrap: None, settings })
    }

    /// Session::holds_state, in one round trip: a setting changed since it opened (a custom one set: CUSTOM_SET), an advisory
    /// lock, a temporary table, LISTEN, a cursor or an SQL-level prepared statement
    async fn holds_state(&mut self) -> bool {
        let Some(settings) = &self.settings else { return true };
        let sql = format!(
            "select {SESSION_SETTINGS} <> $1 \
             or exists (select from pg_catalog.pg_locks where pid = pg_catalog.pg_backend_pid() and locktype = 'advisory') \
             or exists (select from pg_catalog.pg_class where relnamespace = pg_catalog.pg_my_temp_schema()) \
             or exists (select from pg_catalog.pg_listening_channels()) \
             or exists (select from pg_catalog.pg_cursors where name <> '') \
             or exists (select from pg_catalog.pg_prepared_statements where from_sql) \
             or exists (select from (select distinct m[1] as n from pg_catalog.pg_proc p, pg_catalog.regexp_matches(p.prosrc, $2, 'gi') m where p.oid >= 16384) c \
                        where coalesce(pg_catalog.current_setting(c.n, true), '') <> '')"
        );
        sqlx::query_scalar(&sql).bind(settings).bind(CUSTOM_SET).persistent(false).fetch_one(&mut *self.conn).await.unwrap_or(true)
    }

    /// keep-alive: so idle session connections are not dropped
    pub async fn ping(&mut self) {
        let _ = self.conn.execute("select 1").await;
    }

    /// Whether a user-opened transaction exists (Manual mode once a statement opened it, or BEGIN run directly in Auto). The cursor
    /// then only uses savepoints and never ends the user's transaction with COMMIT/ROLLBACK. A read that runs before it
    /// (reading_first) has a cursor transaction of its own, as in Auto
    fn user_tx(&self) -> bool {
        self.in_tx
    }

    pub async fn close_cursor(&mut self) {
        if self.cursor_open {
            // A cursor inside the user's transaction is only closed (committing would silently finalize the user's changes)
            let sql = if self.user_tx() { "CLOSE dbtool_cur" } else { "CLOSE dbtool_cur; COMMIT" };
            let _ = self.conn.execute(sql).await;
            self.cursor_open = false;
        }
    }

    /// Close a cursor unused for long and end its transaction: in Auto mode, and that of a read run before Manual mode's
    /// transaction opened (reading_first). A cursor in the user's transaction is left alone.
    /// Within 5s, like the keep-alive ping: through a tunnel that stopped forwarding it would wait forever, holding the session
    /// and housekeeping (keep-alive and auto-disconnect of every source). → whether it closed one; None when the close didn't
    /// answer in time (the session is then given up: app::housekeeping)
    pub async fn close_idle_cursor(&mut self, idle: std::time::Duration) -> Option<bool> {
        if self.cursor_open && !self.user_tx() && crate::app::idle_for(self.cursor_used, idle) {
            tokio::time::timeout(std::time::Duration::from_secs(5), self.close_cursor()).await.ok()?;
            self.idle_closed = true;
            return Some(true);
        }
        Some(false)
    }

    /// On tab close: clean up the cursor and transaction and return a clean connection to the pool
    pub async fn discard(&mut self) {
        self.close_cursor().await;
        if self.manual || self.in_tx {
            let _ = self.conn.execute("ROLLBACK").await;
            self.in_tx = false;
        }
        if let Some(path) = self.restore_path.take()
            && sqlx::query("select pg_catalog.set_config('search_path', $1, false)").bind(&path).persistent(false).execute(&mut *self.conn).await.is_err()
        {
            self.conn.close_on_drop();
        }
    }

    /// A read-only refusal said as reading_first or reread has it
    fn refused(&self, e: AppError) -> AppError {
        match (self.reading_first(), self.reread) {
            (true, _) => read_first_refused(e),
            (false, true) => read_only_refused(e, REREAD_WROTE),
            _ => e,
        }
    }

    /// Undo a cursor-side failure: inside the user's transaction, only back to the savepoint (the transaction survives)
    async fn rollback(&mut self) {
        let sql = if self.user_tx() { "ROLLBACK TO SAVEPOINT dbtool_sp" } else { "ROLLBACK" };
        let _ = self.conn.execute(sql).await;
        self.cursor_open = false;
    }

    pub fn in_tx(&self) -> bool {
        self.in_tx
    }

    /// Switch Tx mode. Do not switch to Auto if there are uncommitted changes (Commit or Roll back first)
    pub async fn set_manual(&mut self, manual: bool) -> AppResult<()> {
        if !manual && self.in_tx {
            return Err(AppError::Msg(PENDING_TX.into()));
        }
        self.close_cursor().await;
        self.manual = manual;
        Ok(())
    }

    pub async fn commit(&mut self) -> AppResult<()> {
        self.close_cursor().await;
        self.refuse_aborted_commit().await?;
        let r = self.conn.execute("COMMIT").await;
        // A failed COMMIT (e.g. a deferred foreign key) ends the transaction too: PostgreSQL rolls it back
        self.in_tx = false;
        self.zone_tx_ended();
        r?;
        Ok(())
    }

    /// A SET LOCAL TIME ZONE (or a SET the rollback undoes) ends with the transaction
    fn zone_tx_ended(&mut self) {
        if std::mem::take(&mut self.zone_set) {
            self.zone = None;
        }
    }

    pub async fn rollback_tx(&mut self) -> AppResult<()> {
        self.close_cursor().await;
        self.zone_tx_ended();
        self.conn.execute("ROLLBACK").await?;
        self.in_tx = false;
        Ok(())
    }

    /// PostgreSQL answers COMMIT of a transaction an error aborted with ROLLBACK, not an error: end it so and say so (an error,
    /// so the console and the Production log don't read it as committed)
    async fn refuse_aborted_commit(&mut self) -> AppResult<()> {
        if !self.in_tx {
            return Ok(());
        }
        match self.conn.execute("SELECT 1").await {
            Err(sqlx::Error::Database(d)) if d.code().as_deref() == Some("25P02") => {
                self.conn.execute("ROLLBACK").await?;
                self.in_tx = false;
                Err(AppError::Msg(ABORTED_COMMIT.into()))
            }
            // The session is gone (the server ended it after it sat idle in the transaction, a lost connection): the COMMIT isn't
            // sent, and the error says why (app::recover)
            Err(e) => {
                let e = AppError::Db(e);
                if crate::app::is_conn_lost(&e) { Err(e) } else { Ok(()) }
            }
            Ok(_) => Ok(()),
        }
    }

    /// Sync the state when the user runs BEGIN / COMMIT / ROLLBACK directly (`ok`: it ran without error). One that ran with
    /// AND CHAIN opens the next transaction at once; a failed COMMIT AND CHAIN leaves none open
    fn track_tx_keywords(&mut self, sql: &str, ok: bool) {
        let s = strip_comments_lead(sql);
        if s.starts_with("begin") || s.starts_with("start transaction") {
            self.in_tx = true;
        } else if ["commit", "rollback", "end", "abort"].iter().any(|k| s.starts_with(k)) && !s.starts_with("rollback to") {
            self.in_tx = ok && chains(&s);
            self.changed = false;
        }
    }

    pub async fn run(&mut self, sql: &str, limit: usize) -> AppResult<QueryResult> {
        if !self.in_tx {
            self.changed = false;
        }
        // A plain read doesn't open the Manual transaction (reading_first)
        let read_first = self.reading_first() && reads_first(sql, crate::store::DbKind::Postgres);
        // Before (its own rows, e.g. `select set_config('TimeZone', …), now()`, read it anew) and after (a SET has no rows)
        let (sets, ends) = zone_change(sql);
        if sets || (ends && self.zone_set) {
            self.zone = None;
        }
        let mut r = self.run_inner(sql, limit, read_first).await;
        if sets {
            (self.zone, self.zone_set) = (None, true);
        }
        // ROLLBACK TO SAVEPOINT keeps the transaction (and a SET LOCAL before the savepoint)
        if ends && !strip_comments_lead(sql).starts_with("rollback to") {
            self.zone_tx_ended();
        }
        if let Ok(q) = &mut r {
            q.in_transaction = self.in_tx;
            self.changed |= self.in_tx && crate::audit::is_change(sql, crate::store::DbKind::Postgres);
        }
        if read_first { r.map_err(read_first_refused) } else { r }
    }

    /// Manual mode with no transaction open yet (#106 on Production, #267 everywhere): a plain read (plain_read) runs as in Auto,
    /// in a read-only transaction of its own that ends with it (its cursor's after CURSOR_IDLE), and the transaction opens at the
    /// first other statement. So a forgotten SELECT holds no snapshot (VACUUM) or table locks (an ALTER TABLE would wait behind
    /// them, and every query behind it) until someone commits, and nothing shows as pending; a change still stays pending until
    /// Commit / Roll back. A BEGIN typed first opens the transaction as before, for reads that must see one snapshot
    fn reading_first(&self) -> bool {
        self.manual && !self.in_tx
    }

    async fn run_inner(&mut self, sql: &str, limit: usize, read_first: bool) -> AppResult<QueryResult> {
        self.close_cursor().await;
        self.reread = false;
        self.idle_closed = false;
        self.origins.clear();
        let start = Instant::now();
        // A schema switch stays out of Manual mode's transaction (picks_schema; `sql` is one statement here)
        if self.manual && !self.in_tx && !read_first && !strip_comments_lead(sql).starts_with("begin") && !picks_schema(sql) {
            self.conn.execute("BEGIN").await?;
            self.in_tx = true;
        }
        if crate::audit::tx_end(sql) == Some("COMMIT") {
            self.refuse_aborted_commit().await?;
        }
        if is_select_like(sql) {
            self.columns.clear();
            self.text_wrap = self.text_wrap.take().filter(|t| t == sql);
            match self.declare(strip_trailing_semicolon(sql)).await {
                Ok(_) => {
                    self.cursor_sql = sql.to_string();
                    self.fetched = 0;
                    let mut r = self.fetch(limit).await?;
                    r.elapsed_ms = start.elapsed().as_millis() as u64;
                    return Ok(r);
                }
                Err(e) => {
                    // The session is gone (the server ended it, idle in the transaction): its error says why, the retry below wouldn't
                    if crate::app::is_conn_lost(&e) {
                        return Err(e);
                    }
                    // Statements DECLARE cannot take (e.g. WITH ... DELETE) → run normally. A real error will surface again below.
                    self.rollback().await;
                }
            }
        }
        if read_first {
            // A read DECLARE can't take (several statements, SHOW, EXPLAIN): read-only too, ended with it
            self.conn.execute("BEGIN READ ONLY").await?;
            let r = self.run_direct(sql, limit, start).await;
            let _ = self.conn.execute(if r.is_ok() { "COMMIT" } else { "ROLLBACK" }).await;
            return r;
        }
        let r = self.run_direct(sql, limit, start).await;
        self.track_tx_keywords(sql, r.is_ok());
        r
    }

    /// Short transaction for the cursor. Inside a user transaction (Manual, or BEGIN run directly in Auto), protected by a savepoint;
    /// a read before Manual mode's transaction opens (reading_first) can't write. With a cut (Session::set_cut) long values are read
    /// cut and the values db::pg_value has no decoder for as the server's text (declare_cut); so is a statement known to have
    /// such values (text_wrap). Else it is declared as it is, in one round trip, and its first rows tell (probing). An error
    /// leaves the cursor's transaction or savepoint open, for the caller to roll back
    async fn declare(&mut self, query: &str) -> AppResult<()> {
        self.cut_cols.clear();
        (self.probing, self.as_is) = (false, false);
        if self.cut > 0 || self.text_wrap.is_some() {
            return self.declare_cut(query).await;
        }
        self.declare_as(query, false).await?;
        (self.probing, self.as_is) = (true, true);
        Ok(())
    }

    /// The cursor, declared as the statement is, read a column that needs the server's text: what it opened is rolled back (with
    /// whatever the first rows' functions did) and the statement declared again through the wrap, to be read from where the
    /// cursor began (its start, or after the rows read before a reopen).
    /// The price of no describe before every whole-value read: this statement's first rows are read twice, this once. Only a
    /// plain read, or a read that locks rows whose first FETCH failed (fetch_chunk). A FETCH that failed (fetch_rows) was rolled
    /// back already
    async fn rewrap(&mut self) -> AppResult<()> {
        let query = if self.fetched == 0 { strip_trailing_semicolon(&self.cursor_sql).to_string() } else { self.after_fetched() };
        if self.cursor_open {
            self.rollback().await;
        }
        self.text_wrap = Some(self.cursor_sql.clone());
        self.columns.clear();
        if let Err(e) = self.declare(&query).await {
            self.rollback().await;
            return Err(self.refused(e));
        }
        Ok(())
    }

    /// The statement that opens the cursor's transaction, or its savepoint in the user's
    fn cursor_tx(&self) -> &'static str {
        if self.user_tx() {
            "SAVEPOINT dbtool_sp"
        } else if self.reading_first() || self.reread {
            "BEGIN READ ONLY"
        } else {
            "BEGIN"
        }
    }

    /// Read the statement's columns first (their types and where they come from: the wrap returns text), then declare it wrapped by
    /// cut_projection; one that can't be described or wrapped (several statements, a data-modifying WITH, …) is declared as it is.
    /// In the user's transaction under the savepoint first: a statement that fails to parse would abort it.
    /// Round trips before the first FETCH: the describe, sqlx's Close of it, the DECLARE (and the SAVEPOINT first in the user's
    /// transaction)
    async fn declare_cut(&mut self, query: &str) -> AppResult<()> {
        let opened = self.user_tx();
        if opened {
            let open = self.cursor_tx();
            self.conn.execute(open).await?;
        }
        let st = match self.describe_fresh(query).await {
            Ok(st) => st,
            Err(e) if crate::app::is_conn_lost(&e) => return Err(e),
            Err(_) => {
                // Only the savepoint: in Auto nothing is open yet, and a bare ROLLBACK would warn "there is no transaction in progress"
                if opened {
                    self.rollback().await;
                }
                return Ok(self.declare_as(query, opened).await?);
            }
        };
        self.columns = st.columns().iter().map(|c| ColumnInfo { name: c.name().to_string(), type_name: c.type_info().name().to_string() }).collect();
        self.origins = pg_origins(st.columns());
        // Nothing to cut: the plain DECLARE's error is the statement's (not tried again)
        let Some((wrapped, how)) = cut_projection(query, &self.columns, self.cut) else {
            return Ok(self.declare_as(query, opened).await?);
        };
        match self.declare_as(&wrapped, opened).await.map_err(AppError::from) {
            Ok(()) => {
                (self.cut_cols, self.cut_at) = (how, self.cut);
                Ok(())
            }
            Err(e) if crate::app::is_conn_lost(&e) => Err(e),
            // The wrap's BEGIN or SAVEPOINT ran: undone (a savepoint stays to declare under), then the statement as it is
            Err(_) => {
                self.rollback().await;
                (self.columns, self.origins) = (Vec::new(), Vec::new());
                Ok(self.declare_as(query, opened).await?)
            }
        }
    }

    /// The statement's columns as the server describes it now (pg_text::describe_fresh)
    async fn describe_fresh<'q>(&mut self, query: &'q str) -> AppResult<sqlx::postgres::PgStatement<'q>> {
        Ok(crate::backend::pg_text::describe_fresh(&mut self.conn, query).await?)
    }

    /// DECLARE the cursor, in its transaction (cursor_tx) unless that is open already
    async fn declare_as(&mut self, query: &str, opened: bool) -> Result<(), sqlx::Error> {
        let declare = match opened {
            true => format!("DECLARE {CURSOR} NO SCROLL CURSOR FOR {query}"),
            false => format!("{}; DECLARE {CURSOR} NO SCROLL CURSOR FOR {query}", self.cursor_tx()),
        };
        self.conn.execute(declare.as_str()).await?;
        self.cursor_open = true;
        self.cursor_used = std::time::SystemTime::now();
        self.idle_closed = false;
        Ok(())
    }

    async fn run_direct(&mut self, sql: &str, limit: usize, start: Instant) -> AppResult<QueryResult> {
        // Read the zone before, once: after a result cut off at `limit`, the connection first waits for the rest of it
        if self.zone.is_none() && zone_change(sql) == (false, false) {
            self.zone = crate::db::pg_zone(&mut self.conn).await;
        }
        let tx = self.in_tx;
        run_direct_on(&mut self.conn, sql, limit, start, &mut self.zone, tx).await
    }

    /// A change with its undo snapshot right before it, in one transaction (Session::run_with_snapshot)
    async fn run_with_snapshot(&mut self, snap: &str, sql: &str, limit: usize) -> (AppResult<QueryResult>, AppResult<QueryResult>) {
        self.close_cursor().await;
        let own = !self.manual && !self.in_tx;
        let began = !self.in_tx;
        if began {
            if let Err(e) = self.conn.execute("BEGIN").await {
                return (Err(AppError::Msg(e.to_string())), Err(e.into()));
            }
            (self.in_tx, self.changed) = (true, false);
        }
        let shot = pg_snapshot(&mut self.conn, snap).await;
        // Cancelled · timed out while locking the rows: don't run the change (the savepoint kept the user's transaction as it was)
        if let Err(e) = &shot
            && crate::audit::stops_change(e)
        {
            if began {
                let _ = self.rollback_tx().await;
            }
            return (Err(AppError::Msg(e.to_string())), Err(crate::audit::stopped(e, false)));
        }
        let mut r = self.run(sql, limit).await;
        if own {
            if r.is_ok()
                && let Err(e) = self.commit().await
            {
                r = Err(e);
            }
            match &mut r {
                Ok(q) => q.in_transaction = false,
                // The change or its COMMIT failed: nothing of it stays, and no transaction is left open
                Err(_) => {
                    let _ = self.rollback_tx().await;
                    self.in_tx = false;
                }
            }
        }
        (shot, r)
    }

    /// The cursor's statement again, after the rows already read (without ORDER BY, the DB decides the order)
    fn after_fetched(&self) -> String {
        format!("SELECT * FROM (\n{}\n) AS qurry_page OFFSET {}", strip_trailing_semicolon(&self.cursor_sql), self.fetched)
    }

    /// The result that has more rows to load (More::schema is left to Session::more)
    fn more(&self) -> Option<More> {
        (self.cursor_open || self.idle_closed).then(|| More { sql: self.cursor_sql.clone(), fetched: self.fetched, tx: self.user_tx(), schema: None })
    }

    /// Open `m` on this new session after the rows its old session read, and fetch the next `limit` rows (Session::reread), in a
    /// read-only transaction. own = a connection of its own, whose search_path is set back when it is discarded
    async fn reopen(&mut self, m: &More, limit: usize, own: bool) -> AppResult<QueryResult> {
        if let Some(path) = &m.schema {
            if own && self.restore_path.is_none() {
                self.restore_path = Some(sqlx::query_scalar("select current_setting('search_path')").persistent(false).fetch_one(&mut *self.conn).await?);
            }
            sqlx::query("select pg_catalog.set_config('search_path', $1, false)").bind(path).persistent(false).execute(&mut *self.conn).await?;
        }
        self.reread = true;
        (self.cursor_sql, self.fetched) = (m.sql.clone(), m.fetched);
        self.columns.clear();
        if let Err(e) = self.declare(&self.after_fetched()).await {
            self.rollback().await;
            return Err(self.refused(e));
        }
        self.fetch(limit).await
    }

    /// Fetch the next `limit` rows from the open cursor, fewer when their values reach db::PAGE_BYTES first.
    /// If the cursor was closed for being unused, reopen the same statement after the rows already read (OFFSET)
    pub async fn fetch(&mut self, limit: usize) -> AppResult<QueryResult> {
        if !self.cursor_open
            && self.idle_closed
            && let Err(e) = self.declare(&self.after_fetched()).await
        {
            self.rollback().await;
            self.idle_closed = false;
            // Through a connection that is gone: said as such, so loading more reopens the result on a new one (fetch_more)
            if crate::app::is_conn_lost(&e) {
                return Err(e);
            }
            let log = crate::logfile::error_kind(&e);
            let e = match e {
                AppError::Db(d) => d.to_string(),
                e => e.to_string(),
            };
            let text = format!("The result was closed after {} s without use, and reopening it failed ({e}). Run the query again to load more rows.", CURSOR_IDLE.as_secs());
            return Err(AppError::Quoted { text, log: format!("reopening the result closed for sitting unused failed: {log}") });
        }
        if !self.cursor_open {
            return Err(AppError::Msg("No more rows".into()));
        }
        self.cursor_used = std::time::SystemTime::now();
        let start = Instant::now();
        // Chunks until `limit` rows are in or their values reach db::PAGE_BYTES (#194): a page stopped early has more to load.
        // One FETCH when the described columns bound the row size and the whole page fits at that size
        let mut budget = crate::db::PageBudget::new(crate::db::row_bound(&self.columns, &self.cut_cols, self.cut_at, fixed_bytes));
        let (mut data, mut done, mut warning) = (Vec::new(), false, None);
        while let Some(n) = budget.next(limit - data.len()) {
            let (chunk, note) = self.fetch_chunk(n).await?;
            warning = warning.or(note);
            budget.add(&chunk);
            done = chunk.len() < n;
            data.extend(chunk);
            if done {
                break;
            }
        }
        let cut = cut_cells(&mut data, &self.cut_cols, self.cut_at);
        if done {
            self.close_cursor().await;
        }
        Ok(QueryResult { cut, warning, ..query_result(self.columns.clone(), data, 0, !done, start, true) })
    }

    /// The next `n` rows of the open cursor, decoded (the columns read from the first ones, or described when there are none),
    /// and what db::pg_values says of them
    async fn fetch_chunk(&mut self, n: usize) -> AppResult<(Vec<Vec<Value>>, Option<String>)> {
        // A statement declared as it is has the statement declared again through the wrap when its first rows hold a column with
        // no decoder here: only a plain read, since what another did outside the transaction (nextval, dblink_exec, a session lock)
        // would happen twice, so its values are asked of the server as a RETURNING's are (pg_values). And when the server can't
        // send a value in the binary format at all (aclitem, #259): the FETCH failed and was rolled back with what it had locked,
        // so a plain read is declared again from the rows read so far (as reopen does), and a read that locks rows (FOR SHARE)
        // when it was the first FETCH: nothing of it was read, its row locks went with the error. Any other read fails so
        let first_fetch = std::mem::take(&mut self.probing);
        let plain = plain_read(&self.cursor_sql, crate::store::DbKind::Postgres);
        let first = self.fetch_rows(n).await;
        let wrap = match &first {
            Ok(rows) => first_fetch && plain && rows.first().is_some_and(|r| cut_projection("", &pg_columns(r), 0).is_some()),
            Err(e) => self.as_is && crate::backend::pg_text::no_binary_send(e) && (plain || (first_fetch && locking_read(&self.cursor_sql, crate::store::DbKind::Postgres))),
        };
        let rows = if wrap {
            self.rewrap().await?;
            self.fetch_rows(n).await?
        } else {
            first?
        };
        if self.columns.is_empty() {
            (self.columns, self.origins) = match rows.first() {
                Some(r) => (pg_columns(r), pg_origins(r.columns())),
                None => match (&mut *self.conn).describe(strip_trailing_semicolon(&self.cursor_sql)).await {
                    Ok(d) => (
                        d.columns().iter().map(|c| ColumnInfo { name: c.name().to_string(), type_name: c.type_info().name().to_string() }).collect(),
                        pg_origins(d.columns()),
                    ),
                    Err(_) => (Vec::new(), Vec::new()),
                },
            };
        }
        self.fetched += rows.len();
        // The cursor's transaction, or the user's, is open
        Ok(pg_values(&mut self.conn, &self.columns, &rows, &mut self.zone, true).await)
    }

    /// The next `n` rows of the open cursor
    async fn fetch_rows(&mut self, n: usize) -> AppResult<Vec<PgRow>> {
        match sqlx::query(&format!("FETCH {n} FROM {CURSOR}")).persistent(false).fetch_all(&mut *self.conn).await {
            Ok(r) => Ok(r),
            Err(e) => {
                self.rollback().await;
                Err(self.refused(e.into()))
            }
        }
    }

    /// A read of whole values (AppState::fetch_values): under a savepoint while a transaction is open in the session (the user's, or
    /// the cursor's own), so a read that fails never aborts it nor closes the open cursor. Once more when the connection's
    /// statement cache was out of date (pg_text::stale)
    async fn read_values(&mut self, sql: &str) -> AppResult<QueryResult> {
        let r = self.read_values_once(sql).await;
        if r.as_ref().is_err_and(crate::backend::pg_text::stale_app) {
            sqlx::Connection::clear_cached_statements(&mut *self.conn).await?;
            return self.read_values_once(sql).await;
        }
        r
    }

    async fn read_values_once(&mut self, sql: &str) -> AppResult<QueryResult> {
        let tx = self.in_tx || self.cursor_open;
        if tx {
            self.conn.execute(VALUES_SAVEPOINT[0]).await?;
        }
        // The server writes the values db::pg_value has no decoder for (an array cut in the grid), as the page's wrap does
        let r = match crate::backend::pg_text::wrap(&mut self.conn, sql, tx, None).await {
            Ok(wrapped) => run_direct_on(&mut self.conn, wrapped.sql(sql), usize::MAX, Instant::now(), &mut self.zone, tx).await,
            Err(e) => Err(e.into()),
        };
        if tx {
            end_savepoint(&mut self.conn, &VALUES_SAVEPOINT[1..], r.is_ok()).await?;
        }
        r
    }
}

/// Run a statement on the connection (no cursor). `zone`: the session's time zone, read here when unknown; `tx`: a transaction
/// is open on it (db::pg_values)
async fn run_direct_on(conn: &mut PgConnection, sql: &str, limit: usize, start: Instant, zone: &mut Option<crate::zone::Zone>, tx: bool) -> AppResult<QueryResult> {
    let mut columns = Vec::new();
    let mut rows: Vec<PgRow> = Vec::new();
    let mut affected = 0u64;
    let mut truncated = false;
    let mut has_rs = false;
    {
        #[allow(deprecated)]
        let mut stream = match is_generic_plan(sql) {
            true => sqlx::raw_sql(sql).fetch_many(&mut *conn),
            false => sqlx::query(sql).persistent(false).fetch_many(&mut *conn),
        };
        while let Some(item) = stream.try_next().await? {
            match item {
                Either::Left(done) => affected += done.rows_affected(),
                Either::Right(row) => {
                    has_rs = true;
                    if columns.is_empty() {
                        columns = pg_columns(&row);
                    }
                    if rows.len() >= limit {
                        truncated = true;
                        break;
                    }
                    rows.push(row);
                }
            }
        }
    }
    let (rows, warning) = pg_values(conn, &columns, &rows, zone, tx).await;
    Ok(QueryResult { warning, ..query_result(columns, rows, affected, truncated, start, has_rs) })
}

/// Undo snapshot inside the open transaction, under a savepoint: if it fails, the transaction carries on as it was (PostgreSQL would abort it)
pub(crate) async fn pg_snapshot(conn: &mut PgConnection, sql: &str) -> AppResult<QueryResult> {
    conn.execute("SAVEPOINT qurry_snap").await?;
    let mut r = run_direct_on(conn, sql, crate::audit::UNDO_MAX_ROWS + 1, Instant::now(), &mut None, true).await;
    // A row lock needs the UPDATE privilege: a role with only SELECT and DELETE gets the snapshot without the lock (as before rows were locked)
    if let Err(AppError::Db(sqlx::Error::Database(e))) = &r
        && e.code().as_deref() == Some("42501")
        && let Some(plain) = crate::audit::pg_unlocked(sql)
    {
        conn.execute(SNAP_SAVEPOINT[0]).await?;
        r = run_direct_on(conn, &plain, crate::audit::UNDO_MAX_ROWS + 1, Instant::now(), &mut None, true).await;
    }
    end_savepoint(conn, &SNAP_SAVEPOINT, r.is_ok()).await?;
    r
}

/// The undo snapshot's savepoint (pg_snapshot): undo, release
const SNAP_SAVEPOINT: [&str; 2] = ["ROLLBACK TO SAVEPOINT qurry_snap", "RELEASE SAVEPOINT qurry_snap"];

/// Close a savepoint (sp = [roll back to it, release it]): keep what ran in it (ok) or undo it. A RELEASE that fails (a cancel
/// landing on it) leaves the transaction aborted: roll back to the savepoint, so the user's transaction goes on as it was
async fn end_savepoint(conn: &mut PgConnection, sp: &[&str], ok: bool) -> AppResult<()> {
    if !ok {
        conn.execute(sp[0]).await?;
    } else if let Err(e) = conn.execute(sp[1]).await {
        let _ = conn.execute(sp[0]).await;
        return Err(e.into());
    }
    Ok(())
}

/// Console tab session (per DB kind)
pub enum Session {
    Pg(PgSession),
    My(crate::mysql::MySession),
    Redis(crate::redisdb::RedisConn),
    /// Driver plugin: all at once (up to limit), without server cursors or manual transactions
    Plugin(std::sync::Arc<crate::plugin::PluginConn>),
}

impl Session {
    pub async fn open(pool: &crate::db::Pool) -> AppResult<Self> {
        dispatch!(pool, b => b.open_session().await)
    }
    /// Backend id for cancelling (PG pid / MySQL connection id)
    pub fn backend_id(&self) -> i64 {
        match self {
            Session::Pg(s) => s.pid as i64,
            Session::My(s) => s.id,
            Session::Redis(_) | Session::Plugin(_) => 0,
        }
    }
    pub async fn run(&mut self, sql: &str, limit: usize) -> AppResult<QueryResult> {
        match self {
            Session::Pg(s) => crate::notice::attach(crate::notice::collect(s.run(sql, limit)).await),
            Session::My(s) => s.run(sql, limit).await,
            Session::Redis(m) => crate::redisdb::run(m, sql, limit).await,
            Session::Plugin(c) => c.query(sql, limit).await,
        }
    }
    /// Run a change with its undo snapshot (audit::UndoPlan, a SELECT … FOR UPDATE) right before it in the same transaction, so nobody changes the rows in between.
    /// In the user's transaction (Manual · BEGIN) both join it; otherwise they get one of their own, committed right after the change (rolled back if it fails).
    /// A failing snapshot leaves the transaction as it was, and the change still runs (without undo) — unless it was cancelled, timed out or
    /// deadlocked (audit::stops_change): then the change doesn't run either. → (snapshot, change)
    pub async fn run_with_snapshot(&mut self, snap: &str, sql: &str, limit: usize) -> (AppResult<QueryResult>, AppResult<QueryResult>) {
        match self {
            Session::Pg(s) => {
                let ((shot, r), notices) = crate::notice::collect(s.run_with_snapshot(snap, sql, limit)).await;
                (shot, crate::notice::attach((r, notices)))
            }
            Session::My(s) => s.run_with_snapshot(snap, sql, limit).await,
            _ => (Err(AppError::Msg("Undo is kept for PostgreSQL and MySQL only".into())), self.run(sql, limit).await),
        }
    }
    /// A result grid's edits in the console's transaction (Manual mode, or BEGIN in Auto: #106): under a savepoint, so that when
    /// one fails or doesn't change exactly one row (check_exact_one) only they are undone, and the transaction goes on as it was.
    /// They stay pending until Commit / Roll back. snaps = each statement's undo snapshot (run_with_snapshot).
    /// → rows changed, and each snapshot with the rows its statement changed
    pub(crate) async fn submit(&mut self, statements: &[String], snaps: &[Option<&str>]) -> (AppResult<u64>, crate::backend::Snapshots) {
        if let Err(e) = self.run(SUBMIT_SAVEPOINT[0], 1).await {
            return (Err(e), vec![]);
        }
        let (mut n, mut shots) = (0, Vec::new());
        for (i, st) in statements.iter().enumerate() {
            let (shot, r) = match snaps.get(i).copied().flatten() {
                Some(q) => {
                    let (shot, r) = self.run_with_snapshot(q, st, 1).await;
                    (Some(shot), r)
                }
                None => (None, self.run(st, 1).await),
            };
            // A lost connection keeps its error as it is: app::recover reads it
            let r = r.map_err(|e| if crate::app::is_conn_lost(&e) { e } else { crate::error::in_statement(e, st) });
            match r.and_then(|q| check_exact_one(st, q.rows_affected, true).map(|_| q.rows_affected)) {
                Ok(k) => {
                    n += k;
                    shots.push(shot.map(|s| (s, k)));
                }
                Err(e) => {
                    // Undo these edits only; unless the transaction ended with the failure (a deadlock, a lost connection)
                    if self.in_tx() && !crate::app::is_conn_lost(&e) {
                        for back in &SUBMIT_SAVEPOINT[1..] {
                            let _ = self.run(back, 1).await;
                        }
                    }
                    return (Err(e), vec![]);
                }
            }
        }
        match self.run(SUBMIT_SAVEPOINT[2], 1).await {
            Ok(_) => (Ok(n), shots),
            Err(e) => (Err(e), vec![]),
        }
    }
    /// Characters of a long value a PostgreSQL cursor or a MySQL page reads from now (store::grid_cut_chars), 0 = whole values.
    /// The others read whole values
    pub fn set_cut(&mut self, chars: usize) {
        match self {
            Session::Pg(s) => s.cut = chars,
            Session::My(s) => s.set_cut(chars),
            Session::Redis(_) | Session::Plugin(_) => {}
        }
    }
    /// A read of whole values in the session (AppState::fetch_values): its transaction's uncommitted changes too
    pub async fn read_values(&mut self, sql: &str) -> AppResult<QueryResult> {
        match self {
            Session::Pg(s) => s.read_values(sql).await,
            Session::My(s) => s.read_values(sql).await,
            _ => Err(AppError::Msg("Only PostgreSQL and MySQL results have cut values".into())),
        }
    }
    pub async fn fetch(&mut self, limit: usize) -> AppResult<QueryResult> {
        match self {
            Session::Pg(s) => s.fetch(limit).await,
            Session::My(s) => s.fetch(limit).await,
            Session::Redis(_) | Session::Plugin(_) => Err(AppError::Msg("No more rows".into())),
        }
    }
    /// The current result if it has more rows to load. schema: also read the console's schema (search_path · database()), which
    /// costs a round trip, so only once per result. Read in a transaction too: one in which only reads ran can be read again
    /// elsewhere (app::pools::refusal)
    pub async fn more(&mut self, schema: bool) -> Option<More> {
        let mut m = match self {
            Session::Pg(s) => s.more(),
            Session::My(s) => s.more(),
            Session::Redis(_) | Session::Plugin(_) => None,
        }?;
        if schema {
            m.schema = self.schema().await;
        }
        Some(m)
    }
    /// The console's schema: PostgreSQL search_path, MySQL database() ("" when none is selected). None: it couldn't be read
    pub(crate) async fn schema(&mut self) -> Option<String> {
        match self {
            Session::Pg(s) => sqlx::query_scalar("select current_setting('search_path')").persistent(false).fetch_one(&mut *s.conn).await.ok(),
            Session::My(s) => s.database().await,
            _ => None,
        }
    }
    /// Pick `schema` (Session::schema of the tab's session before this one: app::release_idle) on this new session
    pub(crate) async fn set_schema(&mut self, schema: &str) -> AppResult<()> {
        match self {
            Session::Pg(s) => sqlx::query("select pg_catalog.set_config('search_path', $1, false)").bind(schema).persistent(false).execute(&mut *s.conn).await.map(|_| ())?,
            Session::My(s) => s.use_database(schema).await?,
            Session::Redis(_) | Session::Plugin(_) => {}
        }
        Ok(())
    }
    /// Whether the session holds something a new connection lacks that its statements' text didn't show (app::release_idle,
    /// #268): what a function called by a read left. true when the server can't say
    pub(crate) async fn holds_state(&mut self) -> bool {
        match self {
            Session::Pg(s) => s.holds_state().await,
            Session::My(s) => s.holds_state().await,
            Session::Redis(_) | Session::Plugin(_) => true,
        }
    }
    /// Whether a server-side cursor is open in it (PostgreSQL; a MySQL result's pages are statements of their own)
    pub(crate) fn holds_cursor(&self) -> bool {
        matches!(self, Session::Pg(s) if s.cursor_open)
    }
    /// Whether the open transaction wrote anything, as the server says (#239): PostgreSQL gives a transaction an id at its first
    /// write (txid_current_if_assigned, 12+), MySQL counts the rows it changed (information_schema.innodb_trx, which needs the
    /// PROCESS privilege). None: it can't tell, and a result read in it is then taken as read in a transaction that wrote
    pub async fn tx_wrote(&mut self) -> Option<bool> {
        match self {
            Session::Pg(s) => sqlx::query_scalar::<_, bool>("select txid_current_if_assigned() is not null").persistent(false).fetch_one(&mut *s.conn).await.ok(),
            Session::My(s) => s.tx_wrote().await,
            Session::Redis(_) | Session::Plugin(_) => None,
        }
    }
    /// Open a result whose session was closed (Session::more of it) on this new session, after the rows already read
    pub async fn reopen(&mut self, m: &More, limit: usize) -> AppResult<QueryResult> {
        self.reread(m, limit, false).await.map_err(|e| AppError::Quoted {
            text: format!("{RECONNECTED} and reopening the result on the new connection failed. Run the query again to load more rows. {RECONNECTED_WHY} The error: {e}"),
            log: format!("reopening the result on a new connection failed: {}", crate::logfile::error_kind(&e)),
        })
    }
    /// Read `m` on this session after the rows already read (reopen, and an earlier result's load-more on a connection of its
    /// own: AppState::load_ended), with the server's error as it is
    /// In a read-only transaction (a function in it that writes is refused). own = a connection of its own (AppState::load_ended):
    /// its schema is set back (PostgreSQL) or it is closed (MySQL USE) when discarded, so the pool's connections keep their own
    pub async fn reread(&mut self, m: &More, limit: usize, own: bool) -> AppResult<QueryResult> {
        match self {
            Session::Pg(s) => s.reopen(m, limit, own).await,
            Session::My(s) => s.reopen(m, limit, own).await,
            Session::Redis(_) | Session::Plugin(_) => Err(AppError::Msg("No more rows".into())),
        }
    }
    pub async fn set_manual(&mut self, manual: bool) -> AppResult<()> {
        match self {
            Session::Pg(s) => s.set_manual(manual).await,
            Session::My(s) => s.set_manual(manual).await,
            Session::Redis(_) => Err(AppError::Msg("Manual transactions are not supported for Redis: its commands run one by one on a connection the data source's databases share".into())),
            Session::Plugin(c) => Err(AppError::Msg(format!("Manual transactions are not supported by the {} driver yet (use BEGIN / COMMIT in the console)", c.driver))),
        }
    }
    pub async fn commit(&mut self) -> AppResult<()> {
        match self {
            Session::Pg(s) => s.commit().await,
            Session::My(s) => s.commit().await,
            Session::Redis(_) | Session::Plugin(_) => Ok(()),
        }
    }
    pub async fn rollback_tx(&mut self) -> AppResult<()> {
        match self {
            Session::Pg(s) => s.rollback_tx().await,
            Session::My(s) => s.rollback_tx().await,
            Session::Redis(_) | Session::Plugin(_) => Ok(()),
        }
    }
    pub async fn close_cursor(&mut self) {
        match self {
            Session::Pg(s) => s.close_cursor().await,
            Session::My(s) => s.close_cursor(),
            Session::Redis(_) | Session::Plugin(_) => {}
        }
    }
    /// How Explain Analyse wraps the statement it really runs: in a savepoint when a transaction is open (or MySQL autocommit is
    /// off: a BEGIN would commit what is pending there), else in a transaction of its own. GUI and TUI both ask this
    pub async fn explain_wrap(&mut self) -> AppResult<[&'static str; 2]> {
        let open = match self {
            Session::My(s) => s.tx_may_be_open().await?,
            s => s.in_tx(),
        };
        Ok(if open { EXPLAIN_SAVEPOINT } else { EXPLAIN_BEGIN })
    }
    /// Whether there are uncommitted changes
    pub fn in_tx(&self) -> bool {
        match self {
            Session::Pg(s) => s.in_tx(),
            Session::My(s) => s.in_tx,
            Session::Redis(_) | Session::Plugin(_) => false,
        }
    }
    /// Whether a change ran in the open transaction (MySession::changed, PgSession::changed)
    pub fn tx_changed(&self) -> bool {
        match self {
            Session::Pg(s) => s.in_tx && s.changed,
            Session::My(s) => s.in_tx && s.changed,
            Session::Redis(_) | Session::Plugin(_) => false,
        }
    }
    /// How the last statement ended the open MySQL transaction by itself (MySession::ended)
    pub fn tx_ended(&self) -> Option<&'static str> {
        match self {
            Session::My(s) => s.ended,
            _ => None,
        }
    }
    /// On tab close: roll back the open transaction, reset session settings and return the connection to the pool. Within 5s: on
    /// a server or tunnel that doesn't answer it would wait forever (closing the tab, switching its database). Then the connection
    /// is closed instead, and the server rolls the transaction back itself
    pub async fn discard(&mut self) {
        let done = tokio::time::timeout(std::time::Duration::from_secs(5), async {
            match self {
                Session::Pg(s) => s.discard().await,
                Session::My(s) => s.discard().await,
                Session::Redis(_) | Session::Plugin(_) => {}
            }
        })
        .await;
        if done.is_err() {
            self.abandon();
        }
    }
    /// Its connection is closed when the session is dropped, not given back to the pool: it didn't answer, and a statement
    /// cut off by a time limit may have left it halfway through a message
    pub fn abandon(&mut self) {
        match self {
            Session::Pg(s) => {
                s.conn.close_on_drop();
                s.abandoned = true;
            }
            Session::My(s) => s.abandon(),
            Session::Redis(_) | Session::Plugin(_) => {}
        }
    }
    /// It was abandoned: a run or load-more that waited for its lock meanwhile (housekeeping gave it up) sends nothing to it
    pub fn abandoned(&self) -> bool {
        match self {
            Session::Pg(s) => s.abandoned,
            Session::My(s) => s.abandoned(),
            Session::Redis(_) | Session::Plugin(_) => false,
        }
    }
    /// A round trip that runs nothing (PostgreSQL: the protocol's ping; MySQL: DO 0): whether the connection still answers. Callers
    /// set the time limit; when it runs out the session stays usable, since its next use reads past the answer left unread
    pub async fn check(&mut self) -> AppResult<()> {
        match self {
            Session::Pg(s) => Ok(sqlx::Connection::ping(&mut *s.conn).await?),
            Session::My(s) => s.check().await,
            Session::Redis(m) => crate::redisdb::check(m).await,
            Session::Plugin(_) => Ok(()),
        }
    }
    pub async fn close_idle_cursor(&mut self, idle: std::time::Duration) -> Option<bool> {
        match self {
            Session::Pg(s) => s.close_idle_cursor(idle).await,
            _ => Some(false),
        }
    }
    /// Its cursor as if it was last used `by` earlier (housekeeping tests)
    #[cfg(test)]
    pub(crate) fn age_cursor(&mut self, by: std::time::Duration) {
        if let Session::Pg(s) = self {
            s.cursor_used -= by;
        }
    }
    pub async fn ping(&mut self) {
        match self {
            Session::Pg(s) => s.ping().await,
            Session::My(s) => s.ping().await,
            Session::Redis(m) => crate::redisdb::ping(m).await,
            Session::Plugin(_) => {}
        }
    }
}

/// If a table edit's UPDATE/DELETE hits 0 or multiple rows (changed by someone else or duplicate keys), roll back everything
pub fn check_exact_one(st: &str, n: u64, exact_one: bool) -> AppResult<()> {
    let s = strip_comments_lead(st);
    if exact_one && (s.starts_with("update") || s.starts_with("delete")) && n != 1 {
        return Err(AppError::Msg(format!(
            "Expected to change exactly 1 row but changed {n} — nothing was saved (the row may have been changed or deleted by someone else; reload and try again)\n→ {st}"
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;
    use crate::db::{connect, Pool};

    /// #268: what keeps a console's connection when it sits unused (app::release_idle): anything that may leave the session with
    /// something a new connection lacks; reads, transaction control and a schema pick don't
    #[test]
    fn what_binds_a_console_to_its_connection() {
        use crate::store::DbKind::{Mysql, Postgres};
        for (sql, kind) in [
            ("select * from t order by id", Postgres),
            ("-- a note\nselect 1; select 2", Postgres),
            ("begin; select 1; commit", Postgres),
            ("start transaction", Mysql),
            ("set search_path to s, public", Postgres),
            ("use shop", Mysql),
            ("show tables", Mysql),
            ("explain select 1", Postgres),
        ] {
            assert!(!binds_session(sql, kind), "{sql}");
        }
        for (sql, kind) in [
            ("set statement_timeout = '7s'", Postgres),
            ("select set_config('app.user', 'x', false)", Postgres),
            ("select pg_advisory_lock(1)", Postgres),
            ("select nextval('s')", Postgres),
            ("insert into t values (1)", Postgres),
            ("create temp table x (a int)", Postgres),
            ("listen events", Postgres),
            ("prepare p as select 1", Postgres),
            ("select 1; set work_mem = '1GB'", Postgres),
            ("select get_lock('a', 1)", Mysql),
            ("select @v := 1", Mysql),
            ("lock tables t read", Mysql),
            ("call p()", Mysql),
        ] {
            assert!(binds_session(sql, kind), "{sql}");
        }
        assert!(picks_any_schema("select 1; set search_path to s", Postgres) && !picks_any_schema("select 1", Postgres));
    }

    /// MCP execute path: the server refuses two statements in one prepared item (nothing runs)
    #[tokio::test]
    #[ignore]
    async fn prepared_batch_refuses_multiple_statements() {
        let Some(p) = pool().await else { return };
        sqlx::raw_sql("drop table if exists qurry_prep; create table qurry_prep (a int)").execute(&p).await.unwrap();
        let e = p.execute_batch(&["insert into qurry_prep values (1); drop table qurry_prep".into()], false, true, &[]).await.unwrap_err().to_string();
        assert!(e.contains("multiple commands"), "{e}");
        assert_eq!(p.execute_batch(&["insert into qurry_prep values (1)".into()], false, true, &[]).await.unwrap().0, 1);
        sqlx::raw_sql("drop table qurry_prep").execute(&p).await.unwrap();
    }

    /// QURRY_TEST_PG=host:port:user:db[:password] (crate::testenv)
    async fn pool() -> Option<PgPool> {
        let s = crate::testenv::pg()?;
        let Pool::Pg(p) = connect(&s.cfg, s.password.as_deref()).await.unwrap() else { unreachable!() };
        Some(p)
    }

    /// In Auto mode, a cursor (SELECT) does not commit a transaction the user opened (a single SELECT used to finalize an UPDATE)
    #[tokio::test]
    #[ignore]
    async fn auto_mode_user_transaction_is_not_committed_by_select() {
        let Some(p) = pool().await else { return };
        sqlx::query("create table if not exists public.dbtool_tx_auto_t(id int primary key, v text)").execute(&p).await.unwrap();
        sqlx::query("delete from public.dbtool_tx_auto_t").execute(&p).await.unwrap();
        sqlx::query("insert into public.dbtool_tx_auto_t values (1, 'a')").execute(&p).await.unwrap();
        let seen = || async { sqlx::query_scalar::<_, String>("select v from public.dbtool_tx_auto_t where id = 1").fetch_one(&p).await.unwrap() };
        let mut s = PgSession::open(&p).await.unwrap();
        s.run("begin", 500).await.unwrap();
        s.run("update public.dbtool_tx_auto_t set v = 'changed' where id = 1", 500).await.unwrap();
        // A fully read SELECT, a multi-page SELECT and a failing SELECT all leave the transaction alone
        let r = s.run("select * from public.dbtool_tx_auto_t", 500).await.unwrap();
        assert!(r.in_transaction);
        s.run("select g from generate_series(1, 1200) g", 500).await.unwrap();
        assert!(s.run("select * from no_such_table_xyz", 500).await.is_err());
        assert_eq!(seen().await, "a", "nothing committed yet");
        assert!(s.set_manual(true).await.is_ok() && s.set_manual(false).await.is_err(), "pending changes block switching to Auto");
        s.run("rollback", 500).await.unwrap();
        assert_eq!(seen().await, "a", "rolled back");
        // With uncommitted changes in Manual, switching to Auto is not allowed
        s.set_manual(true).await.unwrap();
        s.run("update public.dbtool_tx_auto_t set v = 'm' where id = 1", 500).await.unwrap();
        assert!(s.set_manual(false).await.is_err());
        s.rollback_tx().await.unwrap();
        s.set_manual(false).await.unwrap();
        assert_eq!(seen().await, "a");
        // Saving table edits: UPDATE/DELETE hitting 0 or multiple rows rolls back everything
        let none = p.execute_batch(&["insert into public.dbtool_tx_auto_t values (2, 'b')".into(), "update public.dbtool_tx_auto_t set v = 'x' where id = 99".into()], true, false, &[]).await;
        assert!(none.is_err());
        let many = p.execute_batch(&["update public.dbtool_tx_auto_t set v = 'x' where id > 0".into()], true, false, &[]).await;
        assert!(many.is_ok(), "one row matches");
        sqlx::query("insert into public.dbtool_tx_auto_t values (3, 'c')").execute(&p).await.unwrap();
        assert!(p.execute_batch(&["delete from public.dbtool_tx_auto_t where id > 0".into()], true, false, &[]).await.is_err());
        let n: i64 = sqlx::query_scalar("select count(*) from public.dbtool_tx_auto_t").fetch_one(&p).await.unwrap();
        assert_eq!(n, 2, "row 2 insert was rolled back, rows 1 and 3 remain");
        sqlx::query("drop table public.dbtool_tx_auto_t").execute(&p).await.unwrap();
    }

    /// Manual mode: a schema switch opens no transaction, so a Roll back of the next one keeps it (#195)
    #[tokio::test]
    #[ignore]
    async fn manual_schema_switch_stays_out_of_the_transaction() {
        let Some(p) = pool().await else { return };
        sqlx::query("create schema if not exists qurry_switch_s").execute(&p).await.unwrap();
        let mut s = PgSession::open(&p).await.unwrap();
        s.set_manual(true).await.unwrap();
        let r = s.run(&qurry_shared::sql::search_path_sql("qurry_switch_s"), 500).await.unwrap();
        assert!(!r.in_transaction && !s.in_tx);
        assert!(!s.run("select 1", 500).await.unwrap().in_transaction, "a plain read opens none either (#267)");
        assert!(s.run("create temp table qurry_switch_t (a int)", 500).await.unwrap().in_transaction, "the next change opens the transaction");
        s.rollback_tx().await.unwrap();
        assert_eq!(s.run("select current_schema()", 500).await.unwrap().rows[0][0], Value::from("qurry_switch_s"));
        // Another SET still opens it
        assert!(s.run("set statement_timeout = 0", 500).await.unwrap().in_transaction);
        s.rollback_tx().await.unwrap();
        s.set_manual(false).await.unwrap();
        sqlx::query("drop schema qurry_switch_s").execute(&p).await.unwrap();
    }

    /// SET / RESET / USE anywhere in the text change the session (a new connection doesn't have them); reads and SET-looking names don't
    #[test]
    fn session_settings() {
        use crate::store::DbKind::{Mysql, Postgres};
        for (q, k) in [("SET search_path TO app, public", Postgres), ("/* x */ reset all", Postgres), ("use shop", Mysql), ("select 1; set @a = 1", Mysql), ("-- c\nSET\tNAMES utf8mb4", Mysql), ("select @v := 5", Mysql)] {
            assert!(sets_session(q, k), "{q}");
        }
        for (q, k) in [("select settings from t", Postgres), ("select 'set x'", Postgres), ("update t set a = 1", Mysql), ("user_list", Mysql), ("select f(a := 1)", Postgres)] {
            assert!(!sets_session(q, k), "{q}");
        }
        // What a result can't go on after: also anything that isn't a read, but not transaction control or picking the schema
        for (q, k) in [("set timezone = 'UTC'", Postgres), ("select set_config('search_path', 'pg_catalog', false)", Postgres), ("create temp table t (a int)", Postgres), ("set search_path = app; set timezone = 'UTC'", Postgres), ("select @v := 5", Mysql), ("set names utf8mb4", Mysql), ("update t set a = 1", Mysql)] {
            assert!(changes_session(q, k), "{q}");
        }
        for (q, k) in [("select 1", Postgres), ("SET search_path TO app, public", Postgres), ("reset search_path", Postgres), ("use shop", Mysql), ("begin", Postgres), ("commit", Mysql), ("start transaction", Mysql), ("-- only a comment", Postgres), ("set statement_timeout = 0", Postgres), ("SET LOCAL statement_timeout = '120s'", Postgres), ("set lock_timeout = '5s'", Postgres), ("set enable_seqscan = off", Postgres), ("SET SESSION max_execution_time = 1000", Mysql)] {
            assert!(!changes_session(q, k), "{q}");
        }
    }

    /// A timeout or a planner setting tunes how a statement runs, not what it returns: it leaves no setting a new connection lacks
    /// (the maintainer's `BEGIN READ ONLY; SET LOCAL statement_timeout = '120s'; SELECT …; COMMIT`), but a setting that changes rows does
    #[test]
    fn tuning_settings_leave_nothing_behind() {
        use crate::store::DbKind::{Mysql, Postgres};
        for (q, k) in [("SET LOCAL statement_timeout = '120s'", Postgres), ("set statement_timeout to 0", Postgres), ("set work_mem = '64MB'", Postgres), ("set enable_nestloop = off", Postgres), ("set session max_execution_time = 1000", Mysql), ("SET @@session.max_execution_time = 1000", Mysql), ("set session max_statement_time = 30", Mysql)] {
            assert_eq!(session_state(q, k), None, "{q}");
        }
        for (q, k) in [("set timezone = 'UTC'", Postgres), ("set role app", Postgres), ("SET LOCAL role app", Postgres), ("set datestyle = 'ISO, DMY'", Postgres), ("set @v = 1", Mysql), ("set session sql_mode = ''", Mysql), ("set max_execution_time = 1, sql_mode = ''", Mysql)] {
            assert_eq!(session_state(q, k).as_deref(), Some("SET"), "{q}");
        }
    }

    fn cols(v: &[(&str, &str)]) -> Vec<ColumnInfo> {
        v.iter().map(|(n, t)| ColumnInfo { name: n.to_string(), type_name: t.to_string() }).collect()
    }

    /// The wrap per described type (#183): text types and JSON / XML read their first cut + 1 characters, bytea its first 65 bytes,
    /// what db::pg_value decodes itself as it is, and any other type (arrays, interval, …) the first cut + 1 characters of the
    /// server's text (#242), a NULL kept; each column named as in the query again
    #[test]
    fn cut_projection_per_type() {
        let c = cols(&[
            ("t", "TEXT"), ("v", "VARCHAR"), ("b", "BPCHAR"), ("j", "JSON"), ("jb", "JSONB"), ("x", "XML"), ("by", "BYTEA"),
            ("arr", "TEXT[]"), ("i", "INT4"), ("ts", "TIMESTAMPTZ"), ("u", "UUID"), ("ci", "citext"), ("c", "CHAR"), ("q", "\"CHAR\""),
            ("da", "DATE[]"), ("iv", "INTERVAL"), ("vec", "vector"),
        ]);
        let (sql, how) = cut_projection("select * from t -- tail", &c, 64).unwrap();
        assert_eq!(
            sql,
            "SELECT pg_catalog.left(c1::text, 65) AS t, pg_catalog.left(c2::text, 65) AS v, \
             pg_catalog.left(pg_catalog.textin(pg_catalog.bpcharout(c3)), 65) AS b, pg_catalog.left(c4::text, 65) AS j, \
             pg_catalog.left(c5::text, 65) AS jb, pg_catalog.left(c6::text, 65) AS x, pg_catalog.substring(c7, 1, 65) AS \"by\", \
             CASE WHEN c8 IS DISTINCT FROM NULL THEN pg_catalog.left(pg_catalog.format('%s', c8), 65) END AS arr, c9 AS i, c10 AS ts, c11 AS u, \
             CASE WHEN c12 IS DISTINCT FROM NULL THEN pg_catalog.left(pg_catalog.format('%s', c12), 65) END AS ci, pg_catalog.left(pg_catalog.textin(pg_catalog.bpcharout(c13)), 65) AS c, \
             CASE WHEN c14 IS DISTINCT FROM NULL THEN pg_catalog.left(pg_catalog.format('%s', c14), 65) END AS q, c15 AS da, \
             CASE WHEN c16 IS DISTINCT FROM NULL THEN pg_catalog.left(pg_catalog.format('%s', c16), 65) END AS iv, c17 AS vec \
             FROM (\nselect * from t -- tail\n) AS qurry_page(c1, c2, c3, c4, c5, c6, c7, c8, c9, c10, c11, c12, c13, c14, c15, c16, c17)"
        );
        use CutAs::*;
        assert_eq!(how, [Text, Text, Text, Json, Json, Text, Bytes, Text, Whole, Whole, Whole, Text, Text, Text, Whole, Text, Whole]);
        // Nothing to cut: no wrap. Cut 0: whole values, only the server's text of the types with no decoder
        assert_eq!(cut_projection("select 1", &cols(&[("i", "INT4"), ("u", "UUID")]), 64), None);
        assert_eq!(cut_projection("select * from t", &c[..7], 0), None);
        let (sql, how) = cut_projection("q", &c[5..9], 0).unwrap();
        assert_eq!(sql, "SELECT c1 AS x, c2 AS \"by\", CASE WHEN c3 IS DISTINCT FROM NULL THEN pg_catalog.format('%s', c3) END AS arr, c4 AS i FROM (\nq\n) AS qurry_page(c1, c2, c3, c4)");
        assert_eq!(how, [Whole; 4]);
        assert_eq!(cut_projection("q", &cols(&[("ci", "citext"), ("x", "xml")]), 0), None);
    }

    /// Duplicate names (a join's two ids) and an empty one go through the positional names; quoted names stay quoted
    #[test]
    fn cut_projection_names() {
        let c = cols(&[("id", "INT4"), ("id", "TEXT"), ("", "TEXT"), ("Note \"x\"", "TEXT"), ("select", "INT4")]);
        let (sql, _) = cut_projection("q", &c, 10).unwrap();
        assert_eq!(sql, "SELECT c1 AS id, pg_catalog.left(c2::text, 11) AS id, pg_catalog.left(c3::text, 11), pg_catalog.left(c4::text, 11) AS \"Note \"\"x\"\"\", c5 AS \"select\" FROM (\nq\n) AS qurry_page(c1, c2, c3, c4, c5)");
    }

    /// Cut by characters, not bytes: 4096 characters are not cut, 4097 are cut to 4096 and flagged; JSON not cut decodes as the
    /// whole value does (compact), cut JSON keeps its text; bytea and other columns are never flagged
    #[test]
    fn cut_cells_by_characters() {
        use CutAs::*;
        let s = |n: usize| "한".repeat(n);
        let mut rows = vec![
            vec![Value::from(s(4096)), Value::from(r#"{"b": [1, 2], "a": "x"}"#), Value::from("0xAB…"), Value::from(1)],
            vec![Value::from(s(4097)), Value::from(format!(r#"{{"a": "{}"}}"#, s(5000))), Value::from(s(5000)), Value::Null],
        ];
        let cut = cut_cells(&mut rows, &[Text, Json, Bytes, Whole], 4096);
        assert_eq!(cut, [[1, 0], [1, 1]]);
        assert_eq!(rows[0][0], Value::from(s(4096)));
        assert_eq!(rows[1][0], Value::from(s(4096)));
        assert_eq!(rows[0][1], Value::from(serde_json::json!({"b": [1, 2], "a": "x"}).to_string()));
        let Value::String(j) = &rows[1][1] else { panic!() };
        assert!(j.starts_with(r#"{"a": "한"#) && j.chars().count() == 4096, "the cut text as it came");
        assert_eq!(rows[1][2], Value::from(s(5000)), "bytea is never cut here");
    }

    #[test]
    fn select_like() {
        assert!(is_select_like("  -- c\n /* x */ SELECT 1"));
        assert!(is_select_like("with a as (select 1) select * from a"));
        assert!(!is_select_like("update t set x = 1"));
    }

    /// COMMIT / ROLLBACK … AND CHAIN keeps a transaction open (PostgreSQL and MySQL); AND NO CHAIN and the plain ones don't
    #[test]
    fn and_chain_keeps_the_transaction() {
        let c = |q: &str| chains(&strip_comments_lead(q));
        for q in [
            "COMMIT AND CHAIN", "rollback and chain;", "commit work and chain", "ROLLBACK TRANSACTION AND CHAIN", "end and chain", "abort transaction and chain",
            "-- x\n/* y */ commit and chain", "commit /* x */ and -- y\n chain", "commit\n\tand\nchain", "commit # x\n and chain",
        ] {
            assert!(c(q), "{q}");
        }
        for q in [
            "commit", "rollback;", "commit work", "end transaction", "abort", "commit and no chain", "rollback work and no chain", "commit and", "commit chain",
            "commit and chained", "commit; and chain", "commit /* and chain */", "-- and chain\ncommit", "commit prepared 'x'", "rollback to savepoint s",
        ] {
            assert!(!c(q), "{q}");
        }
    }

    #[tokio::test]
    #[ignore]
    async fn fetch_after_idle_close() {
        let Some(p) = pool().await else { return };
        let mut s = PgSession::open(&p).await.unwrap();
        let r1 = s.run("select g from generate_series(1,1200) g order by g -- tail comment", 500).await.unwrap();
        assert_eq!((r1.rows.len(), r1.truncated), (500, true));
        // After it is closed for being unused (the transaction ends too)
        assert_eq!(s.close_idle_cursor(std::time::Duration::ZERO).await, Some(true));
        let state: String = sqlx::query_scalar("select state from pg_stat_activity where pid = $1").bind(s.pid).fetch_one(&p).await.unwrap();
        assert_eq!(state, "idle");
        // Loading more continues from the row after the ones read
        let r2 = s.fetch(500).await.unwrap();
        assert_eq!((r2.rows.len(), r2.truncated, r2.columns.len()), (500, true, 1));
        assert_eq!(r2.rows[0][0], Value::from(501));
        assert_eq!(s.close_idle_cursor(std::time::Duration::ZERO).await, Some(true));
        let r3 = s.fetch(500).await.unwrap();
        assert_eq!((r3.rows.len(), r3.truncated), (200, false));
        assert_eq!(r3.rows[0][0], Value::from(1001));
        assert!(s.fetch(500).await.is_err(), "no more rows");
        // If another statement ran in between, the old result is not reopened
        s.run("select g from generate_series(1,1200) g", 500).await.unwrap();
        assert_eq!(s.close_idle_cursor(std::time::Duration::ZERO).await, Some(true));
        s.run("set application_name = 'x'", 500).await.unwrap();
        assert!(s.fetch(500).await.is_err());
    }

    #[tokio::test]
    #[ignore]
    async fn cursor_paging_cancel_batch() {
        let Some(p) = pool().await else { return };
        let mut s = PgSession::open(&p).await.unwrap();

        // Cursor paging: 1200 rows → 500 + 500 + 200
        let r1 = s.run("select g, 'v'||g as t, g::numeric/3 as n from generate_series(1,1200) g;", 500).await.unwrap();
        assert_eq!((r1.rows.len(), r1.truncated), (500, true));
        assert_eq!(r1.rows[0][0], Value::from(1));
        println!("first row via cursor: {:?}", r1.rows[0]);
        let r2 = s.fetch(500).await.unwrap();
        assert_eq!((r2.rows.len(), r2.truncated), (500, true));
        assert_eq!(r2.rows[0][0], Value::from(501));
        let r3 = s.fetch(500).await.unwrap();
        assert_eq!((r3.rows.len(), r3.truncated), (200, false));

        // A 0-row SELECT must still return columns
        let e = s.run("select relname from pg_class where false", 500).await.unwrap();
        assert_eq!((e.columns.len(), e.rows.len()), (1, 0));

        // Session persists: SET applies to the next query too
        s.run("set application_name = 'dbtool_sess'", 500).await.unwrap();
        let a = s.run("show application_name", 500).await.unwrap();
        assert_eq!(a.rows[0][0], Value::from("dbtool_sess"));

        // DML / DDL run normally
        s.run("create temp table t_sess(id int primary key, name text)", 500).await.unwrap();
        let ins = s.run("insert into t_sess values (1,'a'),(2,'b')", 500).await.unwrap();
        assert_eq!(ins.rows_affected, 2);

        // The session must stay usable after an error
        assert!(s.run("select * from no_such_tbl", 500).await.is_err());
        assert_eq!(s.run("select 1", 500).await.unwrap().rows[0][0], Value::from(1));

        // Cancel: run pg_sleep in another task → cancel
        let pid = s.pid;
        let p2 = p.clone();
        let canceller = tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(300)).await;
            p2.cancel(pid as i64).await.unwrap()
        });
        let t0 = Instant::now();
        let res = s.run("select pg_sleep(10)", 500).await;
        assert!(canceller.await.unwrap());
        assert!(res.is_err() && t0.elapsed().as_secs() < 5, "cancel failed: {res:?}");
        println!("cancelled after {:?}: {}", t0.elapsed(), res.unwrap_err());
        assert_eq!(s.run("select 2", 500).await.unwrap().rows[0][0], Value::from(2));

        // Tx: Manual — invisible to other connections before commit, gone after Roll back
        sqlx::query("create table if not exists public.dbtool_tx_manual_t(id int primary key)").execute(&p).await.unwrap();
        sqlx::query("truncate public.dbtool_tx_manual_t").execute(&p).await.unwrap();
        s.set_manual(true).await.unwrap();
        let ins = s.run("insert into public.dbtool_tx_manual_t values (1)", 500).await.unwrap();
        assert!(ins.in_transaction);
        let seen: i64 = sqlx::query_scalar("select count(*) from public.dbtool_tx_manual_t").fetch_one(&p).await.unwrap();
        assert_eq!(seen, 0, "uncommitted row must not be visible");
        // Inside a Manual transaction, SELECT (cursor) sees its own changes too
        let mine = s.run("select count(*) from public.dbtool_tx_manual_t", 500).await.unwrap();
        assert_eq!(mine.rows[0][0], Value::from(1));
        s.rollback_tx().await.unwrap();
        let after_rb = s.run("select count(*) from public.dbtool_tx_manual_t", 500).await.unwrap();
        assert_eq!(after_rb.rows[0][0], Value::from(0));
        s.run("insert into public.dbtool_tx_manual_t values (2)", 500).await.unwrap();
        s.commit().await.unwrap();
        let committed: i64 = sqlx::query_scalar("select count(*) from public.dbtool_tx_manual_t").fetch_one(&p).await.unwrap();
        assert_eq!(committed, 1);
        // Statements DECLARE cannot take do not break the manual transaction either
        let w = s.run("with x as (delete from public.dbtool_tx_manual_t where id = 2 returning id) select count(*) from x", 500).await.unwrap();
        assert_eq!(w.rows[0][0], Value::from(1));
        s.rollback_tx().await.unwrap();
        s.set_manual(false).await.unwrap();
        sqlx::query("drop table public.dbtool_tx_manual_t").execute(&p).await.unwrap();

        // Batch edit: roll back everything on failure
        sqlx::query("create table if not exists public.dbtool_batch_t(id int primary key, name text)").execute(&p).await.unwrap();
        sqlx::query("truncate public.dbtool_batch_t").execute(&p).await.unwrap();
        let ok = p.execute_batch(&["insert into public.dbtool_batch_t values (1,'a')".into(), "update public.dbtool_batch_t set name='b' where id=1".into()], true, false, &[]).await.unwrap();
        assert_eq!(ok.0, 2);
        let bad = p.execute_batch(&["insert into public.dbtool_batch_t values (2,'c')".into(), "insert into public.dbtool_batch_t values (1,'dup')".into()], true, false, &[]).await;
        assert!(bad.is_err());
        let n: i64 = sqlx::query_scalar("select count(*) from public.dbtool_batch_t").fetch_one(&p).await.unwrap();
        assert_eq!(n, 1);
        sqlx::query("drop table public.dbtool_batch_t").execute(&p).await.unwrap();
    }

    /// A failing undo snapshot leaves the transaction usable: the change still runs and commits (Auto), or joins the user's transaction (Manual)
    async fn failed_snapshot_keeps_the_change(pool: Pool, schema: &str, drop: &str) {
        let mut s = Session::open(&pool).await.unwrap();
        let t = "audit_hardening_s.qurry_snap_fail";
        for q in [schema, &format!("drop table if exists {t}"), &format!("create table {t} (id int primary key, v int)"), &format!("insert into {t} values (1, 1)")] {
            s.run(q, 1).await.unwrap();
        }
        let v = |r: QueryResult| r.rows[0][0].to_string().trim_matches('"').to_string();
        let bad = "select * from qurry_no_such_table for update";
        let (shot, r) = s.run_with_snapshot(bad, &format!("update {t} set v = 2 where id = 1"), 10).await;
        assert!(shot.is_err());
        assert_eq!(r.unwrap().rows_affected, 1);
        assert!(!s.in_tx());
        s.set_manual(true).await.unwrap();
        let (shot, r) = s.run_with_snapshot(bad, &format!("update {t} set v = 3 where id = 1"), 10).await;
        assert!(shot.is_err());
        assert!(r.unwrap().in_transaction);
        assert!(s.in_tx());
        s.rollback_tx().await.unwrap();
        s.set_manual(false).await.unwrap();
        assert_eq!(v(s.run(&format!("select v from {t}"), 1).await.unwrap()), "2");
        // A working snapshot sees the row as it is in the transaction, which commits after the change
        let (shot, r) = s.run_with_snapshot(&format!("select v from {t} where id = 1 for update"), &format!("update {t} set v = 4 where id = 1"), 10).await;
        assert_eq!((v(shot.unwrap()), r.unwrap().in_transaction, s.in_tx()), ("2".into(), false, false));
        assert_eq!(v(s.run(&format!("select v from {t}"), 1).await.unwrap()), "4");
        s.run(drop, 1).await.unwrap();
    }

    #[tokio::test]
    #[ignore]
    async fn pg_failed_snapshot_keeps_the_change() {
        let Some(p) = pool().await else { return };
        failed_snapshot_keeps_the_change(Pool::Pg(p), "create schema if not exists audit_hardening_s", "drop schema audit_hardening_s cascade").await;
    }

    /// A table with every type the cut reads (#183): row 2 holds long values, row 3 NULLs, row 4 exactly 64 characters
    async fn cut_table(p: &PgPool, name: &str) {
        let sql = r#"drop table if exists qurry_cut_t;
            create table qurry_cut_t (id int primary key, t text, v varchar(200), b char(5), j json, jb jsonb, x xml, by bytea, arr text[],
                i int, ts timestamptz, u uuid, nm name, ch "char", n numeric, d date, jarr jsonb[]);
            insert into qurry_cut_t values
              (1, 'short', 'v', 'ab', '{"b": 1, "a": [1, 2.50]}', '{"b": 1, "a": [1, 2.50]}', '<a>x</a>', '\x0102', '{x,"y z"}', 7,
               '2026-01-02 03:04:05+00', 'a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11', 'nm', 'c', 1.50, '2026-01-02', array['{"k": 1}'::jsonb]),
              (2, repeat('한', 100), repeat('v', 100), 'abcde', json_build_object('a', repeat('x', 100)), jsonb_build_object('a', repeat('x', 100)),
               ('<a>' || repeat('y', 100) || '</a>')::xml, decode(repeat('ab', 100), 'hex'), array[repeat('z', 100)], 8,
               'infinity', 'a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a12', repeat('n', 63), 'd', 2, 'infinity', array[jsonb_build_object('a', repeat('x', 100))]),
              (3, null, null, null, null, null, null, null, null, null, null, null, null, null, null, null, null),
              (4, repeat('é', 64), repeat('v', 64), 'a', '{}', '[]', '<a/>', '', '{}', 0, '2000-01-01 00:00:00+00', 'a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a14', '', 'e', 0, '2000-01-01', '{}')"#
            .replace("qurry_cut_t", name);
        sqlx::raw_sql(&sql).execute(p).await.unwrap();
    }

    fn origins_of(s: &Session) -> Vec<Option<(u32, i16)>> {
        match s {
            Session::Pg(p) => p.origins.clone(),
            _ => unreachable!(),
        }
    }

    /// Cut at 64: the long text / JSON / XML / array cells come back cut to 64 characters and flagged; every other cell, every type, and the
    /// columns, origins and editability are what the cursor reads without the cut. QURRY_TEST_PG=… cargo test -p qurry-core pg_cut_ -- --ignored
    #[tokio::test]
    #[ignore]
    async fn pg_cut_reads_long_values_cut() {
        let Some(p) = pool().await else { return };
        cut_table(&p, "qurry_cut_t").await;
        let pool = Pool::Pg(p.clone());
        let sql = "select * from qurry_cut_t order by id";
        let mut s = Session::open(&pool).await.unwrap();
        let whole = s.run(sql, 500).await.unwrap();
        let (o0, e0) = (origins_of(&s), crate::editable::check(&pool, &mut s, sql, &whole.columns).await);
        s.set_cut(64);
        let cut = s.run(sql, 500).await.unwrap();
        let (o64, e64) = (origins_of(&s), crate::editable::check(&pool, &mut s, sql, &cut.columns).await);
        let cols = |r: &QueryResult| r.columns.iter().map(|c| (c.name.clone(), c.type_name.clone())).collect::<Vec<_>>();
        assert_eq!(cols(&cut), cols(&whole), "the described names and types, not the wrap's TEXT");
        assert_eq!(cut.columns[5].type_name, "JSONB");
        assert_eq!((o64, &e64), (o0, &e0));
        assert!(matches!(e64, Some(crate::editable::Editable::Table(_))), "{e64:?}");
        assert!(whole.cut.is_empty());
        // Row 2: t, v, j, jb, x and the two arrays, cut in the server's text (bytea shows its 64 bytes and … either way)
        assert_eq!(cut.cut, [[1, 1], [1, 2], [1, 4], [1, 5], [1, 6], [1, 8], [1, 16]]);
        for (r, row) in whole.rows.iter().enumerate() {
            for (c, v) in row.iter().enumerate() {
                if cut.cut.contains(&[r, c]) {
                    let Value::String(got) = &cut.rows[r][c] else { panic!("{r} {c}") };
                    assert_eq!(got.chars().count(), 64, "{r} {c}");
                    if ![4, 5].contains(&c) {
                        assert_eq!(got, &v.as_str().unwrap().chars().take(64).collect::<String>(), "{r} {c}");
                    }
                } else {
                    assert_eq!(&cut.rows[r][c], v, "row {r} column {} as without the cut", whole.columns[c].name);
                }
            }
        }
        assert_eq!(cut.rows[0][3], Value::from("ab   "), "char(5) keeps its padding");
        sqlx::query("drop table qurry_cut_t").execute(&p).await.unwrap();
    }

    /// A join's duplicate names; several statements in Auto read the first without a warning; a reopen after the idle close stays
    /// cut; in a Manual transaction a statement the wrap can't take (a data-modifying WITH) and one that doesn't parse fall back,
    /// and the transaction goes on; columns added since a text ran (also one sqlx cached) are read; a lost connection isn't tried again
    #[tokio::test]
    #[ignore]
    async fn pg_cut_joins_reopen_and_fallback() {
        let Some(p) = pool().await else { return };
        cut_table(&p, "qurry_cut_j").await;
        let pool = Pool::Pg(p.clone());
        let mut s = Session::open(&pool).await.unwrap();
        s.set_cut(64);
        let j = s.run("select a.id, b.id, a.t from qurry_cut_j a join qurry_cut_j b on a.id = b.id order by 1", 500).await.unwrap();
        assert_eq!(j.columns.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), ["id", "id", "t"]);
        assert_eq!((j.rows[1][1].clone(), j.cut.clone()), (Value::from(2), vec![[1, 2]]));
        // Several statements in Auto (the TUI sends its text unsplit): the describe fails outside any transaction, the plain DECLARE
        // reads the first, and no ROLLBACK warns that no transaction is in progress
        let m = s.run("select 1; select 2", 500).await.unwrap();
        assert_eq!((m.rows.clone(), m.notices.len()), (vec![vec![Value::from(1)]], 0), "{:?}", m.notices);
        // After the idle close: reopened (after_fetched), still cut
        let r1 = s.run("select g, repeat('x', 100) as t from generate_series(1, 1200) g order by g", 500).await.unwrap();
        assert_eq!((r1.rows.len(), r1.cut.len()), (500, 500));
        assert_eq!(s.close_idle_cursor(std::time::Duration::ZERO).await, Some(true));
        let r2 = s.fetch(500).await.unwrap();
        assert_eq!((r2.rows[0][0].clone(), r2.cut.len(), r2.columns[1].type_name.as_str()), (Value::from(501), 500, "TEXT"));
        assert_eq!(r2.rows[0][1], Value::from("x".repeat(64)));
        // Manual: the transaction survives what the wrap can't take
        s.set_manual(true).await.unwrap();
        s.run("insert into qurry_cut_j (id, t) values (10, 'tx')", 500).await.unwrap();
        let w = s.run("with x as (delete from qurry_cut_j where id = 10 returning t) select t from x", 500).await.unwrap();
        assert_eq!((w.rows.clone(), w.in_transaction), (vec![vec![Value::from("tx")]], true));
        assert!(s.run("select * from qurry_no_such_table", 500).await.is_err());
        let n = s.run("select count(*) from qurry_cut_j", 500).await.unwrap();
        assert_eq!((n.rows[0][0].clone(), n.in_transaction), (Value::from(4), true), "the delete is in the open transaction");
        s.rollback_tx().await.unwrap();
        s.set_manual(false).await.unwrap();
        // A column added since the same text ran: read (its columns aren't taken from before)
        let before = s.run("select * from qurry_cut_j where id = 1", 500).await.unwrap().columns.len();
        s.run("alter table qurry_cut_j add column extra text default 'e'", 500).await.unwrap();
        let after = s.run("select * from qurry_cut_j where id = 1", 500).await.unwrap();
        assert_eq!((after.columns.len(), after.rows[0].last().cloned()), (before + 1, Some(Value::from("e"))));
        // The same after a 0-row result without the cut, whose columns were described (and kept in sqlx's cache) on the session
        s.set_cut(0);
        let none = "select * from qurry_cut_j where id = 99";
        assert_eq!(s.run(none, 500).await.unwrap().columns.len(), before + 1);
        s.run("alter table qurry_cut_j add column extra2 text", 500).await.unwrap();
        s.set_cut(64);
        assert_eq!(s.run(none, 500).await.unwrap().columns.len(), before + 2, "not the cached columns");
        // A lost connection: its error, the statement not tried again in a new way
        let pid = s.backend_id();
        sqlx::query("select pg_terminate_backend($1::int)").bind(pid).execute(&p).await.unwrap();
        let e = s.run("select * from qurry_cut_j", 500).await.unwrap_err();
        assert!(crate::app::is_conn_lost(&e), "{e}");
        sqlx::query("drop table qurry_cut_j").execute(&p).await.unwrap();
    }

    /// A RELEASE of the snapshot's savepoint that fails (a cancel landing on it) rolls back to the savepoint, so the user's
    /// transaction isn't left aborted: it goes on with what it changed before
    #[tokio::test]
    #[ignore]
    async fn pg_failed_release_keeps_the_transaction() {
        let Some(p) = pool().await else { return };
        let mut c = p.acquire().await.unwrap();
        c.execute("BEGIN; CREATE TEMP TABLE qurry_release (v int); INSERT INTO qurry_release VALUES (1); SAVEPOINT qurry_snap").await.unwrap();
        // The transaction is aborted, as a cancel landing on RELEASE leaves it
        assert!(c.execute("SELECT 1 / 0").await.is_err());
        assert!(end_savepoint(&mut c, &SNAP_SAVEPOINT, true).await.is_err());
        let v: i32 = sqlx::query_scalar("SELECT v FROM qurry_release").fetch_one(&mut *c).await.unwrap();
        assert_eq!(v, 1);
        c.execute("ROLLBACK").await.unwrap();
    }

    /// QURRY_TEST_MY=host:port:user:password:db
    #[tokio::test]
    #[ignore]
    async fn mysql_failed_snapshot_keeps_the_change() {
        let Some(s) = crate::testenv::my() else { return };
        failed_snapshot_keeps_the_change(connect(&s.cfg, s.password.as_deref()).await.unwrap(), "create database if not exists audit_hardening_s", "drop database audit_hardening_s").await;
    }
}

