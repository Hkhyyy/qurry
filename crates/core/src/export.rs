//! Data export: text per format (CSV · TSV · JSON · SQL INSERT · Markdown) or an Excel workbook (xlsx), to a file or the clipboard,
//! with each format's options (ExportOptions, kept per format in settings.json "export" for the GUI and the TUI) and the preview
//! of the first rows that the same writer makes
use crate::db::ColumnInfo;
use crate::error::{AppError, AppResult};
use crate::store::DbKind;
use crate::transfer::{Format, Job};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::Ordering;

mod xlsx;
#[cfg(test)]
mod tests;

pub use xlsx::{SheetCell, XLSX_MAX_ROWS};

// ───────── Options ─────────

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Quote {
    /// Only values holding the separator, a quote or a line break
    #[default]
    Needed,
    /// Every text value (numbers and booleans stay bare)
    Always,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Eol {
    #[default]
    Lf,
    Crlf,
}

/// One format's options. Each format reads only its own: CSV/TSV the separator (CSV), quote, line separator, header, NULL text,
/// BOM and leading zeros; Markdown the NULL text; Excel the sheet and header; JSON pretty; SQL INSERT the table and multi-row.
/// Empty `table` / `sheet`: the source's (never saved, they belong to one export)
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ExportOptions {
    pub header: bool,
    pub null_text: String,
    pub separator: String,
    pub quote: Quote,
    pub eol: Eol,
    pub bom: bool,
    /// Text of digits starting with 0 as ="0123", so Excel keeps it as text (CSV/TSV)
    pub leading_zeros: bool,
    pub sheet: String,
    pub pretty: bool,
    pub table: String,
    pub multi_row: bool,
}

impl Default for ExportOptions {
    fn default() -> Self {
        ExportOptions {
            header: true,
            null_text: String::new(),
            separator: ",".into(),
            quote: Quote::Needed,
            eol: Eol::Lf,
            bom: false,
            leading_zeros: false,
            sheet: String::new(),
            pretty: false,
            table: String::new(),
            multi_row: false,
        }
    }
}

impl ExportOptions {
    /// A format's defaults: what each wrote before the options (a CSV file starts with a BOM so Excel reads non-ASCII text)
    pub fn for_format(f: Format) -> Self {
        ExportOptions { bom: f == Format::Csv, ..Default::default() }
    }

    fn separator(&self, f: Format) -> char {
        match f {
            Format::Tsv => '\t',
            _ => self.separator.chars().next().unwrap_or(','),
        }
    }

    /// Empty table / sheet → the source's: `table` the quoted (schema.)name for SQL INSERT, `name` the sheet
    pub fn for_source(mut self, kind: DbKind, table: Option<&(String, String)>, name: &str) -> Self {
        if self.table.trim().is_empty() {
            let q = |s: &str| crate::sql::quote_ident(kind, s);
            self.table = match table {
                Some((s, t)) if !s.is_empty() => format!("{}.{}", q(s), q(t)),
                Some((_, t)) => q(t),
                None => "result".into(),
            };
        }
        if self.sheet.trim().is_empty() {
            self.sheet = name.into();
        }
        self
    }
}

/// The Export dialog / form remembered (settings.json "export", GUI and TUI): last format, clipboard, open after export, and each
/// format's options
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ExportPrefs {
    pub format: Format,
    pub clipboard: bool,
    pub open_after: bool,
    /// The folder of the last file ("~/…" for one under the home folder)
    pub dir: String,
    pub formats: BTreeMap<Format, ExportOptions>,
}

impl Default for ExportPrefs {
    fn default() -> Self {
        ExportPrefs { format: Format::Csv, clipboard: false, open_after: true, dir: "~/Downloads".into(), formats: BTreeMap::new() }
    }
}

impl ExportPrefs {
    pub fn options(&self, f: Format) -> ExportOptions {
        self.formats.get(&f).cloned().unwrap_or_else(|| ExportOptions::for_format(f))
    }

    /// The file to write `name` to in the remembered folder, with the format's extension
    pub fn file(&self, name: &str, f: Format) -> String {
        format!("{}/{name}.{}", self.dir.trim_end_matches('/'), f.ext())
    }
}

/// "~/x" → under the home folder; anything else as typed
pub fn expand_path(p: &str) -> std::path::PathBuf {
    match (p.trim().strip_prefix("~/"), dirs::home_dir()) {
        (Some(rest), Some(home)) => home.join(rest),
        _ => p.trim().into(),
    }
}

/// The folder of a file as the prefs keep it ("~/…" under the home folder); None when the path names no folder (keep the last one)
pub fn dir_of(path: &str) -> Option<String> {
    let dir = std::path::Path::new(path.trim()).parent().map(|d| d.to_string_lossy().into_owned()).filter(|d| !d.is_empty())?;
    Some(match dirs::home_dir().map(|h| h.to_string_lossy().into_owned()) {
        Some(h) if dir.starts_with(&h) && !h.is_empty() => format!("~{}", &dir[h.len()..]),
        _ => dir,
    })
}

/// The file an export may write, from what was typed (the GUI's webview or the TUI's form): a full path or ~/…, ending in the
/// format's extension (added when it doesn't), and not a symbolic link (it would write wherever the link points)
pub fn checked_path(p: &str, f: Format) -> AppResult<std::path::PathBuf> {
    let t = p.trim();
    if !(t.starts_with('/') || t.starts_with("~/")) {
        return Err(AppError::Msg("Type a full path or ~/…".into()));
    }
    let mut path = expand_path(t);
    if path.file_name().is_none() || t.ends_with('/') {
        return Err(AppError::Msg("Type the file's name after the folder".into()));
    }
    if !path.extension().is_some_and(|e| e.eq_ignore_ascii_case(f.ext())) {
        let mut name = path.file_name().unwrap_or_default().to_os_string();
        name.push(format!(".{}", f.ext()));
        path.set_file_name(name);
    }
    if std::fs::symlink_metadata(&path).is_ok_and(|m| m.file_type().is_symlink()) {
        return Err(AppError::Msg(format!("{} is a link; choose the file itself", path.display())));
    }
    Ok(path)
}

/// Where a file export writes until it ends: next to the file, renamed over it on success, so a failure or a cancel leaves a file
/// that was there as it was
pub fn partial(p: &std::path::Path) -> std::path::PathBuf {
    let mut name = p.file_name().unwrap_or_default().to_os_string();
    name.push(".qurry-partial");
    p.with_file_name(name)
}

impl crate::store::Store {
    /// What was saved, every format's options filled in (its defaults until it was used)
    pub fn export_prefs(&self) -> ExportPrefs {
        let mut p: ExportPrefs = self.settings().remove("export").and_then(|v| serde_json::from_value(v).ok()).unwrap_or_default();
        for f in Format::ALL {
            p.formats.entry(f).or_insert_with(|| ExportOptions::for_format(f));
        }
        p
    }

    /// Saves them without the table and sheet names, which belong to the one export
    pub fn set_export_prefs(&self, p: &ExportPrefs) -> AppResult<()> {
        let mut p = p.clone();
        for o in p.formats.values_mut() {
            (o.table, o.sheet) = (String::new(), String::new());
        }
        self.set_setting("export", serde_json::to_value(p)?)
    }
}

// ───────── Text per format ─────────

/// Statements a multi-row INSERT holds at most
pub const MULTI_ROW_MAX: u32 = 1000;

/// Builds the text per format. table = target of SQL INSERT (quoted name; the options' table when set)
pub struct Encoder {
    pub format: Format,
    pub kind: DbKind,
    pub table: String,
    pub opts: ExportOptions,
    cols: Vec<ColumnInfo>,
    /// JSON keys: the column names, a repeated one suffixed _2, _3 …
    keys: Vec<String>,
    rows: u64,
    /// Rows in the open multi-row INSERT
    in_stmt: u32,
}

impl Encoder {
    pub fn new(format: Format, kind: DbKind, table: impl Into<String>) -> Self {
        Encoder { format, kind, table: table.into(), opts: ExportOptions::for_format(format), cols: vec![], keys: vec![], rows: 0, in_stmt: 0 }
    }

    /// With these options (their table, when set, is the SQL INSERT target as written)
    pub fn with_options(mut self, opts: ExportOptions) -> Self {
        if !opts.table.trim().is_empty() {
            self.table = opts.table.trim().to_string();
        }
        self.opts = opts;
        self
    }

    /// The columns, with their database types (SQL INSERT writes binary values by them)
    pub fn header(&mut self, cols: &[ColumnInfo]) -> String {
        self.cols = cols.to_vec();
        self.keys = unique_keys(cols.iter().map(|c| c.name.as_str()));
        match self.format {
            Format::Csv | Format::Tsv | Format::Xlsx if !self.opts.header => String::new(),
            Format::Csv | Format::Tsv | Format::Xlsx => {
                let cells: Vec<String> = cols.iter().map(|c| self.quoted(&c.name, true)).collect();
                self.line(cells)
            }
            Format::Json => "[".into(),
            Format::Sql => String::new(),
            Format::Markdown => {
                let names: Vec<String> = cols.iter().map(|c| md_cell(&c.name)).collect();
                format!("| {} |\n|{}\n", names.join(" | "), " --- |".repeat(cols.len()))
            }
        }
    }

    pub fn row(&mut self, vals: &[Value]) -> String {
        self.rows += 1;
        match self.format {
            Format::Csv | Format::Tsv | Format::Xlsx => {
                let cells: Vec<String> = vals.iter().map(|v| self.delimited_cell(v)).collect();
                self.line(cells)
            }
            Format::Json => format!("{}{}", if self.rows == 1 { "\n" } else { ",\n" }, self.json_object(vals)),
            Format::Sql => self.insert(vals),
            Format::Markdown => {
                let cells: Vec<String> = vals.iter().map(|v| if v.is_null() { md_cell(&self.opts.null_text) } else { md_cell(&crate::db::cell_text(v)) }).collect();
                format!("| {} |\n", cells.join(" | "))
            }
        }
    }

    pub fn footer(&self) -> String {
        match self.format {
            Format::Json if self.rows == 0 => "]\n".into(),
            Format::Json => "\n]\n".into(),
            Format::Sql if self.in_stmt > 0 => ";\n".into(),
            _ => String::new(),
        }
    }

    pub fn rows(&self) -> u64 {
        self.rows
    }

    fn line(&self, cells: Vec<String>) -> String {
        let mut line = cells.join(&self.opts.separator(self.format).to_string());
        line.push_str(if self.opts.eol == Eol::Crlf { "\r\n" } else { "\n" });
        line
    }

    /// In quotes (a quote inside doubled) when it holds the separator, a quote or a line break, or always for text if set
    fn quoted(&self, s: &str, text: bool) -> String {
        let d = self.opts.separator(self.format);
        if (text && self.opts.quote == Quote::Always) || s.contains([d, '"', '\n', '\r']) { format!("\"{}\"", s.replace('"', "\"\"")) } else { s.to_string() }
    }

    fn delimited_cell(&self, v: &Value) -> String {
        match v {
            Value::Null => self.quoted(&self.opts.null_text, false),
            Value::Number(_) | Value::Bool(_) => self.quoted(&v.to_string(), false),
            // Written as it is, not quoted again: Excel reads ="…" as a formula giving the text
            Value::String(s) if self.opts.leading_zeros && leading_zero(s) => format!("=\"{s}\""),
            // For Excel, text Excel would run as a formula (=, +, -, @, a tab or CR first) starts with ' so it stays text
            Value::String(s) if self.opts.leading_zeros && s.starts_with(['=', '+', '-', '@', '\t', '\r']) => self.quoted(&format!("'{s}"), true),
            other => self.quoted(&crate::db::cell_text(other), true),
        }
    }

    /// One object in column order: on one line, or indented one key per line (pretty)
    fn json_object(&self, vals: &[Value]) -> String {
        let pairs = self.keys.iter().zip(vals).map(|(c, v)| (Value::String(c.clone()).to_string(), v.to_string()));
        if self.opts.pretty {
            let body: Vec<String> = pairs.map(|(k, v)| format!("    {k}: {v}")).collect();
            if body.is_empty() { "  {}".into() } else { format!("  {{\n{}\n  }}", body.join(",\n")) }
        } else {
            let body: Vec<String> = pairs.map(|(k, v)| format!("{k}:{v}")).collect();
            format!("  {{{}}}", body.join(","))
        }
    }

    fn insert(&mut self, vals: &[Value]) -> String {
        let cols: Vec<String> = self.cols.iter().map(|c| crate::sql::quote_ident(self.kind, &c.name)).collect();
        let ty = |i: usize| self.cols.get(i).map_or("", |c| c.type_name.as_str());
        let tuple = format!("({})", vals.iter().enumerate().map(|(i, v)| sql_value(self.kind, ty(i), v)).collect::<Vec<_>>().join(", "));
        let head = format!("INSERT INTO {} ({}) VALUES", self.table, cols.join(", "));
        if !self.opts.multi_row {
            return format!("{head} {tuple};\n");
        }
        let s = if self.in_stmt == 0 { format!("{head}\n  {tuple}") } else { format!(",\n  {tuple}") };
        self.in_stmt += 1;
        if self.in_stmt == MULTI_ROW_MAX {
            self.in_stmt = 0;
            return s + ";\n";
        }
        s
    }
}

/// Digits only, starting with 0 and more than one: a phone number or zip code that Excel would read as a number
pub fn leading_zero(s: &str) -> bool {
    s.len() > 1 && s.starts_with('0') && s.bytes().all(|b| b.is_ascii_digit())
}

/// Column names as JSON keys: a name the result repeats gets _2, _3 … (id, id_2), so no key is lost
fn unique_keys<'a>(names: impl Iterator<Item = &'a str>) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    names
        .map(|n| {
            let mut k = n.to_string();
            let mut i = 2;
            while !seen.insert(k.clone()) {
                k = format!("{n}_{i}");
                i += 1;
            }
            k
        })
        .collect()
}

