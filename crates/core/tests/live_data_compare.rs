//! Two tables' rows compared by their key: the counts and the samples are right, and the
//! script, run on the target, makes it give the same rows as the source. Every database
//! created here is named `puricat_it_<random>` and dropped.

use std::sync::atomic::AtomicBool;

use puricat_core::db::{data_compare, dump, Session, TableRef};
use puricat_core::model::{ConnectionProfile, Engine};
use serde_json::json;
use sqlx::{Connection, Executor};

fn target(engine: Engine, var: &str) -> Option<(ConnectionProfile, Option<String>)> {
    let spec = std::env::var(var).ok()?;
    let (user, rest) = spec.split_once('@')?;
    let (host, port) = rest.rsplit_once(':')?;
    let profile = serde_json::from_value(json!({
        "name": "integration", "engine": engine, "host": host,
        "port": port.parse::<u16>().ok()?, "username": user,
    }))
    .ok()?;
    Some((profile, std::env::var(format!("{var}_PASSWORD")).ok()))
}

fn scratch_name() -> String {
    format!(
        "puricat_it_{}",
        &uuid::Uuid::new_v4().simple().to_string()[..12]
    )
}

/// Every row of a table, every column, as the export reads them.
async fn all_rows(session: &Session, table: &TableRef) -> Vec<Vec<Option<String>>> {
    let meta = session.describe_table(table).await.unwrap();
    let computed = session.computed_columns(table).await.unwrap();
    session
        .dump_page(table, &meta, &computed, 0, None, dump::MAX_PAGE)
        .await
        .unwrap()
}

/// The comparison, then its script run on the target, then a comparison that finds nothing
/// to add or change.
async fn compare_and_sync(
    from_session: &Session,
    from: &TableRef,
    to_session: &Session,
    to: &TableRef,
    run: impl AsyncFnOnce(&str),
) -> data_compare::DataComparison {
    let stop = AtomicBool::new(false);
    let found = data_compare::compare(from_session, from, to_session, to, &stop)
        .await
        .unwrap();
    let script = found.script.clone().expect("a script");
    run(&script).await;
    let again = data_compare::compare(from_session, from, to_session, to, &stop)
        .await
        .unwrap();
    // The rows only in the target stay: their deletes are comments, offered again.
    let rest = again.script.clone().unwrap_or_default();
    assert_eq!(
        (
            again.only_in_source,
            again.different,
            again.only_in_target,
            rest.contains("INSERT") || rest.contains("UPDATE")
        ),
        (0, 0, found.only_in_target, false),
        "after the script: {again:?}\n{script}"
    );
    found
}

#[tokio::test]
async fn mysql_rows_compared_and_synced() {
    let Some((profile, password)) = target(Engine::Mysql, "PURICAT_TEST_MYSQL") else {
        eprintln!("skipped: PURICAT_TEST_MYSQL is not set");
        return;
    };
    let mut opts = sqlx::mysql::MySqlConnectOptions::new()
        .host(&profile.host)
        .port(profile.port)
        .username(&profile.username);
    if let Some(pw) = &password {
        opts = opts.password(pw);
    }
    let mut admin = sqlx::MySqlConnection::connect_with(&opts).await.unwrap();
    let (a, b) = (scratch_name(), scratch_name());
    for db in [&a, &b] {
        admin
            .execute(format!("CREATE DATABASE `{db}` CHARACTER SET utf8mb4").as_str())
            .await
            .unwrap();
    }
    let (da, db_) = (a.clone(), b.clone());
    let outcome = tokio::spawn(async move {
        let fixture = "CREATE TABLE items (id INT PRIMARY KEY, code VARCHAR(10), name TEXT, raw VARBINARY(4), seen TIMESTAMP(3) NULL, \
                         twice INT AS (id * 2) VIRTUAL)";
        for db in [&da, &db_] {
            let mut conn = sqlx::MySqlConnection::connect_with(&opts.clone().database(db)).await.unwrap();
            conn.execute(fixture).await.unwrap();
        }
        let mut conn = sqlx::MySqlConnection::connect_with(&opts.clone().database(&da)).await.unwrap();
        conn.execute("SET time_zone = '+07:00'").await.unwrap();
        for i in 1..=1205 {
            conn.execute(format!("INSERT INTO items (id, code, name, raw, seen) VALUES ({i}, 'c{i}', 'n{i}', 0x00FF, '2026-12-13 01:02:03.456')").as_str())
                .await
                .unwrap();
        }
        // The row the target lacks has a backslash and a line break: the script writes it in a
        // form no session setting reads otherwise.
        conn.execute("UPDATE items SET name = CONCAT('back\\\\slash', CHAR(10), 'line') WHERE id = 7").await.unwrap();
        // The target: the same rows but one missing, one changed (a quote, a backslash, NULL),
        // and one of its own.
        let mut there = sqlx::MySqlConnection::connect_with(&opts.clone().database(&db_)).await.unwrap();
        there.execute(format!("INSERT INTO items (id, code, name, raw, seen) SELECT id, code, name, raw, seen FROM `{da}`.items WHERE id <> 7").as_str())
            .await
            .unwrap();
        there.execute("UPDATE items SET name = 'it''s a\\\\b', raw = NULL WHERE id = 1100").await.unwrap();
        there.execute("INSERT INTO items (id, code) VALUES (5000, 'extra')").await.unwrap();
        let session = Session::connect(&profile, password.as_deref()).await.unwrap();
        let from = TableRef { database: da.clone(), schema: None, name: "items".into() };
        let to = TableRef { database: db_.clone(), ..from.clone() };
        let ob = opts.clone().database(&db_);
        let found = compare_and_sync(&session, &from, &session, &to, async |script: &str| {
            let mut conn = sqlx::MySqlConnection::connect_with(&ob).await.unwrap();
            conn.execute(script).await.unwrap_or_else(|e| panic!("{e}\n{script}"));
        })
        .await;
        assert_eq!((found.same, found.only_in_source, found.different, found.only_in_target), (1203, 1, 1, 1));
        assert_eq!(
            (found.samples.only_in_source.clone(), found.samples.different.clone(), found.samples.only_in_target.clone()),
            (vec!["7".to_string()], vec!["1100".to_string()], vec!["5000".to_string()])
        );
        assert_eq!(found.left_out, ["twice"]);
        let script = found.script.unwrap();
        assert!(script.contains("UPDATE `items` SET `name` = 'n1100', `raw` = X'00FF' WHERE `id` = 1100;"), "{script}");
        assert!(script.contains("-- DELETE FROM `items` WHERE `id` = 5000;"), "{script}");
        assert!(!script.contains("SET SESSION") && script.contains("_utf8mb4 X'"), "no session settings; the name in hex: {script}");
        // The extra row stays (its delete is a comment); every other row is the same now.
        let (rows_a, mut rows_b) = (all_rows(&session, &from).await, all_rows(&session, &to).await);
        rows_b.retain(|r| r[0].as_deref() != Some("5000"));
        assert_eq!(rows_b, rows_a);
        session.close().await;
    })
    .await;
    for db in [&a, &b] {
        admin
            .execute(format!("DROP DATABASE IF EXISTS `{db}`").as_str())
            .await
            .unwrap();
    }
    outcome.unwrap();
}

