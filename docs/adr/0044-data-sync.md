# 0044 — Two tables' rows compared, with a script that syncs them

## Status

Accepted. Asked for by the owner on 2026-12-12, from the list of what Navicat has and PuriCat does not ("Data Sync"). This is the first slice: two tables of the same engine, matched by their primary key. Verification is recorded in [TESTING.md](../../TESTING.md), "Results — 2026-12-13 (data compare)".

## Context

The structure compare ([ADR 0030](0030-structure-compare.md)) says how two databases' tables, columns and keys differ, and writes a script that makes one like the other without running it. Rows had no such tool. The questions it would answer: is the copy on the server the same as the local one; which rows did a run change; what must be added to make them match. Navicat's Data Synchronization compares two tables' records by key and writes or runs the statements that sync them.

The SQL export ([ADR 0041](0041-sql-export-of-a-table.md)) has a reader whose text for a value is exact and a literal for each engine. Two values read that way are equal exactly when their texts are.

## Decision

1. **"Compare data with…" in a table's menu** on MySQL, PostgreSQL and SQLite. The other table can be on any connection of the same engine; the table of the same name is chosen by default, and the table itself is refused. Nothing is written.

2. **Rows are matched by the primary key**, which both tables must have, on the same columns. A table without one is refused: there is nothing to match rows by. So is a key that holds NULL (SQLite allows one): such a row matches nothing. On MySQL the keys are looked up under the settings their literals are written for (UTC, backslashes as escapes), on a connection of their own.

3. **The columns compared** are those both tables have. Left out, and listed:
   - a column on one side only;
   - one either server computes;
   - on PostgreSQL, an identity column `GENERATED ALWAYS` that is not the key. Each side numbers its own rows there, and an `UPDATE` cannot set it.

4. **Two passes, each a page of 1,000 at a time**, with Stop between pages:
   - **Source pass:** the source is read in key order with the export's reader. Each page's keys are looked up in the target (`WHERE (key) IN (…)`), which gives the rows that are the same, different, or only in the source. Looking up by key means the two servers' sort orders never have to agree.
   - **Target pass:** the target's keys are read the same way and looked up in the source, which gives the rows only in the target.

5. **The result**:
   - the count of each kind;
   - the first 20 keys of each kind that differs;
   - the columns not compared;
   - a script that makes the target like the source:
     - that changes no session setting: it runs in a query tab, where a statement that fails would leave a setting on the tab's connection. Its literals read the same in any session instead: MySQL text with a backslash or a control character in hex (`_utf8mb4 X'…'`), MySQL TIMESTAMPs (read in UTC) through `CONVERT_TZ` to the session's zone, PostgreSQL text with a backslash as `E''`. Foreign key checks stay on;
     - multi-row `INSERT`s for the rows only in the source (on PostgreSQL with `OVERRIDING SYSTEM VALUE` for an identity key, and its sequence set past them after);
     - an `UPDATE` of only the columns that differ for each different row;
     - `DELETE`s for the rows only in the target, written as comments, as the structure compare writes its drops. Every line of such a statement is commented, since a key may hold a line break, and names in comments lose theirs.

   Above 10,000 differences the counts come without a script: that is a copy, and Copy table to… or Copy rows to… move rows in bulk.

6. **The script opens in a query tab** on the other table's connection and database, unrun. Running it goes through the tab's own guard.

## Alternatives considered

| Option | Why not |
|---|---|
| A merge of both tables read in key order | Two servers may sort text keys differently (collations), and a merge across them would see rows as missing that are not |
| Running the sync from the dialog | The query tab shows every statement and runs them with its guard and transaction; a second way to run them would be one more path to check |
| Deleting the rows only in the target | A sync that deletes is the one a mistaken choice of tables makes worst; the statements are there, as comments, for whoever means it |
| Across engines | The texts of the same value differ by engine (booleans, dates, binary), so the comparison would need a mapping |
| Matching by a unique key, or by every column | Kept for later; the primary key is the case the tables to sync have |

## Consequences

- One IPC command, `compare_data`, stopped with `cancel_job`.
- On a case-insensitive MySQL collation, a key that differs only in case is looked up as the same row by the server but compared as text. It shows as only in the source, and the script's `INSERT` of it fails. This is not covered.
- The two passes are separate reads, not one snapshot.
- Without session settings, a MySQL key of 0 in an `AUTO_INCREMENT` column is inserted as the next number unless the tab's `sql_mode` has `NO_AUTO_VALUE_ON_ZERO`, and rows whose foreign keys point at rows inserted later in the script are refused: the tab says which statement failed.

## Licensing

No new dependencies.
