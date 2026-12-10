//! The Claude Code link (ADR 0033) against real servers: an MCP session through the
//! `--mcp` bridge, the app's socket and the reading tools, on a disposable database.
//! Same opt-in environment variables and disposable-database rule as `live_db.rs`.
#![cfg(unix)]

use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use puricat_core::db::Session;
use puricat_core::link::{self, Handler, Level, Listener, Reply, Request, Shared};
use puricat_core::model::{ConnectionProfile, Engine, Environment};
use serde_json::{json, Value};
use sqlx::{Connection, Executor, Row};
use tokio::io::AsyncWriteExt;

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

/// The app's side for one shared connection, whose level and label the test changes.
struct App {
    session: Arc<Session>,
    engine: Engine,
    level: Mutex<Level>,
    environment: Mutex<Environment>,
    seen: Mutex<Vec<(String, String)>>,
}

impl Handler for App {
    async fn handle(&self, request: Request) -> Reply {
        self.seen
            .lock()
            .unwrap()
            .push((request.client.clone(), request.folder.clone()));
        let shared = [Shared {
            id: "c1".into(),
            name: "Shop DB".into(),
            engine: self.engine,
            environment: *self.environment.lock().unwrap(),
            database: None,
            level: *self.level.lock().unwrap(),
            session: Some(self.session.clone()),
        }];
        link::run_tool(
            &shared,
            &request.tool,
            &request.arguments,
            Arc::new(AtomicBool::new(false)),
        )
        .await
        .into()
    }
}

/// One MCP session through the bridge: the handshake, then each call. Returns the results.
async fn session(socket: &Path, calls: &[(&str, Value)]) -> Vec<(bool, String)> {
    let mut input = String::from(concat!(
        r#"{"jsonrpc":"2.0","id":0,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"claude-code","version":"2.1.332"}}}"#,
        "\n",
        r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
        "\n",
    ));
    for (i, (name, arguments)) in calls.iter().enumerate() {
        input.push_str(
            &json!({ "jsonrpc": "2.0", "id": i + 1, "method": "tools/call",
                     "params": { "name": name, "arguments": arguments } })
            .to_string(),
        );
        input.push('\n');
    }
    let mut out = Vec::new();
    link::serve_bridge(
        input.as_bytes(),
        &mut out,
        socket.to_path_buf(),
        "/Users/someone/site".into(),
    )
    .await;
    let replies: Vec<Value> = String::from_utf8(out)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(replies.len(), calls.len() + 1, "{replies:?}");
    replies[1..]
        .iter()
        .map(|reply| match reply["error"]["message"].as_str() {
            // Refused by the bridge itself: a tool it does not offer.
            Some(message) => (true, message.to_string()),
            None => (
                reply["result"]["isError"].as_bool().unwrap(),
                reply["result"]["content"][0]["text"]
                    .as_str()
                    .unwrap()
                    .to_string(),
            ),
        })
        .collect()
}

fn socket_path() -> (PathBuf, PathBuf) {
    let dir = PathBuf::from("/tmp").join(format!(
        "pcl-it-{}",
        &uuid::Uuid::new_v4().simple().to_string()[..10]
    ));
    (dir.clone(), link::socket_in(&dir))
}

