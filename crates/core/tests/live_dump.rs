//! A table dumped as SQL and loaded into another database gives back the same rows: the
//! values whole, binary and spatial ones included, generated columns computed again, keys
//! and sequences as they were. Every database created here is named `puricat_it_<random>`
//! and dropped.

use puricat_core::db::{dump, ObjectKind, Session, TableRef};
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

/// The file `dump_start`, `dump_page` and `dump_finish` write, with small pages and small
/// INSERTs so that both boundaries are crossed.
async fn dump_text(session: &Session, table: &TableRef, page: usize, per_insert: usize) -> String {
    let engine = session.engine();
    let meta = session.describe_table(table).await.unwrap();
    let computed = session.computed_columns(table).await.unwrap();
    let mut text = dump::header(engine, table, "2026-12-13 01:00:00", "test");
    text.push_str(&dump::sequences(engine, &meta));
    let definition = session
        .table_definition_around_rows(table, ObjectKind::Table)
        .await
        .unwrap();
    text.push_str(&dump::statements(&definition.before_rows));
    let mut offset = 0u64;
    let mut cursor = dump::Cursor::default();
    loop {
        let rows = session
            .dump_page(table, &meta, &computed, offset, cursor.after(offset), page)
            .await
            .unwrap();
        cursor.note(offset, &meta, &computed, &rows);
        if rows.is_empty() {
            break;
        }
        text.push_str(&dump::inserts(engine, table, &meta, &computed, &rows, per_insert).unwrap());
        offset += rows.len() as u64;
        if rows.len() < page {
            break;
        }
    }
    text.push_str(
        &dump::ending(
            engine,
            table,
            &meta,
            &computed,
            &definition.after_rows,
            true,
        )
        .unwrap(),
    );
    text
}

/// Every row of a table, every column, as the dump reads them: the same reading on both sides.
async fn all_rows(session: &Session, table: &TableRef) -> Vec<Vec<Option<String>>> {
    let meta = session.describe_table(table).await.unwrap();
    let computed = session.computed_columns(table).await.unwrap();
    session
        .dump_page(table, &meta, &computed, 0, None, dump::MAX_PAGE)
        .await
        .unwrap()
}

/// The first four rows, read with a cursor, for [`next_page_follows_the_key`].
async fn first_page(
    session: &Session,
    table: &TableRef,
) -> (dump::Cursor, Vec<Vec<Option<String>>>) {
    let meta = session.describe_table(table).await.unwrap();
    let computed = session.computed_columns(table).await.unwrap();
    let mut cursor = dump::Cursor::default();
    let first = session
        .dump_page(table, &meta, &computed, 0, cursor.after(0), 4)
        .await
        .unwrap();
    cursor.note(0, &meta, &computed, &first);
    (cursor, first)
}

/// The next page starts right after the first page's last key, although a row was added
/// before it meanwhile: at an offset it would start a row early, and read that one again.
async fn next_page_follows_the_key(
    session: &Session,
    table: &TableRef,
    cursor: dump::Cursor,
    first: &[Vec<Option<String>>],
) {
    let meta = session.describe_table(table).await.unwrap();
    let computed = session.computed_columns(table).await.unwrap();
    let next = session
        .dump_page(table, &meta, &computed, 4, cursor.after(4), 4)
        .await
        .unwrap();
    let all = all_rows(session, table).await;
    let last = all.iter().position(|r| r == first.last().unwrap()).unwrap();
    assert_eq!(last, 4, "the row added is before the first page's rows");
    assert_eq!(next.first(), all.get(last + 1), "the page after the key");
}

