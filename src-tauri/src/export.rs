//! Export Data (#241): the dialog's remembered choices, the preview, the first rows of a source, and the export itself — of the
//! whole query run again, or of rows the grid already holds
use crate::app::AppState;
use crate::commands::{report_progress, save_dialog};
use crate::error::AppResult;
use qurry_core::db::{ColumnInfo, QueryResult};
use qurry_core::export::{checked_path, ExportOptions, ExportPreview, ExportPrefs, ExportSpec};
use qurry_core::transfer::{Dest, Format};
use serde_json::Value;
use tauri::State;

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportDone {
    rows: u64,
    /// Path, if written to a file
    path: Option<String>,
    /// Text, if clipboard (the frontend puts it on the clipboard)
    text: Option<String>,
    /// Why Open after export didn't open the file (the export itself succeeded)
    open_error: Option<String>,
}

/// Rows the grid holds: its loaded rows, or its selection's rows and columns
#[derive(serde::Deserialize)]
pub struct Rows {
    columns: Vec<ColumnInfo>,
    rows: Vec<Vec<Value>>,
    /// Cells of `rows` the grid holds cut ([row, column]): core refuses them (#243)
    #[serde(default)]
    cut: Vec<[usize; 2]>,
}

/// The export: to the file at `path` (overwritten: the dialog asked first) or the clipboard. `rows` given: those, else the query run
/// again to the end. Opens the file afterwards when asked
#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub async fn export_data(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    id: String,
    sql: String,
    format: Format,
    options: ExportOptions,
    path: Option<String>,
    default_name: String,
    table: Option<(String, String)>,
    rows: Option<Rows>,
    open: bool,
    job: String,
) -> AppResult<ExportDone> {
    // The webview's path goes through the core's check (a full path, the format's extension, not a link), so a page can't write or
    // open ~/.zshrc or a LaunchAgent; only that file is opened afterwards
    let dest = match &path {
        Some(p) => Dest::File(checked_path(p, format)?),
        None => Dest::Clipboard,
    };
    let path = match &dest {
        Dest::File(p) => Some(p.display().to_string()),
        Dest::Clipboard => None,
    };
    let spec = ExportSpec { format, options, dest, table, name: default_name };
    let ticker = report_progress(&app, &state, &job);
    let r = match rows {
        Some(r) => state.export_rows(&id, &r.columns, &r.rows, &r.cut, spec, job).await,
        None => state.export(id, sql, spec, job).await,
    };
    ticker.abort();
    let r = r?;
    let open_error = match (open, &path) {
        (true, Some(p)) => tauri_plugin_opener::open_path(p, None::<&str>).err().map(|e| e.to_string()),
        _ => None,
    };
    Ok(ExportDone { rows: r.rows, path, text: r.text, open_error })
}

/// The dialog's remembered choices and each format's options (settings.json "export", shared with the TUI)
#[tauri::command]
pub fn export_prefs(state: State<'_, AppState>) -> ExportPrefs {
    state.store.export_prefs()
}

#[tauri::command]
pub fn save_export_prefs(state: State<'_, AppState>, prefs: ExportPrefs) -> AppResult<()> {
    state.store.set_export_prefs(&prefs)
}

/// The first rows as the format writes them
#[tauri::command]
pub fn export_preview(state: State<'_, AppState>, id: String, format: Format, options: ExportOptions, columns: Vec<ColumnInfo>, rows: Vec<Vec<Value>>) -> AppResult<ExportPreview> {
    state.export_preview(&id, format, &options, &columns, &rows)
}

/// The first rows of a source no grid holds (the Database Explorer's table), read only
#[tauri::command]
pub async fn export_sample(state: State<'_, AppState>, id: String, sql: String) -> AppResult<QueryResult> {
    state.export_sample(id, sql).await
}

/// Choose…: the save dialog, starting with the file's name → the path picked, None if closed
#[tauri::command]
pub fn pick_export_path(app: tauri::AppHandle, path: String, format: Format) -> Option<String> {
    let name = std::path::Path::new(&path).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    save_dialog(&app, &name, format.label(), &[format.ext()])
}

/// Whether the file the export would write is already there (the dialog asks before replacing it); a path the export refuses says why
#[tauri::command]
pub fn export_path_exists(path: String, format: Format) -> AppResult<bool> {
    Ok(checked_path(&path, format)?.exists())
}
