//! PostgreSQL values db::pg_value has no decoder for (arrays, interval, ranges, composites, network, geometric and bit types,
//! money, tsvector, extension types, …), read as the server prints them (#242): format's %s writes a value with its type's
//! output function, the text psql shows, which the type's input takes back (an SQL INSERT export, a grid edit).
//!
//! Two ways, and only the first for a type that isn't PostgreSQL's own:
//! - `wrap`: the statement itself is read through a select list in which the server writes those columns as text
//!   (session::cut_projection). No value leaves and comes back, so no input function runs. Every read of a single query goes
//!   this way: a console result and a table tab, the pool, MCP's query, an export, the whole values of cut cells. A result
//!   of types decoded here costs no round trip more than running the statement does.
//! - `fill`: where the statement can't be wrapped (a change's RETURNING, several statements, …) the bytes the server sent go
//!   back to it as parameters of their own type, a page's values in one statement. A parameter runs the type's receive
//!   function, and a domain's runs its CHECK constraints, which is the code of whoever made the domain: so only the types the
//!   server is built with are asked (`takes_back`; a catalog's row by its fields, a pg_node_tree and a pg_mcv_list as the text
//!   and bytea their output is: `sent_as`); a value of any other type stays as its type's name there, and the result says so
//!   (`decode`'s note)

use serde_json::Value;
use sqlx::postgres::types::Oid;
use sqlx::postgres::{PgArgumentBuffer, PgRow, PgTypeInfo, PgTypeKind};
use sqlx::{Column, Executor, PgConnection, Postgres, Row, Statement, TypeInfo, ValueRef};
use std::collections::{BTreeSet, HashMap};

use crate::db::ColumnInfo;

const BYTEA: u32 = 17;
const TEXT: u32 = 25;
const PG_NODE_TREE: u32 = 194;
const UNKNOWN: u32 = 705;
const PG_MCV_LIST: u32 = 5017;
const RECORD: u32 = 2249;
const ANYARRAY: u32 = 2277;
const RECORD_ARRAY: u32 = 2287;
/// Type OIDs from here on aren't PostgreSQL's own (its FirstGenbkiObjectId): the information schema's domains, extensions' and
/// users' types. Below it there is no domain, and an array, range or composite holds only types below it too
const NOT_BUILT_IN: u32 = 10_000;
/// Type OIDs from here on are made in a database (FirstNormalObjectId): below it, the catalogs' row types too
const FIRST_NORMAL: u32 = 16_384;
/// Records inside records `expr` follows
const MAX_DEPTH: usize = 16;
/// Around the Parse of `wrap`'s statement in an open transaction, which one that doesn't parse would abort
const WRAP_SAVEPOINT: [&str; 3] = ["SAVEPOINT qurry_wrap", "RELEASE SAVEPOINT qurry_wrap", "ROLLBACK TO SAVEPOINT qurry_wrap; RELEASE SAVEPOINT qurry_wrap"];
/// Parameters of one statement (the protocol counts them in 16 bits) and the bytes of values it sends back, at most
const MAX_PARAMS: usize = 8192;
const MAX_BYTES: usize = 8 << 20;
/// Around the statement in an open transaction: an error in it (a type whose input refuses what its output sent) would abort
/// the transaction, the user's with its changes
const SAVEPOINT: [&str; 3] = ["SAVEPOINT qurry_text", "RELEASE SAVEPOINT qurry_text", "ROLLBACK TO SAVEPOINT qurry_text; RELEASE SAVEPOINT qurry_text"];

/// A value to ask the server's text of: its cell, its type, the type `expr` reads its bytes as (RECORD for a composite) and the
/// bytes read
pub(crate) struct Ask<'r> {
    row: usize,
    col: usize,
    oid: u32,
    read_as: u32,
    bytes: &'r [u8],
}

/// What `decode` left for the server (`fill`), and the types it couldn't leave
#[derive(Default)]
pub(crate) struct Left<'r> {
    pub(crate) asks: Vec<Ask<'r>>,
    /// The types whose values show as `<type>` because the server isn't asked for them (`takes_back`)
    unasked: BTreeSet<String>,
    /// The types of the asks
    asked: BTreeSet<String>,
}