/// What both engines must do. `qualified` names the table as a query must on this engine;
/// `sleep` takes about 29 seconds and `running` counts it on the server.
async fn scenario<F, Fut>(
    session_: Arc<Session>,
    engine: Engine,
    database: &str,
    schema: Option<&str>,
    qualified: &str,
    sleep: &str,
    running: F,
) where
    F: Fn() -> Fut,
    Fut: std::future::Future<Output = i64>,
{
    let (dir, socket) = socket_path();
    let app = Arc::new(App {
        session: session_,
        engine,
        level: Mutex::new(Level::Rows),
        environment: Mutex::new(Environment::Development),
        seen: Mutex::new(Vec::new()),
    });
    let listener = Listener::open(&socket, app.clone()).unwrap();
    let connection = json!("Shop DB");
    let mut on_table = json!({ "connection": connection, "database": database, "table": "items" });
    let mut on_db = json!({ "connection": connection, "database": database });
    if let Some(schema) = schema {
        on_table["schema"] = json!(schema);
        on_db["schema"] = json!(schema);
    }
    let select = format!("SELECT name FROM {qualified} ORDER BY id");
    let results = session(
        &socket,
        &[
            ("list_connections", json!({})),
            ("list_databases", json!({ "connection": "shop db" })),
            ("list_tables", on_db.clone()),
            ("describe_table", on_table.clone()),
            (
                "run_select",
                json!({ "connection": connection, "database": database, "sql": select }),
            ),
            (
                "run_select",
                json!({ "connection": connection, "database": database,
                        "sql": format!("DELETE FROM {qualified}") }),
            ),
            (
                "run_select",
                json!({ "connection": connection, "database": database,
                        "sql": format!("SELECT count(*) AS n FROM {qualified}") }),
            ),
            (
                "propose_sql",
                json!({ "connection": connection, "sql": "DROP TABLE items" }),
            ),
        ],
    )
    .await;
    let ok = |i: usize, part: &str| {
        let (is_error, text) = &results[i];
        assert!(!is_error, "call {i}: {text}");
        assert!(text.contains(part), "call {i}: {text}");
    };
    ok(0, "\"Shop DB\": ");
    ok(0, "structure and rows, open in PuriCat");
    assert!(!results[0].1.contains("127.0.0.1"), "{}", results[0].1);
    ok(1, database);
    ok(2, "items (table)");
    ok(3, "name ");
    ok(3, "Primary key: id");
    ok(4, "name\nกาแฟ\nTea\n");
    assert!(results[5].0, "the DELETE was not refused: {}", results[5].1);
    ok(6, "n\n2\n");
    // The bridge does not offer it, so it never reaches the app.
    assert_eq!(results[7], (true, "Unknown tool".to_string()));
    assert!(
        app.seen
            .lock()
            .unwrap()
            .iter()
            .all(|(client, folder)| client == "claude-code 2.1.332"
                && folder == "/Users/someone/site")
    );

    // Structure only, then a Production label over a stored "rows": no rows either way.
    let read = (
        "run_select",
        json!({ "connection": connection, "database": database, "sql": "SELECT 1" }),
    );
    *app.level.lock().unwrap() = Level::Structure;
    let results = session(
        &socket,
        &[read.clone(), ("describe_table", on_table.clone())],
    )
    .await;
    assert!(
        results[0].0 && results[0].1.contains("structure only"),
        "{:?}",
        results[0]
    );
    assert!(!results[1].0, "{:?}", results[1]);
    *app.level.lock().unwrap() = Level::Rows;
    *app.environment.lock().unwrap() = Environment::Production;
    let results = session(&socket, std::slice::from_ref(&read)).await;
    assert!(
        results[0].0 && results[0].1.contains("Production"),
        "{:?}",
        results[0]
    );
    *app.environment.lock().unwrap() = Environment::Development;

    // A caller that goes away mid-query: the query is cancelled on the server.
    let mut stream = tokio::net::UnixStream::connect(&socket).await.unwrap();
    let request = serde_json::to_string(&Request {
        client: "test".into(),
        folder: "/".into(),
        tool: "run_select".into(),
        arguments: json!({ "connection": connection, "database": database, "sql": sleep }),
    })
    .unwrap();
    stream.write_all(request.as_bytes()).await.unwrap();
    stream.write_all(b"\n").await.unwrap();
    let started = Instant::now();
    while running().await == 0 {
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "the query never started"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    drop(stream);
    let gone = Instant::now();
    while running().await > 0 {
        assert!(
            gone.elapsed() < Duration::from_secs(10),
            "the query outlived its caller"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    drop(listener);
    assert!(!socket.exists());
    let results = session(&socket, &[read]).await;
    assert!(
        results[0].0 && results[0].1.starts_with("PuriCat is not open"),
        "{:?}",
        results[0]
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn mysql_link() {
    let Some((profile, password)) = target(Engine::Mysql, "PURICAT_TEST_MYSQL") else {
        eprintln!("skipped: PURICAT_TEST_MYSQL is not set");
        return;
    };
    let db = scratch_name();
    let mut opts = sqlx::mysql::MySqlConnectOptions::new()
        .host(&profile.host)
        .port(profile.port)
        .username(&profile.username);
    if let Some(pw) = &password {
        opts = opts.password(pw);
    }
    let mut admin = sqlx::MySqlConnection::connect_with(&opts).await.unwrap();
    admin
        .execute(format!("CREATE DATABASE `{db}` CHARACTER SET utf8mb4").as_str())
        .await
        .unwrap();
    admin
        .execute(
            format!(
                "CREATE TABLE `{db}`.items (id INT PRIMARY KEY, name VARCHAR(50) NOT NULL);
                 INSERT INTO `{db}`.items VALUES (1, 'กาแฟ'), (2, 'Tea');"
            )
            .as_str(),
        )
        .await
        .unwrap();

    let name = db.clone();
    let watch = opts.clone();
    let outcome = tokio::spawn(async move {
        let session = Arc::new(Session::connect(&profile, password.as_deref()).await.unwrap());
        let watcher = sqlx::MySqlConnection::connect_with(&watch).await.unwrap();
        let watcher = Arc::new(tokio::sync::Mutex::new(watcher));
        let running = || {
            let watcher = watcher.clone();
            async move {
                sqlx::query("SELECT COUNT(*) FROM information_schema.PROCESSLIST WHERE INFO = 'SELECT SLEEP(29)'")
                    .fetch_one(&mut *watcher.lock().await)
                    .await
                    .unwrap()
                    .get::<i64, _>(0)
            }
        };
        let qualified = format!("`{name}`.items");
        scenario(
            session.clone(),
            Engine::Mysql,
            &name,
            None,
            &qualified,
            "SELECT SLEEP(29)",
            running,
        )
        .await;
        session.close().await;
    })
    .await;
    admin
        .execute(format!("DROP DATABASE `{db}`").as_str())
        .await
        .unwrap();
    outcome.unwrap();
}

#[tokio::test]
async fn postgres_link() {
    let Some((profile, password)) = target(Engine::Postgres, "PURICAT_TEST_POSTGRES") else {
        eprintln!("skipped: PURICAT_TEST_POSTGRES is not set");
        return;
    };
    let db = scratch_name();
    let connect = |database: &str| {
        let mut opts = sqlx::postgres::PgConnectOptions::new()
            .host(&profile.host)
            .port(profile.port)
            .username(&profile.username)
            .database(database);
        if let Some(pw) = &password {
            opts = opts.password(pw);
        }
        opts
    };
    let mut admin = sqlx::PgConnection::connect_with(&connect("postgres"))
        .await
        .unwrap();
    admin
        .execute(format!("CREATE DATABASE \"{db}\"").as_str())
        .await
        .unwrap();
    let mut setup = sqlx::PgConnection::connect_with(&connect(&db))
        .await
        .unwrap();
    setup
        .execute(
            "CREATE SCHEMA shop;
             CREATE TABLE shop.items (id int PRIMARY KEY, name text NOT NULL);
             INSERT INTO shop.items VALUES (1, 'กาแฟ'), (2, 'Tea');",
        )
        .await
        .unwrap();
    setup.close().await.unwrap();

    let name = db.clone();
    let watch = connect("postgres");
    let outcome = tokio::spawn(async move {
        let mut profile = profile.clone();
        profile.database = Some(name.clone());
        let session = Arc::new(Session::connect(&profile, password.as_deref()).await.unwrap());
        let watcher = sqlx::PgConnection::connect_with(&watch).await.unwrap();
        let watcher = Arc::new(tokio::sync::Mutex::new(watcher));
        let running = || {
            let watcher = watcher.clone();
            async move {
                sqlx::query("SELECT count(*) FROM pg_stat_activity WHERE query = 'SELECT pg_sleep(29)' AND state = 'active'")
                    .fetch_one(&mut *watcher.lock().await)
                    .await
                    .unwrap()
                    .get::<i64, _>(0)
            }
        };
        // list_schemas on PostgreSQL, through the bridge.
        let (dir, socket) = socket_path();
        let app = Arc::new(App {
            session: session.clone(),
            engine: Engine::Postgres,
            level: Mutex::new(Level::Structure),
            environment: Mutex::new(Environment::Development),
            seen: Mutex::new(Vec::new()),
        });
        let listener = Listener::open(&socket, app).unwrap();
        let results = session_schemas(&socket, &name).await;
        assert!(!results.0 && results.1.contains("shop"), "{results:?}");
        assert!(!results.1.contains("pg_catalog"), "{results:?}");
        drop(listener);
        let _ = std::fs::remove_dir_all(dir);

        scenario(
            session.clone(),
            Engine::Postgres,
            &name,
            Some("shop"),
            "shop.items",
            "SELECT pg_sleep(29)",
            running,
        )
        .await;
        session.close().await;
    })
    .await;
    admin
        .execute(format!("DROP DATABASE \"{db}\" WITH (FORCE)").as_str())
        .await
        .unwrap();
    outcome.unwrap();
}

async fn session_schemas(socket: &Path, database: &str) -> (bool, String) {
    session(
        socket,
        &[(
            "list_schemas",
            json!({ "connection": "Shop DB", "database": database }),
        )],
    )
    .await
    .remove(0)
}
