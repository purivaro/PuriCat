//! The app's end of the Claude Code link (ADR 0033): the switch, what is shared, the folders
//! the person allowed, the calls of this run, the window the show tools open tabs in, and
//! the proposals waiting for the person.
//!
//! A proposal from the link is kept twice: in `AppState::proposals`, where the AI panel's
//! approval (`agent_proposal_run`) finds what to run, and here, as a [`LinkProposal`] that
//! the panel shows and `proposal_status` reads. One that no longer fits what is shared is
//! withdrawn from both.
//!
//! What is shared and which folders are allowed live in the settings table, under `link.`.
//! The web view changes them only through the commands here, which check what they store;
//! every call is checked again at the time it is made.

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use puricat_core::db::console::{self, ResultSet, RunOutcome};
use puricat_core::db::{ObjectKind, TableRef};
use puricat_core::link::{
    self, Level, LinkProposal, NewProposal, ProposalState, Reply, Request, Shared, Show,
};
use puricat_core::model::{Engine, Environment};
use puricat_core::{Error, Result};
use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, State};

use crate::state::AppState;

/// Sent to the web view whenever something in [`LinkStatus`] changed.
pub const CHANGED_EVENT: &str = "link-changed";
/// Sent to the web view to open a tab for a show tool; it answers with [`link_shown`].
pub const SHOW_EVENT: &str = "link-show";
/// Sent to the web view when a proposal arrives, so the person hears of it wherever they are.
pub const PROPOSED_EVENT: &str = "link-proposed";
/// How long a show tool waits for the window to say it opened the tab.
const SHOW_TIMEOUT: Duration = Duration::from_secs(10);
/// Results of `show_query` kept for export, the oldest forgotten first.
const MAX_RESULTS: usize = 20;
const ENABLED_KEY: &str = "link.enabled";
const SHARE_PREFIX: &str = "link.share.";
/// The databases ticked for a connection: a JSON list of exact names.
const DATABASES_PREFIX: &str = "link.dbs.";
const FOLDERS_KEY: &str = "link.folders";
/// Calls kept in memory for the panel; the activity log keeps the reads.
const MAX_CALLS: usize = 100;
/// Folders waiting for the person at once. Any process of this user can claim a folder;
/// it cannot flood the window with questions.
const MAX_ASKING: usize = 3;
const MAX_FOLDERS: usize = 50;
/// Databases ticked for one connection, and the longest name kept (MySQL allows 64
/// characters, PostgreSQL 63 bytes).
const MAX_DATABASES: usize = 200;
const MAX_DATABASE_CHARS: usize = 128;

/// A folder whose first call is waiting for the person.
#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct Asking {
    pub folder: String,
    pub client: String,
}

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct Call {
    pub id: u64,
    pub at: i64,
    pub client: String,
    pub folder: String,
    pub tool: String,
    pub connection: Option<String>,
    pub database: Option<String>,
    /// The SQL or the table the call named, if any.
    pub input: Option<String>,
    pub ok: bool,
    /// Exactly what the client was given.
    pub output: String,
}

#[derive(Default)]
pub struct LinkState {
    #[cfg(unix)]
    listener: Mutex<Option<link::Listener>>,
    /// Why the link did not start when the app opened, if it did not.
    error: Mutex<Option<String>>,
    asking: Mutex<Vec<Asking>>,
    /// Folders the person said "Not now" to, for this run of the app.
    declined: Mutex<Vec<String>>,
    calls: Mutex<VecDeque<Call>>,
    next_call: AtomicU64,
    /// Show requests waiting for the window's answer, by id.
    pending: Mutex<HashMap<u64, tokio::sync::oneshot::Sender<std::result::Result<String, String>>>>,
    next_show: AtomicU64,
    /// What `show_query` read, by tab, so the tab can export it; until the tab runs a
    /// query of its own or closes.
    results: Mutex<VecDeque<(String, ResultSet)>>,
    /// Proposals of this run, most recent first.
    proposals: Mutex<VecDeque<LinkProposal>>,
}

/// What the web view hears when a proposal arrives.
#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
struct Proposed {
    id: String,
    connection: String,
    database: String,
    folder: String,
}

