//! SQL Server against a real server, opted into with `PURICAT_TEST_SQLSERVER=user@host:port`
//! and its password in `PURICAT_TEST_SQLSERVER_PASSWORD`. Each test makes a scratch database
//! `puricat_it_…` and drops it at the end. Never point it at a server that holds real data.
//!
//! Connecting in each TLS mode, browsing, the text of every common type, paging, the whole
//! value of a cell, counting and cancelling a count, filtering rows, what this version
//! refuses, and the errors a user sees.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use puricat_core::db::write::CellValue;
use puricat_core::db::{ObjectKind, PageRequest, Session, TableRef};
use puricat_core::model::{ConnectionProfile, Engine, TlsMode};
use puricat_core::Error;
use serde_json::json;
use tiberius::{AuthMethod, Client, Config, EncryptionLevel};
use tokio::net::TcpStream;
use tokio_util::compat::{Compat, TokioAsyncWriteCompatExt};

struct Target {
    profile: ConnectionProfile,
    password: String,
}

fn target() -> Option<Target> {
    let spec = std::env::var("PURICAT_TEST_SQLSERVER").ok()?;
    let (user, rest) = spec.split_once('@')?;
    let (host, port) = rest.rsplit_once(':')?;
    let profile = serde_json::from_value(json!({
        "name": "sql server", "engine": "sqlserver", "host": host,
        "port": port.parse::<u16>().ok()?, "username": user, "tls": "require",
    }))
    .ok()?;
    Some(Target {
        profile,
        password: std::env::var("PURICAT_TEST_SQLSERVER_PASSWORD").unwrap_or_default(),
    })
}

fn scratch_name() -> String {
    format!(
        "puricat_it_{}",
        &uuid::Uuid::new_v4().simple().to_string()[..12]
    )
}

type Admin = Client<Compat<TcpStream>>;

/// A connection of the test's own, outside PuriCat: making and dropping the scratch database.
async fn admin(t: &Target) -> Admin {
    let mut config = Config::new();
    config.host(&t.profile.host);
    config.port(t.profile.port);
    config.authentication(AuthMethod::sql_server(&t.profile.username, &t.password));
    config.encryption(EncryptionLevel::Required);
    config.trust_cert();
    let tcp = TcpStream::connect(config.get_addr()).await.unwrap();
    tcp.set_nodelay(true).unwrap();
    Client::connect(config, tcp.compat_write()).await.unwrap()
}

async fn run(admin: &mut Admin, sql: &str) {
    admin
        .simple_query(sql)
        .await
        .unwrap_or_else(|e| panic!("{e}: {sql}"))
        .into_results()
        .await
        .unwrap_or_else(|e| panic!("{e}: {sql}"));
}

async fn connect(t: &Target, tls: TlsMode) -> puricat_core::Result<Session> {
    let mut profile = t.profile.clone();
    profile.tls = tls;
    Session::connect(&profile.normalized()?, Some(&t.password)).await
}

/// The error of a connect that must fail (a session has no Debug to unwrap_err with).
fn refused(connected: puricat_core::Result<Session>) -> Error {
    match connected {
        Ok(_) => panic!("connected, but should have been refused"),
        Err(e) => e,
    }
}

fn page(offset: u64, limit: u32) -> PageRequest {
    serde_json::from_value(json!({ "offset": offset, "limit": limit })).unwrap()
}

const SETUP: &str = "
CREATE SCHEMA sales;
GO
CREATE TYPE dbo.Phone FROM varchar(20) NOT NULL;
GO
CREATE TABLE sales.orders (
  id int IDENTITY(1,1) PRIMARY KEY,
  note nvarchar(50) NOT NULL DEFAULT (N'ใหม่'),
  made datetime2(3) NULL,
  at datetime NULL,
  small smalldatetime NULL,
  price money NULL,
  ratio float NULL,
  share real NULL,
  amount decimal(12,2) NULL,
  big bigint NULL,
  flag bit NULL,
  uid uniqueidentifier NULL,
  raw varbinary(64) NULL,
  day date NULL,
  clock time(0) NULL,
  offset_at datetimeoffset(0) NULL,
  phone dbo.Phone NULL,
  place geography NULL,
  body nvarchar(max) NULL,
  total AS (price * 2),
  rv rowversion
);
GO
CREATE VIEW sales.v_orders AS SELECT id, note FROM sales.orders;
GO
CREATE TABLE dbo.events (n int NOT NULL, label varchar(10) NULL);
GO
CREATE TABLE dbo.stamps (at datetime NOT NULL, code varchar(10) NOT NULL, memo nvarchar(max) NULL,
  CONSTRAINT pk_stamps PRIMARY KEY (at, code));
