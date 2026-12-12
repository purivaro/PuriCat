# 0036 — The definition of a SQL Server table or view

## Status

Accepted. A slice that [0032](0032-sql-server.md) left for later (its decision 8). Verification is recorded in [TESTING.md](../../TESTING.md), "Results — 2026-12-12 (SQL Server definitions)".

Verified on SQL Server 2022 Developer Edition (16.0.4335.5) on Linux, in the local container of TESTING.md:
- a live test that runs a table's text in a second database and reads the same text back, as `sa` and as a login that may only read rows;
- five mutations that each make it fail;
- unit tests of the column and index lines;
- an end-to-end stage through the window, as the runner's login, which may only read rows.

Not tried:
- any other release, a server on Windows, or Azure SQL;
- partitioned, temporal, memory-optimized and ledger tables;
- columnstore, XML and spatial indexes;
- an encrypted view or trigger (it takes the same path as one the account may not read).

## Context

"Definition…" in a table's or a view's menu shows the statement that would create it as it is now, to read, copy or open in a query tab. MySQL prints its own (`SHOW CREATE`), SQLite keeps its text in the file, and PuriCat puts PostgreSQL's together from the catalogue. [0032](0032-sql-server.md) refused it on SQL Server.

- **SQL Server has no statement that prints a table.** Management Studio scripts one from the catalogue itself. A view, a trigger, a default, a check and a computed column keep their text in the catalogue (`sys.sql_modules`, `sys.default_constraints`, and the like).
- **The session's connections are not in the table's database.** Functions such as `OBJECT_DEFINITION`, `SCHEMA_NAME` and `TYPE_NAME` answer for the connection's own database. `OBJECT_DEFINITION` gave NULL for a view in another database, even as `sa`.
- **An account that may only read rows sees the catalogue, but not those texts.** For a `db_datareader` login the server returns NULL for:
  - the text of a view, a trigger, a default, a check, a computed column and an index filter;
  - an alias type itself (`CREATE TYPE … FROM`), whose row in `sys.types` it does not see.

  Probed with `sa` and with such a login on the same objects. The E2E login, and accounts a web site uses, are often such accounts.

## Decision

1. **A view's definition is its own text** (`sys.sql_modules`), followed by its indexes (an indexed view) and its triggers. When the server gives no text, the dialog says so and names `VIEW DEFINITION` (or encryption) rather than showing anything else. After `sp_rename` the stored text still has the old name, and the source note says that.

2. **A table's is put together from the catalogue of its database**, `[db].sys.…` only, in views that SQL Server 2012 has. It reads, in order:
   - `CREATE TABLE [schema].[name]` with the columns: the type as a definition spells it (alias types with their schema, CLR types by name, `rowversion`), `COLLATE` where it is not the database's, `SPARSE`, `IDENTITY(seed,increment)` and `NOT FOR REPLICATION`, `ROWGUIDCOL`, `NULL` / `NOT NULL`, and a default as `CONSTRAINT [name] DEFAULT (…)`. A computed column is `AS (…)`, with `PERSISTED` and, only then, `NOT NULL`;
   - the primary key and unique constraints, `CLUSTERED` or `NONCLUSTERED`, their key columns in order with `DESC`;
   - the checks, and the foreign keys with their columns in order and `ON DELETE` / `ON UPDATE` other than `NO ACTION`;
   - `ALTER TABLE … NOCHECK CONSTRAINT` for a disabled check or foreign key;
   - every other clustered or nonclustered index: `UNIQUE`, the key, `INCLUDE (…)` and `WHERE (…)`, and `ALTER INDEX … DISABLE` for a disabled one. Other kinds of index are named in a comment.
   - each trigger's own text, alone in its batch after a `GO` line, and `DISABLE TRIGGER` for a disabled one.

   Names are two-part, so that the text runs in whichever database it is opened on, as a query tab splits it at `GO`.

3. **What the account may not read is marked, never left out.** Each part the server withheld reads `/* not readable */` where its text would be: a default `DEFAULT (/* not readable */)`, a check, a computed column, a filter, a trigger, a column's alias type (`/* not readable: a type made of varchar(20) */`), a referenced table. A note at the top names `VIEW DEFINITION`. A statement holding a mark does not run: the live test runs the marked text and the server refuses it, so a table is never made again without its defaults.

4. **An alias type the account may not see is described by its base type in the grid too.** `describe_table` joined `sys.types` and so left such a column out entirely: an account that may only read rows did not see that column in the grid at all. It now reads the column as the system type the alias is made of (`varchar(20)`). This was found by this slice's test as a reader, and the test now covers it.

5. **The other structure readers stay closed.** The indexes, foreign keys and unique keys of a SQL Server table serve the change-table form and Smart Paste, which are closed on SQL Server. They come with those forms.

6. **The source note says what is left out**: partitioning, filegroups, compression and other index options, temporal and memory-optimized tables, the definitions of XML, spatial and columnstore indexes, permissions and extended properties. Management Studio's "Script Table as" is the authority.

## Alternatives considered

| Option | Why not |
|---|---|
| `OBJECT_DEFINITION`, `sp_helptext` | They answer in the connection's database; the session's connections are elsewhere. A connection per database for this alone is not worth it |
| Leaving out what an account may not read | A `CREATE TABLE` without its defaults reads as complete, and runs |
| Refusing the whole definition when anything is withheld | The columns, keys and indexes an account may see are what it most needs to see |
| Server Management Objects (SMO) or `mssql-scripter` | .NET or Python on the user's computer for one dialog; neither ships with PuriCat |

## Consequences

- The text is PuriCat's reading of the catalogue, checked by running it in another database and reading it back. Options the catalogue keeps but the text leaves out are listed in the source note.
- A system-named default or key keeps its name (`DF__orders__qty__440B1D61`); run elsewhere it makes a constraint of that name.
- `describe_table` changed for alias types an account may not see. On the type's owner, or `sa`, nothing changed (the existing tests pass).

## Licensing

No new dependencies.
