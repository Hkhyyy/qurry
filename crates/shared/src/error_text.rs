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
    /// (cut at a clause when long: `head: reason`)
    pub summary: String,
    /// What to do, kept after the summary while it fits (the GUI draws it dimmer): the message's first sentence that says to do
    /// something ("Run it again on its own.", "Turn on …")
    pub action: Option<String>,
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

/// The sentences of `text`, each with its period and the space after it (they add up to the text)
fn sentences(text: &str) -> Vec<&str> {
    let mut out = vec![];
    let mut rest = text;
    while !rest.trim().is_empty() {
        let end = first_sentence_end(rest);
        let end = end + rest[end..].len() - rest[end..].trim_start().len();
        out.push(&rest[..end]);
        rest = &rest[end..];
    }
    out
}

/// Words a sentence that says what to do starts with
const ACTIONS: &[&str] = &["Run", "Turn", "Set", "Check", "Open", "Install", "Try", "Select", "Ask", "Narrow", "Use", "Press", "Allow", "Choose", "Fix", "Connect", "Sign", "Update", "Restart", "Save", "Refresh", "Reconnect", "Trust", "Give", "Add"];

fn is_action(sentence: &str) -> bool {
    sentence.split(|c: char| !c.is_alphanumeric()).next().is_some_and(|w| ACTIONS.contains(&w))
}

/// The first sentence after the summary that says what to do (on the same line or the next ones)
fn action_in(after: &str, more: &[&str]) -> Option<String> {
    std::iter::once(after).chain(more.iter().copied()).flat_map(sentences).map(str::trim).find(|x| is_action(x)).map(str::to_string)
}

/// Where `s` has `pat` outside brackets and double quotes
fn top_level_all(s: &str, pat: &str) -> Vec<usize> {
    let (mut depth, mut quoted, mut at) = (0i32, false, vec![]);
    for (b, c) in s.char_indices() {
        match c {
            '(' | '[' => depth += 1,
            ')' | ']' => depth -= 1,
            '"' => quoted = !quoted,
            _ if depth <= 0 && !quoted && s[b..].starts_with(pat) => at.push(b),
            _ => {}
        }
    }
    at
}

fn top_level(s: &str, pat: &str) -> Option<usize> {
    top_level_all(s, pat).first().copied()
}

