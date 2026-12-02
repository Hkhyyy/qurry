use super::*;
use std::collections::BTreeMap;

/// Where each planned statement is in the editor: `text` is what was planned, starting at editor position `origin` (row, char column)
fn stmt_spans(stmts: &[qurry_core::exec::Stmt], text: &str, origin: (usize, usize)) -> Vec<Span> {
    stmts.iter().map(|s| (editor_pos(text, s.start, origin), editor_pos(text, s.end, origin))).collect()
}

/// A failed statement's error in the editor: the word at the server's spot (`at`, a byte offset into the statement's text `sql`;
/// one character if it isn't on a word), else the whole statement (`span`). The spot is used only where the editor's text, `lines`,
/// is what ran (editor_at), and comes back with the mark
fn error_span(sql: &str, at: Option<usize>, span: Span, lines: &[String]) -> (Span, Option<usize>) {
    let Some(at) = editor_at(at, sql, lines, span.0) else { return (span, None) };
    let end = sql.trim_end();
    // Past the statement's end (MySQL's near ''): its last character
    let at = match end.char_indices().last() {
        Some((last, _)) if at > last => last,
        _ => at,
    };
    let from = editor_pos(sql, at, span.0);
    let word = sql[at..].chars().take_while(|c| c.is_alphanumeric() || *c == '_').count();
    ((from, (from.0, from.1 + word.max(1))), Some(at))
}

/// The server's spot (`at`, in the statement run, `sql`) while that text is still the editor's from `from` through the word there:
/// past a parameter's value (#173) it isn't, and the whole statement is marked
fn editor_at(at: Option<usize>, sql: &str, lines: &[String], from: (usize, usize)) -> Option<usize> {
    let text = lines.join("\n");
    let ed = &text[byte_offset(lines, from.0, from.1)..];
    at.filter(|&p| {
        let rest = sql.get(p..).unwrap_or("");
        let word: usize = rest.chars().take_while(|c| c.is_alphanumeric() || *c == '_').map(char::len_utf8).sum();
        let end = (p + word.max(rest.chars().next().map_or(0, char::len_utf8))).min(sql.len());
        sql.get(..end).is_some_and(|a| ed.get(..end) == Some(a))
    })
}

/// Runs a console query on the session, or asks the test stand-in when there is one
pub(super) async fn console_query(st: &AppState, fake: Option<FakeDb>, target: &str, q: String, limit: Option<usize>, session: &str) -> Result<QueryResult, String> {
    match fake {
        Some(f) => f(&q),
        None => st.run_query(target.into(), q, limit, Some(session.into())).await.map_err(app_err),
    }
}

/// Explain Analyze's statements before and after the one it runs (AppState::explain_wrap); the test fake follows the tab's transaction
async fn explain_wrap(st: &AppState, fake: Option<FakeDb>, target: &str, session: &str, in_tx: bool) -> Result<[&'static str; 2], String> {
    use qurry_core::session::{EXPLAIN_BEGIN, EXPLAIN_SAVEPOINT};
    match fake {
        Some(_) => Ok(if in_tx { EXPLAIN_SAVEPOINT } else { EXPLAIN_BEGIN }),
        None => st.explain_wrap(target.into(), session.into()).await.map_err(err),
    }
}

/// A statement's line in Output as it starts: on one line, truncated if too long
fn echo_line(name: &str, s: &str) -> String {
    let echo: String = s.replace('\n', " ").chars().take(300).collect();
    format!("{name}> {echo}{}", if s.chars().count() > 300 { "…" } else { "" })
}

/// The Explain Analyze ask for (statement preview, reason) pairs. Several: each statement with its own reason (as the GUI lists them)
pub(crate) fn explain_analyze_ask_text(asks: &[(String, String)]) -> String {
    match asks {
        [(preview, why)] => format!("Explain Analyze really runs the statement ({why}):\n  {preview}\nRun it anyway?"),
        _ => format!(
            "Explain Analyze really runs the statements, and {} of them need a look:\n{}\nRun them anyway?",
            asks.len(),
            asks.iter().map(|(p, why)| format!("  {p}\n    {why}")).collect::<Vec<_>>().join("\n")
        ),
    }
}

impl App {
    // ───────── Execution ─────────

    /// A console's result grids with pending edits (shown or not) ask first: the new results replace them (as a table tab's reload
    /// does), and a tab of the run's statement may be one of them
    pub fn execute(&mut self, explain: bool) {
        let Some(t) = self.tabs.get(self.active) else { return };
        let id = t.id;
        let n = match &t.kind {
            TabKind::Console(c) if !c.running => c.results.tabs.iter().map(|t| t.grid.pending()).sum(),
            _ => 0,
        };
        if n == 0 {
            return self.execute_checked(explain, false);
        }
        self.popup = Some(Popup::Confirm {
            opened: None,
            sql: None,
            text: self.pending_text(n, "run the statement"),
            on_yes: Self::in_console(id, move |a| {
                if let Some(TabKind::Console(c)) = a.tabs.get_mut(a.active).map(|t| &mut t.kind) {
                    c.results.tabs.iter_mut().for_each(|t| t.grid.revert());
                }
                a.execute_checked(explain, false)
            }),
        });
    }

