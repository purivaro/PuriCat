# Roadmap

Status on 2026-11-17. Phases follow the delivery plan in the [product brief](docs/PuriCat_Master_Requirements.md). No dates are committed. Per-requirement status is in [REQUIREMENTS.md](REQUIREMENTS.md); evidence is in [TESTING.md](TESTING.md).

| Phase | Scope | Status |
|---|---|---|
| 0 | Discovery and decisions | Done |
| 1 | Runnable foundation | Done |
| 2 | Real database connectivity | Partial (remainder tracked as Phase 2b) |
| 3 | Flagship editing | Partial (grid editing, the row filter and the Smart Paste wizard done for MySQL and PostgreSQL; the leftovers are listed below) |
| 4 | SQL and schema | Partial (the SQL console is done for MySQL and PostgreSQL; CSV and Excel files open in Smart Paste, and a file of more than 10,000 rows is imported in batches; a first slice of object editing — creating, editing and dropping a database from forms, for a table or a view its definition, rename, empty and drop, and a form that creates a view or changes its query — is done, and so are the accounts of a MySQL or PostgreSQL server with forms for a new user from a template, a password and a drop; the rest of object editing, batched import and the other items are listed below) |
| 5 | AI agent | Partial (CLI detection, an agent chat, and — off by default — database tools for the model: catalogue lookups, a read-only query, proposals the user approves, an activity log. Verified for Claude Code; no Codex turn with tools has been observed. Redaction, version checks and the gaps listed below remain) |
| 6 | Backups | Partial (manual and scheduled backups of a MySQL or PostgreSQL database with the vendors' dump tools, into a folder of the user's choice, with retention and a history; a restore of one of them into a new database. No restore over an existing database, no encryption, no SQL Server) |
| 7 | Public beta | Not started |

## Phase 0 — Discovery and decisions: done

- Toolchain, driver and CLI interfaces checked on the development machine.
- Twelve decision records written ([docs/adr/](docs/adr/README.md)); five of them are proposals for later phases.

## Phase 1 — Runnable foundation: done

- Tauri 2 + React app with custom title bar, resizable panels, multi-tab workspace with stored tabs.
- Branding, light / dark / system themes, English and Thai.
- Connection manager, local settings store with migrations, OS credential store.
- Command palette, toasts, error boundary.
- Build scripts and a CI workflow file (first run on 2026-11-16, when the repository was published).

## Phase 2 — Real database connectivity: partial

Done:

- MySQL and PostgreSQL adapters with capability flags.
- Credentials in the OS credential store; TLS options; server-enforced read-only sessions.
- Several concurrent connections with pooling limits and idle timeout.
- Explorer with lazy metadata (databases, schemas, tables, views).
- Table browsing with exact values, paging and sorting; structure view.

### Phase 2b — remaining

| Item | Notes |
|---|---|
| SQLite follow-ups | Done: a SQLite file as a connection ([ADR 0018](docs/adr/0018-sqlite-files.md)). Open: try files made by other programs (iOS and Android apps, Django, browsers) and by older SQLite versions; a WAL-mode file opened read-only in a folder that cannot be written; an encrypted (SQLCipher) file, at least to confirm the refusal; tables without a primary key edited by row id, with its caveats shown; creating a new database file; opening a file by dropping it on the window; recent files; the JSONB binary format; listing attached databases; the AI chat on a SQLite connection through the UI |
| SQL Server, next | Done: connect (directly or through SSH), browse, read rows, count ([ADR 0032](docs/adr/0032-sql-server.md)), tested against SQL Server 2022 in a local container. Next, each with its own record: the SQL console (T-SQL batches split on `GO`, rows affected per statement, an open transaction told by `@@TRANCOUNT`, the production guard classifying `MERGE`, `OUTPUT` and `EXEC`); row filters; editing and Smart Paste (plain `INSERT` and `UPDATE`, no `MERGE`); definitions, indexes and keys; sessions and accounts. Open: a server on Windows and older releases (2012 to 2019), Azure SQL, a named instance through the SQL Server Browser, Windows integrated sign-in |
| SSH tunnels, next | Done: tunnels through the system's `ssh` ([ADR 0031](docs/adr/0031-ssh-tunnels-through-system-ssh.md)), tested against the system's `sshd` run on 127.0.0.1, by hand against a Windows SSH server and with a scheduled backup started by launchd. Open: a database behind a remote SSH server; Windows' OpenSSH client; trusting a server behind a jump host from PuriCat (today: once in Terminal); an SSH password or key passphrase asked by PuriCat, if wanted |
| TLS verification test | Run `require`, `verify-ca`, `verify-full` against a TLS-enforcing server, including the failure cases; decide a stricter default for Production connections |
| Procedures, functions, indexes in the explorer | Per engine |
| Query cancellation outside query tabs | A statement in a query tab can be stopped (Phase 4, done). Browse, catalogue and Smart Paste lookup queries cannot; the console's canceller (`KILL QUERY`, `pg_cancel_backend`) shows the way |
| Reconnect on dropped connections | A query tab reconnects its own connection on the next run (Phase 4, done). For the pooled session a dropped connection is still an error on the next action |
| Keyset pagination | Replace `OFFSET` where a usable key exists |
| Per-connection session time zone (PostgreSQL) | The driver always starts sessions with `TimeZone=UTC`; let the user choose the server default or a named zone ([DATABASE_COMPATIBILITY.md](DATABASE_COMPATIBILITY.md), known limitations) |