GO
INSERT INTO sales.orders (note, made, at, small, price, ratio, share, amount, big, flag, uid, raw,
  day, clock, offset_at, phone, place, body)
VALUES (N'สวัสดี 三', '2026-12-10T21:15:00.123', '2026-12-10T21:15:00.123', '2026-12-10 21:15',
  12.5, 0.1, 0.1, 1234.56, 9007199254740993, 1, '6F9619FF-8B86-D011-B42D-00C04FC964FF',
  0x0A0B0C, '2026-12-10', '21:15:00', '2026-12-10T21:15:00+07:00', '081-234-5678',
  geography::Point(13.75, 100.5, 4326), REPLICATE(CONVERT(nvarchar(max), N'ก'), 1500));
INSERT INTO sales.orders (note) VALUES (N'two');
INSERT INTO dbo.events (n, label)
  SELECT TOP 250 ROW_NUMBER() OVER (ORDER BY (SELECT NULL)), 'e' FROM sys.all_objects a CROSS JOIN sys.all_objects b;
INSERT INTO dbo.stamps VALUES ('2026-12-10T08:00:00.003', 'ก-1', REPLICATE(CONVERT(nvarchar(max), N'ข'), 1200));
GO
-- Messages with emoji: one whose page preview ends inside an emoji (unit 1001 of 1002 is its
-- first half), one that holds half an emoji alone, as old data can, and one that is whole.
CREATE TABLE dbo.chat (id int PRIMARY KEY, said nvarchar(max) NULL);
INSERT INTO dbo.chat VALUES
  (1, REPLICATE(CONVERT(nvarchar(max), N'a'), 1000) + N'🙏b'),
  (2, NCHAR(55357) + N'x'),
  (3, N'ขอบคุณ 🙏');
";

async fn make_scratch(t: &Target) -> String {
    let db = scratch_name();
    let mut a = admin(t).await;
    run(&mut a, &format!("CREATE DATABASE [{db}]")).await;
    run(&mut a, &format!("USE [{db}]")).await;
    for batch in SETUP.split("\nGO\n") {
        run(&mut a, batch).await;
    }
    db
}

async fn drop_scratch(t: &Target, db: &str) {
    let mut a = admin(t).await;
    run(
        &mut a,
        &format!(
            "ALTER DATABASE [{db}] SET SINGLE_USER WITH ROLLBACK IMMEDIATE; DROP DATABASE [{db}]"
        ),
    )
    .await;
}

fn table(db: &str, schema: &str, name: &str) -> TableRef {
    TableRef {
        database: db.into(),
        schema: Some(schema.into()),
        name: name.into(),
    }
}

