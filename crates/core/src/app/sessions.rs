use super::*;

/// Housekeeping's hold on a console's session (SessionEntry::housekept). Dropped before the session's lock is let go
pub(super) struct Housekept(std::sync::Arc<std::sync::atomic::AtomicBool>);

impl Housekept {
    /// Under the session's lock: only a session without a user transaction counts as idle while housekeeping holds it
    pub(super) fn hold(flag: &std::sync::Arc<std::sync::atomic::AtomicBool>, s: &Session) -> Option<Self> {
        (!s.in_tx()).then(|| {
            flag.store(true, SeqCst);
            Self(flag.clone())
        })
    }
}

impl Drop for Housekept {
    fn drop(&mut self) {
        self.0.store(false, SeqCst);
    }
}

/// Whether `d` has passed since `t` by the wall clock: an Instant stops while the Mac sleeps, and sleep is when tunnels die. A
/// clock set back counts as passed (one check too many, never one too few)
pub(crate) fn idle_for(t: std::time::SystemTime, d: std::time::Duration) -> bool {
    t.elapsed().map_or(true, |e| e >= d)
}

/// The run, load-more, Commit or Roll back that had the tab's session while a disconnect closed it (LostTx::busy) ended: only now
/// is it known whether a transaction was open in it. in_tx = the session's, under its lock
pub(super) fn settle_lost(state: &AppState, tab: &str, in_tx: bool) {
    let mut all = state.lost_tx.lock().unwrap();
    match all.get_mut(tab) {
        Some(l) if l.busy && in_tx => l.busy = false,
        Some(l) if l.busy => drop(all.remove(tab)),
        _ => {}
    }
}

/// How long a console's session through a tunnel may sit unused before its next use checks it first (tab_session)
pub(super) const SESSION_IDLE: std::time::Duration = std::time::Duration::from_secs(10);

/// How long that check and the keep-alive ping of a session wait for an answer
pub(super) const SESSION_PING: std::time::Duration = std::time::Duration::from_secs(5);

/// How long a console's session may sit unused before its connection goes back to the pool (release_idle, #268): as long as an
/// unread result keeps its cursor
pub(super) const SESSION_RELEASE: std::time::Duration = session::CURSOR_IDLE;

/// Console sessions unused for SESSION_RELEASE give their connection back (#268: 20 consoles held 20 connections for as long as
/// they were open), when the tab's next statement can't tell: no transaction or cursor open, nothing ran in it that a new
/// connection lacks (SessionEntry::bound) nor did a function leave anything in it (Session::holds_state), and its result with
/// more rows can be reopened (reopen_refused), as after a
/// reconnect. The next statement opens a session again (new_session), in Manual when the tab is, in the schema it had picked (once). A
/// picked schema's connection is closed, not pooled: the pool's connections keep their own
pub(super) async fn release_idle(state: &AppState) {
    let idle: Vec<_> = {
        let all = state.sessions.read().await;
        let unused = all.iter().filter(|(_, e)| !e.bound.load(SeqCst) && idle_for(*e.used.lock().unwrap(), SESSION_RELEASE));
        unused.map(|(t, e)| (t.clone(), e.conn_id.clone(), e.session.clone(), e.housekept.clone(), e.picked.load(SeqCst))).collect()
    };
    for (tab, conn_id, sess, flag, picked) in idle {
        // Busy, or in a transaction: not idle
        let Ok(mut s) = sess.try_lock() else { continue };
        let Some(_held) = Housekept::hold(&flag, &s) else { continue };
        if !matches!(*s, Session::Pg(_) | Session::My(_)) || s.holds_cursor() || !state.reopens(&tab, &mut s).await {
            continue;
        }
        // A function a read called may have left something in it (a setting, a lock, a temporary table) that the text didn't
        // show: asked once, and one that holds anything, or can't say, keeps its connection from now on
        if !matches!(tokio::time::timeout(SESSION_PING, s.holds_state()).await, Ok(false)) {
            if let Some(e) = state.sessions.read().await.get(&tab).filter(|e| std::sync::Arc::ptr_eq(&e.session, &sess)) {
                e.bound.store(true, SeqCst);
            }
            continue;
        }
        let schema = match picked {
            // One that can't be read or set again ("" = no database selected) keeps its connection
            true => match tokio::time::timeout(SESSION_PING, s.schema()).await {
                Ok(Some(schema)) if !schema.is_empty() => Some(schema),
                _ => continue,
            },
            false => None,
        };
        {
            let mut all = state.sessions.write().await;
            // Nobody took it meanwhile: a run clones it under the read lock, so only the map and this hold it
            if !all.get(&tab).is_some_and(|e| std::sync::Arc::ptr_eq(&e.session, &sess) && std::sync::Arc::strong_count(&sess) == 2) {
                continue;
            }
            all.remove(&tab);
            if let Some(schema) = schema {
                state.released.lock().unwrap().insert(tab.clone(), (conn_id.clone(), schema));
            }
        }
        match picked {
            true => s.abandon(),
            false => s.discard().await,
        }
        crate::log!("[qurry] the console session of {tab} on {conn_id} sat unused for {}s; its connection was {}", SESSION_RELEASE.as_secs(), if picked { "closed" } else { "given back to the pool" });
    }
}

/// A console's session, as its next use finds it (tab_session)
pub(super) enum TabSession {
    Open(std::sync::Arc<tokio::sync::Mutex<Session>>, String),
    None,
    /// It didn't answer and was closed; no transaction was open in it. Some(generation) = its tunnel was closed too, so opening
    /// a new one was the call's one retry (with_pool_after)
    Lost(Option<u64>),
}

/// The tab's session for a run, a load-more, a Commit or a Roll back. Through a tunnel, one unused for SESSION_IDLE answers a
/// ping first (within SESSION_PING): after sleep or a network change the tunnel's session may carry nothing while its process
/// runs on, and a statement sent there would wait forever. One that doesn't answer is closed without being sent anything else,
/// and when the tunnel doesn't carry a new connection either, the tunnel and the source's pools go too (drop_dead_tunnel), so
/// the next session opens through a new tunnel. A transaction that was open in it is lost: that is an error
/// (lost_session_error), so the statement meant for it never runs in a new session instead. Unless the tunnel still carries a new
/// connection: then the session is slow, not gone, and it is kept with its transaction (slow_session_error). A session a disconnect
/// closed with a transaction open says so here first (LostTx)
pub(super) async fn tab_session(state: &AppState, tab: &str) -> AppResult<TabSession> {
    // A disconnect closed its session with a transaction open in it: said once, nothing sent (drop_pool_logged)
    if let Some(l) = state.lost_tx.lock().unwrap().remove(tab) {
        return Err(AppError::Msg(l.msg));
    }
    let found = state.sessions.read().await.get(tab).map(|e| {
        let mut used = e.used.lock().unwrap();
        let idle = idle_for(*used, SESSION_IDLE);
        *used = std::time::SystemTime::now();
        (e.session.clone(), e.conn_id.clone(), idle)
    });
    let Some((sess, conn_id, idle)) = found else { return Ok(TabSession::None) };
    if !idle {
        return Ok(TabSession::Open(sess, conn_id));
    }
    let cfg = match state.source(&conn_id) {
        Ok(c) if c.tunneled() => c,
        _ => return Ok(TabSession::Open(sess, conn_id)),
    };
    let base = split_target(&conn_id).0;
    // After the Mac woke or a long idle the tunnel is checked first (settle). When it carries nothing it is closed with the
    // source's sessions, this one too: a transaction open in it is lost and says so (LostTx), else the tab opens a new session
    if settle(state, base).await.is_some() {
        if let Some(l) = state.lost_tx.lock().unwrap().remove(tab) {
            return Err(AppError::Msg(l.msg));
        }
        return Ok(TabSession::None);
    }
    let c = state.connecting(base);
    // The tunnel the session went through (a disconnect counts it up and closes the session)
    let g = c.generation.load(SeqCst);
    // The tunnel was checked here already and carried nothing: it isn't checked again (drop_dead_tunnel)
    let mut tunnel_dead = false;
    let in_tx = {
        // Something runs in it (a load-more, a cancel's wait): it isn't idle
        let Ok(mut s) = sess.try_lock() else { return Ok(TabSession::Open(sess, conn_id)) };
        let slow = match tokio::time::timeout(SESSION_PING, s.check()).await {
            // Any answer counts, an error too (a transaction an error aborted)
            Ok(r) if r.as_ref().err().is_none_or(|e| !is_conn_lost(e)) => {
                drop(s);
                return Ok(TabSession::Open(sess, conn_id));
            }
            Ok(_) => false,
            Err(_) => true,
        };
        // A transaction isn't given up on one slow answer: while the tunnel carries a new connection, the session is slow (the
        // network coming back after sleep, a tunnel busy with a backup), not gone, and it is kept as it is. The check left
        // unanswered is read past by its next use (Session::check)
        if slow && s.in_tx() {
            let port = state.tunnels.read().await.get(base).map(|t| t.local_port);
            if let Some(port) = port {
                if crate::tunnel::answers(port, &cfg, SESSION_PING).await {
                    drop(s);
                    // Checked again on its next use, so a session that never comes back can't take a statement and hang
                    if let Some(e) = state.sessions.read().await.get(tab) {
                        *e.used.lock().unwrap() = std::time::SystemTime::UNIX_EPOCH;
                    }
                    // This error says it already: a mark a disconnect left meanwhile isn't said a second time
                    state.lost_tx.lock().unwrap().remove(tab);
                    return Err(slow_session_error(&cfg));
                }
                tunnel_dead = true;
            }
        }
        s.abandon();
        s.in_tx()
    };
    crate::log!("[qurry] the console session of {tab} on {conn_id} didn't answer within {}s; closing it", SESSION_PING.as_secs());
    if in_tx && let Err(e) = state.audit_tx_end(tab, crate::audit::BY_SERVER).await {
        crate::log!("[qurry] {e}");
    }
    {
        let mut all = state.sessions.write().await;
        if all.get(tab).is_some_and(|e| std::sync::Arc::ptr_eq(&e.session, &sess)) {
            all.remove(tab);
        }
    }
    drop(sess);
    let asked = std::time::Instant::now();
    let closed = {
        let _connecting = c.failed.lock().await;
        if !tunnel_dead {
            drop_dead_tunnel(state, &c, base, &cfg, g, asked).await.is_ok()
        } else {
            // Unless a disconnect closed it meanwhile
            if c.generation.load(SeqCst) == g {
                crate::log!("[qurry] the tunnel of {base} carries nothing any more; closing it (the next connect opens a new one)");
                drop_pool_logged(state, base, crate::audit::BY_SERVER).await;
            }
            true
        }
    };
    if in_tx {
        // The drop above may have marked this tab too; this error says it already
        state.lost_tx.lock().unwrap().remove(tab);
        return Err(lost_session_error(&cfg, closed));
    }
    Ok(TabSession::Lost(closed.then_some(g)))
}

/// The tab's run or load-more ended: its session counts as unused from now, not from when a long statement started (tab_session)
pub(super) async fn used_now(state: &AppState, tab: &str) {
    if let Some(e) = state.sessions.read().await.get(tab) {
        *e.used.lock().unwrap() = std::time::SystemTime::now();
    }
}

pub async fn ensure_session(state: &AppState, id: &str, tab_id: &str) -> AppResult<std::sync::Arc<tokio::sync::Mutex<Session>>> {
    let stale = match tab_session(state, tab_id).await? {
        TabSession::Open(s, c) if c == id => return Ok(s),
        TabSession::Lost(stale) => stale,
        _ => None,
    };
    new_session(state, id, tab_id, stale).await
}

/// A new session for the tab. stale: tab_session closed the tab's dead tunnel already
pub(super) async fn new_session(state: &AppState, id: &str, tab_id: &str, stale: Option<u64>) -> AppResult<std::sync::Arc<tokio::sync::Mutex<Session>>> {
    // If the same tab switched to another DB, clean up and return the previous session
    let old = {
        let mut all = state.sessions.write().await;
        match all.get(tab_id) {
            Some(e) if e.conn_id != id => all.remove(tab_id),
            _ => None,
        }
    };
    if let Some(e) = old {
        e.session.lock().await.discard().await;
    }
    // Opening one runs nothing of the user's: through a tunnel that stopped forwarding, it opens again on a new one
    let mut s = with_pool_after(state, id, stale, true, |p| async move { Session::open(&p).await }).await?;
    // The schema the tab's session had picked before it gave its connection back (release_idle)
    let schema = state.released.lock().unwrap().get(tab_id).filter(|(c, _)| c == id).map(|(_, s)| s.clone());
    // One that is gone (a dropped MySQL database) says so once; the next statement then runs in the default one
    if let Some(schema) = &schema
        && let Err(e) = s.set_schema(schema).await
    {
        state.released.lock().unwrap().remove(tab_id);
        return Err(e);
    }
    // If the tab is Manual, the new session is Manual too (silently becoming Auto after a reconnect would commit the next change right away)
    if state.tab_manual.lock().unwrap().get(tab_id).copied().unwrap_or(false) {
        s.set_manual(true).await?;
    }
    // Another caller for the tab (a run, a load-more reopening its result) may have opened one meanwhile: both use the first one
    let mut all = state.sessions.write().await;
    if let Some(e) = all.get(tab_id).filter(|e| e.conn_id == id) {
        let first = e.session.clone();
        drop(all);
        s.discard().await;
        return Ok(first);
    }
    // Set once: a schema the user picks later is the session's, and a session closed another way (Disconnect) opens in the
    // default one, as it did before release_idle
    if schema.is_some() {
        state.released.lock().unwrap().remove(tab_id);
    }
    let entry = SessionEntry { conn_id: id.to_string(), pid: s.backend_id(), session: std::sync::Arc::new(tokio::sync::Mutex::new(s)), used: std::sync::Mutex::new(std::time::SystemTime::now()), housekept: Default::default(), changed: Default::default(), bound: Default::default(), picked: schema.is_some().into() };
    let arc = entry.session.clone();
    let replaced = all.insert(tab_id.to_string(), entry);
    drop(all);
    if let Some(e) = replaced {
        e.session.lock().await.discard().await;
    }
    Ok(arc)
}

