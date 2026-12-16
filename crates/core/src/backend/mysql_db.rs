//! MySQL / MariaDB driver. Returns the same shapes as the PostgreSQL side (QueryResult, metadata, sessions).
//! - Queries without parameters go over the text protocol (COM_QUERY), so values arrive as text bytes
//! - MySQL has no schema level: database == schema
use crate::db::{int_value, query_result, ColumnInfo, QueryResult};
use crate::error::{AppError, AppResult};
use crate::meta::{
    ColumnMeta, CompletionTable, ConstraintMeta, FtsHit, FtsRequest, IndexEntry, IndexMeta, RelationInfo, RoutineInfo, SchemaInfo,
    SchemaObjects, TableDetail, TableStructure, ForeignKeyMeta, TriggerMeta,
};
use crate::session::{cut_cells, is_select_like, strip_comments_lead, CutAs};
use futures::TryStreamExt;
use serde_json::Value;
use sqlx::mysql::{MySqlPool, MySqlRow};
use sqlx::pool::PoolConnection;
use sqlx::{Column, Either, Executor, MySql, Row, TypeInfo, ValueRef};
use std::time::Instant;

pub fn ident(s: &str) -> String {
    format!("`{}`", s.replace('`', "``"))
}
/// MySQL string literal: backslash is also an escape character
pub fn lit(s: &str) -> String {
    format!("'{}'", s.replace('\\', "\\\\").replace('\'', "''"))
}

pub(crate) fn columns_of(row: &MySqlRow) -> Vec<ColumnInfo> {
    row.columns().iter().map(|c| ColumnInfo { name: c.name().to_string(), type_name: c.type_info().name().to_string() }).collect()
}

/// A row's value → JSON. `binary`: the row came over the prepared protocol (the read-only path), where numbers, dates and times
/// come as binary fields instead of text
pub(crate) fn value(row: &MySqlRow, i: usize, binary: bool) -> Value {
    let raw = match row.try_get_raw(i) {
        Ok(r) => r,
        Err(_) => return Value::Null,
    };
    let ty = raw.type_info().name().to_uppercase();
    // A zero date (0000-00-00) in the binary protocol is a field of length 0, which sqlx's is_null takes for NULL: a NULL has no bytes
    if binary
        && matches!(ty.as_str(), "DATE" | "DATETIME" | "TIMESTAMP")
        && let Ok(b @ [0]) = row.try_get_unchecked::<&[u8], _>(i)
    {
        return binary_value(&ty, b).unwrap_or(Value::Null);
    }
    if raw.is_null() {
        return Value::Null;
    }
    let bytes: &[u8] = match row.try_get_unchecked::<&[u8], _>(i) {
        Ok(b) => b,
        Err(_) => return Value::Null,
    };
    if binary && let Some(v) = binary_value(&ty, bytes) {
        return v;
    }
    if ty.contains("BLOB") || ty.contains("BINARY") || ty == "GEOMETRY" {
        let hex: String = bytes.iter().take(64).map(|x| format!("{x:02X}")).collect();
        return Value::from(format!("0x{hex}{}", if bytes.len() > 64 { "…" } else { "" }));
    }
    let s = String::from_utf8_lossy(bytes);
    match ty.as_str() {
        "BOOLEAN" => Value::from(s == "1"),
        "TINYINT" | "SMALLINT" | "MEDIUMINT" | "INT" | "INTEGER" | "BIGINT" | "TINYINT UNSIGNED" | "SMALLINT UNSIGNED" | "MEDIUMINT UNSIGNED"
        | "INT UNSIGNED" | "YEAR" => s.parse::<i64>().map(int_value).unwrap_or_else(|_| Value::from(s.as_ref())),
        "BIGINT UNSIGNED" => match s.parse::<u64>() {
            Ok(v) if v <= (1u64 << 53) => Value::from(v),
            _ => Value::from(s.as_ref()),
        },
        "FLOAT" | "DOUBLE" => s.parse::<f64>().ok().filter(|f| f.is_finite()).map(Value::from).unwrap_or_else(|| Value::from(s.as_ref())),
        "BIT" => {
            // BIT(n) arrives as binary even over the text protocol
            let n = bytes.iter().fold(0u64, |a, b| (a << 8) | *b as u64);
            Value::from(n)
        }
        _ => Value::from(s.as_ref()),
    }
}

/// A prepared protocol value → the same JSON as the text protocol's (`value`): integers and floats as numbers, DATE / DATETIME /
/// TIMESTAMP (already in the session's time_zone, as the server sends them) and TIME as text. A fraction shows its digits up to
/// the last non-zero one (the column's precision isn't known here). None: the bytes are the text already (decimals, strings)
fn binary_value(ty: &str, b: &[u8]) -> Option<Value> {
    let le = |n: usize| b.get(..n).map(|x| x.iter().rev().fold(0u64, |a, &v| a << 8 | v as u64));
    let int = |n: usize| -> Option<Value> {
        let u = le(n)?;
        if ty.ends_with("UNSIGNED") {
            return Some(if u <= 1 << 53 { Value::from(u) } else { Value::from(u.to_string()) });
        }
        let shift = 64 - 8 * n as u32;
        Some(int_value(((u << shift) as i64) >> shift))
    };
    let float = |f: String| Some(f.parse::<f64>().ok().filter(|f| f.is_finite()).map(Value::from).unwrap_or(Value::from(f)));
    let frac = |micro: u64| if micro == 0 { String::new() } else { format!(".{micro:06}").trim_end_matches('0').to_string() };
    let at = |i: usize| b.get(i).copied().unwrap_or(0);
    match ty {
        "BOOLEAN" => Some(Value::from(*b.first()? == 1)),
        "TINYINT" | "TINYINT UNSIGNED" => int(1),
        "SMALLINT" | "SMALLINT UNSIGNED" | "YEAR" => int(2),
        "MEDIUMINT" | "MEDIUMINT UNSIGNED" | "INT" | "INTEGER" | "INT UNSIGNED" => int(4),
        "BIGINT" | "BIGINT UNSIGNED" => int(8),
        "FLOAT" => float(f32::from_le_bytes(b.get(..4)?.try_into().ok()?).to_string()),
        "DOUBLE" => float(f64::from_le_bytes(b.get(..8)?.try_into().ok()?).to_string()),
        // length, year (u16), month, day [, hour, minute, second [, microseconds (u32)]]
        "DATE" | "DATETIME" | "TIMESTAMP" => {
            let len = *b.first()? as usize;
            let year = u16::from_le_bytes([at(1), at(2)]);
            let date = format!("{year:04}-{:02}-{:02}", at(3), at(4));
            if ty == "DATE" {
                return Some(Value::from(date));
            }
            let micro = if len >= 11 { b.get(8..12).map_or(0, |x| u32::from_le_bytes(x.try_into().unwrap_or_default())) } else { 0 };
            Some(Value::from(format!("{date} {:02}:{:02}:{:02}{}", at(5), at(6), at(7), frac(micro.into()))))
        }
        // length, negative, days (u32), hour, minute, second [, microseconds (u32)]
        "TIME" => {
            let len = *b.first()? as usize;
            let days = b.get(2..6).map_or(0, |x| u32::from_le_bytes(x.try_into().unwrap_or_default()));
            let micro = if len >= 12 { b.get(9..13).map_or(0, |x| u32::from_le_bytes(x.try_into().unwrap_or_default())) } else { 0 };
            let sign = if at(1) == 1 { "-" } else { "" };
            Some(Value::from(format!("{sign}{:02}:{:02}:{:02}{}", u64::from(days) * 24 + u64::from(at(6)), at(7), at(8), frac(micro.into()))))
        }
        _ => None,
    }
}

pub async fn run_on(conn: &mut sqlx::MySqlConnection, sql: &str, limit: usize) -> AppResult<QueryResult> {
    run_on_with(conn, sql, limit, false, true, usize::MAX).await
}

/// Read-only path: run via the prepared protocol (the server accepts only one statement → appending statements with `;` doesn't work as a bypass).
/// Only statements that can't be prepared (some SHOW etc., error 1295) go over the text protocol — the guard check has already passed by then.
/// Held to `limit` rows as run_bounded_on holds a read, and to db::PAGE_BYTES of values (#270): with the result, whether rows
/// are left unread on the connection
pub async fn run_read_only_on(conn: &mut sqlx::MySqlConnection, sql: &str, limit: usize) -> AppResult<(QueryResult, bool)> {
    let bytes = crate::db::PAGE_BYTES;
    match run_bounded_on(conn, sql, limit, true, bytes).await {
        Err(AppError::Db(sqlx::Error::Database(e))) if e.code().as_deref() == Some("HY000") && e.message().contains("prepared statement protocol") => run_bounded_on(conn, sql, limit, false, bytes).await,
        r => r,
    }
}

/// A statement of which at most `limit` rows are taken, without the server producing the rest (#260: a result cut off at the
/// limit was read to its end, 2,000,000 rows and 327 MB for 100). A plain read (`wrappable`) is held to limit + 1 rows on
/// the server, by `limited`. Another read (a locking read, SHOW, a statement with RAND() or an optimizer hint) stops being read
/// at the limit: with the result, whether rows are left unread on the connection, which the caller then closes (that ends the
/// statement on the server) in place of reading them. A change is read to its end, as before. A read stopped at `max_bytes`
/// (run_on_with) leaves rows unread too
pub(crate) async fn run_bounded_on(conn: &mut sqlx::MySqlConnection, sql: &str, limit: usize, prepared: bool, max_bytes: usize) -> AppResult<(QueryResult, bool)> {
    let stopped = |r: &QueryResult| r.truncated && r.rows.len() < limit;
    if let Some(q) = limit.checked_add(1).and_then(|n| limited(sql, n)) {
        match run_on_with(conn, &q, limit, prepared, true, max_bytes).await {
            // Where the wrap can't go (a derived table's duplicate column names: 1060) or the statement doesn't parse (1064): as it
            // is, with its own error
            Err(e) if matches!(error_number(&e), Some(1060 | 1064)) => {}
            r => {
                let r = r?;
                let unread = stopped(&r);
                return Ok((r, unread));
            }
        }
    }
    let read = crate::guard::is_read(sql, crate::store::DbKind::Mysql);
    let r = run_on_with(conn, sql, limit, prepared, !read, max_bytes).await?;
    let unread = (read && r.truncated) || stopped(&r);
    Ok((r, unread))
}

/// A plain read as the statement that gives at most its first `n` rows, for MySQL and MariaDB alike (maria_page): LIMIT after
/// its last token when it has none of its own (MariaDB drops the ORDER BY of a derived table without a LIMIT), else wrapped
/// in a derived table. None: not a plain read, or a statement no LIMIT can be added to
fn limited(sql: &str, n: usize) -> Option<String> {
    if !wrappable(sql) {
        return None;
    }
    match maria_page(sql) {
        MariaPage::Append(body) => Some(format!("{body}\nLIMIT {n}")),
        MariaPage::Wrap => Some(format!("SELECT * FROM (\n{}\n) AS dbtool_page LIMIT {n}", page_query(sql))),
        MariaPage::Refuse(_) => None,
    }
}

/// `drain`: a result past `limit` rows is read to its end, so the connection can run the next statement; without it the read
/// stops there, and the connection, with rows left on it, is for the caller to close. The read also stops, drain or not, before
/// the row that would take the values past `max_bytes` (db::answer_bytes): truncated with fewer than `limit` rows
async fn run_on_with(conn: &mut sqlx::MySqlConnection, sql: &str, limit: usize, prepared: bool, drain: bool, max_bytes: usize) -> AppResult<QueryResult> {
    let start = Instant::now();
    let mut columns = Vec::new();
    let mut rows: Vec<Vec<Value>> = Vec::new();
    let mut affected = 0u64;
    let mut truncated = false;
    let mut has_rs = false;
    let mut bytes = 0;
    {
        let mut stream = if prepared { conn.fetch_many(sqlx::query(sql)) } else { conn.fetch_many(sqlx::raw_sql(sql)) };
        while let Some(item) = stream.try_next().await? {
            match item {
                Either::Left(done) => affected += done.rows_affected(),
                Either::Right(row) => {
                    has_rs = true;
                    if columns.is_empty() {
                        columns = columns_of(&row);
                    }
                    if rows.len() >= limit {
                        truncated = true;
                        if !drain {
                            break;
                        }
                        continue; // Must consume up to the next result/OK packet to reuse the connection
                    }
                    let row: Vec<Value> = (0..row.len()).map(|i| value(&row, i, prepared)).collect();
                    bytes += crate::db::answer_bytes(&row);
                    if bytes > max_bytes && !rows.is_empty() {
                        truncated = true;
                        break;
                    }
                    rows.push(row);
                }
            }
        }
    }
    // Column info for a 0-row SELECT
    if !has_rs && is_select_like(sql)
        && let Ok(d) = conn.describe(sql).await
        && !d.columns().is_empty()
    {
        has_rs = true;
        columns = d.columns().iter().map(|c| ColumnInfo { name: c.name().to_string(), type_name: c.type_info().name().to_string() }).collect();
    }
    Ok(query_result(columns, rows, affected, truncated, start, has_rs))
}

/// Export on an already acquired connection. prepared = the prepared protocol that runs only one statement (read-only path)
pub async fn export_on(conn: &mut sqlx::MySqlConnection, sql: &str, out: &mut crate::transfer::Exporter, prepared: bool) -> AppResult<()> {
    let mut stream = if prepared { conn.fetch(sqlx::query(sql)) } else { conn.fetch(sqlx::raw_sql(sql)) };
    while let Some(row) = stream.try_next().await? {
        if !out.has_header() {
            out.header(&columns_of(&row)).await?;
        }
        // A BLOB or BINARY whole (the grid shows its first 64 bytes), so SQL INSERT writes it back
        let whole = |i: usize| {
            let ty = row.columns()[i].type_info().name().to_ascii_uppercase();
            (ty.contains("BLOB") || ty.contains("BINARY")).then(|| row.try_get_unchecked::<Option<&[u8]>, _>(i).ok().flatten().map_or(serde_json::Value::Null, |b| crate::db::hex_value(b).into()))
        };
        let vals: Vec<serde_json::Value> = (0..row.len()).map(|i| whole(i).unwrap_or_else(|| value(&row, i, prepared))).collect();
        out.row(&vals).await?;
    }
    Ok(())
}

/// Undo snapshot (a SELECT … FOR UPDATE from audit::UndoPlan) in the open transaction (text protocol: `value` reads text values);
/// a failing SELECT leaves the MySQL transaction as it was, except a deadlock (and a lock wait timeout with innodb_rollback_on_timeout), which rolls back all of it
pub(crate) async fn snapshot_on(conn: &mut sqlx::MySqlConnection, sql: &str) -> AppResult<QueryResult> {
    run_on(conn, sql, crate::audit::UNDO_MAX_ROWS + 1).await
}

/// MySQL error number (1213 = deadlock, …)
pub(crate) fn error_number(e: &AppError) -> Option<u16> {
    match e {
        AppError::Db(sqlx::Error::Database(d)) => d.try_downcast_ref::<sqlx::mysql::MySqlDatabaseError>().map(|m| m.number()),
        _ => None,
    }
}

// ───────── Console session ─────────

/// In Manual mode (autocommit=0), whether the statement opens the transaction: every one but SHOW / SET / USE
fn opens_tx(s: &str) -> bool {
    !s.starts_with("show") && !s.starts_with("set") && !s.starts_with("use")
}