#[tokio::test]
async fn sql_server_connects_browses_and_reads_rows() {
    let Some(t) = target() else {
        eprintln!("skipped: PURICAT_TEST_SQLSERVER is not set");
        return;
    };
    let db = make_scratch(&t).await;
    let session = connect(&t, TlsMode::Require).await.expect("connects");

    // The server as the status bar shows it.
    let info = session.server_info().await.unwrap();
    assert_eq!(info.engine, Engine::Sqlserver);
    assert!(info.version.starts_with("20"), "{}", info.version);
    assert_eq!(info.tls, Some(true));
    assert!(!info.read_only);
    assert!(info.capabilities.schemas);

    // Databases (the system ones last), schemas and objects.
    let dbs = session.list_databases().await.unwrap();
    let mine = dbs.iter().position(|d| d.name == db).expect("scratch db");
    let master = dbs.iter().position(|d| d.name == "master").unwrap();
    assert!(!dbs[mine].system && dbs[master].system && mine < master);
    let schemas = session.list_schemas(&db).await.unwrap();
    let schema = |name: &str| schemas.iter().find(|s| s.name == name).unwrap().system;
    assert!(!schema("dbo") && !schema("sales") && schema("sys"));
    let mut objects = session.list_objects(&db, Some("sales")).await.unwrap();
    objects.sort_by(|a, b| a.name.cmp(&b.name));
    assert_eq!(
        objects
            .iter()
            .map(|o| (o.name.as_str(), o.kind))
            .collect::<Vec<_>>(),
        [
            ("orders", ObjectKind::Table),
            ("v_orders", ObjectKind::View)
        ]
    );

    // Columns as a definition spells them.
    let orders = table(&db, "sales", "orders");
    let meta = session.describe_table(&orders).await.unwrap();
    let col = |name: &str| meta.columns.iter().find(|c| c.name == name).unwrap();
    for (name, spelled) in [
        ("id", "int"),
        ("note", "nvarchar(50)"),
        ("made", "datetime2(3)"),
        ("amount", "decimal(12,2)"),
        ("raw", "varbinary(64)"),
        ("clock", "time(0)"),
        ("phone", "Phone"),
        ("place", "geography"),
        ("body", "nvarchar(max)"),
        ("rv", "timestamp"),
    ] {
        assert_eq!(col(name).data_type, spelled, "{name}");
    }
    assert_eq!(meta.primary_key, ["id"]);
    assert!(col("id").primary_key && col("id").generated);
    assert!(col("total").generated && col("rv").generated && !col("note").generated);
    assert_eq!(col("note").default.as_deref(), Some("(N'ใหม่')"));
    assert!(!col("note").nullable && col("made").nullable);
    assert!(meta.columns.iter().all(|c| !c.editable));

    // Every value as text, rendered by the server, the key order by default.
    let rows = session.fetch_rows(&orders, &page(0, 100)).await.unwrap();
    assert_eq!(rows.ordered_by, ["id"]);
    assert!(!rows.has_more);
    assert_eq!(rows.rows.len(), 2);
    let at = |name: &str| {
        let i = rows.columns.iter().position(|c| c.name == name).unwrap();
        rows.rows[0][i].clone()
    };
    for (name, text) in [
        ("note", "สวัสดี 三"),
        ("made", "2026-12-10 21:15:00.123"),
        ("at", "2026-12-10 21:15:00.123"),
        ("small", "2026-12-10 21:15:00"),
        ("price", "12.5000"),
        ("ratio", "0.1"),
        ("share", "0.1"),
        ("amount", "1234.56"),
        ("big", "9007199254740993"),
        ("flag", "1"),
        ("uid", "6F9619FF-8B86-D011-B42D-00C04FC964FF"),
        ("raw", "0x0A0B0C"),
        ("day", "2026-12-10"),
        ("clock", "21:15:00"),
        ("offset_at", "2026-12-10 21:15:00 +07:00"),
        ("phone", "081-234-5678"),
        ("place", "POINT (100.5 13.75)"),
        ("total", "25.0000"),
    ] {
        assert_eq!(at(name).as_deref(), Some(text), "{name}");
    }
    assert_eq!(at("rv").map(|v| v.len()), Some(18));
    let body = rows.columns.iter().position(|c| c.name == "body").unwrap();
    assert!(rows.truncated.contains(&[0, body as u32]));
    let second = &rows.rows[1];
    assert_eq!(second[1].as_deref(), Some("two"));
    assert_eq!(second[2], None);

    // The whole of a shortened cell, by the row's key.
    let key = |pairs: &[(&str, &str)]| -> Vec<CellValue> {
        pairs
            .iter()
            .map(|(c, v)| serde_json::from_value(json!({ "column": c, "value": v })).unwrap())
            .collect()
    };
    let whole = session
        .fetch_cell(&orders, &key(&[("id", "1")]), "body")
        .await
        .unwrap();
    assert_eq!(whole.value.map(|v| v.chars().count()), Some(1500));
    assert!(!whole.cut);
    let raw = session
        .fetch_cell(&orders, &key(&[("id", "1")]), "raw")
        .await
        .unwrap();
    assert_eq!(raw.value.as_deref(), Some("0x0A0B0C"));
    let gone = session
        .fetch_cell(&orders, &key(&[("id", "99")]), "body")
        .await
        .unwrap_err();
    assert!(matches!(gone, Error::Conflict(_)), "{gone}");
    // A key of a datetime and a Thai varchar, given back as the page showed them.
    let stamps = table(&db, "dbo", "stamps");
    let shown = session.fetch_rows(&stamps, &page(0, 10)).await.unwrap();
    let (when, code) = (
        shown.rows[0][0].clone().unwrap(),
        shown.rows[0][1].clone().unwrap(),
    );
    assert_eq!(when, "2026-12-10 08:00:00.003");
    let memo = session
        .fetch_cell(&stamps, &key(&[("at", &when), ("code", &code)]), "memo")
        .await
        .unwrap();
    assert_eq!(memo.value.map(|v| v.chars().count()), Some(1200));

    // Emoji: the server cuts a preview by UTF-16 units, so it can end inside one; a value can
    // also hold half of one. Neither may stop the page from loading.
    let chat = table(&db, "dbo", "chat");
    let said = session
        .fetch_rows(&chat, &page(0, 10))
        .await
        .expect("a page with emoji");
    assert!(said.truncated.contains(&[0, 1]), "{:?}", said.truncated);
    assert_eq!(said.rows[1][1].as_deref(), Some("\u{FFFD}x"));
    assert_eq!(said.rows[2][1].as_deref(), Some("ขอบคุณ 🙏"));
    let whole = session
        .fetch_cell(&chat, &key(&[("id", "1")]), "said")
        .await
        .unwrap();
    let whole = whole.value.unwrap();
    assert_eq!(
        (whole.chars().count(), whole.ends_with("🙏b")),
        (1002, true)
    );

    // Sorting by a column, then the key; NULL sorts first in SQL Server.
    let sorted = |descending: bool| -> PageRequest {
        serde_json::from_value(json!({
            "offset": 0, "limit": 10, "sort": { "column": "amount", "descending": descending },
        }))
        .unwrap()
    };
    let rows = session.fetch_rows(&orders, &sorted(false)).await.unwrap();
    assert_eq!(rows.ordered_by, ["amount", "id"]);
    assert_eq!(rows.rows[0][1].as_deref(), Some("two"));
    let rows = session.fetch_rows(&orders, &sorted(true)).await.unwrap();
    assert_eq!(rows.rows[0][1].as_deref(), Some("สวัสดี 三"));

    // A view reads like a table.
    let view = session
        .fetch_rows(&table(&db, "sales", "v_orders"), &page(0, 10))
        .await
        .unwrap();
    assert_eq!(view.rows.len(), 2);

    // A table without a key pages in the server's order, and counts.
    let events = table(&db, "dbo", "events");
    let first = session.fetch_rows(&events, &page(0, 100)).await.unwrap();
    assert!(first.has_more && first.ordered_by.is_empty() && first.primary_key.is_empty());
    assert_eq!(first.rows.len(), 100);
    let last = session.fetch_rows(&events, &page(200, 100)).await.unwrap();
    assert!(!last.has_more);
    assert_eq!(last.rows.len(), 50);
    let never = AtomicBool::new(false);
    let counted = session
        .count_rows(&events, &[], false, &never)
        .await
        .unwrap();
    assert_eq!(counted.count, 250);

    session.close().await;
    drop(session);
    drop_scratch(&t, &db).await;
}

