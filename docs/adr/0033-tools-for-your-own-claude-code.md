# 0033 — PuriCat's database tools for the user's own Claude Code sessions

## Status

Accepted (2026-12-11). All three slices are built: reading, showing and proposing. Where a built slice differs from what was proposed, the decision below says so ("As built"). Asked for by the owner: a Claude Code session in an editor, working on a web site, should be able to look things up in the databases PuriCat connects to, and to show things in PuriCat's window, without the databases' credentials leaving the app. The AI panel of [ADR 0016](0016-agent-chat-without-tools.md) and [ADR 0017](0017-ai-database-tools.md) is not changed. Planned in three slices (decision 9); the first is reading.

## Context

ADR 0017 gives a model tools only inside PuriCat's own AI panel. PuriCat starts the CLI for one turn, with no built-in tools and none of the user's settings, binds the tools to the database of the tab in front, and opens a socket that exists for that turn.

Someone working on a site in an editor has a different session: their own Claude Code, in the project's folder, with its own tools (shell, files, network) and their settings, and no PuriCat around it. Today that session reaches a database by being given credentials (an `.env` file, a `mysql` command line, a password pasted into the chat), or not at all. What is asked for:

- the session looks up the tables, columns and rows of databases PuriCat already connects to, including those behind SSH tunnels;
- it shows things to the person in PuriCat's window: a table, a query and its result;
- later, it proposes a change that the person approves in PuriCat.

What ADR 0017 had for free does not hold here:

- **The client is not confined.** An outside session has a shell, files and the network. Rows it reads through PuriCat can go wherever it can write, and text in a table name, a column comment or a row reaches an agent that can run commands. ADR 0017's consequence "it cannot write" holds only for what goes through PuriCat, not for the session as a whole.
- **There is no tab in front and no conversation in PuriCat.** The tools need the connection and the database named, and a place in the window where calls and proposals are shown.
- **There is no next turn** to report a proposal's outcome into.
- **The socket outlives a turn.** It exists while the app runs with the link on.

Constraints kept from ADR 0017: credentials and hosts stay inside PuriCat; reading rows is the person's explicit choice and visible afterwards; a change is never one step from a model's text; PuriCat does not write a CLI's configuration.

## Decision

### 1. Off by default, and nothing shared until the person shares it

- A switch in PuriCat, "Let Claude Code on this Mac use PuriCat", off by default, opens the link. Turning it off closes the socket and ends every client's access at once.
- Each connection has its own setting: **Not shared** (default), **Structure**, or **Structure and rows**, with the meanings of ADR 0017.
- A Production-labelled connection can be shared at **Structure** at most in this version.
- As built (added before the merge, at the owner's request): **within a shared connection, only the databases the person ticks can be reached.** None is ticked when a connection is shared, and "Not shared" forgets the ticks. A tool that names a database that is not ticked is refused, with the same answer whether or not the database exists, and `list_databases` names only the ticked ones. A SQLite file is one database and goes with its connection. On PostgreSQL a session is bound to one database, so the database a call names is the check.
- On MySQL one account reaches every database it may read, and a query names another database by putting it before a dot. `run_select` there reads the query first: a name before a dot that is a database not ticked, or one of MySQL's four system databases, is refused. Names are read as the server reads them: bare (a digit or a non-ASCII letter can start one), in backticks, in double quotes (names under `ANSI_QUOTES`), with spaces or comments around the dot. Through the link a MySQL query may not contain a backslash (under `NO_BACKSLASH_ESCAPES` the server ends a string where the reading would not) or a version comment, and SHOW (which names a database without a dot) and `EXPLAIN FOR CONNECTION` (another session's SQL) are refused. **This is a filter on the query's text, not a boundary the server holds.**
- A tool acts on a shared connection only while it is open in PuriCat. A tool never opens a connection, starts an SSH tunnel or reads the Keychain because an agent asked: the answer says to open the connection in PuriCat first.

### 2. A fixed place for the socket, for this user only

- The socket is `link/mcp.sock` in PuriCat's data folder, in a directory of mode 0700. Debug builds already move the data folder with `PURICAT_DATA_DIR`, so development builds and the end-to-end runner never bind the installed app's socket.
- macOS limits a socket's path to 104 bytes. The path is checked when the link is turned on, and a path that is too long refuses the switch with that reason. The default path is 78 bytes for a short user name.
- A socket file left by a crash: on start PuriCat tries to connect to it. If nothing answers, the file is removed and bound again; if something answers, another PuriCat holds it, and the switch says so.

