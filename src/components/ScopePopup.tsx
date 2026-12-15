import { useEffect, useRef, useState } from "react";
import { ConnectionView, isSystemDb, Scope, SCOPE_ALL, SCOPE_DEFAULT, SchemaInfo } from "../lib/api";
import type { Load } from "./SchemaTree";
import { toggleScoped } from "../lib/scopeToggle";
import { Badge, Checkbox, Hint, IconButton, Spacer, Text, Toolbar, TreeRow } from "../ui";
import { ErrorText } from "./ErrorText";

/**
 * DataGrip's schema selection popup (opens when clicking the "N of M" badge on a Data Source / DB node).
 * Enter or outside click = apply, Esc = cancel.
 */
interface Props {
  conn: ConnectionView;
  dbs: string[];
  /** Each database's schemas as the explorer keeps them; onRead reads one again (and its badge with it) */
  schemas: Record<string, Load<SchemaInfo[]>>;
  onRead: (db: string) => void;
  defaultDb: string;
  /** If opened from a DB node badge, start with that DB expanded */
  focusDb?: string;
  x: number;
  y: number;
  onApply: (scope: Scope) => void;
  onClose: () => void;
}

const SYSTEM = ["information_schema", "pg_catalog"];

export function ScopePopup({ conn, dbs, schemas, onRead, defaultDb, focusDb, x, y, onApply, onClose }: Props) {
  const [scope, setScope] = useState<Scope>(() => ({
    databases: conn.scope?.databases?.length ? conn.scope.databases : [SCOPE_ALL],
    schemas: { ...(conn.scope?.schemas ?? {}) },
  }));
  const [open, setOpen] = useState<Set<string>>(new Set(focusDb ? [focusDb] : []));
  const ref = useRef<HTMLDivElement>(null);
  const scopeRef = useRef(scope);
  scopeRef.current = scope;

  // A database expanded here lists its current schemas: read once per popup, or again with Refresh
  const read = useRef(new Set<string>());
  const load = (db: string, force = false) => {
    if (read.current.has(db) && !force) return;
    read.current.add(db);
    onRead(db);
  };

  useEffect(() => {
    if (focusDb) load(focusDb);
    // When saving, "all" is normalized to no filter
    const apply = () => {
      const sc = scopeRef.current;
      const schemas = Object.fromEntries(Object.entries(sc.schemas ?? {}).filter(([, v]) => !(v.length === 1 && v[0] === SCOPE_ALL)));
      const databases = sc.databases && !(sc.databases.length === 1 && sc.databases[0] === SCOPE_ALL) ? sc.databases : null;
      onApply({ databases, schemas });
    };
    const onDown = (e: MouseEvent) => {
      if (ref.current && !ref.current.contains(e.target as Node)) apply();
    };
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Enter") {
        e.preventDefault();
        apply();
      } else if (e.key === "Escape") {
        e.preventDefault();
        onClose();
      }
    };
    // Register on the next tick so the click that opened the popup isn't treated as an "outside click"
    const t = setTimeout(() => {
      window.addEventListener("mousedown", onDown, true);
      window.addEventListener("keydown", onKey, true);
    });
    return () => {
      clearTimeout(t);
      window.removeEventListener("mousedown", onDown, true);
      window.removeEventListener("keydown", onKey, true);
    };
  }, []);

  // ─ DB check state ─
  const dbList = scope.databases ?? [];
  const allDbs = dbList.includes(SCOPE_ALL);
  const defDb = dbList.includes(SCOPE_DEFAULT);
  const dbChecked = (db: string) => allDbs || dbList.includes(db) || (defDb && db === defaultDb);
  const dbImplicit = (db: string) => !dbList.includes(db) && dbChecked(db); // Checked only by the all/default rules
  const setDbs = (next: string[]) => setScope((s) => ({ ...s, databases: next.length ? next : null }));
  // System databases / schemas stay out of the list that replaces All (they'd show up in the tree) unless checked one by one
  const toggleDb = (db: string) => setDbs(toggleScoped(dbList, db, dbs.filter((d) => d === defaultDb || !isSystemDb(conn.kind, d)), defaultDb));

  // ─ Schema check state ─
  // A DB with no schema filter = everything shown → displayed as "All schemas" checked
  const schList = (db: string) => (scope.schemas && db in scope.schemas ? scope.schemas[db] : [SCOPE_ALL]);
  const setSch = (db: string, next: string[]) =>
    setScope((s) => {
      const all = { ...(s.schemas ?? {}) };
      if (next.length) all[db] = next;
      else delete all[db];
      return { ...s, schemas: all };
    });
  const toggleSch = (db: string, name: string) => {
    const sch = schemas[db];
    setSch(db, toggleScoped(schList(db), name, sch?.state === "ok" ? sch.data.filter((s) => !s.isSystem).map((s) => s.name) : [], "public"));
  };
  const schChecked = (db: string, name: string) => {
    const cur = schList(db);
    return cur.includes(SCOPE_ALL) || cur.includes(name) || (cur.includes(SCOPE_DEFAULT) && name === "public");
  };

  const toggleOpen = (db: string) =>
    setOpen((o) => {
      const n = new Set(o);
      if (n.has(db)) n.delete(db);
      else {
        n.add(db);
        load(db);
      }
      return n;
    });

  const left = Math.min(x, window.innerWidth - 320);
  const top = Math.min(y, window.innerHeight - 200);

  return (
    <div className="scope-popup" ref={ref} style={{ left, top, maxHeight: window.innerHeight - top - 12 }}>
      <Toolbar className="sp-toolbar">
        <Spacer />
        <IconButton title="Refresh" onClick={() => [...open].forEach((db) => load(db, true))}>⟳</IconButton>
        <IconButton title="Expand All" onClick={() => { setOpen(new Set(dbs)); dbs.forEach((db) => load(db)); }}>⌄</IconButton>
        <IconButton title="Collapse All" onClick={() => setOpen(new Set())}>⌃</IconButton>
        <IconButton title="Close (Esc)" onClick={onClose}>—</IconButton>
      </Toolbar>
      <div className="sp-list" role="tree">
        <TreeRow depth={0} leaf leading={<Checkbox checked={allDbs} onChange={() => toggleDb(SCOPE_ALL)} />} label="All databases" />
        <TreeRow depth={0} leaf leading={<Checkbox checked={defDb} onChange={() => toggleDb(SCOPE_DEFAULT)} />} label="Default database" sub={`(${defaultDb})`} />
        {dbs.map((db) => {
          const sch = schemas[db];
          const isOpen = open.has(db);
          const checked = dbChecked(db);
          const cur = schList(db);
          return (
            <div key={db}>
              <TreeRow
                depth={0}
                open={isOpen}
                selected={focusDb === db}
                leading={<Checkbox checked={checked} indeterminate={dbImplicit(db)} onChange={() => toggleDb(db)} />}
                label={checked ? <b>{db}</b> : db}
                sub={db === defaultDb ? "(Default database)" : undefined}
                onToggle={() => toggleOpen(db)}
              />
              {isOpen && (
                <>
                  {(!sch || sch.state === "loading") && <TreeRow depth={1} leaf label={<Text tone="muted">Loading…</Text>} />}
                  {sch?.state === "error" && <ErrorText error={sch.msg} />}
                  {sch?.state === "ok" && (
                    <>
                      <TreeRow depth={1} leaf leading={<Checkbox checked={cur.includes(SCOPE_ALL)} onChange={() => toggleSch(db, SCOPE_ALL)} />} label="All schemas" />
                      <TreeRow depth={1} leaf leading={<Checkbox checked={cur.includes(SCOPE_DEFAULT)} onChange={() => toggleSch(db, SCOPE_DEFAULT)} />} label="Default schema" sub="(public)" />
                      {[...sch.data]
                        .sort((a, b) => Number(!SYSTEM.includes(a.name)) - Number(!SYSTEM.includes(b.name)) || a.name.localeCompare(b.name))
                        .map((s) => (
                          <TreeRow
                            key={s.name}
                            depth={1}
                            leaf
                            leading={<Checkbox checked={schChecked(db, s.name)} onChange={() => toggleSch(db, s.name)} />}
                            label={s.name}
                            badge={s.isSystem ? <Badge tone="warn" title="System schema">⚡</Badge> : undefined}
                            sub={s.name === "public" ? "(Default schema)" : undefined}
                          />
                        ))}
                    </>
                  )}
                </>
              )}
            </div>
          );
        })}
      </div>
      <Hint className="sp-footer">Press Enter or click outside the list to apply</Hint>
    </div>
  );
}
