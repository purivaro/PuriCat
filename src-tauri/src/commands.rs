//! The IPC surface. Every command is a thin wrapper over `puricat-core`.
//!
//! Passwords cross this boundary in one direction only (UI -> backend). Nothing here
//! returns a stored secret; the UI learns only whether one exists.

use std::collections::HashMap;

use puricat_core::agent::{self, AgentEvent, ChatRequest, ModelChoice, ToolSetup};
use puricat_core::ai_detect::{self, CliStatus, Provider};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use puricat_core::db::console::{RunOptions, RunOutcome, Status};
use puricat_core::db::ddl::{
    self, AlterDatabase, DatabaseDetails, DatabaseOptions, Definition, Flush, NewDatabase,
    TableChange, ViewSpec,
};
use puricat_core::db::export::{self, Format};
use puricat_core::db::filter::Filter;
use puricat_core::db::script;
use puricat_core::db::smart::{Analysis, PasteRequest, UniqueKey};
use puricat_core::db::users::{self, Account, AccountDetails, AccountRef, Step, UserSpec};
use puricat_core::db::write::{ApplyResult, CellValue, ChangeSet, Statement};
use puricat_core::db::{
    CellContent, DbObject, Namespace, ObjectKind, PageRequest, QueryPreview, RowCount, RowPage,
    ServerInfo, Session, TableMeta, TableRef,
};
use puricat_core::model::{ConnectionProfile, Engine};
use puricat_core::secrets::password_key;
use puricat_core::store::{AuditEntry, HistoryEntry, SavedScript};
use puricat_core::table_file::{self, FileKind, FileTable, ReadOptions};
use puricat_core::{Error, Result};
use serde::{Deserialize, Serialize};
use tauri::ipc::Channel;
use tauri::State;

use crate::state::{AppState, ConsoleSlot, FileRows, Proposal};

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectionView {
    #[serde(flatten)]
    profile: ConnectionProfile,
    has_password: bool,
}

/// What to do with the stored password when saving or testing a profile.
#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "lowercase")]
pub enum PasswordChange {
    /// Leave the stored password as it is.
    Keep,
    Set {
        value: String,
    },
    Clear,
}

async fn view(state: &AppState, profile: ConnectionProfile) -> Result<ConnectionView> {
    let key = password_key(&profile.id);
    let has_password = state
        .with_secrets(move |s| Ok(s.get(&key)?.is_some()))
        .await?;
    Ok(ConnectionView {
        profile,
        has_password,
    })
}

pub(crate) async fn stored_password(
    state: &AppState,
    profile: &ConnectionProfile,
) -> Result<Option<String>> {
    // A SQLite file has no password: the keychain is not asked.
    if profile.id.is_empty() || profile.engine == Engine::Sqlite {
        return Ok(None);
    }
    let key = password_key(&profile.id);
    state.with_secrets(move |s| s.get(&key)).await
}

