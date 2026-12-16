//! Query history (statements run) and snippets (named saved queries). Shared by GUI and TUI.
//! History: config/history.jsonl — appended one per line (so the two apps don't overwrite each other when writing at once); when it gets too long, only recent entries are kept.
//! Passwords are not recorded (PASSWORD '…', IDENTIFIED BY '…'; Redis AUTH, ACL SETUSER >… by their arguments: redis_cmd::mask_secrets)
use crate::error::AppResult;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryItem {
    pub id: String,
    pub conn_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub database: Option<String>,
    pub sql: String,
    /// The statement as written, when user parameters (`:name`) had values put in for the run (`sql`): what Save as Snippet keeps
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub as_written: Option<String>,
    /// Milliseconds (Unix)
    pub ts: i64,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Snippet {
    pub id: String,
    pub name: String,
    pub sql: String,
    /// Shown only in this Data Source (none = everywhere)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conn_id: Option<String>,
}

/// Mask passwords that shouldn't be recorded (same rules as the old GUI redactSecrets)
pub fn redact(sql: &str) -> String {
    use std::sync::LazyLock;
    static RULES: LazyLock<Vec<(regex::Regex, &'static str)>> = LazyLock::new(|| {
        [
            (r#"(?i)(\bpassword\s*(?:=\s*)?)('(?:[^']|'')*'|"[^"]*")"#, "${1}'***'"),
            (r#"(?i)(\bidentified\s+(?:with\s+\S+\s+)?by\s+)('(?:[^'\\]|\\.|'')*'|"[^"]*")"#, "${1}'***'"),
        ]
        .into_iter()
        .map(|(p, r)| (regex::Regex::new(p).unwrap(), r))
        .collect()
    });
    let mut out = sql.to_string();
    for (re, with) in RULES.iter() {
        out = re.replace_all(&out, *with).into_owned();
    }
    // Redis lines by their arguments, so quoted passwords with spaces are masked whole (AUTH, HELLO … AUTH, requirepass, ACL SETUSER >pass …)
    out.split('\n').map(|l| qurry_shared::redis_cmd::mask_secrets(l).unwrap_or_else(|| l.to_string())).collect::<Vec<_>>().join("\n")
}

/// Number of entries to keep
pub const MAX_ITEMS: usize = 5000;
/// A single statement is kept only up to this length (so large scripts aren't stored whole)
const MAX_SQL: usize = 64 * 1024;

/// A statement as history keeps it: trimmed, passwords masked, cut at [`MAX_SQL`]
fn kept(sql: &str) -> String {
    let mut sql = redact(sql.trim());
    if sql.len() > MAX_SQL {
        let mut cut = MAX_SQL;
        while !sql.is_char_boundary(cut) {
            cut -= 1;
        }
        sql.truncate(cut);
    }
    sql
}

/// A new entry for a statement that ran; None for a blank one
fn entry(conn_id: &str, database: Option<&str>, sql: &str, ts: i64) -> Option<HistoryItem> {
    let sql = kept(sql);
    (!sql.is_empty()).then(|| HistoryItem { id: uuid::Uuid::new_v4().to_string(), conn_id: conn_id.into(), database: database.map(String::from), sql, as_written: None, ts })
}

pub struct History {
    dir: PathBuf,
    /// Line count of the file (counted once, then incremented on each append: avoids reading the whole file each time. Lines written by the other app are included at the next count)
    lines: std::sync::Mutex<Option<usize>>,
}

fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

impl History {
    pub fn new(dir: &Path) -> Self {
        History { dir: dir.to_path_buf(), lines: Default::default() }
    }

    fn file(&self) -> PathBuf {
        self.dir.join("history.jsonl")
    }

    fn snippet_file(&self) -> PathBuf {
        self.dir.join("snippets.json")
    }

    fn read(&self) -> Vec<HistoryItem> {
        let Ok(s) = std::fs::read_to_string(self.file()) else { return vec![] };
        s.lines().filter_map(|l| serde_json::from_str(l).ok()).collect()
    }

    fn rewrite(&self, items: &[HistoryItem]) -> AppResult<()> {
        if let Ok(mut n) = self.lines.try_lock() {
            *n = Some(items.len());
        }
        let mut out = String::new();
        for i in items {
            out.push_str(&serde_json::to_string(i)?);
            out.push('\n');
        }
        crate::secrets::write_private(&self.file(), out.as_bytes())
    }

    fn append(&self, items: &[HistoryItem]) -> AppResult<()> {
        use std::io::Write;
        let mut line = String::new();
        for i in items {
            line.push_str(&serde_json::to_string(i)?);
            line.push('\n');
        }
        let mut opts = std::fs::OpenOptions::new();
        opts.create(true).append(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        // Append in one write (O_APPEND: lines don't interleave even if the other app writes at the same time)
        opts.open(self.file())?.write_all(line.as_bytes())?;
        // If it got long, keep only recent entries
        let mut n = self.lines.lock().unwrap();
        let count = match *n {
            Some(c) => c + items.len(),
            None => std::fs::read(self.file()).map(|b| b.iter().filter(|&&c| c == b'\n').count()).unwrap_or(0),
        };
        *n = Some(count);
        if count > MAX_ITEMS + MAX_ITEMS / 10 {
            let all = self.read();
            let keep = &all[all.len().saturating_sub(MAX_ITEMS)..];
            self.rewrite(keep)?;
            *n = Some(keep.len());
        }
        Ok(())
    }

    pub fn add(&self, conn_id: &str, database: Option<&str>, sql: &str) -> AppResult<()> {
        self.add_written(conn_id, database, sql, None)
    }

    /// A console statement that ran with its user parameters' values put in (`sql`), and as written (`:name` left in). The written
    /// text is kept only when it differs, masked and cut as `sql` is
    pub fn add_written(&self, conn_id: &str, database: Option<&str>, sql: &str, as_written: Option<&str>) -> AppResult<()> {
        let Some(mut item) = entry(conn_id, database, sql, now_ms()) else { return Ok(()) };
        item.as_written = as_written.map(kept).filter(|w| !w.is_empty() && *w != item.sql);
        self.append(&[item])
    }

    /// Several statements (a grid Submit's) in one append, each redacted and cut like [`History::add`]'s
    pub fn add_all(&self, conn_id: &str, database: Option<&str>, sqls: &[String]) -> AppResult<()> {
        let ts = now_ms();
        let items: Vec<HistoryItem> = sqls.iter().filter_map(|sql| entry(conn_id, database, sql, ts)).collect();
        if items.is_empty() {
            return Ok(());
        }
        self.append(&items)
    }

    /// Most recent first. conn = only that Data Source, filter = entries containing the text (case-insensitive). Identical statements only once
    pub fn list(&self, conn: Option<&str>, filter: &str, limit: usize) -> Vec<HistoryItem> {
        let f = filter.to_lowercase();
        let mut all = self.read();
        all.sort_by_key(|i| i.ts);
        let mut seen = std::collections::HashSet::new();
        all.into_iter()
            .rev()
            .filter(|i| conn.is_none_or(|c| i.conn_id == c))
            .filter(|i| f.is_empty() || i.sql.to_lowercase().contains(&f))
            .filter(|i| seen.insert((i.conn_id.clone(), i.sql.clone())))
            .take(limit.min(MAX_ITEMS))
            .collect()
    }

    pub fn delete(&self, id: &str) -> AppResult<()> {
        let all = self.read();
        if all.iter().any(|i| i.id == id) {
            self.rewrite(&all.into_iter().filter(|i| i.id != id).collect::<Vec<_>>())?;
        }
        Ok(())
    }

    /// Migrate the old GUI history (localStorage) once. Existing ids are skipped
    pub fn import(&self, items: Vec<HistoryItem>) -> AppResult<usize> {
        let mut have: std::collections::HashSet<String> = self.read().into_iter().map(|i| i.id).collect();
        let new: Vec<HistoryItem> = items
            .into_iter()
            .filter(|i| have.insert(i.id.clone()))
            .map(|i| HistoryItem { sql: redact(&i.sql), as_written: i.as_written.map(|w| redact(&w)), ..i })
            .collect();
        if !new.is_empty() {
            self.append(&new)?;
        }
        Ok(new.len())
    }

    fn all_snippets(&self) -> Vec<Snippet> {
        std::fs::read_to_string(self.snippet_file()).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
    }

    /// By name. With conn, that Data Source's snippets plus the ones usable everywhere
    pub fn snippets(&self, conn: Option<&str>) -> Vec<Snippet> {
        let mut v: Vec<Snippet> = self.all_snippets().into_iter().filter(|s| s.conn_id.is_none() || conn.is_none() || s.conn_id.as_deref() == conn).collect();
        v.sort_by_key(|s| s.name.to_lowercase());
        v
    }

    /// Replace if the id matches (new id if none). The saved snippet
    pub fn save_snippet(&self, mut s: Snippet) -> AppResult<Snippet> {
        if s.id.is_empty() {
            s.id = uuid::Uuid::new_v4().to_string();
        }
        let mut all = self.all_snippets();
        match all.iter_mut().find(|x| x.id == s.id) {
            Some(x) => *x = s.clone(),
            None => all.push(s.clone()),
        }
        crate::secrets::write_private(&self.snippet_file(), serde_json::to_string_pretty(&all)?.as_bytes())?;
        Ok(s)
    }

    pub fn delete_snippet(&self, id: &str) -> AppResult<()> {
        let all: Vec<Snippet> = self.all_snippets().into_iter().filter(|s| s.id != id).collect();
        crate::secrets::write_private(&self.snippet_file(), serde_json::to_string_pretty(&all)?.as_bytes())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp() -> (History, PathBuf) {
        let d = std::env::temp_dir().join(format!("qurry-hist-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&d).unwrap();
        (History::new(&d), d)
    }

    #[test]
    fn redacts_passwords() {
        assert_eq!(redact("CREATE USER a PASSWORD 'se''cret'"), "CREATE USER a PASSWORD '***'");
        assert_eq!(redact("alter role a with password = 'x'"), "alter role a with password = '***'");
        assert_eq!(redact("CREATE USER 'a'@'%' IDENTIFIED BY 'p@ss'"), "CREATE USER 'a'@'%' IDENTIFIED BY '***'");
        assert_eq!(redact("AUTH default s3cret"), "AUTH ***");
        // The Redis Terminal's history (per data source, ↑↓) goes through the same rules
        assert_eq!(redact("auth s3cret"), "auth ***");
        assert_eq!(redact("HELLO 3 AUTH default s3cret SETNAME me"), "HELLO 3 AUTH *** SETNAME me");
        assert_eq!(redact("CONFIG SET requirepass s3cret"), "CONFIG SET requirepass ***");
        assert_eq!(redact("config set masterauth s3cret"), "config set masterauth ***");
        assert_eq!(redact("HGET auth field"), "HGET auth field");
        assert_eq!(redact("select 1"), "select 1");
        // Quoted passwords with spaces are masked whole, ACL SETUSER and MIGRATE too (redis_cmd::mask_secrets has the rest)
        assert_eq!(redact(r#"AUTH default "my secret pw""#), "AUTH ***");
        assert_eq!(redact(r#"HELLO 3 AUTH default "my secret""#), "HELLO 3 AUTH ***");
        assert_eq!(redact(r#"CONFIG SET requirepass "a b c""#), "CONFIG SET requirepass ***");
        assert_eq!(redact("ACL SETUSER bob on >s3cret"), "ACL SETUSER bob on >***");
        assert_eq!(redact("MIGRATE h 6379 k 0 5000 AUTH hunter2"), "MIGRATE h 6379 k 0 5000 AUTH ***");
        assert_eq!(redact("GET a\nAUTH 'x y'\nGET b"), "GET a\nAUTH ***\nGET b", "each line of a script");
    }

    /// What the Terminal sends to history.add is stored masked
    #[test]
    fn stores_terminal_lines_masked() {
        let (h, d) = tmp();
        h.add("rd", Some("db0"), r#"AUTH default "my secret pw""#).unwrap();
        let raw = std::fs::read_to_string(d.join("history.jsonl")).unwrap();
        assert!(!raw.contains("secret") && h.list(Some("rd"), "", 10)[0].sql == "AUTH ***", "{raw}");
        let _ = std::fs::remove_dir_all(d);
    }

    /// A grid Submit's statements: one append, each masked, blanks left out, the last one listed first
    #[test]
    fn add_all_appends_each_masked() {
        let (h, d) = tmp();
        h.add("a", Some("shop"), "select 0").unwrap();
        h.add_all("a", Some("shop"), &["update t set a = 1".into(), " ".into(), "alter role r password 'pw'".into()]).unwrap();
        h.add_all("a", None, &[]).unwrap();
        let raw = std::fs::read_to_string(d.join("history.jsonl")).unwrap();
        assert_eq!(raw.lines().count(), 3, "{raw}");
        let v = h.list(Some("a"), "", 10);
        assert_eq!(v.iter().map(|i| i.sql.as_str()).collect::<Vec<_>>(), ["alter role r password '***'", "update t set a = 1", "select 0"]);
        assert!(v.iter().all(|i| i.database.as_deref() == Some("shop")));
        let _ = std::fs::remove_dir_all(d);
    }

    /// #288: a run with user parameters keeps the statement as written too (masked like `sql`); one without, or with nothing put
    /// in, has none, and its line has no field at all
    #[test]
    fn keeps_the_statement_as_written() {
        let (h, d) = tmp();
        h.add_written("a", Some("shop"), "select * from orders where id = 42", Some("select * from orders where id = :id")).unwrap();
        h.add_written("a", None, "alter role r password 'pw' valid until '2030-01-01'", Some("alter role r password 'pw' valid until :until")).unwrap();
        h.add_written("a", None, "select 1", Some(" select 1 ")).unwrap();
        h.add("a", None, "select 2").unwrap();
        let raw = std::fs::read_to_string(d.join("history.jsonl")).unwrap();
        assert!(!raw.contains("'pw'"), "{raw}");
        assert_eq!(raw.matches("asWritten").count(), 2, "{raw}");
        let v = h.list(Some("a"), "", 10);
        let written = |i: usize| v[i].as_written.as_deref();
        assert_eq!((v[0].sql.as_str(), written(0)), ("select 2", None));
        assert_eq!((v[1].sql.as_str(), written(1)), ("select 1", None));
        assert_eq!(written(2), Some("alter role r password '***' valid until :until"));
        assert_eq!((v[3].sql.as_str(), written(3)), ("select * from orders where id = 42", Some("select * from orders where id = :id")));
        let _ = std::fs::remove_dir_all(d);
    }

    /// Lines round-trip with and without the field, and a line written before it existed still reads
    #[test]
    fn history_lines_read_with_or_without_as_written() {
        let with = HistoryItem { id: "1".into(), conn_id: "a".into(), database: None, sql: "select 42".into(), as_written: Some("select :id".into()), ts: 5 };
        let line = serde_json::to_string(&with).unwrap();
        assert!(line.contains(r#""asWritten":"select :id""#), "{line}");
        assert_eq!(serde_json::from_str::<HistoryItem>(&line).unwrap(), with);
        let without = HistoryItem { as_written: None, ..with };
        let line = serde_json::to_string(&without).unwrap();
        assert!(!line.contains("asWritten"), "{line}");
        assert_eq!(serde_json::from_str::<HistoryItem>(&line).unwrap(), without);
        let old: HistoryItem = serde_json::from_str(r#"{"id":"o","connId":"a","database":"shop","sql":"select 1","ts":1}"#).unwrap();
        assert_eq!((old.sql.as_str(), old.as_written), ("select 1", None));
    }

    #[test]
    fn history_newest_first_filtered_and_deduplicated() {
        let (h, d) = tmp();
        h.add("a", Some("shop"), "select 1").unwrap();
        h.add("a", None, "select 2").unwrap();
        h.add("b", None, "select 3").unwrap();
        h.add("a", None, "select 1").unwrap();
        let sqls = |v: Vec<HistoryItem>| v.into_iter().map(|i| i.sql).collect::<Vec<_>>();
        assert_eq!(sqls(h.list(Some("a"), "", 10)), ["select 1", "select 2"]);
        assert_eq!(sqls(h.list(None, "", 10)), ["select 1", "select 3", "select 2"]);
        assert_eq!(sqls(h.list(None, "SELECT 3", 10)), ["select 3"]);
        let id = h.list(Some("b"), "", 1)[0].id.clone();
        h.delete(&id).unwrap();
        assert!(h.list(Some("b"), "", 10).is_empty());
        // Passwords are not recorded
        h.add("a", None, "create user x password 'pw'").unwrap();
        assert_eq!(h.list(Some("a"), "", 1)[0].sql, "create user x password '***'");
        // Migrating old history: existing ids are skipped
        let old = HistoryItem { id: "old1".into(), conn_id: "a".into(), database: None, sql: "select 0".into(), as_written: None, ts: 1 };
        assert_eq!(h.import(vec![old.clone(), old]).unwrap(), 1);
        assert_eq!(h.list(Some("a"), "select 0", 5).len(), 1);
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn keeps_only_recent_history() {
        let (h, d) = tmp();
        for i in 0..(MAX_ITEMS + 50) {
            h.add("a", None, &format!("select {i}")).unwrap();
        }
        let all = h.list(None, "", usize::MAX);
        assert!(all.len() <= MAX_ITEMS, "{}", all.len());
        assert_eq!(all[0].sql, format!("select {}", MAX_ITEMS + 49));
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn snippets_crud_and_scope() {
        let (h, d) = tmp();
        let a = h.save_snippet(Snippet { id: String::new(), name: "suspicious IPs".into(), sql: "select 1".into(), conn_id: Some("prod".into()) }).unwrap();
        assert!(!a.id.is_empty());
        h.save_snippet(Snippet { id: String::new(), name: "anywhere".into(), sql: "select 2".into(), conn_id: None }).unwrap();
        let names = |v: Vec<Snippet>| v.into_iter().map(|s| s.name).collect::<Vec<_>>();
        assert_eq!(names(h.snippets(Some("prod"))), ["anywhere", "suspicious IPs"]);
        assert_eq!(names(h.snippets(Some("dev"))), ["anywhere"]);
        h.save_snippet(Snippet { name: "renamed".into(), ..a.clone() }).unwrap();
        assert_eq!(names(h.snippets(Some("prod"))), ["anywhere", "renamed"]);
        h.delete_snippet(&a.id).unwrap();
        assert_eq!(names(h.snippets(Some("prod"))), ["anywhere"]);
        std::fs::remove_dir_all(d).unwrap();
    }
}
