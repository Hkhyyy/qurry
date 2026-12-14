//! #251: closing a tab, reloading a table, deleting a workspace or quitting with pending grid edits asks first (app/pending.rs):
//! s submits, d discards, n / Esc keeps everything, one question for every tab it concerns
use crate::app::{Action, Popup, TabKind};
use crate::testkit::Harness;
use qurry_core::db::QueryResult;
use std::sync::Mutex;

fn one_row() -> QueryResult {
    QueryResult { columns: vec![], rows: vec![], rows_affected: 1, truncated: false, elapsed_ms: 1, has_result_set: false, in_transaction: false, warning: None, editable: None, notices: vec![], cut: vec![], paging: Default::default() }
}

/// A data source T whose statements go to `db`, and table tabs on it
async fn source(db: crate::app::FakeDb) -> Harness {
    let mut h = Harness::new().await;
    let cfg: qurry_core::store::ConnectionConfig = serde_json::from_value(serde_json::json!({
        "id": "test", "name": "T", "kind": "postgres", "host": "127.0.0.1", "port": 1, "user": "u", "database": "d"
    }))
    .unwrap();
    h.app.state.store.save(&cfg).unwrap();
    h.app.reload_conns();
    h.settle().await;
    h.app.fake_db = Some(db);
    h
}

/// A table tab with row 1's name changed to `to`
fn edited(h: &mut Harness, table: &str, to: &str) -> u64 {
    let id = h.table_tab(table, &["id", "name"], &[&["1", "a"], &["2", "b"]], &["id"]);
    h.key("Right");
    h.key("Enter");
    h.key("Backspace");
    h.type_str(to);
    h.key("Enter");
    id
}

fn question(h: &Harness) -> &str {
    let Some(Popup::Pending { text, .. }) = &h.app.popup else { panic!("no question: {}", h.app.status) };
    text
}

fn pending(h: &Harness) -> usize {
    h.app.tabs.iter().map(|t| match &t.kind {
        TabKind::Table(tt) => tt.grid.as_ref().map_or(0, |g| g.pending()),
        _ => 0,
    }).sum()
}

#[tokio::test]
async fn closing_a_table_with_an_edit_asks_n_keeps_d_closes_s_submits_and_closes() {
    static SEEN: Mutex<Vec<String>> = Mutex::new(Vec::new());
    fn record(q: &str) -> Result<QueryResult, String> {
        SEEN.lock().unwrap().push(q.into());
        Ok(one_row())
    }
    let mut h = source(record).await;
    edited(&mut h, "users", "x");
    h.app.run_action(Action::CloseTab);
    assert_eq!(question(&h), "1 pending change(s) are not saved to the database. Submit or discard them before closing?");
    assert!(h.screen(100, 30).contains("s submit · d discard · n / Esc cancel"), "{}", h.screen(100, 30));
    // Enter answers nothing
    h.key("Enter");
    assert!(matches!(h.app.popup, Some(Popup::Pending { .. })));
    h.key("Esc");
    assert_eq!((h.app.tabs.len(), pending(&h)), (1, 1));
    h.app.run_action(Action::CloseTab);
    h.key("s");
    h.settle().await;
    assert_eq!(*SEEN.lock().unwrap(), ["UPDATE public.users SET name = 'x' WHERE id = '1'"]);
    assert!(h.app.tabs.is_empty());

    edited(&mut h, "users", "y");
    h.app.run_action(Action::CloseTab);
    h.key("d");
    assert!(h.app.tabs.is_empty());
    assert_eq!(SEEN.lock().unwrap().len(), 1, "nothing more was saved");
}

#[tokio::test]
async fn quitting_asks_once_for_every_tab_and_submits_each_then_quits() {
    static SEEN: Mutex<Vec<String>> = Mutex::new(Vec::new());
    fn record(q: &str) -> Result<QueryResult, String> {
        SEEN.lock().unwrap().push(q.into());
        Ok(one_row())
    }
    let mut h = source(record).await;
    edited(&mut h, "users", "x");
    edited(&mut h, "orders", "y");
    h.app.run_action(Action::Quit);
    assert_eq!(
        question(&h),
        "2 pending change(s) are not saved to the database. Submit or discard them before quitting?\n\n  users · 1 pending change(s)\n  orders · 1 pending change(s)"
    );
    h.key("s");
    h.settle().await;
    assert_eq!(*SEEN.lock().unwrap(), ["UPDATE public.users SET name = 'x' WHERE id = '1'", "UPDATE public.orders SET name = 'y' WHERE id = '1'"]);
    assert!(h.app.quit);
}