/// A value of an INSERT by its column's type: binary as binary (PostgreSQL bytea '\x…'::bytea, MySQL BLOB / BINARY 0x…, '' when
/// empty), so it isn't written as the text "0x…"; the rest as sql_literal
fn sql_value(kind: DbKind, ty: &str, v: &Value) -> String {
    let ty = ty.to_ascii_uppercase();
    if let Value::String(s) = v
        && let Some(hex) = s.strip_prefix("0x").filter(|h| h.bytes().all(|b| b.is_ascii_hexdigit()))
    {
        match kind {
            DbKind::Postgres if ty == "BYTEA" => return format!("'\\x{}'::bytea", hex.to_ascii_lowercase()),
            DbKind::Mysql if ty.contains("BLOB") || ty.contains("BINARY") => return if hex.is_empty() { "''".into() } else { format!("0x{}", hex.to_ascii_uppercase()) },
            _ => {}
        }
    }
    sql_literal(kind, v)
}

/// SQL value: NULL · numbers · TRUE/FALSE as is, the rest quoted (MySQL also escapes backslashes)
pub(crate) fn sql_literal(kind: DbKind, v: &Value) -> String {
    match v {
        Value::Null => "NULL".into(),
        Value::Bool(b) => if *b { "TRUE" } else { "FALSE" }.into(),
        Value::Number(n) => n.to_string(),
        other => {
            let mut s = crate::db::cell_text(other).replace('\'', "''");
            if kind == DbKind::Mysql {
                s = s.replace('\\', "\\\\");
            }
            format!("'{s}'")
        }
    }
}

