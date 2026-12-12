# 0040 — Procedures, functions and triggers in the explorer

## Status

Accepted. Asked for by the owner on 2026-12-12, from the list of what Navicat has and PuriCat does not. Verification is recorded in [TESTING.md](../../TESTING.md), "Results — 2026-12-13 (routines in the explorer)".

## Context

The explorer listed tables and views. A database's procedures, functions and triggers were reached only through a query of the catalogue. Navicat lists them beside the tables and opens their text. Reading that text is most of the need: they are written and changed as SQL in a query tab, which PuriCat has.

Engines differ in what they have and how they name them:
- MySQL has procedures, functions and triggers in a database, each named uniquely within its kind.
- PostgreSQL has functions and procedures in a schema. Several can share a name and differ by their arguments (overloads). Triggers belong to a table and may share a name across tables.
- SQLite has triggers only.
- SQL Server has procedures, functions and triggers in a schema, and their text in `sys.sql_modules`.

## Decision

1. **Two groups beside Tables and Views**: "Routines" (procedures and functions) and "Triggers". Each item shows its kind, its arguments on PostgreSQL, and for a trigger the table it fires on. The groups start folded, and are shown only when they hold something.

2. **Loaded with the tables, never in their way.** Expanding a database or a schema asks for its routines beside its tables. A failure there (an account that may not read the catalogue of routines) leaves the tables alone.

3. **The text in a dialog, read only**, with Copy and "Open in query tab". Each engine's text comes from:
   - MySQL: `SHOW CREATE PROCEDURE | FUNCTION | TRIGGER`;
   - PostgreSQL: `pg_get_functiondef` and `pg_get_triggerdef`;
   - SQLite: the trigger's text in the file;
   - SQL Server: `sys.sql_modules`.

   When the server gives no text, the dialog says so: MySQL to an account without the privilege, SQL Server without `VIEW DEFINITION`, an encrypted module. Nothing is run or changed from here; changing a routine is SQL in a query tab.

4. **A routine is asked for again by the id the listing gave**: its name on MySQL and SQLite (with its kind), its object id on PostgreSQL and SQL Server, where names repeat. The id is checked before the server sees it: a name is quoted as a name, and an object id must be a number.

5. **What is left out**:
   - PostgreSQL's functions that an extension brought (they are the extension's), aggregates and window functions;
   - SQL Server's database-level (DDL) triggers and system objects;
   - MySQL's events.

## Alternatives considered

| Option | Why not |
|---|---|
| Opening a routine in a query tab at once | A click would leave a tab behind for every routine looked at. The dialog reads, and "Open in query tab" is one click further |
| Running a procedure from the explorer | Parameters, results and side effects call for the query tab and its guard |
| Adding the kinds to `ObjectKind` | Everything that takes an `ObjectKind` (opening a table, its definition, the table menu) would have to refuse them |

## Consequences

- MySQL's text keeps the parameter list as it was written and the `DEFINER`. PostgreSQL's is the server's own reconstruction (`CREATE OR REPLACE FUNCTION …`).
- On SQL Server an account that may only read rows is not shown procedures it may not run (the server hides them). It is shown the triggers of tables it reads, without their text.

## Licensing

No new dependencies.