Smaller follow-ups found while documenting: a connect-timeout field in the dialog; display of the TLS state of an open session; a live test for wrong passwords (needs a server with password authentication); a tie-breaker or an "unstable order" flag when a keyless table is sorted.

## Phase 3 — Flagship editing: partial

Done (MySQL and PostgreSQL, tables with a primary key; evidence in [TESTING.md](TESTING.md), design in [ADR 0013](docs/adr/0013-staged-edits-and-optimistic-saves.md)):

- Staged edits on the loaded page: change tracking, highlight, undo / redo, Save / Discard; nothing is written before Save.
- Editable custom grid: single-range selection (mouse, Shift+arrows, row gutter, select all), in-cell editor, Tab / Enter navigation, multi-line values, clear, set to NULL, add / delete / restore rows, context menu.
- Clipboard: TSV parser and serialiser with unit tests; copy; direct paste from Excel / Google Sheets / Numbers with fill, append and overflow reporting; system clipboard through the official Tauri clipboard plugin.
- Write path per engine: parameterised statements, complete-primary-key addressing, optimistic concurrency on edited columns, exactly-one-row rule, one transaction, 10,000 row changes per save; strict mode for MySQL sessions; bare-type casts for PostgreSQL.
- Review dialog with the exact statements and bound values; mandatory for Production-labelled connections, deletes and saves above the per-connection row threshold (default 10).
- Guards for unsaved edits: tab dot, close confirmation, locked paging / sorting / refresh, refusal to disconnect or change a connection with dirty tabs.
- Read-only presentation, with the reason, for views, materialized views, keyless tables and read-only connections.
- JSON laid out for reading in the whole-value dialog (2026-11-18): one member per line, strings and numbers copied exactly as stored.
- One cell, whole (2026-11-17): a dialog for a long or multi-line value, opened from the cell's menu or by double-click; a cell shortened for preview is fetched in full by the row's key and can be edited there, the edit staged with its complete original. Verified in the backend on both engines; through the UI on MySQL.
- Smart Paste from a file (2026-11-17): "Open a file…" reads a CSV / TSV file or an Excel / OpenDocument workbook into the wizard; the encoding is never guessed, a sheet and a separator can be chosen, workbook cells are read as stored values; at most 64 MB and 10,000 data rows; the backend shows the Open dialog, so the web view never names a path. Reading is unit-tested; through the UI on MySQL with files PuriCat exported itself.
- Smart Paste: a value in another spelling is not a change (2026-11-17): numbers, dates and times without a time zone, PostgreSQL booleans. `1.5` against a stored `1.500000` is "already identical".
- Smart Paste: leave out the rows with problems (2026-11-17). The preview offers to run the other rows, lists only the rows with problems on request and copies them back as they were pasted with the reason; rows with problems are never written.
- Row filter: any or all, lists, ranges (2026-11-20): "Match: all / any" for two conditions or more; "is one of" / "is not one of" with 1 to 200 values, typed or pasted as a column from a spreadsheet; "is between", both ends included; "is empty" / "is not empty" for the empty text; a condition can be switched off without deleting it; "Hide rows with this value" and "Show rows with these N values" on cells. Every value of a list or a range is checked and bound as "=" binds one; at most 1,000 bound values in a request. Verified in the backend on MySQL, PostgreSQL and SQLite; through the UI on PostgreSQL only. Not in this change: brackets or nested groups, NOT on a group, a free `WHERE` text, a second sort column, filters remembered per table.
- Row filter (2026-11-17): a bar of conditions on columns, joined with AND, sent on Enter or "Apply"; twelve operators; "Filter by this value" on a cell; values as bind parameters, typed comparison for numbers, dates and text and the shown text for other types; a value the column cannot hold is an error instead of a silent result. Verified in the backend on both engines; through the UI on PostgreSQL only ([DATABASE_COMPATIBILITY.md](DATABASE_COMPATIBILITY.md), "Row filter").
- Smart Paste wizard ([ADR 0014](docs/adr/0014-smart-paste-match-then-write.md)): clipboard block, header-row detection, column mapping, INSERT / UPDATE / UPSERT matched on the primary key or a plain unique index read from the catalogue, generated keys used for matching only, duplicate detection, cheap pre-checks, a read-only preview with one outcome per pasted row, re-analysis at run time, one transaction of at most 10,000 rows through the same planner as grid saves, progress and "Stop and roll back". Verified in the backend on both engines; through the UI for UPSERT on MySQL only.

Remaining:

