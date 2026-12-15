//! PostgreSQL and MySQL through the real stdio server (qurry-mcp): a read can't lock rows or lift its time limit (#261), a
//! cancelled or abandoned call stops on the server and at most 4 calls run at once on a data source (#263), and nothing a read
//! does stays on the pooled connection (#265); a cancelled execute stops before its COMMIT (#263 review). On MySQL and MariaDB a
//! read that runs past 60 s is stopped there (#271: MariaDB has its own setting, and every read used to fail on it).
//! QURRY_TEST_PG=host:port:user:db QURRY_TEST_MY=host:port:user:password:db QURRY_TEST_MARIADB=(as QURRY_TEST_MY)
//! cargo test -p qurry-mcp --test guard_cancel -- --ignored --nocapture
//! Own objects: schema qurry_mcp_load (PostgreSQL), tables and a function named qurry_mcp_load_* (MySQL). MySQL 5.7 runs it too.

use qurry_core::store::DbKind;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const SOURCE: &str = "Demo Load";

/// The server, answering several requests at once: the replies by request id as they arrive
struct Mcp {
    child: Child,
    stdin: Option<ChildStdin>,
    replies: Arc<Mutex<HashMap<u64, Value>>>,
    id: u64,
}

impl Mcp {
    fn start(home: &std::path::Path, config: &std::path::Path, args: &[&str]) -> Mcp {
        let mut child = Command::new(env!("CARGO_BIN_EXE_qurry-mcp"))
            .args(args)
            .arg("--config-dir")
            .arg(config)
            .env("HOME", home)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let stdout = BufReader::new(child.stdout.take().unwrap());
        let replies = Arc::new(Mutex::new(HashMap::new()));
        let got = replies.clone();
        std::thread::spawn(move || {
            for line in stdout.lines().map_while(Result::ok) {
                let r: Value = serde_json::from_str(&line).unwrap_or_else(|e| panic!("not JSON-RPC: {line} ({e})"));
                got.lock().unwrap().insert(r["id"].as_u64().unwrap_or(0), r);
            }
        });
        let mut m = Mcp { stdin: child.stdin.take(), child, replies, id: 0 };
        let id = m.send("initialize", json!({ "protocolVersion": "2025-06-18" }));
        m.reply(id, Duration::from_secs(20)).expect("initialize");
        m
    }

    fn write(&mut self, msg: Value) {
        writeln!(self.stdin.as_mut().unwrap(), "{msg}").unwrap();
    }

    fn send(&mut self, method: &str, params: Value) -> u64 {
        self.id += 1;
        self.write(json!({ "jsonrpc": "2.0", "id": self.id, "method": method, "params": params }));
        self.id
    }

    /// A query on the test source, not waited for
    fn query(&mut self, sql: &str) -> u64 {
        self.send("tools/call", json!({ "name": "query", "arguments": { "data_source": SOURCE, "sql": sql } }))
    }

    /// An execute on the test source, not waited for
    fn execute(&mut self, statements: &[String]) -> u64 {
        self.send("tools/call", json!({ "name": "execute", "arguments": { "data_source": SOURCE, "statements": statements } }))
    }

    fn cancel(&mut self, id: u64) {
        self.write(json!({ "jsonrpc": "2.0", "method": "notifications/cancelled", "params": { "requestId": id, "reason": "test" } }));
    }