#[tauri::command]
pub async fn list_connections(state: State<'_, AppState>) -> Result<Vec<ConnectionView>> {
    let mut out = Vec::new();
    for profile in state.store.list_connections().await? {
        out.push(view(&state, profile).await?);
    }
    Ok(out)
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SaveResult {
    connection: ConnectionView,
    /// An open session was closed because the new settings change how to connect.
    session_closed: bool,
}

/// Fields that do not affect an already open session.
fn same_endpoint(a: &ConnectionProfile, b: &ConnectionProfile) -> bool {
    let cosmetic = |p: &ConnectionProfile| ConnectionProfile {
        name: String::new(),
        environment: Default::default(),
        favorite: false,
        tags: Vec::new(),
        group: None,
        color: None,
        bulk_review_rows: 0,
        created_at: 0,
        updated_at: 0,
        last_used_at: None,
        ..p.clone()
    };
    cosmetic(a) == cosmetic(b)
}

#[tauri::command]
pub async fn save_connection(
    state: State<'_, AppState>,
    profile: ConnectionProfile,
    password: PasswordChange,
) -> Result<SaveResult> {
    let previous = match profile.id.as_str() {
        "" => None,
        id => Some(state.store.get_connection(id).await?),
    };
    let password_changed = !matches!(password, PasswordChange::Keep);
    let saved = state.store.save_connection(profile).await?;
    let key = password_key(&saved.id);
    state
        .with_secrets(move |s| match password {
            PasswordChange::Keep => Ok(()),
            PasswordChange::Set { value } => s.set(&key, &value),
            PasswordChange::Clear => s.delete(&key),
        })
        .await?;
    // An open session keeps using the settings it was opened with: close it when they changed.
    let session_closed = match &previous {
        Some(old) if password_changed || !same_endpoint(old, &saved) => {
            state.remove_session(&saved.id).await
        }
        _ => false,
    };
    Ok(SaveResult {
        connection: view(&state, saved).await?,
        session_closed,
    })
}

#[tauri::command]
pub async fn duplicate_connection(
    state: State<'_, AppState>,
    id: String,
    name: String,
) -> Result<ConnectionView> {
    let mut copy = state.store.get_connection(&id).await?;
    let password = stored_password(&state, &copy).await?;
    copy.id = String::new();
    copy.name = name;
    copy.favorite = false;
    let saved = state.store.save_connection(copy).await?;
    if let Some(pw) = password {
        let key = password_key(&saved.id);
        state.with_secrets(move |s| s.set(&key, &pw)).await?;
    }
    view(&state, saved).await
}

#[tauri::command]
pub async fn delete_connection(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    id: String,
) -> Result<()> {
    state.remove_session(&id).await;
    let key = password_key(&id);
    // What was run on a connection, and the scripts saved for it, go with it. First, so that a failure here leaves the
    // connection whole rather than without its password.
    state.store.clear_history(&id).await?;
    state.store.clear_scripts(&id).await?;
    // Its backup schedules too, and with the last of them the background runner. The
    // backups already made stay where they are, and in the history.
    state.store.clear_backup_jobs(&id).await?;
    let _ = crate::backups::sync_agent(&state).await;
    state.with_secrets(move |s| s.delete(&key)).await?;
    state.store.delete_connection(&id).await?;
    // A Claude Code proposal waiting on it can no longer be approved.
    crate::link::withdraw_stale(&app, &state, None).await;
    Ok(())
}

/// Connect with the values currently in the form, without saving anything.
#[tauri::command]
pub async fn test_connection(
    state: State<'_, AppState>,
    profile: ConnectionProfile,
    password: PasswordChange,
) -> Result<ServerInfo> {
    let profile = profile.normalized()?;
    let password = match password {
        PasswordChange::Set { value } => Some(value),
        PasswordChange::Clear => None,
        PasswordChange::Keep => stored_password(&state, &profile).await?,
    };
    let started = std::time::Instant::now();
    let session = Session::connect(&profile, password.as_deref()).await?;
    let info = session.server_info().await;
    session.close().await;
    let mut info = info?;
    info.connect_ms = started.elapsed().as_millis() as u64;
    Ok(info)
}

#[tauri::command]
pub async fn open_connection(state: State<'_, AppState>, id: String) -> Result<ServerInfo> {
    let profile = state.store.get_connection(&id).await?;
    let password = stored_password(&state, &profile).await?;
    let started = std::time::Instant::now();
    let session = Session::connect(&profile, password.as_deref()).await?;
    let mut info = match session.server_info().await {
        Ok(info) => info,
        Err(e) => {
            session.close().await;
            return Err(e);
        }
    };
    info.connect_ms = started.elapsed().as_millis() as u64;
    state.insert_session(&id, session).await;
    state.store.mark_connection_used(&id).await?;
    Ok(info)
}

#[tauri::command]
pub async fn close_connection(state: State<'_, AppState>, id: String) -> Result<()> {
    state.remove_session(&id).await;
    Ok(())
}

#[tauri::command]
pub async fn list_databases(state: State<'_, AppState>, id: String) -> Result<Vec<Namespace>> {
    state.session(&id).await?.list_databases().await
}

#[tauri::command]
pub async fn list_schemas(
    state: State<'_, AppState>,
    id: String,
    database: String,
) -> Result<Vec<Namespace>> {
    state.session(&id).await?.list_schemas(&database).await
}

#[tauri::command]
pub async fn list_objects(
    state: State<'_, AppState>,
    id: String,
    database: String,
    schema: Option<String>,
) -> Result<Vec<DbObject>> {
    state
        .session(&id)
        .await?
        .list_objects(&database, schema.as_deref())
        .await
}

/// Columns of a table, for the SQL editor's completion.
#[tauri::command]
pub async fn describe_table(
    state: State<'_, AppState>,
    id: String,
    table: TableRef,
) -> Result<TableMeta> {
    state.session(&id).await?.describe_table(&table).await
}

/// One page of a table. With a `job`, `cancel_job` stops the read on the server.
#[tauri::command]
pub async fn fetch_rows(
    state: State<'_, AppState>,
    id: String,
    table: TableRef,
    page: PageRequest,
    job: Option<String>,
) -> Result<RowPage> {
    let session = state.session(&id).await?;
    let Some(job) = job else {
        return session.fetch_rows(&table, &page).await;
    };
    let stop = job_flag(&state.jobs, &job);
    let result = session.fetch_rows_until_stopped(&table, &page, &stop).await;
    state.jobs.lock().unwrap().remove(&job);
    result
}

/// Count the rows of a table that pass the filter: every row is read on the server, so this
/// is only ever asked for by the user. `cancel_job` interrupts it.
#[tauri::command]
pub async fn count_rows(
    state: State<'_, AppState>,
    id: String,
    table: TableRef,
    filters: Vec<Filter>,
    match_any: Option<bool>,
    job: String,
) -> Result<RowCount> {
    let session = state.session(&id).await?;
    let stop = job_flag(&state.jobs, &job);
    let result = session
        .count_rows(&table, &filters, match_any.unwrap_or(false), &stop)
        .await;
    state.jobs.lock().unwrap().remove(&job);
    result
}

/// Find in database, one table: per column, the rows that hold `text`. Reads the whole
/// table on the server; read-only. `cancel_job` interrupts it.
#[tauri::command]
pub async fn find_in_table(
    state: State<'_, AppState>,
    id: String,
    table: TableRef,
    text: String,
    mode: puricat_core::db::find::FindMode,
    job: String,
) -> Result<puricat_core::db::find::TableFind> {
    let session = state.session(&id).await?;
    let stop = Arc::new(AtomicBool::new(false));
    state.jobs.lock().unwrap().insert(job.clone(), stop.clone());
    let result = session.find_in_table(&table, &text, mode, &stop).await;
    state.jobs.lock().unwrap().remove(&job);
    result
}

/// Find in database, names: tables, views and columns whose name contains `text`.
#[tauri::command]
pub async fn find_names(
    state: State<'_, AppState>,
    id: String,
    database: String,
    schema: Option<String>,
    text: String,
) -> Result<Vec<puricat_core::db::find::NameHit>> {
    state
        .session(&id)
        .await?
        .find_names(&database, schema.as_deref(), &text)
        .await
}

/// The whole value of one cell that a page shows shortened; the row by its primary key.
#[tauri::command]
pub async fn fetch_cell(
    state: State<'_, AppState>,
    id: String,
    table: TableRef,
    key: Vec<CellValue>,
    column: String,
) -> Result<CellContent> {
    state
        .session(&id)
        .await?
        .fetch_cell(&table, &key, &column)
        .await
}

/// The exact statements a save would run, for the review step.
#[tauri::command]
pub async fn plan_changes(
    state: State<'_, AppState>,
    id: String,
    table: TableRef,
    changes: ChangeSet,
) -> Result<Vec<Statement>> {
    state
        .session(&id)
        .await?
        .plan_changes(&table, &changes)
        .await
}

// ---- schema changes through a form ------------------------------------------------------

/// What the server offers for a new database (character sets, owners, encodings).
#[tauri::command]
pub async fn database_options(state: State<'_, AppState>, id: String) -> Result<DatabaseOptions> {
    state.session(&id).await?.database_options().await
}

/// The exact `CREATE DATABASE` statement the form would run. Runs nothing.
#[tauri::command]
pub async fn plan_create_database(
    state: State<'_, AppState>,
    id: String,
    spec: NewDatabase,
) -> Result<String> {
    state.session(&id).await?.create_database_sql(&spec)
}

/// Create a database. Returns the statement that ran.
#[tauri::command]
pub async fn create_database(
    state: State<'_, AppState>,
    id: String,
    spec: NewDatabase,
) -> Result<String> {
    // Refuse early with a clear message; the server would reject it anyway.
    if state.store.get_connection(&id).await?.read_only {
        return Err(Error::Invalid(
            "This connection is read-only. Turn off the read-only session in its settings to create a database.".into(),
        ));
    }
    state.session(&id).await?.create_database(&spec).await
}

async fn refuse_read_only(state: &AppState, id: &str, action: &str) -> Result<()> {
    if state.store.get_connection(id).await?.read_only {
        return Err(Error::Invalid(format!(
            "This connection is read-only. Turn off the read-only session in its settings to {action}."
        )));
    }
    Ok(())
}

/// What a database is set to now (and how much it holds), for the edit and drop forms.
#[tauri::command]
pub async fn database_details(
    state: State<'_, AppState>,
    id: String,
    name: String,
) -> Result<DatabaseDetails> {
    state.session(&id).await?.database_details(&name).await
}

/// The exact `ALTER DATABASE` statements the form would run, in order. Runs nothing.
#[tauri::command]
pub async fn plan_alter_database(
    state: State<'_, AppState>,
    id: String,
    spec: AlterDatabase,
) -> Result<Vec<String>> {
    state.session(&id).await?.alter_database_sql(&spec)
}

/// Change a database. Returns the statements that ran.
#[tauri::command]
pub async fn alter_database(
    state: State<'_, AppState>,
    id: String,
    spec: AlterDatabase,
) -> Result<Vec<String>> {
    refuse_read_only(&state, &id, "change a database").await?;
    let session = state.session(&id).await?;
    // The server renames a database only when nobody is connected to it: query tabs on it
    // give their connections back first.
    let plan = session.alter_database_sql(&spec)?;
    if plan.iter().any(|sql| sql.contains(" RENAME TO ")) {
        state.release_consoles(&id, &spec.name).await;
    }
    session.alter_database(&spec).await
}

/// The exact `DROP DATABASE` statement. Runs nothing.
#[tauri::command]
pub async fn plan_drop_database(
    state: State<'_, AppState>,
    id: String,
    name: String,
) -> Result<String> {
    state.session(&id).await?.drop_database_sql(&name)
}

/// Drop a database and everything in it. `typed` is what the user typed to confirm: it is
/// checked here too, so nothing but that confirmation can reach the statement.
#[tauri::command]
pub async fn drop_database(
    state: State<'_, AppState>,
    id: String,
    name: String,
    typed: String,
) -> Result<String> {
    refuse_read_only(&state, &id, "drop a database").await?;
    if typed != name {
        return Err(Error::Invalid(
            "Type the database's name exactly as it is shown to drop it.".into(),
        ));
    }
    let session = state.session(&id).await?;
    session.drop_database_sql(&name)?;
    state.release_consoles(&id, &name).await;
    session.drop_database(&name).await
}

/// The statements that would create a table or a view as it is now. Reads only.
#[tauri::command]
pub async fn table_definition(
    state: State<'_, AppState>,
    id: String,
    table: TableRef,
    kind: ObjectKind,
) -> Result<Definition> {
    state
        .session(&id)
        .await?
        .table_definition(&table, kind)
        .await
}

/// The procedures, functions and triggers of a database or a schema, for the explorer.
#[tauri::command]
pub async fn list_routines(
    state: State<'_, AppState>,
    id: String,
    database: String,
    schema: Option<String>,
) -> Result<Vec<puricat_core::db::routines::Routine>> {
    state
        .session(&id)
        .await?
        .list_routines(&database, schema.as_deref())
        .await
}

/// The text of a procedure, a function or a trigger the explorer listed.
#[tauri::command]
pub async fn routine_definition(
    state: State<'_, AppState>,
    id: String,
    database: String,
    routine: puricat_core::db::routines::Routine,
) -> Result<Definition> {
    state
        .session(&id)
        .await?
        .routine_definition(&database, &routine)
        .await
}

/// What a table or a view is tied to, for the table tab's information view.
#[tauri::command]
pub async fn table_info(
    state: State<'_, AppState>,
    id: String,
    table: TableRef,
    kind: ObjectKind,
) -> Result<puricat_core::db::info::TableInfo> {
    state.session(&id).await?.table_info(&table, kind).await
}

/// The exact statement a form of the table menu would run. Runs nothing.
#[tauri::command]
pub async fn plan_table_change(
    state: State<'_, AppState>,
    id: String,
    change: TableChange,
) -> Result<String> {
    state.session(&id).await?.table_change_sql(&change)
}

/// Rename, empty or drop a table or a view. Returns the statement that ran. Emptying and
/// dropping destroy data: `typed` is what the user typed to confirm, checked here too.
#[tauri::command]
pub async fn apply_table_change(
    state: State<'_, AppState>,
    id: String,
    change: TableChange,
    typed: Option<String>,
) -> Result<String> {
    refuse_read_only(&state, &id, "change a table").await?;
    let destroys = !matches!(change, TableChange::Rename { .. });
    if destroys && typed.as_deref() != Some(change.table().name.as_str()) {
        return Err(Error::Invalid(
            "Type the table's name exactly as it is shown to confirm.".into(),
        ));
    }
    state.session(&id).await?.table_change(&change).await
}

/// The query of a view as it is kept now, for the edit form.
#[tauri::command]
pub async fn view_select(
    state: State<'_, AppState>,
    id: String,
    table: TableRef,
) -> Result<String> {
    state.session(&id).await?.view_select(&table).await
}

/// The exact statements the view form would run, in order. Runs nothing.
#[tauri::command]
pub async fn plan_view(
    state: State<'_, AppState>,
    id: String,
    spec: ViewSpec,
) -> Result<Vec<String>> {
    state.session(&id).await?.view_statements_sql(&spec)
}

/// Create a view, or give an existing one another query. Returns the statements that ran.
#[tauri::command]
pub async fn save_view(
    state: State<'_, AppState>,
    id: String,
    spec: ViewSpec,
) -> Result<Vec<String>> {
    refuse_read_only(&state, &id, "save a view").await?;
    state.session(&id).await?.save_view(&spec).await
}

/// How many rows the view form shows of the query it tries.
const VIEW_PREVIEW_ROWS: u32 = 100;

/// The first rows of the query in the view form. Read-only: it runs on a connection of its
/// own, in a read-only transaction that is rolled back.
#[tauri::command]
pub async fn preview_view_select(
    state: State<'_, AppState>,
    id: String,
    database: String,
    select: String,
) -> Result<QueryPreview> {
    state
        .session(&id)
        .await?
        .preview_select(&database, &select, VIEW_PREVIEW_ROWS)
        .await
}

// ---- users and privileges ---------------------------------------------------------------
//
// A password crosses this boundary from the UI to the backend only. It comes back in one
// case: inside the previewed statement, to the form that sent it, when the user asked to
// see it (`reveal`).

/// The accounts of the server.
#[tauri::command]
pub async fn list_accounts(state: State<'_, AppState>, id: String) -> Result<Vec<Account>> {
    state.session(&id).await?.list_accounts().await
}

/// What one account may do. Reads only.
#[tauri::command]
pub async fn account_details(
    state: State<'_, AppState>,
    id: String,
    account: AccountRef,
) -> Result<AccountDetails> {
    state.session(&id).await?.account_details(&account).await
}

/// The statements the "New user" form would run, in order. Runs nothing.
#[tauri::command]
pub async fn plan_user(
    state: State<'_, AppState>,
    id: String,
    spec: UserSpec,
    reveal: bool,
) -> Result<Vec<Step>> {
    state.session(&id).await?.plan_user(&spec, reveal).await
}

/// Create a user from a template: all of it or none. Returns the statements that ran, with
/// the mask where the password is.
#[tauri::command]
pub async fn create_user(
    state: State<'_, AppState>,
    id: String,
    spec: UserSpec,
) -> Result<Vec<Step>> {
    refuse_read_only(&state, &id, "create a user").await?;
    state.session(&id).await?.create_user(&spec).await
}

/// The statement that would give an account another password. Runs nothing.
#[tauri::command]
pub async fn plan_password(
    state: State<'_, AppState>,
    id: String,
    account: AccountRef,
    password: String,
    reveal: bool,
) -> Result<String> {
    state
        .session(&id)
        .await?
        .plan_password(&account, &password, reveal)
        .await
}

/// Give an account another password. Returns the statement that ran, masked.
#[tauri::command]
pub async fn change_password(
    state: State<'_, AppState>,
    id: String,
    account: AccountRef,
    password: String,
) -> Result<String> {
    refuse_read_only(&state, &id, "change a password").await?;
    state
        .session(&id)
        .await?
        .change_password(&account, &password)
        .await
}

/// The exact statement that would drop an account. Runs nothing.
#[tauri::command]
pub async fn plan_drop_user(
    state: State<'_, AppState>,
    id: String,
    account: AccountRef,
) -> Result<String> {
    state.session(&id).await?.plan_drop_user(&account).await
}

/// Drop an account. `typed` is what the user typed to confirm, checked here too.
#[tauri::command]
pub async fn drop_user(
    state: State<'_, AppState>,
    id: String,
    account: AccountRef,
    typed: String,
) -> Result<String> {
    refuse_read_only(&state, &id, "drop a user").await?;
    let session = state.session(&id).await?;
    if typed != users::display_name(session.engine(), &account) {
        return Err(Error::Invalid(
            "Type the account's name exactly as it is shown to drop it.".into(),
        ));
    }
    session.drop_user(&account).await
}

/// The exact `FLUSH` statement of a MySQL connection's menu. Runs nothing.
#[tauri::command]
pub async fn plan_flush(state: State<'_, AppState>, id: String, what: Flush) -> Result<String> {
    ddl::flush(state.session(&id).await?.engine(), what).map(str::to_string)
}

/// The column types the table form offers for a connection's engine.
#[tauri::command]
pub async fn column_types(
    state: State<'_, AppState>,
    id: String,
) -> Result<Vec<puricat_core::db::table_design::TypeChoice>> {
    let engine = state.store.get_connection(&id).await?.engine;
    puricat_core::db::table_design::types(engine)
}

/// The statements the table form would run, in order. Runs nothing.
#[tauri::command]
pub async fn plan_create_table(
    state: State<'_, AppState>,
    id: String,
    spec: puricat_core::db::table_design::NewTable,
) -> Result<Vec<String>> {
    let engine = state.store.get_connection(&id).await?.engine;
    puricat_core::db::table_design::create_table(engine, &spec)
}

/// Create a table from the table form. Returns the statements that ran.
#[tauri::command]
pub async fn create_table(
    state: State<'_, AppState>,
    id: String,
    spec: puricat_core::db::table_design::NewTable,
) -> Result<Vec<String>> {
    refuse_read_only(&state, &id, "create a table").await?;
    state.session(&id).await?.create_table(&spec).await
}

/// The indexes of a table, for the table form's changes.
#[tauri::command]
pub async fn table_indexes(
    state: State<'_, AppState>,
    id: String,
    table: TableRef,
) -> Result<Vec<puricat_core::db::table_design::IndexInfo>> {
    state.session(&id).await?.indexes(&table).await
}

/// The statements the change form would run. Runs nothing.
#[tauri::command]
pub async fn plan_alter_table(
    state: State<'_, AppState>,
    id: String,
    spec: puricat_core::db::table_design::AlterTable,
) -> Result<Vec<String>> {
    state.session(&id).await?.alter_table_sql(&spec).await
}

/// The columns of a table as the server keeps them, for the change form.
#[tauri::command]
pub async fn column_definitions(
    state: State<'_, AppState>,
    id: String,
    table: TableRef,
) -> Result<Vec<puricat_core::db::table_design::ColumnDefinition>> {
    state.session(&id).await?.column_definitions(&table).await
}

/// The foreign keys of a table.
#[tauri::command]
pub async fn foreign_keys(
    state: State<'_, AppState>,
    id: String,
    table: TableRef,
) -> Result<Vec<puricat_core::db::table_design::ForeignKeyInfo>> {
    state.session(&id).await?.foreign_keys(&table).await
}

/// Change a table. When a column is dropped, `confirm` must be the table's name, as typed.
#[tauri::command]
pub async fn alter_table(
    state: State<'_, AppState>,
    id: String,
    spec: puricat_core::db::table_design::AlterTable,
    confirm: Option<String>,
) -> Result<Vec<String>> {
    refuse_read_only(&state, &id, "change a table").await?;
    if !spec.dropped_columns().is_empty() && confirm.as_deref() != Some(spec.table.name.as_str()) {
        return Err(Error::Invalid(format!(
            "Dropping a column deletes its data: type the table's name, {}, to confirm",
            spec.table.name
        )));
    }
    state.session(&id).await?.alter_table(&spec).await
}

/// The sessions on the server of a connection ([ADR 0024](../../docs/adr/0024-server-sessions.md)).
#[tauri::command]
pub async fn list_processes(
    state: State<'_, AppState>,
    id: String,
) -> Result<Vec<puricat_core::db::monitor::Process>> {
    state.session(&id).await?.processes().await
}

/// The statement `end_process` would run. Runs nothing.
#[tauri::command]
pub async fn plan_end_process(
    state: State<'_, AppState>,
    id: String,
    process: u64,
    what: puricat_core::db::monitor::End,
) -> Result<String> {
    let engine = state.store.get_connection(&id).await?.engine;
    puricat_core::db::monitor::end_sql(engine, process, what)
}

/// Stop a session's query, or end the session. Returns the statement that ran.
#[tauri::command]
pub async fn end_process(
    state: State<'_, AppState>,
    id: String,
    process: u64,
    what: puricat_core::db::monitor::End,
) -> Result<String> {
    refuse_read_only(&state, &id, "stop or end sessions").await?;
    state.session(&id).await?.end_process(process, what).await
}

/// Run a `FLUSH` statement. Returns the statement that ran.
#[tauri::command]
pub async fn flush_server(state: State<'_, AppState>, id: String, what: Flush) -> Result<String> {
    refuse_read_only(&state, &id, "run FLUSH").await?;
    let sql = state.session(&id).await?.flush(what).await?;
    Ok(sql.to_string())
}

/// Save staged edits in one transaction.
#[tauri::command]
pub async fn apply_changes(
    state: State<'_, AppState>,
    id: String,
    table: TableRef,
    changes: ChangeSet,
) -> Result<ApplyResult> {
    // Refuse early with a clear message; the server would reject the write anyway.
    if state.store.get_connection(&id).await?.read_only {
        return Err(Error::Invalid(
            "This connection is read-only. Turn off the read-only session in its settings to edit data.".into(),
        ));
    }
    state
        .session(&id)
        .await?
        .apply_changes(&table, &changes)
        .await
}

/// Keys a pasted row can be matched on (primary key first, then unique indexes).
#[tauri::command]
pub async fn unique_keys(
    state: State<'_, AppState>,
    id: String,
    table: TableRef,
) -> Result<Vec<UniqueKey>> {
    state.session(&id).await?.unique_keys(&table).await
}

/// Smart Paste preview: what running it would do, row by row. Reads only.
#[tauri::command]
pub async fn analyze_paste(
    state: State<'_, AppState>,
    id: String,
    table: TableRef,
    request: PasteRequest,
) -> Result<Analysis> {
    state
        .session(&id)
        .await?
        .analyze_paste(&table, &request)
        .await
}

/// Smart Paste run. `expected` is the fingerprint of the previewed outcome; if a fresh
/// analysis disagrees, nothing runs. Progress is streamed; `cancel_job` rolls it back.
#[tauri::command]
pub async fn apply_paste(
    state: State<'_, AppState>,
    id: String,
    table: TableRef,
    request: PasteRequest,
    expected: String,
    job: String,
    on_progress: Channel<u32>,
) -> Result<ApplyResult> {
    if state.store.get_connection(&id).await?.read_only {
        return Err(Error::Invalid(
            "This connection is read-only. Turn off the read-only session in its settings to edit data.".into(),
        ));
    }
    let session = state.session(&id).await?;
    let cancelled = Arc::new(AtomicBool::new(false));
    state
        .jobs
        .lock()
        .unwrap()
        .insert(job.clone(), cancelled.clone());
    let keep_going = move |done: usize| {
        if done.is_multiple_of(20) {
            let _ = on_progress.send(done as u32);
        }
        !cancelled.load(Ordering::Relaxed)
    };
    let result = session
        .apply_paste(&table, &request, &expected, &keep_going)
        .await;
    state.jobs.lock().unwrap().remove(&job);
    result
}

/// A large import, one batch: analysed and written in one transaction (rows that cannot be
/// written are reported, see `Session::import_batch`). `cancel_job` stops it.
#[tauri::command]
pub async fn import_batch(
    state: State<'_, AppState>,
    id: String,
    table: TableRef,
    request: PasteRequest,
    on_problem: puricat_core::db::smart::OnProblem,
    job: String,
) -> Result<puricat_core::db::smart::BatchOutcome> {
    if state.store.get_connection(&id).await?.read_only {
        return Err(Error::Invalid(
            "This connection is read-only. Turn off the read-only session in its settings to edit data.".into(),
        ));
    }
    let session = state.session(&id).await?;
    let stop = Arc::new(AtomicBool::new(false));
    state.jobs.lock().unwrap().insert(job.clone(), stop.clone());
    let result = session
        .import_batch(&table, &request, on_problem, &stop)
        .await;
    state.jobs.lock().unwrap().remove(&job);
    result
}

/// Copying rows into another table: the first page of the source, analysed against the
/// target as a paste. Writes nothing.
#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub async fn copy_preview(
    state: State<'_, AppState>,
    source_id: String,
    from: TableRef,
    columns: Vec<String>,
    target_id: String,
    to: TableRef,
    request: PasteRequest,
    limit: usize,
) -> Result<puricat_core::db::copy::CopyPreview> {
    let source = state.session(&source_id).await?;
    let target = state.session(&target_id).await?;
    puricat_core::db::copy::preview(&source, &from, &columns, &target, &to, &request, limit).await
}

