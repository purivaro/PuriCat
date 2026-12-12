# 0042 — A table copied into another database of the same kind

## Status

Accepted. Asked for by the owner on 2026-12-12, from the list of what Navicat has and PuriCat does not ("copy rows, creating the target table"). This is the first slice: one table, one engine. Copying a whole database is the next. Verification is recorded in [TESTING.md](../../TESTING.md), "Results — 2026-12-13 (copy a table)".

## Context

"Copy rows to…" ([ADR 0028](0028-copy-rows-between-connections.md)) writes into a table that exists, pairing columns by name. It leaves creating the target for later: within one engine the source's definition could be repeated, while across engines it needs a type mapping. Its data path sends values as text through Smart Paste and skips binary and spatial columns. That is right for a table someone else designed, but it loses data in a table copied whole.

The SQL export ([ADR 0041](0041-sql-export-of-a-table.md)) already has the parts a copy needs:
- the definition, split around the rows;
- a page reader that reads every value whole;
- the literals and session settings that load those values back as they were.

## Decision

1. **"Copy table to…" in a table's menu** on MySQL, PostgreSQL and SQLite. The target is a database on any connection of the same engine: this server, another one, or another SQLite file. The table's own database is not offered. The table keeps its name, and on PostgreSQL its schema.

2. **What will run is shown before anything runs**, worked out by the backend:
   - the statements before the rows;
   - a line for the rows (with the server's estimate when there is one);
   - the statements after the rows.

   "Rows" can be switched off, for the table alone.

3. **Refused before anything runs**, with the reason:
   - a target engine other than the source's (Copy rows to… is for that);
   - a name the target database (or schema) already has;
   - on PostgreSQL, a target database without the schema;
   - a foreign key that refers to a table the target does not have, so that the copy is never left pointing at nothing. A reference to the table itself is fine; a reference to another MySQL database must find that database and table on the target.

4. **The export's order and data path**:
   - On PostgreSQL the sequences the defaults draw from, then the table, its keys, checks and comments, in one statement batch (all or nothing). MySQL and SQLite make the table in one statement.
   - The rows, 1,000 a page in key order, read with the export's reader and written as its multi-row `INSERT`s. Each page loads in one transaction under the export's session settings: MySQL's `sql_mode`, foreign key checks and UTC `time_zone`; PostgreSQL's standard strings; SQLite's foreign keys off. On MySQL and SQLite this runs on a connection of its own that is closed afterwards, so the settings never stay behind in the pool.
   - After the rows, each statement on its own: foreign keys (PostgreSQL), indexes and triggers (PostgreSQL, SQLite), and on PostgreSQL the sequences set past the rows copied. One the target refuses (a trigger whose function the target lacks) is listed with the reason, and the rest still run.

5. **Safety, as the other forms**: a read-only target connection is refused; a Production-labelled target gets a warning and a danger-styled button.

6. **Stop, or a failure once the table is made**: the table stays with the rows copied so far, without its foreign keys, indexes and triggers, and the form says so. To start again, drop it from its menu.

## Alternatives considered

| Option | Why not |
|---|---|
| A "create the table" choice inside Copy rows to… | Two data paths with different rules in one form: pairing columns and matching keys against a table that is about to be made from the same columns |
| Building the target through the table form's builder ([ADR 0025](0025-new-table-form.md)) | It writes only the types and defaults its form offers (no `ENUM`, expression defaults, collations, generated columns), and refuses a backslash in a default |
| Another engine, with a type mapping | A design of its own (MySQL `TINYINT(1)`, `ENUM`, `JSON`; PostgreSQL arrays, `uuid`, identity) |
| Another name or another PostgreSQL schema | PostgreSQL's index, constraint and sequence names are the source's and would clash in the same schema; its indexes and triggers name the table with its schema. Renaming them is rewriting the server's own text |
| Dropping the table when a copy stops | The rows copied so far are kept for the user to look at; dropping is a choice the table's menu already offers |

## Consequences

- MySQL's foreign keys are inside its `CREATE TABLE`, which runs with the target's checks on: the tables they refer to are there (point 3). The rows then load with the checks off. Its triggers are not copied (`SHOW CREATE TABLE` has none), as in the export.
- On PostgreSQL a trigger names its function, which belongs to the schema and is not copied. Where the target lacks it, the trigger is listed as refused. The serial sequences are made with `IF NOT EXISTS`: one of the same name already in the target schema would be shared.
- The pages are separate reads, not one snapshot, as in the export.
- Four IPC commands with a token (`table_copy_start`, `_page`, `_finish`, `_abandon`) and `plan_table_copy`.

## Licensing

No new dependencies.
