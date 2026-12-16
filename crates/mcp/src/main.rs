//! Qurry MCP server (stdio, JSON-RPC 2.0). Uses the same engine (qurry-core) and the same Data Sources as the GUI·TUI.
//!
//! Read-only by default: PG/MySQL run a single statement inside a READ ONLY transaction, Redis allows read commands only.
//! `--allow-write` adds the `execute` tool (Read-only and Production Data Sources still never take it).
//! MCP exposure is set per Data Source (Options › MCP: Off / Read / Read & write — store::McpAccess). Hidden sources are not listed and cannot be connected to.
//!
//! A call stops when the client cancels it (notifications/cancelled), closes stdin or stops the server (SIGTERM, SIGINT, SIGHUP):
//! its future is dropped, and a read running on PostgreSQL or MySQL is cancelled on the server (qurry_core's read_limit). At most
//! SOURCE_CALLS calls run at once on one data source (Server::turn).
mod mask;
mod tools;

use qurry_core::app::AppState;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::{Mutex, oneshot};

const SERVER_NAME: &str = "qurry";
const PROTOCOLS: [&str; 3] = ["2025-06-18", "2025-03-26", "2024-11-05"];
/// After stdin closed, how long the calls still running may take to answer (a script that pipes its requests in and reads the
/// answers) before they are cancelled like any other call of a client that went away
const STDIN_CLOSED_GRACE: Duration = Duration::from_secs(2);
/// How long the server takes to stop its calls before it exits: their statements' cancels (qurry_core's read_limit sends them
/// within 2 s) and the answers being written
const STOP_WITHIN: Duration = Duration::from_secs(3);
/// Auto-disconnect of a data source that sets none (#270): an MCP server runs for days, and a source it used once kept its
/// connection and tunnel (an AWS SSM session is kept open) all that time
const IDLE_DISCONNECT: Duration = Duration::from_secs(15 * 60);

struct Server {
    state: Arc<AppState>,
    allow_write: bool,
    /// Data source id → the turns of the calls on it (Server::turn)
    turns: std::sync::Mutex<HashMap<String, Arc<tokio::sync::Semaphore>>>,
}

/// The calls under way: the request's id as JSON (`#n` for a message without one) → the call's own number and the sender whose
/// drop stops it
type Running = Arc<std::sync::Mutex<HashMap<String, (u64, oneshot::Sender<()>)>>>;

/// A call starts under `key`: its number (`end` takes it) and what says it was stopped
fn start(running: &Running, key: &str, n: u64) -> oneshot::Receiver<()> {
    let (stop, stopped) = oneshot::channel();
    running.lock().unwrap().insert(key.to_string(), (n, stop));
    stopped
}

/// Call `n` ended: it leaves the map, unless a later request took its id (a client may send the id again once it has the answer)
fn end(running: &Running, key: &str, n: u64) {
    let mut all = running.lock().unwrap();
    if all.get(key).is_some_and(|(m, _)| *m == n) {
        all.remove(key);
    }
}

/// One line from the client: a request, a notification or a batch of them
async fn answer(server: Arc<Server>, msg: Result<Value, serde_json::Error>) -> Option<Value> {
    match msg {
        Ok(Value::Array(batch)) => {
            let mut v = vec![];
            for m in batch {
                if let Some(r) = handle(server.clone(), m).await {
                    v.push(r);
                }
            }
            if v.is_empty() { None } else { Some(Value::Array(v)) }
        }
        Ok(m) => handle(server, m).await,
        Err(e) => Some(json!({ "jsonrpc": "2.0", "id": null, "error": { "code": -32700, "message": format!("Parse error: {e}") } })),
    }
}

