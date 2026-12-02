//! Errors (#240): one line where they happen, i for Error Details with the whole text (y copies it, Esc closes)
use crate::app::{Focus, Popup, TabKind, ERROR_DETAILS};
use crate::testkit::Harness;
use qurry_shared::error_text::{with_fields, ServerFields};

/// The core's text for PostgreSQL's DROP refused for dependent objects, with its fields
fn drop_error() -> String {
    let f = ServerFields {
        code: Some("2BP01".into()),
        severity: Some("ERROR".into()),
        detail: Some("constraint orders_user_id_fkey on table orders depends on table users".into()),
        hint: Some("Use DROP ... CASCADE to drop the dependent objects too.".into()),
        ..Default::default()
    };
    with_fields("error returned from database: cannot drop table users because other objects depend on it", &f)
}

fn details(h: &Harness) -> Option<&str> {
    match &h.app.popup {
        Some(Popup::Message { title, text } | Popup::Note { title, text, .. }) if title == ERROR_DETAILS => Some(text),
        _ => None,
    }
}

#[tokio::test]
async fn output_error_is_one_line_and_i_opens_its_details() {
    let mut h = Harness::new().await;
    h.console_tab();
    if let TabKind::Console(c) = &mut h.app.tabs[h.app.active].kind {
        c.log(false, "> drop table users".into());
        c.log(true, drop_error());
    }
    h.app.status = drop_error();
    h.app.focus = Focus::Grid;
    let s = h.screen(120, 24);
    // DataGrip's way: the SQLSTATE in brackets, the severity, the message; DETAIL and HINT only in Details
    assert!(s.contains("✗ [2BP01] ERROR: cannot drop table users because other objects depend on it  i details"), "{s}");
    assert!(!s.contains("orders_user_id_fkey") && !s.contains('\u{1e}'), "{s}");
    // The status line says the line only
    assert!(s.lines().last().unwrap().contains("[2BP01] ERROR: cannot drop table users"), "{s}");
    h.key("i");
    let text = details(&h).expect("Error Details");
    assert!(text.contains("  Detail: constraint orders_user_id_fkey on table orders depends on table users\n  Hint: Use DROP ... CASCADE"), "{text}");
    let s = h.screen(120, 24);
    assert!(s.contains("Error Details (Esc)") && s.contains("y copy · Esc close"), "{s}");
    // y copies the whole text and the popup stays
    h.key("y");
    assert!(details(&h).is_some() && h.app.status.starts_with("Copied 3 lines"), "{}", h.app.status);
    h.key("Esc");
    assert!(h.app.popup.is_none());
}

#[tokio::test]
async fn a_failed_load_more_is_one_line_and_its_details_have_the_statement() {
    let mut h = Harness::new().await;
    h.console_tab();
    let res = qurry_core::db::QueryResult { columns: vec![qurry_core::db::ColumnInfo { name: "id".into(), type_name: "INT8".into() }], rows: (0..5).map(|i| vec![serde_json::json!(i)]).collect(), rows_affected: 0, truncated: true, elapsed_ms: 1, has_result_set: true, in_transaction: false, warning: None, editable: None, notices: vec![], cut: vec![], paging: Default::default() };
    let why = qurry_shared::errors::more_rows_failed("the data source reconnected and it was read in a transaction. Run the query again to load more rows. The transaction (Manual mode or BEGIN) ended with the old connection, so the next rows might not line up.");
    if let TabKind::Console(c) = &mut h.app.tabs[h.app.active].kind {
        let mut g = crate::grid::Grid::new(res);
        g.more_error = Some(why);
        c.results.ran(0, Some(0), None, "select id from t".into(), "select id from t".into(), "t".into(), g);
    }
    h.app.focus = Focus::Grid;
    // The reason in the line (#240 review), cut with … at 80 columns; at 160 what to do follows it, dimmer
    let s = h.screen(80, 24);
    assert!(s.lines().any(|l| l.contains("✗ Couldn't load more rows: the data") && l.contains("…  i details")), "{s}");
    let s = h.screen(200, 24);
    assert!(s.contains("✗ Couldn't load more rows: the data source reconnected and it was read in a transaction. Run the query again to load more rows.  i details"), "{s}");
    // Narrower, what to do gives way first
    let s = h.screen(160, 24);
    assert!(s.contains("it was read in a transaction. Run the query aga…  i details"), "{s}");
    h.key("i");
    let text = details(&h).expect("Error Details");
    assert!(text.starts_with("Couldn't load more rows: the data source reconnected and it was read in a transaction.\n\nRun the query again") && text.ends_with("Statement:\nselect id from t"), "{text}");
}

#[tokio::test]
async fn a_tree_load_error_is_one_line_and_i_opens_it() {
    let mut h = Harness::new().await;
    h.app.tree.children.insert("c".into(), vec![crate::tree::Node::info("c", "c", format!("⚠ {}", qurry_shared::errors::needs_tls_pg()))]);
    h.app.tree.roots.push(crate::tree::Node { key: "c".into(), label: "lan".into(), hint: String::new(), kind: crate::tree::NodeKind::Conn, conn: "c".into(), db: None, schema: None, name: None, expandable: true });
    h.app.tree.expanded.insert("c".into());
    h.app.focus = Focus::Tree;
    h.app.tree.sel = h.app.tree.visible().iter().position(|(_, n)| n.key == "c|info").unwrap();
    let s = h.screen(120, 24);
    // Its first sentence only, cut at the explorer's edge; the rest is behind i
    assert!(s.contains("⚠ The server didn't set") && !s.contains("It may be an old server"), "{s}");
    h.key("i");
    assert!(details(&h).is_some_and(|t| t.contains("It may be an old server")), "{:?}", h.app.popup.is_some());
}
