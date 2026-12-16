//! SSH tunnels against real servers. A private `sshd` is started for the test (its own host
//! key, one authorized key, a free port on 127.0.0.1) and MySQL and PostgreSQL are reached
//! through it: the host key is refused until trusted, then a session, a cancel, a backup and
//! its restore all go through the tunnel, and the tunnel ends with the session. SQL Server
//! (`PURICAT_TEST_SQLSERVER`) is browsed through it too.
//! Same opt-in environment variables and disposable-database rule as `live_db.rs`; skipped
//! where `/usr/sbin/sshd` is not installed.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use puricat_core::backup::{self, BackupRequest, Format};
use puricat_core::db::console::{RunOptions, Status};
use puricat_core::db::Session;
use puricat_core::model::{ConnectionProfile, Engine, SshTunnel};
use puricat_core::{restore, ssh, Error};
use serde_json::json;
use sqlx::{Connection, Executor, Row};

const SSHD: &str = "/usr/sbin/sshd";

#[derive(Clone)]
struct Target {
    profile: ConnectionProfile,
    password: Option<String>,
}

fn target(engine: Engine, var: &str) -> Option<Target> {
    let spec = std::env::var(var).ok()?;
    let (user, rest) = spec.split_once('@')?;
    let (host, port) = rest.rsplit_once(':')?;
    let profile = serde_json::from_value(json!({
        "name": "through ssh", "engine": engine, "host": host,
        "port": port.parse::<u16>().ok()?, "username": user,
    }))
    .ok()?;
    Some(Target {
        profile,
        password: std::env::var(format!("{var}_PASSWORD")).ok(),
    })
}

fn scratch_name() -> String {
    format!(
        "puricat_it_{}",
        &uuid::Uuid::new_v4().simple().to_string()[..12]
    )
}

/// An `sshd` of this test only, ended when dropped.
struct Sshd {
    child: std::process::Child,
    port: u16,
    dir: PathBuf,
    log: PathBuf,
}

impl Drop for Sshd {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn keygen(path: &Path) {
    let made = Command::new("ssh-keygen")
        .args(["-q", "-t", "ed25519", "-N", "", "-C", "puricat-test", "-f"])
        .arg(path)
        .status()
        .unwrap();
    assert!(made.success());
}

impl Sshd {
    fn start() -> Option<Sshd> {
        if !Path::new(SSHD).is_file() {
            return None;
        }
        let dir = std::env::temp_dir().join(scratch_name());
        std::fs::create_dir(&dir).unwrap();
        for key in ["host", "client", "stranger"] {
            keygen(&dir.join(key));
        }
        std::fs::copy(dir.join("client.pub"), dir.join("authorized_keys")).unwrap();
        let port = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        // Not root: it can only let in the user it runs as, with a key, and forward ports.
        // DEBUG1 logs every forwarded connection, which shows the database was reached
        // through it.
        let config = dir.join("sshd_config");
        std::fs::write(
            &config,
            format!(
                "Port {port}\nListenAddress 127.0.0.1\nHostKey {d}/host\nAuthorizedKeysFile {d}/authorized_keys\n\
                 PidFile none\nUsePAM no\nStrictModes no\nPasswordAuthentication no\nKbdInteractiveAuthentication no\n\
                 PubkeyAuthentication yes\nAllowTcpForwarding yes\nLogLevel DEBUG1\n",
                d = dir.display()
            ),
        )
        .unwrap();
        let log = dir.join("sshd.log");
        let child = Self::run(&config, &log);
        Some(Sshd {
            child,
            port,
            dir,
            log,
        })
    }

