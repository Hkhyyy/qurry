//! Each format and option on the same made-up rows: a varchar phone and zip with leading zeros, an integer, a date, a NULL and text
//! with a separator, a quote and a line break; Excel read back with calamine
use super::*;
use calamine::{Data, Reader};
use serde_json::json;

fn cols() -> Vec<ColumnInfo> {
    [("id", "INT4"), ("name", "VARCHAR"), ("phone", "VARCHAR"), ("zip", "VARCHAR"), ("joined_on", "DATE"), ("memo", "TEXT")]
        .iter()
        .map(|(n, t)| ColumnInfo { name: n.to_string(), type_name: t.to_string() })
        .collect()
}
fn rows() -> Vec<Vec<Value>> {
    vec![
        vec![json!(1), json!("김민준"), json!("01012341234"), json!("01234"), json!("2024-03-15"), Value::Null],
        vec![json!(2), json!("이서연"), json!("01098765432"), json!("06236"), json!("2023-11-02"), json!("VIP, \"gate\"\ncode")],
    ]
}
fn opts(f: Format) -> ExportOptions {
    ExportOptions::for_format(f)
}
fn text(f: Format, o: ExportOptions) -> String {
    preview(f, &o, DbKind::Postgres, &cols(), &rows()).text.unwrap()
}

#[test]
fn csv_keeps_text_as_written_and_quotes_what_needs_it() {
    assert_eq!(
        text(Format::Csv, opts(Format::Csv)),
        "id,name,phone,zip,joined_on,memo\n1,김민준,01012341234,01234,2024-03-15,\n2,이서연,01098765432,06236,2023-11-02,\"VIP, \"\"gate\"\"\ncode\"\n"
    );
}

#[test]
fn csv_leading_zeros_for_excel() {
    let o = ExportOptions { leading_zeros: true, ..opts(Format::Csv) };
    let t = text(Format::Csv, o);
    assert!(t.contains("1,김민준,=\"01012341234\",=\"01234\",2024-03-15,\n"), "{t}");
    // Not a number or text that only starts with a 0: 0, 0.5, 0a
    assert!(leading_zero("007") && !leading_zero("0") && !leading_zero("0.5") && !leading_zero("0a") && !leading_zero("12"));
}

#[test]
fn csv_separator_quote_eol_header_null_text() {
    let o = ExportOptions { separator: ";".into(), quote: Quote::Always, eol: Eol::Crlf, header: false, null_text: "NULL".into(), ..opts(Format::Csv) };
    let t = text(Format::Csv, o);
    assert_eq!(t.split('\n').next().unwrap(), "1;\"김민준\";\"01012341234\";\"01234\";\"2024-03-15\";NULL\r");
    assert!(t.ends_with("code\"\r\n") && !t.contains("id;"), "{t}");
    // A value holding the separator is quoted only when needed
    let o = ExportOptions { separator: "|".into(), ..opts(Format::Csv) };
    assert!(text(Format::Csv, o).contains("|\"VIP, \"\"gate\"\"\ncode\""));
}

#[test]
fn tsv_uses_tabs_and_its_own_options() {
    let t = text(Format::Tsv, ExportOptions { separator: ";".into(), ..opts(Format::Tsv) });
    assert!(t.starts_with("id\tname\tphone\tzip\tjoined_on\tmemo\n1\t김민준\t01012341234\t01234\t2024-03-15\t\n"), "{t}");
    let t = text(Format::Tsv, ExportOptions { leading_zeros: true, ..opts(Format::Tsv) });
    assert!(t.contains("\t=\"01012341234\"\t=\"01234\"\t"), "{t}");
    assert!(!opts(Format::Tsv).bom && opts(Format::Csv).bom, "a CSV file has a BOM by default, as before; TSV not");
}

#[test]
fn json_pretty_and_one_line_keep_column_order() {
    // One object per line by default, as JSON was written before the options; pretty on request
    assert!(!opts(Format::Json).pretty);
    let t = text(Format::Json, ExportOptions { pretty: true, ..opts(Format::Json) });
    assert!(t.starts_with("[\n  {\n    \"id\": 1,\n    \"name\": \"김민준\",\n    \"phone\": \"01012341234\",\n    \"zip\": \"01234\","), "{t}");
    assert!(t.contains("\"memo\": null\n  },\n  {"), "{t}");
    let t = text(Format::Json, ExportOptions { pretty: false, ..opts(Format::Json) });
    assert!(t.starts_with("[\n  {\"id\":1,\"name\":\"김민준\",\"phone\":\"01012341234\",\"zip\":\"01234\""), "{t}");
    let v: Value = serde_json::from_str(&t).unwrap();
    assert_eq!(v[0]["zip"], json!("01234"));
    assert_eq!(serde_json::from_str::<Value>(&text(Format::Json, opts(Format::Json))).unwrap(), v);
}

