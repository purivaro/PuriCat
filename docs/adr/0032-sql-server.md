# 0032 — SQL Server through `tiberius`: connect, browse and read

## Status

Accepted. The SQL Server part of [0003](0003-database-drivers.md), which proposed `tiberius` and left it unverified. Verification is recorded in [TESTING.md](../../TESTING.md), "Results — 2026-12-10 (SQL Server)". The query tab that decision 8 left for later is [0034](0034-sql-server-query-tab.md), row filters are [0035](0035-sql-server-row-filters.md), and definitions [0036](0036-sql-server-definitions.md), which also corrected how a column of an alias type an account may not see is described.

Verified on SQL Server 2022 Developer Edition (16.0.4335.5) on Linux, in a local container, from this Mac: live tests of the connect (directly and through an SSH tunnel), every TLS mode (a certificate signed by a test CA among them), both TLS providers the app can run with, the column types, paging, the count and its cancel, and the refusals. The stages through the window: the form, the tree and its menus, a table's rows, a long value in full. Tried by hand, read-only: SQL Server 2022 Standard Edition (16.0.4135.4) on Windows in the owner's network, with a web site's own account — a production database of 775 tables and 265 views, directly and through an SSH tunnel via a Windows SSH server (see TESTING.md). Not tried: any other release, Azure SQL, and Windows as the client.

## Context

Several of the owner's systems keep their data in SQL Server. `sqlx` does not speak its protocol (TDS). The first need is to see the data: connect, find a table, read its rows. Writing (the SQL console, edits in the grid, imports, schema changes) needs guards designed for T-SQL — how a batch is split, what a statement changes, whether a transaction was left open — and comes in later slices, each with its own record.

## Decision

1. **The driver is `tiberius` 0.13** (MIT/Apache-2.0), with its `tds80` and `rustls` features and none of its defaults, through `tokio-util`'s compat layer. Sign-in is SQL Server's own login (user and password). Windows integrated sign-in stays unclaimed, as [0003](0003-database-drivers.md) says. The SQL Server Browser is not asked for a named instance's port: a host written as `HOST\INSTANCE`, or as `HOST,PORT` the way SQL Server's own tools spell a port, is refused with the advice to enter the host alone and the instance's TCP port under Port. A server that redirects the login elsewhere (Azure SQL's gateway) is reported with the address it named, not followed.
2. **TLS goes through rustls, like the rest of the app.** `tiberius` uses the rustls provider installed for the process if there is one, and `aws-lc-rs` if not; it never installs one itself. The app's updater installs `ring` the first time it looks for a new version. So in the app a SQL Server session may run on either provider, depending on whether the updater has run yet; both are tested against the server (`live_sqlserver` with `aws-lc-rs`, `live_sqlserver_ring` with `ring`). `aws-lc-rs` is compiled in because `tiberius` takes `tokio-rustls` with its default features.
3. **The TLS modes map onto SQL Server's encryption levels.** SQL Server encrypts the login even when the session is not encrypted, so a certificate is always presented; outside the verify modes it is not checked, as with `prefer` and `require` on the other engines (most servers present the self-signed certificate they made at installation).

   | Mode | Encryption | Certificate |
   |---|---|---|
   | `disable` | Off: the login only | Not checked |
   | `prefer` | On | Not checked |
   | `require` | Required | Not checked |
   | `verify-ca`, `verify-full` | Required | Checked against the CA file given, or the system's roots, and against the host's name |

   The driver checks the name in every verified connection; `verify-ca` cannot be told apart from `verify-full`, and the form says so. The name checked is the host of the profile, even through an SSH tunnel, where the driver dials `127.0.0.1`. So `verify-full` through a tunnel, refused for the other engines by [0031](0031-ssh-tunnels-through-system-ssh.md) (decision 8), is allowed for SQL Server.