| Item | Notes |
|---|---|
| Smart Paste: verification gaps | PostgreSQL, INSERT and UPDATE modes, composite keys, the progress bar, Stop and the blocked dismissal during a run through the UI (composite-key matching itself is verified in the backend on both engines); pastes near the 10,000-row limit and their duration on a remote server |
| Smart Paste: more than 10,000 rows | One run is one transaction of single-row statements. A longer file is refused today. Multi-batch or streamed imports belong to the Phase 4 import tool |
| Smart Paste from a file: follow-ups and gaps | Drag a file onto the table; a header row that is not the first row; skipping leading lines; number formats (percent, currency) applied on request. Not verified: the native Open dialog, a run from a file, workbooks made by Excel / Numbers / LibreOffice, `.xls` / `.xlsb` / `.ods`, the sheet chooser through the UI, files near 64 MB |
| Whole-value dialog: follow-ups | Folding and colours in the formatted view of JSON; binary values beyond the first 65,536 bytes, and saving one to a file; values beyond 1,000,000 characters; a shortened cell in a table without a primary key (it cannot be fetched). Not verified through the UI: PostgreSQL, read-only tables, Thai and the dark theme |
| Filter: follow-ups | Brackets or nested groups of conditions (today all of them or any one of them, nothing in between), NOT on a group, a free `WHERE` box; a second sort column; the filter kept with the tab across a restart, or remembered per table; typed comparison (and index use) for `uuid` and other PostgreSQL types that have an equality operator. Verification gaps, all through the UI: MySQL, ⌘F and Escape, a view, the lock while edits are unsaved; and of the 2026-11-20 additions "is not one of", is empty / is not empty, the "more than 200" hint and the refusal of more than 1,000 values, a real paste from the clipboard, "Show rows with these values" when greyed out, the new operators on MySQL and SQLite, the new texts in Thai and in the dark theme, the bundled app |
| Column reorder / hide, pinned key columns | Not started |
| Multi-range (non-contiguous) selection | Only one rectangular range today |
| Keyset pagination | Also listed under Phase 2b |
| Editing across pages | Edits are limited to the loaded page; paging is locked while edits are pending |
| Client-side type hints and validation before save | Today the server validates at Save |
| Audit log of saves | Not started |
| Grid validation | Performance with many columns and pages of 1000 wide rows; real keyboard, IME and drag input; the Production and bulk-threshold review paths through the UI ([ADR 0006](docs/adr/0006-data-grid.md), [TESTING.md](TESTING.md) gaps) |

Known limitations of what is built (DELETE checks the key only; PostgreSQL sessions run in UTC; keyless tables stay read-only in the UI; Smart Paste compares text and runs as a single transaction) are in [DATABASE_COMPATIBILITY.md](DATABASE_COMPATIBILITY.md) and [SECURITY.md](SECURITY.md).

## Recommended next step

The model now has tools, off by default ([ADR 0017](docs/adr/0017-ai-database-tools.md)). That was step 3 of the earlier recommendation and was taken first; it is done for Claude Code. Steps 1 and 2 are still open, and the tools added verification gaps of their own. Do not widen the AI work before closing them. This is a recommendation, not a commitment.

1. **Verify what the tools shipped without.** In order of risk:
   - **Codex.** No Codex turn has run, with or without tools. Whether `codex exec` runs an MCP tool without asking, and what a turn with tools looks like in its stream, are unknown. It needs an account the service accepts. Until then the access popover says that Codex is unverified; consider refusing the tools for Codex instead of warning.
   - **The real Claude Code CLI through the window.** Done once by hand, with no automated test: one turn of Claude Code 2.1.303 through the bundled debug app on the end-to-end PostgreSQL database — two `run_select` calls, a correct answer, a proposal that changed nothing until it was approved and then exactly the proposed row ([TESTING.md](TESTING.md), "Results"). The end-to-end test still drives a stand-in. Not checked in that run, and still open: what the real CLI reports as available in a turn with tools (that no built-in tool exists), and that `--setting-sources ""` kept the user's instruction files out.
   - **The paths the end-to-end test does not take**: a query tab in front and no tab in front, rows on MySQL and the "Structure" level on PostgreSQL (the `agent-mysql` stage now covers MySQL at "Structure" with a table tab in front), a Production-labelled connection (the two warnings), a read-only and a closed connection at approval, Stop of a running proposal, a failing statement in a proposal, "Clear log". The fixtures and the stand-in exist; most of these are additions to the script.
   - **Small things the documentation pass found**: the reading tool and an approved proposal resolve unqualified names through the session's `search_path`, not the schema of the tab in front (the instructions for a turn with tools now tell the model to write the schema on PostgreSQL; the resolution itself is unchanged and nothing enforces the rule); the 30-second limit of the reading tool has no test.
2. **Close the verification gaps of the SQL console.** It is still the riskiest surface, and it is now also what runs an approved proposal: the impact guard, Stop and the statement-by-statement commit are the console's. Stop, a lost connection, the Production confirmation and PostgreSQL in a query tab are now exercised through the window (2026-11-20); "Roll back and close", the disconnect refusal and running a selection are not. In the same pass decide the open hardening questions listed under Phase 4 "Remaining" (transaction state from the server instead of the text; a read-only refusal that typed SQL cannot switch off). The second no longer blocks the AI's reading tool, which got its own guarantee (one statement, prepared by the server, in a read-only transaction); it remains open for query tabs.
3. **Finish the first slice of the chat.** Decide what to do about Codex's shell tool; add a version check; fix the small things listed under Phase 5 "Remaining" (the schema of an opened query tab, masking literals other than passwords in the active query).

After that, the next step for the AI is per-column redaction — rows can now leave the machine, cut for length only — and a policy per connection for what the AI may do.

Files open in Smart Paste (CSV and workbooks, read by `table_file` with `csv` and `calamine`); a file of more than 10,000 rows is imported in batches with a report of the lines not written (2026-11-20, [ADR 0027](docs/adr/0027-large-imports-in-batches.md)). Object editing with DDL preview is the larger remaining Phase 4 item; its first slice, the forms for a database (create, edit, rename, drop), is done (2026-11-19), and the forms for tables, indexes and views can follow on the same rule ([ADR 0019](docs/adr/0019-schema-changes-through-forms.md)). The largest Phase 2b items still open (SQL Server, TLS verification) still wait on test infrastructure that is not available (see the blockers below). Phase 2b items that need none of it — cancelling browse queries with the console's canceller, keyset pagination — can be taken alongside.

## Phase 4 — SQL and schema: partial

