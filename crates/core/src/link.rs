//! PuriCat's database tools for the user's own Claude Code sessions (ADR 0033).
//!
//! The person's CLI starts `puricat --mcp` as an MCP server. That process answers the
//! handshake and the tool list itself, from [`tools`], and forwards each call over the
//! [`Listener`]'s Unix socket to the running app, together with who is asking. The app
//! decides with [`run_tool`] over the connections the person shared. The bridge holds no
//! credentials and has no database code; the socket exists only while the link is on.
//!
//! Reading (slice 1): the catalogue and `run_select`. Showing (slice 2): `open_table` and
//! `show_query` put a table or a query and its result in front of the person, through the
//! app's [`Window`]; the rows stay there. Proposing (slice 3): `propose_sql` hands SQL to the
//! app, where it waits for the person, and `proposal_status` says what became of it. The
//! app runs a proposal only when the person approves it there.

use std::collections::VecDeque;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::agent_tools::{read_rows, DbTools, MAX_ROWS};
use crate::db::console::{ResultSet, RunOutcome, Status};
use crate::db::{script, ObjectKind, Session, TableRef};
use crate::mcp::{ToolHost, ToolOutput, ToolSpec};
use crate::model::{Engine, Environment};
use crate::{Error, Result};

/// The name the tools are registered under (`mcp__puricat__…` in Claude Code).
pub const SERVER_NAME: &str = crate::mcp::SERVER_NAME;
/// PuriCat's bundle identifier, which names its data folder.
pub const APP_IDENTIFIER: &str = "com.purivaro.puricat";
/// A Unix socket's path is limited to 104 bytes on macOS, the terminating zero included.
const MAX_SOCKET_PATH: usize = 103;
/// A request longer than this is not read.
const MAX_REQUEST_BYTES: u64 = 1 << 20;
/// The request line must arrive this soon after connecting.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
/// Calls the app works on at the same time; more wait their turn. `run_select` opens a
/// database connection of its own, so this also bounds those.
const MAX_CONCURRENT_CALLS: usize = 4;
/// How long the bridge waits for the app's answer. `run_select` gives up after 30 seconds.
const REPLY_TIMEOUT: Duration = Duration::from_secs(90);
/// Rows `show_query` fetches for the person, as many as a query tab keeps by default.
pub const SHOW_ROWS: u32 = 1000;
/// The longest text `show_query` puts in a tab.
const MAX_SHOW_CHARS: usize = 50_000;
/// What a client claims about itself is cut to this before it is kept or shown.
pub const MAX_CLIENT_CHARS: usize = 100;
pub const MAX_FOLDER_CHARS: usize = 500;
/// The longest script `propose_sql` takes, as in the AI panel.
const MAX_PROPOSAL_CHARS: usize = 100_000;
/// Proposals from the link waiting for the person at once. Any process of this user can
/// propose; it cannot bury the person in them.
pub const MAX_WAITING_PROPOSALS: usize = 5;
/// Proposals kept for `proposal_status`; the oldest decided ones are forgotten first.
pub const MAX_PROPOSALS_KEPT: usize = 50;

/// What the person shares of one connection.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Level {
    /// The catalogue: databases, schemas, tables, columns.
    Structure,
    /// The catalogue and `run_select`.
    Rows,
}

impl Level {
    pub fn parse(text: &str) -> Option<Level> {
        match text {
            "structure" => Some(Level::Structure),
            "rows" => Some(Level::Rows),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Level::Structure => "structure",
            Level::Rows => "rows",
        }
    }
}

/// The most a connection with this label may be shared at. Rows of a Production database
/// are not shared in this version (ADR 0033, decision 1).
pub fn cap(level: Level, environment: Environment) -> Level {
    match environment {
        Environment::Production => Level::Structure,
        _ => level,
    }
}

/// A connection the person shares, as it is at the time of the call.
pub struct Shared {
    pub id: String,
    pub name: String,
    pub engine: Engine,
    pub environment: Environment,
    /// The databases the person ticked, by exact name; none are reachable until one is.
    /// A SQLite file is one database and goes with its connection.
    pub databases: Vec<String>,
    /// What the person chose; [`cap`] is applied on top at every call.
    pub level: Level,
    /// The connection is set to read-only in PuriCat: it takes no proposal.
    pub read_only: bool,
    /// The session PuriCat holds, if the connection is open.
    pub session: Option<Arc<Session>>,
}

impl Shared {
    pub fn effective_level(&self) -> Level {
        cap(self.level, self.environment)
    }
}

/// One call, from the bridge to the app: one JSON line.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Request {
    /// `clientInfo` of the CLI, for example `claude-code 2.1.332`. A label only.
    pub client: String,
    /// The bridge's working directory: the project folder for Claude Code. A label only.
    pub folder: String,
    pub tool: String,
    #[serde(default)]
    pub arguments: Value,
}

/// The app's answer: one JSON line.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Reply {
    pub text: String,
    #[serde(rename = "isError")]
    pub is_error: bool,
}

impl From<ToolOutput> for Reply {
    fn from(output: ToolOutput) -> Reply {
        Reply {
            text: output.text,
            is_error: output.is_error,
        }
    }
}

/// What a "show" tool asks of PuriCat's window, once every check has passed.
#[derive(Debug)]
pub enum Show {
    /// Open a table or a view in its tab.
    Table {
        connection_id: String,
        table: TableRef,
        kind: ObjectKind,
    },
    /// Open a new query tab with the text and, when it ran, its result.
    Query {
        connection_id: String,
        database: String,
        sql: String,
        ran: Option<Ran>,
    },
}

/// A query `show_query` ran, read-only, for the person to see.
#[derive(Debug)]
pub struct Ran {
    /// The rows (at most [`SHOW_ROWS`]) and whether more existed, or the server's error.
    pub result: std::result::Result<(ResultSet, bool), String>,
    pub elapsed_ms: u64,
}

/// PuriCat's window, as the show and propose tools reach it.
pub trait Window: Send + Sync {
    /// Put `show` in front of the person. Returns the tab's title, or why it was not shown.
    fn show(&self, show: Show) -> impl Future<Output = std::result::Result<String, String>> + Send;
    /// Keep a proposal for the person to decide on. Returns its id once it is kept, or why
    /// it was not.
    fn propose(
        &self,
        proposal: NewProposal,
    ) -> impl Future<Output = std::result::Result<String, String>> + Send;
    /// A proposal PuriCat still keeps, as it is now.
    fn proposal(&self, id: &str) -> Option<LinkProposal>;
}

/// No window: the show and propose tools are refused. For callers that have none.
pub struct NoWindow;

impl Window for NoWindow {
    async fn show(&self, _show: Show) -> std::result::Result<String, String> {
        Err("PuriCat has no window to show it in".into())
    }

    async fn propose(&self, _proposal: NewProposal) -> std::result::Result<String, String> {
        Err("PuriCat has no window to show it in".into())
    }

    fn proposal(&self, _id: &str) -> Option<LinkProposal> {
        None
    }
}

/// What `propose_sql` hands to the app, once every check has passed.
#[derive(Debug, Clone)]
pub struct NewProposal {
    pub connection_id: String,
    /// The connection's name at the time, to say so in the answers.
    pub connection: String,
    pub database: String,
    pub sql: String,
    pub reason: Option<String>,
    pub statements: Vec<script::Statement>,
}

/// Where a proposal from the link is.
#[derive(Serialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum ProposalState {
    /// Waiting for the person.
    Pending,
    /// The person approved it; it is running.
    Running,
    /// Approved, then rolled back by the row limit: the person has not decided whether to
    /// run the rest without it.
    HeldBack,
    /// Approved and run to the end.
    Ran,
    /// Approved; a statement failed or the person stopped it.
    Failed,
    /// The person turned it down.
    Rejected,
    /// Taken back before it ran: the link was turned off, or what it needs is no longer
    /// shared.
    Withdrawn,
}

/// A proposal from the link, kept by the app for the person and for `proposal_status`.
#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct LinkProposal {
    pub id: String,
    pub at: i64,
    /// Who proposed it, as the client said: a label, not a proof.
    pub client: String,
    pub folder: String,
    pub connection_id: String,
    pub connection: String,
    pub database: String,
    pub sql: String,
    pub reason: Option<String>,
    pub statements: Vec<script::Statement>,
    pub state: ProposalState,
    /// What running it did, the statements that ran before a held-back one included.
    pub outcome: Option<RunOutcome>,
    /// Why an approval ran nothing (the connection was closed, or is read-only), or why it
    /// was withdrawn.
    pub note: Option<String>,
}

impl LinkProposal {
    pub fn new(id: String, at: i64, client: String, folder: String, new: NewProposal) -> Self {
        LinkProposal {
            id,
            at,
            client,
            folder,
            connection_id: new.connection_id,
            connection: new.connection,
            database: new.database,
            sql: new.sql,
            reason: new.reason,
            statements: new.statements,
            state: ProposalState::Pending,
            outcome: None,
            note: None,
        }
    }

    /// The person still has a decision to make about it.
    pub fn undecided(&self) -> bool {
        matches!(
            self.state,
            ProposalState::Pending | ProposalState::Running | ProposalState::HeldBack
        )
    }

    /// Record what an approval did. `before` is the state it was approved from; `lifted`
    /// when the person ran what the row limit held back. An error means nothing ran: it
    /// goes back to `before`, with the reason.
    pub fn ran(
        &mut self,
        before: ProposalState,
        lifted: bool,
        result: std::result::Result<&RunOutcome, &str>,
    ) {
        match result {
            Ok(run) => {
                // What ran before the held statement stays on record; the rest replaces it.
                let mut statements = match (lifted, &self.outcome) {
                    (true, Some(earlier)) => {
                        let mut kept = earlier.statements.clone();
                        kept.pop();
                        kept
                    }
                    _ => Vec::new(),
                };
                statements.extend(run.statements.iter().cloned());
                self.state = match statements.last().map(|s| s.status) {
                    Some(Status::Blocked) => ProposalState::HeldBack,
                    Some(Status::Error | Status::Cancelled) => ProposalState::Failed,
                    Some(Status::Ok) | None => ProposalState::Ran,
                };
                self.outcome = Some(RunOutcome {
                    statements,
                    ..run.clone()
                });
                self.note = None;
            }
            Err(why) => {
                self.state = before;
                self.note = Some(why.to_string());
            }
        }
    }
}

/// A new proposal's id: random, so one client cannot guess another's.
pub fn proposal_id() -> String {
    uuid::Uuid::new_v4().to_string()
}

/// Keep a new proposal. The oldest decided ones are forgotten beyond
/// [`MAX_PROPOSALS_KEPT`]; one that waits for the person never is.
pub fn keep_proposal(list: &mut VecDeque<LinkProposal>, proposal: LinkProposal) {
    list.push_front(proposal);
    while list.len() > MAX_PROPOSALS_KEPT {
        match list.iter().rposition(|p| !p.undecided()) {
            Some(at) => {
                list.remove(at);
            }
            None => break,
        }
    }
}