/// A tab the window is asked to open, for `open_table` (`kind` "table") or `show_query`
/// ("query").
#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
struct ShowRequest {
    id: u64,
    kind: &'static str,
    connection_id: String,
    /// Who asked, to say so in the tab.
    client: String,
    folder: String,
    table: Option<TableRef>,
    object_kind: Option<ObjectKind>,
    /// A new query tab's id, under which its result is kept for export.
    tab_id: Option<String>,
    database: Option<String>,
    sql: Option<String>,
    /// The read-only run, shaped as a run of the tab's own; `None` when it did not run.
    outcome: Option<RunOutcome>,
}

/// The result `show_query` put in a tab, for export, if it is still kept.
pub fn shown_result(state: &AppState, tab: &str) -> Option<ResultSet> {
    let results = state.link.results.lock().unwrap();
    results
        .iter()
        .find(|(id, _)| id == tab)
        .map(|(_, set)| set.clone())
}

/// The tab ran a query of its own, or closed: what `show_query` put there is not needed.
pub fn forget_result(state: &AppState, tab: &str) {
    state
        .link
        .results
        .lock()
        .unwrap()
        .retain(|(id, _)| id != tab);
}

fn keep_result(state: &AppState, tab: &str, set: ResultSet) {
    let mut results = state.link.results.lock().unwrap();
    results.push_back((tab.to_string(), set));
    while results.len() > MAX_RESULTS {
        results.pop_front();
    }
}

/// Removes a show request that is no longer waited for: answered, timed out, or its call
/// ended (the caller went away, the link was turned off).
struct Waiting<'a> {
    link: &'a LinkState,
    id: u64,
}

impl Drop for Waiting<'_> {
    fn drop(&mut self) {
        self.link.pending.lock().unwrap().remove(&self.id);
    }
}

/// PuriCat's window for one call: a tab is opened by the web view, which says when it has.
struct CallWindow<'a> {
    app: &'a AppHandle,
    client: String,
    folder: String,
    /// `show_query` ran its query: `Some(true)` when it worked.
    ran: Mutex<Option<bool>>,
}

impl link::Window for CallWindow<'_> {
    async fn show(&self, show: Show) -> std::result::Result<String, String> {
        let state = self.app.state::<AppState>();
        let id = state.link.next_show.fetch_add(1, Ordering::Relaxed);
        let mut request = ShowRequest {
            id,
            kind: "table",
            connection_id: String::new(),
            client: self.client.clone(),
            folder: self.folder.clone(),
            table: None,
            object_kind: None,
            tab_id: None,
            database: None,
            sql: None,
            outcome: None,
        };
        let mut kept = None;
        match show {
            Show::Table {
                connection_id,
                table,
                kind,
            } => {
                request.connection_id = connection_id;
                request.table = Some(table);
                request.object_kind = Some(kind);
            }
            Show::Query {
                connection_id,
                database,
                sql,
                ran,
            } => {
                let tab = format!("sql:link-{}-{id}", now_ms());
                request.outcome = ran.map(|ran| {
                    *self.ran.lock().unwrap() = Some(ran.result.is_ok());
                    match ran.result {
                        Ok((set, capped)) => {
                            let outcome =
                                console::read_outcome(&sql, Ok((&set, capped)), ran.elapsed_ms);
                            keep_result(&state, &tab, set);
                            kept = Some(tab.clone());
                            outcome
                        }
                        Err(why) => console::read_outcome(&sql, Err(&why), ran.elapsed_ms),
                    }
                });
                request.kind = "query";
                request.connection_id = connection_id;
                request.tab_id = Some(tab);
                request.database = Some(database);
                request.sql = Some(sql);
            }
        }
        let (answer, answered) = tokio::sync::oneshot::channel();
        state.link.pending.lock().unwrap().insert(id, answer);
        let _waiting = Waiting {
            link: &state.link,
            id,
        };
        let shown = match self.app.emit(SHOW_EVENT, &request) {
            Err(e) => Err(format!("PuriCat's window could not be reached: {e}")),
            Ok(()) => match tokio::time::timeout(SHOW_TIMEOUT, answered).await {
                Ok(Ok(answer)) => answer,
                _ => Err("PuriCat's window did not open it in time".into()),
            },
        };
        if shown.is_err() {
            if let Some(tab) = kept {
                forget_result(&state, &tab);
            }
        }
        shown
    }

    async fn propose(&self, proposal: NewProposal) -> std::result::Result<String, String> {
        let state = self.app.state::<AppState>();
        let id = link::proposal_id();
        let model = format!("{} · {}", self.client, self.folder);
        {
            let mut kept = state.link.proposals.lock().unwrap();
            let waiting = kept.iter().filter(|p| p.undecided()).count();
            if waiting >= link::MAX_WAITING_PROPOSALS {
                return Err(format!(
                    "{waiting} proposals are already waiting for the person in PuriCat. Wait for \
                     their decision (proposal_status) before proposing more."
                ));
            }
            // What the approval runs is this copy, kept by the backend.
            state.proposals.lock().unwrap().insert(
                id.clone(),
                crate::state::Proposal {
                    connection_id: proposal.connection_id.clone(),
                    database: proposal.database.clone(),
                    sql: proposal.sql.clone(),
                    provider: "link".into(),
                    model: Some(model.clone()),
                    resume: None,
                    running: false,
                },
            );
            link::keep_proposal(
                &mut kept,
                LinkProposal::new(
                    id.clone(),
                    now_ms(),
                    self.client.clone(),
                    self.folder.clone(),
                    proposal.clone(),
                ),
            );
            // A proposal forgotten here can no longer be approved either.
            let known: Vec<String> = kept.iter().map(|p| p.id.clone()).collect();
            drop(kept);
            let mut approvable = state.proposals.lock().unwrap();
            approvable.retain(|key, p| p.provider != "link" || known.contains(key));
        }
        crate::commands::audit(
            &state,
            &proposal.connection_id,
            &proposal.database,
            "link",
            Some(&model),
            "proposed",
            &proposal.sql,
            proposal.reason.as_deref().unwrap_or(""),
        )
        .await;
        let _ = self.app.emit(
            PROPOSED_EVENT,
            Proposed {
                id: id.clone(),
                connection: proposal.connection,
                database: proposal.database,
                folder: self.folder.clone(),
            },
        );
        changed(self.app);
        Ok(id)
    }

    fn proposal(&self, id: &str) -> Option<LinkProposal> {
        let state = self.app.state::<AppState>();
        let kept = state.link.proposals.lock().unwrap();
        kept.iter().find(|p| p.id == id).cloned()
    }
}

