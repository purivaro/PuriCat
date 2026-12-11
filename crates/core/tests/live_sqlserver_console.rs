//! The SQL Server query tab against a real server, opted into with
//! `PURICAT_TEST_SQLSERVER=user@host:port` and its password in
//! `PURICAT_TEST_SQLSERVER_PASSWORD`, as `live_sqlserver.rs`. Each test makes a scratch
//! database `puricat_it_…` and drops it at the end. Never point it at a server that holds
//! real data.
//!
//! Batches and what the server says in them, values as the server writes them, the impact
//! guard and the user's own transactions, stopping, the row limit, and what stays refused.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use puricat_core::db::console::{Console, RunOptions, RunOutcome, Status};
use puricat_core::db::script::{self, Kind, ParamValue};
use puricat_core::db::Session;
use puricat_core::model::{ConnectionProfile, Engine};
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

type Admin = Client<Compat<TcpStream>>;

/// A connection of the test's own, outside PuriCat: the scratch database, and checking what
/// a run left behind.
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

async fn exec(admin: &mut Admin, sql: &str) {
    admin
        .simple_query(sql)
        .await
        .unwrap_or_else(|e| panic!("{e}: {sql}"))
        .into_results()
        .await
        .unwrap_or_else(|e| panic!("{e}: {sql}"));
}

/// One number, asked by the test's own connection.
async fn number(admin: &mut Admin, sql: &str) -> i32 {
    admin
        .simple_query(sql)
        .await
        .unwrap()
        .into_row()
        .await
        .unwrap()
        .unwrap()
        .get::<i32, _>(0)
        .unwrap()
}

struct Scratch {
    target: Target,
    db: String,
    session: Session,
}

const SETUP: &str = "
CREATE TABLE dbo.events (n int NOT NULL PRIMARY KEY, label varchar(10) NULL);
INSERT INTO dbo.events (n, label)
  SELECT TOP 250 ROW_NUMBER() OVER (ORDER BY (SELECT NULL)), 'e'
  FROM sys.all_objects a CROSS JOIN sys.all_objects b;
";

async fn scratch() -> Option<Scratch> {
    let Some(target) = target() else {
        eprintln!("skipped: PURICAT_TEST_SQLSERVER is not set");
        return None;
    };
    let db = format!(
        "puricat_it_{}",
        &uuid::Uuid::new_v4().simple().to_string()[..12]
    );
    let mut a = admin(&target).await;
    exec(&mut a, &format!("CREATE DATABASE [{db}]")).await;
    exec(&mut a, &format!("USE [{db}]; {SETUP}")).await;
    let session = Session::connect(
        &target.profile.clone().normalized().unwrap(),
        Some(&target.password),
    )
    .await
    .expect("connects");
    Some(Scratch {
        target,
        db,
        session,
    })
}

impl Scratch {
    async fn console(&self) -> Console {
        self.session.open_console(Some(&self.db)).await.unwrap()
    }

    /// One number from the scratch database, asked outside PuriCat.
    async fn number(&self, sql: &str) -> i32 {
        let mut a = admin(&self.target).await;
        number(&mut a, &format!("USE [{}]; {sql}", self.db)).await
    }

    async fn drop(self) {
        self.session.close().await;
        let db = self.db.clone();
        drop(self.session);
        let mut a = admin(&self.target).await;
        exec(
            &mut a,
            &format!(
                "ALTER DATABASE [{db}] SET SINGLE_USER WITH ROLLBACK IMMEDIATE; DROP DATABASE [{db}]"
            ),
        )
        .await;
    }
}

fn options(max_rows: u32, change_limit: Option<u64>) -> RunOptions {
    serde_json::from_value(json!({ "maxRows": max_rows, "changeLimit": change_limit })).unwrap()
}

async fn run_with(console: &mut Console, sql: &str, opts: RunOptions) -> RunOutcome {
    console
        .run(sql, &opts, &AtomicBool::new(false))
        .await
        .unwrap_or_else(|e| panic!("{e}: {sql}"))
}

async fn run(console: &mut Console, sql: &str) -> RunOutcome {
    run_with(console, sql, options(1000, Some(100))).await
}