fn filtered(offset: u64, limit: u32, filters: serde_json::Value, any: bool) -> PageRequest {
    serde_json::from_value(json!({
        "offset": offset, "limit": limit, "filters": filters, "matchAny": any,
    }))
    .unwrap()
}

/// One condition, as the filter bar sends it.
fn cond(column: &str, op: &str, value: &str) -> serde_json::Value {
    json!({ "column": column, "op": op, "value": value })
}

fn range(column: &str, op: &str, values: &[&str]) -> serde_json::Value {
    json!({ "column": column, "op": op, "values": values })
}

/// The first column of each row a filter lets through, and the count of the same filter.
async fn through(
    session: &Session,
    table: &TableRef,
    filters: serde_json::Value,
) -> (Vec<String>, u64) {
    let req = filtered(0, 100, filters.clone(), false);
    let page = session
        .fetch_rows(table, &req)
        .await
        .unwrap_or_else(|e| panic!("{filters}: {e}"));
    let first: Vec<String> = page
        .rows
        .iter()
        .map(|r| r[0].clone().unwrap_or_default())
        .collect();
    let never = AtomicBool::new(false);
    let counted = session
        .count_rows(table, &req.filters, false, &never)
        .await
        .unwrap_or_else(|e| panic!("count {filters}: {e}"))
        .count;
    (first, counted)
}