    // The child is returned to the `Sshd` that holds it, whose `Drop` kills and waits for it.
    #[allow(clippy::zombie_processes)]
    fn run(config: &Path, log: &Path) -> std::process::Child {
        let child = Command::new(SSHD)
            .arg("-D")
            .arg("-e")
            .arg("-f")
            .arg(config)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(std::fs::File::create(log).unwrap())
            .spawn()
            .unwrap();
        let started = Instant::now();
        loop {
            let said = std::fs::read_to_string(log).unwrap_or_default();
            if said.contains("Server listening on") {
                return child;
            }
            assert!(
                started.elapsed() < Duration::from_secs(10),
                "sshd did not start: {said}"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// The same server on the same port, with another host key: a reinstalled server, or
    /// someone in between.
    fn new_host_key(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        keygen(&self.dir.join("host2"));
        let config = self.dir.join("sshd_config");
        let d = self.dir.display();
        let text = std::fs::read_to_string(&config).unwrap().replace(
            &format!("HostKey {d}/host\n"),
            &format!("HostKey {d}/host2\n"),
        );
        assert!(text.contains("/host2\n"));
        std::fs::write(&config, text).unwrap();
        self.log = self.dir.join("sshd2.log");
        self.child = Self::run(&config, &self.log);
    }

    fn said(&self) -> String {
        std::fs::read_to_string(&self.log).unwrap_or_default()
    }

    /// The server stops listening (a restart, a server that went away).
    fn stop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }

    /// The server listens again, on the same port with the same key.
    fn start_again(&mut self) {
        self.log = self.dir.join("sshd3.log");
        self.child = Self::run(&self.dir.join("sshd_config"), &self.log);
    }

    /// The tunnels' `ssh` processes end, as when the network drops or the Mac sleeps.
    fn end_tunnels(&self) {
        let _ = Command::new("pkill")
            .args(["-f", "--", &format!("-p {} ", self.port)])
            .status();
        let started = Instant::now();
        while self.tunnels() > 0 {
            assert!(
                started.elapsed() < Duration::from_secs(5),
                "the tunnel's ssh did not end"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// How many connections were forwarded to `host:port` so far.
    fn forwarded_to(&self, host: &str, port: u16) -> usize {
        self.said()
            .matches(&format!("target {host} port {port}"))
            .count()
    }

    fn key(&self, name: &str) -> String {
        self.dir.join(name).display().to_string()
    }

    /// The `ssh` processes that are tunnels through this server.
    fn tunnels(&self) -> usize {
        let out = Command::new("pgrep")
            .args(["-f", "--", &format!("-p {} ", self.port)])
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stdout).lines().count()
    }
}

/// The tunnel's `ssh` ends: the next use of the session starts it again, on the same port,
/// and a tunnel that runs is left alone.
async fn ended_and_started_again(session: &Session, sshd: &Sshd) {
    sshd.end_tunnels();
    assert!(
        session
            .heal_tunnel()
            .await
            .expect("the tunnel started again"),
        "the tunnel was not started again"
    );
    assert_eq!(sshd.tunnels(), 1);
    assert!(
        !session.heal_tunnel().await.unwrap(),
        "a running tunnel is left alone"
    );
    assert_eq!(sshd.tunnels(), 1);
}

/// The error of a connect that must fail (a session has no Debug to unwrap_err with).
fn refused(connected: puricat_core::Result<Session>) -> Error {
    match connected {
        Ok(_) => panic!("connected, but should have been refused"),
        Err(e) => e,
    }
}

fn through(t: &Target, ssh: &SshTunnel) -> ConnectionProfile {
    let mut profile = t.profile.clone();
    profile.ssh = Some(ssh.clone());
    profile.normalized().expect("a valid profile with a tunnel")
}

fn options() -> RunOptions {
    serde_json::from_value(json!({ "maxRows": 100, "changeLimit": 100 })).unwrap()
}

#[cfg(unix)]
fn mode(path: &Path) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path).unwrap().permissions().mode() & 0o777
}

/// The server's own fingerprint, as `scan_host_key` shows it: "ED25519 SHA256:…".
fn fingerprint(public_key: &Path) -> String {
    let out = Command::new("ssh-keygen")
        .arg("-lf")
        .arg(public_key)
        .output()
        .unwrap();
    let line = String::from_utf8_lossy(&out.stdout).to_string();
    let parts: Vec<&str> = line.split_whitespace().collect();
    format!(
        "{} {}",
        parts.last().unwrap().trim_matches(['(', ')']),
        parts[1]
    )
}

/// Statements on the server itself, not through the tunnel: making and dropping the scratch
/// databases.
async fn admin(t: &Target, sql: &str) {
    match t.profile.engine {
        Engine::Mysql => {
            let mut opts = sqlx::mysql::MySqlConnectOptions::new()
                .host(&t.profile.host)
                .port(t.profile.port)
                .username(&t.profile.username);
            if let Some(pw) = &t.password {
                opts = opts.password(pw);
            }
            let mut conn = sqlx::MySqlConnection::connect_with(&opts).await.unwrap();
            conn.execute(sql).await.unwrap();
        }
        _ => {
            let mut opts = sqlx::postgres::PgConnectOptions::new()
                .host(&t.profile.host)
                .port(t.profile.port)
                .username(&t.profile.username)
                .database("postgres");
            if let Some(pw) = &t.password {
                opts = opts.password(pw);
            }
            let mut conn = sqlx::PgConnection::connect_with(&opts).await.unwrap();
            conn.execute(sql).await.unwrap();
        }
    }
}

async fn rows_in(t: &Target, database: &str) -> i64 {
    let sql = "SELECT COUNT(*) FROM orders";
    match t.profile.engine {
        Engine::Mysql => {
            let mut opts = sqlx::mysql::MySqlConnectOptions::new()
                .host(&t.profile.host)
                .port(t.profile.port)
                .username(&t.profile.username)
                .database(database);
            if let Some(pw) = &t.password {
                opts = opts.password(pw);
            }
            let mut conn = sqlx::MySqlConnection::connect_with(&opts).await.unwrap();
            sqlx::query(sql).fetch_one(&mut conn).await.unwrap().get(0)
        }
        _ => {
            let mut opts = sqlx::postgres::PgConnectOptions::new()
                .host(&t.profile.host)
                .port(t.profile.port)
                .username(&t.profile.username)
                .database(database);
            if let Some(pw) = &t.password {
                opts = opts.password(pw);
            }
            let mut conn = sqlx::PgConnection::connect_with(&opts).await.unwrap();
            sqlx::query(sql).fetch_one(&mut conn).await.unwrap().get(0)
        }
    }
}

/// A session, a cancel, a backup and its restore, all through the tunnel.
async fn through_the_tunnel(t: &Target, sshd: &Sshd, tunnel: &SshTunnel, source: &str, copy: &str) {
    let engine = t.profile.engine;
    let (host, port) = (t.profile.host.as_str(), t.profile.port);
    let profile = through(t, tunnel);
    let pw = t.password.as_deref();
    let (sleep, version) = match engine {
        Engine::Mysql => ("SELECT SLEEP(30)", "SELECT version()"),
        _ => ("SELECT pg_sleep(30)", "SHOW server_version"),
    };

    let before = sshd.forwarded_to(host, port);
    let session = Session::connect(&profile, pw)
        .await
        .expect("connects through the tunnel");
    assert!(
        sshd.forwarded_to(host, port) > before,
        "the server was not reached through sshd"
    );
    assert_eq!(sshd.tunnels(), 1, "one tunnel, kept by the session");

    let mut console = session.open_console(Some(source)).await.unwrap();
    let idle = AtomicBool::new(false);
    let outcome = console
        .run("SELECT COUNT(*) FROM orders", &options(), &idle)
        .await
        .unwrap();
    assert_eq!(
        outcome.statements[0].results[0].rows[0][0].as_deref(),
        Some("3")
    );
    let server_version = console
        .run(version, &options(), &idle)
        .await
        .unwrap()
        .statements[0]
        .results[0]
        .rows[0][0]
        .clone()
        .unwrap();

    // Cancelling reaches the server through the tunnel too (a second connection of the pool).
    let stop = Arc::new(AtomicBool::new(false));
    let canceller = console.canceller();
    let flag = stop.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(400)).await;
        flag.store(true, Ordering::Relaxed);
        canceller.cancel().await.unwrap();
    });
    let started = Instant::now();
    let cancelled = console.run(sleep, &options(), &stop).await.unwrap();
    assert!(
        started.elapsed() < Duration::from_secs(10),
        "took {:?}",
        started.elapsed()
    );
    assert_eq!(cancelled.statements[0].status, Status::Cancelled);

