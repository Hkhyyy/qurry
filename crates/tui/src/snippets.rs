//! Query history·snippets (same file as the GUI): ⌃K › Query History… · Snippets… · Save Query as Snippet…
//! Production log (⌃K › Production Log…): changes run on Production Data Sources and their undo SQL
use crate::app::{App, PAction, PItem, Palette, Popup, Tab, TabKind, byte_offset, selected_text};
use qurry_core::history::Snippet;
use tui_textarea::TextArea;

/// ⌃K › Snippets…'s title (its hint line and Delete key go by it)
pub const SNIPPETS: &str = "Snippets (type to filter)";
const NO_SNIPPETS: &str = "No snippets yet — ⌃k › Save Query as Snippet";

/// On one line, only the beginning if long
fn one_line(s: &str, n: usize) -> String {
    let t: String = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if t.chars().count() > n { format!("{}…", t.chars().take(n).collect::<String>()) } else { t }
}

fn ago(ts: i64) -> String {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(ts);
    let s = (now - ts).max(0) / 1000;
    match s {
        0..60 => "just now".into(),
        60..3600 => format!("{} min ago", s / 60),
        3600..86400 => format!("{} h ago", s / 3600),
        _ => format!("{} days ago", s / 86400),
    }
}

/// What picking a Production log entry without undo SQL says: the error, but first what to do for a COMMIT of unknown outcome
fn note(e: &qurry_core::audit::AuditEntry) -> String {
    match (&e.error, &e.note) {
        (Some(err), Some(n)) if qurry_core::audit::outcome_unknown(&e.sql) => format!("{n} ({err})"),
        _ => e.error.clone().or(e.note.clone()).unwrap_or_else(|| "No undo for this statement".into()),
    }
}

impl App {
    /// Data Source of the current tab
    fn snip_conn(&self) -> Option<String> {
        self.tabs.get(self.active).map(|t| t.conn.clone())
    }

    fn chooser_sql(&mut self, title: &str, items: Vec<PItem>, empty: &str) {
        if items.is_empty() {
            self.status = empty.into();
            return;
        }
        self.popup = Some(Popup::Palette(Palette { title: title.into(), input: TextArea::default(), items, sel: 0, loading: 0, cache: Default::default() }));
    }

    /// Recently run queries (this Data Source). Picking one puts what ran in the console; ⌃s saves it as a snippet, as written
    pub fn history_palette(&mut self) {
        let conn = self.snip_conn();
        let items = self
            .state
            .history
            .list(conn.as_deref(), "", 1000)
            .into_iter()
            .map(|h| PItem { label: one_line(&h.sql, 160), hint: ago(h.ts), action: PAction::History { sql: h.sql, written: h.as_written } })
            .collect();
        self.chooser_sql("Query History (type to filter · ⌃s saves as a snippet)", items, "No queries yet");
    }

    fn snippet_items(&self) -> Vec<PItem> {
        let conn = self.snip_conn();
        self.state.history.snippets(conn.as_deref()).into_iter().map(|s| PItem { label: s.name, hint: one_line(&s.sql, 80), action: PAction::Snippet { id: s.id, sql: s.sql } }).collect()
    }

    pub fn snippets_palette(&mut self) {
        let items = self.snippet_items();
        self.chooser_sql(SNIPPETS, items, NO_SNIPPETS);
    }

    /// Delete in Snippets…: asks as the GUI does, then deletes it. The list waits under the question (App::waiting), so either answer
    /// comes back to it: after a yes without the snippet, on the row that took its place (the one above when it was the last)
    pub fn ask_delete_snippet(&mut self, list: Palette, it: PItem) {
        let PAction::Snippet { id, .. } = it.action else { return };
        let (name, text) = (it.label.clone(), format!("Delete snippet \"{}\"?", it.label));
        self.waiting.insert(0, Popup::Palette(list));
        let on_yes = move |a: &mut App| {
            if let Err(e) = a.state.history.delete_snippet(&id) {
                a.status = e.to_string();
                return;
            }
            a.status = format!("Snippet \"{name}\" deleted");
            let items = a.snippet_items();
            let Some(i) = a.waiting.iter().position(|p| matches!(p, Popup::Palette(p) if p.title == SNIPPETS)) else { return };
            if items.is_empty() {
                a.waiting.remove(i);
                a.status = NO_SNIPPETS.into();
            } else if let Popup::Palette(p) = &mut a.waiting[i] {
                p.items = items;
                p.sel = p.sel.min(App::palette_matches(p).len().saturating_sub(1));
            }
        };
        self.popup = Some(Popup::Confirm { opened: None, sql: None, text, on_yes: Box::new(on_yes) });
    }

