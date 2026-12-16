//! Backups: the commands of the backup dialog, the LaunchAgent that starts scheduled
//! backups while the app is closed, and the runner it starts
//! ([ADR 0021](../../docs/adr/0021-backups-with-dump-tools.md)), the restores
//! ([ADR 0022](../../docs/adr/0022-restore-into-a-new-database.md),
//! [ADR 0049](../../docs/adr/0049-restore-over-a-database.md)), and the passphrase of
//! encrypted backups ([ADR 0052](../../docs/adr/0052-encrypted-backups.md)).
//!
//! The runner is this same executable, started as `puricat --run-backups --data-dir <dir>`:
//! one program to sign and to find, and the one the Keychain already knows.

use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use puricat_core::backup::{self, BackupRequest, Choice, Format};
use puricat_core::backup_schedule::{self, Schedule, Subject};
use puricat_core::crypt;
use puricat_core::db::ddl::NewDatabase;
use puricat_core::db::Session;
use puricat_core::model::{ConnectionProfile, Engine};
use puricat_core::restore;
use puricat_core::secrets::{password_key, BACKUP_PASSPHRASE_KEY};
use puricat_core::store::{now_ms, BackupJob, BackupRun, Store};
use puricat_core::{Error, Result};
use serde::{Deserialize, Serialize};
use tauri::ipc::Channel;
use tauri::State;

use crate::commands::{e2e_pick, stored_password};
use crate::state::AppState;

// ---- the LaunchAgent -------------------------------------------------------------------

/// The agent's name in launchd. A development build has one of its own, so that trying
/// things out never replaces the agent of the installed app.
pub const AGENT_LABEL: &str = if cfg!(debug_assertions) {
    "com.purivaro.puricat.backups.dev"
} else {
    "com.purivaro.puricat.backups"
};

#[derive(Serialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct AgentStatus {
    /// Whether this build can install the agent at all.
    pub supported: bool,
    /// At least one job has a schedule.
    pub needed: bool,
    /// launchd has the agent loaded and it starts this copy of the app.
    pub installed: bool,
    /// Why scheduled backups will not run, when they will not.
    pub problem: Option<String>,
}

fn xml(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// The agent's property list: start the runner at every time some job is scheduled for.
pub fn agent_plist(label: &str, exe: &Path, data_dir: &Path, jobs: &[BackupJob]) -> String {
    let mut times: Vec<(Option<u8>, u8, u8)> =
        jobs.iter().flat_map(|j| j.schedule.calendar()).collect();
    times.sort();
    times.dedup();
    let entries: String = times
        .iter()
        .map(|(weekday, hour, minute)| {
            let weekday = weekday
                .map(|d| format!("<key>Weekday</key><integer>{d}</integer>"))
                .unwrap_or_default();
            format!("    <dict>{weekday}<key>Hour</key><integer>{hour}</integer><key>Minute</key><integer>{minute}</integer></dict>\n")
        })
        .collect();
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key><string>{label}</string>
  <key>ProgramArguments</key>
  <array>
    <string>{exe}</string>
    <string>--run-backups</string>
    <string>--data-dir</string>
    <string>{data}</string>
  </array>
  <key>StartCalendarInterval</key>
  <array>
{entries}  </array>
  <key>ProcessType</key><string>Background</string>
  <key>StandardErrorPath</key><string>{log}</string>
</dict>
</plist>
"#,
        label = xml(label),
        exe = xml(&exe.to_string_lossy()),
        data = xml(&data_dir.to_string_lossy()),
        log = xml(&data_dir.join("backup-runner.log").to_string_lossy()),
    )
}

#[cfg(target_os = "macos")]
mod launchd {
    use super::*;
    use std::process::Command;

    fn plist_path() -> Option<PathBuf> {
        Some(
            PathBuf::from(std::env::var_os("HOME")?)
                .join(format!("Library/LaunchAgents/{AGENT_LABEL}.plist")),
        )
    }

    fn domain() -> Option<String> {
        use std::os::unix::fs::MetadataExt;
        let home = std::env::var_os("HOME")?;
        Some(format!("gui/{}", std::fs::metadata(home).ok()?.uid()))
    }

    fn launchctl(args: &[&str]) -> bool {
        Command::new("/bin/launchctl")
            .args(args)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    }

    fn loaded() -> bool {
        domain().is_some_and(|d| launchctl(&["print", &format!("{d}/{AGENT_LABEL}")]))
    }

    /// A development build installs the agent only when asked to (`PURICAT_BACKUP_AGENT=1`):
    /// the end-to-end test saves schedules and must leave nothing in the user's LaunchAgents.
    fn allowed() -> bool {
        !cfg!(debug_assertions) || std::env::var("PURICAT_BACKUP_AGENT").as_deref() == Ok("1")
    }

    pub fn status(jobs: &[BackupJob], data_dir: &Path) -> AgentStatus {
        let needed = jobs.iter().any(|j| j.schedule != Schedule::Off);
        if !allowed() {
            return AgentStatus {
                supported: false,
                needed,
                installed: false,
                problem: needed.then(|| "A development build does not install the background runner: scheduled backups do not run.".into()),
            };
        }
        let wanted = std::env::current_exe()
            .ok()
            .map(|exe| agent_plist(AGENT_LABEL, &exe, data_dir, jobs));
        let on_disk = plist_path().and_then(|p| std::fs::read_to_string(p).ok());
        let installed = needed && loaded() && on_disk.is_some() && on_disk == wanted;
        AgentStatus {
            supported: true,
            needed,
            installed,
            problem: (needed && !installed)
                .then(|| "The background runner is not installed in macOS, so scheduled backups do not run. Save the schedule again to install it.".into()),
        }
    }