    // A backup and its restore open their own tunnel, for as long as the tool runs.
    let dir = sshd.dir.join(format!("{engine:?}-backups"));
    std::fs::create_dir(&dir).unwrap();
    let tools = backup::find_tools(engine).await;
    let tool = backup::choose(engine, &server_version, &tools)
        .tool
        .expect("a dump tool for this server");
    let request: BackupRequest = serde_json::from_value(json!({
        "database": source, "destination": dir, "format": Format::Sql, "compress": true,
    }))
    .unwrap();
    let before = sshd.forwarded_to(host, port);
    let made = backup::run(
        &profile,
        pw,
        &tool,
        &request,
        None,
        &AtomicBool::new(false),
        |_| {},
    )
    .await
    .expect("the backup runs through the tunnel");
    assert!(
        sshd.forwarded_to(host, port) > before,
        "the dump did not go through sshd"
    );
    let before = sshd.forwarded_to(host, port);
    restore::run(
        &profile,
        pw,
        &tool,
        &made.file,
        None,
        copy,
        &Arc::new(AtomicBool::new(false)),
        |_| {},
    )
    .await
    .expect("the restore runs through the tunnel");
    assert!(
        sshd.forwarded_to(host, port) > before,
        "the restore did not go through sshd"
    );
    assert_eq!(rows_in(t, copy).await, 3);
    // Their tunnels ended with them; the session's is still there.
    assert_eq!(sshd.tunnels(), 1);

