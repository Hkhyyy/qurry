use super::*;
use qurry_core::ddl::DropTarget;

/// A data source's databases, its default one, and (Redis) each database's key count
type DbList = (Vec<String>, String, HashMap<String, i64>);

impl App {
    // ───────── Data Sources ─────────

    pub fn reload_conns(&mut self) {
        let st = self.state.clone();
        self.spawn(async move { st.list_connections().await.map_err(err) }, |a, r| match r {
            Ok(cs) => {
                // Data Source just connected: reload table tabs left empty by the failed connection
                let back: Vec<String> = cs.iter().filter(|c| c.connected && a.conn(&c.config.id).is_some_and(|o| !o.connected)).map(|c| c.config.id.clone()).collect();
                // Seen disconnected (lost, deactivated): its schemas may change before it connects again (#281)
                let lost: Vec<String> = cs.iter().filter(|c| !c.connected && a.conn(&c.config.id).is_some_and(|o| o.connected)).map(|c| c.config.id.clone()).collect();
                a.schemas_lost.extend(lost);
                a.conns = cs;
                let first = !a.restored;
                if first {
                    a.restored = true;
                    if let Some(v) = a.state.store.workspace("tui") {
                        crate::workspace::restore(a, &v);
                    }
                    a.ws_adopt_shared();
                }
                a.ws_adopt_orphans();
                a.ws_push();
                a.rebuild_roots();
                if first {
                    a.saved_ws = crate::workspace::to_json(a).to_string();
                }
                for c in back {
                    a.retry_failed_tables(&c);
                    if a.schemas_lost.contains(&c) {
                        a.read_shown_schemas(&c);
                    }
                }
                if let Some((id, incident)) = a.startup.take() {
                    a.open_start(&id, incident);
                }
            }
            Err(e) => a.status = format!("Failed to load data sources: {e}"),
        });
    }

    /// Top of the explorer: the temporary Data Sources from the command line (in every workspace, never in a workspace's list, which
    /// is shared with the GUI), then the current workspace's (in the order added to the workspace)
    /// The current workspace's Database Explorer list: temporary sources, then the workspace's in its order (This Workspace search too)
    pub fn explorer_conns(&self) -> impl Iterator<Item = &ConnectionView> {
        let mine = &self.workspaces[self.cur_ws].conns;
        let temporary = self.conns.iter().filter(|c| c.temporary);
        temporary.chain(mine.iter().filter_map(|id| self.conns.iter().find(|c| &c.config.id == id && !c.temporary)))
    }

    pub fn rebuild_roots(&mut self) {
        self.tree.roots = self
            .explorer_conns()
            .map(|c| Node {
                key: c.config.id.clone(),
                label: c.config.name.clone(),
                hint: format!("{:?}", c.config.kind).to_lowercase()
                    + if c.config.active_ssh().is_some() { " · ssh" } else if c.config.active_ssm().is_some() { " · ssm" } else { "" },
                kind: NodeKind::Conn,
                conn: c.config.id.clone(),
                db: None,
                schema: None,
                name: None,
                expandable: true,
            })
            .collect();
        self.tree.clamp();
    }

    /// Data Sources in no workspace (just created, or created in the GUI) → the current workspace. Not temporary ones (rebuild_roots)
    pub fn ws_adopt_orphans(&mut self) {
        let known: HashSet<String> = self.workspaces.iter().flat_map(|w| w.conns.iter().cloned()).collect();
        let orphans: Vec<String> = self.conns.iter().filter(|c| !c.temporary).map(|c| c.config.id.clone()).filter(|id| !known.contains(id)).collect();
        let cur = self.cur_ws;
        self.workspaces[cur].conns.extend(orphans);
    }

    /// Started with a URL (main.rs): once the list has the temporary source, select it and connect; incident mode opens
    /// Database Admin › Sessions on it
    pub fn start_with(&mut self, conn: String, incident: bool) {
        self.startup = Some((conn, incident));
        self.reload_conns();
    }

    fn open_start(&mut self, conn: &str, incident: bool) {
        self.focus = Focus::Tree;
        if !self.tree.select_key(conn) {
            return;
        }
        self.connect(conn);
        if incident {
            self.dba_open("sessions".into());
        }
    }