/// Whether the console asks the server if its transaction is still open after the statement, whether it ran or failed: after every
/// statement but a SELECT and a row change (s = strip_comments_lead(sql)). MySQL commits the open transaction for DDL, LOCK / UNLOCK
/// TABLES, SET autocommit, SET PASSWORD, INSTALL PLUGIN … (some also when they then fail, not when they fail to parse), and a CALL or
/// DO can open one in Manual: no list of words gets them all right
fn asks_server(sql: &str, s: &str) -> bool {
    !is_select_like(sql) && !is_dml(s)
}

/// The leading word of `s` (strip_comments_lead), ending at any character that isn't a letter, digit or `_`, so a comment glued to
/// it (`call/**/p()`) doesn't hide it
fn first_word(s: &str) -> &str {
    s.split(|c: char| !c.is_alphanumeric() && c != '_').next().unwrap_or("")
}

/// The word after a leading BEGIN keyword (s = strip_comments_lead(sql)), comments skipped (`--`, `/* */`, `#`): "" for none.
/// None when `s` doesn't start with the word BEGIN
fn after_begin(s: &str) -> Option<&str> {
    let mut rest = s.strip_prefix("begin").filter(|r| !r.starts_with(|c: char| c.is_alphanumeric() || c == '_'))?.trim_start();
    loop {
        rest = if let Some(r) = rest.strip_prefix("--").or_else(|| rest.strip_prefix('#')) {
            r.split_once('\n').map_or("", |x| x.1)
        } else if let Some(r) = rest.strip_prefix("/*") {
            r.split_once("*/").map_or("", |x| x.1)
        } else {
            return Some(first_word(rest));
        }
        .trim_start();
    }
}

/// A MariaDB compound statement: at top level only BEGIN NOT ATOMIC … END (a labeled one is a syntax error there). It doesn't
/// commit the open transaction, and what it runs can commit or roll back
pub(crate) fn is_compound(s: &str) -> bool {
    after_begin(s) == Some("not")
}

/// A plain BEGIN (s = strip_comments_lead(sql)), whatever follows it (`work`, `;`, a trailing comment the splitter left in): it
/// commits the open transaction and opens one
fn is_begin(s: &str) -> bool {
    after_begin(s).is_some_and(|w| w != "not")
}

/// Whether `s` (strip_comments_lead) runs statements of its own that can COMMIT or ROLLBACK: a CALL, EXECUTE of a prepared
/// COMMIT / ROLLBACK, or a MariaDB BEGIN NOT ATOMIC … END. When the transaction ended with it, the server's answer can't tell
/// whether it committed or rolled back
fn ends_in_procedure(s: &str) -> bool {
    let first = first_word(s);
    ["call", "execute"].contains(&first) || is_compound(s)
}

/// FLUSH TABLES t … WITH READ LOCK or FOR EXPORT (s = strip_comments_lead(sql)): table locks, held until UNLOCK TABLES, which a
/// START TRANSACTION releases as it does LOCK TABLES' (MySession::locked)
fn takes_table_locks(s: &str) -> bool {
    s.starts_with("flush table") && (s.contains("read lock") || s.contains("for export"))
}

/// Statements that change rows (s = strip_comments_lead(sql))
fn changes_rows(s: &str) -> bool {
    let first = first_word(s);
    ["insert", "update", "delete", "replace"].contains(&first) || s.starts_with("load data")
}

/// Statements that change or read rows and never commit the open transaction (s = strip_comments_lead(sql))
fn is_dml(s: &str) -> bool {
    let first = first_word(s);
    changes_rows(s) || ["show", "explain", "describe", "desc"].contains(&first)
}

/// Dedicated connection for a console tab. MySQL has no protocol-level cursor, so "load more" re-queries with LIMIT/OFFSET.
pub struct MySession {
    conn: PoolConnection<MySql>,
    pub id: i64,
    manual: bool,
    pub in_tx: bool,
    /// A change ran in the open transaction (audit::is_change, as the Production log has it): a transaction opened by BEGIN or
    /// guessed after a SELECT in Manual mode has none, so ending it saves nothing
    pub changed: bool,
    /// LOCK TABLES (or a FLUSH TABLES that locks them: takes_table_locks) ran and no UNLOCK TABLES since: a read's own transaction (reading_first) would release the table locks, as any
    /// START TRANSACTION does, so reads open the user's transaction, as autocommit=0 does
    locked: bool,
    /// The last statement that wasn't another SET was a SET TRANSACTION (the next transaction's isolation level or access mode): a
    /// read's own transaction would use it up, so the next statement opens the user's
    level_set: bool,
    /// How the last statement ended the open transaction, when it did by itself (audit::IMPLICIT_COMMIT or audit::ENDED_UNKNOWN):
    /// not a COMMIT / ROLLBACK, a deadlock in a row change or a lost connection
    pub ended: Option<&'static str>,
    /// tx_open's answer can be trusted: it saw the transaction the session opened to check it (TiDB, Vitess accept the SET inside one)
    probe: bool,
    /// (SELECT statement, next OFFSET)
    more: Option<(String, usize)>,
    /// Its pages read a result again after rows already read (reopen, #239): each in a read-only transaction. Until the next statement
    reread: bool,
    /// A connection of its own reading an earlier result again ran USE: closed when discarded, so the pool's connections keep their database
    own_use: bool,
    /// The session's rows changed by an UPDATE or DELETE (Handler_update + Handler_delete) when its transaction began, and right
    /// before the last SELECT run in it (tx_wrote): a function guard can't see inside that changed rows
    rows_at_begin: Option<i64>,
    rows_before: Option<i64>,
    /// Session::abandoned
    abandoned: bool,
    /// Characters of a long value a console page reads from now (store::grid_cut_chars, Session::set_cut), 0 = whole values
    cut: usize,
    /// How the pages of `more` read each column (cut_projection), empty when they read whole values; cut_at = the cut they were
    /// planned with, cut_list = their select list (`*` for whole values)
    cut_cols: Vec<CutAs>,
    cut_at: usize,
    cut_list: String,
    /// Rows the last page of `more` took when it stopped at db::PAGE_BYTES (usize::MAX: none did): the next page asks for no more,
    /// so only the first page of wide rows reads rows it then drops (read_page)
    fits: usize,
    /// The server is MariaDB, which drops an ORDER BY in a derived table: a first page isn't wrapped there (first_page), and the
    /// next ones are read as maria_page says
    mariadb: bool,
}

/// A wait before asking information_schema.innodb_trx, longer than its 0.1 s cache, for a fresher hint (MySession::tx_wrote)
const INNODB_TRX_FRESH: std::time::Duration = std::time::Duration::from_millis(150);

impl MySession {
    pub async fn open(p: &MySqlPool) -> AppResult<Self> {
        let mut conn = p.acquire().await?;
        let (id, version): (u64, String) = sqlx::query_as("select connection_id(), cast(version() as char)").fetch_one(&mut *conn).await?;
        let mut s = Self {
            conn, id: id as i64, manual: false, in_tx: false, changed: false, locked: false, level_set: false, ended: None, probe: true, more: None, reread: false, own_use: false, rows_at_begin: None, rows_before: None, abandoned: false,
            cut: 0, cut_cols: Vec::new(), cut_at: 0, cut_list: "*".into(), fits: usize::MAX, mariadb: version.contains("MariaDB"),
        };
        // Best effort: a MySQL-protocol server without transactions (ClickHouse, older StarRocks / Doris) still opens, without the probe
        let began = s.conn.execute("START TRANSACTION").await.is_ok();
        s.probe = began && s.tx_open().await != Some(false);
        if began {
            let _ = s.conn.execute("ROLLBACK").await;
        }
        Ok(s)
    }

    pub async fn ping(&mut self) {
        let _ = self.conn.execute("select 1").await;
    }

    /// Session::holds_state, in one round trip: a user variable or a user lock (GET_LOCK) of this connection, as
    /// performance_schema has them. It can't say (true) on MariaDB, without the privilege, with performance_schema off or this
    /// thread not instrumented, or when user locks aren't instrumented (MySQL 5.7's default)
    pub(crate) async fn holds_state(&mut self) -> bool {
        if self.mariadb {
            return true;
        }
        let sql = "select (select count(*) from performance_schema.threads where processlist_id = connection_id()) = 0 \
                   or exists (select 1 from performance_schema.user_variables_by_thread v join performance_schema.threads t on t.thread_id = v.thread_id where t.processlist_id = connection_id()) \
                   or exists (select 1 from performance_schema.metadata_locks l join performance_schema.threads t on t.thread_id = l.owner_thread_id where t.processlist_id = connection_id() and l.object_type = 'USER LEVEL LOCK') \
                   or not exists (select 1 from performance_schema.setup_instruments where name = 'wait/lock/metadata/sql/mdl' and enabled = 'YES')";
        sqlx::query_scalar::<_, i64>(sql).persistent(false).fetch_one(&mut *self.conn).await.map_or(true, |n| n != 0)
    }

    /// Session::check. A statement that runs nothing, not the protocol's ping: sqlx reads past a statement's answer that was left
    /// unread when its caller gave up waiting (the check's time limit), but not past a ping's, which the next statement would take
    /// for its own answer. So a session whose check was slow is still usable
    pub(crate) async fn check(&mut self) -> AppResult<()> {
        self.conn.execute("DO 0").await?;
        Ok(())
    }

    /// Session::abandon
    pub(crate) fn abandon(&mut self) {
        self.conn.close_on_drop();
        self.abandoned = true;
    }

    pub(crate) fn abandoned(&self) -> bool {
        self.abandoned
    }

    pub fn close_cursor(&mut self) {
        self.more = None;
    }

    /// On tab close: roll back the open transaction and restore autocommit (so other pool users don't inherit it)
    pub async fn discard(&mut self) {
        self.more = None;
        if self.own_use {
            self.abandon();
        }
        if self.manual || self.in_tx {
            let _ = self.conn.execute("ROLLBACK").await;
            self.in_tx = false;
        }
        if self.manual {
            let _ = self.conn.execute("SET autocommit = 1").await;
            self.manual = false;
        }
    }

    /// Don't switch to Auto with uncommitted changes (Commit or Roll back first)
    pub async fn set_manual(&mut self, manual: bool) -> AppResult<()> {
        if !manual && self.in_tx {
            return Err(AppError::Msg(crate::session::PENDING_TX.into()));
        }
        self.more = None;
        self.conn.execute(if manual { "SET autocommit = 0" } else { "SET autocommit = 1" }).await?;
        self.manual = manual;
        Ok(())
    }

    pub async fn commit(&mut self) -> AppResult<()> {
        // The result's pages are read in the transaction: the next page would open another one, not shown as pending (with
        // autocommit off). Its load-more reads it on a connection of its own (AppState::load_ended), as PostgreSQL's closed cursor
        self.more = None;
        let r = self.conn.execute("COMMIT").await;
        // A COMMIT the server refused (e.g. a Group Replication certification failure) ends the transaction too: it was rolled back.
        // Not a lost connection: then it is unknown whether it committed
        if matches!(r, Ok(_) | Err(sqlx::Error::Database(_))) {
            self.in_tx = false;
        }
        r?;
        Ok(())
    }

    pub async fn rollback_tx(&mut self) -> AppResult<()> {
        self.more = None;
        self.conn.execute("ROLLBACK").await?;
        self.in_tx = false;
        Ok(())
    }

    /// Whether InnoDB rolled back the whole transaction on this error: a deadlock, and a lock wait timeout with innodb_rollback_on_timeout
    async fn tx_rolled_back(&mut self, e: &AppError) -> bool {
        match error_number(e) {
            Some(1213) => true,
            Some(1205) => sqlx::query_scalar::<_, i64>("SELECT @@innodb_rollback_on_timeout").fetch_one(&mut *self.conn).await.is_ok_and(|v| v != 0),
            _ => false,
        }
    }

    /// Whether the server has a transaction open on this connection (asks_server), changing nothing: MySQL refuses to set
    /// session_track_gtids inside one (1766), and set to its own value it is a no-op. (Not the isolation level: setting it outside a
    /// transaction would undo a pending SET TRANSACTION ISOLATION LEVEL.) MariaDB has no session_track_gtids (1193) but has
    /// @@in_transaction. No privilege needed. None = no answer (MySQL 5.6, or a server that gets it wrong: `probe`)
    async fn tx_open(&mut self) -> Option<bool> {
        if !self.probe {
            return None;
        }
        match self.conn.execute("SET @@SESSION.session_track_gtids = @@SESSION.session_track_gtids").await.map_err(AppError::from) {
            Ok(_) => Some(false),
            Err(e) if error_number(&e) == Some(1766) => Some(true),
            Err(e) if error_number(&e) == Some(1193) => sqlx::query_scalar::<_, u64>("SELECT @@in_transaction").fetch_one(&mut *self.conn).await.ok().map(|n| n != 0),
            Err(_) => None,
        }
    }

    /// Whether a BEGIN now could commit pending work: a transaction is open (Qurry saw it open, or the server says so: a START
    /// TRANSACTION inside a /*! … */ comment or after a # comment), or the server has autocommit off (then one may be open though
    /// Qurry didn't see it: autocommit turned off in a procedure, a /*! … */ comment or the server's default). One the server
    /// reports is followed from then on, so its changes show as pending; an autocommit=0 session is followed as Manual (asked even
    /// with one open), so closing the tab turns autocommit back on before the connection goes back to the pool
    pub async fn tx_may_be_open(&mut self) -> AppResult<bool> {
        self.in_tx = self.in_tx || self.tx_open().await == Some(true);
        let on: i64 = match sqlx::query_scalar("SELECT @@autocommit").fetch_one(&mut *self.conn).await {
            Ok(on) => on,
            Err(_) if self.in_tx => return Ok(true),
            Err(e) => return Err(AppError::Msg(format!("Explain Analyse didn't run the statement: it couldn't ask the server whether autocommit is on ({e}). Nothing was run or committed; try again, or Commit or Roll back first"))),
        };
        self.manual |= on == 0;
        Ok(self.in_tx || on == 0)
    }

    /// Whether to ask the server if the transaction is still open after `sql` (s = strip_comments_lead(sql)) ran or failed: one
    /// rule for both. In Auto with none open, only a CALL, EXECUTE or BEGIN NOT ATOMIC can leave one open
    fn asks(&self, sql: &str, s: &str) -> bool {
        (self.manual || self.in_tx || ends_in_procedure(s)) && asks_server(sql, s)
    }

    /// After `s` (strip_comments_lead) ran or failed with `err`: follow the server's answer whether the transaction is still open.
    /// Without one it stays as it was (or opens in Manual), so Qurry never claims changes are committed without knowing. If the
    /// statement ended it (not a COMMIT / ROLLBACK), `ended` says how: committed, unless it can also have rolled it back (a CALL or
    /// EXECUTE; a deadlock or lock wait timeout: a DDL waiting for its metadata lock times out after the commit, a SET with a
    /// SELECT … FOR UPDATE rolls it back)
    async fn follow_server(&mut self, s: &str, err: Option<&AppError>) {
        let was = self.in_tx;
        let opened = self.manual && opens_tx(s) && err.is_none_or(|e| error_number(e) != Some(1064));
        self.in_tx = self.tx_open().await.unwrap_or(was || opened);
        if was && !self.in_tx && !s.starts_with("commit") && !s.starts_with("rollback") {
            let either = ends_in_procedure(s) || err.is_some_and(|e| matches!(error_number(e), Some(1205 | 1213)));
            self.ended = Some(if either { crate::audit::ENDED_UNKNOWN } else { crate::audit::IMPLICIT_COMMIT });
        }
    }

