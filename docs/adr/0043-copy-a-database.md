# 0043 — Every table of a database copied into another one

## Status

Accepted. The second slice of the owner's item "copy rows, creating the target table; copy a whole database" (2026-12-12), after [ADR 0042](0042-copy-a-table.md). Verification is recorded in [TESTING.md](../../TESTING.md), "Results — 2026-12-13 (copy a database)".

## Context

ADR 0042 copies one table, and refuses it while a table it refers to is missing on the target. A database is a set of tables that refer to each other, sometimes both ways, so copying them one at a time in some order cannot always work. Navicat's data transfer copies a whole database. A backup and restore ([ADR 0021](0021-backups-with-dump-tools.md), [ADR 0022](0022-restore-into-a-new-database.md)) needs the vendor's tools, a new database, and the same server's dump format.

## Decision

1. **"Copy tables to…"** in the menu of a MySQL or SQLite database, and of a PostgreSQL schema (where tables live there). The target is another database of the same kind on any connection; the source's own database is not offered. The tables keep their names, and on PostgreSQL their schema, which the target database must have.

2. **Tables only.** Views and materialized views are listed as not copied. A view's text names its tables by the source's names, and on MySQL with its database. Routines, MySQL's triggers and events are not copied either, as in [ADR 0042](0042-copy-a-table.md).

3. **One plan for all the tables**, with [ADR 0042](0042-copy-a-table.md)'s per-table parts. It is made before anything runs:
   - every name already taken on the target is said at once;
   - a foreign key may refer to any table being copied; one that refers to a table neither copied nor on the target refuses the copy;
   - the form lists the tables with their row estimates, and the statements that will run, folded.

4. **Three phases**, so that tables referring to each other need no order:
   - every table is made: on MySQL with foreign key checks off, on a connection of its own;
   - every table's rows, a page at a time;
   - every foreign key, index and trigger.

   A table the target refuses to make stops the copy, and says which tables were made before it. A statement refused after the rows is listed with its reason, and the rest run.

5. As for one table: a read-only target is refused, a Production one warned of, and Stop leaves what is made with the rows copied so far.

## Alternatives considered

| Option | Why not |
|---|---|
| Copying the tables one at a time in the order their keys allow | Tables that refer to each other have no such order; the three phases need none |
| Copying the views too | Their text names the source's tables (on MySQL with the source's database); rewriting it is rewriting the server's text |
| Creating the target database | The new database form does that, with its options shown; a copy into an empty database is the same |
| Backup and restore | The vendor's tools must be installed and suit both servers; only into a new database of the same connection |

## Consequences

- The job of a copy holds a list of plans: one table, or every table of a database. The page command takes the table's index.
- On MySQL every definition statement of a copy runs with foreign key checks off. The plan has already refused any reference that would point at nothing.

## Licensing

No new dependencies.
