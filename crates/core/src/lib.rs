//! Qurry engine. The GUI (Tauri) · TUI · MCP server all use this crate's `app::AppState`.
/// Turn off diagnostic logs on stderr (the TUI owns the screen, MCP stdout is the protocol); the log file (logfile) still has them
pub static QUIET: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// qurry-core's version (Copy Diagnostics shows it next to the app's)
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
/// MCP server: open drivers so they can't touch anything outside the server (local files·URLs·extension installs) (DuckDB enable_external_access = false)
pub static SANDBOX: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

#[macro_export]
macro_rules! log {
    ($($t:tt)*) => {
        $crate::logfile::log(&format!($($t)*))
    };
}

pub mod app;
pub mod audit;
pub mod backup;
mod backend;
pub use backend::{db, redis_paged, redis_read, redisdb};
pub mod dba;
pub mod diagnostics;
pub mod dsn;
pub mod ddl;
pub mod editable;
pub mod erd;
pub mod export;
pub mod error;
/// What the console runs (Query Execution settings), shared with the GUI through WASM
pub use qurry_shared::exec;
pub mod fake;
pub mod guard;
pub mod hints;
pub mod history;
pub mod import;
pub mod logfile;
/// Command shortcut table and key notation, shared with the GUI through WASM
pub use qurry_shared::keymap;
pub mod meta;
pub mod plugin;
pub mod migrate;
pub use backend::mysql_db as mysql;
pub mod notice;
mod password_command;
pub mod plan;
pub mod rag;
pub mod search_cache;
pub mod secrets;
pub mod session;
pub mod sql;
pub mod ssm;
pub mod ssh_config;
#[cfg(any(test, feature = "testenv"))]
pub mod testenv;
pub mod store;
pub mod subset;
pub mod theme_images;
mod timefmt;
pub mod transfer;
pub mod tunnel;
pub mod update;
pub mod workspaces;
pub mod zone;
/// Console autocompletion rules (one copy, also the GUI's through WASM)
pub use qurry_shared::complete;
/// Grid and search helpers shared with the GUI through WASM (time fractions, tab labels, extractors, fuzzy scores, key folders, auto-map)
pub use qurry_shared::{automap, extract, format, fuzzy, keytree, labels, statusbar, theme};
/// The Explain statement per kind (the GUI's through WASM, the TUI's, MCP's)
pub use qurry_shared::explain;

/// Same config folder as the Tauri app (shares the Data Source list·encrypted passwords)
/// macOS: ~/Library/Application Support/com.hyunkyo.dbtool
pub const APP_IDENTIFIER: &str = "com.hyunkyo.dbtool";

pub fn config_dir() -> std::path::PathBuf {
    dirs::config_dir().unwrap_or_else(|| std::path::PathBuf::from(".")).join(APP_IDENTIFIER)
}

/// Folder used by MCP export_csv (~/Downloads/qurry-exports). Files are written only here, never to a path chosen by someone else
pub fn export_dir() -> std::path::PathBuf {
    dirs::download_dir().or_else(dirs::home_dir).unwrap_or_else(|| std::path::PathBuf::from(".")).join("qurry-exports")
}

/// New file path inside export_dir. Names containing a path are rejected; an existing name gets " (2)" instead of being overwritten
pub fn export_path(name: &str) -> error::AppResult<std::path::PathBuf> {
    export_path_in(&export_dir(), name)
}

/// Create a new file in dir and return its path (created directly with create_new, so nothing can slip in between checking and creating)
fn export_path_in(dir: &std::path::Path, name: &str) -> error::AppResult<std::path::PathBuf> {
    let name = name.trim();
    if name.is_empty() || name.starts_with('.') || name.contains(['/', '\\', '\0']) || name.contains("..") {
        return Err(error::AppError::Msg("file_name must be a plain file name like report.csv (no folders)".into()));
    }
    let name = if name.to_lowercase().ends_with(".csv") { name.to_string() } else { format!("{name}.csv") };
    std::fs::create_dir_all(dir)?;
    let stem = name.trim_end_matches(".csv").trim_end_matches(".CSV").to_string();
    let mut path = dir.join(&name);
    let mut n = 2;
    loop {
        // create_new fails if it already exists (including symlinks)
        match std::fs::OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(_) => return Ok(path),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                path = dir.join(format!("{stem} ({n}).csv"));
                n += 1;
            }
            Err(e) => return Err(e.into()),
        }
    }
}

/// Open the app state with the config folder's Data Sources·passwords.
///
/// The config files have three homes, shared by the GUI, the TUI and the MCP server (and by older app versions running
/// side by side), so their locking, permissions and format rules live in one place:
/// - `store.rs` reads and writes connections.json, connection-access.json and connection-tunnels.json
/// - `secrets.rs` reads and writes secrets.json and the password key (`SecretFile`)
/// - this function is the only place outside `secrets.rs` that constructs a `SecretFile`; every app opens its state here
///
/// `tests/boundaries.rs` fails when other code (test code aside) writes those files or constructs a `SecretFile`.
pub fn open_state(dir: Option<std::path::PathBuf>) -> error::AppResult<app::AppState> {
    let dir = dir.unwrap_or_else(config_dir);
    std::fs::create_dir_all(&dir).map_err(|e| {
        error::AppError::Msg(format!("Cannot create the config folder {} ({e}) — check that you can write to it (and its parent folder)", dir.display()))
    })?;
    let secrets = secrets::SecretFile::open(&dir)?;
    let state = app::AppState::new(store::Store::new(dir), secrets);
    if let Err(e) = state.forget_orphan_ssm_passwords() {
        crate::log!("[qurry] saved AWS SSM passwords of deleted sources were not cleaned up: {e}");
    }
    Ok(state)
}

#[cfg(test)]
mod tests {
    /// Requesting the same name repeatedly (even before writing) gives distinct new files — the file is created when the name is picked
    #[test]
    fn export_path_claims_a_new_file() {
        let dir = std::env::temp_dir().join(format!("qurry-exp-{}", uuid::Uuid::new_v4()));
        let a = super::export_path_in(&dir, "report").unwrap();
        let b = super::export_path_in(&dir, "report.csv").unwrap();
        assert_ne!(a, b);
        assert!(a.exists() && b.exists());
        assert!(b.ends_with("report (2).csv"));
        assert!(super::export_path_in(&dir, "../x").is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A config folder that can't be created names the folder and what to check
    #[test]
    fn open_state_says_which_folder_it_cannot_create() {
        let file = std::env::temp_dir().join(format!("qurry-cfg-{}", uuid::Uuid::new_v4()));
        std::fs::write(&file, "").unwrap();
        let e = super::open_state(Some(file.join("config"))).err().unwrap().to_string();
        assert!(e.contains("Cannot create the config folder") && e.contains(&file.display().to_string()), "{e}");
        let _ = std::fs::remove_file(&file);
    }
}