    pub async fn run(&mut self, sql: &str, limit: usize) -> AppResult<QueryResult> {
        // autocommit=0 opens a transaction for a plain read too; it runs in a read-only one of its own instead, ended with it, as
        // in Auto (reading_first). Read-only: a function in it that writes is refused, not committed
        let read_first = self.reading_first() && crate::session::reads_first(sql, crate::store::DbKind::Mysql) && self.begin_read().await;
        let lead = strip_comments_lead(sql);
        self.locked = (self.locked || lead.starts_with("lock table") || takes_table_locks(&lead)) && !lead.starts_with("unlock table");
        self.level_set = lead.starts_with("set transaction") || (self.level_set && lead.starts_with("set"));
        let mut r = self.run_inner(sql, limit).await;
        if !read_first {
            return r;
        }
        self.end_read().await;
        if let Ok(q) = &mut r {
            q.in_transaction = self.in_tx;
        }
        r.map_err(crate::session::read_first_refused)
    }

    /// Manual mode with no transaction open yet (PgSession::reading_first), unless a read's own transaction would undo what the
    /// user set up for theirs (locked, level_set)
    fn reading_first(&self) -> bool {
        self.manual && !self.in_tx && !self.locked && !self.level_set
    }

    /// The read-only transaction of a read outside the user's (reading_first). false: the server has none (the read then opens the
    /// user's, as autocommit=0 does)
    async fn begin_read(&mut self) -> bool {
        self.conn.execute("START TRANSACTION READ ONLY").await.is_ok()
    }

    /// End the transaction of a read outside the user's (begin_read), with its snapshot and metadata locks
    async fn end_read(&mut self) {
        if self.conn.execute("COMMIT").await.is_ok() {
            (self.in_tx, self.changed) = (false, false);
        }
    }

    async fn run_inner(&mut self, sql: &str, limit: usize) -> AppResult<QueryResult> {
        self.more = None;
        self.reread = false;
        self.ended = None;
        if !self.in_tx {
            self.changed = false;
        }
        // What the transaction it may open changes, and what one open changed before a read (tx_wrote): a round trip only where
        // a transaction can begin (Manual mode, BEGIN) and for a read in one
        // A connection the server closed meanwhile (an idle transaction's wait_timeout: 4031) answers that round trip with the
        // server's reason: it is the statement's own error then, as if the statement had read it
        let lead = strip_comments_lead(sql);
        let mut counted = Ok(());
        if !self.in_tx && (self.manual || is_begin(&lead) || lead.starts_with("start transaction")) {
            counted = self.changed_rows().await.map(|n| self.rows_at_begin = n);
        }
        if counted.is_ok() {
            self.rows_before = None;
            if self.in_tx && is_select_like(sql) {
                counted = self.changed_rows().await.map(|n| self.rows_before = n);
            }
        }
        self.plan_page(None);
        let r = match counted {
            Err(e) => Err(e),
            Ok(()) => match self.first_page(sql, limit).await {
                Some(r) => r,
                None => run_on(&mut self.conn, sql, limit).await,
            },
        };
        let mut r = match r {
            Ok(r) => r,
            Err(e) => {
                let s = strip_comments_lead(sql);
                if self.asks(sql, &s) && error_number(&e).is_some() && !crate::app::is_conn_lost(&e) {
                    // Same rule as for one that ran: a DDL or SET PASSWORD that committed before failing, a COMMIT the server refused
                    // (rolled back) ended it, one that failed to parse (COMMIT TRANSACTION: 1064) didn't, a CALL may have opened one
                    self.follow_server(&s, Some(&e)).await;
                } else if self.tx_rolled_back(&e).await {
                    self.in_tx = false;
                } else if self.manual && opens_tx(&s) && !s.starts_with("rollback") && error_number(&e) != Some(1064) {
                    // With autocommit=0 a statement that fails (but parsed) still leaves the transaction open: the row locks it took
                    // before a lock wait timeout, what a procedure changed before it failed
                    self.in_tx = true;
                }
                return Err(e);
            }
        };
        let s = strip_comments_lead(sql);
        if s.starts_with("set") && s.contains("autocommit") {
            // A typed SET autocommit: follow the server's mode (whether it committed is asked below)
            if let Ok(on) = sqlx::query_scalar::<_, i64>("SELECT @@autocommit").fetch_one(&mut *self.conn).await {
                self.manual = on == 0;
            }
        }
        if is_begin(&s) || s.starts_with("start transaction") {
            // It committed the one that was open
            if self.in_tx {
                self.ended = Some(crate::audit::IMPLICIT_COMMIT);
                self.changed = false;
            }
            self.in_tx = true;
        } else if s.starts_with("commit") || (s.starts_with("rollback") && !s.starts_with("rollback to")) {
            // AND CHAIN opens the next transaction at once (also when none was open)
            self.in_tx = crate::session::chains(&s);
            self.changed = false;
        } else if self.asks(sql, &s) {
            self.follow_server(&s, None).await;
        } else if self.manual && opens_tx(&s) {
            // With autocommit=0, any statement opens a transaction, not only a change: WITH … DELETE, SELECT … FOR UPDATE (its row locks),
            // SELECT f() where f writes. Like PostgreSQL's Manual mode, it stays open until Commit / Roll back
            self.in_tx = true;
        }
        self.changed |= self.in_tx && crate::audit::is_change(sql, crate::store::DbKind::Mysql);
        // Another statement cut at `limit` rows (SHOW, CALL …) keeps its "+": it can't load more, and says why (Paging::no_more)
        if r.truncated && is_select_like(sql) {
            self.more = Some((page_query(sql).to_string(), r.rows.len()));
        }
        r.in_transaction = self.in_tx;
        Ok(r)
    }

