//! Counting all rows of a tab's result (#233), the row count's `+` (DataGrip's Count rows): a table tab counts its table with its
//! filter, a console result its statement as a derived table, on a pooled connection of its own (Backend::count_rows)
use super::*;
use crate::store::DbKind;

/// What a count that cancel_count stopped ends with (GUI and TUI show it as it is)
pub const COUNT_CANCELLED: &str = "Count cancelled";

/// Why a result's statement can't be counted: it isn't one statement that returns rows
const NOT_ONE_READ: &str = "only one statement that returns rows (SELECT, WITH, VALUES, TABLE) can be counted";
/// Why it can't be counted: running it again could change something or lock rows (the rules reopening a result has: session::plain_read)
/// How often a stopped count's cancel is sent again while its statement still runs
pub(super) const CANCEL_AGAIN: std::time::Duration = std::time::Duration::from_millis(250);
const NOT_PLAIN: &str = "it isn't a plain read. Counting runs it again, and it calls a function with side effects such as nextval, or locks rows with FOR UPDATE, LOCK IN SHARE MODE …";

/// A table tab's count: its table and the filter it shows (WHERE), without its ORDER BY and the page limit
#[derive(Debug, Clone, serde::Deserialize)]
pub struct CountTable {
    pub schema: String,
    pub table: String,
    pub filter: String,
}

/// A count under way (cancel_count): which one (NEXT), the connection's data source, and the id the server cancels it by once it has one
pub(super) struct Counting {
    id: u64,
    conn_id: String,
    pid: Option<i64>,
}

/// How long a disconnect waits for its counts' cancels (stop_counts)
const COUNT_STOP: std::time::Duration = std::time::Duration::from_secs(3);

/// Tells counts apart: a tab's count that a newer one replaced must not take the newer one's place when it ends
static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// The count AppState::count_rows runs, or why it can't: `sql` is the result's statement (a console's), `table` a table tab's
pub(crate) fn count_sql(kind: DbKind, sql: &str, table: Option<&CountTable>) -> Result<String, &'static str> {
    let count = match table {
        Some(t) => {
            let q = |s: &str| crate::sql::quote_ident(kind, s);
            let filter = t.filter.trim();
            // In parentheses on lines of their own: a filter ending in a -- comment, or an OR, stays the whole condition
            let filter = if filter.is_empty() { String::new() } else { format!(" WHERE (\n{filter}\n)") };
            format!("SELECT count(*) FROM {}.{}{filter}", q(&t.schema), q(&t.table))
        }
        None => {
            let parts: Vec<&str> = crate::sql::split_statements(sql, kind).into_iter().map(|(a, b)| &sql[a..b]).filter(|s| !crate::sql::is_comment_only(s, kind)).collect();
            let [one] = parts[..] else { return Err(NOT_ONE_READ) };
            let one = one.trim_end().trim_end_matches(';').trim_end();
            if !session::is_select_like(one) {
                return Err(NOT_ONE_READ);
            }
            // The statement on lines of its own, so a -- comment at its end stays inside; MySQL needs the alias
            format!("SELECT count(*) FROM (\n{one}\n) AS qurry_count")
        }
    };
    if !session::plain_read(&count, kind) || crate::guard::unsafe_statement(&count, kind).is_some() {
        return Err(NOT_PLAIN);
    }
    Ok(count)
}

impl AppState {
    /// Count all rows of tab `tab_id`'s result `result` (Paging::result_id; None: its latest), which has more to load (Kept): a table
    /// tab's `table` with its filter, else the result's statement, in the schema it ran in. Only a plain read (count_sql) that a
    /// connection of its own reads as the console did; the read-only check applies, and a read asks nothing on Production.
    /// cancel_count stops it
    pub async fn count_rows(&self, tab_id: String, table: Option<CountTable>, result: Option<u64>) -> AppResult<u64> {
        let r = self.count_rows_now(tab_id.clone(), table, result).await;
        // As a failed load-more is (#236): the data source and the kind of error (the server's SQLSTATE), never the statement or values
        if let Err(e) = &r {
            let conn = self.kept(&tab_id, result).map(|k| k.conn_id).unwrap_or_default();
            crate::log!("[qurry] count rows {conn} in {tab_id} failed: {}", crate::logfile::error_kind(e));
        }
        r
    }

