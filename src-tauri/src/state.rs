use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use puricat_core::db::console::{Canceller, Console};
use puricat_core::db::Session;
use puricat_core::secrets::{OsKeychain, SecretStore};
use puricat_core::store::Store;
use puricat_core::{Error, Result};
use tokio::sync::RwLock;

/// A query tab's console. The canceller and stop flag live outside the console's lock so a
/// running statement can be interrupted.
pub struct ConsoleSlot {
    pub connection_id: String,
    pub database: Option<String>,
    pub console: tokio::sync::Mutex<Console>,
    pub canceller: Canceller,
    pub stop: std::sync::atomic::AtomicBool,
}

impl ConsoleSlot {
    /// The tab is going away: interrupt what it is running, if anything, so the statement
    /// does not carry on unseen on the server. Dropping the slot then closes its connection.
    pub async fn abandon(&self) {
        if self.console.try_lock().is_err() {
            self.stop.store(true, std::sync::atomic::Ordering::Relaxed);
            let _ = self.canceller.cancel().await;
        }
    }
}

/// SQL the AI proposed and the user has not decided on (or that the impact guard stopped).
#[derive(Clone)]
pub struct Proposal {
    pub connection_id: String,
    pub database: String,
    pub sql: String,
    pub provider: String,
    pub model: Option<String>,
    /// After the impact guard rolled a statement back: that statement and what follows it.
    pub resume: Option<String>,
    /// Being run right now; a second approval is refused.
    pub running: bool,
}

pub struct AppState {
    /// Where the settings database is. The background backup runner is told this path.
    pub data_dir: std::path::PathBuf,
    pub store: Store,
    pub secrets: Arc<dyn SecretStore>,
    /// Open sessions by connection id.
    sessions: RwLock<HashMap<String, Arc<Session>>>,
    /// One SQL console per query tab, by tab id.
    pub consoles: tokio::sync::Mutex<HashMap<String, Arc<ConsoleSlot>>>,
    /// Cancel flags of running long jobs, by job id.
    pub jobs: std::sync::Mutex<HashMap<String, Arc<std::sync::atomic::AtomicBool>>>,
    /// An empty directory the AI CLIs are started in, so they have no files to look at.
    pub agent_scratch: std::path::PathBuf,
    /// Undecided AI proposals, by id. What is approved is what is stored here, not text
    /// the web view sends back.
    pub proposals: std::sync::Mutex<HashMap<String, Proposal>>,
    /// SQL dumps being written, by token: the files were chosen in a native dialog here,
    /// and the web view only names the token.
    pub dumps: std::sync::Mutex<HashMap<String, DumpJob>>,
    /// Tables being copied into another database, by token: the table is made, the rows
    /// come a page at a time ([ADR 0042](../../docs/adr/0042-copy-a-table.md)).
    pub table_copies: std::sync::Mutex<HashMap<String, TableCopyJob>>,
    /// The file last chosen in the native Open dialog, under the token the web view was
    /// given for it. The web view never names a path to read.
    pub picked_file: std::sync::Mutex<Option<(String, std::path::PathBuf)>>,
    /// Every row of the chosen file when it holds more than one run takes: a large import
    /// reads them from here a page at a time, and the file is parsed once.
    pub file_rows: std::sync::Mutex<Option<FileRows>>,
    /// The update the last check found. What is installed is this, not something the web
    /// view names.
    pub update: std::sync::Mutex<Option<tauri_plugin_updater::Update>>,
    /// The Claude Code link: its socket, the folders asking and the calls of this run.
    pub link: crate::link::LinkState,
    /// How many files the end-to-end test has been handed in place of the dialog.
    #[cfg(debug_assertions)]
    pub e2e_picks: std::sync::atomic::AtomicUsize,
}

/// The rows of a file read for a large import, and how it was read.
/// A SQL dump being written. The rows go to `partial`, next to the file chosen; `target`
/// is written only when the dump is finished, by renaming `partial` over it.
pub struct DumpJob {
    pub connection_id: String,
    pub table: puricat_core::db::TableRef,
    pub meta: puricat_core::db::TableMeta,
    /// Columns the server computes, left out of the rows.
    pub computed: Vec<String>,
    /// The table's foreign keys, indexes and triggers, written after the rows.
    pub after_rows: Vec<String>,
    pub data: bool,
    pub target: std::path::PathBuf,
    pub partial: std::path::PathBuf,
    /// Where the rows have got to: the next page starts after the last key read.
    pub cursor: puricat_core::db::dump::Cursor,
}