#[tokio::test]
async fn postgres_rows_compared_and_synced() {
    let Some((profile, password)) = target(Engine::Postgres, "PURICAT_TEST_POSTGRES") else {
        eprintln!("skipped: PURICAT_TEST_POSTGRES is not set");
        return;
    };
    let opts = |database: &str| {
        let mut o = sqlx::postgres::PgConnectOptions::new()
            .host(&profile.host)
            .port(profile.port)
            .username(&profile.username)
            .database(database);
        if let Some(pw) = &password {
            o = o.password(pw);
        }
        o
    };
    let mut admin = sqlx::PgConnection::connect_with(&opts("postgres"))
        .await
        .unwrap();
    let (a, b) = (scratch_name(), scratch_name());
    for db in [&a, &b] {
        admin
            .execute(format!("CREATE DATABASE \"{db}\"").as_str())
            .await
            .unwrap();
    }
    let (oa, ob, da, db_) = (opts(&a), opts(&b), a.clone(), b.clone());
    let (p, pw) = (profile.clone(), password.clone());
    let outcome = tokio::spawn(async move {
        // A key of two columns, an identity column that is not the key, an array, an interval.
        let fixture = "CREATE SCHEMA app; \
             CREATE TABLE app.lines (region text, n int, id int GENERATED ALWAYS AS IDENTITY, tags text[], span interval, \
               note text, PRIMARY KEY (region, n));";
        let mut ca = sqlx::PgConnection::connect_with(&oa).await.unwrap();
        let mut cb = sqlx::PgConnection::connect_with(&ob).await.unwrap();
        ca.execute(fixture).await.unwrap();
        cb.execute(fixture).await.unwrap();
        ca.execute(
            "INSERT INTO app.lines (region, n, tags, span, note) \
             SELECT r, g, ARRAY['x y', 'z'], '1 day 02:03:04', 'note ' || g FROM unnest(ARRAY['north', 'ใต้']) r, generate_series(1, 700) g",
        )
        .await
        .unwrap();
        cb.execute(
            "INSERT INTO app.lines (region, n, tags, span, note) \
             SELECT r, g, ARRAY['x y', 'z'], '1 day 02:03:04', 'note ' || g FROM unnest(ARRAY['north', 'ใต้']) r, generate_series(1, 700) g \
               WHERE NOT (r = 'ใต้' AND g = 3); \
             UPDATE app.lines SET tags = NULL, note = $$O'Brien$$ WHERE region = 'north' AND n = 650; \
             INSERT INTO app.lines (region, n) VALUES ('east', 1);",
        )
        .await
        .unwrap();
        // The changed row's source text has a backslash: an E'' string in the script.
        ca.execute("UPDATE app.lines SET note = $$back\\slash$$ WHERE region = 'north' AND n = 650").await.unwrap();
        let session = Session::connect(&p, pw.as_deref()).await.unwrap();
        let from = TableRef { database: da.clone(), schema: Some("app".into()), name: "lines".into() };
        let to = TableRef { database: db_.clone(), ..from.clone() };
        let found = compare_and_sync(&session, &from, &session, &to, async |script: &str| {
            let mut conn = sqlx::PgConnection::connect_with(&ob).await.unwrap();
            conn.execute(script).await.unwrap_or_else(|e| panic!("{e}\n{script}"));
        })
        .await;
        // Each side numbered its rows with the identity column, which the server sets itself:
        // not compared, and said so.
        assert_eq!(found.left_out, ["id"]);
        assert_eq!((found.same, found.only_in_source, found.different, found.only_in_target), (1398, 1, 1, 1), "{found:?}");
        assert!(found.samples.only_in_source == ["ใต้, 3"] && found.samples.different == ["north, 650"] && found.samples.only_in_target == ["east, 1"], "{:?}", found.samples);
        let script = found.script.unwrap();
        assert!(script.contains("-- DELETE FROM \"app\".\"lines\" WHERE \"region\" = 'east' AND \"n\" = 1;"), "{script}");
        session.close().await;
    })
    .await;
    for db in [&a, &b] {
        admin
            .execute(format!("DROP DATABASE IF EXISTS \"{db}\" WITH (FORCE)").as_str())
            .await
            .unwrap();
    }
    outcome.unwrap();
}

