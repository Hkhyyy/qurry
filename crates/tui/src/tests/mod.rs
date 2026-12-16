//! Flow tests that feed keys through the harness: they pin down what the TUI does today across modules (explorer, console, tabs, keymap),
//! so moving code between files can't change behavior unnoticed. Flows already covered next to their code (input/: Production confirm when
//! counting fails, Redis key folders, Data Source form saves …) aren't repeated here
mod actions;
mod columns;
mod confirm;
mod console;
mod errors;
mod explorer;
mod keymap;
mod marks;
mod metadata_reuse;
mod notices;
mod pending;
mod perf;
mod reconnect;
mod redis;
mod reformat;
mod result_tabs;
mod schema_counts;
mod search_scope;
mod status_items;
mod tabs;
mod temporary;
mod tls_optin;