    /// Make launchd's state match the jobs: the agent with their times, or no agent.
    pub fn sync(jobs: &[BackupJob], data_dir: &Path) -> Result<AgentStatus> {
        if !allowed() {
            return Ok(status(jobs, data_dir));
        }
        let (Some(path), Some(domain)) = (plist_path(), domain()) else {
            return Err(Error::Unsupported(
                "The home folder could not be found".into(),
            ));
        };
        let target = format!("{domain}/{AGENT_LABEL}");
        if !jobs.iter().any(|j| j.schedule != Schedule::Off) {
            launchctl(&["bootout", &target]);
            let _ = std::fs::remove_file(&path);
            return Ok(status(jobs, data_dir));
        }
        let exe = std::env::current_exe()?;
        let plist = agent_plist(AGENT_LABEL, &exe, data_dir, jobs);
        if std::fs::read_to_string(&path).ok().as_deref() != Some(plist.as_str()) || !loaded() {
            if let Some(dir) = path.parent() {
                std::fs::create_dir_all(dir)?;
            }
            std::fs::write(&path, plist)?;
            // Loaded with the old times, if at all: out first, then in again.
            launchctl(&["bootout", &target]);
            if !launchctl(&["bootstrap", &domain, &path.to_string_lossy()]) {
                return Err(Error::Unsupported(
                    "macOS did not accept the background runner (launchctl bootstrap failed). The schedule is saved, but it will not run.".into(),
                ));
            }
        }
        Ok(status(jobs, data_dir))
    }
}

#[cfg(not(target_os = "macos"))]
mod launchd {
    use super::*;

    pub fn status(jobs: &[BackupJob], _data_dir: &Path) -> AgentStatus {
        let needed = jobs.iter().any(|j| j.schedule != Schedule::Off);
        AgentStatus {
            supported: false,
            needed,
            installed: false,
            problem: needed.then(|| "Scheduled backups are available on macOS only.".into()),
        }
    }

    pub fn sync(jobs: &[BackupJob], data_dir: &Path) -> Result<AgentStatus> {
        Ok(status(jobs, data_dir))
    }
}

/// Bring the agent in line with the jobs, off the async executor (it runs `launchctl`).
pub async fn sync_agent(state: &AppState) -> Result<AgentStatus> {
    let jobs = state.store.list_backup_jobs().await?;
    let data_dir = state.data_dir.clone();
    tokio::task::spawn_blocking(move || launchd::sync(&jobs, &data_dir))
        .await
        .map_err(|e| Error::Unsupported(e.to_string()))?
}

// ---- the backup passphrase (ADR 0052) -------------------------------------------------

/// The passphrase encrypted backups are made with, from the credential store.
async fn saved_passphrase(state: &AppState) -> Result<Option<String>> {
    state
        .with_secrets(|s| s.get(BACKUP_PASSPHRASE_KEY))
        .await
        .map(|p| p.filter(|p| !p.is_empty()))
}

/// The saved passphrase, which a backup to encrypt cannot be made without.
async fn passphrase_to_encrypt(state: &AppState) -> Result<String> {
    saved_passphrase(state).await?.ok_or_else(|| {
        Error::Invalid(
            "No backup passphrase is saved: set one before turning encryption on.".into(),
        )
    })
}

/// Save the passphrase that backups are encrypted with from now on, in the credential store.
/// Backups made before keep the passphrase they were made with. It never comes back to the
/// web view.
#[tauri::command]
pub async fn set_backup_passphrase(state: State<'_, AppState>, passphrase: String) -> Result<()> {
    crypt::check_new_passphrase(&passphrase)?;
    state
        .with_secrets(move |s| s.set(BACKUP_PASSPHRASE_KEY, &passphrase))
        .await
}

/// Whether an encrypted backup opens: with `passphrase` when one is typed, else with the
/// saved one. `saved` says whether a passphrase is saved at all.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PassphraseCheck {
    saved: bool,
    opens: bool,
}

#[tauri::command]
pub async fn check_backup_passphrase(
    state: State<'_, AppState>,
    id: String,
    run: i64,
    passphrase: Option<String>,
) -> Result<PassphraseCheck> {
    let file = backup_file(&state, &id, run).await?.0;
    let saved = saved_passphrase(&state).await?;
    let key = match passphrase.filter(|p| !p.is_empty()).or(saved.clone()) {
        Some(key) => key,
        None => {
            return Ok(PassphraseCheck {
                saved: false,
                opens: false,
            })
        }
    };
    let opens = match opens_with(&file, &key).await {
        Ok(()) => true,
        Err(Error::Passphrase(_)) => false,
        Err(e) => return Err(e),
    };
    Ok(PassphraseCheck {
        saved: saved.is_some(),
        opens,
    })
}

/// Read the header of `file` with `key`: about a second of work, off the async threads.
async fn opens_with(file: &Path, key: &str) -> Result<()> {
    let (file, key) = (file.to_path_buf(), key.to_string());
    tokio::task::spawn_blocking(move || crypt::check(&file, &key))
        .await
        .map_err(|e| Error::Unsupported(e.to_string()))?
}

/// The passphrase a restore of `file` uses, checked against the file before anything is
/// created, replaced or backed up: the one typed, else the saved one. `None` for a plain file.
async fn passphrase_for(
    state: &AppState,
    file: &Path,
    typed: Option<String>,
) -> Result<Option<String>> {
    if !crypt::is_encrypted(file) {
        return Ok(None);
    }
    let key = match typed.filter(|p| !p.is_empty()) {
        Some(key) => key,
        None => saved_passphrase(state).await?.ok_or_else(|| {
            Error::Passphrase(
                "This backup is encrypted, and no backup passphrase is saved: type its passphrase to restore it.".into(),
            )
        })?,
    };
    opens_with(file, &key).await?;
    Ok(Some(key))
}