/// A long first sentence as one line that keeps `head: reason`: cut at its first clause (`, and ` `, so ` `; ` `, but `), then
/// without its asides in brackets, and only then its head before `: `. Details have it whole
fn shorten(s: &str) -> String {
    let fits = |x: &str| x.chars().count() <= SUMMARY_MAX;
    if fits(s) {
        return s.to_string();
    }
    let cut = [", and ", ", so ", "; ", ", but "].iter().filter_map(|p| top_level(s, p)).min().map_or(s, |i| s[..i].trim_end());
    if fits(cut) {
        return cut.to_string();
    }
    let mut plain = String::new();
    let mut depth = 0;
    for c in cut.chars() {
        match c {
            '(' => depth += 1,
            ')' if depth > 0 => depth -= 1,
            _ if depth == 0 => plain.push(c),
            _ => {}
        }
    }
    let plain = plain.split_whitespace().collect::<Vec<_>>().join(" ").replace(" ,", ",");
    if fits(&plain) {
        return plain;
    }
    // The longest `head: reason` before a later colon that fits ("Couldn't reconnect x through SSH: SSH connect timeout"), else the head
    match top_level_all(s, ": ").into_iter().filter(|&i| fits(&s[..i])).max() {
        Some(i) => s[..i].to_string(),
        None => plain,
    }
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
    let more: Vec<&str> = rest.iter().skip(1).copied().filter(|l| f.detail.as_deref() != Some(l.trim())).collect();
    let position;
    if let Some(at) = first.find(FROM_DB) {
        // The server's words up to a sentence of Qurry's that says what to do ("… — connection lost. Run it again to reconnect.")
        let tail = &first[at + FROM_DB.len()..];
        let (msg, after) = match sentences(tail).iter().position(|x| is_action(x)) {
            Some(i) if i > 0 => {
                let cut = sentences(tail)[..i].iter().map(|x| x.len()).sum::<usize>();
                (tail[..cut].trim_end().trim_end_matches('.'), tail[cut..].trim())
            }
            _ => (tail, ""),
        };
        let (line, pos) = server_line(msg, &f);
        position = pos;
        let before = first[..at].trim_end().trim_end_matches(':').trim_end();
        if before.is_empty() {
            // Words Qurry added after the server's ("… — connection lost; the open transaction was rolled back …") are cut as its own
            v.summary = shorten(&line);
        } else {
            // Qurry's words before the server's ("Couldn't load more rows: error returned from database: …")
            v.summary = format!("{before}: {line}");
            v.head = Some(before.to_string());
        }
        v.server = Some(line);
        v.action = action_in(after, &more);
        v.explanation = Some([after.to_string(), more.join("\n")].into_iter().filter(|w| !w.is_empty()).collect::<Vec<_>>().join("\n")).filter(|m| !m.is_empty());
    } else {
        // The position the core adds goes to the fields (a driver's error that came without the prefix)
        let without = crate::errors::without_position(first);
        position = (without.len() < first.trim_end().len()).then(|| first.trim_end()[without.len()..].trim().trim_start_matches("(position ").trim_end_matches(')').to_string());
        let first = without;
        let end = first_sentence_end(first);
        let (sentence, after) = (first[..end].trim(), first[end..].trim());
        v.summary = shorten(sentence.strip_suffix('.').unwrap_or(sentence));
        v.head = Some(sentence.to_string());
        v.action = action_in(after, &more);
        let words = [after.to_string(), more.join("\n")];
        v.explanation = Some(words.into_iter().filter(|w| !w.is_empty()).collect::<Vec<_>>().join(" ")).filter(|w| !w.is_empty());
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
    // The server's line first when it is the summary, else Qurry's words first
    let blocks = match &v.head {
        Some(_) => [v.head.clone(), v.explanation.clone(), server],
        None => [server, v.explanation.clone(), None],
    };
    let blocks = blocks.into_iter().chain([v.statement.as_ref().map(|s| format!("Statement:\n{s}"))]);
    blocks.flatten().filter(|b| !b.is_empty()).collect::<Vec<_>>().join("\n\n")
}

/// What a status line shows of a message: an error's summary when it has fields or several lines, else the text as it is
pub fn status_text(text: &str) -> String {
    let p = plain(text);
    let long = text.contains(MARK) || p.trim().contains('\n') || p.trim_start().starts_with(FROM_DB);
    if long { one_line(&error_view(text, None)) } else { p.to_string() }
}

/// The summary and, after it, what to do: the status line's text
pub fn one_line(v: &ErrorView) -> String {
    match &v.action {
        Some(a) => format!("{}. {a}", v.summary),
        None => v.summary.clone(),
    }
}

/// `text` (an error as the apps get it) with `f` applied to its words, its database fields kept after them: a prefix, a suffix,
/// a fix appended must not end up after the fields (they would show, and the words after them would be lost)
pub fn wrap(text: &str, f: impl FnOnce(&str) -> String) -> String {
    match text.split_once(MARK) {
        Some((words, fields)) => format!("{}{MARK}{fields}", f(words)),
        None => f(text),
    }
}

/// `text` with `extra` after its words (wrap)
pub fn append(text: &str, extra: &str) -> String {
    wrap(text, |w| format!("{w}{extra}"))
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
        assert!(v.explanation.as_deref().unwrap().starts_with("Turn on \"Allow unencrypted connection\"") && v.explanation.as_deref().unwrap().ends_with("It may be an old server."), "{v:?}");
        assert_eq!(v.server, None);
        // A short one is all summary
        let v = error_view("Give the table a name", None);
        assert_eq!((v.summary.as_str(), v.explanation), ("Give the table a name", None));
        // "e.g. an" and a period in quotes don't end it
        assert_eq!(error_view("Use a host (e.g. an RDS endpoint) here. Then test.", None).summary, "Use a host (e.g. an RDS endpoint) here");
    }

    /// The one line keeps the reason and what to do (#240 review): (text, summary, action), the core's messages as they read
    #[test]
    fn the_line_keeps_the_reason_and_the_action() {
        let more = |m: &str| crate::errors::more_rows_failed(m);
        let why = "A data source reconnects when its settings are saved, it is disconnected or dropped for being idle, or its connection is lost; the result's session ended with the old connection.";
        let cases: Vec<(String, &str, Option<&str>)> = vec![
            // Reopened after a reconnect (core pools::reopen_refused): Tx, Statement, Session, Other
            (more(&format!("the data source reconnected and it was read in a transaction. Run the query again to load more rows. The transaction (Manual mode or BEGIN) ended with the old connection, so the next rows might not line up. {why}")), "Couldn't load more rows: the data source reconnected and it was read in a transaction", Some("Run the query again to load more rows.")),
            (more(&format!("the data source reconnected and it isn't a plain read. Run it again yourself to load more rows. Loading more would run the statement again. {why}")), "Couldn't load more rows: the data source reconnected and it isn't a plain read", Some("Run it again yourself to load more rows.")),
            (more(&format!("the data source reconnected and the old session had a setting (it ran SET). Run the query again to load more rows. A new connection doesn't have it. {why}")), "Couldn't load more rows: the data source reconnected and the old session had a setting (it ran SET)", Some("Run the query again to load more rows.")),
            (more(&format!("the data source reconnected and its setup changed. Run the query again to load more rows. The data source's startup script, time zone or isolation level changed since it ran. {why}")), "Couldn't load more rows: the data source reconnected and its setup changed", Some("Run the query again to load more rows.")),
            // A cursor a later statement ended (#239, kept::ended_refused), or that Commit closed (CURSOR_CLOSED)
            (more("it was read in a transaction that changed data. Run it again on its own to load more rows. Its cursor ended when the next statement ran (COMMIT). Another connection doesn't see that transaction's changes."), "Couldn't load more rows: it was read in a transaction that changed data", Some("Run it again on its own to load more rows.")),
            (more("a later statement changed data. Run it again on its own to load more rows. Its cursor was closed (Commit, Roll back, a Submit or a change of transaction mode). Its next rows read again wouldn't line up with the ones shown."), "Couldn't load more rows: a later statement changed data", Some("Run it again on its own to load more rows.")),
            // Read whole (kept::not_paged)
            (more("only a query's rows (SELECT, WITH, VALUES, TABLE) load in pages. Select the rest with a query. This statement would have to run again."), "Couldn't load more rows: only a query's rows (SELECT, WITH, VALUES, TABLE) load in pages", Some("Select the rest with a query.")),
            // Count refusals (core count.rs)
            ("Couldn't count the rows: it was read in a transaction that changed data. Run it on its own to count its rows. Another connection doesn't see that transaction's changes.".into(), "Couldn't count the rows: it was read in a transaction that changed data", Some("Run it on its own to count its rows.")),
            ("Couldn't count the rows: this console's session has a setting a new connection doesn't (it ran SET). Run it in a new console to count its rows".into(), "Couldn't count the rows: this console's session has a setting a new connection doesn't (it ran SET)", Some("Run it in a new console to count its rows")),
            // A reconnect that failed with a long reason: the head and the reason's own head
            (crate::errors::reconnect_failed_error("[DEV] shop_app", false, "SSH connect timeout: bastion.example.com:22 didn't answer within 10s. Check the SSH server, then run it again."), "Couldn't reconnect [DEV] shop_app through SSH: SSH connect timeout", Some("Check the SSH server, then run it again.")),
            // A lost connection (core pools::recover)
            ("Connection reset by peer (os error 54) — connection lost through SSH. Run it again to reconnect.".into(), "Connection reset by peer (os error 54) — connection lost through SSH", Some("Run it again to reconnect.")),
            ("error returned from database: terminating connection due to administrator command — connection lost; the open transaction was rolled back by the server. Run it again to reconnect.".into(), "terminating connection due to administrator command — connection lost", Some("Run it again to reconnect.")),
            (crate::errors::db_list_failed("permission denied for database \"shop_app\""), "Couldn't list the databases: permission denied for database \"shop_app\"", Some("Set a default database you can connect to (GUI: Data Source Properties › General › Database · TUI: the data source form's Database field).")),
            // After the server's refusal in a read-only transaction (core session::read_only_refused)
            (format!("error returned from database: cannot execute UPDATE in a read-only transaction\n{}", crate::errors::READ_FIRST_WROTE), "cannot execute UPDATE in a read-only transaction", Some("Run BEGIN first, then run it again.")),
            (more("error returned from database: cannot execute UPDATE in a read-only transaction\nNothing was changed: loading more ran it again in a read-only transaction and it tried to change data (a function that writes?). Run it again on its own to load more rows."), "Couldn't load more rows: cannot execute UPDATE in a read-only transaction", Some("Run it again on its own to load more rows.")),
            (format!("Connection reset by peer (os error 54) — {}", crate::errors::COMMIT_UNKNOWN_ERR), "Connection reset by peer — the commit's outcome is unknown: the connection was lost while committing", Some("Check the data before you run them again (the next run reconnects).")),
            (crate::errors::TX_LOST_NOTHING_SENT.into(), "The transaction is lost (the server rolls it back), and nothing was sent", Some("Run it again in a new session.")),
            // TLS: the action stays
            (crate::errors::needs_tls_pg(), "The server didn't set up TLS, so Qurry didn't send the password", Some("Turn on \"Allow unencrypted connection\" for this data source if the network is trusted (GUI: Options tab · TUI: data source form, \"Allow unencrypted\").")),
            (crate::errors::DROPPED_TLS.into(), "The server closed the connection while setting up encryption", Some("Check the host, port and any proxy in between.")),
        ];
        for (text, summary, action) in cases {
            let v = error_view(&text, None);
            assert_eq!((v.summary.as_str(), v.action.as_deref()), (summary, action), "{text}");
            assert!(v.summary.chars().count() <= SUMMARY_MAX, "{}", v.summary);
            // Details have it all
            assert!(v.details.contains(text.lines().last().unwrap().split(". ").last().unwrap()), "{}", v.details);
        }
    }

    /// Text added to an error the apps got goes before its fields, which stay last and hidden (#240 review)
    #[test]
    fn append_and_wrap_keep_the_fields_last() {
        let f = ServerFields { code: Some("42501".into()), severity: Some("ERROR".into()), ..Default::default() };
        let e = with_fields("error returned from database: permission denied for database \"x\"", &f);
        let t = append(&e, " — ⌃k › Switch Schema… picks one");
        assert_eq!(plain(&t), "error returned from database: permission denied for database \"x\" — ⌃k › Switch Schema… picks one");
        assert_eq!(fields_of(&t), f);
        let d = crate::errors::db_list_failed(&e);
        assert!(plain(&d).ends_with("the data source form's Database field).") && fields_of(&d) == f, "{d}");
        assert_eq!(error_view(&d, None).summary, "Couldn't list the databases: [42501] ERROR: permission denied for database \"x\"");
        assert_eq!(append("plain", "!"), "plain!");
    }

    #[test]
    fn a_long_first_sentence_is_cut_at_a_clause_then_without_asides_then_at_its_colon() {
        assert_eq!(shorten(&format!("Couldn't do it: {}, and so on", "x ".repeat(40))), format!("Couldn't do it: {}", "x ".repeat(40).trim_end()));
        assert_eq!(shorten(&format!("Couldn't do it: a reason ({})", "y".repeat(90))), "Couldn't do it: a reason");
        assert_eq!(shorten(&format!("Couldn't do it: {}", "z".repeat(120))), "Couldn't do it");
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