    /// What to run follows the execution settings (self.exec). If it needs asking, open the picker (DataGrip)
    fn execute_checked(&mut self, explain: bool, confirmed: bool) {
        let Some(t) = self.tabs.get(self.active) else { return };
        let kind = self.kind_of(&t.conn);
        let id = t.id;
        let TabKind::Console(c) = &t.kind else {
            if let TabKind::Table(_) = t.kind {
                if explain {
                    self.status = "Explain Plan runs in a query console".into();
                } else {
                    self.reload_table_checked(id);
                }
            }
            return;
        };
        if c.running {
            return;
        }
        if let Some(((r0, c0), (r1, c1))) = c.editor.selection_range() {
            let sel = selected_text(c.editor.lines(), r0, c0, r1, c1);
            let stmts = qurry_core::exec::plan_selection(&sel, kind, self.exec);
            if !stmts.is_empty() {
                let spans = stmt_spans(&stmts, &sel, (r0, c0).min((r1, c1)));
                self.run_marked(sqls(stmts), spans, explain, confirmed);
            }
            return;
        }
        let (row, col) = c.editor.cursor();
        let text = c.editor.lines().join("\n");
        let plan = qurry_core::exec::plan(&text, byte_offset(c.editor.lines(), row, col), kind, self.exec);
        match plan {
            qurry_core::exec::Plan::Nothing => {}
            qurry_core::exec::Plan::Run(stmts) => {
                let spans = stmt_spans(&stmts, &text, (0, 0));
                self.run_marked(sqls(stmts), spans, explain, confirmed)
            }
            qurry_core::exec::Plan::Ask(opts) => {
                let items = opts.into_iter().map(|(label, stmts)| PItem { label, hint: String::new(), action: PAction::Run { spans: stmt_spans(&stmts, &text, (0, 0)), stmts: sqls(stmts), explain } }).collect();
                self.popup = Some(Popup::Palette(Palette { title: "Execute".into(), input: TextArea::default(), items, sel: 0, loading: 0, cache: Default::default() }));
            }
        }
    }

    /// Execution settings (DataGrip Settings › Database › Query Execution). Picking applies immediately and the window stays open
    pub fn palette_exec(&mut self) {
        use qurry_core::exec::{ExecSettings, Inside, Outside, Selection};
        let e = self.exec;
        let mut items = vec![];
        let mut add = |group: &str, on: bool, label: &str, v: ExecSettings| items.push(PItem { label: format!("{} {label}", if on { "●" } else { " " }), hint: group.into(), action: PAction::Exec(v) });
        for (v, l) in [(Inside::Ask, "Ask what to execute"), (Inside::Smallest, "Smallest statement"), (Inside::Whole, "Whole script"), (Inside::FromCaret, "Everything from caret")] {
            add("caret inside statement", e.inside == v, l, ExecSettings { inside: v, ..e });
        }
        for (v, l) in [(Outside::Nothing, "Nothing"), (Outside::Whole, "Whole script"), (Outside::Below, "Everything below caret")] {
            add("caret outside statement", e.outside == v, l, ExecSettings { outside: v, ..e });
        }
        for (v, l) in [(Selection::Single, "Exactly as a single statement"), (Selection::Separate, "Exactly as separate statements")] {
            add("selection", e.selection == v, l, ExecSettings { selection: v, ..e });
        }
        self.popup = Some(Popup::Palette(Palette { title: "Query Execution Settings".into(), input: TextArea::default(), items, sel: 0, loading: 0, cache: Default::default() }));
    }

    /// The test stand-in for the database (always None outside tests)
    pub(super) fn fake_db(&self) -> Option<FakeDb> {
        #[cfg(test)]
        return self.fake_db;
        #[cfg(not(test))]
        None
    }

    /// Runs statements planned over the console's text, each where it is in the editor: they get gutter marks as they run, and
    /// the one that fails its error mark. Each result goes to the tab of the script statement it runs: a selection only when it is
    /// all of one (its `;` or not), a planned range when it runs to the statement's end (the notes above it may be left out; a
    /// subquery is not the statement)
    pub fn run_marked(&mut self, stmts: Vec<String>, spans: Vec<Span>, explain: bool, confirmed: bool) {
        let (at, planned) = (spans.clone(), stmts.clone());
        if !self.ask_params(&stmts, move |a, run| a.mark_and_run(run, &planned, at, explain, confirmed)) {
            self.mark_and_run(stmts.clone(), &stmts, spans, explain, confirmed)
        }
    }