// ---- commands --------------------------------------------------------------------------

/// Everything the backup dialog of one database shows when it opens.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupPlan {
    server_version: String,
    /// The dump tool that would be used, or why none can be.
    choice: Choice,
    /// The settings saved for this database, if any.
    job: Option<BackupJob>,
    /// The folder offered when none was chosen yet.
    default_destination: String,
    runs: Vec<BackupRun>,
    agent: AgentStatus,
    /// The next time the schedule runs, as local time `YYYY-MM-DDTHH:MM`, when it will.
    next_run: Option<String>,
    /// A backup passphrase is saved, so backups can be encrypted.
    passphrase_set: bool,
}

fn default_destination() -> String {
    std::env::var_os("HOME")
        .map(|home| {
            PathBuf::from(home)
                .join("Documents")
                .join("PuriCat Backups")
        })
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned()
}

fn next_run(job: Option<&BackupJob>, agent: &AgentStatus) -> Option<String> {
    // Never a time for a schedule that nothing will run.
    if !agent.installed {
        return None;
    }
    let next = job?.schedule.next(chrono::Local::now().naive_local())?;
    Some(next.format("%Y-%m-%dT%H:%M").to_string())
}

async fn agent_status(state: &AppState) -> Result<AgentStatus> {
    let jobs = state.store.list_backup_jobs().await?;
    let data_dir = state.data_dir.clone();
    tokio::task::spawn_blocking(move || launchd::status(&jobs, &data_dir))
        .await
        .map_err(|e| Error::Unsupported(e.to_string()))
}

#[tauri::command]
pub async fn backup_plan(
    state: State<'_, AppState>,
    id: String,
    database: String,
) -> Result<BackupPlan> {
    let profile = state.store.get_connection(&id).await?;
    let server_version = state.session(&id).await?.server_info().await?.version;
    let tools = backup::find_tools(profile.engine).await;
    let job = state.store.backup_job_for(&id, &database).await?;
    let agent = agent_status(&state).await?;
    let passphrase_set = saved_passphrase(&state).await?.is_some();
    Ok(BackupPlan {
        passphrase_set,
        choice: backup::choose(profile.engine, &server_version, &tools),
        server_version,
        next_run: next_run(job.as_ref(), &agent),
        job,
        default_destination: default_destination(),
        runs: state
            .store
            .list_backup_runs(Some((&id, &database)), 20)
            .await?,
        agent,
    })
}

/// Let the user choose the folder backups go to. `None` when the dialog was cancelled.
#[tauri::command]
pub async fn pick_backup_folder(
    window: tauri::WebviewWindow,
    state: State<'_, AppState>,
) -> Result<Option<String>> {
    let path = match e2e_pick(&state) {
        Some(answer) => answer,
        None => {
            use tauri_plugin_dialog::DialogExt;
            let (chosen, answer) = tokio::sync::oneshot::channel();
            window
                .dialog()
                .file()
                .set_parent(&window)
                .set_can_create_directories(true)
                .pick_folder(move |folder| {
                    let _ = chosen.send(folder);
                });
            match answer.await {
                Ok(Some(folder)) => Some(
                    folder
                        .into_path()
                        .map_err(|e| Error::Invalid(format!("This folder cannot be used: {e}")))?,
                ),
                _ => None,
            }
        }
    };
    Ok(path.map(|p| p.to_string_lossy().into_owned()))
}

/// What the dialog sends: where, in which form, when, and how many to keep.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupSettings {
    destination: String,
    format: Format,
    compress: bool,
    #[serde(default)]
    encrypt: bool,
    schedule: Schedule,
    keep: u32,
}

/// The folder backups go to: an absolute path, created if it is not there yet.
fn prepared_destination(text: &str) -> Result<PathBuf> {
    let path = PathBuf::from(text.trim());
    if !path.is_absolute() {
        return Err(Error::Invalid("Choose the folder the backups go to".into()));
    }
    std::fs::create_dir_all(&path).map_err(|e| {
        Error::Invalid(format!("The folder {} cannot be used: {e}", path.display()))
    })?;
    Ok(path)
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SavedJob {
    job: BackupJob,
    agent: AgentStatus,
    next_run: Option<String>,
}

async fn save_job(
    state: &AppState,
    id: &str,
    database: &str,
    settings: BackupSettings,
) -> Result<BackupJob> {
    let profile = state.store.get_connection(id).await?;
    if !matches!(profile.engine, Engine::Mysql | Engine::Postgres) {
        return Err(Error::Unsupported(
            "Backups are available for MySQL and PostgreSQL connections.".into(),
        ));
    }
    if settings.format == Format::Custom && profile.engine != Engine::Postgres {
        return Err(Error::Invalid(
            "The custom archive format is PostgreSQL's".into(),
        ));
    }
    let destination = prepared_destination(&settings.destination)?;
    if settings.encrypt {
        passphrase_to_encrypt(state).await?;
    }
    state
        .store
        .save_backup_job(&BackupJob {
            id: 0,
            connection_id: id.to_string(),
            database: database.to_string(),
            destination: destination.to_string_lossy().into_owned(),
            format: settings.format,
            compress: settings.compress,
            encrypt: settings.encrypt,
            schedule: settings.schedule.validated()?,
            keep: settings.keep.min(1000),
            updated_at: 0,
        })
        .await
}

/// Save a database's backup settings and bring the background runner in line with every
/// schedule there is. Installing or removing the runner is what saving a schedule asks for:
/// the dialog says so before this is called.
#[tauri::command]
pub async fn save_backup_job(
    state: State<'_, AppState>,
    id: String,
    database: String,
    settings: BackupSettings,
) -> Result<SavedJob> {
    let job = save_job(&state, &id, &database, settings).await?;
    let agent = sync_agent(&state).await?;
    Ok(SavedJob {
        next_run: next_run(Some(&job), &agent),
        job,
        agent,
    })
}

/// Where a backup made now goes, and in which form.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupTarget {
    destination: String,
    format: Format,
    compress: bool,
    #[serde(default)]
    encrypt: bool,
}

