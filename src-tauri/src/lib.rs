#[cfg(target_os = "macos")]
mod bundle;
mod commands;
mod export;
mod fonts;
mod window_frame;
// The engine is qurry-core (shared with TUI and MCP)
pub use qurry_core::{app, db, error, meta, redisdb, secrets, store};

use tauri::Manager;

pub(crate) fn app_context<R: tauri::Runtime>() -> tauri::Context<R> {
    tauri::generate_context!()
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    qurry_core::ssm::kill_on_panic();
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        // Window frame (#206): saved on quit to .window-state.json in the config folder; restored below, fitted to the displays
        .plugin(tauri_plugin_window_state::Builder::new().with_state_flags(window_frame::FLAGS).skip_initial_state("main").build())
        .setup(|app| {
            if let Some(window) = app.get_webview_window("main") {
                window_frame::restore(&window);
            }
            // SIGTERM / SIGINT / SIGHUP end the process without RunEvent::Exit: stop what runs on the servers (before_exit) and the
            // AWS SSM tunnels' aws CLI then too
            let handle = app.handle().clone();
            tauri::async_runtime::spawn(qurry_core::ssm::kill_on_signals_after(async move { cancel_running(&handle).await }));
            // Build the menu manually so the default menu's "Close Window(⌘W)" does not steal the close-tab shortcut
            use tauri::menu::{MenuBuilder, SubmenuBuilder};
            let check_updates = tauri::menu::MenuItemBuilder::with_id("check-update", "Check for Updates…").build(app)?;
            // Settings (⌘, is handled by the webview keymap — a menu accelerator would run it twice)
            let settings = tauri::menu::MenuItemBuilder::with_id("settings", "Settings…").build(app)?;
            // Quit (⌘Q) closes the window as its close button does, so the webview asks first about pending grid edits and open
            // transactions (onCloseRequested); the stock Quit item ends the app without asking
            let quit = tauri::menu::MenuItemBuilder::with_id("quit", "Quit Qurry").accelerator("CmdOrCtrl+Q").build(app)?;
            let app_menu = SubmenuBuilder::new(app, "Qurry")
                .about(None)
                .item(&check_updates)
                .separator()
                .item(&settings)
                .separator()
                .hide()
                .hide_others()
                .show_all()
                .separator()
                .item(&quit)
                .build()?;
            let edit_menu = SubmenuBuilder::new(app, "Edit")
                .undo()
                .redo()
                .separator()
                .cut()
                .copy()
                .paste()
                .select_all()
                .build()?;
            let window_menu = SubmenuBuilder::new(app, "Window").minimize().fullscreen().build()?;
            // Help › Keymap Reference (the shortcut ⇧⌘/ is handled in the webview — a menu accelerator would run it twice)
            let keymap = tauri::menu::MenuItemBuilder::with_id("keymap", "Keymap Reference").build(app)?;
            // Help › Show Log: opened here in Rust, no webview round-trip (Find Action runs the same commands::show_log)
            let show_log = tauri::menu::MenuItemBuilder::with_id("show-log", "Show Log").build(app)?;
            // Help › Copy Diagnostics: the webview copies it (navigator.clipboard), as Find Action does
            let diagnostics = tauri::menu::MenuItemBuilder::with_id("copy-diagnostics", "Copy Diagnostics").build(app)?;
            let help_menu = SubmenuBuilder::new(app, "Help").item(&keymap).item(&show_log).item(&diagnostics).build()?;
            app.set_menu(MenuBuilder::new(app).items(&[&app_menu, &edit_menu, &window_menu, &help_menu]).build()?)?;
            app.on_menu_event(|app, ev| {
                use tauri::Emitter;
                use tauri_plugin_dialog::DialogExt;
                if ev.id() == "keymap" {
                    let _ = app.emit("open-keymap", ());
                } else if ev.id() == "show-log" {
                    if let Err(e) = commands::show_log() {
                        app.dialog().message(e.to_string()).title("Show Log").kind(tauri_plugin_dialog::MessageDialogKind::Error).show(|_| {});
                    }
                } else if ev.id() == "copy-diagnostics" {
                    let _ = app.emit("copy-diagnostics", ());
                } else if ev.id() == "settings" {
                    let _ = app.emit("open-settings", ());
                } else if ev.id() == "check-update" {
                    let _ = app.emit("check-update", ());
                } else if ev.id() == "quit"
                    && let Some(w) = app.get_webview_window("main")
                {
                    // The question shows in the window: a minimized or hidden one comes back first
                    let _ = w.unminimize();
                    let _ = w.show();
                    let _ = w.set_focus();
                    let _ = w.close();
                }
            });

            qurry_core::logfile::init("gui", None);
            qurry_core::logfile::log_panics();
            let mut state = qurry_core::open_state(Some(app.path().app_config_dir()?))?;
            state.cut_grids = true;
            app.manage(state);
            app.manage(commands::PendingImport::default());
            app.manage(commands::PendingData::default());
            app.manage(commands::DownloadedUpdate::default());
            app.manage(commands::PickedDirs::default());
            // keep-alive / auto-disconnect
            let handle = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                use tauri::Emitter;
                loop {
                    tokio::time::sleep(std::time::Duration::from_secs(5)).await;
                    let state = handle.state::<app::AppState>();
                    for (id, message) in app::housekeeping(&state).await {
                        let _ = handle.emit("conn-disconnected", serde_json::json!({ "id": id, "message": message }));
                    }
                    // A Production console's transaction left open (#106)
                    for (tab_id, message) in state.tx_reminders().await {
                        let _ = handle.emit("tx-idle", serde_json::json!({ "tabId": tab_id, "message": message }));
                    }
                }
            });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::list_connections,
            commands::save_connection,
            commands::set_connection_color,
            commands::set_connection_scope,
            commands::allow_plaintext,
            commands::delete_connection,
            commands::test_connection,
            commands::form_databases,
            commands::form_schemas,
            commands::test_ssh,
            commands::cancel_call,
            commands::reconnecting,
            commands::connect,
            commands::disconnect,
            commands::run_query,
            commands::export_connections,
            export::export_data,
            export::export_prefs,
            export::save_export_prefs,
            export::export_preview,
            export::export_sample,
            export::pick_export_path,
            export::export_path_exists,
            commands::cancel_job,
            commands::dba_reports,
            commands::driver_status,
            commands::install_driver,
            commands::backup_db,
            commands::restore_db,
            commands::compare_schemas,
            commands::compare_data,
            commands::pick_folder,
            commands::migration_status,
            commands::apply_migrations,
            commands::save_migration,
            commands::erd,
            commands::save_file,
            commands::preview_impact,
            commands::fake_preview,
            commands::fake_fill,
            commands::subset_preview,
            commands::subset_copy,
            commands::table_def,
            commands::table_ddl,
            commands::new_object_ddl,
            commands::rename_ddl,
            commands::drop_ddl,
            commands::run_ddl,
            commands::history_add,
            commands::history_list,
            commands::history_delete,
            commands::history_import,
            commands::audit_log,
            commands::snippets,
            commands::snippet_save,
            commands::snippet_delete,
            commands::analyze_plan,
            commands::dba_report,
            commands::kill_session,
            commands::dba_action_sql,
            commands::dba_explain,
            commands::pick_data_file,
            commands::import_data,
            commands::save_text_file,
            commands::import_locations,
            commands::import_location,
            commands::pick_import,
            commands::import_picked,
            commands::tx_state,
            commands::explain_wrap,
            commands::trust_ssh_host,
            commands::list_databases,
            commands::list_schemas,
            commands::list_objects,
            commands::table_detail,
            commands::table_structure,
            commands::similar_rows_sql,
            commands::rag_indexes,
            commands::rag_save,
            commands::rag_delete,
            commands::rag_has_key,
            commands::secret_key_location,
            commands::set_secret_key_location,
            commands::rag_set_key,
            commands::rag_build,
            commands::rag_search,
            commands::completion_meta,
            commands::forget_completion,
            commands::column_hints,
            commands::object_ddl,
            commands::fetch_more,
            commands::fetch_values,
            commands::cancel_query,
            commands::count_rows,
            commands::cancel_count,
            commands::close_session,
            commands::close_all_sessions,
            commands::set_tx_mode,
            commands::commit_tx,
            commands::rollback_tx,
            commands::submit_edits,
            commands::object_index,
            commands::cached_index,
            commands::warm_search_cache,
            commands::full_text_search,
            commands::redis_scan,
            commands::redis_key,
            commands::redis_overview,
            commands::redis_key_names,
            commands::redis_exec,
            commands::redis_exec_line,
            commands::load_keymap,
            commands::load_workspace,
            commands::save_workspace,
            commands::shared_workspaces,
            commands::adopt_workspaces,
            commands::sync_workspaces,
            commands::save_keymap,
            commands::check_update,
            commands::update_channel,
            commands::set_update_channel,
            commands::grid_align,
            commands::set_grid_align,
            commands::grid_cut_chars,
            commands::set_grid_cut_chars,
            commands::status_bar_items,
            commands::set_status_bar_item,
            commands::reset_status_bar_items,
            commands::keyword_case,
            commands::set_keyword_case,
            commands::result_tabs,
            commands::set_result_tabs,
            commands::search_scope,
            commands::set_search_scope,
            commands::theme_settings,
            commands::set_theme,
            commands::set_theme_sync,
            commands::save_custom_theme,
            commands::delete_custom_theme,
            commands::import_theme,
            commands::export_theme,
            commands::import_theme_image,
            commands::theme_image,
            commands::column_widths,
            commands::set_column_widths,
            commands::reset_column_widths,
            commands::column_layout,
            commands::set_column_layout,
            fonts::font_families,
            fonts::custom_fonts,
            fonts::add_font_file,
            fonts::remove_font_file,
            fonts::font_file,
            commands::download_update,
            commands::install_update,
            commands::show_log,
            commands::diagnostics,
            commands::log_frontend_error,
        ])
        .build(app_context())
        .expect("error while running tauri application")
        .run(|app, event| {
            // Quitting ends the process without dropping the app state, so the AWS SSM tunnels' aws CLI would keep running
            if let tauri::RunEvent::Exit = event {
                before_exit(app);
            }
        });
}