#[tokio::test]
async fn sqlite_rows_compared_and_synced() {
    use sqlx::sqlite::SqliteConnectOptions;
    let dir = std::env::temp_dir();
    let (a, b) = (
        dir.join(format!("{}.sqlite", scratch_name())),
        dir.join(format!("{}.sqlite", scratch_name())),
    );
    let open = |path: &std::path::Path| {
        SqliteConnectOptions::new()
            .filename(path)
            .create_if_missing(true)
    };
    let profile = |path: &std::path::Path| {
        serde_json::from_value::<ConnectionProfile>(json!({
            "name": "file", "engine": "sqlite", "file": path.to_string_lossy(), "connectTimeoutSecs": 1,
        }))
        .unwrap()
        .normalized()
        .unwrap()
    };
    let (pa, pb) = (a.clone(), b.clone());
    let outcome = async move {
        let fixture = "CREATE TABLE kv (k TEXT PRIMARY KEY, v, ratio REAL)";
        let mut ca = sqlx::SqliteConnection::connect_with(&open(&pa))
            .await
            .unwrap();
        let mut cb = sqlx::SqliteConnection::connect_with(&open(&pb))
            .await
            .unwrap();
        ca.execute(fixture).await.unwrap();
        cb.execute(fixture).await.unwrap();
        ca.execute("INSERT INTO kv VALUES ('a', 1, 0.1 + 0.2), ('b''q', x'00', 1e300), ('c', 'text', NULL)").await.unwrap();
        // The same value in another storage class is a difference: 1 is not '1'.
        cb.execute(
            // The row only the target has holds a line break in its key, then a statement: its
            // delete, written as a comment, must stay one on every line.
            "INSERT INTO kv VALUES ('a', '1', 0.1 + 0.2), ('c', 'text', NULL), ('d' || char(10) || 'DROP TABLE kv; --', 4, NULL)",
        )
        .await
        .unwrap();
        ca.close().await.unwrap();
        cb.close().await.unwrap();
        let from_session = Session::connect(&profile(&pa), None).await.unwrap();
        let to_session = Session::connect(&profile(&pb), None).await.unwrap();
        let table = TableRef {
            database: "main".into(),
            schema: None,
            name: "kv".into(),
        };
        let opened = open(&pb);
        let found = compare_and_sync(
            &from_session,
            &table,
            &to_session,
            &table,
            async |script: &str| {
                let mut conn = sqlx::SqliteConnection::connect_with(&opened).await.unwrap();
                conn.execute(script)
                    .await
                    .unwrap_or_else(|e| panic!("{e}\n{script}"));
            },
        )
        .await;
        assert_eq!(
            (
                found.same,
                found.only_in_source,
                found.different,
                found.only_in_target
            ),
            (1, 1, 1, 1)
        );
        assert_eq!(found.samples.only_in_source, ["'b''q'"]);
        let script = found.script.unwrap();
        assert!(
            script.contains("UPDATE \"kv\" SET \"v\" = 1 WHERE \"k\" = 'a';")
                && script.starts_with("-- Make main.kv like main.kv"),
            "{script}"
        );
        assert!(
            script
                .lines()
                .filter(|l| l.contains("DROP TABLE"))
                .all(|l| l.starts_with("-- ")),
            "a key's line break ended the comment: {script}"
        );
        from_session.close().await;
        to_session.close().await;
    };
    let result = tokio::spawn(outcome).await;
    for path in [&a, &b] {
        let _ = std::fs::remove_file(path);
    }
    result.unwrap();
}