/// One line of what a statement of a proposal did. Counts and the server's messages are
/// information about the rows, given only where the rows are shared.
fn statement_line(
    n: usize,
    statement: &crate::db::console::StatementOutcome,
    rows: bool,
) -> String {
    let sql = cut(
        statement
            .sql
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .as_str(),
        80,
    );
    let what = match (statement.status, rows) {
        (Status::Ok, true) => match statement.rows_affected {
            Some(1) => "1 row changed".to_string(),
            Some(n) => format!("{n} rows changed"),
            None => {
                let returned: usize = statement.results.iter().map(|r| r.rows.len()).sum();
                if statement.results.is_empty() {
                    "ran".to_string()
                } else {
                    format!("returned {returned} rows, shown to the person")
                }
            }
        },
        (Status::Ok, false) => "ran".to_string(),
        (Status::Error, true) => format!(
            "failed: {}",
            statement
                .message
                .as_deref()
                .unwrap_or("the server gave no message")
        ),
        (Status::Error, false) => "failed".to_string(),
        (Status::Blocked, true) => format!(
            "held back by the row limit: it would have changed {} rows, and was rolled back",
            statement.rows_affected.unwrap_or(0)
        ),
        (Status::Blocked, false) => "held back by the row limit, and rolled back".to_string(),
        (Status::Cancelled, _) => "stopped by the person".to_string(),
    };
    format!("{n}. {sql} — {what}")
}

/// What `proposal_status` answers. `rows`: the proposal's connection is shared with its
/// rows now; otherwise no count and no message of the server is given.
pub fn status_text(proposal: &LinkProposal, rows: bool) -> String {
    let head = format!(
        "Proposal {} on database {} of \"{}\"",
        proposal.id, proposal.database, proposal.connection
    );
    let mut details = String::new();
    if let Some(run) = &proposal.outcome {
        for (i, statement) in run.statements.iter().enumerate() {
            details.push('\n');
            details.push_str(&statement_line(i + 1, statement, rows));
        }
        if run.skipped > 0 {
            details.push_str(&format!(
                "\n{} later statement{} did not run.",
                run.skipped,
                if run.skipped == 1 { "" } else { "s" }
            ));
        }
        if run.in_transaction {
            details.push_str(
                "\nIt left a transaction open, which PuriCat rolled back: what ran inside it is \
                 undone.",
            );
        }
        if !rows && !run.statements.is_empty() {
            details.push_str(
                "\nRow counts and the server's messages are shown to the person in PuriCat, \
                 not here: the rows of this connection are not shared.",
            );
        }
    }
    // Why an approval ran nothing can be the server's or the driver's own message.
    let note = match proposal.note.as_deref() {
        Some(why) if rows => format!(" An approval ran nothing: {why}."),
        Some(_) => " An approval ran nothing; why is shown to the person in PuriCat, not here: \
                    the rows of this connection are not shared."
            .to_string(),
        None => String::new(),
    };
    match proposal.state {
        ProposalState::Pending => format!(
            "{head}: waiting for the person to review it in PuriCat. Nothing has run.{note}"
        ),
        ProposalState::Running => {
            format!("{head}: approved by the person, and running now.{details}")
        }
        ProposalState::HeldBack => format!(
            "{head}: approved by the person, then held back: a statement would have changed \
             more rows than PuriCat allows at once on this connection, so it was rolled back \
             and nothing after it ran. The person has not decided whether to run the rest \
             without the limit.{note}{details}"
        ),
        ProposalState::Ran => format!("{head}: approved by the person and run.{details}"),
        ProposalState::Failed => {
            format!("{head}: approved by the person; it did not run to the end.{details}")
        }
        ProposalState::Rejected if proposal.outcome.is_some() => format!(
            "{head}: approved by the person, held back by the row limit, and then the person \
             decided not to run the rest. The statements before the held one stay applied.\
             {details}"
        ),
        ProposalState::Rejected => {
            format!("{head}: the person turned it down. Nothing ran.")
        }
        ProposalState::Withdrawn => format!(
            "{head}: withdrawn before it ran ({}). Nothing ran.",
            proposal.note.as_deref().unwrap_or("it is no longer shared")
        ),
    }
}

fn cut(text: &str, max: usize) -> String {
    match text.char_indices().nth(max) {
        Some((at, _)) => format!("{}…", &text[..at]),
        None => text.to_string(),
    }
}

fn text_arg<'a>(arguments: &'a Value, key: &str) -> Option<&'a str> {
    arguments
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

pub fn engine_name(engine: Engine) -> &'static str {
    match engine {
        Engine::Mysql => "MySQL",
        Engine::Postgres => "PostgreSQL",
        Engine::Sqlite => "SQLite",
        Engine::Sqlserver => "SQL Server",
    }
}

fn environment_name(environment: Environment) -> &'static str {
    match environment {
        Environment::Development => "Development",
        Environment::Staging => "Staging",
        Environment::Production => "Production",
    }
}

/// The tools, the same whatever is shared: a tool that is not allowed for the connection it
/// names is refused when called, with the reason.
pub fn tools() -> Vec<ToolSpec> {
    let connection = json!({
        "type": "string",
        "description": "The connection's name exactly as list_connections gives it."
    });
    let database = json!({ "type": "string", "description": "The database's name." });
    let schema = json!({
        "type": "string",
        "description": "PostgreSQL only: the schema. Leave out for \"public\"."
    });
    vec![
        ToolSpec {
            name: "list_connections",
            description: "List the database connections the person shares from the PuriCat \
                          app: name, engine, label (Development, Staging, Production), what \
                          is shared (structure, or structure and rows) and whether it is open \
                          in PuriCat. Start here. No host, user name or password is ever \
                          given out; the tools use the connection PuriCat holds, and only \
                          while it is open there."
                .into(),
            input_schema: json!({ "type": "object", "properties": {} }),
            read_only: true,
        },
        ToolSpec {
            name: "list_databases",
            description: "List the databases the person shares of a connection. The others \
                          cannot be reached from here."
                .into(),
            input_schema: json!({
                "type": "object",
                "properties": { "connection": connection },
                "required": ["connection"],
            }),
            read_only: true,
        },
        ToolSpec {
            name: "list_schemas",
            description: "List the schemas of a PostgreSQL database.".into(),
            input_schema: json!({
                "type": "object",
                "properties": { "connection": connection, "database": database },
                "required": ["connection", "database"],
            }),
            read_only: true,
        },
        ToolSpec {
            name: "list_tables",
            description: "List the tables and views of a database (of a schema, on \
                          PostgreSQL)."
                .into(),
            input_schema: json!({
                "type": "object",
                "properties": { "connection": connection, "database": database, "schema": schema },
                "required": ["connection", "database"],
            }),
            read_only: true,
        },
        ToolSpec {
            name: "describe_table",
            description: "Columns, types, defaults and keys of one table or view.".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "connection": connection, "database": database, "schema": schema,
                    "table": { "type": "string" },
                },
                "required": ["connection", "database", "table"],
            }),
            read_only: true,
        },
        ToolSpec {
            name: "run_select",
            description: format!(
                "Run ONE read-only statement (SELECT, WITH, EXPLAIN) on a shared database of a \
                 connection shared with rows, and get its rows. It runs in a read-only \
                 transaction; anything that writes is refused. Returns at most max_rows rows \
                 (default 50, at most {MAX_ROWS}); select only the columns you need. Qualify \
                 names with the schema on PostgreSQL. On MySQL, SHOW is refused, and so is a \
                 name qualified with a database that is not shared."
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "connection": connection, "database": database,
                    "sql": { "type": "string" },
                    "max_rows": { "type": "integer", "minimum": 1, "maximum": MAX_ROWS },
                },
                "required": ["connection", "database", "sql"],
            }),
            read_only: true,
        },
        ToolSpec {
            name: "open_table",
            description: "Open a table or view in a tab in the PuriCat app, for the person to \
                          look at. Its rows are shown to the person there, not returned to you."
                .into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "connection": connection, "database": database, "schema": schema,
                    "table": { "type": "string" },
                },
                "required": ["connection", "database", "table"],
            }),
            read_only: true,
        },
        ToolSpec {
            name: "show_query",
            description: format!(
                "Open ONE read-only statement (SELECT, WITH, EXPLAIN) in a new query tab in the \
                 PuriCat app, for the person to look at. On a connection shared with rows it \
                 also runs there, read-only, and the person sees up to {SHOW_ROWS} rows; you get \
                 only whether it ran, the row count and any error. Use run_select to read rows \
                 yourself. Anything that writes is refused; use propose_sql for a change. The \
                 same rules as run_select apply to the names it uses."
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "connection": connection, "database": database,
                    "sql": { "type": "string" },
                },
                "required": ["connection", "database", "sql"],
            }),
            read_only: true,
        },
        ToolSpec {
            name: "propose_sql",
            description: "Propose SQL that changes data or structure on a shared database. \
                          Nothing runs now: the proposal waits in the PuriCat app, where the \
                          person reads it and decides whether PuriCat runs it. Returns the \
                          proposal's id at once; call proposal_status with it later to learn \
                          what became of it, and do not propose the same SQL again meanwhile. \
                          Give the complete, exact SQL, names qualified with the schema on \
                          PostgreSQL, and in \"reason\" one sentence on what it does. It runs \
                          on the database you name; it cannot switch to, create or drop a \
                          database."
                .into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "connection": connection, "database": database,
                    "sql": { "type": "string" },
                    "reason": { "type": "string" },
                },
                "required": ["connection", "database", "sql"],
            }),
            read_only: false,
        },
        ToolSpec {
            name: "proposal_status",
            description: "What became of a proposal made with propose_sql: waiting for the \
                          person, turned down, run (with what each statement did) or failed. \
                          Row counts and the server's messages are given only for a connection \
                          shared with its rows."
                .into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "id": { "type": "string", "description": "The id propose_sql returned." },
                },
                "required": ["id"],
            }),
            read_only: true,
        },
    ]
}

fn render_connections(shared: &[Shared]) -> String {
    if shared.is_empty() {
        return "No connection is shared yet. The person chooses what to share in the PuriCat \
                app: AI panel → Claude Code link."
            .into();
    }
    let mut out = format!(
        "{} connection{} shared from PuriCat. Name a connection exactly as written here.\n",
        shared.len(),
        if shared.len() == 1 { " is" } else { "s are" }
    );
    for connection in shared {
        let level = match (connection.effective_level(), connection.level) {
            (Level::Rows, _) => "structure and rows",
            (Level::Structure, Level::Rows) => {
                "structure only (rows of a Production connection are not shared)"
            }
            (Level::Structure, Level::Structure) => "structure only",
        };
        out.push_str(&format!(
            "- \"{}\": {}, {}, {level}",
            connection.name,
            engine_name(connection.engine),
            environment_name(connection.environment),
        ));
        if connection.engine == Engine::Sqlserver {
            out.push_str(", not usable from here yet (SQL Server)");
        } else if connection.session.is_some() {
            out.push_str(", open in PuriCat");
        } else {
            out.push_str(", not open: ask the person to open it in PuriCat");
        }
        if !matches!(connection.engine, Engine::Sqlite | Engine::Sqlserver) {
            if connection.databases.is_empty() {
                out.push_str(
                    "; no database shared yet: the person ticks the ones to share in PuriCat",
                );
            } else {
                out.push_str(&format!(
                    "; databases shared: {}",
                    connection.databases.join(", ")
                ));
            }
        }
        out.push('\n');
    }
    out
}

