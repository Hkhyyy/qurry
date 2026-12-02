//! The Export form's keys (app/export.rs): ↑↓ / Tab move, ←→ / Space change a choice or a check, typing edits a text field,
//! Enter exports, Esc closes
use super::*;
use crate::app::export::ExportForm;

pub(super) fn key(app: &mut App, mut form: Box<ExportForm>, k: KeyEvent) {
    let n = form.fields().len();
    let f = form.focused();
    match k.code {
        KeyCode::Esc => return,
        KeyCode::Enter => return app.export_submit(form),
        KeyCode::Down | KeyCode::Tab => form.sel = (form.sel + 1) % n,
        KeyCode::Up | KeyCode::BackTab => form.sel = (form.sel + n - 1) % n,
        KeyCode::Left | KeyCode::Right | KeyCode::Char(' ') if !ExportForm::is_text(f) => form.change(f, k.code == KeyCode::Left),
        KeyCode::Backspace if ExportForm::is_text(f) && !form.disabled(f) => form.text_mut(f, |s| {
            s.pop();
        }),
        KeyCode::Char(c) if ExportForm::is_text(f) && !form.disabled(f) && !k.modifiers.contains(KeyModifiers::CONTROL) => form.text_mut(f, |s| s.push(c)),
        _ => {}
    }
    // The format changed the fields: keep the focus inside them
    form.sel = form.sel.min(form.fields().len() - 1);
    app.popup = Some(Popup::Export(form));
}

/// A paste into the focused text field (one line)
pub(super) fn paste(form: &mut ExportForm, text: &str) {
    let f = form.focused();
    if ExportForm::is_text(f) && !form.disabled(f) {
        form.text_mut(f, |s| s.push_str(text));
    }
}

#[cfg(test)]
mod tests {
    use crate::app::Popup;
    use crate::app::export::{ExportForm, Field, Scope};
    use crate::testkit::Harness;
    use qurry_core::transfer::Format;

    /// A table tab of made-up customers on a saved source "test" (its kind writes SQL INSERT), the grid focused
    async fn customers() -> Harness {
        let mut h = Harness::new().await;
        let cfg = serde_json::from_value(serde_json::json!({ "id": "test", "name": "app_db", "kind": "postgres", "host": "db.example.com", "port": 5432, "user": "app", "database": "shop" })).unwrap();
        h.app.state.save_connection(cfg, None, None).await.unwrap();
        h.table_tab("customer", &["id", "phone", "zip"], &[&["1", "01012341234", "01234"], &["2", "01098765432", "06236"], &["3", "0212345678", "13529"]], &["id"]);
        h.app.focus = crate::app::Focus::Grid;
        h
    }
    fn form(h: &mut Harness) -> &mut ExportForm {
        match &mut h.app.popup {
            Some(Popup::Export(f)) => f,
            _ => panic!("no Export form"),
        }
    }
    fn focus(h: &mut Harness, f: Field) {
        let i = form(h).fields().iter().position(|x| *x == f).unwrap();
        form(h).sel = i;
    }

    /// x opens one form: ←→ on Format walks the formats and the file's extension follows; each format keeps its settings; Excel
    /// never goes to the clipboard
    #[tokio::test]
    async fn format_switch_keeps_settings_and_excel_is_a_file() {
        let mut h = customers().await;
        h.key("x");
        assert_eq!(form(&mut h).format(), Format::Csv);
        assert!(form(&mut h).path.ends_with("/customer.csv"), "{}", form(&mut h).path);
        focus(&mut h, Field::Zeros);
        h.key("Space");
        focus(&mut h, Field::Format);
        h.key("Right");
        h.key("Right");
        assert_eq!(form(&mut h).format(), Format::Xlsx);
        assert!(form(&mut h).path.ends_with("/customer.xlsx"));
        assert_eq!(form(&mut h).fields()[1..3], [Field::Sheet, Field::Header]);
        focus(&mut h, Field::To);
        h.key("Space");
        assert!(!form(&mut h).clipboard(), "Excel stays a file");
        focus(&mut h, Field::Format);
        h.key("Left");
        h.key("Left");
        assert!(form(&mut h).options().leading_zeros, "CSV kept its setting");
        let s = h.screen(100, 40);
        assert!(s.contains("Keep leading zeros for Excel [x]") && s.contains("=\"01012341234\""), "{s}");
        h.key("Esc");
        assert!(h.app.popup.is_none());
    }

    /// A selection exports its rows and columns to the clipboard, without running anything, and the choices are saved for the GUI too
    #[tokio::test]
    async fn selection_to_the_clipboard_and_prefs_saved() {
        let mut h = customers().await;
        let g = h.app.grid_mut().unwrap();
        (g.row, g.col, g.anchor) = (1, 2, Some((0, 1)));
        h.key("x");
        focus(&mut h, Field::Rows);
        h.key("Right");
        h.key("Right");
        assert_eq!(form(&mut h).scope, Scope::Selection);
        assert_eq!(form(&mut h).value(Field::Rows), "◂ selection · 2 × 2 ▸");
        focus(&mut h, Field::To);
        h.key("Space");
        h.key("Enter");
        h.settle().await;
        assert!(h.app.status.starts_with("Copied 2 rows"), "{}", h.app.status);
        let p = h.app.state.store.export_prefs();
        assert!(p.clipboard && p.format == Format::Csv);
    }

    /// To a file: the loaded rows with leading zeros kept; a file that is there is replaced only after a yes
    #[tokio::test]
    async fn loaded_rows_to_a_file_and_replace_asks() {
        let mut h = customers().await;
        let dir = std::env::temp_dir().join(format!("qurry-export-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("customer.csv");
        h.key("x");
        form(&mut h).path = path.to_string_lossy().into_owned();
        form(&mut h).prefs.open_after = false;
        focus(&mut h, Field::Rows);
        h.key("Right");
        focus(&mut h, Field::Zeros);
        h.key("Space");
        h.key("Enter");
        h.settle().await;
        let text = std::fs::read_to_string(&path).unwrap();
        assert_eq!(text, "\u{feff}id,phone,zip\n1,=\"01012341234\",=\"01234\"\n2,=\"01098765432\",=\"06236\"\n3,=\"0212345678\",13529\n");
        // Again: the file is there, so it asks; n keeps it
        std::fs::write(&path, "keep").unwrap();
        h.key("x");
        form(&mut h).path = path.to_string_lossy().into_owned();
        h.key("Enter");
        assert!(matches!(&h.app.popup, Some(Popup::Confirm { text, .. }) if text == "customer.csv already exists. Replace it?"));
        h.key("n");
        h.settle().await;
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "keep");
        let _ = std::fs::remove_dir_all(dir);
    }

    /// The form keeps its size whatever the format, and at 80×24 the fields scroll to the focused one
    #[tokio::test]
    async fn same_size_for_every_format_and_scrolls_when_short() {
        let mut h = customers().await;
        h.key("x");
        let height = |s: &str| s.lines().filter(|l| l.contains('┃')).count();
        let csv = h.screen(120, 40);
        focus(&mut h, Field::Format);
        h.key("Right");
        h.key("Right");
        h.key("Right");
        let json = h.screen(120, 40);
        assert_eq!(height(&csv), height(&json));
        assert!(json.contains("Pretty print [x]") && json.contains("\"phone\": \"01012341234\""), "{json}");
        focus(&mut h, Field::Open);
        let small = h.screen(80, 24);
        assert!(small.contains("Open after export") && small.contains(" 6/6 "), "{small}");
    }
}