/// Why a proposal from the link may no longer run, judged on what is shared now: the link is
/// off, the connection is gone or no longer shared, its database is no longer ticked, or the
/// folder it came from is no longer allowed.
fn withdrawn_because(
    state: &AppState,
    settings: &HashMap<String, String>,
    profiles: &[puricat_core::model::ConnectionProfile],
    folders: &[String],
    proposal: &LinkProposal,
) -> Option<&'static str> {
    #[cfg(unix)]
    let running = state.link.listener.lock().unwrap().is_some();
    #[cfg(not(unix))]
    let running = false;
    if !running {
        return Some("the link was turned off");
    }
    let Some(profile) = profiles.iter().find(|p| p.id == proposal.connection_id) else {
        return Some("the connection was removed from PuriCat");
    };
    if settings
        .get(&format!("{SHARE_PREFIX}{}", profile.id))
        .and_then(|text| Level::parse(text))
        .is_none()
    {
        return Some("the connection is no longer shared");
    }
    if profile.engine != Engine::Sqlite
        && !ticked(settings, &profile.id).contains(&proposal.database)
    {
        return Some("its database is no longer shared");
    }
    if !folders.contains(&proposal.folder) {
        return Some("the folder it came from is no longer allowed");
    }
    None
}

/// Withdraw the proposals waiting for the person that no longer fit what is shared. One that
/// is running is the person's approved run and is left alone. Returns whether `id`, if given,
/// was withdrawn now or before.
pub async fn withdraw_stale(app: &AppHandle, state: &AppState, id: Option<&str>) -> bool {
    let settings = state.store.settings().await.unwrap_or_default();
    let profiles = state.store.list_connections().await.unwrap_or_default();
    let folders = allowed_folders(state).await;
    let mut gone = Vec::new();
    let mut logged = Vec::new();
    let mut hit = false;
    {
        let mut kept = state.link.proposals.lock().unwrap();
        for proposal in kept.iter_mut() {
            if !matches!(
                proposal.state,
                ProposalState::Pending | ProposalState::HeldBack
            ) {
                hit |=
                    Some(proposal.id.as_str()) == id && proposal.state == ProposalState::Withdrawn;
                continue;
            }
            if let Some(why) = withdrawn_because(state, &settings, &profiles, &folders, proposal) {
                proposal.state = ProposalState::Withdrawn;
                proposal.note = Some(why.into());
                hit |= Some(proposal.id.as_str()) == id;
                gone.push(proposal.id.clone());
                logged.push((proposal.clone(), why));
            }
        }
    }
    if !gone.is_empty() {
        state
            .proposals
            .lock()
            .unwrap()
            .retain(|key, _| !gone.contains(key));
        changed(app);
    }
    // In the activity log, so a proposal there does not stay without an end.
    for (proposal, why) in logged {
        crate::commands::audit(
            state,
            &proposal.connection_id,
            &proposal.database,
            "link",
            Some(&format!("{} · {}", proposal.client, proposal.folder)),
            "withdrawn",
            &proposal.sql,
            why,
        )
        .await;
    }
    hit
}

