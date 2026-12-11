# 0030 — Structure compare: one catalogue read per side, compared without the server

## Status

Accepted. Two slices built: the report (decisions 1–4), and a script that makes one side like the other (decisions 5–10, 2026-12-11). Verification is recorded in [TESTING.md](../../TESTING.md), "Results — 2026-11-21 (structure compare)" and "Results — 2026-12-11 (structure compare, part 2: the script)".

Verified on MySQL 9.3.0 (two databases) and PostgreSQL 16.13 (two schemas) by live tests, and through the window on MySQL. Two servers of different versions (MySQL 5.7 against 8, MariaDB) have not been tried.

## Context

The owner keeps many sites whose local database and production database drift apart: a column added locally and not yet on the server, an index made on the server by hand. Finding out means reading two schemas side by side. A database tool the owner uses compares structures and writes the changes (survey of 2026-11-20, kept locally); the owner asked for what it has and PuriCat lacks.

## Decision

1. **"Compare structure…"** in the menu of a MySQL database and of a PostgreSQL schema: that is side A. Side B is chosen — any connection of the same engine (connected when chosen), a database, on PostgreSQL a schema. Different engines are refused: their types do not compare.
2. **Each side is read with four catalogue queries for the whole schema** (`Session::structure`): tables and views; every column (type, NULL, default, MySQL `EXTRA` or PostgreSQL identity/generated, comment, MySQL collation); every index (columns in order, unique, primary, PostgreSQL's partial-index condition); every foreign key (columns, referenced table — with its schema when it is another — and columns, delete and update actions). The number of queries does not grow with the number of tables, which matters on a remote server. Both sides are read at the same time.
3. **The compare is pure** (`compare::compare`, unit-tested without a server):
   - tables, views and columns are matched by name;
   - a column differs in its type, NULL, default, extras, comment or collation, and the report names which;
   - indexes and foreign keys are matched by what they are, not by name, so a server's own naming (`orders_ibfk_1`) is not a difference; what one side has and the other does not is listed;
   - MySQL's integer display widths (`int(11)` before 8.0.19, `int` after) are ignored, except `tinyint(1)`, which tools read as a boolean.
4. **The report**: how many tables are alike, differ, or are on one side only; the tables and views each side has alone; and for each table that differs, its columns (A and B side by side), indexes and foreign keys. "Copy the report" puts it on the clipboard as plain text. Nothing is written.

The script (second slice):

5. **"Script to make B like A" and "Script to make A like B"** in the dialog. Both sides are read again, the script is built by a pure function (`compare_script::script`, unit-tested without a server) and opened, **not run**, in a new query tab of the target connection and database. Running it is the user's act, with the console's usual checks: a statement that drops, empties or alters with a top-level `DROP` asks first, and on a Production connection every statement that is not a read asks first. A plain `ALTER TABLE … ADD`/`MODIFY` or `CREATE INDEX` on a Development connection runs as soon as Run is pressed — which is why the script is opened and not run.
6. **It adds and changes; it drops no table and no column.** What only the target has (tables, columns, indexes, foreign keys) is listed at the end, each with its drop statement commented out, so a reader who wants it removed uncomments one line. Views are listed by name: their definitions are not compared. The only statements that remove something are those that replace an object of the same name — an index or a foreign key the target defines otherwise is dropped and made again as the source has it — and a column default dropped before a PostgreSQL type change.
7. **Order**: foreign keys the target defines otherwise under the same name are dropped first; then the tables only the source has (MySQL with their keys inline; PostgreSQL with `CREATE INDEX` after, and the table's own sequences before); then the changes to tables both have (MySQL one `ALTER TABLE` per table; PostgreSQL one statement per change); then every foreign key, after the tables and columns it needs; then the notes. Every name is qualified with the target's database (MySQL) or schema (PostgreSQL). On MySQL the script therefore does what it says whatever database the tab is in; a PostgreSQL statement cannot name another database, so there the script relies on the tab being on the target's database — where it is opened, and which the header's Target line names.
8. **Text the server wrote is used as it is**: column types, defaults, PostgreSQL index definitions (everything after the first `USING` outside quotes), foreign key actions from a fixed list. The table form's list of types (ADR 0025) is not consulted, so a type the form does not offer is still copied. On MySQL a column is restated by the table form's own code (`table_design::mysql_column`), so the two cannot disagree on how a `MODIFY COLUMN` is written; on MySQL before 8.0.13, which does not mark an expression default, `CURRENT_TIMESTAMP[(n)]` on a date-time column is still written as one.
9. **What cannot be written safely becomes a note**, with its reason, and nothing of that object is written — for a table only the source has, the whole table: on MySQL a generated column (its expression is not read), a default that is an expression other than `CURRENT_TIMESTAMP` (the table form does not repeat one either) and an index on an expression or of a kind other than B-tree, full-text and spatial; on PostgreSQL any change to an identity or generated column of a table both have (a new table gets them), and an index in a tablespace of its own; on both, a column default that takes numbers from a sequence on a table both have (a new sequence there would hand out numbers the rows already use), text that names the source's schema (a default, an index definition), which would point the target at the source, a foreign key to a table outside the compared database or schema, an action outside the five standard ones, primary keys that differ on both sides, and anything the catalogue read left empty. On PostgreSQL a `serial` column's sequence is read from `pg_depend`: a sequence in the same schema is made (`CREATE SEQUENCE IF NOT EXISTS`) before a new table and owned by its column after; a sequence of another schema is a note. The report now shows a same-schema sequence default without its schema, so a `serial` column alike on both sides is no longer a difference.
10. **A name cannot leave a comment.** Every name and every server text written into a `-- ` comment line has its line breaks and other control characters (and U+2028/U+2029) replaced, so a table called `x\nDROP TABLE y` stays inside the comment.

## Alternatives considered

| Option | Why not |
|---|---|
| `SHOW CREATE TABLE` / `pg_dump --schema-only` text, compared as text | Order of clauses, server-written names and version details make every line a difference; a structural compare says what actually differs |
| Per-table queries (as the table form uses) | Three queries per table: hundreds on a real schema, each a round trip to a remote server |
| Generate ALTER statements in this slice | The statements must be built by the same rules as the table form (ADR 0025), reviewed and run with care on production; worth a slice of its own, on top of this report |
| Run the script from the dialog, with a confirmation | A script that changes a production schema must be read first; a query tab shows every statement, lets the user cut it, and already asks before what drops or runs on Production. A dialog of its own would be a second, weaker editor |
| Drop what only the target has | The target is often the server, where a column made by hand may hold data the source never saw. Commented-out drops make removing one deliberate |
| Rebuild a table whose primary key differs | It means copying rows; a note asks the user to decide instead |
| Match indexes by name | Two servers name the same index differently whenever it was made without a name |

## Consequences

- The drift between two databases is visible in one dialog, without reading DDL, and can be closed by a script the user reads and runs.
- Two IPC commands (`compare_structure`; with the script `structure_script`, 118 typed commands).
- The script runs one statement at a time, each taking effect as it runs (MySQL commits every DDL statement): if one fails, the ones before it stay done and the rest do not run, and the script's header says so. The target is then half-changed; comparing again shows what is left. On PostgreSQL a user who wants all or nothing can put the script between `BEGIN` and `COMMIT` in the tab; it is not wrapped for them.

Limitations:

- **The script is MySQL and PostgreSQL only**, as the report is, and needs both sides on the same engine.
- **Not compared**: column order, table options (engine, character set, collation of the table), check constraints, triggers, routines, view definitions (views are compared by name), sequences, PostgreSQL column collations.
- **A renamed table or column** shows as one removed and one added.
- **Defaults are compared as the servers write them**: two servers of different versions may write the same default differently (MariaDB quotes string defaults; MySQL 8 does not). A PostgreSQL `serial` default whose sequence is in another schema still names that schema.
- **Not in the script**: table options (engine, character set, comment of the table), column order, check constraints, triggers, routines, views; an index's prefix lengths and order are written as the source has them but not compared, so an index that differs only in those is not replaced. Everything in decision 9 is a note, not a statement.
- **A change that does not fit the target's rows fails there**: a narrower type, `NOT NULL` on a column that holds NULL, a unique index over duplicates. The script does not look at the rows first. PuriCat's MySQL sessions run in strict mode (`STRICT_ALL_TABLES`), so a narrowing `MODIFY` should stop with an error rather than cut values (not tested); either way the script stops at that statement, as above.
- **SQLite** is not offered.