/// Markdown table cell: keep | and newlines from breaking the table
fn md_cell(s: &str) -> String {
    s.replace('|', "\\|").replace("\r\n", "<br>").replace('\n', "<br>")
}

// ───────── Preview ─────────

/// The first rows as they will be written: the text, or for Excel the cells with their type
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportPreview {
    pub text: Option<String>,
    pub sheet: Option<Vec<Vec<SheetCell>>>,
}

/// The preview of `rows` (the first few) in `format` with `opts`, by the writer the export uses
pub fn preview(format: Format, opts: &ExportOptions, kind: DbKind, cols: &[ColumnInfo], rows: &[Vec<Value>]) -> ExportPreview {
    if format == Format::Xlsx {
        return ExportPreview { text: None, sheet: Some(xlsx::preview(opts, cols, rows)) };
    }
    let mut enc = Encoder::new(format, kind, "result").with_options(opts.clone());
    let mut text = enc.header(cols);
    for r in rows {
        text += &enc.row(r);
    }
    text += &enc.footer();
    ExportPreview { text: Some(text), sheet: None }
}

// ───────── To a file / the clipboard ─────────

/// Where to: a file, or text for the clipboard (in memory)
#[derive(Clone, Debug)]
pub enum Dest {
    File(std::path::PathBuf),
    Clipboard,
}