4. **SQL Server 2012 (11.0) or later.** Pages use `OFFSET … FETCH`, which arrived in 2012. An older server is refused after the first connection, with the version it gave. The version is shown as the release, the build and the edition: `SQL Server 2022 (16.0.4335.5) Developer Edition (64-bit)`.
5. **A session holds up to four connections**, opened when needed and kept for reuse; one that failed below the SQL level (the network, the protocol) is dropped, not reused. The driver's connect is a large future, so it is boxed: otherwise it is part of every session call's own future, and a deep caller's stack (a test thread's 2 MB) overflows.
6. **Reading:**
   - The tree comes from the catalogue views: the databases the login can open (`HAS_DBACCESS`), the system ones listed last; schemas without the fixed roles' schemas; tables and views (`sys.all_objects`, types `U` and `V`).
   - A page is `SELECT … ORDER BY … OFFSET @P1 ROWS FETCH NEXT @P2 ROWS ONLY`, ordered by the user's sort, else the primary key, else `(SELECT NULL)` — the server's own order, as `OFFSET` needs an `ORDER BY`.
   - Values are text made by the server ([0004](0004-server-side-text-rendering.md)), cut there to the preview's length plus one: `datetime` in style 121 (milliseconds kept; the default style prints `Dec 10 2026  9:15PM`), `smalldatetime` in style 120, `money` in style 2 (four decimals; the default rounds to two), binary as hex (the page adds `0x`), the CLR types (`hierarchyid`, `geometry`, `geography`) by their own `ToString()`. `float` and `real` come as numbers and are written by Rust, so every digit is kept.
   - A cell's whole value is read again by the row's primary key. Each part of the key is the text the page showed, turned back into the column's type in the `WHERE` (`CONVERT(datetime, @P, 121)`, `CONVERT(varbinary(max), @P, 2)`, `CONVERT(<type>, @P)`, a character column compared as it is), so that the key's index is used. An alias type falls back to comparing the page's text form.
   - Text is decoded leniently: half of a character outside the BMP (an emoji) becomes U+FFFD instead of failing the whole page. The server cuts a preview by UTF-16 units in the usual collations, so a preview can end inside an emoji, and old rows can hold half of one; with the driver's strict default either stopped the page from loading (found while trying a real database, then reproduced and fixed).
   - The count is `COUNT_BIG(*)`. Stopping it sends the protocol's attention, waits for the server to confirm, and returns the connection to the session for reuse; a connection that cannot be cancelled cleanly is dropped.
7. **No read-only profiles.** PuriCat's read-only mode is the server's own refusal to write (MySQL's and PostgreSQL's read-only transactions, SQLite's `query_only`). SQL Server has no session setting of that kind, and an imitation in PuriCat would look the same while protecting nothing. A SQL Server profile marked read-only is refused, with the advice to sign in with an account that can only read, such as a member of `db_datareader`. Nothing in this slice writes.
8. **Only browsing in this slice.** Everything else is refused by the backend as "not available for SQL Server yet" (the console, filters, indexes and keys, definitions, structure compare, sessions, accounts, find in database, backups). The UI hides those entries for a SQL Server connection rather than offering them to fail: the tree's menus offer opening the data and copying a name, the query tab and its shortcut say SQL Server cannot be queried yet, the grid has no filter, and the AI assistant has no access. The refusals in the backend are the guard; the hiding is presentation.

## Alternatives considered

| Option | Assessment |
|---|---|
| ODBC (Microsoft's driver through `odbc-api`) | The fullest client, but the user must install Microsoft's driver and unixODBC on a Mac first, under Microsoft's licence; PuriCat would no longer be a single app |
| `tiberius` with `native-tls` | Would reach servers that only speak TLS 1.0 or CBC suites, through the platform's TLS. It brings OpenSSL on Linux and a second TLS stack into an app that uses rustls everywhere else, and the old protocols it would allow are the ones TLS 1.2 replaced |
| FreeTDS | A C library, and a second implementation of TDS to keep up with alongside the driver PuriCat would still need for its async runtime |
| A read-only mode by inspecting statements | An imitation of the server's own refusal: a parser would decide what writes, and a statement it misreads would write. Left for the console's guards, which are shown as guards, not as a read-only session |

## Consequences

- rustls speaks TLS 1.2 and 1.3 with ECDHE key exchange and AEAD ciphers only. A server that offers only TLS 1.0 or 1.1, or only CBC suites — an unpatched Windows Server 2012 R2 with SQL Server 2012 or 2014, for example — cannot be reached at all, since even `disable` encrypts the login. Not tried; such a connect fails with the TLS error the driver gave.
- `aws-lc-rs` adds a C library (`aws-lc-sys`: ISC, Apache-2.0, MIT and BSD-3-Clause parts) to the build, compiled from source: a clean build is slower, and a Windows build needs a C toolchain. PuriCat builds for macOS only today.
- Through an SSH tunnel, the connect and every reconnect dial the tunnel's local end, and the certificate is checked against the profile's host (decision 3).
- What later slices need, from what this one found: a batch is split on `GO` by the client, not the server; a statement's rows affected come in its `DONE` token; `@@TRANCOUNT` after a batch tells whether it left a transaction open; the attention used by the count's cancel is the console's cancel too. The console's guard must classify T-SQL (including `MERGE`, `OUTPUT` and `EXEC`) before it runs anything against a profile marked production.

## Licensing

`tiberius` MIT/Apache-2.0; `tokio-util` MIT; through `tokio-rustls`'s default features, `aws-lc-rs` (ISC AND (Apache-2.0 OR ISC)) and `aws-lc-sys`, whose C sources carry ISC, Apache-2.0, MIT and BSD-3-Clause parts and the notices of BoringSSL and OpenSSL it descends from ([LICENSES.md](../../LICENSES.md)). No copyleft obligations. SQL Server itself is not shipped; the container used for testing is Microsoft's Developer edition, under Microsoft's licence.
