//! Quitting (#262): what still runs on the servers is asked to stop before the process ends. A server doesn't notice a client that
//! went away until it has something to send it, so a statement left running would run to its end
use super::*;

/// How long quitting waits, in all, for the servers to take the cancels and the jobs to stop: past it the app ends anyway
pub const QUIT_CANCEL: std::time::Duration = std::time::Duration::from_secs(2);
/// How often quitting looks whether the jobs it stopped have ended
const JOB_POLL: std::time::Duration = std::time::Duration::from_millis(50);

impl AppState {
    /// The tabs with something running on a server: a statement in the tab's session (its lock is held, and not by housekeeping),
    /// or a load-more reading an earlier result on a connection of its own
    async fn running_tabs(&self) -> Vec<String> {
        let mut tabs: Vec<String> = self.sessions.read().await.iter().filter(|(_, e)| !e.housekept.load(SeqCst) && e.session.try_lock().is_err()).map(|(t, _)| t.clone()).collect();
        tabs.extend(self.paging.lock().unwrap().keys().map(|(t, _)| t.clone()));
        tabs.sort();
        tabs.dedup();
        tabs
    }

    /// Before the process ends (the apps: the quit key, the window closing, a restart to update, SIGTERM / SIGHUP; the MCP server:
    /// a signal or stdin closing): every statement, load-more and count under way is cancelled on its server as closing its tab
    /// would (cancel_query, cancel_count), all at once, every export, import, backup and restore is told to stop (Job::cancel), and
    /// the cancels of the MCP reads dropped meanwhile (read_limit, #263) are waited for. A cancel that reached its connection before
    /// the statement did is sent again while the statement runs. Never longer than QUIT_CANCEL: a server that doesn't answer is left
    /// behind. Once per process: a second call (a signal while the quit key's quit is under way) waits for the first, sending nothing
    /// again. → how many statements, counts and jobs it stopped
    pub async fn cancel_running(&self) -> usize {
        *self.quitting.get_or_init(|| self.stop_running()).await
    }