    /// A change with its undo snapshot right before it, in one transaction (Session::run_with_snapshot)
    pub async fn run_with_snapshot(&mut self, snap: &str, sql: &str, limit: usize) -> (AppResult<QueryResult>, AppResult<QueryResult>) {
        self.more = None;
        if !self.in_tx {
            self.changed = false;
        }
        let own = !self.manual && !self.in_tx;
        let had_tx = self.in_tx;
        if own {
            if let Err(e) = self.conn.execute("BEGIN").await {
                return (Err(AppError::Msg(e.to_string())), Err(e.into()));
            }
            self.in_tx = true;
        }
        let shot = snapshot_on(&mut self.conn, snap).await;
        // Cancelled · lock wait timeout · deadlock while locking the rows: don't run the change
        if let Err(e) = &shot
            && crate::audit::stops_change(e)
        {
            // No transaction was open before: end the one the snapshot ran in (Qurry's own, or the one autocommit=0 opened in Manual,
            // which holds nothing else since in Manual every statement but SHOW / SET / USE sets in_tx, also when it fails)
            // with the row locks it took before it stopped
            let gone = if !had_tx {
                let _ = self.rollback_tx().await;
                true
            } else {
                self.tx_rolled_back(e).await
            };
            if gone {
                self.in_tx = false;
            }
            return (Err(AppError::Msg(e.to_string())), Err(crate::audit::stopped(e, had_tx && gone)));
        }
        // Manual: the snapshot's locking read already opened the transaction (its locks are held until Commit / Roll back)
        if shot.is_ok() {
            self.in_tx = true;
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

    /// The result that has more rows to load (More::schema is left to Session::more)
    pub fn more(&self) -> Option<crate::session::More> {
        let (sql, fetched) = self.more.clone()?;
        Some(crate::session::More { sql, fetched, tx: self.manual || self.in_tx, schema: None })
    }

    /// Whether `db`.`table` is, in this session, a temporary table (which hides a base table of the same name). None: it can't be read
    pub(crate) async fn is_temporary(&mut self, db: &str, table: &str) -> Option<bool> {
        let q = |s: &str| qurry_shared::sql::quote_ident(crate::store::DbKind::Mysql, s);
        let sql = format!("SHOW CREATE TABLE {}.{}", q(db), q(table));
        let row = sqlx::query(&sql).persistent(false).fetch_one(&mut *self.conn).await.ok()?;
        let ddl = value(&row, 1, true);
        let ddl = ddl.as_str()?;
        Some(ddl.trim_start().to_ascii_uppercase().starts_with("CREATE TEMPORARY TABLE"))
    }

    /// The session's current database (USE): "" when none is selected, None when it can't be read. Over the text protocol: a
    /// prepared DATABASE() answers with the database it was prepared in (sqlx keeps the statement), so after a USE it said the old one
    pub async fn database(&mut self) -> Option<String> {
        let row = self.conn.fetch_one(sqlx::raw_sql("select cast(database() as char)")).await.ok()?;
        row.try_get::<Option<String>, _>(0).ok().map(Option::unwrap_or_default)
    }

    /// USE `db` (Session::set_schema)
    pub(crate) async fn use_database(&mut self, db: &str) -> AppResult<()> {
        self.conn.execute(format!("USE {}", qurry_shared::sql::quote_ident(crate::store::DbKind::Mysql, db)).as_str()).await?;
        Ok(())
    }

    /// Session::tx_wrote, of what the statements can't tell (a function that writes): the session's UPDATE and DELETE row counts
    /// since its transaction began, up to the last read (exact, but an internal temporary table counts too, so a GROUP BY read
    /// earlier in the transaction may count as a write), or failing that the rows information_schema.innodb_trx says it changed
    /// (served from a cache InnoDB refreshes only when it wasn't read for 0.1 s, so other sessions reading it keep it old: a hint)
    pub(crate) async fn tx_wrote(&mut self) -> Option<bool> {
        let counted = match (self.rows_at_begin, self.rows_before) {
            (Some(begin), Some(before)) => Some(before > begin),
            (Some(_), None) => Some(false),
            _ => None,
        };
        if counted == Some(true) {
            return Some(true);
        }
        tokio::time::sleep(INNODB_TRX_FRESH).await;
        let sql = "select cast(trx_rows_modified as signed) from information_schema.innodb_trx where trx_mysql_thread_id = connection_id()";
        let listed: Option<Option<i64>> = sqlx::query_scalar(sql).persistent(false).fetch_optional(&mut *self.conn).await.ok();
        match (counted, listed.map(|n| n.unwrap_or(0) > 0)) {
            (_, Some(true)) => Some(true),
            (Some(c), _) => Some(c),
            (None, l) => l,
        }
    }

    /// Handler_update + Handler_delete of the session (SHOW SESSION STATUS): rows it updated or deleted so far
    /// None: the server can't say (the write check then falls back to innodb_trx). Err: the connection is gone (app::is_conn_lost,
    /// such as the server's 4031 for an idle transaction), which the caller gives as the statement's error
    async fn changed_rows(&mut self) -> AppResult<Option<i64>> {
        match sqlx::query("SHOW SESSION STATUS WHERE Variable_name IN ('Handler_update', 'Handler_delete')").fetch_all(&mut *self.conn).await {
            Ok(rows) => Ok(rows.iter().map(|r| r.try_get::<String, _>(1).ok().and_then(|v| v.parse::<i64>().ok())).sum()),
            Err(e) => {
                let e = AppError::Db(e);
                if crate::app::is_conn_lost(&e) { Err(e) } else { Ok(None) }
            }
        }
    }

    /// Open `m` on this new session after the rows its old session read, in the database it ran in (Session::reopen), with long
    /// values cut as this session cuts them
    pub async fn reopen(&mut self, m: &crate::session::More, limit: usize, own: bool) -> AppResult<QueryResult> {
        if let Some(db) = m.schema.as_ref().filter(|d| !d.is_empty()) {
            self.own_use |= own;
            self.conn.execute(format!("USE {}", qurry_shared::sql::quote_ident(crate::store::DbKind::Mysql, db)).as_str()).await?;
        }
        self.reread = true;
        let columns = match self.wraps(&m.sql) {
            true => match describe(&mut self.conn, &m.sql).await {
                Ok(c) => Some(c),
                Err(e) if crate::app::is_conn_lost(&e) => return Err(e),
                Err(_) => None,
            },
            false => None,
        };
        self.plan_page(columns.as_deref());
        self.more = Some((m.sql.clone(), m.fetched));
        self.fetch(limit).await
    }

    /// The next page of the result: up to `limit` rows, fewer when their values reach db::PAGE_BYTES first
    pub async fn fetch(&mut self, limit: usize) -> AppResult<QueryResult> {
        let Some((sql, offset)) = self.more.clone() else { return Err(AppError::Msg("No more rows".into())) };
        // The page of a read outside the user's transaction (reading_first) runs as the read did; one read again (reread) read-only too
        let first = self.reading_first();
        let read_only = (first || self.reread) && !self.in_tx && self.begin_read().await;
        let r = self.read_page(&sql, offset, limit).await;
        let mut r = match read_only {
            true => {
                self.end_read().await;
                r.map_err(|e| if first { crate::session::read_first_refused(e) } else { crate::session::read_only_refused(e, crate::session::REREAD_WROTE) })?
            }
            false => r?,
        };
        self.more = if r.truncated { Some((sql, offset + r.rows.len())) } else { None };
        r.in_transaction = self.in_tx;
        Ok(r)
    }

    /// How the pages of the next result read their columns: cut (cut_projection) when they are known (described), else whole
    fn plan_page(&mut self, columns: Option<&[ColumnInfo]>) {
        (self.cut_cols, self.cut_at, self.cut_list) = match columns.and_then(|c| cut_projection(c, self.cut)) {
            Some((list, how)) => (how, self.cut, list),
            None => (Vec::new(), 0, "*".into()),
        };
        self.fits = usize::MAX;
    }

    /// Whether a statement's pages can be read wrapped (wrappable) on this server
    fn wraps(&self, sql: &str) -> bool {
        !self.mariadb && wrappable(sql)
    }

    /// The first page of a console read, wrapped (#194, read_page): `limit` rows at most, so the rows past them never come over
    /// the wire (the text protocol sends the whole result, which the connection must read to its end) and a page of wide rows
    /// stops at db::PAGE_BYTES; long values cut. None: the statement runs as it is, with whole values: it isn't wrappable, it
    /// can't be described (several statements, a syntax error: its own run says so), or the wrapped form failed (duplicate
    /// column names, a statement MySQL takes only on its own), unless it was cancelled, timed out or lost the connection
    async fn first_page(&mut self, sql: &str, limit: usize) -> Option<AppResult<QueryResult>> {
        if !self.wraps(sql) {
            return None;
        }
        let q = page_query(sql);
        let columns = match describe(&mut self.conn, q).await {
            Ok(c) => c,
            // The server's word on it (a session ended for sitting idle: 4031), not the next statement's
            Err(e) if crate::app::is_conn_lost(&e) => return Some(Err(e)),
            Err(_) => return None,
        };
        self.plan_page(Some(&columns));
        match self.read_page(q, 0, limit).await {
            Err(e) if error_number(&e).is_some_and(|n| !matches!(n, 1205 | 1213 | 1317 | 3024)) && !crate::app::is_conn_lost(&e) => {
                self.plan_page(None);
                None
            }
            // The described types, not the wrap's (a JSON column read cut is text)
            Ok(mut r) if !self.cut_cols.is_empty() => {
                r.columns = columns;
                Some(Ok(r))
            }
            r => Some(r),
        }
    }

    /// Up to `limit` rows of `sql` after `offset`: one statement, `SELECT <cut_list> FROM (<sql>) … LIMIT limit OFFSET offset` (on
    /// MariaDB as maria_page says), so one run of it per page (#266: a sorted or filtered page is one scan, not one per chunk).
    /// Rows are taken until their values reach db::PAGE_BYTES (page_rows); the next page starts after the last row taken, and
    /// asks for as many rows as this one took (`fits`). truncated: the statement gave the rows asked for, or the page stopped early
    async fn read_page(&mut self, sql: &str, offset: usize, limit: usize) -> AppResult<QueryResult> {
        let start = Instant::now();
        let limit = limit.min(self.fits);
        let q = match self.mariadb.then(|| maria_page(sql)) {
            Some(MariaPage::Refuse(why)) => return Err(AppError::Msg(format!("MariaDB can't load more rows of this statement: {why}. Add LIMIT … OFFSET … to it to read further"))),
            Some(MariaPage::Append(body)) => format!("{body}\nLIMIT {limit} OFFSET {offset}"),
            _ => page_sql(sql, &self.cut_list, limit, offset),
        };
        let (columns, mut rows, sent) = page_rows(&mut self.conn, &q).await?;
        let cut = cut_cells(&mut rows, &self.cut_cols, self.cut_at);
        let more = sent >= limit || rows.len() < sent;
        if rows.len() < sent {
            self.fits = rows.len().max(1);
        }
        Ok(QueryResult { cut, ..query_result(columns, rows, 0, more, start, true) })
    }

    /// Characters of a long value the pages read from the next result on (Session::set_cut)
    pub(crate) fn set_cut(&mut self, chars: usize) {
        self.cut = chars;
    }

    /// A read of whole values (AppState::fetch_values) in the session, so its open transaction's changes too: under a savepoint
    /// in that transaction; in Manual mode with none open, in a read-only one of its own (autocommit=0 would open the user's)
    pub(crate) async fn read_values(&mut self, sql: &str) -> AppResult<QueryResult> {
        let [set, undo, release] = crate::session::VALUES_SAVEPOINT;
        if self.in_tx {
            self.conn.execute(set).await?;
            let r = run_on(&mut self.conn, sql, usize::MAX).await;
            if r.is_ok() {
                self.conn.execute(release).await?;
            } else {
                // A deadlock ended the transaction, and the savepoint with it
                let _ = self.conn.execute(undo).await;
            }
            return r;
        }
        let own = self.manual && self.begin_read().await;
        let r = run_on(&mut self.conn, sql, usize::MAX).await;
        if own {
            self.end_read().await;
        }
        r
    }
}

/// A statement as a page wraps it: without the `;` it ends with
fn page_query(sql: &str) -> &str {
    sql.trim().trim_end_matches(';').trim()
}

/// A page of `sql` (page_query), the statement on lines of its own: a `--` comment at its end ends there
fn page_sql(sql: &str, list: &str, n: usize, offset: usize) -> String {
    format!("SELECT {list} FROM (\n{sql}\n) AS dbtool_page LIMIT {n} OFFSET {offset}")
}

/// The rows of one page statement `q` (MySession::read_page), taken until their values reach db::PAGE_BYTES (db::PageBudget, #194):
/// the text protocol sends the statement's whole result, so the rows after them are read off the wire and dropped (at most the
/// page's `limit` rows, each as long as the page's cut lets a value be). → (columns, the rows taken, the rows the statement gave)
async fn page_rows(conn: &mut sqlx::MySqlConnection, q: &str) -> AppResult<(Vec<ColumnInfo>, Vec<Vec<Value>>, usize)> {
    let mut budget = crate::db::PageBudget::new(None);
    let (mut columns, mut rows, mut sent, mut full) = (Vec::new(), Vec::new(), 0, false);
    {
        let mut stream = conn.fetch(sqlx::raw_sql(q));
        while let Some(row) = stream.try_next().await? {
            sent += 1;
            if full {
                continue;
            }
            if columns.is_empty() {
                columns = columns_of(&row);
            }
            rows.push((0..row.len()).map(|i| value(&row, i, false)).collect::<Vec<Value>>());
            budget.add(&rows[rows.len() - 1..]);
            full = budget.next(1).is_none();
        }
    }
    // Column info for a page of 0 rows, as run_on reads it
    if sent == 0
        && let Ok(d) = conn.describe(q).await
    {
        columns = d.columns().iter().map(|c| ColumnInfo { name: c.name().to_string(), type_name: c.type_info().name().to_string() }).collect();
    }
    Ok((columns, rows, sent))
}

/// How a MariaDB page of a statement (page_query) is read (#200). MariaDB drops an ORDER BY in a derived table without a LIMIT,
/// so page_sql's wrap would read the rows in another order: a statement with no LIMIT of its own gets `LIMIT n OFFSET o` after
/// its last token (a trailing `;` and comments left out); one with its own top-level LIMIT (or OFFSET … FETCH) is wrapped, since
/// MariaDB keeps the order of a derived table that has a LIMIT. Pages there never cut long values (MySession::wraps is false on
/// MariaDB, so they read `*`). A locking read, INTO, PROCEDURE, an executable comment or several statements can't take an
/// appended LIMIT: Load more is refused with why
#[derive(Clone, Copy, Debug, PartialEq)]
enum MariaPage<'a> {
    Append(&'a str),
    Wrap,
    Refuse(&'static str),
}

fn maria_page(sql: &str) -> MariaPage<'_> {
    use qurry_shared::scope::K;
    if sql.contains("/*!") || sql.contains("/*M!") {
        return MariaPage::Refuse("it holds an executable comment (/*! … */)");
    }
    let mut toks = qurry_shared::scope::lex(sql, true);
    if toks.last().is_some_and(|t| &sql[t.s..t.e] == ";") {
        toks.pop();
    }
    let Some(last) = toks.last() else { return MariaPage::Refuse("it is empty") };
    let (mut depth, mut top) = (0i32, Vec::new());
    for t in &toks {
        match (t.k, &sql[t.s..t.e]) {
            (K::Punct, "(") => depth += 1,
            (K::Punct, ")") => depth -= 1,
            (K::Punct, ";") if depth == 0 => return MariaPage::Refuse("it holds several statements"),
            (K::Word, w) if depth == 0 => top.push(w.to_ascii_lowercase()),
            _ => {}
        }
    }
    let has = |pair: &[&str]| top.windows(pair.len()).any(|w| w.iter().zip(pair).all(|(a, b)| a == b));
    if has(&["for", "update"]) || has(&["for", "share"]) || has(&["lock", "in"]) {
        return MariaPage::Refuse("it locks rows (FOR UPDATE, LOCK IN SHARE MODE)");
    }
    if has(&["into"]) {
        return MariaPage::Refuse("it reads INTO");
    }
    if has(&["procedure"]) {
        return MariaPage::Refuse("it ends with PROCEDURE");
    }
    if has(&["limit"]) || has(&["fetch", "first"]) || has(&["fetch", "next"]) {
        return MariaPage::Wrap;
    }
    MariaPage::Append(&sql[..last.e])
}

/// The statement's columns as the server describes it (a prepare, closed right after)
async fn describe(conn: &mut sqlx::MySqlConnection, sql: &str) -> AppResult<Vec<ColumnInfo>> {
    let d = conn.describe(sql).await?;
    Ok(d.columns().iter().map(|c| ColumnInfo { name: c.name().to_string(), type_name: c.type_info().name().to_string() }).collect())
}

/// Whether a console read's pages can be read wrapped, page by page (MySession::first_page): one plain read (no INTO, no
/// FOR UPDATE / LOCK IN SHARE MODE, no call with side effects: session::plain_read) that gives the same rows each time it runs:
/// no SQL_CALC_FOUND_ROWS (FOUND_ROWS() would count the page), no RAND(), no variable set in it (`:=`), no executable
/// comment (`/*! … */` hides what it runs), no optimizer hint (`/*+ … */`: MAX_EXECUTION_TIME, SET_VAR act on the outer SELECT
/// only, which the wrap makes another). SHOW, EXPLAIN and CALL aren't select-like
fn wrappable(sql: &str) -> bool {
    let kind = crate::store::DbKind::Mysql;
    let s = strip_comments_lead(sql);
    is_select_like(sql)
        && crate::sql::split_statements(sql, kind).len() == 1
        && crate::session::plain_read(sql, kind)
        && !s.contains("sql_calc_found_rows")
        && !s.contains("rand(")
        && !sql.contains(":=")
        && !sql.contains("/*!")
        && !sql.contains("/*M!")
        && !sql.contains("/*+")
}

/// MySQL twin of session::cut_projection (#194): the select list a page reads long values with, each column by its described
/// name (a derived table refuses duplicate names: MySession::first_page then reads whole values), one CutAs per column. Text
/// types read their first cut + 1 characters, JSON its text's; binary strings their first 65 bytes (`value` shows 64 and …, so
/// nothing changes and nothing is flagged); numbers, dates and times, ENUM, BIT and GEOMETRY as they are (sqlx names a SET
/// column CHAR: it reads as text, cut when longer than the cut). None when cut is 0 or no column needs it
pub(crate) fn cut_projection(columns: &[ColumnInfo], cut: usize) -> Option<(String, Vec<CutAs>)> {
    if cut == 0 {
        return None;
    }
    let k = cut + 1;
    let (exprs, how): (Vec<String>, Vec<CutAs>) = columns
        .iter()
        .map(|c| {
            let n = ident(&c.name);
            let (e, how) = match c.type_name.as_str() {
                "CHAR" | "VARCHAR" | "TINYTEXT" | "TEXT" | "MEDIUMTEXT" | "LONGTEXT" => (format!("LEFT({n}, {k})"), CutAs::Text),
                // Its text is the whole value's (the server's form): a JSON value that isn't cut reads as it does whole
                "JSON" => (format!("LEFT(CAST({n} AS CHAR), {k})"), CutAs::Text),
                "BINARY" | "VARBINARY" | "TINYBLOB" | "BLOB" | "MEDIUMBLOB" | "LONGBLOB" => (format!("LEFT({n}, 65)"), CutAs::Bytes),
                _ => return (n, CutAs::Whole),
            };
            (format!("{e} AS {n}"), how)
        })
        .unzip();
    if how.iter().all(|h| *h == CutAs::Whole) {
        return None;
    }
    Some((exprs.join(", "), how))
}

// ───────── Metadata (information_schema) ─────────
// MySQL 8 information_schema columns sometimes come back as binary strings, so everything is CAST(... AS CHAR)

pub async fn list_databases(p: &MySqlPool) -> AppResult<Vec<String>> {
    Ok(sqlx::query_scalar("select cast(schema_name as char) from information_schema.schemata order by 1").fetch_all(p).await?)
}

pub async fn list_schemas(p: &MySqlPool) -> AppResult<Vec<SchemaInfo>> {
    let db: Option<String> = sqlx::query_scalar("select cast(database() as char)").fetch_one(p).await?;
    Ok(db.map(|name| SchemaInfo { is_system: qurry_shared::kind::system_databases(crate::store::DbKind::Mysql).contains(&name.as_str()), name }).into_iter().collect())
}

pub async fn list_objects(p: &MySqlPool, schema: &str) -> AppResult<SchemaObjects> {
    let rels: Vec<(String, String, Option<String>, Option<i64>)> = sqlx::query_as(
        "select cast(table_name as char), cast(table_type as char), cast(nullif(table_comment, '') as char), cast(table_rows as signed) \
         from information_schema.tables where table_schema = ? order by table_name",
    )
    .bind(schema)
    .fetch_all(p)
    .await?;
    let relations = rels
        .into_iter()
        .map(|(name, ty, comment, rows)| RelationInfo { name, kind: if ty.contains("VIEW") { "view".into() } else { "table".into() }, comment, row_estimate: rows })
        .collect();
    let routines: Vec<(String, String, Option<String>, Option<String>)> = sqlx::query_as(
        "select cast(r.routine_name as char), cast(r.routine_type as char), cast(r.dtd_identifier as char), \
           (select cast(group_concat(concat(coalesce(p.parameter_mode, ''), ' ', p.parameter_name, ' ', p.dtd_identifier) order by p.ordinal_position separator ', ') as char) \
              from information_schema.parameters p where p.specific_schema = r.routine_schema and p.specific_name = r.specific_name and p.ordinal_position > 0) \
         from information_schema.routines r where r.routine_schema = ? order by r.routine_name",
    )
    .bind(schema)
    .fetch_all(p)
    .await?;
    let routines = routines
        .into_iter()
        .map(|(name, ty, returns, args)| RoutineInfo {
            name,
            args: args.unwrap_or_default().split(", ").map(str::trim).collect::<Vec<_>>().join(", "),
            returns,
            kind: ty.to_lowercase(),
        })
        .collect();
    Ok(SchemaObjects { relations, routines })
}

pub async fn table_detail(p: &MySqlPool, schema: &str, table: &str) -> AppResult<TableDetail> {
    type Col = (String, String, String, Option<String>, Option<String>, String, Option<String>, String);
    let cols: Vec<Col> = sqlx::query_as(
        "select cast(column_name as char), cast(column_type as char), cast(is_nullable as char), cast(column_default as char), \
           cast(nullif(column_comment, '') as char), cast(column_key as char), cast(character_set_name as char), cast(extra as char) \
         from information_schema.columns where table_schema = ? and table_name = ? order by ordinal_position",
    )
    .bind(schema)
    .bind(table)
    .fetch_all(p)
    .await?;
    let columns = cols
        .into_iter()
        .map(|(name, data_type, nullable, default_value, comment, key, charset, extra)| ColumnMeta {
            name,
            data_type,
            nullable: nullable == "YES",
            default_value,
            comment,
            is_pk: key == "PRI",
            charset,
            auto_increment: extra.to_lowercase().contains("auto_increment"),
        })
        .collect();
    // Key parts joined with a real tab character (not '\\t', which NO_BACKSLASH_ESCAPES reads as two characters). A functional
    // key part (MySQL 8.0.13+) has no column_name but its expression, written as in CREATE INDEX; a server without the
    // expression column (MariaDB, MySQL 5.7) has no functional key parts either
    let idx_sql = |part: &str| {
        format!(
            "select cast(index_name as char), cast(non_unique as signed), cast(group_concat({part} order by seq_in_index separator '\t') as char) \
             from information_schema.statistics where table_schema = ? and table_name = ? group by index_name, non_unique order by index_name"
        )
    };
    let idx_of = |sql: String| async move { sqlx::query_as::<_, (String, i64, String)>(&sql).bind(schema).bind(table).fetch_all(p).await };
    let idx = match idx_of(idx_sql("coalesce(column_name, concat('(', expression, ')'))")).await {
        Err(sqlx::Error::Database(e)) if e.code().as_deref() == Some("42S22") => idx_of(idx_sql("column_name")).await?,
        r => r?,
    };
    let indexes = idx
        .into_iter()
        .map(|(name, non_unique, cols)| {
            let primary = name == "PRIMARY";
            let columns: Vec<String> = cols.split('\t').map(String::from).collect();
            IndexMeta {
                definition: format!("{} {} ({})", if primary { "PRIMARY KEY" } else if non_unique == 0 { "UNIQUE INDEX" } else { "INDEX" }, ident(&name), columns.join(", ")),
                is_unique: non_unique == 0,
                is_primary: primary,
                name,
                columns,
            }
        })
        .collect();
    let cons: Vec<(String, String, Option<String>)> = sqlx::query_as(
        "select cast(tc.constraint_name as char), cast(tc.constraint_type as char), \
           (select cast(concat('FOREIGN KEY (', group_concat(k.column_name order by k.ordinal_position separator ', '), ') REFERENCES ', \
                   max(k.referenced_table_name), ' (', group_concat(k.referenced_column_name order by k.ordinal_position separator ', '), ')') as char) \
              from information_schema.key_column_usage k \
             where k.constraint_schema = tc.constraint_schema and k.constraint_name = tc.constraint_name and k.table_name = tc.table_name and k.referenced_table_name is not null) \
         from information_schema.table_constraints tc where tc.table_schema = ? and tc.table_name = ? order by tc.constraint_name",
    )
    .bind(schema)
    .bind(table)
    .fetch_all(p)
    .await?;
    let constraints = cons
        .into_iter()
        .filter_map(|(name, ty, fk)| {
            let kind = match ty.as_str() {
                "PRIMARY KEY" => "p",
                "FOREIGN KEY" => "f",
                "UNIQUE" => "u",
                "CHECK" => "c",
                _ => return None,
            };
            Some(ConstraintMeta { definition: fk.unwrap_or_else(|| ty.clone()), kind: kind.into(), name })
        })
        .collect();
    Ok(TableDetail { columns, indexes, constraints })
}

/// The Structure view: table_detail plus foreign keys both ways, triggers and table options
pub async fn table_structure(p: &MySqlPool, schema: &str, table: &str) -> AppResult<TableStructure> {
    let detail = table_detail(p, schema, table).await?;
    // Foreign keys of this table, then those pointing at it (a self-reference is in both). Two queries: an OR across both
    // sides keeps information_schema from narrowing to one table and reads every foreign key on the server
    let fks = |side: &'static str| async move {
        type Fk = (String, String, String, String, String, String, String, String, String);
        let rows: Vec<Fk> = sqlx::query_as(&format!(
            "select cast(k.constraint_name as char), cast(k.table_schema as char), cast(k.table_name as char), \
               cast(group_concat(k.column_name order by k.ordinal_position separator '\t') as char), \
               cast(k.referenced_table_schema as char), cast(k.referenced_table_name as char), \
               cast(group_concat(k.referenced_column_name order by k.ordinal_position separator '\t') as char), \
               cast(r.update_rule as char), cast(r.delete_rule as char) \
             from information_schema.key_column_usage k \
             join information_schema.referential_constraints r on r.constraint_schema = k.constraint_schema and r.constraint_name = k.constraint_name and r.table_name = k.table_name \
             where k.referenced_table_name is not null and k.{side}table_schema = ? and k.{side}table_name = ? \
             group by k.constraint_schema, k.constraint_name, k.table_schema, k.table_name, k.referenced_table_schema, k.referenced_table_name, r.update_rule, r.delete_rule \
             order by 2, 3, 1"
        ))
        .bind(schema)
        .bind(table)
        .fetch_all(p)
        .await?;
        let split = |s: String| s.split('\t').map(String::from).collect::<Vec<_>>();
        AppResult::Ok(
            rows.into_iter()
                .map(|(name, schema, table, columns, ref_schema, ref_table, ref_columns, on_update, on_delete)| ForeignKeyMeta { name, schema, table, columns: split(columns), ref_schema, ref_table, ref_columns: split(ref_columns), on_update, on_delete })
                .collect::<Vec<_>>(),
        )
    };
    let (foreign_keys, referenced_by) = (fks("").await?, fks("referenced_").await?);
    let trg: Vec<(String, String, String, String)> = sqlx::query_as(
        "select cast(trigger_name as char), cast(action_timing as char), cast(event_manipulation as char), cast(action_statement as char) \
         from information_schema.triggers where event_object_schema = ? and event_object_table = ? order by action_timing, event_manipulation, action_order",
    )
    .bind(schema)
    .bind(table)
    .fetch_all(p)
    .await?;
    let triggers = trg
        .into_iter()
        .map(|(name, timing, events, body)| TriggerMeta {
            definition: format!("CREATE TRIGGER {} {timing} {events} ON {} FOR EACH ROW {body}", ident(&name), ident(table)),
            name,
            timing,
            events,
        })
        .collect();
    type S = Option<String>;
    // No AUTO_INCREMENT: information_schema caches it (information_schema_stats_expiry), so it would lag the SQL view
    let (engine, row_format, collation, charset, create_opts, comment): (S, S, S, S, S, S) = sqlx::query_as(
        "select cast(t.engine as char), cast(t.row_format as char), cast(t.table_collation as char), cast(c.character_set_name as char), \
           cast(nullif(t.create_options, '') as char), cast(nullif(t.table_comment, '') as char) \
         from information_schema.tables t \
         left join information_schema.collation_character_set_applicability c on c.collation_name = t.table_collation \
         where t.table_schema = ? and t.table_name = ?",
    )
    .bind(schema)
    .bind(table)
    .fetch_one(p)
    .await?;
    let options = [("Engine", engine), ("Charset", charset), ("Collation", collation), ("Row format", row_format), ("Options", create_opts)]
        .into_iter()
        .filter_map(|(k, v)| v.map(|v| (k.to_string(), v)))
        .collect();
    Ok(TableStructure { detail, foreign_keys: Some(foreign_keys), referenced_by: Some(referenced_by), triggers: Some(triggers), options: Some(options), comment, only_visible: true })
}

pub async fn object_ddl(p: &MySqlPool, schema: &str, name: &str, kind: &str) -> AppResult<String> {
    let fq = format!("{}.{}", ident(schema), ident(name));
    let mut conn = p.acquire().await?;
    let (sql, col) = match kind {
        "view" => (format!("SHOW CREATE VIEW {fq}"), 1),
        "routine" | "function" | "procedure" => {
            let ty: Option<String> = sqlx::query_scalar("select cast(routine_type as char) from information_schema.routines where routine_schema = ? and routine_name = ? limit 1")
                .bind(schema)
                .bind(name)
                .fetch_optional(&mut *conn)
                .await?;
            (format!("SHOW CREATE {} {fq}", ty.unwrap_or_else(|| "FUNCTION".into())), 2)
        }
        _ => (format!("SHOW CREATE TABLE {fq}"), 1),
    };
    let r = run_on(&mut conn, &sql, 1).await?;
    let ddl = r.rows.first().and_then(|row| row.get(col)).and_then(|v| v.as_str()).unwrap_or_default().to_string();
    Ok(format!("{ddl};"))
}

pub async fn completion_meta(p: &MySqlPool) -> AppResult<Vec<CompletionTable>> {
    let rows: Vec<(String, String, String, String)> = sqlx::query_as(&format!(
        "select cast(table_schema as char), cast(table_name as char), cast(column_name as char), cast(column_type as char) \
         from information_schema.columns where table_schema = database() order by table_name, ordinal_position limit {}",
        qurry_shared::complete::COLUMN_LIMIT
    ))
    .fetch_all(p)
    .await?;
    let mut out: Vec<CompletionTable> = Vec::new();
    for (schema, name, col, ty) in rows {
        match out.last_mut() {
            Some(t) if t.schema == schema && t.name == name => t.columns.push((col, ty)),
            _ => out.push(CompletionTable { schema, name, columns: vec![(col, ty)], ..Default::default() }),
        }
    }
    // Foreign keys (FK-aware joins): one row per column, in key order
    let fks: Vec<(String, String, String, String, String, String, String)> = sqlx::query_as(
        "select cast(table_schema as char), cast(table_name as char), cast(constraint_name as char), cast(column_name as char), \
           cast(referenced_table_schema as char), cast(referenced_table_name as char), cast(referenced_column_name as char) \
         from information_schema.key_column_usage where table_schema = database() and referenced_table_name is not null \
         order by table_name, constraint_name, ordinal_position limit 20000",
    )
    .fetch_all(p)
    .await?;
    // Tables by (schema, name): thousands of tables and FK rows are matched without a scan per row
    let at: std::collections::HashMap<(String, String), usize> = out.iter().enumerate().map(|(i, t)| ((t.schema.clone(), t.name.clone()), i)).collect();
    let mut last: Option<(String, String, String)> = None;
    for (schema, name, constraint, col, ref_schema, ref_table, ref_col) in fks {
        let Some(&i) = at.get(&(schema.clone(), name.clone())) else { continue };
        let t = &mut out[i];
        let key = Some((schema, name, constraint));
        match t.fks.last_mut() {
            Some(fk) if last == key => {
                fk.columns.push(col);
                fk.ref_columns.push(ref_col);
            }
            _ => t.fks.push(qurry_shared::complete::ForeignKey { columns: vec![col], ref_schema, ref_table, ref_columns: vec![ref_col] }),
        }
        last = key;
    }
    // Stored functions with their parameters, for completion and signature help
    let fns: Vec<(String, String, String, String)> = sqlx::query_as(
        "select cast(r.routine_schema as char), cast(r.routine_name as char), \
           cast(coalesce((select group_concat(concat(x.parameter_name, ' ', x.dtd_identifier) order by x.ordinal_position separator ', ') \
             from information_schema.parameters x where x.specific_schema = r.routine_schema and x.specific_name = r.specific_name and x.ordinal_position > 0), '') as char), \
           cast(coalesce(r.dtd_identifier, '') as char) \
         from information_schema.routines r where r.routine_schema = database() and r.routine_type = 'FUNCTION' order by 2 limit 5000",
    )
    .fetch_all(p)
    .await?;
    out.extend(fns.into_iter().map(|(schema, name, args, returns)| CompletionTable { schema, name, routine: Some(qurry_shared::complete::Routine { args, returns }), ..Default::default() }));
    Ok(out)
}

pub async fn object_index(p: &MySqlPool) -> AppResult<Vec<IndexEntry>> {
    let rows: Vec<(String, String, String)> = sqlx::query_as(
        "select cast(database() as char), cast(database() as char), cast('schema' as char) from dual where database() is not null \
         union all \
         select cast(table_schema as char), cast(table_name as char), cast(if(table_type like '%VIEW%', 'view', 'table') as char) from information_schema.tables where table_schema = database() \
         union all \
         select cast(routine_schema as char), cast(routine_name as char), cast(lower(routine_type) as char) from information_schema.routines where routine_schema = database()",
    )
    .fetch_all(p)
    .await?;
    Ok(rows.into_iter().map(|(schema, name, kind)| IndexEntry { schema, name, kind }).collect())
}

/// One statement per table in read-only transactions that span many tables (#264: START TRANSACTION, the SELECT and a
/// ROLLBACK per table before), each begun again after FTS_TX_TABLES tables or FTS_TX_TIME. Held to `limits`; what became of
/// every table is in the report
pub async fn full_text_search(p: &MySqlPool, r: &FtsRequest, limits: &crate::meta::FtsLimits) -> AppResult<crate::meta::FtsReport> {
    use crate::meta::{FTS_TX_TABLES, FTS_TX_TIME, FtsTable, fts_plan, fts_time_left};
    let schemas = if r.schemas.is_empty() && r.tables.is_empty() { vec![] } else { r.schemas.clone() };
    let mut cond_rel = Vec::new();
    if !schemas.is_empty() {
        cond_rel.push(format!("c.table_schema in ({})", schemas.iter().map(|s| lit(s)).collect::<Vec<_>>().join(",")));
    }
    for (s, t) in &r.tables {
        cond_rel.push(format!("(c.table_schema = {} and c.table_name = {})", lit(s), lit(t)));
    }
    if cond_rel.is_empty() {
        return Ok(Default::default());
    }
    // With the rows the engine estimates (a view has none)
    let rows: Vec<(String, String, String, String, Option<i64>)> = sqlx::query_as(&format!(
        "select cast(c.table_schema as char), cast(c.table_name as char), cast(c.column_name as char), cast(c.data_type as char), \
                cast(case when t.table_type = 'BASE TABLE' then t.table_rows end as signed) \
         from information_schema.columns c join information_schema.tables t on t.table_schema = c.table_schema and t.table_name = c.table_name \
         where ({}) order by c.table_schema, c.table_name, c.ordinal_position",
        cond_rel.join(" or ")
    ))
    .fetch_all(p)
    .await?;
    const TEXT: [&str; 9] = ["char", "varchar", "tinytext", "text", "mediumtext", "longtext", "enum", "set", "json"];
    const NUM: [&str; 10] = ["tinyint", "smallint", "mediumint", "int", "bigint", "decimal", "float", "double", "bit", "year"];
    let numeric_text = r.text.trim().parse::<f64>().is_ok();
    let esc = |t: &str| t.replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_");
    let cond = |col: &str, numeric: bool| -> String {
        let c = format!("cast({} as char)", ident(col));
        let t = &r.text;
        if numeric {
            return format!("{c} = {}", lit(t.trim()));
        }
        let (lhs, rhs_wrap): (String, fn(String) -> String) =
            if r.match_case { (format!("{c} collate utf8mb4_bin"), |x| x) } else { (format!("lower({c})"), |x| format!("lower({x})")) };
        match r.mode.as_str() {
            "matches" => format!("{lhs} = {}", rhs_wrap(lit(t))),
            "starts" => format!("{lhs} like {}", rhs_wrap(lit(&format!("{}%", esc(t))))),
            "ends" => format!("{lhs} like {}", rhs_wrap(lit(&format!("%{}", esc(t))))),
            "like" => format!("{lhs} like {}", rhs_wrap(lit(t))),
            _ => format!("{lhs} like {}", rhs_wrap(lit(&format!("%{}%", esc(t))))),
        }
    };
    let mut tables: Vec<FtsTable> = Vec::new();
    for (schema, table, col, ty, estimate) in rows {
        let ty = ty.to_lowercase();
        let numeric = NUM.contains(&ty.as_str());
        let take = match r.columns.as_str() {
            "numeric" => numeric && numeric_text,
            "all" => !numeric || numeric_text,
            _ => TEXT.contains(&ty.as_str()),
        };
        let c = if take { Some(cond(&col, numeric)) } else { None };
        match tables.last_mut() {
            Some(t) if t.schema == schema && t.table == table => t.conds.extend(c),
            _ => tables.push(FtsTable { schema, table, conds: c.into_iter().collect(), rows: estimate.and_then(|n| u64::try_from(n).ok()) }),
        }
    }
    let (tables, mut report) = fts_plan(r, limits, tables);
    if tables.is_empty() {
        return Ok(report);
    }
    // Dropped half-way (an MCP call cancelled, an error): closed, its statement killed on the server by the connection's id; its
    // transaction and time limit never go back to the pool
    let (mut conn, session) = crate::backend::mysql::ReadSession::open(p).await?;
    let started = Instant::now();
    // The session's time limit (MySQL's max_execution_time, MariaDB's max_statement_time: ReadSession)
    let mut limit_ms = 0u128;
    // The open transaction: its tables so far, when it began
    let mut tx: Option<(usize, Instant)> = None;
    let mut left = tables.iter();
    for t in left.by_ref() {
        let Some(time) = fts_time_left(limits, started).map(|d| d.as_millis()) else {
            report.not_searched.push(t.name());
            break;
        };
        if time != limit_ms {
            if let Some(set) = session.limit(time) {
                let _ = conn.execute(set.as_str()).await;
            }
            limit_ms = time;
        }
        // READ ONLY and rolled back: a view or function with side effects (an INSERT in a stored function) is refused, not committed
        tx = match tx {
            Some((n, at)) if n < FTS_TX_TABLES && at.elapsed() < FTS_TX_TIME => Some((n + 1, at)),
            // The next transaction as READ ONLY as this one, in one statement (#270)
            Some(_) => {
                conn.execute("ROLLBACK AND CHAIN").await?;
                Some((1, Instant::now()))
            }
            None => {
                conn.execute("START TRANSACTION READ ONLY").await?;
                Some((1, Instant::now()))
            }
        };
        let where_clause = t.conds.join(" OR ");
        let sql = format!("select * from {}.{} where {where_clause} limit {}", ident(&t.schema), ident(&t.table), r.limit.max(1));
        match run_on(&mut conn, &sql, r.limit.max(1)).await {
            Ok(result) => {
                report.searched += 1;
                if !result.rows.is_empty() {
                    report.hits.push(FtsHit { schema: t.schema.clone(), table: t.table.clone(), where_clause, result });
                }
            }
            Err(e) => {
                crate::log!("[qurry] fts {}: {}", t.name(), crate::logfile::error_kind(&e));
                // 3024: max_execution_time · 1969: MariaDB's max_statement_time · 1317: interrupted
                match error_number(&e) {
                    Some(3024 | 1969 | 1317) => report.timed_out.push(t.name()),
                    _ if crate::app::is_conn_lost(&e) => return Err(e),
                    _ => report.failed.push((t.name(), e.to_string())),
                }
                // A deadlock (and a lock wait timeout, with innodb_rollback_on_timeout) rolled the transaction back: the next one
                // is begun as READ ONLY again, not chained from none (that one would take the session's default, read-write)
                if matches!(error_number(&e), Some(1213 | 1205)) {
                    conn.execute("ROLLBACK").await?;
                    tx = None;
                }
            }
        }
    }
    report.not_searched.extend(left.map(FtsTable::name));
    // As an MCP read ends: the session's time limit back as it was, and what a function in a searched view left on the session gone
    crate::backend::mysql::end_read_only(conn, &session).await;
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::Backend;
    use crate::db::Pool;
    use crate::store::ConnectionConfig;

    /// The console asks the server after any statement but a SELECT and a row change (they never commit the open transaction),
    /// whether it ran or failed
    #[test]
    fn asks_the_server_after_all_but_dml() {
        let a = |q: &str| asks_server(q, &strip_comments_lead(q));
        for q in ["UPDATE t SET a = 1", "-- x\ninsert into t values (1)", "delete from t", "replace into t values (1)", "load data infile 'x' into table t", "show tables", "explain select 1", "desc t", "select 1", "with x as (select 1) select * from x", "update/**/t set a = 1"] {
            assert!(!a(q), "{q}");
        }
        for q in [
            "set password = 'x'", "alter user u identified by 'x'", "install plugin p soname 'p.so'", "unlock tables", "lock tables t write", "set autocommit = 1",
            "set transaction isolation level read uncommitted", "call p()", "do 0", "load index into cache t", "start replica", "lock instance for backup", "updatex",
            "create temporary table x (a int)", "analyze update t set v = 1", "commit", "commit transaction",
        ] {
            assert!(a(q), "{q}");
        }
    }

    /// A CALL or EXECUTE can end the transaction either way (a procedure's ROLLBACK, a prepared COMMIT); other statements commit it
    #[test]
    fn call_and_execute_end_in_procedure() {
        for q in ["call p()", "CALL s.p", "-- x\n call p()", "execute stmt", "EXECUTE s USING @a", "call/**/p()", "execute/**/s"] {
            assert!(ends_in_procedure(&strip_comments_lead(q)), "{q}");
        }
        for q in ["create table t (a int)", "set password = 'x'", "callx", "do 0", "deallocate prepare s", "prepare s from 'commit'", "begin", "BEGIN WORK;", "begin ;"] {
            assert!(!ends_in_procedure(&strip_comments_lead(q)), "{q}");
        }
        for q in ["BEGIN NOT ATOMIC SELECT 1; END", "begin/*x*/not atomic select 1; end", "begin # x\n not atomic select 1; end"] {
            assert!(ends_in_procedure(&strip_comments_lead(q)), "{q}");
        }
    }

    /// Only a plain BEGIN commits the open transaction and opens one; a MariaDB compound statement asks the server
    #[test]
    fn plain_begin_only() {
        for q in ["begin", "BEGIN;", "-- x\nbegin work", "begin  work ;", "begin -- x", "BEGIN /* x */", "begin /* x */ work", "begin work -- go", "begin; -- note", "begin\n# x", "begin/* x */"] {
            assert!(is_begin(&strip_comments_lead(q)), "{q}");
            assert!(!ends_in_procedure(&strip_comments_lead(q)), "{q}");
        }
        for q in ["begin not atomic select 1; end", "BEGIN NOT ATOMIC\n  UPDATE t SET v = 1;\nEND", "begin /* x */ not atomic select 1; end", "begin/*x*/not atomic select 1; end", "begin # x\n not atomic select 1; end", "beginx", "begin_x"] {
            assert!(!is_begin(&strip_comments_lead(q)), "{q}");
        }
    }

    fn cols(v: &[(&str, &str)]) -> Vec<ColumnInfo> {
        v.iter().map(|(n, t)| ColumnInfo { name: n.to_string(), type_name: t.to_string() }).collect()
    }

    /// The cut per described type (#194): text types and JSON read their first cut + 1 characters, binary strings their first 65
    /// bytes; numbers, dates, ENUM, BIT and GEOMETRY as they are; every column by its name in backticks
    #[test]
    fn cut_projection_per_type() {
        let c = cols(&[
            ("v", "VARCHAR"), ("c", "CHAR"), ("t", "TEXT"), ("tt", "TINYTEXT"), ("mt", "MEDIUMTEXT"), ("lt", "LONGTEXT"), ("j", "JSON"),
            ("b", "BLOB"), ("vb", "VARBINARY"), ("bi", "BINARY"), ("lb", "LONGBLOB"), ("i", "INT"), ("dt", "DATETIME"), ("g", "GEOMETRY"),
            ("e", "ENUM"), ("bit", "BIT"), ("d", "DECIMAL"), ("Note `x`", "TEXT"), ("select", "INT"),
        ]);
        let (list, how) = cut_projection(&c, 64).unwrap();
        assert_eq!(
            list,
            "LEFT(`v`, 65) AS `v`, LEFT(`c`, 65) AS `c`, LEFT(`t`, 65) AS `t`, LEFT(`tt`, 65) AS `tt`, LEFT(`mt`, 65) AS `mt`, LEFT(`lt`, 65) AS `lt`, \
             LEFT(CAST(`j` AS CHAR), 65) AS `j`, LEFT(`b`, 65) AS `b`, LEFT(`vb`, 65) AS `vb`, LEFT(`bi`, 65) AS `bi`, LEFT(`lb`, 65) AS `lb`, \
             `i`, `dt`, `g`, `e`, `bit`, `d`, LEFT(`Note ``x```, 65) AS `Note ``x```, `select`"
        );
        use CutAs::*;
        assert_eq!(how, [Text, Text, Text, Text, Text, Text, Text, Bytes, Bytes, Bytes, Bytes, Whole, Whole, Whole, Whole, Whole, Whole, Text, Whole]);
        assert_eq!(cut_projection(&cols(&[("i", "INT"), ("g", "GEOMETRY"), ("e", "ENUM")]), 64), None, "nothing to cut: whole values");
        assert_eq!(cut_projection(&c, 0), None);
    }

    /// A page's chunk: the statement without its `;`, on lines of its own (a trailing comment ends there)
    #[test]
    fn page_sql_keeps_the_semicolon_out() {
        let q = page_query("  select * from t -- note\n ; ");
        assert_eq!(q, "select * from t -- note");
        assert_eq!(page_sql(q, "*", 64, 0), "SELECT * FROM (\nselect * from t -- note\n) AS dbtool_page LIMIT 64 OFFSET 0");
        assert_eq!(page_sql("select 1", "LEFT(`a`, 9) AS `a`", 30, 64), "SELECT LEFT(`a`, 9) AS `a` FROM (\nselect 1\n) AS dbtool_page LIMIT 30 OFFSET 64");
    }

    /// One plain read that gives the same rows each time it runs is read wrapped; everything else runs as it is
    #[test]
    fn wrappable_reads() {
        for q in ["select * from logs", "SELECT * FROM `demo`.`logs`;", "with x as (select 1) select * from x", "(select 1) union (select 2)", "select a, 2 as a from t", "-- x\nselect 1"] {
            assert!(wrappable(q), "{q}");
        }
        for q in [
            "select * from t for update", "select * from t lock in share mode", "select * from t for share", "select sql_calc_found_rows * from t limit 5",
            "select 1 into @a", "select * from t into outfile '/tmp/x'", "select @n := @n + 1 from t", "show tables", "explain select 1", "call p()",
            "select 1; select 2", "select /*!50000 sleep(1) */ 1", "select get_lock('x', 1)", "update t set a = 1", "desc t",
            "select /*+ MAX_EXECUTION_TIME(1000) */ * from t", "SELECT /*+ SET_VAR(sort_buffer_size = 16M) */ * from t order by a",
            "select * from t order by RAND() limit 5",
        ] {
            assert!(!wrappable(q), "{q}");
        }
    }

    /// A plain read held to its first rows on the server (#260): LIMIT after its last token, a derived table when it has a LIMIT
    /// of its own; nothing for a read no LIMIT can be added to, which runs as it is
    #[test]
    fn limited_reads() {
        assert_eq!(limited("select * from t order by id desc; ", 11).as_deref(), Some("select * from t order by id desc\nLIMIT 11"));
        assert_eq!(limited("select * from t -- all", 11).as_deref(), Some("select * from t\nLIMIT 11"));
        assert_eq!(limited("(select 1) union (select 2)", 3).as_deref(), Some("(select 1) union (select 2)\nLIMIT 3"));
        assert_eq!(limited("select * from t limit 5 -- own", 3).as_deref(), Some("SELECT * FROM (\nselect * from t limit 5 -- own\n) AS dbtool_page LIMIT 3"));
        for q in ["select * from t for update", "show tables", "select /*+ MAX_EXECUTION_TIME(1000) */ * from t", "select 1; select 2", "update t set a = 1", "select * from t order by rand()"] {
            assert_eq!(limited(q, 3), None, "{q}");
        }
    }

    /// A MariaDB page (#200): LIMIT appended after the last token when the statement has none of its own, wrapped when it has,
    /// refused where an appended LIMIT can't go
    #[test]
    fn maria_page_reads() {
        use MariaPage::*;
        for (q, body) in [
            ("select id from t order by id desc", "select id from t order by id desc"),
            ("select id from t order by id desc;", "select id from t order by id desc"),
            ("select id from t order by id desc ; -- last", "select id from t order by id desc"),
            ("select id from t order by id desc -- last", "select id from t order by id desc"),
            ("select id from t order by id desc /* end */", "select id from t order by id desc"),
            ("select id from t order by id desc # x", "select id from t order by id desc"),
            ("with c as (select id from t limit 5) select id from c order by id", "with c as (select id from t limit 5) select id from c order by id"),
            ("select * from (select a from t limit 3) x", "select * from (select a from t limit 3) x"),
            ("select `limit` from t where a = 'for update'", "select `limit` from t where a = 'for update'"),
            ("select a from t union select a from u order by a", "select a from t union select a from u order by a"),
            ("select * from t for system_time all order by id", "select * from t for system_time all order by id"),
            ("select a, row_number() over (order by a) from t", "select a, row_number() over (order by a) from t"),
        ] {
            assert_eq!(maria_page(q), Append(body), "{q}");
        }
        for q in ["select id from t order by id desc limit 220", "select a from t union select a from u limit 5", "select * from t order by id offset 5 rows fetch first 10 rows only"] {
            assert_eq!(maria_page(q), Wrap, "{q}");
        }
        for q in ["select * from t for update", "select * from t order by id lock in share mode", "select 1 into @a", "select 1; select 2", "select /*!50000 1 */", "select /*M!100000 1 */", "select a from t procedure analyse()"] {
            assert!(matches!(maria_page(q), Refuse(_)), "{q}");
        }
    }

    /// A page's cut cells are numbered by their row in the page
    #[test]
    fn cut_cells_across_chunks() {
        use CutAs::*;
        let long = "x".repeat(70);
        let mut page: Vec<Vec<Value>> = (0..64).map(|i| vec![Value::from(i), Value::from(if i == 63 { long.as_str() } else { "a" })]).collect();
        page.extend((64..100).map(|i| vec![Value::from(i), Value::from(if i % 10 == 0 { long.as_str() } else { "b" })]));
        let cut = cut_cells(&mut page, &[Whole, Text], 64);
        assert_eq!(cut, [[63, 1], [70, 1], [80, 1], [90, 1]]);
        assert_eq!(page[70][1], Value::from("x".repeat(64)));
    }

    /// QURRY_TEST_MY=host:port:user:password:db (crate::testenv): the data source and its password
    fn server() -> Option<(ConnectionConfig, String)> {
        let crate::testenv::Server { mut cfg, password } = crate::testenv::my()?;
        (cfg.id, cfg.name) = ("my".into(), "my".into());
        Some((cfg, password.unwrap_or_default()))
    }

    /// QURRY_TEST_MARIADB=host:port:user:password:db (crate::testenv): a MariaDB data source and its password
    fn mariadb() -> Option<(ConnectionConfig, String)> {
        let crate::testenv::Server { mut cfg, password } = crate::testenv::mariadb()?;
        (cfg.id, cfg.name) = ("maria".into(), "maria".into());
        Some((cfg, password.unwrap_or_default()))
    }

    /// A session on the server with `table` holding ids 1 … 250
    async fn ordered_table(server: Option<(ConnectionConfig, String)>, table: &str) -> Option<(MySqlPool, MySession)> {
        let (cfg, pw) = server?;
        let Pool::My(p) = crate::db::connect(&cfg, Some(pw.as_str())).await.expect("connect") else { unreachable!() };
        let mut s = MySession::open(&p).await.unwrap();
        for q in [
            format!("drop table if exists {table}"),
            format!("create table {table} (id int primary key)"),
            // A plain VALUES list: MySQL 5.7 (CI's compat job) has no WITH RECURSIVE
            format!("insert into {table} values {}", (1..=250).map(|i| format!("({i})")).collect::<Vec<_>>().join(", ")),
        ] {
            s.run(&q, 10).await.unwrap();
        }
        Some((p, s))
    }

    fn ids(r: &QueryResult) -> Vec<i64> {
        r.rows.iter().map(|row| row[0].as_i64().unwrap()).collect()
    }

    /// The pages of `sql`, 100 rows each, as Load more reads them
    async fn pages(s: &mut MySession, sql: &str) -> Vec<Vec<i64>> {
        let mut r = s.run(sql, 100).await.unwrap_or_else(|e| panic!("{sql}: {e}"));
        let mut out = vec![ids(&r)];
        while r.truncated {
            r = s.fetch(100).await.unwrap_or_else(|e| panic!("{sql}: {e}"));
            out.push(ids(&r));
        }
        out
    }

    fn desc(from: i64, to: i64) -> Vec<i64> {
        (to..=from).rev().collect()
    }

    /// `order by id desc` paged across 3 pages, in that order (#200: MariaDB dropped the ORDER BY of the wrapped next pages)
    async fn ordered_desc_pages(server: Option<(ConnectionConfig, String)>, table: &str) {
        let Some((_p, mut s)) = ordered_table(server, table).await else { return };
        let sql = format!("select id from {table} order by id desc");
        assert_eq!(pages(&mut s, &sql).await, [desc(250, 151), desc(150, 51), desc(50, 1)]);
        s.run(&format!("drop table {table}"), 10).await.unwrap();
    }

    /// MariaDB: QURRY_TEST_MARIADB=… cargo test -p qurry-core mariadb_ -- --ignored
    #[tokio::test]
    #[ignore]
    async fn mariadb_load_more_keeps_the_order() {
        ordered_desc_pages(mariadb(), "qurry_order_desc").await;
    }

    /// The same pages on MySQL, read wrapped as before
    #[tokio::test]
    #[ignore]
    async fn mysql_load_more_keeps_the_order() {
        ordered_desc_pages(server(), "qurry_order_desc").await;
    }

    /// Reopened on a new session (a reconnect), after the rows read, in the same order
    async fn reopened_in_order(server: Option<(ConnectionConfig, String)>, table: &str) {
        let Some((p, mut s)) = ordered_table(server, table).await else { return };
        let r = s.run(&format!("select id from {table} order by id desc"), 100).await.unwrap();
        assert_eq!(ids(&r), desc(250, 151));
        let m = crate::session::More { schema: s.database().await, ..s.more().unwrap() };
        let mut again = MySession::open(&p).await.unwrap();
        assert_eq!(ids(&again.reopen(&m, 100, false).await.unwrap()), desc(150, 51));
        assert_eq!(ids(&again.fetch(100).await.unwrap()), desc(50, 1));
        s.run(&format!("drop table {table}"), 10).await.unwrap();
    }

    #[tokio::test]
    #[ignore]
    async fn mariadb_reopen_keeps_the_order() {
        reopened_in_order(mariadb(), "qurry_order_reopen").await;
    }

    #[tokio::test]
    #[ignore]
    async fn mysql_reopen_keeps_the_order() {
        reopened_in_order(server(), "qurry_order_reopen").await;
    }

    /// A statement with its own LIMIT is read wrapped (MariaDB keeps the order of a derived table with a LIMIT); a locking read
    /// is refused, with why
    #[tokio::test]
    #[ignore]
    async fn mariadb_own_limit_and_locking_read() {
        let t = "qurry_order_limit";
        let Some((_p, mut s)) = ordered_table(mariadb(), t).await else { return };
        assert_eq!(pages(&mut s, &format!("select id from {t} order by id desc limit 220")).await, [desc(250, 151), desc(150, 51), desc(50, 31)]);
        assert!(s.run(&format!("select id from {t} order by id desc for update"), 100).await.unwrap().truncated);
        let e = s.fetch(100).await.unwrap_err().to_string();
        assert!(e.contains("MariaDB can't load more rows") && e.contains("FOR UPDATE"), "{e}");
        s.run(&format!("drop table {t}"), 10).await.unwrap();
    }

    /// A trailing `;` and trailing comments are left out of the appended LIMIT; a CTE with ORDER BY pages in order
    #[tokio::test]
    #[ignore]
    async fn mariadb_trailing_semicolon_comment_and_cte() {
        let t = "qurry_order_tail";
        let Some((_p, mut s)) = ordered_table(mariadb(), t).await else { return };
        for q in [
            format!("select id from {t} order by id desc;"),
            format!("select id from {t} order by id desc; -- last"),
            format!("select id from {t} order by id desc -- last"),
            format!("select id from {t} order by id desc /* end */"),
            format!("select id from {t} order by id desc # end"),
            format!("with c as (select id from {t}) select id from c order by id desc"),
        ] {
            assert_eq!(pages(&mut s, &q).await, [desc(250, 151), desc(150, 51), desc(50, 1)], "{q}");
        }
        s.run(&format!("drop table {t}"), 10).await.unwrap();
    }

    /// Notify when a source without SSL set connected in plaintext (silent when connected over TLS)
    #[tokio::test]
    #[ignore]
    async fn mysql_plaintext_is_reported() {
        let Some((cfg, pw)) = server() else { return };
        // Treat it as a remote server (this machine · tunnels aren't notified)
        let remote = ConnectionConfig { host: "db.example".into(), ..cfg.clone() };
        // Default connection: silent if TLS works; notify if it fell back to plaintext (MySQL 5.7 without TLS 1.2)
        let Pool::My(auto) = crate::db::connect(&cfg, Some(pw.as_str())).await.expect("connect") else { unreachable!() };
        let (_, cipher): (String, String) = sqlx::query_as("SHOW SESSION STATUS LIKE 'Ssl_cipher'").fetch_one(&auto).await.unwrap();
        assert_eq!(auto.plaintext_note(&remote).await.is_some(), cipher.is_empty());
        let opts = sqlx::mysql::MySqlConnectOptions::new().host(&cfg.host).port(cfg.port).username(&cfg.user).password(&pw).ssl_mode(sqlx::mysql::MySqlSslMode::Disabled);
        let plain = sqlx::mysql::MySqlPoolOptions::new().max_connections(1).connect_with(opts).await.unwrap();
        assert!(plain.plaintext_note(&remote).await.is_some_and(|n| n.contains("Not encrypted")));
        assert_eq!(plain.plaintext_note(&cfg).await, None, "this computer: nothing to intercept");
    }

    /// MCP execute path: the prepared-statement protocol takes exactly one statement
    #[tokio::test]
    #[ignore]
    async fn mysql_prepared_batch_refuses_multiple_statements() {
        let Some((cfg, pw)) = server() else { return };
        let Pool::My(p) = crate::db::connect(&cfg, Some(pw.as_str())).await.expect("connect") else { unreachable!() };
        sqlx::raw_sql("drop table if exists qurry_prep; create table qurry_prep (a int)").execute(&p).await.unwrap();
        assert!(p.execute_batch(&["insert into qurry_prep values (1); drop table qurry_prep".into()], false, true, &[]).await.is_err());
        assert_eq!(p.execute_batch(&["insert into qurry_prep values (1)".into()], false, true, &[]).await.unwrap().0, 1);
        sqlx::raw_sql("drop table qurry_prep").execute(&p).await.unwrap();
    }

    /// A console's first page (#194): read wrapped, long values cut (JSON, BLOB and the others as they are whole, the described
    /// types); what the wrap can't take runs as before, with whole values and nothing flagged: FOR UPDATE, SHOW, duplicate names,
    /// SQL_CALC_FOUND_ROWS (FOUND_ROWS() counts its rows). QURRY_TEST_MY=… cargo test -p qurry-core mysql_first_page -- --ignored
    #[tokio::test]
    #[ignore]
    async fn mysql_first_page_wraps_or_falls_back() {
        let Some((cfg, pw)) = server() else { return };
        let Pool::My(p) = crate::db::connect(&cfg, Some(pw.as_str())).await.expect("connect") else { unreachable!() };
        let mut s = MySession::open(&p).await.unwrap();
        for q in [
            "drop table if exists qurry_first",
            "create table qurry_first (id int primary key, t text, v varchar(200), j json, b blob, e enum('x', 'y'), d datetime, g geometry)",
            "insert into qurry_first values (1, repeat('é', 100), 'short', json_object('a', repeat('x', 100)), repeat(x'AB', 100), 'x', '2026-01-02 03:04:05', point(1, 2)), \
             (2, 'short', repeat('v', 64), '{\"b\": [1, 2], \"a\": null}', x'0102', 'y', null, null), (3, null, null, null, null, null, null, null)",
        ] {
            s.run(q, 10).await.unwrap();
        }
        let sql = "select * from qurry_first order by id;";
        let whole = s.run(sql, 500).await.unwrap();
        s.set_cut(64);
        let cut = s.run(sql, 500).await.unwrap();
        let types = |r: &QueryResult| r.columns.iter().map(|c| (c.name.clone(), c.type_name.clone())).collect::<Vec<_>>();
        assert_eq!(types(&cut), types(&whole), "the described names and types");
        assert_eq!(cut.columns[3].type_name, "JSON");
        assert_eq!((cut.cut.clone(), whole.cut.is_empty()), (vec![[0, 1], [0, 3]], true));
        for (r, row) in whole.rows.iter().enumerate() {
            for (c, v) in row.iter().enumerate() {
                match cut.cut.contains(&[r, c]) {
                    true => assert_eq!(cut.rows[r][c].as_str().unwrap(), v.as_str().unwrap().chars().take(64).collect::<String>(), "{r} {c}"),
                    false => assert_eq!(&cut.rows[r][c], v, "row {r} column {} as without the cut", whole.columns[c].name),
                }
            }
        }
        // Not wrapped: as before, whole values
        for q in ["select * from qurry_first order by id for update", "select t, t from qurry_first order by id", "select t as a, v as a from qurry_first order by id", "select sql_calc_found_rows * from qurry_first order by id limit 1"] {
            let r = s.run(q, 500).await.unwrap_or_else(|e| panic!("{q}: {e}"));
            assert!(r.cut.is_empty(), "{q}");
            assert_eq!(r.rows[0][if q.contains('*') { 1 } else { 0 }], whole.rows[0][1], "{q}");
        }
        assert_eq!(s.run("select found_rows()", 10).await.unwrap().rows[0][0], Value::from(3), "counted by the statement as it is");
        let show = s.run("show tables", 500).await.unwrap();
        assert!(!show.rows.is_empty() && show.cut.is_empty());
        let dup = s.run("select 1 as a, 2 as a", 500).await.unwrap();
        assert_eq!(dup.rows, [[Value::from(1), Value::from(2)]]);
        s.run("drop table qurry_first", 10).await.unwrap();
    }

    /// A page runs its statement once (#266: 64 rows, then two more statements, each a full scan of a sorted or filtered result;
    /// #194 review: a GROUP BY ran twice per page), whatever its columns: numbers and dates, text cut at 64, text read whole
    /// (cut 0), and wide rows that stop the page at db::PAGE_BYTES, whose next page starts at the next row. A page leaves no
    /// transaction open.
    /// QURRY_TEST_MY=… cargo test -p qurry-core mysql_page_runs -- --ignored
    #[tokio::test]
    #[ignore]
    async fn mysql_page_runs_its_statement_once() {
        let Some((cfg, pw)) = server() else { return };
        let Pool::My(p) = crate::db::connect(&cfg, Some(pw.as_str())).await.expect("connect") else { unreachable!() };
        let mut s = MySession::open(&p).await.unwrap();
        for q in [
            "drop table if exists qurry_once",
            "drop table if exists qurry_digit",
            "create table qurry_digit (i int primary key)",
            "insert into qurry_digit values (0), (1), (2), (3), (4), (5), (6), (7), (8), (9)",
            "create table qurry_once (id int primary key, n decimal(10, 2), d datetime, t text, w mediumtext)",
            "insert into qurry_once select a.i + 10 * b.i + 100 * c.i + 1, (a.i + 10 * b.i + 100 * c.i + 1) / 3, '2026-01-02', repeat('a', 100), repeat('w', 20000) \
             from qurry_digit a, qurry_digit b, qurry_digit c where c.i < 6",
        ] {
            s.run(q, 10).await.unwrap();
        }
        // The session's SELECTs, counted from another connection
        let count = format!(
            "select cast(count_star as signed) from performance_schema.events_statements_summary_by_thread_by_event_name \
             join performance_schema.threads using (thread_id) where processlist_id = {} and event_name = 'statement/sql/select'",
            s.id
        );
        let selects = async || -> i64 { sqlx::query_scalar(&count).fetch_one(&p).await.unwrap() };
        let runs = async |s: &mut MySession, sql: &str| {
            let before = selects().await;
            let r = s.run(sql, 500).await.unwrap();
            (r.rows.len(), r.truncated, selects().await - before)
        };
        s.set_cut(64);
        assert_eq!(runs(&mut s, "select id, n, d from qurry_once order by id").await, (500, true, 1), "numbers and dates");
        assert_eq!(runs(&mut s, "select id, count(*), sum(n) from qurry_once group by id order by id").await, (500, true, 1));
        let (rows, more, n) = runs(&mut s, "select id, t from qurry_once order by id").await;
        assert_eq!((rows, more, n), (500, true, 1), "text cut at 64");
        let before = selects().await;
        assert_eq!(s.fetch(500).await.unwrap().rows.len(), 100);
        assert_eq!(selects().await - before, 1, "the load-more too");
        s.set_cut(0);
        assert_eq!(runs(&mut s, "select id, t from qurry_once order by t, id").await, (500, true, 1), "text read whole, sorted by a column without an index");
        // 600 rows of 20 KB read whole: each page stops at db::PAGE_BYTES in one statement, and the pages line up
        let before = selects().await;
        let mut page = s.run("select id, w from qurry_once order by id", 500).await.unwrap();
        let (mut ids, mut pages) = (Vec::new(), 0);
        loop {
            assert!(page.rows.len() < 500 && page.rows.iter().map(|r| crate::db::row_bytes(r)).sum::<usize>() <= crate::db::PAGE_BYTES, "{} rows", page.rows.len());
            ids.extend(page.rows.iter().map(|r| r[0].as_i64().unwrap()));
            pages += 1;
            if !page.truncated {
                break;
            }
            page = s.fetch(500).await.unwrap();
        }
        assert_eq!(ids, (1..=600).collect::<Vec<i64>>(), "no row lost or repeated between pages");
        assert_eq!(selects().await - before, pages, "one statement per page of wide rows");
        assert_eq!((s.in_tx, s.tx_open().await), (false, Some(false)), "a page opens no transaction");
        s.run("drop table qurry_once", 10).await.unwrap();
        s.run("drop table qurry_digit", 10).await.unwrap();
    }

    #[tokio::test]
    #[ignore]
    async fn mysql_end_to_end() {
        let Some((cfg, pw)) = server() else { return };
        let pool = crate::db::connect(&cfg, Some(pw.as_str())).await.expect("connect");
        assert!(pool.server_version().await.unwrap().starts_with("MySQL"));
        let Pool::My(p) = &pool else { unreachable!() };
        for s in [
            "drop table if exists order_item",
            "drop table if exists orders",
            "create table orders(id bigint unsigned primary key auto_increment, customer varchar(50) not null comment '고객', amount decimal(12,2), paid bit(1) default b'0', created datetime(3) default current_timestamp(3), memo text, img blob, unique key uq_customer(customer)) default charset=utf8mb4 comment '주문'",
            "create table order_item(id int primary key, order_id bigint unsigned, qty smallint, constraint fk_order foreign key (order_id) references orders(id))",
            "insert into orders(customer, amount, paid, memo, img) values ('alice', 12345.67, b'1', 'Hello_World 50%', x'DEADBEEF'), ('bob', null, b'0', null, null), ('carol', 1, b'0', '한글 메모', null)",
            "drop procedure if exists add_qty",
            "create procedure add_qty(in p_id int, in p_n int) begin update order_item set qty = qty + p_n where id = p_id; end",
            "create or replace view big_orders as select * from orders where amount > 100",
        ] {
            sqlx::raw_sql(s).execute(p).await.unwrap_or_else(|e| panic!("{s}: {e}"));
        }
        // Value conversion
        let r = pool.run_query("select id, customer, amount, paid, created, memo, img, 9007199254740993 as big, 1.5e0 as f from orders order by id", 500).await.unwrap();
        println!("{:?}\n{:?}", r.columns, r.rows[0]);
        assert_eq!(r.rows.len(), 3);
        assert_eq!(r.rows[0][1], "alice");
        assert_eq!(r.rows[0][2], "12345.67");
        assert_eq!(r.rows[0][3], 1);
        assert_eq!(r.rows[0][6], "0xDEADBEEF");
        assert_eq!(r.rows[0][7], "9007199254740993");
        assert_eq!(r.rows[2][5], "한글 메모");
        assert!(r.rows[1][2].is_null());
        // A 0-row SELECT returns columns too
        let z = pool.run_query("select id, customer from orders where 1 = 0", 10).await.unwrap();
        assert!(z.has_result_set && z.columns.len() == 2 && z.rows.is_empty());
        // DML
        let u = pool.run_query("update orders set memo = 'x' where customer = 'bob'", 10).await.unwrap();
        assert_eq!(u.rows_affected, 1);
        // Metadata
        let dbs = crate::meta::list_databases(&pool).await.unwrap();
        assert!(dbs.contains(&"shop".to_string()));
        let sch = crate::meta::list_schemas(&pool).await.unwrap();
        assert_eq!(sch[0].name, "shop");
        let objs = crate::meta::list_objects(&pool, "shop").await.unwrap();
        let rels: Vec<_> = objs.relations.iter().map(|r| (r.name.as_str(), r.kind.as_str())).collect();
        assert!(rels.contains(&("orders", "table")) && rels.contains(&("big_orders", "view")), "{rels:?}");
        assert!(objs.routines.iter().any(|r| r.name == "add_qty" && r.kind == "procedure" && r.args.contains("p_id")), "{:?}", objs.routines.iter().map(|r| (&r.name, &r.args)).collect::<Vec<_>>());
        let d = crate::meta::table_detail(&pool, "shop", "order_item").await.unwrap();
        assert!(d.columns.iter().any(|c| c.name == "id" && c.is_pk));
        assert!(d.constraints.iter().any(|c| c.kind == "f" && c.definition.contains("REFERENCES orders")), "{:?}", d.constraints.iter().map(|c| &c.definition).collect::<Vec<_>>());
        let d2 = crate::meta::table_detail(&pool, "shop", "orders").await.unwrap();
        assert!(d2.indexes.iter().any(|i| i.name == "uq_customer" && i.is_unique));
        assert_eq!(d2.columns.iter().find(|c| c.name == "customer").unwrap().comment.as_deref(), Some("고객"));
        // A text column's character set, for the status bar's Size (its limit in bytes); none for a number
        let col = |n: &str| d2.columns.iter().find(|c| c.name == n).unwrap();
        assert_eq!((col("customer").data_type.as_str(), col("customer").charset.as_deref()), ("varchar(50)", Some("utf8mb4")));
        assert_eq!(col("amount").charset, None);
        // AUTO_INCREMENT: the database numbers it (Submit's sequence hint reads it)
        assert!(col("id").auto_increment && !col("customer").auto_increment);
        assert_eq!(crate::statusbar::limit(crate::store::DbKind::Mysql, &col("customer").data_type, col("customer").charset.as_deref()).unwrap().1, "up to 50 chars (200 bytes in utf8mb4)");
        let ddl = crate::meta::object_ddl(&pool, "shop", "orders", "table").await.unwrap();
        assert!(ddl.starts_with("CREATE TABLE `orders`"), "{ddl}");
        let pddl = crate::meta::object_ddl(&pool, "shop", "add_qty", "routine").await.unwrap();
        assert!(pddl.contains("PROCEDURE `add_qty`"), "{pddl}");
        let vddl = crate::meta::object_ddl(&pool, "shop", "big_orders", "view").await.unwrap();
        assert!(vddl.contains("VIEW `big_orders`"), "{vddl}");
        let comp = crate::meta::completion_meta(&pool).await.unwrap();
        assert!(comp.iter().any(|t| t.name == "orders" && t.columns.iter().any(|c| c.0 == "customer")));
        let idx = crate::meta::object_index(&pool).await.unwrap();
        assert!(idx.iter().any(|e| e.name == "add_qty" && e.kind == "procedure") && idx.iter().any(|e| e.kind == "schema"));
        // Full-text Search
        let mk = |text: &str, mode: &str, case: bool, cols: &str| crate::meta::FtsRequest {
            text: text.into(), mode: mode.into(), match_case: case, columns: cols.into(), schemas: vec!["shop".into()], tables: vec![], limit: 10,
        };
        let h = crate::meta::full_text_search(&pool, &mk("world", "contains", false, "text")).await.unwrap();
        let tabs: Vec<_> = h.iter().map(|x| x.table.as_str()).collect();
        assert_eq!(tabs, ["big_orders", "orders"], "view big_orders also contains alice");
        assert!(crate::meta::full_text_search(&pool, &mk("world", "contains", true, "text")).await.unwrap().is_empty());
        assert_eq!(crate::meta::full_text_search(&pool, &mk("50%", "ends", false, "text")).await.unwrap().len(), 2);
        assert!(crate::meta::full_text_search(&pool, &mk("Hello_", "ends", false, "text")).await.unwrap().is_empty());
        assert_eq!(crate::meta::full_text_search(&pool, &mk("한글", "starts", false, "text")).await.unwrap().len(), 1);
        let w = &h[1].where_clause;
        let n = pool.run_query(&format!("select count(*) from orders where {w}"), 1).await.unwrap();
        assert_eq!(n.rows[0][0], 1);
        // Session: load more, Manual Tx, cancel id
        let mut s = crate::session::Session::open(&pool).await.unwrap();
        assert!(s.backend_id() > 0);
        let first = s.run("select * from orders order by id", 2).await.unwrap();
        assert!(first.truncated && first.rows.len() == 2);
        let more = s.fetch(2).await.unwrap();
        assert_eq!(more.rows.len(), 1);
        assert!(!more.truncated);
        s.set_manual(true).await.unwrap();
        let ins = s.run("insert into orders(customer) values ('dave')", 10).await.unwrap();
        assert!(ins.in_transaction);
        // Not visible from another connection yet
        let other = pool.run_query("select count(*) from orders where customer = 'dave'", 1).await.unwrap();
        assert_eq!(other.rows[0][0], 0);
        s.rollback_tx().await.unwrap();
        let after = s.run("select count(*) from orders where customer = 'dave'", 1).await.unwrap();
        assert_eq!(after.rows[0][0], 0);
        // With autocommit=0 a plain SELECT runs in a transaction of its own (#267); a locking read opens the console's
        assert!(!after.in_transaction);
        assert!(s.run("select count(*) from orders for update", 1).await.unwrap().in_transaction);
        assert!(s.set_manual(false).await.is_err());
        s.rollback_tx().await.unwrap();
        s.set_manual(false).await.unwrap();
        // Edit batch
        p.execute_batch(&["update orders set memo = 'y' where id = 1".into()], true, false, &[]).await.unwrap();
        // Read-only
        let mut ro = cfg.clone();
        ro.read_only = true;
        ro.options.time_zone = Some("+09:00".into());
        let rp = crate::db::connect(&ro, Some(pw.as_str())).await.unwrap();
        let tz = rp.run_query("select @@session.time_zone", 1).await.unwrap();
        assert_eq!(tz.rows[0][0], "+09:00");
        let e = rp.run_query("update orders set memo = 'z' where id = 1", 1).await;
        assert!(e.is_err() && format!("{}", e.unwrap_err()).to_lowercase().contains("read only"));
    }

    /// TIMESTAMP shows in the session's time_zone (the server converts it: sqlx starts each session at +00:00, the Time zone option
    /// sets another; `SET time_zone` in a console applies to that console), DATETIME as stored; the console's text protocol, MCP's
    /// prepared one and CSV export give the same text (#133)
    #[tokio::test]
    #[ignore]
    async fn mysql_timestamp_session_zone() {
        let Some((cfg, pw)) = server() else { return };
        let at = |tz: Option<&str>| {
            let mut c = cfg.clone();
            c.options.time_zone = tz.map(String::from);
            c
        };
        let utc = crate::db::connect(&at(None), Some(pw.as_str())).await.unwrap();
        utc.run_query("drop table if exists qurry_tz", 1).await.unwrap();
        utc.run_query("create table qurry_tz (ts timestamp(6) null, dt datetime null)", 1).await.unwrap();
        utc.run_query("insert into qurry_tz values ('2026-11-09 04:00:00.123456', '2026-11-09 04:00:00')", 1).await.unwrap();
        let q = "select ts, dt from qurry_tz";
        let row = |ts: &str| vec![Value::from(ts), Value::from("2026-11-09 04:00:00")];
        for (tz, ts) in [(None, "2026-11-09 04:00:00.123456"), (Some("+09:00"), "2026-11-09 13:00:00.123456"), (Some("Asia/Seoul"), "2026-11-09 13:00:00.123456")] {
            let pool = crate::db::connect(&at(tz), Some(pw.as_str())).await.unwrap();
            assert_eq!(pool.run_query(q, 10).await.unwrap().rows[0], row(ts), "{tz:?}");
            let crate::db::Pool::My(p) = &pool else { unreachable!() };
            assert_eq!(crate::backend::Backend::run_read_only(p, q, 10).await.unwrap().rows[0], row(ts), "{tz:?}: MCP's read-only path");
            let path = std::env::temp_dir().join(format!("qurry_mytz_{}.csv", std::process::id()));
            pool.export_csv(q, &path).await.unwrap();
            let csv = std::fs::read_to_string(&path).unwrap();
            let _ = std::fs::remove_file(&path);
            assert_eq!(csv.lines().nth(1), Some(format!("{ts},2026-11-09 04:00:00").as_str()), "{tz:?}");
        }
        let mut s = crate::session::Session::open(&utc).await.unwrap();
        s.run("set time_zone = '+09:00'", 1).await.unwrap();
        assert_eq!(s.run(q, 10).await.unwrap().rows[0], row("2026-11-09 13:00:00.123456"));
        s.discard().await;
        utc.run_query("drop table qurry_tz", 1).await.unwrap();
    }

    /// MCP's read-only path (prepared protocol: numbers, dates and times come as binary fields) gives the same values as the console's
    /// text protocol; it used to show their raw bytes
    #[tokio::test]
    #[ignore]
    async fn mysql_prepared_values_match_text() {
        let Some((cfg, pw)) = server() else { return };
        let pool = crate::db::connect(&cfg, Some(pw.as_str())).await.unwrap();
        let crate::db::Pool::My(p) = &pool else { unreachable!() };
        pool.run_query("drop table if exists qurry_bin", 1).await.unwrap();
        pool.run_query(
            "create table qurry_bin (b tinyint(1), t tinyint, tu tinyint unsigned, s smallint, m mediumint, i int, iu int unsigned, g bigint, gu bigint unsigned, \
             y year, f float, d double, n decimal(6,2), dt date, tm time(6), tn time, ts timestamp null, dtm datetime(6), z datetime, v varchar(5), j json, bt bit(3))",
            1,
        )
        .await
        .unwrap();
        pool.run_query(
            "insert into qurry_bin values (1, -5, 250, -300, -70000, -2000000000, 4000000000, -9007199254740993, 18446744073709551615, \
             2026, 0.1, 2.5e-300, -12.50, '2026-11-09', '-838:59:58.123456', '27:00:01', '2026-11-09 04:00:00', '1000-01-01 00:00:00.000001', '2026-11-09 00:00:00', 'x', '{\"k\": 1}', b'101'), \
             (2, 0, 0, 0, 0, 0, 0, 0, 0, null, null, null, null, null, null, null, null, null, null, null, null, null)",
            1,
        )
        .await
        .unwrap();
        // Zero dates (an older sql_mode allows them), which the binary protocol sends as an empty field
        let mut s = crate::session::Session::open(&pool).await.unwrap();
        s.run("set sql_mode = ''", 1).await.unwrap();
        s.run("insert into qurry_bin (b, dt, ts, z) values (3, '0000-00-00', '0000-00-00 00:00:00', '0000-00-00 00:00:00')", 1).await.unwrap();
        s.discard().await;
        let q = "select * from qurry_bin order by b";
        let text = pool.run_query(q, 10).await.unwrap().rows;
        let prepared = crate::backend::Backend::run_read_only(p, q, 10).await.unwrap().rows;
        pool.run_query("drop table qurry_bin", 1).await.unwrap();
        assert_eq!(prepared, text);
        assert_eq!(text[0][16], Value::from("2026-11-09 04:00:00"));
        assert_eq!([&text[2][13], &text[2][16], &text[2][18]], [&Value::from("0000-00-00"), &Value::from("0000-00-00 00:00:00"), &Value::from("0000-00-00 00:00:00")]);
        assert_eq!(text[1][13], Value::Null, "a NULL date stays NULL");
    }

    #[tokio::test]
    #[ignore]
    async fn mysql_ssl() {
        let Some((cfg, pw)) = server() else { return };
        let mut c = cfg;
        c.ssl = Some(crate::store::SslConfig { enabled: true, mode: "require".into(), ..Default::default() });
        let pool = crate::db::connect(&c, Some(pw.as_str())).await.expect("ssl require");
        let r = pool.run_query("show session status like 'Ssl_version'", 5).await.unwrap();
        assert!(r.rows[0][1].as_str().unwrap().starts_with("TLS"), "{:?}", r.rows);
        // Self-signed certificate, so verify mode must fail
        c.ssl = Some(crate::store::SslConfig { enabled: true, mode: "verify-full".into(), ..Default::default() });
        assert!(crate::db::connect(&c, Some(pw.as_str())).await.is_err());
    }
}

#[cfg(test)]
mod fts_tests {
    use crate::backend::Backend;
    use crate::db::Pool;
    use sqlx::Executor;

