//! Export Data (#241): the dialog's remembered choices, the preview, the first rows of a source, and the export itself — of the
//! whole query run again, or of rows the grid already holds
use crate::app::AppState;
use crate::commands::{report_progress, save_dialog};
use crate::error::AppResult;
use qurry_core::db::{ColumnInfo, QueryResult};
use qurry_core::export::{ExportOptions, ExportPreview, ExportPrefs, ExportSpec};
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
}

/// The export: to a file (save dialog) or the clipboard. `rows` given: those, else the query run again to the end. Opens the file
/// afterwards when asked. None if the save dialog is closed
#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub async fn export_data(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    id: String,
    sql: String,
    format: Format,
    options: ExportOptions,
    clipboard: bool,
    default_name: String,
    table: Option<(String, String)>,
    rows: Option<Rows>,
    open: bool,
    job: String,
) -> AppResult<Option<ExportDone>> {
    let dest = if clipboard {
        Dest::Clipboard
    } else {
        let name = format!("{default_name}.{}", format.ext());
        let Some(path) = save_dialog(&app, &name, format.label(), &[format.ext()]) else { return Ok(None) };
        Dest::File(path.into())
    };
    let path = match &dest {
        Dest::File(p) => Some(p.display().to_string()),
        Dest::Clipboard => None,
    };
    let spec = ExportSpec { format, options, dest, table, name: default_name };
    let ticker = report_progress(&app, &state, &job);
    let r = match rows {
        Some(r) => state.export_rows(&id, &r.columns, &r.rows, spec, job).await,
        None => state.export(id, sql, spec, job).await,
    };
    ticker.abort();
    let r = r?;
    let open_error = match (open, &path) {
        (true, Some(p)) => tauri_plugin_opener::open_path(p, None::<&str>).err().map(|e| e.to_string()),
        _ => None,
    };
    Ok(Some(ExportDone { rows: r.rows, path, text: r.text, open_error }))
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