/// Every condition a filter offers, on the types of SQL Server: each value the grid shows
/// finds its row, compared in the column's own type; text, `ntext` and `xml` as text; a
/// count and a page of the same filter agree; paging goes on after the filter's values.
#[tokio::test]
async fn filters_find_what_the_grid_shows() {
    let Some(t) = target() else {
        eprintln!("skipped: PURICAT_TEST_SQLSERVER is not set");
        return;
    };
    let db = make_scratch(&t).await;
    let mut a = admin(&t).await;
    run(&mut a, &format!("USE [{db}]")).await;
    run(
        &mut a,
        "CREATE TABLE dbo.notes (id int PRIMARY KEY, plain varchar(20) NULL, wide nvarchar(40) NULL,
           fixed char(5) NULL, old text NULL, oldn ntext NULL, doc xml NULL);
         INSERT INTO dbo.notes VALUES
           (1, 'a[1]', N'สวัสดี', 'ab', 'old', N'เก่า', N'<a/>'),
           (2, 'a1', N'  ', 'cd', '', N'', N''),
           (3, '50%_off!', NULL, NULL, NULL, NULL, NULL),
           (4, '', N'', 'ef', 'older', N'ใหม่', N'<b>x</b>');
         CREATE TABLE dbo.measures (id int PRIMARY KEY, f float NULL, r real NULL);
         INSERT INTO dbo.measures VALUES
           (1, CAST(0.1 AS float) + CAST(0.2 AS float), CAST(0.3 AS real)),
           (2, 1234567.891, CAST(1234.567 AS real)),
           (3, 1.5e-10, CAST(1.5e-10 AS real)),
           (4, 1e300, CAST(3.4e38 AS real)),
           (5, -2.5, CAST(-7.125 AS real)),
           (6, 9007199254740993, CAST(16777217 AS real));",
    )
    .await;
    drop(a);
    let session = connect(&t, TlsMode::Require).await.expect("connects");
    let orders = table(&db, "sales", "orders");

    // Each value as the grid shows it finds its row, and only it: in the column's own type
    // (1.5 finds 1.50, a real 0.1 is found as a real), or as shown text where the server
    // has nothing better (geography).
    for (column, shown) in [
        ("id", "1"),
        ("note", "สวัสดี 三"),
        ("made", "2026-12-10 21:15:00.123"),
        ("at", "2026-12-10 21:15:00.123"),
        ("at", "2026-12-10T21:15:00.123"),
        ("small", "2026-12-10 21:15:00"),
        ("small", "2026-12-10T21:15:00"),
        ("price", "12.5000"),
        ("price", "12.5"),
        ("ratio", "0.1"),
        ("share", "0.1"),
        ("amount", "1234.56"),
        ("amount", "1234.560"),
        ("big", "9007199254740993"),
        ("flag", "1"),
        ("flag", "true"),
        ("uid", "6F9619FF-8B86-D011-B42D-00C04FC964FF"),
        ("uid", "6f9619ff-8b86-d011-b42d-00c04fc964ff"),
        ("day", "2026-12-10"),
        ("clock", "21:15:00"),
        ("offset_at", "2026-12-10 21:15:00 +07:00"),
        ("phone", "081-234-5678"),
        ("place", "POINT (100.5 13.75)"),
        ("total", "25.0000"),
    ] {
        let (ids, count) = through(&session, &orders, json!([cond(column, "equals", shown)])).await;
        assert_eq!(
            (ids, count),
            (vec!["1".to_string()], 1),
            "{column} = {shown}"
        );
    }
    // Next to the value, but not it.
    for (column, near) in [
        ("amount", "1234.555"),
        ("big", "9007199254740992"),
        ("at", "2026-12-10 21:15:00.120"),
        ("share", "0.10001"),
    ] {
        let (ids, count) = through(&session, &orders, json!([cond(column, "equals", near)])).await;
        assert_eq!((ids.len(), count), (0, 0), "{column} = {near}");
    }
    // "Is not" keeps the rows that hold nothing there.
    let (ids, count) = through(
        &session,
        &orders,
        json!([cond("made", "notEquals", "2026-12-10 21:15:00.123")]),
    )
    .await;
    assert_eq!((ids, count), (vec!["2".to_string()], 1));
    // Past what the column holds is a comparison, not an overflow.
    let (ids, _) = through(
        &session,
        &orders,
        json!([cond("id", "less", "99999999999")]),
    )
    .await;
    assert_eq!(ids, ["1", "2"]);
    let (ids, _) = through(
        &session,
        &orders,
        json!([cond("amount", "greater", "99999999999999999999")]),
    )
    .await;
    assert!(ids.is_empty());
    let (ids, _) = through(
        &session,
        &orders,
        json!([cond("amount", "greaterOrEqual", "1234.56")]),
    )
    .await;
    assert_eq!(ids, ["1"]);
    let (ids, _) = through(
        &session,
        &orders,
        json!([cond("day", "lessOrEqual", "2026-12-09")]),
    )
    .await;
    assert!(ids.is_empty());
    let (ids, _) = through(
        &session,
        &orders,
        json!([range(
            "at",
            "between",
            &["2026-12-10", "2026-12-10T23:59:59"]
        )]),
    )
    .await;
    assert_eq!(ids, ["1"]);
    let (ids, _) = through(
        &session,
        &orders,
        json!([range("note", "in", &["two", "สวัสดี 三"])]),
    )
    .await;
    assert_eq!(ids, ["1", "2"]);
    // Parts of what the grid shows, numbers and keys included.
    for (column, op, part, expected) in [
        ("note", "contains", "วัส", "1"),
        ("phone", "startsWith", "081", "1"),
        ("id", "endsWith", "2", "2"),
        ("price", "contains", "12.5", "1"),
        ("place", "contains", "100.5", "1"),
        ("uid", "contains", "8b86", "1"),
        ("at", "startsWith", "2026-12-10 21", "1"),
    ] {
        let (ids, count) = through(&session, &orders, json!([cond(column, op, part)])).await;
        assert_eq!(
            (ids, count),
            (vec![expected.to_string()], 1),
            "{column} {op} {part}"
        );
    }

    // Refused before the server sees it, with a reason.
    for (column, op, value) in [
        ("ratio", "contains", "1"),
        ("id", "equals", "1.5"),
        ("flag", "equals", "2"),
        ("raw", "equals", "0x0A0B0C"),
        ("place", "greater", "P"),
        ("uid", "isEmpty", ""),
    ] {
        let refused = session
            .fetch_rows(
                &orders,
                &filtered(0, 10, json!([cond(column, op, value)]), false),
            )
            .await;
        assert!(
            matches!(refused, Err(Error::Invalid(_))),
            "{column} {op} {value}"
        );
    }
    // A date the server cannot read is the server's to refuse, in its own words.
    let unread = session
        .fetch_rows(
            &orders,
            &filtered(0, 10, json!([cond("day", "equals", "10/12/2026x")]), false),
        )
        .await;
    assert!(
        matches!(unread, Err(Error::Database(_))),
        "{:?}",
        unread.err()
    );
    // NULL tests work on every column, binary ones too.
    let (ids, _) = through(
        &session,
        &orders,
        json!([{ "column": "raw", "op": "isNull" }]),
    )
    .await;
    assert_eq!(ids, ["2"]);
    let (ids, _) = through(
        &session,
        &orders,
        json!([{ "column": "rv", "op": "isNotNull" }]),
    )
    .await;
    assert_eq!(ids, ["1", "2"]);

    // Approximate numbers: the text the grid writes for each value, read back by the server,
    // finds that row and only it ("Filter by this value" on a float or a real).
    let measures = table(&db, "dbo", "measures");
    let all = session.fetch_rows(&measures, &page(0, 100)).await.unwrap();
    assert_eq!(all.rows.len(), 6);
    for row in &all.rows {
        let id = row[0].clone().unwrap();
        for (i, column) in [(1, "f"), (2, "r")] {
            let shown = row[i].clone().unwrap();
            let (ids, count) =
                through(&session, &measures, json!([cond(column, "equals", &shown)])).await;
            assert_eq!((ids, count), (vec![id.clone()], 1), "{column} = {shown}");
        }
    }
    let (ids, _) = through(
        &session,
        &measures,
        json!([cond("f", "greaterOrEqual", "0.3")]),
    )
    .await;
    assert_eq!(
        ids,
        ["1", "2", "4", "6"],
        "0.1 + 0.2 is a little more than 0.3"
    );

    // Text, `text`, `ntext` and `xml`: what LIKE would take for a wildcard is a character.
    let notes = table(&db, "dbo", "notes");
    for (filters, expected) in [
        (json!([cond("plain", "contains", "a[1]")]), vec!["1"]),
        (json!([cond("plain", "contains", "%_off!")]), vec!["3"]),
        (json!([cond("plain", "startsWith", "a")]), vec!["1", "2"]),
        (json!([cond("old", "equals", "old")]), vec!["1"]),
        (json!([cond("old", "greater", "old")]), vec!["4"]),
        (json!([cond("oldn", "equals", "เก่า")]), vec!["1"]),
        (json!([cond("oldn", "contains", "ใหม่")]), vec!["4"]),
        // The column's collation decides: under a linguistic one a Thai consonant and its
        // tone mark are one unit, so "ใหม" is not found inside "ใหม่" (CHARINDEX agrees).
        (json!([cond("oldn", "contains", "ใหม")]), vec![]),
        (json!([cond("doc", "equals", "<a/>")]), vec!["1"]),
        (json!([cond("doc", "contains", "x")]), vec!["4"]),
        (json!([cond("fixed", "equals", "ab")]), vec!["1"]),
        // Empty is no characters at all: spaces alone are not empty, nor is NULL.
        (json!([{ "column": "wide", "op": "isEmpty" }]), vec!["4"]),
        (
            json!([{ "column": "plain", "op": "isNotEmpty" }]),
            vec!["1", "2", "3"],
        ),
        (json!([{ "column": "old", "op": "isEmpty" }]), vec!["2"]),
        (json!([{ "column": "oldn", "op": "isEmpty" }]), vec!["2"]),
        (json!([{ "column": "doc", "op": "isEmpty" }]), vec!["2"]),
        (
            json!([{ "column": "doc", "op": "isNotEmpty" }]),
            vec!["1", "4"],
        ),
        // "Is not" and "does not contain" keep NULL.
        (
            json!([cond("wide", "notEquals", "สวัสดี")]),
            vec!["2", "3", "4"],
        ),
        (
            json!([cond("doc", "notContains", "a")]),
            vec!["2", "3", "4"],
        ),
        (
            json!([range("oldn", "notIn", &["เก่า"])]),
            vec!["2", "3", "4"],
        ),
    ] {
        let (ids, count) = through(&session, &notes, filters.clone()).await;
        assert_eq!(ids, expected, "{filters}");
        assert_eq!(count as usize, expected.len(), "count {filters}");
    }

    // A filtered count, and pages of a filtered table: the page's own values come after
    // the filter's.
    let events = table(&db, "dbo", "events");
    let never = AtomicBool::new(false);
    let few = json!([cond("n", "lessOrEqual", "10")]);
    let counted = session
        .count_rows(&events, &filtered(0, 1, few, false).filters, false, &never)
        .await
        .unwrap();
    assert_eq!(counted.count, 10);
    let many = json!([cond("n", "greater", "100"), cond("label", "equals", "e")]);
    let first = session
        .fetch_rows(&events, &filtered(0, 100, many.clone(), false))
        .await
        .unwrap();
    assert!(first.has_more);
    assert_eq!(first.rows.len(), 100);
    let last = session
        .fetch_rows(&events, &filtered(100, 100, many, false))
        .await
        .unwrap();
    assert!(!last.has_more);
    assert_eq!(last.rows.len(), 50);
    // Any one of them.
    let either = filtered(
        0,
        10,
        json!([cond("n", "equals", "1"), cond("n", "equals", "250")]),
        true,
    );
    let page = session.fetch_rows(&events, &either).await.unwrap();
    assert_eq!(page.rows.len(), 2);
    let counted = session
        .count_rows(&events, &either.filters, true, &never)
        .await
        .unwrap();
    assert_eq!(counted.count, 2);

    session.close().await;
    drop(session);
    drop_scratch(&t, &db).await;
}

