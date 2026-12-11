//! Structure compare against real servers: two MySQL databases, two PostgreSQL schemas, made
//! with known differences. Every database created here is named `puricat_it_<random>` and
//! dropped again.

use puricat_core::db::compare::{compare, Comparison, Shape};
use puricat_core::db::compare_script::{script, Side};
use puricat_core::db::console::{RunOptions, Status};
use puricat_core::db::Session;
use puricat_core::model::{ConnectionProfile, Engine};
use serde_json::json;
use sqlx::{Connection, Executor};
use std::sync::atomic::AtomicBool;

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

/// What both engines must find: `orders` differs in two columns' type and NULL, one column
/// each side has alone, and the foreign key's action; the renamed index is the same index.
fn check(c: &Comparison) {
    assert_eq!(c.only_a, ["only_a"]);
    assert_eq!(c.only_b, ["only_b"]);
    assert_eq!(c.same, ["customers"]);
    assert_eq!(c.views_only_a, ["v_a"]);
    assert!(c.views_only_b.is_empty());
    let [orders] = c.changed.as_slice() else {
        panic!("{c:#?}")
    };
    assert_eq!(orders.name, "orders");
    let columns: Vec<(&str, bool, bool, Vec<&str>)> = orders
        .columns
        .iter()
        .map(|x| {
            (
                x.name.as_str(),
                x.a.is_some(),
                x.b.is_some(),
                x.fields.clone(),
            )
        })
        .collect();
    assert_eq!(
        columns,
        [
            ("total", true, true, vec!["type", "nullable"]),
            ("note", true, false, vec![]),
            ("extra_col", false, true, vec![])
        ]
    );
    assert!(orders.indexes.is_empty(), "{:#?}", orders.indexes);
    let actions: Vec<(bool, &str)> = orders
        .foreign_keys
        .iter()
        .map(|k| {
            (
                k.a.is_some(),
                k.a.as_ref().or(k.b.as_ref()).unwrap().on_delete.as_str(),
            )
        })
        .collect();
    assert_eq!(actions, [(true, "CASCADE"), (false, "SET NULL")]);
}