#[test]
fn sql_insert_one_per_row_and_multi_row() {
    let o = opts(Format::Sql).for_source(DbKind::Postgres, Some(&("shop".into(), "customer".into())), "customer");
    let t = text(Format::Sql, o.clone());
    assert!(t.starts_with("INSERT INTO shop.customer (id, name, phone, zip, joined_on, memo) VALUES (1, '김민준', '01012341234', '01234', '2024-03-15', NULL);\n"), "{t}");
    let t = text(Format::Sql, ExportOptions { multi_row: true, ..o });
    assert_eq!(t.matches("INSERT INTO").count(), 1);
    assert!(t.contains("VALUES\n  (1, '김민준'") && t.contains("NULL),\n  (2, ") && t.ends_with("code');\n"), "{t}");
    // A table typed in the options is used as written
    let t = text(Format::Sql, ExportOptions { table: "app_db.people".into(), ..opts(Format::Sql) });
    assert!(t.starts_with("INSERT INTO app_db.people ("), "{t}");
}

#[test]
fn multi_row_insert_closes_every_thousand_rows() {
    let mut e = Encoder::new(Format::Sql, DbKind::Postgres, "t").with_options(ExportOptions { multi_row: true, ..opts(Format::Sql) });
    let mut s = e.header(&["n".into()]);
    for i in 0..(MULTI_ROW_MAX + 1) {
        s += &e.row(&[json!(i)]);
    }
    s += &e.footer();
    assert_eq!(s.matches("INSERT INTO t (n) VALUES").count(), 2);
    assert_eq!(s.matches(";\n").count(), 2);
    assert!(s.ends_with("INSERT INTO t (n) VALUES\n  (1000);\n"), "{}", &s[s.len() - 60..]);
}

#[test]
fn markdown_null_text() {
    let t = text(Format::Markdown, ExportOptions { null_text: "NULL".into(), ..opts(Format::Markdown) });
    assert!(t.contains("| 1 | 김민준 | 01012341234 | 01234 | 2024-03-15 | NULL |"), "{t}");
}

async fn export_to(format: Format, options: ExportOptions, dest: Dest, limit: Option<u32>, rows: &[Vec<Value>]) -> Exported {
    let spec = ExportSpec { format, options, dest: dest.clone(), table: Some(("shop".into(), "customer".into())), name: "customer".into() };
    let mut out = Exporter::create(spec.encoder(DbKind::Postgres), &dest, Job::new()).await.unwrap();
    if let (Some(n), Out::Xlsx(x)) = (limit, &mut out.out) {
        x.limit = n;
    }
    out.header(&cols()).await.unwrap();
    for r in rows {
        out.row(r).await.unwrap();
    }
    out.finish().await.unwrap()
}

#[tokio::test]
async fn bom_only_in_a_file_and_when_on() {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join("c.csv");
    export_to(Format::Csv, opts(Format::Csv), Dest::File(p.clone()), None, &rows()).await;
    assert!(std::fs::read(&p).unwrap().starts_with(&[0xEF, 0xBB, 0xBF, b'i', b'd']));
    export_to(Format::Csv, ExportOptions { bom: false, ..opts(Format::Csv) }, Dest::File(p.clone()), None, &rows()).await;
    assert!(std::fs::read(&p).unwrap().starts_with(b"id,"));
    let tsv = dir.path().join("t.tsv");
    export_to(Format::Tsv, ExportOptions { bom: true, ..opts(Format::Tsv) }, Dest::File(tsv.clone()), None, &rows()).await;
    assert!(std::fs::read(&tsv).unwrap().starts_with(&[0xEF, 0xBB, 0xBF, b'i', b'd', b'\t']));
    let clip = export_to(Format::Csv, opts(Format::Csv), Dest::Clipboard, None, &rows()).await;
    assert!(clip.text.unwrap().starts_with("id,"), "no BOM on the clipboard");
}

fn sheets(p: &std::path::Path) -> Vec<(String, calamine::Range<Data>)> {
    let mut wb = calamine::open_workbook_auto(p).unwrap();
    wb.sheet_names().into_iter().map(|n| (n.clone(), wb.worksheet_range(&n).unwrap())).collect()
}