/// A database a call names must be one the person ticked, by its exact name. One that does
/// not exist gets the same answer, so the answer tells nothing about the server.
fn check_database(connection: &Shared, database: &str) -> Result<()> {
    if connection.engine == Engine::Sqlite || connection.databases.iter().any(|d| d == database) {
        return Ok(());
    }
    Err(Error::Invalid(format!(
        "Database \"{database}\" of \"{}\" is not shared. list_databases lists the shared ones; \
         the person can share more in PuriCat.",
        connection.name
    )))
}

/// The four databases every MySQL server has; never reachable unless ticked by name.
const MYSQL_SYSTEM_DATABASES: [&str; 4] =
    ["information_schema", "mysql", "performance_schema", "sys"];

/// A piece of a MySQL statement, as [`mysql_tokens`] reads it.
#[derive(Debug, PartialEq)]
enum MyToken {
    Word(String),
    /// A name in backticks, or in double quotes, which is a name under `ANSI_QUOTES`.
    Quoted(String),
    Dot,
    Other,
}

/// A MySQL statement read the way the server reads it, without its comments: bare words (a
/// digit or a non-ASCII letter can start one), quoted names, dots, and the rest. Strings are
/// one token each. Backslashes are refused before this is called, so none is read here.
fn mysql_tokens(sql: &str) -> Vec<MyToken> {
    let bytes = sql.as_bytes();
    let mut tokens = Vec::new();
    let mut i = 0;
    // A quoted name or string; a doubled quote stands for itself.
    let quoted = |i: &mut usize, quote: u8| -> String {
        let mut text = Vec::new();
        *i += 1;
        while *i < bytes.len() {
            if bytes[*i] == quote {
                if bytes.get(*i + 1) == Some(&quote) {
                    text.push(quote);
                    *i += 2;
                    continue;
                }
                break;
            }
            text.push(bytes[*i]);
            *i += 1;
        }
        *i += 1;
        String::from_utf8_lossy(&text).into_owned()
    };
    let in_word = |b: u8| b.is_ascii_alphanumeric() || b == b'_' || b == b'$' || b >= 0x80;
    while i < bytes.len() {
        let c = bytes[i];
        match c {
            b'`' | b'"' => tokens.push(MyToken::Quoted(quoted(&mut i, c))),
            b'\'' => {
                quoted(&mut i, c);
                tokens.push(MyToken::Other);
            }
            // As in `script`: a `--` comment needs a space or a control character after it.
            b'-' if bytes.get(i + 1) == Some(&b'-')
                && bytes
                    .get(i + 2)
                    .is_none_or(|b| b.is_ascii_whitespace() || b.is_ascii_control()) =>
            {
                while i < bytes.len() && bytes[i] != b'\n' {
                    i += 1;
                }
            }
            b'#' => {
                while i < bytes.len() && bytes[i] != b'\n' {
                    i += 1;
                }
            }
            b'/' if bytes.get(i + 1) == Some(&b'*') => {
                i += 2;
                while i < bytes.len() && !(bytes[i] == b'*' && bytes.get(i + 1) == Some(&b'/')) {
                    i += 1;
                }
                i += 2;
            }
            b'.' => {
                tokens.push(MyToken::Dot);
                i += 1;
            }
            _ if in_word(c) => {
                let start = i;
                while i < bytes.len() && in_word(bytes[i]) {
                    i += 1;
                }
                tokens.push(MyToken::Word(sql[start..i].to_string()));
            }
            // Every control byte separates, as a space does: a superset of what the server
            // skips (it counts a vertical tab as a space, which `is_ascii_whitespace` does
            // not), so a name and its dot are never kept apart by one.
            _ if c <= b' ' || c == 0x7f => i += 1,
            _ => {
                tokens.push(MyToken::Other);
                i += 1;
            }
        }
    }
    tokens
}

/// Whether a statement for `run_select` on MySQL stays in the shared databases, judged from
/// its text. A MySQL connection reaches every database its account may read, and a query
/// names another one by qualifying a name with it, so a name before a dot that is a database
/// the person did not share is refused. `server` is the server's list of databases, read at
/// the time of the call. This is a filter on the text: the server is not asked to confine it.
fn mysql_scope(sql: &str, shared: &[String], server: &[String]) -> std::result::Result<(), String> {
    let tokens = mysql_readable(sql)?;
    let word = |token: &MyToken, expected: &str| matches!(token, MyToken::Word(w) if w.eq_ignore_ascii_case(expected));
    // SHOW names a database without a dot; SHOW PROCESSLIST and EXPLAIN FOR CONNECTION show
    // the SQL of other sessions.
    let first = tokens
        .iter()
        .find(|t| matches!(t, MyToken::Word(_) | MyToken::Quoted(_)));
    let allowed = [
        "SELECT", "WITH", "TABLE", "VALUES", "EXPLAIN", "DESCRIBE", "DESC",
    ];
    if !first.is_some_and(|t| allowed.iter().any(|a| word(t, a))) {
        return Err(
            "Through the link, MySQL accepts SELECT, WITH, TABLE, VALUES and EXPLAIN \
                    only; list_tables and describe_table read the catalogue"
                .into(),
        );
    }
    if tokens
        .windows(2)
        .any(|pair| word(&pair[0], "FOR") && word(&pair[1], "CONNECTION"))
    {
        return Err("EXPLAIN FOR CONNECTION is not accepted here".into());
    }
    mysql_names(&tokens, shared, server)
}

/// The text of a MySQL statement as [`mysql_tokens`] reads it, or why it cannot be read
/// reliably enough to tell which databases it names.
fn mysql_readable(sql: &str) -> std::result::Result<Vec<MyToken>, String> {
    // With NO_BACKSLASH_ESCAPES the server would end a string where this reading does not.
    if sql.contains('\\') {
        return Err("A backslash is not accepted in SQL through the link on MySQL".into());
    }
    // The server runs what is inside these comments; this reading skips it.
    if sql.contains("/*!") || sql.contains("/*M!") {
        return Err("Version comments (/*! ... */) are not accepted here".into());
    }
    Ok(mysql_tokens(sql))
}

/// A name before a dot that is a database the person did not share is refused.
fn mysql_names(
    tokens: &[MyToken],
    shared: &[String],
    server: &[String],
) -> std::result::Result<(), String> {
    let not_shared: Vec<String> = server
        .iter()
        .map(String::as_str)
        .chain(MYSQL_SYSTEM_DATABASES)
        .filter(|name| !shared.iter().any(|s| s == name))
        .map(str::to_lowercase)
        .collect();
    for pair in tokens.windows(2) {
        if let [MyToken::Word(name) | MyToken::Quoted(name), MyToken::Dot] = pair {
            if not_shared.contains(&name.trim().to_lowercase()) {
                return Err(format!(
                    "The SQL names database \"{name}\", which is not shared. Only the shared \
                     databases can be reached; list_databases lists them."
                ));
            }
        }
    }
    Ok(())
}

/// What a proposal may not do through the link, judged from its text: leave the database it
/// names. It may not switch to another database, or create, change or drop one; on MySQL
/// it may not run SQL held in a string either (PREPARE and EXECUTE), which this reading
/// cannot see into, nor SHOW, which names a database without a dot. The names it qualifies
/// are checked by [`mysql_names`] on MySQL; on PostgreSQL a session is in one database.
fn proposal_scope(
    engine: Engine,
    statements: &[script::Statement],
) -> std::result::Result<(), String> {
    for statement in statements {
        let words = script::leading_words(engine, &statement.text, 2);
        let first = words.first().map(String::as_str).unwrap_or("");
        let second = words.get(1).map(String::as_str).unwrap_or("");
        let mysql = engine == Engine::Mysql;
        if matches!(first, "CREATE" | "ALTER" | "DROP")
            && (second == "DATABASE" || (mysql && second == "SCHEMA"))
        {
            return Err(
                "A proposal through the link cannot create, change or drop a database. The \
                 person can do that in PuriCat themselves."
                    .into(),
            );
        }
        if mysql && first == "USE" {
            return Err(
                "A proposal through the link runs on the database it names: it cannot switch to \
                 another one with USE"
                    .into(),
            );
        }
        if mysql && matches!(first, "PREPARE" | "EXECUTE" | "DEALLOCATE" | "SHOW") {
            return Err(format!(
                "{first} is not accepted in a proposal through the link on MySQL"
            ));
        }
    }
    Ok(())
}

/// The connection a call names. A name two shared connections have is refused rather than
/// guessed.
pub fn resolve<'a>(shared: &'a [Shared], arguments: &Value) -> Result<&'a Shared> {
    let name = text_arg(arguments, "connection").ok_or_else(|| {
        Error::Invalid(
            "Give the connection's name in \"connection\"; list_connections lists them".into(),
        )
    })?;
    let exact: Vec<&Shared> = shared.iter().filter(|c| c.name == name).collect();
    let matches = if exact.is_empty() {
        let lower = name.to_lowercase();
        shared
            .iter()
            .filter(|c| c.name.to_lowercase() == lower)
            .collect()
    } else {
        exact
    };
    match matches.as_slice() {
        [one] => Ok(one),
        [] => Err(Error::Invalid(format!(
            "No shared connection is named \"{name}\". list_connections lists the shared ones."
        ))),
        _ => Err(Error::Invalid(format!(
            "More than one shared connection is named \"{name}\". Ask the person to rename one \
             in PuriCat."
        ))),
    }
}

/// The shared databases that the server has. The others are not named.
async fn list_databases(connection: &Shared, session: &Session) -> Result<String> {
    let databases = session.list_databases().await?;
    if connection.engine == Engine::Sqlite {
        let names: Vec<&str> = databases.iter().map(|d| d.name.as_str()).collect();
        return Ok(format!("Databases: {}", names.join(", ")));
    }
    let shared: Vec<&str> = databases
        .iter()
        .map(|d| d.name.as_str())
        .filter(|name| connection.databases.iter().any(|s| s == name))
        .collect();
    Ok(if shared.is_empty() {
        format!(
            "No database of \"{}\" is shared yet. The person ticks the ones to share in PuriCat \
             (AI panel → Claude Code link).",
            connection.name
        )
    } else {
        format!("Shared databases: {}", shared.join(", "))
    })
}

