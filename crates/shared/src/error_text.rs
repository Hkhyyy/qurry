//! How an error is shown (GUI and TUI, #240): one short line, and Details with the whole text. The core appends a database error's
//! own fields (SQLSTATE, DETAIL, HINT …) to the text the apps get ([`with_fields`]); the apps read any error text with [`error_view`]
//! and copy [`details_text`]. MCP and the logs keep the plain text (the core's `Display`), so nothing here changes what they say
use serde::{Deserialize, Serialize};

/// Between an error's text and its fields: a character no message holds (ASCII record separator)
const MARK: char = '\u{1e}';
/// How sqlx starts a database's own error
const FROM_DB: &str = "error returned from database: ";
/// A summary longer than this is cut at its first ": " (`Couldn't load more rows: <why>` → `Couldn't load more rows`)
const SUMMARY_MAX: usize = 100;

/// What a database error says besides its message (PostgreSQL's ErrorResponse fields, MySQL's error number)
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ServerFields {
    /// SQLSTATE
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    /// MySQL's error number (1146)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub number: Option<String>,
    /// PostgreSQL's ERROR / FATAL
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub severity: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
    #[serde(default, rename = "where", skip_serializing_if = "Option::is_none")]
    pub where_: Option<String>,
}

/// `text` with the database's fields after it, for the apps (the core's error text over IPC and in the TUI); unchanged without any
pub fn with_fields(text: &str, f: &ServerFields) -> String {
    if *f == ServerFields::default() {
        return text.to_string();
    }
    format!("{text}{MARK}{}", serde_json::to_string(f).unwrap_or_default())
}

/// The text without the fields [`with_fields`] added: what to match on or to log
pub fn plain(text: &str) -> &str {
    text.split(MARK).next().unwrap_or(text)
}

fn fields_of(text: &str) -> ServerFields {
    text.split_once(MARK).and_then(|(_, j)| serde_json::from_str(j).ok()).unwrap_or_default()
}

/// An error as the apps show it
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ErrorView {
    /// The one line: `[42P01] ERROR: relation "x" does not exist`, `[42S02][1146] Table 'x' doesn't exist`, or Qurry's first sentence
    pub summary: String,
    /// Qurry's first sentence whole, when the summary is Qurry's
    pub head: Option<String>,
    /// Qurry's words after its first sentence: what happened and what to do
    pub explanation: Option<String>,
    /// The server's message line (with its codes), when there is one
    pub server: Option<String>,
    /// Detail, Hint, Where, Position
    pub fields: Vec<(String, String)>,
    pub statement: Option<String>,
    /// What Details shows and Copy copies ([`details_text`])
    pub details: String,
}

/// The server line of a database message (after FROM_DB): its codes in brackets as DataGrip writes them, its severity, the message
/// without the position the core adds; and that position
fn server_line(msg: &str, f: &ServerFields) -> (String, Option<String>) {
    let mut msg = msg.trim();
    let mut codes: Vec<String> = f.code.iter().chain(&f.number).cloned().collect();
    // MySQL's text starts with "1146 (42S02): ": the same codes
    if let Some((num, rest)) = msg.split_once(" (")
        && num.chars().all(|c| c.is_ascii_digit())
        && !num.is_empty()
        && let Some((state, rest)) = rest.split_once("): ")
        && state.len() == 5
    {
        if codes.is_empty() {
            codes = vec![state.to_string(), num.to_string()];
        }
        msg = rest;
    }
    let without = crate::errors::without_position(msg);
    let position = (without.len() < msg.len()).then(|| msg[without.len()..].trim().trim_start_matches("(position ").trim_end_matches(')').to_string());
    let codes: String = codes.iter().map(|c| format!("[{c}]")).collect();
    let severity = f.severity.as_ref().map(|s| format!("{s}: ")).unwrap_or_default();
    let line = [codes, format!("{severity}{without}")].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" ");
    (line, position)
}

/// Where the first sentence of `line` ends (after its period): a period outside brackets and double quotes, followed by the end or
/// by a space and a capital letter
fn first_sentence_end(line: &str) -> usize {
    let (mut depth, mut quoted) = (0i32, false);
    let chars: Vec<(usize, char)> = line.char_indices().collect();
    for (i, &(b, c)) in chars.iter().enumerate() {
        match c {
            '(' | '[' => depth += 1,
            ')' | ']' => depth -= 1,
            '"' => quoted = !quoted,
            '.' if depth <= 0 && !quoted => {
                let next = chars.get(i + 1).map(|x| x.1);
                let after = chars.get(i + 2).map(|x| x.1);
                if next.is_none() || (next == Some(' ') && after.is_some_and(|a| a.is_uppercase())) {
                    return b + 1;
                }
            }
            _ => {}
        }
    }
    line.len()
}

