<p align="center">
  <a href="README.md"><b>🇹🇭 อ่านหน้านี้เป็นภาษาไทย</b></a> &nbsp;·&nbsp; English
</p>

<p align="center">
  <img src="branding/app-icon.png" width="112" alt="PuriCat icon">
</p>

<h1 align="center">PuriCat</h1>

<p align="center">
  <b>A free database client that treats your data carefully.</b><br>
  Browse and edit MySQL, PostgreSQL and SQLite like a spreadsheet, see the exact SQL before anything is saved,<br>
  and let an AI look things up — while every change still waits for your approval.
</p>

<p align="center">
  <a href="https://github.com/purivaro/PuriCat/releases/latest/download/PuriCat-mac.dmg"><b>Download for macOS</b></a>
  &nbsp;·&nbsp; <a href="STATUS.md">What works today</a>
  &nbsp;·&nbsp; <a href="LICENSE">MIT licence</a>
</p>

![PuriCat: a PostgreSQL table next to the AI agent, which has read the data and proposed a change that waits for approval](docs/images/hero.png)

> **Early development (v0.7).** PuriCat connects to **MySQL** and **PostgreSQL** servers, browses and queries **SQL Server** databases and opens **SQLite** files, and has been tested on **macOS on Apple Silicon** only. There is no Windows or Linux build yet. Until you trust it, use it on data you can afford to lose or with a read-only account. [STATUS.md](STATUS.md) lists every feature and how it was tested.

## Download