/// Back the database up now, with these settings, which are remembered for the next time
/// (the schedule and the number to keep stay as they were). `job` names the run for
/// `cancel_job`. The run is in the history whatever its outcome.
#[tauri::command]
pub async fn run_backup(
    state: State<'_, AppState>,
    id: String,
    database: String,
    target: BackupTarget,
    job: String,
    on_progress: Channel<u64>,
) -> Result<BackupRun> {
    let BackupTarget {
        destination,
        format,
        compress,
        encrypt,
    } = target;
    let profile = state.store.get_connection(&id).await?;
    let server_version = state.session(&id).await?.server_info().await?.version;
    let saved = state.store.backup_job_for(&id, &database).await?;
    let (schedule, keep) = saved
        .map(|j| (j.schedule, j.keep))
        .unwrap_or((Schedule::Off, 7));
    let settings = BackupSettings {
        destination,
        format,
        compress,
        encrypt,
        schedule,
        keep,
    };
    let remembered = save_job(&state, &id, &database, settings).await?;
    let password = stored_password(&state, &profile).await?;
    let passphrase = match encrypt {
        true => Some(passphrase_to_encrypt(&state).await?),
        false => None,
    };

    let stop = Arc::new(AtomicBool::new(false));
    state.jobs.lock().unwrap().insert(job.clone(), stop.clone());
    let mut reported = 0u64;
    let run = backup_schedule::perform(
        &state.store,
        Subject {
            profile: &profile,
            password: password.as_deref(),
            passphrase: passphrase.as_deref(),
            server_version: &server_version,
            scheduled: false,
            keep: 0,
            started_at: now_ms(),
        },
        &BackupRequest {
            database,
            destination: remembered.destination.into(),
            format,
            compress,
            encrypt,
        },
        &stop,
        |bytes| {
            // A message per megabyte is plenty for a progress line.
            if bytes - reported >= 1024 * 1024 || bytes < reported {
                reported = bytes;
                let _ = on_progress.send(bytes);
            }
        },
    )
    .await;
    state.jobs.lock().unwrap().remove(&job);
    run
}

/// The history: of one database, or of everything.
#[tauri::command]
pub async fn list_backup_runs(
    state: State<'_, AppState>,
    id: Option<String>,
    database: Option<String>,
    limit: u32,
) -> Result<Vec<BackupRun>> {
    let of = id.as_deref().zip(database.as_deref());
    state.store.list_backup_runs(of, limit).await
}

/// Show a backup in Finder. Only a file the history recorded: the web view names a run,
/// never a path.
#[tauri::command]
pub async fn reveal_backup(state: State<'_, AppState>, run: i64) -> Result<()> {
    let run = state.store.get_backup_run(run).await?;
    let file = run
        .file
        .filter(|f| run.removed_at.is_none() && Path::new(f).is_file())
        .ok_or_else(|| Error::NotFound("The backup file".into()))?;
    #[cfg(target_os = "macos")]
    {
        let shown = tokio::process::Command::new("/usr/bin/open")
            .arg("-R")
            .arg("--")
            .arg(&file)
            .status()
            .await?;
        if !shown.success() {
            return Err(Error::Unsupported(format!("Finder could not show {file}")));
        }
        Ok(())
    }
    #[cfg(not(target_os = "macos"))]
    {
        Err(Error::Unsupported(format!("The file is {file}")))
    }
}

// ---- restoring a backup into a new database --------------------------------------------

/// What the restore dialog shows before anything runs.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RestorePlan {
    /// The exact `CREATE DATABASE` statement that makes the database the backup goes into.
    statement: String,
    /// The program that loads the backup, with its version.
    client: String,
    client_path: String,
    /// A failed or stopped load leaves the new database empty (PostgreSQL) or not (MySQL).
    all_or_nothing: bool,
    /// The file is encrypted: it needs its passphrase ([`check_backup_passphrase`]).
    encrypted: bool,
}

/// Everything a restore needs, checked: the run is a backup of this connection whose file
/// is still what PuriCat wrote, a client fits it, and the new database has a valid name
/// that is not taken.
struct Restore {
    profile: ConnectionProfile,
    session: Arc<Session>,
    tool: backup::DumpTool,
    client: PathBuf,
    file: PathBuf,
    spec: NewDatabase,
    statement: String,
}

/// The backup a restore loads, checked: a run of this connection's history whose file is
/// still what PuriCat wrote, and the client that loads it.
struct Loadable {
    profile: ConnectionProfile,
    session: Arc<Session>,
    run: BackupRun,
    tool: backup::DumpTool,
    client: PathBuf,
    file: PathBuf,
    kind: restore::Kind,
}

/// The file of a run of this connection's history, still as PuriCat wrote it.
async fn backup_file(state: &AppState, id: &str, run: i64) -> Result<(PathBuf, BackupRun)> {
    let run = state.store.get_backup_run(run).await?;
    // The web view names a run, never a path: only a file the history recorded is loaded.
    if run.connection_id != id {
        return Err(Error::Invalid(
            "This backup was made from another connection.".into(),
        ));
    }
    let file = run
        .file
        .as_deref()
        .filter(|_| run.status == "ok" && run.removed_at.is_none())
        .map(PathBuf::from)
        .filter(|f| f.is_file())
        .ok_or_else(|| Error::NotFound("The backup file".into()))?;
    // Not proof against a deliberate change, but a file that was cut, replaced or edited
    // since PuriCat wrote it rarely keeps its size.
    let size = std::fs::metadata(&file)?.len() as i64;
    if run.bytes.is_some_and(|recorded| recorded != size) {
        return Err(Error::Invalid(format!(
            "{} has changed since PuriCat made it ({size} bytes now, {} then). PuriCat restores only a backup that is as it wrote it.",
            file.display(),
            run.bytes.unwrap_or(0)
        )));
    }
    Ok((file, run))
}