Done (MySQL and PostgreSQL; evidence in [TESTING.md](TESTING.md), design in [ADR 0015](docs/adr/0015-sql-console.md)):

- Query tabs with a Monaco editor ([ADR 0007](docs/adr/0007-sql-editor.md)), loaded as its own chunk and running under the unchanged production CSP; opened from the explorer, the command palette, ⌘T or the "+" button after the last tab (2026-11-19); text saved per tab and restored with the workspace.
- Execution on one dedicated connection per tab over the simple/text protocol (the answer to the open question of [ADR 0004](docs/adr/0004-server-side-text-rendering.md)): run the selection or the whole script, statement by statement, several result sets, exact text values, a Messages list with status, kind, rows and time.
- Dialect-aware statement splitting and classification in the backend.
- Safeguards: confirmation before destructive statements (every non-read statement on Production), an impact guard that rolls back a row-changing statement above the connection's row threshold, a row cap per result, Stop, the first error stops the script.
- Transactions the user opens: tracked, left alone by the guard, flagged on the tab, protected by the same guards as staged edits. MySQL autocommit is read from the server.
- A lost connection is reported and replaced on the next run; closing a tab or disconnecting interrupts a running statement.
- Export of a result to CSV, JSON and XLSX, written by the backend through the native Save dialog.
- History per connection in the local store, with password literals masked (single- and double-quoted); a connection's history is deleted with it.
- Completion (table names, columns, keywords) and formatting.
- Run the statement at the cursor (⇧⌘↵, or the menu beside Run), marked in the editor's margin when the script has several.
- Saved scripts per connection in the local store: ⌘S names a query tab's text and later writes it back; a list to open, rename and delete them; a tab says when its text differs from the saved script and asks before closing.

Verified in the backend on both engines; through the UI on MySQL only.

Done, the first slice of object editing (2026-11-19; design in [ADR 0019](docs/adr/0019-schema-changes-through-forms.md)):

- New database: "New database…" in the menu of a connected MySQL or PostgreSQL connection. A form with the name and the engine's options (character set and collation; owner, template and encoding), its lists read from that server; the exact `CREATE DATABASE` statement shown before it runs, built by the one function that also runs it; a read-only connection refused; the server's own message shown when it refuses. Not offered for SQLite. Verified in the backend on both engines (unit and live tests); through the UI in the end-to-end stage `new-database`, in dev mode ([TESTING.md](TESTING.md), "Results — 2026-11-19").
- Database menu (the same day, on the same rule; ADR 0019, section 7): "Edit database…" and "Drop database…" on a database of a MySQL or PostgreSQL connection. Edit changes the default character set and collation (MySQL) or the name and the owner (PostgreSQL), sends only what differs, and shows the `ALTER DATABASE` statements that will run. Drop shows what the database holds and the statement, and runs only after the name was typed — checked again in the backend. The server's own databases, the database a PostgreSQL connection is opened on and read-only connections are refused. Beside them: "Open SQL file…" (a UTF-8 file of up to 1 MB into a new query tab, nothing run) and, on MySQL, a Flush submenu of four fixed statements. Verified in the backend on both engines (unit and live tests); through the UI in the end-to-end stages `database-edit` and `database-drop`, in dev mode ([TESTING.md](TESTING.md), "Results — 2026-11-19 (Database menu)").
- Table menu (2026-11-20, on the same rule; ADR 0019, section 8): on a table, a view or a materialized view of a MySQL, PostgreSQL or SQLite connection, "Definition…", "Rename…", "Empty table…" (tables only) and "Drop table…" / "Drop view…". The definition is read-only text to copy or to open in a query tab: the server's `SHOW CREATE` on MySQL, the text in the file with its indexes and triggers on SQLite, and on PostgreSQL text put together from the catalogue, which the dialog says and whose limits it names. Rename, Empty and Drop show the one statement that will run, built by the function that runs it, without `IF EXISTS` or `CASCADE`; emptying and dropping run only after the name was typed — checked again in the backend. Read-only connections are refused. Verified in the backend on the three engines (unit tests, live tests on both servers, a SQLite test); through the UI in the end-to-end stages `table-definition` and `table-drop`, in dev mode, on a MySQL table and for the definition of a PostgreSQL table ([TESTING.md](TESTING.md), "Results — 2026-11-20 (Table menu)").
- Views through a form (2026-11-20; ADR 0019, section 9): "New view…" on a MySQL or SQLite database, a PostgreSQL schema and the "Views" group, and "Edit view…" on a view. The form holds the view's query alone, in the editor of a query tab; the backend writes `CREATE VIEW … AS` around it (`CREATE OR REPLACE VIEW` for an edit on MySQL and PostgreSQL; on SQLite `DROP VIEW` then `CREATE VIEW` in one transaction) and the form shows that statement before it runs. The query is the user's own SQL, so it must be exactly one statement that reads, by the text check of the AI's query tool; "Preview rows" runs it on that tool's read-only path, 100 rows and 15 seconds at most. The edit form opens on the query as the server keeps it (MySQL: its own rewriting). Read-only connections are refused; no typed confirmation. Verified in the backend on the three engines (unit tests, live tests on both servers, a SQLite test); through the UI in the end-to-end stage `view-new`, in dev mode, on MySQL only ([TESTING.md](TESTING.md), "Results — 2026-11-20 (Views through a form)").