### 3. A second bridge mode, which answers by itself when the app is closed

`--mcp-bridge <socket>` stays the plain relay of ADR 0017. A new mode, `puricat --mcp`, is what an outside CLI starts:

- It answers `initialize`, `ping` and `tools/list` itself, from a fixed list compiled into the executable. A session that starts before PuriCat, or while the link is off, still has the server and its tools.
- Each `tools/call` opens a connection to the socket for that call, sends the client's identity with it (decision 6) and relays the answer. If the socket does not answer, the result is an error that says PuriCat is not open or its link is off.
- The list of tools does not change with what is shared. A tool that is not allowed for the connection it names is refused at call time, with the reason. A list that followed the sharing would need `notifications/tools/list_changed` and clients that honour it.
- Like the relay, it holds no credentials and has no database code.

As built, checked with Claude Code 2.1.332 in a scratch folder: with the app closed the server connects, its six tools are listed, and a call returns the error text, which the model passes on to the person. The bridge answers one request at a time: two calls the model sent together reached the app one after the other.

### 4. Registration is a command the person runs

PuriCat never edits a CLI's configuration (ADR 0017). The link panel shows a command to copy, meant to be run in the project's folder:

```
claude mcp add puricat -- "/Applications/PuriCat.app/Contents/MacOS/puricat" --mcp
```

The socket is named after `--mcp` only when it is not where `--mcp` looks by itself, that is in a development build with its own data folder. Claude Code's default scope ("local") makes the server available in that folder only. `--scope user` works too, but the panel recommends a project: with user scope every session of the user would have the server, unattended ones included. Claude Code asks before each MCP tool call unless the person allows `mcp__puricat` in their own settings; PuriCat does not change that. Codex can be given the same command in its configuration; that is not verified.

### 5. The tools, by slice

Every tool names the connection by its name in PuriCat, and the database (and the schema on PostgreSQL), explicitly.

| Slice | Tool | Needs |
|---|---|---|
| 1. Read | `list_connections`: the shared connections — name, engine, environment label, level, whether it is open in PuriCat. No host, port, user name or SSH details | The link on |
| 1. Read | `list_databases`, `list_schemas` (PostgreSQL), `list_tables`, `describe_table` | Structure |
| 1. Read | `run_select`: ADR 0017's reading tool, unchanged — one statement, prepared by the server, in a read-only transaction that is rolled back; 50 rows by default, 200 at most; cells cut at 300 characters; 30 seconds | Structure and rows |
| 2. Show | `open_table`: opens the table in a tab in PuriCat | Structure |
| 2. Show | `show_query`: opens a query tab with the text. If the text is one reading statement (the guard of `run_select`) and the connection is shared with rows, it also runs it there. The rows are shown to the person; the tool returns only whether it ran, the row count and any error | Structure to open; Structure and rows to run |
| 3. Propose | `propose_sql`: ADR 0017's proposal, shown in PuriCat for review; returns an id | Structure |
| 3. Propose | `proposal_status`: pending, rejected, ran (with the outcome) or failed | Structure |

As built in slice 1: `list_connections` also gives the databases ticked of each connection, so an agent can go straight to them. `run_select` takes no schema: names are qualified in the SQL. SQL Server connections cannot be shared yet: ADR 0032 builds browsing only, and the reading tool has no SQL Server path.

As built in slice 2 (2026-12-11):

