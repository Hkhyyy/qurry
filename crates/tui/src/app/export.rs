//! Export Data (x, #241): one form for the GUI's dialog — Format first, that format's settings, which rows, a file or the clipboard,
//! Open after export, the preview of the first rows (the core's writer) and the focused field's ⓘ text. The options, the folder
//! and the choices are the GUI's (settings.json "export"), saved when it exports
use super::{App, Popup};
use qurry_core::db::ColumnInfo;
use qurry_core::export::{self, ExportOptions, ExportPrefs, ExportPreview, ExportSpec, Eol, Quote, PREVIEW_ROWS};
use qurry_core::store::DbKind;
use qurry_core::transfer::{Dest, Format};
use serde_json::Value;

/// What to export: (connection target, SQL, name, table for SQL INSERT)
pub type Source = (String, String, String, Option<(String, String)>);
/// Columns and rows as read
pub type Rows = (Vec<ColumnInfo>, Vec<Vec<Value>>);
/// A grid's loaded rows and its selection (rows, columns as data indexes)
pub type GridPick = (Rows, Option<(Vec<usize>, Vec<usize>)>, Cut);
/// The cells the grid holds cut (Grid::cut: data row, column)
pub type Cut = std::collections::BTreeSet<(usize, usize)>;
/// Rows to write as they are, and the cells of them the grid holds cut ([row, column] in them)
pub type Picked = (Rows, Vec<[usize; 2]>);

/// A field of the form
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Field {
    Format,
    Separator,
    Quote,
    Eol,
    NullText,
    Header,
    Bom,
    Zeros,
    Sheet,
    Table,
    Pretty,
    MultiRow,
    Rows,
    To,
    File,
    Open,
}

/// Which rows: all (the query runs again), the grid's loaded ones, its selection
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scope {
    All,
    Loaded,
    Selection,
}

/// The settings rows the tallest format (CSV) has: every format's form is that tall, so switching doesn't move it
pub const SETTINGS_ROWS: usize = 7;

const SEPARATORS: [(&str, &str); 4] = [(",", ", comma"), (";", "; semicolon"), ("\t", "tab"), ("|", "| pipe")];

pub struct ExportForm {
    pub src: Source,
    pub kind: DbKind,
    /// The grid's loaded rows and its selection (rows, columns as data indexes), when exported from a grid
    pub grid: Option<GridPick>,
    /// The first rows of a source no grid holds (the explorer's table), read for the preview
    pub sample: Option<Rows>,
    pub prefs: ExportPrefs,
    pub path: String,
    pub scope: Scope,
    pub sel: usize,
    /// Why the preview couldn't be read, or the export can't start (its one line above the keys, ⌃d its Details)
    pub message: Option<String>,
    /// The statement is a plain read, so All rows may run it again (qurry_shared::guard::reruns_as_read)
    pub rerun: bool,
}

impl ExportForm {
    pub fn format(&self) -> Format {
        self.prefs.format
    }

    pub fn options(&self) -> ExportOptions {
        self.prefs.options(self.format())
    }

    fn set(&mut self, f: impl FnOnce(&mut ExportOptions)) {
        let mut o = self.options();
        f(&mut o);
        self.prefs.formats.insert(self.format(), o);
    }

    /// Excel goes to a file only
    pub fn clipboard(&self) -> bool {
        self.prefs.clipboard && self.format() != Format::Xlsx
    }

    /// The fields in order: Format, the format's settings, then Rows, To, File, Open after export
    pub fn fields(&self) -> Vec<Field> {
        use Field as F;
        let settings: &[Field] = match self.format() {
            Format::Csv => &[F::Separator, F::Quote, F::Eol, F::NullText, F::Header, F::Bom, F::Zeros],
            Format::Tsv => &[F::Quote, F::Eol, F::NullText, F::Header, F::Bom, F::Zeros],
            Format::Xlsx => &[F::Sheet, F::Header],
            Format::Json => &[F::Pretty],
            Format::Sql => &[F::Table, F::MultiRow],
            Format::Markdown => &[F::NullText],
        };
        [&[F::Format][..], settings, &[F::Rows, F::To, F::File, F::Open]].concat()
    }

    pub fn focused(&self) -> Field {
        let f = self.fields();
        f[self.sel.min(f.len() - 1)]
    }

