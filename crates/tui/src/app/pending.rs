//! Before closing a tab, reloading a table, running a console again or quitting drops a grid's pending edits (#251): one question,
//! s submit · d discard · Esc cancel, for every tab it concerns (the GUI asks the same in src/features/grid/askPending.ts)
use super::{App, Popup, Tab, TabKind};
use crate::grid::Grid;

/// What follows a Submit once its edits are saved (it waits for the database, so it is sent back with the answer)
pub(crate) type Then = Box<dyn FnOnce(&mut App) + Send>;

/// A grid with pending edits: its tab, the grid, how many
pub(crate) struct PendingGrid {
    tab: u64,
    pub(crate) gid: u64,
    n: usize,
}

impl App {
    /// A tab by id, shown or in another workspace
    pub(crate) fn tab_ref(&self, id: u64) -> Option<&Tab> {
        self.tabs.iter().chain(self.workspaces.iter().filter_map(|w| w.saved.as_ref()).flat_map(|s| s.tabs.iter())).find(|t| t.id == id)
    }

    /// Grid `gid` of tab `id`: the table's, or one of the console's result tabs
    pub(crate) fn grid_by(&mut self, id: u64, gid: u64) -> Option<&mut Grid> {
        match &mut self.tab_mut(id)?.kind {
            TabKind::Table(tt) => tt.grid.as_mut().filter(|g| g.id == gid),
            TabKind::Console(c) => c.results.tabs.iter_mut().map(|t| &mut t.grid).find(|g| g.id == gid),
            _ => None,
        }
    }

    /// The grids with pending edits in these tabs (a console's every result tab)
    pub(crate) fn pending_grids(&self, ids: &[u64]) -> Vec<PendingGrid> {
        let grids = |t: &Tab| -> Vec<u64> {
            match &t.kind {
                TabKind::Table(tt) => tt.grid.iter().filter(|g| g.dirty()).map(|g| g.id).collect(),
                TabKind::Console(c) => c.results.tabs.iter().filter(|r| r.grid.dirty()).map(|r| r.grid.id).collect(),
                _ => vec![],
            }
        };
        ids.iter().filter_map(|&id| self.tab_ref(id)).flat_map(|t| grids(t).into_iter().map(move |gid| (t.id, gid))).map(|(tab, gid)| PendingGrid { tab, gid, n: self.grid_n(tab, gid) }).collect()
    }

    fn grid_n(&self, id: u64, gid: u64) -> usize {
        match self.tab_ref(id).map(|t| &t.kind) {
            Some(TabKind::Table(tt)) => tt.grid.as_ref().map_or(0, Grid::pending),
            Some(TabKind::Console(c)) => c.results.tabs.iter().find(|r| r.grid.id == gid).map_or(0, |r| r.grid.pending()),
            _ => 0,
        }
    }

    /// Ask about these grids' pending edits before `verb` ("closing", "quitting", …), then `then`: Submit saves each one in turn (a
    /// failure stops there and says why), Discard drops them, n / Esc keeps everything. False when there are none: the caller goes
    /// on as before (e.g. asks about an open transaction). `rollback`: consoles that close with their transaction open, said in the
    /// same question; a console's edits that would run in such a transaction can only be discarded
    pub(crate) fn ask_pending(&mut self, grids: Vec<PendingGrid>, verb: &str, rollback: Option<usize>, then: impl FnOnce(&mut App) + Clone + Send + 'static) -> bool {
        if grids.is_empty() {
            return false;
        }
        let in_tx = |a: &App, id: u64| matches!(a.tab_ref(id).map(|t| &t.kind), Some(TabKind::Console(c)) if c.tx_manual || c.in_tx);
        let submit = rollback.is_none() || !grids.iter().any(|g| in_tx(self, g.tab));
        let text = self.pending_text(&grids, verb, submit, rollback.unwrap_or(0));
        let ids: Vec<(u64, u64)> = grids.iter().map(|g| (g.tab, g.gid)).collect();
        let (discard_ids, then2) = (ids.clone(), then.clone());
        self.popup = Some(Popup::Pending {
            text,
            submit: submit.then(|| Box::new(move |a: &mut App| a.submit_all(ids, Box::new(then))) as Then),
            discard: Box::new(move |a| {
                for (id, gid) in discard_ids {
                    if let Some(g) = a.grid_by(id, gid) {
                        g.revert();
                    }
                }
                then2(a)
            }),
        });
        true
    }

    /// Submit each grid's edits in turn, then `then`; a failure (or a declined Production question) stops there
    fn submit_all(&mut self, mut grids: Vec<(u64, u64)>, then: Then) {
        if grids.is_empty() {
            return then(self);
        }
        let (id, gid) = grids.remove(0);
        self.submit_grid(id, gid, Some(Box::new(move |a| a.submit_all(grids, then))));
    }

    /// The question: how many changes aren't saved, in which tabs (when several), and the transactions closing rolls back
    pub(super) fn pending_text(&self, grids: &[PendingGrid], verb: &str, submit: bool, rollback: usize) -> String {
        let n: usize = grids.iter().map(|g| g.n).sum();
        let what = if submit { "Submit or discard them" } else { "Discard them" };
        let mut text = format!("{n} pending change(s) are not saved to the database. {what} before {verb}?");
        let mut tabs: Vec<u64> = grids.iter().map(|g| g.tab).collect();
        tabs.dedup();
        if tabs.len() > 1 {
            text.push('\n');
            for id in tabs {
                let k: usize = grids.iter().filter(|g| g.tab == id).map(|g| g.n).sum();
                let title = self.tab_ref(id).map_or(String::new(), |t| t.title.clone());
                text.push_str(&format!("\n  {title} · {k} pending change(s)"));
            }
        }
        if rollback > 0 {
            text.push_str(&format!("\n\n{rollback} console(s) have uncommitted changes: {verb} rolls them back."));
        }
        text
    }
}