/// The signal that stops the server (an MCP host stopping it, the terminal closing), as its number
async fn stop_signal() -> i32 {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let kinds = [SignalKind::terminate(), SignalKind::interrupt(), SignalKind::hangup()];
        if let (Ok(mut term), Ok(mut int), Ok(mut hup)) = (signal(kinds[0]), signal(kinds[1]), signal(kinds[2])) {
            return tokio::select! {
                _ = term.recv() => kinds[0].as_raw_value(),
                _ = int.recv() => kinds[1].as_raw_value(),
                _ = hup.recv() => kinds[2].as_raw_value(),
            };
        }
    }
    std::future::pending().await
}

async fn handle(server: Arc<Server>, msg: Value) -> Option<Value> {
    let method = msg.get("method").and_then(|m| m.as_str()).unwrap_or("").to_string();
    let params = msg.get("params").cloned().unwrap_or(Value::Null);
    let id = msg.get("id").cloned()?; // Notifications get no response
    let result: Result<Value, (i64, String)> = match method.as_str() {
        "initialize" => {
            let asked = params.get("protocolVersion").and_then(|v| v.as_str()).unwrap_or(PROTOCOLS[0]);
            let ver = if PROTOCOLS.contains(&asked) { asked } else { PROTOCOLS[0] };
            Ok(json!({
                "protocolVersion": ver,
                "capabilities": { "tools": { "listChanged": false } },
                "serverInfo": { "name": SERVER_NAME, "version": env!("CARGO_PKG_VERSION") },
                "instructions": format!(
                    "Qurry: database tools for the data sources configured in the Qurry app (PostgreSQL, MySQL, Redis and driver databases; SSH tunnels supported). \
                     Start with list_data_sources, then list_objects / describe_table / search_objects, and query for data. \
                     To find rows by meaning, use list_rag_indexes and semantic_search. {}",
                    if server.allow_write { "Write access is enabled via the execute tool." } else { "The server is read-only: query runs one statement in a READ ONLY transaction (PostgreSQL, MySQL) or one read command (Redis)." }
                )
            }))
        }
        "ping" => Ok(json!({})),
        "tools/list" => Ok(json!({ "tools": server.tools() })),
        "tools/call" => {
            let name = params.get("name").and_then(|v| v.as_str()).unwrap_or("").to_string();
            let args = params.get("arguments").cloned().unwrap_or(json!({}));
            Ok(match server.contents(&name, &args).await {
                Ok(items) => {
                    let text = |v: Value| match v {
                        Value::String(s) => s,
                        other => serde_json::to_string_pretty(&other).unwrap_or_default(),
                    };
                    json!({ "content": items.into_iter().map(|v| json!({ "type": "text", "text": text(v) })).collect::<Vec<_>>(), "isError": false })
                }
                Err(err) => json!({ "content": [{ "type": "text", "text": err }], "isError": true }),
            })
        }
        "resources/list" => Ok(json!({ "resources": [] })),
        "prompts/list" => Ok(json!({ "prompts": [] })),
        other => Err((-32601, format!("Method not found: {other}"))),
    };
    Some(match result {
        Ok(r) => json!({ "jsonrpc": "2.0", "id": id, "result": r }),
        Err((code, m)) => json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": m } }),
    })
}