async fn loadable(state: &AppState, id: &str, run: i64) -> Result<Loadable> {
    let profile = state.store.get_connection(id).await?;
    let (file, run) = backup_file(state, id, run).await?;
    let kind = restore::Kind::of(&file)
        .ok_or_else(|| Error::Invalid(format!("{} is not a backup file.", file.display())))?;

    let session = state.session(id).await?;
    let server_version = session.server_info().await?.version;
    let tools = backup::find_tools(profile.engine).await;
    let choice = backup::choose(profile.engine, &server_version, &tools);
    let tool = choice
        .tool
        .ok_or_else(|| Error::Unsupported(choice.problem.unwrap_or_default()))?;
    let client = restore::client_for(&tool, kind)?;
    restore::check_made_by(&run.tool, &tool)?;
    Ok(Loadable {
        profile,
        session,
        run,
        tool,
        client,
        file,
        kind,
    })
}

async fn prepared_restore(state: &AppState, id: &str, run: i64, database: &str) -> Result<Restore> {
    let Loadable {
        profile,
        session,
        run,
        tool,
        client,
        file,
        ..
    } = loadable(state, id, run).await?;
    let name = database.trim();
    // The new database gets the character set of the one the backup came from, while that
    // one is still there: a MySQL dump of one database does not carry it.
    let (charset, collation) = match profile.engine {
        Engine::Mysql => session
            .database_details(&run.database)
            .await
            .map(|d| (d.charset, d.collation))
            .unwrap_or_default(),
        _ => (None, None),
    };
    let spec = NewDatabase {
        name: name.to_string(),
        charset,
        collation,
        ..Default::default()
    };
    let statement = session.create_database_sql(&spec)?;
    // The server refuses a taken name too, when the statement runs; this says it earlier
    // and in PuriCat's words. MySQL's database names may differ by case only on some servers.
    let taken = session.list_databases().await?.iter().any(|d| {
        d.name == name || (profile.engine == Engine::Mysql && d.name.eq_ignore_ascii_case(name))
    });
    if taken {
        return Err(Error::Conflict(format!(
            "A database named “{name}” already exists. A backup is restored into a new database only: nothing that exists is replaced."
        )));
    }
    Ok(Restore {
        profile,
        session,
        tool,
        client,
        file,
        spec,
        statement,
    })
}

fn client_label(client: &Path, tool: &backup::DumpTool) -> String {
    let name = client
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    format!("{name} {}", tool.version)
}

/// What restoring this backup into a new database named `database` would do. Runs nothing.
#[tauri::command]
pub async fn restore_plan(
    state: State<'_, AppState>,
    id: String,
    run: i64,
    database: String,
) -> Result<RestorePlan> {
    let prepared = prepared_restore(&state, &id, run, &database).await?;
    Ok(RestorePlan {
        client: client_label(&prepared.client, &prepared.tool),
        client_path: prepared.client.to_string_lossy().into_owned(),
        all_or_nothing: restore::all_or_nothing(prepared.profile.engine),
        encrypted: crypt::is_encrypted(&prepared.file),
        statement: prepared.statement,
    })
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Restored {
    database: String,
    /// The statement that created it.
    statement: String,
    duration_ms: u64,
}

/// Create the database and load the backup into it. `job` names the run for `cancel_job`;
/// progress is the number of bytes of the file read so far (a SQL dump only). An encrypted
/// backup is opened with `passphrase` when one is typed, else with the saved one; a
/// passphrase that does not open it stops the restore before the database is created.
///
/// A load that fails or is stopped leaves the database it was going into: empty on
/// PostgreSQL, with what was loaded up to then on MySQL. PuriCat does not drop it by itself.
#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub async fn restore_backup(
    state: State<'_, AppState>,
    id: String,
    run: i64,
    database: String,
    passphrase: Option<String>,
    job: String,
    on_progress: Channel<u64>,
) -> Result<Restored> {
    if state.store.get_connection(&id).await?.read_only {
        return Err(Error::Invalid(
            "This connection is read-only. Turn off the read-only session in its settings to restore a backup.".into(),
        ));
    }
    let prepared = prepared_restore(&state, &id, run, &database).await?;
    let passphrase = passphrase_for(&state, &prepared.file, passphrase).await?;
    let password = stored_password(&state, &prepared.profile).await?;
    let stop = Arc::new(AtomicBool::new(false));
    state.jobs.lock().unwrap().insert(job.clone(), stop.clone());

    let outcome = async {
        // Fails when the name was taken in the meantime: the statement has no IF NOT EXISTS.
        let statement = prepared.session.create_database(&prepared.spec).await?;
        let name = prepared.spec.name.clone();
        let mut reported = 0u64;
        let done = restore::run(
            &prepared.profile,
            password.as_deref(),
            &prepared.tool,
            &prepared.file,
            passphrase.as_deref(),
            &name,
            &stop,
            |bytes| {
                if bytes - reported >= 256 * 1024 {
                    reported = bytes;
                    let _ = on_progress.send(bytes);
                }
            },
        )
        .await
        .map_err(|e| {
            let note = format!(" The database “{name}” was created for this restore and is still there: drop it from its menu before trying again.");
            match e {
                Error::Database(text) => Error::Database(text + &note),
                Error::Conflict(text) => Error::Conflict(text + &note),
                Error::Invalid(text) => Error::Invalid(text + &note),
                other => other,
            }
        })?;
        Ok(Restored {
            database: name,
            statement,
            duration_ms: done.duration_ms,
        })
    }
    .await;
    state.jobs.lock().unwrap().remove(&job);
    outcome
}