/// Tables being copied: where from, where to, and what runs on the target for each (one for
/// a table, every table for a database).
pub struct TableCopyJob {
    pub source_id: String,
    pub target_id: String,
    pub plans: Vec<puricat_core::db::table_copy::Plan>,
    /// Where each table's rows have got to, by its index in `plans`.
    pub cursors: HashMap<usize, puricat_core::db::dump::Cursor>,
}

pub struct FileRows {
    pub token: String,
    pub options: puricat_core::table_file::ReadOptions,
    pub rows: Arc<Vec<Vec<String>>>,
}

impl AppState {
    pub async fn open(data_dir: &Path) -> Result<Self> {
        Ok(AppState {
            data_dir: data_dir.to_path_buf(),
            store: Store::open(&data_dir.join("puricat.db")).await?,
            secrets: secret_store(),
            sessions: RwLock::new(HashMap::new()),
            consoles: Default::default(),
            jobs: Default::default(),
            agent_scratch: data_dir.join("agent-scratch"),
            proposals: Default::default(),
            dumps: Default::default(),
            table_copies: Default::default(),
            picked_file: Default::default(),
            file_rows: Default::default(),
            update: Default::default(),
            link: Default::default(),
            #[cfg(debug_assertions)]
            e2e_picks: Default::default(),
        })
    }

    /// The open session of a connection, for a command to use. An SSH tunnel whose `ssh` has
    /// ended (the network dropped, the Mac slept) is started again first, on the same port.
    pub async fn session(&self, connection_id: &str) -> Result<Arc<Session>> {
        let session = self
            .sessions
            .read()
            .await
            .get(connection_id)
            .cloned()
            .ok_or_else(|| Error::Invalid("This connection is not open".into()))?;
        session.heal_tunnel().await?;
        Ok(session)
    }

    /// Register a session, closing any previous one for the same connection.
    pub async fn insert_session(&self, connection_id: &str, session: Session) {
        let previous = self
            .sessions
            .write()
            .await
            .insert(connection_id.to_string(), Arc::new(session));
        if let Some(old) = previous {
            old.close().await;
        }
    }

    /// Query tabs on `database` lose their consoles: the server will not drop or rename a
    /// database someone is connected to. A statement they are running is interrupted and an
    /// open transaction is rolled back; the tab's next run opens a new console.
    pub async fn release_consoles(&self, connection_id: &str, database: &str) {
        let dropped: Vec<_> = {
            let mut consoles = self.consoles.lock().await;
            let tabs: Vec<String> = consoles
                .iter()
                .filter(|(_, slot)| {
                    slot.connection_id == connection_id
                        && slot.database.as_deref() == Some(database)
                })
                .map(|(tab, _)| tab.clone())
                .collect();
            tabs.iter().filter_map(|tab| consoles.remove(tab)).collect()
        };
        for slot in dropped {
            slot.abandon().await;
        }
    }

    /// Close and forget a session. Returns whether one was open.
    pub async fn remove_session(&self, connection_id: &str) -> bool {
        // Query tabs of this connection lose their consoles (and any open transaction).
        let dropped: Vec<_> = {
            let mut consoles = self.consoles.lock().await;
            let tabs: Vec<String> = consoles
                .iter()
                .filter(|(_, slot)| slot.connection_id == connection_id)
                .map(|(tab, _)| tab.clone())
                .collect();
            tabs.iter().filter_map(|tab| consoles.remove(tab)).collect()
        };
        // Cancelling goes through the session's pool, so it happens before the pool closes.
        for slot in dropped {
            slot.abandon().await;
        }
        let removed = self.sessions.write().await.remove(connection_id);
        match removed {
            Some(old) => {
                old.close().await;
                true
            }
            None => false,
        }
    }

    /// Blocking keychain calls run off the async executor.
    pub async fn with_secrets<T, F>(&self, f: F) -> Result<T>
    where
        T: Send + 'static,
        F: FnOnce(&dyn SecretStore) -> Result<T> + Send + 'static,
    {
        let secrets = self.secrets.clone();
        tokio::task::spawn_blocking(move || f(secrets.as_ref()))
            .await
            .map_err(|e| Error::Secret(e.to_string()))?
    }
}

pub(crate) fn secret_store() -> Arc<dyn SecretStore> {
    // Development escape hatch: keep secrets in memory so unsigned debug builds do not
    // trigger a Keychain prompt on every rebuild. Compiled out of release builds.
    #[cfg(debug_assertions)]
    if std::env::var("PURICAT_SECRET_STORE").as_deref() == Ok("memory") {
        return Arc::new(puricat_core::secrets::MemoryStore::default());
    }
    Arc::new(OsKeychain)
}