async fn dispatch<W: Window>(
    shared: &[Shared],
    tool: &str,
    arguments: &Value,
    stop: Arc<AtomicBool>,
    window: &W,
) -> Result<ToolOutput> {
    if tool == "list_connections" {
        return Ok(ToolOutput {
            text: render_connections(shared),
            is_error: false,
        });
    }
    if tool == "proposal_status" {
        return proposal_status(shared, arguments, window);
    }
    // Only these reach a connection. Anything else does not exist here.
    if !matches!(
        tool,
        "list_databases"
            | "list_schemas"
            | "list_tables"
            | "describe_table"
            | "run_select"
            | "open_table"
            | "show_query"
            | "propose_sql"
    ) {
        return Err(Error::Invalid("That tool is not available".into()));
    }
    let connection = resolve(shared, arguments)?;
    if connection.engine == Engine::Sqlserver {
        return Err(Error::Unsupported(
            "SQL Server connections cannot be used from here yet".into(),
        ));
    }
    if tool == "run_select" && connection.effective_level() != Level::Rows {
        return Err(Error::Invalid(format!(
            "\"{}\" is shared for its structure only: its rows are not shared{}.",
            connection.name,
            if connection.environment == Environment::Production {
                " (rows of a Production connection never are)"
            } else {
                ". The person can change that in PuriCat"
            }
        )));
    }
    let session = connection.session.clone().ok_or_else(|| {
        Error::Invalid(format!(
            "\"{}\" is not open in PuriCat. Ask the person to open it there; this tool never \
             opens a connection by itself.",
            connection.name
        ))
    })?;
    if tool == "list_databases" {
        return Ok(ToolOutput {
            text: list_databases(connection, &session).await?,
            is_error: false,
        });
    }
    let database = text_arg(arguments, "database").ok_or_else(|| {
        Error::Invalid("Give the database's name in \"database\"; list_databases lists them".into())
    })?;
    check_database(connection, database)?;
    if tool == "propose_sql" {
        return propose(connection, &session, database, arguments, window).await;
    }
    let reads = matches!(tool, "run_select" | "show_query");
    if tool == "show_query" {
        // The text alone decides: refused before anything reaches the server.
        let sql = text_arg(arguments, "sql")
            .ok_or_else(|| Error::Invalid("Give the statement in \"sql\"".into()))?;
        if sql.chars().count() > MAX_SHOW_CHARS {
            return Err(Error::Invalid(format!(
                "That statement is longer than {MAX_SHOW_CHARS} characters"
            )));
        }
        script::single_read(connection.engine, sql).map_err(|why| {
            Error::Invalid(format!(
                "{why}. show_query shows reading statements only; propose_sql proposes a \
                 change for the person to approve in PuriCat."
            ))
        })?;
    }
    if reads && connection.engine == Engine::Mysql {
        let sql = text_arg(arguments, "sql").unwrap_or_default();
        let server = mysql_databases(session.as_ref()).await?;
        mysql_scope(sql, &connection.databases, &server).map_err(Error::Invalid)?;
    }
    match tool {
        "open_table" => return open_table(connection, &session, database, arguments, window).await,
        "show_query" => {
            return show_query(connection, &session, database, arguments, stop, window).await
        }
        _ => {}
    }
    if tool == "list_schemas" && !session.capabilities().schemas {
        return Err(Error::Invalid(format!(
            "{} has no schemas: the tables are directly in the database. Use list_tables.",
            engine_name(connection.engine)
        )));
    }
    // The tools of ADR 0017, bound to this database for this one call. Their events have
    // no conversation to go to here; the app records the call itself.
    let (events, _) = tokio::sync::mpsc::unbounded_channel();
    let tools = DbTools {
        session,
        database: database.to_string(),
        schema: text_arg(arguments, "schema").map(str::to_string),
        read_rows: connection.effective_level() == Level::Rows,
        stop,
        events,
    };
    Ok(tools.call(tool, arguments.clone()).await)
}

/// Where a call's database is, in words: `database shop on "Shop DB"`.
fn place(connection: &Shared, database: &str, schema: Option<&str>) -> String {
    match schema {
        Some(schema) => format!(
            "schema {schema} of database {database} on \"{}\"",
            connection.name
        ),
        None => format!("database {database} on \"{}\"", connection.name),
    }
}

/// `open_table`: the table must be in the catalogue; its kind comes from there.
async fn open_table<W: Window>(
    connection: &Shared,
    session: &Session,
    database: &str,
    arguments: &Value,
    window: &W,
) -> Result<ToolOutput> {
    let name = text_arg(arguments, "table")
        .ok_or_else(|| Error::Invalid("Give the table's name in \"table\"".into()))?;
    let schema = session.capabilities().schemas.then(|| {
        text_arg(arguments, "schema")
            .unwrap_or("public")
            .to_string()
    });
    let objects = session.list_objects(database, schema.as_deref()).await?;
    // Exactly the name, or else the one name that differs from it only in case.
    let object = objects
        .iter()
        .find(|o| o.name == name)
        .or_else(|| {
            let lower = name.to_lowercase();
            let mut close = objects.iter().filter(|o| o.name.to_lowercase() == lower);
            match (close.next(), close.next()) {
                (Some(one), None) => Some(one),
                _ => None,
            }
        })
        .ok_or_else(|| {
            Error::Invalid(format!(
                "There is no table or view \"{name}\" in {}. list_tables lists them.",
                place(connection, database, schema.as_deref())
            ))
        })?;
    let what = match object.kind {
        ObjectKind::Table => "table",
        ObjectKind::View => "view",
        ObjectKind::Matview => "materialized view",
    };
    let text = format!(
        "Opened the {what} \"{}\" of {} in a tab in PuriCat. The person sees its rows there; \
         none are returned here.",
        object.name,
        place(connection, database, schema.as_deref())
    );
    window
        .show(Show::Table {
            connection_id: connection.id.clone(),
            table: TableRef {
                database: database.to_string(),
                schema,
                name: object.name.clone(),
            },
            kind: object.kind,
        })
        .await
        .map_err(Error::Unsupported)?;
    Ok(ToolOutput {
        text,
        is_error: false,
    })
}

/// `show_query`: the text was checked by [`dispatch`]. It runs, read-only, only on a
/// connection whose rows are shared; the client learns the count, never a value.
async fn show_query<W: Window>(
    connection: &Shared,
    session: &Session,
    database: &str,
    arguments: &Value,
    stop: Arc<AtomicBool>,
    window: &W,
) -> Result<ToolOutput> {
    let sql = text_arg(arguments, "sql").unwrap_or_default().to_string();
    let rows = connection.effective_level() == Level::Rows;
    let ran = if rows {
        let started = Instant::now();
        let result = read_rows(session, database, &sql, SHOW_ROWS, &stop)
            .await
            .map_err(|e| e.to_string());
        Some(Ran {
            result,
            elapsed_ms: started.elapsed().as_millis() as u64,
        })
    } else {
        None
    };
    let mut is_error = false;
    let outcome = match &ran {
        Some(Ran {
            result: Ok((set, capped)),
            ..
        }) => format!(
            "ran it there, read-only: {}{}. The rows are shown to the person, not returned \
             here; use run_select to read rows yourself.",
            match set.rows.len() {
                1 => "1 row".to_string(),
                n => format!("{n} rows"),
            },
            if *capped {
                format!(" (the first {SHOW_ROWS}; more exist)")
            } else {
                String::new()
            }
        ),
        Some(Ran {
            result: Err(why), ..
        }) => {
            is_error = true;
            format!("it failed there: {why}")
        }
        None => format!(
            "did not run it: \"{}\" is shared for its structure only{}. The person can run it \
             there.",
            connection.name,
            if connection.environment == Environment::Production {
                " (rows of a Production connection never are)"
            } else {
                ""
            }
        ),
    };
    let title = window
        .show(Show::Query {
            connection_id: connection.id.clone(),
            database: database.to_string(),
            sql,
            ran,
        })
        .await
        .map_err(Error::Unsupported)?;
    Ok(ToolOutput {
        text: format!(
            "Opened the query in a new tab in PuriCat (\"{title}\") for {}, and {outcome}",
            place(connection, database, None)
        ),
        is_error,
    })
}

/// The databases of a MySQL server, read at the time of the call: a database created since
/// the person ticked theirs is not shared either.
async fn mysql_databases(session: &Session) -> Result<Vec<String>> {
    Ok(session
        .list_databases()
        .await
        .map_err(|e| {
            Error::Unsupported(format!(
                "The SQL could not be checked, because the list of databases could not be \
                 read: {e}"
            ))
        })?
        .into_iter()
        .map(|d| d.name)
        .collect())
}

/// `propose_sql`: the text is checked here; the app keeps it for the person, who decides.
async fn propose<W: Window>(
    connection: &Shared,
    session: &Session,
    database: &str,
    arguments: &Value,
    window: &W,
) -> Result<ToolOutput> {
    if connection.read_only {
        return Err(Error::Invalid(format!(
            "\"{}\" is read-only in PuriCat: it takes no changes. The person can change that in \
             the connection's settings.",
            connection.name
        )));
    }
    let sql = text_arg(arguments, "sql")
        .ok_or_else(|| Error::Invalid("Give the SQL in \"sql\"".into()))?;
    if sql.chars().count() > MAX_PROPOSAL_CHARS {
        return Err(Error::Invalid(format!(
            "That SQL is longer than {MAX_PROPOSAL_CHARS} characters"
        )));
    }
    let statements = script::split(connection.engine, sql);
    if statements.is_empty() {
        return Err(Error::Invalid("There is no statement in that SQL".into()));
    }
    proposal_scope(connection.engine, &statements).map_err(Error::Invalid)?;
    if connection.engine == Engine::Mysql {
        let tokens = mysql_readable(sql).map_err(Error::Invalid)?;
        let server = mysql_databases(session).await?;
        mysql_names(&tokens, &connection.databases, &server).map_err(Error::Invalid)?;
    }
    let count = statements.len();
    let id = window
        .propose(NewProposal {
            connection_id: connection.id.clone(),
            connection: connection.name.clone(),
            database: database.to_string(),
            sql: sql.to_string(),
            reason: text_arg(arguments, "reason").map(|reason| cut(reason, 500)),
            statements,
        })
        .await
        .map_err(Error::Unsupported)?;
    Ok(ToolOutput {
        text: format!(
            "Proposal {id} ({count} statement{}) for {} is waiting for the person in PuriCat. \
             It has NOT run: PuriCat runs it only if the person approves it there. Do not \
             assume an outcome and do not propose it again; call proposal_status with id \
             \"{id}\" to learn what became of it.",
            if count == 1 { "" } else { "s" },
            place(connection, database, None)
        ),
        is_error: false,
    })
}

/// `proposal_status`: what the app keeps of a proposal. Counts and messages only for a
/// connection whose rows are shared now.
fn proposal_status<W: Window>(
    shared: &[Shared],
    arguments: &Value,
    window: &W,
) -> Result<ToolOutput> {
    let id = text_arg(arguments, "id")
        .ok_or_else(|| Error::Invalid("Give the id propose_sql returned in \"id\"".into()))?;
    let proposal = window.proposal(id).ok_or_else(|| {
        Error::Invalid(format!(
            "PuriCat does not know a proposal \"{}\". It keeps proposals only while it runs \
             (the last {MAX_PROPOSALS_KEPT}); if it was restarted, whether the proposal ran is \
             not known here. Ask the person.",
            cut(id, 100)
        ))
    })?;
    let rows = shared
        .iter()
        .find(|c| c.id == proposal.connection_id)
        .is_some_and(|c| c.effective_level() == Level::Rows);
    Ok(ToolOutput {
        text: status_text(&proposal, rows),
        is_error: false,
    })
}

/// Do what a call asks, on what is shared. Every check is made here, at the time of the call.
/// `stop` cancels a running query. `window` shows what `open_table` and `show_query` ask for.
pub async fn run_tool<W: Window>(
    shared: &[Shared],
    tool: &str,
    arguments: &Value,
    stop: Arc<AtomicBool>,
    window: &W,
) -> ToolOutput {
    match dispatch(shared, tool, arguments, stop, window).await {
        Ok(output) => output,
        Err(e) => ToolOutput {
            text: e.to_string(),
            is_error: true,
        },
    }
}

/// The socket inside a data folder.
pub fn socket_in(data_dir: &Path) -> PathBuf {
    data_dir.join("link").join("mcp.sock")
}