/// An error text (the core's, with or without fields, or one the app wrote) as its summary and Details. `statement`: what ran, when
/// the place knows it and the text doesn't say
pub fn error_view(text: &str, statement: Option<&str>) -> ErrorView {
    let f = fields_of(text);
    let mut v = ErrorView { statement: statement.map(str::to_string).filter(|s| !s.trim().is_empty()), ..Default::default() };
    let mut rest: Vec<&str> = vec![];
    for (i, line) in plain(text).trim().lines().enumerate() {
        if let Some(st) = line.strip_prefix("→ ") {
            v.statement = Some(st.to_string());
        } else if i > 0 && line.starts_with('(') && line.ends_with(')') && line.contains("database: ") {
            // The driver's words Qurry quotes under its own: "(error returned from database: …)"
            let inner = &line[1..line.len() - 1];
            v.server = Some(match inner.strip_prefix(FROM_DB) {
                Some(m) => server_line(m, &f).0,
                None => inner.to_string(),
            });
        } else {
            rest.push(line);
        }
    }
    let first = rest.first().copied().unwrap_or_default();
    let more = rest.iter().skip(1).copied().collect::<Vec<_>>().join("\n");
    let position;
    if let Some(at) = first.find(FROM_DB) {
        let (line, pos) = server_line(&first[at + FROM_DB.len()..], &f);
        position = pos;
        let before = first[..at].trim_end().trim_end_matches(':').trim_end();
        if before.is_empty() {
            v.summary = line.clone();
        } else {
            // Qurry's words before the server's ("Couldn't load more rows: error returned from database: …")
            v.summary = format!("{before}: {line}");
            v.head = Some(before.to_string());
        }
        v.server = Some(line);
        v.explanation = Some(more).filter(|m| !m.is_empty());
    } else {
        // The position the core adds goes to the fields (a driver's error that came without the prefix)
        let without = crate::errors::without_position(first);
        position = (without.len() < first.trim_end().len()).then(|| first.trim_end()[without.len()..].trim().trim_start_matches("(position ").trim_end_matches(')').to_string());
        let first = without;
        let end = first_sentence_end(first);
        let (sentence, after) = (first[..end].trim(), first[end..].trim());
        let mut summary = sentence.strip_suffix('.').unwrap_or(sentence).to_string();
        let mut head = sentence.to_string();
        let mut words = vec![after.to_string()];
        if summary.chars().count() > SUMMARY_MAX
            && let Some((short, _)) = summary.split_once(": ")
            && short.chars().count() <= SUMMARY_MAX
        {
            words.insert(0, sentence[short.len() + 2..].to_string());
            (summary, head) = (short.to_string(), short.to_string());
        }
        words.push(more);
        v.summary = summary;
        v.head = Some(head);
        v.explanation = Some(words.into_iter().filter(|w| !w.is_empty()).collect::<Vec<_>>().join(" ").replace(" \n", "\n")).filter(|w| !w.is_empty());
        // Only a server's message has a position: it is the server line, under which the position shows
        if position.is_some() && v.server.is_none() {
            (v.server, v.head) = (Some(v.summary.clone()), None);
        }
        // A Qurry text with the driver's fields (a wrapped error that kept them): show them under it
        if v.server.is_none() && f != ServerFields::default() {
            v.server = Some(server_line("", &f).0);
        }
    }
    let field = |k: &str, x: &Option<String>| x.as_ref().map(|x| (k.to_string(), x.clone()));
    v.fields = [field("Detail", &f.detail), field("Hint", &f.hint), field("Where", &f.where_), field("Position", &position)].into_iter().flatten().collect();
    v.details = details_text(&v);
    v
}

/// What Details shows and Copy copies (an error_view's `details`): Qurry's sentence and explanation, the server's message with its fields, the statement
pub fn details_text(v: &ErrorView) -> String {
    let server = v.server.as_ref().map(|s| std::iter::once(s.clone()).chain(v.fields.iter().map(|(k, x)| format!("  {k}: {x}"))).collect::<Vec<_>>().join("\n"));
    let blocks = [v.head.clone(), v.explanation.clone(), server, v.statement.as_ref().map(|s| format!("Statement:\n{s}"))];
    blocks.into_iter().flatten().filter(|b| !b.is_empty()).collect::<Vec<_>>().join("\n\n")
}

