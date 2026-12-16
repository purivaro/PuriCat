# 0049 — Restoring a backup over a database that exists

## Status

Accepted. The owner chose this on 2026-12-12, from the gap list against Navicat ("Backups: restore over an existing database; encrypted backup files"). It was started on 2026-12-14 ("ทำต่อ"). The second half of that item, encryption, is [ADR 0052](0052-encrypted-backups.md). This ADR builds on [ADR 0022](0022-restore-into-a-new-database.md), the restore into a new database, and follows the rules [BACKUP_RESTORE.md](../../BACKUP_RESTORE.md) set for this case. Verification is recorded in [TESTING.md](../../TESTING.md), "Results — 2026-12-14 (restore over a database)".

## Context

A restore into a new database ([ADR 0022](0022-restore-into-a-new-database.md)) replaces nothing. That covers getting a row back and checking a backup. It does not cover the commonest reason for having a backup: putting a database back as it was. Until now that meant the vendor's tools, by hand.

[BACKUP_RESTORE.md](../../BACKUP_RESTORE.md) set the rules for a restore over a database:

- the default target is never the source database;
- the database's name must be typed;
- on Production, a fresh backup is offered first;
- an AI agent cannot start a restore without the same approval as any other change;
- a file PuriCat did not create is treated as an untrusted SQL script.

How the replacing is done had to be decided. It was decided from PuriCat's own backup files, which were read before any choice was made:

- **MySQL.** A dump from `mysqldump` drops each object before it creates it: `DROP TABLE IF EXISTS` before every table, `DROP VIEW IF EXISTS`, `DROP FUNCTION` / `DROP PROCEDURE IF EXISTS`, and `DROP EVENT IF EXISTS`. A table's triggers go with the table. The dump also turns foreign key checks off while it loads.
- **PostgreSQL archive.** `pg_restore --clean --if-exists --single-transaction` drops each object of the archive before it recreates it, inside the load's one transaction. This was tried against a changed database:
  - When the database's rows had been changed, the load replaced them.
  - When a table made after the backup sat in a schema that the archive drops, or a view made after the backup read a table of the archive, the server refused the drop. The whole load was then undone, and the database was left exactly as before.
- **PostgreSQL SQL dump.** `pg_dump` writes no drops. Loaded over a database, it stops at the first object that is already there.

## Decision

### 1. Load over the database; the backup's own statements replace

- **What is replaced.** On MySQL the dump is loaded into the database, as for a new one. On PostgreSQL the archive is loaded with `--clean --if-exists` added. Each table, view and routine in the backup replaces the one of the same name, rows included.
- **What is left as it is.** Whatever the backup does not hold stays: a table created after the backup is still there.
- **The database itself is not touched.** It is not dropped or created, so its owner, grants, settings and character set stay as they are.
- **PostgreSQL is all or nothing.** The drops run in the load's one transaction. A load that fails or is stopped changes nothing. A database that holds something depending on an object of the archive is refused by the server, and nothing changes.
- **MySQL cannot be undone.** A load that fails or is stopped leaves what was replaced up to then. The dialog says this before the restore runs, and the error says it again afterwards.
- **A PostgreSQL SQL dump is refused** before anything runs, with the reason. It can still be restored into a new database.

### 2. The rules, enforced in the command and not only in the dialog

- **A separate command.** `restore_over_plan` and `restore_over` are separate commands. `restore_backup`, the restore into a new database, is unchanged, and its refusal of a name that is taken is unchanged too.
- **The target is chosen, never filled in.** The dialog starts as before, in "A new database". In "A database that exists" the list starts at "Choose a database". The source database is in the list, marked as the one the backup came from, but it is not selected.
- **The name is typed.** `restore_over` compares what was typed with the target itself, so nothing but that confirmation reaches a load.
- **The target is checked again when the restore runs.** It must still be on the server and must not be the server's own database (`mysql`, `sys`, `postgres`, the templates…), and the connection must not be read-only.
- **The backup checks of [ADR 0022](0022-restore-into-a-new-database.md) still apply.** The file must be a run of this connection's history and still have its recorded size. A dump is read to its closing line, and an archive is listed, before anything loads.
- **Unsaved changes block it.** Tabs of the target database with unsaved changes or an open transaction disable Replace, as they disable a drop.
- **Afterwards, the database is read again.** The target's open table tabs and its explorer nodes reload. On PostgreSQL the session's pooled connections to that database are closed, so that nothing of the old tables is reused.

### 3. A backup of the target first, offered everywhere and ticked by default

- **What the option is.** "Back up “x” first" is ticked when the dialog opens, on every connection, not only on Production. On MySQL it is the only way back from a load that stopped half way. On both engines it is the way back from restoring the wrong backup.
- **Production.** When the option is unticked on a Production connection, the dialog says so in a warning.
- **The backup is an ordinary manual backup.** It is in the history and is never deleted by retention.
- **Where it goes.** It goes to the folder of the target's own backups, or, if the target has none, to the folder of the backup being restored. It is gzipped SQL on MySQL, and PostgreSQL's archive format on PostgreSQL, so that it can itself be restored over the database.
- **Nothing loads unless it was kept.** If the backup fails or is stopped, nothing is loaded.
- **The way back is named.** When the load then fails, the error names the file to restore to go back.

### 4. The AI tools cannot reach it

- **No tool reaches a restore.** The database tools an AI agent is given are `list_schemas`, `list_tables`, `describe_table`, `run_select` and `propose_sql`. None of them backs up or restores, and the Claude Code link serves only reading.
- **A restore is the user's alone.** It is started from the dialog, by the user.

## Alternatives considered

| Option | Why not |
|---|---|
| Drop the database, create it again, load | On MySQL a load that fails leaves an empty or half-loaded database instead of a half-replaced one. On PostgreSQL the database's owner, grants and settings are lost, and the drop needs every other connection closed |
| Load into a new database, then swap the names | MySQL has no way to rename a database; moving its tables does not move views, routines or events |
| Remove everything the backup does not hold too | It would drop what was created after the backup without listing it; whether to do that is the user's choice, and the dialog says it stays |
| `--clean` for a PostgreSQL SQL dump by changing how backups are made | Backups made until now would still have none; restoring them into a new database works |
| Run the pre-restore backup only on Production | The rule's minimum. A wrong backup restored over a development database loses work just the same |

## Consequences

- New commands `restore_over_plan` and `restore_over`; `restore::run_over` and `restore::can_restore_over` in the core; `Session::release_database`.
- A table made after the backup survives a restore over it. On PostgreSQL, a table like that inside a schema that the archive holds makes the restore fail, with the server's message, and nothing changes. The dialog says what stays; it does not list it.
- A MySQL load over a database that someone is using waits for their locks; Stop ends it.
- No migration, no new dependency, no new Tauri capability, no change to the Content-Security-Policy.

Limitations: one pair of versions only, as for [ADR 0022](0022-restore-into-a-new-database.md). Restores onto another connection and of a file PuriCat did not make are still not built. A restore over a database is not recorded anywhere except through the backup made first.

## Licensing

No new dependencies.