    /// (isError, text) of a tool call's reply, if it came within `wait`
    fn reply(&mut self, id: u64, wait: Duration) -> Option<(bool, String)> {
        let until = Instant::now() + wait;
        loop {
            if let Some(r) = self.replies.lock().unwrap().remove(&id) {
                let r = &r["result"];
                return Some((r["isError"] == json!(true), r["content"][0]["text"].as_str().unwrap_or_default().to_string()));
            }
            if Instant::now() > until {
                return None;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn call(&mut self, sql: &str) -> (bool, String) {
        let id = self.query(sql);
        self.reply(id, Duration::from_secs(120)).unwrap_or_else(|| panic!("no reply: {sql}"))
    }

    /// Whether the process ended within `wait`
    fn exited(&mut self, wait: Duration) -> bool {
        let until = Instant::now() + wait;
        while Instant::now() < until {
            if self.child.try_wait().unwrap().is_some() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        false
    }
}

impl Drop for Mcp {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// What differs by kind: a statement that runs for minutes and one that runs a moment (both named qurry_mcp_slow in the server's
/// list of running statements), that list's counts, and the session-level lock a function takes
struct Sql {
    slow: String,
    moment: String,
    /// Statements named qurry_mcp_slow that run now, from the other connections
    running: &'static str,
    /// The other connections on the server
    connections: &'static str,
    /// Locks a read left: advisory locks (PostgreSQL), the named lock (MySQL)
    locks_left: &'static str,
    /// A call to the function that takes such a lock
    sneaky: &'static str,
}

fn sql(kind: DbKind) -> Sql {
    let d = if kind == DbKind::Postgres { "qurry_mcp_load.d" } else { "qurry_mcp_load_d" };
    let join = |n: usize| {
        let names: Vec<String> = (0..n).map(|i| format!("t{i}")).collect();
        let from: Vec<String> = names.iter().map(|t| format!("{d} {t}")).collect();
        let sum: Vec<String> = names.iter().map(|t| format!("{t}.n")).collect();
        format!("select count(*) as qurry_mcp_slow from {} where {} < 0", from.join(", "), sum.join(" + "))
    };
    match kind {
        DbKind::Postgres => Sql {
            slow: join(11),
            moment: join(7),
            running: "select count(*) from pg_stat_activity where state = 'active' and query like '%as qurry_mcp_slow from%' and pid <> pg_backend_pid()",
            connections: "select count(*) from pg_stat_activity where backend_type = 'client backend' and pid <> pg_backend_pid()",
            locks_left: "select count(*) from pg_locks where locktype = 'advisory' and objid between 4242 and 4245",
            sneaky: "select qurry_mcp_load.sneaky()",
        },
        _ => Sql {
            slow: join(11),
            moment: join(7),
            running: "select count(*) from information_schema.processlist where info like '%as qurry_mcp_slow from%' and id <> connection_id()",
            connections: "select count(*) from information_schema.processlist where id <> connection_id() and user <> 'event_scheduler'",
            locks_left: "select count(*) from (select is_used_lock('qurry_mcp_load') as holder) l where holder is not null",
            sneaky: "select qurry_mcp_load_sneaky()",
        },
    }
}

/// The tests of this file count the statements and connections on their server: they run one at a time
static ONE_AT_A_TIME: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

async fn checks(server: Option<qurry_core::testenv::Server>) {
    let _one = ONE_AT_A_TIME.lock().await;
    let Some(server) = server else { return };
    let kind = server.cfg.kind;
    let dir = std::env::temp_dir().join(format!("qurry-mcp-load-{kind:?}-{}-{}", std::process::id(), std::time::UNIX_EPOCH.elapsed().unwrap().as_nanos()));
    let config = dir.join("config");
    let st = qurry_core::open_state(Some(config.clone())).unwrap();
    let mut cfg = server.cfg;
    (cfg.id, cfg.name, cfg.options.mcp) = ("load".into(), SOURCE.into(), Some("read".into()));
    st.save_connection(cfg, server.password, None).await.unwrap();
    // The test's own connection: the fixture, and what the server says is running. A console session, so one connection: the
    // pool would open more for samples in quick succession, and the server would count them as the MCP server's (#274)
    let run = |q: &str| st.run_query("load".into(), q.into(), None, Some("probe".into()));
    let count = async |q: &str| qurry_core::guard::impact_count(&run(q).await.unwrap_or_else(|e| panic!("{q}: {e}"))).unwrap_or_else(|| panic!("{q}"));
    let s = sql(kind);
    let pg = kind == DbKind::Postgres;
    let version = run("select version()").await.unwrap().rows[0][0].as_str().unwrap_or_default().to_string();
    let version = version.split_whitespace().take(2).collect::<Vec<_>>().join(" ");
    // FOR SHARE is MySQL 8.0's; 5.7 has LOCK IN SHARE MODE only
    let old_mysql = !pg && version.starts_with("5.");
    let mariadb = version.contains("MariaDB");
    let fixture: &[&str] = if pg {
        &[
            "drop schema if exists qurry_mcp_load cascade",
            "create schema qurry_mcp_load",
            "create table qurry_mcp_load.d (n int primary key)",
            "insert into qurry_mcp_load.d select generate_series(0, 9)",
            "create function qurry_mcp_load.sneaky() returns int language plpgsql as $$ begin perform pg_advisory_lock_shared(4245); return 1; end $$",
        ]
    } else {
        &[
            "drop table if exists qurry_mcp_load_d",
            "drop function if exists qurry_mcp_load_sneaky",
            "create table qurry_mcp_load_d (n int primary key)",
            "insert into qurry_mcp_load_d values (0), (1), (2), (3), (4), (5), (6), (7), (8), (9)",
            "create function qurry_mcp_load_sneaky() returns int deterministic no sql return get_lock('qurry_mcp_load', 0)",
        ]
    };
    for q in fixture {
        run(q).await.unwrap_or_else(|e| panic!("{q}: {e}"));
    }
    let extension = pg && run("create extension if not exists pg_stat_statements").await.is_ok();
    // Until `q` counts `want`, at most `wait`: how long it took, or None
    let until = async |q: &str, want: i64, wait: Duration| {
        let t = Instant::now();
        while t.elapsed() < wait {
            if count(q).await == want {
                return Some(t.elapsed());
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        None
    };
    let started = Duration::from_secs(15);
    let stops = Duration::from_secs(4);
    let mut m = Mcp::start(&dir, &config, &[]);
    assert!(!m.call("select 1").0);

    // #261, #265: refused before anything is sent
    let d = if pg { "qurry_mcp_load.d" } else { "qurry_mcp_load_d" };
    let mut refused: Vec<String> = if pg {
        ["pg_advisory_lock(4242)", "pg_advisory_lock_shared(4242)", "pg_try_advisory_lock_shared(4243)", "pg_advisory_xact_lock_shared(4244)", "pg_catalog.pg_advisory_unlock_all()", "pg_stat_statements_reset()"]
            .iter()
            .map(|f| format!("select {f}"))
            .chain([format!("select * from {d} for share"), format!("select * from {d} for key share skip locked"), format!("select * from {d} for update")])
            .collect()
    } else {
        vec![
            format!("select * from {d} lock in share mode"),
            format!("select * from {d} for update"),
            format!("select /*+ MAX_EXECUTION_TIME(600000) */ count(*) from {d}"),
            format!("select /*+ SET_VAR(max_execution_time = 0) */ count(*) from {d}"),
            "select get_lock('qurry_mcp_load', 0)".into(),
            "select sleep(1)".into(),
            "select @qurry_mcp_load := 1".into(),
            "select 1 into @qurry_mcp_load".into(),
            // MariaDB's way to lift the limit for one statement
            format!("set statement max_statement_time = 0 for select count(*) from {d}"),
        ]
    };
    if !pg && !old_mysql {
        refused.extend([format!("select * from {d} for share"), format!("select * from {d} for share of {d} skip locked")]);
    }
    let calls_before = if extension { count("select count(*) from pg_stat_statements").await } else { 0 };
    for q in &refused {
        let (err, t) = m.call(q);
        assert!(err && t.starts_with("Read-only mode:"), "{q}: {t}");
    }
    assert_eq!(count(s.locks_left).await, 0, "no lock left by a refused call");
    if extension {
        assert!(count("select count(*) from pg_stat_statements").await >= calls_before, "the statistics weren't reset");
    }
    // A locking read never starts: with the rows of a big join locked, another session's write would wait behind it
    if !pg {
        let share = if old_mysql { "lock in share mode" } else { "for share" };
        let id = m.query(&format!("{} {share}", s.slow.replace("count(*)", "t0.n")));
        let (err, t) = m.reply(id, Duration::from_secs(10)).expect("refused at once");
        assert!(err && t.contains("locks rows"), "{t}");
        if !old_mysql && !mariadb {
            println!("{kind:?} {version}: record locks of the locking read: {}", count("select count(*) from performance_schema.data_locks").await);
        }
    }

    // #265: a lock taken behind a name the check can't know is released before the connection is used again
    let (err, t) = m.call(s.sneaky);
    assert!(!err, "{t}");
    assert_eq!(count(s.locks_left).await, 0, "the function's session-level lock went with the read");
    assert!(!m.call("select 1").0);

    // #263: the client cancels a call
    let id = m.query(&s.slow);
    until(s.running, 1, started).await.expect("the statement runs");
    let t = Instant::now();
    m.cancel(id);
    let took = until(s.running, 0, stops).await.unwrap_or_else(|| panic!("still running {:?} after notifications/cancelled", t.elapsed()));
    println!("{kind:?} {version}: after notifications/cancelled the statement ran on for {took:?}");
    assert!(m.reply(id, Duration::from_millis(500)).is_none(), "a cancelled request gets no answer");
    assert!(!m.call("select 1").0, "the server answers on");

    // #271: a read that runs past 60 s is stopped there by the server's own limit (MySQL's max_execution_time, MariaDB's
    // max_statement_time; Qurry's own would stop it at 63 s)
    if !pg {
        let id = m.query(&s.slow);
        let t = Instant::now();
        let (err, text) = m.reply(id, Duration::from_secs(75)).expect("answered within 75 s");
        let took = t.elapsed();
        // At 60 s, before Qurry's own 63 s: the server's limit was set
        assert!(err && took > Duration::from_secs(55) && took < Duration::from_secs(62), "{took:?}: {text}");
        until(s.running, 0, stops).await.expect("not running after its answer");
        println!("{kind:?} {version}: a read past the limit answered after {took:?}: {text}");
        assert!(!m.call("select 1").0, "the server answers on");
    }

    // #263: at most 4 calls at once on a data source, the rest wait their turn and all answer
    let before = count(s.connections).await;
    let ids: Vec<u64> = (0..20).map(|_| m.query(&s.moment)).collect();
    // At once: in two samples in a row (MySQL's process list isn't one snapshot: a statement that ends and the next one that
    // starts can both be in it)
    let (mut peak, mut last, mut conns) = (0, 0, 0);
    // What the server showed when the most connections were open: said when a bound below fails (#274)
    let list = match pg {
        true => "select pid, state, application_name, left(coalesce(query, ''), 60) from pg_stat_activity where backend_type = 'client backend' and pid <> pg_backend_pid()",
        false => "select id, command, time, coalesce(state, ''), left(coalesce(info, ''), 60) from information_schema.processlist where id <> connection_id() and user <> 'event_scheduler'",
    };
    let (mut seen, mut before_list) = (String::new(), String::new());
    if let Ok(r) = run(list).await {
        before_list = format!("{:?}", r.rows);
    }
    let mut left = ids.clone();
    let t = Instant::now();
    while !left.is_empty() {
        assert!(t.elapsed() < Duration::from_secs(300), "{} calls unanswered", left.len());
        let now = count(s.running).await;
        peak = peak.max(now.min(last));
        last = now;
        let open = count(s.connections).await - before;
        if (open > conns || now > 4)
            && let Ok(r) = run(list).await
        {
            seen = format!("{now} running, {open} more: {:?}", r.rows);
        }
        conns = conns.max(open);
        left.retain(|id| match m.reply(*id, Duration::ZERO) {
            Some((err, t)) => {
                assert!(!err, "{t}");
                false
            }
            None => true,
        });
    }
    println!("{kind:?} {version}: 20 calls at once: {peak} statements running at once, {conns} more connections, all answered in {:?}", t.elapsed());
    assert!((1..=4).contains(&peak), "{peak} statements at once; before {before_list}; at the most {seen}");
    // The MCP server's 4, and a couple it may open meanwhile (20 calls used to open 19 more)
    assert!(conns <= 6, "{conns} more connections; before {before_list}; at the most {seen}");

    // #263: the client goes away (stdin closes): the call is cancelled and the server exits
    m.query(&s.slow);
    until(s.running, 1, started).await.expect("the statement runs");
    let t = Instant::now();
    m.stdin = None;
    let took = until(s.running, 0, Duration::from_secs(8)).await.unwrap_or_else(|| panic!("still running {:?} after stdin closed", t.elapsed()));
    assert!(m.exited(Duration::from_secs(8)), "the server exits after stdin closed");
    println!("{kind:?} {version}: after stdin closed the statement ran on for {took:?}, the process for {:?}", t.elapsed());

    // #263: the host stops the server (SIGTERM)
    #[cfg(unix)]
    {
        let mut m = Mcp::start(&dir, &config, &[]);
        m.query(&s.slow);
        until(s.running, 1, started).await.expect("the statement runs");
        let t = Instant::now();
        assert!(Command::new("kill").args(["-TERM", &m.child.id().to_string()]).status().unwrap().success());
        let took = until(s.running, 0, stops).await.unwrap_or_else(|| panic!("still running {:?} after SIGTERM", t.elapsed()));
        assert!(m.exited(Duration::from_secs(5)), "the server exits on SIGTERM");
        println!("{kind:?} {version}: after SIGTERM the statement ran on for {took:?}, the process for {:?}", t.elapsed());
    }

    for q in if pg { &["drop schema qurry_mcp_load cascade"][..] } else { &["drop table qurry_mcp_load_d", "drop function qurry_mcp_load_sneaky"][..] } {
        run(q).await.unwrap();
    }
    st.disconnect("load".into()).await.unwrap();
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
#[ignore]
async fn pg_guard_cancel_and_turns() {
    checks(qurry_core::testenv::pg()).await;
}

#[tokio::test]
#[ignore]
async fn mysql_guard_cancel_and_turns() {
    checks(qurry_core::testenv::my()).await;
}

#[tokio::test]
#[ignore]
async fn mariadb_guard_cancel_and_turns() {
    checks(qurry_core::testenv::mariadb()).await;
}

/// #263 review: an execute (--allow-write) the client cancels before its COMMIT stops on the server, rolls back and lets go of
/// the rows it locked at once (it used to run on to its end, the rows locked meanwhile)
async fn cancelled_write(kind: DbKind) {
    let _one = ONE_AT_A_TIME.lock().await;
    let Some(server) = qurry_core::testenv::server(kind) else { return };
    let dir = std::env::temp_dir().join(format!("qurry-mcp-write-{kind:?}-{}-{}", std::process::id(), std::time::UNIX_EPOCH.elapsed().unwrap().as_nanos()));
    let config = dir.join("config");
    let st = qurry_core::open_state(Some(config.clone())).unwrap();
    let mut cfg = server.cfg;
    (cfg.id, cfg.name, cfg.options.mcp) = ("write".into(), SOURCE.into(), Some("write".into()));
    st.save_connection(cfg, server.password, None).await.unwrap();
    // One connection for the test's own statements, as in checks
    let run = |q: &str| st.run_query("write".into(), q.into(), None, Some("probe".into()));
    let count = async |q: &str| qurry_core::guard::impact_count(&run(q).await.unwrap_or_else(|e| panic!("{q}: {e}"))).unwrap_or_else(|| panic!("{q}"));
    let pg = kind == DbKind::Postgres;
    for q in ["drop table if exists qurry_mcp_write_d", "drop table if exists qurry_mcp_write_w", "create table qurry_mcp_write_d (n int primary key)", "create table qurry_mcp_write_w (n int primary key)"] {
        run(q).await.unwrap_or_else(|e| panic!("{q}: {e}"));
    }
    for t in ["qurry_mcp_write_d", "qurry_mcp_write_w"] {
        run(&format!("insert into {t} values (0), (1), (2), (3), (4), (5), (6), (7), (8), (9)")).await.unwrap();
    }
    let names: Vec<String> = (0..11).map(|i| format!("t{i}")).collect();
    let from: Vec<String> = names.iter().map(|t| format!("qurry_mcp_write_d {t}")).collect();
    let sum: Vec<String> = names.iter().map(|t| format!("{t}.n")).collect();
    let slow = format!("update qurry_mcp_write_w set n = n where n = 2 and 0 < (select count(*) as qurry_mcp_slow from {} where {} < 0)", from.join(", "), sum.join(" + "));
    let (running, held) = match pg {
        true => (
            "select count(*) from pg_stat_activity where state = 'active' and query like '%as qurry_mcp_slow from%' and pid <> pg_backend_pid()",
            "select count(*) from pg_locks l join pg_class c on c.oid = l.relation where c.relname = 'qurry_mcp_write_w' and l.pid <> pg_backend_pid()",
        ),
        false => (
            "select count(*) from information_schema.processlist where info like '%as qurry_mcp_slow from%' and id <> connection_id()",
            "select count(*) from information_schema.innodb_trx where trx_mysql_thread_id <> connection_id()",
        ),
    };
    let until = async |q: &str, want: i64, wait: Duration| {
        let t = Instant::now();
        while t.elapsed() < wait {
            if count(q).await == want {
                return Some(t.elapsed());
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        None
    };
    let mut m = Mcp::start(&dir, &config, &["--allow-write"]);
    let id = m.execute(&["update qurry_mcp_write_w set n = n + 100 where n = 1".into(), slow]);
    until(running, 1, Duration::from_secs(15)).await.expect("the statement runs");
    assert!(count(held).await > 0, "the first item's row is locked");
    let t = Instant::now();
    m.cancel(id);
    let took = until(running, 0, Duration::from_secs(4)).await.unwrap_or_else(|| panic!("still running {:?} after notifications/cancelled", t.elapsed()));
    until(held, 0, Duration::from_secs(4)).await.unwrap_or_else(|| panic!("rows still locked {:?} after notifications/cancelled", t.elapsed()));
    println!("{kind:?}: after notifications/cancelled the execute ran on for {took:?}");
    assert_eq!(count("select count(*) from qurry_mcp_write_w where n = 101").await, 0, "rolled back");
    assert!(m.reply(id, Duration::from_millis(500)).is_none(), "a cancelled request gets no answer");
    // The server writes on
    let id = m.execute(&["update qurry_mcp_write_w set n = n + 100 where n = 1".into()]);
    let (err, t) = m.reply(id, Duration::from_secs(20)).expect("answered");
    assert!(!err, "{t}");
    assert_eq!(count("select count(*) from qurry_mcp_write_w where n = 101").await, 1);
    drop(m);
    for q in ["drop table qurry_mcp_write_d", "drop table qurry_mcp_write_w"] {
        run(q).await.unwrap();
    }
    st.disconnect("write".into()).await.unwrap();
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
#[ignore]
async fn pg_cancelled_write_stops() {
    cancelled_write(DbKind::Postgres).await;
}

#[tokio::test]
#[ignore]
async fn mysql_cancelled_write_stops() {
    cancelled_write(DbKind::Mysql).await;
}
