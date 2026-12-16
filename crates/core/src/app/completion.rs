//! Completion metadata kept per database (#270): every table and column of it (three catalog statements: on 2,003 tables 14,000
//! rows, 50 MB of catalog pages), read once and shared by the consoles of both apps, Search Everywhere and the search cache filled
//! on connect, until the source is refreshed, disconnected or reconnected, or a statement run through Qurry changes its schema
use super::*;
use crate::meta::CompletionTable;
use std::sync::Arc;
use tokio::sync::OnceCell;

/// One database's metadata, read by the first caller; the others wait for that read. A failed read leaves it empty for the next
pub(crate) type Kept = Arc<OnceCell<Arc<Vec<CompletionTable>>>>;

impl AppState {
    /// The tables and columns of `id`'s database: the kept ones, or read now (and saved to the search cache)
    pub async fn completion_meta(&self, id: String) -> AppResult<Vec<CompletionTable>> {
        // A source's default database is reached as `id` and as `id::<default>` (#268): one entry for both
        let key = match self.source(&id).ok().and_then(|cfg| alias(&cfg, &id)) {
            Some(other) if split_target(&id).1.is_some() => other,
            _ => id.clone(),
        };
        let cell = self.completion.lock().unwrap().entry(key).or_default().clone();
        let tables = cell
            .get_or_try_init(|| async {
                let (pool, r) = with_pool(self, &id, |p| async move { crate::meta::completion_meta(&p).await.map(|r| (p, r)) }).await?;
                if self.cached(&pool, &id) {
                    crate::search_cache::save_columns(&self.store.dir(), &id, &r);
                }
                AppResult::Ok(Arc::new(r))
            })
            .await?;
        Ok(tables.as_ref().clone())
    }

    /// Read the metadata of `id`'s source (each of its databases; `id` may name one) again on its next use. The apps call it on
    /// Refresh and after a schema change they ran; a disconnect calls it (close_all). A read under way finishes for those who asked before
    pub fn forget_completion(&self, id: &str) {
        let base = split_target(id).0;
        self.completion.lock().unwrap().retain(|k, _| !belongs(k, base));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One read per database for every caller, under either id of the default database, until it is forgotten: a refresh or a
    /// schema change (forget_completion), or a disconnect. A table made elsewhere shows after that, never before a forget
    async fn completion_is_read_once_until_forgotten(kind: crate::store::DbKind) {
        let Some(crate::testenv::Server { cfg, password }) = crate::testenv::server(kind) else { return };
        let dir = tempfile::tempdir().unwrap();
        let st = crate::open_state(Some(dir.path().to_path_buf())).unwrap();
        st.save_connection(ConnectionConfig { id: "c".into(), ..cfg.clone() }, password.clone(), None).await.unwrap();
        let def = crate::sql::default_db(&cfg);
        let both = ["c".to_string(), format!("c::{def}")];
        let (made, other) = ("qurry_270_made", "qurry_270_other");
        for t in [made, other] {
            st.run_query("c".into(), format!("drop table if exists {t}"), None, None).await.unwrap();
        }
        let has = async |id: &str, t: &str| st.completion_meta(id.into()).await.unwrap().iter().any(|x| x.name == t);
        assert!(!has(&both[0], made).await);

        // Made by someone else (outside Qurry): the kept list is used, under either id
        let dir2 = tempfile::tempdir().unwrap();
        let outside = crate::open_state(Some(dir2.path().to_path_buf())).unwrap();
        outside.save_connection(ConnectionConfig { id: "o".into(), ..cfg.clone() }, password.clone(), None).await.unwrap();
        outside.run_query("o".into(), format!("create table {made} (id int)"), None, None).await.unwrap();
        for id in &both {
            assert!(!has(id, made).await, "{id}: read again");
        }
        // Refresh (or a schema change through Qurry): read again
        st.forget_completion("c");
        assert!(has(&both[1], made).await && has(&both[0], made).await);
        // A disconnect forgets it too
        outside.run_query("o".into(), format!("create table {other} (id int)"), None, None).await.unwrap();
        assert!(!has(&both[0], other).await);
        st.disconnect("c".into()).await.unwrap();
        assert!(has(&both[0], other).await);

        for t in [made, other] {
            st.run_query("c".into(), format!("drop table {t}"), None, None).await.unwrap();
        }
        st.disconnect("c".into()).await.unwrap();
        outside.disconnect("o".into()).await.unwrap();
    }

    #[tokio::test]
    #[ignore]
    async fn pg_completion_is_read_once_until_forgotten() {
        completion_is_read_once_until_forgotten(crate::store::DbKind::Postgres).await
    }

    #[tokio::test]
    #[ignore]
    async fn my_completion_is_read_once_until_forgotten() {
        completion_is_read_once_until_forgotten(crate::store::DbKind::Mysql).await
    }

    /// A forget takes each database of the source and no other source's, also when it names one database
    #[test]
    fn forget_takes_the_whole_source() {
        let dir = tempfile::tempdir().unwrap();
        let st = crate::open_state(Some(dir.path().to_path_buf())).unwrap();
        let keys = |st: &AppState| {
            let mut k: Vec<String> = st.completion.lock().unwrap().keys().cloned().collect();
            k.sort();
            k
        };
        let fill = |st: &AppState| {
            for k in ["a", "a::x", "a::y", "ab", "b::x"] {
                st.completion.lock().unwrap().insert(k.into(), Default::default());
            }
        };
        fill(&st);
        st.forget_completion("a");
        assert_eq!(keys(&st), ["ab", "b::x"]);
        fill(&st);
        st.forget_completion("a::x");
        assert_eq!(keys(&st), ["ab", "b::x"]);
    }
}
