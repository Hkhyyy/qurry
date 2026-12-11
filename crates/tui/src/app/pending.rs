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

    /// Every tab, shown or in another workspace
    pub(crate) fn all_tab_ids(&self) -> Vec<u64> {
        self.tabs.iter().chain(self.workspaces.iter().filter_map(|w| w.saved.as_ref()).flat_map(|s| s.tabs.iter())).map(|t| t.id).collect()
    }

    /// What runs on the servers in any tab (a console's run, a table's load, a load-more, a count) and how many of them are a
    /// run with a statement that changes data: quitting stops them (#262)
    pub(crate) fn running_statements(&self) -> (usize, usize) {
        let all = self.tabs.iter().chain(self.workspaces.iter().filter_map(|w| w.saved.as_ref()).flat_map(|s| s.tabs.iter()));
        let busy: Vec<&Tab> = all.filter(|t| !matches!(t.kind, TabKind::Redis(_)) && t.busy().is_some()).collect();
        (busy.len(), busy.iter().filter(|t| matches!(&t.kind, TabKind::Console(c) if c.running && c.run_writes)).count())
    }

    /// The quit question's words about them (the GUI's, features/workspaces/quit.ts), or None when nothing runs
    pub(crate) fn running_text(&self) -> Option<String> {
        let (n, writes) = self.running_statements();
        let lead = match n {
            0 => return None,
            1 => "1 statement is still running: quitting stops it.".to_string(),
            _ => format!("{n} statements are still running: quitting stops them."),
        };
        Some(match writes {
            0 => lead,
            _ if n == 1 => format!("{lead} It may change data: what it has done so far is rolled back."),
            _ => format!("{lead} {writes} of them may change data: what a stopped one has done so far is rolled back."),
        })
    }

    /// The quit key twice under 'terminal too small', where no question can show: drop every grid's unsaved edits and quit (open
    /// transactions roll back as the app ends)
    pub(crate) fn discard_and_quit(&mut self) {
        let all: Vec<(u64, u64)> = self.pending_grids(&self.all_tab_ids()).iter().map(|g| (g.tab, g.gid)).collect();
        self.revert_grids(&all);
        self.quit = true;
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
    /// same question; a console's edits that would run in such a transaction roll back with it (marked), and Submit saves the others
    pub(crate) fn ask_pending(&mut self, grids: Vec<PendingGrid>, verb: &str, rollback: Option<usize>, then: impl FnOnce(&mut App) + Clone + Send + 'static) -> bool {
        if grids.is_empty() {
            return false;
        }
        // A Submit of them is on its way (a second ⌃w, ⌃q meanwhile): nothing is asked or sent twice
        if grids.iter().any(|g| self.submitting.contains(&g.gid)) {
            self.status = "The edits are being submitted: try again when that's done".into();
            return true;
        }
        let rolled_back = |a: &App, id: u64| rollback.is_some() && matches!(a.tab_ref(id).map(|t| &t.kind), Some(TabKind::Console(c)) if c.tx_manual || c.in_tx);
        let rolled: Vec<(u64, u64)> = grids.iter().filter(|g| rolled_back(self, g.tab)).map(|g| (g.tab, g.gid)).collect();
        let saved: Vec<(u64, u64)> = grids.iter().filter(|g| !rolled_back(self, g.tab)).map(|g| (g.tab, g.gid)).collect();
        let text = self.pending_text(&grids, verb, !saved.is_empty(), rollback.unwrap_or(0), &rolled);
        let all: Vec<(u64, u64)> = grids.iter().map(|g| (g.tab, g.gid)).collect();
        let then2 = then.clone();
        self.popup = Some(Popup::Pending {
            text,
            submit: (!saved.is_empty()).then(|| {
                Box::new(move |a: &mut App| {
                    a.revert_grids(&rolled);
                    a.submit_all(saved, Box::new(then))
                }) as Then
            }),
            discard: Box::new(move |a| {
                a.revert_grids(&all);
                then2(a)
            }),
        });
        true
    }

    fn revert_grids(&mut self, grids: &[(u64, u64)]) {
        for &(id, gid) in grids {
            if let Some(g) = self.grid_by(id, gid) {
                g.revert();
            }
        }
    }

    /// Submit each grid's edits in turn, then `then`; a failure (or a declined Production question) stops there
    fn submit_all(&mut self, mut grids: Vec<(u64, u64)>, then: Then) {
        if grids.is_empty() {
            return then(self);
        }
        let (id, gid) = grids.remove(0);
        self.submit_grid(id, gid, Some(Box::new(move |a| a.submit_all(grids, then))));
    }

    /// The question: how many changes aren't saved, in which tabs (when several; those in `rolled` roll back with their console's
    /// transaction), and the transactions closing rolls back
    pub(super) fn pending_text(&self, grids: &[PendingGrid], verb: &str, submit: bool, rollback: usize, rolled: &[(u64, u64)]) -> String {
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
                let back = if rolled.iter().any(|r| r.0 == id) { " · rolled back" } else { "" };
                text.push_str(&format!("\n  {title} · {k} pending change(s){back}"));
            }
        }
        if rollback > 0 {
            text.push_str(&format!("\n\n{rollback} console(s) have uncommitted changes: {verb} rolls them back."));
        }
        text
    }
}