    async fn stop_running(&self) -> usize {
        let stopped = std::sync::atomic::AtomicUsize::new(0);
        let all = async {
            let jobs: Vec<_> = self.jobs.lock().unwrap().values().cloned().collect();
            jobs.iter().for_each(|j| j.cancel());
            stopped.fetch_add(jobs.len() + self.stop_all_counts().await, SeqCst);
            let mut first = true;
            loop {
                let tabs = self.running_tabs().await;
                if std::mem::take(&mut first) {
                    stopped.fetch_add(tabs.len(), SeqCst);
                }
                let sent = futures::future::join_all(tabs.iter().map(|t| self.cancel_query(t.clone()))).await;
                // Nothing runs any more, or what does can't be cancelled (Redis, a driver): nothing to wait for
                if !sent.iter().any(|r| matches!(r, Ok(true))) {
                    break;
                }
                tokio::time::sleep(CANCEL_AGAIN).await;
            }
            // A stopped job ends its tool (pg_dump, mysql …) and rolls back or deletes its partial file as it notices
            while !self.jobs.lock().unwrap().is_empty() {
                tokio::time::sleep(JOB_POLL).await;
            }
            crate::backend::read_limit::stopped().await;
        };
        let in_time = tokio::time::timeout(QUIT_CANCEL, all).await.is_ok();
        let n = stopped.load(SeqCst);
        if n > 0 {
            crate::log!("[qurry] quitting: stopped {n} running statement(s) and job(s){}", if in_time { "" } else { "; not all answered within 2s" });
        }
        n
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::DbKind;

    fn state() -> (tempfile::TempDir, std::sync::Arc<AppState>) {
        let dir = tempfile::tempdir().unwrap();
        let st = std::sync::Arc::new(crate::open_state(Some(dir.path().to_path_buf())).unwrap());
        (dir, st)
    }

    #[tokio::test]
    async fn nothing_running_ends_at_once() {
        let (_dir, st) = state();
        let t = std::time::Instant::now();
        assert_eq!(st.cancel_running().await, 0);
        assert!(t.elapsed() < std::time::Duration::from_millis(200), "{:?}", t.elapsed());
    }

    /// Jobs are told to stop and waited for; one that never ends doesn't hold the quit past QUIT_CANCEL
    #[tokio::test]
    async fn jobs_are_stopped_and_never_hang_the_quit() {
        let (_dir, st) = state();
        let job = st.start_job("export");
        let st2 = st.clone();
        tokio::spawn(async move {
            while !job.cancelled() {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
            st2.end_job("export");
        });
        let t = std::time::Instant::now();
        assert_eq!(st.cancel_running().await, 1);
        assert!(t.elapsed() < std::time::Duration::from_secs(1), "{:?}", t.elapsed());
        // Once: a second quit (a signal during the first) stops nothing again
        let again = st.start_job("again");
        assert_eq!(st.cancel_running().await, 1);
        assert!(!again.cancelled());

        let (_dir, st) = state();
        let stuck = st.start_job("stuck");
        let t = std::time::Instant::now();
        assert_eq!(st.cancel_running().await, 1);
        assert!(stuck.cancelled());
        let took = t.elapsed();
        assert!(took >= QUIT_CANCEL && took < QUIT_CANCEL + std::time::Duration::from_millis(500), "{took:?}");
    }

    /// Quitting with a statement in a console, another in a second console in a transaction that changed a row, a count under
    /// way, and an MCP read whose call was just dropped (#263's ReadConn): within QUIT_CANCEL nothing of them runs on the server, the app's calls end with the server's "cancelled" error, and
    /// the change is still uncommitted (it rolls back as the connection closes).
    /// QURRY_TEST_PG=127.0.0.1:55433:postgres:postgres:postgres QURRY_TEST_MY=127.0.0.1:13306:root:dbtool:shop cargo test -p qurry-core quit_cancels -- --ignored
    async fn quit_cancels_on(kind: DbKind) {
        let Some(crate::testenv::Server { mut cfg, password }) = crate::testenv::server(kind) else { return };
        (cfg.id, cfg.name) = ("d".into(), "quit".into());
        // Other tests run on the same server meanwhile: the probe counts this test's connections only (PostgreSQL: by their
        // application name; MySQL: by qurry_quit in each statement's text)
        if kind == DbKind::Postgres {
            cfg.options.startup_script = "set application_name = 'qurry_quit'".into();
        }
        let (_dir, st) = state();
        st.save_connection(cfg, password, None).await.unwrap();
        let my = kind == DbKind::Mysql;
        let q = |s: &str, tab: Option<&str>| st.run_query("d".into(), s.into(), Some(500), tab.map(String::from));
        q("drop table if exists qurry_quit", None).await.unwrap();
        q("create table qurry_quit (n int primary key)", None).await.unwrap();
        let digits = "(select 0 d union all select 1 union all select 2 union all select 3 union all select 4 union all select 5 union all select 6 union all select 7 union all select 8 union all select 9)";
        q(&format!("insert into qurry_quit select a.d * 100 + b.d * 10 + c.d + 1 from {digits} a, {digits} b, {digits} c"), None).await.unwrap();
        let sleep = if my { "select sleep(60) /* qurry_quit */" } else { "select pg_sleep(60)" };
        // A console's PostgreSQL statement shows as its cursor's FETCH; a count runs in MySQL's prepared protocol (Execute)
        let probe = match my {
            true => "select count(*) from information_schema.processlist where (info like '%sleep(60)%' or info like 'SELECT count(*) FROM (%' or info like '%qurry_quit_mcp%') and info like '%qurry_quit%' and info not like '%processlist%'",
            false => "select count(*) from pg_stat_activity where state = 'active' and (query like 'FETCH %' or query like 'SELECT count(*) FROM (%' or query like '%qurry_quit_mcp%') and application_name = 'qurry_quit' and pid <> pg_backend_pid()",
        };
        let running = || async {
            let r = q(probe, None).await.unwrap();
            r.rows[0][0].as_i64().or_else(|| r.rows[0][0].as_str().and_then(|s| s.parse().ok())).unwrap()
        };
        st.set_tx_mode("d".into(), "b".into(), true).await.unwrap();
        q("delete from qurry_quit where n = 3", Some("b")).await.unwrap();
        // A slow count: a cross join of the table with itself, twice, with a condition (as count.rs's test)
        assert!(q("select a.n from qurry_quit a, qurry_quit b, qurry_quit c where a.n + b.n > c.n", Some("c")).await.unwrap().truncated);
        let run = |tab: &'static str| {
            let st = st.clone();
            tokio::spawn(async move { st.run_query("d".into(), sleep.into(), Some(500), Some(tab.into())).await })
        };
        let (a, b) = (run("a"), run("b"));
        let count = tokio::spawn({
            let st = st.clone();
            async move { st.count_rows("c".into(), None, None).await }
        });
        // MCP's read-only check refuses a sleep: the count's cross join, as a read
        let mcp = tokio::spawn({
            let st = st.clone();
            async move { st.run_read_only("d".into(), "select count(*) as qurry_quit_mcp from qurry_quit a, qurry_quit b, qurry_quit c where a.n + b.n > c.n".into(), 1).await }
        });
        let want = 4;
        for _ in 0..100 {
            if running().await == want {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        assert_eq!(running().await, want, "the statements run on the server");
        // The MCP client cancelled its call: the read's ReadConn is dropped and stops its statement. The MCP server waits for its
        // calls to end before cancel_running (qurry-mcp's main); so does the test, else the drop may come after it
        mcp.abort();
        let _ = mcp.await;

        let t = std::time::Instant::now();
        assert_eq!(st.cancel_running().await, 3);
        let took = t.elapsed();
        assert!(took < QUIT_CANCEL, "{took:?}");
        // A cancel is a signal: the server ends the statement at its next check, a moment later under load (a count is cancelled
        // once; quitting doesn't wait for it to end). Within QUIT_CANCEL in all nothing of ours runs any more
        for _ in 0..20 {
            if running().await == 0 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        if running().await != 0 {
            let list = match my {
                true => probe.replacen("count(*)", "group_concat(concat(id, ' ', command, ' ', time, 's: ', left(info, 80)) separator ' | ')", 1),
                false => probe.replacen("count(*)", "string_agg(pid || ' ' || coalesce(wait_event, '-') || ' ' || (now() - query_start)::text || ': ' || left(query, 80), ' | ')", 1),
            };
            panic!("still running {took:?} after quitting: {:?}", q(&list, None).await.unwrap().rows);
        }
        // MySQL's sleep() answers 1 when it was killed rather than fail
        for r in [a.await.unwrap(), b.await.unwrap()] {
            assert!(my || r.is_err(), "{r:?}");
        }
        assert_eq!(count.await.unwrap().unwrap_err().to_string(), COUNT_CANCELLED);
        // Nothing was committed by the quit: from another connection the deleted row is still there
        let r = q("select count(*) from qurry_quit", None).await.unwrap();
        assert_eq!(r.rows[0][0].as_i64().or_else(|| r.rows[0][0].as_str().and_then(|s| s.parse().ok())), Some(1000));
        for tab in ["a", "b", "c"] {
            st.close_session(tab.into()).await.unwrap();
        }
        q("drop table qurry_quit", None).await.unwrap();
    }

    #[tokio::test]
    #[ignore]
    async fn quit_cancels_pg() {
        quit_cancels_on(DbKind::Postgres).await;
    }

    #[tokio::test]
    #[ignore]
    async fn quit_cancels_mysql() {
        quit_cancels_on(DbKind::Mysql).await;
    }
}
