//! Finding rows: full_text_search, list_rag_indexes, semantic_search
use super::result_json;
use crate::Server;
use qurry_core::store::DbKind;
use serde_json::{json, Value};

/// full_text_search over MCP (#264): the whole call's time, the tables it searches at most, and the row estimate above which
/// a table is searched only when the call names it
pub(super) const FTS_BUDGET_SECS: u64 = 60;
pub(super) const FTS_MAX_TABLES: usize = 500;
pub(super) const FTS_MAX_ROWS: u64 = 1_000_000;

impl Server {
    pub(super) async fn full_text_search(&self, a: &Value) -> Result<Value, String> {
        let st = &self.state;
        let s = |k: &str| a.get(k).and_then(|v| v.as_str()).map(String::from);
        let n = |k: &str, d: usize| a.get(k).and_then(|v| v.as_u64()).map(|x| x as usize).unwrap_or(d);
        let e = |e: qurry_core::error::AppError| e.to_string();
        let (t, kind, db, _) = self.target(a).await?;
        // schema.table (the table's name may hold dots, a schema's rarely does)
        let tables: Vec<(String, String)> = a.get("tables").and_then(|v| v.as_array()).map(|v| v.iter().filter_map(|x| x.as_str()?.split_once('.')).map(|(s, t)| (s.to_string(), t.to_string())).collect()).unwrap_or_default();
        let schemas: Vec<String> = match a.get("schemas").and_then(|v| v.as_array()) {
            Some(v) => v.iter().filter_map(|x| x.as_str().map(String::from)).collect(),
            None if !tables.is_empty() => vec![],
            None if kind == DbKind::Postgres => st.list_schemas(t.clone()).await.map_err(e)?.into_iter().filter(|s| !s.is_system).map(|s| s.name).collect(),
            None => vec![db],
        };
        let req = qurry_core::meta::FtsRequest {
            text: s("text").ok_or("text is required")?,
            mode: s("mode").unwrap_or_else(|| "contains".into()),
            match_case: a.get("match_case").and_then(|v| v.as_bool()).unwrap_or(false),
            columns: s("columns").unwrap_or_else(|| "text".into()),
            schemas,
            tables,
            limit: n("limit_per_table", 10).clamp(1, 200),
        };
        let limits = qurry_core::meta::FtsLimits { budget: Some(std::time::Duration::from_secs(FTS_BUDGET_SECS)), max_rows: Some(FTS_MAX_ROWS), max_tables: Some(FTS_MAX_TABLES) };
        let r = st.full_text_search_within(t, req, limits).await.map_err(e)?;
        let mut out = json!({
            "hits": r.hits.iter().map(|h| json!({ "schema": h.schema, "table": h.table, "where": h.where_clause, "rows": result_json(&h.result) })).collect::<Vec<_>>(),
            "tables_searched": r.searched,
        });
        // What wasn't searched to its end, and how to: never read as "no match"
        if !r.timed_out.is_empty() {
            out["timed_out"] = json!({ "tables": r.timed_out, "note": format!("Stopped after {} s each: they may hold matches. Search them with query and a condition an index can use", qurry_core::meta::FTS_TABLE_TIMEOUT_SECS) });
        }
        if !r.failed.is_empty() {
            out["failed"] = json!(r.failed.iter().map(|(t, why)| json!({ "table": t, "error": why })).collect::<Vec<_>>());
        }
        if !r.skipped.is_empty() {
            out["skipped_big"] = json!({ "tables": r.skipped.iter().map(|(t, rows)| json!({ "table": t, "rows_estimated": rows })).collect::<Vec<_>>(), "note": format!("Over {FTS_MAX_ROWS} rows (estimated), or of unknown size (rows_estimated null: a view, a table never analyzed): not searched. Name one in tables to search it (a sequential scan), or use query with a condition an index can use") });
        }
        if !r.not_searched.is_empty() {
            out["not_searched"] = json!({ "tables": r.not_searched, "note": format!("Not reached: one call searches at most {FTS_MAX_TABLES} tables in {FTS_BUDGET_SECS} s, the smallest first. Call again with these in schemas or tables") });
        }
        Ok(out)
    }