// ---- restoring a backup over a database that exists (ADR 0049) -------------------------

/// What the restore dialog shows before a restore over a database. Runs nothing.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RestoreOverPlan {
    /// The program that loads the backup, with its version.
    client: String,
    client_path: String,
    /// A failed or stopped load leaves the database as it was (PostgreSQL) or not (MySQL).
    all_or_nothing: bool,
    /// How many tables and views the database holds now, when that could be counted.
    tables: Option<u64>,
    /// Where the backup made first goes: the folder of this database's backups, else the
    /// folder of the backup being restored.
    backup_folder: String,
    /// The backup made first is encrypted, as this database's backups are set to be.
    backup_encrypted: bool,
    /// The file to restore is encrypted: it needs its passphrase.
    encrypted: bool,
}

/// What a restore over `target` may not be: the server's own database, one that is not on
/// the server, or a backup that holds nothing to replace what is there with.
fn check_over(
    engine: Engine,
    kind: restore::Kind,
    target: &str,
    existing: &[String],
) -> Result<()> {
    restore::can_restore_over(engine, kind)?;
    if puricat_core::db::ddl::is_protected(engine, target) {
        return Err(Error::Invalid(format!(
            "“{target}” is the server's own database: a backup is not restored over it."
        )));
    }
    if !existing.iter().any(|name| name == target) {
        return Err(Error::NotFound(format!("The database “{target}”")));
    }
    Ok(())
}

/// The typed name is checked here too, so that nothing but that confirmation reaches a load.
fn confirmed(typed: &str, target: &str) -> Result<()> {
    if typed != target {
        return Err(Error::Invalid(
            "Type the database's name exactly as it is shown to restore the backup over it.".into(),
        ));
    }
    Ok(())
}

/// The backup made before a restore over `target` must have been kept, or nothing loads.
fn backed_up(run: &BackupRun, target: &str) -> Result<()> {
    match run.status.as_str() {
        "ok" => Ok(()),
        "stopped" => Err(Error::Conflict(format!(
            "The restore was stopped while “{target}” was being backed up. Nothing was restored."
        ))),
        _ => Err(Error::Database(format!(
            "“{target}” could not be backed up first, so nothing was restored: {}",
            run.message
        ))),
    }
}

struct RestoreOver {
    loadable: Loadable,
    tables: Option<u64>,
    backup_folder: PathBuf,
    backup_encrypted: bool,
}

async fn prepared_over(state: &AppState, id: &str, run: i64, target: &str) -> Result<RestoreOver> {
    let loadable = loadable(state, id, run).await?;
    let existing: Vec<String> = loadable
        .session
        .list_databases()
        .await?
        .into_iter()
        .map(|d| d.name)
        .collect();
    check_over(loadable.profile.engine, loadable.kind, target, &existing)?;
    let tables = loadable
        .session
        .database_details(target)
        .await
        .ok()
        .and_then(|d| d.tables);
    let job = state.store.backup_job_for(id, target).await?;
    let backup_encrypted = job.as_ref().is_some_and(|j| j.encrypt);
    let backup_folder = match job {
        Some(job) => PathBuf::from(job.destination),
        None => loadable
            .file
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_default(),
    };
    Ok(RestoreOver {
        loadable,
        tables,
        backup_folder,
        backup_encrypted,
    })
}

/// What restoring this backup over the database `target` would do. Runs nothing.
#[tauri::command]
pub async fn restore_over_plan(
    state: State<'_, AppState>,
    id: String,
    run: i64,
    target: String,
) -> Result<RestoreOverPlan> {
    let prepared = prepared_over(&state, &id, run, &target).await?;
    let l = &prepared.loadable;
    Ok(RestoreOverPlan {
        client: client_label(&l.client, &l.tool),
        client_path: l.client.to_string_lossy().into_owned(),
        all_or_nothing: restore::all_or_nothing(l.profile.engine),
        tables: prepared.tables,
        backup_folder: prepared.backup_folder.to_string_lossy().into_owned(),
        backup_encrypted: prepared.backup_encrypted,
        encrypted: crypt::is_encrypted(&l.file),
    })
}

