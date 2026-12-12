# 0035 — Row filters on SQL Server tables

## Status

Accepted. A slice that [0032](0032-sql-server.md) left for later (its decision 8). Verification is recorded in [TESTING.md](../../TESTING.md), "Results — 2026-12-12 (SQL Server row filters)".

Verified on SQL Server 2022 Developer Edition (16.0.4335.5) on Linux, in the local container of TESTING.md, whose server collation is `SQL_Latin1_General_CP1_CI_AS`:
- unit tests of the exact `WHERE` text;
- a live test of every condition on the types of SQL Server, with five mutations that each make it fail;
- probes on the same server: how six collations match Thai, and the plans of filters on a table of 20,000 rows;
- an end-to-end stage through the window.

Not tried:
- any other release, a server on Windows, or Azure SQL;
- a table whose columns use another collation (the collations were tried on expressions only);
- a table much larger than 20,000 rows.

## Context

The filter bar of a table tab sends conditions on columns, and `db::filter` turns them into one `WHERE` clause with bound values. On MySQL and PostgreSQL a value is compared in the column's own type where it can be, and as the text the grid shows where it cannot. [0032](0032-sql-server.md) refused filters on SQL Server, because none of that carries over as it is:

- **Placeholders.** Parameters are `@P1`, `@P2`, …. A page already binds its offset and size as `@P1` and `@P2`.
- **Comparisons.**
  - `text`, `ntext` and `xml` refuse `=` and `<` with an error (Msg 402), and `xml` refuses `LIKE` too.
  - `IS DISTINCT FROM` exists only since SQL Server 2022, while PuriCat connects to 2012 and later.
- **Conversions.**
  - `CONVERT` reads `2026-12-10 21:15` into a `datetime` by the session's language, unless a style is given.
  - It makes `2` into a `bit` of 1.
  - It overflows rather than compares: "less than 99999999999" on an `int`, or on a `decimal(12,2)`, fails.
  - Converted into a `decimal(12,2)`, `1.555` is rounded to `1.56`, which a row then equals.
- **Text the server writes.** The server's text of a `float` is not the grid's: `1.23457e+006` for 1234567.891, while the grid writes the number itself (0032).
- **LIKE.** `[` opens a set of characters in a pattern.
- **Padding.** `=` pads the shorter side with spaces, so `col = ''` also finds a text of spaces alone. An empty `xml` value still takes five bytes.

## Decision

1. **Values are bound as `@Pn`, numbered through every condition.** A page's offset and size come after the filter's values. A count sends the same clause and values as the page, on the connection the count already stops.

2. **Each value is converted to a type the column compares with exactly** (`sqlserver::filter_value`), next to the conversion that reads a row by its key. The types are wider than the column's own, so a value past what the column holds is compared, not overflowed:

   | Column | The value |
   |---|---|
   | `tinyint`, `smallint`, `int`, `bigint` | `CONVERT(bigint, @Pn)`. A value that is not a whole number written in digits is refused before anything is sent |
   | `decimal`, `numeric`, `money`, `smallmoney` | `CONVERT(decimal(38,k), @Pn)`, with k the number of decimal places written: `1.5` finds `1.50`, and `1.555` does not find `1.56`. A value not written in digits (an exponent included) is refused |
   | `float`, `real` | `CONVERT(float / real, @Pn)`: a `real` compared with a `float` would be widened, and 0.1 as a real is not 0.1. The text the grid writes for a value reads back as that value: tried on six of each, `0.1 + 0.2`, `1e300` and 2^53 + 1 among them |
   | `bit` | `CONVERT(bit, @Pn)` for `1`, `0`, `true`, `false`; anything else is refused (`CONVERT` would make `2` a 1) |
   | `datetime`, `smalldatetime` | Style 121 / 120, the grid's own forms; style 126 when a `T` separates date and time. Never the session's language |
   | `date`, `time`, `datetime2`, `datetimeoffset`, `uniqueidentifier` | `CONVERT(<type>, @Pn)` without a precision, so the most digits are kept. These read ISO dates the same in every language |
   | `char`, `varchar`, `nchar`, `nvarchar`, `sysname` | The value itself, compared under the column's collation |
   | `text`, `ntext`, `xml`, CLR types (`geography`, `geometry`, `hierarchyid`), `sql_variant`, `json` | Not converted: the column is compared as the text the grid shows. That is `CONVERT(nvarchar(max), col)`, or `col.ToString()` for CLR types, whole and without the preview's cut, and the same expression the page reads |

   Alias types take their base type's row. A value the server cannot read for a date, time or `uniqueidentifier` is refused by the server, and its message is shown.

