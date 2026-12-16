//! Data sources and their objects: list_data_sources, list_databases, list_schemas, list_objects, describe_table, get_ddl, search_objects
use super::{fuzzy, search_dbs};
use crate::Server;
use qurry_core::dba;
use qurry_core::sql;
use qurry_core::store::{DbKind, McpAccess};
use serde_json::{json, Value};

/// Redis keys search_objects ranks per database (all contain the query)
const REDIS_SEARCH_MAX: usize = 1000;

impl Server {
    pub(super) async fn list_data_sources(&self) -> Result<Value, String> {
        let list = self.sources().await?;
        Ok(Value::Array(
            list.iter()
                .map(|c| {
                    json!({
                        "id": c.config.id, "name": c.config.name, "kind": c.config.kind,
                        "host": qurry_core::store::without_userinfo(&c.config.host), "port": c.config.port, "user": c.config.user,
                        "default_database": sql::default_db(&c.config),
                        "read_only": c.config.read_only, "production": c.config.options.confirm_changes,
                        "mcp_access": if c.config.mcp_access(self.allow_write) == McpAccess::Write { "write" } else { "read" },
                        "dba_report": c.config.mcp_dba_report_allowed() && !dba::reports(c.config.kind).is_empty(),
                        "ssh_tunnel": c.config.active_ssh().map(|s| format!("{}@{}", s.user, s.host)),
                        "ssm_tunnel": c.config.active_ssm().map(|s| s.target.trim().to_string()),
                        "connected": c.connected
                    })
                })
                .collect(),
        ))
    }

    pub(super) async fn list_databases(&self, a: &Value) -> Result<Value, String> {
        let st = &self.state;
        let e = |e: qurry_core::error::AppError| e.to_string();
        let (id, ..) = self.resolve(a).await?;
        Ok(json!(st.list_databases(id).await.map_err(e)?))
    }

    pub(super) async fn list_schemas(&self, a: &Value) -> Result<Value, String> {
        let st = &self.state;
        let e = |e: qurry_core::error::AppError| e.to_string();
        let (t, ..) = self.target(a).await?;
        let v = st.list_schemas(t).await.map_err(e)?;
        Ok(json!(v.iter().map(|s| json!({ "name": s.name, "system": s.is_system })).collect::<Vec<_>>()))
    }

    pub(super) async fn list_objects(&self, a: &Value) -> Result<Value, String> {
        let st = &self.state;
        let s = |k: &str| a.get(k).and_then(|v| v.as_str()).map(String::from);
        let e = |e: qurry_core::error::AppError| e.to_string();
        let schema_or = |kind: DbKind, db: &str| s("schema").unwrap_or_else(|| if kind == DbKind::Postgres { "public".into() } else { db.to_string() });
        let (t, kind, db, _) = self.target(a).await?;
        let o = st.list_objects(t.clone(), schema_or(kind, &db)).await.map_err(e)?;
        let mut v = json!({ "relations": o.relations, "routines": o.routines });
        // Redis lists the first MAX_KEYS keys SCAN finds: say so, with the database's key count
        if kind == DbKind::Redis && o.relations.len() >= qurry_core::redisdb::MAX_KEYS {
            let name = format!("db{}", qurry_core::redisdb::db_index(&db));
            let total = st.redis_overview(t).await.ok().and_then(|o| o.databases.into_iter().find(|d| d.name == name)).map(|d| d.keys);
            if total.is_none_or(|n| n > o.relations.len() as i64) {
                v["truncated"] = json!(true);
                v["total_keys"] = json!(total);
                v["hint"] = json!(format!("Only {} keys are listed: use search_objects, or redis_scan with a pattern (and its next_cursor), for the others", qurry_core::redisdb::MAX_KEYS));
            }
        }
        Ok(v)
    }

    pub(super) async fn describe_table(&self, a: &Value) -> Result<Value, String> {
        let st = &self.state;
        let s = |k: &str| a.get(k).and_then(|v| v.as_str()).map(String::from);
        let e = |e: qurry_core::error::AppError| e.to_string();
        let schema_or = |kind: DbKind, db: &str| s("schema").unwrap_or_else(|| if kind == DbKind::Postgres { "public".into() } else { db.to_string() });
        let (t, kind, db, _) = self.target(a).await?;
        if kind == DbKind::Redis {
            return Err("Redis keys have no columns: use redis_get for a key's type, TTL, size and value".into());
        }
        let d = st.table_detail(t, schema_or(kind, &db), s("table").ok_or("table is required")?).await.map_err(e)?;
        Ok(json!(d))
    }