/// Copying rows into another table, one page: read from the source, written to the target as
/// a batch of a large import. Refused when the target connection is read-only; `cancel_job`
/// stops it.
#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub async fn copy_rows(
    state: State<'_, AppState>,
    source_id: String,
    from: TableRef,
    columns: Vec<String>,
    target_id: String,
    to: TableRef,
    request: PasteRequest,
    on_problem: puricat_core::db::smart::OnProblem,
    offset: u64,
    limit: usize,
    job: String,
) -> Result<puricat_core::db::copy::CopyBatch> {
    if state.store.get_connection(&target_id).await?.read_only {
        return Err(Error::Invalid(
            "The connection to copy into is read-only. Turn off the read-only session in its settings to write to it.".into(),
        ));
    }
    let source = state.session(&source_id).await?;
    let target = state.session(&target_id).await?;
    let stop = Arc::new(AtomicBool::new(false));
    state.jobs.lock().unwrap().insert(job.clone(), stop.clone());
    let result = puricat_core::db::copy::batch(
        &source, &from, &columns, &target, &to, &request, on_problem, offset, limit, &stop,
    )
    .await;
    state.jobs.lock().unwrap().remove(&job);
    result
}

/// SSH tunnel: read the SSH server's host keys and their fingerprints, for the user to check
/// before trusting them. Nothing is trusted yet.
#[tauri::command]
pub async fn scan_ssh_host_key(
    ssh: puricat_core::model::SshTunnel,
) -> Result<puricat_core::ssh::HostKey> {
    let ssh = ssh
        .normalized()?
        .ok_or_else(|| Error::Invalid("Give the SSH host".into()))?;
    puricat_core::ssh::scan_host_key(&ssh).await
}