#[tokio::test]
async fn xlsx_cells_are_typed_and_zeros_stay() {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join("c.xlsx");
    let r = export_to(Format::Xlsx, opts(Format::Xlsx), Dest::File(p.clone()), None, &rows()).await;
    assert_eq!(r.rows, 2);
    let s = sheets(&p);
    assert_eq!(s.len(), 1);
    let (name, range) = &s[0];
    assert_eq!(name, "customer");
    assert_eq!(range.get((0, 2)), Some(&Data::String("phone".into())));
    assert_eq!(range.get((1, 0)), Some(&Data::Float(1.0)));
    assert_eq!(range.get((1, 1)), Some(&Data::String("김민준".into())));
    assert_eq!(range.get((1, 2)), Some(&Data::String("01012341234".into())));
    assert_eq!(range.get((1, 3)), Some(&Data::String("01234".into())));
    match range.get((1, 4)) {
        // Excel's serial day of 2024-03-15
        Some(Data::DateTime(d)) => assert_eq!(d.as_f64(), 45366.0),
        other => panic!("date cell: {other:?}"),
    }
    assert!(matches!(range.get((1, 5)), None | Some(Data::Empty)), "NULL is an empty cell");
    assert_eq!(range.get((2, 5)), Some(&Data::String("VIP, \"gate\"\ncode".into())));
}

#[tokio::test]
async fn xlsx_without_header_and_its_sheet_name() {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join("c.xlsx");
    export_to(Format::Xlsx, ExportOptions { header: false, sheet: "people".into(), ..opts(Format::Xlsx) }, Dest::File(p.clone()), None, &rows()).await;
    let s = sheets(&p);
    assert_eq!(s[0].0, "people");
    assert_eq!(s[0].1.get((0, 0)), Some(&Data::Float(1.0)));
}

#[tokio::test]
async fn xlsx_goes_on_the_next_sheet_past_the_limit() {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join("c.xlsx");
    let many: Vec<Vec<Value>> = (0..5).map(|i| vec![json!(i), json!("n"), json!("010"), json!("01234"), json!("2024-03-15"), Value::Null]).collect();
    // 3 rows a sheet: the header and 2 rows each, so 5 rows make 3 sheets
    export_to(Format::Xlsx, opts(Format::Xlsx), Dest::File(p.clone()), Some(3), &many).await;
    let s = sheets(&p);
    assert_eq!(s.iter().map(|(n, _)| n.as_str()).collect::<Vec<_>>(), ["customer", "customer (2)", "customer (3)"]);
    assert_eq!(s[1].1.get((0, 0)), Some(&Data::String("id".into())), "each sheet has the header");
    assert_eq!(s[1].1.get((1, 0)), Some(&Data::Float(2.0)));
    assert_eq!(s[2].1.height(), 2);
}

#[tokio::test]
async fn xlsx_is_a_file_only() {
    let spec = ExportSpec { format: Format::Xlsx, options: opts(Format::Xlsx), dest: Dest::Clipboard, table: None, name: "r".into() };
    let e = Exporter::create(spec.encoder(DbKind::Postgres), &Dest::Clipboard, Job::new()).await.err().unwrap();
    assert!(e.to_string().contains("Excel goes to a file"), "{e}");
}

#[test]
fn xlsx_preview_cells_say_their_type() {
    let p = preview(Format::Xlsx, &opts(Format::Xlsx), DbKind::Postgres, &cols(), &rows()).sheet.unwrap();
    assert_eq!(p[0][2], SheetCell { text: "phone".into(), kind: "header" });
    let kinds: Vec<&str> = p[1].iter().map(|c| c.kind).collect();
    assert_eq!(kinds, ["number", "text", "text", "text", "date", "empty"]);
    assert_eq!(p[1][2].text, "01012341234");
}

#[test]
fn prefs_keep_each_format_and_drop_source_names() {
    let dir = tempfile::tempdir().unwrap();
    let store = crate::store::Store::new(dir.path().join("cfg"));
    let first = store.export_prefs();
    assert_eq!((first.format, first.open_after, first.formats.len()), (Format::Csv, true, Format::ALL.len()));
    let mut p = ExportPrefs { format: Format::Xlsx, clipboard: false, open_after: false, ..Default::default() };
    p.formats.insert(Format::Csv, ExportOptions { leading_zeros: true, table: "x".into(), ..opts(Format::Csv) });
    p.formats.insert(Format::Xlsx, ExportOptions { sheet: "people".into(), header: false, ..opts(Format::Xlsx) });
    store.set_export_prefs(&p).unwrap();
    let back = store.export_prefs();
    assert_eq!(back.format, Format::Xlsx);
    assert!(back.options(Format::Csv).leading_zeros && back.options(Format::Csv).table.is_empty());
    assert!(!back.options(Format::Xlsx).header && back.options(Format::Xlsx).sheet.is_empty());
    assert_eq!(back.options(Format::Json), opts(Format::Json), "a format never saved has its defaults");
}