/// Excel is binary: a file only
pub(crate) fn xlsx_to_clipboard() -> AppError {
    AppError::Msg("Excel goes to a file. To paste into a sheet, copy TSV.".into())
}

/// Up to this much for the clipboard (larger goes to a file)
const CLIPBOARD_MAX: usize = 64 << 20;

enum Out {
    File(tokio::io::BufWriter<tokio::fs::File>),
    Mem(Vec<u8>),
    /// Excel: the workbook is written by finish
    Xlsx(Box<xlsx::Sheets>),
}

/// Writes rows in the given format. Bumps job progress per row and stops if cancelled
pub struct Exporter {
    enc: Encoder,
    out: Out,
    job: Arc<Job>,
    header: bool,
    /// Bytes that may be written to the file (MCP export). None = no limit
    max_bytes: Option<u64>,
    written: u64,
    /// The file, written as partial(target) until finish renames it
    target: Option<std::path::PathBuf>,
}

/// Finished export: row count and text (for the clipboard)
pub struct Exported {
    pub rows: u64,
    pub text: Option<String>,
}

impl Exporter {
    pub async fn create(enc: Encoder, dest: &Dest, job: Arc<Job>) -> AppResult<Self> {
        let out = match dest {
            Dest::File(p) if enc.format == Format::Xlsx => Out::Xlsx(Box::new(xlsx::Sheets::new(partial(p), &enc.opts)?)),
            Dest::Clipboard if enc.format == Format::Xlsx => return Err(xlsx_to_clipboard()),
            Dest::File(p) => {
                let mut f = tokio::io::BufWriter::new(tokio::fs::File::create(partial(p)).await?);
                if enc.opts.bom && matches!(enc.format, Format::Csv | Format::Tsv) {
                    tokio::io::AsyncWriteExt::write_all(&mut f, "\u{FEFF}".as_bytes()).await?;
                }
                Out::File(f)
            }
            Dest::Clipboard => Out::Mem(vec![]),
        };
        let target = match dest {
            Dest::File(p) => Some(p.clone()),
            Dest::Clipboard => None,
        };
        Ok(Exporter { enc, out, job, header: false, max_bytes: None, written: 0, target })
    }

