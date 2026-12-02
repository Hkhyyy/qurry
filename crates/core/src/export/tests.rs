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
    let t = text(Format::Json, opts(Format::Json));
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
    let r = st.export_rows(id, &loaded.columns, &loaded.rows, spec(Format::Tsv, Dest::Clipboard), "loaded".into()).await.unwrap();
    assert_eq!((r.rows, r.text.unwrap().lines().count()), (500, 501));
    let cols: Vec<ColumnInfo> = loaded.columns[1..3].to_vec();
    let rows: Vec<Vec<Value>> = loaded.rows[1..3].iter().map(|r| r[1..3].to_vec()).collect();
    let r = st.export_rows(id, &cols, &rows, spec(Format::Csv, Dest::Clipboard), "sel".into()).await.unwrap();
    assert_eq!(r.text.unwrap(), "phone,zip\n01000000002,00002\n01000000003,00003\n");
    st.export_rows(id, &cols, &rows, spec(Format::Xlsx, Dest::File(file("sel.xlsx"))), "selx".into()).await.unwrap();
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
    assert_eq!(dir_of(&home.join("Documents/x.csv").to_string_lossy()), "~/Documents");
    assert_eq!(dir_of("~/Desktop/x.csv"), "~/Desktop");
    assert_eq!(dir_of("/tmp/x.csv"), "/tmp");
}
