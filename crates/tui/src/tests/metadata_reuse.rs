//! #270: metadata read once is used again: a table tab's columns and key when only its sort or filter changes, a source's
//! completion metadata by all its consoles, until Refresh, a reconnect or a schema change run here
use crate::app::{TabKind, TableCols};
use crate::testkit::Harness;
use qurry_core::store::{ConnectionConfig, DbKind};

async fn connected(kind: DbKind) -> Option<(Harness, ConnectionConfig, Option<String>)> {
    let s = qurry_core::testenv::server(kind)?;
    let h = Harness::new().await;
    let cfg = ConnectionConfig { id: "t".into(), name: "demo".into(), ..s.cfg };
    h.app.state.save_connection(cfg.clone(), s.password.clone(), None).await.unwrap();
    let mut h = h;
    h.app.reload_conns();
    h.settle().await;
    Some((h, cfg, s.password))
}

async fn settle_until(h: &mut Harness, done: impl Fn(&Harness) -> bool) {
    for _ in 0..100 {
        if done(h) {
            return;
        }
        h.settle().await;
    }
    panic!("not done: {}", h.app.status);
}

/// A sort or a WHERE reads only the rows: the key and the columns read on open stay (here marked, to see they aren't read again);
/// Reload (r) reads them again
async fn table_tab_keeps_its_metadata(kind: DbKind) {
    let Some((mut h, cfg, _)) = connected(kind).await else { return };
    let st = h.app.state.clone();
    let db = qurry_core::sql::default_db(&cfg);
    let schema = if kind == DbKind::Mysql { db.clone() } else { "public".into() };
    st.run_query("t".into(), "drop table if exists qurry_270_tab".into(), None, None).await.unwrap();
    st.run_query("t".into(), "create table qurry_270_tab (id int primary key, name varchar(20))".into(), None, None).await.unwrap();
    st.run_query("t".into(), "insert into qurry_270_tab values (1, 'a'), (2, 'b')".into(), None, None).await.unwrap();
    h.app.open_table("t", db.clone(), schema.clone(), "qurry_270_tab".into(), "table".into());
    let id = h.app.tabs[h.app.active].id;
    let tab = |h: &Harness| match &h.app.tabs.iter().find(|t| t.id == id).unwrap().kind {
        TabKind::Table(tt) => (tt.running, tt.pk.clone(), tt.grid.as_ref().map(|g| g.result.rows.len())),
        _ => unreachable!(),
    };
    settle_until(&mut h, |h| !tab(h).0 && tab(h).2 == Some(2)).await;
    assert_eq!(tab(&h).1, ["id"]);
    let key = (h.app.tabs[h.app.active].target.clone(), schema, "qurry_270_tab".to_string());
    let mark = |h: &mut Harness| {
        h.app.table_cols.insert(key.clone(), TableCols::Loaded(vec![], vec!["marked".into()]));
        if let Some(TabKind::Table(tt)) = h.app.tabs.iter_mut().find(|t| t.id == id).map(|t| &mut t.kind) {
            tt.pk = vec!["marked".into()];
        }
    };
    let marked = |h: &Harness| matches!(h.app.table_cols.get(&key), Some(TableCols::Loaded(_, f)) if f == &["marked"]);

    mark(&mut h);
    h.app.sort_table(id);
    settle_until(&mut h, |h| !tab(h).0).await;
    h.settle().await;
    assert_eq!(tab(&h).1, ["marked"], "sorting kept the key");
    assert!(marked(&h));
    h.app.input_filter(id, false);
    h.type_str("id > 1");
    h.key("Enter");
    settle_until(&mut h, |h| !tab(h).0 && tab(h).2 == Some(1)).await;
    h.settle().await;
    assert_eq!(tab(&h).1, ["marked"], "a WHERE kept the key");
    assert!(marked(&h));

    h.app.reload_table(id);
    settle_until(&mut h, |h| !tab(h).0 && tab(h).1 == ["id"]).await;
    assert!(!marked(&h), "Reload reads the columns again");

    st.run_query("t".into(), "drop table qurry_270_tab".into(), None, None).await.unwrap();
    st.disconnect("t".into()).await.unwrap();
}

#[tokio::test]
#[ignore]
async fn pg_table_tab_keeps_its_metadata() {
    table_tab_keeps_its_metadata(DbKind::Postgres).await
}

#[tokio::test]
#[ignore]
async fn my_table_tab_keeps_its_metadata() {
    table_tab_keeps_its_metadata(DbKind::Mysql).await
}

/// A table made elsewhere shows in the consoles' completion after Refresh on the source; one made by a console of this app at once
async fn completion_is_fresh_after_refresh_and_ddl(kind: DbKind) {
    let Some((mut h, cfg, password)) = connected(kind).await else { return };
    let st = h.app.state.clone();
    let (outside, made) = ("qurry_270_outside", "qurry_270_made");
    for t in [outside, made] {
        st.run_query("t".into(), format!("drop table if exists {t}"), None, None).await.unwrap();
    }
    h.app.connect("t");
    h.settle().await;
    h.app.open_console("t", None, None);
    let target = h.app.tabs[h.app.active].target.clone();
    let has = |h: &Harness, t: &str| h.app.completion.get(&target).map(|m| m.tables.iter().any(|x| x.name == t));
    settle_until(&mut h, |h| has(h, outside).is_some()).await;

    // Made by another program: not seen until Refresh
    let dir = std::env::temp_dir().join(format!("qurry-tui-test-{}", uuid::Uuid::new_v4()));
    let other = qurry_core::open_state(Some(dir.clone())).unwrap();
    other.save_connection(ConnectionConfig { id: "o".into(), ..cfg }, password, None).await.unwrap();
    other.run_query("o".into(), format!("create table {outside} (id int)"), None, None).await.unwrap();
    h.app.open_console("t", None, None);
    h.settle().await;
    assert_eq!(has(&h, outside), Some(false), "the second console uses what the first read");
    let root = h.app.tree.roots.iter().find(|n| n.conn == "t").unwrap().clone();
    h.app.refresh_node(&root);
    h.app.load_completion(target.clone());
    settle_until(&mut h, |h| has(h, outside) == Some(true)).await;

    // Made in a console here: at once
    let db = h.app.tabs[h.app.active].db.clone();
    let id = h.app.restore_console("t", db, "console".into(), &format!("create table {made} (id int)")).unwrap();
    let i = h.app.tab_index(id).unwrap();
    h.app.activate(i);
    h.key("F5");
    settle_until(&mut h, |h| has(h, made) != Some(false)).await;
    h.app.load_completion(target.clone());
    settle_until(&mut h, |h| has(h, made) == Some(true)).await;

    for t in [outside, made] {
        st.run_query("t".into(), format!("drop table {t}"), None, None).await.unwrap();
    }
    other.disconnect("o".into()).await.unwrap();
    st.disconnect("t".into()).await.unwrap();
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
#[ignore]
async fn pg_completion_is_fresh_after_refresh_and_ddl() {
    completion_is_fresh_after_refresh_and_ddl(DbKind::Postgres).await
}

#[tokio::test]
#[ignore]
async fn my_completion_is_fresh_after_refresh_and_ddl() {
    completion_is_fresh_after_refresh_and_ddl(DbKind::Mysql).await
}
