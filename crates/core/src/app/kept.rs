//! A console tab's results with more rows to load (AppState::more, #239): which one a load-more or a count is for, by its id, and
//! the next rows of one whose cursor a later statement of the console ended, read again on a connection of their own
use super::*;

/// Results with more rows to load kept per console tab (AppState::more): an older one says to run it again
pub(super) const KEPT_RESULTS: usize = 64;

/// Why a console result cut at `limit` rows can't load more (Paging::no_more): it was read whole, not through a cursor or pages
fn not_paged(kind: store::DbKind, limit: usize) -> String {
    match kind {
        store::DbKind::Postgres | store::DbKind::Mysql => "Only a query's rows (SELECT, WITH, VALUES, TABLE) load in pages; this statement would have to run again. Select the rest with a query.".into(),
        store::DbKind::Redis => format!("A Redis reply is read once, up to {limit} entries. Ask for fewer (a range, or SCAN with a pattern) to see the rest."),
        _ => format!("A driver's result is read once, up to {limit} rows. Narrow the query (WHERE, LIMIT … OFFSET) to see the rest."),
    }
}

/// Why a kept result can't be read again on a new connection
pub(super) enum Refusal {
    /// It was read in a transaction in which something had changed (SessionEntry::changed), or the tab is in Manual mode now
    Tx,
    /// The statement itself: reading it again would run something again or lock rows
    Statement(&'static str),
    Other(&'static str),
}

/// Why kept result `k` can't be read again on a new connection: None if it may be. A result read in a transaction may, when
/// nothing changed in it before the result (only reads ran: SessionEntry::changed is still false), since another connection then
/// reads the same data. now = the data source's settings now; manual = the tab is in Manual mode now (a new tab session would read
/// it in a transaction of its own)
pub(super) fn refusal(k: &Kept, now: &ConnectionConfig, manual: bool) -> Option<Refusal> {
    let (m, kind) = (&k.more, now.kind);
    // What a new connection runs before the statement (backend after_connect): it can change what the rows say
    let setup = |c: &ConnectionConfig| (c.options.startup_script.trim().to_string(), c.options.time_zone.as_deref().map(str::trim).unwrap_or_default().to_string(), c.options.isolation.clone());
    Some(if (m.tx && k.changed) || manual {
        Refusal::Tx
    } else if !k.cfg.same_server(now) || k.cfg.database != now.database {
        Refusal::Other("the data source's server or database changed since")
    } else if setup(&k.cfg) != setup(now) {
        Refusal::Other("the data source's startup script, time zone or isolation level changed since")
    } else if m.schema.is_none() {
        Refusal::Other("Qurry couldn't read which schema it ran in")
    // Loading more runs the statement again: only a plain read, which nobody is asked about (Production confirmation, dangerous
    // statements), that takes no row locks
    } else if !crate::guard::is_read(&m.sql, kind) || crate::guard::unsafe_statement(&m.sql, kind).is_some() {
        Refusal::Statement("loading more would run the statement again, but it isn't a plain read")
    } else if crate::guard::locks_rows(&m.sql, kind) {
        Refusal::Statement("loading more would run the statement again, but it locks rows (FOR UPDATE, FOR SHARE, LOCK IN SHARE MODE …)")
    } else if k.changed {
        Refusal::Other("the session was changed since (SET, RESET, USE or a statement that isn't a read), so a new connection wouldn't match")
    } else {
        return None;
    })
}

/// Why a result whose cursor a later statement ended (Kept::ended) isn't read again on a connection of its own: None if it may be
/// (refusal). Running it again on its own keeps its cursor open until it is read
pub(super) fn ended_refused(k: &Kept, now: &ConnectionConfig) -> Option<String> {
    let lead = k.ended.as_deref().unwrap_or(CURSOR_CLOSED);
    let why = match refusal(k, now, false)? {
        Refusal::Tx => "it was read in a transaction in which something had changed, which another connection doesn't see",
        Refusal::Statement(why) | Refusal::Other(why) => why,
    };
    Some(format!("{lead}, and {why}. Run it again on its own to load more rows."))
}

/// How a result's cursor ended when no statement of the console's says it: Commit, Roll back, grid edits or the transaction mode
/// closed it (Kept::ended)
pub(super) const CURSOR_CLOSED: &str = "Its cursor was closed (Commit, Roll back, a Submit or a change of transaction mode)";

/// Kept::ended after `sql` ran in the console: its first word
pub(super) fn ended_by(sql: &str) -> String {
    let s = session::strip_comments_lead(sql);
    let word = s.split(|c: char| !c.is_alphanumeric() && c != '_').next().unwrap_or("").to_uppercase();
    format!("Its cursor ended when the next statement ran ({word})")
}

impl AppState {
    /// Tab `tab`'s kept result: by its id (Paging::result_id), or its latest
    pub(super) fn kept(&self, tab: &str, result: Option<u64>) -> Option<Kept> {
        let all = self.more.lock().unwrap();
        let kept = all.get(tab)?;
        match result {
            Some(id) => kept.iter().find(|k| k.run == id),
            None => kept.last(),
        }
        .cloned()
    }

    /// The tab's results after `sql` ran in its session (run_with_undo): it closed the cursor of the result before it, which is then
    /// read again on a connection of its own (load_ended) or says now why it can't be (Paging::ended); `new`, its own result with more
    /// rows, is kept by its run (Paging::result_id). One cut at `limit` rows that can't load more says why (Paging::no_more)
    pub(super) fn keep(&self, tab: &str, sql: &str, cfg: &ConnectionConfig, limit: usize, new: Option<Kept>, r: &mut AppResult<QueryResult>) {
        let (id, ended) = {
            let mut all = self.more.lock().unwrap();
            let kept = all.entry(tab.to_string()).or_default();
            let ended = kept.iter_mut().find(|k| k.ended.is_none()).map(|k| {
                k.ended = Some(ended_by(sql));
                k.clone()
            });
            let id = new.as_ref().map(|k| k.run);
            if let Some(k) = new {
                kept.push(k);
                if kept.len() > KEPT_RESULTS {
                    kept.remove(0);
                }
            }
            if kept.is_empty() {
                all.remove(tab);
            }
            (id, ended)
        };
        if let Ok(q) = r {
            q.paging.ended = ended.and_then(|k| ended_refused(&k, cfg).map(|why| db::Ended { id: k.run, why }));
            q.paging.result_id = id;
            if id.is_none() && q.truncated {
                q.paging.no_more = Some(not_paged(cfg.kind, limit));
            }
        }
    }

    /// Kept result `run` of tab `tab` read on: its rows read so far (`more`, the session's), or forgotten when none are left
    pub(super) fn read_on(&self, tab: &str, run: u64, more: Option<session::More>) {
        let mut all = self.more.lock().unwrap();
        let Some(kept) = all.get_mut(tab) else { return };
        match more {
            Some(m) => kept.iter_mut().filter(|k| k.run == run).for_each(|k| k.more.fetched = m.fetched),
            None => kept.retain(|k| k.run != run),
        }
        if kept.is_empty() {
            all.remove(tab);
        }
    }

    /// Kept result `run` of tab `tab`: its cursor ended without a statement of the console saying how (CURSOR_CLOSED)
    pub(super) fn end_kept(&self, tab: &str, run: u64) -> Option<Kept> {
        let mut all = self.more.lock().unwrap();
        let k = all.get_mut(tab)?.iter_mut().find(|k| k.run == run)?;
        k.ended.get_or_insert_with(|| CURSOR_CLOSED.into());
        Some(k.clone())
    }

    /// The next rows of result `k`, whose cursor in the tab's session ended (#239: a later statement ran, Commit, Roll back): its
    /// statement again after the rows already read, on a connection of its own for this page, closed after it (so the pool's
    /// connections keep their own schema). Unless that could give rows that don't line up or run something again (ended_refused),
    /// by the rules of a reopen after a reconnect. The console's session, its transaction and the cursor of its newer result stay
    /// as they are; cancel_query stops it
    pub(super) async fn load_ended(&self, tab_id: &str, k: Kept, limit: usize) -> AppResult<QueryResult> {
        // The guard first: nothing reaches the server for a statement it refuses
        self.check_read_only(&k.conn_id, &k.more.sql)?;
        if let Some(why) = ended_refused(&k, &self.source(&k.conn_id)?) {
            return Err(AppError::Msg(why));
        }
        touch(self, &k.conn_id);
        let mut s = with_pool_after(self, &k.conn_id, None, true, |p| async move { Session::open(&p).await }).await?;
        let (r, more) = {
            let _cancel = PageRead::new(self, tab_id, &k.conn_id, s.backend_id());
            s.set_cut(self.console_cut());
            let r = s.reread(&k.more, limit).await;
            let more = match &r {
                Ok(_) => s.more(false).await,
                Err(_) => None,
            };
            (r, more)
        };
        s.discard().await;
        s.abandon();
        match r {
            Ok(q) => {
                self.read_on(tab_id, k.run, more);
                Ok(q)
            }
            Err(e) => Err(AppError::Quoted {
                text: format!("{}, and reading it again on a connection of its own failed ({e}). Run it again on its own to load more rows.", k.ended.as_deref().unwrap_or(CURSOR_CLOSED)),
                log: format!("reading an earlier result again failed: {}", crate::logfile::error_kind(&e)),
            }),
        }
    }
}

/// A load_ended page under way, for cancel_query (AppState::paging) until it ends or is dropped: an id kept after its connection
/// closed could be another session's by then
struct PageRead<'a>(&'a AppState, &'a str);

impl<'a> PageRead<'a> {
    fn new(st: &'a AppState, tab: &'a str, conn: &str, pid: i64) -> Self {
        st.paging.lock().unwrap().insert(tab.to_string(), (conn.to_string(), pid));
        Self(st, tab)
    }
}

impl Drop for PageRead<'_> {
    fn drop(&mut self) {
        self.0.paging.lock().unwrap().remove(self.1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::tests::*;

    /// How a result's cursor ended, and why it then can't be read again (#239)
    #[test]
    fn an_earlier_result_says_why_it_cant_load_more() {
        use crate::store::DbKind::Postgres;
        let src = ConnectionConfig { kind: Postgres, ..silent_source("s", 5432, None) };
        let k = |sql: &str, tx: bool, changed: bool| Kept { conn_id: "s".into(), cfg: src.clone(), run: 0, more: session::More { sql: sql.into(), fetched: 500, tx, schema: Some("public".into()) }, changed, failed: None, ended: Some(ended_by("/* why */ commit;")) };
        assert_eq!(ended_by("-- done\n  commit"), "Its cursor ended when the next statement ran (COMMIT)");
        // Read outside a transaction, or in one where only reads ran before it: read again elsewhere
        assert_eq!(ended_refused(&k("select * from t", false, false), &src), None);
        assert_eq!(ended_refused(&k("select * from t", true, false), &src), None);
        assert_eq!(
            ended_refused(&k("select * from t", true, true), &src).as_deref(),
            Some("Its cursor ended when the next statement ran (COMMIT), and it was read in a transaction in which something had changed, which another connection doesn't see. Run it again on its own to load more rows.")
        );
        let e = ended_refused(&k("select nextval('s'), * from t", false, false), &src).unwrap();
        assert!(e.contains("isn't a plain read") && e.ends_with("Run it again on its own to load more rows."), "{e}");
        let e = ended_refused(&Kept { ended: None, ..k("select * from t", false, true) }, &src).unwrap();
        assert!(e.starts_with(CURSOR_CLOSED) && e.contains("the session was changed since"), "{e}");
        assert!(not_paged(Postgres, 500).starts_with("Only a query's rows"));
    }

    /// A result that isn't the last of a run (#239): a later statement ended its cursor (COMMIT, ROLLBACK, SET, a change, DDL and
    /// MySQL's implicit commit, another SELECT, Commit / Roll back, Manual mode), and its next rows are read on a connection of their
    /// own after the rows shown, counted too, while the console's newer result and transaction stay as they are. Where that could
    /// give other rows (a transaction that changed something before it, a statement that isn't a plain read) the statement that
    /// ended it says why at once (Paging::ended), and so does every load-more: never "No more rows" while rows remain. A result cut
    /// without a cursor (RETURNING, SHOW) says so itself (Paging::no_more). Real servers (MySQL 5.7 too):
    /// QURRY_TEST_PG=127.0.0.1:55433:postgres:postgres QURRY_TEST_MY=127.0.0.1:13306:root:dbtool:shop cargo test -p qurry-core fetch_more_of_an_earlier -- --ignored
    async fn fetch_more_of_an_earlier_result(kind: crate::store::DbKind) {
        let Some(crate::testenv::Server { mut cfg, password }) = crate::testenv::server(kind) else { return };
        (cfg.id, cfg.name) = ("e".into(), "earlier-result".into());
        let dir = tempfile::tempdir().unwrap();
        let st = crate::open_state(Some(dir.path().to_path_buf())).unwrap();
        st.save_connection(cfg, password, None).await.unwrap();
        let q = |s: &str, tab: &str| st.run_query("e".into(), s.into(), Some(500), Some(tab.into()));
        let my = kind == crate::store::DbKind::Mysql;
        q(if my { "create database if not exists fetch_more_earlier" } else { "create schema if not exists fetch_more_earlier" }, "setup").await.unwrap();
        q("drop table if exists fetch_more_earlier.t", "setup").await.unwrap();
        q("drop table if exists fetch_more_earlier.u", "setup").await.unwrap();
        q("create table fetch_more_earlier.t (n int primary key)", "setup").await.unwrap();
        q("create table fetch_more_earlier.u (n int)", "setup").await.unwrap();
        // No WITH RECURSIVE: MySQL 5.7
        let digits = "(select 0 d union all select 1 union all select 2 union all select 3 union all select 4 union all select 5 union all select 6 union all select 7 union all select 8 union all select 9)";
        q(&format!("insert into fetch_more_earlier.t select a.d * 100 + b.d * 10 + c.d + 1 from {digits} a, {digits} b, {digits} c"), "setup").await.unwrap();
        st.close_session("setup".into()).await.unwrap();
        let first = |r: &QueryResult| r.rows[0][0].as_i64().or_else(|| r.rows[0][0].as_str().and_then(|s| s.parse().ok()));
        let big = "select n from t order by n";
        let schema = if my { "use fetch_more_earlier" } else { "set search_path to fetch_more_earlier, public" };
        // Runs the statements in a new tab: the result of `big` (its id) and what the last statement said of it
        let run = |tab: &'static str, stmts: Vec<String>| async move {
            q(schema, tab).await.unwrap();
            let (mut id, mut said) = (None, None);
            for s in &stmts {
                let r = q(s, tab).await.unwrap();
                if s == big {
                    assert!(r.truncated, "{s}");
                    id = r.paging.result_id;
                } else if let Some(e) = r.paging.ended {
                    assert_eq!(Some(e.id), id);
                    said = Some(e.why);
                }
            }
            (id.expect("kept"), said)
        };
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        let set = if my { "set @fetch_more_earlier = 1" } else { "set statement_timeout = 0" };
        let ddl = "create table if not exists fetch_more_earlier.v (n int)";

        // Read again after the rows shown, counted, and on: the tab's next run doesn't touch it
        for (tab, stmts) in [
            ("commit", s(&["begin", big, "commit"])),
            ("rollback", s(&["begin", big, "rollback"])),
            ("set", s(&[big, set])),
            ("update", s(&[big, "update fetch_more_earlier.u set n = 1"])),
            ("ddl", s(&[big, ddl])),
            ("select1", s(&[big, "select 1"])),
            ("open", s(&["begin", big, "select 1"])),
        ] {
            let (id, said) = run(tab, stmts).await;
            assert_eq!(said, None, "{tab}: nothing to say");
            let r = st.fetch_more(tab.into(), Some(id), Some(500)).await.unwrap_or_else(|e| panic!("{tab}: {e}"));
            assert_eq!((r.rows.len(), first(&r), r.truncated), (500, Some(501), true), "{tab}");
            assert_eq!(st.count_rows(tab.into(), None, Some(id)).await.unwrap(), 1000, "{tab}");
        }
        // The open transaction stays open, and a finished result is forgotten
        assert!(st.tx_state("open".into()).await, "the console's transaction is as it was");
        q("rollback", "open").await.unwrap();

        // Two results: each loads its own rows, in any order, the newer one on its cursor
        let (one, _) = run("two", s(&[big])).await;
        let two = q("select n + 5000 from t order by n", "two").await.unwrap().paging.result_id.unwrap();
        assert_eq!(first(&st.fetch_more("two".into(), Some(one), Some(400)).await.unwrap()), Some(501));
        assert_eq!(first(&st.fetch_more("two".into(), Some(two), Some(400)).await.unwrap()), Some(5501));
        let r = st.fetch_more("two".into(), Some(one), Some(600)).await.unwrap();
        assert_eq!((r.rows.len(), first(&r), r.truncated), (100, Some(901), false), "read to its end");
        let e = st.fetch_more("two".into(), Some(one), Some(500)).await.unwrap_err().to_string();
        assert!(e.contains("isn't kept any more"), "a finished result: {e}");
        assert_eq!(first(&st.fetch_more("two".into(), None, Some(400)).await.unwrap()), Some(5901), "the newer one goes on from its cursor");

        // Manual mode: another statement, the Commit button, the Roll back button
        for (tab, end) in [("m1", "select"), ("m2", "commit"), ("m3", "rollback")] {
            st.set_tx_mode("e".into(), tab.into(), true).await.unwrap();
            let (id, _) = run(tab, s(&[big])).await;
            match end {
                "select" => drop(q("select 1", tab).await.unwrap()),
                "commit" => drop(st.commit_tx(tab.into()).await.unwrap()),
                _ => drop(st.rollback_tx(tab.into()).await.unwrap()),
            }
            let r = st.fetch_more(tab.into(), Some(id), Some(500)).await.unwrap_or_else(|e| panic!("{tab}: {e}"));
            assert_eq!(first(&r), Some(501), "{tab}");
            let _ = st.rollback_tx(tab.into()).await;
        }

        // Not read again: a transaction that changed something before it, a statement that isn't a plain read. The statement that
        // ended it says why at once, and so does each load-more and the count
        let sleep = if my { "select n, sleep(0) from t order by n" } else { "select n, pg_sleep(0) from t order by n" };
        for (tab, stmts, why) in [
            ("txw", s(&["begin", "insert into fetch_more_earlier.u values (1)", big, "commit"]), "it was read in a transaction in which something had changed"),
            ("sleep", s(&[sleep, "select 1"]), "isn't a plain read"),
        ] {
            q(schema, tab).await.unwrap();
            let mut id = None;
            let mut said = None;
            for x in &stmts {
                let r = q(x, tab).await.unwrap();
                if r.truncated {
                    id = r.paging.result_id;
                }
                said = r.paging.ended.map(|e| e.why).or(said);
            }
            let said = said.unwrap_or_else(|| panic!("{tab}: said at once"));
            assert!(said.starts_with("Its cursor ended when the next statement ran (") && said.contains(why) && said.ends_with("Run it again on its own to load more rows."), "{tab}: {said}");
            for _ in 0..2 {
                assert_eq!(st.fetch_more(tab.into(), id, Some(500)).await.unwrap_err().to_string(), said, "{tab}");
            }
            assert!(st.count_rows(tab.into(), None, id).await.unwrap_err().to_string().starts_with("Couldn't count the rows: "), "{tab}");
        }

        // Cut without a cursor: no id, and why
        let cut = match my {
            true => "show variables",
            false => "insert into fetch_more_earlier.u select n from fetch_more_earlier.t returning n",
        };
        let r = q(cut, "cut").await.unwrap();
        assert!(r.truncated && r.paging.result_id.is_none(), "{cut}");
        assert!(r.paging.no_more.as_deref().unwrap().starts_with("Only a query's rows"), "{cut}");

        // An unknown result
        let e = st.fetch_more("commit".into(), Some(u64::MAX), Some(500)).await.unwrap_err().to_string();
        assert!(e.contains("isn't kept any more"), "{e}");

        st.close_all_sessions().await;
        q(if my { "drop database fetch_more_earlier" } else { "drop schema fetch_more_earlier cascade" }, "setup").await.unwrap();
    }

    #[tokio::test]
    #[ignore]
    async fn fetch_more_of_an_earlier_result_pg() {
        fetch_more_of_an_earlier_result(crate::store::DbKind::Postgres).await;
    }

    #[tokio::test]
    #[ignore]
    async fn fetch_more_of_an_earlier_result_mysql() {
        fetch_more_of_an_earlier_result(crate::store::DbKind::Mysql).await;
    }
}