/// Where the installed app keeps its socket, which `--mcp` uses unless told another path.
/// The same folder as Tauri's `app_data_dir`.
pub fn default_socket() -> Option<PathBuf> {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    #[cfg(target_os = "macos")]
    let data = home.map(|home| home.join("Library").join("Application Support"));
    #[cfg(not(target_os = "macos"))]
    let data = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|dir| dir.is_absolute())
        .or_else(|| home.map(|home| home.join(".local").join("share")));
    data.map(|dir| socket_in(&dir.join(APP_IDENTIFIER)))
}

/// What stands behind the socket: the app.
pub trait Handler: Send + Sync + 'static {
    fn handle(&self, request: Request) -> impl Future<Output = Reply> + Send;
}

/// The app's end of the link. Dropping it closes the socket, ends every call in progress
/// (a running query is cancelled) and removes the socket file.
#[cfg(unix)]
pub struct Listener {
    socket: PathBuf,
    accept: tokio::task::JoinHandle<()>,
}

#[cfg(unix)]
impl Listener {
    pub fn open<H: Handler>(socket: &Path, handler: Arc<H>) -> Result<Listener> {
        use std::os::unix::fs::PermissionsExt;
        if socket.as_os_str().len() > MAX_SOCKET_PATH {
            return Err(Error::Unsupported(format!(
                "The link's socket would be at {}, which is longer than macOS allows ({} bytes)",
                socket.display(),
                MAX_SOCKET_PATH + 1
            )));
        }
        let dir = socket
            .parent()
            .ok_or_else(|| Error::Invalid("The socket needs a folder".into()))?;
        std::fs::create_dir_all(dir)?;
        // Only this user may enter the folder, and so reach the socket.
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
        if socket.exists() {
            // Left by a crash, or another PuriCat is using it.
            if std::os::unix::net::UnixStream::connect(socket).is_ok() {
                return Err(Error::Conflict(
                    "Another copy of PuriCat is already using the Claude Code link".into(),
                ));
            }
            std::fs::remove_file(socket)?;
        }
        let listener = tokio::net::UnixListener::bind(socket)?;
        let permits = Arc::new(tokio::sync::Semaphore::new(MAX_CONCURRENT_CALLS));
        let accept = tokio::spawn(async move {
            // Aborting this task drops the set, which ends every call with it.
            let mut calls = tokio::task::JoinSet::new();
            while let Ok((stream, _)) = listener.accept().await {
                // Finished calls are collected so the set does not grow.
                while calls.try_join_next().is_some() {}
                calls.spawn(answer(stream, handler.clone(), permits.clone()));
            }
        });
        Ok(Listener {
            socket: socket.to_path_buf(),
            accept,
        })
    }

    pub fn socket(&self) -> &Path {
        &self.socket
    }
}

#[cfg(unix)]
impl Drop for Listener {
    fn drop(&mut self) {
        self.accept.abort();
        let _ = std::fs::remove_file(&self.socket);
    }
}

/// One call: a request line in, a reply line out. If the caller goes away first, the work
/// is dropped, and a running query with it.
#[cfg(unix)]
async fn answer<H: Handler>(
    stream: tokio::net::UnixStream,
    handler: Arc<H>,
    permits: Arc<tokio::sync::Semaphore>,
) {
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
    let (reader, mut writer) = stream.into_split();
    let mut reader = BufReader::new(reader);
    let mut line = Vec::new();
    let read = tokio::time::timeout(
        REQUEST_TIMEOUT,
        (&mut reader)
            .take(MAX_REQUEST_BYTES + 1)
            .read_until(b'\n', &mut line),
    )
    .await;
    if !matches!(read, Ok(Ok(n)) if n > 0 && n as u64 <= MAX_REQUEST_BYTES) {
        return;
    }
    let reply = match serde_json::from_slice::<Request>(&line) {
        Ok(request) => {
            let Ok(_permit) = permits.acquire_owned().await else {
                return;
            };
            let call = handler.handle(request);
            tokio::pin!(call);
            let mut more = [0u8; 1];
            tokio::select! {
                reply = &mut call => reply,
                // One request per connection: anything else, the end included, means the
                // caller is gone.
                _ = reader.read(&mut more) => return,
            }
        }
        Err(_) => Reply {
            text: "PuriCat could not read that request".into(),
            is_error: true,
        },
    };
    let mut out = serde_json::to_vec(&reply).unwrap_or_default();
    out.push(b'\n');
    let _ = writer.write_all(&out).await;
    let _ = writer.shutdown().await;
}

/// The `--mcp` side: the fixed list of tools, and each call forwarded to the app.
#[cfg(unix)]
struct Bridge {
    socket: PathBuf,
    folder: String,
    client: std::sync::Mutex<String>,
}

#[cfg(unix)]
impl Bridge {
    async fn forward(&self, request: &Request) -> std::io::Result<Reply> {
        use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
        let stream = tokio::net::UnixStream::connect(&self.socket).await?;
        let (reader, mut writer) = stream.into_split();
        let mut out = serde_json::to_vec(request)?;
        out.push(b'\n');
        writer.write_all(&out).await?;
        let mut line = Vec::new();
        let read = tokio::time::timeout(
            REPLY_TIMEOUT,
            BufReader::new(reader)
                .take(32 << 20)
                .read_until(b'\n', &mut line),
        )
        .await
        .map_err(|_| std::io::Error::from(std::io::ErrorKind::TimedOut))??;
        if read == 0 {
            return Err(std::io::ErrorKind::UnexpectedEof.into());
        }
        serde_json::from_slice(&line).map_err(std::io::Error::other)
    }
}

#[cfg(unix)]
impl ToolHost for Bridge {
    fn tools(&self) -> Vec<ToolSpec> {
        tools()
    }

    fn introduced(&self, client_info: &Value) {
        let name = client_info["name"].as_str().unwrap_or("unknown client");
        let client = match client_info["version"].as_str() {
            Some(version) => format!("{name} {version}"),
            None => name.to_string(),
        };
        *self.client.lock().unwrap() = cut(&client, MAX_CLIENT_CHARS);
    }

    async fn call(&self, name: &str, arguments: Value) -> ToolOutput {
        let request = Request {
            client: self.client.lock().unwrap().clone(),
            folder: self.folder.clone(),
            tool: name.to_string(),
            arguments,
        };
        match self.forward(&request).await {
            Ok(reply) => ToolOutput {
                text: reply.text,
                is_error: reply.is_error,
            },
            Err(e) if e.kind() == std::io::ErrorKind::TimedOut => ToolOutput {
                text: "PuriCat did not answer in time.".into(),
                is_error: true,
            },
            Err(_) => ToolOutput {
                text: "PuriCat is not open, or its Claude Code link is off. Ask the person to \
                       open PuriCat and turn the link on (AI panel → Claude Code link), then \
                       try again."
                    .into(),
                is_error: true,
            },
        }
    }
}

/// Serve MCP on this process's stdin and stdout, forwarding tool calls to the app at
/// `socket`. Returns when the client closes stdin.
#[cfg(unix)]
pub async fn serve_bridge<R, W>(reader: R, writer: W, socket: PathBuf, folder: String)
where
    R: tokio::io::AsyncRead + Unpin,
    W: tokio::io::AsyncWrite + Unpin,
{
    let bridge = Bridge {
        socket,
        folder: cut(&folder, MAX_FOLDER_CHARS),
        client: std::sync::Mutex::new("unknown client".into()),
    };
    let _ = crate::mcp::serve(reader, writer, &bridge).await;
}

/// `puricat --mcp [socket]`.
#[cfg(unix)]
pub fn run_bridge(socket: Option<PathBuf>) -> std::io::Result<()> {
    let socket = socket
        .or_else(default_socket)
        .ok_or_else(|| std::io::Error::other("cannot tell where PuriCat's data folder is"))?;
    let folder = std::env::current_dir()
        .map(|dir| dir.to_string_lossy().into_owned())
        .unwrap_or_default();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(serve_bridge(
        tokio::io::stdin(),
        tokio::io::stdout(),
        socket,
        folder,
    ));
    // Nothing is left to wait for; a stdin read still pending must not hold the process.
    runtime.shutdown_background();
    Ok(())
}

