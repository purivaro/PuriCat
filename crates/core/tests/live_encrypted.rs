//! Encrypted backups against real servers ([ADR 0052]): what is written is an age file with
//! nothing of the data in clear, it restores with its passphrase and with no other one, a
//! wrong passphrase or a damaged file loads nothing, and a PostgreSQL archive never lands in
//! the backup folder in clear. When the `age` tool and `expect` are installed, the stock
//! tool decrypts a file PuriCat made, as a user without PuriCat would.
//!
//! Same opt-in environment variables and disposable-database rule as `live_backup.rs`: every
//! database created here is named `puricat_it_<random>…` and dropped again.
//!
//! [ADR 0052]: ../../../docs/adr/0052-encrypted-backups.md

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use puricat_core::backup::{self, BackupRequest, DumpTool, Format};
use puricat_core::model::{ConnectionProfile, Engine};
use puricat_core::restore;
use puricat_core::Error;
use serde_json::json;
use sqlx::{Connection, Executor, Row};

const KEY: &str = "correct horse battery ทดสอบ";

struct Target {
    profile: ConnectionProfile,
    password: Option<String>,
}

fn target(engine: Engine, var: &str) -> Option<Target> {
    let spec = std::env::var(var).ok()?;
    let (user, rest) = spec.split_once('@')?;
    let (host, port) = rest.rsplit_once(':')?;
    let profile = serde_json::from_value(json!({
        "name": "Integration ทดสอบ", "engine": engine, "host": host,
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

fn scratch_dir() -> PathBuf {
    let dir = std::env::temp_dir().join(scratch_name());
    std::fs::create_dir(&dir).unwrap();
    dir
}

fn request(database: &str, destination: &Path, format: Format, compress: bool) -> BackupRequest {
    serde_json::from_value(json!({
        "database": database, "destination": destination, "format": format,
        "compress": compress, "encrypt": true,
    }))
    .unwrap()
}

fn files_in(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

#[cfg(unix)]
fn mode(path: &Path) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path).unwrap().permissions().mode() & 0o777
}

async fn chosen(t: &Target, server_version: &str) -> DumpTool {
    let tools = backup::find_tools(t.profile.engine).await;
    let choice = backup::choose(t.profile.engine, server_version, &tools);
    choice
        .tool
        .unwrap_or_else(|| panic!("no dump tool for this server: {:?}", choice.problem))
}

fn going() -> Arc<AtomicBool> {
    Arc::new(AtomicBool::new(false))
}

/// An age file made with a passphrase, holding none of `clear` in clear.
fn assert_sealed(file: &Path, clear: &[&str]) {
    let bytes = std::fs::read(file).unwrap();
    assert!(
        bytes.starts_with(b"age-encryption.org/v1\n-> scrypt "),
        "{} is not an age file made with a passphrase",
        file.display()
    );
    for text in clear {
        assert!(
            !bytes.windows(text.len()).any(|w| w == text.as_bytes()),
            "{text:?} is readable in {}",
            file.display()
        );
    }
    #[cfg(unix)]
    assert_eq!(mode(file), 0o600);
}

/// The stock `age` tool decrypts `file` with the passphrase typed at its prompt, through
/// `expect`. `None` when either program is missing here.
fn decrypted_by_age_tool(file: &Path, out: &Path) -> Option<()> {
    let age = [
        "/opt/homebrew/bin/age",
        "/usr/local/bin/age",
        "/usr/bin/age",
    ]
    .into_iter()
    .find(|p| Path::new(p).is_file())?;
    let expect = ["/usr/bin/expect", "/opt/homebrew/bin/expect"]
        .into_iter()
        .find(|p| Path::new(p).is_file())?;
    // The values reach the script as arguments, never as part of it.
    let script = out.with_extension("exp");
    let text = "set timeout 60
        spawn [lindex $argv 0] --decrypt -o [lindex $argv 1] [lindex $argv 2]
        expect -re {[Pp]assphrase}
        send -- \"[lindex $argv 3]\\r\"
        expect eof
        catch wait result
        exit [lindex $result 3]\n";
    std::fs::write(&script, text).unwrap();
    let status = Command::new(expect)
        .arg(&script)
        .arg(age)
        .arg(out)
        .arg(file)
        .arg(KEY)
        .env("LANG", "en_US.UTF-8")
        .output()
        .unwrap();
    assert!(
        status.status.success(),
        "age --decrypt failed: {}",
        String::from_utf8_lossy(&status.stdout)
    );
    Some(())
}

#[tokio::test]
async fn mysql_encrypted_backup_restores_with_its_passphrase_only() {
    let Some(t) = target(Engine::Mysql, "PURICAT_TEST_MYSQL") else {
        eprintln!("skipped: PURICAT_TEST_MYSQL is not set");
        return;
    };
    let mut opts = sqlx::mysql::MySqlConnectOptions::new()
        .host(&t.profile.host)
        .port(t.profile.port)
        .username(&t.profile.username);
    if let Some(pw) = &t.password {
        opts = opts.password(pw);
    }
    let mut admin = sqlx::MySqlConnection::connect_with(&opts).await.unwrap();
    let version: String = sqlx::query("SELECT version()")
        .fetch_one(&mut admin)
        .await
        .unwrap()
        .get(0);
    // The source, a copy, and one that a wrong passphrase or a damaged file must leave empty.
    let names: Vec<String> = (0..3).map(|_| scratch_name()).collect();
    let dir = scratch_dir();
    let (n, d) = (names.clone(), dir.clone());

    let outcome = tokio::spawn(async move {
        let (s, copy, untouched) = (&n[0], &n[1], &n[2]);
        let mut admin = sqlx::MySqlConnection::connect_with(&opts).await.unwrap();
        for db in &n {
            admin
                .execute(format!("CREATE DATABASE `{db}` CHARACTER SET utf8mb4").as_str())
                .await
                .unwrap();
        }
        admin.execute(format!("USE `{s}`").as_str()).await.unwrap();
        admin
            .execute("CREATE TABLE secret_orders (id INT PRIMARY KEY, note VARCHAR(100) NOT NULL)")
            .await
            .unwrap();
        admin
            .execute(
                "INSERT INTO secret_orders
                 WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 300)
                 SELECT i, CONCAT('ความลับ ', i) FROM n",
            )
            .await
            .unwrap();
        let tool = chosen(&t, &version).await;
        let stop = AtomicBool::new(false);

        // Asked to encrypt with no passphrase: refused, and no file is made.
        let empty = scratch_dir();
        let refused = backup::run(&t.profile, t.password.as_deref(), &tool, &request(s, &empty, Format::Sql, true), None, &stop, |_| {})
            .await
            .unwrap_err();
        assert!(matches!(&refused, Error::Invalid(m) if m.contains("no backup passphrase")), "{refused}");
        assert_eq!(files_in(&empty), Vec::<String>::new());
        std::fs::remove_dir_all(&empty).unwrap();

        // Gzipped, then encrypted.
        let made = backup::run(&t.profile, t.password.as_deref(), &tool, &request(s, &d, Format::Sql, true), Some(KEY), &stop, |_| {})
            .await
            .expect("the encrypted backup is made");
        let name = made.file.file_name().unwrap().to_string_lossy().into_owned();
        assert!(name.ends_with(".sql.gz.age"), "{name}");
        assert_eq!(files_in(&d), std::slice::from_ref(&name));
        assert_sealed(&made.file, &["secret_orders", "ความลับ"]);

        // No passphrase, then a wrong one: refused before anything is loaded.
        let asked = restore::run(&t.profile, t.password.as_deref(), &tool, &made.file, None, untouched, &going(), |_| {})
            .await
            .unwrap_err();
        assert_eq!(asked.kind(), "passphrase", "{asked}");
        let wrong = restore::run(&t.profile, t.password.as_deref(), &tool, &made.file, Some("correct horse battery"), untouched, &going(), |_| {})
            .await
            .unwrap_err();
        assert_eq!(wrong.kind(), "passphrase", "{wrong}");

        // A copy cut short: nothing loads, even with the right passphrase.
        let cut = d.join("cut.sql.gz.age");
        let bytes = std::fs::read(&made.file).unwrap();
        std::fs::write(&cut, &bytes[..bytes.len() - 20]).unwrap();
        let damaged = restore::run(&t.profile, t.password.as_deref(), &tool, &cut, Some(KEY), untouched, &going(), |_| {})
            .await
            .unwrap_err();
        assert!(matches!(&damaged, Error::Invalid(m) if m.contains("Nothing was loaded")), "{damaged}");
        let left: i64 = sqlx::query("SELECT COUNT(*) FROM information_schema.TABLES WHERE TABLE_SCHEMA = ?")
            .bind(untouched)
            .fetch_one(&mut admin)
            .await
            .unwrap()
            .get(0);
        assert_eq!(left, 0, "a refused restore loaded something");

        // With its passphrase: the same rows.
        let mut reported = Vec::new();
        restore::run(&t.profile, t.password.as_deref(), &tool, &made.file, Some(KEY), copy, &going(), |b| reported.push(b))
            .await
            .expect("the encrypted backup restores with its passphrase");
        let print = "SELECT COUNT(*), CAST(SUM(CRC32(CONCAT_WS('|', id, note))) AS CHAR) FROM secret_orders";
        let mut prints = Vec::new();
        for db in [s, copy] {
            admin.execute(format!("USE `{db}`").as_str()).await.unwrap();
            let row = sqlx::query(print).fetch_one(&mut admin).await.unwrap();
            prints.push((row.get::<i64, _>(0), row.get::<String, _>(1)));
        }
        assert_eq!(prints[0].0, 300);
        assert_eq!(prints[0], prints[1], "the restored rows differ from the source");
        assert!(!reported.is_empty() && reported.iter().all(|&b| b <= made.bytes), "{reported:?}");

        // Over the copy, after a change: what the backup holds comes back.
        admin.execute(format!("DELETE FROM `{copy}`.secret_orders WHERE id > 100").as_str()).await.unwrap();
        restore::run_over(&t.profile, t.password.as_deref(), &tool, &made.file, Some(KEY), copy, &going(), |_| {})
            .await
            .expect("the encrypted backup restores over the database");
        let back: i64 = sqlx::query(&format!("SELECT COUNT(*) FROM `{copy}`.secret_orders"))
            .fetch_one(&mut admin)
            .await
            .unwrap()
            .get(0);
        assert_eq!(back, 300);

        // The stock age tool opens it too; what it gives is PuriCat's gzipped dump.
        let out = d.join("by-age.sql.gz");
        if decrypted_by_age_tool(&made.file, &out).is_some() {
            let mut sql = String::new();
            std::io::Read::read_to_string(
                &mut flate2::read::GzDecoder::new(std::fs::File::open(&out).unwrap()),
                &mut sql,
            )
            .unwrap();
            assert!(sql.contains("CREATE TABLE `secret_orders`") && sql.contains("ความลับ 300"));
            assert!(sql.trim_end().lines().last().unwrap().starts_with("-- Dump completed"));
        } else {
            eprintln!("not tried: the age tool or expect is not installed");
        }
    })
    .await;

    for db in &names {
        admin
            .execute(format!("DROP DATABASE IF EXISTS `{db}`").as_str())
            .await
            .unwrap();
    }
    let _ = std::fs::remove_dir_all(&dir);
    outcome.unwrap();
}

#[tokio::test]
async fn postgres_encrypted_archive_never_lands_in_clear() {
    let Some(t) = target(Engine::Postgres, "PURICAT_TEST_POSTGRES") else {
        eprintln!("skipped: PURICAT_TEST_POSTGRES is not set");
        return;
    };
    let options = |database: &str| {
        let mut o = sqlx::postgres::PgConnectOptions::new()
            .host(&t.profile.host)
            .port(t.profile.port)
            .username(&t.profile.username)
            .database(database);
        if let Some(pw) = &t.password {
            o = o.password(pw);
        }
        o
    };
    let mut admin = sqlx::PgConnection::connect_with(&options("postgres"))
        .await
        .unwrap();
    let version: String = sqlx::query("SELECT current_setting('server_version')")
        .fetch_one(&mut admin)
        .await
        .unwrap()
        .get(0);
    // The source, a copy of the archive, a copy of the SQL dump, one to leave untouched.
    let names: Vec<String> = (0..4).map(|_| scratch_name()).collect();
    for db in &names {
        admin
            .execute(format!("CREATE DATABASE \"{db}\"").as_str())
            .await
            .unwrap();
    }
    let dir = scratch_dir();
    let (n, d) = (names.clone(), dir.clone());
    let opts: Vec<_> = names.iter().map(|db| options(db)).collect();

    let outcome = tokio::spawn(async move {
        let (s, archive_copy, sql_copy, untouched) = (&n[0], &n[1], &n[2], &n[3]);
        let mut db = sqlx::PgConnection::connect_with(&opts[0]).await.unwrap();
        db.execute(
            "CREATE SCHEMA vault;
             CREATE TABLE vault.secret_orders (id BIGINT PRIMARY KEY, note TEXT NOT NULL);
             INSERT INTO vault.secret_orders SELECT i, 'ความลับ ' || i FROM generate_series(1, 300) AS i;",
        )
        .await
        .unwrap();
        db.close().await.unwrap();
        let tool = chosen(&t, &version).await;
        let stop = AtomicBool::new(false);
        let print_of = |o: sqlx::postgres::PgConnectOptions| async move {
            let mut db = sqlx::PgConnection::connect_with(&o).await.unwrap();
            let row = sqlx::query("SELECT COUNT(*), md5(string_agg(id || '|' || note, ',' ORDER BY id)) FROM vault.secret_orders")
                .fetch_one(&mut db)
                .await
                .unwrap();
            db.close().await.unwrap();
            (row.get::<i64, _>(0), row.get::<String, _>(1))
        };

        // The archive is made in a private folder and only its encrypted copy reaches this
        // one: watched while it is made, the folder never holds anything else.
        let watching = Arc::new(AtomicBool::new(true));
        let (seen, watched, w) = (
            Arc::new(std::sync::Mutex::new(Vec::<String>::new())),
            d.clone(),
            watching.clone(),
        );
        let seen_by_watch = seen.clone();
        let watch = std::thread::spawn(move || {
            while w.load(std::sync::atomic::Ordering::Relaxed) {
                for name in files_in(&watched) {
                    let mut seen = seen_by_watch.lock().unwrap();
                    if !seen.contains(&name) {
                        seen.push(name);
                    }
                }
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        });
        let archive = backup::run(&t.profile, t.password.as_deref(), &tool, &request(s, &d, Format::Custom, true), Some(KEY), &stop, |_| {})
            .await
            .expect("the encrypted archive is made");
        watching.store(false, std::sync::atomic::Ordering::Relaxed);
        watch.join().unwrap();
        let name = archive.file.file_name().unwrap().to_string_lossy().into_owned();
        assert!(name.ends_with(".dump.age"), "{name}");
        for seen in seen.lock().unwrap().iter() {
            assert!(
                seen == &name || seen == &format!(".{name}.partial"),
                "the backup folder held {seen} while the archive was made"
            );
        }
        assert_sealed(&archive.file, &["secret_orders", "ความลับ", "PGDMP"]);

        // Restored with its passphrase into a new database, and over one after a change.
        restore::run(&t.profile, t.password.as_deref(), &tool, &archive.file, Some(KEY), archive_copy, &going(), |_| {})
            .await
            .expect("the encrypted archive restores");
        let original = print_of(opts[0].clone()).await;
        assert_eq!(original.0, 300);
        assert_eq!(print_of(opts[1].clone()).await, original);
        let mut copy = sqlx::PgConnection::connect_with(&opts[1]).await.unwrap();
        copy.execute("DELETE FROM vault.secret_orders WHERE id > 100").await.unwrap();
        copy.close().await.unwrap();
        restore::run_over(&t.profile, t.password.as_deref(), &tool, &archive.file, Some(KEY), archive_copy, &going(), |_| {})
            .await
            .expect("the encrypted archive restores over the database");
        assert_eq!(print_of(opts[1].clone()).await, original);

        // A wrong passphrase, and an archive cut short: nothing is loaded.
        let wrong = restore::run(&t.profile, t.password.as_deref(), &tool, &archive.file, Some("correct horse battery"), untouched, &going(), |_| {})
            .await
            .unwrap_err();
        assert_eq!(wrong.kind(), "passphrase", "{wrong}");
        let cut = d.join("cut.dump.age");
        let bytes = std::fs::read(&archive.file).unwrap();
        std::fs::write(&cut, &bytes[..bytes.len() - 20]).unwrap();
        let damaged = restore::run(&t.profile, t.password.as_deref(), &tool, &cut, Some(KEY), untouched, &going(), |_| {})
            .await
            .unwrap_err();
        assert!(matches!(&damaged, Error::Invalid(m) if m.contains("cut short")), "{damaged}");
        let mut db = sqlx::PgConnection::connect_with(&opts[3]).await.unwrap();
        let left: i64 = sqlx::query("SELECT COUNT(*) FROM pg_namespace WHERE nspname = 'vault'")
            .fetch_one(&mut db)
            .await
            .unwrap()
            .get(0);
        db.close().await.unwrap();
        assert_eq!(left, 0, "a refused restore loaded something");

        // A plain SQL dump, encrypted without gzip, restored with psql.
        let sql = backup::run(&t.profile, t.password.as_deref(), &tool, &request(s, &d, Format::Sql, false), Some(KEY), &stop, |_| {})
            .await
            .expect("the encrypted SQL dump is made");
        assert!(sql.file.to_string_lossy().ends_with(".sql.age"));
        assert_sealed(&sql.file, &["secret_orders", "ความลับ"]);
        restore::run(&t.profile, t.password.as_deref(), &tool, &sql.file, Some(KEY), sql_copy, &going(), |_| {})
            .await
            .expect("the encrypted SQL dump restores");
        assert_eq!(print_of(opts[2].clone()).await, original);

        // The stock age tool opens the archive, and pg_restore lists what it gives.
        let out = d.join("by-age.dump");
        if decrypted_by_age_tool(&archive.file, &out).is_some() {
            let listed = Command::new(Path::new(&tool.path).with_file_name("pg_restore"))
                .arg("--list")
                .arg(&out)
                .output()
                .unwrap();
            assert!(listed.status.success(), "{}", String::from_utf8_lossy(&listed.stderr));
            assert!(String::from_utf8_lossy(&listed.stdout).contains("TABLE DATA vault secret_orders"));
        } else {
            eprintln!("not tried: the age tool or expect is not installed");
        }
    })
    .await;

    for db in &names {
        admin
            .execute(format!("DROP DATABASE IF EXISTS \"{db}\" WITH (FORCE)").as_str())
            .await
            .unwrap();
    }
    let _ = std::fs::remove_dir_all(&dir);
    outcome.unwrap();
}

/// A scheduled backup set to encrypt is never made in clear: without the passphrase it is a
/// failed run with its reason and no file; with it, the file is encrypted.
#[tokio::test]
async fn a_scheduled_backup_to_encrypt_needs_the_passphrase() {
    use puricat_core::backup_schedule::{run_due, Schedule};
    use puricat_core::store::{BackupJob, Store};

    let Some(t) = target(Engine::Mysql, "PURICAT_TEST_MYSQL") else {
        eprintln!("skipped: PURICAT_TEST_MYSQL is not set");
        return;
    };
    let mut opts = sqlx::mysql::MySqlConnectOptions::new()
        .host(&t.profile.host)
        .port(t.profile.port)
        .username(&t.profile.username);
    if let Some(pw) = &t.password {
        opts = opts.password(pw);
    }
    let mut admin = sqlx::MySqlConnection::connect_with(&opts).await.unwrap();
    let database = scratch_name();
    admin
        .execute(format!("CREATE DATABASE `{database}`; CREATE TABLE `{database}`.t (id INT PRIMARY KEY); INSERT INTO `{database}`.t VALUES (1)").as_str())
        .await
        .unwrap();
    let dir = scratch_dir();
    let (db, d, password) = (database.clone(), dir.clone(), t.password.clone());

    let outcome = futures_util::FutureExt::catch_unwind(std::panic::AssertUnwindSafe(async move {
        let store = Store::open_in_memory().await.unwrap();
        let profile = store.save_connection(t.profile.clone()).await.unwrap();
        let saved = store
            .save_backup_job(&BackupJob {
                id: 0,
                connection_id: profile.id.clone(),
                database: db.clone(),
                destination: d.to_string_lossy().into_owned(),
                format: Format::Sql,
                compress: true,
                encrypt: true,
                schedule: Schedule::Daily { hour: 2, minute: 0 },
                keep: 0,
                updated_at: 0,
            })
            .await
            .unwrap();
        assert!(saved.encrypt, "the job did not keep its encryption");
        let password_of = |_: &ConnectionProfile| Ok(password.clone());
        const DAY: i64 = 24 * 60 * 60 * 1000;

        let ran = run_due(&store, &password_of, &|| Ok(None), saved.updated_at + DAY)
            .await
            .unwrap();
        assert_eq!(ran.len(), 1);
        assert_eq!(ran[0].status, "failed");
        assert!(
            ran[0].message.contains("no backup passphrase"),
            "{}",
            ran[0].message
        );
        assert_eq!(files_in(&d), Vec::<String>::new(), "a plain file was made");

        let ran = run_due(
            &store,
            &password_of,
            &|| Ok(Some(KEY.to_string())),
            saved.updated_at + 2 * DAY,
        )
        .await
        .unwrap();
        assert_eq!(
            (ran.len(), ran[0].status.as_str()),
            (1, "ok"),
            "{}",
            ran[0].message
        );
        let file = PathBuf::from(ran[0].file.as_ref().unwrap());
        assert!(
            file.to_string_lossy().ends_with(".sql.gz.age"),
            "{}",
            file.display()
        );
        assert_sealed(&file, &["CREATE TABLE"]);
    }))
    .await;

    admin
        .execute(format!("DROP DATABASE IF EXISTS `{database}`").as_str())
        .await
        .unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    if let Err(panic) = outcome {
        std::panic::resume_unwind(panic);
    }
}