#[tokio::test]
async fn mysql_dump_loads_back_the_same_rows() {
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
        conn.execute(
            "CREATE TABLE items (id INT AUTO_INCREMENT PRIMARY KEY, name VARCHAR(80) NOT NULL, note TEXT NULL, \
               amount DECIMAL(12,2) NULL, ratio DOUBLE NULL, flags BIT(3) NULL, raw VARBINARY(16) NULL, \
               made DATETIME(3) NULL, doc JSON NULL, size ENUM('s','m','l') NULL, pt POINT NULL, \
               seen TIMESTAMP(3) NULL, f FLOAT NULL, twice DECIMAL(13,2) AS (amount * 2) VIRTUAL)",
        )
        .await
        .unwrap();
        // Written in a time zone of its own; a zero timestamp and a key of 0 need a lax mode.
        conn.execute("SET time_zone = '+07:00', sql_mode = 'NO_AUTO_VALUE_ON_ZERO'").await.unwrap();
        conn.execute(
            "INSERT INTO items (name, note, amount, ratio, flags, raw, made, doc, size, pt, seen, f) VALUES \
               ('สวัสดี O''Brien', 'a\\\\b \\\"q\\\" ; -- not a comment', 12.50, 0.1 + 0.2, b'101', 0x00FF0A, '2026-12-13 01:02:03.456', '{\"a\": [1, 2.50]}', 'm', ST_GeomFromText('POINT(1 2)'), '2026-12-13 01:02:03.456', 1234567.875), \
               ('two', CONCAT('one', CHAR(13), CHAR(10), 'two', CHAR(0), 'three', CHAR(26)), NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, '0000-00-00 00:00:00', 13.7563309)",
        )
        .await
        .unwrap();
        // More rows than one page, and one gap in the keys.
        for i in 0..23 {
            conn.execute(format!("INSERT INTO items (name, amount) VALUES ('row {i}', {i}.25)").as_str()).await.unwrap();
        }
        conn.execute("DELETE FROM items WHERE id = 5").await.unwrap();
        conn.execute("INSERT INTO items (id, name) VALUES (0, 'zero')").await.unwrap();
        let session = Session::connect(&profile, password.as_deref()).await.unwrap();
        let ta = TableRef { database: da.clone(), schema: None, name: "items".into() };
        let text = dump_text(&session, &ta, 7, 3).await;
        assert!(text.contains("foreign_key_checks = 0") && text.contains("X'00FF0A'"), "{text}");
        assert!(text.contains("'2026-12-12 18:02:03.456'"), "a TIMESTAMP is written in UTC: {text}");
        assert!(!text.contains("`twice`) VALUES"), "a generated column is not written");

        // Loaded in yet another time zone, and under the server's own (strict) mode.
        let mut into = sqlx::MySqlConnection::connect_with(&opts.database(&db_)).await.unwrap();
        into.execute("SET time_zone = '-05:00'").await.unwrap();
        into.execute(text.as_str()).await.unwrap_or_else(|e| panic!("{e}\n{text}"));
        let settings: (String, i64) = sqlx::query_as("SELECT @@SESSION.time_zone, @@SESSION.foreign_key_checks").fetch_one(&mut into).await.unwrap();
        assert_eq!(settings, ("-05:00".to_string(), 1), "the loader's own settings are put back");
        let tb = TableRef { database: db_.clone(), schema: None, name: "items".into() };
        let (from, to) = (all_rows(&session, &ta).await, all_rows(&session, &tb).await);
        assert_eq!(from.len(), 25);
        assert_eq!(to, from);
        // The same moment, not the same clock reading; the zero timestamp and the key 0 kept.
        let moment = "SELECT CAST(UNIX_TIMESTAMP(seen) AS CHAR), CAST((SELECT CAST(seen AS CHAR) FROM items WHERE id = 2) AS CHAR), \
                      (SELECT name FROM items WHERE id = 0) FROM items WHERE id = 1";
        let before: (String, String, String) = sqlx::query_as(moment).fetch_one(&mut conn).await.unwrap();
        let after: (String, String, String) = sqlx::query_as(moment).fetch_one(&mut into).await.unwrap();
        assert_eq!(before, ("1797098523.456".to_string(), "0000-00-00 00:00:00.000".to_string(), "zero".to_string()));
        assert_eq!(after, before);
        // The generated column computed again; the next key after the largest loaded.
        let twice: (String,) = sqlx::query_as("SELECT CAST(twice AS CHAR) FROM items WHERE id = 1").fetch_one(&mut into).await.unwrap();
        assert_eq!(twice.0, "25.00");
        // A FLOAT keeps every digit (as text MySQL gives six: 1234570, 13.7563).
        let floats: (String, String) = sqlx::query_as(
            "SELECT CAST(CAST(f AS DOUBLE) AS CHAR), (SELECT CAST(CAST(f AS DOUBLE) AS CHAR) FROM items WHERE id = 2) FROM items WHERE id = 1",
        )
        .fetch_one(&mut into)
        .await
        .unwrap();
        assert_eq!(floats, ("1234567.875".to_string(), "13.756330490112305".to_string()));
        assert!(text.contains("'one\\r\\ntwo\\0three\\Z'"), "CR, LF, NUL and ^Z written as escapes: {text}");
        into.execute("INSERT INTO items (name) VALUES ('next')").await.unwrap();
        let next: (i64,) = sqlx::query_as("SELECT MAX(id) FROM items").fetch_one(&mut into).await.unwrap();
        assert_eq!(next.0, 26);
        let (cursor, first) = first_page(&session, &ta).await;
        conn.execute("INSERT INTO items (id, name) VALUES (-1, 'before')").await.unwrap();
        next_page_follows_the_key(&session, &ta, cursor, &first).await;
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
async fn postgres_dump_loads_back_the_same_rows() {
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
             CREATE TABLE app.items (id int GENERATED ALWAYS AS IDENTITY PRIMARY KEY, code serial, \
               name text NOT NULL, amount numeric(12,2), ratio float8, raw bytea, at timestamptz, \
               doc jsonb, tags text[], u uuid, ok boolean, \
               twice numeric GENERATED ALWAYS AS (amount * 2) STORED); \
             INSERT INTO app.items (name, amount, ratio, raw, at, doc, tags, u, ok) VALUES \
               ($$สวัสดี O'Brien a\\b ; -- x$$, 12.50, 0.1 + 0.2, '\\x00ff0a', '2026-12-13 01:02:03.456+07', \
                '{\"a\": [1, 2.50]}', '{\"x y\",z}', 'a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11', true), \
               ('two', NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL); \
             INSERT INTO app.items (name, amount) SELECT 'row ' || g, g + 0.25 FROM generate_series(1, 23) g; \
             DELETE FROM app.items WHERE id = 5; \
             ALTER TABLE app.items ADD COLUMN parent int REFERENCES app.items (id); \
             UPDATE app.items SET parent = 3 WHERE id = 1; \
             CREATE FUNCTION app.mark() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN NEW.name := NEW.name || '!'; RETURN NEW; END $$; \
             CREATE TRIGGER items_mark BEFORE INSERT ON app.items FOR EACH ROW EXECUTE FUNCTION app.mark(); \
             ALTER TABLE app.items ADD COLUMN day date, ADD COLUMN span interval; \
             UPDATE app.items SET day = '2026-12-13', span = '1 day 02:03:04.5' WHERE id = 1; \
             CREATE UNIQUE INDEX items_name_u ON app.items (name); \
             CREATE TABLE app.refs (n text REFERENCES app.items (name));",
        )
        .await
        .unwrap();
        // The database read in other styles than the server's defaults: a date as `13/12/2026`
        // and an interval as `+1 +2:03:04.5` would not read back the same elsewhere.
        conn.execute(format!("ALTER DATABASE \"{da}\" SET datestyle = 'SQL, DMY'; ALTER DATABASE \"{da}\" SET intervalstyle = 'sql_standard'").as_str())
            .await
            .unwrap();
        let session = Session::connect(&p, pw.as_deref()).await.unwrap();
        let ta = TableRef { database: da.clone(), schema: Some("app".into()), name: "items".into() };
        let text = dump_text(&session, &ta, 7, 3).await;
        assert!(text.contains("OVERRIDING SYSTEM VALUE") && text.contains("'\\x00ff0a'"), "{text}");
        assert!(text.contains("'2026-12-13'") && text.contains("'1 day 02:03:04.5'"), "dates and intervals in ISO and PostgreSQL's style: {text}");

        let mut into = sqlx::PgConnection::connect_with(&ob).await.unwrap();
        // The trigger's function is the schema's, not the table's: the loader has it already.
        into.execute(
            "CREATE SCHEMA app; \
             CREATE FUNCTION app.mark() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN NEW.name := NEW.name || '!'; RETURN NEW; END $$;",
        )
        .await
        .unwrap();
        into.execute(text.as_str()).await.unwrap_or_else(|e| panic!("{e}\n{text}"));
        let tb = TableRef { database: db_.clone(), schema: Some("app".into()), name: "items".into() };
        let (from, to) = (all_rows(&session, &ta).await, all_rows(&session, &tb).await);
        assert_eq!(from.len(), 24);
        assert_eq!(to, from);
        // Both sequences moved past what was loaded: the identity and the serial. The trigger
        // and the foreign key came after the rows, and are there for the next one.
        into.execute("INSERT INTO app.items (name) VALUES ('next')").await.unwrap();
        let next: (i32, i32, Option<String>) =
            sqlx::query_as("SELECT id, code, twice::text FROM app.items WHERE name = 'next!'").fetch_one(&mut into).await.unwrap();
        assert!(into.execute("UPDATE app.items SET parent = 999 WHERE id = 1").await.is_err(), "the foreign key holds");
        // A unique index another table's foreign key uses is the table's own: written too.
        let unique: (Option<String>,) = sqlx::query_as("SELECT to_regclass('app.items_name_u')::text").fetch_one(&mut into).await.unwrap();
        assert_eq!(unique.0.as_deref(), Some("app.items_name_u"));
        assert_eq!((next.0, next.1, next.2), (26, 26, None));
        let (cursor, first) = first_page(&session, &ta).await;
        conn.execute("INSERT INTO app.items (id, name) OVERRIDING SYSTEM VALUE VALUES (-1, 'before')")
            .await
            .unwrap();
        next_page_follows_the_key(&session, &ta, cursor, &first).await;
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
async fn sqlite_dump_loads_back_the_same_rows() {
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
            "CREATE TABLE items (id INTEGER PRIMARY KEY AUTOINCREMENT, name TEXT NOT NULL, amount NUMERIC, \
               ratio REAL, raw BLOB, loose, twice AS (amount * 2) VIRTUAL); \
             INSERT INTO items (name, amount, ratio, raw, loose) VALUES \
               ('สวัสดี O''Brien' || char(10) || '; -- x', 12.5, 0.1 + 0.2, x'00FF0A', 7), \
               ('two', NULL, 1e300, NULL, x'');",
        )
        .await
        .unwrap();
        for i in 0..23 {
            conn.execute(format!("INSERT INTO items (name, amount, loose) VALUES ('row {i}', {i}.25, 'text {i}')").as_str())
                .await
                .unwrap();
        }
        conn.execute("DELETE FROM items WHERE id = 5")
            .await
            .unwrap();
        conn.execute("CREATE TRIGGER items_mark AFTER INSERT ON items BEGIN UPDATE items SET name = name || '!' WHERE id = NEW.id; END")
            .await
            .unwrap();
        conn.close().await.unwrap();
        let from_session = Session::connect(&profile(&pa), None).await.unwrap();
        let table = TableRef {
            database: "main".into(),
            schema: None,
            name: "items".into(),
        };
        let text = dump_text(&from_session, &table, 7, 3).await;
        assert!(
            text.contains("BEGIN;") && text.contains("X'00FF0A'") && text.contains("COMMIT;"),
            "{text}"
        );
        assert!(
            !text.contains("\"twice\") VALUES"),
            "a generated column is not written"
        );

        let mut into = sqlx::SqliteConnection::connect_with(&open(&pb))
            .await
            .unwrap();
        into.execute(text.as_str())
            .await
            .unwrap_or_else(|e| panic!("{e}\n{text}"));
        let to_session = Session::connect(&profile(&pb), None).await.unwrap();
        let (from, to) = (
            all_rows(&from_session, &table).await,
            all_rows(&to_session, &table).await,
        );
        assert_eq!(from.len(), 24);
        assert_eq!(to, from);
        // Each value keeps its storage class, and the next key follows the largest loaded.
        let classes: (String, String, String) = sqlx::query_as(
            "SELECT group_concat(typeof(ratio)), group_concat(typeof(raw)), group_concat(typeof(loose)) FROM items WHERE id <= 2",
        )
        .fetch_one(&mut into)
        .await
        .unwrap();
        assert_eq!(
            classes,
            (
                "real,real".into(),
                "blob,null".into(),
                "integer,blob".into()
            )
        );
        into.execute("INSERT INTO items (name) VALUES ('next')")
            .await
            .unwrap();
        // The trigger came after the rows, and is there for the next one.
        let next: (i64, Option<f64>) =
            sqlx::query_as("SELECT id, twice FROM items WHERE name = 'next!'")
                .fetch_one(&mut into)
                .await
                .unwrap();
        assert_eq!(next, (26, None));
        let twice: (f64,) = sqlx::query_as("SELECT twice FROM items WHERE id = 1")
            .fetch_one(&mut into)
            .await
            .unwrap();
        assert_eq!(twice.0, 25.0);
        let (cursor, first) = first_page(&to_session, &table).await;
        into.execute("INSERT INTO items (id, name) VALUES (-1, 'before')")
            .await
            .unwrap();
        next_page_follows_the_key(&to_session, &table, cursor, &first).await;
        from_session.close().await;
        to_session.close().await;
    };
    let result = tokio::spawn(outcome).await;
    for path in [&a, &b] {
        let _ = std::fs::remove_file(path);
    }
    result.unwrap();
}