Done, users and privileges (2026-11-20; design in [ADR 0023](docs/adr/0023-users-from-templates.md); not in the brief's phase plan, placed here beside the forms of ADR 0019):

- "Users and privileges…" in the menu of a connected MySQL or PostgreSQL connection: the server's accounts, marked where they are the server's own, the one in use, a superuser or locked; what one may do, read-only — MySQL's own `SHOW GRANTS` text, or a PostgreSQL role's attributes, memberships and access to each database. "New user…" from a template instead of a privilege editor: an application user for one database, a read-only user for one database, or no privileges yet, with a password that can be generated; the statements shown before they run, built by the one module that runs them, with the password masked unless "show" is on; what was created undone when a later step fails. "Change password…" and "Drop user…" (the account typed, checked again in the backend). The server's own accounts, the account in use and a PostgreSQL superuser are refused; so is a read-only connection. The quoting of names, hosts and passwords is the core of it ([SECURITY.md](SECURITY.md), "Users and privileges"). Verified in the backend on both engines (unit tests; live tests that use the new accounts); through the UI in the end-to-end stages `users` and `user-new`, in dev mode, on MySQL only ([TESTING.md](TESTING.md), "Results — 2026-11-20 (Users and privileges)").

Remaining:

| Item | Notes |
|---|---|
| SQL console: verification gaps | (Stop, a lost connection, PostgreSQL and the Production confirmation are covered through the UI since 2026-11-20.) Completion, formatting, the Save dialog, restoring a tab's text after a relaunch; results near 100,000 rows ([TESTING.md](TESTING.md) gaps) |
| SQL console: hardening | Transaction tracking is textual (procedures, `XA`, a MySQL deadlock and non-DDL implicit commits are not seen; the exception for `CREATE` / `DROP TEMPORARY TABLE` has no test against a server); the confirmation and the impact threshold are applied by the UI, not enforced by the backend; a read-only connection can be switched back by typed SQL; history has no off switch, and its password mask is a heuristic ([SECURITY.md](SECURITY.md), SQL console) |
| Saved scripts: beyond the first slice | Scripts belong to one connection and live only in the local settings database: no file on disk, no folders, not listed in the explorer or the command palette, not copied when a connection is duplicated |
| Alias-aware completion | Today: loaded table names, columns of tables named in the text, keywords. Inline error markers are not built either |
| Streaming, and results or exports beyond 100,000 rows | Results are held in memory, capped at 100,000 rows; a capped result cannot be continued. Sorting and filtering a result are not available |
| Switching database inside a PostgreSQL tab | A PostgreSQL tab is bound to the database it was opened on |
| Query parameters | Built 2026-11-21 ([ADR 0029](docs/adr/0029-explain-and-query-parameters.md)): `:name` values asked before a run and written in as literals of the engine. Remaining: parameters in saved scripts, typed per parameter in the script itself |
| Structure compare | Built 2026-11-21, the report ([ADR 0030](docs/adr/0030-structure-compare.md)). Remaining: the statements that make B like A (by the table form's rules, reviewed before they run), column order, table options, checks, triggers and routines, view definitions |
| EXPLAIN view | Built 2026-11-21 ([ADR 0029](docs/adr/0029-explain-and-query-parameters.md)): the server's own plan of the statement at the cursor, whole-table reads marked, and a measured run of a read. Remaining: a plan diagram, comparing two plans |
| Object editing (table, index, view) with DDL preview | Started with the forms for a database (create, edit, drop), the table menu (definition, rename, empty, drop) and the view form (create, change the query), all above. The new-table form and the change form (rename, drop, add and change columns — type, NULL, default, comment; drop and make indexes and foreign keys) are built (2026-11-20, [ADR 0025](docs/adr/0025-new-table-form.md)). Remaining: the primary key; column order; other forms that change a table's keys, indexes and options; dropping an index; for a view, what the form leaves out (a visual query builder; MySQL's algorithm, definer and security options; the check option; editing a materialized view); for a database, the options the forms leave out (PostgreSQL locale / `LC_COLLATE` / `LC_CTYPE` / ICU, tablespace, connection limit, `IS_TEMPLATE`; MySQL `ENCRYPTION` and `READ ONLY`). Until then that DDL can be typed in a query tab |
| New database: follow-ups and gaps | A record of what was created (it is in neither the SQL history nor a log); a typed confirmation on a Production-labelled connection, which today gets a warning and a danger-styled button only. Not verified: the bundled app, a read-only or Production-labelled connection through the UI, an account without the privilege, Thai and the dark theme, MySQL other than 9.3.0, MariaDB, PostgreSQL other than 16.13 |
| Database menu: follow-ups and gaps | A record of what was changed or dropped (neither the SQL history nor a log has it). Tests of the commands' own checks: the read-only refusals, the typed name compared in the backend, and closing the consoles of query tabs that are open on the database. A drop or a rename while another client is connected to a PostgreSQL database (the server refuses; not tried). The Edit and Drop items are still in the menu of PostgreSQL's `postgres` database, where only the form refuses. Not verified through the UI: an owner change, the Flush kinds other than Status, a read-only or Production-labelled connection, Thai and the dark theme, the bundled app. Open SQL file: the 1 MB limit, the refusal of a file that is not UTF-8 and the byte-order mark have no test; a larger file, or one in another encoding, cannot be opened |
| Table menu: follow-ups and gaps | The PostgreSQL definition is PuriCat's own reconstruction: a `serial` column prints as `DEFAULT nextval('…')` without its sequence, the options of an identity sequence are not printed, a partition prints as a plain table and not as `PARTITION OF`, `PARTITION BY` has no test, and owner, grants, row-level-security policies, storage parameters and inheritance are left out; a foreign table, listed under Tables, has no definition (read from the code). A record of what was renamed, emptied or dropped (neither the SQL history nor a log has it). Tests of `apply_table_change`'s own checks: the typed name, the read-only refusal. Not verified through the UI: SQLite, views and materialized views (since the view form's end-to-end stage, one view has been dropped there: "Drop view…" on MySQL); a rename, an empty or a drop on PostgreSQL; "Copy"; unsaved edits holding a form back; a read-only or Production-labelled connection; Thai and the dark theme; the bundled app. Tables of the server's own databases and schemas have the same menu: nothing is protected by name. No Stop for a statement that waits on a lock |
| Views through a form: follow-ups and gaps | The query rule is the reading tool's text check, which is stricter than a view needs: a query with `FOR UPDATE`, with the word `INTO`, with a MySQL version comment, with one of that check's function names anywhere in its text, or — on SQLite — with a semicolon inside a string is refused, and such a view has to be typed as SQL. An edit writes the statement anew: on MySQL it names no algorithm, definer or security option, and on SQLite the view is dropped first, and its `INSTEAD OF` triggers go with it (neither is in a test). A record of what was created or replaced (neither the SQL history nor a log has it). A test of `save_view`'s own read-only refusal. Not verified through the UI: PostgreSQL and SQLite; "New view…" from a schema and from the "Views" group; a read-only or Production-labelled connection; a preview that fails, the "query changed since this preview" state, the 100-row limit, the 15 seconds; a refusal by the server on save; real typing and the suggestion list in the form's editor; an open tab of an edited view reading again; Thai and the dark theme; the bundled app. MySQL's answer for an account without `SHOW VIEW` has not been seen. The "Views" group of the server's own databases and schemas offers "New view…", and their views "Edit view…": nothing is protected by name. The end-to-end helper `field()` throws when a form is still loading (seen once in `database-edit`; not fixed) |
| Users and privileges: follow-ups and gaps | **The PostgreSQL server log**: `CREATE ROLE` / `ALTER ROLE` carry the password in clear, and a server that logs statements keeps it; sending a SCRAM verifier computed by PuriCat, as `psql`'s `\password` does, would close that. Not built: an editor of single privileges, role membership, host / SSL / resource-limit options, table-level privileges on PostgreSQL. A record of what was created, changed or dropped (neither the SQL history nor a log has it). Tests of the commands' own checks: the read-only refusal and the typed name. Not verified: PostgreSQL through the UI; a password change and PostgreSQL's drop refusal through the UI; Thai and the dark theme; the bundled app; read-only and Production-labelled connections through the UI; `partial_revokes` on and `standard_conforming_strings` off on a server; MariaDB and other server versions; an account that may not read `mysql.user`. Escape on the screen that shows a new password returns to the list and the password is gone (read from the code) |
| Find in database: follow-ups | Built 2026-11-20 ([ADR 0026](docs/adr/0026-find-in-database.md)): a value in every table with counts per column, a result opened filtered, names. Remaining: regular expressions, views' rows, several databases at once, a search that skips tables above a size |
| Server sessions: follow-ups and gaps | Built 2026-11-20 ([ADR 0024](docs/adr/0024-server-sessions.md)): the list, stopping a query, ending a session. Remaining: server variables and status counters, sorting, a record of what was ended; not verified on MariaDB, older MySQL, accounts with fewer privileges, or PostgreSQL through the window |
| Copy rows between connections | Built 2026-11-20 ([ADR 0028](docs/adr/0028-copy-rows-between-connections.md)): into a table that exists, columns paired by name, written as a large import's batches. Remaining: creating the target table (within one engine from the source's definition; across engines a type mapping), keyset paging for very large tables, copying a whole database, SQL dump export of a table or a result |
| Import of more than 10,000 rows | Built 2026-11-20 ([ADR 0027](docs/adr/0027-large-imports-in-batches.md)): batches of 1,000 rows, stop or leave out a row that cannot be written, a report by line. Remaining: files above 64 MB (the file is read whole into memory), matching across batches, SQLite and a remote server not tried |
| SQL dump export | Not started |
| Translating backend messages | Danger reasons, the lost-connection note, "Cancelled" and the history summary are English only |

## Phase 5 — AI: partial

Done (the first slice: a chat in which the model has no tools and no database access; design in [ADR 0016](docs/adr/0016-agent-chat-without-tools.md), details in [AI_INTEGRATION.md](AI_INTEGRATION.md), evidence in [TESTING.md](TESTING.md)):

- CLI detection for Claude Code and Codex; the chat is offered only for a CLI that is installed and not known to be signed out, otherwise the panel says what is missing.
- Subprocess runner: one CLI process per turn in a process group of its own, fixed argument vector, no shell, the prompt on stdin, an empty working directory owned by PuriCat, kill-on-drop, a 10-minute timeout, Stop killing the whole group.
- Stream parsers for `claude -p --output-format stream-json` (confirmed by capture from Claude Code 2.1.303) and `codex exec --json` (start and failure lines captured from codex-cli 0.133.0; **the success lines are from the documented format and unverified against the real CLI**).
- Chat UI in the AI panel: provider switch, model selector (default, the CLI's models, any name), streamed answers rendered from Markdown as text, errors in the CLI's own words with "Try again", "New chat"; English and Thai.
- Schema context produced by the backend — names and types only, 40 tables in full and the rest by name, plus the active query tab's SQL — shown in a context inspector and kept with every sent message; a switch turns sharing off.
- "Open in query tab" for SQL in an answer: a new query tab with the text, nothing run.
- Stateless turns: the CLIs keep no session; the conversation lives in memory and is resent each turn; only the provider, the model per provider and the sharing switch are stored.
- Tests with stand-in CLIs (unit and end-to-end) and one opt-in test against the real Claude Code CLI.

Verified for Claude Code on stand-ins (unit tests; end-to-end in dev mode and against the bundled app, repeated on the build with the database tools) and by an opt-in test against the real CLI. Through the UI a turn without tools ran with a PostgreSQL context only.

Done (the second slice: database tools for the model, off by default; design in [ADR 0017](docs/adr/0017-ai-database-tools.md), details in [AI_INTEGRATION.md](AI_INTEGRATION.md), evidence in [TESTING.md](TESTING.md)):

- Three access levels next to the model selector — Off (default), Structure, Structure and rows — remembered in the settings and bound per turn to the database of the tab in front; without a table or query tab in front a turn runs without tools.
- PuriCat as the MCP server: JSON-RPC over a Unix socket that exists for one turn, in a directory only the user can enter, reached by the CLI through PuriCat's own executable started with `--mcp-bridge`. No port, no MCP library, no credential outside the app.
- Tools: `list_schemas` (PostgreSQL), `list_tables`, `describe_table`; `run_select` when rows are allowed (50 rows by default, 200 at most, cells cut at 300 characters, 30 seconds); `propose_sql`, which runs nothing.
- A reading tool that SQL cannot switch off: one statement by its text, prepared by the server first, in a read-only transaction that is rolled back, on a connection of its own.
- Proposals: stored in the backend; a card in the conversation; a review dialog with the SQL, the connection, its environment and database, the flagged statements and the guard; "Approve and run" runs it on a console of its own with the SQL console's impact guard, the row threshold read by the backend; above the threshold the statement is rolled back and running what was held back is a third confirmation; "Reject"; "Open in query tab". A read-only connection refuses the run.
- Every tool call shown in the answer as a step that opens to what was asked and exactly what the model was given.
- An activity log in the local store (third migration): row-reading queries, refused or failed reads, proposals, approvals, rejections and outcomes, with password literals masked; at most 5,000 entries; "Clear log".
- Stateless turns kept: the next turn is told in one line per item which tools were used and what became of each proposal; tool results are not resent.
- Tests: unit tests for the MCP server, the text check, the argument vectors, the stream of a turn with tool calls and the log; a live suite on both engines (`live_agent_tools`); the end-to-end stages on a stand-in CLI that is a real MCP client (PostgreSQL, and one stage on MySQL); one opt-in test with the real Claude Code CLI.

Verified for Claude Code: the tools and the read-only guarantee on MySQL and PostgreSQL below the UI; through the UI with a table tab in front, on a stand-in CLI, in dev mode and against the bundled app — on PostgreSQL at the "Structure and rows" level and on MySQL at the "Structure" level; the real Claude Code CLI through PuriCat's own server and bridge below the UI (the opt-in test), and once through the window, by hand, on PostgreSQL at "Structure and rows" — a single turn, not an automated test. **Codex: the MCP handshake only.**

Remaining:

| Item | Notes |
|---|---|
| Codex verified against the real CLI | No successful turn has been seen, with or without tools; the service refused every model tried. Until then Codex support rests on the documented stream format, and for the tools on a handshake: a tool call, and whether `codex exec` runs an MCP tool without asking, are unknown. The stream parser ignores Codex's tool items |
| Codex's shell tool | Codex keeps its own shell tool inside a read-only sandbox; no documented option was found to remove it. Decide: accept and say so in the panel, or find a way to run it without |
| Version gating | Nothing checks the CLI version; a changed option or stream format surfaces as a failed turn. Minimum versions are not established |
| Chat: verification gaps | The real CLIs through the UI in a turn without tools (the one manual turn of the real Claude Code CLI through the window had the tools on); the 10-minute timeout; the cut after 40 tables and 80 columns; the text of a MySQL context (the `agent-mysql` stage checks only the context button's label) and a query tab's context; the sharing switch, "Context sent", "New chat", "Copy", the composer's keys and IME; loading and saving the chat preferences ([TESTING.md](TESTING.md) gaps) |
| Chat: known defects and rough edges | a query tab opened from an answer carries no schema, so unqualified names from a non-`public` PostgreSQL schema do not resolve; only password literals are masked in the active query's text; the first 40 tables are taken in catalogue order, not by relevance, and foreign keys are not part of the context; switching the provider resends the conversation to the other provider |
| Conversation history | The conversation is lost when the app closes, with its tool steps and undecided proposals; one conversation at a time; no export |
| Tools: verification gaps | An automated test of the real Claude Code CLI with tools through the UI (it was done once by hand); in a real turn through the window, what the CLI makes available besides PuriCat's tools and that `--setting-sources ""` keeps the user's instruction files out (neither was looked at in the manual run, and no test asserts either); the tools through the UI with a query tab in front or no tab in front, with rows on MySQL, and at the "Structure" level on PostgreSQL; the Production warnings; a read-only or closed connection at approval; Stop of a running proposal; a failing proposal statement; the 30-second query limit; "Clear log" and the log's size cap through the UI; the tool stages in Thai and the dark theme in the committed end-to-end test (looked at by hand once) ([TESTING.md](TESTING.md) gaps) |
| Tools: Unix only | The socket and the bridge use Unix domain sockets. On other platforms a turn with tools fails with a message; a transport for Windows is not designed |
| Tools: limits of the read-only guarantee | It is about writing through SQL: a function with effects outside the transaction can be called if the account may call it, and the list of refused function names matches the plain spelling only. On MySQL a query can name another database the account can read. An account without write privileges remains the strong control |
| Tools: rough edges | The level is one global setting and a UI rule (the backend takes the scope from the web view); no per-connection policy; proposals live in memory; statements of a proposal are committed one by one; "Run without the limit" lifts the limit for the held statement and for every statement after it (the confirmation shows them all); the reading tool and an approved proposal resolve unqualified names through the session's `search_path`, not the tab's schema (the instructions for a turn with tools ask the model to write the schema on PostgreSQL; nothing enforces it); step order in an answer is best effort; any process of the same OS user that finds the socket during a turn can call the tools |
| Context redaction | Not started: columns marked sensitive, sample rows on request, pinning, a scope the user can narrow. With "Structure and rows" the rows the model reads are sent as the database returned them, cut for length only |
| Translating backend messages | The chat's own error messages are English only; so are, in the Thai UI, the reason a tool step failed, the note on a flagged statement, the row count on a query step and the detail line of an activity-log entry |

## Phase 6 — Backups: partially complete

Done (2026-11-19, [ADR 0021](docs/adr/0021-backups-with-dump-tools.md)):

- Tool detection and version checks; a manual backup of one MySQL or PostgreSQL database from its menu, into a folder chosen in the system's dialog, with the size so far and a Stop button. A file is kept only after the tool's closing line was seen or `pg_restore` listed the archive.
- Scheduled backups, every day or on chosen days of the week: a per-user LaunchAgent starts the app's own executable as a runner (not a separate helper, see the ADR), also while the app is closed. A missed time is made up for once. The dialog shows a next time only when the runner is installed.
- Retention by count for scheduled backups, the history of every run, a system notification when a scheduled run fails.

Done (2026-11-19, [ADR 0022](docs/adr/0022-restore-into-a-new-database.md)):

- Restore, first slice: a backup of the history is loaded into a database PuriCat creates for it on the same connection, with the vendor's client installed next to the dump tool. A name that is taken is refused, so nothing that exists is replaced. The file must still have the recorded size and be whole. PostgreSQL loads in one transaction; MySQL cannot, and the dialog says so before and after.

Remaining:

1. **Verification beyond one pair of versions**: MariaDB, MySQL 5.7 and 8.x servers, a server that needs a password or enforces TLS, a large database, a scheduled run from an installed release. None of these has been tried, for a backup or for a restore.
2. The rest of the restore workflow with the safety rules in [BACKUP_RESTORE.md](BACKUP_RESTORE.md): over an existing database (the name typed; on Production a fresh backup first), onto another connection, a file PuriCat did not make. With it: a checksum of every backup in the history (today a changed file is known by its size only), a record of restores, and a stronger check of a PostgreSQL archive than `pg_restore --list`, which reads the table of contents at the front of the file and so accepts an archive whose data was cut (found while writing the restore tests; a load of such a file fails and loads nothing).
3. Encryption of backup files.
4. An overview of every database's backups and schedules (today each database has its own dialog), a time limit for a scheduled run, several databases in one job.
5. SQL Server strategy, clearly labelled as server-side; SQLite files.

## Phase 7 — Public beta: not started

- Security hardening and an independent review; dependency audit in CI.
- Accessibility and contrast audit; performance work on large tables.
- macOS signing and notarization: done (releases since v0.1.0). Signed in-app updates: built ([ADR 0020](docs/adr/0020-in-app-updates.md), 2026-11-19), verified against stand-in servers, and once for real: an installed 0.3.1 updated itself to 0.4.0 through GitHub (2026-11-19). Remaining: what the old process offers a screen reader between the install and the restart (it did not answer the accessibility API in that one run), a review of the hardened runtime, release notes in the update dialog, looking for an update again while the app stays open.
- Onboarding, privacy policy, release notes, generated third-party notices.
- Reproducible release process. Windows follows after macOS stabilises.

## Blockers and decisions needed from the product owner

| Decision | Needed for | Why it blocks |
|---|---|---|
| The pricing model | Decided on 2026-11-16: PuriCat is free for anyone to use, and open source under MIT ([LICENSE](LICENSE), [LICENSES.md](LICENSES.md)) | No longer open |
| Signing secrets on the repository | Done on 2026-11-17: the owner added the six `APPLE_*` secrets, and a hand-started run of the release workflow produced a signed and notarized download | No longer open. v0.1.0 itself was signed and notarized by hand (`scripts/release-mac.sh`) before that. The bundle identifier was set to `com.purivaro.puricat` for the first public release, following the owner's other app; changing it later orphans users' settings |
| AG Grid Enterprise licence, or stay with the custom grid | Only if the remaining Phase 3 grid validation fails | Editing, single-range selection and paste are now built on the custom grid; the question returns only if its performance or multi-range validation fails ([ADR 0006](docs/adr/0006-data-grid.md)) |
| A way to run a disposable SQL Server (Docker or a test server) | Phase 2b | Done on 2026-12-10: SQL Server 2022 in Docker (Colima) on the development Mac ([TESTING.md](TESTING.md)). A server on Windows to test against is still wanted |
| Hosting for the update channel | Phase 7 | The signed-update design depends on where artifacts and manifests are served |

Not a product decision, but also needed: a TLS-enforcing MySQL and PostgreSQL test server for Phase 2b verification (SSH is tested against the system's own `sshd`, started by the tests), and a first CI run.
