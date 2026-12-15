//! #281: each PostgreSQL database the explorer shows has its "n of m" schema count without being expanded (the GUI's badge), read
//! once on connect and again only when the list can have changed
use crate::testkit::Harness;
use crate::tree::{Node, NodeKind};
use qurry_core::meta::SchemaInfo;
use qurry_core::store::{ConnectionConfig, Scope, SCOPE_DEFAULT};

fn db(conn: &str, name: &str, hint: &str) -> Node {
    Node { key: format!("{conn}|{name}"), label: name.into(), hint: hint.into(), kind: NodeKind::Db, conn: conn.into(), db: Some(name.into()), schema: None, name: None, expandable: true }
}

fn schemas() -> Vec<SchemaInfo> {
    [("public", false), ("sales", false), ("pg_catalog", true)].map(|(n, s)| SchemaInfo { name: n.into(), is_system: s }).to_vec()
}

/// A database row shows its schemas the scope shows of all, before "default"; Refresh on the source drops what was read, and a read
/// that fails (nothing listens on port 1) leaves no count
#[tokio::test]
async fn database_rows_show_their_schema_count() {
    let mut h = Harness::new().await;
    let cfg = serde_json::from_value(serde_json::json!({
        "id": "pg", "name": "local pg", "kind": "postgres", "host": "127.0.0.1", "port": 1, "user": "u", "database": "shop",
        "scope": { "databases": ["shop", "app"], "schemas": { "app": ["public"] } }
    }))
    .unwrap();
    h.app.state.save_connection(cfg, None, None).await.unwrap();
    h.app.reload_conns();
    h.settle().await;
    h.app.tree.children.insert("pg".into(), vec![db("pg", "shop", "default"), db("pg", "app", "")]);
    h.app.tree.expanded.insert("pg".into());
    for d in ["shop", "app"] {
        h.app.schema_lists.insert(format!("pg::{d}"), schemas());
    }
    let s = h.screen(120, 12);
    assert!(s.contains("shop 2 of 3 · default"), "{s}");
    assert!(s.contains("app 1 of 3"), "{s}");

    // Collapsed, so Refresh doesn't list the databases again here
    h.app.tree.expanded.remove("pg");
    let root = h.app.tree.roots[0].clone();
    h.app.refresh_node(&root);
    assert!(h.app.schema_lists.is_empty(), "Refresh reads them again");
    // Read again and failed: no count, the rows stay
    h.app.tree.expanded.insert("pg".into());
    h.app.tree.children.insert("pg".into(), vec![db("pg", "shop", "default"), db("pg", "app", "")]);
    h.app.schema_lists.insert("pg::shop".into(), schemas());
    h.app.read_shown_schemas("pg");
    while !h.app.schema_lists.is_empty() {
        h.step().await;
    }
    let s = h.screen(120, 12);
    assert!(s.contains("shop default") && s.contains("app") && !s.contains(" of "), "{s}");
}

/// On a real PostgreSQL (QURRY_TEST_PG=host:port:user:db[:password]): connecting logs in to each shown database for its count, and
/// to no hidden one; CREATE SCHEMA in a console counts at once; a schema dropped elsewhere counts after a reconnect
#[tokio::test]
#[ignore]
async fn pg_shown_databases_have_schema_counts_on_connect() {
    let Some(pg) = qurry_core::testenv::pg() else { return };
    let (shown, hidden) = ("qurry_281_shown", "qurry_281_hidden");
    let mut h = Harness::new().await;
    let st = h.app.state.clone();
    let scope = Scope { databases: Some(vec![SCOPE_DEFAULT.into(), shown.into()]), schemas: Default::default() };
    st.save_connection(ConnectionConfig { id: "t".into(), name: "pg".into(), scope, ..pg.cfg }, pg.password, None).await.unwrap();
    for d in [shown, hidden] {
        let r = st.run_query("t".into(), format!("create database {d}"), None, None).await;
        assert!(r.as_ref().is_ok() || r.as_ref().unwrap_err().to_string().contains("exist"), "{:?}", r.err());
    }
    st.run_query(format!("t::{shown}"), "drop schema if exists s281".into(), None, None).await.unwrap();
    st.disconnect("t".into()).await.unwrap();
    h.app.reload_conns();
    h.settle().await;

    let node = |h: &Harness| h.app.tree.children.get("t").and_then(|ns| ns.iter().find(|n| n.label == shown).cloned());
    let count = async |h: &mut Harness, want: &dyn Fn(&str) -> bool| {
        for _ in 0..100 {
            h.settle().await;
            if let Some(c) = node(h).and_then(|n| h.app.schema_count(&n))
                && want(&c)
            {
                return c;
            }
        }
        panic!("no count: {}", h.app.status);
    };
    h.app.connect("t");
    let before = count(&mut h, &|_| true).await;
    let n = node(&h).unwrap();
    assert!(!h.app.tree.expanded.contains(&n.key), "not expanded");
    assert!(h.screen(160, 20).contains(&format!("{shown} {before}")), "{}", h.screen(160, 20));
    // #281 asks for one login per shown database on connect: the shown one is logged in to, the hidden one never
    let pools: Vec<String> = st.pools.read().await.keys().cloned().collect();
    assert!(pools.contains(&format!("t::{shown}")) && !pools.iter().any(|k| k.ends_with(hidden)), "{pools:?}");

    let (a, b) = before.split_once(" of ").map(|(a, b)| (a.parse::<usize>().unwrap(), b.parse::<usize>().unwrap())).unwrap();
    let id = h.app.restore_console("t", shown.into(), "console".into(), "create schema s281").unwrap();
    let i = h.app.tab_index(id).unwrap();
    h.app.activate(i);
    h.key("F5");
    let made = format!("{} of {}", a + 1, b + 1);
    assert_eq!(count(&mut h, &|c| c == made).await, made);

    // Dropped elsewhere (not through this app), then the connection is lost and comes back: read again
    st.run_query(format!("t::{shown}"), "drop schema s281".into(), None, None).await.unwrap();
    h.app.close_tab_now(h.app.active);
    st.disconnect("t".into()).await.unwrap();
    h.app.reload_conns();
    h.settle().await;
    st.connect("t".into()).await.unwrap();
    h.app.reload_conns();
    assert_eq!(count(&mut h, &|c| c == before).await, before);

    st.disconnect("t".into()).await.unwrap();
    for d in [shown, hidden] {
        st.run_query("t".into(), format!("drop database {d}"), None, None).await.unwrap();
    }
    st.disconnect("t".into()).await.unwrap();
}