/// A load-more or a read on the tab's session failed: on a lost connection its open transaction ended with it (audited), and the
/// session is dropped (recover)
pub(super) async fn session_failed(state: &AppState, conn_id: &str, tab: &str, in_tx: bool, e: AppError) -> AppError {
    let tx = (in_tx && is_conn_lost(&e)).then_some(crate::audit::BY_SERVER);
    if let Some(w) = tx
        && let Err(le) = state.audit_tx_end(tab, w).await
    {
        crate::log!("[qurry] {le}");
    }
    recover(state, conn_id, Some(tab), tx, e).await
}

/// The whole values of a result's cut cells (QueryResult::cut), read by the table's key: rows = each row's key values as the
/// grid holds them (`key` in order). A key cell that is cut itself (a text key longer than gridCutChars) matches no row and
/// reads as None, as a deleted row does: the grid doesn't send one
#[derive(Debug, Clone, serde::Deserialize)]
pub struct FullValues {
    pub schema: String,
    pub table: String,
    pub key: Vec<String>,
    pub columns: Vec<String>,
    pub rows: Vec<Vec<Option<String>>>,
}

/// Rows per read of whole values (full_values_sql)
const VALUES_CHUNK: usize = 100;

/// One read per VALUES_CHUNK rows: `SELECT 0 AS qurry_i, "col"… FROM "schema"."table" WHERE "k" = '…' UNION ALL SELECT 1, … ORDER BY 1`,
/// qurry_i = the row's place in req.rows. Each key is matched as Submit's UPDATE … WHERE matches it (result_edit::edit_statements),
/// so the index is used and the row read is the row an edit writes
pub(crate) fn full_values_sql(kind: store::DbKind, req: &FullValues) -> AppResult<Vec<String>> {
    let q = |s: &str| crate::sql::quote_ident(kind, s);
    if req.key.is_empty() {
        return Err(AppError::Msg(qurry_shared::result_edit::EDIT_NO_KEY.into()));
    }
    let table = format!("{}.{}", q(&req.schema), q(&req.table));
    let cols: String = req.columns.iter().map(|c| format!(", {}", q(c))).collect();
    let mut reads = Vec::new();
    for (n, chunk) in req.rows.chunks(VALUES_CHUNK).enumerate() {
        let mut parts = Vec::new();
        for (j, values) in chunk.iter().enumerate() {
            if values.len() != req.key.len() {
                return Err(AppError::Msg(format!("A row has {} key values, the key has {} columns", values.len(), req.key.len())));
            }
            let w = req.key.iter().zip(values).map(|(k, v)| match v {
                Some(v) => Ok(format!("{} = {}", q(k), crate::sql::literal(kind, Some(v)))),
                None => Err(AppError::Msg(format!("The row's {k} is NULL: a primary key can't be, so the row can't be found to read its whole values"))),
            });
            let w = w.collect::<AppResult<Vec<_>>>()?.join(" AND ");
            parts.push(format!("SELECT {}{}{cols} FROM {table} WHERE {w}", n * VALUES_CHUNK + j, if j == 0 { " AS qurry_i" } else { "" }));
        }
        reads.push(format!("{}\nORDER BY 1", parts.join("\nUNION ALL ")));
    }
    Ok(reads)
}

/// A console session AppState::close_all_sessions closed: its tab, its data source's name, whether a transaction was rolled back
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClosedSession {
    pub tab_id: String,
    pub name: String,
    pub rolled_back: bool,
}

impl AppState {
    pub async fn cancel_query(&self, tab_id: String) -> AppResult<bool> {
        // A load-more of an earlier result reads on a connection of its own (load_ended): it stops too, with the console's statement
        let paged = self.stop_pages(&tab_id).await;
        let (conn_id, pid) = match self.sessions.read().await.get(&tab_id) {
            Some(e) => (e.conn_id.clone(), e.pid),
            None => return Ok(paged),
        };
        // A cancel opens a connection of its own and asks the server to stop the statement: it may run again. Through a tunnel that
        // carries nothing any more, the timeout closes it (drop_dead_tunnel), which ends the statement waiting there too
        with_pool(self, &conn_id, |p| async move { dispatch!(p, b => b.cancel(pid).await) }).await
    }

    pub async fn close_session(&self, tab_id: String) -> AppResult<()> {
        self.tab_manual.lock().unwrap().remove(&tab_id);
        self.released.lock().unwrap().remove(&tab_id);
        self.lost_tx.lock().unwrap().remove(&tab_id);
        self.more.lock().unwrap().remove(&tab_id);
        self.close_rereads(|t, _| t == tab_id).await;
        let _ = self.cancel_count(tab_id.clone()).await;
        // Cancel a running query first (otherwise the connection and cleanup stay tied up until it ends)
        let busy = self.sessions.read().await.get(&tab_id).is_some_and(|e| e.session.try_lock().is_err());
        if busy {
            let _ = self.cancel_query(tab_id.clone()).await;
        }
        if let Err(e) = self.audit_tx_end(&tab_id, "ROLLBACK (console closed)").await {
            crate::log!("[qurry] {e}");
        }
        let removed = self.sessions.write().await.remove(&tab_id);
        if let Some(e) = removed {
            e.session.lock().await.discard().await;
        }
        Ok(())
    }

    /// Every console session, closed: the GUI's window loaded its page again (a reload after an error), so the tabs that owned them
    /// are gone, and a session left open would keep its transaction and locks. An open transaction is rolled back (audited as
    /// closed); one a running statement holds counts as open. The closed ones in order, with their data source's name
    pub async fn close_all_sessions(&self) -> Vec<ClosedSession> {
        let all: Vec<_> = self.sessions.read().await.iter().map(|(t, e)| (t.clone(), e.conn_id.clone(), e.session.clone(), e.housekept.clone())).collect();
        let mut out = Vec::new();
        for (tab_id, conn_id, session, housekept) in all {
            let rolled_back = session.try_lock().map(|s| s.in_tx()).unwrap_or_else(|_| !housekept.load(SeqCst));
            drop(session);
            let _ = self.close_session(tab_id.clone()).await;
            let name = self.source(&conn_id).map(|c| c.name).unwrap_or(conn_id);
            out.push(ClosedSession { tab_id, name, rolled_back });
        }
        out
    }