3. **Operators.** As on the other engines, with these differences:
   - "is not" is `(col <> v OR col IS NULL)`;
   - `LIKE` escapes `[` as well as `%`, `_` and `!`;
   - "contains", "starts with" and "ends with" look at text columns themselves (`text` and `ntext` included), at `xml` and every other type as the text the grid shows, and are refused on `float` and `real`, because the server's text of those differs from the grid's;
   - "is empty" is `DATALENGTH(…) = 0`, meaning no characters at all, and is refused on a `uniqueidentifier`;
   - ordering comparisons and "is between" are refused on CLR types, `sql_variant` and `json`, which have no order here;
   - binary types and `rowversion` take NULL tests only.

4. **The UI offers what the backend takes.** For a SQL Server connection the bar leaves out the text searches on `float` and `real`, and the empty tests on `uniqueidentifier` (`opsForColumn`). The backend's refusal stays the guard. Editing stays closed: only the filter bar, ⌘F and "Filter by this value" are opened.

5. **Case, accents and Thai follow the column's collation**, as any query on that column would. Under the common case-insensitive collations, `abc` finds `ABC`, and `=` ignores trailing spaces. Under most collations tried, a Thai consonant and its tone mark are one unit: "contains ใหม" does not find `ใหม่`, and `CHARINDEX` agrees. That held for `SQL_Latin1_General_CP1_CI_AS`, `Thai_CI_AS`, `Thai_100_CI_AI`, `Latin1_General_100_CI_AI`, `Latin1_General_CS_AS` and `Latin1_General_100_CI_AS_SC_UTF8`. `Thai_CI_AI` and the binary collations find it. PuriCat does not add a `COLLATE`: doing so would change what `=` and the order mean, and would keep the column's index from being used.

## Alternatives considered

| Option | Why not |
|---|---|
| `TRY_CONVERT`, so that a bad value finds nothing | An empty grid where the value was wrong: the silent result `db::filter` refuses on every engine |
| Converting to the column's own type, as the key does | Overflows on values past the column's range, and rounds decimals into a value a row then equals |
| `IS [NOT] DISTINCT FROM` | SQL Server 2022 and later only |
| Comparing `varchar` columns with a `varchar` value, for the index | The value would go through the database's code page first: Thai text outside it becomes `?`, which could match rows of `?` |
| A binary `COLLATE` for "contains", so that Thai is matched by code point | Case-sensitive and accent-sensitive, unlike every other comparison on the column, and no index |

## Consequences

- **Indexes.** Measured on a table of 20,000 rows under `SQL_Latin1_General_CP1_CI_AS`, from the plans the server ran: `=` on an `int` key compared with `CONVERT(bigint, …)` and on a `decimal(12,2)` with `CONVERT(decimal(38,2), …)` are index seeks; so is `=` on an `nvarchar`. `=` on a `varchar` is an index scan: the column is compared with a Unicode value, so under a SQL collation the server converts the column (`CONVERT_IMPLICIT`). Under a Windows collation the server may still seek; not tried. The order of a `varchar` under a SQL collation and under the Unicode rules can also differ for some punctuation.
- **`char(n)` pads its value with spaces**, and the grid shows them. `=` ignores the padding, but "ends with" sees it ("ends with b" does not find `ab   `), and "is empty" never holds for a `char(n)`, whose value always takes n characters.
- Text searches, and comparisons of the shown text, use no index, as on the other engines.
- Find in database builds its tests with the same conditions, and still refuses SQL Server before it builds any. Copying rows and structure compare take no filter, and still refuse SQL Server.

## Licensing

No new dependencies.