/// What a status line shows of a message: an error's summary when it has fields or several lines, else the text as it is
pub fn status_text(text: &str) -> String {
    let p = plain(text);
    if text.contains(MARK) || p.trim().contains('\n') || p.trim_start().starts_with(FROM_DB) { error_view(text, None).summary } else { p.to_string() }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pg(detail: Option<&str>, hint: Option<&str>) -> ServerFields {
        ServerFields { code: Some("2BP01".into()), severity: Some("ERROR".into()), detail: detail.map(Into::into), hint: hint.map(Into::into), ..Default::default() }
    }

    #[test]
    fn postgres_error_with_detail_hint_and_position() {
        let text = with_fields("error returned from database: cannot drop table users because other objects depend on it (position 6)", &pg(Some("constraint orders_user_id_fkey on table orders depends on table users"), Some("Use DROP ... CASCADE to drop the dependent objects too.")));
        assert_eq!(plain(&text), "error returned from database: cannot drop table users because other objects depend on it (position 6)");
        let v = error_view(&text, Some("drop table users"));
        assert_eq!(v.summary, "[2BP01] ERROR: cannot drop table users because other objects depend on it");
        assert_eq!(v.head, None);
        assert_eq!(
            details_text(&v),
            "[2BP01] ERROR: cannot drop table users because other objects depend on it\n  Detail: constraint orders_user_id_fkey on table orders depends on table users\n  Hint: Use DROP ... CASCADE to drop the dependent objects too.\n  Position: 6\n\nStatement:\ndrop table users"
        );
        assert_eq!(status_text(&text), v.summary);
    }

    #[test]
    fn a_position_without_the_drivers_prefix_goes_to_the_fields() {
        let v = error_view("ERROR: relation \"no_such_table\" does not exist (position 19)", None);
        assert_eq!(v.summary, "ERROR: relation \"no_such_table\" does not exist");
        assert_eq!(v.fields, vec![("Position".to_string(), "19".to_string())]);
        assert_eq!(v.details, "ERROR: relation \"no_such_table\" does not exist\n  Position: 19");
    }

    #[test]
    fn mysql_error_numbers() {
        let v = error_view("error returned from database: 1146 (42S02): Table 'shop.order_items' doesn't exist", None);
        assert_eq!(v.summary, "[42S02][1146] Table 'shop.order_items' doesn't exist");
        assert_eq!(details_text(&v), v.summary);
        // From the core's fields: the same
        let f = ServerFields { code: Some("42S02".into()), number: Some("1146".into()), ..Default::default() };
        assert_eq!(error_view(&with_fields("error returned from database: 1146 (42S02): Table 'shop.order_items' doesn't exist", &f), None).summary, v.summary);
    }

    #[test]
    fn qurry_message_first_sentence_and_explanation() {
        let v = error_view(&crate::errors::needs_tls_pg(), None);
        assert_eq!(v.summary, "The server didn't set up TLS, so Qurry didn't send the password");
        assert!(v.explanation.as_deref().unwrap().starts_with("If it's an old server and the network is trusted"), "{v:?}");
        assert_eq!(v.server, None);
        // A short one is all summary
        let v = error_view("Give the table a name", None);
        assert_eq!((v.summary.as_str(), v.explanation), ("Give the table a name", None));
        // "e.g. an" and a period in quotes don't end it
        assert_eq!(error_view("Use a host (e.g. an RDS endpoint) here. Then test.", None).summary, "Use a host (e.g. an RDS endpoint) here");
    }

    #[test]
    fn a_long_first_sentence_is_cut_at_its_colon() {
        let v = error_view(&crate::errors::more_rows_failed("The data source reconnected since this result was read (settings saved, disconnected, idle or connection lost), so a new connection wouldn't match. Run the query again to load more rows."), None);
        assert_eq!(v.summary, "Couldn't load more rows");
        assert!(v.explanation.as_deref().unwrap().starts_with("The data source reconnected since") && v.explanation.as_deref().unwrap().ends_with("to load more rows."), "{v:?}");
    }

    #[test]
    fn multi_line_message_with_the_drivers_words() {
        let text = "The report ran into its time limit (30 s, or a stricter one set on the server). The server may be busy: try again later.\n(error returned from database: canceling statement due to statement timeout)";
        let v = error_view(text, None);
        assert_eq!(v.summary, "The report ran into its time limit (30 s, or a stricter one set on the server)");
        assert_eq!(v.explanation.as_deref(), Some("The server may be busy: try again later."));
        assert_eq!(v.server.as_deref(), Some("canceling statement due to statement timeout"));
        // A wrapped server error: Qurry's words are the summary, the server's line goes to Details
        let v = error_view("Save failed: error returned from database: 1062 (23000): Duplicate entry '5' for key 'PRIMARY'", None);
        assert_eq!((v.summary.as_str(), v.head.as_deref()), ("Save failed: [23000][1062] Duplicate entry '5' for key 'PRIMARY'", Some("Save failed")));
        assert_eq!(v.server.as_deref(), Some("[23000][1062] Duplicate entry '5' for key 'PRIMARY'"));
        // A failed batch statement (core's in_statement): its DETAIL line and the statement
        let v = error_view("error returned from database: duplicate key value violates unique constraint \"users_pkey\"\nKey (id)=(1) already exists.\n→ INSERT INTO users (id) VALUES (1)", None);
        assert_eq!(v.summary, "duplicate key value violates unique constraint \"users_pkey\"");
        assert_eq!((v.explanation.as_deref(), v.statement.as_deref()), (Some("Key (id)=(1) already exists."), Some("INSERT INTO users (id) VALUES (1)")));
    }

    #[test]
    fn status_text_keeps_one_line_messages() {
        assert_eq!(status_text("4 row(s) retrieved in 18 ms"), "4 row(s) retrieved in 18 ms");
        assert_eq!(status_text("Couldn't connect. The host is down.\nmore"), "Couldn't connect");
    }
}