| System | File |
|---|---|
| **macOS** 12 or newer | [**PuriCat-mac.dmg**](https://github.com/purivaro/PuriCat/releases/latest/download/PuriCat-mac.dmg) — a universal app. Tested on Apple Silicon; the Intel half has not been run |
| Windows, Linux | Not built yet |

All versions and checksums are on the [Releases](https://github.com/purivaro/PuriCat/releases) page.

### Install on a Mac

1. Open `PuriCat-mac.dmg` and drag **PuriCat** into Applications.
2. Open PuriCat. The app is **signed with a Developer ID and notarized by Apple**, so it opens like any other downloaded app: macOS asks once whether to open an app downloaded from the internet.
3. Passwords you save are kept in the **macOS Keychain**, never in a file.

**Updates.** From version 0.3.1, PuriCat looks for a newer version when it starts and shows it in the status bar; you choose when to download it and when to restart. The check is one request to github.com that says nothing about you or your databases, the download is installed only if it carries PuriCat's release signature, and the check can be switched off in the same dialog. You can also ask at any time: click the version number in the status bar, or choose **Check for Updates…** in the PuriCat menu. Version 0.3.0 and older are updated by downloading the file above again.

## What it does

### Edit tables like a spreadsheet, and read the SQL before it runs

Type in cells, add and delete rows, paste a block copied from Excel or Google Sheets, undo and redo. Columns can be **hidden and moved**: the button in the grid's top-left corner lists them, a header's right-click menu hides or moves one, or drag a header sideways; copy and paste follow the columns you see and never touch a hidden one. ⌘-click selects several ranges at once, to clear them, fill them with one pasted value, delete their rows, or filter on the values picked. A wide table can be read and edited one row at a time as a **form** (Form, at the bottom; ⌥↑ / ⌥↓ between rows), on the same staged edits as the grid. A long text or a JSON document opens whole in its own dialog (double-click the cell), where it can be read, copied and edited; JSON is laid out one member per line, with every number exactly as stored. Find rows with a **filter**: conditions on any column (⌘F), of which a row must meet all, or any one; conditions can be put in brackets together, as in *status is Cancelled and (total ≥ 9,000 or order is one of …)*. A condition can compare with one value, a range (*is between*) or a list (*is one of*) — a column copied from a spreadsheet can be pasted as the list — and can be switched off without deleting it. Or right-click a cell and choose *Filter by this value* or *Hide rows with this value*. The footer shows the server's estimate of the rows; the exact number, of the table or of the rows that match, is counted when you ask for it. A page that is slow to come can be stopped (Stop shows after a moment), and a new sort, filter or page stops the one before it: the server stops reading too. Nothing touches the database until you press Save. For deletes, larger changes and Production connections, a review shows **every statement with its values** first. Everything is saved in **one transaction**: if a row was changed by someone else in the meantime, nothing is saved.

![The review dialog: each DELETE, UPDATE and INSERT with its values, saved in one transaction](docs/images/edit-review.png)

### Smart Paste: update a table from a spreadsheet or a file

Copy rows from a spreadsheet — or open a **CSV or Excel file** — and choose INSERT, UPDATE or UPSERT. PuriCat matches the rows on a unique key and shows what will happen to each one — insert, update, already identical, or a problem — before anything runs. Rows with a problem can be left out and copied back to the spreadsheet to be fixed. A file of more than 10,000 rows is imported in batches of 1,000 rows: you choose whether a row that cannot be written stops the import or is left out, and afterwards the lines that were not written are listed and can be copied back to be fixed.

![Smart Paste: columns mapped to the table, and a preview of which rows will be inserted or updated](docs/images/smart-paste.png)

### A SQL console with guard rails

Query tabs with syntax highlighting, completion, history and export to CSV, JSON or XLSX. *Explain the statement*, in the menu beside Run, shows the server's plan with the steps that read a whole table marked, and can run the query to measure it. Write `:name` in a query and PuriCat asks for its value before it runs. Open one with the **+** button after the last tab, as in a browser, or with ⌘T: it starts on the connection and the database of the tab in front. Run the whole script, the selection, or only the statement the cursor is in (⇧⌘↵). Save a script under a name (⌘S) and open it again later from the connection's saved scripts. Each tab has its own connection. A statement that would change more rows than the connection's limit (10 by default) is **rolled back** and you are asked again; destructive statements are confirmed first; an open transaction is always visible.

![A query tab with two statements and one result tab for each](docs/images/sql-console.png)

### An AI agent that asks before it changes anything

PuriCat talks to the **Claude Code** or **Codex** command-line tool that you have installed and signed in to. It never asks for an API key or a password.

- **Off by default.** Out of the box the AI only sees table and column names, and only writes text.
- **Structure**, or **Structure and rows**: you choose whether it may look at the catalogue, or also run read-only queries (one statement at a time, in a read-only transaction, at most 200 rows).
- **It cannot write.** A change is a *proposal*: you read the SQL and see which connection and database it will run on, and PuriCat runs it only after you approve it. The row limit of the SQL console applies here too.
- **Everything is visible.** Each step opens to show exactly what the AI was given, and an activity log on your computer records every read, proposal and decision.

![The approval dialog: the proposed SQL, the connection it runs on and the guards that apply](docs/images/ai-review.png)

![The activity log: the queries the AI ran, what it proposed and what was approved](docs/images/ai-activity-log.png)

To use the agent, install [Claude Code](https://claude.com/claude-code) and sign in (`claude auth login`); PuriCat finds it by itself. Codex is supported the same way, but its tool calls have not been verified yet. What you send to the AI goes to that provider under your own account: [AI_INTEGRATION.md](AI_INTEGRATION.md) says exactly what is sent.

**Your own Claude Code sessions can work through PuriCat too.** The cable button in the AI panel opens the *Claude Code link*: turn it on, choose what each connection shares (structure, or structure and rows; a Production connection shares structure only) and tick which of its databases, and run the command it shows once in your project's folder. A Claude Code session in your editor can then look things up in those databases through PuriCat, without their passwords leaving PuriCat, and open a table or a query in a PuriCat tab for you to see: where you share rows, the query runs there read-only and Claude Code is told only how many rows came back. It can also propose a change: the proposal waits in the link panel, and runs only if you approve it there, through the same review and row limit as the AI panel's proposals; Claude Code asks PuriCat what became of it. Nothing else it sends can change data, and PuriCat asks you before a new project folder may use the link. On MySQL, PuriCat keeps a query in the ticked databases by reading its text; a view or a stored function in one of them can still read another. The link works on macOS and Linux while PuriCat is open; SQL Server connections cannot be shared yet. All three, proposals included, were tested with the real Claude Code below the window, and through PuriCat's window with a stand-in client: see [ADR 0033](docs/adr/0033-tools-for-your-own-claude-code.md).

### A new database, with its SQL in view

Right-click a MySQL or PostgreSQL connection and choose *New database…*: give it a name, pick the character set and collation (MySQL) or the owner, template and encoding (PostgreSQL) from what that server offers, and read the exact `CREATE DATABASE` statement before it runs.

The same right-click menus look after a database later on. *Edit database…* changes the default character set and collation (MySQL) or the name and the owner (PostgreSQL). *Drop database…* tells you how many tables and views are inside and stays locked until you type the database's name. *Open SQL file…* puts a `.sql` file into a new query tab without running it, and a MySQL connection has *Flush* (Privileges, Tables, Logs, Status). In each case you read the exact statement before it runs.

A table or a view has a menu of its own. *Definition…* shows the statements that would create it as it is now, to copy or to open in a query tab: MySQL's and SQLite's own text, and on PostgreSQL, which has no such statement, text PuriCat puts together from the catalogue and labels as such (`pg_dump` remains the authority). *Rename…*, *Empty table…* and *Drop table…* / *Drop view…* each show the one statement they will run; emptying and dropping stay locked until you type the name.

A view is made and changed in a form: *New view…* on a database (on PostgreSQL, on a schema) and *Edit view…* on a view. You write only the query — a `SELECT` — in the same editor a query tab has; PuriCat writes `CREATE VIEW … AS` around it and shows the whole statement before it runs. *Preview rows* runs the query read-only and shows its first 100 rows, so you can see that it is the right query before the view exists. The query must be a single statement that reads; anything else is refused. When you edit a view on MySQL, the form shows the query as MySQL keeps it, which is the server's own rewriting and not the text you typed. Creating a table or changing its columns is still done as SQL in a query tab.

A table is made in a form too: *New table…* on a database (on PostgreSQL, on a schema). Add its columns — name, type from a list, length or precision, NULL, a self-numbering id, a default, a comment — and tick the primary key. The `CREATE TABLE` statement is shown as you go and is what runs; the new table opens in a tab. *Change table…* in a table's menu renames, drops and adds columns and drops or makes indexes, all in one go; dropping a column asks you to type the table's name. *Change* on a column sets a new type, NULL, default or comment (what you leave alone stays as it is), and the same form lists the table's foreign keys, drops them, and makes new ones to another table's columns with their delete and update actions.

A MySQL or PostgreSQL connection's menu also has *Users and privileges…*: the server's accounts, and what the one you select may do — MySQL's own `SHOW GRANTS`, or a PostgreSQL role's attributes and its access to each database. *New user…* starts from what the account is for: an application user for one database, a read-only user for one database, or no privileges yet. It can generate the password, and shows the statements before they run, with the password masked unless you ask to see it; afterwards the password is shown once more to be copied, and PuriCat does not keep it. *Change password…* and *Drop user…* (locked until you type the account's name) are there too. The server's own accounts, the account you are connected as and a PostgreSQL superuser are left alone. Privileges cannot yet be granted one by one.

*Server sessions…* in the same menu lists who is connected to the server and what each session runs, for how long. A statement that runs too long can be stopped, or a forgotten session ended, after the statement that does it (`KILL QUERY`, `pg_cancel_backend`, …) is shown. A read-only connection only lists.

*Find in database…* in a database's menu (or a PostgreSQL schema's) looks for a value in every table — contains, is exactly, or starts with — reading each table once on the server and showing, as it goes, the tables and columns that hold it and in how many rows. A result opens the table showing just those rows; *Stop* ends the search at once. It can also find the tables and columns whose *name* contains some text. Nothing is changed.

*Compare structure…* on a database (on PostgreSQL, a schema) compares it with another of the same engine — local against production, say — and lists the tables each has alone and, for the tables both have, the columns, indexes and foreign keys that differ. Nothing is changed. To make one side like the other, *Script to make B like A* (or A like B) opens the statements in a query tab of the target, unrun, to be read and then run. The script adds and changes but drops no table or column; what only the target has is listed at its end, the drop statements commented out.

*Compare data with…* on a table does the same for rows: matched by the primary key with a table of the same kind on any connection, it counts the rows that are the same, only on one side, or different, shows their first keys, and opens a script that would make the other table like this one (inserts and updates; the deletes as comments) in a query tab, unrun.

*Export as SQL…* in a table's menu writes the table to a SQL file: its definition and its rows as `INSERT` statements, every value whole, which makes the same table when it is run in another database of the same kind (MySQL, PostgreSQL or SQLite). The file is written in the background with Stop, and only a complete file is put where you chose. The export, the copies of tables and the data comparison read a large table by its key, so its last pages come as fast as its first.

*Copy table to…* makes the table again, with its rows, in another database of the same kind, on the same server or another one: what will run there is shown first, and a copy that would clash with a table there or leave a foreign key pointing at nothing is refused before anything runs. *Copy tables to…* in a database's menu (a schema's, on PostgreSQL) does the same for every table at once, tables that refer to each other included; views are listed as not copied.

*Copy rows to…* in a table's menu copies its rows into a table on any connection — another database, another server, even MySQL to PostgreSQL. Columns pair up by name, the first rows are checked against the target, and the rows are then written a thousand at a time, with the same choice and report as a large import.

### Backups, by hand and on a schedule, and restores

Right-click a database → **Back up…** makes a backup with the database's own tool (`mysqldump` or `pg_dump`, which must be installed) into **a folder you choose**, and shows which tool it found and whether it fits the server. A file is kept only after it was checked to be complete; a backup that fails or is stopped leaves nothing behind. In the same dialog you can have the backup made **every day or on chosen days**, also while PuriCat is closed, and say how many to keep. Every backup in the dialog's history has **Restore…**, which loads it into a **new database** on the same connection, so that you can look at it beside the original, or **over a database that exists**: you choose it, type its name, and by default PuriCat backs it up first. Each table, view and routine in the backup replaces the one of its name; what the backup does not hold stays. On PostgreSQL a restore that fails changes nothing; on MySQL it cannot be undone, which is what the backup made first is for. Switch on **Encrypt the file** and the backup is an age file locked with a passphrase that PuriCat keeps in the Keychain; any age tool opens it with the passphrase, and a restore asks for the passphrase a file was made with when it is not the saved one. [BACKUP_RESTORE.md](BACKUP_RESTORE.md) has the details and the limits.

### SQLite files, opened carefully

Open a `.db`, `.sqlite` or `.sqlite3` file — an app's data, a project's database — without a server or an account. A new SQLite connection is **read-only**: the file is opened so that it cannot be written, until you decide to edit. PuriCat also makes the checks SQLite does not: text that is not a number is refused for a column of numbers, instead of being stored without a word. [What works for SQLite, and its limits](DATABASE_COMPATIBILITY.md#sqlite--a-database-file).

### A database behind another computer, through SSH

Turn on *Connect through an SSH server* in a connection and give the server: a host name, an address or an alias of your `~/.ssh/config`. PuriCat opens the tunnel with your computer's own `ssh`, so your keys, your agent and your SSH settings apply as in a terminal. It uses keys only and never asks for an SSH password. The first time, it shows the server's key fingerprint for you to compare with the one the server's administrator gives you, and connects only after you trust it; a server whose key has changed is refused. A server you reach through a jump host (`ProxyJump`) is trusted once in Terminal instead (`ssh` to it and accept its key), because PuriCat could only read its key directly. When the tunnel drops (the network, the Mac sleeping, the server restarting), PuriCat opens it again on your next action, on the same connection; the action that met the drop is not repeated.

### SQL Server: browse and run T-SQL

Connect to SQL Server 2012 or later with a SQL Server login, directly or through SSH, and browse its databases, schemas, tables and views: rows page by page, sorted, filtered with the conditions of the other engines (each value compared in the column's own type, so `1.5` finds `1.50`), a long value in full, an exact count, and the definition of a table or a view (a view's own text; a table's put together by PuriCat from the catalogue, with its keys, foreign keys, indexes and triggers, and what the account may not read marked). Query tabs run T-SQL: the script is split into batches at `GO` lines and sent batch by batch, as SQL Server's own tools do; `PRINT` output and every error with its line in the script are shown; a batch that changes more rows than the connection allows is rolled back first, as on MySQL and PostgreSQL; and Stop works. Editing in the grid and the other tools come later, and the menus offer only what works. SQL Server has no read-only session for PuriCat to ask for, so where nothing should change, use an account that can only read, such as a member of `db_datareader`. [What works for SQL Server, and its limits](DATABASE_COMPATIBILITY.md#sql-server--browsing-adr-0032) · [query tabs on SQL Server](DATABASE_COMPATIBILITY.md#sql-server--query-tabs-adr-0034) · [filters on SQL Server](DATABASE_COMPATIBILITY.md#sql-server--row-filters-adr-0035) · [definitions on SQL Server](DATABASE_COMPATIBILITY.md#sql-server--definitions-adr-0036).

### Procedures, functions and triggers in the explorer

Under a database (or a schema) "Routines" and "Triggers" sit beside the tables and views. A click shows the routine's text, to read, copy or open in a query tab; PostgreSQL's functions that share a name are told apart by their arguments.

### What a table is tied to

A table's Structure view shows more than its columns: what the server keeps about it (engine, size, owner, comment, when it was made), its foreign keys and the tables that refer to it, the views and procedures that use it (for a view: what it reads), its triggers and its definition. A related table or view opens in its own tab with a click. Where the server keeps no record of what a view reads (SQLite, older MySQL, MariaDB), the views' text is read instead, and the view says so.

### Groups and colours for connections

Connections can be put in groups (folders of the explorer, which fold and stay folded) and given one of nine colours, shown beside the name, on the connection's tabs and in the title bar. Both are set from the connection's menu or its dialog, and neither closes an open connection.

### English and Thai, light and dark

![The same screen in Thai with the dark theme](docs/images/thai-dark.png)

## Built to be safe

- **Passwords stay in the macOS Keychain.** They are never written to PuriCat's settings or logs, and never sent to the AI.
- **No telemetry.** PuriCat's own code opens no connection except to your databases. The AI panel starts the CLI you installed, and that tool talks to its provider.
- **Environment labels.** Mark a connection as Development, Staging or Production; Production adds confirmations. A connection can also be opened read-only, enforced by the server.
- **Exact values.** Numbers, dates and JSON are shown as the server renders them: no rounding of a `DECIMAL`, no loss beyond 2^53.
- **The AI never holds your credentials.** Its tools run inside PuriCat on the connection you already opened, for the length of one answer.

The threat model, and the limits of each of these, are in [SECURITY.md](SECURITY.md).

## Not there yet

Editing SQL Server tables in the grid, and Windows or Linux builds, are planned but not built. The [roadmap](ROADMAP.md) has the order.

## Build from source

You need Rust 1.85 or newer, Node.js 22 or newer and pnpm 10, on macOS 12 or newer with the Xcode Command Line Tools.

```sh
pnpm install
pnpm tauri dev      # run the app (the first build takes several minutes)
pnpm tauri build    # make PuriCat.app and a .dmg
pnpm check          # type-check, unit tests, cargo fmt, clippy, cargo test
```

Tests against real MySQL, PostgreSQL and SQL Server servers and real SQLite files, and the end-to-end test that drives the real window, are described in [TESTING.md](TESTING.md).

A release is made by pushing a tag such as `v0.2.0`: [`.github/workflows/release.yml`](.github/workflows/release.yml) builds the universal macOS app and attaches it to the release. It also publishes the package and the manifest that installed apps update from, signed with the key in the `TAURI_SIGNING_PRIVATE_KEY` secret ([ADR 0020](docs/adr/0020-in-app-updates.md)); a tagged build fails without it. If the Apple signing secrets (`APPLE_CERTIFICATE`, `APPLE_CERTIFICATE_PASSWORD`, `APPLE_SIGNING_IDENTITY`, `APPLE_ID`, `APPLE_PASSWORD`, `APPLE_TEAM_ID`) are set on the repository, the app is signed and notarized; without them (in a fork, for example) it is only ad-hoc signed. [`scripts/release-mac.sh`](scripts/release-mac.sh) makes the same download by hand on a Mac that has the Developer ID in its keychain; v0.1.0 was published that way, before the secrets were set.

```
crates/core/   puricat-core: database adapters, the write planner, Smart Paste, the file reader, the SQL console,
               the AI chat runner and the tools it serves (no Tauri dependency)
src-tauri/     the Tauri app: IPC commands, app state, bundle configuration
src/           the React frontend
e2e/           the end-to-end test: runner, script, SQL fixtures, stand-in AI CLIs
docs/          decision records (docs/adr) and the screenshots on this page
```

## Documentation

| Document | Contents |
|---|---|
| [STATUS.md](STATUS.md) | Every feature, and how it is known to work |
| [ROADMAP.md](ROADMAP.md) | What comes next |
| [SECURITY.md](SECURITY.md) | Threat model, credentials, TLS, the SQL console, the AI |
| [AI_INTEGRATION.md](AI_INTEGRATION.md) | How the AI CLIs are run, what is sent, the database tools |
| [DATABASE_COMPATIBILITY.md](DATABASE_COMPATIBILITY.md) | Engines, versions and features |
| [ARCHITECTURE.md](ARCHITECTURE.md) | Components, data flow, IPC surface |
| [TESTING.md](TESTING.md) | Test layers, commands, results and gaps |
| [REQUIREMENTS.md](REQUIREMENTS.md) | Requirements and acceptance criteria |
| [docs/adr/](docs/adr/README.md) | Architecture decision records |
| [LICENSES.md](LICENSES.md) | Licences of the libraries PuriCat uses |

## Licence

PuriCat is free and open source under the [MIT licence](LICENSE). Use it, share it, change it.

The screenshots on this page were taken from a debug build running against a demo database. The AI answers in them are real answers from Claude Code.