    /// run_marked once the statements are final (`stmts`): their marks and result places, then the checks and the run. Result tabs
    /// follow the statements as they read in the editor (`planned`, any `:name` left in)
    fn mark_and_run(&mut self, stmts: Vec<String>, planned: &[String], spans: Vec<Span>, explain: bool, confirmed: bool) {
        let Some(t) = self.tabs.get(self.active) else { return };
        let kind = self.kind_of(&t.conn);
        if let Some(TabKind::Console(c)) = self.tabs.get_mut(self.active).map(|t| &mut t.kind)
            && !c.running
        {
            let lines = c.editor.lines();
            let text = lines.join("\n");
            let segs = sql::split_script(&text, kind);
            let whole = c.editor.selection_range().is_some();
            c.results.pending = spans
                .iter()
                .zip(planned)
                .map(|(&((r0, c0), (r1, c1)), sql)| {
                    let (a, b) = (byte_offset(lines, r0, c0), byte_offset(lines, r1, c1));
                    let own = |&(s, e): &(usize, usize)| result_tabs::bare(&text[if whole { s } else { a }..e]) == result_tabs::bare(&text[a..b]);
                    let stmt = segs.iter().position(|&(s, e)| s <= a && a < e).filter(|&i| own(&segs[i]));
                    result_tabs::RunAt { stmt, sql: sql.clone(), into: None }
                })
                .collect();
            c.marks.start(lines, &spans.iter().map(|&((r0, _), (r1, _))| (r0, r1)).collect::<Vec<_>>());
            c.run_spans = (spans, lines.to_vec());
        }
        self.run_stmts_checked(stmts, explain, confirmed, confirmed)
    }

    /// Statements that aren't in the editor (a result tab's statement run again after its edits are submitted): each result where
    /// `at[i]` says (missing: a tab of its own). confirmed = whether a dangerous statement (UPDATE/DELETE without WHERE, DROP,
    /// TRUNCATE) was confirmed. They run as they are: a result tab's statement is the one that ran, values already in (#173)
    pub fn run_stmts(&mut self, stmts: Vec<String>, at: Vec<result_tabs::RunAt>, explain: bool, confirmed: bool) {
        if let Some(TabKind::Console(c)) = self.tabs.get_mut(self.active).map(|t| &mut t.kind)
            && !c.running
        {
            c.run_spans = Default::default();
            c.results.pending = at;
        }
        self.run_stmts_checked(stmts, explain, confirmed, confirmed)
    }

    /// #173: statements with `:name` in code ask for the values first (Popup::Params, with the console's last ones) and the result
    /// is true; Enter hands `then` the statements with the values put in, in the console that asked, so every check after it (the
    /// dangerous-statement ask, Production, read-only in core) and History see the final SQL. Asked once: a value with `:x` in it
    /// isn't asked for again. False: nothing to ask, run as they are
    fn ask_params(&mut self, stmts: &[String], then: impl FnOnce(&mut App, Vec<String>) + 'static) -> bool {
        let Some(t) = self.tabs.get(self.active) else { return false };
        let (kind, id) = (self.kind_of(&t.conn), t.id);
        let TabKind::Console(c) = &t.kind else { return false };
        let (mut names, mut preview) = (Vec::<String>::new(), vec![]);
        for s in stmts {
            let found = qurry_shared::params::names(s, kind);
            if !found.is_empty() {
                preview.push(s.trim());
            }
            names.extend(found.into_iter().filter(|n| !names.contains(n)).collect::<Vec<_>>());
        }
        if c.running || names.is_empty() {
            return false;
        }
        let fields = names
            .into_iter()
            .map(|n| {
                let mut input = TextArea::new(vec![c.params.get(&n).cloned().unwrap_or_default()]);
                input.move_cursor(tui_textarea::CursorMove::End);
                (n, input)
            })
            .collect();
        let (preview, stmts) = (preview.join("\n"), stmts.to_vec());
        // Explain Analyze (analyze_next is set only while execute asks): still so when Enter runs the statements
        let analyze = self.analyze_next;
        let on_ok = move |a: &mut App, values: BTreeMap<String, String>| {
            Self::in_console(id, move |a| {
                if let Some(TabKind::Console(c)) = a.tab_mut(id).map(|t| &mut t.kind) {
                    c.params.extend(values.clone());
                }
                a.analyze_next = analyze;
                then(a, stmts.iter().map(|s| qurry_shared::params::substitute(s, kind, &values)).collect());
                a.analyze_next = false;
            })(a)
        };
        self.popup = Some(Popup::Params { fields, sel: 0, preview, kind, on_ok: Box::new(on_ok) });
        self.status = "Values go in as typed · not a parameter? Esc and quote it".into();
        true
    }

    /// on_yes of a confirm that runs statements: they run in the console that asked (tab id), shown again, never in whichever tab
    /// is active when it is answered (that may be another source, whose own checks would be skipped). Nothing runs (and the status
    /// says why) while it is busy, once it is closed or while it is in another workspace
    pub(super) fn in_console(id: u64, run: impl FnOnce(&mut App) + 'static) -> Box<dyn FnOnce(&mut App)> {
        Box::new(move |a| match a.tab_index(id) {
            Some(i) if matches!(&a.tabs[i].kind, TabKind::Console(c) if c.running) => a.status = "The console is busy: nothing ran. Run it again when it finishes.".into(),
            Some(i) => {
                a.activate(i);
                run(a)
            }
            None if a.tab_mut(id).is_some() => a.status = "The console is in another workspace: nothing ran".into(),
            None => a.status = "The console was closed: nothing ran".into(),
        })
    }