    /// Save the selected text, or the statement at the cursor, as written, under a name (visible only in this Data Source)
    pub fn save_snippet(&mut self) {
        let Some(Tab { kind: TabKind::Console(c), conn, .. }) = self.tabs.get(self.active) else {
            self.status = "Open a query console first".into();
            return;
        };
        let kind = self.kind_of(conn);
        let sql = match c.editor.selection_range() {
            Some(((r0, c0), (r1, c1))) => selected_text(c.editor.lines(), r0, c0, r1, c1),
            None => {
                let (row, col) = c.editor.cursor();
                qurry_core::sql::statement_at(&c.editor.lines().join("\n"), byte_offset(c.editor.lines(), row, col), kind).unwrap_or_default()
            }
        };
        self.ask_snippet_name(sql)
    }

    /// Ask for a name and save `sql` as a snippet of the current tab's Data Source
    pub fn ask_snippet_name(&mut self, sql: String) {
        if sql.trim().is_empty() {
            self.status = "Nothing to save — write or select a query".into();
            return;
        }
        // A temporary source's id is gone after this run: its snippet is usable everywhere
        let conn = self.snip_conn().filter(|c| !self.state.store.is_temporary(c));
        self.input("Snippet name", &one_line(&sql, 40), move |a, name| {
            if name.trim().is_empty() {
                return;
            }
            a.status = match a.state.history.save_snippet(Snippet { id: String::new(), name: name.trim().into(), sql: sql.trim().into(), conn_id: conn }) {
                Ok(s) => format!("Snippet \"{}\" saved (⌃k › Snippets…)", s.name),
                Err(e) => e.to_string(),
            };
        });
    }

    /// Production log (all Data Sources, newest first). Picking one opens its undo SQL in a new console
    pub fn production_log(&mut self) {
        let items = self
            .state
            .audit_log(None, String::new(), 1000)
            .into_iter()
            .map(|e| {
                let status = if let Some(word) = qurry_core::audit::status(e.started, &e.sql, e.error.is_some()) {
                    word.to_string()
                } else if let Some(n) = e.rows {
                    format!("{n} row(s){}", if e.in_tx { ", not committed yet" } else { "" })
                } else {
                    String::new()
                };
                let place = match &e.database {
                    Some(db) => format!("{} · {db}", e.conn_name),
                    None => e.conn_name.clone(),
                };
                let undo = if e.undo.is_some() { "↶ undo".to_string() } else { String::new() };
                let (conn, db) = qurry_core::app::split_target(&e.conn_id);
                PItem {
                    label: one_line(&e.sql, 120),
                    // When narrow the end is cut → important things (undo · row count) first
                    hint: [undo, status, ago(e.ts), place].into_iter().filter(|x| !x.is_empty()).collect::<Vec<_>>().join(" · "),
                    action: PAction::OpenUndo { conn: conn.into(), db: db.map(String::from), note: note(&e), undo: e.undo },
                }
            })
            .collect();
        self.chooser_sql("Production Log (type to filter · ↩ opens the undo SQL in a new console)", items, "Nothing yet — changes you run on a Production data source show up here");
    }

    /// Undo SQL into a new console of that Data Source (run it yourself — it goes through the Production confirmation)
    /// log = the Production Log it was picked from: the note shows over it, and closing the note goes back to the same entry and filter
    pub fn open_undo(&mut self, conn: String, db: Option<String>, undo: Option<String>, note: String, log: Option<Popup>) {
        let Some(undo) = undo else {
            // A popup, not the status bar: that cuts a long note off (a COMMIT of unknown outcome says what to check)
            self.popup = log;
            self.notice("Production log".into(), note);
            return;
        };
        if self.conn(&conn).is_none() {
            self.status = "That data source no longer exists".into();
            return;
        }
        self.open_console(&conn, db, None);
        if let Some(Tab { kind: TabKind::Console(c), .. }) = self.tabs.get_mut(self.active) {
            c.editor.insert_str(undo);
            self.focus = crate::app::Focus::Editor;
            self.update_assist();
        }
        self.status = "Undo SQL opened — check it, then run it".into();
    }