    async fn count_rows_now(&self, tab_id: String, table: Option<CountTable>, result: Option<u64>) -> AppResult<u64> {
        let failed = |why: &str| AppError::Msg(format!("Couldn't count the rows: {why}"));
        let k = self.kept(&tab_id, result).ok_or_else(|| failed("the result isn't open any more. Run the query again"))?;
        let cfg = self.source(&k.conn_id)?;
        if !k.cfg.same_server(&cfg) || k.cfg.database != cfg.database {
            return Err(failed("the data source's server or database changed since it ran"));
        }
        let sql = count_sql(cfg.kind, &k.more.sql, table.as_ref()).map_err(failed)?;
        let why = if table.is_some() {
            None
        // Read in a transaction in which only reads ran before it: another connection reads the same data (pools::refusal)
        } else if k.more.tx && k.wrote {
            Some("it was read in a transaction that changed data. Run it on its own to count its rows. Another connection doesn't see that transaction's changes.".into())
        } else if let Some(kind) = &k.changed {
            Some(format!("{}. Run it in a new console to count its rows", session_has_state(kind)))
        } else if k.more.schema.is_none() {
            Some("Qurry couldn't read which schema it ran in".into())
        } else {
            None
        };
        if let Some(why) = why {
            return Err(failed(&why));
        }
        self.check_read_only(&k.conn_id, &sql)?;
        touch(self, &k.conn_id);
        // A long job on the source: it isn't disconnected for being idle meanwhile
        let _job = self.job_running(&k.conn_id);
        // A table tab's table is named with its schema
        let schema = if table.is_some() { None } else { k.more.schema.clone() };
        let me = NEXT.fetch_add(1, SeqCst);
        // One count per tab: an earlier one was for a result this one replaced
        let old = self.counting.lock().unwrap().insert(tab_id.clone(), Counting { id: me, conn_id: k.conn_id.clone(), pid: None });
        if let Some(old) = old {
            let _ = self.stop_count(old).await;
        }
        let sent = std::sync::Mutex::new(None);
        let started = |pid| match self.counting.lock().unwrap().get_mut(&tab_id).filter(|c| c.id == me) {
            Some(c) => {
                c.pid = Some(pid);
                *sent.lock().unwrap() = Some(pid);
                Ok(())
            }
            None => Err(AppError::Msg(COUNT_CANCELLED.into())),
        };
        let (sql, schema, started) = (&sql, schema.as_deref(), &started);
        let count = with_pool(self, &k.conn_id, |p| async move { dispatch!(p, b => b.count_rows(sql, schema, started).await) });
        tokio::pin!(count);
        // A cancel can reach the server between `started` and the statement, while the backend is still idle, and is then lost:
        // once the count was stopped, the cancel is sent again until the statement ends
        let r = loop {
            tokio::select! {
                r = &mut count => break r,
                _ = tokio::time::sleep(CANCEL_AGAIN) => {
                    let stopped = !self.counting.lock().unwrap().get(&tab_id).is_some_and(|c| c.id == me);
                    let pid = *sent.lock().unwrap();
                    if let (true, Some(pid), Some(p)) = (stopped, pid, self.pools.read().await.get(&k.conn_id).cloned()) {
                        let _ = dispatch!(p, b => b.cancel(pid).await);
                    }
                }
            }
        };
        let cancelled = {
            let mut all = self.counting.lock().unwrap();
            let mine = all.get(&tab_id).is_some_and(|c| c.id == me);
            if mine {
                all.remove(&tab_id);
            }
            !mine
        };
        // Stopped (■, a run in the tab, a disconnect): it says so even when the count got through first
        match r {
            _ if cancelled => Err(AppError::Msg(COUNT_CANCELLED.into())),
            Ok(n) => Ok(n.max(0) as u64),
            Err(e) => Err(AppError::Quoted { text: failed(&e.to_string()).to_string(), log: format!("counting failed: {}", crate::logfile::error_kind(&e)) }),
        }
    }

    /// Stop tab `tab_id`'s count: the server stops its statement (as cancel_query does), or it never starts. false: none runs
    pub async fn cancel_count(&self, tab_id: String) -> AppResult<bool> {
        let c = self.counting.lock().unwrap().remove(&tab_id);
        match c {
            Some(c) => self.stop_count(c).await,
            None => Ok(false),
        }
    }