/// A count waits on a row another connection holds; stopping it cancels it on the server,
/// and the connection it ran on is used again with nothing of the cancelled count left in it.
#[tokio::test]
async fn a_cancelled_count_leaves_its_connection_clean() {
    let Some(t) = target() else {
        eprintln!("skipped: PURICAT_TEST_SQLSERVER is not set");
        return;
    };
    let db = make_scratch(&t).await;
    let session = Arc::new(connect(&t, TlsMode::Require).await.expect("connects"));
    let events = table(&db, "dbo", "events");

    let mut holder = admin(&t).await;
    run(
        &mut holder,
        &format!("USE [{db}]; BEGIN TRANSACTION; UPDATE dbo.events SET label = 'x' WHERE n = 1"),
    )
    .await;

    let stop = Arc::new(AtomicBool::new(false));
    let flag = stop.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(500)).await;
        flag.store(true, Ordering::Relaxed);
    });
    let started = Instant::now();
    let cancelled = session.count_rows(&events, &[], false, &stop).await;
    assert!(
        matches!(cancelled, Err(Error::Conflict(_))),
        "{:?}",
        cancelled.map(|c| c.count)
    );
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "took {:?}",
        started.elapsed()
    );

    run(&mut holder, "ROLLBACK").await;
    drop(holder);

    // The idle list hands back the connection put there last: the cancelled one.
    for _ in 0..4 {
        let rows = session.fetch_rows(&events, &page(0, 10)).await.unwrap();
        assert_eq!(rows.rows.len(), 10);
        assert_eq!(rows.columns.len(), 2);
        let never = AtomicBool::new(false);
        let counted = session
            .count_rows(&events, &[], false, &never)
            .await
            .unwrap();
        assert_eq!(counted.count, 250);
    }
    // And all connections at once.
    let reads = (0..6).map(|_| {
        let (session, events) = (session.clone(), events.clone());
        tokio::spawn(async move { session.fetch_rows(&events, &page(0, 100)).await })
    });
    for read in reads {
        assert_eq!(read.await.unwrap().unwrap().rows.len(), 100);
    }

    session.close().await;
    drop(session);
    drop_scratch(&t, &db).await;
}