    /// Put the picked query in the console (a new console if the current tab isn't a console)
    pub fn insert_sql(&mut self, sql: String) {
        if !matches!(self.tabs.get(self.active).map(|t| &t.kind), Some(TabKind::Console(_))) {
            let Some(t) = self.tabs.get(self.active) else { return };
            let (conn, db) = (t.conn.clone(), t.db.clone());
            self.open_console(&conn, Some(db), None);
        }
        if let Some(Tab { kind: TabKind::Console(c), .. }) = self.tabs.get_mut(self.active) {
            c.editor.insert_str(sql);
            self.focus = crate::app::Focus::Editor;
            self.update_assist();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testkit::Harness;

    fn add(h: &Harness, name: &str) {
        h.app.state.history.save_snippet(Snippet { id: String::new(), name: name.into(), sql: format!("select '{name}'"), conn_id: None }).unwrap();
    }

    fn names(h: &Harness) -> Vec<String> {
        h.app.state.history.snippets(None).into_iter().map(|s| s.name).collect()
    }

    /// The list that is open: its rows and the selected one
    fn list(h: &Harness) -> (Vec<String>, String) {
        let Some(Popup::Palette(p)) = &h.app.popup else { panic!("no list: {}", h.app.status) };
        (p.items.iter().map(|i| i.label.clone()).collect(), App::palette_matches(p)[p.sel].label.clone())
    }

    /// #292: Delete in Snippets… asks as the GUI does; yes deletes it from the file and the list (the next row selected, the one
    /// above for the last), n / Esc keep it and go back to the list; deleting the last one closes the list with the empty text
    #[tokio::test]
    async fn delete_asks_then_removes() {
        let mut h = Harness::new().await;
        for n in ["a", "b", "c"] {
            add(&h, n);
        }
        h.console_tab();
        h.app.snippets_palette();
        assert!(h.screen(120, 30).contains("Enter insert · Delete delete · Esc"));
        h.key("Down");
        h.key("Delete");
        let Some(Popup::Confirm { text, .. }) = &h.app.popup else { panic!("no confirm") };
        assert_eq!(text, "Delete snippet \"b\"?");
        // Esc: nothing changes, the list is back on the same row
        h.key("Esc");
        assert_eq!(names(&h), ["a", "b", "c"]);
        assert_eq!(list(&h), (vec!["a".into(), "b".into(), "c".into()], "b".into()));
        // y: gone from the file and the list, the next row selected
        h.key("Delete");
        h.key("y");
        assert_eq!(names(&h), ["a", "c"]);
        assert_eq!(list(&h), (vec!["a".into(), "c".into()], "c".into()));
        assert_eq!(h.app.status, "Snippet \"b\" deleted");
        // The last row: the one above it is selected
        h.key("Delete");
        h.key("Enter");
        assert_eq!(list(&h), (vec!["a".into()], "a".into()));
        // The last snippet: the list closes and says there are none
        h.key("Delete");
        h.key("y");
        assert!(names(&h).is_empty() && h.app.popup.is_none());
        assert_eq!(h.app.status, NO_SNIPPETS);
    }

    /// Delete with a filter typed: the filter stays, and the list shows what is left of its matches
    #[tokio::test]
    async fn delete_keeps_the_filter() {
        let mut h = Harness::new().await;
        for n in ["orders", "order items", "users"] {
            add(&h, n);
        }
        h.console_tab();
        h.app.snippets_palette();
        h.type_str("order");
        let (_, first) = list(&h);
        h.key("Delete");
        h.key("y");
        assert!(!names(&h).contains(&first));
        let Some(Popup::Palette(p)) = &h.app.popup else { panic!("no list") };
        assert_eq!(p.input.lines().concat(), "order");
        assert_eq!(App::palette_matches(p).len(), 1);
    }
}