    pub(crate) fn default_db(&self, conn: &str) -> String {
        self.conn(conn).map(|c| sql::default_db(&c.config)).unwrap_or_default()
    }

    // ───────── Tree ─────────

    pub fn toggle_node(&mut self, n: &Node) {
        if !n.expandable {
            return;
        }
        if self.tree.expanded.contains(&n.key) {
            self.tree.expanded.remove(&n.key);
        } else {
            self.tree.expanded.insert(n.key.clone());
            // An error from the last load isn't cached: expanding again tries again (and asks about TLS again)
            if self.tree.failed(&n.key) {
                self.tree.children.remove(&n.key);
            }
            self.load_children(n.clone());
            // If the connection fell back to plaintext, say so in the status bar (same wording as the GUI)
            if matches!(n.kind, NodeKind::Conn) && matches!(self.kind_of(&n.conn), DbKind::Postgres | DbKind::Mysql) {
                let (st, id) = (self.state.clone(), n.conn.clone());
                self.spawn(async move { st.connect(id).await.map_err(|e| e.to_string()) }, |a, r| {
                    if let Ok(v) = r
                        && let Some((_, note)) = v.split_once(" — ⚠")
                    {
                        a.status = format!("⚠{note}");
                    }
                });
            }
        }
        self.tree.clamp();
    }

    /// Load a node's children again (after the driver was installed or unencrypted was allowed)
    pub(crate) fn reexpand(&mut self, key: &str) {
        self.tree.children.remove(key);
        self.tree.expanded.remove(key);
        if let Some(n) = self.tree.visible().into_iter().map(|(_, n)| n).find(|n| n.key == key).cloned() {
            self.toggle_node(&n);
        }
    }

