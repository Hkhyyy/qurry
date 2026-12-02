//! Count all rows of a result (#233), the GUI's + on the row count: the grid key # (CountRows) or ⌃k › Count Rows. A table tab
//! counts its table with its filter, a console result its statement (AppState::count_rows); the Cancel key stops it
use super::*;
use crate::grid::RowCount;

/// What the status line says while a count runs (Tab::busy); Cancel then stops the count
pub(crate) const COUNTING: &str = "Counting rows";

/// Kinds whose results can be counted: PostgreSQL and MySQL (a driver's result comes all at once, with nothing kept to count)
pub(crate) fn counts_rows(kind: DbKind) -> bool {
    matches!(kind, DbKind::Postgres | DbKind::Mysql)
}

impl Tab {
    /// One of its grids counts its rows
    pub(crate) fn counting(&self) -> bool {
        let counting = |g: &crate::grid::Grid| g.count == Some(RowCount::Counting);
        match &self.kind {
            TabKind::Console(c) => c.results.tabs.iter().any(|r| counting(&r.grid)),
            TabKind::Table(tt) => tt.grid.as_ref().is_some_and(counting),
            _ => false,
        }
    }
}

impl App {
    /// The key that counts the shown grid's rows, when they can be counted (the grid's title shows it): more to load on a result
    /// the core keeps, that doesn't say why it can't load more (its reason then holds for the count too), a kind that counts, no count yet
    pub(crate) fn count_key(&self, tab: &Tab, g: &crate::grid::Grid) -> Option<String> {
        let countable = g.result.truncated && g.more_session.is_some() && g.more_error.is_none() && g.count.is_none() && counts_rows(self.kind_of(&tab.conn));
        countable.then(|| self.keys.slot_keys(crate::keys::Slot { action: Action::CountRows, pane: qurry_core::keymap::Scope::Grid }).first().map(|k| crate::keys::pane_disp(k))).flatten()
    }

    pub fn count_rows(&mut self) {
        let kind = match self.tabs.get(self.active) {
            Some(t) => self.kind_of(&t.conn),
            None => return,
        };
        let Some(t) = self.tabs.get_mut(self.active) else { return };
        let id = t.id;
        let (g, table) = match &mut t.kind {
            TabKind::Console(c) if !c.running => (c.grid_mut(), None),
            TabKind::Table(tt) if !tt.running => {
                let table = qurry_core::app::CountTable { schema: tt.schema.clone(), table: tt.table.clone(), filter: tt.where_.clone() };
                (tt.grid.as_mut(), Some(table))
            }
            _ => (None, None),
        };
        let Some(g) = g else { return };
        let Some(session) = g.more_session.clone().filter(|_| g.result.truncated) else {
            self.status = if g.result.truncated { "Run this statement again to count its rows" } else { "All rows are loaded" }.into();
            return;
        };
        // It can't load more (#239): the same reason holds for counting them
        if let Some(why) = &g.more_error {
            self.status = why.clone();
            return;
        }
        let result = g.result.paging.result_id;
        if !counts_rows(kind) {
            self.status = format!("Counting rows isn't available for {}", kind.label());
            return;
        }
        if g.count.is_some() {
            return;
        }
        g.count = Some(RowCount::Counting);
        let sent = g.id;
        let st = self.state.clone();
        #[cfg(test)]
        let fake = self.fake_count;
        #[cfg(not(test))]
        let fake: Option<FakeCount> = None;
        self.spawn(async move { match fake { Some(f) => f(&session), None => st.count_rows(session, table, result).await.map_err(err) } }, move |a, r| {
            let Some(t) = a.tab_mut(id) else { return };
            let g = match &mut t.kind {
                TabKind::Console(c) => c.results.tabs.iter_mut().map(|t| &mut t.grid).find(|g| g.id == sent),
                TabKind::Table(tt) => tt.grid.as_mut().filter(|g| g.id == sent),
                _ => None,
            };
            // The tab ran again meanwhile: the count was for the grid it replaced
            let Some(g) = g else { return };
            match r {
                Ok(n) => {
                    g.count = Some(RowCount::Total(n));
                    a.status = format!("{} rows counted", qurry_shared::format::thousands(n));
                }
                // Why, and the + stays
                Err(e) => {
                    g.count = None;
                    a.status = e;
                }
            }
        });
    }