/// SSH tunnel: trust the host keys a scan showed (by its token), in PuriCat's own known-hosts
/// file. `~/.ssh/known_hosts` is left as it is.
#[tauri::command]
pub fn trust_ssh_host_key(token: String) -> Result<()> {
    puricat_core::ssh::trust_host_key(&token)
}

/// Structure compare: database (or PostgreSQL schema) A against B, of the same engine. Reads only.
#[tauri::command]
pub async fn compare_structure(
    state: State<'_, AppState>,
    a_id: String,
    a_database: String,
    a_schema: Option<String>,
    b_id: String,
    b_database: String,
    b_schema: Option<String>,
) -> Result<puricat_core::db::compare::Comparison> {
    let a = state.session(&a_id).await?;
    let b = state.session(&b_id).await?;
    if a.engine() != b.engine() {
        return Err(Error::Invalid(
            "Compare two databases of the same kind: MySQL with MySQL, PostgreSQL with PostgreSQL"
                .into(),
        ));
    }
    let (left, right) = tokio::join!(
        a.structure(&a_database, a_schema.as_deref()),
        b.structure(&b_database, b_schema.as_deref())
    );
    Ok(puricat_core::db::compare::compare(&left?, &right?))
}

/// "Connection › database[ › schema]", for the script's header.
async fn side_label(state: &AppState, id: &str, database: &str, schema: &Option<String>) -> String {
    let name = state
        .store
        .get_connection(id)
        .await
        .map(|p| p.name)
        .unwrap_or_default();
    match schema {
        Some(s) => format!("{name} › {database} › {s}"),
        None => format!("{name} › {database}"),
    }
}

/// Structure compare, second part: the script that would make one side (`target`, "a" or "b")
/// like the other. Both sides are read again; nothing runs. The window opens the script in a
/// query tab of the target.
#[allow(clippy::too_many_arguments)]
#[tauri::command]
pub async fn structure_script(
    state: State<'_, AppState>,
    a_id: String,
    a_database: String,
    a_schema: Option<String>,
    b_id: String,
    b_database: String,
    b_schema: Option<String>,
    target: String,
) -> Result<puricat_core::db::compare_script::Script> {
    let a = state.session(&a_id).await?;
    let b = state.session(&b_id).await?;
    if a.engine() != b.engine() {
        return Err(Error::Invalid(
            "Compare two databases of the same kind: MySQL with MySQL, PostgreSQL with PostgreSQL"
                .into(),
        ));
    }
    let (left, right) = tokio::join!(
        a.structure(&a_database, a_schema.as_deref()),
        b.structure(&b_database, b_schema.as_deref())
    );
    let (left, right) = (left?, right?);
    let a_label = side_label(&state, &a_id, &a_database, &a_schema).await;
    let b_label = side_label(&state, &b_id, &b_database, &b_schema).await;
    let side_a = puricat_core::db::compare_script::Side {
        shape: &left,
        database: &a_database,
        schema: a_schema.as_deref(),
        label: &a_label,
    };
    let side_b = puricat_core::db::compare_script::Side {
        shape: &right,
        database: &b_database,
        schema: b_schema.as_deref(),
        label: &b_label,
    };
    let (source, target) = match target.as_str() {
        "a" => (side_b, side_a),
        "b" => (side_a, side_b),
        other => return Err(Error::Invalid(format!("No side “{other}”: say a or b"))),
    };
    puricat_core::db::compare_script::script(a.engine(), &source, &target)
}

/// Ask a running job to stop. It rolls back at the next statement boundary.
#[tauri::command]
pub fn cancel_job(state: State<'_, AppState>, job: String) {
    stop_job(&state.jobs, &job);
}

type Jobs = std::sync::Mutex<std::collections::HashMap<String, Arc<AtomicBool>>>;

/// The stop flag of `job`, for a run that starts now. When `cancel_job` came first, the flag
/// is set already and the run stops before it begins: the request and its cancel can reach
/// the backend in either order (a page read replaced at once, as React does in development
/// when it runs an effect twice), and the read would otherwise run to its end.
fn job_flag(jobs: &Jobs, job: &str) -> Arc<AtomicBool> {
    jobs.lock()
        .unwrap()
        .entry(job.to_string())
        .or_default()
        .clone()
}

/// Stop `job`, or have it start stopped. A flag left for a run that had already ended stays,
/// a few bytes; job ids are never used again.
fn stop_job(jobs: &Jobs, job: &str) {
    jobs.lock()
        .unwrap()
        .entry(job.to_string())
        .or_default()
        .store(true, Ordering::Relaxed);
}

// ---- SQL console -----------------------------------------------------------------------

/// Split a script into statements and say what each one does, for the pre-run confirmation.
#[tauri::command]
pub async fn analyze_sql(
    state: State<'_, AppState>,
    id: String,
    sql: String,
) -> Result<Vec<script::Statement>> {
    Ok(script::split(state.session(&id).await?.engine(), &sql))
}

async fn console_slot(
    state: &AppState,
    connection_id: &str,
    tab: &str,
    database: Option<String>,
) -> Result<Arc<ConsoleSlot>> {
    let mut consoles = state.consoles.lock().await;
    if let Some(slot) = consoles.get(tab) {
        if slot.connection_id == connection_id && slot.database == database {
            return Ok(slot.clone());
        }
    }
    let console = state
        .session(connection_id)
        .await?
        .open_console(database.as_deref())
        .await?;
    let slot = Arc::new(ConsoleSlot {
        connection_id: connection_id.to_string(),
        database,
        canceller: console.canceller(),
        console: tokio::sync::Mutex::new(console),
        stop: AtomicBool::new(false),
    });
    consoles.insert(tab.to_string(), slot.clone());
    Ok(slot)
}

/// Run a script on the tab's own connection and record it in the local history. `params`:
/// the values of its named parameters (`:name`), written into it as literals first.
#[tauri::command]
pub async fn run_sql(
    state: State<'_, AppState>,
    id: String,
    tab: String,
    database: Option<String>,
    sql: String,
    options: RunOptions,
    params: Option<HashMap<String, script::ParamValue>>,
) -> Result<RunOutcome> {
    let sql = match params {
        Some(values) if !values.is_empty() => {
            script::bind(state.session(&id).await?.engine(), &sql, &values)?
        }
        _ => sql,
    };
    run_on_console(&state, &id, &tab, database, &sql, &options).await
}

/// The named parameters (`:name`) of a script, each once, in order.
#[tauri::command]
pub async fn sql_parameters(
    state: State<'_, AppState>,
    id: String,
    sql: String,
) -> Result<Vec<String>> {
    Ok(script::parameters(state.session(&id).await?.engine(), &sql))
}

/// EXPLAIN for one statement, on a connection of its own on `database`; `analyze` runs it
/// (a statement that reads only). `cancel_job` stops it.
#[tauri::command]
pub async fn explain_sql(
    state: State<'_, AppState>,
    id: String,
    database: Option<String>,
    sql: String,
    params: Option<HashMap<String, script::ParamValue>>,
    analyze: bool,
    job: String,
) -> Result<puricat_core::db::explain::Plan> {
    let session = state.session(&id).await?;
    let sql = match params {
        Some(values) if !values.is_empty() => script::bind(session.engine(), &sql, &values)?,
        _ => sql,
    };
    let stop = Arc::new(AtomicBool::new(false));
    state.jobs.lock().unwrap().insert(job.clone(), stop.clone());
    let result = session
        .explain(database.as_deref(), &sql, analyze, &stop)
        .await;
    state.jobs.lock().unwrap().remove(&job);
    result
}

/// How a run ended, in a word: the status of the last statement that was reached.
fn run_status(outcome: &RunOutcome) -> &'static str {
    match outcome.statements.last().map(|s| s.status) {
        Some(Status::Error) => "error",
        Some(Status::Blocked) => "blocked",
        Some(Status::Cancelled) => "cancelled",
        _ => "ok",
    }
}

