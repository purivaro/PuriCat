//! A table copied into another database of the same kind gives back the same rows, with its
//! keys, foreign keys, indexes and triggers in place afterwards; a copy that would leave a
//! broken or clashing table is refused before anything runs. Every database created here is
//! named `puricat_it_<random>` and dropped.

use puricat_core::db::{dump, table_copy, Session, TableRef};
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

/// The copy as the window runs it: plan, create, pages of `page` rows, then what comes after.
async fn copy(
    session: &Session,
    table: &TableRef,
    database: &str,
    page: usize,
) -> Vec<table_copy::Unapplied> {
    let plan = table_copy::plan(session, table, session, database, true)
        .await
        .unwrap_or_else(|e| panic!("plan of {}: {e}", table.name));
    table_copy::create(session, &plan).await.unwrap();
    let mut offset = 0u64;
    let mut cursor = dump::Cursor::default();
    loop {
        let read = table_copy::copy_page(session, table, session, &plan, offset, &mut cursor, page)
            .await
            .unwrap();
        offset += read as u64;
        if read < page {
            break;
        }
    }
    table_copy::finish(session, &plan).await
}

/// Every row of a table, every column, as the copy reads them: the same reading on both sides.
async fn all_rows(session: &Session, table: &TableRef) -> Vec<Vec<Option<String>>> {
    let meta = session.describe_table(table).await.unwrap();
    let computed = session.computed_columns(table).await.unwrap();
    session
        .dump_page(table, &meta, &computed, 0, None, dump::MAX_PAGE)
        .await
        .unwrap()
}

async fn refusal(session: &Session, table: &TableRef, database: &str) -> String {
    match table_copy::plan(session, table, session, database, true).await {
        Ok(_) => panic!("the copy of {} was not refused", table.name),
        Err(e) => e.to_string(),
    }
}