    pub(super) async fn get_ddl(&self, a: &Value) -> Result<Value, String> {
        let st = &self.state;
        let s = |k: &str| a.get(k).and_then(|v| v.as_str()).map(String::from);
        let e = |e: qurry_core::error::AppError| e.to_string();
        let schema_or = |kind: DbKind, db: &str| s("schema").unwrap_or_else(|| if kind == DbKind::Postgres { "public".into() } else { db.to_string() });
        let (t, kind, db, _) = self.target(a).await?;
        let name = s("name").ok_or("name is required")?;
        // DDL of a Redis key reads the whole value: only within the read checks (elements and bytes); redis_get previews big keys
        if kind == DbKind::Redis {
            return Ok(Value::String(st.redis_key_ddl_read_only(t, name).await.map_err(e)?));
        }
        let k = s("kind").unwrap_or_else(|| "table".into());
        Ok(Value::String(st.object_ddl(t, schema_or(kind, &db), name, k).await.map_err(e)?))
    }

    pub(super) async fn search_objects(&self, a: &Value) -> Result<Value, String> {
        let st = &self.state;
        let s = |k: &str| a.get(k).and_then(|v| v.as_str()).map(String::from);
        let n = |k: &str, d: usize| a.get(k).and_then(|v| v.as_u64()).map(|x| x as usize).unwrap_or(d);
        let q = s("query").ok_or("query is required")?;
        let limit = n("limit", 30);
        let list = self.sources().await?;
        let only = if a.get("data_source").is_some() { Some(self.target(a).await?.0) } else { None };
        let only = only.map(|t| qurry_core::app::split_target(&t).0.to_string());
        let mut hits: Vec<(i64, Value)> = vec![];
        let mut errors = vec![];
        let mut notes: Vec<String> = vec![];
        for c in list.iter().filter(|c| only.as_ref().map(|o| o == &c.config.id).unwrap_or(true)) {
            let def = sql::default_db(&c.config);
            // DBs to search: the given DB, otherwise the DBs made visible in the app's Schemas tab (at most 8); for all data sources,
            // each one's default DB when it has one (#268: every DB of every source was a login each)
            let dbs: Vec<String> = match s("database").filter(|_| only.is_some()) {
                Some(d) => vec![d],
                None if c.config.kind == DbKind::Redis || c.config.options.single_db || (only.is_none() && !def.is_empty()) => vec![def.clone()],
                None => match st.list_databases(c.config.id.clone()).await {
                    Ok(all) => {
                        let v = search_dbs(&c.config, all, &def);
                        if v.is_empty() { vec![def.clone()] } else { v }
                    }
                    Err(err) => {
                        errors.push(format!("{}: {err}", c.config.name));
                        continue;
                    }
                },
            };
            for db in dbs {
            let target = sql::target_id(&c.config.id, Some(&db));
            // Redis: SCAN MATCH *<query>* over the database, not the first MAX_KEYS keys
            if c.config.kind == DbKind::Redis {
                match st.redis_search_keys(target, q.clone(), REDIS_SEARCH_MAX).await {
                    Ok((keys, complete)) => {
                        for k in keys {
                            let name = String::from_utf8_lossy(&k).into_owned();
                            let sc = fuzzy(&q, &name).unwrap_or(0);
                            let mut hit = json!({ "data_source": c.config.name, "database": db, "schema": db, "name": name, "kind": "key" });
                            // A name that isn't UTF-8: also as redis_get takes it
                            if let Some(b) = qurry_core::redis_read::key_json(&k).remove("key_base64") {
                                hit["key_base64"] = b;
                            }
                            hits.push((sc, hit));
                        }
                        if !complete {
                            notes.push(format!("{}/{db}: searched part of the keys only; use redis_scan with a pattern for the rest", c.config.name));
                        }
                    }
                    Err(err) => errors.push(format!("{}/{db}: {err}", c.config.name)),
                }
                continue;
            }
            // From the search cache the apps keep, when it was saved within 10 minutes (#270); read and saved there otherwise
            match st.object_index_cached(target).await {
                Ok(es) => {
                    for x in es {
                        let full = format!("{}.{}", x.schema, x.name);
                        let sc = fuzzy(&q, &x.name).max(if q.contains('.') { fuzzy(&q, &full) } else { None });
                        if let Some(sc) = sc {
                            hits.push((sc, json!({ "data_source": c.config.name, "database": db, "schema": x.schema, "name": x.name, "kind": x.kind })));
                        }
                    }
                }
                Err(err) => errors.push(format!("{}/{db}: {err}", c.config.name)),
            }
            }
        }
        hits.sort_by_key(|h| std::cmp::Reverse(h.0));
        if only.is_none() {
            notes.push("Searched the default database of each data source: give data_source to search all of its databases".into());
        }
        let mut v = json!({ "matches": hits.into_iter().take(limit).map(|h| h.1).collect::<Vec<_>>(), "errors": errors });
        if !notes.is_empty() {
            v["notes"] = json!(notes);
        }
        Ok(v)
    }
}

