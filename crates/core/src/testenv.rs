//! Real servers for the ignored tests, read one way by every core test module:
//! QURRY_TEST_PG=host:port:user:db[:password] · QURRY_TEST_MY=host:port:user:password:db · QURRY_TEST_MARIADB (as QURRY_TEST_MY).
//! Unset: None and one `skipped: <VAR> is unset (<format>)` line on stderr, and the test returns without running.
//! Core's own tests and, through the `testenv` feature (a dev-dependency only), the TUI and MCP tests read it.

use crate::store::{ConnectionConfig, DbKind};

/// A test server: the data source to save or connect with, and its password
pub struct Server {
    pub cfg: ConnectionConfig,
    pub password: Option<String>,
}

/// The test server of a kind: QURRY_TEST_PG for PostgreSQL, QURRY_TEST_MY for MySQL
pub fn server(kind: DbKind) -> Option<Server> {
    match kind {
        DbKind::Postgres => pg(),
        DbKind::Mysql => my(),
        k => panic!("no test server variable for {k:?}"),
    }
}

/// QURRY_TEST_PG=host:port:user:db[:password] (the password is the rest of the line, so it may hold ':')
pub fn pg() -> Option<Server> {
    var("QURRY_TEST_PG").map(|e| parse_pg(&e))
}

/// QURRY_TEST_MY=host:port:user:password:db
pub fn my() -> Option<Server> {
    my_from("QURRY_TEST_MY")
}

/// QURRY_TEST_MARIADB=host:port:user:password:db: a MariaDB, for what differs there from MySQL
pub fn mariadb() -> Option<Server> {
    my_from("QURRY_TEST_MARIADB")
}

/// Another MySQL in the QURRY_TEST_MY format (e.g. QURRY_TEST_MY_NOTLS)
pub fn my_from(name: &str) -> Option<Server> {
    var(name).map(|e| parse_my(name, &e))
}

/// A test server variable; unset, the test says it skipped (visible with --nocapture) and gets None
pub fn var(name: &str) -> Option<String> {
    let v = std::env::var(name).ok();
    if v.is_none() {
        let format = match name {
            "QURRY_TEST_PG" => "host:port:user:db[:password]",
            "QURRY_TEST_REDIS" => "host:port",
            "QURRY_TEST_REDIS_AUTH" => "host:port:password (a server with requirepass)",
            "QURRY_TEST_REDIS_TLS" => "host:port:password (certificates in QURRY_TEST_TLS_DIR)",
            "QURRY_TEST_REDIS_SENTINEL" => "sentinel-host:port:master-name:password",
            "QURRY_TEST_REDIS_CLUSTER" => "host:port,host:port (two of its masters)",
            _ => "host:port:user:password:db",
        };
        eprintln!("skipped: {name} is unset ({format})");
    }
    v
}

/// One MySQL connection to the test server, made the way the app connects (crate::db::connect): TLS when the server's TLS works
/// with rustls, plaintext only because the server is on this machine. A bare sqlx URL insists on TLS once the server offers it,
/// and MySQL 5.7's TLS doesn't agree with rustls (HandshakeFailure)
pub async fn my_conn(s: &Server) -> sqlx::MySqlConnection {
    match crate::db::connect(&s.cfg, s.password.as_deref()).await.expect("connect to QURRY_TEST_MY") {
        crate::db::Pool::My(p) => p.acquire().await.expect("a MySQL connection").detach(),
        _ => unreachable!(),
    }
}

/// Turns on what my_open_tx reads (MySQL 5.7 has it off by default). Run them before the transaction begins
pub const MY_SEE_TX: [&str; 2] = [
    "update performance_schema.setup_instruments set enabled = 'YES' where name = 'transaction'",
    "update performance_schema.setup_consumers set enabled = 'YES' where name = 'events_transactions_current'",
];