#[tokio::test]
async fn mysql_table_copies_into_another_database() {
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
        let mut conn = sqlx::MySqlConnection::connect_with(&opts.clone().database(&da)).await.unwrap();
        conn.execute("SET time_zone = '+07:00', sql_mode = 'NO_AUTO_VALUE_ON_ZERO'").await.unwrap();
        conn.execute(
            "CREATE TABLE customers (id INT PRIMARY KEY, name VARCHAR(40) NOT NULL); \
             INSERT INTO customers VALUES (1, 'หนึ่ง'), (2, 'two'); \
             CREATE TABLE orders (id INT AUTO_INCREMENT PRIMARY KEY, customer_id INT NULL, parent INT NULL, \
               note TEXT NULL, raw VARBINARY(8) NULL, seen TIMESTAMP(3) NULL, pt POINT NULL, amount DECIMAL(8,2) NULL, \
               twice DECIMAL(9,2) AS (amount * 2) VIRTUAL, KEY by_note (note(10)), \
               CONSTRAINT fk_customer FOREIGN KEY (customer_id) REFERENCES customers (id), \
               CONSTRAINT fk_parent FOREIGN KEY (parent) REFERENCES orders (id)); \
             SET FOREIGN_KEY_CHECKS = 0; \
             INSERT INTO orders (id, customer_id, parent, note, raw, seen, pt, amount) VALUES \
               (0, 1, 3, 'a\\\\b ''q'' ; --', 0x00FF, '2026-12-13 01:02:03.456', ST_GeomFromText('POINT(1 2)'), 1.25), \
               (1, 2, NULL, NULL, NULL, '0000-00-00 00:00:00', NULL, NULL); \
             SET FOREIGN_KEY_CHECKS = 1;",
        )
        .await
        .unwrap();
        for i in 0..20 {
            conn.execute(format!("INSERT INTO orders (customer_id, note, amount) VALUES (1, 'row {i}', {i}.5)").as_str())
                .await
                .unwrap();
        }
        let session = Session::connect(&profile, password.as_deref()).await.unwrap();
        let orders = TableRef { database: da.clone(), schema: None, name: "orders".into() };
        let customers = TableRef { name: "customers".into(), ..orders.clone() };

        // Its foreign key refers to a table the target does not have: nothing runs.
        let missing = refusal(&session, &orders, &db_).await;
        assert!(missing.contains(&format!("{db_}.customers")) && missing.contains("Copy that table first"), "{missing}");
        let listing = format!("SELECT TABLE_NAME FROM information_schema.TABLES WHERE TABLE_SCHEMA = '{db_}'");
        let mut looking = admin_of(&opts).await;
        let tables: Vec<String> = sqlx::query_scalar(&listing).fetch_all(&mut looking).await.unwrap();
        assert!(tables.is_empty(), "a refused copy made {tables:?}");

        assert_eq!(copy(&session, &customers, &db_, 7).await, []);
        assert_eq!(copy(&session, &orders, &db_, 7).await, []);
        for table in [&customers, &orders] {
            let there = TableRef { database: db_.clone(), ..table.clone() };
            assert_eq!(all_rows(&session, &there).await, all_rows(&session, table).await, "{}", table.name);
        }
        assert_eq!(all_rows(&session, &orders).await.len(), 22);

        // The same moment, the key 0, the foreign keys and the index; the next key after the largest.
        let mut into = sqlx::MySqlConnection::connect_with(&opts.clone().database(&db_)).await.unwrap();
        let moment: (String, String) = sqlx::query_as("SELECT CAST(UNIX_TIMESTAMP(seen) AS CHAR), CAST(twice AS CHAR) FROM orders WHERE id = 0")
            .fetch_one(&mut into)
            .await
            .unwrap();
        assert_eq!(moment, ("1797098523.456".to_string(), "2.50".to_string()));
        into.execute("INSERT INTO orders (customer_id) VALUES (2)").await.unwrap();
        let next: (i64,) = sqlx::query_as("SELECT MAX(id) FROM orders").fetch_one(&mut into).await.unwrap();
        assert_eq!(next.0, 22);
        assert!(into.execute("INSERT INTO orders (customer_id) VALUES (99)").await.is_err(), "the foreign key holds");
        let indexed: (i64,) = sqlx::query_as("SELECT COUNT(*) FROM information_schema.STATISTICS WHERE TABLE_SCHEMA = DATABASE() AND TABLE_NAME = 'orders' AND INDEX_NAME = 'by_note'")
            .fetch_one(&mut into)
            .await
            .unwrap();
        assert_eq!(indexed.0, 1);

        // Now there: refused, as a table of another kind would be.
        let taken = refusal(&session, &orders, &db_).await;
        assert!(taken.contains("already has orders"), "{taken}");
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

async fn admin_of(opts: &sqlx::mysql::MySqlConnectOptions) -> sqlx::MySqlConnection {
    sqlx::MySqlConnection::connect_with(opts).await.unwrap()
}

#[tokio::test]
async fn postgres_table_copies_into_another_database() {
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
        let mut conn = sqlx::PgConnection::connect_with(&oa).await.unwrap();
        conn.execute(
            "CREATE SCHEMA app; \
             CREATE TABLE app.customers (id int PRIMARY KEY, name text NOT NULL); \
             CREATE UNIQUE INDEX customers_name ON app.customers (name); \
             INSERT INTO app.customers VALUES (1, 'หนึ่ง'), (2, 'two'); \
             CREATE TABLE app.items (id int GENERATED ALWAYS AS IDENTITY PRIMARY KEY, code serial, \
               customer int REFERENCES app.customers (id), parent int REFERENCES app.items (id), \
               owner text REFERENCES app.customers (name), \
               name text NOT NULL, raw bytea, at timestamptz, span interval, tags text[], amount numeric(8,2), \
               twice numeric GENERATED ALWAYS AS (amount * 2) STORED); \
             CREATE INDEX items_by_name ON app.items (name); \
             COMMENT ON TABLE app.items IS 'สินค้า'; \
             INSERT INTO app.items (customer, name, raw, at, span, tags, amount) VALUES \
               (1, $$O'Brien a\\b ; --$$, '\\x00ff', '2026-12-13 01:02:03.456+07', '1 day 02:03:04.5', '{\"x y\",z}', 1.25), \
               (2, 'two', NULL, NULL, NULL, NULL, NULL); \
             INSERT INTO app.items (customer, name) SELECT 1, 'row ' || g FROM generate_series(1, 20) g; \
             UPDATE app.items SET parent = 3 WHERE id = 1; \
             CREATE FUNCTION app.mark() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN NEW.name := NEW.name || '!'; RETURN NEW; END $$; \
             CREATE TRIGGER items_mark BEFORE INSERT ON app.items FOR EACH ROW EXECUTE FUNCTION app.mark();",
        )
        .await
        .unwrap();
        let session = Session::connect(&p, pw.as_deref()).await.unwrap();
        let items = TableRef { database: da.clone(), schema: Some("app".into()), name: "items".into() };
        let customers = TableRef { name: "customers".into(), ..items.clone() };

        // The table keeps its schema, which the target database must have.
        let no_schema = refusal(&session, &items, &db_).await;
        assert!(no_schema.contains("has no schema app"), "{no_schema}");
        let mut into = sqlx::PgConnection::connect_with(&ob).await.unwrap();
        into.execute("CREATE SCHEMA app").await.unwrap();
        let missing = refusal(&session, &items, &db_).await;
        assert!(missing.contains(&format!("{db_}.app.customers")), "{missing}");

        assert_eq!(copy(&session, &customers, &db_, 7).await, []);
        // The trigger's function is the schema's, not the table's: this target lacks it, so
        // its statement is refused and said to be, and everything else is there.
        let refused = copy(&session, &items, &db_, 7).await;
        assert_eq!(refused.len(), 1, "{refused:?}");
        assert!(refused[0].statement.starts_with("CREATE TRIGGER items_mark") && refused[0].error.contains("app.mark"), "{refused:?}");
        for table in [&customers, &items] {
            let there = TableRef { database: db_.clone(), ..table.clone() };
            assert_eq!(all_rows(&session, &there).await, all_rows(&session, table).await, "{}", table.name);
        }
        assert_eq!(all_rows(&session, &items).await.len(), 22);

        // Sequences past the rows, the foreign keys, the index and the comment in place.
        into.execute("INSERT INTO app.items (customer, name) VALUES (2, 'next')").await.unwrap();
        let next: (i32, i32, String) = sqlx::query_as("SELECT id, code, name FROM app.items WHERE name LIKE 'next%'").fetch_one(&mut into).await.unwrap();
        assert_eq!(next, (23, 23, "next".to_string()), "no trigger: it was not made");
        assert!(into.execute("UPDATE app.items SET parent = 999 WHERE id = 1").await.is_err(), "the foreign key holds");
        let around: (Option<String>, Option<String>) = sqlx::query_as(
            "SELECT to_regclass('app.items_by_name')::text, obj_description('app.items'::regclass, 'pg_class')",
        )
        .fetch_one(&mut into)
        .await
        .unwrap();
        assert_eq!(around, (Some("app.items_by_name".into()), Some("สินค้า".into())));
        // The unique index items' foreign key uses came with customers, so that key was added.
        let unique: (Option<String>,) = sqlx::query_as("SELECT to_regclass('app.customers_name')::text").fetch_one(&mut into).await.unwrap();
        assert_eq!(unique.0.as_deref(), Some("app.customers_name"));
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
async fn sqlite_table_copies_into_another_file() {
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
        let mut conn = sqlx::SqliteConnection::connect_with(&open(&pa))
            .await
            .unwrap();
        conn.execute(
            "PRAGMA foreign_keys = OFF; \
             CREATE TABLE parents (id INTEGER PRIMARY KEY, name TEXT); \
             INSERT INTO parents VALUES (1, 'หนึ่ง'); \
             CREATE TABLE kids (id INTEGER PRIMARY KEY AUTOINCREMENT, parent INTEGER REFERENCES parents (id), \
               up INTEGER REFERENCES kids (id), name TEXT NOT NULL, ratio REAL, raw BLOB, loose); \
             CREATE INDEX kids_by_name ON kids (name); \
             INSERT INTO kids (parent, up, name, ratio, raw, loose) VALUES (1, 3, 'O''Brien' || char(10) || '; --', 1e300, x'00FF', 7), \
               (1, NULL, 'two', 0.1 + 0.2, NULL, x''); \
             CREATE TRIGGER kids_mark AFTER INSERT ON kids BEGIN UPDATE kids SET name = name || '!' WHERE id = NEW.id; END;",
        )
        .await
        .unwrap();
        for i in 0..20 {
            conn.execute(
                format!("INSERT INTO kids (parent, name, loose) VALUES (1, 'row {i}', 'text {i}')")
                    .as_str(),
            )
            .await
            .unwrap();
        }
        conn.close().await.unwrap();
        drop(
            sqlx::SqliteConnection::connect_with(&open(&pb))
                .await
                .unwrap(),
        );
        let from = Session::connect(&profile(&pa), None).await.unwrap();
        let to = Session::connect(&profile(&pb), None).await.unwrap();
        let kids = TableRef {
            database: "main".into(),
            schema: None,
            name: "kids".into(),
        };
        let parents = TableRef {
            name: "parents".into(),
            ..kids.clone()
        };

        // Two files: the plan asks the target, the rows come from the source.
        let run = |table: TableRef| {
            let (from, to) = (&from, &to);
            async move {
                let plan = table_copy::plan(from, &table, to, "main", true).await?;
                table_copy::create(to, &plan).await?;
                let mut offset = 0;
                let mut cursor = dump::Cursor::default();
                loop {
                    let read =
                        table_copy::copy_page(from, &table, to, &plan, offset, &mut cursor, 7)
                            .await?;
                    offset += read as u64;
                    if read < 7 {
                        break;
                    }
                }
                Ok::<_, puricat_core::Error>(table_copy::finish(to, &plan).await)
            }
        };
        let missing = run(kids.clone()).await.unwrap_err().to_string();
        assert!(missing.contains("main.parents"), "{missing}");
        assert_eq!(run(parents.clone()).await.unwrap(), []);
        assert_eq!(run(kids.clone()).await.unwrap(), []);
        for table in [&parents, &kids] {
            assert_eq!(
                all_rows(&to, table).await,
                all_rows(&from, table).await,
                "{}",
                table.name
            );
        }
        assert_eq!(all_rows(&from, &kids).await.len(), 22);

        // The trigger came after the rows, and is there for the next one; each value kept its
        // storage class.
        let mut into = sqlx::SqliteConnection::connect_with(&open(&pb))
            .await
            .unwrap();
        into.execute("INSERT INTO kids (parent, name) VALUES (1, 'next')")
            .await
            .unwrap();
        let next: (i64, String) =
            sqlx::query_as("SELECT id, name FROM kids WHERE name LIKE 'next%'")
                .fetch_one(&mut into)
                .await
                .unwrap();
        assert_eq!(next, (23, "next!".to_string()));
        let classes: (String, String) = sqlx::query_as(
            "SELECT group_concat(typeof(raw)), group_concat(typeof(loose)) FROM kids WHERE id <= 2",
        )
        .fetch_one(&mut into)
        .await
        .unwrap();
        assert_eq!(classes, ("blob,null".into(), "integer,blob".into()));
        let indexed: (i64,) = sqlx::query_as(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'index' AND name = 'kids_by_name'",
        )
        .fetch_one(&mut into)
        .await
        .unwrap();
        assert_eq!(indexed.0, 1);
        let taken = run(kids.clone()).await.unwrap_err().to_string();
        assert!(taken.contains("already has kids"), "{taken}");
        from.close().await;
        to.close().await;
    };
    let result = tokio::spawn(outcome).await;
    for path in [&a, &b] {
        let _ = std::fs::remove_file(path);
    }
    result.unwrap();
}

/// A whole database (or schema) copied as the window runs it: every table made, then every
/// table's rows, then everything after the rows.
async fn copy_database(
    from: &Session,
    database: &str,
    schema: Option<&str>,
    to: &Session,
    target_database: &str,
) -> (Vec<String>, Vec<String>, Vec<table_copy::Unapplied>) {
    let plan = table_copy::plan_database(from, database, schema, to, target_database, true)
        .await
        .unwrap_or_else(|e| panic!("plan of {database}: {e}"));
    for table in &plan.tables {
        table_copy::create(to, table).await.unwrap();
    }
    for table in &plan.tables {
        let mut offset = 0u64;
        let mut cursor = dump::Cursor::default();
        loop {
            let read =
                table_copy::copy_page(from, &table.source, to, table, offset, &mut cursor, 5)
                    .await
                    .unwrap();
            offset += read as u64;
            if read < 5 {
                break;
            }
        }
    }
    let mut refused = Vec::new();
    for table in &plan.tables {
        refused.extend(table_copy::finish(to, table).await);
    }
    let names = plan.tables.iter().map(|t| t.source.name.clone()).collect();
    (names, plan.left_out, refused)
}

#[tokio::test]
async fn mysql_database_copies_with_tables_that_refer_to_each_other() {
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
        let mut conn = sqlx::MySqlConnection::connect_with(&opts.clone().database(&da)).await.unwrap();
        // `people` and `teams` refer to each other: no order of tables makes both keys.
        conn.execute(
            "SET FOREIGN_KEY_CHECKS = 0; \
             CREATE TABLE people (id INT PRIMARY KEY, name VARCHAR(40) NOT NULL, team INT NULL, \
               CONSTRAINT fk_team FOREIGN KEY (team) REFERENCES teams (id)); \
             CREATE TABLE teams (id INT PRIMARY KEY, name VARCHAR(40) NOT NULL, leader INT NULL, \
               CONSTRAINT fk_lead FOREIGN KEY (leader) REFERENCES people (id)); \
             INSERT INTO people VALUES (1, 'หนึ่ง', 10), (2, 'two', 20), (3, 'three', NULL); \
             INSERT INTO teams VALUES (10, 'red', 1), (20, 'blue', 2); \
             SET FOREIGN_KEY_CHECKS = 1; \
             CREATE VIEW leads AS SELECT t.name AS team, p.name AS leader FROM teams t JOIN people p ON p.id = t.leader;",
        )
        .await
        .unwrap();
        for i in 0..12 {
            conn.execute(format!("INSERT INTO people VALUES ({}, 'p{i}', 10)", 100 + i).as_str()).await.unwrap();
        }
        let session = Session::connect(&profile, password.as_deref()).await.unwrap();
        let (tables, left_out, refused) = copy_database(&session, &da, None, &session, &db_).await;
        assert_eq!((tables, left_out, refused), (vec!["people".to_string(), "teams".to_string()], vec!["leads".to_string()], vec![]));
        for name in ["people", "teams"] {
            let from = TableRef { database: da.clone(), schema: None, name: name.into() };
            let to = TableRef { database: db_.clone(), ..from.clone() };
            assert_eq!(all_rows(&session, &to).await, all_rows(&session, &from).await, "{name}");
        }
        let mut into = sqlx::MySqlConnection::connect_with(&opts.clone().database(&db_)).await.unwrap();
        assert!(into.execute("INSERT INTO people VALUES (99, 'x', 77)").await.is_err(), "the foreign key to teams holds");
        // Once copied, every table there is named at once.
        let again = table_copy::plan_database(&session, &da, None, &session, &db_, true).await.unwrap_err().to_string();
        assert!(again.contains("already has people, teams"), "{again}");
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
async fn postgres_schema_copies_with_tables_that_refer_to_each_other() {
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
        let mut conn = sqlx::PgConnection::connect_with(&oa).await.unwrap();
        conn.execute(
            "CREATE SCHEMA app; \
             CREATE TABLE app.people (id serial PRIMARY KEY, name text NOT NULL, team int); \
             CREATE TABLE app.teams (id int PRIMARY KEY, name text NOT NULL, lead int REFERENCES app.people (id)); \
             INSERT INTO app.people (name, team) VALUES ('หนึ่ง', 10), ('two', 20), ('three', NULL); \
             INSERT INTO app.teams VALUES (10, 'red', 1), (20, 'blue', 2); \
             ALTER TABLE app.people ADD CONSTRAINT people_team_fkey FOREIGN KEY (team) REFERENCES app.teams (id); \
             CREATE VIEW app.leads AS SELECT t.name AS team, p.name AS lead FROM app.teams t JOIN app.people p ON p.id = t.lead;",
        )
        .await
        .unwrap();
        let session = Session::connect(&p, pw.as_deref()).await.unwrap();
        let mut into = sqlx::PgConnection::connect_with(&ob).await.unwrap();
        into.execute("CREATE SCHEMA app").await.unwrap();
        let (tables, left_out, refused) = copy_database(&session, &da, Some("app"), &session, &db_).await;
        assert_eq!((tables, left_out, refused), (vec!["people".to_string(), "teams".to_string()], vec!["leads".to_string()], vec![]));
        for name in ["people", "teams"] {
            let from = TableRef { database: da.clone(), schema: Some("app".into()), name: name.into() };
            let to = TableRef { database: db_.clone(), ..from.clone() };
            assert_eq!(all_rows(&session, &to).await, all_rows(&session, &from).await, "{name}");
        }
        assert!(into.execute("UPDATE app.people SET team = 77 WHERE id = 3").await.is_err(), "the foreign key to teams holds");
        into.execute("INSERT INTO app.people (name) VALUES ('next')").await.unwrap();
        let next: (i32,) = sqlx::query_as("SELECT id FROM app.people WHERE name = 'next'").fetch_one(&mut into).await.unwrap();
        assert_eq!(next.0, 4, "the serial's sequence follows the rows");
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
async fn sqlite_file_copies_with_tables_that_refer_to_each_other() {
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
        let mut conn = sqlx::SqliteConnection::connect_with(&open(&pa))
            .await
            .unwrap();
        conn.execute(
            "PRAGMA foreign_keys = OFF; \
             CREATE TABLE people (id INTEGER PRIMARY KEY, name TEXT NOT NULL, team INTEGER REFERENCES teams (id)); \
             CREATE TABLE teams (id INTEGER PRIMARY KEY, name TEXT NOT NULL, lead INTEGER REFERENCES people (id)); \
             INSERT INTO people VALUES (1, 'หนึ่ง', 10), (2, 'two', 20), (3, 'three', NULL); \
             INSERT INTO teams VALUES (10, 'red', 1), (20, 'blue', 2); \
             CREATE VIEW leads AS SELECT t.name AS team, p.name AS lead FROM teams t JOIN people p ON p.id = t.lead;",
        )
        .await
        .unwrap();
        conn.close().await.unwrap();
        drop(
            sqlx::SqliteConnection::connect_with(&open(&pb))
                .await
                .unwrap(),
        );
        let from = Session::connect(&profile(&pa), None).await.unwrap();
        let to = Session::connect(&profile(&pb), None).await.unwrap();
        let (tables, left_out, refused) = copy_database(&from, "main", None, &to, "main").await;
        assert_eq!(
            (tables, left_out, refused),
            (
                vec!["people".to_string(), "teams".to_string()],
                vec!["leads".to_string()],
                vec![]
            )
        );
        for name in ["people", "teams"] {
            let table = TableRef {
                database: "main".into(),
                schema: None,
                name: name.into(),
            };
            assert_eq!(
                all_rows(&to, &table).await,
                all_rows(&from, &table).await,
                "{name}"
            );
        }
        from.close().await;
        to.close().await;
    };
    let result = tokio::spawn(outcome).await;
    for path in [&a, &b] {
        let _ = std::fs::remove_file(path);
    }
    result.unwrap();
}