fn run_summary(outcome: &RunOutcome) -> String {
    let rows: usize = outcome
        .statements
        .iter()
        .flat_map(|s| &s.results)
        .map(|r| r.rows.len())
        .sum();
    let affected: u64 = outcome
        .statements
        .iter()
        .filter_map(|s| s.rows_affected)
        .sum();
    format!(
        "{} statements, {rows} rows, {affected} affected",
        outcome.statements.len()
    )
}

/// Run a script on the console registered under `tab` (opened on first use) and record it
/// in the local history.
async fn run_on_console(
    state: &AppState,
    id: &str,
    tab: &str,
    database: Option<String>,
    sql: &str,
    options: &RunOptions,
) -> Result<RunOutcome> {
    // A result the Claude Code link put in this tab is replaced by this run.
    crate::link::forget_result(state, tab);
    let slot = console_slot(state, id, tab, database.clone()).await?;
    let mut console = slot.console.lock().await;
    slot.stop.store(false, Ordering::Relaxed);
    let outcome = console.run(sql, options, &slot.stop).await?;
    drop(console);
    if outcome.connection_lost {
        // Forget the dead connection; the tab's next run opens a new one.
        let mut consoles = state.consoles.lock().await;
        if consoles
            .get(tab)
            .is_some_and(|current| Arc::ptr_eq(current, &slot))
        {
            consoles.remove(tab);
        }
    }

    // History is a convenience: failing to write it must not fail the query.
    let _ = state
        .store
        .add_history(
            id,
            database.as_deref(),
            &script::redact(sql),
            run_status(&outcome),
            &run_summary(&outcome),
            outcome.elapsed_ms,
        )
        .await;
    Ok(outcome)
}

/// Interrupt the statement a tab is running. The rest of its script is not run.
#[tauri::command]
pub async fn cancel_sql(state: State<'_, AppState>, tab: String) -> Result<()> {
    let slot = state.consoles.lock().await.get(&tab).cloned();
    if let Some(slot) = slot {
        slot.stop.store(true, Ordering::Relaxed);
        slot.canceller.cancel().await?;
    }
    Ok(())
}

/// Drop a tab's connection (closing the tab). A running statement is interrupted and an open
/// transaction is rolled back by the server.
#[tauri::command]
pub async fn close_console(state: State<'_, AppState>, tab: String) -> Result<()> {
    crate::link::forget_result(&state, &tab);
    let slot = state.consoles.lock().await.remove(&tab);
    if let Some(slot) = slot {
        slot.abandon().await;
    }
    Ok(())
}

#[tauri::command]
pub async fn list_history(
    state: State<'_, AppState>,
    id: String,
    limit: u32,
) -> Result<Vec<HistoryEntry>> {
    state.store.list_history(&id, limit).await
}

#[tauri::command]
pub async fn clear_history(state: State<'_, AppState>, id: String) -> Result<()> {
    state.store.clear_history(&id).await
}

// ---- saved scripts ---------------------------------------------------------------------

#[tauri::command]
pub async fn list_scripts(state: State<'_, AppState>, id: String) -> Result<Vec<SavedScript>> {
    state.store.list_scripts(&id).await
}

#[tauri::command]
pub async fn get_script(state: State<'_, AppState>, script: i64) -> Result<SavedScript> {
    state.store.get_script(script).await
}

/// Save a new script for a connection that exists.
#[tauri::command]
pub async fn create_script(
    state: State<'_, AppState>,
    id: String,
    name: String,
    sql: String,
) -> Result<SavedScript> {
    state.store.get_connection(&id).await?;
    state.store.create_script(&id, &name, &sql).await
}

#[tauri::command]
pub async fn update_script(
    state: State<'_, AppState>,
    script: i64,
    sql: String,
) -> Result<SavedScript> {
    state.store.update_script(script, &sql).await
}

#[tauri::command]
pub async fn rename_script(
    state: State<'_, AppState>,
    script: i64,
    name: String,
) -> Result<SavedScript> {
    state.store.rename_script(script, &name).await
}

#[tauri::command]
pub async fn delete_script(state: State<'_, AppState>, script: i64) -> Result<()> {
    state.store.delete_script(script).await
}

/// Write one result of the tab's last run to a file the user chose. Returns rows written.
#[tauri::command]
pub async fn export_result(
    state: State<'_, AppState>,
    tab: String,
    result: usize,
    format: Format,
    path: String,
) -> Result<usize> {
    let slot = state.consoles.lock().await.get(&tab).cloned();
    // A tab the Claude Code link opened shows a result read on a connection of its own.
    let shown = match (&slot, result) {
        (None, 0) => crate::link::shown_result(&state, &tab),
        _ => None,
    };
    if let Some(set) = shown {
        return tokio::task::block_in_place(|| {
            export::write(std::path::Path::new(&path), format, &set)
        });
    }
    let slot = slot
        .ok_or_else(|| Error::NotFound("This query tab's results (run the query again)".into()))?;
    let console = slot.console.lock().await;
    let set = console.result(result)?;
    tokio::task::block_in_place(|| export::write(std::path::Path::new(&path), format, set))
}

/// A file chosen in the native Open dialog. The web view gets its name and a token for
/// `read_table_file`, never the path: it cannot ask for a file the user did not choose.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PickedFile {
    token: String,
    name: String,
    kind: FileKind,
}

/// Let the user choose a CSV or spreadsheet file. `None` when the dialog was cancelled.
#[tauri::command]
pub async fn pick_table_file(
    window: tauri::WebviewWindow,
    state: State<'_, AppState>,
) -> Result<Option<PickedFile>> {
    let path = match e2e_pick(&state) {
        Some(answer) => answer,
        None => {
            use tauri_plugin_dialog::DialogExt;
            let (chosen, answer) = tokio::sync::oneshot::channel();
            window
                .dialog()
                .file()
                .set_parent(&window)
                .add_filter("CSV, Excel", &table_file::extensions())
                .pick_file(move |file| {
                    let _ = chosen.send(file);
                });
            match answer.await {
                Ok(Some(file)) => Some(
                    file.into_path()
                        .map_err(|e| Error::Invalid(format!("This file cannot be opened: {e}")))?,
                ),
                _ => None,
            }
        }
    };
    let Some(path) = path else { return Ok(None) };
    let kind = table_file::kind_of(&path)?;
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let token = table_file::new_token();
    *state.picked_file.lock().unwrap() = Some((token.clone(), path));
    Ok(Some(PickedFile { token, name, kind }))
}

/// Let the user choose a SQLite file for a connection. Unlike a file to import, its path
/// goes back to the form: it is part of the connection, shown there and editable.
/// `None` when the dialog was cancelled.
#[tauri::command]
pub async fn pick_database_file(
    window: tauri::WebviewWindow,
    state: State<'_, AppState>,
) -> Result<Option<String>> {
    let path = match e2e_pick(&state) {
        Some(answer) => answer,
        None => {
            use tauri_plugin_dialog::DialogExt;
            let (chosen, answer) = tokio::sync::oneshot::channel();
            // No filter by extension: SQLite files are called anything (`.db`, `.sqlite`,
            // `.storedata`, no extension at all). Connecting tells whether it is one.
            window
                .dialog()
                .file()
                .set_parent(&window)
                .pick_file(move |file| {
                    let _ = chosen.send(file);
                });
            match answer.await {
                Ok(Some(file)) => Some(
                    file.into_path()
                        .map_err(|e| Error::Invalid(format!("This file cannot be opened: {e}")))?,
                ),
                _ => None,
            }
        }
    };
    Ok(path.map(|p| p.to_string_lossy().into_owned()))
}

/// The text of a `.sql` file chosen in the native Open dialog, for a new query tab.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SqlFile {
    name: String,
    text: String,
}

/// A query tab keeps its text in the local settings, like a saved script: the same limit.
const MAX_SQL_FILE_BYTES: u64 = 1024 * 1024;

/// Let the user choose a SQL file and read it. The file is opened in a query tab, where
/// nothing runs until the user runs it. `None` when the dialog was cancelled.
#[tauri::command]
pub async fn pick_sql_file(
    window: tauri::WebviewWindow,
    state: State<'_, AppState>,
) -> Result<Option<SqlFile>> {
    let path = match e2e_pick(&state) {
        Some(answer) => answer,
        None => {
            use tauri_plugin_dialog::DialogExt;
            let (chosen, answer) = tokio::sync::oneshot::channel();
            window
                .dialog()
                .file()
                .set_parent(&window)
                .add_filter("SQL", &["sql"])
                .pick_file(move |file| {
                    let _ = chosen.send(file);
                });
            match answer.await {
                Ok(Some(file)) => Some(
                    file.into_path()
                        .map_err(|e| Error::Invalid(format!("This file cannot be opened: {e}")))?,
                ),
                _ => None,
            }
        }
    };
    let Some(path) = path else { return Ok(None) };
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let unreadable = |e: std::io::Error| Error::Invalid(format!("“{name}” cannot be read: {e}"));
    let size = tokio::fs::metadata(&path).await.map_err(unreadable)?.len();
    if size > MAX_SQL_FILE_BYTES {
        return Err(Error::Invalid(format!(
            "“{name}” is {:.1} MB. A query tab opens SQL files of up to 1 MB.",
            size as f64 / (1024.0 * 1024.0)
        )));
    }
    let bytes = tokio::fs::read(&path).await.map_err(unreadable)?;
    let text = String::from_utf8(bytes)
        .map_err(|_| Error::Invalid(format!("“{name}” is not UTF-8 text.")))?;
    let text = text.strip_prefix('\u{feff}').unwrap_or(&text).to_string();
    Ok(Some(SqlFile { name, text }))
}

/// What `dump_start` began: the token the other calls name, and the file's name.
#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DumpStarted {
    token: String,
    file_name: String,
    /// The server's estimate of the rows, for a progress bar; `None` when it has none.
    estimated_rows: Option<i64>,
}