/// Against a real server: all rows of a 2000-row query run again to the end (CSV with leading zeros, Excel typed by the server's
/// column types), then the loaded rows of a 500-row read and a selection of them, written without running anything
async fn all_loaded_selection(st: &crate::app::AppState, id: &str, dir: &std::path::Path) {
    let sql = |q: &str| st.run_query(id.into(), q.into(), None, None);
    let q = "select id, phone, zip, joined_on from ex_customer order by id";
    let file = |name: &str| dir.join(name);
    let all = |f: Format, options: ExportOptions, p: std::path::PathBuf| {
        let spec = ExportSpec { format: f, options, dest: Dest::File(p), table: None, name: "ex_customer".into() };
        st.export(id.into(), q.into(), spec, format!("all-{f:?}"))
    };
    assert_eq!(all(Format::Csv, ExportOptions { leading_zeros: true, ..opts(Format::Csv) }, file("all.csv")).await.unwrap().rows, 2000);
    let csv = std::fs::read_to_string(file("all.csv")).unwrap();
    assert_eq!(csv.lines().count(), 2001);
    assert_eq!(csv.lines().nth(1).unwrap(), "1,=\"01000000001\",=\"00001\",2024-03-15");
    assert_eq!(all(Format::Xlsx, opts(Format::Xlsx), file("all.xlsx")).await.unwrap().rows, 2000);
    let s = sheets(&file("all.xlsx"));
    let r = &s[0].1;
    assert_eq!((r.height(), s[0].0.as_str()), (2001, "ex_customer"));
    assert_eq!(r.get((1, 0)), Some(&Data::Float(1.0)));
    assert_eq!(r.get((1, 1)), Some(&Data::String("01000000001".into())));
    assert_eq!(r.get((2000, 2)), Some(&Data::String("02000".into())));
    assert!(matches!(r.get((1, 3)), Some(Data::DateTime(d)) if d.as_f64() == 45366.0), "{:?}", r.get((1, 3)));

    // Loaded: the 500 rows a grid holds; a selection: rows 2-3 × phone, zip
    let loaded = sql(&format!("{q} limit 500")).await.unwrap();
    let spec = |f: Format, dest: Dest| ExportSpec { format: f, options: opts(f), dest, table: None, name: "ex_customer".into() };
    let r = st.export_rows(id, &loaded.columns, &loaded.rows, &[], spec(Format::Tsv, Dest::Clipboard), "loaded".into()).await.unwrap();
    assert_eq!((r.rows, r.text.unwrap().lines().count()), (500, 501));
    let cols: Vec<ColumnInfo> = loaded.columns[1..3].to_vec();
    let rows: Vec<Vec<Value>> = loaded.rows[1..3].iter().map(|r| r[1..3].to_vec()).collect();
    let r = st.export_rows(id, &cols, &rows, &[], spec(Format::Csv, Dest::Clipboard), "sel".into()).await.unwrap();
    assert_eq!(r.text.unwrap(), "phone,zip\n01000000002,00002\n01000000003,00003\n");
    st.export_rows(id, &cols, &rows, &[], spec(Format::Xlsx, Dest::File(file("sel.xlsx"))), "selx".into()).await.unwrap();
    assert_eq!(sheets(&file("sel.xlsx"))[0].1.get((1, 1)), Some(&Data::String("00002".into())));
    let _ = sql("drop table ex_customer").await;
    let _ = std::fs::remove_dir_all(dir);
}

/// PostgreSQL. Runs only when QURRY_TEST_PG=host:port:user:db
#[tokio::test]
#[ignore]
async fn pg_export_all_loaded_and_selection() {
    let Some(crate::testenv::Server { mut cfg, password }) = crate::testenv::pg() else { return };
    cfg.id = "p".into();
    let dir = std::env::temp_dir().join(format!("qurry-export-{}", uuid::Uuid::new_v4()));
    let st = crate::open_state(Some(dir.clone())).unwrap();
    st.save_connection(cfg, password, None).await.unwrap();
    let sql = |q: &str| st.run_query("p".into(), q.into(), None, None);
    let _ = sql("drop table if exists ex_customer").await;
    sql("create table ex_customer (id int primary key, phone varchar(20), zip varchar(10), joined_on date)").await.unwrap();
    sql("insert into ex_customer select g, '010' || lpad(g::text, 8, '0'), lpad(g::text, 5, '0'), date '2024-03-15' from generate_series(1, 2000) g").await.unwrap();
    all_loaded_selection(&st, "p", &dir).await;
}