#[tokio::test]
async fn mysql_compare_two_databases() {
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
    let (da, db) = (a.clone(), b.clone());
    let outcome = tokio::spawn(async move {
        let mut ca = sqlx::MySqlConnection::connect_with(&opts.clone().database(&da)).await.unwrap();
        for sql in [
            "CREATE TABLE customers (id INT PRIMARY KEY, name VARCHAR(80) NOT NULL)",
            "CREATE TABLE orders (id INT AUTO_INCREMENT PRIMARY KEY, customer_id INT, total DECIMAL(12,2) NOT NULL, \
               status VARCHAR(20) DEFAULT 'new', note TEXT COMMENT 'ห้ามว่าง', INDEX by_status (status), \
               CONSTRAINT fk_c FOREIGN KEY (customer_id) REFERENCES customers (id) ON DELETE CASCADE)",
            "CREATE TABLE only_a (x INT)",
            "CREATE VIEW v_a AS SELECT 1 AS one",
        ] {
            ca.execute(sql).await.unwrap();
        }
        let mut cb = sqlx::MySqlConnection::connect_with(&opts.database(&db)).await.unwrap();
        for sql in [
            "CREATE TABLE customers (id INT PRIMARY KEY, name VARCHAR(80) NOT NULL)",
            "CREATE TABLE orders (id INT AUTO_INCREMENT PRIMARY KEY, customer_id INT, total DECIMAL(14,2) NULL, \
               status VARCHAR(20) DEFAULT 'new', extra_col INT, INDEX status_idx (status), \
               CONSTRAINT other_name FOREIGN KEY (customer_id) REFERENCES customers (id) ON DELETE SET NULL)",
            "CREATE TABLE only_b (y INT)",
        ] {
            cb.execute(sql).await.unwrap();
        }
        let session = Session::connect(&profile, password.as_deref()).await.unwrap();
        let left = session.structure(&da, None).await.unwrap();
        let right = session.structure(&db, None).await.unwrap();
        // The comment is read whole, Thai and all.
        let note = left.tables.iter().find(|t| t.name == "orders").unwrap().columns.iter().find(|c| c.name == "note").unwrap();
        assert_eq!(note.comment.as_deref(), Some("ห้ามว่าง"));
        check(&compare(&left, &right));
        assert_eq!(compare(&left, &left), Comparison { same: vec!["customers".into(), "only_a".into(), "orders".into()], ..Default::default() });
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
async fn postgres_compare_two_schemas() {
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
    let db = scratch_name();
    admin
        .execute(format!("CREATE DATABASE \"{db}\"").as_str())
        .await
        .unwrap();
    let (d, o) = (db.clone(), opts(&db));
    let (p, pw) = (profile.clone(), password.clone());
    let outcome = tokio::spawn(async move {
        let mut conn = sqlx::PgConnection::connect_with(&o).await.unwrap();
        conn.execute(
            "CREATE SCHEMA a; CREATE SCHEMA b; \
             CREATE TABLE a.customers (id integer PRIMARY KEY, name varchar(80) NOT NULL); \
             CREATE TABLE a.orders (id integer GENERATED BY DEFAULT AS IDENTITY PRIMARY KEY, customer_id integer \
               CONSTRAINT fk_c REFERENCES a.customers (id) ON DELETE CASCADE, total numeric(12,2) NOT NULL, \
               status varchar(20) DEFAULT 'new', note text); \
             COMMENT ON COLUMN a.orders.note IS 'ห้ามว่าง'; \
             CREATE INDEX by_status ON a.orders (status); CREATE INDEX recent ON a.orders (id) WHERE total > 0; \
             CREATE TABLE a.only_a (x integer); CREATE VIEW a.v_a AS SELECT 1 AS one; \
             CREATE TABLE b.customers (id integer PRIMARY KEY, name varchar(80) NOT NULL); \
             CREATE TABLE b.orders (id integer GENERATED BY DEFAULT AS IDENTITY PRIMARY KEY, customer_id integer \
               CONSTRAINT other_name REFERENCES b.customers (id) ON DELETE SET NULL, total numeric(14,2), \
               status varchar(20) DEFAULT 'new', extra_col integer); \
             CREATE INDEX status_idx ON b.orders (status); CREATE INDEX recent_too ON b.orders (id) WHERE total > 0; \
             CREATE TABLE b.only_b (y integer);",
        )
        .await
        .unwrap();
        let session = Session::connect(&p, pw.as_deref()).await.unwrap();
        let left = session.structure(&d, Some("a")).await.unwrap();
        let right = session.structure(&d, Some("b")).await.unwrap();
        let orders = left.tables.iter().find(|t| t.name == "orders").unwrap();
        assert_eq!(orders.columns[0].extra, "identity by default");
        assert!(orders.indexes.iter().any(|i| i.predicate.as_deref() == Some("(total > (0)::numeric)")), "{:?}", orders.indexes);
        check(&compare(&left, &right));
        assert!(session.structure(&d, None).await.is_err());
        session.close().await;
    })
    .await;
    admin
        .execute(format!("DROP DATABASE IF EXISTS \"{db}\" WITH (FORCE)").as_str())
        .await
        .unwrap();
    outcome.unwrap();
}

/// Run a script on `database` through a query tab's console; every statement must succeed.
async fn run_in_console(session: &Session, database: &str, sql: &str, expected: usize) {
    let mut console = session.open_console(Some(database)).await.unwrap();
    let options: RunOptions =
        serde_json::from_value(json!({ "maxRows": 100, "changeLimit": null })).unwrap();
    let outcome = console
        .run(sql, &options, &AtomicBool::new(false))
        .await
        .unwrap();
    for s in &outcome.statements {
        assert_eq!(s.status, Status::Ok, "{}\n{:?}", s.sql, s.message);
    }
    assert_eq!(
        (outcome.statements.len(), outcome.skipped),
        (expected, 0),
        "{sql}"
    );
}

/// After the script: B is like A but for what the script leaves, on purpose, as notes.
fn check_after(after: &Comparison, extra_key: &str) {
    assert!(after.only_a.is_empty(), "{after:#?}");
    assert_eq!(after.only_b, ["only_b"]);
    assert_eq!(after.views_only_a, ["v_a"]);
    let [orders] = after.changed.as_slice() else {
        panic!("{after:#?}")
    };
    assert_eq!(orders.name, "orders");
    let columns: Vec<(&str, bool, bool)> = orders
        .columns
        .iter()
        .map(|c| (c.name.as_str(), c.a.is_some(), c.b.is_some()))
        .collect();
    assert_eq!(columns, [("extra_col", false, true)], "{after:#?}");
    assert!(orders.indexes.is_empty(), "{:#?}", orders.indexes);
    let keys: Vec<(bool, &str)> = orders
        .foreign_keys
        .iter()
        .map(|k| {
            (
                k.a.is_some(),
                k.b.as_ref().map(|b| b.name.as_str()).unwrap_or(""),
            )
        })
        .collect();
    assert_eq!(keys, [(false, extra_key)], "{:#?}", orders.foreign_keys);
}

fn side<'a>(shape: &'a Shape, database: &'a str, schema: Option<&'a str>) -> Side<'a> {
    Side {
        shape,
        database,
        schema,
        label: database,
    }
}

#[tokio::test]
async fn mysql_script_makes_b_like_a() {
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
    let (da, db) = (a.clone(), b.clone());
    let outcome = tokio::spawn(async move {
        let mut ca = sqlx::MySqlConnection::connect_with(&opts.clone().database(&da)).await.unwrap();
        for sql in [
            "CREATE TABLE customers (id INT PRIMARY KEY, name VARCHAR(80) NOT NULL)",
            "CREATE TABLE orders (id INT AUTO_INCREMENT PRIMARY KEY, customer_id INT, code VARCHAR(20) NOT NULL, \
               total DECIMAL(12,2) NOT NULL, status VARCHAR(20) DEFAULT 'new', note TEXT COMMENT 'ห้ามว่าง', \
               INDEX by_status (status), UNIQUE INDEX by_code (code), \
               CONSTRAINT fk_c FOREIGN KEY (customer_id) REFERENCES customers (id) ON DELETE CASCADE)",
            // Only in A: what a new table can hold.
            "CREATE TABLE posts (id INT AUTO_INCREMENT PRIMARY KEY, customer_id INT NOT NULL, \
               title VARCHAR(200) CHARACTER SET utf8mb4 COLLATE utf8mb4_unicode_ci NOT NULL, body TEXT, \
               kind ENUM('a','b''c') NOT NULL DEFAULT 'a', price DECIMAL(8,2) UNSIGNED DEFAULT 0.50, \
               made TIMESTAMP NOT NULL DEFAULT CURRENT_TIMESTAMP ON UPDATE CURRENT_TIMESTAMP COMMENT 'when', \
               INDEX by_title (title(20), made DESC), FULLTEXT INDEX ft_body (body), \
               CONSTRAINT fk_post_customer FOREIGN KEY (customer_id) REFERENCES customers (id))",
            "CREATE TABLE only_a (x INT)",
            "CREATE VIEW v_a AS SELECT 1 AS one",
        ] {
            ca.execute(sql).await.unwrap();
        }
        let mut cb = sqlx::MySqlConnection::connect_with(&opts.database(&db)).await.unwrap();
        for sql in [
            "CREATE TABLE customers (id INT PRIMARY KEY, name VARCHAR(80) NOT NULL)",
            "CREATE TABLE orders (id INT AUTO_INCREMENT PRIMARY KEY, customer_id INT, code VARCHAR(20) NOT NULL, \
               total DECIMAL(14,2) NULL, status VARCHAR(20) DEFAULT 'old', extra_col INT, INDEX by_code (code), \
               CONSTRAINT fk_c FOREIGN KEY (customer_id) REFERENCES customers (id) ON DELETE SET NULL, \
               CONSTRAINT other_name FOREIGN KEY (customer_id) REFERENCES customers (id))",
            "CREATE TABLE only_b (y INT)",
            "INSERT INTO customers VALUES (1, 'Ann'), (2, 'Ben')",
            "INSERT INTO orders (customer_id, code, total, extra_col) VALUES (1, 'SO-1', 10.50, 7), (2, 'SO-2', 20, 8)",
        ] {
            cb.execute(sql).await.unwrap();
        }
        let session = Session::connect(&profile, password.as_deref()).await.unwrap();
        let left = session.structure(&da, None).await.unwrap();
        let right = session.structure(&db, None).await.unwrap();
        let s = script(Engine::Mysql, &side(&left, &da, None), &side(&right, &db, None)).unwrap();
        // fk_c dropped; posts and only_a created; orders changed; the keys added.
        assert_eq!(s.statements, 6, "{}", s.sql);
        // only_b, extra_col, other_name, v_a.
        assert_eq!(s.notes, 4, "{}", s.sql);
        for note in [
            "-- Table only_b: only the target has it.",
            "-- ALTER TABLE `{db}`.`orders` DROP COLUMN `extra_col`;",
            "-- ALTER TABLE `{db}`.`orders` DROP FOREIGN KEY `other_name`;",
            "-- View v_a: only the source has it.",
        ] {
            let note = note.replace("{db}", &db);
            assert!(s.sql.contains(&note), "{note}\n{}", s.sql);
        }
        run_in_console(&session, &db, &s.sql, 6).await;
        let after = session.structure(&db, None).await.unwrap();
        check_after(&compare(&left, &after), "other_name");
        // The rows are still there, extra column and all.
        let mut cb = sqlx::MySqlConnection::connect_with(&opts_for(&profile, password.as_deref()).database(&db)).await.unwrap();
        let (n, sum): (i64, Option<i64>) =
            sqlx::query_as("SELECT COUNT(*), CAST(SUM(extra_col) AS SIGNED) FROM orders").fetch_one(&mut cb).await.unwrap();
        assert_eq!((n, sum), (2, Some(15)));
        // Run again on the result: only the notes are left.
        let again = script(Engine::Mysql, &side(&left, &da, None), &side(&after, &db, None)).unwrap();
        assert_eq!((again.statements, again.notes), (0, 4), "{}", again.sql);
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

fn opts_for(
    profile: &ConnectionProfile,
    password: Option<&str>,
) -> sqlx::mysql::MySqlConnectOptions {
    let mut o = sqlx::mysql::MySqlConnectOptions::new()
        .host(&profile.host)
        .port(profile.port)
        .username(&profile.username);
    if let Some(pw) = password {
        o = o.password(pw);
    }
    o
}

#[tokio::test]
async fn postgres_script_makes_b_like_a() {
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
    let db = scratch_name();
    admin
        .execute(format!("CREATE DATABASE \"{db}\"").as_str())
        .await
        .unwrap();
    let (d, o) = (db.clone(), opts(&db));
    let (p, pw) = (profile.clone(), password.clone());
    let outcome = tokio::spawn(async move {
        let mut conn = sqlx::PgConnection::connect_with(&o).await.unwrap();
        conn.execute(
            "CREATE SCHEMA a; CREATE SCHEMA b; \
             CREATE TABLE a.customers (id integer PRIMARY KEY, name varchar(80) NOT NULL); \
             CREATE TABLE a.orders (id integer GENERATED BY DEFAULT AS IDENTITY PRIMARY KEY, customer_id integer \
               CONSTRAINT fk_c REFERENCES a.customers (id) ON DELETE CASCADE, code varchar(20) NOT NULL, \
               total numeric(12,2) NOT NULL DEFAULT 0, status varchar(20) DEFAULT 'new', note text); \
             COMMENT ON COLUMN a.orders.note IS 'ห้ามว่าง'; \
             CREATE INDEX by_status ON a.orders (status); CREATE UNIQUE INDEX by_code ON a.orders (code); \
             CREATE TABLE a.posts (id serial PRIMARY KEY, customer_id integer NOT NULL REFERENCES a.customers (id), \
               title text NOT NULL, n bigint GENERATED ALWAYS AS IDENTITY, doubled integer GENERATED ALWAYS AS (customer_id * 2) STORED, \
               made timestamptz NOT NULL DEFAULT now()); \
             COMMENT ON COLUMN a.posts.title IS 'it''s a \\ title'; \
             CREATE INDEX posts_lower ON a.posts (lower(title)) WHERE title <> ''; \
             CREATE TABLE a.only_a (x integer); CREATE VIEW a.v_a AS SELECT 1 AS one; \
             CREATE TABLE b.customers (id integer PRIMARY KEY, name varchar(80) NOT NULL); \
             CREATE TABLE b.orders (id integer GENERATED BY DEFAULT AS IDENTITY PRIMARY KEY, customer_id integer \
               CONSTRAINT fk_c REFERENCES b.customers (id) ON DELETE SET NULL \
               CONSTRAINT other_name REFERENCES b.customers (id), code varchar(20) NOT NULL, \
               total numeric(14,2) DEFAULT 0, status varchar(20) DEFAULT 'old', extra_col integer); \
             CREATE INDEX by_code ON b.orders (code); \
             CREATE TABLE b.only_b (y integer); \
             INSERT INTO b.customers VALUES (1, 'Ann'), (2, 'Ben'); \
             INSERT INTO b.orders (customer_id, code, total, extra_col) VALUES (1, 'SO-1', 10.5, 7), (2, 'SO-2', 20, 8);",
        )
        .await
        .unwrap();
        let session = Session::connect(&p, pw.as_deref()).await.unwrap();
        let left = session.structure(&d, Some("a")).await.unwrap();
        let right = session.structure(&d, Some("b")).await.unwrap();
        // posts.id is a's own sequence, named without the schema.
        let id = &left.tables.iter().find(|t| t.name == "posts").unwrap().columns[0];
        assert_eq!(id.default.as_deref(), Some("nextval('posts_id_seq'::regclass)"));
        let s = script(Engine::Postgres, &side(&left, &d, Some("a")), &side(&right, &d, Some("b"))).unwrap();
        assert_eq!(s.notes, 4, "{}", s.sql);
        for note in [
            "-- Table only_b: only the target has it.",
            "-- ALTER TABLE \"b\".\"orders\" DROP COLUMN \"extra_col\";",
            "-- ALTER TABLE \"b\".\"orders\" DROP CONSTRAINT \"other_name\";",
            "-- View v_a: only the source has it.",
        ] {
            assert!(s.sql.contains(note), "{note}\n{}", s.sql);
        }
        run_in_console(&session, &d, &s.sql, s.statements).await;
        let after = session.structure(&d, Some("b")).await.unwrap();
        check_after(&compare(&left, &after), "other_name");
        // The rows are still there; the new table numbers its rows from its own sequence.
        let (n, sum): (i64, Option<i64>) = sqlx::query_as("SELECT COUNT(*), SUM(extra_col) FROM b.orders")
            .fetch_one(&mut conn)
            .await
            .unwrap();
        assert_eq!((n, sum), (2, Some(15)));
        let (id, doubled): (i32, i32) = sqlx::query_as(
            "INSERT INTO b.posts (customer_id, title) VALUES (2, 'x') RETURNING id, doubled",
        )
        .fetch_one(&mut conn)
        .await
        .unwrap();
        assert_eq!((id, doubled), (1, 4));
        let comment: Option<String> = sqlx::query_scalar("SELECT col_description('b.posts'::regclass, 3)")
            .fetch_one(&mut conn)
            .await
            .unwrap();
        assert_eq!(comment.as_deref(), Some("it's a \\ title"));
        let again = script(Engine::Postgres, &side(&left, &d, Some("a")), &side(&after, &d, Some("b"))).unwrap();
        assert_eq!((again.statements, again.notes), (0, 4), "{}", again.sql);
        session.close().await;
    })
    .await;
    admin
        .execute(format!("DROP DATABASE IF EXISTS \"{db}\" WITH (FORCE)").as_str())
        .await
        .unwrap();
    outcome.unwrap();
}