    /// unsafe_ok = dangerous statement confirmed, prod_ok = Production confirmation (rows to change) given
    fn run_stmts_checked(&mut self, stmts: Vec<String>, explain: bool, confirmed: bool, prod_ok: bool) {
        let analyze = explain && self.analyze_next;
        let Some(t) = self.tabs.get(self.active) else { return };
        let kind = self.kind_of(&t.conn);
        let id = t.id;
        let target = t.target.clone();
        let conn_name = self.conn(&t.conn).map(|c| c.config.name.clone()).unwrap_or_default();
        // History (same log as the GUI); nothing of a temporary source (qurry-tui URL) is kept after it is gone
        let (hist_conn, hist_db, hist) = (t.conn.clone(), t.db.clone(), self.state.clone());
        let keep_history = !self.state.store.is_temporary(&hist_conn);
        let prod = self.tabs.get(self.active).and_then(|t| self.conn(&t.conn)).filter(|c| c.config.options.confirm_changes).map(|c| (c.config.name.clone(), self.tabs[self.active].target.clone()));
        let watch = prod.is_some();
        let cap = self.result_tabs;
        let t = &mut self.tabs[self.active];
        let TabKind::Console(c) = &mut t.kind else { return };
        if c.running || stmts.is_empty() {
            return;
        }
        if !confirmed
            && !explain
            && let Some((why, s)) = stmts.iter().find_map(|s| qurry_core::guard::unsafe_statement(s, kind).map(|w| (w, s.clone())))
        {
            let preview: String = sql::without_comments(&s, kind).chars().take(80).collect();
            self.popup = Some(Popup::Confirm { opened: None, sql: Some(kind), text: format!("{why}:\n  {preview}\nRun it anyway?"), on_yes: Self::in_console(id, move |a| a.run_stmts_checked(stmts, explain, true, prod_ok)) });
            return;
        }
        // Production Data Source: count the rows to change, show it, and ask (counting is SELECT count(*) — changes nothing)
        if let Some((name, target)) = prod
            && !prod_ok
            && !explain
        {
            // The GUI's rule (qurry_shared::production): a write keyword only inside a string or a comment doesn't make a read a write
            let writes: Vec<String> = qurry_shared::production::asked_statements(&stmts, kind, explain).into_iter().map(String::from).collect();
            if !writes.is_empty() {
                let st = self.state.clone();
                let fake = self.fake_db();
                self.status = "Counting the rows this will change…".into();
                self.spawn(
                    async move {
                        let mut out = vec![];
                        for w in writes {
                            let n = match fake {
                                Some(f) => match qurry_core::guard::impact_count_sql(&w, kind) {
                                    Some(q) => f(&q).map(|r| qurry_core::guard::impact_count(&r)).map_err(qurry_core::error::AppError::Msg),
                                    None => Ok(None),
                                },
                                None => st.preview_impact(target.clone(), w.clone()).await,
                            };
                            out.push((w, n));
                        }
                        out
                    },
                    move |a, counts| {
                        let lines: Vec<String> = counts
                            .iter()
                            .map(|(s, n)| {
                                let head: String = sql::without_comments(s, kind).chars().take(70).collect();
                                // The GUI's words; the dialog colors the line by its number (kit::organisms::confirm_lines)
                                let count = n.as_ref().map(|n| n.map(|n| n.max(0) as u64)).map_err(|e| e.to_string());
                                let (n, _) = qurry_shared::production::impact_line(s, kind, count);
                                format!("  {head}\n    → {n}")
                            })
                            .collect();
                        a.status.clear();
                        a.open_after_notices(Popup::Confirm {
                            opened: None,
                            sql: Some(kind),
                            text: format!("Production data source \"{name}\" — this changes data:\n\n{}\n\nRun it?", lines.join("\n")),
                            on_yes: Self::in_console(id, move |a| a.run_stmts_checked(stmts, explain, true, true)),
                        });
                    },
                );
                return;
            }
        }
        // EXPLAIN ANALYZE actually runs the statement. PostgreSQL·MySQL run it inside a transaction and roll back (below); drivers may
        // not support transactions. Ask when the rollback may not undo it all or nothing does (guard::explain_analyze_ask, the GUI's rule and words)
        let wraps = matches!(kind, DbKind::Postgres | DbKind::Mysql);
        // Each statement's Explain (qurry_shared::explain, the GUI's and MCP's): PostgreSQL as JSON for the plan tree, other kinds'
        // rows as they come. A kind without it (it depends on the kind alone, so the first statement already fails) says so in
        // Output, on the status line and on the statement's mark, and nothing is sent
        let json = kind == DbKind::Postgres;
        let built = match stmts.iter().filter(|_| explain).map(|s| qurry_shared::explain::explain_sql(s, kind, analyze, json)).collect::<Result<Vec<_>, _>>() {
            Ok(b) => b,
            Err(e) => {
                c.log(false, echo_line(&conn_name, &stmts[0]));
                c.log(true, e.clone());
                c.marks.set(c.editor.lines(), 0, MarkState::Err);
                self.status = e;
                // Output (with the reason) in front of an earlier result
                c.results.show(None);
                return;
            }
        };
        let pre = if explain { qurry_shared::explain::explain_prefix_len(kind, analyze, json) } else { 0 };
        let asks: Vec<(String, String)> = match analyze && !confirmed {
            true => stmts.iter().filter_map(|s| qurry_core::guard::explain_analyze_ask(s, kind).map(|w| (sql::without_comments(s, kind).chars().take(80).collect(), w))).collect(),
            false => vec![],
        };
        if !asks.is_empty() {
            self.popup = Some(Popup::Confirm {
                opened: None,
                sql: Some(kind),
                text: explain_analyze_ask_text(&asks),
                on_yes: Self::in_console(id, move |a| {
                    a.analyze_next = true;
                    a.run_stmts_checked(stmts, explain, true, true);
                    a.analyze_next = false;
                }),
            });
            return;
        }
        c.running = true;
        // While running, show Output (the SQL being run instead of the previous results)
        c.results.show(None);
        // The last run's error mark goes; this run's statements are where run_marked found them, on the lines it saw
        c.run_error = None;
        let (spans, lines0) = std::mem::take(&mut c.run_spans);
        let session = c.session.clone();
        let in_tx0 = c.in_tx;
        let st = self.state.clone();
        let stmts2 = stmts.clone();
        let tx = self.tx.clone();
        let echo_name = conn_name.clone();
        let fake = self.fake_db();
        self.status = "Executing…".into();
        self.spawn(
            async move {
                let mut out = vec![];
                // A statement's gutter mark, set as it starts and finishes
                let mark = |i: usize, state: MarkState| {
                    let _ = tx.send(Box::new(move |a: &mut App| {
                        if let Some(TabKind::Console(c)) = a.tab_mut(id).map(|t| &mut t.kind) {
                            c.marks.set(c.editor.lines(), i, state);
                        }
                    }));
                };
                for (i, s) in stmts2.into_iter().enumerate() {
                    // Put the running statement in Output right away (on one line, truncated if too long), and its gutter mark
                    let line = echo_line(&echo_name, &s);
                    let _ = tx.send(Box::new(move |a: &mut App| {
                        if let Some(TabKind::Console(c)) = a.tab_mut(id).map(|t| &mut t.kind) {
                            c.log(false, line);
                        }
                    }));
                    mark(i, MarkState::Running);
                    let q = built.get(i).cloned().unwrap_or_else(|| s.clone());
                    // Explain Analyze: run inside a transaction (a savepoint if one may be open: AppState::explain_wrap) and always roll
                    // back. Reads too: a function a SELECT calls may write
                    let dry = analyze && wraps;
                    let mut wrap = qurry_core::session::EXPLAIN_BEGIN;
                    // The wrap's first statement is the one that ends an earlier result's cursor: what it said of that result (#239)
                    let mut ended = None;
                    if dry {
                        let begun = match explain_wrap(&st, fake, &target, &session, in_tx0).await {
                            Ok(w) => {
                                wrap = w;
                                console_query(&st, fake, &target, w[0].into(), None, &session).await
                            }
                            Err(e) => Err(e),
                        };
                        match begun {
                            Ok(b) => ended = b.paging.ended,
                            Err(e) => {
                                mark(i, MarkState::Err);
                                out.push((s, Err(e), false, None));
                                break;
                            }
                        }
                    }
                    let r = console_query(&st, fake, &target, q.clone(), Some(500), &session).await;
                    let r = if dry {
                        match console_query(&st, fake, &target, wrap[1].into(), None, &session).await {
                            Ok(back) => r.map(|mut res| {
                                res.paging.ended = res.paging.ended.or(ended);
                                qurry_core::db::QueryResult { in_transaction: back.in_transaction, ..res }
                            }),
                            Err(e) => Err(format!("Roll back after Explain Analyze failed: {e}")),
                        }
                    } else {
                        r
                    };
                    let stop = r.is_err();
                    mark(i, if stop { MarkState::Err } else { MarkState::Ok });
                    // The server's spot, in the statement's own text (Explain sent it after its EXPLAIN …)
                    let at = r.as_ref().err().and_then(|e| qurry_shared::errors::error_position(e, &q)).and_then(|p| p.checked_sub(pre));
                    out.push((s, r, dry, at));
                    if stop {
                        break;
                    }
                }
                out
            },
            move |a, out| {
                // A result that can't load more says so on its grid's last lines at once (#239), as a failed load-more does
                let again = a.more_again(true);
                let Some(t) = a.tab_mut(id) else { return };
                let TabKind::Console(c) = &mut t.kind else { return };
                c.running = false;
                // Where the statements are now (edits since the run was planned moved them: Results::edited)
                let places = std::mem::take(&mut c.results.pending);
                let mut status = String::new();
                let n = out.len();
                // Changing statements already committed in Auto mode (reported on failure midway: earlier ones are not rolled back)
                let mut committed = 0;
                let mut warned = 0;
                let mut failed = false;
                let mut tls_err = None;
                // The tab of the last result: shown once the run ends (Output when none came, or a statement failed)
                let mut last = None;
                let ddl = out.iter().any(|(s, r, dry, _)| r.is_ok() && !dry && !explain && qurry_core::guard::is_ddl(s, kind));
                for (i, (s, r, dry, at)) in out.into_iter().enumerate() {
                    if r.is_ok() && keep_history {
                        let _ = hist.history.add(&hist_conn, Some(&hist_db), &s);
                    }
                    match r {
                        Ok(mut res) => {
                            let notices = std::mem::take(&mut res.notices);
                            // It ended the cursor of an earlier result that can't be read again: that grid says why (#239)
                            if let Some(e) = res.paging.ended.take()
                                && let Some(g) = c.results.tabs.iter_mut().map(|t| &mut t.grid).find(|g| g.result.paging.result_id == Some(e.id))
                            {
                                g.more_error = Some(more_failed(&e.why, &again));
                            }
                            // PG execution plan: indented operations · share (%) · warnings table
                            let mut res = match (explain && kind == DbKind::Postgres, res.rows.first().and_then(|r| r.first())) {
                                (true, Some(v)) => match qurry_core::plan::parse_pg(&crate::grid::raw_text(v).unwrap_or_default()) {
                                    Ok(p) => qurry_core::db::QueryResult { elapsed_ms: res.elapsed_ms, in_transaction: res.in_transaction, ..qurry_core::plan::to_result(&p) },
                                    Err(_) => res,
                                },
                                _ => res,
                            };
                            c.in_tx = res.in_transaction;
                            let warning = res.warning.clone();
                            if dry {
                                // A warning, not an error: it ran (Output draws WARNING lines in the warning colour, as the GUI does)
                                if let Some((warn, note)) = qurry_core::guard::explain_analyze_note(&s, kind) {
                                    c.log(false, format!("{}Explain Analyze {note}", if warn { WARNING } else { "" }));
                                }
                            } else if !res.in_transaction && !qurry_core::guard::is_read(&s, kind) {
                                committed += 1;
                            }
                            // What the server said while it ran, under the statement (as the GUI writes it)
                            for n in &notices {
                                c.log(false, n.line());
                            }
                            if res.has_result_set {
                                let msg = format!("{}{} row(s) retrieved in {} ms", res.rows.len(), if res.truncated { "+" } else { "" }, res.elapsed_ms);
                                c.log(false, msg.clone());
                                status = msg;
                                let no_more = res.paging.no_more.take();
                                let mut g = Grid::new(res);
                                g.more_session = Some(c.session.clone());
                                g.more_error = no_more.map(|why| more_failed(&why, &again));
                                let title = result_tabs::title(&s, i + 1);
                                let at = places.get(i);
                                let follow = at.map_or_else(|| s.clone(), |x| x.sql.clone());
                                last = Some(c.results.ran(cap, at.and_then(|x| x.stmt), at.and_then(|x| x.into), follow, s.clone(), title, g));
                            } else {
                                let msg = format!("{} row(s) affected in {} ms", res.rows_affected, res.elapsed_ms);
                                c.log(false, msg.clone());
                                // Production: announce if undo SQL was recorded (production audit log)
                                if watch && !dry && res.rows_affected > 0 && hist.audit.list(Some(&hist_conn), "", 1).first().is_some_and(|e| e.undo.is_some()) {
                                    c.log(false, "Undo saved — ⌃k › Production Log…".into());
                                }
                                status = msg;
                            }
                            // It ran, but its result couldn't be logged: not a failure (don't run it again). Several statements: counted below (as the GUI does)
                            if let Some(w) = warning {
                                warned += 1;
                                if n == 1 {
                                    status = format!("Warning: {}", w.lines().next().unwrap_or(""));
                                }
                                c.log(false, format!("{WARNING}{w}"));
                            }
                        }
                        Err(e) => {
                            c.log(true, e.clone());
                            tls_err = Some(e.clone());
                            if committed > 0 {
                                c.log(true, format!("Note: {committed} earlier statement(s) of this run were already committed (Auto mode) and were not rolled back"));
                            }
                            failed = true;
                            let first = qurry_shared::errors::without_position(e.lines().next().unwrap_or(""));
                            // Marked in the editor where it ran from (not if the text changed meanwhile); the status line says where
                            match spans.get(i).filter(|_| c.editor.lines() == lines0) {
                                Some(&span) => {
                                    let (span, at) = error_span(&s, at, span, &lines0);
                                    c.run_error = Some(RunError { span, lines: lines0.clone() });
                                    let ((row, col), _) = span;
                                    status = match at {
                                        Some(_) => format!("Error at line {}, col {}: {first} — fix it and run again", row + 1, col + 1),
                                        None => format!("Error: {first} — fix the statement and run it again"),
                                    };
                                }
                                None => status = format!("Error: {first}"),
                            }
                        }
                    }
                }
                c.results.show(if failed { None } else { last });
                if warned > 0 && n > 1 {
                    status = format!("{status} · {warned} with a warning (see Output)");
                }
                a.status = status;
                // If tables·columns were created, changed, or dropped, show it in the explorer right away
                if ddl {
                    a.schema_changed(&hist_conn, &hist_db);
                }
                // Even on error the session may have an open transaction (e.g. first Manual statement failed) → sync the Commit/Roll back display
                if failed {
                    a.sync_tx(id);
                }
                if let Some(e) = tls_err {
                    let conn = hist_conn.clone();
                    a.offer_tls_opt_in(&hist_conn, &e, move |a| a.reconnect_after_tls(conn, Some(id)));
                }
            },
        );
    }

