# tiberius, as PuriCat builds it

This is `tiberius` 0.13.0 from crates.io (MIT or Apache-2.0, see the two licence files),
copied here so that PuriCat can carry changes the SQL Server query tab needs. The workspace
uses it in place of the published crate through `[patch.crates-io]` in the root
`Cargo.toml`, and keeps it out of its own lint, format and test runs.

Copied from the published package, checksum
`e07324791de2bdaed058af4aa433a0b5ec5c0beac407a9797419c19805df2415`: `src/`, `Cargo.toml`, the
licences, `README.md` and `CHANGELOG.md`. Left out: the crate's own tests, examples and
documents, and from `Cargo.toml` the targets and development dependencies that need them.

PuriCat's changes are listed below, and each changed file says so at its top.

## Changes

All are additions, except the cancel, which now succeeds where it failed, and `money`, which
now arrives exact.

1. **`Client::batch` and `BatchStream`** (`src/client.rs`, `src/tds/stream/batch.rs`, exported
   from `src/lib.rs` and `src/tds/stream.rs`). A SQL batch's whole response, token by token:
   rows and their metadata, the end of each statement (`StatementDone`: the count when the
   server gave one, the server's code for the kind of statement, whether it failed, whether it
   ran inside a procedure or trigger), and the server's messages and errors (`ServerMessage`),
   in the order they were sent. The published `simple_query` keeps rows only: it skips
   everything before the first result set, drops the counts, the `PRINT` output and the
   warnings, and reports only the first error, at the end. A query tab needs all of it: how many rows a statement changed is what
   the row-impact guard measures.
2. **Accessors on `TokenDone`** (`src/tds/codec/token/token_done.rs`): `counted_rows`
   (`None` without the `DONE_COUNT` bit, rather than 0), `cur_cmd` and `has_error`, for the
   above.
3. **The cancel reads on to the acknowledgement** (`Connection::cancel_request` in
   `src/client/connection.rs`, `TokenStream::flush_done_attention` in
   `src/tds/stream/token.rs`). After an attention, SQL Server 2022 ends the message that
   carries the rest of the cancelled response and acknowledges the cancel in a message of its
   own. The published driver read one message only, so `cancel_query` failed with "Never got
   a DONE token acknowledging the Attention signal" every time and the connection was left
   out of step with the server. It now reads message after message until the acknowledgement,
   ignores the errors the server reported for the cancelled request, and fails if anything
   follows the acknowledgement in its message. Tried against SQL Server 2022 with the
   statement waiting before any result, between two results, while rows were streaming, and
   after it had finished: each time the connection was usable afterwards and an open
   transaction was still open.
4. **`money` and `smallmoney` decode to an exact `Numeric` of scale 4** (`money::decode` in
   `src/tds/codec/column_data/money.rs`). The published driver divided the stored integer by
   10,000 into an `f64`, which cannot hold every `money` value: above about 900 billion the
   last decimal places came out wrong. A `money` column is therefore no longer read as `f64`
   through `FromSql`; PuriCat never does. The inline tests of `money.rs` and `var_len.rs`
   were changed to match, but they are not built here (see above); what shows the change
   works is PuriCat's own live test, which reads both ends of `money` and `smallmoney`.