impl Left<'_> {
    /// The types of every value left, asked or not: None when the rows were decoded whole
    pub(crate) fn types(&self) -> Option<String> {
        let all: Vec<&str> = self.asked.union(&self.unasked).map(String::as_str).collect();
        (!all.is_empty()).then(|| all.join(", "))
    }

    /// Whether `fill` asks for every value left
    pub(crate) fn all_asked(&self) -> bool {
        self.unasked.is_empty()
    }

    /// What the result says about the values that show as their type's name, once
    pub(crate) fn note(&self) -> Option<String> {
        if self.unasked.is_empty() {
            return None;
        }
        let types = self.unasked.iter().map(String::as_str).collect::<Vec<_>>().join(", ");
        Some(format!("Values of {types} show as the type's name: this statement's result isn't read through PostgreSQL's text output (a change's RETURNING, several statements). Read them with a single SELECT, or cast them to text"))
    }
}

/// The rows' values through `cell`; a cell it leaves (None) gets what db::fallback shows, and is in the asks for `fill` when the
/// server can be asked for it
pub(crate) fn decode<'r>(rows: &'r [PgRow], cell: impl Fn(&PgRow, usize) -> Option<Value>) -> (Vec<Vec<Value>>, Left<'r>) {
    let mut left = Left::default();
    let out = rows.iter().enumerate().map(|(r, row)| (0..row.len()).map(|c| cell(row, c).unwrap_or_else(|| leave(row, r, c, &mut left))).collect()).collect();
    (out, left)
}

fn leave<'r>(row: &'r PgRow, r: usize, c: usize, left: &mut Left<'r>) -> Value {
    let Ok(raw) = row.try_get_raw(c) else { return Value::Null };
    let Ok(bytes) = raw.as_bytes() else { return Value::Null };
    let info = raw.type_info();
    // An enum's bytes are its label
    if matches!(info.kind(), PgTypeKind::Enum(_)) {
        return Value::from(String::from_utf8_lossy(bytes).into_owned());
    }
    let shown = crate::db::fallback(Some(bytes), info.name());
    // A catalog's row (pg_index's, whose type is past NOT_BUILT_IN) goes by its fields as an anonymous record does, each held to
    // the same rule
    let read_as = |oid: u32| if oid < FIRST_NORMAL && matches!(info.kind(), PgTypeKind::Composite(_)) { RECORD } else { oid };
    match info.oid().filter(|o| takes_back(&info, read_as(o.0)) && expr(read_as(o.0), bytes, &mut Vec::new(), 0).is_some()) {
        Some(Oid(oid)) => {
            left.asks.push(Ask { row: r, col: c, oid, read_as: read_as(oid), bytes });
            left.asked.insert(info.name().to_string());
        }
        None if shown == crate::db::placeholder(info.name()) => {
            left.unasked.insert(info.name().to_string());
        }
        None => {}
    }
    shown
}

/// The catalogs' types whose input refuses everything (pg_node_tree sends its text, which db::fallback shows)
const NO_INPUT: [&str; 6] = ["pg_node_tree", "pg_ndistinct", "pg_dependencies", "pg_mcv_list", "pg_brin_bloom_summary", "pg_brin_minmax_multi_summary"];

/// The type a value's bytes go back to the server as: its own, but for types whose bytes and text are another's (#259): an
/// untyped literal in a record (`row(1, 'a')`) and a pg_node_tree are text, a pg_mcv_list is a bytea (its output is bytea's)
fn sent_as(oid: u32) -> u32 {
    match oid {
        UNKNOWN | PG_NODE_TREE => TEXT,
        PG_MCV_LIST => BYTEA,
        oid => oid,
    }
}

/// Whether a value of the type is sent back to the server as a parameter: only a type PostgreSQL is built with (below
/// NOT_BUILT_IN), whose receive function is the server's own code and runs nobody's CHECK constraint. Not a pseudo-type (void,
/// cstring, …; an anonymous record, a record[] and an anyarray go by their parts, each held to the same rule in `expr`) nor one
/// of NO_INPUT that isn't sent as another (sent_as)
fn takes_back(info: &PgTypeInfo, oid: u32) -> bool {
    let no_input = NO_INPUT.contains(&info.name()) && sent_as(oid) == oid;
    matches!(oid, RECORD | RECORD_ARRAY | ANYARRAY) || (oid < NOT_BUILT_IN && !(matches!(info.kind(), PgTypeKind::Pseudo) || oid == UNKNOWN || no_input))
}