    /// Read the console session's transaction state into the tab (after an error, the Commit / Roll back display may be stale)
    fn sync_tx(&mut self, id: u64) {
        let st = self.state.clone();
        let session = self.tab_mut(id).and_then(|t| if let TabKind::Console(c) = &t.kind { Some(c.session.clone()) } else { None });
        if let Some(session) = session {
            self.spawn(async move { st.tx_state(session).await }, move |a, in_tx| {
                if let Some(TabKind::Console(c)) = a.tab_mut(id).map(|t| &mut t.kind) {
                    c.in_tx = in_tx;
                }
            });
        }
    }

    /// The run key in a console's grid after a failed load: the shown result's own statement again (as the GUI's Run Again), not
    /// the one at the editor cursor. An Explain result never loads more, so it never runs here. Pending grid edits ask first, as
    /// execute() does
    pub fn rerun_result(&mut self) -> bool {
        let Some(tab) = self.tabs.get(self.active) else { return false };
        let id = tab.id;
        let TabKind::Console(c) = &tab.kind else { return false };
        let Some(t) = c.results.shown_tab().filter(|t| t.grid.more_error.is_some()) else { return false };
        let (at, run) = (result_tabs::RunAt { stmt: t.stmt, sql: t.sql.clone(), into: Some(t.id) }, t.ran.clone());
        let n: usize = c.results.tabs.iter().map(|t| t.grid.pending()).sum();
        if n == 0 {
            self.run_stmts(vec![run], vec![at], false, false);
            return true;
        }
        self.popup = Some(Popup::Confirm {
            opened: None,
            sql: None,
            text: self.pending_text(n, "run the statement"),
            on_yes: Self::in_console(id, move |a| {
                if let Some(TabKind::Console(c)) = a.tabs.get_mut(a.active).map(|t| &mut t.kind) {
                    c.results.tabs.iter_mut().for_each(|t| t.grid.revert());
                }
                a.run_stmts(vec![run], vec![at], false, false)
            }),
        });
        true
    }