#[cfg(test)]
mod tests {
    /// A data source's password command (#177) runs at login, but the listing never shows it (it names programs and accounts)
    #[tokio::test]
    async fn the_listing_has_no_password_command() {
        let mut s = super::super::tests::source("1", "IAM", Some("read"), false);
        s.config.password_command = "/opt/homebrew/bin/aws rds generate-db-auth-token --hostname %HOSTNAME% --profile prod-admin".into();
        s.config.password_reuse_secs = Some(600);
        let (server, dir) = super::super::tests::server_with(&[s]);
        let text = server.list_data_sources().await.unwrap().to_string();
        assert!(text.contains("\"IAM\""), "{text}");
        for w in ["passwordCommand", "password_command", "passwordReuseSecs", "generate-db-auth-token", "prod-admin"] {
            assert!(!text.contains(w), "{w} in {text}");
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    /// #268: search_objects over all data sources looks in each one's default database only (it listed and logged in to every
    /// database of every source), and says so; for one data source it lists its databases as before. Servers that refuse the
    /// connection show where each search went
    #[tokio::test]
    async fn search_objects_over_all_sources_reads_their_default_database() {
        let refusing = |id: &str, name: &str| {
            let mut s = super::super::tests::source(id, name, Some("read"), false);
            (s.config.host, s.config.port) = ("127.0.0.1".into(), 1);
            s
        };
        let (server, dir) = super::super::tests::server_with(&[refusing("1", "Dev"), refusing("2", "Stage")]);
        let all = server.search_objects(&serde_json::json!({ "query": "orders" })).await.unwrap();
        let tried = |v: &serde_json::Value| v["errors"].as_array().unwrap().iter().map(|e| e.as_str().unwrap().split(':').next().unwrap().to_string()).collect::<Vec<_>>();
        assert_eq!(tried(&all), ["Dev/postgres", "Stage/postgres"], "{all}");
        assert!(all["notes"][0].as_str().unwrap().contains("default database of each data source"), "{all}");
        let one = server.search_objects(&serde_json::json!({ "query": "orders", "data_source": "Dev" })).await.unwrap();
        assert_eq!(tried(&one), ["Dev"], "its databases are listed first: {one}");
        assert!(one.get("notes").is_none(), "{one}");
        let _ = std::fs::remove_dir_all(dir);
    }

    /// #270: search_objects answers from the apps' search cache while it is fresh (no login: these servers refuse), each source with
    /// its own objects; a hidden source's cached objects never show, over all sources or by name
    #[tokio::test]
    async fn search_objects_answers_from_the_fresh_search_cache() {
        use serde_json::json;
        let refusing = |id: &str, name: &str, mcp: &str| {
            let mut s = super::super::tests::source(id, name, Some(mcp), false);
            (s.config.host, s.config.port, s.config.database) = ("127.0.0.1".into(), 1, "app".into());
            s
        };
        let (mut server, dir) = super::super::tests::server_with(&[refusing("1", "Dev", "read"), refusing("2", "Stage", "read"), refusing("3", "Payroll", "off")]);
        std::sync::Arc::get_mut(&mut server.state).unwrap().mcp = true;
        let entry = |n: &str| qurry_core::meta::IndexEntry { schema: "public".into(), name: n.into(), kind: "table".into() };
        for (t, n) in [("1::app", "orders_dev"), ("2::app", "orders_stage"), ("3::app", "orders_salaries")] {
            qurry_core::search_cache::save_objects(&server.state.store.dir(), t, &[entry(n)]);
        }
        let all = server.search_objects(&json!({ "query": "orders" })).await.unwrap();
        assert_eq!(all["errors"], json!([]), "{all}");
        let mut found: Vec<(String, String)> = all["matches"].as_array().unwrap().iter().map(|m| (m["data_source"].as_str().unwrap().into(), m["name"].as_str().unwrap().into())).collect();
        found.sort();
        assert_eq!(found, [("Dev".to_string(), "orders_dev".to_string()), ("Stage".into(), "orders_stage".into())]);
        let one = server.search_objects(&json!({ "query": "orders", "data_source": "Stage", "database": "app" })).await.unwrap();
        assert_eq!((one["matches"].as_array().unwrap().len(), one["matches"][0]["name"].clone()), (1, json!("orders_stage")), "{one}");
        let hidden = server.search_objects(&json!({ "query": "orders", "data_source": "Payroll" })).await.unwrap_err();
        assert!(hidden.contains("not shared with MCP"), "{hidden}");
        let _ = std::fs::remove_dir_all(dir);
    }

    /// #270 on a real server: the first search_objects reads the catalog and fills the cache; the next one answers from it (a
    /// table dropped meanwhile is still listed); once the list is older than 10 minutes, the catalog is read again
    async fn search_reads_the_catalog_once(server: Option<qurry_core::testenv::Server>) {
        use serde_json::json;
        let Some(server) = server else { return };
        let (srv, dir) = super::super::tests::server_with(&[]);
        let mut cfg = server.cfg;
        (cfg.id, cfg.name, cfg.options.mcp) = ("cs".into(), "Demo Cache".into(), Some("read".into()));
        srv.state.save_connection(cfg, server.password, None).await.unwrap();
        let run = |q: &str| srv.state.run_query("cs".into(), q.into(), None, None);
        run("drop table if exists qurry_mcp_cached_t").await.unwrap();
        run("create table qurry_mcp_cached_t (id int)").await.unwrap();
        let found = async || {
            let r = srv.search_objects(&json!({ "query": "qurry_mcp_cached_t", "data_source": "Demo Cache" })).await.unwrap();
            assert_eq!(r["errors"], json!([]), "{r}");
            r["matches"].as_array().unwrap().iter().any(|m| m["name"] == "qurry_mcp_cached_t")
        };
        assert!(found().await, "read from the server");
        run("drop table qurry_mcp_cached_t").await.unwrap();
        assert!(found().await, "answered from the cache");
        let old = std::time::SystemTime::now() - qurry_core::search_cache::FRESH;
        for e in std::fs::read_dir(dir.join("search-cache")).unwrap().flatten() {
            std::fs::File::options().write(true).open(e.path()).unwrap().set_modified(old).unwrap();
        }
        assert!(!found().await, "read again once older than FRESH");
        srv.state.disconnect("cs".into()).await.unwrap();
        let _ = std::fs::remove_dir_all(dir);
    }

    /// QURRY_TEST_PG=host:port:user:db cargo test -p qurry-mcp pg_search_reads_the_catalog_once -- --ignored
    #[tokio::test]
    #[ignore]
    async fn pg_search_reads_the_catalog_once() {
        search_reads_the_catalog_once(qurry_core::testenv::pg()).await;
    }

    /// QURRY_TEST_MY=host:port:user:password:db cargo test -p qurry-mcp mysql_search_reads_the_catalog_once -- --ignored
    #[tokio::test]
    #[ignore]
    async fn mysql_search_reads_the_catalog_once() {
        search_reads_the_catalog_once(qurry_core::testenv::my()).await;
    }

    /// No MCP tool writes data sources (connections.json): so none can set or change a password command, which runs a program
    /// on this computer. Every source file of the server, outside its tests
    #[test]
    fn no_tool_saves_a_data_source() {
        let files = [
            ("main.rs", include_str!("../main.rs")),
            ("mask.rs", include_str!("../mask.rs")),
            ("tools/mod.rs", include_str!("mod.rs")),
            ("tools/dba.rs", include_str!("dba.rs")),
            ("tools/query.rs", include_str!("query.rs")),
            ("tools/redis.rs", include_str!("redis.rs")),
            ("tools/search.rs", include_str!("search.rs")),
            ("tools/sources.rs", include_str!("sources.rs")),
        ];
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let on_disk = std::fs::read_dir(&dir).unwrap().chain(std::fs::read_dir(dir.join("tools")).unwrap()).filter(|e| e.as_ref().unwrap().path().extension().is_some_and(|x| x == "rs")).count();
        assert_eq!(on_disk, files.len(), "a new file in crates/mcp/src: add it to this list");
        for (name, text) in files {
            let code = text.split("#[cfg(test)]").next().unwrap();
            for w in ["save_connection", "store.save", "store.update", "store.modify", "save_with", "import_apply", "set_connection_", "allow_plaintext("] {
                assert!(!code.contains(w), "{name} calls {w}");
            }
        }
    }

    #[test]
    fn uri_passwords_are_hidden() {
        assert_eq!(qurry_core::store::without_userinfo("mongodb+srv://app:s3cret@cluster0.x.net/?retryWrites=true"), "mongodb+srv://cluster0.x.net/?retryWrites=true");
        assert_eq!(qurry_core::store::without_userinfo("mongodb://a:b@h1:27017,h2:27017/db"), "mongodb://h1:27017,h2:27017/db");
        assert_eq!(qurry_core::store::without_userinfo("https://qdrant.example.com"), "https://qdrant.example.com");
        assert_eq!(qurry_core::store::without_userinfo("db.internal"), "db.internal");
        assert_eq!(qurry_core::store::without_userinfo("u:p@db.internal"), "db.internal");
        assert_eq!(qurry_core::store::without_userinfo("mongodb://app:p/a?s#s@h1:27017/db"), "mongodb://h1:27017/db");
    }
}