/// A value's bytes as a parameter of its type
struct Raw<'r> {
    oid: u32,
    bytes: &'r [u8],
}

impl sqlx::Type<Postgres> for Raw<'_> {
    /// Never used: `produces` names the type
    fn type_info() -> PgTypeInfo {
        <str as sqlx::Type<Postgres>>::type_info()
    }
}

impl<'q> sqlx::Encode<'q, Postgres> for Raw<'q> {
    fn encode_by_ref(&self, buf: &mut PgArgumentBuffer) -> Result<sqlx::encode::IsNull, sqlx::error::BoxDynError> {
        buf.extend_from_slice(self.bytes);
        Ok(sqlx::encode::IsNull::No)
    }

    fn produces(&self) -> Option<PgTypeInfo> {
        Some(PgTypeInfo::with_oid(Oid(self.oid)))
    }
}

/// The SQL expression that is the value again: a parameter of its type (sent_as). The server takes no parameter of an anonymous
/// record, a record[] or an anyarray (pg_stats), so those are ROW(…) of the fields and ARRAY[…] of the elements, each by its own
/// type; an array whose lower bounds aren't all 1 is its text with them written before, as array_out writes them (`[0:1]={…}`),
/// which a record's text quotes as it does the array's. None: bytes that aren't the type's, a part of a type that isn't built
/// in (NOT_BUILT_IN: never sent back), or records nested past MAX_DEPTH
/// record: nfields(i32), then per field oid(u32) len(i32, -1 = NULL) bytes · array: see db::pg_array
fn expr<'r>(oid: u32, b: &'r [u8], binds: &mut Vec<Raw<'r>>, depth: usize) -> Option<String> {
    if depth > MAX_DEPTH {
        return None;
    }
    let i32_at = |i: usize| -> Option<i32> { Some(i32::from_be_bytes(b.get(i..i + 4)?.try_into().ok()?)) };
    let part = |oid: u32, pos: &mut usize, binds: &mut Vec<Raw<'r>>| -> Option<String> {
        let len = i32_at(*pos)?;
        *pos += 4;
        let Ok(len) = usize::try_from(len) else { return Some("NULL".into()) };
        let e = expr(oid, b.get(*pos..*pos + len)?, binds, depth + 1);
        *pos += len;
        e
    };
    match oid {
        RECORD => {
            let mut pos = 4;
            let fields: Option<Vec<String>> = (0..i32_at(0)?)
                .map(|_| {
                    let field = i32_at(pos)? as u32;
                    pos += 4;
                    part(field, &mut pos, binds)
                })
                .collect();
            Some(format!("ROW({})", fields?.join(", ")))
        }
        RECORD_ARRAY | ANYARRAY => {
            let (ndim, elem) = (usize::try_from(i32_at(0)?).ok()?, i32_at(8)? as u32);
            if ndim == 0 {
                return Some("'{}'".into());
            }
            let dims: Vec<usize> = (0..ndim).map(|d| i32_at(12 + d * 8).and_then(|n| usize::try_from(n).ok())).collect::<Option<_>>()?;
            let lower: Vec<i32> = (0..ndim).map(|d| i32_at(16 + d * 8)).collect::<Option<_>>()?;
            let mut pos = 12 + ndim * 8;
            let count = dims.iter().try_fold(1usize, |a, &n| a.checked_mul(n))?;
            let mut items: Vec<String> = (0..count).map(|_| part(elem, &mut pos, binds)).collect::<Option<_>>()?;
            for &n in dims.iter().rev() {
                items = items.chunks(n.max(1)).map(|c| format!("ARRAY[{}]", c.join(", "))).collect();
            }
            let array = items.pop()?;
            if lower.iter().all(|&l| l == 1) {
                return Some(array);
            }
            let bounds: String = dims.iter().zip(&lower).map(|(&n, &l)| format!("[{l}:{}]", i64::from(l) + n as i64 - 1)).collect();
            Some(format!("('{bounds}=' || pg_catalog.format('%s', {array}))"))
        }
        _ if oid >= NOT_BUILT_IN => None,
        _ => {
            binds.push(Raw { oid: sent_as(oid), bytes: b });
            Some(format!("${}", binds.len()))
        }
    }
}

