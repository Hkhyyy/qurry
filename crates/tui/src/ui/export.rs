//! The Export form (app/export.rs): Format, the format's settings (as many rows as CSV has, so switching doesn't move it), Output,
//! the preview of the first rows, the focused field's ⓘ text and the keys. In a short window the body scrolls to the focused field
use super::*;
use crate::app::export::{ExportForm, Field, SETTINGS_ROWS};
use ratatui::widgets::Wrap;
use unicode_width::UnicodeWidthStr;

const LABEL_W: usize = 28;
const PREVIEW_ROWS: usize = 6;
const INFO_ROWS: u16 = 3;

/// Tabs (TSV) as spaces to the next stop of 4, so the preview lines up as an editor shows it
fn untab(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        if c == '\t' {
            out.push_str(&" ".repeat(4 - out.width() % 4));
        } else {
            out.push(c);
        }
    }
    out
}

/// The preview's lines: the text, or Excel's sheet as columns (text left, numbers and dates right)
fn preview_lines(form: &ExportForm) -> Vec<String> {
    let Some(p) = form.preview() else { return vec![if form.message.is_some() { String::new() } else { "Reading the first rows…".into() }] };
    if let Some(text) = p.text {
        return text.lines().map(untab).collect();
    }
    let sheet = p.sheet.unwrap_or_default();
    let cols = sheet.iter().map(|r| r.len()).max().unwrap_or(0);
    let width = |j: usize| sheet.iter().filter_map(|r| r.get(j)).map(|c| c.text.width().min(24)).max().unwrap_or(0).max(1);
    let cut = |s: &str, w: usize| if s.width() > w { format!("{}…", s.chars().take(w - 1).collect::<String>()) } else { s.to_string() };
    let head: String = (0..cols).map(|j| format!(" {:^w$} │", (b'A' + (j % 26) as u8) as char, w = width(j))).collect();
    let mut out = vec![format!("  │{head}")];
    for (i, r) in sheet.iter().enumerate() {
        let cells: String = r
            .iter()
            .enumerate()
            .map(|(j, c)| {
                let (t, w) = (cut(&c.text, width(j)), width(j));
                let pad = " ".repeat(w.saturating_sub(t.width()));
                if matches!(c.kind, "number" | "date" | "bool") { format!(" {pad}{t} │") } else { format!(" {t}{pad} │") }
            })
            .collect();
        out.push(format!("{:>2}│{cells}", i + 1));
    }
    out
}

pub(super) fn draw(f: &mut Frame, area: Rect, form: &ExportForm) {
    let fields = form.fields();
    let focus = form.sel.min(fields.len() - 1);
    let mut body: Vec<Line<'static>> = vec![];
    let mut focus_at = 0;
    let mut field_line = |body: &mut Vec<Line<'static>>, i: usize, fl: Field| {
        let sel = i == focus;
        if sel {
            focus_at = body.len();
        }
        let caret = if sel && ExportForm::is_text(fl) { "▏" } else { "" };
        let line = Line::from(field_row(ExportForm::label(fl), LABEL_W, form.value(fl) + caret, sel));
        body.push(if form.disabled(fl) { line.style(Style::default().fg(DIM).add_modifier(Modifier::DIM)) } else { line });
    };
    field_line(&mut body, 0, Field::Format);
    body.extend([Line::raw(""), section(form.format().label())]);
    let n = fields.len() - 5;
    for (i, fl) in fields.iter().enumerate().skip(1).take(n) {
        field_line(&mut body, i, *fl);
    }
    body.extend((n..SETTINGS_ROWS).map(|_| Line::raw("")));
    body.extend([Line::raw(""), section("Output")]);
    for (i, fl) in fields.iter().enumerate().skip(1 + n) {
        field_line(&mut body, i, *fl);
    }
    body.extend([Line::raw(""), section("Preview")]);
    let preview = preview_lines(form);
    body.extend((0..PREVIEW_ROWS).map(|i| preview.get(i).map_or_else(|| Line::raw(""), |l| Line::styled(format!("  {l}"), Style::default().fg(Color::Gray)))));

    let go = if form.clipboard() { "copy" } else { "export" };
    let keys = Line::styled(disp(&format!("↑↓ move · ←→/Space change · type to edit · Enter {go} · Esc cancel")), Style::default().fg(DIM));
    let r = centered(area, 84, body.len() as u16 + 1 + INFO_ROWS + 1 + 2);
    clear(f, r);
    let block = panel(format!(" Export {} ", form.src.2), true);
    let inner = block.inner(r);
    let [body_r, _, info_r, keys_r] = Layout::vertical([Constraint::Min(1), Constraint::Length(1), Constraint::Length(INFO_ROWS), Constraint::Length(1)]).areas(inner);
    let top = (focus_at as u16 + 1).saturating_sub(body_r.height);
    let block = if body.len() as u16 > body_r.height { block.title_bottom(Line::from(format!(" {}/{} ", focus + 1, fields.len())).right_aligned()) } else { block };
    f.render_widget(block.style(Style::default().bg(POPUP_BG)), r);
    // Each line one row, cut at the right edge as the grid's are
    f.render_widget(Paragraph::new(body).scroll((top, 0)), body_r);
    // An error's one line (#240), ⌃d its Details (typing goes to the fields, as in the data source form); else the focused field's ⓘ
    let info = match &form.message {
        Some(m) => Paragraph::new(error_line(m, Some(&disp("⌃d")), &[], info_r.width)),
        None => Paragraph::new(Line::styled(form.info(), Style::default().fg(DIM))).wrap(Wrap { trim: false }),
    };
    f.render_widget(info, info_r);
    f.render_widget(Paragraph::new(keys), keys_r);
}