    pub fn load_children(&mut self, n: Node) {
        let key = n.key.clone();
        if self.tree.children.contains_key(&key) || self.tree.loading.contains(&key) {
            return;
        }
        self.tree.loading.insert(key.clone());
        let st = self.state.clone();
        let conn = n.conn.clone();
        let kind = self.kind_of(&conn);
        let cfg = self.conn(&conn).map(|c| c.config.clone());
        let conn_id = conn.clone();
        let done = move |a: &mut App, key: String, r: Result<Vec<Node>, String>| {
            a.tree.loading.remove(&key);
            match r {
                Ok(nodes) => {
                    a.tree.children.insert(key, nodes);
                }
                Err(e) => {
                    a.tree.children.insert(key.clone(), vec![Node::info(&key, "", format!("⚠ {e}"))]);
                    // If the driver is missing, ask whether to download it (expand again afterwards)
                    if e.contains(qurry_core::plugin::MISSING) && let Some(d) = kind.driver() {
                        let k2 = key.clone();
                        a.open_after_notices(Popup::Confirm {
                            opened: None,
                            sql: None,
                            text: format!("The {d} driver isn't installed.\n\nDownload it from this Qurry version's GitHub release (its signature is checked) and connect?"),
                            on_yes: Box::new(move |a| {
                                a.status = format!("Installing the {d} driver…");
                                a.spawn(async move { qurry_core::plugin::install(d).await.map_err(|e| e.to_string()) }, move |a, r| match r {
                                    Ok(_) => {
                                        a.status = format!("{d} driver installed");
                                        a.reexpand(&k2);
                                    }
                                    Err(e) => a.status = e,
                                });
                            }),
                        });
                    }
                    a.status = if e.contains(qurry_core::tunnel::UNKNOWN_HOST) { qurry_shared::error_text::append(&e, " — ⌃k › Trust SSH Host Key") } else { e.clone() };
                    a.offer_tls_opt_in(&conn_id, &e, move |a| a.reexpand(&key));
                }
            }
            a.tree.clamp();
        };
        match n.kind {
            NodeKind::Conn => {
                let cfg = cfg.unwrap();
                let def = sql::default_db(&cfg);
                self.spawn(
                    async move {
                        // Redis: its databases with their key counts; keys are browsed in the Redis tab, not in the tree
                        if kind == DbKind::Redis {
                            let o = st.redis_overview(conn).await.map_err(err)?;
                            return Ok::<_, String>((o.databases.iter().map(|d| d.name.clone()).collect(), def, o.databases.into_iter().map(|d| (d.name, d.keys)).collect()));
                        }
                        let dbs = st.list_databases(conn.clone()).await.map_err(app_err)?;
                        // Connected: fill the search cache in the background so lookups work next time without connecting
                        let st2 = st.clone();
                        tokio::spawn(async move { st2.warm_search_cache(conn).await });
                        Ok((dbs, def, HashMap::new()))
                    },
                    move |a, r: Result<DbList, String>| {
                        let r = r.map(|(dbs, def, keys)| {
                            qurry_core::app::visible_dbs(&cfg, dbs, &def)
                                .into_iter()
                                .map(|d| Node {
                                    key: format!("{}|{d}", cfg.id),
                                    hint: match keys.get(&d) {
                                        Some(n) => qurry_shared::redis_cmd::key_count(*n),
                                        None if d == def => "default".into(),
                                        None => String::new(),
                                    },
                                    label: d.clone(),
                                    kind: NodeKind::Db,
                                    conn: cfg.id.clone(),
                                    db: Some(d),
                                    schema: None,
                                    name: None,
                                    expandable: kind != DbKind::Redis,
                                })
                                .collect::<Vec<_>>()
                        });
                        // DB to auto-expand: the only visible DB if there's one, otherwise the default DB (only if visible)
                        let auto = r.as_ref().ok().and_then(|ns| if ns.len() == 1 { ns.first().cloned() } else { ns.iter().find(|n| n.hint == "default").cloned() }).filter(|n| n.expandable);
                        done(a, key, r);
                        a.reload_conns();
                        if let Some(n) = auto {
                            a.tree.expanded.insert(n.key.clone());
                            a.load_children(n);
                        }
                        a.read_shown_schemas(&cfg.id);
                    },
                );
            }
            NodeKind::Db => {
                let db = n.db.clone().unwrap();
                let target = sql::target_id(&conn, Some(&db));
                let flat = kind.flat();
                let t2 = target.clone();
                // The list read already (on connect, #281) until a refresh drops it
                let read = (!flat).then(|| self.schema_lists.get(&target).cloned()).flatten();
                self.spawn_wait(
                    &t2.clone(),
                    WaitFor::Tree(key.clone()),
                    async move {
                        let schemas = match read {
                            Some(l) => l,
                            None => st.list_schemas(target.clone()).await.map_err(app_err)?,
                        };
                        if flat {
                            let s = schemas.first().map(|s| s.name.clone()).unwrap_or_else(|| db.clone());
                            let objs = st.list_objects(target, s.clone()).await.map_err(app_err)?;
                            Ok::<_, String>((schemas, Some((s, objs))))
                        } else {
                            Ok((schemas, None))
                        }
                    },
                    move |a, r, seen| match r {
                        Err(e) => {
                            a.schema_lists.remove(&t2);
                            done(a, key, Err(e.clone()));
                            if let Some(rc) = seen {
                                a.reconnect_failed(&rc, &e, None);
                            }
                        }
                        Ok((_, Some((schema, objs)))) => {
                            let groups = a.groups(&key, &n.conn, n.db.as_deref().unwrap(), &schema, objs);
                            done(a, key, Ok(groups));
                        }
                        Ok((schemas, None)) => {
                            a.schema_lists.insert(t2, schemas.clone());
                            let scope = a.conn(&n.conn).map(|c| c.config.scope.clone()).unwrap_or_default();
                            let db = n.db.clone().unwrap_or_default();
                            let user: Vec<_> = schemas.iter().filter(|s| scope.schema_visible(&db, &s.name, s.is_system, false)).collect();
                            let nodes: Vec<Node> = user
                                .iter()
                                .map(|s| Node {
                                    key: format!("{key}|{}", s.name),
                                    label: s.name.clone(),
                                    hint: String::new(),
                                    kind: NodeKind::Schema,
                                    conn: n.conn.clone(),
                                    db: n.db.clone(),
                                    schema: Some(s.name.clone()),
                                    name: None,
                                    expandable: true,
                                })
                                .collect();
                            let auto = if nodes.len() == 1 { nodes.first().cloned() } else { nodes.iter().find(|x| x.label == "public").cloned() };
                            done(a, key, Ok(nodes));
                            if let Some(s) = auto {
                                a.tree.expanded.insert(s.key.clone());
                                a.load_children(s);
                            }
                        }
                    },
                );
            }
            NodeKind::Schema => {
                let (db, schema) = (n.db.clone().unwrap(), n.schema.clone().unwrap());
                let target = sql::target_id(&conn, Some(&db));
                let s2 = schema.clone();
                let t2 = target.clone();
                self.spawn_wait(&t2, WaitFor::Tree(key.clone()), async move { st.list_objects(target, s2).await.map_err(app_err) }, move |a, r, seen| {
                    let failed = r.as_ref().err().cloned().zip(seen);
                    let r = r.map(|objs| a.groups(&key, &n.conn, &db, &schema, objs));
                    done(a, key, r);
                    // It waited on a reconnect: if that failed (not the load itself), why, and how to load it again (the Message popup)
                    if let Some((e, rc)) = failed {
                        a.reconnect_failed(&rc, &e, None);
                    }
                });
            }
            NodeKind::Object(_) if n.is_relation() => {
                let target = sql::target_id(&conn, n.db.as_deref());
                let (schema, name) = (n.schema.clone().unwrap(), n.name.clone().unwrap());
                self.spawn(async move { st.table_detail(target, schema, name).await.map_err(app_err) }, move |a, r| {
                    let r = r.map(|d| {
                        d.columns
                            .into_iter()
                            .map(|c| Node {
                                key: format!("{key}|c:{}", c.name),
                                label: c.name.clone(),
                                hint: format!("{}{}", c.data_type, if c.nullable { "" } else { " not null" }),
                                kind: NodeKind::Column { ty: c.data_type, pk: c.is_pk },
                                conn: n.conn.clone(),
                                db: n.db.clone(),
                                schema: n.schema.clone(),
                                name: Some(c.name),
                                expandable: false,
                            })
                            .collect()
                    });
                    done(a, key, r);
                });
            }
            _ => {
                self.tree.loading.remove(&key);
            }
        }
    }