fn cells(outcome: &RunOutcome, statement: usize, result: usize) -> Vec<Vec<Option<String>>> {
    outcome.statements[statement].results[result].rows.clone()
}

/// Every statement ran without an error, with what it said if not.
fn ok(outcome: &RunOutcome) {
    for s in &outcome.statements {
        assert_eq!(s.status, Status::Ok, "{}: {:?}", s.sql, s.message);
    }
    assert_eq!(outcome.skipped, 0);
}

#[tokio::test]
async fn batches_are_split_at_go_and_report_what_the_server_said() {
    let Some(s) = scratch().await else { return };
    let mut console = s.console().await;

    // Two batches; a PRINT before a result, two results in one batch, no semicolons needed.
    let outcome = run(
        &mut console,
        "PRINT N'เริ่ม'\nSELECT 1 AS one\nGO\nSELECT 2 AS two SELECT N'สวัสดี' AS hello",
    )
    .await;
    ok(&outcome);
    assert_eq!(outcome.statements.len(), 2);
    assert_eq!(outcome.statements[0].notices, vec!["เริ่ม".to_string()]);
    assert_eq!(outcome.statements[0].kind, Kind::Other);
    assert_eq!(cells(&outcome, 0, 0), vec![vec![Some("1".to_string())]]);
    let second = &outcome.statements[1];
    assert_eq!(second.kind, Kind::Read);
    assert_eq!(second.results.len(), 2);
    assert_eq!(second.results[0].columns[0].name, "two");
    assert_eq!(second.results[0].columns[0].type_name, "int");
    assert_eq!(cells(&outcome, 1, 1), vec![vec![Some("สวัสดี".to_string())]]);
    assert_eq!(second.rows_affected, None);

    // A query that finds nothing still has its columns.
    let outcome = run(&mut console, "SELECT n, label FROM dbo.events WHERE n < 0").await;
    ok(&outcome);
    let empty = &outcome.statements[0].results[0];
    assert_eq!(empty.columns.len(), 2);
    assert!(empty.rows.is_empty());

    // An error names the script's line; the rest of its batch still ran, as on the server,
    // and the batches after it did not.
    let outcome = run(
        &mut console,
        "SELECT 1 AS a\nGO\n\nSELECT 1/0 AS x\nSELECT 5 AS five\nGO\nSELECT 6",
    )
    .await;
    assert_eq!(outcome.statements.len(), 2);
    assert_eq!(outcome.skipped, 1);
    let failed = &outcome.statements[1];
    assert_eq!(failed.status, Status::Error);
    assert_eq!(
        failed.message.as_deref(),
        Some("Line 4: Divide by zero error encountered.")
    );
    assert_eq!(
        failed.results.last().unwrap().rows,
        vec![vec![Some("5".to_string())]]
    );

    // A batch the server cannot parse; the connection carries on.
    let outcome = run(&mut console, "SELEC 1").await;
    assert_eq!(outcome.statements[0].status, Status::Error);
    let message = outcome.statements[0].message.clone().unwrap();
    assert!(message.starts_with("Line 1: "), "{message}");
    assert!(!outcome.connection_lost);
    let outcome = run(&mut console, "SELECT 7").await;
    assert_eq!(cells(&outcome, 0, 0), vec![vec![Some("7".to_string())]]);

    // Changing database says nothing, as in SQL Server's own tools; the session keeps it.
    let outcome = run(&mut console, "USE master").await;
    ok(&outcome);
    assert!(outcome.statements[0].notices.is_empty());
    let outcome = run(&mut console, "SELECT DB_NAME()").await;
    assert_eq!(
        cells(&outcome, 0, 0),
        vec![vec![Some("master".to_string())]]
    );

    // A batch repeated with `GO n` is refused before anything runs.
    match console
        .run(
            "SELECT 1\nGO 3",
            &options(10, None),
            &AtomicBool::new(false),
        )
        .await
    {
        Err(Error::Invalid(m)) => assert!(m.starts_with("Line 2: “GO 3”"), "{m}"),
        other => panic!("{:?}", other.map(|o| o.statements.len())),
    }

    drop(console);
    s.drop().await;
}