    /// The Cancel key while only a count runs in the active tab: the server stops it (its answer then says so)
    pub(crate) fn cancel_count(&mut self, session: String) {
        let st = self.state.clone();
        self.spawn(async move { st.cancel_count(session).await.map_err(err) }, |a, r| {
            if let Err(e) = r {
                a.status = e;
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testkit::Harness;

    /// A table tab with more rows to load on its session (the core's kept result)
    fn unfinished(h: &mut Harness) -> u64 {
        let id = h.table_tab("users", &["id"], &[&["1"], &["2"]], &["id"]);
        let TabKind::Table(tt) = &mut h.app.tabs[h.app.active].kind else { unreachable!() };
        let g = tt.grid.as_mut().unwrap();
        (g.result.truncated, g.more_session) = (true, Some(tt.session.clone()));
        id
    }

    fn count(h: &Harness, id: u64) -> Option<RowCount> {
        h.table(id).grid.as_ref().unwrap().count
    }

    /// # counts all rows (the GUI's +): the title names the key, the status line shows the count as a run (Cancel stops it), then
    /// the total next to the loaded rows; a table tab sends its table and WHERE, not its ORDER BY
    #[tokio::test]
    async fn the_count_key_counts_all_rows() {
        let mut h = Harness::new().await;
        let id = unfinished(&mut h);
        if let TabKind::Table(tt) = &mut h.app.tabs[h.app.active].kind {
            (tt.where_, tt.order) = ("name = 'O''Brien'".into(), "id desc".into());
        }
        assert!(h.screen(120, 20).contains("public.users — 2+ rows (#: count)"), "{}", h.screen(120, 20));
        h.app.fake_count = Some(|_| Ok(1_234_567));
        h.key("#");
        assert_eq!(count(&h, id), Some(RowCount::Counting));
        let s = h.screen(120, 20);
        assert!(s.contains("public.users — 2+ rows · counting…"), "{s}");
        assert!(s.lines().last().unwrap().contains("▏ Counting rows… 0.0 s · ⌃c cancel"), "{s}");
        // Asked again while it counts: nothing more
        h.key("#");
        h.settle().await;
        assert_eq!(count(&h, id), Some(RowCount::Total(1_234_567)));
        assert_eq!(h.app.status, "1,234,567 rows counted");
        assert!(h.screen(120, 20).contains("public.users — 2 of 1,234,567 rows"));
        // ⌃k › Count Rows on a counted result: nothing more to do
        h.app.run_action(Action::CountRows);
        assert_eq!(count(&h, id), Some(RowCount::Total(1_234_567)));
    }

    /// A count that fails says why on the status line and leaves the key; a result with all its rows loaded has nothing to count
    #[tokio::test]
    async fn a_failed_count_says_why_and_the_key_stays() {
        let mut h = Harness::new().await;
        let id = unfinished(&mut h);
        h.app.fake_count = Some(|_| Err("Couldn't count the rows: counting runs it again, and it isn't a plain read".into()));
        h.key("#");
        h.settle().await;
        assert_eq!(count(&h, id), None);
        assert_eq!(h.app.status, "Couldn't count the rows: counting runs it again, and it isn't a plain read");
        assert!(h.screen(120, 20).contains("public.users — 2+ rows (#: count)"));
        // Through the core: a result it doesn't keep any more
        h.app.fake_count = None;
        h.key("#");
        h.settle().await;
        assert_eq!(h.app.status, "Couldn't count the rows: the result isn't open any more. Run the query again");
        let done = h.table_tab("roles", &["id"], &[&["1"]], &["id"]);
        h.key("#");
        assert_eq!((count(&h, done), h.app.status.as_str()), (None, "All rows are loaded"));
        assert!(h.screen(120, 20).contains("public.roles — 1 row "), "{}", h.screen(120, 20));
    }

    /// The Cancel key while only a count runs stops the count (AppState::cancel_count), not the session's statement; an answer for a
    /// grid a run replaced meanwhile is dropped
    #[tokio::test]
    async fn cancel_stops_the_count_and_a_replaced_grid_drops_its_answer() {
        let mut h = Harness::new().await;
        let id = unfinished(&mut h);
        h.app.fake_count = Some(|_| Ok(7));
        h.key("#");
        h.key("Ctrl+C");
        h.settle().await;
        // cancel_query would have said "Nothing to cancel" for this session
        assert_eq!(h.app.status, "7 rows counted");
        let fresh = || {
            let col = qurry_core::db::ColumnInfo { name: "id".into(), type_name: "text".into() };
            let mut g = crate::grid::Grid::new(QueryResult { columns: vec![col], rows: vec![vec!["9".into()]], rows_affected: 0, truncated: true, elapsed_ms: 0, has_result_set: true, in_transaction: false, warning: None, editable: None, notices: vec![], cut: vec![], paging: Default::default() });
            g.more_session = Some("s".into());
            g
        };
        if let TabKind::Table(tt) = &mut h.app.tabs[h.app.active].kind {
            tt.grid = Some(fresh());
        }
        h.key("#");
        // The tab ran again before the answer came
        if let TabKind::Table(tt) = &mut h.app.tabs[h.app.active].kind {
            tt.grid = Some(fresh());
        }
        h.settle().await;
        assert_eq!(count(&h, id), None, "the new grid is untouched");
    }
}