    pub fn label(f: Field) -> &'static str {
        match f {
            Field::Format => "Format",
            Field::Separator => "Separator",
            Field::Quote => "Quote values",
            Field::Eol => "Line separator",
            Field::NullText => "NULL text",
            Field::Header => "Column header",
            Field::Bom => "UTF-8 BOM",
            Field::Zeros => "Keep leading zeros for Excel",
            Field::Sheet => "Sheet name",
            Field::Table => "Table",
            Field::Pretty => "Pretty print",
            Field::MultiRow => "Multi-row INSERT",
            Field::Rows => "Rows",
            Field::To => "To",
            Field::File => "File",
            Field::Open => "Open after export",
        }
    }

    /// Typed into (the rest are picked with ←→ / Space)
    pub fn is_text(f: Field) -> bool {
        matches!(f, Field::NullText | Field::Sheet | Field::Table | Field::File)
    }

    /// Doesn't apply now (drawn dim, doesn't change): the file's fields while to the clipboard, Clipboard for Excel stays off
    pub fn disabled(&self, f: Field) -> bool {
        matches!(f, Field::File | Field::Open) && self.clipboard()
    }

    fn scope_label(&self, s: Scope) -> String {
        match (s, &self.grid) {
            (Scope::All, _) => "all rows".into(),
            (Scope::Loaded, Some(((_, rows), _, _))) => format!("loaded · {}", qurry_core::format::thousands(rows.len() as u64)),
            (Scope::Selection, Some((_, Some((r, c)), _))) => format!("selection · {} × {}", r.len(), c.len()),
            (Scope::Loaded, None) => "loaded".into(),
            (Scope::Selection, _) => "selection".into(),
        }
    }

    /// The scopes this export has: all; loaded from a grid; selection when the grid has one
    /// The scopes this export has: all, when the statement may run again; loaded and the selection from a grid, unless a value
    /// they'd write is cut there (#243)
    pub fn scopes(&self) -> Vec<Scope> {
        let mut s = if self.rerun { vec![Scope::All] } else { vec![] };
        if let Some((_, pick, _)) = &self.grid {
            s.extend([Scope::Loaded].into_iter().chain(pick.is_some().then_some(Scope::Selection)).filter(|&x| !self.cut_in(x)));
        }
        s
    }

    /// A value the scope would write is held cut by the grid: a long text (Grid::cut) or a binary value past 64 bytes
    fn cut_in(&self, scope: Scope) -> bool {
        self.picked(scope).is_some_and(|((_, rows), cut)| !cut.is_empty() || rows.iter().flatten().any(|v| v.as_str().is_some_and(qurry_shared::guard::cut_binary)))
    }

    /// The value as drawn: ◂ a choice ▸, [x] / [ ], text (an empty one says what it means)
    pub fn value(&self, f: Field) -> String {
        let o = self.options();
        let choice = |v: &str| format!("◂ {v} ▸");
        let check = |on: bool| format!("[{}]", if on { "x" } else { " " });
        let text = |v: &str, empty: &str| if v.is_empty() { format!("({empty})") } else { v.to_string() };
        match f {
            Field::Format => choice(self.format().label()),
            Field::Separator => choice(SEPARATORS.iter().find(|s| s.0 == o.separator).map_or(o.separator.as_str(), |s| s.1)),
            Field::Quote => choice(if o.quote == Quote::Always { "always" } else { "when needed" }),
            Field::Eol => choice(if o.eol == Eol::Crlf { "CRLF (Windows)" } else { "LF (macOS, Linux)" }),
            Field::NullText => text(&o.null_text, "empty"),
            Field::Header => check(o.header),
            Field::Bom => check(o.bom),
            Field::Zeros => check(o.leading_zeros),
            Field::Sheet => text(&o.sheet, &self.src.2),
            Field::Table => text(&o.table, &self.source_table()),
            Field::Pretty => check(o.pretty),
            Field::MultiRow => check(o.multi_row),
            Field::Rows => choice(&self.scope_label(self.scope)),
            Field::To => choice(if self.clipboard() { "clipboard" } else { "file" }),
            Field::File => self.path.clone(),
            Field::Open => check(self.prefs.open_after && !self.clipboard()),
        }
    }

    fn source_table(&self) -> String {
        match &self.src.3 {
            Some((s, t)) if !s.is_empty() => format!("{s}.{t}"),
            Some((_, t)) => t.clone(),
            None => "result".into(),
        }
    }

    /// What the focused field means (the GUI's ⓘ, said once)
    pub fn info(&self) -> &'static str {
        match self.focused() {
            Field::Format => match self.format() {
                Format::Xlsx => "Text columns stay text, so 01012341234 and 01234 keep their zeros; numbers and dates stay numbers and dates; NULL is an empty cell. Each format keeps its own settings.",
                Format::Json => "An array of objects, one per row; numbers stay numbers, NULL is null. Each format keeps its own settings.",
                Format::Sql => "One INSERT per row; text and dates are quoted, so leading zeros stay. Each format keeps its own settings.",
                Format::Markdown => "A table for docs, issues and pull requests. Each format keeps its own settings.",
                Format::Tsv => "Tab-separated text: pastes into a spreadsheet as cells. Each format keeps its own settings.",
                Format::Csv => "Comma-separated text, for spreadsheets and other tools. Each format keeps its own settings.",
            },
            Field::Zeros => "Digits that start with 0 (01012341234, 01234) are written as =\"01012341234\", so Excel keeps them as text; other apps read it as it is. For a file only Excel opens, export Excel (.xlsx).",
            Field::Bom => "Lets Excel on Windows read 한글 and other non-ASCII text. Some tools show it as a stray character at the start.",
            Field::Header if self.format() == Format::Xlsx => "Bold, and stays in view while scrolling.",
            Field::Pretty => "Indented, one key per line. Off: one row per line, smaller.",
            Field::MultiRow => "One INSERT for up to 1,000 rows: faster to run, harder to edit by hand.",
            Field::Rows if !self.rerun => qurry_shared::guard::RERUN_NOT_READ,
            Field::Rows if self.cut_in(Scope::Loaded) || self.cut_in(Scope::Selection) => qurry_shared::guard::CUT_NOT_WHOLE,
            Field::Rows => "All rows runs the query again; loaded: the rows the grid holds; selection: the selected cells' rows and columns.",
            Field::To => "Clipboard: up to 64 MB (over SSH through the terminal). Excel is always a file; to paste into a sheet, copy TSV.",
            _ => "",
        }
    }

    /// ←→ / Space on a picked field: the next (or previous) value
    pub fn change(&mut self, f: Field, back: bool) {
        let step = |n: usize, i: usize| if back { (i + n - 1) % n } else { (i + 1) % n };
        match f {
            Field::Format => {
                let i = Format::ALL.iter().position(|x| *x == self.format()).unwrap_or(0);
                self.set_format(Format::ALL[step(Format::ALL.len(), i)]);
            }
            Field::Separator => self.set(|o| {
                let i = SEPARATORS.iter().position(|s| s.0 == o.separator).unwrap_or(0);
                o.separator = SEPARATORS[step(SEPARATORS.len(), i)].0.into();
            }),
            Field::Quote => self.set(|o| o.quote = if o.quote == Quote::Always { Quote::Needed } else { Quote::Always }),
            Field::Eol => self.set(|o| o.eol = if o.eol == Eol::Crlf { Eol::Lf } else { Eol::Crlf }),
            Field::Header => self.set(|o| o.header = !o.header),
            Field::Bom => self.set(|o| o.bom = !o.bom),
            Field::Zeros => self.set(|o| o.leading_zeros = !o.leading_zeros),
            Field::Pretty => self.set(|o| o.pretty = !o.pretty),
            Field::MultiRow => self.set(|o| o.multi_row = !o.multi_row),
            Field::Rows => {
                let s = self.scopes();
                if s.is_empty() {
                    return;
                }
                let i = s.iter().position(|x| *x == self.scope).unwrap_or(0);
                self.scope = s[step(s.len(), i)];
            }
            Field::To if self.format() != Format::Xlsx => self.prefs.clipboard = !self.prefs.clipboard,
            Field::Open if !self.clipboard() => self.prefs.open_after = !self.prefs.open_after,
            _ => {}
        }
    }

    /// The format, the file's extension with it; the focus stays on Format
    pub fn set_format(&mut self, f: Format) {
        self.prefs.format = f;
        let p = std::path::Path::new(&self.path);
        self.path = p.with_extension(f.ext()).to_string_lossy().into_owned();
    }

    /// The text field's value to type into
    pub fn text_mut(&mut self, f: Field, edit: impl FnOnce(&mut String)) {
        match f {
            Field::File => edit(&mut self.path),
            Field::NullText => self.set(|o| edit(&mut o.null_text)),
            Field::Sheet => self.set(|o| edit(&mut o.sheet)),
            Field::Table => self.set(|o| edit(&mut o.table)),
            _ => {}
        }
    }

    /// The rows a scope writes and the cells of them the grid holds cut: None for all rows (the query runs again)
    fn picked(&self, scope: Scope) -> Option<Picked> {
        let ((cols, rows), pick, cut) = self.grid.as_ref()?;
        match (scope, pick) {
            (Scope::All, _) => None,
            (Scope::Selection, Some((r, c))) => {
                let c: Vec<usize> = c.iter().copied().filter(|&c| c < cols.len()).collect();
                let r: Vec<usize> = r.iter().copied().filter(|&r| r < rows.len()).collect();
                let out = r.iter().map(|&r| c.iter().map(|&c| rows[r].get(c).cloned().unwrap_or(Value::Null)).collect()).collect();
                let at = |x: usize, list: &[usize]| list.iter().position(|&y| y == x);
                let cut = cut.iter().filter_map(|&(cr, cc)| Some([at(cr, &r)?, at(cc, &c)?])).collect();
                Some(((c.iter().map(|&c| cols[c].clone()).collect(), out), cut))
            }
            _ => Some(((cols.clone(), rows.clone()), cut.iter().filter(|(r, _)| *r < rows.len()).map(|&(r, c)| [r, c]).collect())),
        }
    }

    /// What the chosen scope writes
    pub fn rows(&self) -> Option<Picked> {
        self.picked(self.scope)
    }

    /// The preview: the scope's rows (all rows: the loaded ones, or the source's first rows), the first few, through the core's writer
    pub fn preview(&self) -> Option<ExportPreview> {
        let rows = match (self.scope, &self.grid) {
            (Scope::All, Some(((c, r), _, _))) => Some((c.clone(), r.iter().take(PREVIEW_ROWS).cloned().collect())),
            (_, Some(_)) => self.rows().map(|(r, _)| r),
            (_, None) => self.sample.clone(),
        }?;
        let n = rows.1.len().min(PREVIEW_ROWS);
        Some(export::preview(self.format(), &self.options(), self.kind, &rows.0, &rows.1[..n]))
    }
}