/// Each value as the server itself writes it (`CONVERT` with the style its tools use),
/// compared row by row.
#[tokio::test]
async fn values_read_as_the_server_writes_them() {
    let Some(s) = scratch().await else { return };
    let mut console = s.console().await;

    let cases: &[(&str, &str, &[&str])] = &[
        (
            "datetime",
            "121",
            &[
                "'2026-12-10T21:15:00.003'",
                "'2026-12-10T21:15:00.007'",
                "'1753-01-01'",
                "'9999-12-31T23:59:59.997'",
                "'1899-12-31T00:00:01.123'",
            ],
        ),
        (
            "smalldatetime",
            "120",
            &["'2026-12-10 21:15'", "'1900-01-01'"],
        ),
        (
            "date",
            "23",
            &["'0001-01-01'", "'2026-12-10'", "'9999-12-31'"],
        ),
        (
            "time(7)",
            "121",
            &["'21:15:00.1234567'", "'00:00:00'", "'23:59:59.9999999'"],
        ),
        ("time(0)", "121", &["'21:15:09'"]),
        ("time(3)", "121", &["'21:15:09.5'"]),
        (
            "datetime2(7)",
            "121",
            &[
                "'2026-12-10T21:15:00.1234567'",
                "'0001-01-01'",
                "'9999-12-31T23:59:59.9999999'",
            ],
        ),
        ("datetime2(0)", "121", &["'2026-12-10T21:15:00'"]),
        ("datetime2(3)", "121", &["'2026-12-10T21:15:00.5'"]),
        (
            "datetimeoffset(7)",
            "121",
            &[
                "'2026-12-31T23:30:00.1234567+07:00'",
                "'2026-01-01T03:00:00+07:00'",
                "'2026-06-01T12:00:00-05:30'",
                "'2026-06-01T12:00:00+00:00'",
            ],
        ),
        ("datetimeoffset(0)", "121", &["'2026-12-10T21:15:00+14:00'"]),
        (
            "money",
            "2",
            &[
                "12.5",
                "0",
                "-0.0001",
                "922337203685477.5807",
                "-922337203685477.5808",
            ],
        ),
        ("smallmoney", "2", &["1.2345", "-214748.3648"]),
        (
            "decimal(38,10)",
            "0",
            &[
                "0",
                "-0.5",
                "1234.56",
                "9999999999999999999999999999.9999999999",
            ],
        ),
        ("decimal(10,0)", "0", &["123", "-7"]),
        ("numeric(5,5)", "0", &["0.00001"]),
        ("bigint", "0", &["9007199254740993", "-9223372036854775808"]),
        ("tinyint", "0", &["255"]),
        ("bit", "0", &["1", "0"]),
        (
            "uniqueidentifier",
            "0",
            &[
                "'6F9619FF-8B86-D011-B42D-00C04FC964FF'",
                "'00000000-0000-0000-0000-000000000000'",
            ],
        ),
        ("varbinary(16)", "1", &["0x0A0B0C", "0x"]),
        ("nvarchar(20)", "0", &["N'สวัสดี 三 🙏'", "N''"]),
        ("xml", "0", &["N'<a b=\"1\">ข<c/></a>'"]),
    ];
    for (ty, style, values) in cases {
        let rows: Vec<String> = values
            .iter()
            .map(|v| format!("(CAST({v} AS {ty}))"))
            .collect();
        let sql = format!(
            "SELECT v, CONVERT(nvarchar(200), v, {style}) FROM (VALUES {}) AS t(v)",
            rows.join(", ")
        );
        let outcome = run(&mut console, &sql).await;
        ok(&outcome);
        let got = cells(&outcome, 0, 0);
        assert_eq!(got.len(), values.len(), "{sql}");
        for row in got {
            assert_eq!(row[0], row[1], "{ty}: {sql}");
        }
    }

    // Floating point numbers in their shortest exact form; NULL as no value.
    let outcome = run(
        &mut console,
        "SELECT CAST(0.1 AS float), CAST(0.1 AS real), CAST(-2.5 AS float), CAST(NULL AS int)",
    )
    .await;
    assert_eq!(
        cells(&outcome, 0, 0)[0],
        vec![
            Some("0.1".to_string()),
            Some("0.1".to_string()),
            Some("-2.5".to_string()),
            None
        ]
    );

    // Column types as SQL Server names them.
    let outcome = run(
        &mut console,
        "SELECT CAST(1 AS money) AS m, SYSDATETIME() AS d2, N'x' AS s, CAST(1 AS bigint) AS b, \
         CAST(1.5 AS decimal(4,1)) AS d, NEWID() AS g",
    )
    .await;
    let types: Vec<_> = outcome.statements[0].results[0]
        .columns
        .iter()
        .map(|c| c.type_name.as_str())
        .collect();
    assert_eq!(
        types,
        [
            "money",
            "datetime2",
            "nvarchar",
            "bigint",
            "decimal",
            "uniqueidentifier"
        ]
    );

    // A named parameter is written as an N'' literal, so Thai text arrives whole.
    let values = HashMap::from([(
        "name".to_string(),
        ParamValue::Text("ภาษาไทย 'ทดสอบ'".into()),
    )]);
    let sql = script::bind(Engine::Sqlserver, "SELECT :name AS said", &values).unwrap();
    let outcome = run(&mut console, &sql).await;
    assert_eq!(
        cells(&outcome, 0, 0),
        vec![vec![Some("ภาษาไทย 'ทดสอบ'".to_string())]]
    );

    drop(console);
    s.drop().await;
}