/// MySQL (5.7 too: no WITH RECURSIVE). Runs only when QURRY_TEST_MY=host:port:user:password:db
#[tokio::test]
#[ignore]
async fn mysql_export_all_loaded_and_selection() {
    let Some(crate::testenv::Server { mut cfg, password }) = crate::testenv::my() else { return };
    cfg.id = "m".into();
    let dir = std::env::temp_dir().join(format!("qurry-export-{}", uuid::Uuid::new_v4()));
    let st = crate::open_state(Some(dir.clone())).unwrap();
    st.save_connection(cfg, password, None).await.unwrap();
    let sql = |q: &str| st.run_query("m".into(), q.into(), None, None);
    let _ = sql("drop table if exists ex_customer").await;
    sql("create table ex_customer (id int primary key, phone varchar(20), zip varchar(10), joined_on date)").await.unwrap();
    let digits = "(select 0 d union all select 1 union all select 2 union all select 3 union all select 4 union all select 5 union all select 6 union all select 7 union all select 8 union all select 9)";
    sql(&format!("insert into ex_customer select n, concat('010', lpad(n, 8, '0')), lpad(n, 5, '0'), '2024-03-15' from (select a.d + b.d * 10 + c.d * 100 + e.d * 1000 + 1 n from {digits} a, {digits} b, {digits} c, {digits} e) t where n <= 2000")).await.unwrap();
    all_loaded_selection(&st, "m", &dir).await;
}

#[test]
fn file_paths_in_the_remembered_folder() {
    let p = ExportPrefs::default();
    assert_eq!(p.file("customer", Format::Xlsx), "~/Downloads/customer.xlsx");
    let home = dirs::home_dir().unwrap();
    assert_eq!(expand_path("~/Downloads/a.csv"), home.join("Downloads/a.csv"));
    assert_eq!(expand_path("/tmp/a.csv"), std::path::PathBuf::from("/tmp/a.csv"));
    assert_eq!(dir_of(&home.join("Documents/x.csv").to_string_lossy()).as_deref(), Some("~/Documents"));
    assert_eq!(dir_of("~/Desktop/x.csv").as_deref(), Some("~/Desktop"));
    assert_eq!(dir_of("/tmp/x.csv").as_deref(), Some("/tmp"));
    assert_eq!(dir_of("report.csv"), None, "no folder: the last one stays");
}

#[test]
fn leading_zeros_also_keeps_formulas_text() {
    let cols: Vec<ColumnInfo> = vec!["memo".into()];
    let rows = vec![vec![json!("=1+1")], vec![json!("+82 10")], vec![json!("-3")], vec![json!("@sum")], vec![json!("\tx")], vec![json!("a=b")]];
    let o = ExportOptions { leading_zeros: true, header: false, ..opts(Format::Csv) };
    let t = preview(Format::Csv, &o, DbKind::Postgres, &cols, &rows).text.unwrap();
    assert_eq!(t, "'=1+1\n'+82 10\n'-3\n'@sum\n'\tx\na=b\n");
    // Off: as they are
    let t = preview(Format::Csv, &ExportOptions { header: false, ..opts(Format::Csv) }, DbKind::Postgres, &cols, &rows[..1]).text.unwrap();
    assert_eq!(t, "=1+1\n");
}

