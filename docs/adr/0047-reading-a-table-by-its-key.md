# 0047 — Reading a whole table by its key

## Status

Accepted. Asked for by the owner on 2026-12-12, from the list of what PuriCat could do more of ("under the hood: keyset paging"). Verification is recorded in [TESTING.md](../../TESTING.md), "Results — 2026-12-13 (reading a table by its key)".

## Context

The SQL export ([ADR 0041](0041-sql-export-of-a-table.md)), Copy table to… and Copy tables to… ([ADR 0042](0042-copy-a-table.md), [ADR 0043](0043-copy-a-database.md)) and Compare data with… ([ADR 0044](0044-data-sync.md)) read a whole table a page at a time, in the order of its primary key, with `LIMIT … OFFSET …`. A server steps over every row before the offset, so each page costs more than the one before, and reading the whole table grows with the square of its rows. Measured on this Mac: the last page of 1,000 rows of a 300,000-row MySQL table took 70 ms at its offset and 10 ms after its key; of a million-row SQLite table, 38 ms and 3 ms. On a table of ten million rows the pages at an offset add up to tens of minutes. A row added or deleted while the table is read also moves every later page by one row, and a row is then read twice or not at all.

## Decision

1. **The next page starts after the last key read.** For a key of one column, `WHERE a > x`; for more columns, `(a > x) OR (a = x AND b > y) OR …`, which every engine can answer with the key's index (SQL Server has no `(a, b) > (x, y)`). There is no `OFFSET`. The value `x` is the one the export's reader gave for the last row, written with the export's literal for it. The readers already run under settings that read those literals back exactly: MySQL in UTC with backslash escapes; PostgreSQL with standard strings.

2. **A `Cursor` carries the key between pages.** It holds the rows read and the last key, and gives the key only for the page that directly follows. The export and table copy jobs keep one per table, and data compare keeps one per pass. A page is read at its offset as before:
   - when it is asked for again (a retry of a page that failed);
   - when the table has no primary key;
   - when a key value is NULL (SQLite allows one);
   - when a key column is an approximate number (its text might not read back as the same value, and a key a little off would skip a row);
   - when a key column is a MySQL `ENUM` or `SET` (ordered by its position in the list, compared as text).

3. **PostgreSQL orders by the table's own columns.** A bare name in its `ORDER BY` is the output column first. Here that is the column read as text (`"n"::text`), so numbers came in the order of their text. With an offset that was harmless, since every page used the same order. With a key condition (`"n" > 369`) rows would be skipped. The order is now written with the table's name (`"app"."lines"."n"`).

## Alternatives considered

| Option | Why not |
|---|---|
| Row values, `(a, b) > (x, y)` | SQL Server has none; MySQL does not use an index range for them in every version |
| The key as a bound parameter | The readers run fixed SQL text (MySQL's under its own session settings); the export's literals are already exact for each type |
| Keyset paging for the grid's pages too | The grid has Previous and Next only, 100 to 1,000 rows a page: a deep page is reached by sorting the other way, not by thousands of clicks. Its key cells are also cut to the preview length, and are not exact |
| A unique index instead of the primary key | Unique indexes allow NULLs (several, in most engines), which a key condition does not see |

## Consequences

- `dump::page_sql` and `Session::dump_page` take an optional key; `table_copy::copy_page` takes a `&mut Cursor`.
- A table without a primary key, and Copy rows to… (its own reader, [ADR 0028](0028-copy-rows-between-connections.md)), still read at an offset.
- PostgreSQL's export, copies and comparison read rows in the key's own order, not its text's.

## Licensing

No new dependencies.