#[tokio::test]
async fn the_guard_rolls_back_a_batch_that_changes_too_much() {
    let Some(s) = scratch().await else { return };
    let mut console = s.console().await;

    // Within the limit: committed, with its count.
    let outcome = run(
        &mut console,
        "INSERT INTO dbo.events VALUES (1001, 'a'), (1002, 'b')",
    )
    .await;
    ok(&outcome);
    assert_eq!(outcome.statements[0].kind, Kind::Dml);
    assert_eq!(outcome.statements[0].rows_affected, Some(2));
    assert!(!outcome.in_transaction);
    assert_eq!(
        s.number("SELECT COUNT(*) FROM dbo.events WHERE n > 1000")
            .await,
        2
    );

    // Over it: rolled back, and what is left of the script is offered to run.
    let script = "UPDATE dbo.events SET label = 'y'\nGO\nSELECT COUNT(*) FROM dbo.events";
    let outcome = run(&mut console, script).await;
    let blocked = &outcome.statements[0];
    assert_eq!(blocked.status, Status::Blocked);
    assert_eq!(blocked.rows_affected, Some(252));
    assert_eq!(outcome.skipped, 1);
    assert_eq!(outcome.resume.as_deref(), Some(script));
    assert!(!outcome.in_transaction);
    assert_eq!(
        s.number("SELECT COUNT(*) FROM dbo.events WHERE label = 'y'")
            .await,
        0
    );

    // Confirmed: it runs without the limit.
    let outcome = run_with(&mut console, &outcome.resume.unwrap(), options(10, None)).await;
    ok(&outcome);
    assert_eq!(outcome.statements[0].rows_affected, Some(252));
    assert_eq!(
        s.number("SELECT COUNT(*) FROM dbo.events WHERE label = 'y'")
            .await,
        252
    );

    // Statements of the batch add up.
    let outcome = run(
        &mut console,
        "UPDATE dbo.events SET label = 'p' WHERE n <= 60\nUPDATE dbo.events SET label = 'q' WHERE n > 200",
    )
    .await;
    assert_eq!(outcome.statements[0].status, Status::Blocked);
    assert_eq!(outcome.statements[0].rows_affected, Some(112));
    assert_eq!(
        s.number("SELECT COUNT(*) FROM dbo.events WHERE label IN ('p', 'q')")
            .await,
        0
    );

    // A failing statement undoes the whole batch it was in.
    let outcome = run(
        &mut console,
        "INSERT INTO dbo.events VALUES (2001, 'a')\nSELECT 1/0\nINSERT INTO dbo.events VALUES (2002, 'b')",
    )
    .await;
    let failed = &outcome.statements[0];
    assert_eq!(failed.status, Status::Error);
    let message = failed.message.clone().unwrap();
    assert!(message.starts_with("Line 2: Divide by zero"), "{message}");
    assert!(message.ends_with("nothing in it was kept."), "{message}");
    assert_eq!(
        s.number("SELECT COUNT(*) FROM dbo.events WHERE n > 2000")
            .await,
        0
    );

    // With XACT_ABORT the server rolls back itself; the guard says so.
    run(&mut console, "SET XACT_ABORT ON").await;
    let outcome = run(
        &mut console,
        "INSERT INTO dbo.events VALUES (3001, 'a')\nINSERT INTO dbo.events VALUES (1, 'dup')",
    )
    .await;
    let failed = &outcome.statements[0];
    assert_eq!(failed.status, Status::Error);
    let message = failed.message.clone().unwrap();
    assert!(message.contains("PRIMARY KEY"), "{message}");
    assert!(
        message.ends_with("The server rolled the batch back: nothing in it was kept."),
        "{message}"
    );
    assert_eq!(
        s.number("SELECT COUNT(*) FROM dbo.events WHERE n > 3000")
            .await,
        0
    );
    run(&mut console, "SET XACT_ABORT OFF").await;

    // With NOCOUNT the server does not say how many rows changed: not measured, not kept.
    run(&mut console, "SET NOCOUNT ON").await;
    let outcome = run(
        &mut console,
        "UPDATE dbo.events SET label = 'z' WHERE n <= 5",
    )
    .await;
    let blocked = &outcome.statements[0];
    assert_eq!(blocked.status, Status::Blocked);
    assert_eq!(blocked.rows_affected, None);
    assert!(blocked
        .message
        .as_deref()
        .unwrap()
        .starts_with("SET NOCOUNT ON"));
    assert_eq!(
        s.number("SELECT COUNT(*) FROM dbo.events WHERE label = 'z'")
            .await,
        0
    );
    run(&mut console, "SET NOCOUNT OFF").await;
    let outcome = run(
        &mut console,
        "UPDATE dbo.events SET label = 'z' WHERE n <= 5",
    )
    .await;
    ok(&outcome);
    assert_eq!(outcome.statements[0].rows_affected, Some(5));

    drop(console);
    s.drop().await;
}