/// A table (or a view's definition) as a SQL file: ask where to save it, then write the
/// header and, if asked, the definition. The rows follow with `dump_page`, and nothing is
/// at the chosen path until `dump_finish`.
#[tauri::command]
pub async fn dump_start(
    window: tauri::WebviewWindow,
    state: State<'_, AppState>,
    id: String,
    table: TableRef,
    kind: ObjectKind,
    structure: bool,
    data: bool,
) -> Result<Option<DumpStarted>> {
    use puricat_core::db::dump;
    if !structure && !data {
        return Err(Error::Invalid(
            "Choose the structure, the data, or both".into(),
        ));
    }
    let data = data && kind == ObjectKind::Table;
    let session = state.session(&id).await?;
    let engine = session.engine();
    let meta = session.describe_table(&table).await?;
    if meta.columns.is_empty() {
        return Err(Error::NotFound(format!("Table {}", table.name)));
    }
    // Asked before the dialog, so that a dump the engine cannot make asks for no file.
    let computed = if data {
        let computed = session.computed_columns(&table).await?;
        session
            .dump_page(&table, &meta, &computed, 0, None, 1)
            .await?;
        computed
    } else {
        Vec::new()
    };
    let definition = if structure {
        Some(session.table_definition_around_rows(&table, kind).await?)
    } else {
        None
    };
    let path = match e2e_pick(&state) {
        Some(answer) => answer,
        None => {
            use tauri_plugin_dialog::DialogExt;
            let (chosen, answer) = tokio::sync::oneshot::channel();
            window
                .dialog()
                .file()
                .set_parent(&window)
                .set_file_name(format!("{}.sql", table.name))
                .add_filter("SQL", &["sql"])
                .save_file(move |file| {
                    let _ = chosen.send(file);
                });
            match answer.await {
                Ok(Some(file)) => Some(
                    file.into_path()
                        .map_err(|e| Error::Invalid(format!("This file cannot be written: {e}")))?,
                ),
                _ => None,
            }
        }
    };
    let Some(target) = path else { return Ok(None) };
    let file_name = target
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let partial = target.with_file_name(format!(".{file_name}.puricat-partial"));
    let mut text = dump::header(
        engine,
        &table,
        &chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string(),
        env!("CARGO_PKG_VERSION"),
    );
    if let Some(definition) = &definition {
        text.push_str(&dump::sequences(engine, &meta));
        text.push_str(&dump::statements(&definition.before_rows));
    }
    tokio::fs::write(&partial, text)
        .await
        .map_err(|e| Error::Invalid(format!("“{file_name}” cannot be written: {e}")))?;
    let token = table_file::new_token();
    let estimated_rows = if data { meta.estimated_rows } else { Some(0) };
    state.dumps.lock().unwrap().insert(
        token.clone(),
        crate::state::DumpJob {
            connection_id: id,
            table,
            meta,
            computed,
            after_rows: definition.map(|d| d.after_rows).unwrap_or_default(),
            data,
            target,
            partial,
            cursor: Default::default(),
        },
    );
    Ok(Some(DumpStarted {
        token,
        file_name,
        estimated_rows,
    }))
}

/// The next page of a dump's rows, as `INSERT` statements. Returns how many rows it read:
/// fewer than `limit` means there are no more.
#[tauri::command]
pub async fn dump_page(
    state: State<'_, AppState>,
    token: String,
    offset: u64,
    limit: usize,
    per_insert: usize,
) -> Result<usize> {
    use puricat_core::db::dump;
    use std::io::Write;
    let (connection_id, table, meta, computed, data, partial, mut cursor) = {
        let dumps = state.dumps.lock().unwrap();
        let job = dumps
            .get(&token)
            .ok_or_else(|| Error::NotFound("This dump (start it again)".into()))?;
        (
            job.connection_id.clone(),
            job.table.clone(),
            job.meta.clone(),
            job.computed.clone(),
            job.data,
            job.partial.clone(),
            job.cursor.clone(),
        )
    };
    if !data {
        return Ok(0);
    }
    let session = state.session(&connection_id).await?;
    let rows = session
        .dump_page(
            &table,
            &meta,
            &computed,
            offset,
            cursor.after(offset),
            limit,
        )
        .await?;
    cursor.note(offset, &meta, &computed, &rows);
    if let Some(job) = state.dumps.lock().unwrap().get_mut(&token) {
        job.cursor = cursor;
    }
    if rows.is_empty() {
        return Ok(0);
    }
    let text = dump::inserts(
        session.engine(),
        &table,
        &meta,
        &computed,
        &rows,
        per_insert,
    )?;
    tokio::task::block_in_place(|| {
        let mut file = std::fs::OpenOptions::new().append(true).open(&partial)?;
        file.write_all(text.as_bytes())
    })
    .map_err(|e| Error::Invalid(format!("The dump cannot be written: {e}")))?;
    Ok(rows.len())
}

/// End a dump: its footer, then the file at the chosen path. Returns that path.
#[tauri::command]
pub async fn dump_finish(state: State<'_, AppState>, token: String) -> Result<String> {
    use puricat_core::db::dump;
    use std::io::Write;
    let job = state
        .dumps
        .lock()
        .unwrap()
        .remove(&token)
        .ok_or_else(|| Error::NotFound("This dump (start it again)".into()))?;
    let session = state.session(&job.connection_id).await?;
    // The foreign keys, indexes and triggers once the rows are in, then the footer.
    let footer = dump::ending(
        session.engine(),
        &job.table,
        &job.meta,
        &job.computed,
        &job.after_rows,
        job.data,
    )?;
    tokio::task::block_in_place(|| {
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(&job.partial)?;
        file.write_all(footer.as_bytes())?;
        drop(file);
        std::fs::rename(&job.partial, &job.target)
    })
    .map_err(|e| Error::Invalid(format!("The dump cannot be written: {e}")))?;
    Ok(job.target.to_string_lossy().into_owned())
}

/// Give a dump up: its partial file is removed, and the chosen path is left as it was.
#[tauri::command]
pub async fn dump_abandon(state: State<'_, AppState>, token: String) -> Result<()> {
    let job = state.dumps.lock().unwrap().remove(&token);
    if let Some(job) = job {
        let _ = tokio::fs::remove_file(&job.partial).await;
    }
    Ok(())
}

/// The end-to-end test cannot click in a native dialog. A debug build started with
/// `PURICAT_E2E_PICK` (paths separated by `:`) answers each request with the next path
/// instead of showing one, and every request after the last path as a cancelled dialog
/// (`Some(None)`). Release builds contain none of this.
pub(crate) fn e2e_pick(state: &AppState) -> Option<Option<std::path::PathBuf>> {
    #[cfg(debug_assertions)]
    if let Some(list) = std::env::var_os("PURICAT_E2E_PICK") {
        let n = state.e2e_picks.fetch_add(1, Ordering::Relaxed);
        return Some(std::env::split_paths(&list).nth(n));
    }
    let _ = state;
    None
}

/// Read the chosen file as rows of text, for Smart Paste: at most the rows one run may hold,
/// with the count of all of them. A file with more is kept here whole, for a large import to
/// read a page at a time (`table_file_rows`).
#[tauri::command]
pub async fn read_table_file(
    state: State<'_, AppState>,
    token: String,
    options: ReadOptions,
) -> Result<FileTable> {
    let path = match &*state.picked_file.lock().unwrap() {
        Some((current, path)) if *current == token => path.clone(),
        _ => return Err(Error::NotFound("The chosen file (open it again)".into())),
    };
    *state.file_rows.lock().unwrap() = None;
    let read_with = options.clone();
    let mut table =
        tokio::task::spawn_blocking(move || table_file::read(&path, &read_with, usize::MAX))
            .await
            .map_err(|e| Error::Invalid(e.to_string()))??;
    let limit = puricat_core::db::write::MAX_STATEMENTS;
    if table.rows.len() > limit {
        let all = std::mem::take(&mut table.rows);
        table.rows = all[..limit].to_vec();
        *state.file_rows.lock().unwrap() = Some(FileRows {
            token,
            options,
            rows: Arc::new(all),
        });
    }
    Ok(table)
}

/// The most rows `table_file_rows` hands out at once.
const FILE_PAGE_MAX: usize = 5_000;

/// Rows `offset..offset + limit` of a large file read by `read_table_file` (the same token and
/// options), as the file has them: a header row is row 0.
#[tauri::command]
pub fn table_file_rows(
    state: State<'_, AppState>,
    token: String,
    options: ReadOptions,
    offset: usize,
    limit: usize,
) -> Result<Vec<Vec<String>>> {
    let guard = state.file_rows.lock().unwrap();
    let Some(file) = guard
        .as_ref()
        .filter(|f| f.token == token && f.options == options)
    else {
        return Err(Error::NotFound(
            "The rows of the chosen file (open it again)".into(),
        ));
    };
    let end = offset
        .saturating_add(limit.min(FILE_PAGE_MAX))
        .min(file.rows.len());
    Ok(file
        .rows
        .get(offset..end)
        .map(<[_]>::to_vec)
        .unwrap_or_default())
}

#[tauri::command]
pub async fn get_settings(state: State<'_, AppState>) -> Result<HashMap<String, String>> {
    state.store.settings().await
}

#[tauri::command]
pub async fn set_setting(state: State<'_, AppState>, key: String, value: String) -> Result<()> {
    if key.is_empty() || key.len() > 128 {
        return Err(Error::Invalid("Invalid setting key".into()));
    }
    // What the Claude Code link shares is changed only through its own commands, which
    // check what they store.
    if key.starts_with("link.") {
        return Err(Error::Invalid("Use the Claude Code link panel".into()));
    }
    state.store.set_setting(&key, &value).await
}

#[tauri::command]
pub async fn detect_ai_clis() -> Vec<CliStatus> {
    ai_detect::detect_all().await
}

// ---- agent chat -------------------------------------------------------------------------

/// Models offered in the chat's model selector for one provider.
#[tauri::command]
pub async fn agent_models(provider: Provider) -> Vec<ModelChoice> {
    agent::models(provider).await
}