    /// How a grid that can't load more says to go on: the console's run key in the grid (App::rerun_result), a table tab's r
    pub(crate) fn more_again(&self, console: bool) -> String {
        match console {
            true => format!("{} in the grid runs it again", self.keys.keys(Action::Execute).first().map_or_else(|| "—".into(), |k| crate::keys::disp(k))),
            false => "r runs it again".into(),
        }
    }

    pub fn fetch_more(&mut self) {
        let again = self.more_again(matches!(self.tabs.get(self.active).map(|t| &t.kind), Some(TabKind::Console(_))));
        let Some(t) = self.tabs.get_mut(self.active) else { return };
        let id = t.id;
        // A run in the tab is replacing the result: a load-more now would be answered for the old one
        let g = match &mut t.kind {
            TabKind::Console(c) if !c.running => c.grid_mut(),
            TabKind::Table(tt) if !tt.running => tt.grid.as_mut(),
            _ => None,
        };
        let Some(g) = g else { return };
        if !g.wants_more() {
            return;
        }
        g.loading_more = true;
        let sent = g.id;
        let (session, result) = (g.more_session.clone().unwrap(), g.result.paging.result_id);
        let st = self.state.clone();
        #[cfg(test)]
        let fake = self.fake_more;
        #[cfg(not(test))]
        let fake: Option<FakeDb> = None;
        self.spawn(async move { match fake { Some(f) => f(&result.map(|r| r.to_string()).unwrap_or_default()), None => st.fetch_more(session, result, Some(500)).await.map_err(app_err) } }, move |a, r| {
            let Some(t) = a.tab_mut(id) else { return };
            let g = match &mut t.kind {
                // The result tab asked for, shown or not
                TabKind::Console(c) => c.results.tabs.iter_mut().map(|t| &mut t.grid).find(|g| g.id == sent),
                TabKind::Table(tt) => tt.grid.as_mut(),
                _ => None,
            };
            // The tab ran again meanwhile: the answer is for the grid it replaced
            let Some(g) = g.filter(|g| g.id == sent) else { return };
            g.loading_more = false;
            match r {
                Ok(more) => {
                    g.append(more);
                    a.status = if g.result.truncated && g.rows() >= crate::grid::MAX_ROWS {
                        format!("Showing the first {} rows — export to CSV (x) for all of them", g.rows())
                    } else {
                        format!("{}{} rows", g.rows(), if g.result.truncated { "+" } else { "" })
                    };
                }
                Err(e) => {
                    // The result isn't complete: keep its "+" and say why no more rows came (status line, and the grid's bottom edge)
                    let why = more_failed(&e, &again);
                    g.more_error = Some(why.clone());
                    a.status = why;
                }
            }
        });
    }