#[tokio::test]
async fn what_this_version_does_not_do_is_refused_plainly() {
    let Some(t) = target() else {
        eprintln!("skipped: PURICAT_TEST_SQLSERVER is not set");
        return;
    };
    let db = make_scratch(&t).await;
    let session = connect(&t, TlsMode::Require).await.expect("connects");
    let orders = table(&db, "sales", "orders");
    let unsupported = |what: &str, e: Option<Error>| match e {
        Some(Error::Unsupported(m)) => assert!(m.contains("SQL Server"), "{what}: {m}"),
        other => panic!("{what}: {other:?}"),
    };
    unsupported("reader", session.open_reader(Some(&db)).await.err());
    unsupported("indexes", session.indexes(&orders).await.err());
    unsupported("foreign keys", session.foreign_keys(&orders).await.err());
    unsupported("unique keys", session.unique_keys(&orders).await.err());
    unsupported(
        "column definitions",
        session.column_definitions(&orders).await.err(),
    );
    unsupported(
        "definition",
        session
            .table_definition(&orders, ObjectKind::Table)
            .await
            .err(),
    );
    unsupported(
        "structure",
        session.structure(&db, Some("sales")).await.err(),
    );
    unsupported("processes", session.processes().await.err());
    unsupported("database options", session.database_options().await.err());
    unsupported("accounts", session.list_accounts().await.err());
    // Find says which engines it is for.
    assert!(matches!(
        session.find_names(&db, Some("sales"), "ord").await,
        Err(Error::Unsupported(_))
    ));
    // Nothing above wrote: the table is as it was made.
    let never = AtomicBool::new(false);
    assert_eq!(
        session
            .count_rows(&orders, &[], false, &never)
            .await
            .unwrap()
            .count,
        2
    );

    session.close().await;
    drop(session);
    drop_scratch(&t, &db).await;
}