    // ───────── Schema counts (#281) ─────────

    /// Read a PostgreSQL database's schemas in the background for its row's count, one read per database at a time. A failed
    /// read shows no count (expanding the database shows the error)
    pub(crate) fn read_schemas(&mut self, conn: &str, db: &str) {
        let target = sql::target_id(conn, Some(db));
        if self.kind_of(conn) != DbKind::Postgres || !self.schemas_reading.insert(target.clone()) {
            return;
        }
        let (st, t) = (self.state.clone(), target.clone());
        self.spawn(async move { st.list_schemas(t).await.map_err(err) }, move |a, r| {
            a.schemas_reading.remove(&target);
            match r {
                Ok(l) => a.schema_lists.insert(target, l),
                Err(_) => a.schema_lists.remove(&target),
            };
        });
    }

    /// Every database the source shows (never a hidden one): its schemas, except one whose expansion reads them now
    pub(crate) fn read_shown_schemas(&mut self, conn: &str) {
        self.schemas_lost.remove(conn);
        let dbs: Vec<Node> = self.tree.children.get(conn).into_iter().flatten().filter(|n| n.kind == NodeKind::Db && !self.tree.loading.contains(&n.key)).cloned().collect();
        for n in dbs {
            self.read_schemas(conn, n.db.as_deref().unwrap_or_default());
        }
    }

    /// A PostgreSQL database row's "n of m": its schemas the scope shows, of all
    pub(crate) fn schema_count(&self, n: &Node) -> Option<String> {
        let (NodeKind::Db, Some(db)) = (&n.kind, &n.db) else { return None };
        let c = self.conn(&n.conn).filter(|c| c.config.kind == DbKind::Postgres)?;
        let list = self.schema_lists.get(&sql::target_id(&n.conn, Some(db)))?;
        let shown = list.iter().filter(|s| c.config.scope.schema_visible(db, &s.name, s.is_system, false)).count();
        Some(format!("{shown} of {}", list.len()))
    }