/// What still runs on the servers is cancelled (#262: AppState::cancel_running, at most QUIT_CANCEL); nothing before the state exists
async fn cancel_running<R: tauri::Runtime>(app: &tauri::AppHandle<R>) {
    if let Some(state) = app.try_state::<app::AppState>() {
        state.cancel_running().await;
    }
}

/// install_update, right before restart(): as before_exit, from inside the async runtime
pub(crate) async fn before_restart<R: tauri::Runtime>(app: &tauri::AppHandle<R>) {
    cancel_running(app).await;
    qurry_core::ssm::kill_all();
}

/// The app is ending (the window closed, ⌘Q, the Dock's Quit, logging out): the running statements are cancelled first, through
/// the tunnels, which stop after. Called on the event loop's thread, outside the async runtime
fn before_exit<R: tauri::Runtime>(app: &tauri::AppHandle<R>) {
    tauri::async_runtime::block_on(cancel_running(app));
    qurry_core::ssm::kill_all();
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Exit stops what runs before the process ends: a job is told to stop and waited for, and nothing hangs without a state
    #[test]
    fn exit_cancels_what_runs() {
        let dir = tempfile::tempdir().unwrap();
        let app = tauri::test::mock_builder().manage(qurry_core::open_state(Some(dir.path().to_path_buf())).unwrap()).build(app_context()).unwrap();
        let state = app.state::<app::AppState>();
        let job = state.start_job("export");
        let handle = app.handle().clone();
        tauri::async_runtime::spawn(async move {
            while !handle.state::<app::AppState>().job("export").is_some_and(|j| j.cancelled()) {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
            handle.state::<app::AppState>().end_job("export");
        });
        let t = std::time::Instant::now();
        before_exit(app.handle());
        assert!(job.cancelled() && state.job("export").is_none());
        assert!(t.elapsed() < qurry_core::app::QUIT_CANCEL, "{:?}", t.elapsed());

        let bare = tauri::test::mock_builder().build(app_context()).unwrap();
        before_exit(bare.handle());
    }
}
