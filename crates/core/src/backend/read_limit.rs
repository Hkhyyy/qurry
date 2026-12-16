//! What Qurry itself does about an MCP read (Backend::run_read_only, export_read_only on PostgreSQL and MySQL), on top of the
//! server's READ ONLY transaction and time limit: the read ends within READ_TIMEOUT whatever the statement says (#261: a MySQL
//! hint lifts the server's limit), and a read that is dropped (the MCP client cancelled the call or went away, #263) or runs past
//! the limit is stopped on the server. Its connection is then closed, not given back to the pool.
use super::{Backend, dispatch};
use crate::db::Pool;
use crate::error::{AppError, AppResult};
use sqlx::pool::PoolConnection;
use std::time::Duration;

/// How long an MCP read may take: the server's own 60 s (begin_read_only in pg.rs and mysql.rs set it) and the time to hear its
/// error. A read still running then had the server's limit lifted
const READ_TIMEOUT: Duration = Duration::from_secs(63);
/// How often a stopped read's cancel is sent again while its connection is still on the server (the first one is lost when it
/// arrives before the statement started), and how long in all
const STOP_AGAIN: Duration = Duration::from_millis(250);
const STOP_WITHIN: Duration = Duration::from_secs(2);

/// The cancels under way (stop) and the steps `finish` runs, for `stopped`
static STOPPING: std::sync::Mutex<Vec<tokio::task::JoinHandle<()>>> = std::sync::Mutex::new(Vec::new());

/// A pooled connection for one MCP read. Unless the read ended and its transaction was rolled back (`keep`), dropping it closes
/// the connection and cancels the statement still running on it (pg_cancel_backend, KILL QUERY from another connection)
pub(crate) struct ReadConn<DB: sqlx::Database> {
    conn: PoolConnection<DB>,
    pool: Pool,
    /// The server's id of the connection (pg_backend_pid, connection_id); 0 until it is known
    pub(crate) id: i64,
    /// When the server started the connection (PostgreSQL's backend_start, in µs): the cancel reaches this connection only, not a
    /// later one that got the same pid (Backend::cancel_read). 0: not known
    pub(crate) started: i64,
    kept: bool,
}

impl<DB: sqlx::Database> ReadConn<DB> {
    pub(crate) fn new(conn: PoolConnection<DB>, pool: Pool) -> Self {
        ReadConn { conn, pool, id: 0, started: 0, kept: false }
    }

    /// The read is over and nothing of it is left on the connection: back to the pool, before the caller goes on (dropping it would
    /// return it from a task, and the next read would open another connection meanwhile)
    pub(crate) async fn keep(mut self) {
        self.kept = true;
        self.conn.return_to_pool().await;
    }
}

impl<DB: sqlx::Database> std::ops::Deref for ReadConn<DB> {
    type Target = DB::Connection;
    fn deref(&self) -> &Self::Target {
        &self.conn
    }
}

impl<DB: sqlx::Database> std::ops::DerefMut for ReadConn<DB> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.conn
    }
}

impl<DB: sqlx::Database> Drop for ReadConn<DB> {
    fn drop(&mut self) {
        if self.kept {
            return;
        }
        self.conn.close_on_drop();
        if self.id != 0 {
            stop(self.pool.clone(), self.id, self.started);
        }
    }
}

/// Cancel what connection `id` (started at `started`) runs, from another connection of the pool, until the server has no such
/// connection any more (it was closed, so it goes when its statement ends)
fn stop(pool: Pool, id: i64, started: i64) {
    let Ok(rt) = tokio::runtime::Handle::try_current() else { return };
    let task = rt.spawn(async move {
        let again = async {
            while let Ok(true) = dispatch!(pool, b => b.cancel_read(id, started).await) {
                tokio::time::sleep(STOP_AGAIN).await;
            }
        };
        let _ = tokio::time::timeout(STOP_WITHIN, again).await;
    });
    let mut all = STOPPING.lock().unwrap();
    all.retain(|t| !t.is_finished());
    all.push(task);
}

/// Run `step` to its end even if the caller is dropped meanwhile (an MCP execute's COMMIT: cut off half-way, nobody would know
/// whether it committed). `stopped` waits for it too, so an MCP server that exits lets it end
pub(crate) async fn finish<T: Send + 'static>(step: impl Future<Output = AppResult<T>> + Send + 'static) -> AppResult<T> {
    let (tx, rx) = tokio::sync::oneshot::channel();
    let task = tokio::spawn(async move {
        let _ = tx.send(step.await);
    });
    {
        let mut all = STOPPING.lock().unwrap();
        all.retain(|t| !t.is_finished());
        all.push(task);
    }
    rx.await.unwrap_or_else(|_| Err(AppError::Msg("The commit stopped before it ended".into())))
}

/// Wait until the cancels of the reads dropped so far were sent (each within STOP_WITHIN), and the steps `finish` runs ended:
/// before an MCP server exits
pub async fn stopped() {
    let all = std::mem::take(&mut *STOPPING.lock().unwrap());
    for t in all {
        let _ = t.await;
    }
}