#[tokio::main]
async fn main() -> std::io::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "-h" || a == "--help") {
        eprintln!("qurry-mcp [--allow-write] [--config-dir DIR] [--verbose]\n\nMCP server (stdio) exposing the Qurry data sources. Read-only unless --allow-write.\n\nClaude Code:  claude mcp add qurry -- {}", args[0]);
        return Ok(());
    }
    let dir = args.iter().position(|a| a == "--config-dir").and_then(|i| args.get(i + 1)).map(std::path::PathBuf::from);
    // stdout is for the protocol only. Engine logs (stderr) only with --verbose
    qurry_core::QUIET.store(!args.iter().any(|a| a == "--verbose"), std::sync::atomic::Ordering::Relaxed);
    qurry_core::SANDBOX.store(true, std::sync::atomic::Ordering::Relaxed);
    qurry_core::logfile::init("mcp", dir.as_deref());
    let mut state = qurry_core::open_state(dir).map_err(|e| std::io::Error::other(e.to_string()))?;
    state.mcp = true;
    state.default_auto_disconnect = Some(IDLE_DISCONNECT);
    // AWS SSM tunnels run the aws CLI: stop it when the host stops this server (below) or it panics
    qurry_core::ssm::kill_on_panic();
    qurry_core::logfile::log_panics();
    let state = Arc::new(state);
    let server = Arc::new(Server { state: state.clone(), allow_write: args.iter().any(|a| a == "--allow-write"), turns: Default::default() });
    // keep-alive / auto-disconnect
    {
        let st = state.clone();
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(std::time::Duration::from_secs(5)).await;
                qurry_core::app::housekeeping(&st).await;
            }
        });
    }
    let out = Arc::new(Mutex::new(tokio::io::stdout()));
    let mut lines = BufReader::new(tokio::io::stdin()).lines();
    let mut tasks = tokio::task::JoinSet::new();
    let running = Running::default();
    let (mut unnamed, mut calls) = (0u64, 0u64);
    let signal = stop_signal();
    tokio::pin!(signal);
    let signalled = loop {
        let line = tokio::select! {
            line = lines.next_line() => line?,
            code = &mut signal => break Some(code),
            // Ended calls leave the set as they end
            Some(_) = tasks.join_next() => continue,
        };
        let Some(line) = line else { break None };
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let msg = serde_json::from_str::<Value>(line);
        let field = |k: &str| msg.as_ref().ok().and_then(|m| m.get(k));
        // The client gave up on a request: stop it, and answer nothing (it reads no answer any more)
        if field("method").and_then(|m| m.as_str()) == Some("notifications/cancelled") {
            let id = field("params").and_then(|p| p.get("requestId")).map(|id| id.to_string());
            running.lock().unwrap().remove(&id.unwrap_or_default());
            continue;
        }
        let key = field("id").map(|id| id.to_string()).unwrap_or_else(|| {
            unnamed += 1;
            format!("#{unnamed}")
        });
        calls += 1;
        let n = calls;
        let stopped = start(&running, &key, n);
        let (server, out, running) = (server.clone(), out.clone(), running.clone());
        // Handle each request separately (so a long query doesn't block other requests)
        tasks.spawn(async move {
            tokio::select! {
                reply = answer(server, msg) => {
                    if let Some(r) = reply {
                        let mut o = out.lock().await;
                        let _ = o.write_all(format!("{r}\n").as_bytes()).await;
                        let _ = o.flush().await;
                    }
                }
                // Stopped: the call's future is dropped here, never in the middle of writing an answer. An execute's COMMIT, once
                // sent, still ends (qurry_core's read_limit::finish): only its answer is dropped
                _ = stopped => {}
            }
            end(&running, &key, n);
        });
    };
    if signalled.is_none() {
        let _ = tokio::time::timeout(STDIN_CLOSED_GRACE, async { while tasks.join_next().await.is_some() {} }).await;
    }
    // Nobody reads the answers any more: stop the calls, and wait for their statements' cancels to reach the servers (the apps'
    // quit, AppState::cancel_running)
    running.lock().unwrap().clear();
    let _ = tokio::time::timeout(STOP_WITHIN, async {
        while tasks.join_next().await.is_some() {}
        state.cancel_running().await;
    })
    .await;
    qurry_core::ssm::kill_all();
    match signalled {
        Some(code) => std::process::exit(128 + code),
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::tests::{server_with, source};
    use crate::tools::MAX_ROWS;
    use qurry_core::explain::explain_sql;
    use qurry_core::store::DbKind;

    /// A request that ended leaves the map without stopping a later one the client sent with the same id once it had the answer
    /// (it used to remove whatever was under the id, and the later call stopped with no answer)
    #[test]
    fn an_ended_call_leaves_a_reused_id_running() {
        let running = Running::default();
        let mut first = start(&running, "1", 1);
        let mut second = start(&running, "1", 2);
        assert!(first.try_recv().is_err(), "the first one's sender was replaced");
        end(&running, "1", 1);
        assert_eq!(second.try_recv(), Err(oneshot::error::TryRecvError::Empty), "the second call still runs");
        end(&running, "1", 2);
        assert!(running.lock().unwrap().is_empty());
        assert_eq!(second.try_recv(), Err(oneshot::error::TryRecvError::Closed));
    }

    #[tokio::test]
    async fn new_tools_are_listed_read_only() {
        let (server, dir) = server_with(&[]);
        let r = handle(Arc::new(server), json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" })).await.unwrap();
        let tools = r["result"]["tools"].as_array().unwrap();
        for name in ["get_erd", "dba_report", "explain"] {
            let t = tools.iter().find(|t| t["name"] == name).unwrap_or_else(|| panic!("{name} listed"));
            assert_eq!(t["annotations"]["readOnlyHint"], json!(true), "{name}");
        }
        let d = tools.iter().find(|t| t["name"] == "dba_report").unwrap()["description"].as_str().unwrap().to_string();
        for id in ["sessions", "locks", "slow_queries", "table_sizes", "table_bloat", "index_bloat", "fragmentation", "unused_indexes", "duplicate_indexes", "fk_without_index", "vacuum", "vacuum_progress", "wraparound", "replication", "server", "settings", "roles", "grants"] {
            assert!(d.contains(id), "{id}: {d}");
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Real servers (one at a time): QURRY_TEST_PG=host:port:user:db (trust auth; pg_stat_statements preloaded with
    /// pg_stat_statements.track=all), cargo test -p qurry-mcp pg_dba_erd_explain -- --ignored
    #[tokio::test]
    #[ignore]
    async fn pg_dba_erd_explain() {
        let Some(pg) = qurry_core::testenv::var("QURRY_TEST_PG") else { return };
        let pg: Vec<&str> = pg.split(':').collect();
        let mut c = source("pg", "Demo PG", Some("read"), false).config;
        (c.host, c.port, c.user, c.database) = (pg[0].into(), pg[1].parse().unwrap(), pg[2].into(), pg[3].into());
        let (server, dir) = server_with(&[]);
        server.state.save_connection(c, None, None).await.unwrap();
        let server = Arc::new(server);
        let st = server.state.clone();
        let run = |q: &str| st.run_query("pg".into(), q.into(), None, None);
        run("create extension if not exists pg_stat_statements").await.unwrap();
        run("drop schema if exists qurry_mcp cascade").await.unwrap();
        run("create schema qurry_mcp").await.unwrap();
        run("create table qurry_mcp.customers (id int primary key, name text)").await.unwrap();
        run("create table qurry_mcp.orders (id int primary key, customer_id int references qurry_mcp.customers(id), total numeric)").await.unwrap();
        run("insert into qurry_mcp.customers select g, 'c' || g from generate_series(1, 500) g").await.unwrap();
        run("select pg_stat_statements_reset()").await.unwrap();
        let call = |name: &'static str, a: Value| {
            let s = server.clone();
            async move { handle(s, json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": { "name": name, "arguments": a } })).await.unwrap()["result"].clone() }
        };
        let text = |r: &Value, i: usize| r["content"][i]["text"].as_str().unwrap_or_default().to_string();

        // Literals in a statement MCP ran show as ? in slow_queries
        let q = call("query", json!({ "data_source": "Demo PG", "sql": "select name from qurry_mcp.customers where name = 'secret-lit-7731' or id = 918273" })).await;
        assert_eq!(q["isError"], json!(false), "{q}");
        let r = call("dba_report", json!({ "data_source": "Demo PG", "report": "slow_queries" })).await;
        let t = text(&r, 0);
        assert!(t.contains("qurry_mcp.customers") && !t.contains("secret-lit-7731") && !t.contains("918273") && !t.contains("\"actions\""), "{t}");
        assert!(t.contains("\"title\": \"Slow Queries (Top 100)\""), "{t}");
        // A running session's text (another client's, as MCP refuses pg_sleep): literals masked
        let sleeper = {
            let st = st.clone();
            tokio::spawn(async move { st.run_query("pg".into(), "select pg_sleep(3), 'secret-lit-4410' as s, 55501 as n".into(), None, None).await.map_err(|e| e.to_string()) })
        };
        tokio::time::sleep(std::time::Duration::from_millis(800)).await;
        let t = text(&call("dba_report", json!({ "data_source": "Demo PG", "report": "sessions" })).await, 0);
        assert!(t.contains("select pg_sleep(?), ? as s, ? as n") && !t.contains("secret-lit-4410") && !t.contains("55501"), "{t}");
        sleeper.await.unwrap().unwrap();

        // ERD with its foreign key
        let erd = call("get_erd", json!({ "data_source": "Demo PG", "schemas": ["qurry_mcp"] })).await;
        let v: Value = serde_json::from_str(&text(&erd, 0)).unwrap();
        assert_eq!(v["foreign_keys"][0]["from_table"], "orders");
        assert!(v["mermaid"].as_str().unwrap().contains("customers ||--o{ orders"), "{v}");

        // explain: the text plan as before, then the analysis
        let sql = "select * from qurry_mcp.customers c join qurry_mcp.orders o on o.customer_id = c.id where c.id > 10";
        let r = call("explain", json!({ "data_source": "Demo PG", "sql": sql })).await;
        let before = st.run_read_only("pg".into(), format!("EXPLAIN (FORMAT TEXT) {sql}"), MAX_ROWS).await.unwrap();
        let before: Vec<&str> = before.rows.iter().filter_map(|row| row[0].as_str()).collect();
        assert_eq!(text(&r, 0), before.join("\n"));
        let a: Value = serde_json::from_str(&text(&r, 1)).unwrap();
        assert_eq!(a["plan_analysis"]["basis"], "cost");
        assert!(a["plan_analysis"]["plan"]["op"].is_string(), "{a}");
        assert_eq!(r["content"].as_array().unwrap().len(), 2);

        // analyze: the statement runs once (the text plan); the analysis is by cost. pg_stat_statements (track = all) counts a call for
        // the nested statement of a plain EXPLAIN too, which never runs it: its rows only grow with a run (count(*): one row each)
        let counted = "select count(*) from qurry_mcp.customers where id > 7";
        let ran = || async {
            let q = "select coalesce(sum(rows), 0)::int8 from pg_stat_statements where not toplevel and query like '%select count(*) from qurry_mcp.customers where id > $1'";
            st.run_query("pg".into(), q.into(), None, None).await.unwrap().rows[0][0].as_i64().unwrap()
        };
        let n0 = ran().await;
        let r = call("explain", json!({ "data_source": "Demo PG", "sql": counted, "analyze": true })).await;
        assert!(text(&r, 0).contains("actual time"), "{r}");
        assert_eq!(serde_json::from_str::<Value>(&text(&r, 1)).unwrap()["plan_analysis"]["basis"], "cost");
        assert_eq!(ran().await, n0 + 1, "executed once");

        // The consoles' statements (the GUI and the TUI send them through AppState::run_query): JSON plans that parse, with actual
        // rows under Analyze
        for analyze in [false, true] {
            let r = run(&explain_sql(&format!("{counted};"), DbKind::Postgres, analyze, true).unwrap()).await.unwrap();
            let cell = r.rows[0][0].clone();
            let p = qurry_core::plan::parse_pg(&cell.as_str().map(String::from).unwrap_or_else(|| cell.to_string())).unwrap();
            assert_eq!(p.actual_rows.is_some(), analyze, "{p:?}");
        }

        run("drop schema qurry_mcp cascade").await.unwrap();
        server.state.disconnect("pg".into()).await.unwrap();
        let _ = std::fs::remove_dir_all(dir);
    }

    /// `query` on PostgreSQL (#242 review): values with no decoder come as the server's text, read inside the READ ONLY
    /// transaction without running a domain's CHECK (it would take an advisory lock); a value over 64 KB is cut and listed, and
    /// an answer stops before 4 MB of values, truncated with a note on how to get the rest (#270). QURRY_TEST_PG=host:port:user:db cargo test -p qurry-mcp pg_query_text_is_bounded -- --ignored
    #[tokio::test]
    #[ignore]
    async fn pg_query_text_is_bounded_and_runs_no_user_code() {
        let Some(pg) = qurry_core::testenv::var("QURRY_TEST_PG") else { return };
        let pg: Vec<&str> = pg.split(':').collect();
        let mut c = source("pg", "Demo PG", Some("read"), false).config;
        (c.host, c.port, c.user, c.database) = (pg[0].into(), pg[1].parse().unwrap(), pg[2].into(), pg[3].into());
        let (server, dir) = server_with(&[]);
        server.state.save_connection(c, None, None).await.unwrap();
        let server = Arc::new(server);
        let st = server.state.clone();
        let run = |q: &str| st.run_query("pg".into(), q.into(), None, None);
        for q in [
            "drop schema if exists qurry_mcpev cascade",
            "create schema qurry_mcpev",
            "create function qurry_mcpev.chk(int) returns bool language plpgsql as $$ begin perform pg_catalog.pg_advisory_lock_shared(4243, $1); return true; end $$",
            "create domain qurry_mcpev.d as int check (qurry_mcpev.chk(value))",
            "create table qurry_mcpev.t (id int primary key, ds qurry_mcpev.d[], iv interval)",
            "insert into qurry_mcpev.t values (1, '{1,2,3}', '1 day 02:00:00')",
        ] {
            run(q).await.unwrap();
        }
        // The insert's own CHECK locked on its connection: a new pool
        st.disconnect("pg".into()).await.unwrap();
        let call = |name: &'static str, a: Value| {
            let s = server.clone();
            async move { handle(s, json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": { "name": name, "arguments": a } })).await.unwrap()["result"].clone() }
        };
        let query = |sql: &'static str| call("query", json!({ "data_source": "Demo PG", "sql": sql, "limit": 1000 }));
        let answer = |r: &Value| serde_json::from_str::<Value>(r["content"][0]["text"].as_str().unwrap_or_default()).unwrap_or_default();

        let r = query("select * from qurry_mcpev.t").await;
        assert_eq!(r["isError"], json!(false), "{r}");
        assert_eq!(answer(&r)["rows"], json!([[1, "{1,2,3}", "1 day 02:00:00"]]));
        let locks = run("select count(*) from pg_locks where locktype = 'advisory' and classid = 4243").await.unwrap();
        assert_eq!(locks.rows[0][0], json!(0), "the domain's CHECK ran");

        let long = answer(&query("select 1, array(select generate_series(1, 30000))").await);
        assert_eq!((long["cut"].clone(), long["rows"][0][1].as_str().map(str::len)), (json!([[0, 1]]), Some(64 << 10)));
        // 100 rows of 60,000 bytes: the 69 that fit 4 MB, read no further
        let big = query("select repeat('x', 60000) from generate_series(1, 100)").await;
        assert_eq!(big["isError"], json!(false), "{big}");
        let big = answer(&big);
        assert_eq!((big["row_count"].clone(), big["truncated"].clone()), (json!(69), json!(true)), "{}", big["note"]);
        assert!(big["note"].as_str().unwrap().starts_with("Stopped after 69 rows: an answer holds at most 4 MB of values"), "{}", big["note"]);
        assert!(answer(&query("select 1").await).get("note").is_none());
        let wide = answer(&query("select repeat('x', 100000) from generate_series(1, 3)").await);
        assert_eq!((wide["row_count"].clone(), wide["cut"].as_array().map(Vec::len), wide.get("note")), (json!(3), Some(3), None), "cut values count as cut");

        run("drop schema qurry_mcpev cascade").await.unwrap();
        server.state.disconnect("pg".into()).await.unwrap();
        let _ = std::fs::remove_dir_all(dir);
    }

    /// QURRY_TEST_MY=host:port:user:password:db, cargo test -p qurry-mcp mysql_dba_and_explain -- --ignored
    #[tokio::test]
    #[ignore]
    async fn mysql_dba_and_explain() {
        let Some(my) = qurry_core::testenv::var("QURRY_TEST_MY") else { return };
        let my: Vec<&str> = my.split(':').collect();
        let mut c = source("my", "Demo MySQL", Some("read"), false).config;
        c.kind = DbKind::Mysql;
        (c.host, c.port, c.user, c.database) = (my[0].into(), my[1].parse().unwrap(), my[2].into(), my[4].into());
        let (server, dir) = server_with(&[]);
        server.state.save_connection(c, Some(my[3].into()), None).await.unwrap();
        let server = Arc::new(server);
        let call = |name: &'static str, a: Value| {
            let s = server.clone();
            async move { handle(s, json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": { "name": name, "arguments": a } })).await.unwrap()["result"].clone() }
        };
        let text = |r: &Value| r["content"][0]["text"].as_str().unwrap_or_default().to_string();
        // Another client's statement (MySQL keeps no digest of MCP's prepared ones)
        server.state.run_query("my".into(), "select 'secret-lit-3321' as s, 77123 as n".into(), None, None).await.unwrap();
        let t = text(&call("dba_report", json!({ "data_source": "Demo MySQL", "report": "slow_queries" })).await);
        assert!(t.contains("SELECT ? AS") && !t.contains("secret-lit-3321") && !t.contains("77123"), "{t}");
        let sleeper = {
            let st = server.state.clone();
            tokio::spawn(async move { st.run_query("my".into(), "select sleep(3), 'secret-lit-9090' as s, _utf8mb4'secret-lit-9191' as u".into(), None, None).await.map_err(|e| e.to_string()) })
        };
        tokio::time::sleep(std::time::Duration::from_millis(800)).await;
        let t = text(&call("dba_report", json!({ "data_source": "Demo MySQL", "report": "sessions" })).await);
        assert!(t.contains("select sleep(?), ? as s, ? as u") && !t.contains("secret-lit-9"), "{t}");
        sleeper.await.unwrap().unwrap();
        // explain: one content item, the rows as before
        let r = call("explain", json!({ "data_source": "Demo MySQL", "sql": "select 1" })).await;
        assert_eq!(r["content"].as_array().unwrap().len(), 1, "{r}");
        assert!(text(&r).contains("\"columns\""), "{r}");
        let r = call("explain", json!({ "data_source": "Demo MySQL", "sql": "select 1;", "analyze": true })).await;
        assert!(text(&r).contains("actual time"), "{r}");
        // The consoles' statements through AppState::run_query (the GUI's and the TUI's path)
        for analyze in [false, true] {
            let r = server.state.run_query("my".into(), explain_sql("select 1;", DbKind::Mysql, analyze, true).unwrap(), None, None).await.unwrap();
            assert!(r.has_result_set && !r.rows.is_empty(), "{r:?}");
        }
        server.state.disconnect("my".into()).await.unwrap();
        let _ = std::fs::remove_dir_all(dir);
    }

    /// `query` on MySQL (#270): an answer stops before 4 MB of values, truncated with a note, and the source answers the next
    /// query (the connection left with rows unread is closed). Runs on 5.7 too.
    /// QURRY_TEST_MY=host:port:user:password:db cargo test -p qurry-mcp mysql_query_is_bounded -- --ignored
    #[tokio::test]
    #[ignore]
    async fn mysql_query_is_bounded() {
        let Some(my) = qurry_core::testenv::var("QURRY_TEST_MY") else { return };
        let my: Vec<&str> = my.split(':').collect();
        let mut c = source("my", "Demo MySQL", Some("read"), false).config;
        c.kind = DbKind::Mysql;
        (c.host, c.port, c.user, c.database) = (my[0].into(), my[1].parse().unwrap(), my[2].into(), my[4].into());
        let (server, dir) = server_with(&[]);
        server.state.save_connection(c, Some(my[3].into()), None).await.unwrap();
        let server = Arc::new(server);
        let query = |sql: &'static str| {
            let s = server.clone();
            async move {
                let r = handle(s, json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": { "name": "query", "arguments": { "data_source": "Demo MySQL", "sql": sql, "limit": 1000 } } })).await.unwrap();
                let text = r["result"]["content"][0]["text"].as_str().unwrap().to_string();
                serde_json::from_str::<Value>(&text).unwrap_or_else(|_| panic!("{text}"))
            }
        };
        let ten = "(select 0 n union all select 1 union all select 2 union all select 3 union all select 4 union all select 5 union all select 6 union all select 7 union all select 8 union all select 9)";
        let sql: &'static str = format!("select repeat('x', 60000) as v from {ten} a, {ten} b").leak();
        // 100 rows of 60,000 bytes: the 69 that fit 4 MB
        let big = query(sql).await;
        assert_eq!((big["row_count"].clone(), big["truncated"].clone()), (json!(69), json!(true)), "{}", big["note"]);
        assert!(big["note"].as_str().unwrap().starts_with("Stopped after 69 rows"), "{}", big["note"]);
        let one = query("select 1 as one").await;
        assert_eq!((one["rows"].clone(), one.get("note")), (json!([[1]]), None));
        server.state.disconnect("my".into()).await.unwrap();
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Only the SQLite driver (cargo build --manifest-path drivers/sqlite/Cargo.toml --target-dir target), cargo test -p qurry-mcp
    /// sqlite_explain -- --ignored
    #[tokio::test]
    #[ignore]
    async fn sqlite_explain() {
        let (server, dir) = server_with(&[]);
        std::fs::create_dir_all(&dir).unwrap();
        let mut c = source("lite", "Demo SQLite", Some("read"), false).config;
        (c.kind, c.host, c.port, c.user, c.database) = (DbKind::Sqlite, String::new(), 0, String::new(), dir.join("app.db").to_string_lossy().into());
        server.state.save_connection(c, None, None).await.unwrap();
        let server = Arc::new(server);
        let st = server.state.clone();
        st.run_query("lite".into(), "create table t (id integer primary key, name text)".into(), None, None).await.unwrap();
        let call = |name: &'static str, a: Value| {
            let s = server.clone();
            async move { handle(s, json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": { "name": name, "arguments": a } })).await.unwrap()["result"].clone() }
        };
        let r = call("explain", json!({ "data_source": "Demo SQLite", "sql": "select * from t where id = 1;" })).await;
        assert!(r["content"][0]["text"].as_str().unwrap().contains("SEARCH t USING INTEGER PRIMARY KEY"), "{r}");
        let r = call("explain", json!({ "data_source": "Demo SQLite", "sql": "select * from t", "analyze": true })).await;
        assert_eq!(r["isError"], json!(true), "{r}");
        assert_eq!(r["content"][0]["text"], "SQLite has no Explain that runs the statement: use Explain without Analyze");
        // The consoles' statement through AppState::run_query (the GUI's and the TUI's path)
        let r = st.run_query("lite".into(), explain_sql("select * from t where id = 1;", DbKind::Sqlite, false, true).unwrap(), None, None).await.unwrap();
        assert!(r.rows.iter().flatten().any(|v| v.as_str().is_some_and(|s| s.contains("SEARCH t"))), "{r:?}");
        st.disconnect("lite".into()).await.unwrap();
        let _ = std::fs::remove_dir_all(dir);
    }
}
