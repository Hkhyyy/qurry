//! A console tab's results with more rows to load (AppState::more, #239): which one a load-more or a count is for, by its id, and
//! the next rows of one whose cursor a later statement of the console ended, read again on a connection of their own
use super::*;

/// Results with more rows to load kept per console tab (AppState::more): an older one says to run it again
pub(super) const KEPT_RESULTS: usize = 64;

/// Why a console result cut at `limit` rows can't load more (Paging::no_more): it was read whole, not through a cursor or pages
fn not_paged(kind: store::DbKind, limit: usize) -> String {
    match kind {
        store::DbKind::Postgres | store::DbKind::Mysql => "only a query's rows (SELECT, WITH, VALUES, TABLE) load in pages. Select the rest with a query. This statement would have to run again.".into(),
        store::DbKind::Redis => format!("a Redis reply is read once, up to {limit} entries. Ask for fewer (a range, or SCAN with a pattern) to see the rest."),
        _ => format!("a driver's result is read once, up to {limit} rows. Narrow the query (WHERE, LIMIT … OFFSET) to see the rest."),
    }
}

/// Why a kept result can't be read again on a new connection: a short reason for the error's one line, and the rest for its Details
pub(super) enum Refusal {
    /// It was read in a transaction in which something had changed (SessionEntry::changed), or the tab is in Manual mode now
    Tx,
    /// The statement itself: reading it again would run something again or lock rows
    Statement(&'static str, &'static str),
    Other(&'static str, &'static str),
    /// Its console's session has state a new connection lacks: the kind of statement that left it (session::session_state)
    Session(String),
}

/// Why a result read in a console whose session has state isn't read elsewhere (Refusal::Session; the count's words too)
pub(super) fn session_has_state(kind: &str) -> String {
    format!("this console's session has a setting a new connection doesn't (it ran {kind})")
}

/// Why kept result `k` can't be read again on a new connection: None if it may be. A result read in a transaction may, when
/// nothing changed in it before the result (only reads ran: SessionEntry::changed is still false), since another connection then
/// reads the same data. now = the data source's settings now; manual = the tab is in Manual mode now (a new tab session would read
/// it in a transaction of its own)
pub(super) fn refusal(k: &Kept, now: &ConnectionConfig, manual: bool) -> Option<Refusal> {
    let (m, kind) = (&k.more, now.kind);
    // What a new connection runs before the statement (backend after_connect): it can change what the rows say
    let setup = |c: &ConnectionConfig| (c.options.startup_script.trim().to_string(), c.options.time_zone.as_deref().map(str::trim).unwrap_or_default().to_string(), c.options.isolation.clone());
    Some(if (m.tx && k.wrote) || manual {
        Refusal::Tx
    } else if k.later {
        Refusal::Other("a later statement changed data", "Its next rows read again wouldn't line up with the ones shown.")
    } else if !k.cfg.same_server(now) || k.cfg.database != now.database {
        Refusal::Other("the server or database changed", "The data source's settings now point to another server or database than the one it ran on.")
    } else if setup(&k.cfg) != setup(now) {
        Refusal::Other("its setup changed", "The data source's startup script, time zone or isolation level changed since it ran.")
    } else if m.schema.is_none() {
        Refusal::Other("Qurry couldn't tell which schema it ran in", "Its next rows would be read in the default schema.")
    // Loading more runs the statement again: only a plain read, which nobody is asked about (Production confirmation, dangerous
    // statements), that takes no row locks
    } else if !crate::guard::is_read(&m.sql, kind) || crate::guard::unsafe_statement(&m.sql, kind).is_some() {
        Refusal::Statement("it isn't a plain read", "Loading more would run the statement again.")
    } else if crate::guard::locks_rows(&m.sql, kind) {
        Refusal::Statement("it locks rows", "Loading more would run the statement again, and it locks rows (FOR UPDATE, FOR SHARE, LOCK IN SHARE MODE …).")
    } else if let Some(kind) = &k.changed {
        Refusal::Session(kind.clone())
    } else {
        return None;
    })
}

