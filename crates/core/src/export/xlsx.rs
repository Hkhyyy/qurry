//! Excel (.xlsx) export: one typed cell per value — the database's text stays text (so 010… and 01234 keep their zeros), numbers,
//! dates and booleans are written as such — a bold header row frozen in place, and the next sheet past Excel's row limit. Rows go
//! to temporary files as they come (constant memory), the workbook is put together by save
use super::ExportOptions;
use crate::db::ColumnInfo;
use crate::error::{AppError, AppResult};
use rust_xlsxwriter::{ExcelDateTime, Format as CellFormat, Workbook, XlsxError};
use serde::Serialize;
use serde_json::Value;

/// Rows a sheet holds (Excel's limit, the header row included)
pub const XLSX_MAX_ROWS: u32 = 1_048_576;
/// Characters a cell holds; longer text is cut
const CELL_MAX_CHARS: usize = 32_767;
/// Digits a number keeps in Excel; a longer integer is written as text so no digit changes
const EXCEL_DIGITS: u32 = 15;

impl From<XlsxError> for AppError {
    fn from(e: XlsxError) -> Self {
        AppError::Msg(format!("Couldn't write the Excel file: {e}"))
    }
}

/// How a value goes into a cell
#[derive(Debug, PartialEq)]
enum Cell {
    Empty,
    Text(String),
    Number(f64),
    Bool(bool),
    /// y, m, d and, for a timestamp, h, min, s
    Date(u16, u8, u8, Option<(u16, u8, f64)>),
}

/// Typed by the value, and by the column's database type for text that holds a number (NUMERIC, DECIMAL) or a date (DATE,
/// TIMESTAMP, DATETIME). Anything else that is text stays text; a timestamp with a time zone too (Excel has no zone)
fn cell(v: &Value, ty: &str) -> Cell {
    let ty = ty.to_ascii_uppercase();
    match v {
        Value::Null => Cell::Empty,
        Value::Bool(b) => Cell::Bool(*b),
        Value::Number(n) => match (n.as_i64(), n.as_f64()) {
            (Some(i), _) if i.unsigned_abs() >= 10u64.pow(EXCEL_DIGITS) => Cell::Text(n.to_string()),
            (None, _) if n.as_u64().is_some() => Cell::Text(n.to_string()),
            (_, Some(f)) => Cell::Number(f),
            _ => Cell::Text(n.to_string()),
        },
        Value::String(s) if matches!(ty.as_str(), "NUMERIC" | "DECIMAL" | "NEWDECIMAL") => match s.parse::<f64>() {
            Ok(f) if f.is_finite() && s.bytes().filter(u8::is_ascii_digit).count() <= EXCEL_DIGITS as usize => Cell::Number(f),
            _ => Cell::Text(s.clone()),
        },
        Value::String(s) if matches!(ty.as_str(), "DATE" | "TIMESTAMP" | "DATETIME") => date(s).unwrap_or_else(|| Cell::Text(s.clone())),
        Value::String(s) => Cell::Text(s.clone()),
        other => Cell::Text(other.to_string()),
    }
}

/// "2024-03-15" or "2024-03-15 12:30:00(.123456)" within Excel's years (1900–9999), else None (stays text)
fn date(s: &str) -> Option<Cell> {
    let (d, t) = match s.split_once([' ', 'T']) {
        Some((d, t)) => (d, Some(t)),
        None => (s, None),
    };
    let mut p = d.split('-');
    let (y, m, dd) = (p.next()?, p.next()?, p.next()?);
    if p.next().is_some() || y.len() != 4 || m.len() != 2 || dd.len() != 2 {
        return None;
    }
    let (y, m, dd): (u16, u8, u8) = (y.parse().ok()?, m.parse().ok()?, dd.parse().ok()?);
    let time = match t {
        None => None,
        Some(t) => {
            let mut p = t.split(':');
            let (h, mi, sec) = (p.next()?.parse().ok()?, p.next()?.parse().ok()?, p.next()?);
            if p.next().is_some() || !sec.bytes().all(|b| b.is_ascii_digit() || b == b'.') {
                return None;
            }
            Some((h, mi, sec.parse().ok()?))
        }
    };
    ((1900..=9999).contains(&y) && ExcelDateTime::from_ymd(y, m, dd).is_ok()).then_some(Cell::Date(y, m, dd, time))
}

