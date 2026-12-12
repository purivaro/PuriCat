# 0041 — A table exported as SQL

## Status

Accepted. Asked for by the owner on 2026-12-12, from the list of what Navicat has and PuriCat does not. Verification is recorded in [TESTING.md](../../TESTING.md), "Results — 2026-12-13 (SQL export of a table)".

## Context

A backup ([ADR 0021](0021-backups-with-dump-tools.md)) copies a whole database with the vendor's dump tool, which must be installed and must suit the server. To hand one table to someone, move it to another machine, or keep it before a risky change, the choices were that or a CSV of a result, which loses the table's definition, the types, and NULL against the empty text. Navicat writes a table as a SQL file: its definition, then its rows as `INSERT` statements.

PuriCat already has both halves: a table's definition (the table menu's "Definition…", [ADR 0019](0019-schema-changes-through-forms.md) section 8), and each value as exact text read on the server (the grid's rendering).

## Decision

1. **"Export as SQL…" in a table's menu** on MySQL, PostgreSQL and SQLite; on a view it writes the definition only, since a view's rows come from its tables. SQL Server does not offer it, and the backend refuses it there.

2. **What the file holds, in order:**
   1. a comment naming the table, PuriCat's version and the time;
   2. the session settings it loads under (point 5);
   3. on PostgreSQL, the sequences the columns' defaults draw from (`CREATE SEQUENCE IF NOT EXISTS`), since the definition names them without making them;
   4. the definition, the same text as the Definition dialog gives (the "Structure" switch);
   5. the rows as `INSERT` statements of 1, 100 (the default) or 1,000 rows each (the "Data" switch);
   6. the closing settings.

3. **The table under its own name.** On MySQL and SQLite the name has no database in front, so the file loads into whichever database it is run in. On PostgreSQL the name keeps its schema, as the definition writes it, so the schema must exist where it is loaded.

4. **Every value whole**, read a page at a time on the server as text, with no preview cut:
   - binary values as hex (`X'…'`, on PostgreSQL `'\x…'`), MySQL's spatial values as hex of their stored form, `BIT` as a number;
   - on SQLite every value through `quote()`, which keeps each value's own storage class (an integer in a column without a type stays an integer). For a REAL it checks that its text reads back as the same number and writes more digits when it would not. `printf('%.17g')`, tried first, changed `1e300`;
   - MySQL's `TIMESTAMP` in UTC, computed from the stored seconds so that no time zone or change of the clocks is involved; the zero value is kept as it is. The grid's own rendering is in the reading session's zone, and a file loaded where another zone is set would move every value;
   - text with its quotes doubled, and on MySQL its backslashes escaped, for the settings the file sets.

5. **Settings the file sets while it loads.**
   - MySQL: `SET NAMES utf8mb4`; `sql_mode` `NO_AUTO_VALUE_ON_ZERO,STRICT_ALL_TABLES` (a key of 0 stays 0, backslashes escape whatever the server's default, a value that does not fit is an error, not a quiet change); foreign key checks off; `time_zone` `+00:00`. The session's own three are saved first and put back at the end, as mysqldump does.
   - PostgreSQL: `client_encoding` UTF8 and `standard_conforming_strings` on.
   - SQLite: foreign keys off, and everything in one transaction.

6. **Computed columns are left out; keys are written.** The columns the server computes from an expression are found in the catalogue: MySQL's `GENERATION_EXPRESSION`, PostgreSQL's `attgenerated`, SQLite's hidden columns 2 and 3. Identity, serial and auto-increment columns are written with their values; on PostgreSQL with `OVERRIDING SYSTEM VALUE`, and each sequence is then set past the largest value loaded. The grid's "generated" flag could not be used: it also marks identity columns. The first version used it, and lost a serial column's values; the round-trip test found it.

7. **Written in pages, moved into place when complete.**
   - The rows are read 1,000 at a time in the order of the primary key (of every column when there is none). The dialog asks for each page in turn and shows the rows written against the estimate.
   - The file is written beside the chosen path under a hidden name (`.<name>.puricat-partial`) and moved to the chosen path only when complete. Stop or an error removes it, so the chosen path is as it was.

8. **Edits not yet saved** are said not to be in the file: it holds the rows as they are in the database.

## Alternatives considered

| Option | Why not |
|---|---|
| The vendors' tools for one table (`mysqldump db table`, `pg_dump -t`) | They must be installed and suit the server ([ADR 0021](0021-backups-with-dump-tools.md)); SQLite has none; progress, Stop and the partial file would differ by engine |
| One `INSERT` per row only | Loads many times slower; offered as a choice for a file to be edited by hand |
| The whole database | A backup does that with the vendor's tool; copying a whole database is its own item in the list |
| Keyset paging | Each `OFFSET` page skips the earlier rows again, so very large tables slow down towards the end. Keyset paging is a later item in the list, for the grid too |

## Consequences

- The file loads into the same kind of database. Across engines the definition and some literals would not read.
- On PostgreSQL the definition is PuriCat's own reconstruction, with its known gaps (ROADMAP, "Table menu: follow-ups and gaps"). The file makes a serial column's sequence, but the sequence is not owned by the column.
- The pages are separate reads, not one snapshot: rows written by others during the export may be missed or repeated. A backup is the consistent copy.
- The next key after loading follows the largest one loaded on PostgreSQL and SQLite. On MySQL the definition carries the table's own `AUTO_INCREMENT` counter.

## Licensing

No new dependencies.