/// Write the server's text of each asked value into its cell of `out` (decode's). The same value asked once; statements of at
/// most MAX_PARAMS parameters and MAX_BYTES. `tx`: a transaction is open on `conn` (SAVEPOINT).
/// When the server refuses (a catalog row holding a NO_INPUT value), each type is asked on its own, so one type's error leaves
/// only its cells as decode left them (all of that type on the page: one value at a time would be a round trip per cell); the
/// first error is returned
pub(crate) async fn fill(conn: &mut PgConnection, out: &mut [Vec<Value>], asks: &[Ask<'_>], tx: bool) -> Result<(), sqlx::Error> {
    if asks.is_empty() {
        return Ok(());
    }
    let mut cells: Vec<Vec<(usize, usize)>> = Vec::new();
    let mut uniq: Vec<&Ask> = Vec::new();
    let mut seen: HashMap<(u32, &[u8]), usize> = HashMap::new();
    for a in asks {
        let at = *seen.entry((a.oid, a.bytes)).or_insert_with(|| {
            uniq.push(a);
            cells.push(Vec::new());
            uniq.len() - 1
        });
        cells[at].push((a.row, a.col));
    }
    let all: Vec<usize> = (0..uniq.len()).collect();
    let mut oids: Vec<u32> = uniq.iter().map(|a| a.oid).collect();
    oids.sort_unstable();
    oids.dedup();
    let (mut got, mut failed) = (Vec::new(), None);
    match guarded(conn, &uniq, &all, tx).await {
        Ok(t) => got = t,
        Err(e @ sqlx::Error::Database(_)) if oids.len() > 1 => {
            failed = Some(e);
            for oid in oids {
                let of: Vec<usize> = all.iter().copied().filter(|&i| uniq[i].oid == oid).collect();
                got.extend(guarded(conn, &uniq, &of, tx).await.unwrap_or_default());
            }
        }
        Err(e) => failed = Some(e),
    }
    for (at, text) in got {
        for &(row, col) in &cells[at] {
            out[row][col] = Value::from(text.clone());
        }
    }
    failed.map_or(Ok(()), Err)
}

/// `texts` of the asks at `of`, under a savepoint in an open transaction
async fn guarded(conn: &mut PgConnection, asks: &[&Ask<'_>], of: &[usize], tx: bool) -> Result<Vec<(usize, String)>, sqlx::Error> {
    let saved = tx && conn.execute(SAVEPOINT[0]).await.is_ok();
    let r = texts(conn, asks, of).await;
    if saved {
        conn.execute(SAVEPOINT[if r.is_ok() { 1 } else { 2 }]).await?;
    }
    r
}

/// The text of the values at `of`, each with its place in `asks`: `SELECT ARRAY[pg_catalog.format('%s', $1), …]` per statement
async fn texts(conn: &mut PgConnection, asks: &[&Ask<'_>], of: &[usize]) -> Result<Vec<(usize, String)>, sqlx::Error> {
    let mut out = Vec::with_capacity(of.len());
    let mut i = 0;
    while i < of.len() {
        let (mut exprs, mut at, mut binds, mut bytes) = (Vec::new(), Vec::new(), Vec::new(), 0);
        while i < of.len() {
            let ask = asks[of[i]];
            let before = binds.len();
            let e = expr(ask.read_as, ask.bytes, &mut binds, 0);
            // Over the statement's size: it goes in the next one (alone in a statement it is sent whatever its size)
            if !exprs.is_empty() && (binds.len() > MAX_PARAMS || bytes + ask.bytes.len() > MAX_BYTES) {
                binds.truncate(before);
                break;
            }
            match e {
                Some(e) => {
                    exprs.push(format!("pg_catalog.format('%s', {e})"));
                    at.push(of[i]);
                    bytes += ask.bytes.len();
                }
                None => binds.truncate(before),
            }
            i += 1;
        }
        if exprs.is_empty() {
            continue;
        }
        let sql = format!("SELECT ARRAY[{}]", exprs.join(", "));
        let mut q = sqlx::query_scalar::<_, Vec<String>>(&sql).persistent(false);
        for b in binds {
            q = q.bind(b);
        }
        out.extend(at.into_iter().zip(q.fetch_one(&mut *conn).await?));
    }
    Ok(out)
}

/// A statement read through the select list that has the server write its values as text
pub(crate) struct Wrapped {
    pub(crate) sql: String,
    /// The statement's own columns (the wrap's are text)
    pub(crate) columns: Vec<ColumnInfo>,
}

/// How `wrap` has a statement read
pub(crate) enum Wrap {
    /// As it is: not a query, or nothing in it needs the server's text
    No,
    Yes(Wrapped),
    /// As it is: its wrap doesn't parse (a data-modifying WITH, a column the server can't write so; with a limit, perhaps the
    /// statement itself). In a transaction without `wrap`'s savepoint, the failed Parse ended it
    Unparsed,
}

impl Wrap {
    /// The statement to run for `sql`
    pub(crate) fn sql<'a>(&'a self, sql: &'a str) -> &'a str {
        match self {
            Wrap::Yes(w) => &w.sql,
            _ => sql,
        }
    }

    /// Whether `sql()` is another statement than the one given: with a limit, one the server stops at it
    pub(crate) fn wrapped(&self) -> bool {
        matches!(self, Wrap::Yes(_))
    }

    /// The result of running `sql()`, under the statement's own columns
    pub(crate) fn result(self, r: crate::db::QueryResult) -> crate::db::QueryResult {
        match self {
            Wrap::Yes(w) => crate::db::QueryResult { columns: w.columns, ..r },
            _ => r,
        }
    }
}

/// The statement to run in place of the query `sql`: read through the select list that has the server write as text the
/// columns of a type db::pg_value doesn't decode (session::cut_projection without a cut), and, with `limit`, held to that many
/// rows on the server (#260: a statement cut off at a row limit here is still run to its end there, and its rows sent).
///
/// No round trip more for a result of plain types: the columns come from the Parse and Describe of the statement that is run,
/// the first of the two round trips sqlx runs any statement in, made here (`prepare`); running it next binds that statement.
/// It stays in sqlx's statement cache of the connection, as every prepared statement does (running the same text again is one
/// round trip), so a later run can find it out of date: see `stale`. Without a limit a statement that doesn't parse fails here
/// as it would when run; with one, what doesn't parse may be the statement or only its place in a subquery, so it is Unparsed
/// and runs as it is. With a text wrap: its own Parse and Describe. Under a SAVEPOINT when `guard` says a transaction is open
/// that a statement which doesn't parse must not abort (two round trips more)
pub(crate) async fn wrap(conn: &mut PgConnection, sql: &str, guard: bool, limit: Option<usize>) -> Result<Wrap, sqlx::Error> {
    if !crate::session::is_select_like(sql) {
        return Ok(Wrap::No);
    }
    let query = sql.trim_end().trim_end_matches(';').trim_end();
    let limited = limit.map(|n| format!("SELECT * FROM (\n{query}\n) AS qurry_page LIMIT {n}"));
    let limit = limit.map_or(String::new(), |n| format!(" LIMIT {n}"));
    let (mut saved, mut failed) = (false, false);
    // The statement's columns, by the Parse of what a result of plain types runs
    let described = match &limited {
        None => Some((&mut *conn).prepare(sql).await.map(|st| columns_of(&st))?),
        Some(limited) => {
            saved = guard && conn.execute(WRAP_SAVEPOINT[0]).await.is_ok();
            (&mut *conn).prepare(limited).await.map(|st| columns_of(&st)).ok()
        }
    };
    let mut wrap = Wrap::Unparsed;
    if let Some(columns) = described {
        wrap = match (crate::session::cut_projection(query, &columns, 0), limited) {
            (None, None) => Wrap::No,
            (None, Some(limited)) => Wrap::Yes(Wrapped { sql: limited, columns }),
            (Some((text, _)), limited) => {
                let text = format!("{text} {}{limit}", same_columns(columns.len()));
                saved = saved || (guard && conn.execute(WRAP_SAVEPOINT[0]).await.is_ok());
                failed = (&mut *conn).prepare(&text).await.is_err();
                match (!failed, limited) {
                    (true, _) => Wrap::Yes(Wrapped { sql: text, columns }),
                    // The server can't write a column so: the rows are still held to the limit
                    (false, Some(limited)) if saved => Wrap::Yes(Wrapped { sql: limited, columns }),
                    (false, _) => Wrap::Unparsed,
                }
            }
        };
    }
    if saved {
        conn.execute(WRAP_SAVEPOINT[if failed || matches!(wrap, Wrap::Unparsed) { 2 } else { 1 }]).await?;
    }
    Ok(wrap)
}

fn columns_of(st: &sqlx::postgres::PgStatement<'_>) -> Vec<ColumnInfo> {
    st.columns().iter().map(|c| ColumnInfo { name: c.name().to_string(), type_name: c.type_info().name().to_string() }).collect()
}

/// A condition for the wrap of a statement of `n` columns that is always true, costs nothing (the planner drops what follows
/// `true OR`) and doesn't parse when the statement has any other number of columns: the wrap names the columns it was built
/// for, and one built from a description out of date (`stale`) would leave out, without a word, the columns added since
fn same_columns(n: usize) -> String {
    format!("WHERE true OR EXISTS (SELECT qurry_page.* UNION ALL SELECT {})", vec!["NULL"; n].join(", "))
}

/// Whether a statement failed because what sqlx's statement cache holds of it is out of date: the tables under a text prepared
/// before (by `wrap`, on this connection) changed, so PostgreSQL refuses to run the prepared statement ("cached plan must not
/// change result type"), or the wrap's `same_columns` no longer parses. Both are raised before anything runs, so the caller
/// empties the connection's statement cache (sqlx can't drop one statement) and runs the statement again, once.
/// By the server's source function, which isn't translated as its message is
pub(crate) fn stale(e: &sqlx::Error) -> bool {
    let sqlx::Error::Database(d) = e else { return false };
    let routine = d.try_downcast_ref::<sqlx::postgres::PgDatabaseError>().and_then(|d| d.routine());
    matches!((d.code().as_deref(), routine), (Some("0A000"), Some("RevalidateCachedQuery")) | (Some("42601"), Some("transformSetOperationTree")))
}

/// `stale` of a core error
pub(crate) fn stale_app(e: &crate::error::AppError) -> bool {
    matches!(e, crate::error::AppError::Db(e) if stale(e))
}

/// Whether a statement read as it is failed because the server can't send a value in the binary format sqlx asks for: a type
/// with no send function (aclitem: pg_class.relacl, #259), alone or in an array or a composite. Read through `wrap`, the server
/// writes it as text. By the server's source function, which isn't translated as its message is: the type's lookup for the
/// row, or the array's, composite's or range's own send
pub(crate) fn no_binary_send(e: &crate::error::AppError) -> bool {
    let crate::error::AppError::Db(sqlx::Error::Database(d)) = e else { return false };
    let routine = d.try_downcast_ref::<sqlx::postgres::PgDatabaseError>().and_then(|d| d.routine());
    d.code().as_deref() == Some("42883") && routine.is_some_and(|r| r == "getTypeBinaryOutputInfo" || r.ends_with("_send"))
}

/// The statement's columns as the server describes it now. sqlx's prepare keeps a named statement in the connection's cache and
/// answers a text it holds from there: the cache is emptied before (a text described on a 0-row result before an ALTER TABLE
/// would come back with its old columns) and after (so it holds nothing between runs, and the clear before costs no round
/// trip). sqlx has no public way to close one statement: the clear drops every statement cached on the connection
pub(crate) async fn describe_fresh<'q>(conn: &mut PgConnection, query: &'q str) -> Result<sqlx::postgres::PgStatement<'q>, sqlx::Error> {
    sqlx::Connection::clear_cached_statements(&mut *conn).await?;
    let st = (&mut *conn).prepare(query).await;
    let cleared = sqlx::Connection::clear_cached_statements(&mut *conn).await;
    let st = st?;
    cleared?;
    Ok(st)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn be(v: &[i32]) -> Vec<u8> {
        v.iter().flat_map(|x| x.to_be_bytes()).collect()
    }

    /// A value of a type the server takes back is one parameter; a record and an anyarray are built from their parts, a NULL
    /// part as NULL, an untyped field as text; bytes cut short give nothing
    #[test]
    fn expr_by_type() {
        let mut binds = Vec::new();
        assert_eq!(expr(1007, b"any", &mut binds, 0).as_deref(), Some("$1"));
        // row(7, NULL, 'a'): int4, int4 NULL, unknown
        let rec = [be(&[3, 23, 4, 7, 23, -1, 705, 1]), b"a".to_vec()].concat();
        assert_eq!(expr(RECORD, &rec, &mut binds, 0).as_deref(), Some("ROW($2, NULL, $3)"));
        assert_eq!(binds.iter().map(|b| (b.oid, b.bytes.len())).collect::<Vec<_>>(), [(1007, 3), (23, 4), (TEXT, 1)]);
        // A 2 × 2 anyarray of int4 with a NULL, and an empty one
        let arr = be(&[2, 1, 23, 2, 1, 2, 1, 4, 1, 4, 2, -1, 4, 4]);
        let mut binds = Vec::new();
        assert_eq!(expr(ANYARRAY, &arr, &mut binds, 0).as_deref(), Some("ARRAY[ARRAY[$1, $2], ARRAY[NULL, $3]]"));
        assert_eq!(expr(ANYARRAY, &be(&[0, 0, 23]), &mut Vec::new(), 0).as_deref(), Some("'{}'"));
        assert_eq!(expr(ANYARRAY, &arr[..arr.len() - 2], &mut binds, 0), None);
        assert_eq!(expr(RECORD, &rec[..10], &mut binds, 0), None);
        // Lower bounds other than 1 written before the array's text, as the server writes them: [0:1] and [0:1][5:5]
        let (one, two) = (be(&[1, 0, 23, 2, 0, 4, 7, 4, 8]), be(&[2, 0, 23, 2, 0, 1, 5, 4, 7, 4, 8]));
        let mut binds = Vec::new();
        assert_eq!(expr(ANYARRAY, &one, &mut binds, 0).as_deref(), Some("('[0:1]=' || pg_catalog.format('%s', ARRAY[$1, $2]))"));
        assert_eq!(expr(RECORD_ARRAY, &two, &mut binds, 0).as_deref(), Some("('[0:1][5:5]=' || pg_catalog.format('%s', ARRAY[ARRAY[$3], ARRAY[$4]]))"));
        // A pg_node_tree goes back as text, a pg_mcv_list as a bytea (#259)
        let tree = [be(&[1, PG_NODE_TREE as i32, 3]), b"{x}".to_vec()].concat();
        let mut binds = Vec::new();
        assert_eq!(expr(RECORD, &tree, &mut binds, 0).as_deref(), Some("ROW($1)"));
        assert_eq!(expr(PG_MCV_LIST, b"\xc2\x51", &mut binds, 0).as_deref(), Some("$2"));
        assert_eq!(binds.iter().map(|b| b.oid).collect::<Vec<_>>(), [TEXT, BYTEA]);
    }

    /// Only PostgreSQL's own types go back as parameters (a domain's receive function runs its CHECK constraints): a value of a
    /// type made later, or a record or array holding one, is never an expression; nor is a record nested past MAX_DEPTH
    #[test]
    fn expr_only_of_built_in_types() {
        let mut binds = Vec::new();
        assert_eq!(expr(16_384, b"x", &mut binds, 0), None);
        assert_eq!(expr(12_500, b"x", &mut binds, 0), None, "the information schema's domains");
        // row(7, <a value of type 16384>)
        let rec = [be(&[2, 23, 4, 7, 16_384, 1]), b"x".to_vec()].concat();
        assert_eq!(expr(RECORD, &rec, &mut binds, 0), None);
        // An anyarray of one such element
        let arr = [be(&[1, 0, 16_384, 1, 1, 1]), b"x".to_vec()].concat();
        assert_eq!(expr(ANYARRAY, &arr, &mut binds, 0), None);
        let mut nested = be(&[1, 23, 4, 7]);
        for _ in 0..=MAX_DEPTH {
            nested = [be(&[1, RECORD as i32, nested.len() as i32]), nested].concat();
        }
        assert_eq!(expr(RECORD, &nested, &mut Vec::new(), 0), None);
        assert!(expr(RECORD, &nested[24..], &mut Vec::new(), 0).is_some());
    }
}