/// A cell of the preview: the text Excel shows and how it is typed
#[derive(Debug, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SheetCell {
    pub text: String,
    /// text · number · date · bool · empty · header
    pub kind: &'static str,
}

fn sheet_cell(v: &Value, ty: &str) -> SheetCell {
    let shown = crate::db::cell_text(v);
    let (text, kind) = match cell(v, ty) {
        Cell::Empty => (String::new(), "empty"),
        Cell::Text(s) => (s, "text"),
        Cell::Number(_) => (shown, "number"),
        Cell::Bool(b) => ((if b { "TRUE" } else { "FALSE" }).into(), "bool"),
        Cell::Date(..) => (shown, "date"),
    };
    SheetCell { text, kind }
}

/// The preview's cells: the header (when on) and the rows, typed as the export writes them
pub(super) fn preview(opts: &ExportOptions, cols: &[ColumnInfo], rows: &[Vec<Value>]) -> Vec<Vec<SheetCell>> {
    let head = opts.header.then(|| cols.iter().map(|c| SheetCell { text: c.name.clone(), kind: "header" }).collect());
    head.into_iter().chain(rows.iter().map(|r| r.iter().zip(cols).map(|(v, c)| sheet_cell(v, &c.type_name)).collect())).collect()
}

/// A sheet name Excel takes: at most 31 characters, none of []:*?/\, not empty
fn sheet_name(s: &str, suffix: &str) -> String {
    let clean: String = s.chars().map(|c| if "[]:*?/\\".contains(c) { '_' } else { c }).collect();
    let clean = clean.trim().trim_matches('\'');
    let base = if clean.is_empty() { "Sheet" } else { clean };
    let room = 31 - suffix.chars().count();
    format!("{}{suffix}", base.chars().take(room).collect::<String>())
}

/// The workbook being written: its sheets, the row on the current one, the columns and the formats
pub(super) struct Sheets {
    wb: Workbook,
    path: std::path::PathBuf,
    name: String,
    header: bool,
    cols: Vec<ColumnInfo>,
    sheets: usize,
    row: u32,
    /// Rows per sheet (XLSX_MAX_ROWS; less in tests)
    pub(super) limit: u32,
    bold: CellFormat,
    day: CellFormat,
    time: CellFormat,
}

impl Sheets {
    pub(super) fn new(path: std::path::PathBuf, opts: &ExportOptions) -> AppResult<Self> {
        let name = if opts.sheet.trim().is_empty() { "result".into() } else { opts.sheet.trim().to_string() };
        Ok(Sheets {
            wb: Workbook::new(),
            path,
            name,
            header: opts.header,
            cols: vec![],
            sheets: 0,
            row: 0,
            limit: XLSX_MAX_ROWS,
            bold: CellFormat::new().set_bold(),
            day: CellFormat::new().set_num_format("yyyy-mm-dd"),
            time: CellFormat::new().set_num_format("yyyy-mm-dd hh:mm:ss"),
        })
    }

    /// A new sheet ("name", then "name (2)" …) with the header row, bold and frozen
    fn next_sheet(&mut self) -> AppResult<()> {
        self.sheets += 1;
        let suffix = if self.sheets == 1 { String::new() } else { format!(" ({})", self.sheets) };
        let name = sheet_name(&self.name, &suffix);
        let ws = self.wb.add_worksheet_with_constant_memory()?;
        ws.set_name(name)?;
        self.row = 0;
        if self.header {
            for (c, col) in self.cols.iter().enumerate() {
                ws.write_string_with_format(0, c as u16, col.name.as_str(), &self.bold)?;
            }
            ws.set_freeze_panes(1, 0)?;
            self.row = 1;
        }
        Ok(())
    }

    pub(super) fn header(&mut self, cols: &[ColumnInfo]) -> AppResult<()> {
        self.cols = cols.to_vec();
        self.next_sheet()
    }