/// How far a restore over a database is: the backup made first, then the load. `bytes` is
/// the size of the backup so far, then the part of the file loaded (a SQL dump only).
#[derive(Serialize, Clone)]
#[serde(tag = "step", rename_all = "camelCase")]
pub enum RestoreStep {
    Backup { bytes: u64 },
    Load { bytes: u64 },
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RestoredOver {
    database: String,
    duration_ms: u64,
    /// The backup of the database made before the load, when one was asked for.
    backup: Option<BackupRun>,
}

/// Restore a backup over the database `target`: what the backup holds replaces what has
/// its name there; what it does not hold stays. `typed` is what the user typed to confirm.
/// With `backup_first`, `target` is backed up before anything is loaded, and nothing is
/// loaded unless that backup was kept. `job` names the run for `cancel_job`.
#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub async fn restore_over(
    state: State<'_, AppState>,
    id: String,
    run: i64,
    target: String,
    typed: String,
    backup_first: bool,
    passphrase: Option<String>,
    job: String,
    on_progress: Channel<RestoreStep>,
) -> Result<RestoredOver> {
    if state.store.get_connection(&id).await?.read_only {
        return Err(Error::Invalid(
            "This connection is read-only. Turn off the read-only session in its settings to restore a backup.".into(),
        ));
    }
    confirmed(&typed, &target)?;
    let prepared = prepared_over(&state, &id, run, &target).await?;
    let l = &prepared.loadable;
    // Both checked before anything is backed up or replaced.
    let passphrase = passphrase_for(&state, &l.file, passphrase).await?;
    let backup_passphrase = match backup_first && prepared.backup_encrypted {
        true => Some(passphrase_to_encrypt(&state).await?),
        false => None,
    };
    let password = stored_password(&state, &l.profile).await?;
    let stop = Arc::new(AtomicBool::new(false));
    state.jobs.lock().unwrap().insert(job.clone(), stop.clone());

    let outcome = async {
        let started = std::time::Instant::now();
        let backup = if backup_first {
            let server_version = l.session.server_info().await?.version;
            let mut reported = 0u64;
            let made = backup_schedule::perform(
                &state.store,
                Subject {
                    profile: &l.profile,
                    password: password.as_deref(),
                    passphrase: backup_passphrase.as_deref(),
                    server_version: &server_version,
                    scheduled: false,
                    keep: 0,
                    started_at: now_ms(),
                },
                &BackupRequest {
                    database: target.clone(),
                    destination: prepared.backup_folder.clone(),
                    // PostgreSQL's own format, so that this backup can be restored over the
                    // database in turn; a SQL dump of PostgreSQL could not.
                    format: match l.profile.engine {
                        Engine::Postgres => Format::Custom,
                        _ => Format::Sql,
                    },
                    compress: true,
                    encrypt: prepared.backup_encrypted,
                },
                &stop,
                |bytes| {
                    if bytes - reported >= 1024 * 1024 || bytes < reported {
                        reported = bytes;
                        let _ = on_progress.send(RestoreStep::Backup { bytes });
                    }
                },
            )
            .await?;
            backed_up(&made, &target)?;
            Some(made)
        } else {
            None
        };
        let _ = on_progress.send(RestoreStep::Load { bytes: 0 });
        let mut reported = 0u64;
        restore::run_over(
            &l.profile,
            password.as_deref(),
            &l.tool,
            &l.file,
            passphrase.as_deref(),
            &target,
            &stop,
            |bytes| {
                if bytes - reported >= 256 * 1024 {
                    reported = bytes;
                    let _ = on_progress.send(RestoreStep::Load { bytes });
                }
            },
        )
        .await
        .map_err(|e| {
            // Where to go back to, when it was made.
            let Some(file) = backup.as_ref().and_then(|b| b.file.as_deref()) else {
                return e;
            };
            let note = format!(
                "\nThe backup of “{target}” made just before is {file}: restore it over “{target}” to go back."
            );
            match e {
                Error::Database(text) => Error::Database(text + &note),
                Error::Conflict(text) => Error::Conflict(text + &note),
                Error::Invalid(text) => Error::Invalid(text + &note),
                other => other,
            }
        })?;
        Ok(RestoredOver {
            database: target.clone(),
            duration_ms: started.elapsed().as_millis() as u64,
            backup,
        })
    }
    .await;
    state.jobs.lock().unwrap().remove(&job);
    // Whatever the outcome, connections that knew the old tables are not used again.
    l.session.release_database(&target).await;
    outcome
}

// ---- the runner ------------------------------------------------------------------------

/// Tell the user that a scheduled backup failed, through the system's notifications. The
/// texts are arguments of the script, never part of it.
fn notify(title: &str, body: &str) {
    #[cfg(target_os = "macos")]
    {
        let _ = std::process::Command::new("/usr/bin/osascript")
            .args([
                "-e",
                "on run argv",
                "-e",
                "display notification (item 2 of argv) with title (item 1 of argv)",
                "-e",
                "end run",
                title,
                body,
            ])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (title, body);
    }
}

/// `puricat --run-backups --data-dir <dir>`: run the jobs that are due, then end. No window.
/// The exit code is 0 unless the runner itself could not work; a failed backup is in the
/// history, in the log and in a notification.
pub fn run_backups(data_dir: &Path) -> std::result::Result<(), String> {
    // The same trusted SSH host keys as the app's, for a connection through a tunnel.
    puricat_core::ssh::use_known_hosts(data_dir.join("known_hosts"));
    // One runner at a time: launchd may start another while a long backup is running.
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(data_dir.join("backup-runner.lock"))
        .map_err(|e| format!("the lock file: {e}"))?;
    if lock.try_lock().is_err() {
        eprintln!(
            "{}: another backup runner is at work; nothing to do",
            stamp()
        );
        return Ok(());
    }
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|e| e.to_string())?;
    runtime.block_on(async {
        let store = Store::open(&data_dir.join("puricat.db"))
            .await
            .map_err(|e| e.to_string())?;
        let secrets = crate::state::secret_store();
        let password_of = |profile: &puricat_core::model::ConnectionProfile| {
            if profile.engine == Engine::Sqlite {
                return Ok(None);
            }
            secrets.get(&password_key(&profile.id))
        };
        let passphrase_of = || secrets.get(BACKUP_PASSPHRASE_KEY);
        let runs = backup_schedule::run_due(&store, password_of, passphrase_of, now_ms())
            .await
            .map_err(|e| e.to_string())?;
        for run in &runs {
            match run.status.as_str() {
                "ok" => eprintln!(
                    "{}: {} › {}: {} ({} bytes, {})",
                    stamp(),
                    run.connection_name,
                    run.database,
                    run.file.as_deref().unwrap_or(""),
                    run.bytes.unwrap_or(0),
                    run.tool
                ),
                _ => {
                    eprintln!(
                        "{}: {} › {}: FAILED: {}",
                        stamp(),
                        run.connection_name,
                        run.database,
                        run.message
                    );
                    notify(
                        "PuriCat: a scheduled backup failed",
                        &format!(
                            "{} › {}: {}",
                            run.connection_name, run.database, run.message
                        ),
                    );
                }
            }
        }
        if runs.is_empty() {
            eprintln!("{}: no backup is due", stamp());
        }
        Ok(())
    })
}