#[test]
fn json_keys_of_repeated_columns_are_suffixed() {
    let cols: Vec<ColumnInfo> = vec!["id".into(), "id".into(), "id".into(), "id_2".into()];
    let t = preview(Format::Json, &ExportOptions { pretty: false, ..opts(Format::Json) }, DbKind::Postgres, &cols, &[vec![json!(1), json!(2), json!(3), json!(4)]]).text.unwrap();
    assert!(t.contains(r#"{"id":1,"id_2":2,"id_3":3,"id_2_2":4}"#), "{t}");
    let v: Value = serde_json::from_str(&t).unwrap();
    assert_eq!(v[0].as_object().unwrap().len(), 4);
}

#[test]
fn binary_values_are_written_as_binary() {
    let col = |n: &str, t: &str| ColumnInfo { name: n.into(), type_name: t.into() };
    let row = vec![vec![json!("0x00FF275C"), json!("0x"), json!("0x00FF")]];
    let pg = preview(Format::Sql, &opts(Format::Sql), DbKind::Postgres, &[col("b", "BYTEA"), col("e", "BYTEA"), col("t", "TEXT")], &row).text.unwrap();
    assert!(pg.contains(r"VALUES ('\x00ff275c'::bytea, '\x'::bytea, '0x00FF');"), "{pg}");
    let my = preview(Format::Sql, &opts(Format::Sql), DbKind::Mysql, &[col("b", "BLOB"), col("e", "VARBINARY"), col("t", "BINARY")], &row).text.unwrap();
    assert!(my.contains("VALUES (0x00FF275C, '', 0x00FF);"), "{my}");
}

#[test]
fn only_a_full_path_with_the_format_extension_and_not_a_link() {
    let home = dirs::home_dir().unwrap();
    assert_eq!(checked_path("~/Downloads/a.csv", Format::Csv).unwrap(), home.join("Downloads/a.csv"));
    assert_eq!(checked_path("/tmp/a", Format::Xlsx).unwrap(), std::path::PathBuf::from("/tmp/a.xlsx"));
    assert_eq!(checked_path("/tmp/.zshrc", Format::Csv).unwrap(), std::path::PathBuf::from("/tmp/.zshrc.csv"), "a dotfile gets the extension");
    assert_eq!(checked_path("/tmp/a.CSV", Format::Csv).unwrap(), std::path::PathBuf::from("/tmp/a.CSV"));
    assert_eq!(checked_path("/tmp/a.plist", Format::Json).unwrap(), std::path::PathBuf::from("/tmp/a.plist.json"));
    for p in ["report.csv", "./a.csv", "../a.csv", "~a.csv", ""] {
        assert_eq!(checked_path(p, Format::Csv).unwrap_err().to_string(), "Type a full path or ~/…", "{p}");
    }
    assert!(checked_path("/tmp/", Format::Csv).is_err());
    let dir = tempfile::tempdir().unwrap();
    let link = dir.path().join("l.csv");
    std::os::unix::fs::symlink(dir.path().join("elsewhere.csv"), &link).unwrap();
    assert!(checked_path(&link.to_string_lossy(), Format::Csv).unwrap_err().to_string().contains("is a link"));
}

#[tokio::test]
async fn a_failed_export_leaves_the_file_that_was_there() {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join("c.csv");
    std::fs::write(&p, "kept").unwrap();
    let spec = ExportSpec::new(Format::Csv, Dest::File(p.clone()), None);
    let job = Job::new();
    let mut out = Exporter::create(spec.encoder(DbKind::Postgres), &spec.dest, job.clone()).await.unwrap();
    out.header(&cols()).await.unwrap();
    assert!(partial(&p).exists() && std::fs::read_to_string(&p).unwrap() == "kept", "written beside it");
    job.cancel();
    assert!(out.row(&rows()[0]).await.is_err());
    drop(out);
    assert_eq!(std::fs::read_to_string(&p).unwrap(), "kept");
    // A finished one replaces it, and no partial file stays
    export_to(Format::Csv, opts(Format::Csv), Dest::File(p.clone()), None, &rows()).await;
    assert!(std::fs::read_to_string(&p).unwrap().contains("01012341234") && !partial(&p).exists());
}

#[tokio::test]
async fn xlsx_a_time_excel_cant_take_is_text() {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join("t.xlsx");
    let col = ColumnInfo { name: "at".into(), type_name: "TIMESTAMP".into() };
    let spec = ExportSpec::new(Format::Xlsx, Dest::File(p.clone()), None);
    let mut out = Exporter::create(spec.encoder(DbKind::Postgres), &spec.dest, Job::new()).await.unwrap();
    out.header(std::slice::from_ref(&col)).await.unwrap();
    out.row(&[json!("2024-03-15 25:61:00")]).await.unwrap();
    out.row(&[json!("2024-03-15 12:00:00")]).await.unwrap();
    out.finish().await.unwrap();
    let r = &sheets(&p)[0].1;
    assert_eq!(r.get((1, 0)), Some(&Data::String("2024-03-15 25:61:00".into())));
    assert!(matches!(r.get((2, 0)), Some(Data::DateTime(_))));
}

/// All rows runs the statement again: a change (here a DELETE … RETURNING the Production confirm let through) is refused before
/// anything connects
#[tokio::test]
async fn all_rows_never_runs_a_change_again() {
    let dir = tempfile::tempdir().unwrap();
    let st = crate::open_state(Some(dir.path().join("cfg"))).unwrap();
    let cfg = serde_json::from_value(json!({ "id": "p", "name": "app_db", "kind": "postgres", "host": "127.0.0.1", "port": 1, "user": "app", "database": "shop" })).unwrap();
    st.save_connection(cfg, None, None).await.unwrap();
    for sql in ["delete from customer where id = 1 returning *", "update customer set zip = '0' returning *", "select * from customer for update"] {
        let e = st.export("p".into(), sql.into(), ExportSpec::new(Format::Csv, Dest::Clipboard, None), "j".into()).await.err().unwrap();
        assert_eq!(e.to_string(), qurry_shared::guard::RERUN_NOT_READ, "{sql}");
    }
}

/// SQL INSERT of binary values runs back into an equal table (bytes past the grid's 64 too, an empty one, NULL), and All rows of a
/// DELETE … RETURNING runs nothing
async fn binary_round_trip(st: &crate::app::AppState, id: &str, kind: DbKind) {
    let sql = |q: String| st.run_query(id.into(), q, None, None);
    let q = "select id, b from ex_bin order by id";
    let spec = ExportSpec { format: Format::Sql, options: ExportOptions { multi_row: true, ..opts(Format::Sql) }, dest: Dest::Clipboard, table: Some((String::new(), "ex_bin2".into())), name: "ex_bin".into() };
    let text = st.export(id.into(), q.into(), spec, "bin".into()).await.unwrap().text.unwrap();
    assert!(text.matches("INSERT INTO").count() == 1, "{text}");
    sql(text.trim_end().trim_end_matches(';').to_string()).await.unwrap();
    let same = match kind {
        DbKind::Postgres => "select count(*) from ex_bin a join ex_bin2 b on b.id = a.id and b.b is not distinct from a.b",
        _ => "select count(*) from ex_bin a join ex_bin2 b on b.id = a.id and b.b <=> a.b",
    };
    assert_eq!(sql(same.into()).await.unwrap().rows[0][0], json!(4));
    let e = st.export(id.into(), "delete from ex_bin where id = 1".into(), ExportSpec::new(Format::Csv, Dest::Clipboard, None), "del".into()).await.err().unwrap();
    assert_eq!(e.to_string(), qurry_shared::guard::RERUN_NOT_READ);
    assert_eq!(sql("select count(*) from ex_bin".into()).await.unwrap().rows[0][0], json!(4), "nothing was deleted");
    let _ = sql("drop table ex_bin, ex_bin2".into()).await;
}

#[tokio::test]
#[ignore]
async fn pg_binary_round_trip_and_no_rerun_of_a_change() {
    let Some(crate::testenv::Server { mut cfg, password }) = crate::testenv::pg() else { return };
    cfg.id = "p".into();
    let dir = std::env::temp_dir().join(format!("qurry-export-{}", uuid::Uuid::new_v4()));
    let st = crate::open_state(Some(dir.clone())).unwrap();
    st.save_connection(cfg, password, None).await.unwrap();
    let sql = |q: &str| st.run_query("p".into(), q.into(), None, None);
    let _ = sql("drop table if exists ex_bin, ex_bin2").await;
    sql("create table ex_bin (id int primary key, b bytea)").await.unwrap();
    sql("create table ex_bin2 (like ex_bin)").await.unwrap();
    sql("insert into ex_bin values (1, '\\x00ff275c'), (2, ''), (3, null), (4, decode(repeat('ab', 100), 'hex'))").await.unwrap();
    // DELETE … RETURNING: refused before it runs
    let e = st.export("p".into(), "delete from ex_bin returning *".into(), ExportSpec::new(Format::Csv, Dest::Clipboard, None), "d".into()).await.err().unwrap();
    assert_eq!(e.to_string(), qurry_shared::guard::RERUN_NOT_READ);
    binary_round_trip(&st, "p", DbKind::Postgres).await;
    let _ = std::fs::remove_dir_all(dir);
}

/// MySQL (5.7 too)
#[tokio::test]
#[ignore]
async fn mysql_binary_round_trip_and_no_rerun_of_a_change() {
    let Some(crate::testenv::Server { mut cfg, password }) = crate::testenv::my() else { return };
    cfg.id = "m".into();
    let dir = std::env::temp_dir().join(format!("qurry-export-{}", uuid::Uuid::new_v4()));
    let st = crate::open_state(Some(dir.clone())).unwrap();
    st.save_connection(cfg, password, None).await.unwrap();
    let sql = |q: &str| st.run_query("m".into(), q.into(), None, None);
    let _ = sql("drop table if exists ex_bin, ex_bin2").await;
    sql("create table ex_bin (id int primary key, b blob)").await.unwrap();
    sql("create table ex_bin2 like ex_bin").await.unwrap();
    sql("insert into ex_bin values (1, 0x00FF275C), (2, ''), (3, null), (4, unhex(repeat('AB', 100)))").await.unwrap();
    binary_round_trip(&st, "m", DbKind::Mysql).await;
    let _ = std::fs::remove_dir_all(dir);
}

/// Loaded and Selection never write a value the grid holds cut (#243): a cut cell, or a binary value cut at 64 bytes
#[tokio::test]
async fn rows_with_cut_values_are_refused() {
    let dir = tempfile::tempdir().unwrap();
    let st = crate::open_state(Some(dir.path().join("cfg"))).unwrap();
    let cfg = serde_json::from_value(json!({ "id": "p", "name": "app_db", "kind": "postgres", "host": "127.0.0.1", "port": 1, "user": "app", "database": "shop" })).unwrap();
    st.save_connection(cfg, None, None).await.unwrap();
    let spec = || ExportSpec::new(Format::Csv, Dest::Clipboard, None);
    let e = st.export_rows("p", &cols(), &rows(), &[[1, 5]], spec(), "a".into()).await.err().unwrap();
    assert_eq!(e.to_string(), qurry_shared::guard::CUT_NOT_WHOLE);
    let bin = vec![vec![json!(1), json!("x"), json!("0x00FF…"), json!("01234"), json!("2024-03-15"), Value::Null]];
    assert!(st.export_rows("p", &cols(), &bin, &[], spec(), "b".into()).await.is_err());
    assert!(st.export_rows("p", &cols(), &rows(), &[], spec(), "c".into()).await.is_ok());
}

/// A console result as the grid holds it (cut long text, a bytea / BLOB past 64 bytes): Loaded and its selection refused, All rows
/// writes them whole
async fn cut_values(st: &crate::app::AppState, id: &str) {
    let q = "select id, t, b from ex_cut order by id";
    let grid = st.run_query(id.into(), q.into(), None, Some("tab".into())).await.unwrap();
    assert!(!grid.cut.is_empty(), "the 10,000-character text is cut");
    assert!(grid.rows[0][2].as_str().unwrap().ends_with('…'), "the binary value is its start");
    let spec = || ExportSpec::new(Format::Csv, Dest::Clipboard, None);
    let cut: Vec<[usize; 2]> = grid.cut.clone();
    let e = st.export_rows(id, &grid.columns, &grid.rows, &cut, spec(), "l".into()).await.err().unwrap();
    assert_eq!(e.to_string(), qurry_shared::guard::CUT_NOT_WHOLE);
    // A selection of the binary column only: not in `cut`, refused by its value
    let sel: Vec<Vec<Value>> = grid.rows.iter().map(|r| vec![r[2].clone()]).collect();
    assert!(st.export_rows(id, &grid.columns[2..3], &sel, &[], spec(), "s".into()).await.is_err());
    let all = st.export(id.into(), q.into(), spec(), "a".into()).await.unwrap().text.unwrap();
    assert!(all.contains(&"x".repeat(10_000)), "the whole text");
    assert!(all.contains(&format!("0x{}", "AB".repeat(200))), "the whole binary value");
    let _ = st.run_query(id.into(), "drop table ex_cut".into(), None, None).await;
}

#[tokio::test]
#[ignore]
async fn pg_cut_values_only_all_rows() {
    let Some(crate::testenv::Server { mut cfg, password }) = crate::testenv::pg() else { return };
    cfg.id = "p".into();
    let dir = std::env::temp_dir().join(format!("qurry-export-{}", uuid::Uuid::new_v4()));
    let mut st = crate::open_state(Some(dir.clone())).unwrap();
    st.cut_grids = true;
    st.save_connection(cfg, password, None).await.unwrap();
    let sql = |q: &str| st.run_query("p".into(), q.into(), None, None);
    let _ = sql("drop table if exists ex_cut").await;
    sql("create table ex_cut (id int primary key, t text, b bytea)").await.unwrap();
    sql("insert into ex_cut values (1, repeat('x', 10000), decode(repeat('ab', 200), 'hex'))").await.unwrap();
    cut_values(&st, "p").await;
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
#[ignore]
async fn mysql_cut_values_only_all_rows() {
    let Some(crate::testenv::Server { mut cfg, password }) = crate::testenv::my() else { return };
    cfg.id = "m".into();
    let dir = std::env::temp_dir().join(format!("qurry-export-{}", uuid::Uuid::new_v4()));
    let mut st = crate::open_state(Some(dir.clone())).unwrap();
    st.cut_grids = true;
    st.save_connection(cfg, password, None).await.unwrap();
    let sql = |q: &str| st.run_query("m".into(), q.into(), None, None);
    let _ = sql("drop table if exists ex_cut").await;
    sql("create table ex_cut (id int primary key, t mediumtext, b blob)").await.unwrap();
    sql("insert into ex_cut values (1, repeat('x', 10000), unhex(repeat('AB', 200)))").await.unwrap();
    cut_values(&st, "m").await;
    let _ = std::fs::remove_dir_all(dir);
}
