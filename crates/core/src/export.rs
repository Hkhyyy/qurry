//! Data export: text per format (CSV · TSV · JSON · SQL INSERT · Markdown) and the writer to a file or the clipboard
use crate::error::{AppError, AppResult};
use crate::store::DbKind;
use crate::transfer::{Format, Job};
use serde_json::Value;
use std::sync::Arc;
use std::sync::atomic::Ordering;

// ───────── Export: text per format ─────────

/// Builds lines per format. table = target of SQL INSERT (quoted name)
pub struct Encoder {
    pub format: Format,
    pub kind: DbKind,
    pub table: String,
    cols: Vec<String>,
    rows: u64,
}

impl Encoder {
    pub fn new(format: Format, kind: DbKind, table: impl Into<String>) -> Self {
        Encoder { format, kind, table: table.into(), cols: vec![], rows: 0 }
    }

    pub fn header(&mut self, cols: &[String]) -> String {
        self.cols = cols.to_vec();
        match self.format {
            // Excel is import only (export blocks it)
            Format::Csv | Format::Tsv | Format::Xlsx => self.delimited(cols.iter().map(|c| c.as_str())),
            Format::Json => "[".into(),
            Format::Sql => String::new(),
            Format::Markdown => {
                let names: Vec<String> = cols.iter().map(|c| md_cell(c)).collect();
                format!("| {} |\n|{}\n", names.join(" | "), " --- |".repeat(cols.len()))
            }
        }
    }

    pub fn row(&mut self, vals: &[Value]) -> String {
        self.rows += 1;
        match self.format {
            Format::Csv | Format::Tsv | Format::Xlsx => {
                let cells: Vec<String> = vals.iter().map(crate::db::cell_text).collect();
                self.delimited(cells.iter().map(|c| c.as_str()))
            }
            Format::Json => {
                let obj: serde_json::Map<String, Value> = self.cols.iter().cloned().zip(vals.iter().cloned()).collect();
                format!("{}  {}", if self.rows == 1 { "\n" } else { ",\n" }, Value::Object(obj))
            }
            Format::Sql => {
                let cols: Vec<String> = self.cols.iter().map(|c| crate::sql::quote_ident(self.kind, c)).collect();
                let vals: Vec<String> = vals.iter().map(|v| sql_literal(self.kind, v)).collect();
                format!("INSERT INTO {} ({}) VALUES ({});\n", self.table, cols.join(", "), vals.join(", "))
            }
            Format::Markdown => {
                let cells: Vec<String> = vals.iter().map(|v| md_cell(&crate::db::cell_text(v))).collect();
                format!("| {} |\n", cells.join(" | "))
            }
        }
    }

    pub fn footer(&self) -> String {
        match self.format {
            Format::Json if self.rows == 0 => "]\n".into(),
            Format::Json => "\n]\n".into(),
            _ => String::new(),
        }
    }

    pub fn rows(&self) -> u64 {
        self.rows
    }

    fn delimited<'a>(&self, cells: impl Iterator<Item = &'a str>) -> String {
        let d = if self.format == Format::Tsv { '\t' } else { ',' };
        let mut line = cells
            .map(|c| if c.contains([d, '"', '\n', '\r']) { format!("\"{}\"", c.replace('"', "\"\"")) } else { c.to_string() })
            .collect::<Vec<_>>()
            .join(&d.to_string());
        line.push('\n');
        line
    }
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


// ───────── Export: file / clipboard ─────────

/// Where to: a file, or text for the clipboard (in memory)
#[derive(Clone, Debug)]
pub enum Dest {
    File(std::path::PathBuf),
    Clipboard,
}

/// Up to this much for the clipboard (larger goes to a file)
const CLIPBOARD_MAX: usize = 64 << 20;

enum Out {
    File(tokio::io::BufWriter<tokio::fs::File>),
    Mem(Vec<u8>),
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
}

/// Finished export: row count and text (for the clipboard)
pub struct Exported {
    pub rows: u64,
    pub text: Option<String>,
}

impl Exporter {
    pub async fn create(enc: Encoder, dest: &Dest, job: Arc<Job>) -> AppResult<Self> {
        let out = match dest {
            Dest::File(p) => {
                let mut f = tokio::io::BufWriter::new(tokio::fs::File::create(p).await?);
                // CSV files get a BOM (so Excel doesn't garble non-ASCII text)
                if enc.format == Format::Csv {
                    tokio::io::AsyncWriteExt::write_all(&mut f, "\u{FEFF}".as_bytes()).await?;
                }
                Out::File(f)
            }
            Dest::Clipboard => Out::Mem(vec![]),
        };
        Ok(Exporter { enc, out, job, header: false, max_bytes: None, written: 0 })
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
        }
        Ok(())
    }

    pub fn has_header(&self) -> bool {
        self.header
    }

    pub async fn header(&mut self, cols: &[String]) -> AppResult<()> {
        self.header = true;
        let s = self.enc.header(cols);
        self.write(s).await
    }

    pub async fn row(&mut self, vals: &[Value]) -> AppResult<()> {
        self.job.check()?;
        let s = self.enc.row(vals);
        self.write(s).await?;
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
        };
        Ok(Exported { rows, text })
    }
}
