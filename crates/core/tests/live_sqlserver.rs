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

/// A run of a script that must fail, by the server's own word.
async fn refused_batch(admin: &mut Admin, sql: &str) -> bool {
    match admin.simple_query(sql).await {
        Err(_) => true,
        Ok(stream) => stream.into_results().await.is_err(),
    }
}

/// Run a definition the way a query tab does: batch by batch at its `GO` lines.
async fn run_definition(admin: &mut Admin, text: &str) {
    for batch in text.split("\nGO\n") {
        run(admin, batch).await;
    }
}

const DEFINED: &str = "
CREATE SCHEMA shop;
GO
CREATE TABLE shop.customers (id int NOT NULL CONSTRAINT pk_customers PRIMARY KEY,
  code varchar(10) COLLATE Thai_CI_AS NOT NULL CONSTRAINT uq_customers_code UNIQUE, region nvarchar(20) NULL);
GO
CREATE TABLE shop.orders (
  id bigint IDENTITY(10,5) NOT FOR REPLICATION NOT NULL,
  customer_id int NULL,
  placed datetime2(0) NOT NULL CONSTRAINT df_orders_placed DEFAULT (sysdatetime()),
  qty int NOT NULL DEFAULT ((1)),
  price decimal(12,2) NOT NULL,
  total AS (qty * price) PERSISTED NOT NULL,
  half AS (price / 2),
  note nvarchar(max) SPARSE NULL,
  guid uniqueidentifier ROWGUIDCOL NOT NULL CONSTRAINT df_orders_guid DEFAULT (newid()),
  phone dbo.Phone NULL,
  CONSTRAINT pk_orders PRIMARY KEY NONCLUSTERED (id DESC),
  CONSTRAINT ck_orders_qty CHECK (qty > 0),
  CONSTRAINT ck_orders_price CHECK (price >= 0),
  CONSTRAINT fk_orders_customer FOREIGN KEY (customer_id) REFERENCES shop.customers (id)
    ON DELETE SET NULL ON UPDATE CASCADE
);
GO
ALTER TABLE shop.orders NOCHECK CONSTRAINT ck_orders_price;
CREATE CLUSTERED INDEX cx_orders_placed ON shop.orders (placed);
CREATE UNIQUE NONCLUSTERED INDEX ix_orders_open ON shop.orders (customer_id, placed DESC)
  INCLUDE (price, qty) WHERE (customer_id IS NOT NULL);
GO
CREATE TRIGGER shop.tr_orders_check ON shop.orders AFTER INSERT AS BEGIN SET NOCOUNT ON; END;
GO
CREATE TRIGGER shop.tr_orders_off ON shop.orders AFTER UPDATE AS BEGIN SET NOCOUNT ON; END;
GO
DISABLE TRIGGER shop.tr_orders_off ON shop.orders;
GO
CREATE VIEW shop.v_open WITH SCHEMABINDING AS SELECT id, customer_id, price FROM shop.orders WHERE customer_id IS NOT NULL;
GO
CREATE UNIQUE CLUSTERED INDEX cx_v_open ON shop.v_open (id);
GO
CREATE VIEW shop.v_named AS SELECT id FROM shop.customers;
GO
EXEC sp_rename 'shop.v_named', 'v_renamed';
";