#[tokio::test]
async fn a_transaction_the_user_opens_is_theirs() {
    let Some(s) = scratch().await else { return };
    let mut console = s.console().await;

    let outcome = run(&mut console, "BEGIN TRANSACTION").await;
    ok(&outcome);
    assert_eq!(outcome.statements[0].kind, Kind::Transaction);
    assert!(outcome.in_transaction);

    // Inside it the guard stays out: the user ends the transaction, so nothing is held back.
    let outcome = run(&mut console, "UPDATE dbo.events SET label = 'u'").await;
    ok(&outcome);
    assert_eq!(outcome.statements[0].rows_affected, Some(250));
    assert!(outcome.in_transaction);

    let outcome = run(&mut console, "ROLLBACK").await;
    ok(&outcome);
    assert!(!outcome.in_transaction);
    assert_eq!(
        s.number("SELECT COUNT(*) FROM dbo.events WHERE label = 'u'")
            .await,
        0
    );

    // A batch that opens and ends its own transaction is the user's too.
    let outcome = run(
        &mut console,
        "BEGIN TRAN\nUPDATE dbo.events SET label = 'v' WHERE n <= 150\nCOMMIT",
    )
    .await;
    ok(&outcome);
    assert_eq!(outcome.statements[0].rows_affected, Some(150));
    assert_eq!(
        s.number("SELECT COUNT(*) FROM dbo.events WHERE label = 'v'")
            .await,
        150
    );

    // Implicit transactions: a change opens a transaction the user ends.
    run(&mut console, "SET IMPLICIT_TRANSACTIONS ON").await;
    let outcome = run(&mut console, "DELETE FROM dbo.events WHERE n > 100").await;
    ok(&outcome);
    assert_eq!(outcome.statements[0].rows_affected, Some(150));
    assert!(outcome.in_transaction);
    run(&mut console, "ROLLBACK").await;
    run(&mut console, "SET IMPLICIT_TRANSACTIONS OFF").await;
    assert_eq!(s.number("SELECT COUNT(*) FROM dbo.events").await, 250);

    drop(console);
    s.drop().await;
}