    pub(super) fn row(&mut self, vals: &[Value]) -> AppResult<()> {
        if self.sheets == 0 || self.row >= self.limit {
            self.next_sheet()?;
        }
        let (r, idx) = (self.row, self.sheets - 1);
        let ws = self.wb.worksheet_from_index(idx)?;
        for (c, v) in vals.iter().enumerate() {
            let ty = self.cols.get(c).map_or("", |c| c.type_name.as_str());
            let c = c as u16;
            match cell(v, ty) {
                Cell::Empty => {}
                Cell::Text(s) if s.chars().count() > CELL_MAX_CHARS => ws.write_string(r, c, s.chars().take(CELL_MAX_CHARS).collect::<String>()).map(|_| ())?,
                Cell::Text(s) => ws.write_string(r, c, s).map(|_| ())?,
                Cell::Number(f) => ws.write_number(r, c, f).map(|_| ())?,
                Cell::Bool(b) => ws.write_boolean(r, c, b).map(|_| ())?,
                // A date or time Excel can't take (a second past 59, an hour past 23) is that value's text, not a failed export
                Cell::Date(y, m, d, t) => match ExcelDateTime::from_ymd(y, m, d).and_then(|dt| t.map_or(Ok(dt.clone()), |(h, mi, s)| dt.and_hms(h, mi, s))) {
                    Ok(dt) => ws.write_datetime_with_format(r, c, dt, if t.is_some() { &self.time } else { &self.day }).map(|_| ())?,
                    Err(_) => ws.write_string(r, c, crate::db::cell_text(v)).map(|_| ())?,
                },
            }
        }
        self.row += 1;
        Ok(())
    }

    pub(super) fn save(mut self) -> AppResult<()> {
        // No rows and no header call (an empty result of a driver): one empty sheet, so the file opens
        if self.sheets == 0 {
            self.next_sheet()?;
        }
        Ok(self.wb.save(&self.path)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cells_are_typed_by_value_and_column_type() {
        assert_eq!(cell(&Value::from("01012341234"), "VARCHAR"), Cell::Text("01012341234".into()));
        assert_eq!(cell(&Value::from(42), "INT4"), Cell::Number(42.0));
        assert_eq!(cell(&Value::from(1.5), "FLOAT8"), Cell::Number(1.5));
        assert_eq!(cell(&Value::from(true), "BOOL"), Cell::Bool(true));
        assert_eq!(cell(&Value::Null, "TEXT"), Cell::Empty);
        assert_eq!(cell(&Value::from("12.50"), "NUMERIC"), Cell::Number(12.5));
        // More digits than Excel keeps: text, so none changes
        assert_eq!(cell(&Value::from("1234567890.123456789"), "NUMERIC"), Cell::Text("1234567890.123456789".into()));
        assert_eq!(cell(&Value::from(9_007_199_254_740_993i64), "INT8"), Cell::Text("9007199254740993".into()));
        assert_eq!(cell(&Value::from("2024-03-15"), "DATE"), Cell::Date(2024, 3, 15, None));
        assert_eq!(cell(&Value::from("2024-03-15 12:30:05.250"), "TIMESTAMP"), Cell::Date(2024, 3, 15, Some((12, 30, 5.25))));
        assert_eq!(cell(&Value::from("2024-03-15 12:30:05"), "DATETIME"), Cell::Date(2024, 3, 15, Some((12, 30, 5.0))));
        // A date in a text column, a zone, infinity and years Excel can't show stay text
        assert_eq!(cell(&Value::from("2024-03-15"), "VARCHAR"), Cell::Text("2024-03-15".into()));
        assert_eq!(cell(&Value::from("2024-03-15 12:30:05+09"), "TIMESTAMPTZ"), Cell::Text("2024-03-15 12:30:05+09".into()));
        assert_eq!(cell(&Value::from("infinity"), "DATE"), Cell::Text("infinity".into()));
        assert_eq!(cell(&Value::from("1899-12-31"), "DATE"), Cell::Text("1899-12-31".into()));
        assert_eq!(cell(&serde_json::json!({"a": 1}), "JSONB"), Cell::Text("{\"a\":1}".into()));
    }

    #[test]
    fn sheet_names_excel_takes() {
        assert_eq!(sheet_name("customer", ""), "customer");
        assert_eq!(sheet_name("a/b:c", " (2)"), "a_b_c (2)");
        assert_eq!(sheet_name("", ""), "Sheet");
        assert_eq!(sheet_name(&"x".repeat(40), " (3)").chars().count(), 31);
    }
}