/// The schema context for a chat: exactly the text that will be sent, so the UI can show
/// it first. Names and types only — never rows, hosts, user names or passwords.
#[tauri::command]
pub async fn agent_context(
    state: State<'_, AppState>,
    id: String,
    database: String,
    schema: Option<String>,
    sql: Option<String>,
) -> Result<String> {
    let session = state.session(&id).await?;
    let info = session.server_info().await?;
    let objects = session.list_objects(&database, schema.as_deref()).await?;
    let mut tables = Vec::with_capacity(objects.len());
    for (i, object) in objects.into_iter().enumerate() {
        let meta = if i < agent::MAX_CONTEXT_TABLES {
            let table = TableRef {
                database: database.clone(),
                schema: schema.clone(),
                name: object.name.clone(),
            };
            session.describe_table(&table).await.ok()
        } else {
            None
        };
        tables.push((object, meta));
    }
    // Password literals in the active query are masked, as they are in the history.
    let sql = sql.as_deref().map(script::redact);
    Ok(agent::render_context(
        info.engine,
        &info.version,
        &database,
        schema.as_deref(),
        &tables,
        sql.as_deref(),
    ))
}

/// Append to the AI activity log. The log is a record, not a gate: failing to write it does
/// not fail what was done.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn audit(
    state: &AppState,
    connection_id: &str,
    database: &str,
    provider: &str,
    model: Option<&str>,
    event: &str,
    sql: &str,
    detail: &str,
) {
    let connection_name = state
        .store
        .get_connection(connection_id)
        .await
        .map(|profile| profile.name)
        .unwrap_or_default();
    let _ = state
        .store
        .add_audit(&AuditEntry {
            id: 0,
            at: 0,
            connection_id: connection_id.to_string(),
            connection_name,
            database: database.to_string(),
            provider: provider.to_string(),
            model: model.map(str::to_string),
            event: event.to_string(),
            // Password literals are masked, as in the query history.
            sql: script::redact(sql),
            detail: detail.chars().take(300).collect(),
        })
        .await;
}

/// One chat turn through the user's CLI. The answer streams over `on_event`, together with
/// what the tools did; the return value is the complete answer. `cancel_job` stops the CLI.
///
/// With `request.tools` the CLI gets PuriCat's tools for the named database of an open
/// connection: catalogue lookups, a read-only query when `readRows` is set, and proposals.
/// A proposal is stored here and run only by `agent_proposal_run`.
#[tauri::command]
pub async fn agent_send(
    state: State<'_, AppState>,
    job: String,
    request: ChatRequest,
    on_event: Channel<AgentEvent>,
) -> Result<String> {
    let tools = match &request.tools {
        Some(scope) => Some(ToolSetup {
            session: state.session(&scope.connection_id).await?,
            database: scope.database.clone(),
            schema: scope.schema.clone(),
            read_rows: scope.read_rows,
            // The CLI starts this same executable as its MCP server; it only relays.
            bridge: vec![
                std::env::current_exe()?.to_string_lossy().into_owned(),
                "--mcp-bridge".into(),
            ],
        }),
        None => None,
    };
    let stop = Arc::new(AtomicBool::new(false));
    state.jobs.lock().unwrap().insert(job.clone(), stop.clone());

    let provider = request.provider.binary();
    let mut model = request.model.clone();
    let mut calls: HashMap<String, (String, String)> = HashMap::new();
    // (event, sql, detail) for the activity log, written once the turn is over.
    let mut log: Vec<(&str, String, String)> = Vec::new();
    let result = agent::chat(&request, &state.agent_scratch, tools, &stop, |event| {
        match &event {
            AgentEvent::Started { model: Some(used) } => model = Some(used.clone()),
            AgentEvent::ToolStarted { id, name, input } => {
                calls.insert(id.clone(), (name.clone(), input.clone()));
            }
            AgentEvent::ToolFinished { id, ok, output } => {
                // Reading rows is what gets logged; catalogue lookups are not.
                if let Some((name, input)) = calls.remove(id) {
                    if name == "run_select" {
                        // A query that was refused or failed read nothing: it is logged as such.
                        let event = if *ok { "read" } else { "read_failed" };
                        let first = output.lines().next().unwrap_or("");
                        log.push((event, input, first.to_string()));
                    }
                }
            }
            AgentEvent::Proposal {
                id, sql, reason, ..
            } => {
                if let Some(scope) = &request.tools {
                    state.proposals.lock().unwrap().insert(
                        id.clone(),
                        Proposal {
                            connection_id: scope.connection_id.clone(),
                            database: scope.database.clone(),
                            sql: sql.clone(),
                            provider: provider.to_string(),
                            model: model.clone(),
                            resume: None,
                            running: false,
                        },
                    );
                    log.push(("proposed", sql.clone(), reason.clone().unwrap_or_default()));
                }
            }
            _ => {}
        }
        let _ = on_event.send(event);
    })
    .await;
    state.jobs.lock().unwrap().remove(&job);
    if let Some(scope) = &request.tools {
        for (event, sql, detail) in log {
            audit(
                &state,
                &scope.connection_id,
                &scope.database,
                provider,
                model.as_deref(),
                event,
                &sql,
                &detail,
            )
            .await;
        }
    }
    result
}

/// The user approved a proposal: PuriCat runs it, on a connection of its own, with the
/// console's impact guard. `lift_limit` runs what the guard held back, without the limit.
/// A proposal from the Claude Code link runs only while what it needs is still shared.
#[tauri::command]
pub async fn agent_proposal_run(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    id: String,
    lift_limit: bool,
) -> Result<RunOutcome> {
    if crate::link::withdraw_stale(&app, &state, Some(&id)).await {
        return Err(Error::Invalid(
            "This proposal was withdrawn: what it needs is no longer shared with Claude Code"
                .into(),
        ));
    }
    let proposal = {
        let mut proposals = state.proposals.lock().unwrap();
        let proposal = proposals.get_mut(&id).ok_or_else(|| {
            Error::NotFound(
                "That proposal (it was already decided, or the app was restarted)".into(),
            )
        })?;
        if proposal.running {
            return Err(Error::Conflict("This proposal is already running".into()));
        }
        proposal.running = true;
        proposal.clone()
    };
    let from_link = crate::link::proposal_starts(&app, &state, &id);
    let result = run_proposal(&state, &id, &proposal, lift_limit).await;
    if let Some(before) = from_link {
        let failed = result.as_ref().err().map(|e| e.to_string());
        let report = match (&result, &failed) {
            (Ok(outcome), _) => Ok(outcome),
            (Err(_), Some(why)) => Err(why.as_str()),
            (Err(_), None) => Err(""),
        };
        crate::link::proposal_ran(&app, &state, &id, before, lift_limit, report);
    }
    let mut proposals = state.proposals.lock().unwrap();
    match &result {
        // Held back by the guard: it stays, so the user can run the rest without the limit.
        Ok(outcome) if outcome.resume.is_some() => {
            if let Some(kept) = proposals.get_mut(&id) {
                kept.running = false;
                kept.resume = outcome.resume.clone();
            }
        }
        // It ran (wholly or up to an error): it cannot be run again.
        Ok(_) => {
            proposals.remove(&id);
        }
        // Nothing ran (connection closed, read-only): it can be approved again.
        Err(_) => {
            if let Some(kept) = proposals.get_mut(&id) {
                kept.running = false;
            }
        }
    }
    result
}

async fn run_proposal(
    state: &AppState,
    id: &str,
    proposal: &Proposal,
    lift_limit: bool,
) -> Result<RunOutcome> {
    let profile = state.store.get_connection(&proposal.connection_id).await?;
    if profile.engine == Engine::Sqlserver {
        return Err(Error::Unsupported(
            "Claude's proposals do not run on SQL Server yet".into(),
        ));
    }
    if profile.read_only {
        return Err(Error::Invalid(
            "This connection is read-only. Turn off the read-only session in its settings to run this.".into(),
        ));
    }
    let sql = if lift_limit {
        proposal
            .resume
            .clone()
            .ok_or_else(|| Error::Invalid("Nothing of this proposal was held back".into()))?
    } else {
        proposal.sql.clone()
    };
    let options = RunOptions {
        max_rows: 200,
        change_limit: (!lift_limit).then_some(profile.bulk_review_rows as u64),
    };
    let log = |event: &'static str, detail: String| {
        let sql = sql.clone();
        async move {
            audit(
                state,
                &proposal.connection_id,
                &proposal.database,
                &proposal.provider,
                proposal.model.as_deref(),
                event,
                &sql,
                &detail,
            )
            .await
        }
    };
    let approval = if lift_limit {
        "Approved by the user, without the row limit"
    } else {
        "Approved by the user"
    };
    log("approved", approval.into()).await;

    // A console of its own, registered like a query tab's so `cancel_sql` can stop it.
    let tab = format!("proposal:{id}");
    let result = run_on_console(
        state,
        &proposal.connection_id,
        &tab,
        Some(proposal.database.clone()),
        &sql,
        &options,
    )
    .await;
    // Closing it rolls back a transaction the script may have left open.
    if let Some(slot) = state.consoles.lock().await.remove(&tab) {
        slot.abandon().await;
    }
    match &result {
        Ok(outcome) => {
            let event = match run_status(outcome) {
                "ok" => "executed",
                "blocked" => "blocked",
                _ => "failed",
            };
            let mut detail = run_summary(outcome);
            if let Some(message) = outcome.statements.last().and_then(|s| s.message.as_ref()) {
                detail.push_str(&format!(" — {message}"));
            }
            if outcome.in_transaction {
                detail.push_str(" — a transaction was left open and rolled back");
            }
            log(event, detail).await;
        }
        Err(e) => log("failed", e.to_string()).await,
    }
    result
}

/// The user turned a proposal down (or cleared the conversation it belonged to).
#[tauri::command]
pub async fn agent_proposal_reject(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    id: String,
) -> Result<()> {
    let proposal = {
        let mut proposals = state.proposals.lock().unwrap();
        if proposals.get(&id).is_some_and(|p| p.running) {
            return Err(Error::Conflict("This proposal is running".into()));
        }
        proposals.remove(&id)
    };
    crate::link::proposal_rejected(&app, &state, &id);
    if let Some(proposal) = proposal {
        audit(
            &state,
            &proposal.connection_id,
            &proposal.database,
            &proposal.provider,
            proposal.model.as_deref(),
            "rejected",
            &proposal.sql,
            "",
        )
        .await;
    }
    Ok(())
}