    // The tunnel's ssh ends (the network dropped, the Mac slept): started again before the
    // session is used, the session reads as before, its pooled connections opened anew.
    ended_and_started_again(&session, sshd).await;
    let orders = puricat_core::db::TableRef {
        database: source.to_string(),
        schema: (t.profile.engine == Engine::Postgres).then(|| "public".to_string()),
        name: "orders".into(),
    };
    let request = serde_json::from_value(json!({ "offset": 0, "limit": 10 })).unwrap();
    let page = session
        .fetch_rows(&orders, &request)
        .await
        .map_err(|e| e.to_string())
        .expect("a page through the tunnel started again");
    assert_eq!(page.rows.len(), 3);

    // Closing the session ends its tunnel.
    drop(console);
    session.close().await;
    drop(session);
    let started = Instant::now();
    while sshd.tunnels() > 0 {
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "the tunnel outlived its session"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

#[tokio::test]
async fn databases_are_reached_through_an_ssh_tunnel() {
    let targets: Vec<Target> = [
        (Engine::Mysql, "PURICAT_TEST_MYSQL"),
        (Engine::Postgres, "PURICAT_TEST_POSTGRES"),
    ]
    .into_iter()
    .filter_map(|(engine, var)| target(engine, var))
    .collect();
    let sqlserver = target(Engine::Sqlserver, "PURICAT_TEST_SQLSERVER");
    let Some(first) = targets.first().or(sqlserver.as_ref()) else {
        eprintln!(
            "skipped: none of PURICAT_TEST_MYSQL, PURICAT_TEST_POSTGRES, PURICAT_TEST_SQLSERVER is set"
        );
        return;
    };
    let Some(mut sshd) = Sshd::start().map(Arc::new) else {
        eprintln!("skipped: {SSHD} is not installed");
        return;
    };
    // Like the app's own file: in a folder whose name has a space ("Application Support").
    let known = sshd.dir.join("Application Support").join("known_hosts");
    ssh::use_known_hosts(known.clone());
    let users_known = std::env::var_os("HOME")
        .map(|h| PathBuf::from(h).join(".ssh/known_hosts"))
        .and_then(|p| std::fs::read(p).ok());
    let tunnel = SshTunnel {
        host: "127.0.0.1".into(),
        port: Some(sshd.port),
        user: std::env::var("USER").ok(),
        identity_file: Some(sshd.key("client")),
    };

    // A server never seen is refused until the user trusts its key.
    let unknown =
        refused(Session::connect(&through(first, &tunnel), first.password.as_deref()).await);
    assert_eq!(unknown.kind(), "host_key", "{unknown}");
    assert!(!known.exists());
    let key = ssh::scan_host_key(&tunnel).await.unwrap();
    assert_eq!((key.host.as_str(), key.port), ("127.0.0.1", sshd.port));
    assert_eq!(
        key.fingerprints,
        vec![fingerprint(&sshd.dir.join("host.pub"))]
    );
    ssh::trust_host_key(&key.token).unwrap();
    assert!(matches!(
        ssh::trust_host_key(&key.token),
        Err(Error::NotFound(_))
    ));
    #[cfg(unix)]
    assert_eq!(mode(&known), 0o600);

    // A key the server does not accept: keys only, never a password.
    let stranger = SshTunnel {
        identity_file: Some(sshd.key("stranger")),
        ..tunnel.clone()
    };
    let denied =
        refused(Session::connect(&through(first, &stranger), first.password.as_deref()).await)
            .to_string();
    assert!(denied.contains("keys only"), "{denied}");
    let nowhere = SshTunnel {
        host: "puricat-no-such-host.invalid".into(),
        ..tunnel.clone()
    };
    let lost =
        refused(Session::connect(&through(first, &nowhere), first.password.as_deref()).await)
            .to_string();
    assert!(lost.contains("could not find the host"), "{lost}");
    // The SSH server is reached but the database is not running behind it.
    let mut closed = first.clone();
    closed.profile.port = 1;
    let behind =
        refused(Session::connect(&through(&closed, &tunnel), closed.password.as_deref()).await)
            .to_string();
    assert!(
        behind.contains("could not reach the database at 127.0.0.1:1"),
        "{behind}"
    );
    assert_eq!(sshd.tunnels(), 0, "a failed tunnel leaves no ssh behind");

    for t in &targets {
        let (source, copy) = (scratch_name(), scratch_name());
        let (create, table, drop) = match t.profile.engine {
            Engine::Mysql => (
                "CREATE DATABASE `{}` CHARACTER SET utf8mb4",
                "CREATE TABLE `{}`.orders (id INT PRIMARY KEY, note VARCHAR(50)); \
                 INSERT INTO `{}`.orders VALUES (1, 'หนึ่ง'), (2, 'two'), (3, '三')",
                "DROP DATABASE IF EXISTS `{}`",
            ),
            _ => (
                "CREATE DATABASE \"{}\"",
                "",
                "DROP DATABASE IF EXISTS \"{}\" WITH (FORCE)",
            ),
        };
        for db in [&source, &copy] {
            admin(t, &create.replace("{}", db)).await;
        }
        match t.profile.engine {
            Engine::Mysql => {
                for statement in table.replace("{}", &source).split("; ") {
                    admin(t, statement).await;
                }
            }
            _ => {
                let mut opts = sqlx::postgres::PgConnectOptions::new()
                    .host(&t.profile.host)
                    .port(t.profile.port)
                    .username(&t.profile.username)
                    .database(&source);
                if let Some(pw) = &t.password {
                    opts = opts.password(pw);
                }
                let mut conn = sqlx::PgConnection::connect_with(&opts).await.unwrap();
                conn.execute(
                    "CREATE TABLE orders (id INT PRIMARY KEY, note VARCHAR(50)); \
                     INSERT INTO orders VALUES (1, 'หนึ่ง'), (2, 'two'), (3, '三')",
                )
                .await
                .unwrap();
            }
        }

        // Run apart, so that the scratch databases are dropped even when a check fails.
        let (t2, sshd2, tunnel2, s2, c2) = (
            t.clone(),
            sshd.clone(),
            tunnel.clone(),
            source.clone(),
            copy.clone(),
        );
        let ran =
            tokio::spawn(async move { through_the_tunnel(&t2, &sshd2, &tunnel2, &s2, &c2).await })
                .await;
        for db in [&source, &copy] {
            admin(t, &drop.replace("{}", db)).await;
        }
        if let Err(panic) = ran {
            std::panic::resume_unwind(panic.into_panic());
        }
    }

    // SQL Server: browsing goes through the tunnel, which ends with the session.
    if let Some(t) = &sqlserver {
        let (host, port) = (t.profile.host.as_str(), t.profile.port);
        let before = sshd.forwarded_to(host, port);
        let session = Session::connect(&through(t, &tunnel), t.password.as_deref())
            .await
            .map_err(|e| e.to_string())
            .expect("SQL Server through the tunnel");
        assert!(
            sshd.forwarded_to(host, port) > before,
            "SQL Server was not reached through sshd"
        );
        assert_eq!(sshd.tunnels(), 1);
        let info = session.server_info().await.unwrap();
        assert!(info.version.starts_with("20"), "{}", info.version);
        assert_eq!(info.tls, Some(true));
        let dbs = session.list_databases().await.unwrap();
        assert!(dbs.iter().any(|d| d.name == "master"));
        // Its own idle connections went through the ssh that ended: let go of, not tried.
        ended_and_started_again(&session, &sshd).await;
        let dbs = session
            .list_databases()
            .await
            .map_err(|e| e.to_string())
            .expect("SQL Server through the tunnel started again");
        assert!(dbs.iter().any(|d| d.name == "master"));
        session.close().await;
        drop(session);
        let started = Instant::now();
        while sshd.tunnels() > 0 {
            assert!(
                started.elapsed() < Duration::from_secs(5),
                "the tunnel outlived its SQL Server session"
            );
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        // Through the tunnel, a certificate is checked against the host the profile names,
        // not the tunnel's end on 127.0.0.1 (`PURICAT_TEST_SQLSERVER_CA`: see TESTING.md).
        if let Ok(ca) = std::env::var("PURICAT_TEST_SQLSERVER_CA") {
            let mut named = t.clone();
            named.profile.host = "localhost".into();
            named.profile.tls = puricat_core::model::TlsMode::VerifyFull;
            named.profile.tls_ca_path = Some(ca);
            let session = Session::connect(&through(&named, &tunnel), named.password.as_deref())
                .await
                .map_err(|e| e.to_string())
                .expect("verified through the tunnel");
            assert_eq!(session.server_info().await.unwrap().tls, Some(true));
            session.close().await;
        }
        let mut closed = t.clone();
        closed.profile.port = 1;
        let behind =
            refused(Session::connect(&through(&closed, &tunnel), closed.password.as_deref()).await)
                .to_string();
        assert!(
            behind.contains("could not reach the database at 127.0.0.1:1"),
            "{behind}"
        );
        assert_eq!(sshd.tunnels(), 0);
    }

    // The SSH server is down when the tunnel ends: starting it again fails promptly and says
    // why. The server is back at once, but asked again at once the same answer comes without
    // dialling (dialling would now succeed); a little later the next use starts it again.
    let held = Session::connect(&through(first, &tunnel), first.password.as_deref())
        .await
        .map_err(|e| e.to_string())
        .expect("connects");
    Arc::get_mut(&mut sshd)
        .expect("the tunnel tests are done")
        .stop();
    sshd.end_tunnels();
    let started = Instant::now();
    let down = held.heal_tunnel().await.unwrap_err().to_string();
    assert!(down.contains("could not be opened again"), "{down}");
    assert!(
        started.elapsed() < Duration::from_secs(10),
        "{:?}",
        started.elapsed()
    );
    Arc::get_mut(&mut sshd)
        .expect("the tunnel tests are done")
        .start_again();
    let again = held.heal_tunnel().await.map_err(|e| e.to_string());
    assert_eq!(again, Err(down), "dialled again at once");
    assert_eq!(sshd.tunnels(), 0);
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert!(held
        .heal_tunnel()
        .await
        .expect("started again with the server back"));
    assert_eq!(
        held.list_databases().await.map(|d| !d.is_empty()).ok(),
        Some(true)
    );
    held.close().await;
    drop(held);
    let started = Instant::now();
    while sshd.tunnels() > 0 {
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "the tunnel outlived its session"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    // Quitting the app ends the tunnels its sessions still hold (it does not drop them).
    let held = Session::connect(&through(first, &tunnel), first.password.as_deref())
        .await
        .map_err(|e| e.to_string())
        .expect("connects again");
    assert_eq!(sshd.tunnels(), 1);
    ssh::close_all();
    let started = Instant::now();
    while sshd.tunnels() > 0 {
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "close_all left the tunnel open"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    drop(held);

    // The server's key changes: refused, with a warning, and never offered for trust (ssh
    // ends this message too with "Host key verification failed").
    Arc::get_mut(&mut sshd)
        .expect("the tunnel tests are done")
        .new_host_key();
    let changed =
        refused(Session::connect(&through(first, &tunnel), first.password.as_deref()).await);
    assert_eq!(changed.kind(), "database", "{changed}");
    assert!(changed.to_string().contains("different key"), "{changed}");
    assert_eq!(sshd.tunnels(), 0);

    // The user's own known-hosts file was never written.
    let after = std::env::var_os("HOME")
        .map(|h| PathBuf::from(h).join(".ssh/known_hosts"))
        .and_then(|p| std::fs::read(p).ok());
    assert_eq!(users_known, after);
}
