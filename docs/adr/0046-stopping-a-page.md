# 0046 — Stopping a page that is slow to come

## Status

Accepted. Asked for by the owner on 2026-12-12, from the list of what PuriCat could do more of ("under the hood: stopping browse queries"). Verification is recorded in [TESTING.md](../../TESTING.md), "Results — 2026-12-13 (stopping a page)".

## Context

A table tab reads one page at a time on the session's pool of connections (four per session). A page can be slow: a filter that reads the whole table, a sort on a column without an index, a view that does heavy work, a row another connection has locked. Until now nothing stopped it. The tab showed "Loading…" until the server answered. A new sort, filter or page, or closing the tab, left the old read running on the server, on one of the four pooled connections. A count and a query tab could already be stopped, each on a connection of its own.

## Decision

1. **A page read can be stopped.** Once Stop is asked for, the call ends as cancelled, whatever the server answered.

2. **On the pool, not on a connection of its own.** A count is asked for once. A page is read on every page turn, sort, filter and refresh, and a new connection for each would add a connect, a TLS handshake and an SSH channel to every one of them. So the read stays on the pool, and each engine stops it its own way:
   - **MySQL and PostgreSQL**: the read takes a connection and asks the server's id for it (`CONNECTION_ID()`, `pg_backend_pid()`), one round trip more per page. Stop sends `KILL QUERY` or `pg_cancel_backend` from another connection while the read's connection is still held. That connection is then closed instead of returned to the pool, so a cancel that arrives late cannot meet another statement on it, such as a save.
   - **SQLite** runs in this process. The read sets a progress handler on its connection that looks at a flag every 1,000 steps of SQLite's virtual machine, and removes it afterwards. A handler left behind would end the next statement on that connection at once.
   - **SQL Server**: the read waits on its connection and sends the server an attention there, as the count already did; the two now share the code.

3. **When the tab stops a read**: when the user presses Stop; when a newer read replaces it (sort, filter, page, page size, refresh); when the tab closes. The flag is looked at every 100 ms.

4. **In the tab**:
   - Stop is offered once a load has taken 400 ms, so a quick one does not flicker: beside "Loading…" when no rows are shown yet, and in the status bar, in place of the last page's facts, otherwise.
   - A stopped load says so ("Loading stopped"), with Try again, Remove the sort (when sorted) and Clear filter (when filtered).
   - The last page is not put back. The bar already shows the sort, filter or page that was stopped, and the rows would not match it.

## Alternatives considered

| Option | Why not |
|---|---|
| A connection of its own for each page, as a count has | A connect per page turn: over TLS or SSH that is most of the time a quick page takes |
| Dropping the read without telling the server | The server goes on (MySQL waits for its lock, PostgreSQL sorts), and the pooled connection is left in the middle of an answer |
| A time limit (`max_execution_time`, `statement_timeout`) | It stops reads the user would wait for, and not sooner when the user gives up |
| Putting the last page back after Stop | The bar shows the new sort or filter; rows and bar would disagree |

## Consequences

- One more round trip per page on MySQL and PostgreSQL.
- `fetch_rows` takes an optional job id, which `cancel_job` stops; `Session::fetch_rows_until_stopped` is the core of it, and `fetch_rows` calls it with a flag that is never set.
- A stopped read's connection is closed on MySQL and PostgreSQL; the pool opens another when it needs one.

## Licensing

No new dependencies.