    /// A count taken out of `counting`: the server stops its statement, or (no id yet) it sees it is gone before it sends it. On the
    /// pool that is open only: a disconnected source isn't connected again to send the cancel
    async fn stop_count(&self, c: Counting) -> AppResult<bool> {
        let pool = self.pools.read().await.get(&c.conn_id).cloned();
        match (c.pid, pool) {
            (Some(pid), Some(p)) => dispatch!(p, b => b.cancel(pid).await),
            _ => Ok(true),
        }
    }

    /// Every count under way stops on its server (quitting: AppState::cancel_running). → how many
    pub(super) async fn stop_all_counts(&self) -> usize {
        let gone: Vec<Counting> = self.counting.lock().unwrap().drain().map(|(_, c)| c).collect();
        let n = gone.len();
        futures::future::join_all(gone.into_iter().map(|c| self.stop_count(c))).await;
        n
    }

    /// The counts on data source `id` that is closing (close_all): each stops, on the server too unless its tunnel is `dead` (its
    /// connection ends with it), within COUNT_STOP in all, and ends with COUNT_CANCELLED rather than a total for a closed source
    pub(super) async fn stop_counts(&self, id: &str, dead: bool) {
        let gone: Vec<Counting> = {
            let mut all = self.counting.lock().unwrap();
            let tabs: Vec<String> = all.iter().filter(|(_, c)| belongs(&c.conn_id, id)).map(|(t, _)| t.clone()).collect();
            tabs.iter().filter_map(|t| all.remove(t)).collect()
        };
        if !dead && !gone.is_empty() {
            let _ = tokio::time::timeout(COUNT_STOP, futures::future::join_all(gone.into_iter().map(|c| self.stop_count(c)))).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table(filter: &str) -> CountTable {
        CountTable { schema: "app".into(), table: "Order Items".into(), filter: filter.into() }
    }

    #[test]
    fn table_tab_counts_its_table_with_its_filter() {
        assert_eq!(count_sql(DbKind::Postgres, "", Some(&table(""))).unwrap(), r#"SELECT count(*) FROM app."Order Items""#);
        assert_eq!(count_sql(DbKind::Mysql, "", Some(&table("  "))).unwrap(), "SELECT count(*) FROM app.`Order Items`");
        // Quotes in the filter stay as typed; a trailing comment or an OR stays inside the condition
        assert_eq!(
            count_sql(DbKind::Postgres, "", Some(&table("name = 'O''Brien' or note like '%;%' -- vip"))).unwrap(),
            "SELECT count(*) FROM app.\"Order Items\" WHERE (\nname = 'O''Brien' or note like '%;%' -- vip\n)"
        );
        assert_eq!(count_sql(DbKind::Mysql, "", Some(&table(r#"city = "Seoul" and id > 3"#))).unwrap(), "SELECT count(*) FROM app.`Order Items` WHERE (\ncity = \"Seoul\" and id > 3\n)");
    }

    #[test]
    fn result_counts_its_statement_as_a_derived_table() {
        assert_eq!(count_sql(DbKind::Postgres, "select * from users order by id", None).unwrap(), "SELECT count(*) FROM (\nselect * from users order by id\n) AS qurry_count");
        // MySQL takes a derived table only with an alias
        assert_eq!(count_sql(DbKind::Mysql, "SELECT id FROM orders", None).unwrap(), "SELECT count(*) FROM (\nSELECT id FROM orders\n) AS qurry_count");
        // Comments before and after, a trailing ; and a comment after it
        assert_eq!(
            count_sql(DbKind::Postgres, "-- recent\nselect * from users -- all of them\n;  /* done */\n", None).unwrap(),
            "SELECT count(*) FROM (\n-- recent\nselect * from users -- all of them\n) AS qurry_count"
        );
        assert_eq!(count_sql(DbKind::Mysql, "select 1 as n; # one\n", None).unwrap(), "SELECT count(*) FROM (\nselect 1 as n\n) AS qurry_count");
        assert_eq!(count_sql(DbKind::Postgres, "with t as (select 1) select * from t;", None).unwrap(), "SELECT count(*) FROM (\nwith t as (select 1) select * from t\n) AS qurry_count");
        // A ; inside a string isn't the statement's end
        assert_eq!(count_sql(DbKind::Postgres, "select ';' as s;", None).unwrap(), "SELECT count(*) FROM (\nselect ';' as s\n) AS qurry_count");
    }

    /// A chain of MATERIALIZED CTEs with comments inside them (Korean too, and a `;` or `)` in a comment), a quoted Korean alias, a
    /// trailing ORDER BY and comments after the statement: wrapped whole, never cut at a comment's `;` or left open by a `--` at its end
    #[test]
    fn a_cte_chain_with_comments_is_counted_whole() {
        let one = "with base as materialized (\n  -- 기본 행; 주문 (취소 제외)\n  select o.id, o.grp /* 묶음; ) */ from orders o\n), agg as materialized (\n  -- 그룹별 합계\n  select grp, count(*) as cnt from base group by grp -- 끝\n)\nselect b.id, a.cnt as \"건수\" -- 비고\nfrom base b join agg a on a.grp = b.grp\norder by b.id";
        for tail in ["", ";", ";\n-- 다음 문장 없음", ";  /* 끝; */\n"] {
            let sql = format!("-- 매출 보고서\n{one}{tail}");
            assert_eq!(count_sql(DbKind::Postgres, &sql, None).unwrap(), format!("SELECT count(*) FROM (\n-- 매출 보고서\n{one}\n) AS qurry_count"), "{tail:?}");
        }
        // A `--` comment on its last line (a `;` in it is the comment's): the wrap's `)` goes on a line of its own
        let sql = format!("{one} -- 정렬; 끝");
        assert_eq!(count_sql(DbKind::Postgres, &sql, None).unwrap(), format!("SELECT count(*) FROM (\n{sql}\n) AS qurry_count"));
        // MySQL (5.7: derived tables, no CTE): a backquoted Korean alias and # comments
        let my = "select b.id, a.cnt as `건수` # 비고; 끝\nfrom (select id, grp from orders /* 주문; */) b\njoin (select grp, count(*) cnt from orders group by grp) a on a.grp = b.grp\norder by b.id";
        assert_eq!(count_sql(DbKind::Mysql, &format!("{my};"), None).unwrap(), format!("SELECT count(*) FROM (\n{my}\n) AS qurry_count"));
    }

    #[test]
    fn only_a_plain_read_is_counted() {
        for (kind, sql) in [
            (DbKind::Postgres, "select nextval('seq') from generate_series(1, 1000)"),
            (DbKind::Postgres, "select * from orders for update"),
            (DbKind::Postgres, "select pg_sleep(10)"),
            (DbKind::Mysql, "select * from orders lock in share mode"),
            (DbKind::Mysql, "select get_lock('x', 10)"),
        ] {
            assert_eq!(count_sql(kind, sql, None), Err(NOT_PLAIN), "{sql}");
        }
        // A filter that isn't a plain read
        assert_eq!(count_sql(DbKind::Postgres, "", Some(&table("id = nextval('seq')"))), Err(NOT_PLAIN));
        for (kind, sql) in [
            (DbKind::Postgres, "delete from orders"),
            (DbKind::Postgres, "select 1; select 2"),
            (DbKind::Postgres, "show search_path"),
            (DbKind::Mysql, "show tables"),
            (DbKind::Postgres, "-- nothing"),
        ] {
            assert_eq!(count_sql(kind, sql, None), Err(NOT_ONE_READ), "{sql}");
        }
    }

    /// A pool like `p` with one connection, and that connection held: whoever asks the pool for one waits until it is dropped
    async fn one_held(p: &Pool) -> (Pool, Box<dyn std::any::Any>) {
        match p {
            Pool::Pg(p) => {
                let one = p.options().clone().max_connections(1).connect_lazy_with((*p.connect_options()).clone());
                let held = one.acquire().await.unwrap();
                (Pool::Pg(one), Box::new(held))
            }
            Pool::My(p) => {
                let one = p.options().clone().max_connections(1).connect_lazy_with((*p.connect_options()).clone());
                let held = one.acquire().await.unwrap();
                (Pool::My(one), Box::new(held))
            }
            _ => unreachable!(),
        }
    }

    /// A result's count on PostgreSQL and MySQL (5.7 too: no WITH RECURSIVE): a table tab's with its filter, a console result's in
    /// the schema it ran in, the console session and its cursor left as they were, the refusals, and ■ stopping it on the server.
    /// QURRY_TEST_PG=127.0.0.1:55433:postgres:postgres:postgres QURRY_TEST_MY=127.0.0.1:13306:root:dbtool:shop cargo test -p qurry-core count_rows -- --ignored
    async fn count_rows_on(kind: DbKind) {
        let Some(crate::testenv::Server { mut cfg, password }) = crate::testenv::server(kind) else { return };
        (cfg.id, cfg.name) = ("d".into(), "count".into());
        let dir = tempfile::tempdir().unwrap();
        let st = std::sync::Arc::new(crate::open_state(Some(dir.path().to_path_buf())).unwrap());
        st.save_connection(cfg.clone(), password.clone(), None).await.unwrap();
        let q = |s: &str, tab: &str| st.run_query("d".into(), s.into(), Some(500), Some(tab.into()));
        let my = kind == DbKind::Mysql;
        q(if my { "create database if not exists qurry_count" } else { "create schema if not exists qurry_count" }, "setup").await.unwrap();
        q("drop table if exists qurry_count.t", "setup").await.unwrap();
        q("create table qurry_count.t (n int primary key, note varchar(20))", "setup").await.unwrap();
        let digits = "(select 0 d union all select 1 union all select 2 union all select 3 union all select 4 union all select 5 union all select 6 union all select 7 union all select 8 union all select 9)";
        q(&format!("insert into qurry_count.t select a.d * 100 + b.d * 10 + c.d + 1, case when c.d = 0 then 'it''s' end from {digits} a, {digits} b, {digits} c"), "setup").await.unwrap();
        st.close_session("setup".into()).await.unwrap();
        let schema = if my { "use qurry_count" } else { "set search_path to qurry_count, public" };

        // A console result, by the table's name only: counted in the console's schema, its cursor goes on afterwards
        q(schema, "a").await.unwrap();
        assert!(q("select n from t order by n", "a").await.unwrap().truncated);
        assert_eq!(st.count_rows("a".into(), None, None).await.unwrap(), 1000);
        let first = |r: &QueryResult| r.rows[0][0].as_i64().or_else(|| r.rows[0][0].as_str().and_then(|s| s.parse().ok()));
        let r = st.fetch_more("a".into(), None, Some(500)).await.unwrap();
        assert_eq!((r.rows.len(), first(&r)), (500, Some(501)), "the console's cursor is where it was");
        // A table tab: its filter (with a quote), not its ORDER BY or limit
        assert!(q("select * from qurry_count.t order by n desc", "b").await.unwrap().truncated);
        let t = CountTable { schema: "qurry_count".into(), table: "t".into(), filter: "note = 'it''s' or n > 990".into() };
        assert_eq!(st.count_rows("b".into(), Some(t), None).await.unwrap(), 109);
        // Refused: not a plain read, a session changed since, a result read in a transaction; nothing open
        assert!(q(if my { "select n, sleep(0) from qurry_count.t" } else { "select n, pg_sleep(0) from qurry_count.t" }, "c").await.unwrap().truncated);
        let e = st.count_rows("c".into(), None, None).await.unwrap_err().to_string();
        assert!(e.starts_with("Couldn't count the rows: it isn't a plain read. Counting runs it again"), "{e}");
        q(if my { "set @qurry_count = 1" } else { "set timezone = 'UTC'" }, "s").await.unwrap();
        assert!(q("select * from qurry_count.t", "s").await.unwrap().truncated);
        let e = st.count_rows("s".into(), None, None).await.unwrap_err().to_string();
        assert!(e.ends_with("this console's session has a setting a new connection doesn't (it ran SET). Run it in a new console to count its rows"), "{e}");
        // In a transaction: counted when only reads ran in it before (#239), not after a change
        st.set_tx_mode("d".into(), "m".into(), true).await.unwrap();
        assert!(q("select * from qurry_count.t", "m").await.unwrap().truncated);
        assert_eq!(st.count_rows("m".into(), None, None).await.unwrap(), 1000);
        q("update qurry_count.t set note = 'changed' where n = 1", "m").await.unwrap();
        assert!(q("select * from qurry_count.t", "m").await.unwrap().truncated);
        let e = st.count_rows("m".into(), None, None).await.unwrap_err().to_string();
        assert!(e.contains("read in a transaction that changed data. Run it on its own"), "{e}");
        st.rollback_tx("m".into()).await.unwrap();
        let e = st.count_rows("none".into(), None, None).await.unwrap_err().to_string();
        assert!(e.contains("isn't open any more"), "{e}");
        // A read-only data source still counts (a read)
        st.save_connection(ConnectionConfig { read_only: true, ..cfg.clone() }, None, None).await.unwrap();
        assert!(q("select * from qurry_count.t", "r").await.unwrap().truncated);
        assert_eq!(st.count_rows("r".into(), None, None).await.unwrap(), 1000);

        // ■ stops the count on the server: after it was sent, during its setup (before `started`: nothing is sent, as a cancel there
        // would reach an idle connection and be lost), by a run in the tab (it replaces the result) and by a disconnect (the
        // source closes; the total isn't given to it). A slow count: a cross join of the table with itself, twice, with a
        // condition (without one MySQL 8 counts a join by multiplying the tables' row counts). While it runs it is a job on the
        // source, so the idle disconnect leaves it alone
        let probe = match my {
            true => "select count(*) from information_schema.processlist where info like 'SELECT count(*) FROM (%qurry_count.t a%'",
            false => "select count(*) from pg_stat_activity where state = 'active' and query like 'SELECT count(*) FROM (%qurry_count.t a%'",
        };
        let running = || async {
            let r = st.run_query("d".into(), probe.into(), Some(1), None).await.unwrap();
            r.rows[0][0].as_i64().or_else(|| r.rows[0][0].as_str().and_then(|s| s.parse().ok())).unwrap()
        };
        let pool = st.pools.read().await.get("d").unwrap().clone();
        for how in ["stop", "setup", "just started", "run again", "disconnect"] {
            assert!(q("select a.n from qurry_count.t a, qurry_count.t b, qurry_count.t c where a.n + b.n > c.n", "x").await.unwrap().truncated);
            let mut held = None;
            if how == "setup" {
                let (one, conn) = one_held(&pool).await;
                st.pools.write().await.insert("d".into(), one);
                held = Some(conn);
            }
            let counting = tokio::spawn({
                let st = st.clone();
                async move { st.count_rows("x".into(), None, None).await }
            });
            match how {
                // It waits for the connection held above, before its setup is done and `started` is called, until the cancel is through
                "setup" => {
                    while !st.counting.lock().unwrap().contains_key("x") && !counting.is_finished() {
                        tokio::task::yield_now().await;
                    }
                    assert!(st.counting.lock().unwrap().get("x").is_some_and(|c| c.pid.is_none()), "in its setup");
                    assert!(st.cancel_count("x".into()).await.unwrap());
                    assert!(!counting.is_finished(), "still waiting");
                    drop(held.take());
                }
                // The moment it has the id the server cancels it by: the count is on its way, so the cancel stops it (sent while
                // the connection still sets the schema or opens the transaction, it would be lost and the count run on)
                "just started" => {
                    while !st.counting.lock().unwrap().get("x").is_some_and(|c| c.pid.is_some()) {
                        tokio::task::yield_now().await;
                    }
                    assert!(st.cancel_count("x".into()).await.unwrap());
                }
                _ => {
                    tokio::time::sleep(std::time::Duration::from_millis(700)).await;
                    assert!(in_use(&st, "d").await, "a job on the source");
                    match how {
                        "stop" => assert!(st.cancel_count("x".into()).await.unwrap()),
                        "run again" => drop(q("select 1", "x").await.unwrap()),
                        _ => st.disconnect("d".into()).await.unwrap(),
                    }
                }
            }
            let e = tokio::time::timeout(std::time::Duration::from_secs(10), counting).await.expect("the server stopped it").unwrap().unwrap_err().to_string();
            assert_eq!(e, COUNT_CANCELLED, "{how}");
            if how == "setup" {
                st.pools.write().await.insert("d".into(), pool.clone());
            }
            assert!(!st.cancel_count("x".into()).await.unwrap(), "{how}: nothing left to cancel");
            assert!(!in_use(&st, "d").await, "{how}: the job ended");
            let mut left = running().await;
            for _ in 0..20 {
                if left == 0 {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(250)).await;
                left = running().await;
            }
            assert_eq!(left, 0, "{how}: no count runs on in the server");
        }
        // The open cursors hold the table: closed first
        st.close_all_sessions().await;
        st.save_connection(cfg, None, None).await.unwrap();
        q("drop table qurry_count.t", "setup").await.unwrap();
    }

    #[tokio::test]
    #[ignore]
    async fn count_rows_pg() {
        count_rows_on(DbKind::Postgres).await;
    }

    #[tokio::test]
    #[ignore]
    async fn count_rows_mysql() {
        count_rows_on(DbKind::Mysql).await;
    }
}
