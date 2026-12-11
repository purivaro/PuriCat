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

None yet: this is the published crate as it is.