    /// To a CSV file (MCP · old API)
    pub async fn csv_file(path: &std::path::Path) -> AppResult<Self> {
        Self::create(Encoder::new(Format::Csv, DbKind::Postgres, ""), &Dest::File(path.into()), Job::new()).await
    }

    /// Sets the writable size (stops with an error when exceeded)
    pub fn max_bytes(mut self, n: u64) -> Self {
        self.max_bytes = Some(n);
        self
    }

    async fn write(&mut self, s: String) -> AppResult<()> {
        self.written += s.len() as u64;
        if let Some(m) = self.max_bytes.filter(|m| self.written > *m) {
            return Err(AppError::Msg(format!("The export is over {} MB — narrow the query", m >> 20)));
        }
        match &mut self.out {
            Out::File(f) => tokio::io::AsyncWriteExt::write_all(f, s.as_bytes()).await?,
            Out::Mem(v) => {
                if v.len() + s.len() > CLIPBOARD_MAX {
                    return Err(AppError::Msg(format!("Too large for the clipboard (over {} MB). Export to a file instead.", CLIPBOARD_MAX >> 20)));
                }
                v.extend_from_slice(s.as_bytes())
            }
            Out::Xlsx(_) => {}
        }
        Ok(())
    }

    pub fn has_header(&self) -> bool {
        self.header
    }

    /// The columns, with their database types (Excel writes numbers, dates and booleans typed by them)
    pub async fn header(&mut self, cols: &[ColumnInfo]) -> AppResult<()> {
        self.header = true;
        if let Out::Xlsx(x) = &mut self.out {
            return x.header(cols);
        }
        let s = self.enc.header(cols);
        self.write(s).await
    }

