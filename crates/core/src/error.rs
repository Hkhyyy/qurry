use serde::{Serialize, Serializer};

#[derive(Debug, thiserror::Error)]
pub enum AppError {
    #[error("{}", db_text(.0))]
    Db(#[from] sqlx::Error),
    #[error("File error: {0}")]
    Io(#[from] std::io::Error),
    #[error("Config file error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("{0}")]
    Msg(String),
    /// Text for people that quotes a server error (which may quote the rows' values: PostgreSQL's `"…"`), and what the log says
    /// of it instead (logfile::error_kind of the server error)
    #[error("{text}")]
    Quoted { text: String, log: String },
    /// Text for people around a database error, with that error's fields kept for the apps (`app_text`): a failed batch statement,
    /// a write refused in a read-only transaction. The log says it by its SQLSTATE (logfile::error_kind)
    #[error("{text}")]
    Wrapped { text: String, fields: Box<qurry_shared::error_text::ServerFields> },
}

/// The GUI gets [`AppError::app_text`]
impl Serialize for AppError {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.app_text())
    }
}

impl AppError {
    /// The text the apps show (#240): the error's words, then the database's own fields (SQLSTATE, MySQL's error number, DETAIL,
    /// HINT, WHERE) for the error's Details (qurry_shared::error_text). MCP and the logs keep `Display`, without them
    pub fn app_text(&self) -> String {
        qurry_shared::error_text::with_fields(&self.to_string(), &self.server_fields())
    }

    /// `text` for people, keeping this error's database fields for the apps: Wrapped when it has any, else Msg
    pub fn wrapped(&self, text: String) -> AppError {
        let fields = self.server_fields();
        if fields == Default::default() { AppError::Msg(text) } else { AppError::Wrapped { text, fields: Box::new(fields) } }
    }

    fn server_fields(&self) -> qurry_shared::error_text::ServerFields {
        use qurry_shared::error_text::ServerFields;
        if let AppError::Wrapped { fields, .. } = self {
            return (**fields).clone();
        }
        let AppError::Db(sqlx::Error::Database(d)) = self else { return ServerFields::default() };
        let own = |s: Option<&str>| s.map(str::to_string);
        if let Some(p) = d.try_downcast_ref::<sqlx::postgres::PgDatabaseError>() {
            return ServerFields { code: Some(p.code().to_string()), severity: Some(format!("{:?}", p.severity()).to_uppercase()), detail: own(p.detail()), hint: own(p.hint()), where_: own(p.r#where()), ..Default::default() };
        }
        if let Some(m) = d.try_downcast_ref::<sqlx::mysql::MySqlDatabaseError>() {
            return ServerFields { code: own(m.code()), number: Some(m.number().to_string()), ..Default::default() };
        }
        ServerFields { code: d.code().map(|c| c.to_string()), ..Default::default() }
    }
}

pub type AppResult<T> = Result<T, AppError>;

/// The driver's words, with PostgreSQL's position in the statement when the server gave one (the console marks that spot:
/// qurry_shared::errors::error_position)
fn db_text(e: &sqlx::Error) -> String {
    use sqlx::postgres::{PgDatabaseError, PgErrorPosition};
    let pos = match e {
        sqlx::Error::Database(d) => d.try_downcast_ref::<PgDatabaseError>().and_then(|p| match p.position() {
            Some(PgErrorPosition::Original(n)) => Some(n),
            _ => None,
        }),
        _ => None,
    };
    match pos {
        Some(n) => qurry_shared::errors::with_position(&e.to_string(), n),
        None => e.to_string(),
    }
}

/// A batch's failed statement (Submit, execute_batch): the error, PostgreSQL's DETAIL when the server gave one (a unique violation's
/// `Key (id)=(5) already exists.`, which qurry_shared::errors::sequence_behind reads), then `→ <the statement>`
pub fn in_statement(e: AppError, st: &str) -> AppError {
    let detail = match &e {
        AppError::Db(sqlx::Error::Database(d)) => d.try_downcast_ref::<sqlx::postgres::PgDatabaseError>().and_then(|p| p.detail()),
        _ => None,
    };
    // Its SQLSTATE and the rest stay for the apps (#240): `[23505] ERROR: duplicate key …`
    e.wrapped(match detail {
        Some(d) => format!("{e}\n{d}\n→ {st}"),
        None => format!("{e}\n→ {st}"),
    })
}

#[cfg(test)]
mod tests {
    use crate::store::DbKind;

    /// What the apps get of a server error (#240): PostgreSQL's SQLSTATE, severity and HINT, MySQL's SQLSTATE and number, after the
    /// same text MCP and the logs keep
    async fn app_text_of(kind: DbKind, sql: &str) -> Option<(String, String)> {
        let crate::testenv::Server { mut cfg, password } = crate::testenv::server(kind)?;
        cfg.id = "e".into();
        let st = crate::open_state(Some(std::env::temp_dir().join(format!("qurry-error-{}", uuid::Uuid::new_v4())))).unwrap();
        st.save_connection(cfg, password, None).await.unwrap();
        let e = st.run_query("e".into(), sql.into(), Some(10), None).await.unwrap_err();
        Some((e.to_string(), e.app_text()))
    }

    #[tokio::test]
    #[ignore]
    async fn pg_app_text_has_the_fields() {
        let Some((plain, app)) = app_text_of(DbKind::Postgres, "select lower(42)").await else { return };
        assert_eq!(qurry_shared::error_text::plain(&app), plain);
        let v = qurry_shared::error_text::error_view(&app, None);
        assert_eq!(v.summary, "[42883] ERROR: function lower(integer) does not exist");
        assert!(v.fields.iter().any(|(k, x)| k == "Hint" && x.contains("explicit type casts")) && v.fields.iter().any(|(k, x)| k == "Position" && x == "8"), "{v:?}");
    }

    #[tokio::test]
    #[ignore]
    async fn mysql_app_text_has_the_codes() {
        let Some((plain, app)) = app_text_of(DbKind::Mysql, "select * from no_such_table_240").await else { return };
        assert_eq!(qurry_shared::error_text::plain(&app), plain);
        assert!(qurry_shared::error_text::error_view(&app, None).summary.starts_with("[42S02][1146] Table '"), "{app}");
    }
}
