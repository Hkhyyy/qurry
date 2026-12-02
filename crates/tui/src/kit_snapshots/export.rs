//! Export Data (x, #241): the form over a table tab of made-up customers, per format, in both themes, the smallest window and a
//! selection to the clipboard. The GUI's dialog is GUI › Export Data in Storybook
use super::*;
use crate::app::export::{ExportForm, Field};
use qurry_core::transfer::Format;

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
fn set_format(h: &mut Harness, f: Format) {
    form(h).set_format(f);
    form(h).sel = 0;
}

pub(super) async fn export_scenes(scenes: &mut Vec<Value>) {
    let mut h = Harness::new().await;
    explorer(&mut h).await;
    let rows: [&[&str]; 4] = [
        &["1", "김민준", "01012341234", "01234", "2024-03-15", ""],
        &["2", "이서연", "01098765432", "06236", "2023-11-02", "VIP, prefers delivery after 6 pm; call the front desk first, the gate code changes every month"],
        &["3", "박지호", "0212345678", "13529", "2025-01-20", "재구매 고객"],
        &["4", "최유나", "", "04524", "2022-07-08", "Said \"thanks\""],
    ];
    let id = h.table_tab("customer", &["id", "name", "phone", "zip", "joined_on", "memo"], &rows, &["id"]);
    if let Some(crate::app::TabKind::Table(t)) = h.app.tabs.iter_mut().find(|t| t.id == id).map(|t| &mut t.kind) {
        t.schema = "shop".into();
        // Typed as the server would: the id a number, joined_on a date (Excel's preview aligns them right)
        if let Some(g) = t.grid.as_mut() {
            g.result.columns[0].type_name = "INT4".into();
            g.result.columns[4].type_name = "DATE".into();
            for r in g.result.rows.iter_mut() {
                r[0] = json!(r[0].as_str().unwrap().parse::<i64>().unwrap());
            }
        }
    }
    h.app.focus = crate::app::Focus::Grid;
    h.key("x");
    // The home folder written as ~ so the scenes are the same on every machine
    form(&mut h).path = "~/Downloads/customer.csv".into();
    focus(&mut h, Field::Rows);
    h.key("Right");
    for f in [Field::Eol, Field::Zeros] {
        focus(&mut h, f);
        h.key("Space");
    }
    scenes.push(app_scene(&mut h, "Export form: CSV", "x: Format ◂ ▸ first, its settings, rows and output, the first rows as written. The focused field's ⓘ text above the keys (here Keep leading zeros: =\"0…\", or Excel)", 120, 36));
    scenes.push(app_scene(&mut h, "Export form: CSV, 80×24", "The smallest window: the fields scroll to the focused one and the border says which it is; the ⓘ text and keys stay", 80, 24));
    h.app.themes.theme = Some("light".into());
    scenes.push(app_scene(&mut h, "Export form: CSV (light)", "The CSV form in the light theme", 120, 36));
    set_format(&mut h, Format::Xlsx);
    scenes.push(app_scene(&mut h, "Export form: Excel (light)", "The Excel form in the light theme", 120, 36));
    h.app.themes.theme = None;
    scenes.push(app_scene(&mut h, "Export form: Excel", "Format ◂ Excel ▸: Sheet name (the table's by default) and Column header; the preview is the sheet (text left, numbers and dates right). The form keeps the CSV form's height", 120, 36));
    set_format(&mut h, Format::Sql);
    focus(&mut h, Field::MultiRow);
    h.key("Space");
    scenes.push(app_scene(&mut h, "Export form: SQL INSERT", "Format ◂ SQL INSERT ▸: Table (the source's by default) and Multi-row INSERT", 120, 36));
    set_format(&mut h, Format::Json);
    focus(&mut h, Field::Pretty);
    scenes.push(app_scene(&mut h, "Export form: JSON", "Format ◂ JSON ▸: Pretty print", 120, 36));
    h.key("Esc");
    // A selection (rows 1–2 × name … zip) as TSV to the clipboard
    let g = h.app.grid_mut().unwrap();
    (g.row, g.col, g.anchor) = (1, 3, Some((0, 1)));
    h.key("x");
    form(&mut h).path = "~/Downloads/customer.tsv".into();
    set_format(&mut h, Format::Tsv);
    focus(&mut h, Field::To);
    h.key("Space");
    focus(&mut h, Field::Rows);
    h.key("Right");
    h.key("Right");
    scenes.push(app_scene(&mut h, "Export form: TSV selection to clipboard", "Rows ◂ selection · 2 × 3 ▸ (the grid's selected cells), To ◂ clipboard ▸: File and Open after export dim", 120, 36));
    h.key("Esc");
}