#[tokio::test]
async fn a_submit_that_fails_says_why_and_neither_quits_nor_drops_the_edits() {
    fn fail(_: &str) -> Result<QueryResult, String> {
        Err("permission denied for table users".into())
    }
    let mut h = source(fail).await;
    edited(&mut h, "users", "x");
    h.app.run_action(Action::Quit);
    h.key("s");
    h.settle().await;
    let Some(Popup::Message { title, text }) = &h.app.popup else { panic!("no notice: {}", h.app.status) };
    assert_eq!(title, "Submit failed");
    assert!(text.starts_with("permission denied for table users"), "{text}");
    assert!(!h.app.quit);
    assert_eq!(pending(&h), 1);
}

#[tokio::test]
async fn reloading_a_table_with_an_edit_asks_and_discard_reloads_without_it() {
    let mut h = source(|_| Ok(one_row())).await;
    edited(&mut h, "users", "x");
    h.key("r");
    assert_eq!(question(&h), "1 pending change(s) are not saved to the database. Submit or discard them before reloading?");
    h.key("d");
    assert_eq!(pending(&h), 0);
}

/// A console in a transaction closes with it: its edits can only be discarded (a Submit would roll back with it), in one question
#[tokio::test]
async fn closing_a_console_in_a_transaction_with_an_edit_can_only_discard() {
    let mut h = source(|_| Ok(one_row())).await;
    let id = edited(&mut h, "users", "x");
    // The table tab stands in for the console's grid: the same edits, moved into a console in Manual mode with a transaction open
    let grid = match &mut h.app.tab_mut(id).unwrap().kind {
        TabKind::Table(tt) => tt.grid.take().unwrap(),
        _ => unreachable!(),
    };
    h.app.close_tab_now(h.app.active);
    h.console_tab();
    if let TabKind::Console(c) = &mut h.app.tabs[h.app.active].kind {
        c.tx_manual = true;
        c.in_tx = true;
        let sql = "select * from users".to_string();
        c.results.ran(10, None, None, sql.clone(), sql, "users".into(), grid);
    }
    h.app.run_action(Action::CloseTab);
    assert_eq!(
        question(&h),
        "1 pending change(s) are not saved to the database. Discard them before closing?\n\n1 console(s) have uncommitted changes: closing rolls them back."
    );
    assert!(h.screen(100, 30).contains("d discard · n / Esc cancel"));
    h.key("s");
    assert!(matches!(h.app.popup, Some(Popup::Pending { .. })), "s isn't an answer here");
    h.key("d");
    assert!(h.app.tabs.is_empty());
}

/// While a Submit is on its way, a second ⌃w or ⌃q doesn't ask again: the same edits are never sent twice
#[tokio::test]
async fn a_second_close_or_quit_while_submitting_asks_nothing_and_sends_nothing() {
    static SEEN: Mutex<Vec<String>> = Mutex::new(Vec::new());
    fn record(q: &str) -> Result<QueryResult, String> {
        SEEN.lock().unwrap().push(q.into());
        Ok(one_row())
    }
    let mut h = source(record).await;
    edited(&mut h, "users", "x");
    h.app.run_action(Action::CloseTab);
    h.key("s");
    for a in [Action::CloseTab, Action::Quit] {
        h.app.run_action(a);
        assert!(h.app.popup.is_none(), "asked again");
        assert_eq!(h.app.status, "The edits are being submitted: try again when that's done");
    }
    assert!(!h.app.quit);
    h.settle().await;
    assert_eq!(SEEN.lock().unwrap().len(), 1);
    assert!(h.app.tabs.is_empty());
}

/// A new WHERE or a sort asks first; Cancel leaves the filter, the order and the edit as they were
#[tokio::test]
async fn a_new_where_or_sort_asks_first_and_cancel_changes_nothing() {
    let mut h = source(|_| Ok(one_row())).await;
    let id = edited(&mut h, "users", "x");
    h.app.input_filter(id, false);
    h.type_str("id > 1");
    h.key("Enter");
    assert_eq!(question(&h), "1 pending change(s) are not saved to the database. Submit or discard them before reloading?");
    h.key("Esc");
    h.app.sort_table(id);
    assert!(matches!(h.app.popup, Some(Popup::Pending { .. })));
    h.key("Esc");
    let tt = h.table(id);
    assert_eq!((tt.where_.as_str(), tt.order.as_str()), ("", ""));
    assert_eq!(pending(&h), 1);
}