/// The definition of a table is put together from the catalogue; run in a second database
/// it makes a table whose definition is the same text. A view's is its own text. An account
/// that may not read definitions gets the parts it can read, the rest marked, and the
/// marked text does not run.
#[tokio::test]
async fn definitions_read_back_as_the_same_table() {
    let Some(t) = target() else {
        eprintln!("skipped: PURICAT_TEST_SQLSERVER is not set");
        return;
    };
    let db = make_scratch(&t).await;
    let mut a = admin(&t).await;
    run(&mut a, &format!("USE [{db}]")).await;
    for batch in DEFINED.split("\nGO\n") {
        run(&mut a, batch).await;
    }
    let session = connect(&t, TlsMode::Require).await.expect("connects");
    let source = |d: &puricat_core::db::ddl::Definition| serde_json::to_value(d.source).unwrap();
    let define = |name: &str, kind: ObjectKind| {
        let table = table(&db, "shop", name);
        let session = &session;
        async move { session.table_definition(&table, kind).await }
    };

    let orders = define("orders", ObjectKind::Table).await.unwrap();
    assert_eq!(source(&orders), "sqlserver");
    for part in [
        "CREATE TABLE [shop].[orders] (\n",
        "    [id] bigint IDENTITY(10,5) NOT FOR REPLICATION NOT NULL,\n",
        "    [placed] datetime2(0) NOT NULL CONSTRAINT [df_orders_placed] DEFAULT (sysdatetime()),\n",
        "    [total] AS ([qty]*[price]) PERSISTED NOT NULL,\n",
        "    [half] AS ([price]/(2)),\n",
        "    [note] nvarchar(max) SPARSE NULL,\n",
        "    [guid] uniqueidentifier ROWGUIDCOL NOT NULL CONSTRAINT [df_orders_guid] DEFAULT (newid()),\n",
        "    [phone] [dbo].[Phone] NULL,\n",
        "    CONSTRAINT [pk_orders] PRIMARY KEY NONCLUSTERED ([id] DESC),\n",
        "    CONSTRAINT [ck_orders_price] CHECK ([price]>=(0)),\n",
        "    CONSTRAINT [fk_orders_customer] FOREIGN KEY ([customer_id]) REFERENCES [shop].[customers] ([id]) ON DELETE SET NULL ON UPDATE CASCADE\n);",
        "\nALTER TABLE [shop].[orders] NOCHECK CONSTRAINT [ck_orders_price];\n",
        "\nCREATE CLUSTERED INDEX [cx_orders_placed] ON [shop].[orders] ([placed]);\n",
        "\nCREATE UNIQUE NONCLUSTERED INDEX [ix_orders_open] ON [shop].[orders] ([customer_id], [placed] DESC) INCLUDE ([price], [qty]) WHERE ([customer_id] IS NOT NULL);\n",
        "\nGO\nCREATE TRIGGER shop.tr_orders_check ON shop.orders AFTER INSERT AS BEGIN SET NOCOUNT ON; END;\nGO\n",
        "\nGO\nDISABLE TRIGGER [shop].[tr_orders_off] ON [shop].[orders];",
    ] {
        assert!(orders.sql.contains(part), "missing {part:?} in:\n{}", orders.sql);
    }
    // A default the server named itself keeps its name; the column's own type otherwise.
    assert!(
        orders
            .sql
            .contains("    [qty] int NOT NULL CONSTRAINT [DF__orders__qty__"),
        "{}",
        orders.sql
    );
    assert!(!orders.sql.contains("not readable"), "{}", orders.sql);
    let customers = define("customers", ObjectKind::Table).await.unwrap();
    for part in [
        "    [code] varchar(10) COLLATE Thai_CI_AS NOT NULL,\n",
        "    [region] nvarchar(20) NULL,\n",
        "    CONSTRAINT [pk_customers] PRIMARY KEY CLUSTERED ([id]),\n",
        "    CONSTRAINT [uq_customers_code] UNIQUE NONCLUSTERED ([code])\n);",
    ] {
        assert!(
            customers.sql.contains(part),
            "missing {part:?} in:\n{}",
            customers.sql
        );
    }
    // The fixture's table: a computed money, rowversion, geography, the alias, a Thai default.
    let sales = session
        .table_definition(&table(&db, "sales", "orders"), ObjectKind::Table)
        .await
        .unwrap();
    for part in [
        "    [id] int IDENTITY(1,1) NOT NULL,\n",
        "    [note] nvarchar(50) NOT NULL CONSTRAINT [DF__orders__note__",
        "DEFAULT (N'ใหม่'),\n",
        "    [place] geography NULL,\n",
        "    [total] AS ([price]*(2)),\n",
        "    [rv] rowversion NOT NULL,\n",
    ] {
        assert!(
            sales.sql.contains(part),
            "missing {part:?} in:\n{}",
            sales.sql
        );
    }

    // A view: its own text, then its index.
    let open = define("v_open", ObjectKind::View).await.unwrap();
    assert_eq!(source(&open), "module");
    assert_eq!(
        open.sql,
        "CREATE VIEW shop.v_open WITH SCHEMABINDING AS SELECT id, customer_id, price FROM shop.orders WHERE customer_id IS NOT NULL;\n\
         GO\n\
         CREATE UNIQUE CLUSTERED INDEX [cx_v_open] ON [shop].[v_open] ([id]);"
    );
    // After a rename the server's text still has the name the view was made with.
    let renamed = define("v_renamed", ObjectKind::View).await.unwrap();
    assert!(
        renamed.sql.contains("CREATE VIEW shop.v_named AS"),
        "{}",
        renamed.sql
    );
    // A view is not a table, nor the other way round.
    assert!(matches!(
        define("v_open", ObjectKind::Table).await,
        Err(Error::NotFound(_))
    ));
    assert!(matches!(
        define("orders", ObjectKind::View).await,
        Err(Error::NotFound(_))
    ));

    // Run in a second database, the text makes the same tables and view.
    let second = scratch_name();
    run(&mut a, &format!("CREATE DATABASE [{second}]")).await;
    run(&mut a, &format!("USE [{second}]")).await;
    run(&mut a, "CREATE SCHEMA shop").await;
    run(&mut a, "CREATE TYPE dbo.Phone FROM varchar(20) NOT NULL").await;
    for text in [&customers.sql, &orders.sql, &open.sql] {
        run_definition(&mut a, text).await;
    }
    for (name, kind, first) in [
        ("customers", ObjectKind::Table, &customers),
        ("orders", ObjectKind::Table, &orders),
        ("v_open", ObjectKind::View, &open),
    ] {
        let again = session
            .table_definition(&table(&second, "shop", name), kind)
            .await
            .unwrap();
        assert_eq!(again.sql, first.sql, "{name} made again");
    }

    // An account that may only read rows sees the structure, not the definitions' text.
    let reader = format!(
        "puricat_reader_{}",
        &uuid::Uuid::new_v4().simple().to_string()[..8]
    );
    let password = format!("Rd-{}aA1", uuid::Uuid::new_v4().simple());
    run(&mut a, "USE master").await;
    run(
        &mut a,
        &format!("CREATE LOGIN [{reader}] WITH PASSWORD = '{password}', CHECK_POLICY = OFF"),
    )
    .await;
    run(&mut a, &format!("USE [{db}]")).await;
    run(
        &mut a,
        &format!("CREATE USER [{reader}] FOR LOGIN [{reader}]; ALTER ROLE db_datareader ADD MEMBER [{reader}]"),
    )
    .await;
    let mut profile = t.profile.clone();
    profile.username = reader.clone();
    let as_reader = Session::connect(&profile.normalized().unwrap(), Some(&password))
        .await
        .expect("the reader connects");
    let hidden = as_reader
        .table_definition(&table(&db, "shop", "orders"), ObjectKind::Table)
        .await
        .unwrap();
    for part in [
        "-- Parts of this definition are not readable by this account (it needs VIEW DEFINITION),",
        "    [id] bigint IDENTITY(10,5) NOT FOR REPLICATION NOT NULL,\n",
        "    [placed] datetime2(0) NOT NULL CONSTRAINT [df_orders_placed] DEFAULT (/* not readable */),\n",
        "    [total] AS (/* not readable */)",
        "    CONSTRAINT [ck_orders_qty] CHECK (/* not readable */),\n",
        "    CONSTRAINT [pk_orders] PRIMARY KEY NONCLUSTERED ([id] DESC),\n",
        "-- Trigger [shop].[tr_orders_check]: /* not readable */",
        // An alias type is not in the catalogue for an account without a permission on it.
        "    [phone] /* not readable: a type made of varchar(20) */ NULL,\n",
    ] {
        assert!(hidden.sql.contains(part), "missing {part:?} in:\n{}", hidden.sql);
    }
    // The same column is in the reader's grid, by the type it is made of.
    let rows = as_reader
        .fetch_rows(&table(&db, "sales", "orders"), &page(0, 10))
        .await
        .unwrap();
    let phone = rows
        .columns
        .iter()
        .position(|c| c.name == "phone")
        .expect("the reader sees phone");
    assert_eq!(rows.columns[phone].data_type, "varchar(20)");
    assert_eq!(rows.rows[0][phone].as_deref(), Some("081-234-5678"));
    assert_eq!(rows.columns.len(), 21);
    assert!(!hidden.sql.contains("sysdatetime"), "{}", hidden.sql);
    let view = as_reader
        .table_definition(&table(&db, "shop", "v_open"), ObjectKind::View)
        .await;
    match view {
        Err(Error::Unsupported(m)) => assert!(m.contains("VIEW DEFINITION"), "{m}"),
        other => panic!("the reader's view: {:?}", other.map(|d| d.sql)),
    }
    // The marked text does not run: no table is made without its defaults.
    let third = scratch_name();
    run(&mut a, &format!("CREATE DATABASE [{third}]")).await;
    run(&mut a, &format!("USE [{third}]")).await;
    run(&mut a, "CREATE SCHEMA shop").await;
    run(&mut a, "CREATE TYPE dbo.Phone FROM varchar(20) NOT NULL").await;
    run_definition(&mut a, &customers.sql).await;
    let first_batch = hidden.sql.split("\nGO\n").next().unwrap();
    assert!(
        refused_batch(&mut a, first_batch).await,
        "the marked text ran"
    );

    as_reader.close().await;
    drop(as_reader);
    session.close().await;
    drop(session);
    run(&mut a, "USE master").await;
    drop(a);
    drop_scratch(&t, &second).await;
    drop_scratch(&t, &third).await;
    drop_scratch(&t, &db).await;
    let mut a = admin(&t).await;
    run(&mut a, &format!("DROP LOGIN [{reader}]")).await;
}