- `open_table` takes the table from the catalogue of a ticked database: exactly the name, or else the one name that differs from it only in case. Its kind (table, view, materialized view) comes from there. A database that is not ticked gets decision 1's answer whether or not the table exists.
- `show_query` takes only text that reads as one reading statement (the guard of `run_select`), at every level, and on MySQL the database filter of decision 1. Anything else is refused and opens nothing: text that changes data is slice 3's proposal, approved in PuriCat, and is not put one Run away from the person here. Refused text never runs, so it never gives even a row count.
- On a connection shared with rows (never Production), `show_query` runs the query before the tab opens, through the reading tool's own path: a connection of its own (a SQLite file opened read-only), prepared by the server, in a read-only transaction that is rolled back, cancelled after 30 seconds, at most 1,000 rows. It does not use the query tab's Run, which has none of these. The client gets whether it ran, the row count and whether more rows existed, or the server's error; never a value. Shared for structure only, the text opens without running, and the answer says why.
- The app answers the client only once the web view says the tab is open, within 10 seconds; otherwise the call is an error, and a result read for it is dropped. The web view refuses more than 10 open tabs opened by the link; a table already open is brought forward and not counted again.
- A query tab opened by the link has a bar saying that Claude Code opened it, from which folder, and whether it ran. It does not take the keyboard when it opens, so keys the person was typing elsewhere do not land in it. Its result is kept by the backend for export until the tab runs a query of its own or closes (the last 20 such results).

The "show" tools do not bring PuriCat's window forward by themselves; the answer says where the tab opened. Approving a proposal is ADR 0017's dialog and impact guard, unchanged. A proposal waits in PuriCat until the person decides or the app closes; it never runs because time passed.

As built in slice 3 (2026-12-11):

- `propose_sql` takes the connection, the database, the SQL and an optional reason, which the card shows. Nothing runs when it is proposed. The SQL is split into statements as a query tab splits it, and is at most 100,000 characters. It is refused on a connection marked read-only in PuriCat, and for statements that act on a whole database: CREATE, ALTER or DROP DATABASE, and on MySQL also SCHEMA, USE, PREPARE, EXECUTE, DEALLOCATE and SHOW. On MySQL it goes through decision 1's name filter, backslash and version comment rules included. Structure is enough to propose, Production included; the review then carries ADR 0017's Production warning.
- The answer gives an id and says, in so many words, that nothing has run, that the person decides in PuriCat, and that the agent should ask `proposal_status` instead of assuming an outcome or proposing again.
- The proposal is ADR 0017's: the same card, the same review dialog, and on approval the same run, on a console of its own, with the impact guard holding back a statement that would change more rows than the connection's review limit, and "Run without the limit…" for the rest. The review names the client and the folder, and says that they are what the program says about itself.
- It is announced, never asked: a toast with "Review", a count on the link button, and a dot on the AI panel's toggle while that panel is closed. Nothing opens a dialog by itself, so an Enter typed elsewhere cannot approve. The toast goes once the link panel is open or the proposal no longer waits; one that arrives while the panel is open appears there without a toast.
- `proposal_status` answers with one of: waiting, running, held back by the row limit (the person has not decided about the rest), run, failed, turned down, or withdrawn, with each statement's outcome. While the connection is shared with rows, that outcome has the rows changed and the server's error message. Shared for structure only (and so on Production), it says only which statements ran, failed or were held back, and not why an approval ran nothing: a count is information about the rows, and an error can be the server's own message.
- A proposal still waiting is withdrawn when it could no longer be approved as it was proposed: the link turned off, the connection removed or no longer shared, its database unticked, or its folder no longer allowed. This is checked on each of those changes and again when the person approves. On MySQL, the other databases a proposal's text names are checked only when it is proposed (see the limitations). A withdrawn proposal stays in the list, marked so, with the reason.
- At most five proposals wait at once; a sixth is refused with the reason. The panel keeps the last 50, dropping decided ones first and never one that waits. Proposals are kept in memory: when the app closes they are gone, and `proposal_status` of an id it does not know says that whether it ran is not known, not that it did not run.

### 6. Who is asking: shown and remembered, not a security boundary

- With each call the bridge sends the client's `clientInfo` from `initialize` (for example `claude-code 2.1.332`) and its working directory, which for Claude Code is the project's folder.
- The first call from a folder PuriCat has not seen asks the person, in PuriCat's window, whether to allow that folder. Until then the call is refused with a message saying that it is waiting for the person to allow the folder in PuriCat. Allowed folders are listed in the link panel and can be removed.
- As built: "Not now" refuses the folder's calls, without asking again, until the person allows it in the panel or the app restarts. At most three folders wait for an answer at once. The folder and the client's name are cut to 500 and 100 characters before they are kept or shown. The question starts with the focus on "Not now", and Esc answers "Not now".
- This is a label and a convenience, **not a boundary**: any process of the same user can connect to the socket and claim any folder and any client name. What holds is what the person shared (decision 1), and in slice 3 the approval in PuriCat's window.