/// The transaction MySQL connection `pid` has open: one row, its number in that connection (the next transaction has another), or
/// no row. Not information_schema.innodb_trx: InnoDB refreshes it only after 100 ms without a read, server-wide, so while other
/// tests read it, it misses a transaction that is open and still lists one that ended
pub fn my_open_tx(pid: i64) -> String {
    format!("select e.event_id from performance_schema.events_transactions_current e join performance_schema.threads t on t.thread_id = e.thread_id where t.processlist_id = {pid} and e.state = 'ACTIVE'")
}

/// Whether the server is MySQL older than `min` (MariaDB counts its versions differently and is never older here):
/// for tests whose statements need a newer MySQL than the one under test (the compat job runs 5.7)
pub async fn mysql_older_than(c: &mut sqlx::MySqlConnection, min: [u32; 3]) -> bool {
    let v: String = sqlx::query_scalar("SELECT VERSION()").fetch_one(c).await.expect("SELECT VERSION()");
    let nums: Vec<u32> = v.split(['.', '-']).take(3).map(|n| n.parse().unwrap_or(0)).collect();
    !v.to_lowercase().contains("mariadb") && nums.as_slice() < min.as_slice()
}

/// A QURRY_TEST_PG line (also a server that isn't there, for tests that fail before connecting)
pub fn parse_pg(e: &str) -> Server {
    let p: Vec<&str> = e.splitn(5, ':').collect();
    assert!(p.len() >= 4, "QURRY_TEST_PG must be host:port:user:db[:password], not {e:?}");
    Server { cfg: cfg(DbKind::Postgres, "QURRY_TEST_PG", p[0], p[1], p[2], p[3]), password: p.get(4).map(|s| s.to_string()) }
}

fn parse_my(var: &str, e: &str) -> Server {
    let p: Vec<&str> = e.split(':').collect();
    assert!(p.len() == 5, "{var} must be host:port:user:password:db, not {e:?}");
    Server { cfg: cfg(DbKind::Mysql, var, p[0], p[1], p[2], p[4]), password: Some(p[3].into()) }
}

fn cfg(kind: DbKind, var: &str, host: &str, port: &str, user: &str, database: &str) -> ConnectionConfig {
    ConnectionConfig {
        id: "test".into(),
        name: "test".into(),
        kind,
        host: host.into(),
        port: port.parse().unwrap_or_else(|_| panic!("{var}: the port {port:?} is not a number")),
        user: user.into(),
        database: database.into(),
        color: None,
        ssh: None,
        password_saved: false,
        ssh_secret_saved: false,
        scope: Default::default(),
        read_only: false,
        options: Default::default(),
        ssl: None,
        redis: None,
        ssm: None,
        password_command: String::new(),
        password_reuse_secs: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_the_documented_formats() {
        let s = parse_pg("127.0.0.1:55433:postgres:postgres");
        assert_eq!((s.cfg.kind, s.cfg.host.as_str(), s.cfg.port, s.cfg.user.as_str(), s.cfg.database.as_str(), s.password), (DbKind::Postgres, "127.0.0.1", 55433, "postgres", "postgres", None));
        assert_eq!(parse_pg("h:5432:u:d:p:w").password.as_deref(), Some("p:w"));
        let s = parse_my("QURRY_TEST_MY", "127.0.0.1:13306:root:dbtool:shop");
        assert_eq!((s.cfg.kind, s.cfg.port, s.cfg.user.as_str(), s.cfg.database.as_str(), s.password.as_deref()), (DbKind::Mysql, 13306, "root", "shop", Some("dbtool")));
    }

    #[test]
    #[should_panic(expected = "QURRY_TEST_PG: the port \"x\" is not a number")]
    fn a_bad_port_says_which_variable() {
        parse_pg("h:x:u:d");
    }

    #[test]
    #[should_panic(expected = "QURRY_TEST_MY must be host:port:user:password:db")]
    fn a_short_mysql_line_says_the_format() {
        parse_my("QURRY_TEST_MY", "h:3306:root:shop");
    }
}