#[tokio::test]
async fn stop_and_the_row_limit_leave_the_connection_usable() {
    let Some(s) = scratch().await else { return };
    let mut c = s.console().await;

    // A transaction of the user's, then a batch that waits: Stop ends the wait only.
    run(&mut c, "BEGIN TRANSACTION").await;
    run(&mut c, "INSERT INTO dbo.events VALUES (4001, 'held')").await;
    let stop = Arc::new(AtomicBool::new(false));
    let flag = stop.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(500)).await;
        flag.store(true, Ordering::Relaxed);
    });
    let started = Instant::now();
    let outcome = c
        .run(
            "WAITFOR DELAY '00:00:20'\nGO\nSELECT 1",
            &options(10, Some(100)),
            &stop,
        )
        .await
        .unwrap();
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "{:?}",
        started.elapsed()
    );
    assert_eq!(outcome.statements[0].status, Status::Cancelled);
    assert_eq!(outcome.skipped, 1);
    assert!(!outcome.connection_lost);
    assert!(outcome.in_transaction);
    let outcome = run(
        &mut c,
        "SELECT @@TRANCOUNT, COUNT(*) FROM dbo.events WHERE n = 4001",
    )
    .await;
    assert_eq!(
        cells(&outcome, 0, 0),
        vec![vec![Some("1".to_string()), Some("1".to_string())]]
    );
    run(&mut c, "ROLLBACK").await;

    // Stop while rows stream (two queries, so the first is not cut off at the limit).
    let stop = Arc::new(AtomicBool::new(false));
    let flag = stop.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(300)).await;
        flag.store(true, Ordering::Relaxed);
    });
    let outcome = c
        .run(
            "SELECT a.n, b.n FROM dbo.events a CROSS JOIN dbo.events b CROSS JOIN dbo.events c\nSELECT 1",
            &options(100_000, Some(100)),
            &stop,
        )
        .await
        .unwrap();
    assert_eq!(outcome.statements[0].status, Status::Cancelled);
    assert!(!outcome.connection_lost);
    let outcome = run(&mut c, "SELECT 8").await;
    assert_eq!(cells(&outcome, 0, 0), vec![vec![Some("8".to_string())]]);

    // One query is cut off at the limit, on the server.
    let started = Instant::now();
    let outcome = run_with(
        &mut c,
        "SELECT a.n FROM dbo.events a CROSS JOIN dbo.events b CROSS JOIN dbo.events c",
        options(10, Some(100)),
    )
    .await;
    ok(&outcome);
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "{:?}",
        started.elapsed()
    );
    let result = &outcome.statements[0].results[0];
    assert!(result.capped);
    assert_eq!(result.rows.len(), 10);

    // A batch of several queries is read to its end, so the later ones still run.
    let outcome = run_with(
        &mut c,
        "SELECT n FROM dbo.events\nSELECT COUNT(*) FROM dbo.events",
        options(10, Some(100)),
    )
    .await;
    ok(&outcome);
    let results = &outcome.statements[0].results;
    assert!(results[0].capped);
    assert_eq!(results[1].rows, vec![vec![Some("250".to_string())]]);
    let outcome = run(&mut c, "SELECT 9").await;
    assert_eq!(cells(&outcome, 0, 0), vec![vec![Some("9".to_string())]]);

    // The server ends the session: the run says so, and the next run needs a new console.
    let outcome = run(&mut c, "SELECT @@SPID").await;
    let spid = cells(&outcome, 0, 0)[0][0].clone().unwrap();
    let mut a = admin(&s.target).await;
    exec(&mut a, &format!("KILL {spid}")).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    let outcome = run(&mut c, "SELECT 1").await;
    assert!(outcome.connection_lost);
    assert!(!outcome.in_transaction);
    assert!(c
        .run("SELECT 1", &options(10, None), &AtomicBool::new(false))
        .await
        .is_err());

    drop(c);
    s.drop().await;
}