/// The person is about to run a proposal (`lifted`: what the row limit held back). Returns
/// the state it is approved from, or `None` when it did not come from the link.
pub fn proposal_starts(app: &AppHandle, state: &AppState, id: &str) -> Option<ProposalState> {
    let before = {
        let mut kept = state.link.proposals.lock().unwrap();
        let proposal = kept.iter_mut().find(|p| p.id == id)?;
        let before = proposal.state;
        proposal.state = ProposalState::Running;
        before
    };
    changed(app);
    Some(before)
}

/// What the approval of a link proposal did.
pub fn proposal_ran(
    app: &AppHandle,
    state: &AppState,
    id: &str,
    before: ProposalState,
    lifted: bool,
    result: std::result::Result<&RunOutcome, &str>,
) {
    if let Some(proposal) = state
        .link
        .proposals
        .lock()
        .unwrap()
        .iter_mut()
        .find(|p| p.id == id)
    {
        proposal.ran(before, lifted, result);
    }
    changed(app);
}

/// The person turned a link proposal down.
pub fn proposal_rejected(app: &AppHandle, state: &AppState, id: &str) {
    let mut found = false;
    if let Some(proposal) = state
        .link
        .proposals
        .lock()
        .unwrap()
        .iter_mut()
        .find(|p| p.id == id && p.undecided())
    {
        proposal.state = ProposalState::Rejected;
        proposal.note = None;
        found = true;
    }
    if found {
        changed(app);
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SharedRow {
    pub id: String,
    pub name: String,
    pub engine: Engine,
    pub environment: Environment,
    /// `None`: not shared.
    pub level: Option<Level>,
    /// The databases ticked; none can be reached until one is. Not used for SQLite.
    pub databases: Vec<String>,
    pub open: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LinkStatus {
    /// The link works on this platform.
    pub supported: bool,
    pub enabled: bool,
    pub running: bool,
    pub error: Option<String>,
    /// What the person runs in their project's folder.
    pub command: String,
    pub connections: Vec<SharedRow>,
    pub folders: Vec<String>,
    pub asking: Vec<Asking>,
    pub declined: Vec<String>,
    /// Calls kept from this run; [`link_calls`] gives them.
    pub call_count: usize,
    /// Proposals of this run, most recent first.
    pub proposals: Vec<LinkProposal>,
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn cut(text: &str, max: usize) -> String {
    text.chars().take(max).collect()
}

/// A shell word: quoted only when it has to be.
fn shell_word(text: &str) -> String {
    let plain = !text.is_empty()
        && text
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "/._-+:@%=,".contains(c));
    if plain {
        text.to_string()
    } else {
        format!("'{}'", text.replace('\'', r"'\''"))
    }
}

/// `claude mcp add puricat -- <this executable> --mcp [socket]`. The socket is named only
/// when it is not where `--mcp` looks by itself (a development build).
fn command(state: &AppState) -> String {
    let exe = std::env::current_exe()
        .map(|exe| exe.to_string_lossy().into_owned())
        .unwrap_or_else(|_| "puricat".into());
    let socket = link::socket_in(&state.data_dir);
    let mut command = format!(
        "claude mcp add {} -- {} --mcp",
        link::SERVER_NAME,
        shell_word(&exe)
    );
    if link::default_socket().as_deref() != Some(socket.as_path()) {
        command.push(' ');
        command.push_str(&shell_word(&socket.to_string_lossy()));
    }
    command
}

async fn allowed_folders(state: &AppState) -> Vec<String> {
    let settings = state.store.settings().await.unwrap_or_default();
    settings
        .get(FOLDERS_KEY)
        .and_then(|text| serde_json::from_str(text).ok())
        .unwrap_or_default()
}

async fn save_folders(state: &AppState, folders: &[String]) -> Result<()> {
    let text = serde_json::to_string(folders).map_err(|e| Error::Invalid(e.to_string()))?;
    state.store.set_setting(FOLDERS_KEY, &text).await
}

/// The connections the person shares, as they are now: the label is read from the profile
/// at every call, so a connection relabelled Production loses its rows at once.
/// The databases ticked for a connection. Anything unreadable counts as none.
fn ticked(settings: &std::collections::HashMap<String, String>, id: &str) -> Vec<String> {
    settings
        .get(&format!("{DATABASES_PREFIX}{id}"))
        .and_then(|text| serde_json::from_str(text).ok())
        .unwrap_or_default()
}

async fn shared(state: &AppState) -> Vec<Shared> {
    let settings = state.store.settings().await.unwrap_or_default();
    let profiles = state.store.list_connections().await.unwrap_or_default();
    let mut shared = Vec::new();
    for profile in profiles {
        let Some(level) = settings
            .get(&format!("{SHARE_PREFIX}{}", profile.id))
            .and_then(|text| Level::parse(text))
        else {
            continue;
        };
        let session = state.session(&profile.id).await.ok();
        shared.push(Shared {
            databases: ticked(&settings, &profile.id),
            id: profile.id,
            name: profile.name,
            engine: profile.engine,
            environment: profile.environment,
            level,
            read_only: profile.read_only,
            session,
        });
    }
    shared
}

fn changed(app: &AppHandle) {
    let _ = app.emit(CHANGED_EVENT, ());
}

pub async fn status(state: &AppState) -> LinkStatus {
    let settings = state.store.settings().await.unwrap_or_default();
    let profiles = state.store.list_connections().await.unwrap_or_default();
    let mut connections = Vec::new();
    for profile in profiles {
        let level = settings
            .get(&format!("{SHARE_PREFIX}{}", profile.id))
            .and_then(|text| Level::parse(text))
            .map(|level| link::cap(level, profile.environment));
        let open = state.session(&profile.id).await.is_ok();
        connections.push(SharedRow {
            databases: ticked(&settings, &profile.id),
            id: profile.id,
            name: profile.name,
            engine: profile.engine,
            environment: profile.environment,
            level,
            open,
        });
    }
    let folders = allowed_folders(state).await;
    let link = &state.link;
    #[cfg(unix)]
    let running = link.listener.lock().unwrap().is_some();
    #[cfg(not(unix))]
    let running = false;
    LinkStatus {
        supported: cfg!(unix),
        enabled: settings.get(ENABLED_KEY).map(String::as_str) == Some("true"),
        running,
        error: link.error.lock().unwrap().clone(),
        command: command(state),
        connections,
        folders,
        asking: link.asking.lock().unwrap().clone(),
        declined: link.declined.lock().unwrap().clone(),
        call_count: link.calls.lock().unwrap().len(),
        proposals: link.proposals.lock().unwrap().iter().cloned().collect(),
    }
}

/// Open the socket. An error says why, in words for the panel.
#[cfg(unix)]
fn start(app: &AppHandle) -> Result<()> {
    let state = app.state::<AppState>();
    let mut listener = state.link.listener.lock().unwrap();
    if listener.is_none() {
        let socket = link::socket_in(&state.data_dir);
        *listener = Some(link::Listener::open(
            &socket,
            Arc::new(Host { app: app.clone() }),
        )?);
    }
    *state.link.error.lock().unwrap() = None;
    Ok(())
}

#[cfg(not(unix))]
fn start(_app: &AppHandle) -> Result<()> {
    Err(Error::Unsupported(
        "The Claude Code link is not available on this platform yet".into(),
    ))
}

/// Close the socket: every client loses access, and calls in progress end.
fn stop(state: &AppState) {
    #[cfg(unix)]
    drop(state.link.listener.lock().unwrap().take());
    state.link.asking.lock().unwrap().clear();
}

/// When the app opens: start the link if the person left it on.
pub async fn start_if_enabled(app: &AppHandle) {
    let state = app.state::<AppState>();
    let settings = state.store.settings().await.unwrap_or_default();
    if settings.get(ENABLED_KEY).map(String::as_str) == Some("true") {
        if let Err(e) = start(app) {
            *state.link.error.lock().unwrap() = Some(e.to_string());
        }
        changed(app);
    }
}

/// The folder may use the link, or the refusal that says why not. An unknown folder is put
/// in front of the person.
async fn consent(
    app: &AppHandle,
    state: &AppState,
    asking: Asking,
) -> std::result::Result<(), String> {
    if allowed_folders(state).await.contains(&asking.folder) {
        return Ok(());
    }
    if state.link.declined.lock().unwrap().contains(&asking.folder) {
        return Err(format!(
            "The person did not allow this folder ({}) to use PuriCat. They can allow it in \
             PuriCat: AI panel → Claude Code link.",
            asking.folder
        ));
    }
    {
        let mut waiting = state.link.asking.lock().unwrap();
        if !waiting.iter().any(|a| a.folder == asking.folder) && waiting.len() < MAX_ASKING {
            waiting.push(asking.clone());
        }
    }
    changed(app);
    Err(format!(
        "PuriCat is asking the person whether Claude Code in this folder ({}) may use it. Ask \
         them to answer in PuriCat's window, then try again.",
        asking.folder
    ))
}

fn record(app: &AppHandle, state: &AppState, mut call: Call) {
    call.id = state.link.next_call.fetch_add(1, Ordering::Relaxed);
    let mut calls = state.link.calls.lock().unwrap();
    calls.push_front(call);
    calls.truncate(MAX_CALLS);
    drop(calls);
    changed(app);
}

struct Host {
    app: AppHandle,
}

impl link::Handler for Host {
    async fn handle(&self, request: Request) -> Reply {
        let state = self.app.state::<AppState>();
        let client = cut(&request.client, link::MAX_CLIENT_CHARS);
        let folder = cut(&request.folder, link::MAX_FOLDER_CHARS);
        let text_arg = |key: &str| {
            request
                .arguments
                .get(key)
                .and_then(|v| v.as_str())
                .map(|s| cut(s, 10_000))
        };
        let mut call = Call {
            id: 0,
            at: now_ms(),
            client: client.clone(),
            folder: folder.clone(),
            tool: cut(&request.tool, 64),
            connection: text_arg("connection"),
            database: text_arg("database"),
            input: text_arg("sql").or_else(|| text_arg("table")),
            ok: false,
            output: String::new(),
        };
        let asking = Asking {
            folder: folder.clone(),
            client: client.clone(),
        };
        if let Err(refusal) = consent(&self.app, &state, asking).await {
            call.output = refusal.clone();
            record(&self.app, &state, call);
            return Reply {
                text: refusal,
                is_error: true,
            };
        }
        let shared = shared(&state).await;
        let window = CallWindow {
            app: &self.app,
            client: client.clone(),
            folder: folder.clone(),
            ran: Mutex::new(None),
        };
        let output = link::run_tool(
            &shared,
            &request.tool,
            &request.arguments,
            Arc::new(AtomicBool::new(false)),
            &window,
        )
        .await;
        // Reading rows goes into the activity log, as in the AI panel: the client and the
        // folder take the place of the provider and the model. A query show_query ran is a
        // read too, though its rows went to the window; one it only opened is not.
        let event = match (request.tool.as_str(), *window.ran.lock().unwrap()) {
            ("run_select", _) | ("show_query", None) if output.is_error => Some("read_failed"),
            ("run_select", _) => Some("read"),
            ("show_query", Some(true)) => Some("read"),
            ("show_query", Some(false)) => Some("read_failed"),
            _ => None,
        };
        if let Some(event) = event {
            if let Ok(connection) = link::resolve(&shared, &request.arguments) {
                crate::commands::audit(
                    &state,
                    &connection.id,
                    call.database.as_deref().unwrap_or(""),
                    "link",
                    Some(&format!("{client} · {folder}")),
                    event,
                    call.input.as_deref().unwrap_or(""),
                    output.text.lines().next().unwrap_or(""),
                )
                .await;
            }
        }
        call.ok = !output.is_error;
        call.output = output.text.clone();
        record(&self.app, &state, call);
        output.into()
    }
}

// ---- commands -----------------------------------------------------------------------------

#[tauri::command]
pub async fn link_status(state: State<'_, AppState>) -> Result<LinkStatus> {
    Ok(status(&state).await)
}

#[tauri::command]
pub async fn link_set_enabled(
    app: AppHandle,
    state: State<'_, AppState>,
    enabled: bool,
) -> Result<LinkStatus> {
    if enabled {
        // Saved only once it works, so a failure does not come back at the next launch.
        start(&app)?;
        state.store.set_setting(ENABLED_KEY, "true").await?;
    } else {
        stop(&state);
        state.store.set_setting(ENABLED_KEY, "false").await?;
        *state.link.error.lock().unwrap() = None;
        withdraw_stale(&app, &state, None).await;
    }
    changed(&app);
    Ok(status(&state).await)
}

/// `level`: `"structure"`, `"rows"`, or anything else for not shared.
#[tauri::command]
pub async fn link_set_share(
    app: AppHandle,
    state: State<'_, AppState>,
    connection_id: String,
    level: String,
) -> Result<LinkStatus> {
    let profile = state.store.get_connection(&connection_id).await?;
    let key = format!("{SHARE_PREFIX}{}", profile.id);
    match Level::parse(&level) {
        // Not shared forgets the databases too: sharing again starts with none ticked.
        None => {
            state.store.set_setting(&key, "").await?;
            state
                .store
                .set_setting(&format!("{DATABASES_PREFIX}{}", profile.id), "")
                .await?;
        }
        Some(_) if profile.engine == Engine::Sqlserver => {
            return Err(Error::Unsupported(
                "SQL Server connections cannot be shared yet".into(),
            ))
        }
        Some(Level::Rows) if profile.environment == Environment::Production => {
            return Err(Error::Invalid(
                "Rows of a Production connection are not shared".into(),
            ))
        }
        Some(level) => state.store.set_setting(&key, level.as_str()).await?,
    }
    withdraw_stale(&app, &state, None).await;
    changed(&app);
    Ok(status(&state).await)
}

/// Tick or untick one database of a connection, by its exact name. One name at a time, so
/// two quick clicks in the panel cannot undo each other.
#[tauri::command]
pub async fn link_tick_database(
    app: AppHandle,
    state: State<'_, AppState>,
    connection_id: String,
    database: String,
    ticked: bool,
) -> Result<LinkStatus> {
    let profile = state.store.get_connection(&connection_id).await?;
    match profile.engine {
        Engine::Sqlite => {
            return Err(Error::Invalid(
                "A SQLite file is one database: it is shared with its connection".into(),
            ))
        }
        Engine::Sqlserver => {
            return Err(Error::Unsupported(
                "SQL Server connections cannot be shared yet".into(),
            ))
        }
        Engine::Mysql | Engine::Postgres => {}
    }
    if database.is_empty() || database.chars().count() > MAX_DATABASE_CHARS {
        return Err(Error::Invalid(format!(
            "A database name must have 1 to {MAX_DATABASE_CHARS} characters"
        )));
    }
    let settings = state.store.settings().await?;
    let mut names = self::ticked(&settings, &profile.id);
    names.retain(|name| *name != database);
    if ticked {
        names.push(database);
    }
    if names.len() > MAX_DATABASES {
        return Err(Error::Invalid(format!(
            "At most {MAX_DATABASES} databases of one connection can be shared"
        )));
    }
    let text = serde_json::to_string(&names).map_err(|e| Error::Invalid(e.to_string()))?;
    state
        .store
        .set_setting(&format!("{DATABASES_PREFIX}{}", profile.id), &text)
        .await?;
    withdraw_stale(&app, &state, None).await;
    changed(&app);
    Ok(status(&state).await)
}

#[tauri::command]
pub async fn link_allow_folder(
    app: AppHandle,
    state: State<'_, AppState>,
    folder: String,
) -> Result<LinkStatus> {
    let folder = cut(&folder, link::MAX_FOLDER_CHARS);
    let mut folders = allowed_folders(&state).await;
    if !folders.contains(&folder) {
        if folders.len() >= MAX_FOLDERS {
            return Err(Error::Invalid(
                "Remove a folder from the list before allowing another".into(),
            ));
        }
        folders.push(folder.clone());
        save_folders(&state, &folders).await?;
    }
    state
        .link
        .asking
        .lock()
        .unwrap()
        .retain(|a| a.folder != folder);
    state.link.declined.lock().unwrap().retain(|f| *f != folder);
    changed(&app);
    Ok(status(&state).await)
}

/// "Not now": calls from the folder are refused, without asking again, until the person
/// allows it or the app is restarted.
#[tauri::command]
pub async fn link_decline_folder(
    app: AppHandle,
    state: State<'_, AppState>,
    folder: String,
) -> Result<LinkStatus> {
    state
        .link
        .asking
        .lock()
        .unwrap()
        .retain(|a| a.folder != folder);
    {
        let mut declined = state.link.declined.lock().unwrap();
        if !declined.contains(&folder) {
            declined.push(cut(&folder, link::MAX_FOLDER_CHARS));
        }
    }
    changed(&app);
    Ok(status(&state).await)
}

#[tauri::command]
pub async fn link_forget_folder(
    app: AppHandle,
    state: State<'_, AppState>,
    folder: String,
) -> Result<LinkStatus> {
    let mut folders = allowed_folders(&state).await;
    folders.retain(|f| *f != folder);
    save_folders(&state, &folders).await?;
    state.link.declined.lock().unwrap().retain(|f| *f != folder);
    withdraw_stale(&app, &state, None).await;
    changed(&app);
    Ok(status(&state).await)
}

/// The window's answer to a [`SHOW_EVENT`]: the tab's title, or why it was not opened.
#[tauri::command]
pub fn link_shown(
    state: State<'_, AppState>,
    id: u64,
    title: Option<String>,
    error: Option<String>,
) {
    let answer = match (title, error) {
        (Some(title), None) => Ok(cut(&title, 200)),
        (_, error) => Err(cut(
            &error.unwrap_or_else(|| "PuriCat's window did not open it".into()),
            500,
        )),
    };
    if let Some(waiting) = state.link.pending.lock().unwrap().remove(&id) {
        let _ = waiting.send(answer);
    }
}

/// The calls of this run, most recent first, with exactly what each client was given.
#[tauri::command]
pub fn link_calls(state: State<'_, AppState>) -> Vec<Call> {
    state.link.calls.lock().unwrap().iter().cloned().collect()
}

#[tauri::command]
pub async fn link_clear_calls(app: AppHandle, state: State<'_, AppState>) -> Result<LinkStatus> {
    state.link.calls.lock().unwrap().clear();
    changed(&app);
    Ok(status(&state).await)
}

/// The end-to-end test's stand-in for Claude Code: this executable in `--mcp` mode, started
/// in a folder of the test's data directory and given a scripted session on stdin. Returns
/// what it wrote on stdout. Only debug builds started by the end-to-end runner do anything.
#[tauri::command]
pub async fn e2e_link_client(
    state: State<'_, AppState>,
    folder: String,
    input: String,
) -> Result<String> {
    #[cfg(debug_assertions)]
    if std::env::var_os("PURICAT_E2E_SCRIPT").is_some() {
        use tokio::io::AsyncWriteExt;
        if folder.is_empty()
            || !folder
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-')
        {
            return Err(Error::Invalid("A plain folder name, please".into()));
        }
        let folder = state.data_dir.join(folder);
        std::fs::create_dir_all(&folder)?;
        let mut child = tokio::process::Command::new(std::env::current_exe()?)
            .arg("--mcp")
            .arg(link::socket_in(&state.data_dir))
            .current_dir(&folder)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .kill_on_drop(true)
            .spawn()?;
        if let Some(mut stdin) = child.stdin.take() {
            stdin.write_all(input.as_bytes()).await?;
        }
        let output =
            tokio::time::timeout(std::time::Duration::from_secs(60), child.wait_with_output())
                .await
                .map_err(|_| Error::Invalid("The stand-in client did not finish".into()))??;
        return Ok(String::from_utf8_lossy(&output.stdout).into_owned());
    }
    let _ = (state, folder, input);
    Err(Error::Unsupported("Not available in this build".into()))
}