/// Why a result whose cursor a later statement ended (Kept::ended) isn't read again on a connection of its own: None if it may be
/// (refusal). Running it again on its own keeps its cursor open until it is read
pub(super) fn ended_refused(k: &Kept, now: &ConnectionConfig) -> Option<String> {
    let lead = k.ended.as_deref().unwrap_or(CURSOR_CLOSED);
    // The reason it can't be read again and what to do first (the error's one line), then how its cursor ended
    let (reason, why) = match refusal(k, now, false)? {
        Refusal::Tx => ("it was read in a transaction that changed data".to_string(), "Another connection doesn't see that transaction's changes.".to_string()),
        Refusal::Statement(reason, why) | Refusal::Other(reason, why) => (reason.to_string(), why.to_string()),
        Refusal::Session(kind) => (format!("the console's session has a setting (it ran {kind})"), "A new connection doesn't have it.".into()),
    };
    Some(format!("{reason}. Run it again on its own to load more rows. {lead}. {why}"))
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

    /// Whether the tab's session `s` can go and its result still load more: it has none, or reopening it on a new session isn't
    /// refused (release_idle; load_more then reopens it as after a reconnect)
    pub(super) async fn reopens(&self, tab: &str, s: &mut Session) -> bool {
        if s.more(false).await.is_none() {
            return true;
        }
        let kept = self.more.lock().unwrap().get(tab).and_then(|v| v.iter().rev().find(|k| k.ended.is_none()).cloned());
        let manual = self.tab_manual.lock().unwrap().get(tab).copied().unwrap_or(false);
        kept.is_some_and(|k| self.check_read_only(&k.conn_id, &k.more.sql).is_ok() && self.source(&k.conn_id).is_ok_and(|now| reopen_refused(&k, &now, manual).is_none()))
    }

    /// The tab's results after `sql` ran in its session (run_with_undo): it closed the cursor of the result before it, which is then
    /// read again on a connection of its own (load_ended) or says now why it can't be (Paging::ended); `new`, its own result with more
    /// rows, is kept by its run (Paging::result_id). One cut at `limit` rows that can't load more says why (Paging::no_more)
    pub(super) fn keep(&self, tab: &str, sql: &str, cfg: &ConnectionConfig, limit: usize, new: Option<Kept>, r: &mut AppResult<QueryResult>) {
        // It changed data (or the session): the earlier results' next rows wouldn't line up with theirs (not COMMIT, ROLLBACK or a
        // schema pick: session::changes_session)
        let later = r.is_ok() && session::changes_session(sql, cfg.kind);
        let (id, ended) = {
            let mut all = self.more.lock().unwrap();
            let kept = all.entry(tab.to_string()).or_default();
            if later {
                kept.iter_mut().for_each(|k| k.later = true);
            }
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
    /// statement again after the rows already read, on a connection of its own, in a read-only transaction, by the rules of a reopen
    /// after a reconnect (ended_refused). Its cursor stays open on that connection for the next pages (AppState::rereads, one per
    /// tab), so the statement runs again once; it is closed when unused for CURSOR_IDLE (housekeeping), when the tab runs again or
    /// closes, or another result of the tab is read again. The console's session, its transaction and its newer result stay as they
    /// are; cancel_query stops it, also while it connects
    pub(super) async fn load_ended(&self, tab_id: &str, k: Kept, limit: usize) -> AppResult<QueryResult> {
        // The guard first: nothing reaches the server for a statement it refuses
        self.check_read_only(&k.conn_id, &k.more.sql)?;
        if let Some(why) = ended_refused(&k, &self.source(&k.conn_id)?) {
            return Err(AppError::Msg(why));
        }
        touch(self, &k.conn_id);
        let page = PageGuard::new(self, tab_id, k.run, &k.conn_id);
        let kept = self.rereads.lock().unwrap().remove(tab_id);
        let (mut s, open) = match kept {
            Some(r) if r.run == k.run && r.conn_id == k.conn_id => (r.session, true),
            other => {
                if let Some(r) = other {
                    close_reread(r.session).await;
                }
                let opened = tokio::select! {
                    s = with_pool_after(self, &k.conn_id, None, true, |p| async move { Session::open(&p).await }) => s?,
                    _ = page.0.stopped() => return Err(AppError::Msg(PAGE_CANCELLED.into())),
                };
                (opened, false)
            }
        };
        page.0.started(s.backend_id());
        if page.0.is_stopped() {
            close_reread(s).await;
            return Err(AppError::Msg(PAGE_CANCELLED.into()));
        }
        s.set_cut(self.console_cut());
        let r = match open {
            true => s.fetch(limit).await,
            false => s.reread(&k.more, limit, true).await,
        };
        let more = match &r {
            Ok(_) => s.more(false).await,
            Err(_) => None,
        };
        drop(page);
        match (&r, &more) {
            (Ok(_), Some(_)) => {
                let old = self.rereads.lock().unwrap().insert(tab_id.to_string(), Reread { run: k.run, conn_id: k.conn_id.clone(), session: s, used: std::time::SystemTime::now() });
                if let Some(o) = old {
                    close_reread(o.session).await;
                }
            }
            _ => close_reread(s).await,
        }
        match r {
            Ok(q) => {
                self.read_on(tab_id, k.run, more);
                Ok(q)
            }
            Err(e) => Err(AppError::Quoted {
                text: format!("reading it again on a connection of its own failed. Run it again on its own to load more rows. {}. The error: {e}", k.ended.as_deref().unwrap_or(CURSOR_CLOSED)),
                log: format!("reading an earlier result again failed: {}", crate::logfile::error_kind(&e)),
            }),
        }
    }

    /// Mark the tab's kept results as read before a change (Kept::later): their next rows read again wouldn't line up
    pub(super) fn changed_after(&self, tab: &str) {
        if let Some(kept) = self.more.lock().unwrap().get_mut(tab) {
            kept.iter_mut().for_each(|k| k.later = true);
        }
    }

    /// Close the connections reading earlier results of tabs `which` picks (by tab and data source)
    pub(super) async fn close_rereads(&self, which: impl Fn(&str, &str) -> bool) {
        let gone: Vec<Reread> = {
            let mut all = self.rereads.lock().unwrap();
            let tabs: Vec<String> = all.iter().filter(|(t, r)| which(t, &r.conn_id)).map(|(t, _)| t.clone()).collect();
            tabs.iter().filter_map(|t| all.remove(t)).collect()
        };
        for r in gone {
            close_reread(r.session).await;
        }
    }

    /// Housekeeping: close the re-read cursors unused for CURSOR_IDLE (they hold a read-only transaction and its snapshot)
    pub(super) async fn close_idle_rereads(&self) {
        let gone: Vec<Reread> = {
            let mut all = self.rereads.lock().unwrap();
            let tabs: Vec<String> = all.iter().filter(|(_, r)| idle_for(r.used, session::CURSOR_IDLE)).map(|(t, _)| t.clone()).collect();
            tabs.iter().filter_map(|t| all.remove(t)).collect()
        };
        for r in gone {
            close_reread(r.session).await;
        }
    }

    /// cancel_query: the tab's re-read pages under way stop (also while they connect). → whether there was one
    pub(super) async fn stop_pages(&self, tab: &str) -> bool {
        let pages: Vec<std::sync::Arc<PageRead>> = self.paging.lock().unwrap().iter().filter(|((t, _), _)| t == tab).map(|(_, p)| p.clone()).collect();
        for p in &pages {
            p.stop();
            let pid = *p.pid.lock().unwrap();
            if let (Some(pid), Some(pool)) = (pid, self.pools.read().await.get(&p.conn_id).cloned()) {
                let _ = dispatch!(pool, b => b.cancel(pid).await);
            }
        }
        !pages.is_empty()
    }
}

/// What a re-read page stopped before it read says
const PAGE_CANCELLED: &str = "Loading more rows was cancelled";

/// A connection reading an earlier result of a tab again (load_ended), with its cursor open for the next pages
pub(super) struct Reread {
    run: u64,
    conn_id: String,
    session: Session,
    /// When its last page was read (close_idle_rereads)
    used: std::time::SystemTime,
}

/// Its cursor and read-only transaction end; the connection goes back to the pool with its own schema (Session::discard)
async fn close_reread(mut s: Session) {
    s.discard().await;
}

/// A load_ended page under way (AppState::paging, by tab and result): cancel_query stops it, while it connects too, and cancels
/// its statement on the server once it has the connection's id
pub(super) struct PageRead {
    conn_id: String,
    pid: std::sync::Mutex<Option<i64>>,
    stopped: std::sync::atomic::AtomicBool,
    stop: tokio::sync::Notify,
}

impl PageRead {
    fn started(&self, pid: i64) {
        *self.pid.lock().unwrap() = Some(pid);
    }
    fn stop(&self) {
        self.stopped.store(true, SeqCst);
        self.stop.notify_one();
    }
    fn is_stopped(&self) -> bool {
        self.stopped.load(SeqCst)
    }
    async fn stopped(&self) {
        if !self.is_stopped() {
            self.stop.notified().await;
        }
    }
}

/// Keeps a PageRead registered until the page ends or is dropped: an id kept after its connection went back could be another
/// session's by then
struct PageGuard<'a>(std::sync::Arc<PageRead>, &'a AppState, (String, u64));

impl<'a> PageGuard<'a> {
    fn new(st: &'a AppState, tab: &str, run: u64, conn: &str) -> Self {
        let p = std::sync::Arc::new(PageRead { conn_id: conn.to_string(), pid: Default::default(), stopped: Default::default(), stop: Default::default() });
        let key = (tab.to_string(), run);
        st.paging.lock().unwrap().insert(key.clone(), p.clone());
        Self(p, st, key)
    }
}

impl Drop for PageGuard<'_> {
    fn drop(&mut self) {
        let mut all = self.1.paging.lock().unwrap();
        if all.get(&self.2).is_some_and(|p| std::sync::Arc::ptr_eq(p, &self.0)) {
            all.remove(&self.2);
        }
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
        let k = |sql: &str, tx: bool, changed: bool| Kept { conn_id: "s".into(), cfg: src.clone(), run: 0, more: session::More { sql: sql.into(), fetched: 500, tx, schema: Some("public".into()) }, changed: changed.then(|| "SET".into()), wrote: changed, failed: None, ended: Some(ended_by("/* why */ commit;")), later: false };
        assert_eq!(ended_by("-- done\n  commit"), "Its cursor ended when the next statement ran (COMMIT)");
        // Read outside a transaction, or in one where only reads ran before it: read again elsewhere
        assert_eq!(ended_refused(&k("select * from t", false, false), &src), None);
        assert_eq!(ended_refused(&k("select * from t", true, false), &src), None);
        assert_eq!(
            ended_refused(&k("select * from t", true, true), &src).as_deref(),
            Some("it was read in a transaction that changed data. Run it again on its own to load more rows. Its cursor ended when the next statement ran (COMMIT). Another connection doesn't see that transaction's changes.")
        );
        let e = ended_refused(&k("select nextval('s'), * from t", false, false), &src).unwrap();
        assert!(e.starts_with("it isn't a plain read. Run it again on its own to load more rows."), "{e}");
        let e = ended_refused(&Kept { ended: None, ..k("select * from t", false, true) }, &src).unwrap();
        assert!(e.starts_with("the console's session has a setting (it ran SET). Run it again on its own") && e.contains(CURSOR_CLOSED), "{e}");
        assert!(not_paged(Postgres, 500).starts_with("only a query's rows"));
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
        let set = if my { "set @fetch_more_earlier = 1" } else { "set timezone = 'UTC'" };
        let ddl = "create table if not exists fetch_more_earlier.v (n int)";

        // Read again after the rows shown, counted, and on: the tab's next run doesn't touch it
        for (tab, stmts) in [
            ("commit", s(&["begin", big, "commit"])),
            ("rollback", s(&["begin", big, "rollback"])),
            ("select1", s(&[big, "select 1"])),
            ("open", s(&["begin", big, "select 1"])),
            // A timeout set for the transaction tunes how it runs, not what it reads (the maintainer's script)
            ("tuned", s(&["begin", if my { "set session max_execution_time = 120000" } else { "set local statement_timeout = '120s'" }, big, "commit"])),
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
            ("txw", s(&["begin", "insert into fetch_more_earlier.u values (1)", big, "commit"]), "it was read in a transaction that changed data"),
            ("sleep", s(&[sleep, "select 1"]), "isn't a plain read"),
            // A later statement changed data or the session (not COMMIT, ROLLBACK or a schema pick): its next rows wouldn't line up
            ("set", s(&[big, set]), "a later statement changed data"),
            ("update", s(&[big, "update fetch_more_earlier.u set n = 1"]), "a later statement changed data"),
            ("ddl", s(&[big, ddl]), "a later statement changed data"),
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
            // #240: the short reason and the action lead, the rest follows
            assert!(said.split(". ").next().is_some_and(|lead| lead.contains(why)) && said.contains("Run it again on its own to load more rows.") && said.contains("Its cursor ended when the next statement ran ("), "{tab}: {said}");
            for _ in 0..2 {
                assert_eq!(st.fetch_more(tab.into(), id, Some(500)).await.unwrap_err().to_string(), said, "{tab}");
            }
            // Counting reads the rows as they are now: a later change doesn't stop it
            let count = st.count_rows(tab.into(), None, id).await;
            match why.starts_with("a later") {
                true => assert!(count.is_ok(), "{tab}: {count:?}"),
                false => assert!(count.unwrap_err().to_string().starts_with("Couldn't count the rows: "), "{tab}"),
            }
        }

        // Cut without a cursor: no id, and why
        let cut = match my {
            true => "show variables",
            false => "insert into fetch_more_earlier.u select n from fetch_more_earlier.t returning n",
        };
        let r = q(cut, "cut").await.unwrap();
        assert!(r.truncated && r.paging.result_id.is_none(), "{cut}");
        assert!(r.paging.no_more.as_deref().unwrap().starts_with("only a query's rows"), "{cut}");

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

    /// A data source on the test server with schema (MySQL: database) `db` and table `t` of 1000 rows (n = 1 … 1000, flag = 0);
    /// `extra` run after (functions, tables). MySQL 5.7 too: no WITH RECURSIVE
    async fn fixture(kind: crate::store::DbKind, db: &str, extra: &[&str]) -> Option<(std::sync::Arc<AppState>, tempfile::TempDir, ConnectionConfig)> {
        let crate::testenv::Server { mut cfg, password } = crate::testenv::server(kind)?;
        (cfg.id, cfg.name) = ("k".into(), "kept-review".into());
        let dir = tempfile::tempdir().unwrap();
        let st = std::sync::Arc::new(crate::open_state(Some(dir.path().to_path_buf())).unwrap());
        st.save_connection(cfg.clone(), password, None).await.unwrap();
        let my = kind == crate::store::DbKind::Mysql;
        let digits = "(select 0 d union all select 1 union all select 2 union all select 3 union all select 4 union all select 5 union all select 6 union all select 7 union all select 8 union all select 9)";
        let setup = [
            if my { format!("drop database if exists {db}") } else { format!("drop schema if exists {db} cascade") },
            if my { format!("create database {db}") } else { format!("create schema {db}") },
            format!("create table {db}.t (n int primary key, flag int not null default 0)"),
            format!("insert into {db}.t (n) select a.d * 100 + b.d * 10 + c.d + 1 from {digits} a, {digits} b, {digits} c"),
        ];
        for x in setup.iter().map(String::as_str).chain(extra.iter().copied()) {
            st.run_query("k".into(), x.replace("{db}", db), None, Some("setup".into())).await.unwrap_or_else(|e| panic!("{x}: {e}"));
        }
        st.close_session("setup".into()).await.unwrap();
        Some((st, dir, cfg))
    }

    /// Runs `stmts` in tab `tab` in schema `db`: the id of the result of the first one with more rows, and what the last one said of it
    async fn run_in(st: &AppState, kind: crate::store::DbKind, db: &str, tab: &str, stmts: &[&str]) -> (u64, Option<String>) {
        let schema = if kind == crate::store::DbKind::Mysql { format!("use {db}") } else { format!("set search_path to {db}, public") };
        st.run_query("k".into(), schema, None, Some(tab.into())).await.unwrap();
        let (mut id, mut said) = (None, None);
        for x in stmts {
            let r = st.run_query("k".into(), x.to_string(), Some(500), Some(tab.into())).await.unwrap_or_else(|e| panic!("{x}: {e}"));
            id = id.or(r.paging.result_id);
            said = r.paging.ended.map(|e| e.why).or(said);
        }
        (id.expect("a result with more rows"), said)
    }

    async fn scalar(st: &AppState, sql: &str) -> i64 {
        let r = st.run_query("k".into(), sql.into(), None, None).await.unwrap();
        r.rows[0][0].as_i64().or_else(|| r.rows[0][0].as_str().and_then(|s| s.parse().ok())).unwrap()
    }

    async fn drop_db(st: &AppState, kind: crate::store::DbKind, db: &str) {
        st.close_all_sessions().await;
        let sql = if kind == crate::store::DbKind::Mysql { format!("drop database {db}") } else { format!("drop schema {db} cascade") };
        st.run_query("k".into(), sql, None, None).await.unwrap();
    }

    /// H1: an earlier result read again runs in a read-only transaction: a function in it that writes (guard can't see inside) is
    /// refused with why, and writes nothing more however much is scrolled.
    /// QURRY_TEST_PG=127.0.0.1:55433:postgres:postgres QURRY_TEST_MY=127.0.0.1:13306:root:dbtool:shop cargo test -p qurry-core reread_ -- --ignored
    async fn reread_is_read_only(kind: crate::store::DbKind) {
        let my = kind == crate::store::DbKind::Mysql;
        let func = match my {
            true => "create function kr_ro.wlog(x int) returns int deterministic modifies sql data begin insert into kr_ro.log values (x); return x; end",
            false => "create function kr_ro.wlog(x int) returns int language plpgsql as $$ begin insert into kr_ro.log values (x); return x; end $$",
        };
        let Some((st, _dir, _)) = fixture(kind, "kr_ro", &["create table kr_ro.log (n int)", func]).await else { return };
        let (id, said) = run_in(&st, kind, "kr_ro", "w", &["select n, wlog(n) as w from t order by n", "select 1"]).await;
        assert_eq!(said, None, "guard takes it for a plain read");
        let before = scalar(&st, "select count(*) from kr_ro.log").await;
        for _ in 0..2 {
            let e = st.fetch_more("w".into(), Some(id), Some(500)).await.unwrap_err().to_string();
            assert!(e.contains(session::REREAD_WROTE), "{e}");
        }
        assert_eq!(scalar(&st, "select count(*) from kr_ro.log").await, before, "nothing written again");
        drop_db(&st, kind, "kr_ro").await;
    }

    #[tokio::test]
    #[ignore]
    async fn reread_is_read_only_pg() {
        reread_is_read_only(crate::store::DbKind::Postgres).await;
    }

    #[tokio::test]
    #[ignore]
    async fn reread_is_read_only_mysql() {
        reread_is_read_only(crate::store::DbKind::Mysql).await;
    }

    /// H2: a transaction that wrote before the result through a function guard takes for a read (deletes every other row) and was
    /// rolled back: the server says it wrote, so the result isn't read again (its next rows would skip and repeat), and its count
    /// isn't taken either. One that only read still is (fetch_more_of_an_earlier_result)
    async fn reread_after_a_tx_that_wrote(kind: crate::store::DbKind) {
        let func = match kind == crate::store::DbKind::Mysql {
            true => "create function kr_tx.drop_evens() returns int deterministic modifies sql data begin delete from kr_tx.t where n % 2 = 0; return 1; end",
            false => "create function kr_tx.drop_evens() returns int language sql as $$ delete from kr_tx.t where n % 2 = 0; select 1 $$",
        };
        let Some((st, _dir, _)) = fixture(kind, "kr_tx", &[func]).await else { return };
        let (id, said) = run_in(&st, kind, "kr_tx", "p", &["begin", "select drop_evens()", "select n from t order by n", "rollback"]).await;
        let said = said.expect("ROLLBACK says why at once");
        assert!(said.contains("it was read in a transaction that changed data"), "{said}");
        assert_eq!(st.fetch_more("p".into(), Some(id), Some(500)).await.unwrap_err().to_string(), said);
        let e = st.count_rows("p".into(), None, Some(id)).await.unwrap_err().to_string();
        assert!(e.contains("it was read in a transaction that changed data"), "{e}");
        drop_db(&st, kind, "kr_tx").await;
    }

    #[tokio::test]
    #[ignore]
    async fn reread_after_a_tx_that_wrote_pg() {
        reread_after_a_tx_that_wrote(crate::store::DbKind::Postgres).await;
    }

    #[tokio::test]
    #[ignore]
    async fn reread_after_a_tx_that_wrote_mysql() {
        reread_after_a_tx_that_wrote(crate::store::DbKind::Mysql).await;
    }

    /// M1: a later statement of the run, or a Submit (Auto mode), changed data: the earlier result's next rows wouldn't line up
    /// (here none would match any more), so it says why rather than end silently
    async fn reread_after_a_later_change(kind: crate::store::DbKind) {
        let Some((st, _dir, _)) = fixture(kind, "kr_later", &[]).await else { return };
        let read = "select n from t where flag = 0 order by n";
        let (id, said) = run_in(&st, kind, "kr_later", "u", &[read, "update t set flag = 1"]).await;
        let said = said.expect("the UPDATE says why at once");
        assert!(said.contains("a later statement changed data"), "{said}");
        assert_eq!(st.fetch_more("u".into(), Some(id), Some(500)).await.unwrap_err().to_string(), said);
        st.run_query("k".into(), "update kr_later.t set flag = 0".into(), None, None).await.unwrap();
        // A Submit in Auto mode, on its own connection
        let (id, said) = run_in(&st, kind, "kr_later", "s", &[read, "select 1"]).await;
        assert_eq!(said, None);
        st.submit_edits("k".into(), Some("s".into()), vec!["update kr_later.t set flag = 1 where n = 1".into()]).await.unwrap();
        let e = st.fetch_more("s".into(), Some(id), Some(500)).await.unwrap_err().to_string();
        assert!(e.contains("a later statement changed data"), "{e}");
        drop_db(&st, kind, "kr_later").await;
    }

    #[tokio::test]
    #[ignore]
    async fn reread_after_a_later_change_pg() {
        reread_after_a_later_change(crate::store::DbKind::Postgres).await;
    }

    #[tokio::test]
    #[ignore]
    async fn reread_after_a_later_change_mysql() {
        reread_after_a_later_change(crate::store::DbKind::Mysql).await;
    }

    /// M2: an earlier result's pages go on on one connection: the statement isn't opened again on a new login for each page. The
    /// data source's startup script counts the logins
    async fn reread_keeps_its_connection(kind: crate::store::DbKind) {
        let my = kind == crate::store::DbKind::Mysql;
        let table = if my { "create table kr_login.logins (n int auto_increment primary key)" } else { "create table kr_login.logins (n serial primary key)" };
        let Some((st, _dir, cfg)) = fixture(kind, "kr_login", &[table]).await else { return };
        let script = if my { "insert into kr_login.logins values ()" } else { "insert into kr_login.logins default values" };
        st.save_connection(ConnectionConfig { options: store::ConnOptions { startup_script: script.into(), ..cfg.options.clone() }, ..cfg.clone() }, None, None).await.unwrap();
        let (id, _) = run_in(&st, kind, "kr_login", "l", &["select n from t order by n", "select 1"]).await;
        let logins = || scalar(&st, "select count(*) from kr_login.logins");
        // A pool without idle connections left from the run: each page that needs a new one logs in
        st.disconnect("k".into()).await.unwrap();
        let before = logins().await;
        let first = |r: &QueryResult| r.rows[0][0].as_i64().or_else(|| r.rows[0][0].as_str().and_then(|s| s.parse().ok()));
        for page in 0..4 {
            let r = st.fetch_more("l".into(), Some(id), Some(100)).await.unwrap();
            assert_eq!(first(&r), Some(501 + page * 100));
        }
        let new = logins().await - before;
        assert!(new <= 1, "{new} logins for 4 pages");
        st.save_connection(cfg, None, None).await.unwrap();
        drop_db(&st, kind, "kr_login").await;
    }

    #[tokio::test]
    #[ignore]
    async fn reread_keeps_its_connection_pg() {
        reread_keeps_its_connection(crate::store::DbKind::Postgres).await;
    }

    #[tokio::test]
    #[ignore]
    async fn reread_keeps_its_connection_mysql() {
        reread_keeps_its_connection(crate::store::DbKind::Mysql).await;
    }

    /// M3: one ■ stops both an earlier result being read again and a statement run in the console meanwhile (PostgreSQL: a read
    /// whose rows after the 500th are slow)
    #[tokio::test]
    #[ignore]
    async fn reread_cancel_stops_the_console_too_pg() {
        let kind = crate::store::DbKind::Postgres;
        let Some((st, _dir, _)) = fixture(kind, "kr_cancel", &[]).await else { return };
        let slow = "select g from generate_series(1, 2000) g where (select count(*) from generate_series(1, case when g > 500 then 3000000 else 1 end)) > 0";
        let (id, _) = run_in(&st, kind, "kr_cancel", "c", &[slow, "select 1"]).await;
        let later = |ms| tokio::time::sleep(std::time::Duration::from_millis(ms));
        let more = tokio::spawn({
            let st = st.clone();
            async move { st.fetch_more("c".into(), Some(id), Some(500)).await }
        });
        later(500).await;
        let run = tokio::spawn({
            let st = st.clone();
            async move { st.run_query("k".into(), "select pg_sleep(8)".into(), None, Some("c".into())).await }
        });
        later(500).await;
        assert!(st.cancel_query("c".into()).await.unwrap());
        let within = |h| tokio::time::timeout(std::time::Duration::from_secs(4), h);
        assert!(within(run).await.expect("the console's statement stopped").unwrap().is_err());
        assert!(within(more).await.expect("the load-more stopped").unwrap().is_err());
        drop_db(&st, kind, "kr_cancel").await;
    }

    /// The maintainer's case (#239 follow-up): one big read on a Production data source in its Manual mode (a read before any change
    /// runs in a read-only transaction of its own), a chain of MATERIALIZED CTEs with comments inside, a join and ORDER BY, over 1500
    /// rows, long values cut. It loads more and counts right after the run, after its cursor sat unused (housekeeping's close), and
    /// after another statement in the console: one that fails, `select 1`, or picking the schema. MySQL 5.7: derived tables
    async fn production_read_loads_more_and_counts(kind: crate::store::DbKind) {
        let my = kind == crate::store::DbKind::Mysql;
        let Some((mut st, _dir, cfg)) = fixture(kind, "kr_prod", &[]).await else { return };
        std::sync::Arc::get_mut(&mut st).unwrap().cut_grids = true;
        st.save_connection(ConnectionConfig { options: store::ConnOptions { confirm_changes: true, ..cfg.options.clone() }, ..cfg.clone() }, None, None).await.unwrap();
        let big = match my {
            true => "select b.n, w.k as `배수` -- 비고; 끝\nfrom (\n  -- 기본 행 (주문)\n  select n, flag from t\n) b\ncross join (\n  /* 두 번; ) */ select 1 as k union all select 2\n) w\norder by b.n, w.k",
            false => "with base as materialized (\n  -- 기본 행; 주문 (취소 제외)\n  select n, flag from t\n), twice as materialized (\n  -- 두 번 /* ) */\n  select 1 as k union all select 2 -- 끝\n)\nselect b.n, w.k as \"배수\" -- 비고\nfrom base b\ncross join twice w\norder by b.n, w.k",
        };
        let first = |r: &QueryResult| r.rows[0][0].as_i64().or_else(|| r.rows[0][0].as_str().and_then(|s| s.parse().ok()));
        let pick = if my { "use kr_prod" } else { "set search_path to kr_prod, public" };
        for (i, after) in ["", "a failing statement", "select 1", "picking the schema", "sitting unused"].into_iter().enumerate() {
            let tab = format!("prod{i}");
            st.set_tx_mode("k".into(), tab.clone(), true).await.unwrap();
            let (id, said) = run_in(&st, kind, "kr_prod", &tab, &[big]).await;
            assert_eq!(said, None, "{after}");
            let q = |sql: &str| st.run_query("k".into(), sql.into(), None, Some(tab.clone()));
            match after {
                "a failing statement" => drop(q("select * from kr_prod.no_such_table").await.unwrap_err()),
                "select 1" => drop(q("select 1").await.unwrap()),
                "picking the schema" => drop(q(pick).await.unwrap()),
                "sitting unused" => {
                    let s = st.sessions.read().await.get(&tab).map(|e| e.session.clone()).unwrap();
                    s.lock().await.close_idle_cursor(std::time::Duration::ZERO).await;
                }
                _ => {}
            }
            assert_eq!(st.count_rows(tab.clone(), None, Some(id)).await.unwrap(), 2000, "{after}: counted");
            let r = st.fetch_more(tab.clone(), Some(id), Some(500)).await.unwrap_or_else(|e| panic!("{after}: {e}"));
            assert_eq!((first(&r), r.truncated), (Some(251), true), "{after}: the next rows");
            assert_eq!(st.count_rows(tab.clone(), None, Some(id)).await.unwrap(), 2000, "{after}: counted after a scroll");
            assert!(!st.tx_state(tab.clone()).await, "{after}: no transaction left open");
        }
        st.save_connection(cfg, None, None).await.unwrap();
        drop_db(&st, kind, "kr_prod").await;
    }

    #[tokio::test]
    #[ignore]
    async fn production_read_loads_more_and_counts_pg() {
        production_read_loads_more_and_counts(crate::store::DbKind::Postgres).await;
    }

    #[tokio::test]
    #[ignore]
    async fn production_read_loads_more_and_counts_mysql() {
        production_read_loads_more_and_counts(crate::store::DbKind::Mysql).await;
    }

    /// What leaves a console's session with a setting a new connection lacks (session::session_state), so its later results aren't
    /// counted or read again elsewhere: SET, RESET, a temporary table, set_config(), a MySQL user variable. And what doesn't:
    /// transaction control (SET TRANSACTION too), SAVEPOINT, switching Manual ↔ Auto, picking the schema, SHOW, EXPLAIN (Analyze,
    /// rolled back), a row change, a failed statement, a Submit in Auto mode and in a transaction, the data source's time zone and
    /// startup script. The count says which kind of statement it was and to count in a new console
    async fn what_leaves_the_session_with_a_setting(kind: crate::store::DbKind) {
        let my = kind == crate::store::DbKind::Mysql;
        let Some((st, _dir, cfg)) = fixture(kind, "kr_ss", &[]).await else { return };
        let script = if my { "set @qurry_app = 'kr'" } else { "set application_name = 'kr'" };
        st.save_connection(ConnectionConfig { options: store::ConnOptions { startup_script: script.into(), time_zone: Some("UTC".into()), ..cfg.options.clone() }, ..cfg.clone() }, None, None).await.unwrap();
        let big = "select n from t order by n";
        let clean: Vec<&[&str]> = match my {
            false => vec![&[], &["begin", "commit"], &["begin", "rollback"], &["begin", "savepoint a", "release savepoint a", "rollback to savepoint a", "commit"], &["begin", "set transaction isolation level repeatable read", "commit"], &["show search_path"], &["explain select * from t"], &["begin", "explain analyze update t set flag = flag", "rollback"], &["update t set flag = 0"], &["selec 1"]],
            true => vec![&[], &["begin", "commit"], &["start transaction read only", "rollback"], &["begin", "savepoint a", "release savepoint a", "commit"], &["set transaction isolation level read committed"], &["show tables"], &["explain select * from t"], &["update t set flag = 0"], &["selec 1"]],
        };
        let set: Vec<(&[&str], &str)> = match my {
            false => vec![(&["set timezone = 'UTC'"], "SET"), (&["create temp table kr_tmp (a int)"], "CREATE"), (&["select set_config('qurry.kr', 'x', false)"], "SELECT"), (&["reset all"], "RESET")],
            true => vec![(&["set @kr = 1"], "SET"), (&["select @kr := 1"], "SELECT"), (&["create temporary table kr_tmp (a int)"], "CREATE")],
        };
        let before = |tab: &str, stmts: &[&str]| {
            let st = &st;
            let (tab, stmts): (String, Vec<String>) = (tab.into(), stmts.iter().map(|x| x.to_string()).collect());
            async move {
                for x in &stmts {
                    let _ = st.run_query("k".into(), x.clone(), Some(500), Some(tab.clone())).await;
                }
            }
        };
        for (i, stmts) in clean.into_iter().enumerate() {
            let tab = format!("c{i}");
            before(&tab, stmts).await;
            let (id, _) = run_in(&st, kind, "kr_ss", &tab, &[big]).await;
            assert_eq!(st.count_rows(tab.clone(), None, Some(id)).await.map_err(|e| e.to_string()), Ok(1000), "{stmts:?}");
        }
        // The transaction mode switched both ways, and Submits in Auto mode and in a transaction
        st.set_tx_mode("k".into(), "m".into(), true).await.unwrap();
        st.submit_edits("k".into(), Some("m".into()), vec!["update kr_ss.t set flag = 1 where n = 1".into()]).await.unwrap();
        st.commit_tx("m".into()).await.unwrap();
        st.set_tx_mode("k".into(), "m".into(), false).await.unwrap();
        st.submit_edits("k".into(), Some("m".into()), vec!["update kr_ss.t set flag = 0 where n = 1".into()]).await.unwrap();
        let (id, _) = run_in(&st, kind, "kr_ss", "m", &[big]).await;
        assert_eq!(st.count_rows("m".into(), None, Some(id)).await.map_err(|e| e.to_string()), Ok(1000), "mode switches and Submits");
        for (i, (stmts, what)) in set.into_iter().enumerate() {
            let tab = format!("s{i}");
            before(&tab, stmts).await;
            let (id, _) = run_in(&st, kind, "kr_ss", &tab, &[big]).await;
            let e = st.count_rows(tab.clone(), None, Some(id)).await.unwrap_err().to_string();
            assert_eq!(e, format!("Couldn't count the rows: this console's session has a setting a new connection doesn't (it ran {what}). Run it in a new console to count its rows"), "{stmts:?}");
            // Its own cursor in the console reads on as before
            let e = st.fetch_more(tab.clone(), Some(id), Some(500)).await;
            assert!(e.is_ok(), "its own cursor still reads: {e:?}");
        }
        st.save_connection(cfg, None, None).await.unwrap();
        drop_db(&st, kind, "kr_ss").await;
    }

    #[tokio::test]
    #[ignore]
    async fn what_leaves_the_session_with_a_setting_pg() {
        what_leaves_the_session_with_a_setting(crate::store::DbKind::Postgres).await;
    }

    #[tokio::test]
    #[ignore]
    async fn what_leaves_the_session_with_a_setting_mysql() {
        what_leaves_the_session_with_a_setting(crate::store::DbKind::Mysql).await;
    }

    /// The maintainer's sequence on a Production console (Manual mode): BEGIN, a big read, COMMIT, a change committed, then Manual →
    /// Auto and a plain big read: it is counted and loads more. Before, the change left the session marked for good
    async fn production_console_counts_after_a_transaction(kind: crate::store::DbKind) {
        let Some((st, _dir, cfg)) = fixture(kind, "kr_seq", &[]).await else { return };
        st.save_connection(ConnectionConfig { options: store::ConnOptions { confirm_changes: true, ..cfg.options.clone() }, ..cfg.clone() }, None, None).await.unwrap();
        st.set_tx_mode("k".into(), "p".into(), true).await.unwrap();
        let big = "with b as materialized (\n  -- 행; 전부\n  select n from t\n)\nselect n from b order by n";
        let big = if kind == crate::store::DbKind::Mysql { "select n -- 행; 전부\nfrom t order by n" } else { big };
        run_in(&st, kind, "kr_seq", "p", &["begin", big, "commit", "update t set flag = 1 where n = 1", "commit"]).await;
        st.set_tx_mode("k".into(), "p".into(), false).await.unwrap();
        let (id, _) = run_in(&st, kind, "kr_seq", "p", &[big]).await;
        assert_eq!(st.count_rows("p".into(), None, Some(id)).await.map_err(|e| e.to_string()), Ok(1000));
        let r = st.fetch_more("p".into(), Some(id), Some(500)).await.unwrap();
        assert_eq!(r.rows.len(), 500);
        st.save_connection(cfg, None, None).await.unwrap();
        drop_db(&st, kind, "kr_seq").await;
    }

    #[tokio::test]
    #[ignore]
    async fn production_console_counts_after_a_transaction_pg() {
        production_console_counts_after_a_transaction(crate::store::DbKind::Postgres).await;
    }

    #[tokio::test]
    #[ignore]
    async fn production_console_counts_after_a_transaction_mysql() {
        production_console_counts_after_a_transaction(crate::store::DbKind::Mysql).await;
    }
}