#[tokio::test]
async fn tls_modes_and_the_errors_a_user_sees() {
    let Some(t) = target() else {
        eprintln!("skipped: PURICAT_TEST_SQLSERVER is not set");
        return;
    };
    // Without "verify", the server's own certificate is accepted; "disable" encrypts only
    // the login.
    for (tls, encrypted) in [
        (TlsMode::Disable, false),
        (TlsMode::Prefer, true),
        (TlsMode::Require, true),
    ] {
        let session = connect(&t, tls)
            .await
            .unwrap_or_else(|e| panic!("{tls:?}: {e}"));
        assert_eq!(
            session.server_info().await.unwrap().tls,
            Some(encrypted),
            "{tls:?}"
        );
        session.close().await;
    }
    // A server's self-made certificate is not trusted when asked to verify it.
    for tls in [TlsMode::VerifyCa, TlsMode::VerifyFull] {
        let e = refused(connect(&t, tls).await).to_string();
        assert!(e.to_lowercase().contains("certificate"), "{tls:?}: {e}");
    }

    // With the CA of the server's certificate (`PURICAT_TEST_SQLSERVER_CA`; TESTING.md makes
    // one for `localhost` only), "verify" connects when the host is the certificate's name.
    // Both modes check the name: the driver has no way to check the chain alone.
    if let Ok(ca) = std::env::var("PURICAT_TEST_SQLSERVER_CA") {
        let mut named = Target {
            profile: t.profile.clone(),
            password: t.password.clone(),
        };
        named.profile.host = "localhost".into();
        named.profile.tls_ca_path = Some(ca);
        for tls in [TlsMode::VerifyCa, TlsMode::VerifyFull] {
            let session = connect(&named, tls)
                .await
                .unwrap_or_else(|e| panic!("{tls:?}: {e}"));
            assert_eq!(session.server_info().await.unwrap().tls, Some(true));
            session.close().await;
        }
        named.profile.host = "127.0.0.1".into();
        for tls in [TlsMode::VerifyCa, TlsMode::VerifyFull] {
            let e = refused(connect(&named, tls).await).to_string();
            assert!(e.contains("127.0.0.1"), "{tls:?}: {e}");
        }
    }

    let wrong = Target {
        profile: t.profile.clone(),
        password: "not the password".into(),
    };
    let e = refused(connect(&wrong, TlsMode::Require).await).to_string();
    assert!(e.contains("Login failed for user"), "{e}");

    let mut closed = Target {
        profile: t.profile.clone(),
        password: t.password.clone(),
    };
    closed.profile.port = 1;
    let e = refused(connect(&closed, TlsMode::Require).await).to_string();
    assert!(e.to_lowercase().contains("refused"), "{e}");

    let mut missing = Target {
        profile: t.profile.clone(),
        password: t.password.clone(),
    };
    missing.profile.database = Some("puricat_no_such_database".into());
    let e = refused(connect(&missing, TlsMode::Require).await).to_string();
    assert!(e.contains("puricat_no_such_database"), "{e}");

    // SQL Server has no read-only session to ask for.
    let mut read_only = t.profile.clone();
    read_only.read_only = true;
    let e = read_only.normalized().unwrap_err().to_string();
    assert!(e.contains("db_datareader"), "{e}");
}