    /// The whole values of `req.columns` for each row of `req.rows` (#183), in that order; None for a key no row has (any more). Read in
    /// the tab's session, so in Manual mode its uncommitted changes are what it reads (PgSession::read_values keeps its transaction
    /// and open cursor whatever the read does)
    pub async fn fetch_values(&self, id: String, tab_id: String, req: FullValues) -> AppResult<Vec<Option<Vec<serde_json::Value>>>> {
        let reads = full_values_sql(self.kind_of(&id)?, &req)?;
        let sess = ensure_session(self, &id, &tab_id).await?;
        touch(self, &id);
        let (r, in_tx) = {
            let mut s = sess.lock().await;
            if s.abandoned() {
                return Err(AppError::Msg(SESSION_ABANDONED.into()));
            }
            let in_tx = s.in_tx();
            let mut out = vec![None; req.rows.len()];
            let mut r = Ok(());
            for sql in &reads {
                match s.read_values(sql).await {
                    Ok(q) => {
                        for row in q.rows {
                            if let Some(at) = row.first().and_then(|i| i.as_u64()).and_then(|i| out.get_mut(i as usize)) {
                                at.get_or_insert_with(|| row[1..].to_vec());
                            }
                        }
                    }
                    Err(e) => {
                        r = Err(e);
                        break;
                    }
                }
            }
            settle_lost(self, &tab_id, s.in_tx());
            used_now(self, &tab_id).await;
            (r.map(|_| out), in_tx)
        };
        match r {
            Err(e) => Err(session_failed(self, &id, &tab_id, in_tx, e).await),
            ok => ok,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::tests::*;
    use serde_json::Value;

    /// A console set to Manual while its source can't be reached (a Production console opened then, #106): the session its next
    /// run opens starts in Manual, never in Auto committing at once
    #[tokio::test]
    async fn manual_mode_is_kept_when_the_session_cant_open() {
        let dir = tempfile::tempdir().unwrap();
        let st = AppState::new(Store::new(dir.path().to_path_buf()), crate::secrets::SecretFile::open(dir.path()).unwrap());
        st.store.save(&silent_source("x", 1, None)).unwrap();
        assert!(st.set_tx_mode("x".into(), "t".into(), true).await.is_err());
        assert_eq!(st.tab_manual.lock().unwrap().get("t"), Some(&true));
    }

    fn values_req(table: &str, key: &[&str], columns: &[&str], rows: Vec<Vec<Option<&str>>>) -> FullValues {
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect();
        FullValues { schema: "public".into(), table: table.into(), key: s(key), columns: s(columns), rows: rows.into_iter().map(|r| r.into_iter().map(|v| v.map(String::from)).collect()).collect() }
    }

    /// One read per 100 rows, each row numbered by its place in req.rows, its key matched as Submit's WHERE matches it; a NULL key
    /// value and a table without a key are refused
    #[test]
    fn full_values_reads() {
        use crate::store::DbKind::Postgres;
        let rows = (0..205).map(|i| vec![Some(if i == 1 { "it's" } else { "7" }), Some("x")]).collect();
        let reads = full_values_sql(Postgres, &values_req("Order", &["id", "k"], &["body", "select"], rows)).unwrap();
        assert_eq!(reads.len(), 3);
        assert!(reads[0].starts_with(
            "SELECT 0 AS qurry_i, body, \"select\" FROM public.\"Order\" WHERE id = '7' AND k = 'x'\nUNION ALL SELECT 1, body, \"select\" FROM public.\"Order\" WHERE id = 'it''s' AND k = 'x'\nUNION ALL SELECT 2,"
        ), "{}", reads[0]);
        assert!(reads[0].ends_with("WHERE id = '7' AND k = 'x'\nORDER BY 1") && reads[0].matches("UNION ALL").count() == 99);
        assert!(reads[2].starts_with("SELECT 200 AS qurry_i, ") && reads[2].matches("UNION ALL").count() == 4);
        let e = full_values_sql(Postgres, &values_req("t", &["id"], &["body"], vec![vec![Some("1")], vec![None]])).unwrap_err().to_string();
        assert!(e.contains("id is NULL"), "{e}");
        assert!(full_values_sql(Postgres, &values_req("t", &[], &["body"], vec![vec![]])).is_err());
    }

    /// Whole values by key over 3 reads, aligned with the rows asked (a key no row has → None), a composite key; the pool path
    /// (MCP, export) and a console of an app without cut_grids read whole values whatever gridCutChars is. QURRY_TEST_PG=… cargo test -p qurry-core fetch_values -- --ignored
    #[tokio::test]
    #[ignore]
    async fn fetch_values_by_key() {
        let Some(crate::testenv::Server { cfg, password }) = crate::testenv::pg() else { return };
        let dir = tempfile::tempdir().unwrap();
        let mut st = crate::open_state(Some(dir.path().to_path_buf())).unwrap();
        st.save_connection(ConnectionConfig { id: "d".into(), name: "dev".into(), ..cfg }, password, None).await.unwrap();
        st.store.set_grid_cut_chars(64).unwrap();
        st.cut_grids = true;
        let q = |sql: &str, tab: Option<&str>| st.run_query("d".into(), sql.into(), None, tab.map(String::from));
        for sql in ["drop table if exists qurry_fv", "create table qurry_fv (id int primary key, body text)", "insert into qurry_fv select g, repeat('b' || g || ' ', 40) from generate_series(1, 260) g"] {
            q(sql, None).await.unwrap();
        }
        let body = |i: usize| format!("b{i} ").repeat(40);
        // The pool (MCP's query, export): whole values, nothing flagged
        let pool = q("select body from qurry_fv where id = 1", None).await.unwrap();
        assert_eq!((pool.rows[0][0].clone(), pool.cut.is_empty()), (Value::from(body(1)), true));
        let r = q("select * from qurry_fv order by id", Some("t")).await.unwrap();
        assert_eq!((r.cut.len(), r.rows[0][1].as_str().unwrap().chars().count()), (260, 64));
        let keys: Vec<String> = (1..=250).map(|i| if i == 100 { "999".into() } else { i.to_string() }).collect();
        let req = values_req("qurry_fv", &["id"], &["body", "id"], keys.iter().map(|k| vec![Some(k.as_str())]).collect());
        let got = st.fetch_values("d".into(), "t".into(), req).await.unwrap();
        assert_eq!(got.len(), 250);
        for (i, v) in got.iter().enumerate() {
            match i + 1 {
                100 => assert_eq!(v, &None),
                n => assert_eq!(v, &Some(vec![Value::from(body(n)), Value::from(n)]), "{n}"),
            }
        }
        // Composite key
        for sql in ["drop table if exists qurry_fv2", "create table qurry_fv2 (a int, b text, v text, primary key (a, b))", "insert into qurry_fv2 values (1, 'x', 'one'), (1, 'y', 'two')"] {
            q(sql, None).await.unwrap();
        }
        let req = values_req("qurry_fv2", &["a", "b"], &["v"], vec![vec![Some("1"), Some("y")], vec![Some("2"), Some("x")], vec![Some("1"), Some("x")]]);
        let got = st.fetch_values("d".into(), "t".into(), req).await.unwrap();
        assert_eq!(got, [Some(vec![Value::from("two")]), None, Some(vec![Value::from("one")])]);
        st.close_session("t".into()).await.unwrap();
        // An app whose grids don't handle cut cells (the TUI): its console reads whole values too
        st.cut_grids = false;
        let tui = st.run_query("d".into(), "select body from qurry_fv where id = 1".into(), None, Some("tui".into())).await.unwrap();
        assert_eq!((tui.rows[0][0].clone(), tui.cut.is_empty()), (Value::from(body(1)), true));
        st.close_session("tui".into()).await.unwrap();
        st.run_query("d".into(), "drop table qurry_fv, qurry_fv2".into(), None, None).await.unwrap();
    }

    /// In Manual mode the tab's uncommitted change is what it reads; a read that fails (a column dropped since) leaves the user's
    /// transaction open and the open cursor loading more, in Manual and in Auto (the cursor's own transaction)
    #[tokio::test]
    #[ignore]
    async fn fetch_values_in_the_tabs_transaction() {
        let Some(crate::testenv::Server { cfg, password }) = crate::testenv::pg() else { return };
        let dir = tempfile::tempdir().unwrap();
        let mut st = crate::open_state(Some(dir.path().to_path_buf())).unwrap();
        st.save_connection(ConnectionConfig { id: "d".into(), name: "dev".into(), ..cfg }, password, None).await.unwrap();
        st.store.set_grid_cut_chars(64).unwrap();
        st.cut_grids = true;
        let q = |sql: &str, tab: &str| st.run_query("d".into(), sql.into(), Some(10), Some(tab.into()));
        for sql in ["drop table if exists qurry_fvtx", "create table qurry_fvtx (id int primary key, body text)", "insert into qurry_fvtx select g, repeat('x', 100) from generate_series(1, 30) g"] {
            q(sql, "setup").await.unwrap();
        }
        st.close_session("setup".into()).await.unwrap();
        let read = |tab: &str, col: &str| st.fetch_values("d".into(), tab.into(), values_req("qurry_fvtx", &["id"], &[col], vec![vec![Some("5")]]));
        st.set_tx_mode("d".into(), "m".into(), true).await.unwrap();
        q("update qurry_fvtx set body = repeat('changed ', 20) where id = 5", "m").await.unwrap();
        assert_eq!(read("m", "body").await.unwrap(), [Some(vec![Value::from("changed ".repeat(20))])]);
        assert_eq!(read("other", "body").await.unwrap(), [Some(vec![Value::from("x".repeat(100))])], "not committed");
        for tab in ["m", "auto"] {
            let first = q("select * from qurry_fvtx order by id", tab).await.unwrap();
            assert!(first.truncated && first.cut.len() == 10, "{tab}");
            assert!(read(tab, "no_such_column").await.is_err());
            let more = st.fetch_more(tab.into(), None, Some(10)).await.unwrap();
            assert_eq!(more.rows[0][0], Value::from(11), "{tab}: the cursor goes on");
            assert_eq!(more.cut.len(), 10);
        }
        // The user's transaction is still open, with its change
        let mine = q("select body from qurry_fvtx where id = 5", "m").await.unwrap();
        assert_eq!((mine.in_transaction, mine.rows[0][0].as_str().unwrap().starts_with("changed")), (true, true));
        st.rollback_tx("m".into()).await.unwrap();
        // Auto's cursor holds the table until its session closes
        for t in ["m", "other", "auto"] {
            st.close_session(t.into()).await.unwrap();
        }
        q("drop table qurry_fvtx", "setup").await.unwrap();
        st.close_session("setup".into()).await.unwrap();
    }

    /// Wide rows (#194): 200 rows of 100 KB with Page size 500 come in pages that stop at db::PAGE_BYTES, and loading more goes on
    /// with no row missing or twice to the last; cut at 64, pages of 50 flag their cells (the load-mores too), fetch_values reads
    /// them whole, and a Submit of an edited one writes the whole text. In Manual mode the read sees the tab's change; a read that
    /// fails leaves the transaction open and the pages loading, in Manual and in Auto.
    /// QURRY_TEST_PG=… QURRY_TEST_MY=… cargo test -p qurry-core page_budget -- --ignored
    async fn page_budget_and_whole_values(kind: crate::store::DbKind) {
        let Some(crate::testenv::Server { cfg, password }) = crate::testenv::server(kind) else { return };
        let my = kind == crate::store::DbKind::Mysql;
        let schema = if my { cfg.database.clone() } else { "public".into() };
        let dir = tempfile::tempdir().unwrap();
        let mut st = crate::open_state(Some(dir.path().to_path_buf())).unwrap();
        st.save_connection(ConnectionConfig { id: "d".into(), name: "dev".into(), ..cfg }, password, None).await.unwrap();
        st.cut_grids = true;
        st.store.set_grid_cut_chars(0).unwrap();
        let q = |sql: &str, limit: usize, tab: &str| st.run_query("d".into(), sql.into(), Some(limit), Some(tab.into()));
        let fill = match my {
            true => "insert into qurry_budget select n, repeat(md5(n), 3200) from (select a.d * 100 + b.d * 10 + c.d + 1 n from \
                     (select 0 d union all select 1 union all select 2) a, \
                     (select 0 d union all select 1 union all select 2 union all select 3 union all select 4 union all select 5 union all select 6 union all select 7 union all select 8 union all select 9) b, \
                     (select 0 d union all select 1 union all select 2 union all select 3 union all select 4 union all select 5 union all select 6 union all select 7 union all select 8 union all select 9) c) x where n <= 200",
            false => "insert into qurry_budget select g, repeat(md5(g::text), 3200) from generate_series(1, 200) g",
        };
        for sql in ["drop table if exists qurry_budget", if my { "create table qurry_budget (id int primary key, body longtext)" } else { "create table qurry_budget (id int primary key, body text)" }, fill] {
            q(sql, 10, "setup").await.unwrap();
        }
        st.close_session("setup".into()).await.unwrap();
        let id = |v: &Value| v.as_i64().unwrap();
        let sql = "select id, body from qurry_budget order by id";
        let r = q(sql, 500, "t").await.unwrap();
        assert!(r.truncated && r.rows.len() < 200, "{} rows", r.rows.len());
        let (mut ids, mut more, mut pages): (Vec<i64>, bool, usize) = (r.rows.iter().map(|x| id(&x[0])).collect(), true, 1);
        while more {
            let m = st.fetch_more("t".into(), None, Some(500)).await.unwrap();
            ids.extend(m.rows.iter().map(|x| id(&x[0])));
            (more, pages) = (m.truncated, pages + 1);
            // A reconnect after a page that stopped early: the next one reopens after the rows read
            if pages == 2 {
                st.disconnect("d".into()).await.unwrap();
            }
        }
        assert_eq!(ids, (1..=200).collect::<Vec<_>>(), "in {pages} pages");
        assert!(pages >= 4, "{pages} pages of at most 4 MB");
        st.close_session("t".into()).await.unwrap();

        // Cut at 64: every body cell flagged, on the first page and on a load-more
        st.store.set_grid_cut_chars(64).unwrap();
        let pool = &st;
        let body = move |i: usize| async move { pool.run_query("d".into(), format!("select body from qurry_budget where id = {i}"), None, None).await.unwrap().rows[0][0].clone() };
        let (b3, b60) = (body(3).await, body(60).await);
        assert_eq!(b3.as_str().unwrap().len(), 102_400, "the pool reads whole values");
        let mcp = st.run_read_only("d".into(), "select body from qurry_budget where id = 3".into(), 500).await.unwrap();
        assert_eq!((&mcp.rows[0][0], mcp.cut.is_empty()), (&b3, true), "MCP query reads whole values");
        let c = q(sql, 50, "c").await.unwrap();
        assert_eq!((c.rows.len(), c.truncated, c.cut.clone()), (50, true, (0..50).map(|r| [r, 1]).collect::<Vec<_>>()));
        assert_eq!(c.rows[2][1].as_str().unwrap(), &b3.as_str().unwrap()[..64]);
        let c2 = st.fetch_more("c".into(), None, Some(50)).await.unwrap();
        assert_eq!((id(&c2.rows[0][0]), c2.cut.len()), (51, 50));
        let values = |keys: &[&str], col: &str| FullValues { schema: schema.clone(), table: "qurry_budget".into(), key: vec!["id".into()], columns: vec![col.into()], rows: keys.iter().map(|k| vec![Some(k.to_string())]).collect() };
        let got = st.fetch_values("d".into(), "c".into(), values(&["3", "60", "999"], "body")).await.unwrap();
        assert_eq!(got, [Some(vec![b3.clone()]), Some(vec![b60]), None]);
        // The grid's Submit of the edited whole value (result_edit writes it so)
        let edited = format!("{}!", b3.as_str().unwrap());
        let update = format!("UPDATE {}.qurry_budget SET body = {} WHERE id = 3", crate::sql::quote_ident(kind, &schema), crate::sql::literal(kind, Some(&edited)));
        assert_eq!(st.submit_edits("d".into(), Some("c".into()), vec![update]).await.unwrap().rows, 1);
        assert_eq!(body(3).await, Value::from(edited));
        st.close_session("c".into()).await.unwrap();

        // Manual: the tab's own change is what it reads; a read that fails leaves its transaction and its pages going (Auto too)
        st.set_tx_mode("d".into(), "m".into(), true).await.unwrap();
        q("update qurry_budget set body = 'changed' where id = 5", 10, "m").await.unwrap();
        let read = |tab: &str, col: &str| st.fetch_values("d".into(), tab.into(), values(&["5"], col));
        assert_eq!(read("m", "body").await.unwrap(), [Some(vec![Value::from("changed")])]);
        assert_eq!(read("other", "body").await.unwrap()[0].as_ref().unwrap()[0].as_str().unwrap().len(), 102_400, "not committed");
        for tab in ["m", "auto"] {
            let first = q(sql, 4, tab).await.unwrap();
            assert!(first.truncated && first.cut.len() == 4, "{tab}");
            assert!(read(tab, "no_such_column").await.is_err());
            let more = st.fetch_more(tab.into(), None, Some(4)).await.unwrap();
            assert_eq!(id(&more.rows[0][0]), 5, "{tab}: the pages go on");
            assert_eq!(more.cut.len(), if tab == "m" { 3 } else { 4 }, "{tab}");
        }
        let mine = q("select body from qurry_budget where id = 5", 10, "m").await.unwrap();
        assert_eq!((mine.in_transaction, mine.rows[0][0].clone()), (true, Value::from("changed")));
        st.rollback_tx("m".into()).await.unwrap();
        for t in ["m", "other", "auto"] {
            st.close_session(t.into()).await.unwrap();
        }
        q("drop table qurry_budget", 10, "setup").await.unwrap();
        st.close_session("setup".into()).await.unwrap();
    }

    #[tokio::test]
    #[ignore]
    async fn page_budget_pg() {
        page_budget_and_whole_values(crate::store::DbKind::Postgres).await;
    }

    #[tokio::test]
    #[ignore]
    async fn page_budget_mysql() {
        page_budget_and_whole_values(crate::store::DbKind::Mysql).await;
    }

    /// PostgreSQL values with no decoder in db::pg_value read as the server prints them (#242): arrays (a NULL and quoted elements,
    /// empty, two dimensions, lower bounds, of numbers, texts, uuids, byteas, enums and composites), interval, ranges, composite,
    /// enum, a domain over an array, tsvector, bit, money, network and geometric types, timetz, and NaN / ±Infinity of float4,
    /// float8 and numeric. Against the text the simple protocol gives (what psql shows): a console result and a table tab
    /// (cut and whole), the pool, MCP's query. A long one is cut and read whole on demand; a grid edit's UPDATE is
    /// taken; an SQL INSERT export runs back into an equal table, and CSV, JSON and Excel exports write the text. An anonymous
    /// record, a record[] and pg_stats' anyarray too. A change's RETURNING can't be read through the server's text: PostgreSQL's
    /// own types are asked for, a type made later shows as its name and the result says so; a value the server can't take back
    /// leaves the open transaction as it was.
    /// QURRY_TEST_PG=… cargo test -p qurry-core pg_text_values -- --ignored
    #[tokio::test]
    #[ignore]
    async fn pg_text_values() {
        use crate::transfer::{Dest, ExportSpec, Format};
        use sqlx::Row;
        let Some(crate::testenv::Server { cfg, password }) = crate::testenv::pg() else { return };
        let opts = sqlx::postgres::PgConnectOptions::new().host(&cfg.host).port(cfg.port).username(&cfg.user).database(&cfg.database);
        let raw = sqlx::postgres::PgPoolOptions::new().max_connections(1).connect_with(match &password {
            Some(p) => opts.password(p),
            None => opts,
        });
        let raw = raw.await.unwrap();
        // What psql shows: every value in the text format
        let shown = |sql: &str| {
            let (raw, sql) = (raw.clone(), sql.to_string());
            async move {
                let rows = sqlx::raw_sql(&sql).fetch_all(&raw).await.unwrap();
                rows.iter().map(|r| (0..r.len()).map(|i| r.try_get_raw(i).unwrap().as_str().ok().map(String::from)).collect()).collect::<Vec<Vec<Option<String>>>>()
            }
        };
        let text = |r: &QueryResult| -> Vec<Vec<Option<String>>> {
            let cell = |v: &Value| match v {
                Value::Null => None,
                Value::String(s) => Some(s.clone()),
                v => Some(v.to_string()),
            };
            r.rows.iter().map(|row| row.iter().map(cell).collect()).collect()
        };
        sqlx::raw_sql(
            r#"drop table if exists qurry_pt, qurry_pt_back;
            drop domain if exists qurry_pt_tags;
            drop type if exists qurry_pt_mood, qurry_pt_pair;
            create type qurry_pt_mood as enum ('sad', 'ok');
            create type qurry_pt_pair as (a int, b text);
            create domain qurry_pt_tags as text[];
            create table qurry_pt (
                id int primary key, ia int[], ta text[], na numeric[], md int[], ea int[], lb int[], ua uuid[], ba bytea[], boa bool[], fa float8[],
                iv interval, iva interval[], f4 real, f8 double precision, nu numeric, r int4range, tsr tsrange, comp qurry_pt_pair,
                compa qurry_pt_pair[], mood qurry_pt_mood, moods qurry_pt_mood[], tags qurry_pt_tags, tsv tsvector, tq tsquery, b bit(4),
                vb varbit, m money, ip inet, net cidr, mac macaddr, x xml, pt point, bx box, pth path, poly polygon, cir circle, ln line,
                ls lseg, ttz timetz, jp jsonpath, rc regclass, lsn pg_lsn, long int[]
            );
            insert into qurry_pt values (
                1, '{1,2,3}', array['a b', null, 'q"x', '', 'NULL', 'c,d', 'back\slash', 'plain'], '{1.50,NaN,-0.001}', '{{1,2},{3,4}}', '{}', '[2:3]={7,8}',
                '{6f1e0f7e-2f0b-4d6e-9d0a-0e5d3f1c2b3a}', array['\x00ff'::bytea, null], '{t,f,NULL}', '{0.5,NaN,-Infinity}',
                '1 day 02:00:00', '{"1 year 2 mons","-00:00:01.5"}', 'NaN', 'NaN', 'NaN', '[1,5)', '[2024-01-02 03:04:05,)', '(1,"a b")',
                array['(1,"a b")'::qurry_pt_pair, null, '(,)'], 'ok', '{sad,ok}', '{"x y",z}', 'a fat cat', 'fat & cat', B'1010',
                B'101', 12.5, '10.1.2.3', '10.0.0.0/8', '08:00:2b:01:02:03', '<a>1</a>', '(1,2)', '((0,0),(1,1))', '[(0,0),(1,1)]', '((0,0),(1,0),(1,1))',
                '<(0,0),2>', '{1,-1,0}', '[(0,0),(1,1)]', '01:02:03+09', '$.a[*]', 'pg_class', '16/B374D848', array(select generate_series(1, 400))
            );
            insert into qurry_pt (id) values (2);
            insert into qurry_pt (id, f4, f8, ia) values (3, 'Infinity', '-Infinity', '{NULL}'), (4, '-Infinity', 0.25, '{{{1},{2}}}');
            create index qurry_pt_expr on qurry_pt ((id + 1));
            analyze qurry_pt;
            drop table if exists qurry_pt_st;
            create table qurry_pt_st (a int, b int);
            insert into qurry_pt_st select g % 3, g % 5 from generate_series(1, 100) g;
            create statistics qurry_pt_mcv (mcv) on a, b from qurry_pt_st;
            create statistics qurry_pt_nd (ndistinct) on a, b from qurry_pt_st;
            analyze qurry_pt_st"#,
        )
        .execute(&raw)
        .await
        .unwrap();
        let all = "select * from qurry_pt order by id";
        let want = shown(all).await;
        // The oracle says what the issue expects
        let col = |name: &str| ["id", "ia", "ta", "na", "md", "ea", "lb"].iter().position(|c| *c == name).unwrap();
        assert_eq!(want[0][col("ia")].as_deref(), Some("{1,2,3}"));
        assert_eq!(want[0][col("ta")].as_deref(), Some(r#"{"a b",NULL,"q\"x","","NULL","c,d","back\\slash",plain}"#));
        assert_eq!((want[0][col("md")].as_deref(), want[0][col("ea")].as_deref(), want[0][col("lb")].as_deref()), (Some("{{1,2},{3,4}}"), Some("{}"), Some("[2:3]={7,8}")));

        let dir = tempfile::tempdir().unwrap();
        let mut st = crate::open_state(Some(dir.path().to_path_buf())).unwrap();
        st.save_connection(ConnectionConfig { id: "d".into(), name: "dev".into(), ..cfg }, password, None).await.unwrap();
        st.cut_grids = true;
        // A console result and a table tab (the same read): the server writes the text, cut at 4096 or whole
        for (cut, tab) in [(4096, "cut"), (0, "whole")] {
            st.store.set_grid_cut_chars(cut).unwrap();
            let r = st.run_query("d".into(), all.into(), None, Some(tab.into())).await.unwrap();
            assert_eq!(text(&r), want, "{tab}");
            assert!(r.cut.is_empty(), "{tab}");
            let names: Vec<&str> = r.columns.iter().map(|c| c.type_name.as_str()).collect();
            assert_eq!(names[1..3], ["INT4[]", "TEXT[]"], "the column types are the statement's");
            // NaN and ±Infinity are those words, never NULL; a finite float stays a number, float4 as the server rounds it
            let at = |name: &str| r.columns.iter().position(|c| c.name == name).unwrap();
            assert_eq!((&r.rows[0][at("f4")], &r.rows[0][at("f8")], &r.rows[0][at("nu")]), (&Value::from("NaN"), &Value::from("NaN"), &Value::from("NaN")), "{tab}");
            assert_eq!((&r.rows[2][at("f4")], &r.rows[2][at("f8")]), (&Value::from("Infinity"), &Value::from("-Infinity")), "{tab}");
            assert_eq!((&r.rows[3][at("f4")], &r.rows[3][at("f8")]), (&Value::from("-Infinity"), &Value::from(0.25)), "{tab}");
            assert_eq!(r.warning, None, "{tab}");
            // A change's RETURNING (no cursor, no wrap): the composite and the enum array aren't PostgreSQL's own types
            let back = st.run_query("d".into(), "update qurry_pt set id = id where id = 1 returning *".into(), None, Some(tab.into())).await.unwrap();
            let mut named = want[0].clone();
            for (c, ty) in [("comp", "qurry_pt_pair"), ("compa", "qurry_pt_pair[]"), ("moods", "qurry_pt_mood[]")] {
                named[at(c)] = Some(format!("<{ty}>"));
            }
            assert_eq!(text(&back), [named], "{tab}: RETURNING");
            let said = back.warning.unwrap();
            assert!(said.starts_with("Values of qurry_pt_mood[], qurry_pt_pair, qurry_pt_pair[] show as the type's name"), "{said}");
            st.close_session(tab.into()).await.unwrap();
        }
        // The pool and MCP's query (a read-only transaction)
        assert_eq!(text(&st.run_query("d".into(), all.into(), None, None).await.unwrap()), want, "pool");
        let mcp = st.run_read_only("d".into(), all.into(), 500).await.unwrap();
        assert_eq!(text(&mcp), want, "MCP");
        assert!(serde_json::from_str::<Value>(&serde_json::to_string(&mcp.rows).unwrap()).is_ok());

        // An anonymous record, a record[] and an anyarray, which the server takes back only by their parts
        let odd = "select row(1, 'a b', null::int, 'lit'), array[row(1, 'x'), null, row(2, null)], histogram_bounds, row(array[row(1, 2)], '{}'::int[]) \
                   from pg_stats where tablename = 'qurry_pt' and attname = 'id'";
        let want_odd = shown(odd).await;
        assert_eq!(want_odd[0][2].as_deref(), Some("{1,2,3,4}"));
        for (cut, tab) in [(4096, Some("cut")), (0, Some("whole")), (0, None)] {
            st.store.set_grid_cut_chars(cut).unwrap();
            assert_eq!(text(&st.run_query("d".into(), odd.into(), None, tab.map(String::from)).await.unwrap()), want_odd, "{tab:?}");
        }
        assert_eq!(text(&st.run_read_only("d".into(), odd.into(), 500).await.unwrap()), want_odd, "MCP");
        // PostgreSQL 14: multiranges, numeric's infinities
        if sqlx::query_scalar::<_, i32>("select current_setting('server_version_num')::int").fetch_one(&raw).await.unwrap() >= 140000 {
            let newer = "select '{[1,3),[5,8)}'::int4multirange, array['{[1,3)}'::int4multirange], 'Infinity'::numeric, '-Infinity'::numeric, '{Infinity,NaN}'::numeric[]";
            assert_eq!(shown(newer).await[0][0].as_deref(), Some("{[1,3),[5,8)}"));
            assert_eq!(text(&st.run_query("d".into(), newer.into(), None, Some("cut".into())).await.unwrap()), shown(newer).await, "cut");
            assert_eq!(text(&st.run_query("d".into(), newer.into(), None, None).await.unwrap()), shown(newer).await, "pool");
        }
        let rounded = st.run_query("d".into(), "select 0.1::real, 1e20::real, 'NaN'::real, array[3.14::real]".into(), None, None).await.unwrap();
        assert_eq!(rounded.rows[0], [Value::from(0.1), Value::from(1e20), Value::from("NaN"), Value::from("{3.14}")]);
        // Copy as IN List of the real: a list the column's values are found with (bare, 0.1 is a double no real equals)
        let list = qurry_shared::extract::in_list(&[vec![rounded.rows[0][0].clone()]], &[rounded.columns[0].type_name.clone()], crate::store::DbKind::Postgres, Default::default()).0;
        let found = st.run_query("d".into(), format!("select count(*) from (select 0.1::real f) t where f in {list}"), None, None).await.unwrap();
        assert_eq!((list.as_str(), &found.rows[0][0]), ("('0.1')", &Value::from(1)));
        for t in ["cut", "whole"] {
            st.close_session(t.into()).await.unwrap();
        }

        // Cut at 16: the long values are flagged and read whole on demand, the short ones are whole
        st.store.set_grid_cut_chars(16).unwrap();
        let r = st.run_query("d".into(), "select id, ia, long, ta, iv from qurry_pt order by id".into(), None, Some("c".into())).await.unwrap();
        assert_eq!(r.cut, [[0, 2], [0, 3]]);
        assert_eq!(r.rows[0], [Value::from(1), Value::from("{1,2,3}"), Value::from("{1,2,3,4,5,6,7,8"), Value::from(r#"{"a b",NULL,"q\""#), Value::from("1 day 02:00:00")]);
        assert_eq!(r.rows[1][1..], [Value::Null, Value::Null, Value::Null, Value::Null]);
        let whole = st.fetch_values("d".into(), "c".into(), values_req("qurry_pt", &["id"], &["long", "ta"], vec![vec![Some("1")]])).await.unwrap();
        let (long, ta) = (r.columns.len() + 38, 2);
        assert_eq!(whole, [Some(vec![Value::from(want[0][long].clone().unwrap()), Value::from(want[0][ta].clone().unwrap())])]);

        // A grid edit writes the text back as a literal (result_edit): the server takes it for each type
        let lit = |v: &str| crate::sql::literal(crate::store::DbKind::Postgres, Some(v));
        let names: Vec<String> = sqlx::query_scalar("select attname::text from pg_attribute where attrelid = 'qurry_pt'::regclass and attnum > 1 order by attnum").fetch_all(&raw).await.unwrap();
        let sets: Vec<String> = names.iter().zip(&want[0][1..]).map(|(n, v)| format!("{n} = {}", lit(v.as_deref().unwrap()))).collect();
        let update = format!("UPDATE public.qurry_pt SET {} WHERE id = 2", sets.join(", "));
        assert_eq!(st.submit_edits("d".into(), Some("c".into()), vec![update]).await.unwrap().rows, 1);
        let edited = shown("select * from qurry_pt where id = 2").await;
        assert_eq!(edited[0][1..], want[0][1..]);
        st.close_session("c".into()).await.unwrap();

        // SQL INSERT export, run back: the same rows. CSV, JSON and Excel write the text
        let rows_text = "select t::text from qurry_pt t order by id";
        let before = shown(rows_text).await;
        let file = |name: &str| dir.path().join(name);
        let export = |f: Format, name: &'static str, to: Option<(String, String)>| st.export("d".into(), all.into(), ExportSpec::new(f, Dest::File(file(name)), to), name.into());
        assert_eq!(export(Format::Sql, "pt.sql", Some(("public".into(), "qurry_pt_back".into()))).await.unwrap().rows, 4);
        sqlx::raw_sql("create table qurry_pt_back (like qurry_pt)").execute(&raw).await.unwrap();
        sqlx::raw_sql(&std::fs::read_to_string(file("pt.sql")).unwrap()).execute(&raw).await.unwrap();
        let back: Vec<Vec<Option<String>>> = sqlx::raw_sql("select t::text from qurry_pt_back t order by id").fetch_all(&raw).await.unwrap().iter().map(|r| vec![r.try_get_raw(0).unwrap().as_str().ok().map(String::from)]).collect();
        assert_eq!(back, before);
        export(Format::Csv, "pt.csv", None).await.unwrap();
        let csv = std::fs::read_to_string(file("pt.csv")).unwrap();
        assert!(csv.contains(r#""{1,2,3}","{""a b"",NULL,"#) && csv.contains(",1 day 02:00:00,") && csv.contains(",NaN,NaN,NaN,") && !csv.contains("<INT"), "{csv}");
        export(Format::Json, "pt.json", None).await.unwrap();
        let json: Value = serde_json::from_str(&std::fs::read_to_string(file("pt.json")).unwrap()).unwrap();
        assert_eq!((&json[0]["ia"], &json[0]["iv"], &json[0]["f4"], &json[2]["f8"], &json[3]["iv"]), (&Value::from("{1,2,3}"), &Value::from("1 day 02:00:00"), &Value::from("NaN"), &Value::from("-Infinity"), &Value::Null));
        export(Format::Xlsx, "pt.xlsx", None).await.unwrap();
        let (_, _, mut sheet) = crate::transfer::read_file(&file("pt.xlsx")).unwrap();
        let first = sheet.next().unwrap().unwrap().0;
        assert_eq!(first[1..3], want[0][1..3]);

        // A catalog row holding a pg_node_tree reads as any value does where the server writes it. Sent back (a RETURNING, #259):
        // a pg_node_tree goes as text and a pg_mcv_list as a bytea (their output is those types'), a catalog's row by its fields,
        // and a record[]'s lower bounds are kept. A type the server refuses (pg_ndistinct) stays a placeholder, the result says
        // why, the other types of the page are read, and the open transaction with its change goes on
        st.store.set_grid_cut_chars(0).unwrap();
        st.set_tx_mode("d".into(), "m".into(), true).await.unwrap();
        let q = |sql: &str| st.run_query("d".into(), sql.into(), None, Some("m".into()));
        let index_row = "select i from pg_index i where indexrelid = 'qurry_pt_expr'::regclass";
        assert_eq!(text(&q(index_row).await.unwrap()), shown(index_row).await);
        let catalog = "(select row(indexprs) from pg_index where indexrelid = 'qurry_pt_expr'::regclass), (select i from pg_index i where indexrelid = 'qurry_pt_expr'::regclass), \
                       (select d.stxdmcv from pg_statistic_ext_data d join pg_statistic_ext e on e.oid = d.stxoid where e.stxname = 'qurry_pt_mcv'), \
                       array_fill(row(1, 'a b')::record, array[2], array[0]), array_fill(row(1)::record, array[2, 1], array[0, 5]), row(array_fill(row(1, 'x')::record, array[1], array[-3]), 2), \
                       '1 day'::interval";
        let back = q(&format!("update qurry_pt set iv = '3 days' where id = 4 returning {catalog}")).await.unwrap();
        assert_eq!((text(&back), back.warning), (shown(&format!("select {catalog}")).await, None));
        let refused = q("update qurry_pt set iv = '3 days' where id = 4 returning (select row(d.stxdndistinct) from pg_statistic_ext_data d join pg_statistic_ext e on e.oid = d.stxoid where e.stxname = 'qurry_pt_nd'), '1 day'::interval").await.unwrap();
        assert_eq!(refused.rows[0], [Value::from("<RECORD>"), Value::from("1 day")]);
        let said = refused.warning.unwrap();
        assert!(said.starts_with("Some values couldn't be read as text and show as their type's name:") && said.contains("pg_ndistinct"), "{said}");
        let mine = q("select iv from qurry_pt where id = 4").await.unwrap();
        assert_eq!((mine.in_transaction, &mine.rows[0][0]), (true, &Value::from("3 days")));
        st.rollback_tx("m".into()).await.unwrap();
        st.close_session("m".into()).await.unwrap();
        sqlx::raw_sql("drop table qurry_pt, qurry_pt_back, qurry_pt_st; drop domain qurry_pt_tags; drop type qurry_pt_mood, qurry_pt_pair").execute(&raw).await.unwrap();
    }

    /// Reading a value never runs code of whoever made its type (#242 review): a domain's receive function runs its CHECK
    /// constraints, so a value of a domain array or of a composite with a domain field is never sent back to the server as a
    /// parameter. The domain's CHECK here counts its calls (a row, and an advisory lock where the transaction is read-only):
    /// none on any read path — a grid cut and whole, the pool, an export, the whole value of a cut cell, MCP's query and CSV
    /// export — while each shows the text; a RETURNING shows the type's name. QURRY_TEST_PG=… cargo test -p qurry-core pg_text_runs_no_user_code -- --ignored
    #[tokio::test]
    #[ignore]
    async fn pg_text_runs_no_user_code() {
        use crate::transfer::{Dest, ExportSpec, Format};
        let Some(crate::testenv::Server { cfg, password }) = crate::testenv::pg() else { return };
        let opts = sqlx::postgres::PgConnectOptions::new().host(&cfg.host).port(cfg.port).username(&cfg.user).database(&cfg.database);
        let raw = sqlx::postgres::PgPoolOptions::new().max_connections(1).connect_with(match &password {
            Some(p) => opts.password(p),
            None => opts,
        });
        let raw = raw.await.unwrap();
        sqlx::raw_sql(
            r#"drop schema if exists qurry_ev cascade;
            create schema qurry_ev;
            create table qurry_ev.calls (n int);
            create function qurry_ev.chk(int) returns bool language plpgsql as $$
            begin
                perform pg_catalog.pg_advisory_lock_shared(4242, $1);
                insert into qurry_ev.calls values ($1);
                return true;
            end $$;
            create domain qurry_ev.d as int check (qurry_ev.chk(value));
            create type qurry_ev.pair as (a qurry_ev.d, b text);
            create table qurry_ev.t (id int primary key, ds qurry_ev.d[], p qurry_ev.pair, long qurry_ev.d[]);
            insert into qurry_ev.t values (1, '{1,2,3}', '(5,x)', array(select generate_series(1, 100))), (2, '{4}', '(6,y)', '{7}');
            truncate qurry_ev.calls;
            select pg_catalog.pg_advisory_unlock_all()"#,
        )
        .execute(&raw)
        .await
        .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let mut st = crate::open_state(Some(dir.path().to_path_buf())).unwrap();
        st.save_connection(ConnectionConfig { id: "d".into(), name: "dev".into(), ..cfg }, password, None).await.unwrap();
        st.cut_grids = true;
        // How often the CHECK ran since the last count: its rows, and the locks its sessions still hold (closed here)
        let calls = || async {
            let n: i64 = sqlx::query_scalar("select (select count(*) from qurry_ev.calls) + (select count(*) from pg_locks where locktype = 'advisory' and classid = 4242)").fetch_one(&raw).await.unwrap();
            st.disconnect("d".into()).await.unwrap();
            sqlx::raw_sql("truncate qurry_ev.calls").execute(&raw).await.unwrap();
            n
        };
        let all = "select * from qurry_ev.t order by id";
        let long: String = format!("{{{}}}", (1..=100).map(|i| i.to_string()).collect::<Vec<_>>().join(","));
        let first = [Value::from(1), Value::from("{1,2,3}"), Value::from("(5,x)"), Value::from(long.as_str())];
        let mut ran: Vec<(&str, i64)> = Vec::new();
        let mut wrong: Vec<(&str, Vec<Value>)> = Vec::new();
        let mut seen = |path: &'static str, row: Vec<Value>, n: i64| {
            ran.push((path, n));
            if row != first {
                wrong.push((path, row));
            }
        };

        for (cut, path) in [(4096, "grid, cut"), (0, "grid, whole")] {
            st.store.set_grid_cut_chars(cut).unwrap();
            let r = st.run_query("d".into(), all.into(), None, Some("t".into())).await.unwrap();
            st.close_session("t".into()).await.unwrap();
            seen(path, r.rows[0].clone(), calls().await);
        }
        let r = st.run_query("d".into(), all.into(), None, None).await.unwrap();
        seen("pool", r.rows[0].clone(), calls().await);
        let mcp = st.run_read_only("d".into(), all.into(), 100).await.unwrap();
        seen("MCP query", mcp.rows[0].clone(), calls().await);

        // Exports: the first row as the CSV has it
        let line = "1,\"{1,2,3}\",\"(5,x)\",\"".to_string() + &long + "\"";
        let csv_row = |path: &std::path::Path| {
            let csv = std::fs::read_to_string(path).unwrap();
            if csv.lines().nth(1) == Some(line.as_str()) { first.to_vec() } else { vec![Value::from(csv)] }
        };
        let file = dir.path().join("ev.csv");
        st.export("d".into(), all.into(), ExportSpec::new(Format::Csv, Dest::File(file.clone()), None), "j".into()).await.unwrap();
        seen("export", csv_row(&file), calls().await);
        let file = dir.path().join("ev_mcp.csv");
        st.export_csv_read_only("d".into(), all.into(), file.clone()).await.unwrap();
        seen("MCP export_csv", csv_row(&file), calls().await);

        // The whole value of a cell cut in the grid
        st.store.set_grid_cut_chars(16).unwrap();
        let r = st.run_query("d".into(), all.into(), None, Some("c".into())).await.unwrap();
        assert_eq!(r.cut, [[0, 3]]);
        let n = calls().await;
        let whole = st.fetch_values("d".into(), "c".into(), FullValues { schema: "qurry_ev".into(), ..values_req("t", &["id"], &["long", "ds", "p"], vec![vec![Some("1")]]) }).await;
        st.close_session("c".into()).await.unwrap();
        let whole = whole.unwrap().remove(0).unwrap();
        seen("fetch_values", vec![first[0].clone(), whole[1].clone(), whole[2].clone(), whole[0].clone()], n + calls().await);

        assert_eq!(ran, [("grid, cut", 0), ("grid, whole", 0), ("pool", 0), ("MCP query", 0), ("export", 0), ("MCP export_csv", 0), ("fetch_values", 0)], "calls of the domain's CHECK");
        assert_eq!(wrong, [], "each path shows the server's text");

        // A RETURNING isn't read through the server's text, and these types are never sent back: their names, said once
        let back = st.run_query("d".into(), "update qurry_ev.t set id = id where id = 1 returning ds, p, id".into(), None, Some("r".into())).await.unwrap();
        st.close_session("r".into()).await.unwrap();
        assert_eq!(back.rows[0], [Value::from("<qurry_ev.d[]>"), Value::from("<qurry_ev.pair>"), Value::from(1)]);
        assert!(back.warning.unwrap().starts_with("Values of qurry_ev.d[], qurry_ev.pair show as the type's name"));
        assert_eq!(calls().await, 0);
        sqlx::raw_sql("drop schema qurry_ev cascade").execute(&raw).await.unwrap();
    }

    /// Auto-disconnect: close pools and sessions after the idle time. keep-alive keeps the session alive.
    #[tokio::test]
    #[ignore]
    async fn housekeeping_keepalive_and_auto_disconnect() {
        let dir = std::env::temp_dir().join(format!("dbtool-hk-{}", uuid::Uuid::new_v4()));
        let state = AppState::new(Store::new(dir.clone()), crate::secrets::SecretFile::open(&dir).unwrap());
        let Some(crate::testenv::Server { mut cfg, .. }) = crate::testenv::pg() else { return };
        cfg.id = "hk".into();
        cfg.options.keep_alive_secs = Some(1);
        cfg.options.auto_disconnect_secs = Some(2);
        state.store.save(&cfg).unwrap();
        let sess = ensure_session(&state, "hk", "tab1").await.unwrap();
        drop(sess);
        tokio::time::sleep(std::time::Duration::from_millis(1100)).await;
        assert!(housekeeping(&state).await.is_empty(), "not idle long enough yet");
        assert!(state.last_ping.lock().unwrap().contains_key("hk"), "keep-alive ran");
        tokio::time::sleep(std::time::Duration::from_millis(1100)).await;
        assert_eq!(housekeeping(&state).await, vec![("hk".to_string(), format!("Disconnected (idle): {}", cfg.name))]);
        assert!(state.pools.read().await.is_empty() && state.sessions.read().await.is_empty());
        let _ = std::fs::remove_dir_all(dir);
    }

    /// The GUI's page loaded again (#181): every console session closes, the open transaction is rolled back (its row isn't
    /// there, its lock is gone) and said, a session without one is closed too
    #[tokio::test]
    #[ignore]
    async fn close_all_sessions_rolls_back_open_transactions() {
        let Some(crate::testenv::Server { cfg, password }) = crate::testenv::pg() else { return };
        let dir = tempfile::tempdir().unwrap();
        let st = crate::open_state(Some(dir.path().to_path_buf())).unwrap();
        st.save_connection(ConnectionConfig { id: "d".into(), name: "dev".into(), ..cfg }, password, None).await.unwrap();
        let q = |sql: &str, tab: &str| st.run_query("d".into(), sql.into(), None, Some(tab.into()));
        q("create table if not exists qurry_close_all (a int primary key)", "setup").await.unwrap();
        q("truncate qurry_close_all", "setup").await.unwrap();
        st.close_session("setup".into()).await.unwrap();
        st.set_tx_mode("d".into(), "open".into(), true).await.unwrap();
        assert!(q("insert into qurry_close_all values (1)", "open").await.unwrap().in_transaction);
        q("select 1", "plain").await.unwrap();
        let mut closed = st.close_all_sessions().await;
        closed.sort_by(|a, b| a.tab_id.cmp(&b.tab_id));
        assert_eq!(
            closed,
            [ClosedSession { tab_id: "open".into(), name: "dev".into(), rolled_back: true }, ClosedSession { tab_id: "plain".into(), name: "dev".into(), rolled_back: false }]
        );
        assert!(st.sessions.read().await.is_empty());
        assert!(st.close_all_sessions().await.is_empty());
        // Rolled back: no row, and the key isn't locked (this would wait on the lock otherwise)
        let r = tokio::time::timeout(std::time::Duration::from_secs(5), q("insert into qurry_close_all values (1) returning a", "after")).await.expect("not locked").unwrap();
        assert_eq!(r.rows.len(), 1);
        q("drop table qurry_close_all", "after").await.unwrap();
        st.close_session("after".into()).await.unwrap();
    }

    /// A console's session that only housekeeping holds (no user transaction open in it) isn't busy: closing its source loses
    /// nothing (in_use), and the console isn't told a transaction was lost (close_all). One with a transaction open still counts,
    /// whoever holds it. QURRY_TEST_PG=… cargo test -p qurry-core a_session_only_housekeeping_holds -- --ignored
    #[tokio::test]
    #[ignore]
    async fn a_session_only_housekeeping_holds_is_idle() {
        let Some(server) = crate::testenv::pg() else { return };
        let dir = tempfile::tempdir().unwrap();
        let st = crate::open_state(Some(dir.path().to_path_buf())).unwrap();
        let mut c = server.cfg.clone();
        c.id = String::new();
        let id = st.save_connection(c, server.password.clone(), None).await.unwrap().id;
        st.run_query(id.clone(), "select 1".into(), None, Some("idle".into())).await.unwrap();
        async fn entry(st: &AppState, tab: &str) -> (std::sync::Arc<tokio::sync::Mutex<Session>>, std::sync::Arc<std::sync::atomic::AtomicBool>) {
            let all = st.sessions.read().await;
            let e = all.get(tab).unwrap();
            (e.session.clone(), e.housekept.clone())
        }
        let (s, flag) = entry(&st, "idle").await;
        {
            let g = s.lock().await;
            let _held = Housekept::hold(&flag, &g).expect("no transaction open");
            assert!(!in_use(&st, &id).await, "housekeeping's hold");
            drop_pool_logged(&st, &id, crate::audit::BY_SERVER).await;
        }
        assert!(!st.lost_tx.lock().unwrap().contains_key("idle"), "not told a transaction was lost");
        st.run_query(id.clone(), "select 1".into(), None, Some("idle".into())).await.expect("runs in a new session");
        // A user's run holds it: busy, and whether a transaction was open is known when it ends
        let (s, flag) = entry(&st, "idle").await;
        {
            let _g = s.lock().await;
            assert!(!flag.load(SeqCst) && in_use(&st, &id).await);
        }
        // A transaction open: busy whoever holds it, and lost when it goes
        st.run_query(id.clone(), "begin".into(), None, Some("tx".into())).await.unwrap();
        let (s, flag) = entry(&st, "tx").await;
        {
            let g = s.lock().await;
            assert!(Housekept::hold(&flag, &g).is_none(), "housekeeping never counts it idle");
            assert!(in_use(&st, &id).await);
            drop_pool_logged(&st, &id, crate::audit::BY_SERVER).await;
        }
        let e = st.run_query(id.clone(), "select 1".into(), None, Some("tx".into())).await.expect_err("lost").to_string();
        assert!(e.contains("The transaction is lost"), "{e}");
        st.disconnect(id).await.unwrap();
    }

    /// `n` rows of (id, t) as one INSERT (PostgreSQL 12 and MySQL 5.7 take it)
    fn rows_sql(table: &str, n: usize) -> String {
        format!("insert into {table} (id, t) values {}", (1..=n).map(|i| format!("({i}, 'x')")).collect::<Vec<_>>().join(", "))
    }

    /// #267: in Manual mode a plain read before the first change holds nothing on the server once it is read or sat unused (it
    /// was `idle in transaction` with its snapshot and table lock until Commit, on any source that isn't Production): no pending
    /// transaction, an ALTER TABLE doesn't wait, and its next rows still load. A typed BEGIN keeps its reads in the transaction;
    /// a change opens it; on MySQL a read after LOCK TABLES or SET TRANSACTION opens it as before
    async fn manual_read_holds_nothing(kind: crate::store::DbKind) {
        let Some(crate::testenv::Server { cfg, password }) = crate::testenv::server(kind) else { return };
        let my = kind == crate::store::DbKind::Mysql;
        let dir = tempfile::tempdir().unwrap();
        let st = crate::open_state(Some(dir.path().to_path_buf())).unwrap();
        st.save_connection(ConnectionConfig { id: "d".into(), name: "dev".into(), ..cfg }, password, None).await.unwrap();
        let q = |sql: &str, tab: &str| st.run_query("d".into(), sql.into(), None, Some(tab.into()));
        if my {
            for sql in crate::testenv::MY_SEE_TX {
                st.run_query("d".into(), sql.into(), None, None).await.unwrap();
            }
        }
        for sql in ["drop table if exists qurry_manual_read", "create table qurry_manual_read (id int primary key, t varchar(20))", &rows_sql("qurry_manual_read", 600)] {
            q(sql, "setup").await.unwrap();
        }
        st.close_session("setup".into()).await.unwrap();
        st.set_tx_mode("d".into(), "m".into(), true).await.unwrap();
        let read = "select * from qurry_manual_read order by id";
        let r = q(read, "m").await.unwrap();
        assert!(r.truncated && !r.in_transaction && !st.tx_state("m".into()).await, "a read leaves nothing pending");
        let pid = st.sessions.read().await.get("m").unwrap().pid;
        // What the server holds for the console: a transaction (its snapshot), told apart from a later one, or no row
        let held_sql = match my {
            true => crate::testenv::my_open_tx(pid),
            false => format!("select xact_start::text from pg_stat_activity where pid = {pid} and (state like 'idle in transaction%' or backend_xmin is not null)"),
        };
        let held = async || st.run_query("d".into(), held_sql.clone(), None, None).await.unwrap().rows;
        // PostgreSQL's cursor is open for a minute, as in Auto; then housekeeping closes it with its transaction
        let idle = async || {
            st.sessions.read().await.get("m").unwrap().session.lock().await.age_cursor(session::CURSOR_IDLE + std::time::Duration::from_secs(1));
            housekeeping(&st).await;
        };
        idle().await;
        assert!(held().await.is_empty(), "no transaction, no snapshot");
        // An ALTER TABLE gets its lock at once
        q(if my { "set session lock_wait_timeout = 3" } else { "set lock_timeout = '3s'" }, "ddl").await.unwrap();
        q("alter table qurry_manual_read add column c int", "ddl").await.expect("the read holds no lock on the table");
        assert_eq!(st.fetch_more("m".into(), None, Some(500)).await.unwrap().rows.len(), 100, "its next rows load");
        // BEGIN first: the reads share the transaction, which stays open
        q("begin", "m").await.unwrap();
        let r = q(read, "m").await.unwrap();
        assert!(r.in_transaction && st.tx_state("m".into()).await);
        let opened = held().await;
        assert_eq!(opened.len(), 1, "the user's transaction is open");
        idle().await;
        assert_eq!(held().await, opened, "the transaction the user opened is kept");
        st.rollback_tx("m".into()).await.unwrap();
        assert!(q("update qurry_manual_read set t = 'y' where id = 1", "m").await.unwrap().in_transaction, "a change opens it");
        st.rollback_tx("m".into()).await.unwrap();
        if !my {
            // A SELECT that only calls a function (which may set something for the transaction) opens it, as a change does
            q("create or replace function qurry_local_tenant() returns int language plpgsql as $$ begin perform set_config('app.tenant', '42', true); return 1; end $$", "ddl").await.unwrap();
            assert!(q("select qurry_local_tenant()", "m").await.unwrap().in_transaction, "a function's SELECT opens it");
            assert_eq!(q("select current_setting('app.tenant', true)", "m").await.unwrap().rows[0][0], Value::from("42"), "what it set for the transaction is there");
            st.rollback_tx("m".into()).await.unwrap();
            q("drop function qurry_local_tenant", "ddl").await.unwrap();
        }
        if my {
            // FLUSH TABLES … WITH READ LOCK takes table locks as LOCK TABLES does, which START TRANSACTION would release
            q("flush tables qurry_manual_read with read lock", "m").await.unwrap();
            assert!(q("select count(*) from qurry_manual_read", "m").await.unwrap().in_transaction);
            q("set session lock_wait_timeout = 1", "w").await.unwrap();
            assert!(q("insert into qurry_manual_read values (9999, 'x')", "w").await.is_err(), "still locked");
            q("unlock tables", "m").await.unwrap();
            st.rollback_tx("m".into()).await.unwrap();
            // START TRANSACTION would release the table lock: the read opens the user's transaction, as autocommit=0 does
            q("lock tables qurry_manual_read write", "m").await.unwrap();
            assert!(q("select count(*) from qurry_manual_read", "m").await.unwrap().in_transaction);
            q("set session lock_wait_timeout = 1", "w").await.unwrap();
            assert!(q("select count(*) from qurry_manual_read", "w").await.is_err(), "still locked");
            q("unlock tables", "m").await.unwrap();
            st.rollback_tx("m".into()).await.unwrap();
            assert!(!q("select count(*) from qurry_manual_read", "m").await.unwrap().in_transaction);
            // The next transaction's level isn't used up by a read's own
            q("set transaction isolation level serializable", "m").await.unwrap();
            assert!(q("select count(*) from qurry_manual_read", "m").await.unwrap().in_transaction);
            st.rollback_tx("m".into()).await.unwrap();
        }
        for t in ["m", "ddl", "w"] {
            st.close_session(t.into()).await.unwrap();
        }
        st.run_query("d".into(), "drop table qurry_manual_read".into(), None, None).await.unwrap();
    }

    /// QURRY_TEST_PG=… cargo test -p qurry-core manual_read_holds_nothing -- --ignored
    #[tokio::test]
    #[ignore]
    async fn manual_read_holds_nothing_pg() {
        manual_read_holds_nothing(crate::store::DbKind::Postgres).await;
    }

    #[tokio::test]
    #[ignore]
    async fn manual_read_holds_nothing_mysql() {
        manual_read_holds_nothing(crate::store::DbKind::Mysql).await;
    }

    /// MySQL 5.7 doesn't instrument user locks by default, so a console there keeps its connection (MySession::holds_state): the
    /// test server's are turned on
    async fn see_user_locks(st: &AppState, kind: crate::store::DbKind) {
        if kind == crate::store::DbKind::Mysql {
            let on = "update performance_schema.setup_instruments set enabled = 'YES' where name = 'wait/lock/metadata/sql/mdl'";
            st.run_query("d".into(), on.into(), None, None).await.unwrap();
        }
    }

    /// #268: consoles left unused give their connection back (each held one until its tab closed), and the tab can't tell: its
    /// result loads its next rows, its picked schema and Manual mode are there again. A console with a transaction open, or in
    /// which anything but reads ran (a SET, a change), keeps its connection
    async fn idle_consoles_give_their_connection_back(kind: crate::store::DbKind) {
        let Some(crate::testenv::Server { cfg, password }) = crate::testenv::server(kind) else { return };
        let my = kind == crate::store::DbKind::Mysql;
        let dir = tempfile::tempdir().unwrap();
        let st = crate::open_state(Some(dir.path().to_path_buf())).unwrap();
        st.save_connection(ConnectionConfig { id: "d".into(), name: "dev".into(), ..cfg }, password, None).await.unwrap();
        see_user_locks(&st, kind).await;
        let q = |sql: &str, tab: &str| st.run_query("d".into(), sql.into(), None, Some(tab.into()));
        // A table by its bare name in another schema (MySQL: database), which only a console that picked it finds
        let other = "qurry_idle_other";
        let (make, pick) = match my {
            true => (format!("create database if not exists {other}"), format!("use {other}")),
            false => (format!("create schema if not exists {other}"), format!("set search_path to {other}, public")),
        };
        for sql in [
            "drop table if exists qurry_idle",
            "create table qurry_idle (id int primary key, t varchar(20))",
            &rows_sql("qurry_idle", 600),
            &make,
            &format!("drop table if exists {other}.only_here"),
            &format!("create table {other}.only_here (id int primary key)"),
        ] {
            q(sql, "setup").await.unwrap();
        }
        st.close_session("setup".into()).await.unwrap();
        let read = "select * from qurry_idle order by id";
        let readers: Vec<String> = (0..10).map(|i| format!("r{i}")).collect();
        for t in &readers {
            assert!(q(read, t).await.unwrap().truncated);
        }
        // A read first: MySQL answers a DATABASE() prepared before the USE with the database it was prepared in
        assert!(q(read, "pick").await.unwrap().truncated);
        q(&pick, "pick").await.unwrap();
        q("select count(*) from only_here", "pick").await.unwrap();
        st.set_tx_mode("d".into(), "manual".into(), true).await.unwrap();
        q("select 1", "manual").await.unwrap();
        q("begin", "tx").await.unwrap();
        q(if my { "set session wait_timeout = 7000" } else { "set statement_timeout = '7s'" }, "set").await.unwrap();
        q("update qurry_idle set t = 'y' where id = 1", "wrote").await.unwrap();
        let ids = async |tabs: &[&str]| -> Vec<i64> {
            let all = st.sessions.read().await;
            tabs.iter().map(|t| all.get(*t).unwrap().pid).collect()
        };
        let picked_pid = ids(&["pick"]).await[0];
        let kept = ids(&["tx", "set", "wrote"]).await;
        assert_eq!(st.sessions.read().await.len(), 15);
        housekeeping(&st).await;
        assert_eq!(st.sessions.read().await.len(), 15, "used a moment ago: all stay");
        // A minute later
        let long = session::CURSOR_IDLE + std::time::Duration::from_secs(1);
        for e in st.sessions.read().await.values() {
            *e.used.lock().unwrap() -= long;
            e.session.lock().await.age_cursor(long);
        }
        housekeeping(&st).await;
        let mut left: Vec<String> = st.sessions.read().await.keys().cloned().collect();
        left.sort();
        assert_eq!(left, ["set", "tx", "wrote"], "the consoles that only read gave their connection back");
        assert_eq!(ids(&["tx", "set", "wrote"]).await, kept);
        // The picked schema's connection is closed, not pooled with another schema
        let alive = match my {
            true => format!("select count(*) from information_schema.processlist where id = {picked_pid}"),
            false => format!("select count(*) from pg_stat_activity where pid = {picked_pid}"),
        };
        let mut gone = false;
        for _ in 0..50 {
            gone = st.run_query("d".into(), alive.clone(), None, None).await.unwrap().rows[0][0].to_string().trim_matches('"') == "0";
            if gone {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        assert!(gone, "the connection of the console that picked a schema is closed");
        // The tabs can't tell: the next rows, the schema, Manual mode
        let m = st.fetch_more("r3".into(), None, Some(500)).await.unwrap();
        assert_eq!((m.rows.len(), m.rows[0][0].clone(), m.truncated), (100, Value::from(501), false));
        assert_eq!(q("select count(*) from only_here", "pick").await.unwrap().rows.len(), 1, "in the schema it had picked");
        assert_eq!(q("select count(*) from qurry_idle", "r0").await.unwrap().rows.len(), 1);
        assert!(q("update qurry_idle set t = 'z' where id = 2", "manual").await.unwrap().in_transaction, "still in Manual");
        st.rollback_tx("manual".into()).await.unwrap();
        let limit = q(if my { "select @@session.wait_timeout" } else { "show statement_timeout" }, "set").await.unwrap().rows[0][0].to_string();
        assert!(limit.contains(if my { "7000" } else { "7s" }), "its setting is still there: {limit}");
        // Released a second time, the schema set again by the new session is kept too
        for e in st.sessions.read().await.values() {
            *e.used.lock().unwrap() -= long;
        }
        housekeeping(&st).await;
        assert!(!st.sessions.read().await.contains_key("pick"));
        assert_eq!(q("select count(*) from only_here", "pick").await.unwrap().rows.len(), 1);
        if my {
            // Its database dropped meanwhile: the next statement says so, once
            for e in st.sessions.read().await.values() {
                *e.used.lock().unwrap() -= long;
            }
            housekeeping(&st).await;
            st.run_query("d".into(), format!("drop database {other}"), None, None).await.unwrap();
            let e = q("select 1", "pick").await.expect_err("its database is gone").to_string();
            assert!(e.contains("Unknown database"), "{e}");
            q("select 1", "pick").await.expect("then the default one");
            q(&make, "setup").await.unwrap();
            q(&format!("create table {other}.only_here (id int primary key)"), "setup").await.unwrap();
        }
        let open: Vec<String> = st.sessions.read().await.keys().cloned().collect();
        for t in open {
            st.close_session(t).await.unwrap();
        }
        for sql in ["drop table qurry_idle".to_string(), format!("drop table {other}.only_here")] {
            st.run_query("d".into(), sql, None, None).await.unwrap();
        }
    }

    /// QURRY_TEST_PG=… cargo test -p qurry-core idle_consoles_give -- --ignored
    #[tokio::test]
    #[ignore]
    async fn idle_consoles_give_their_connection_back_pg() {
        idle_consoles_give_their_connection_back(crate::store::DbKind::Postgres).await;
    }

    #[tokio::test]
    #[ignore]
    async fn idle_consoles_give_their_connection_back_mysql() {
        idle_consoles_give_their_connection_back(crate::store::DbKind::Mysql).await;
    }

    /// #268 review: a SELECT of a function that sets session state (a setting, a variable, an advisory or user lock, a temporary
    /// table) reads as a plain read, so the console used to give its connection back with that state in it: the tab lost it and
    /// the next tab or table load got it. The server is asked before: such a console keeps its connection, one that only read
    /// gives it back (a startup script's SET is the session's own)
    async fn function_state_keeps_the_connection(kind: crate::store::DbKind) {
        let Some(crate::testenv::Server { mut cfg, password }) = crate::testenv::server(kind) else { return };
        let my = kind == crate::store::DbKind::Mysql;
        if !my {
            cfg.options.startup_script = "set work_mem = '8MB'".into();
        }
        let dir = tempfile::tempdir().unwrap();
        let st = crate::open_state(Some(dir.path().to_path_buf())).unwrap();
        st.save_connection(ConnectionConfig { id: "d".into(), name: "dev".into(), ..cfg }, password, None).await.unwrap();
        let q = |sql: &str, tab: &str| st.run_query("d".into(), sql.into(), None, Some(tab.into()));
        let one = async |sql: &str, tab: &str| q(sql, tab).await.unwrap().rows[0][0].to_string().trim_matches('"').to_string();
        let setup: &[&str] = match my {
            true => &[
                "drop function if exists qurry_fs_var",
                "create function qurry_fs_var() returns int deterministic no sql begin set @qurry_fs = 42; return 1; end",
                "drop function if exists qurry_fs_lock",
                "create function qurry_fs_lock() returns int deterministic no sql return get_lock('qurry_fs', 0)",
            ],
            false => &[
                "create or replace function qurry_fs_var() returns int language plpgsql as $$ begin perform set_config('app.tenant', '42', false); return 1; end $$",
                "create or replace function qurry_fs_lock() returns int language plpgsql as $$ begin perform pg_advisory_lock(4242); return 1; end $$",
                "create or replace function qurry_fs_temp() returns int language plpgsql as $$ begin create temp table if not exists qurry_fs_t (id int); return 1; end $$",
            ],
        };
        for sql in setup {
            q(sql, "setup").await.unwrap();
        }
        st.close_session("setup".into()).await.unwrap();
        see_user_locks(&st, kind).await;
        let mut tabs = vec![("plain", "select 1"), ("var", "select qurry_fs_var()"), ("lock", "select qurry_fs_lock()")];
        if !my {
            tabs.push(("temp", "select qurry_fs_temp()"));
        }
        for (t, sql) in &tabs {
            q(sql, t).await.unwrap();
        }
        let long = session::CURSOR_IDLE + std::time::Duration::from_secs(1);
        for e in st.sessions.read().await.values() {
            *e.used.lock().unwrap() -= long;
        }
        housekeeping(&st).await;
        let mut left: Vec<String> = st.sessions.read().await.keys().cloned().collect();
        left.sort();
        let mut want: Vec<&str> = tabs.iter().map(|(t, _)| *t).filter(|t| *t != "plain").collect();
        want.sort();
        assert_eq!(left, want, "only the console that just read gave its connection back");
        assert_eq!(one(if my { "select @qurry_fs" } else { "select current_setting('app.tenant', true)" }, "var").await, "42", "the setting is still the tab's");
        let pid = st.sessions.read().await.get("lock").unwrap().pid;
        let holder = match my {
            true => "select is_used_lock('qurry_fs')".to_string(),
            false => "select pid from pg_locks where locktype = 'advisory' and objid = 4242 and granted".to_string(),
        };
        assert_eq!(one(&holder, "plain").await, pid.to_string(), "the lock is held by the tab that took it");
        let open: Vec<String> = st.sessions.read().await.keys().cloned().collect();
        for t in open {
            st.close_session(t).await.unwrap();
        }
        for f in ["qurry_fs_var", "qurry_fs_lock", "qurry_fs_temp"].into_iter().take(if my { 2 } else { 3 }) {
            st.run_query("d".into(), format!("drop function {f}"), None, None).await.unwrap();
        }
    }

    /// QURRY_TEST_PG=… cargo test -p qurry-core function_state_keeps -- --ignored
    #[tokio::test]
    #[ignore]
    async fn function_state_keeps_the_connection_pg() {
        function_state_keeps_the_connection(crate::store::DbKind::Postgres).await;
    }

    #[tokio::test]
    #[ignore]
    async fn function_state_keeps_the_connection_mysql() {
        function_state_keeps_the_connection(crate::store::DbKind::Mysql).await;
    }

    /// #268 review: the schema a console had when it gave its connection back is set on its next session once, not again on a
    /// later one: after the user picked another schema and the session closed another way (Disconnect), the tab is in the
    /// default schema, as a console that never gave its connection back is
    async fn released_schema_is_set_once(kind: crate::store::DbKind) {
        let Some(crate::testenv::Server { cfg, password }) = crate::testenv::server(kind) else { return };
        let my = kind == crate::store::DbKind::Mysql;
        let default = cfg.database.clone();
        let dir = tempfile::tempdir().unwrap();
        let st = crate::open_state(Some(dir.path().to_path_buf())).unwrap();
        st.save_connection(ConnectionConfig { id: "d".into(), name: "dev".into(), ..cfg }, password, None).await.unwrap();
        see_user_locks(&st, kind).await;
        let q = |sql: &str, tab: &str| st.run_query("d".into(), sql.into(), None, Some(tab.into()));
        let other = "qurry_once_other";
        q(&if my { format!("create database if not exists {other}") } else { format!("create schema if not exists {other}") }, "setup").await.unwrap();
        st.close_session("setup".into()).await.unwrap();
        let (pick_other, pick_default) = match my {
            true => (format!("use {other}"), format!("use {default}")),
            false => (format!("set search_path to {other}, public"), "set search_path to public".to_string()),
        };
        let current = async || q(if my { "select database()" } else { "select current_schema()" }, "s").await.unwrap().rows[0][0].clone();
        let release = async || {
            for e in st.sessions.read().await.values() {
                *e.used.lock().unwrap() -= session::CURSOR_IDLE + std::time::Duration::from_secs(1);
            }
            housekeeping(&st).await;
            assert!(!st.sessions.read().await.contains_key("s"), "released");
        };
        let home = Value::from(if my { default.as_str() } else { "public" });
        // A read first: MySQL answers a DATABASE() prepared before the USE with the database it was prepared in
        q("select 1", "s").await.unwrap();
        q(&pick_other, "s").await.unwrap();
        release().await;
        assert_eq!(current().await, Value::from(other), "set again on the next session");
        q(&pick_default, "s").await.unwrap();
        st.disconnect("d".into()).await.unwrap();
        assert_eq!(current().await, home, "the schema picked last, not the one set again before it");
        // Released, then disconnected: as a console that kept its connection, the default schema
        q(&pick_other, "s").await.unwrap();
        release().await;
        st.disconnect("d".into()).await.unwrap();
        assert_eq!(current().await, home);
        st.close_session("s".into()).await.unwrap();
        st.run_query("d".into(), if my { format!("drop database {other}") } else { format!("drop schema {other}") }, None, None).await.unwrap();
    }

    /// QURRY_TEST_PG=… cargo test -p qurry-core released_schema_is_set_once -- --ignored
    #[tokio::test]
    #[ignore]
    async fn released_schema_is_set_once_pg() {
        released_schema_is_set_once(crate::store::DbKind::Postgres).await;
    }

    #[tokio::test]
    #[ignore]
    async fn released_schema_is_set_once_mysql() {
        released_schema_is_set_once(crate::store::DbKind::Mysql).await;
    }

    /// #242 review: with whole values (Long values 0) a console SELECT whose first rows have a column read as the server's text
    /// (an interval) was declared again through the wrap, so what it did outside the transaction happened twice (a sequence
    /// advanced by 2). One that isn't a plain read runs once, its values filled in as the server prints them; a plain read is
    /// still wrapped. QURRY_TEST_PG=… cargo test -p qurry-core whole_values_run_a_select_once -- --ignored
    #[tokio::test]
    #[ignore]
    async fn whole_values_run_a_select_once() {
        let Some(crate::testenv::Server { cfg, password }) = crate::testenv::pg() else { return };
        let dir = tempfile::tempdir().unwrap();
        let mut st = crate::open_state(Some(dir.path().to_path_buf())).unwrap();
        st.save_connection(ConnectionConfig { id: "d".into(), name: "dev".into(), ..cfg }, password, None).await.unwrap();
        st.cut_grids = true;
        st.store.set_grid_cut_chars(0).unwrap();
        let q = |sql: &str, tab: &str| st.run_query("d".into(), sql.into(), None, Some(tab.into()));
        q("drop sequence if exists qurry_once_seq", "t").await.unwrap();
        q("create sequence qurry_once_seq", "t").await.unwrap();
        let r = q("select nextval('qurry_once_seq') as n, interval '1 day 2 hours' as i", "t").await.unwrap();
        assert_eq!(r.rows[0], [Value::from(1), Value::from("1 day 02:00:00")]);
        assert_eq!(q("select last_value from qurry_once_seq", "t").await.unwrap().rows[0][0], Value::from(1), "nextval ran once");
        let r = q("select g, interval '1 hour' * g as i from generate_series(1, 3) g", "t").await.unwrap();
        assert_eq!(r.rows[2], [Value::from(3), Value::from("03:00:00")]);
        q("drop sequence qurry_once_seq", "t").await.unwrap();
        st.close_session("t".into()).await.unwrap();
    }

    /// #268: a source's default database is one pool under both its ids (`id` and `id::<default>` were two pools, each with its
    /// own logins), and filling the search cache on connect logs in to no database that wasn't opened. The apps' explorers do log in
    /// to each shown PostgreSQL database on connect, through list_schemas as below (#281; crates/tui tests/schema_counts.rs)
    async fn only_what_was_asked_for_is_logged_in_to(kind: crate::store::DbKind) {
        let Some(crate::testenv::Server { cfg, password }) = crate::testenv::server(kind) else { return };
        let dir = tempfile::tempdir().unwrap();
        let st = crate::open_state(Some(dir.path().to_path_buf())).unwrap();
        let def = crate::sql::default_db(&cfg);
        st.save_connection(ConnectionConfig { id: "d".into(), name: "dev".into(), ..cfg }, password, None).await.unwrap();
        let other = "qurry_login_other";
        let made = st.run_query("d".into(), format!("create database {other}"), None, None).await;
        assert!(made.as_ref().is_ok() || made.as_ref().unwrap_err().to_string().contains("exist"), "{:?}", made.err());
        // Both ids hold one pool: closing it under one closes it under the other
        for id in ["d".to_string(), format!("d::{def}")] {
            st.run_query(id, "select 1".into(), None, None).await.unwrap();
        }
        let both = async || {
            let pools = st.pools.read().await;
            (pools.get("d").cloned().expect("d"), pools.get(&format!("d::{def}")).cloned().expect("d::default"))
        };
        let closed = |p: &Pool| match p {
            Pool::Pg(p) => p.is_closed(),
            Pool::My(p) => p.is_closed(),
            _ => unreachable!(),
        };
        let (a, b) = both().await;
        a.close().await;
        assert!(closed(&b), "one pool under both ids");
        st.disconnect("d".into()).await.unwrap();
        assert!(st.pools.read().await.is_empty(), "both ids closed");
        // On connect: the default database only
        st.warm_search_cache("d".into()).await.unwrap();
        let open = async || {
            let mut k: Vec<String> = st.pools.read().await.keys().cloned().collect();
            k.sort();
            k
        };
        assert_eq!(open().await, [format!("d::{def}")], "no login to a database nobody opened");
        assert!(crate::search_cache::is_fresh(&st.store.dir(), &format!("d::{def}"), std::time::Duration::from_secs(60)));
        assert!(!crate::search_cache::is_fresh(&st.store.dir(), &format!("d::{other}"), std::time::Duration::from_secs(60)));
        // Once opened, it is filled too
        st.list_schemas(format!("d::{other}")).await.unwrap();
        st.warm_search_cache("d".into()).await.unwrap();
        assert!(crate::search_cache::is_fresh(&st.store.dir(), &format!("d::{other}"), std::time::Duration::from_secs(60)));
        st.disconnect("d".into()).await.unwrap();
        st.run_query("d".into(), format!("drop database {other}"), None, None).await.unwrap();
        st.disconnect("d".into()).await.unwrap();
    }

    /// QURRY_TEST_PG=… cargo test -p qurry-core only_what_was_asked_for -- --ignored
    #[tokio::test]
    #[ignore]
    async fn only_what_was_asked_for_is_logged_in_to_pg() {
        only_what_was_asked_for_is_logged_in_to(crate::store::DbKind::Postgres).await;
    }

    #[tokio::test]
    #[ignore]
    async fn only_what_was_asked_for_is_logged_in_to_mysql() {
        only_what_was_asked_for_is_logged_in_to(crate::store::DbKind::Mysql).await;
    }

    /// A type the server can't send in the binary format sqlx asks for (aclitem: pg_class.relacl, pg_namespace.nspacl,
    /// pg_database.datacl; alone, in an array or in a composite) reads as the server's text on every path (#259): the pool, MCP's
    /// query and CSV export, an export, a console reading whole values (the TUI's, the GUI's with Long values 0; it failed there
    /// with "no binary output function available for type aclitem"), in Auto and in Manual's open transaction, and cut. Loading
    /// more goes on from there. So do a composite holding a pg_node_tree and a pg_mcv_list, and an export from a connection with
    /// a temporary table of its row type. QURRY_TEST_PG=… cargo test -p qurry-core pg_text_without_binary_send -- --ignored
    #[tokio::test]
    #[ignore]
    async fn pg_text_without_binary_send() {
        use crate::transfer::{Dest, ExportSpec, Format};
        use sqlx::Row;
        let Some(crate::testenv::Server { cfg, password }) = crate::testenv::pg() else { return };
        let opts = sqlx::postgres::PgConnectOptions::new().host(&cfg.host).port(cfg.port).username(&cfg.user).database(&cfg.database);
        let raw = sqlx::postgres::PgPoolOptions::new().max_connections(2).connect_with(match &password {
            Some(p) => opts.password(p),
            None => opts,
        });
        let raw = raw.await.unwrap();
        // What psql shows: every value in the text format
        let shown = async |sql: &str| -> Vec<Vec<Option<String>>> {
            let rows = sqlx::raw_sql(sql).fetch_all(&raw).await.unwrap();
            rows.iter().map(|r| (0..r.len()).map(|i| r.try_get_raw(i).unwrap().as_str().ok().map(String::from)).collect()).collect()
        };
        let text = |r: &QueryResult| -> Vec<Vec<Option<String>>> {
            let cell = |v: &Value| match v {
                Value::Null => None,
                Value::String(s) => Some(s.clone()),
                v => Some(v.to_string()),
            };
            r.rows.iter().map(|row| row.iter().map(cell).collect()).collect()
        };
        sqlx::raw_sql(
            "drop table if exists qurry_nb; \
             create table qurry_nb (a int, b int); \
             grant select on qurry_nb to public; \
             create index qurry_nb_expr on qurry_nb ((a + 1)); \
             insert into qurry_nb select g % 3, g % 5 from generate_series(1, 100) g; \
             create statistics qurry_nb_mcv (mcv) on a, b from qurry_nb; \
             analyze qurry_nb",
        )
        .execute(&raw)
        .await
        .unwrap();
        let acl = "select relname, relacl from pg_class where relacl is not null order by relname limit 3";
        let reads = [
            acl,
            "select relacl[1] from pg_class where relname = 'qurry_nb'",
            "select n from pg_namespace n where nspacl is not null order by nspname",
            "select datname, datacl from pg_database where datacl is not null order by datname",
            "select i from pg_index i where indexrelid = 'qurry_nb_expr'::regclass",
            "select d.stxdmcv from pg_statistic_ext_data d join pg_statistic_ext e on e.oid = d.stxoid where e.stxname = 'qurry_nb_mcv'",
        ];
        let dir = tempfile::tempdir().unwrap();
        let mut st = crate::open_state(Some(dir.path().to_path_buf())).unwrap();
        st.save_connection(ConnectionConfig { id: "d".into(), name: "dev".into(), ..cfg }, password, None).await.unwrap();
        for (n, q) in reads.into_iter().enumerate() {
            let want = shown(q).await;
            assert!(!want.is_empty(), "{q}");
            let pool = st.run_query("d".into(), q.into(), None, None).await.unwrap();
            assert_eq!(text(&pool), want, "pool: {q}");
            assert_eq!(text(&st.run_read_only("d".into(), q.into(), 100).await.unwrap()), want, "MCP: {q}");
            // A console reading whole values, as the TUI's (no cut) and the GUI's with Long values 0, and cut
            st.cut_grids = false;
            assert_eq!(text(&st.run_query("d".into(), q.into(), None, Some("tui".into())).await.unwrap()), want, "TUI console: {q}");
            st.cut_grids = true;
            for cut in [0, 4096] {
                st.store.set_grid_cut_chars(cut).unwrap();
                let r = st.run_query("d".into(), q.into(), None, Some(format!("gui{cut}"))).await.unwrap();
                assert_eq!((text(&r), r.warning), (want.clone(), None), "GUI console, cut {cut}: {q}");
            }
            // An export, and MCP's CSV export
            let file = dir.path().join(format!("{n}.json"));
            assert_eq!(st.export("d".into(), q.into(), ExportSpec::new(Format::Json, Dest::File(file.clone()), None), n.to_string()).await.unwrap().rows, want.len() as u64, "export: {q}");
            let json: Vec<serde_json::Map<String, Value>> = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
            let exported: Vec<Vec<Option<String>>> = json.iter().map(|o| pool.columns.iter().map(|c| o[&c.name].as_str().map(String::from)).collect()).collect();
            assert_eq!(exported, want, "export: {q}");
            let csv = dir.path().join(format!("{n}.csv"));
            assert_eq!(st.export_csv_read_only("d".into(), q.into(), csv).await.unwrap(), want.len() as u64, "MCP export: {q}");
        }
        st.store.set_grid_cut_chars(0).unwrap();
        // Loading more after the first page was read through the wrap
        let want = shown(acl).await;
        let first = st.run_query("d".into(), acl.into(), Some(1), Some("more".into())).await.unwrap();
        let more = st.fetch_more("more".into(), None, Some(5)).await.unwrap();
        assert_eq!([text(&first), text(&more)].concat(), want);
        // In Manual's open transaction: the read is declared again under the cursor's savepoint, and the change stays pending
        st.set_tx_mode("d".into(), "m".into(), true).await.unwrap();
        let q = |sql: &str| st.run_query("d".into(), sql.into(), None, Some("m".into()));
        q("update qurry_nb set b = 7 where a = 0").await.unwrap();
        let r = q(acl).await.unwrap();
        assert_eq!((text(&r), r.in_transaction), (want, true));
        assert_eq!(text(&q("select count(*) from qurry_nb where b = 7").await.unwrap()), [[Some("33".to_string())]]);
        st.rollback_tx("m".into()).await.unwrap();
        for t in ["tui", "gui0", "gui4096", "more", "m"] {
            st.close_session(t.into()).await.unwrap();
        }
        // An export from a connection with a temporary table: its row type, which no other connection has, is written there
        let mut conn = raw.acquire().await.unwrap();
        sqlx::raw_sql("create temp table qurry_nb_tmp (a int, acl aclitem[]); insert into qurry_nb_tmp select 1, relacl from pg_class where relname = 'qurry_nb'")
            .execute(&mut *conn)
            .await
            .unwrap();
        let file = dir.path().join("tmp.csv");
        let mut out = crate::transfer::Exporter::csv_file(&file).await.unwrap();
        crate::db::export_pg_on(&mut conn, &raw, "select t, t.acl from qurry_nb_tmp t", &mut out, false).await.unwrap();
        assert_eq!(out.finish().await.unwrap().rows, 1);
        let acl_text = shown("select relacl from pg_class where relname = 'qurry_nb'").await[0][0].clone().unwrap();
        assert!(std::fs::read_to_string(&file).unwrap().contains(&acl_text), "temp row type");
        drop(conn);
        sqlx::raw_sql("drop table qurry_nb").execute(&raw).await.unwrap();
    }

    /// A console reading whole values (the TUI's, the GUI's with Long values 0) declares a statement as it is, and the server
    /// refuses a FETCH that would send an aclitem in binary (#259). The statement is declared again through the text wrap: a
    /// plain read at any FETCH, from the rows read so far (here the aclitem is past the first FETCH's 64 rows), and a read that
    /// locks rows (FOR SHARE) when its first FETCH was refused: the rows that FETCH locked were let go with the error, so only
    /// the run that reads them locks them (in Manual's open transaction, until Roll back). Still refused, as declaring them
    /// again would run them twice: a read that locks rows whose rows were read before the refused FETCH, and a read with a
    /// side-effect call (its nextval ran once). QURRY_TEST_PG=… cargo test -p qurry-core pg_aclitem_in_a_whole_value_console -- --ignored
    #[tokio::test]
    #[ignore]
    async fn pg_aclitem_in_a_whole_value_console() {
        use sqlx::Row;
        let Some(crate::testenv::Server { cfg, password }) = crate::testenv::pg() else { return };
        let opts = sqlx::postgres::PgConnectOptions::new().host(&cfg.host).port(cfg.port).username(&cfg.user).database(&cfg.database);
        let raw = sqlx::postgres::PgPoolOptions::new().max_connections(2).connect_with(match &password {
            Some(p) => opts.password(p),
            None => opts,
        });
        let raw = raw.await.unwrap();
        let shown = async |sql: &str| -> Vec<Vec<Option<String>>> {
            let rows = sqlx::raw_sql(sql).fetch_all(&raw).await.unwrap();
            rows.iter().map(|r| (0..r.len()).map(|i| r.try_get_raw(i).unwrap().as_str().ok().map(String::from)).collect()).collect()
        };
        let text = |r: &QueryResult| -> Vec<Vec<Option<String>>> {
            r.rows.iter().map(|row| row.iter().map(|v| (!v.is_null()).then(|| v.as_str().map_or_else(|| v.to_string(), String::from))).collect()).collect()
        };
        sqlx::raw_sql(
            "drop table if exists qurry_acl; drop sequence if exists qurry_acl_seq; \
             create table qurry_acl (id int primary key, a aclitem[]); \
             grant select on qurry_acl to public; \
             insert into qurry_acl select g, case when g = 70 then (select relacl from pg_class where relname = 'qurry_acl') end from generate_series(1, 100) g; \
             create sequence qurry_acl_seq",
        )
        .execute(&raw)
        .await
        .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let mut st = crate::open_state(Some(dir.path().to_path_buf())).unwrap();
        st.save_connection(ConnectionConfig { id: "d".into(), name: "dev".into(), ..cfg }, password, None).await.unwrap();
        st.store.set_grid_cut_chars(0).unwrap();
        let share = "select id, a from qurry_acl where a is not null for share";
        let later = "select id, a from qurry_acl order by id";
        for (tab, cut_grids) in [("tui", false), ("gui0", true)] {
            st.cut_grids = cut_grids;
            for q in [share, later] {
                let r = st.run_query("d".into(), q.into(), None, Some(tab.into())).await;
                assert_eq!(text(&r.unwrap()), shown(q).await, "{tab}: {q}");
            }
            let refused = async |q: &str| st.run_query("d".into(), q.into(), None, Some(tab.into())).await.unwrap_err().to_string();
            let e = refused("select id, a from qurry_acl order by id for share").await;
            assert!(e.contains("no binary output function available for type aclitem"), "{tab}: {e}");
            let e = refused("select a, nextval('qurry_acl_seq') from qurry_acl where a is not null").await;
            assert!(e.contains("no binary output function available for type aclitem"), "{tab}: {e}");
        }
        let called: (i64, bool) = sqlx::query_as("select last_value, is_called from qurry_acl_seq").fetch_one(&raw).await.unwrap();
        assert_eq!(called, (2, true), "nextval ran once per console");
        // In Manual's open transaction: the row is locked by the run that read it, until Roll back
        let locked = async || {
            let mut c = raw.begin().await.unwrap();
            sqlx::query("select 1 from qurry_acl where id = 70 for update nowait").execute(&mut *c).await.is_err()
        };
        st.set_tx_mode("d".into(), "m".into(), true).await.unwrap();
        let r = st.run_query("d".into(), share.into(), None, Some("m".into())).await.unwrap();
        assert_eq!((text(&r), r.in_transaction), (shown(share).await, true));
        assert!(locked().await);
        st.rollback_tx("m".into()).await.unwrap();
        assert!(!locked().await);
        for t in ["tui", "gui0", "m"] {
            st.close_session(t.into()).await.unwrap();
        }
        sqlx::raw_sql("drop table qurry_acl; drop sequence qurry_acl_seq").execute(&raw).await.unwrap();
    }
}