    /// Schema objects → folders (tables/views/…/keys) + nodes under them. The first folder is expanded
    fn groups(&mut self, parent: &str, conn: &str, db: &str, schema: &str, objs: SchemaObjects) -> Vec<Node> {
        let defs: [(&str, &[&str]); 5] = [
            ("tables", &["table", "partitioned", "foreign"]),
            ("views", &["view"]),
            ("materialized views", &["matview"]),
            ("sequences", &["sequence"]),
            ("keys", &["key"]),
        ];
        let mut out = vec![];
        let mk_obj = |gkey: &str, name: &str, kind: &str, hint: String| Node {
            key: format!("{gkey}|o:{name}"),
            label: name.to_string(),
            hint,
            kind: NodeKind::Object(kind.to_string()),
            conn: conn.into(),
            db: Some(db.into()),
            schema: Some(schema.into()),
            name: Some(name.into()),
            expandable: ["table", "view", "matview", "foreign", "partitioned"].contains(&kind),
        };
        for (label, kinds) in defs {
            let items: Vec<_> = objs.relations.iter().filter(|r| kinds.contains(&r.kind.as_str())).collect();
            if items.is_empty() {
                continue;
            }
            let gkey = format!("{parent}|g:{label}");
            let kids = items
                .iter()
                .map(|r| mk_obj(&gkey, &r.name, if r.kind == "key" { "key" } else { &r.kind }, r.comment.clone().unwrap_or_default()))
                .collect();
            // Redis keys are grouped into folders by ":"
            let kids = if label == "keys" { crate::tree::key_folders(&mut self.tree.children, &gkey, kids) } else { kids };
            self.tree.children.insert(gkey.clone(), kids);
            out.push(Node { key: gkey, label: label.into(), hint: items.len().to_string(), kind: NodeKind::Group, conn: conn.into(), db: Some(db.into()), schema: Some(schema.into()), name: None, expandable: true });
        }
        if !objs.routines.is_empty() {
            let gkey = format!("{parent}|g:routines");
            let kids = objs
                .routines
                .iter()
                .map(|r| {
                    let mut n = mk_obj(&gkey, &r.name, &r.kind, format!("({}){}", r.args, r.returns.as_ref().map(|x| format!(" → {x}")).unwrap_or_default()));
                    n.key = format!("{gkey}|o:{}({})", r.name, r.args);
                    n
                })
                .collect();
            self.tree.children.insert(gkey.clone(), kids);
            out.push(Node { key: gkey, label: "routines".into(), hint: objs.routines.len().to_string(), kind: NodeKind::Group, conn: conn.into(), db: Some(db.into()), schema: Some(schema.into()), name: None, expandable: true });
        }
        if let Some(first) = out.first() {
            self.tree.expanded.insert(first.key.clone());
        }
        out
    }

    /// Enter / F4 / double-click
    pub fn activate_node(&mut self, n: &Node, f4: bool) {
        let kind = self.kind_of(&n.conn);
        // Connection·DB·schema·folder: Enter/double-click = expand (regardless of DB kind). F4 / Ctrl+↓ = console, key browser for Redis
        match &n.kind {
            // Redis: F4 on the source, Enter / F4 on a database opens the source's Redis tab (or switches it to that database)
            NodeKind::Conn | NodeKind::Db if kind == DbKind::Redis && (f4 || n.kind == NodeKind::Db) => {
                // The source itself: its open tab as it is
                let open = self.tabs.iter().find(|t| t.conn == n.conn && matches!(t.kind, TabKind::Redis(_))).map(|t| t.db.clone());
                let db = n.db.clone().or(open).unwrap_or_else(|| self.default_db(&n.conn));
                self.open_redis(&n.conn, db, None)
            }
            NodeKind::Conn | NodeKind::Db | NodeKind::Schema if f4 => self.open_console(&n.conn, n.db.clone(), n.schema.clone()),
            NodeKind::Object(k) if k == "key" => self.open_redis(&n.conn, n.db.clone().unwrap(), n.name.clone()),
            NodeKind::Object(k) if n.is_relation() => self.open_table(&n.conn, n.db.clone().unwrap(), n.schema.clone().unwrap(), n.name.clone().unwrap(), k.clone()),
            NodeKind::Object(k) => {
                let k = if k == "function" || k == "procedure" { "routine".to_string() } else { k.clone() };
                self.open_ddl(&n.conn, n.db.clone().unwrap(), n.schema.clone().unwrap(), n.name.clone().unwrap(), k)
            }
            NodeKind::Column { .. } => {}
            _ => self.toggle_node(n),
        }
    }