#[cfg(not(unix))]
pub fn run_bridge(_socket: Option<PathBuf>) -> std::io::Result<()> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "the Claude Code link is not available on this platform yet",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::ConnectionProfile;

    fn shared(name: &str, engine: Engine, environment: Environment, level: Level) -> Shared {
        Shared {
            id: name.to_lowercase(),
            name: name.into(),
            engine,
            environment,
            databases: Vec::new(),
            level,
            read_only: false,
            session: None,
        }
    }

    async fn call(shared: &[Shared], tool: &str, arguments: Value) -> ToolOutput {
        run_tool(
            shared,
            tool,
            &arguments,
            Arc::new(AtomicBool::new(false)),
            &NoWindow,
        )
        .await
    }

    /// A SQLite file with one table, and a session on it.
    async fn sqlite() -> (PathBuf, Arc<Session>) {
        use sqlx::{ConnectOptions, Executor};
        let path = std::env::temp_dir().join(format!(
            "puricat-link-{}.db",
            &uuid::Uuid::new_v4().simple().to_string()[..12]
        ));
        let mut db = sqlx::sqlite::SqliteConnectOptions::new()
            .filename(&path)
            .create_if_missing(true)
            .connect()
            .await
            .unwrap();
        db.execute(
            "CREATE TABLE orders (id INTEGER PRIMARY KEY, buyer TEXT NOT NULL, total REAL);
             INSERT INTO orders VALUES (1, 'สมชาย', 1250.0), (2, 'Ann', 80.5);",
        )
        .await
        .unwrap();
        drop(db);
        let profile: ConnectionProfile = serde_json::from_value(json!({
            "name": "shop", "engine": "sqlite", "file": path.to_string_lossy(),
        }))
        .unwrap();
        let session = Session::connect(&profile.normalized().unwrap(), None)
            .await
            .unwrap();
        (path, Arc::new(session))
    }

    #[test]
    fn production_is_never_shared_with_rows() {
        assert_eq!(cap(Level::Rows, Environment::Production), Level::Structure);
        assert_eq!(cap(Level::Rows, Environment::Staging), Level::Rows);
        assert_eq!(
            cap(Level::Structure, Environment::Development),
            Level::Structure
        );
    }

    #[test]
    fn the_tool_list_is_fixed() {
        let names: Vec<&str> = tools().iter().map(|t| t.name).collect();
        assert_eq!(
            names,
            [
                "list_connections",
                "list_databases",
                "list_schemas",
                "list_tables",
                "describe_table",
                "run_select",
                "open_table",
                "show_query",
                "propose_sql",
                "proposal_status"
            ]
        );
        // Only the proposal is not marked as reading, though it runs nothing by itself.
        assert!(tools()
            .iter()
            .all(|t| t.read_only == (t.name != "propose_sql")));
    }

    #[test]
    fn the_default_socket_is_in_the_apps_data_folder() {
        let socket = default_socket().unwrap();
        assert!(
            socket.ends_with("com.purivaro.puricat/link/mcp.sock"),
            "{socket:?}"
        );
        #[cfg(target_os = "macos")]
        assert!(socket
            .to_string_lossy()
            .contains("/Library/Application Support/"));
    }

    #[tokio::test]
    async fn connections_are_listed_without_hosts() {
        let text = call(&[], "list_connections", json!({})).await.text;
        assert!(text.starts_with("No connection is shared yet"), "{text}");

        let (path, session) = sqlite().await;
        let mut open = shared(
            "Shop",
            Engine::Sqlite,
            Environment::Development,
            Level::Rows,
        );
        open.session = Some(session.clone());
        let list = [
            open,
            shared(
                "Live",
                Engine::Postgres,
                Environment::Production,
                Level::Rows,
            ),
            shared(
                "Old",
                Engine::Sqlserver,
                Environment::Staging,
                Level::Structure,
            ),
        ];
        let text = call(&list, "list_connections", json!({})).await.text;
        assert!(
            text.contains("\"Shop\": SQLite, Development, structure and rows, open in PuriCat\n"),
            "{text}"
        );
        assert!(text.contains("\"Live\": PostgreSQL, Production, structure only (rows of a Production connection are not shared), not open: ask the person to open it in PuriCat; no database shared yet"), "{text}");
        assert!(
            text.contains("\"Old\": SQL Server, Staging, structure only, not usable from here yet"),
            "{text}"
        );
        session.close().await;
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn only_ticked_databases_are_reachable() {
        let mut mysql = shared("Shop", Engine::Mysql, Environment::Development, Level::Rows);
        mysql.databases = vec!["shop".into()];
        assert!(check_database(&mysql, "shop").is_ok());
        // A near miss, another database and one that does not exist get the same answer.
        for name in ["Shop", "payroll", "nothing_like_it"] {
            let why = check_database(&mysql, name).unwrap_err().to_string();
            assert!(
                why.contains(&format!("Database \"{name}\" of \"Shop\" is not shared")),
                "{why}"
            );
        }
        let nothing = shared("New", Engine::Postgres, Environment::Staging, Level::Rows);
        assert!(check_database(&nothing, "postgres").is_err());
        // A SQLite file is one database and goes with its connection.
        let file = shared(
            "File",
            Engine::Sqlite,
            Environment::Development,
            Level::Rows,
        );
        assert!(check_database(&file, "main").is_ok());
    }

    #[test]
    fn mysql_queries_stay_in_the_shared_databases() {
        let shared = vec!["shop".to_string()];
        let server: Vec<String> = ["shop", "payroll", "My Db", "2024db", "ฐานลับ"]
            .map(String::from)
            .to_vec();
        let ok = |sql: &str| assert_eq!(mysql_scope(sql, &shared, &server), Ok(()), "{sql}");
        let refused = |sql: &str, part: &str| {
            let why = mysql_scope(sql, &shared, &server).expect_err(sql);
            assert!(why.contains(part), "{sql}: {why}");
        };
        ok("SELECT id, total FROM orders o WHERE o.total > 5");
        ok("SELECT * FROM shop.orders");
        ok("select * from `shop`.`orders`");
        ok("WITH t AS (SELECT 1 AS x) SELECT t.x FROM t");
        ok("(SELECT 1) UNION (SELECT 2)");
        ok("EXPLAIN SELECT * FROM orders");
        ok("DESCRIBE orders");
        ok("TABLE orders");
        ok("SELECT 1.5, o.id FROM orders o");
        // Strings and comments are not names.
        ok("SELECT 'payroll.salaries', \"note\" FROM orders -- payroll.x\n");
        ok("SELECT 1 /* payroll.salaries */ FROM orders");

        let other = "which is not shared";
        for sql in [
            "SELECT * FROM payroll.salaries",
            "SELECT * FROM PAYROLL.salaries",
            "SELECT * FROM `payroll`.salaries",
            "SELECT * FROM \"payroll\".\"salaries\"",
            "SELECT * FROM payroll . salaries",
            "SELECT * FROM payroll/* c */.salaries",
            "SELECT * FROM payroll -- c\n.salaries",
            "SELECT * FROM payroll # c\n.salaries",
            // MySQL counts a vertical tab as a space; Rust's `is_ascii_whitespace` does not.
            "SELECT * FROM payroll\u{0B}.salaries",
            "SELECT * FROM payroll.\u{0B}salaries",
            "SELECT * FROM ` payroll `.salaries",
            "SELECT (SELECT max(pay) FROM payroll.salaries) FROM orders",
            "SELECT * FROM orders WHERE id IN (SELECT id FROM payroll.s)",
            "SELECT * FROM orders JOIN payroll.s USING (id)",
            "WITH x AS (SELECT * FROM payroll.s) SELECT * FROM x",
            "SELECT payroll.f(1)",
            "TABLE payroll.salaries",
            "EXPLAIN SELECT * FROM payroll.s",
            "DESCRIBE payroll.s",
            "SELECT * FROM `My Db`.t",
            "SELECT * FROM `my db`.t",
            "SELECT * FROM 2024db.t",
            "SELECT * FROM ฐานลับ.t",
            "SELECT table_name FROM information_schema.tables",
            "SELECT * FROM mysql.user",
            "SELECT * FROM performance_schema.threads",
            "SELECT * FROM sys.processlist",
        ] {
            refused(sql, other);
        }
        let statements = "accepts SELECT, WITH, TABLE, VALUES and EXPLAIN";
        refused("SHOW DATABASES", statements);
        refused("SHOW TABLES FROM payroll", statements);
        refused("/* SELECT */ SHOW PROCESSLIST", statements);
        refused("-- SELECT\nSHOW DATABASES", statements);
        refused("`SELECT` 1", statements);
        refused("EXPLAIN FOR CONNECTION 7", "FOR CONNECTION");
        refused("EXPLAIN FOR /* x */ CONNECTION 7", "FOR CONNECTION");
        refused("EXPLAIN FOR\u{0B}CONNECTION 7", "FOR CONNECTION");
        // Under NO_BACKSLASH_ESCAPES the string would end at the backslash.
        refused(
            "SELECT * FROM orders WHERE note = 'a\\' OR (SELECT 1 FROM payroll.s) OR '",
            "backslash",
        );
        refused(
            "SELECT 1 /*! , (SELECT 1 FROM payroll.s) */",
            "Version comments",
        );
    }

    #[tokio::test]
    async fn what_is_not_shared_or_not_allowed_is_refused() {
        let list = [
            shared(
                "Live",
                Engine::Postgres,
                Environment::Production,
                Level::Rows,
            ),
            shared("Twin", Engine::Mysql, Environment::Development, Level::Rows),
            shared("twin", Engine::Mysql, Environment::Development, Level::Rows),
            shared("Twin", Engine::Mysql, Environment::Staging, Level::Rows),
            shared("Old", Engine::Sqlserver, Environment::Staging, Level::Rows),
            shared(
                "Closed",
                Engine::Mysql,
                Environment::Development,
                Level::Structure,
            ),
        ];
        let refused = |output: ToolOutput, part: &str| {
            assert!(output.is_error, "{}", output.text);
            assert!(output.text.contains(part), "{}", output.text);
        };
        // A proposal needs what any tool needs: a shared connection, open in PuriCat.
        refused(
            call(&list, "drop_everything", json!({ "connection": "Closed" })).await,
            "That tool is not available",
        );
        refused(
            call(
                &list,
                "propose_sql",
                json!({ "connection": "Closed", "database": "x", "sql": "DROP TABLE t" }),
            )
            .await,
            "\"Closed\" is not open in PuriCat",
        );
        refused(
            call(
                &list,
                "propose_sql",
                json!({ "connection": "Old", "database": "x", "sql": "DELETE FROM t" }),
            )
            .await,
            "SQL Server connections cannot be used",
        );
        refused(
            call(
                &list,
                "propose_sql",
                json!({ "connection": "Nobody", "database": "x", "sql": "DELETE FROM t" }),
            )
            .await,
            "No shared connection is named \"Nobody\"",
        );
        refused(
            call(&list, "proposal_status", json!({})).await,
            "Give the id",
        );
        refused(
            call(&list, "proposal_status", json!({ "id": "nope" })).await,
            "PuriCat does not know a proposal \"nope\"",
        );
        refused(
            call(&list, "list_tables", json!({})).await,
            "Give the connection's name",
        );
        refused(
            call(&list, "list_tables", json!({ "connection": "Nobody" })).await,
            "No shared connection is named \"Nobody\"",
        );
        refused(
            call(&list, "list_tables", json!({ "connection": "Twin" })).await,
            "More than one shared connection",
        );
        refused(
            call(&list, "list_databases", json!({ "connection": "old" })).await,
            "SQL Server connections cannot be used",
        );
        // The stored choice was rows; the label now says Production: structure only.
        refused(
            call(
                &list,
                "run_select",
                json!({ "connection": "Live", "database": "x", "sql": "SELECT 1" }),
            )
            .await,
            "rows of a Production connection never are",
        );
        refused(
            call(
                &list,
                "run_select",
                json!({ "connection": "Closed", "database": "x", "sql": "SELECT 1" }),
            )
            .await,
            "The person can change that in PuriCat",
        );
        refused(
            call(&list, "list_databases", json!({ "connection": "closed" })).await,
            "\"Closed\" is not open in PuriCat",
        );
    }

    #[tokio::test]
    async fn reads_through_the_session_puricat_holds() {
        let (path, session) = sqlite().await;
        let mut shop = shared(
            "Shop",
            Engine::Sqlite,
            Environment::Development,
            Level::Structure,
        );
        shop.session = Some(session.clone());
        let list = [shop];

        let output = call(&list, "list_databases", json!({ "connection": "Shop" })).await;
        assert_eq!(output.text, "Databases: main");
        let output = call(
            &list,
            "list_tables",
            json!({ "connection": "Shop", "database": "main" }),
        )
        .await;
        assert!(output.text.contains("orders (table)"), "{}", output.text);
        let output = call(
            &list,
            "describe_table",
            json!({ "connection": "Shop", "database": "main", "table": "orders" }),
        )
        .await;
        assert!(
            output.text.contains("buyer TEXT NOT NULL"),
            "{}",
            output.text
        );
        let output = call(
            &list,
            "list_schemas",
            json!({ "connection": "Shop", "database": "main" }),
        )
        .await;
        assert!(
            output.is_error && output.text.contains("SQLite has no schemas"),
            "{}",
            output.text
        );
        let output = call(&list, "list_tables", json!({ "connection": "Shop" })).await;
        assert!(
            output.is_error && output.text.contains("\"database\""),
            "{}",
            output.text
        );

        // Rows only when they are shared.
        let select = json!({ "connection": "Shop", "database": "main", "sql": "SELECT buyer FROM orders ORDER BY id" });
        assert!(call(&list, "run_select", select.clone()).await.is_error);
        let mut shop = shared(
            "Shop",
            Engine::Sqlite,
            Environment::Development,
            Level::Rows,
        );
        shop.session = Some(session.clone());
        let list = [shop];
        let output = call(&list, "run_select", select).await;
        assert!(!output.is_error, "{}", output.text);
        assert!(
            output.text.contains("buyer\nสมชาย\nAnn\n"),
            "{}",
            output.text
        );
        // The reading guard of ADR 0017 is the same one.
        let output = call(
            &list,
            "run_select",
            json!({ "connection": "Shop", "database": "main", "sql": "DELETE FROM orders" }),
        )
        .await;
        assert!(output.is_error, "{}", output.text);
        let count = call(
            &list,
            "run_select",
            json!({ "connection": "Shop", "database": "main", "sql": "SELECT count(*) AS n FROM orders" }),
        )
        .await;
        assert!(count.text.contains("n\n2\n"), "{}", count.text);

        session.close().await;
        let _ = std::fs::remove_file(path);
    }

    /// A window that keeps what is proposed, as the app does, and shows nothing.
    #[derive(Default)]
    struct Keeper {
        kept: std::sync::Mutex<VecDeque<LinkProposal>>,
    }

    impl Window for Keeper {
        async fn show(&self, _show: Show) -> std::result::Result<String, String> {
            Err("not here".into())
        }

        async fn propose(&self, proposal: NewProposal) -> std::result::Result<String, String> {
            let id = format!("p{}", self.kept.lock().unwrap().len() + 1);
            let kept = LinkProposal::new(id.clone(), 0, "test".into(), "/work".into(), proposal);
            keep_proposal(&mut self.kept.lock().unwrap(), kept);
            Ok(id)
        }

        fn proposal(&self, id: &str) -> Option<LinkProposal> {
            self.kept
                .lock()
                .unwrap()
                .iter()
                .find(|p| p.id == id)
                .cloned()
        }
    }

    #[test]
    fn proposals_stay_in_the_database_they_name() {
        let scope = |engine: Engine, sql: &str| proposal_scope(engine, &script::split(engine, sql));
        for sql in [
            "UPDATE orders SET total = 0 WHERE id = 7",
            "INSERT INTO orders (id) VALUES (3); DELETE FROM orders WHERE id = 4",
            "CREATE TABLE notes (id INT PRIMARY KEY)",
            "ALTER TABLE orders ADD COLUMN note TEXT",
            "DROP TABLE old_orders",
            "SELECT DATABASE()",
            "UPDATE `schema` SET `database` = 1",
        ] {
            assert_eq!(scope(Engine::Mysql, sql), Ok(()), "{sql}");
        }
        for sql in [
            "USE payroll",
            "use payroll; DELETE FROM salaries",
            "/* x */ USE payroll",
            "CREATE DATABASE spare",
            "DROP DATABASE payroll",
            "drop schema payroll",
            "ALTER DATABASE shop CHARACTER SET utf8mb4",
            "UPDATE orders SET total = 0 WHERE id = 1; DROP DATABASE IF EXISTS payroll",
            "PREPARE s FROM 'DELETE FROM payroll.salaries'",
            "EXECUTE s",
            "SHOW TABLES FROM payroll",
        ] {
            assert!(scope(Engine::Mysql, sql).is_err(), "{sql}");
        }
        // On PostgreSQL a schema is inside the database; a database is not.
        assert_eq!(scope(Engine::Postgres, "CREATE SCHEMA audit"), Ok(()));
        assert_eq!(
            scope(
                Engine::Postgres,
                "UPDATE shop.orders SET total = 0 WHERE id = 1"
            ),
            Ok(())
        );
        for sql in [
            "DROP DATABASE payroll",
            "CREATE DATABASE spare",
            "ALTER DATABASE payroll OWNER TO me",
        ] {
            assert!(scope(Engine::Postgres, sql).is_err(), "{sql}");
        }

        // MySQL: a name qualified with a database that is not ticked.
        let shared = vec!["shop".to_string()];
        let server: Vec<String> = ["shop", "payroll"].map(String::from).to_vec();
        let names = |sql: &str| {
            mysql_readable(sql).and_then(|tokens| mysql_names(&tokens, &shared, &server))
        };
        assert_eq!(
            names("UPDATE shop.orders SET total = 0 WHERE id = 1"),
            Ok(())
        );
        assert_eq!(names("UPDATE orders SET note = 'payroll.x'"), Ok(()));
        for sql in [
            "UPDATE payroll.salaries SET pay = 0",
            "INSERT INTO orders SELECT * FROM payroll.salaries",
            "RENAME TABLE orders TO payroll.orders",
            "GRANT ALL ON payroll.* TO 'x'@'%'",
            "DELETE FROM mysql.user",
            "UPDATE orders SET note = 'a\\' WHERE 1",
            "UPDATE orders SET total = 1 /*! , payroll.x */",
        ] {
            assert!(names(sql).is_err(), "{sql}");
        }
    }

    #[tokio::test]
    async fn a_proposal_waits_for_the_person() {
        let (path, session) = sqlite().await;
        let mut shop = shared(
            "Shop",
            Engine::Sqlite,
            Environment::Production,
            Level::Structure,
        );
        shop.session = Some(session.clone());
        let mut locked = shared(
            "Locked",
            Engine::Sqlite,
            Environment::Development,
            Level::Rows,
        );
        locked.session = Some(session.clone());
        locked.read_only = true;
        let list = [shop, locked];
        let window = Keeper::default();
        let call = |tool: &'static str, arguments: Value| {
            let list = &list;
            let window = &window;
            async move {
                run_tool(
                    list,
                    tool,
                    &arguments,
                    Arc::new(AtomicBool::new(false)),
                    window,
                )
                .await
            }
        };

        // Structure is enough, on a Production connection too: nothing runs until approved.
        let output = call(
            "propose_sql",
            json!({
                "connection": "Shop", "database": "main",
                "sql": "UPDATE orders SET total = 0 WHERE id = 2; DELETE FROM orders WHERE id = 1",
                "reason": "Clear the test order",
            }),
        )
        .await;
        assert!(!output.is_error, "{}", output.text);
        assert!(
            output.text.starts_with("Proposal p1 (2 statements) for database main on \"Shop\" is waiting for the person in PuriCat. It has NOT run"),
            "{}",
            output.text
        );
        let kept = window.proposal("p1").unwrap();
        assert_eq!(kept.state, ProposalState::Pending);
        assert_eq!(kept.statements.len(), 2);
        assert_eq!(kept.reason.as_deref(), Some("Clear the test order"));
        assert_eq!(kept.connection_id, "shop");
        let status = call("proposal_status", json!({ "id": "p1" })).await;
        assert!(!status.is_error);
        assert_eq!(
            status.text,
            "Proposal p1 on database main of \"Shop\": waiting for the person to review it in \
             PuriCat. Nothing has run."
        );
        // Nothing ran.
        let count = run_tool(
            &[{
                let mut s = shared("Shop", Engine::Sqlite, Environment::Development, Level::Rows);
                s.session = Some(session.clone());
                s
            }],
            "run_select",
            &json!({ "connection": "Shop", "database": "main", "sql": "SELECT count(*) AS n FROM orders WHERE total > 0" }),
            Arc::new(AtomicBool::new(false)),
            &NoWindow,
        )
        .await;
        assert!(count.text.contains("n\n2\n"), "{}", count.text);

        let refused = |output: ToolOutput, part: &str| {
            assert!(output.is_error, "{}", output.text);
            assert!(output.text.contains(part), "{}", output.text);
        };
        refused(
            call(
                "propose_sql",
                json!({ "connection": "Locked", "database": "main", "sql": "DELETE FROM orders" }),
            )
            .await,
            "\"Locked\" is read-only in PuriCat",
        );
        refused(
            call(
                "propose_sql",
                json!({ "connection": "Shop", "database": "main" }),
            )
            .await,
            "Give the SQL",
        );
        refused(
            call(
                "propose_sql",
                json!({ "connection": "Shop", "database": "main", "sql": "-- nothing\n" }),
            )
            .await,
            "There is no statement",
        );
        refused(
            call(
                "propose_sql",
                json!({ "connection": "Shop", "database": "main", "sql": "x".repeat(MAX_PROPOSAL_CHARS + 1) }),
            )
            .await,
            "longer than 100000 characters",
        );
        // Refused before it reaches the window: only the first one was kept.
        assert_eq!(window.kept.lock().unwrap().len(), 1);
        // Without a window, nothing is proposed.
        let output = run_tool(
            &list,
            "propose_sql",
            &json!({ "connection": "Shop", "database": "main", "sql": "DELETE FROM orders" }),
            Arc::new(AtomicBool::new(false)),
            &NoWindow,
        )
        .await;
        refused(output, "PuriCat has no window");

        session.close().await;
        let _ = std::fs::remove_file(path);
    }

    fn statement(
        sql: &str,
        status: Status,
        rows: Option<u64>,
        message: Option<&str>,
    ) -> crate::db::console::StatementOutcome {
        crate::db::console::StatementOutcome {
            sql: sql.into(),
            kind: script::Kind::Dml,
            status,
            results: Vec::new(),
            rows_affected: rows,
            message: message.map(str::to_string),
            notices: Vec::new(),
            elapsed_ms: 3,
        }
    }

    fn run(
        statements: Vec<crate::db::console::StatementOutcome>,
        skipped: usize,
        resume: Option<&str>,
    ) -> RunOutcome {
        RunOutcome {
            statements,
            skipped,
            resume: resume.map(str::to_string),
            in_transaction: false,
            connection_lost: false,
            elapsed_ms: 9,
        }
    }

    fn proposal(sql: &str) -> LinkProposal {
        LinkProposal::new(
            "p1".into(),
            0,
            "claude-code 2.1.332".into(),
            "/work/site".into(),
            NewProposal {
                connection_id: "shop".into(),
                connection: "Shop".into(),
                database: "shop".into(),
                sql: sql.into(),
                reason: None,
                statements: script::split(Engine::Mysql, sql),
            },
        )
    }

    #[test]
    fn what_became_of_a_proposal_is_told_without_rows_unless_they_are_shared() {
        let mut p = proposal("UPDATE a SET x = 1; UPDATE b SET y = 2 WHERE id = 'ส้ม'");
        // An approval that ran nothing keeps it waiting, with the reason.
        p.ran(
            ProposalState::Pending,
            false,
            Err("The connection is closed"),
        );
        assert_eq!(p.state, ProposalState::Pending);
        assert!(status_text(&p, true)
            .ends_with("Nothing has run. An approval ran nothing: The connection is closed."));
        // Without rows, not the message: it can be the server's own.
        let structure = status_text(&p, false);
        assert!(
            structure.contains("An approval ran nothing; why is shown to the person in PuriCat")
                && !structure.contains("closed"),
            "{structure}"
        );

        // Held back by the row limit.
        let held = run(
            vec![
                statement("UPDATE a SET x = 1", Status::Ok, Some(3), None),
                statement(
                    "UPDATE b SET y = 2 WHERE id = 'ส้ม'",
                    Status::Blocked,
                    Some(40),
                    None,
                ),
            ],
            0,
            Some("UPDATE b SET y = 2 WHERE id = 'ส้ม'"),
        );
        p.ran(ProposalState::Pending, false, Ok(&held));
        assert_eq!(p.state, ProposalState::HeldBack);
        assert!(p.undecided());
        let rows = status_text(&p, true);
        assert!(
            rows.contains("1. UPDATE a SET x = 1 — 3 rows changed"),
            "{rows}"
        );
        assert!(rows.contains("2. UPDATE b SET y = 2 WHERE id = 'ส้ม' — held back by the row limit: it would have changed 40 rows"), "{rows}");
        let structure = status_text(&p, false);
        assert!(
            structure.contains("1. UPDATE a SET x = 1 — ran"),
            "{structure}"
        );
        assert!(
            !structure.contains('3') && !structure.contains("40"),
            "{structure}"
        );
        assert!(structure.contains("not here: the rows of this connection are not shared"));

        // The rest, run without the limit, fails: the earlier statement stays on record.
        let rest = run(
            vec![statement(
                "UPDATE b SET y = 2 WHERE id = 'ส้ม'",
                Status::Error,
                None,
                Some("Duplicate entry 'ส้ม-2' for key 'PRIMARY'"),
            )],
            0,
            None,
        );
        p.ran(ProposalState::HeldBack, true, Ok(&rest));
        assert_eq!(p.state, ProposalState::Failed);
        assert!(!p.undecided());
        assert_eq!(p.outcome.as_ref().unwrap().statements.len(), 2);
        let rows = status_text(&p, true);
        assert!(rows.contains("did not run to the end"), "{rows}");
        assert!(
            rows.contains("2. UPDATE b SET y = 2 WHERE id = 'ส้ม' — failed: Duplicate entry 'ส้ม-2'"),
            "{rows}"
        );
        let structure = status_text(&p, false);
        assert!(
            !structure.contains("Duplicate") && !structure.contains("ส้ม-2"),
            "{structure}"
        );
        assert!(
            structure.contains("2. UPDATE b SET y = 2 WHERE id = 'ส้ม' — failed\n"),
            "{structure}"
        );

        // Run to the end, with a statement that was never reached after an error.
        let mut q = proposal("DELETE FROM a WHERE id = 1");
        q.ran(
            ProposalState::Pending,
            false,
            Ok(&run(
                vec![statement(
                    "DELETE FROM a WHERE id = 1",
                    Status::Ok,
                    Some(1),
                    None,
                )],
                0,
                None,
            )),
        );
        assert_eq!(q.state, ProposalState::Ran);
        assert!(status_text(&q, true).ends_with(
            "approved by the person and run.\n1. DELETE FROM a WHERE id = 1 — 1 row changed"
        ));
        let mut r = proposal("UPDATE a SET x = 1; UPDATE b SET y = 2");
        let mut stopped = run(
            vec![statement(
                "UPDATE a SET x = 1",
                Status::Cancelled,
                None,
                None,
            )],
            1,
            None,
        );
        stopped.in_transaction = true;
        r.ran(ProposalState::Pending, false, Ok(&stopped));
        assert_eq!(r.state, ProposalState::Failed);
        let text = status_text(&r, false);
        assert!(text.contains("— stopped by the person"), "{text}");
        assert!(text.contains("1 later statement did not run."), "{text}");
        assert!(text.contains("which PuriCat rolled back"), "{text}");

        // Turned down, after the limit held part of it back, or before anything ran.
        p.state = ProposalState::Rejected;
        assert!(status_text(&p, false).contains("decided not to run the rest"));
        let mut s = proposal("DELETE FROM a");
        s.state = ProposalState::Rejected;
        assert!(status_text(&s, true).ends_with("the person turned it down. Nothing ran."));
        s.state = ProposalState::Withdrawn;
        s.note = Some("the link was turned off".into());
        assert!(status_text(&s, true)
            .ends_with("withdrawn before it ran (the link was turned off). Nothing ran."));
    }

    #[test]
    fn proposals_kept_are_bounded_and_waiting_ones_stay() {
        let mut list = VecDeque::new();
        let mut waiting = proposal("DELETE FROM a");
        waiting.id = "waiting".into();
        keep_proposal(&mut list, waiting);
        for i in 0..MAX_PROPOSALS_KEPT + 5 {
            let mut done = proposal("DELETE FROM a");
            done.id = format!("done{i}");
            done.state = ProposalState::Ran;
            keep_proposal(&mut list, done);
        }
        assert_eq!(list.len(), MAX_PROPOSALS_KEPT);
        assert!(list.iter().any(|p| p.id == "waiting"));
        assert_eq!(
            list.front().unwrap().id,
            format!("done{}", MAX_PROPOSALS_KEPT + 4)
        );
        assert!(!list.iter().any(|p| p.id == "done0"));
    }

    #[cfg(unix)]
    mod socket {
        use super::*;
        use std::sync::atomic::Ordering;
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

        /// Says back who asked and what, or waits until it is dropped.
        struct Echo {
            dropped: Arc<AtomicBool>,
        }

        struct SetOnDrop(Arc<AtomicBool>);
        impl Drop for SetOnDrop {
            fn drop(&mut self) {
                self.0.store(true, Ordering::SeqCst);
            }
        }

        impl Handler for Echo {
            async fn handle(&self, request: Request) -> Reply {
                if request.tool == "wait" {
                    let _guard = SetOnDrop(self.dropped.clone());
                    std::future::pending::<()>().await;
                }
                Reply {
                    text: format!(
                        "{} | {} | {} | {}",
                        request.client, request.folder, request.tool, request.arguments
                    ),
                    is_error: false,
                }
            }
        }

        fn temp_socket() -> (PathBuf, PathBuf) {
            // Short, so it stays within the path limit.
            let dir = PathBuf::from("/tmp").join(format!(
                "pcl-{}",
                &uuid::Uuid::new_v4().simple().to_string()[..10]
            ));
            (dir.clone(), dir.join("link").join("mcp.sock"))
        }

        fn echo() -> (Arc<Echo>, Arc<AtomicBool>) {
            let dropped = Arc::new(AtomicBool::new(false));
            (
                Arc::new(Echo {
                    dropped: dropped.clone(),
                }),
                dropped,
            )
        }

        async fn exchange(socket: &Path, input: &str) -> Vec<Value> {
            let mut out = Vec::new();
            serve_bridge(
                input.as_bytes(),
                &mut out,
                socket.to_path_buf(),
                "/work/site".into(),
            )
            .await;
            String::from_utf8(out)
                .unwrap()
                .lines()
                .map(|line| serde_json::from_str(line).unwrap())
                .collect()
        }

        const SESSION: &str = concat!(
            r#"{"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"claude-code","version":"2.1.332"}},"jsonrpc":"2.0","id":0}"#,
            "\n",
            r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
            "\n",
            r#"{"method":"tools/list","jsonrpc":"2.0","id":1}"#,
            "\n",
            r#"{"method":"tools/call","params":{"name":"list_tables","arguments":{"connection":"Shop"}},"jsonrpc":"2.0","id":2}"#,
            "\n",
            r#"{"method":"tools/call","params":{"name":"drop_everything","arguments":{}},"jsonrpc":"2.0","id":3}"#,
            "\n",
        );

        #[tokio::test]
        async fn the_bridge_answers_when_the_app_is_closed() {
            let (_, socket) = temp_socket();
            let replies = exchange(&socket, SESSION).await;
            assert_eq!(replies.len(), 4);
            assert_eq!(replies[0]["result"]["serverInfo"]["name"], "puricat");
            assert_eq!(replies[1]["result"]["tools"].as_array().unwrap().len(), 10);
            assert_eq!(replies[2]["result"]["isError"], true);
            assert!(replies[2]["result"]["content"][0]["text"]
                .as_str()
                .unwrap()
                .starts_with("PuriCat is not open, or its Claude Code link is off"));
            // Not in the list: refused by the bridge before anything is sent.
            assert_eq!(replies[3]["error"]["code"], -32602);
        }

        #[tokio::test]
        async fn calls_reach_the_app_with_who_is_asking() {
            let (dir, socket) = temp_socket();
            let (handler, _) = echo();
            let listener = Listener::open(&socket, handler).unwrap();
            {
                use std::os::unix::fs::PermissionsExt;
                let mode = std::fs::metadata(socket.parent().unwrap())
                    .unwrap()
                    .permissions()
                    .mode();
                assert_eq!(mode & 0o777, 0o700);
            }
            let replies = exchange(&socket, SESSION).await;
            assert_eq!(
                replies[2]["result"]["content"][0]["text"],
                r#"claude-code 2.1.332 | /work/site | list_tables | {"connection":"Shop"}"#
            );
            assert_eq!(replies[2]["result"]["isError"], false);

            // A second app on the same socket is refused; the first keeps it.
            let (other, _) = echo();
            let Err(e) = Listener::open(&socket, other) else {
                panic!("two listeners on one socket")
            };
            assert!(e.to_string().contains("Another copy of PuriCat"), "{e}");

            drop(listener);
            assert!(!socket.exists(), "the socket file outlived the link");
            let replies = exchange(&socket, SESSION).await;
            assert!(replies[2]["result"]["content"][0]["text"]
                .as_str()
                .unwrap()
                .starts_with("PuriCat is not open"));
            let _ = std::fs::remove_dir_all(dir);
        }

        #[tokio::test]
        async fn a_socket_left_by_a_crash_is_replaced() {
            let (dir, socket) = temp_socket();
            std::fs::create_dir_all(socket.parent().unwrap()).unwrap();
            // Bound and then forgotten: the file stays, nobody answers.
            drop(std::os::unix::net::UnixListener::bind(&socket).unwrap());
            assert!(socket.exists());
            let (handler, _) = echo();
            let listener = Listener::open(&socket, handler).unwrap();
            let replies = exchange(&socket, SESSION).await;
            assert_eq!(replies[2]["result"]["isError"], false);
            drop(listener);
            let _ = std::fs::remove_dir_all(dir);
        }

        #[tokio::test]
        async fn a_path_that_is_too_long_is_refused() {
            let socket = PathBuf::from("/tmp").join("x".repeat(100)).join("mcp.sock");
            let (handler, _) = echo();
            let Err(e) = Listener::open(&socket, handler) else {
                panic!("bound a path macOS cannot hold")
            };
            assert!(e.to_string().contains("longer than macOS allows"), "{e}");
            assert!(!socket.parent().unwrap().exists());
        }

        #[tokio::test]
        async fn a_caller_that_goes_away_ends_its_call() {
            let (dir, socket) = temp_socket();
            let (handler, dropped) = echo();
            let listener = Listener::open(&socket, handler).unwrap();
            let mut stream = tokio::net::UnixStream::connect(&socket).await.unwrap();
            let request = serde_json::to_vec(&Request {
                client: "test".into(),
                folder: "/".into(),
                tool: "wait".into(),
                arguments: json!({}),
            })
            .unwrap();
            stream.write_all(&request).await.unwrap();
            stream.write_all(b"\n").await.unwrap();
            tokio::time::sleep(Duration::from_millis(200)).await;
            assert!(!dropped.load(Ordering::SeqCst));
            drop(stream);
            let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
            while !dropped.load(Ordering::SeqCst) && tokio::time::Instant::now() < deadline {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            assert!(
                dropped.load(Ordering::SeqCst),
                "the call outlived its caller"
            );

            // Turning the link off ends a call in progress too.
            let (handler2, dropped2) = echo();
            drop(listener);
            let listener = Listener::open(&socket, handler2).unwrap();
            let mut stream = tokio::net::UnixStream::connect(&socket).await.unwrap();
            stream.write_all(&request).await.unwrap();
            stream.write_all(b"\n").await.unwrap();
            tokio::time::sleep(Duration::from_millis(200)).await;
            drop(listener);
            tokio::time::sleep(Duration::from_millis(100)).await;
            assert!(
                dropped2.load(Ordering::SeqCst),
                "the call outlived the link"
            );
            let mut rest = String::new();
            let _ = BufReader::new(&mut stream).read_line(&mut rest).await;
            assert!(rest.is_empty(), "{rest}");
            let _ = std::fs::remove_dir_all(dir);
        }
    }
}