/// The information view on SQL Server: foreign keys both ways, the server's record of what
/// uses a table (a view, a procedure) and what a view uses, triggers and their events, and
/// what an account that may only read rows is shown of it.
#[tokio::test]
async fn table_information_from_the_catalogue() {
    use puricat_core::db::info::DependencyKind;
    let Some(t) = target() else {
        eprintln!("skipped: PURICAT_TEST_SQLSERVER is not set");
        return;
    };
    let db = make_scratch(&t).await;
    let mut a = admin(&t).await;
    run(&mut a, &format!("USE [{db}]")).await;
    for batch in DEFINED.split("\nGO\n") {
        run(&mut a, batch).await;
    }
    run(
        &mut a,
        "CREATE PROCEDURE shop.p_count AS SELECT COUNT(*) FROM shop.orders",
    )
    .await;
    run(&mut a, "EXEC sys.sp_addextendedproperty 'MS_Description', N'ลูกค้า', 'SCHEMA', 'shop', 'TABLE', 'customers'").await;
    let session = connect(&t, TlsMode::Require).await.expect("connects");
    let names = |list: &[puricat_core::db::info::Dependency]| -> Vec<(String, DependencyKind)> {
        list.iter()
            .map(|d| (d.table.name.clone(), d.kind))
            .collect()
    };
    let links = |list: &[puricat_core::db::info::Link]| -> Vec<String> {
        list.iter()
            .map(|l| {
                format!(
                    "{} {}.{} ({}) → ({}) {}/{}",
                    l.name,
                    l.table.schema.as_deref().unwrap_or(""),
                    l.table.name,
                    l.columns.join(","),
                    l.ref_columns.join(","),
                    l.on_delete.as_deref().unwrap_or("-"),
                    l.on_update.as_deref().unwrap_or("-")
                )
            })
            .collect()
    };

    let orders = session
        .table_info(&table(&db, "shop", "orders"), ObjectKind::Table)
        .await
        .unwrap();
    assert!(orders.exact);
    assert_eq!(
        links(&orders.references),
        ["fk_orders_customer shop.customers (customer_id) → (id) SET NULL/CASCADE"]
    );
    assert!(orders.referenced_by.is_empty());
    assert_eq!(
        names(&orders.used_by),
        [
            ("p_count".to_string(), DependencyKind::Procedure),
            ("v_open".to_string(), DependencyKind::View)
        ]
    );
    assert_eq!(
        orders
            .triggers
            .iter()
            .map(|t| format!("{} {} {}", t.name, t.timing, t.events))
            .collect::<Vec<_>>(),
        ["tr_orders_check AFTER INSERT", "tr_orders_off AFTER UPDATE"]
    );
    assert!(orders.facts.created.is_some() && orders.facts.updated.is_some());
    assert!(orders.facts.total_bytes.is_some(), "{:?}", orders.facts);

    let customers = session
        .table_info(&table(&db, "shop", "customers"), ObjectKind::Table)
        .await
        .unwrap();
    assert_eq!(customers.facts.comment.as_deref(), Some("ลูกค้า"));
    assert_eq!(
        links(&customers.referenced_by),
        ["fk_orders_customer shop.orders (customer_id) → (id) SET NULL/CASCADE"]
    );
    // The record follows the object: the renamed view, under its new name.
    assert_eq!(
        names(&customers.used_by),
        [("v_renamed".to_string(), DependencyKind::View)]
    );

    let open = session
        .table_info(&table(&db, "shop", "v_open"), ObjectKind::View)
        .await
        .unwrap();
    assert_eq!(
        names(&open.uses),
        [("orders".to_string(), DependencyKind::Table)]
    );
    assert!(session
        .table_info(&table(&db, "shop", "v_open"), ObjectKind::Table)
        .await
        .is_err());

    // A login that may only read rows.
    let reader = format!(
        "puricat_reader_{}",
        &uuid::Uuid::new_v4().simple().to_string()[..8]
    );
    let password = format!("Rd-{}aA1", uuid::Uuid::new_v4().simple());
    run(&mut a, "USE master").await;
    run(
        &mut a,
        &format!("CREATE LOGIN [{reader}] WITH PASSWORD = '{password}', CHECK_POLICY = OFF"),
    )
    .await;
    run(&mut a, &format!("USE [{db}]")).await;
    run(&mut a, &format!("CREATE USER [{reader}] FOR LOGIN [{reader}]; ALTER ROLE db_datareader ADD MEMBER [{reader}]")).await;
    let mut profile = t.profile.clone();
    profile.username = reader.clone();
    let as_reader = Session::connect(&profile.normalized().unwrap(), Some(&password))
        .await
        .unwrap();
    let seen = as_reader
        .table_info(&table(&db, "shop", "orders"), ObjectKind::Table)
        .await
        .unwrap();
    // Its keys, triggers and sizes as before; what uses the table it may not see, and the
    // result says so.
    assert!(!orders.limited && seen.limited);
    assert_eq!(links(&seen.references), links(&orders.references));
    assert_eq!(seen.triggers.len(), 2);
    assert!(seen.used_by.is_empty(), "{:?}", names(&seen.used_by));
    let filled = table(&db, "sales", "orders");
    let sizes = |i: &puricat_core::db::info::TableInfo| (i.facts.data_bytes, i.facts.total_bytes);
    let by_sa = session
        .table_info(&filled, ObjectKind::Table)
        .await
        .unwrap();
    let by_reader = as_reader
        .table_info(&filled, ObjectKind::Table)
        .await
        .unwrap();
    assert!(
        by_sa.facts.total_bytes.is_some_and(|b| b > 0),
        "{:?}",
        by_sa.facts
    );
    assert_eq!(sizes(&by_reader), sizes(&by_sa));

    // Routines of the schema: the procedure, and the triggers with their tables; their text
    // for `sa`, a refusal naming VIEW DEFINITION for the reader.
    use puricat_core::db::routines::RoutineKind;
    let routines = session.list_routines(&db, Some("shop")).await.unwrap();
    assert_eq!(
        routines
            .iter()
            .map(|r| (r.name.as_str(), r.kind, r.table.as_deref()))
            .collect::<Vec<_>>(),
        [
            ("p_count", RoutineKind::Procedure, None),
            ("tr_orders_check", RoutineKind::Trigger, Some("orders")),
            ("tr_orders_off", RoutineKind::Trigger, Some("orders")),
        ]
    );
    let text = session.routine_definition(&db, &routines[0]).await.unwrap();
    assert_eq!(
        text.sql,
        "CREATE PROCEDURE shop.p_count AS SELECT COUNT(*) FROM shop.orders"
    );
    // A login that may only read rows is not shown a procedure it may not run; the triggers of
    // tables it reads it is shown, without their text.
    let seen = as_reader.list_routines(&db, Some("shop")).await.unwrap();
    assert_eq!(
        seen.iter()
            .map(|r| (r.name.as_str(), r.kind))
            .collect::<Vec<_>>(),
        [
            ("tr_orders_check", RoutineKind::Trigger),
            ("tr_orders_off", RoutineKind::Trigger)
        ]
    );
    assert!(matches!(
        as_reader.routine_definition(&db, &routines[0]).await,
        Err(Error::NotFound(_))
    ));
    match as_reader.routine_definition(&db, &seen[0]).await {
        Err(Error::Unsupported(m)) => assert!(m.contains("VIEW DEFINITION"), "{m}"),
        other => panic!("the reader's trigger: {:?}", other.map(|d| d.sql)),
    }

    as_reader.close().await;
    drop(as_reader);
    session.close().await;
    drop(session);
    run(&mut a, "USE master").await;
    drop(a);
    drop_scratch(&t, &db).await;
    let mut a = admin(&t).await;
    run(&mut a, &format!("DROP LOGIN [{reader}]")).await;
}

/// A count, then a page, waits on a row another connection holds; stopping each cancels it
/// on the server, and the connection it ran on is used again with nothing of it left in it.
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
    // A page waits on the same row, and is stopped the same way.
    let stop = Arc::new(AtomicBool::new(false));
    let flag = stop.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(500)).await;
        flag.store(true, Ordering::Relaxed);
    });
    let started = Instant::now();
    let stopped = session
        .fetch_rows_until_stopped(&events, &page(0, 10), &stop)
        .await;
    assert!(
        matches!(stopped, Err(Error::Conflict(_))),
        "{:?}",
        stopped.map(|p| p.rows.len())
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