/// The AI activity log, most recent first.
#[tauri::command]
pub async fn agent_audit(state: State<'_, AppState>, limit: u32) -> Result<Vec<AuditEntry>> {
    state.store.list_audit(limit).await
}

#[tauri::command]
pub async fn clear_agent_audit(state: State<'_, AppState>) -> Result<()> {
    state.store.clear_audit().await
}

/// Lets an injected end-to-end script hand its findings to the test runner.
/// Only does anything in debug builds started with `PURICAT_E2E_REPORT` set.
#[tauri::command]
pub fn e2e_report(text: String) -> Result<()> {
    #[cfg(debug_assertions)]
    if let Some(path) = std::env::var_os("PURICAT_E2E_REPORT") {
        return Ok(std::fs::write(path, text)?);
    }
    let _ = text;
    Err(Error::Unsupported("Not available in this build".into()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use puricat_core::model::ConnectionColor;

    #[test]
    fn what_only_the_explorer_shows_leaves_an_open_session_alone() {
        let base: ConnectionProfile = serde_json::from_value(serde_json::json!({
            "name": "Shop", "engine": "mysql", "host": "db", "port": 3306, "username": "app"
        }))
        .unwrap();
        let mut cosmetic = base.clone();
        cosmetic.name = "Shop (live)".into();
        cosmetic.favorite = true;
        cosmetic.group = Some("Web sites".into());
        cosmetic.color = Some(ConnectionColor::Teal);
        assert!(same_endpoint(&base, &cosmetic));
        let mut moved = base.clone();
        moved.host = "db2".into();
        assert!(!same_endpoint(&base, &moved));
    }

    #[test]
    fn a_job_stopped_before_it_starts_starts_stopped() {
        let jobs = Jobs::default();
        stop_job(&jobs, "early");
        assert!(job_flag(&jobs, "early").load(Ordering::Relaxed));
        let flag = job_flag(&jobs, "later");
        assert!(!flag.load(Ordering::Relaxed));
        stop_job(&jobs, "later");
        assert!(
            flag.load(Ordering::Relaxed),
            "the running job's own flag is set"
        );
    }
}

/// What copying a table into another database of the same kind would run there
/// ([ADR 0042](../../docs/adr/0042-copy-a-table.md)): the statements before and after its
/// rows. Runs nothing; refused when the copy cannot be made (`table_copy::plan` says why).
#[tauri::command]
pub async fn plan_table_copy(
    state: State<'_, AppState>,
    source_id: String,
    table: TableRef,
    target_id: String,
    database: String,
    data: bool,
) -> Result<puricat_core::db::table_copy::Plan> {
    let source = state.session(&source_id).await?;
    let target = state.session(&target_id).await?;
    puricat_core::db::table_copy::plan(&source, &table, &target, &database, data).await
}

/// The copy of a table, begun: the table is made on the target, and a token returned for its
/// rows (`table_copy_page`). Refused when the target connection is read-only.
#[tauri::command]
pub async fn table_copy_start(
    state: State<'_, AppState>,
    source_id: String,
    table: TableRef,
    target_id: String,
    database: String,
    data: bool,
) -> Result<TableCopyStarted> {
    use puricat_core::db::table_copy;
    refuse_read_only(&state, &target_id, "copy a table into it").await?;
    let source = state.session(&source_id).await?;
    let target = state.session(&target_id).await?;
    let plan = table_copy::plan(&source, &table, &target, &database, data).await?;
    table_copy::create(&target, &plan).await?;
    let token = table_file::new_token();
    let estimated_rows = plan.estimated_rows;
    state.table_copies.lock().unwrap().insert(
        token.clone(),
        crate::state::TableCopyJob {
            source_id,
            target_id,
            plans: vec![plan],
            cursors: Default::default(),
        },
    );
    Ok(TableCopyStarted {
        token,
        estimated_rows,
    })
}

/// What copying every table of a database (on PostgreSQL, of a schema) into another database
/// of the same kind would run ([ADR 0043](../../docs/adr/0043-copy-a-database.md)), and the
/// views it leaves behind. Runs nothing.
#[tauri::command]
pub async fn plan_database_copy(
    state: State<'_, AppState>,
    source_id: String,
    database: String,
    schema: Option<String>,
    target_id: String,
    target_database: String,
    data: bool,
) -> Result<puricat_core::db::table_copy::DatabasePlan> {
    let source = state.session(&source_id).await?;
    let target = state.session(&target_id).await?;
    puricat_core::db::table_copy::plan_database(
        &source,
        &database,
        schema.as_deref(),
        &target,
        &target_database,
        data,
    )
    .await
}

/// The copy of every table of a database, begun: all the tables are made on the target, and a
/// token returned for their rows (`table_copy_page` with each table's index), with the tables
/// in that order: planned again here, they are what the pages follow. A table the target
/// refuses stops it; the tables made before it stay.
#[tauri::command]
pub async fn database_copy_start(
    state: State<'_, AppState>,
    source_id: String,
    database: String,
    schema: Option<String>,
    target_id: String,
    target_database: String,
    data: bool,
) -> Result<DatabaseCopyStarted> {
    use puricat_core::db::table_copy;
    refuse_read_only(&state, &target_id, "copy tables into it").await?;
    let source = state.session(&source_id).await?;
    let target = state.session(&target_id).await?;
    let plan = table_copy::plan_database(
        &source,
        &database,
        schema.as_deref(),
        &target,
        &target_database,
        data,
    )
    .await?;
    for (made, table) in plan.tables.iter().enumerate() {
        if let Err(e) = table_copy::create(&target, table).await {
            let before: Vec<&str> = plan.tables[..made]
                .iter()
                .map(|t| t.target.name.as_str())
                .collect();
            return Err(Error::Invalid(if before.is_empty() {
                format!("{} could not be made there: {e}", table.target.name)
            } else {
                format!(
                    "{} could not be made there: {e}. Made before it, and left there empty: {}",
                    table.target.name,
                    before.join(", ")
                )
            }));
        }
    }
    let token = table_file::new_token();
    let tables = plan.tables.iter().map(|t| t.source.name.clone()).collect();
    state.table_copies.lock().unwrap().insert(
        token.clone(),
        crate::state::TableCopyJob {
            source_id,
            target_id,
            plans: plan.tables,
            cursors: Default::default(),
        },
    );
    Ok(DatabaseCopyStarted { token, tables })
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DatabaseCopyStarted {
    token: String,
    /// The tables copied, in the order of their indexes.
    tables: Vec<String>,
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TableCopyStarted {
    token: String,
    estimated_rows: Option<i64>,
}

/// The next page of a table's rows, copied. Returns how many rows it read: fewer than `limit`
/// means there are no more.
#[tauri::command]
pub async fn table_copy_page(
    state: State<'_, AppState>,
    token: String,
    index: Option<usize>,
    offset: u64,
    limit: usize,
) -> Result<usize> {
    let index = index.unwrap_or(0);
    let (source_id, target_id, plan, mut cursor) = {
        let jobs = state.table_copies.lock().unwrap();
        let job = jobs
            .get(&token)
            .ok_or_else(|| Error::NotFound("This copy (start it again)".into()))?;
        let plan = job
            .plans
            .get(index)
            .ok_or_else(|| Error::Invalid("No such table in this copy".into()))?;
        let cursor = job.cursors.get(&index).cloned().unwrap_or_default();
        (
            job.source_id.clone(),
            job.target_id.clone(),
            plan.clone(),
            cursor,
        )
    };
    let source = state.session(&source_id).await?;
    let target = state.session(&target_id).await?;
    let read = puricat_core::db::table_copy::copy_page(
        &source,
        &plan.source,
        &target,
        &plan,
        offset,
        &mut cursor,
        limit,
    )
    .await?;
    if let Some(job) = state.table_copies.lock().unwrap().get_mut(&token) {
        job.cursors.insert(index, cursor);
    }
    Ok(read)
}

/// The end of a table's copy: its foreign keys, indexes and triggers, each on its own.
/// Returns those the target refused; the table and its rows are there either way.
#[tauri::command]
pub async fn table_copy_finish(
    state: State<'_, AppState>,
    token: String,
) -> Result<Vec<puricat_core::db::table_copy::Unapplied>> {
    let job = state
        .table_copies
        .lock()
        .unwrap()
        .remove(&token)
        .ok_or_else(|| Error::NotFound("This copy (start it again)".into()))?;
    let target = state.session(&job.target_id).await?;
    let mut refused = Vec::new();
    for plan in &job.plans {
        refused.extend(puricat_core::db::table_copy::finish(&target, plan).await);
    }
    Ok(refused)
}

/// A copy stopped: forgotten. The table made on the target stays, with the rows copied so far.
#[tauri::command]
pub async fn table_copy_abandon(state: State<'_, AppState>, token: String) -> Result<()> {
    state.table_copies.lock().unwrap().remove(&token);
    Ok(())
}

/// Two tables' rows compared by their primary key ([ADR 0044](../../docs/adr/0044-data-sync.md)),
/// with a script that would make the target like the source. Reads only; `cancel_job(job)`
/// stops it between pages.
#[tauri::command]
pub async fn compare_data(
    state: State<'_, AppState>,
    source_id: String,
    from: TableRef,
    target_id: String,
    to: TableRef,
    job: String,
) -> Result<puricat_core::db::data_compare::DataComparison> {
    if source_id == target_id && from == to {
        return Err(Error::Invalid(
            "Choose another table to compare this one with".into(),
        ));
    }
    let source = state.session(&source_id).await?;
    let target = state.session(&target_id).await?;
    let stop = Arc::new(AtomicBool::new(false));
    state.jobs.lock().unwrap().insert(job.clone(), stop.clone());
    let result = puricat_core::db::data_compare::compare(&source, &from, &target, &to, &stop).await;
    state.jobs.lock().unwrap().remove(&job);
    result
}