    // ───────── Marked nodes: commands for several ─────────

    /// The Mark / Unmark Node key as typed in the explorer ("m")
    fn mark_key(&self) -> String {
        self.keys.slot_label(crate::keys::Slot { action: Action::MarkNode, pane: qurry_core::keymap::Scope::Tree })
    }

    /// Mark / Unmark Node: Go to DDL, open, copy, drop and refresh then act on every marked node (the GUI's ⌘-click)
    pub fn mark_node(&mut self) {
        if !self.tree.toggle_mark() {
            self.status = "Only data sources, databases, schemas and objects can be marked".into();
            return;
        }
        self.status = match self.tree.marked.len() {
            0 => "No marked nodes".into(),
            // Short: the explorer's key hints share the status line
            n => format!("{n} marked · Esc clears"),
        };
    }

    /// The nodes a command for several acts on (the marked ones, else the cursor's) when it works on each of them. Otherwise None, and
    /// with marks the status says why and how to get back to one node
    pub(crate) fn tree_targets(&mut self, what: &str, ok: impl Fn(&Node) -> bool) -> Option<Vec<Node>> {
        let ns = self.tree.targets();
        if !ns.is_empty() && ns.iter().all(ok) {
            return Some(ns);
        }
        if !self.tree.marked.is_empty() {
            self.status = match ns.is_empty() {
                true => format!("{what}: the marked nodes are in collapsed folders — expand them, or Esc clears the marks"),
                false => format!("{what} doesn't work on every marked node — {} unmarks one, Esc clears the marks", self.mark_key()),
            };
        }
        None
    }

    /// Drop…: the cursor's object, or the marked objects of one database. One confirmation lists every statement (red on Production)
    /// and they run like the designer's DDL: one transaction on PostgreSQL, one at a time on MySQL, through the read-only check and the
    /// Production log. The statements come from core (the GUI's too), in an order that runs: views before the tables they read
    pub fn drop_objects(&mut self) {
        // Not a routine, nor a Redis key (DROP isn't a Redis command)
        let droppable = |n: &Node| n.is_relation() || matches!(&n.kind, NodeKind::Object(k) if k == "sequence");
        let Some(ns) = self.tree_targets("Drop", droppable) else {
            if self.tree.marked.is_empty() {
                self.status = "Drop: select a table, view or sequence in the explorer".into();
            }
            return;
        };
        let target = sql::target_id(&ns[0].conn, ns[0].db.as_deref());
        if ns.iter().any(|n| sql::target_id(&n.conn, n.db.as_deref()) != target) {
            self.status = format!("Drop works on the objects of one database at a time — {} unmarks one, Esc clears the marks", self.mark_key());
            return;
        }
        let objects: Vec<DropTarget> = ns
            .iter()
            .map(|n| DropTarget {
                kind: match &n.kind {
                    NodeKind::Object(k) => k.clone(),
                    _ => unreachable!("droppable"),
                },
                schema: n.schema.clone().unwrap_or_default(),
                name: n.name.clone().unwrap_or_default(),
            })
            .collect();
        let done = if ns.len() == 1 { format!("Dropped {}", ns[0].label) } else { format!("Dropped {} objects", ns.len()) };
        let (st, id, conn, db) = (self.state.clone(), target.clone(), ns[0].conn.clone(), ns[0].db.clone());
        // The database says which objects depend on which (the order the statements run in)
        self.spawn(async move { st.drop_ddl(id, objects).await }, move |a, r| match r {
            Ok(stmts) => {
                let p = a.ddl_confirm(target, conn, db, stmts, done);
                a.open_after_notices(p);
            }
            Err(e) => a.status = e.to_string(),
        });
    }
}