/// `read` within READ_TIMEOUT. None: it ran past it, and the caller drops its ReadConn (over_limit is the error)
pub(crate) async fn within<T>(read: impl Future<Output = AppResult<T>>) -> Option<AppResult<T>> {
    within_for(READ_TIMEOUT, read).await
}

async fn within_for<T>(limit: Duration, read: impl Future<Output = AppResult<T>>) -> Option<AppResult<T>> {
    tokio::time::timeout(limit, read).await.ok()
}

pub(crate) fn over_limit() -> AppError {
    AppError::Msg("The statement was stopped: a read-only statement has 60 s. Narrow it (a WHERE on an indexed column, fewer rows) and run it again.".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::connect;
    use crate::store::DbKind;
    use sqlx::Executor;
    use std::time::Instant;

    /// (the statement that sleeps 30 s, the count of connections running it, the session-level lock a rollback leaves, the count of such locks)
    fn statements(kind: DbKind) -> [&'static str; 4] {
        match kind {
            DbKind::Postgres => [
                "select pg_sleep(30) as qurry_read_limit",
                "select count(*) from pg_stat_activity where state = 'active' and query like '%pg_sleep(30) as qurry_read_limit%' and pid <> pg_backend_pid()",
                "select pg_advisory_lock_shared(424242)",
                "select count(*) from pg_locks where locktype = 'advisory' and objid = 424242",
            ],
            // The hint lifts the server's max_execution_time, as in #261
            _ => [
                "select /*+ MAX_EXECUTION_TIME(600000) */ sleep(30) as qurry_read_limit",
                "select count(*) from information_schema.processlist where info like '%sleep(30) as qurry_read_limit%' and id <> connection_id()",
                "select get_lock('qurry_read_limit', 0)",
                "select count(*) from (select is_used_lock('qurry_read_limit') as holder) l where holder is not null",
            ],
        }
    }

    async fn count(pool: &Pool, sql: &str) -> i64 {
        crate::guard::impact_count(&pool.run_query(sql, 1).await.unwrap()).unwrap()
    }

    /// The backend's read, as Backend::run_read_only runs it but within `limit`
    async fn read(pool: &Pool, sql: &str, limit: Duration) -> Option<AppResult<crate::db::QueryResult>> {
        match pool {
            Pool::Pg(p) => {
                let mut conn = super::super::pg::begin_read_only(p).await.unwrap();
                within_for(limit, crate::db::run_on(&mut conn, sql, 1)).await
            }
            Pool::My(p) => {
                let (mut conn, _) = super::super::mysql::begin_read_only(p).await.unwrap();
                within_for(limit, async { Ok(crate::mysql::run_read_only_on(&mut conn, sql, 1).await?.0) }).await
            }
            _ => unreachable!(),
        }
    }

    /// A read that runs past Qurry's own limit, and one whose caller went away, are cancelled on the server within about 2 s
    /// (they used to run on to the server's limit, or past it with a MySQL hint); a read that ends leaves no session-level lock
    /// on the connection it gives back, and on MySQL and MariaDB the session's own time limit as it was (#271).
    /// QURRY_TEST_PG=host:port:user:db · QURRY_TEST_MY=host:port:user:password:db · QURRY_TEST_MARIADB (as QURRY_TEST_MY)
    /// cargo test -p qurry-core read_limit -- --ignored
    async fn limits_on(mut s: crate::testenv::Server) {
        let kind = s.cfg.kind;
        // MySQL: the session's own limit (here the data source's startup script sets it), which a read must put back rather than
        // the server's. MySQL counts it in ms, MariaDB in seconds (and has no max_execution_time: every read failed, #271)
        let mut limit = None;
        if kind == DbKind::Mysql {
            let admin = connect(&s.cfg, s.password.as_deref()).await.expect("connect");
            let (var, was) = match admin.server_version().await.unwrap().starts_with("MariaDB") {
                true => ("max_statement_time", 123.0),
                false => ("max_execution_time", 123000.0),
            };
            s.cfg.options.startup_script = format!("SET SESSION {var} = {was}");
            limit = Some((var, was));
            admin.close().await;
        }
        let pool = connect(&s.cfg, s.password.as_deref()).await.expect("connect");
        if let Some((var, was)) = limit {
            // In the read: the read's own 60 s
            let r = dispatch!(pool, b => b.run_read_only(&format!("select cast(@@session.{var} as char)"), 1).await).unwrap();
            let during: f64 = crate::db::cell_text(&r.rows[0][0]).parse().unwrap();
            assert_eq!(during, if was > 1000.0 { 60000.0 } else { 60.0 }, "{var} in the read");
        }
        let [sleep, sleeping, lock, locks] = statements(kind);
        // Past the limit
        let t = Instant::now();
        assert!(read(&pool, sleep, Duration::from_secs(1)).await.is_none(), "{kind:?}: over the limit");
        stopped().await;
        assert_eq!(count(&pool, sleeping).await, 0, "{kind:?}: stopped on the server");
        assert!(t.elapsed() < Duration::from_secs(5), "{kind:?}: {:?}", t.elapsed());
        // Dropped while it runs (AppState::run_read_only's caller was cancelled)
        let t = Instant::now();
        let dropped = tokio::time::timeout(Duration::from_millis(700), async { dispatch!(pool, b => b.run_read_only(sleep, 1).await) }).await;
        assert!(dropped.is_err());
        stopped().await;
        assert_eq!(count(&pool, sleeping).await, 0, "{kind:?}: stopped on the server");
        assert!(t.elapsed() < Duration::from_secs(5), "{kind:?}: {:?}", t.elapsed());
        // A read that ends: the session-level lock it took (as a function could) is released before the connection is reused
        dispatch!(pool, b => b.run_read_only(lock, 1).await).unwrap();
        assert_eq!(count(&pool, locks).await, 0, "{kind:?}: no lock left");
        assert_eq!(dispatch!(pool, b => b.run_read_only("select 1", 1).await).unwrap().rows.len(), 1);
        if let Pool::My(p) = &pool {
            // A function that changes the session's sql_mode and character set: MySQL puts them back when it returns, so the next
            // statement is read as the guard read it
            p.execute("drop function if exists qurry_read_limit_cs").await.unwrap();
            p.execute("create function qurry_read_limit_cs() returns int deterministic no sql begin set character_set_client = 'latin1'; set sql_mode = 'ANSI_QUOTES'; return 1; end").await.unwrap();
            dispatch!(pool, b => b.run_read_only("select qurry_read_limit_cs()", 1).await).unwrap();
            let var = async |name: &str| sqlx::query_as::<_, (String, String)>(&format!("show session variables like '{name}'")).fetch_one(p).await.unwrap().1;
            let (name, was) = limit.unwrap();
            assert_eq!(var(name).await.parse::<f64>().unwrap(), was, "the session's {name} is back on the pooled connection");
            assert_eq!(var("character_set_client").await, "utf8mb4");
            assert!(!var("sql_mode").await.contains("ANSI_QUOTES"));
            p.execute("select 1").await.unwrap();
            p.execute("drop function qurry_read_limit_cs").await.unwrap();
        }
    }

    #[tokio::test]
    #[ignore]
    async fn read_limit_pg() {
        let Some(s) = crate::testenv::pg() else { return };
        limits_on(s).await;
    }

    /// A dropped read's cancel reaches the backend the read began on, not a later backend that got the same pid (#270: where
    /// pids are reused quickly, as on Windows). A reused pid can't be had on demand, so a read is made to hold another running
    /// backend's pid with its own start: that backend's statement runs on to its end; with that backend's own start it is
    /// cancelled. QURRY_TEST_PG=… cargo test -p qurry-core read_cancel_only_its_backend -- --ignored
    async fn sleep(c: &mut sqlx::PgConnection) -> Result<(), String> {
        sqlx::query("select pg_sleep(1.5)").execute(c).await.map(|_| ()).map_err(|e| e.to_string())
    }

    #[tokio::test]
    #[ignore]
    async fn read_cancel_only_its_backend() {
        let Some(s) = crate::testenv::pg() else { return };
        let pool = connect(&s.cfg, s.password.as_deref()).await.expect("connect");
        let Pool::Pg(p) = &pool else { unreachable!() };
        // Another backend, running a statement of 1.5 s
        let mut other = p.acquire().await.unwrap().detach();
        let (pid, started): (i32, i64) = sqlx::query_as(super::super::pg::BACKEND_ID).fetch_one(&mut other).await.unwrap();
        // A read that began on a backend of its own, holding the other's pid as if it had been given that pid again
        let read = super::super::pg::begin_read_only(p).await.unwrap();
        assert!(read.started > 0 && read.started != started);
        let running = tokio::spawn(async move {
            let r = sleep(&mut other).await;
            (r, other)
        });
        tokio::time::sleep(Duration::from_millis(300)).await;
        let mut read = read;
        read.id = pid as i64;
        drop(read);
        stopped().await;
        let (r, mut other) = running.await.unwrap();
        assert_eq!(r, Ok(()), "the other backend's statement was cancelled");
        // With the other backend's own start, its statement is cancelled
        let running = tokio::spawn(async move { sleep(&mut other).await });
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(dispatch!(pool, b => b.cancel_read(pid as i64, started).await).unwrap());
        let r = running.await.unwrap();
        assert!(r.as_ref().is_err_and(|e| e.contains("canceling statement")), "{r:?}");
        // A backend that is gone: nothing to cancel, so the read's stop ends at once
        assert!(!dispatch!(pool, b => b.cancel_read(i32::MAX as i64, started).await).unwrap());
    }

    #[tokio::test]
    #[ignore]
    async fn read_limit_mysql() {
        let Some(s) = crate::testenv::my() else { return };
        limits_on(s).await;
    }

    #[tokio::test]
    #[ignore]
    async fn read_limit_mariadb() {
        let Some(s) = crate::testenv::mariadb() else { return };
        limits_on(s).await;
    }
}