    pub(super) async fn list_rag_indexes(&self) -> Result<Value, String> {
        let st = &self.state;
        let e = |e: qurry_core::error::AppError| e.to_string();
        let names: std::collections::HashMap<String, String> = self.sources().await?.into_iter().map(|c| (c.config.id, c.config.name)).collect();
        let shown = |t: &str| names.contains_key(qurry_core::app::split_target(t).0);
        let name_of = |t: &str| {
            let (id, db) = qurry_core::app::split_target(t);
            let n = names.get(id).cloned().unwrap_or_else(|| id.to_string());
            db.map(|d| format!("{n} / {d}")).unwrap_or(n)
        };
        Ok(json!(st.rag_indexes().map_err(e)?.iter().filter(|x| shown(&x.source) && shown(&x.dest)).map(|x| json!({
            "name": x.name, "id": x.id, "source": name_of(&x.source), "table": format!("{}.{}", x.schema, x.table),
            "text_columns": x.text_columns, "store": name_of(&x.dest), "collection": x.collection,
            "embeddings": format!("{} {}", x.provider, x.model), "rows": x.rows, "built_at": x.built_at
        })).collect::<Vec<_>>()))
    }

    pub(super) async fn semantic_search(&self, a: &Value) -> Result<Value, String> {
        let st = &self.state;
        let s = |k: &str| a.get(k).and_then(|v| v.as_str()).map(String::from);
        let n = |k: &str, d: usize| a.get(k).and_then(|v| v.as_u64()).map(|x| x as usize).unwrap_or(d);
        let e = |e: qurry_core::error::AppError| e.to_string();
        let index = s("index").ok_or("index is required")?;
        let query = s("query").ok_or("query is required")?;
        // Both the source table and the store must be visible to MCP (the store contains text from source rows)
        let ids: std::collections::HashSet<String> = self.sources().await?.into_iter().map(|c| c.config.id).collect();
        let shown = |t: &str| ids.contains(qurry_core::app::split_target(t).0);
        // Resolve once and search exactly the index that was checked (by id)
        let x = st.rag_get(&index).map_err(e)?;
        if !(shown(&x.source) && shown(&x.dest)) {
            return Err(format!("RAG index '{index}' not found"));
        }
        Ok(result_json(&st.rag_search(x.id, query, n("limit", 10).min(50)).await.map_err(e)?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::tests::{server_with, source};
    use std::sync::Arc;

    /// "Docs" (on a shared source) and "docs" (on a hidden one): the index that is checked is the one that runs
    #[tokio::test]
    async fn semantic_search_checks_the_index_it_runs() {
        let dir = std::env::temp_dir().join(format!("qurry-mcp-rag-{}-{}", std::process::id(), std::time::UNIX_EPOCH.elapsed().unwrap().as_nanos()));
        let state = qurry_core::open_state(Some(dir.clone())).unwrap();
        state.store.save(&source("shown", "Shown", Some("read"), false).config).unwrap();
        state.store.save(&source("hidden", "Hidden", Some("off"), false).config).unwrap();
        let idx = |id: &str, name: &str, src: &str| json!({ "id": id, "name": name, "source": src, "schema": "public", "table": "t", "idColumn": "id",
            "textColumns": ["body"], "provider": "ollama", "model": "m", "dest": src, "collection": "c" });
        std::fs::write(dir.join("rag.json"), json!([idx("i1", "Docs", "shown"), idx("i2", "docs", "hidden")]).to_string()).unwrap();
        let server = Server { state: Arc::new(state), allow_write: false, turns: Default::default() };
        let search = |index: &str| json!({ "index": index, "query": "q" });
        // The visible one gets past the check (and stops at "not built yet"); the hidden one is not found, by name or id
        let e = server.call("semantic_search", &search("Docs")).await.unwrap_err();
        assert!(e.contains("Build the index \"Docs\" first"), "{e}");
        for w in ["docs", "i2"] {
            let e = server.call("semantic_search", &search(w)).await.unwrap_err();
            assert!(e.contains("not found"), "{w}: {e}");
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    /// full_text_search and query over the tool calls (#264, #260): the search's answer is {hits, tables_searched}; a view (of
    /// unknown size) is skipped unless named, and listed so; a table named in `tables` is searched alone; a named view that fails
    /// is listed as failed, never as no match. `query` of a table far over the limit answers `limit` rows with truncated, at once.
    /// QURRY_TEST_PG=host:port:user:db cargo test -p qurry-mcp pg_search_says_what_it_left_out -- --ignored
    #[tokio::test]
    #[ignore]
    async fn pg_search_says_what_it_left_out() {
        let Some(pg) = qurry_core::testenv::var("QURRY_TEST_PG") else { return };
        let pg: Vec<&str> = pg.split(':').collect();
        let mut c = source("pg", "Demo PG", Some("read"), false).config;
        (c.host, c.port, c.user, c.database) = (pg[0].into(), pg[1].parse().unwrap(), pg[2].into(), pg[3].into());
        let (server, dir) = server_with(&[]);
        server.state.save_connection(c, None, None).await.unwrap();
        let run = |q: &str| server.state.run_query("pg".into(), q.into(), None, None);
        for q in [
            "drop schema if exists qurry_mcpfts cascade",
            "create schema qurry_mcpfts",
            "create table qurry_mcpfts.a (id int, body text)",
            "insert into qurry_mcpfts.a values (1, 'a needle here')",
            "create table qurry_mcpfts.b (id int, body text)",
            "insert into qurry_mcpfts.b values (1, 'hay')",
            "create view qurry_mcpfts.broken as select (1 / (id - id))::text as body from qurry_mcpfts.a",
            "create table qurry_mcpfts.many as select g as id, repeat('x', 100) as pad, (select count(*) from generate_series(1, 2)) as n from generate_series(1, 400000) g",
            // A table never analyzed has no estimate, and is skipped unless named as a big one is
            "analyze qurry_mcpfts.a, qurry_mcpfts.b, qurry_mcpfts.many",
        ] {
            run(q).await.unwrap();
        }
        let r = server.call("full_text_search", &json!({ "data_source": "Demo PG", "text": "needle", "schemas": ["qurry_mcpfts"] })).await.unwrap();
        assert_eq!((r["hits"][0]["table"].clone(), r["hits"].as_array().unwrap().len(), r["tables_searched"].clone()), (json!("a"), 1, json!(3)), "{r}");
        assert_eq!(r["skipped_big"]["tables"], json!([{ "rows_estimated": null, "table": "qurry_mcpfts.broken" }]), "{r}");
        assert!(r.get("timed_out").is_none() && r.get("not_searched").is_none() && r.get("failed").is_none(), "{r}");
        let r = server.call("full_text_search", &json!({ "data_source": "Demo PG", "text": "needle", "tables": ["qurry_mcpfts.broken"] })).await.unwrap();
        assert_eq!(r["failed"][0]["table"], json!("qurry_mcpfts.broken"), "{r}");
        assert!(r["failed"][0]["error"].as_str().unwrap().contains("division by zero"), "{r}");
        let r = server.call("full_text_search", &json!({ "data_source": "Demo PG", "text": "needle", "tables": ["qurry_mcpfts.b"] })).await.unwrap();
        assert_eq!(r, json!({ "hits": [], "tables_searched": 1 }));

        let t = std::time::Instant::now();
        let r = server.call("query", &json!({ "data_source": "Demo PG", "sql": "select * from qurry_mcpfts.many", "limit": 5 })).await.unwrap();
        assert_eq!((r["row_count"].clone(), r["truncated"].clone(), r["rows"][4][0].clone()), (json!(5), json!(true), json!(5)), "{r}");
        assert!(t.elapsed() < std::time::Duration::from_secs(3), "{:?}", t.elapsed());
        run("drop schema qurry_mcpfts cascade").await.unwrap();
        server.state.disconnect("pg".into()).await.unwrap();
        let _ = std::fs::remove_dir_all(dir);
    }
}