    /// A full-text search of many tables ends a transaction and begins the next in one statement (ROLLBACK AND CHAIN), as READ
    /// ONLY as the first (#270: ROLLBACK and START TRANSACTION every 50 tables before). The time limit holds in a chained
    /// transaction, and the session's own limit is back on the pooled connection. Counted on the server (performance_schema, by
    /// the search's default database). QURRY_TEST_MY=… cargo test -p qurry-core mysql_full_text_search_chains -- --ignored
    #[tokio::test]
    #[ignore]
    async fn mysql_full_text_search_chains() {
        let Some(crate::testenv::Server { mut cfg, password }) = crate::testenv::my() else { return };
        let Pool::My(admin) = crate::db::connect(&cfg, password.as_deref()).await.expect("connect") else { unreachable!() };
        admin.execute("drop database if exists qurry_fts_once").await.unwrap();
        admin.execute("create database qurry_fts_once").await.unwrap();
        cfg.database = "qurry_fts_once".into();
        cfg.options.startup_script = "SET SESSION max_execution_time = 123000".into();
        let Pool::My(p) = crate::db::connect(&cfg, password.as_deref()).await.expect("connect") else { unreachable!() };
        for t in (100..220).map(|i| format!("t{i}")).chain((100..160).map(|i| format!("v{i}"))) {
            p.execute(format!("create table {t} (id int, body text)").as_str()).await.unwrap();
        }
        for s in [
            "insert into t150 values (1, 'a needle')",
            "create table audit (id int auto_increment primary key)",
            "create function hit() returns int deterministic modifies sql data begin insert into audit values (); return 1; end",
            "create view u_slow as select 'needle' as body, sleep(30) as z",
            "create view w_write as select 'needle' as body, hit() as n",
        ] {
            p.execute(s).await.unwrap();
        }
        let calls = async |like: &str| -> i64 {
            let sql = "select cast(coalesce(sum(count_star), 0) as signed) from performance_schema.events_statements_summary_by_digest where schema_name = 'qurry_fts_once' and digest_text like ?";
            sqlx::query_scalar(sql).bind(like).fetch_one(&p).await.unwrap()
        };
        let before = [calls("START TRANSACTION%").await, calls("ROLLBACK AND CHAIN%").await];
        let r: crate::meta::FtsRequest = serde_json::from_value(serde_json::json!({ "text": "needle", "mode": "contains", "matchCase": false, "columns": "text", "schemas": ["qurry_fts_once"], "limit": 10 })).unwrap();
        let report = p.full_text_search(&r, &Default::default()).await.unwrap();
        assert_eq!(report.hits.iter().map(|h| h.table.as_str()).collect::<Vec<_>>(), ["t150"]);
        assert_eq!(report.searched, 180, "{report:?}");
        // In chained transactions (the 121st table and the 182nd): the slow view is stopped at the time limit, the view whose
        // function writes is refused
        assert_eq!(report.timed_out, ["qurry_fts_once.u_slow"]);
        assert_eq!(report.failed.iter().map(|f| f.0.as_str()).collect::<Vec<_>>(), ["qurry_fts_once.w_write"]);
        assert_eq!(sqlx::query_scalar::<_, i64>("select count(*) from audit").fetch_one(&p).await.unwrap(), 0, "the function's INSERT was committed");
        let after = [calls("START TRANSACTION%").await, calls("ROLLBACK AND CHAIN%").await];
        assert_eq!(after[0] - before[0], 1, "one START TRANSACTION");
        assert!(after[1] - before[1] >= 3, "{} chained", after[1] - before[1]);
        // Every connection of the pool, the search's among them, has the session's limit back
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        let mut all = Vec::new();
        for _ in 0..p.size() {
            all.push(p.acquire().await.unwrap());
        }
        for c in &mut all {
            assert_eq!(sqlx::query_scalar::<_, String>("select cast(@@session.max_execution_time as char)").fetch_one(&mut **c).await.unwrap(), "123000");
        }
        drop(all);
        p.close().await;
        admin.execute("drop database qurry_fts_once").await.unwrap();
    }
}
