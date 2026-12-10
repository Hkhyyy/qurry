//! PostgreSQL values db::pg_value has no decoder for (arrays, interval, ranges, composites, network, geometric and bit types,
//! money, tsvector, extension types, …), read as the server prints them (#242). The bytes the server sent go back to it as
//! parameters of their own type, a page's values in one statement, and format's %s writes each with the type's output function:
//! the text psql shows, which the type's input takes back (an SQL INSERT export, a grid edit).
//! One path for every type, in place of a decoder per type, and never a round trip per cell

use serde_json::Value;
use sqlx::postgres::types::Oid;
use sqlx::postgres::{PgArgumentBuffer, PgRow, PgTypeInfo, PgTypeKind};
use sqlx::{Executor, PgConnection, Postgres, Row, TypeInfo, ValueRef};
use std::collections::HashMap;

const TEXT: u32 = 25;
const UNKNOWN: u32 = 705;
const RECORD: u32 = 2249;
const ANYARRAY: u32 = 2277;
const RECORD_ARRAY: u32 = 2287;
/// Parameters of one statement (the protocol counts them in 16 bits) and the bytes of values it sends back, at most
const MAX_PARAMS: usize = 8192;
const MAX_BYTES: usize = 8 << 20;
/// Around the statement in an open transaction: an error in it (a type whose input refuses what its output sent) would abort
/// the transaction, the user's with its changes
const SAVEPOINT: [&str; 3] = ["SAVEPOINT qurry_text", "RELEASE SAVEPOINT qurry_text", "ROLLBACK TO SAVEPOINT qurry_text; RELEASE SAVEPOINT qurry_text"];

/// A value to ask the server's text of: its cell, its type and the bytes read
pub(crate) struct Ask<'r> {
    row: usize,
    col: usize,
    oid: u32,
    bytes: &'r [u8],
}

/// The rows' values through `cell`; a cell it leaves (None) gets what db::fallback shows, and is in the asks for `fill` when the
/// server can write it
pub(crate) fn decode<'r>(rows: &'r [PgRow], cell: impl Fn(&PgRow, usize) -> Option<Value>) -> (Vec<Vec<Value>>, Vec<Ask<'r>>) {
    let mut asks = Vec::new();
    let out = rows.iter().enumerate().map(|(r, row)| (0..row.len()).map(|c| cell(row, c).unwrap_or_else(|| left(row, r, c, &mut asks))).collect()).collect();
    (out, asks)
}

fn left<'r>(row: &'r PgRow, r: usize, c: usize, asks: &mut Vec<Ask<'r>>) -> Value {
    let Ok(raw) = row.try_get_raw(c) else { return Value::Null };
    let Ok(bytes) = raw.as_bytes() else { return Value::Null };
    let info = raw.type_info();
    // An enum's bytes are its label
    if matches!(info.kind(), PgTypeKind::Enum(_)) {
        return Value::from(String::from_utf8_lossy(bytes).into_owned());
    }
    if let Some(Oid(oid)) = info.oid().filter(|o| takes_back(&info, o.0)) {
        asks.push(Ask { row: r, col: c, oid, bytes });
    }
    crate::db::fallback(Some(bytes), info.name())
}

/// The catalogs' types whose input refuses everything (the first three send their text, which db::fallback shows)
const NO_INPUT: [&str; 6] = ["pg_node_tree", "pg_ndistinct", "pg_dependencies", "pg_mcv_list", "pg_brin_bloom_summary", "pg_brin_minmax_multi_summary"];

/// Whether the server reads a value of the type back from its bytes: not a pseudo-type (void, cstring, …; an anonymous record,
/// a record[] and an anyarray go by their parts, `expr`) nor one of NO_INPUT
fn takes_back(info: &PgTypeInfo, oid: u32) -> bool {
    matches!(oid, RECORD | RECORD_ARRAY | ANYARRAY) || !(matches!(info.kind(), PgTypeKind::Pseudo) || oid == UNKNOWN || NO_INPUT.contains(&info.name()))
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

/// The SQL expression that is the value again: a parameter of its type. The server takes no parameter of an anonymous record, a
/// record[] or an anyarray (pg_stats), so those are ROW(…) of the fields and ARRAY[…] of the elements, each by its own type
/// (an array's lower bounds other than 1 are not kept). None: bytes that aren't the type's
/// record: nfields(i32), then per field oid(u32) len(i32, -1 = NULL) bytes · array: see db::pg_array
fn expr<'r>(oid: u32, b: &'r [u8], binds: &mut Vec<Raw<'r>>) -> Option<String> {
    let i32_at = |i: usize| -> Option<i32> { Some(i32::from_be_bytes(b.get(i..i + 4)?.try_into().ok()?)) };
    let part = |oid: u32, pos: &mut usize, binds: &mut Vec<Raw<'r>>| -> Option<String> {
        let len = i32_at(*pos)?;
        *pos += 4;
        let Ok(len) = usize::try_from(len) else { return Some("NULL".into()) };
        let e = expr(oid, b.get(*pos..*pos + len)?, binds);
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
            let mut pos = 12 + ndim * 8;
            let count = dims.iter().try_fold(1usize, |a, &n| a.checked_mul(n))?;
            let mut items: Vec<String> = (0..count).map(|_| part(elem, &mut pos, binds)).collect::<Option<_>>()?;
            for &n in dims.iter().rev() {
                items = items.chunks(n.max(1)).map(|c| format!("ARRAY[{}]", c.join(", "))).collect();
            }
            items.pop()
        }
        _ => {
            // An untyped literal in a record (`row(1, 'a')`): its bytes are its text
            binds.push(Raw { oid: if oid == UNKNOWN { TEXT } else { oid }, bytes: b });
            Some(format!("${}", binds.len()))
        }
    }
}

/// Write the server's text of each asked value into its cell of `out` (decode's). The same value asked once; statements of at
/// most MAX_PARAMS parameters and MAX_BYTES. `tx`: a transaction is open on `conn` (SAVEPOINT).
/// When the server refuses (a composite holding a NO_INPUT value), each type is asked on its own, so one type's error leaves
/// only its cells as decode left them; the first error is returned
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
            let e = expr(ask.oid, ask.bytes, &mut binds);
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
        assert_eq!(expr(1007, b"any", &mut binds).as_deref(), Some("$1"));
        // row(7, NULL, 'a'): int4, int4 NULL, unknown
        let rec = [be(&[3, 23, 4, 7, 23, -1, 705, 1]), b"a".to_vec()].concat();
        assert_eq!(expr(RECORD, &rec, &mut binds).as_deref(), Some("ROW($2, NULL, $3)"));
        assert_eq!(binds.iter().map(|b| (b.oid, b.bytes.len())).collect::<Vec<_>>(), [(1007, 3), (23, 4), (TEXT, 1)]);
        // A 2 × 2 anyarray of int4 with a NULL, and an empty one
        let arr = be(&[2, 1, 23, 2, 1, 2, 1, 4, 1, 4, 2, -1, 4, 4]);
        let mut binds = Vec::new();
        assert_eq!(expr(ANYARRAY, &arr, &mut binds).as_deref(), Some("ARRAY[ARRAY[$1, $2], ARRAY[NULL, $3]]"));
        assert_eq!(expr(ANYARRAY, &be(&[0, 0, 23]), &mut Vec::new()).as_deref(), Some("'{}'"));
        assert_eq!(expr(ANYARRAY, &arr[..arr.len() - 2], &mut binds), None);
        assert_eq!(expr(RECORD, &rec[..10], &mut binds), None);
    }
}