    pub async fn row(&mut self, vals: &[Value]) -> AppResult<()> {
        self.job.check()?;
        if let Out::Xlsx(x) = &mut self.out {
            x.row(vals)?;
            self.enc.rows += 1;
        } else {
            let s = self.enc.row(vals);
            self.write(s).await?;
        }
        self.job.rows.fetch_add(1, Ordering::Relaxed);
        self.job.done.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }

    pub async fn finish(mut self) -> AppResult<Exported> {
        let s = self.enc.footer();
        self.write(s).await?;
        let rows = self.enc.rows();
        let text = match self.out {
            Out::File(mut f) => {
                tokio::io::AsyncWriteExt::flush(&mut f).await?;
                None
            }
            Out::Mem(v) => Some(String::from_utf8_lossy(&v).into_owned()),
            Out::Xlsx(x) => {
                x.save()?;
                None
            }
        };
        if let Some(p) = &self.target {
            tokio::fs::rename(partial(p), p).await?;
        }
        Ok(Exported { rows, text })
    }
}

// ───────── What to export ─────────

/// One export: format, its options, where to, and the source (its table for SQL INSERT, its name for the sheet)
#[derive(Clone, Debug)]
pub struct ExportSpec {
    pub format: Format,
    pub options: ExportOptions,
    pub dest: Dest,
    pub table: Option<(String, String)>,
    pub name: String,
}

impl ExportSpec {
    /// The format's default options; the sheet is named after the table, else "result"
    pub fn new(format: Format, dest: Dest, table: Option<(String, String)>) -> Self {
        let name = table.as_ref().map_or_else(|| "result".to_string(), |t| t.1.clone());
        ExportSpec { format, options: ExportOptions::for_format(format), dest, table, name }
    }

    pub(crate) fn encoder(&self, kind: DbKind) -> Encoder {
        let opts = self.options.clone().for_source(kind, self.table.as_ref(), &self.name);
        Encoder::new(self.format, kind, opts.table.clone()).with_options(opts)
    }
}

impl crate::app::AppState {
    /// Exports rows already read (the grid's loaded rows or its selection), without running anything. `cut`: the cells of `rows`
    /// the grid holds cut ([row, column], QueryResult.cut); with any of them, or a binary value cut at 64 bytes, nothing is written
    /// (#243): the file would hold the start of the value only
    pub async fn export_rows(&self, id: &str, cols: &[ColumnInfo], rows: &[Vec<Value>], cut: &[[usize; 2]], spec: ExportSpec, job_id: String) -> AppResult<Exported> {
        if !cut.is_empty() || rows.iter().flatten().any(|v| v.as_str().is_some_and(qurry_shared::guard::cut_binary)) {
            return Err(AppError::Msg(qurry_shared::guard::CUT_NOT_WHOLE.into()));
        }
        let job = self.job(&job_id).unwrap_or_else(|| self.start_job(&job_id));
        job.total.store(rows.len() as u64, Ordering::Relaxed);
        let r = async {
            let mut out = Exporter::create(spec.encoder(self.kind_of(id)?), &spec.dest, job.clone()).await?;
            out.header(cols).await?;
            for row in rows {
                out.row(row).await?;
            }
            out.finish().await
        }
        .await;
        self.end_job(&job_id);
        if let (Err(_), Dest::File(p)) = (&r, &spec.dest) {
            let _ = std::fs::remove_file(partial(p));
        }
        r
    }

    /// The first rows of a query for the preview, read only (an export from the Database Explorer, where no grid holds rows)
    pub async fn export_sample(&self, id: String, sql: String) -> AppResult<crate::db::QueryResult> {
        self.run_read_only(id, sql, PREVIEW_ROWS).await
    }

    /// The preview of `rows` for the data source's kind (SQL INSERT quotes its way)
    pub fn export_preview(&self, id: &str, format: Format, opts: &ExportOptions, cols: &[ColumnInfo], rows: &[Vec<Value>]) -> AppResult<ExportPreview> {
        Ok(preview(format, opts, self.kind_of(id)?, cols, &rows[..rows.len().min(PREVIEW_ROWS)]))
    }
}

/// Rows the preview shows
pub const PREVIEW_ROWS: usize = 5;