/// Stopping, or cutting a result off at the limit, sends the server an attention. With
/// `XACT_ABORT` on, an attention rolls back the open transaction: the limit then reads the
/// rest instead, and a Stop that took the transaction with it says so.
#[tokio::test]
async fn cancelling_minds_the_open_transaction() {
    let Some(s) = scratch().await else { return };
    let mut c = s.console().await;
    let big = "SELECT a.n FROM dbo.events a CROSS JOIN dbo.events b";

    // Stop during a guarded batch: the guard's transaction is rolled back, nothing is left
    // open, and the connection is usable.
    let stop = Arc::new(AtomicBool::new(false));
    let flag = stop.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(500)).await;
        flag.store(true, Ordering::Relaxed);
    });
    let outcome = c
        .run(
            "INSERT INTO dbo.events VALUES (5001, 'w')\nWAITFOR DELAY '00:00:20'",
            &options(10, Some(100)),
            &stop,
        )
        .await
        .unwrap();
    let stopped = &outcome.statements[0];
    assert_eq!(stopped.kind, Kind::Dml);
    assert_eq!(stopped.status, Status::Cancelled);
    assert!(!outcome.in_transaction);
    assert!(!outcome.connection_lost);
    assert_eq!(
        s.number("SELECT COUNT(*) FROM dbo.events WHERE n = 5001")
            .await,
        0
    );
    let outcome = run(&mut c, "SELECT @@TRANCOUNT").await;
    assert_eq!(cells(&outcome, 0, 0), vec![vec![Some("0".to_string())]]);

    // XACT_ABORT on, a transaction open: a long result is not cut off on the server.
    run(&mut c, "SET XACT_ABORT ON").await;
    run(&mut c, "BEGIN TRANSACTION").await;
    run(&mut c, "INSERT INTO dbo.events VALUES (5002, 'kept')").await;
    let outcome = run_with(&mut c, big, options(10, Some(100))).await;
    ok(&outcome);
    assert!(outcome.statements[0].results[0].capped);
    assert!(outcome.in_transaction);
    let outcome = run(
        &mut c,
        "SELECT @@TRANCOUNT, COUNT(*) FROM dbo.events WHERE n = 5002",
    )
    .await;
    assert_eq!(
        cells(&outcome, 0, 0),
        vec![vec![Some("1".to_string()), Some("1".to_string())]]
    );

    // Stop then takes the transaction with it, and the outcome says so.
    let stop = Arc::new(AtomicBool::new(false));
    let flag = stop.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(500)).await;
        flag.store(true, Ordering::Relaxed);
    });
    let outcome = c
        .run("WAITFOR DELAY '00:00:20'", &options(10, Some(100)), &stop)
        .await
        .unwrap();
    let stopped = &outcome.statements[0];
    assert_eq!(stopped.status, Status::Cancelled);
    assert!(!outcome.in_transaction);
    assert!(
        stopped.message.as_deref().unwrap().contains("rolled back"),
        "{:?}",
        stopped.message
    );
    assert_eq!(
        s.number("SELECT COUNT(*) FROM dbo.events WHERE n = 5002")
            .await,
        0
    );
    run(&mut c, "SET XACT_ABORT OFF").await;

    drop(c);
    s.drop().await;
}