### 7. Where it shows in PuriCat

A link panel in the AI panel, beside the chat: the switch, the connections and their levels, the allowed folders, the setup command, and a live list of calls with the time, folder, tool and connection, and, for a reading call, exactly the text that was returned. In slice 3 proposals appear there with "Review and run…".

As built in slice 3: the proposals are the panel's first section, those waiting first, each with its folder, connection, database and time. Its title counts the ones waiting.

### 8. The activity log

Every call goes into the existing activity log (ADR 0017): reads with the SQL and the row count, refusals, and in slice 3 proposals and their outcomes. The client's name and the folder take the place of the provider and the model. SQL is stored with password literals masked, as now.

As built, this is narrower: as in the AI panel, only `run_select` goes into the activity log, as `read`, or as `read_failed` when it was refused or failed; the provider is `link` and the model is "client · folder". Since slice 2, a query `show_query` ran is logged the same way (its rows went to the window, but it read them), and a refused `show_query` as `read_failed`; one it only opened is not logged. Since slice 3, a proposal is logged as in the AI panel: `proposed` with the reason, then `approved` and `executed`, `blocked` or `failed`, or `rejected`; and, for the link only, `withdrawn` with the reason. Catalogue calls and refusals of other tools are not logged there. They are in the panel's list of calls, which keeps the last 100 calls of this run of the app in memory, each with exactly what the client was given, and is gone when the app closes.

### 9. Slices and how each is tested

1. **Read:** the link, sharing per connection, folder consent, the reading tools, the panel and the log. Unit tests of the `--mcp` mode (the app closed, a refused tool, a tool not allowed for a connection); live tests through the socket on MySQL and PostgreSQL; an end-to-end stage with a stand-in client; and one run by hand of the real Claude Code in a scratch folder, given the server with `--mcp-config <file> --strict-mcp-config` and never through the owner's own configuration.
2. **Show:** `open_table` and `show_query`, with end-to-end stages. As built: live tests of both tools on MySQL and PostgreSQL through a stand-in window, the 18 MySQL canary queries through `show_query` as well (none shown, none answered with a count), two end-to-end stages with the stand-in client, and one opt-in run of the real Claude Code given the show tools without `run_select`.
3. **Propose:** `propose_sql` and `proposal_status`. As built: unit tests of the tools' answers (what became of a proposal, with and without rows, and the bounds on what is kept); live tests on MySQL and PostgreSQL through a stand-in window that approves through a console with the impact guard (a proposal run, one held back by the row limit, the answer at the structure level), with the MySQL canary as 14 proposals, none of which is kept; end-to-end stages with the stand-in client: approve, held back then run without the limit, turned down, and withdrawn when the link is turned off; and one opt-in run of the real Claude Code, which proposed once, reported the proposal as waiting, and in a second session was told it had run.

## Alternatives considered

| Option | Why not |
|---|---|
| An MCP server on a loopback HTTP port with a token | ADR 0017's reason holds: a port any local process can reach, and a token in the CLI's configuration. The Unix socket is reachable by the same user only |
| Give the session the credentials (an `.env`, a generic SQL MCP server) | The credentials leave the app; the SSH tunnels and the reading guard are lost; a Production database is a typo away |
| Two models talking to each other: the editor's Claude asks PuriCat's chat | Two model turns per question, twice the cost and the time, and no clear owner of a decision. The tools give the same reach with one model |
| Reuse `--mcp-bridge` as a relay that fails when the app is closed | A session started before PuriCat would lose the server until it is restarted |
| A tool list that follows what is shared | Needs list-changed notifications and clients that honour them. A fixed list with refusal at call time is simpler and says why |
| Open a closed connection on request | It would use Keychain credentials and start SSH tunnels without the person doing anything |
| The allowed folder as the security boundary | Any process of the same user can claim a folder (decision 6) |
| `propose_sql` waits for the person's decision | CLIs time tool calls out, and an agent would hang on a person (ADR 0017). A status tool instead |
| Rows from a Production connection | The outside session can send what it reads anywhere. Until per-column redaction exists ([ROADMAP.md](../../ROADMAP.md)), Production is shared at Structure at most |