    pub fn cancel(&mut self) {
        // The status line says a source reconnects (#135): Cancel stops the loads waiting on it, unless the active tab has its own
        // run or load-more to stop (the GUI: ⌘F2 stops the tab, the status bar's ✕ the reconnect)
        if !self.cancels_own() && self.cancel_reconnect() {
            return;
        }
        let Some(t) = self.tabs.get(self.active) else { return };
        // A run or a load-more (it reads on the tab's session too), or only a count of all rows (on a connection of its own)
        let Some(busy) = t.busy() else { return };
        let session = match &t.kind {
            TabKind::Console(c) => c.session.clone(),
            TabKind::Table(tt) => tt.session.clone(),
            // Its scan or value load (#220): dropped, as a table tab's metadata load
            TabKind::Redis(_) => return self.redis_cancel(t.id),
            _ => return,
        };
        if busy == COUNTING {
            return self.cancel_count(session);
        }
        let st = self.state.clone();
        self.spawn(async move { st.cancel_query(session).await.map_err(err) }, |a, r| {
            a.status = match r {
                Ok(true) => "Cancel requested".into(),
                Ok(false) => "Nothing to cancel".into(),
                Err(e) => e,
            }
        });
    }

    pub fn tx(&mut self, what: Action) {
        let Some(t) = self.tabs.get_mut(self.active) else { return };
        let id = t.id;
        let target = t.target.clone();
        let TabKind::Console(c) = &mut t.kind else { return };
        let session = c.session.clone();
        let st = self.state.clone();
        match what {
            Action::TxToggle => {
                let manual = !c.tx_manual;
                self.spawn(async move { st.set_tx_mode(target, session, manual).await.map_err(err) }, move |a, r| match r {
                    Ok(()) => {
                        if let Some(TabKind::Console(c)) = a.tab_mut(id).map(|t| &mut t.kind) {
                            c.tx_manual = manual;
                            if !manual {
                                c.in_tx = false;
                            }
                        }
                        a.status = format!("Transaction mode: {}", if manual { "Manual" } else { "Auto" });
                    }
                    Err(e) => a.status = e,
                });
            }
            Action::Commit | Action::Rollback => {
                let commit = what == Action::Commit;
                self.spawn(
                    async move { if commit { st.commit_tx(session).await } else { st.rollback_tx(session).await }.map_err(app_err) },
                    move |a, r| match r {
                        Ok(warning) => {
                            let done = if commit { "Committed" } else { "Rolled back" };
                            if let Some(TabKind::Console(c)) = a.tab_mut(id).map(|t| &mut t.kind) {
                                c.in_tx = false;
                                c.log(false, done.into());
                                if let Some(w) = &warning {
                                    c.log(false, format!("{WARNING}{w}"));
                                }
                            }
                            a.status = match warning {
                                Some(w) => format!("{done} · Warning: {}", w.lines().next().unwrap_or("")),
                                None => done.into(),
                            };
                        }
                        Err(e) => {
                            // In Output too: the status bar cuts it off, and a COMMIT on a lost connection says there to check the data
                            if let Some(TabKind::Console(c)) = a.tab_mut(id).map(|t| &mut t.kind) {
                                c.log(true, e.clone());
                                c.results.show(None);
                            }
                            // A failed COMMIT gets a notice to acknowledge, as in the GUI (not saved, or outcome unknown). A slow one
                            // can return while another popup is open: the notice goes over it
                            if commit {
                                a.notice(qurry_core::audit::commit_failed_title(&e).into(), qurry_shared::error_text::error_view(&e, None).details);
                            }
                            a.status = e;
                            a.sync_tx(id);
                        }
                    },
                );
            }
            _ => {}
        }
    }

    /// It ran, but the Production log couldn't record it: a popup, not a failure (running it again would repeat it)
    pub(crate) fn warn_ran(&mut self, warning: Option<String>) {
        if let Some(w) = warning {
            self.notice("Ran, with a warning".into(), w);
        }
    }
}

/// The line a grid keeps when it can't load more rows (a failed load-more, or a result that can't: #239): why, with how to go on
/// (App::more_again)
pub(crate) fn more_failed(why: &str, again: &str) -> String {
    qurry_shared::errors::more_rows_failed(why).replacen(':', &format!(" ({again}):"), 1)
}