impl App {
    /// x: the Export form for the selected table or the current tab, from the remembered choices
    pub fn export_start(&mut self) {
        let Some((src, grid, kind)) = self.export_source() else {
            self.status = "Select a table, or open a table or console tab to export".into();
            return;
        };
        let prefs = self.state.store.export_prefs();
        let name = src.2.split_whitespace().next().unwrap_or("result").to_string();
        let path = prefs.file(&name, prefs.format);
        let explorer = grid.is_none();
        let (target, sql) = (src.0.clone(), src.1.clone());
        // A change (DELETE … RETURNING) or a locking read: only the rows the grid holds, never All rows
        let rerun = qurry_shared::guard::reruns_as_read(&sql, kind);
        let mut form = Box::new(ExportForm { src, kind, grid, sample: None, prefs, path, scope: if rerun || explorer { Scope::All } else { Scope::Loaded }, sel: 0, message: None, rerun });
        // Loaded holds cut values (#243): the first scope left, if any
        if let Some(&s) = form.scopes().first() {
            form.scope = s;
        }
        self.popup = Some(Popup::Export(form));
        if explorer {
            let st = self.state.clone();
            self.spawn(async move { st.export_sample(target, sql).await.map_err(|e| e.to_string()) }, |a, r| {
                if let Some(Popup::Export(f)) = a.popup_under() {
                    match r {
                        Ok(q) => f.sample = Some((q.columns, q.rows)),
                        Err(e) => f.message = Some(e),
                    }
                }
            });
        }
    }