## Consequences

- A Claude Code session in an editor can see the structure, and where it is shared the rows, of databases PuriCat connects to, remote ones and ones behind SSH tunnels included, without a credential in the project. It can open a table, or a query and its result, in PuriCat for the person to look at.
- A new local surface exists while the app runs with the link on: any process of the same user can call the tools on what is shared. Turning the link off removes it.
- Rows read through `run_select` reach a session that can do whatever its user can, and a prompt injection in data can now steer an agent that has a shell. That is why rows are shared per connection, never from Production, and why the panel says so where rows are allowed.
- The AI panel's own chat and its tools (ADR 0017) are unchanged.
- New pieces: the `--mcp` mode, a setting for the link and one per connection, IPC commands for the panel. Slice 2 adds an event to the web view (`link-show`) and the command it answers with. Slice 3 adds an event (`link-proposed`); approving and turning down use ADR 0017's commands. As built, the allowed folders are a setting too (a JSON list, at most 50), not a store table, and the general settings command refuses keys that start with `link.`, so only the link's own commands, which check what they store, change them. No new dependency; tokio's `io-std` feature is turned on for the bridge's stdin and stdout.
- As built, the app answers at most four calls at once; a request must arrive within 10 seconds of connecting and is at most 1 MiB; the bridge waits 90 seconds for an answer. A caller that goes away ends its call, and a running query is cancelled on the server; turning the link off does the same to every call.

Limitations:

- **Unix only**, as ADR 0017; macOS is the platform it will be tested on.
- **Same-user processes are trusted** (decision 6), now for as long as the link is on, not for one turn.
- **Codex is not verified.**
- **"Credentials and hosts stay inside PuriCat" means what PuriCat stores.** At "Structure and rows", `run_select` reads whatever the connection's account may read, which can include the server's own identity (its host name, the current user, version details) and, where the account is allowed, the server's account tables with their password hashes.
- **MySQL's database scope is a filter on the query's text** (decision 1). A view or a stored function in a ticked database runs as it was defined and can read another database. The reading of `ANSI_QUOTES` and `NO_BACKSLASH_ESCAPES` is covered by unit tests only, not against a server with those modes.
- **Whether a database of a given name exists can be learned on MySQL** by naming it in a query: a name that is not a database goes on to the server, which answers with its own error.
- **PostgreSQL shows other databases' names and activity at "Structure and rows".** `pg_database` lists every database's name, and `pg_stat_activity` the query text of other sessions, other databases' included, as far as the account may see. `dblink` or `postgres_fdw`, if installed in a ticked database, can reach other databases.
- **A query tab that `show_query` opened is an ordinary query tab afterwards.** When the person runs it again, the query tab's Run runs it, without a read-only transaction: the text reads as one reading statement, but a function it calls can write. The bar on the tab says that Claude Code wrote it.
- **The row count is information about the rows.** `show_query` gives it only where rows are shared, which is where `run_select` gives the rows themselves.
- **What a proposal reaches when it runs is not limited to its text.** The filters read the text the person approves; a view, function, procedure or trigger it uses runs as it was defined and can reach another database, and SQL built at run time (PostgreSQL's `DO` and a function's `EXECUTE`, a MySQL procedure) is not read. The person's approval, with the whole text in front of them, is the boundary.
- **On MySQL, a proposal is checked against the databases ticked when it is proposed.** Unticking its own database withdraws it, but unticking another database its text names (which the filter allowed because it was ticked then) does not; the person sees the whole text when approving.
- **A proposal's state says a little about the rows, even at the structure level.** "Held back by the row limit" tells the client that a statement would have changed more rows than the connection's review limit, and "failed" that the server refused it.
- **Any process of the same user can propose** (decision 6), under any folder it claims. The review shows the folder as the program's own claim.
- **Proposals live in memory**: they are gone when the app closes, and a client asking afterwards is told that their outcome is not known.
- **This widens the AI work before ADR 0017's verification gaps are closed**, which ROADMAP.md recommends against; it is done at the owner's request. The reading tool is ADR 0017's, so its gaps are this record's too.

## Licensing

No dependency is planned. The Model Context Protocol is an open specification; PuriCat implements the part it needs, as in ADR 0017.