fn stamp() -> String {
    chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn job(schedule: Schedule) -> BackupJob {
        BackupJob {
            id: 1,
            connection_id: "c".into(),
            database: "d".into(),
            destination: "/b".into(),
            format: Format::Sql,
            compress: true,
            encrypt: false,
            schedule,
            keep: 7,
            updated_at: 0,
        }
    }

    #[test]
    fn the_agent_starts_the_runner_at_every_scheduled_time_once() {
        let jobs = [
            job(Schedule::Daily { hour: 2, minute: 0 }),
            job(Schedule::Off),
            job(Schedule::Weekly {
                days: vec![1, 7],
                hour: 23,
                minute: 30,
            }),
            // The same time as the first job: one entry.
            job(Schedule::Daily { hour: 2, minute: 0 }),
        ];
        let plist = agent_plist(
            "com.example.backups",
            Path::new("/Applications/Puri & Cat <1>.app/Contents/MacOS/puricat"),
            Path::new("/Users/someone/Library/Application Support/com.purivaro.puricat"),
            &jobs,
        );
        assert!(plist.contains("<key>Label</key><string>com.example.backups</string>"));
        // The path is text, whatever is in it.
        assert!(plist.contains(
            "<string>/Applications/Puri &amp; Cat &lt;1&gt;.app/Contents/MacOS/puricat</string>"
        ));
        assert!(plist.contains("<string>--run-backups</string>\n    <string>--data-dir</string>\n    <string>/Users/someone/Library/Application Support/com.purivaro.puricat</string>"));
        let entries: Vec<&str> = plist
            .lines()
            .filter(|l| l.contains("<key>Hour</key>"))
            .map(str::trim)
            .collect();
        assert_eq!(
            entries,
            [
                "<dict><key>Hour</key><integer>2</integer><key>Minute</key><integer>0</integer></dict>",
                "<dict><key>Weekday</key><integer>0</integer><key>Hour</key><integer>23</integer><key>Minute</key><integer>30</integer></dict>",
                "<dict><key>Weekday</key><integer>1</integer><key>Hour</key><integer>23</integer><key>Minute</key><integer>30</integer></dict>",
            ]
        );
        assert!(plist.contains("backup-runner.log</string>"));
    }

    #[test]
    fn a_restore_over_a_database_is_refused_before_anything_runs() {
        use restore::Kind;
        let on = |names: &[&str]| names.iter().map(|n| n.to_string()).collect::<Vec<_>>();
        let existing = on(&["shop", "mysql", "postgres", "Shop2"]);
        assert!(check_over(Engine::Mysql, Kind::SqlGz, "shop", &existing).is_ok());
        assert!(check_over(Engine::Postgres, Kind::Archive, "shop", &existing).is_ok());
        // The server's own databases.
        for (engine, kind, name) in [
            (Engine::Mysql, Kind::SqlGz, "mysql"),
            (Engine::Postgres, Kind::Archive, "postgres"),
        ] {
            let refused = check_over(engine, kind, name, &existing).unwrap_err();
            assert!(
                matches!(&refused, Error::Invalid(m) if m.contains("server's own database")),
                "{refused}"
            );
        }
        // One that is not on the server (gone since the dialog listed it, or another case).
        for name in ["gone", "shop2", ""] {
            assert!(matches!(
                check_over(Engine::Mysql, Kind::SqlGz, name, &existing),
                Err(Error::NotFound(_))
            ));
        }
        // A PostgreSQL SQL dump holds nothing that replaces.
        assert!(matches!(
            check_over(Engine::Postgres, Kind::SqlGz, "shop", &existing),
            Err(Error::Unsupported(_))
        ));
    }

    #[test]
    fn a_restore_over_a_database_needs_its_name_typed_and_its_backup_kept() {
        assert!(confirmed("shop", "shop").is_ok());
        for typed in ["", "Shop", "shop ", " shop", "sho"] {
            assert!(
                matches!(confirmed(typed, "shop"), Err(Error::Invalid(_))),
                "{typed:?}"
            );
        }
        let run = |status: &str, message: &str| BackupRun {
            id: 1,
            started_at: 0,
            finished_at: 0,
            connection_id: "c".into(),
            connection_name: "C".into(),
            database: "shop".into(),
            scheduled: false,
            status: status.into(),
            file: (status == "ok").then(|| "/b/C_shop.sql.gz".into()),
            bytes: None,
            tool: "mysqldump 9.3.0".into(),
            message: message.into(),
            removed_at: None,
        };
        assert!(backed_up(&run("ok", ""), "shop").is_ok());
        let failed = backed_up(&run("failed", "The folder /b does not exist"), "shop").unwrap_err();
        assert!(
            matches!(&failed, Error::Database(m) if m.contains("nothing was restored") && m.contains("/b does not exist")),
            "{failed}"
        );
        let stopped = backed_up(&run("stopped", "stopped"), "shop").unwrap_err();
        assert!(
            matches!(&stopped, Error::Conflict(m) if m.contains("Nothing was restored")),
            "{stopped}"
        );
    }

    #[test]
    fn the_folder_must_be_a_full_path() {
        assert!(prepared_destination("").is_err());
        assert!(prepared_destination("Backups").is_err());
        assert!(prepared_destination("~/Backups").is_err());
        let dir = std::env::temp_dir()
            .join(format!("puricat-test-{}", std::process::id()))
            .join("new folder");
        assert_eq!(
            prepared_destination(&format!("  {}  ", dir.display())).unwrap(),
            dir
        );
        assert!(dir.is_dir());
        std::fs::remove_dir_all(dir.parent().unwrap()).unwrap();
    }
}