    /// Enter: export to a full path with the format's extension (core's export::checked_path), asking first when the file is
    /// there already; a path it refuses stays in the form with why
    pub fn export_submit(&mut self, mut form: Box<ExportForm>) {
        // Nothing to export as it is: All rows would run a change again, and the grid's rows hold cut values
        if !form.scopes().contains(&form.scope) {
            form.message = Some(if form.scope == Scope::All { qurry_shared::guard::RERUN_NOT_READ } else { qurry_shared::guard::CUT_NOT_WHOLE }.into());
            self.popup = Some(Popup::Export(form));
            return;
        }
        let file = match (!form.clipboard()).then(|| export::checked_path(&form.path, form.format())).transpose() {
            Ok(f) => f,
            Err(e) => {
                form.message = Some(e.to_string());
                self.popup = Some(Popup::Export(form));
                return;
            }
        };
        match file {
            Some(p) if p.exists() => {
                let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                self.popup = Some(Popup::Confirm { text: format!("{name} already exists. Replace it?"), sql: None, on_yes: Box::new(move |a: &mut App| a.export_run(form, Some(p))), opened: None });
            }
            f => self.export_run(form, f),
        }
    }

    fn export_run(&mut self, form: Box<ExportForm>, file: Option<std::path::PathBuf>) {
        let ExportForm { src: (target, sql, name, table), prefs, .. } = &*form;
        let clipboard = file.is_none();
        let dest = file.map_or(Dest::Clipboard, Dest::File);
        let dir = match &dest {
            Dest::File(p) => export::dir_of(&p.to_string_lossy()),
            Dest::Clipboard => None,
        };
        let saved = ExportPrefs { dir: dir.unwrap_or_else(|| prefs.dir.clone()), ..prefs.clone() };
        let unsaved = self.state.store.set_export_prefs(&saved).err().map(|e| format!(" (settings not saved: {e})")).unwrap_or_default();
        let spec = ExportSpec { format: form.format(), options: form.options(), dest: dest.clone(), table: table.clone(), name: name.clone() };
        let (label, open) = (format!("Export {name}"), prefs.open_after && !clipboard);
        let to = match &dest {
            Dest::File(p) => format!(" to {}", p.display()),
            Dest::Clipboard => String::new(),
        };
        let job = self.start_job(&label);
        let (st, j2, target, sql, rows) = (self.state.clone(), job.clone(), target.clone(), sql.clone(), form.rows());
        self.spawn(
            async move {
                match rows {
                    Some(((c, r), cut)) => st.export_rows(&target, &c, &r, &cut, spec, j2).await,
                    None => st.export(target, sql, spec, j2).await,
                }
            },
            move |a, r| {
                a.end_job(&job);
                match r {
                    Ok(e) => match e.text {
                        // Over SSH the text goes through the terminal (OSC 52), which takes about 1 MB at most
                        Some(text) if over_ssh() && text.len() > OSC52_MAX => {
                            a.status = format!("Not copied: {} KB is more than the terminal's clipboard takes over SSH (1 MB). Export to a file instead.", qurry_core::format::thousands(text.len() as u64 / 1024));
                        }
                        Some(text) => {
                            crate::input::copy(a, &text);
                            a.status = format!("Copied {} rows ({} KB) to the clipboard", qurry_core::format::thousands(e.rows), qurry_core::format::thousands(text.len() as u64 / 1024));
                        }
                        None => {
                            a.status = format!("Exported {} rows{to}", qurry_core::format::thousands(e.rows));
                            if let (true, Dest::File(p)) = (open, &dest)
                                && let Err(e) = open_file(p)
                            {
                                a.status += &format!(" (couldn't open it: {e})");
                            }
                        }
                    },
                    Err(e) => a.status = format!("{label}: {e}"),
                }
                a.status += &unsaved;
            },
        );
    }
}

/// Text the clipboard takes over SSH: OSC 52 goes through the terminal, and terminals cut or drop more than about this
const OSC52_MAX: usize = 1 << 20;

fn over_ssh() -> bool {
    std::env::var_os("SSH_CONNECTION").is_some() || std::env::var_os("SSH_TTY").is_some()
}

/// Open after export: the file checked_path let through, in its app (`open` / `xdg-open`, fixed argv, no shell). Over SSH (and in
/// tests) nothing opens
fn open_file(p: &std::path::Path) -> std::io::Result<()> {
    if cfg!(test) || over_ssh() {
        return Ok(());
    }
    let null = std::process::Stdio::null;
    let mut child = std::process::Command::new(if cfg!(target_os = "macos") { "open" } else { "xdg-open" }).arg(p).stdin(null()).stdout(null()).stderr(null()).spawn()?;
    // Reaped off the UI thread so it doesn't linger as a zombie
    drop(std::thread::spawn(move || child.wait()));
    Ok(())
}