/// Quitting with a console in a transaction among them: s saves the table's edits, the console's roll back with it (marked)
#[tokio::test]
async fn quitting_with_a_console_in_a_transaction_submits_the_others() {
    static SEEN: Mutex<Vec<String>> = Mutex::new(Vec::new());
    fn record(q: &str) -> Result<QueryResult, String> {
        SEEN.lock().unwrap().push(q.into());
        Ok(one_row())
    }
    let mut h = source(record).await;
    let id = edited(&mut h, "orders", "o");
    let grid = match &mut h.app.tab_mut(id).unwrap().kind {
        TabKind::Table(tt) => tt.grid.take().unwrap(),
        _ => unreachable!(),
    };
    h.app.close_tab_now(h.app.active);
    edited(&mut h, "users", "x");
    h.console_tab();
    if let TabKind::Console(c) = &mut h.app.tabs[h.app.active].kind {
        c.in_tx = true;
        let sql = "select * from orders".to_string();
        c.results.ran(10, None, None, sql.clone(), sql, "orders".into(), grid);
    }
    h.app.run_action(Action::Quit);
    assert!(question(&h).contains("\n  users · 1 pending change(s)\n  console · 1 pending change(s) · rolled back\n"), "{}", question(&h));
    h.key("s");
    h.settle().await;
    assert_eq!(*SEEN.lock().unwrap(), ["UPDATE public.users SET name = 'x' WHERE id = '1'"]);
    assert!(h.app.quit);
}

/// The active console, as if a run were under way (`writes`: with a statement that changes data)
fn running(h: &mut Harness, writes: bool) {
    if let TabKind::Console(c) = &mut h.app.tabs[h.app.active].kind {
        (c.running, c.run_writes) = (true, writes);
    }
}

fn confirm(h: &Harness) -> &str {
    let Some(Popup::Confirm { text, .. }) = &h.app.popup else { panic!("no question: {}", h.app.status) };
    text
}

/// #262: quitting while a statement runs asks (quitting stops it on the server); n keeps it running, y quits. Nothing running:
/// it quits at once, as before
#[tokio::test]
async fn quitting_while_a_statement_runs_asks_first() {
    let mut h = source(|_| Ok(one_row())).await;
    h.console_tab();
    running(&mut h, false);
    h.app.run_action(Action::Quit);
    assert_eq!(confirm(&h), "1 statement is still running: quitting stops it.\n\nQuit?");
    h.key("n");
    assert!(!h.app.quit && h.app.popup.is_none());
    // A table loading in another tab counts too; a run that changes data says what stopping it does
    running(&mut h, true);
    h.table_tab("users", &["id"], &[&["1"]], &["id"]);
    if let TabKind::Table(tt) = &mut h.app.tabs[h.app.active].kind {
        tt.running = true;
    }
    h.app.run_action(Action::Quit);
    assert_eq!(confirm(&h), "2 statements are still running: quitting stops them. 1 of them may change data: what a stopped one has done so far is rolled back.\n\nQuit?");
    let s = h.screen(120, 30);
    assert!(s.contains("2 statements are still running: quitting stops them."), "{s}");
    h.key("y");
    assert!(h.app.quit);

    let mut h = source(|_| Ok(one_row())).await;
    h.console_tab();
    h.app.run_action(Action::Quit);
    assert!(h.app.quit && h.app.popup.is_none());
}

/// One question for all of it: the running statements are named with the open transaction, and with the unsaved edits
#[tokio::test]
async fn quitting_names_running_statements_in_the_same_question() {
    let mut h = source(|_| Ok(one_row())).await;
    h.console_tab();
    running(&mut h, true);
    if let TabKind::Console(c) = &mut h.app.tabs[h.app.active].kind {
        c.in_tx = true;
    }
    h.app.run_action(Action::Quit);
    assert_eq!(confirm(&h), "1 statement is still running: quitting stops it. It may change data: what it has done so far is rolled back.\n\n1 console(s) have uncommitted changes. Roll them back and quit?");
    h.key("Esc");
    edited(&mut h, "users", "x");
    h.app.run_action(Action::Quit);
    assert!(question(&h).starts_with("1 pending change(s) are not saved to the database."), "{}", question(&h));
    assert!(question(&h).ends_with("quitting rolls them back.\n\n1 statement is still running: quitting stops it. It may change data: what it has done so far is rolled back."), "{}", question(&h));
    assert!(!h.screen(120, 30).contains("Terminal too small"));
    h.key("d");
    assert!(h.app.quit);
}

/// Under 'Terminal too small' no question can show: the message says a statement runs, and the quit key twice stops it and quits
#[tokio::test]
async fn too_small_terminal_quit_twice_with_a_statement_running() {
    let mut h = source(|_| Ok(one_row())).await;
    h.console_tab();
    running(&mut h, false);
    let s = h.screen(100, 9);
    assert!(s.contains("1 statement(s) are still running: make the window larger to answer"), "{s}");
    h.key("Ctrl+Q");
    assert!(!h.app.quit && h.app.popup.is_none());
    h.key("Ctrl+Q");
    assert!(h.app.quit);
}
