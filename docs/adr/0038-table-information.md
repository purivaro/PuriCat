# 0038 — A table's information: facts, what refers to what, triggers, DDL

## Status

Accepted. Asked for by the owner on 2026-12-12, from the list of what Navicat has and PuriCat does not ("an information pane: the DDL, and what refers to what"). Verification is recorded in [TESTING.md](../../TESTING.md), "Results — 2026-12-13 (table information)".

## Context

The "Structure" view of a table tab listed the columns only. Finding which tables refer to a table, which views read it, or what triggers fire on it meant a query of the catalogue in a query tab, written differently for each engine. Navicat shows these in an information pane beside the object. PuriCat already reads a table's definition ([ADR 0019](0019-schema-changes-through-forms.md), [0036](0036-sql-server-definitions.md)) and a table's own foreign keys for the change-table form.

Not every server keeps a record of what a view reads:

- **MySQL 8.0.13 and later**: yes, in `information_schema.VIEW_TABLE_USAGE`.
- **PostgreSQL**: yes. A view's query is a rewrite rule, and `pg_depend` ties the rule to every relation it reads.
- **SQL Server**: yes, in `sys.sql_expression_dependencies`, which also covers procedures, functions and triggers. A login without `VIEW DEFINITION` is left out of part of that record, and nothing tells it.
- **SQLite, older MySQL and MariaDB**: no.

## Decision

1. **One read-only call, `table_info`, for a table or a view**, and the Structure view shows its parts under the columns.
   - **Facts**, each only where the engine keeps it:
     - MySQL: engine, collation, comment, sizes, created, changed, next auto-increment value;
     - PostgreSQL: owner, comment, sizes;
     - SQL Server: comment (`MS_Description`), sizes, created, changed.
   - **Foreign keys**: this table's, and other tables' foreign keys to it ("Referred to by"), from any schema of the database. Each shows its columns in key order and the actions other than `NO ACTION`.
   - **Used by**, and for a view **Uses**:
     - tables, views and materialized views, which open in a tab when clicked;
     - on SQL Server also procedures and functions, which are listed but not opened.
   - **Triggers**: name, timing and events. Several events of one trigger are one line.
   - **Definition**: the text of the "Definition…" dialog, with Copy and "Open in query tab".

2. **The server's record where it keeps one; the views' text where it does not.**
   - **SQLite**: a view is taken to use a table when the text after its `AS` names it. The name counts bare (not inside a longer name), or quoted with `"`, `` ` `` or `[]`, in any case.
   - **MySQL without `VIEW_TABLE_USAGE`**: the view's text is searched for `` `db`.`table` ``, the form MySQL stores every name in, with the `LIKE` escape given so that it holds in any SQL mode.

   The result then says it was read from the text (`exact: false`), and the view says what that can miss: a name built while the view runs is not found, and one in a comment is counted.

3. **SQL Server says when the list may be short.** It asks `HAS_PERMS_BY_NAME(db, 'DATABASE', 'VIEW DEFINITION')`. Without the permission the result is `limited`, and the view says the account may not see every object that uses the table. What belongs to the table itself (its checks, defaults and triggers) is not counted as a use.

4. **Catalogue of the table's own database only**, as for SQL Server's definitions: `[db].sys.…`, `information_schema` filtered by schema, PostgreSQL's catalogue through a connection to that database. Nothing is cached: the view asks again each time it opens.

5. **A foreign key in SQLite has no name**: it is shown by its number in the table (`#0`, `#1`). One that refers to a parent's primary key without naming its columns shows "its primary key".

## Alternatives considered

| Option | Why not |
|---|---|
| A side pane beside the grid, as Navicat has | The table tab already switches between Data and Structure. A pane would take width from the grid for something read now and then |
| Parsing view text with a SQL parser where the server keeps no record | A parser per dialect, for an answer the server cannot confirm either. The text reading is labelled as such |
| Leaving SQL Server's dependency list as the server gives it | An account without `VIEW DEFINITION` would read "nothing uses this table" as a fact |

## Consequences

- MySQL 8 caches the sizes and times of `information_schema.TABLES` (`information_schema_stats_expiry`, a day by default): they can be older than the table.
- PostgreSQL's sizes include TOAST. A view has none.
- The text reading can be wrong both ways, and says so. On SQLite a view whose `CREATE VIEW` holds the word `as` inside a quoted name is read from the wrong place.

## Licensing

No new dependencies.