/// Types the grid has the server render as text come to a query tab as they are stored, and
/// must all come through the driver.
#[tokio::test]
async fn every_type_comes_through_the_driver() {
    let Some(s) = scratch().await else { return };
    let mut c = s.console().await;
    let outcome = run(
        &mut c,
        "CREATE TABLE dbo.kinds (
           id int PRIMARY KEY,
           variant sql_variant NULL,
           place geography NULL,
           node hierarchyid NULL,
           rv rowversion,
           old_text text NULL,
           old_ntext ntext NULL,
           old_image image NULL,
           long_n nvarchar(max) NULL,
           long_b varbinary(max) NULL,
           thai varchar(20) COLLATE Thai_CI_AS NULL,
           fixed char(4) NULL
         )",
    )
    .await;
    ok(&outcome);
    let outcome = run(
        &mut c,
        "INSERT INTO dbo.kinds (id, variant, place, node, old_text, old_ntext, old_image, long_n,
           long_b, thai, fixed)
         VALUES (1, SERVERPROPERTY('ProductVersion'), geography::Point(13.75, 100.5, 4326),
           hierarchyid::Parse('/1/2/'), 'old', N'เก่า', 0x0102,
           REPLICATE(CONVERT(nvarchar(max), N'ก'), 5000), CONVERT(varbinary(max), REPLICATE(CONVERT(varchar(max), 'z'), 9000)),
           N'สวัสดี', 'ab'),
           (2, CAST(12.5 AS decimal(5,2)), NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL)",
    )
    .await;
    ok(&outcome);
    let outcome = run(&mut c, "SELECT * FROM dbo.kinds ORDER BY id").await;
    ok(&outcome);
    let rows = cells(&outcome, 0, 0);
    let result = &outcome.statements[0].results[0];
    let whole = c.result(result.id).unwrap().rows[0].clone();
    let first = &rows[0];
    let version = first[1].clone().unwrap();
    assert!(
        version.chars().next().unwrap().is_ascii_digit(),
        "{version}"
    );
    let theirs = run(
        &mut c,
        "SELECT CONVERT(varchar(max), CAST(place AS varbinary(max)), 1),
           CONVERT(varchar(max), CAST(node AS varbinary(max)), 1), CONVERT(varchar(max), CAST(rv AS varbinary(8)), 1)
         FROM dbo.kinds WHERE id = 1",
    )
    .await;
    let theirs = &cells(&theirs, 0, 0)[0];
    assert_eq!(first[2], theirs[0]);
    assert_eq!(first[3], theirs[1]);
    assert_eq!(first[4], theirs[2]);
    assert_eq!(first[5].as_deref(), Some("old"));
    assert_eq!(first[6].as_deref(), Some("เก่า"));
    assert_eq!(first[7].as_deref(), Some("0x0102"));
    // Long values are cut in the preview and whole in what the tab keeps for export.
    assert!(result.truncated.contains(&[0, 8]) && result.truncated.contains(&[0, 9]));
    assert_eq!(whole[8].as_ref().unwrap().chars().count(), 5000);
    let bytes = whole[9].as_ref().unwrap();
    assert!(bytes.starts_with("0x7A7A"), "{}", &bytes[..10]);
    assert_eq!(bytes.len(), 2 + 9000 * 2);
    assert_eq!(first[10].as_deref(), Some("สวัสดี"));
    assert_eq!(first[11].as_deref(), Some("ab  "));
    assert_eq!(rows[1][1].as_deref(), Some("12.50"));
    let types: Vec<_> = outcome.statements[0].results[0]
        .columns
        .iter()
        .map(|c| c.type_name.as_str())
        .collect();
    assert_eq!(
        types,
        [
            "int",
            "sql_variant",
            "udt",
            "udt",
            "binary",
            "text",
            "ntext",
            "image",
            "nvarchar",
            "varbinary",
            "varchar",
            "char"
        ]
    );

    drop(c);
    s.drop().await;
}

#[tokio::test]
async fn what_reads_for_claude_stays_refused() {
    let Some(s) = scratch().await else { return };
    let unsupported = |what: &str, e: Option<Error>| match e {
        Some(Error::Unsupported(m)) => assert!(m.contains("SQL Server"), "{what}: {m}"),
        other => panic!("{what}: {other:?}"),
    };
    // The reader behind Claude's queries, view previews, EXPLAIN and stoppable lookups.
    unsupported("reader", s.session.open_reader(Some(&s.db)).await.err());
    let never = AtomicBool::new(false);
    assert!(matches!(
        s.session
            .explain(Some(&s.db), "SELECT 1", false, &never)
            .await,
        Err(Error::Unsupported(_))
    ));
    unsupported(
        "agent read",
        puricat_core::agent_tools::read_rows(&s.session, &s.db, "SELECT 1", 10, &never)
            .await
            .err(),
    );
    // A query tab's own connection does not read for others either.
    let mut console = s.console().await;
    assert!(console.read_only("SELECT 1", 10, &never).await.is_err());
    assert_eq!(s.number("SELECT COUNT(*) FROM dbo.events").await, 250);

    drop(console);
    s.drop().await;
}
