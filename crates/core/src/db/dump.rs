//! A table as a SQL file: its definition, then its rows as `INSERT` statements that make it
//! again on the same engine ([ADR 0041](../../../../docs/adr/0041-sql-dump-of-a-table.md)).
//!
//! The rows are read a page at a time, every value whole: as the server's own text, and
//! binary values as hexadecimal. Each value is written as the engine reads it back: numbers
//! as they are, binary as a hex literal, everything else as a quoted string with the
//! engine's own escaping (MySQL also reads a backslash as an escape; PostgreSQL does not).
//! SQLite writes each literal itself (`quote()`), so that a value keeps its own type in a
//! column whose declared type does not fix it.

use super::{write, ColumnMeta, TableMeta, TableRef, ValueKind};
use crate::model::Engine;
use crate::{Error, Result};

/// Rows in one page read from the server.
pub const MAX_PAGE: usize = 5_000;
/// Rows in one `INSERT`: a statement of many rows loads much faster than one per row.
pub const MAX_ROWS_PER_INSERT: usize = 1_000;

/// Whether a column is read as hex: binary columns, and MySQL's spatial ones (stored as
/// their internal binary form, which an `X'…'` literal gives back exactly).
fn as_hex(engine: Engine, col: &ColumnMeta) -> bool {
    col.kind == ValueKind::Binary || (engine == Engine::Mysql && col.kind == ValueKind::Other)
}

/// The columns a dump writes: every one but those the server computes (`computed`, from
/// the catalogue: a computed column refuses a value). An identity, serial or auto-increment
/// column is written with its values, so that the rows keep their keys.
pub fn written<'a>(meta: &'a TableMeta, computed: &[String]) -> Vec<&'a ColumnMeta> {
    meta.columns
        .iter()
        .filter(|c| !computed.contains(&c.name))
        .collect()
}

/// Where reading a table in key order has got to: how many rows were read, and the key of
/// the last one. The next page then starts after that key, instead of the server stepping
/// over every row before it as `OFFSET` does, so that the last page of a large table comes
/// as fast as the first.
#[derive(Clone, Debug, Default)]
pub struct Cursor {
    read: u64,
    key: Option<Vec<String>>,
}

impl Cursor {
    /// The key a page at `offset` starts after: only for the page right after the last one
    /// noted. Any other (one asked for again, or of a table without a usable key) is read at
    /// its offset.
    pub fn after(&self, offset: u64) -> Option<&[String]> {
        if offset == self.read {
            self.key.as_deref()
        } else {
            None
        }
    }

    /// Note the page read at `offset`: its rows as [`page_sql`] reads `meta` (less `computed`).
    pub fn note(
        &mut self,
        offset: u64,
        meta: &TableMeta,
        computed: &[String],
        rows: &[Vec<Option<String>>],
    ) {
        self.read = offset + rows.len() as u64;
        self.key = rows.last().and_then(|row| key_of(meta, computed, row));
    }
}

/// The primary key's values in a row as [`page_sql`] reads it. `None` when the table has no
/// key, a key column is not read, or a value is NULL (SQLite allows one in a key).
fn key_of(meta: &TableMeta, computed: &[String], row: &[Option<String>]) -> Option<Vec<String>> {
    if meta.primary_key.is_empty() {
        return None;
    }
    let columns = written(meta, computed);
    meta.primary_key
        .iter()
        .map(|k| {
            let i = columns.iter().position(|c| &c.name == k)?;
            row.get(i)?.clone()
        })
        .collect()
}

/// Whether the server compares a key column the way it orders it, with the column's value
/// read back exactly: not an approximate number (its text might not round-trip, and a key a
/// little off would skip a row), not a MySQL ENUM or SET (ordered by position, compared as
/// text).
fn orders_as_it_compares(engine: Engine, col: &ColumnMeta) -> bool {
    let t = col.base_type.to_ascii_lowercase();
    let approximate = t.contains("float") || t.contains("double") || t == "real";
    let by_position = engine == Engine::Mysql && (t == "enum" || t == "set");
    !approximate && !by_position
}

/// The rows after `key` in the primary key's order: `a > x`, or for a key of more columns
/// `(a > x) OR (a = x AND b > y) OR …`, which every engine can use its key's index for.
/// `None` when the key cannot be used so ([`orders_as_it_compares`]).
fn after_key(engine: Engine, meta: &TableMeta, key: &[String]) -> Result<Option<String>> {
    if key.len() != meta.primary_key.len() {
        return Ok(None);
    }
    let mut pairs = Vec::with_capacity(key.len());
    for (name, value) in meta.primary_key.iter().zip(key) {
        let Some(col) = meta.columns.iter().find(|c| &c.name == name) else {
            return Ok(None);
        };
        if !orders_as_it_compares(engine, col) {
            return Ok(None);
        }
        pairs.push((
            write::quote(engine, name)?,
            literal(engine, col, Some(value)),
        ));
    }
    let alternatives: Vec<String> = (0..pairs.len())
        .map(|i| {
            let mut parts: Vec<String> = pairs[..i]
                .iter()
                .map(|(name, value)| format!("{name} = {value}"))
                .collect();
            parts.push(format!("{} > {}", pairs[i].0, pairs[i].1));
            parts.join(" AND ")
        })
        .collect();
    Ok(Some(if alternatives.len() == 1 {
        alternatives[0].clone()
    } else {
        alternatives
            .iter()
            .map(|a| format!("({a})"))
            .collect::<Vec<_>>()
            .join(" OR ")
    }))
}

/// One page of rows, whole, in the order of the primary key (or of every column): after
/// the key `after` when it is given and usable, else at `offset`.
pub fn page_sql(
    engine: Engine,
    table: &TableRef,
    meta: &TableMeta,
    computed: &[String],
    offset: u64,
    after: Option<&[String]>,
    limit: usize,
) -> Result<String> {
    if limit == 0 || limit > MAX_PAGE {
        return Err(Error::Invalid(format!(
            "A page of a dump holds 1 to {MAX_PAGE} rows"
        )));
    }
    let columns = written(meta, computed);
    if columns.is_empty() {
        return Err(Error::Invalid(format!(
            "Table {} has no column to write",
            table.name
        )));
    }
    let select = columns
        .iter()
        .map(|col| reader(engine, col))
        .collect::<Result<Vec<_>>>()?;
    let order = if meta.primary_key.is_empty() && engine == Engine::Mysql {
        // Without a key, every column read; by its bytes: in a case-insensitive collation
        // 'Apple' and 'apple' tie, and a page could repeat one and leave the other out.
        select
            .iter()
            .map(|s| format!("CAST({s} AS BINARY)"))
            .collect::<Vec<_>>()
    } else if meta.primary_key.is_empty() {
        (1..=select.len())
            .map(|i| i.to_string())
            .collect::<Vec<_>>()
    } else {
        // By the table's own columns. In PostgreSQL a bare name in ORDER BY is the output
        // column first, here the column read as text (`"n"::text`): numbers would be in the
        // order of their text, and a page after a key (`"n" > 369`) would skip rows.
        let owner = if engine == Engine::Postgres {
            format!("{}.", write::table_name(engine, table)?)
        } else {
            String::new()
        };
        meta.primary_key
            .iter()
            .map(|k| Ok(format!("{owner}{}", write::quote(engine, k)?)))
            .collect::<Result<Vec<_>>>()?
    };
    let from = write::table_name(engine, table)?;
    if let Some(key) = after.filter(|_| !meta.primary_key.is_empty()) {
        if let Some(condition) = after_key(engine, meta, key)? {
            return Ok(format!(
                "SELECT {} FROM {from} WHERE {condition} ORDER BY {} LIMIT {limit}",
                select.join(", "),
                order.join(", ")
            ));
        }
    }
    Ok(format!(
        "SELECT {} FROM {from} ORDER BY {} LIMIT {limit} OFFSET {offset}",
        select.join(", "),
        order.join(", ")
    ))
}

/// The rows of `table` whose key (`key`, columns of `columns`) is one of `keys`, as text the
/// export reads ([`reader`]): `keys` holds each key's values as that reader gave them.
pub fn rows_by_keys_sql(
    engine: Engine,
    table: &TableRef,
    columns: &[&ColumnMeta],
    key: &[&ColumnMeta],
    keys: &[Vec<Option<String>>],
) -> Result<String> {
    if keys.is_empty() || key.is_empty() {
        return Err(Error::Invalid("No keys to look up".into()));
    }
    let select = columns
        .iter()
        .map(|col| reader(engine, col))
        .collect::<Result<Vec<_>>>()?;
    let names = key
        .iter()
        .map(|c| write::quote(engine, &c.name))
        .collect::<Result<Vec<_>>>()?;
    let tuple = |values: &Vec<Option<String>>| {
        let parts: Vec<String> = key
            .iter()
            .enumerate()
            .map(|(i, col)| literal(engine, col, values.get(i).and_then(|v| v.as_deref())))
            .collect();
        if parts.len() == 1 {
            parts[0].clone()
        } else {
            format!("({})", parts.join(", "))
        }
    };
    let target = if names.len() == 1 {
        names[0].clone()
    } else {
        format!("({})", names.join(", "))
    };
    Ok(format!(
        "SELECT {} FROM {} WHERE {target} IN ({})",
        select.join(", "),
        write::table_name(engine, table)?,
        keys.iter().map(tuple).collect::<Vec<_>>().join(", ")
    ))
}

/// How the export reads a column: the text that writes the same value back ([`literal`]).
fn reader(engine: Engine, col: &ColumnMeta) -> Result<String> {
    let quoted = write::quote(engine, &col.name)?;
    Ok(if engine == Engine::Sqlite {
        // `quote()` gives the literal of the stored value, in its own storage class. For a
        // REAL it checks that the text reads back as the same number, and writes more
        // digits when it would not: `printf('%.17g')` does not (1e300 came back changed).
        format!("quote({quoted})")
    } else if engine == Engine::Mysql && col.base_type == "timestamp" {
        // In UTC, which the file loads in: `CAST` would give the session's time zone, and
        // the file would move every value when loaded where another zone is set. Taken
        // from the stored seconds, so no zone (and no change of the clocks) is involved;
        // the zero value is not a moment, and is kept as it is.
        format!(
                "CASE WHEN UNIX_TIMESTAMP({quoted}) = 0 THEN CAST({quoted} AS CHAR) \
                 ELSE CAST(DATE_ADD(TIMESTAMP'1970-01-01 00:00:00', INTERVAL UNIX_TIMESTAMP({quoted}) SECOND) AS CHAR) END"
            )
    } else if as_hex(engine, col) {
        match engine {
            Engine::Postgres => format!("encode({quoted}, 'hex')"),
            _ => format!("HEX({quoted})"),
        }
    } else if engine == Engine::Mysql && col.base_type == "float" {
        // A FLOAT as text keeps six digits (1234567.875 is 1234570); as a DOUBLE, every
        // digit of the stored value, which reads back as the same FLOAT.
        format!("CAST(CAST({quoted} AS DOUBLE) AS CHAR)")
    } else {
        write::rendered(engine, col, &quoted)
    })
}

/// Whether `text` is a number an engine reads as one, written in digits.
fn number(text: &str) -> bool {
    let body = text.strip_prefix('-').unwrap_or(text);
    let (mantissa, exponent) = match body.split_once(['e', 'E']) {
        Some((m, e)) => (m, Some(e.strip_prefix(['+', '-']).unwrap_or(e))),
        None => (body, None),
    };
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    let mantissa_ok = match mantissa.split_once('.') {
        Some((w, f)) => (w.is_empty() || digits(w)) && digits(f),
        None => digits(mantissa),
    };
    mantissa_ok && exponent.is_none_or(digits)
}

/// A value as the engine reads it back in an `INSERT`.
pub fn literal(engine: Engine, col: &ColumnMeta, value: Option<&str>) -> String {
    let Some(value) = value else {
        return "NULL".to_string();
    };
    // SQLite's page holds literals already (`page_sql`).
    if engine == Engine::Sqlite {
        return value.to_string();
    }
    if as_hex(engine, col) {
        return match engine {
            // bytea's hex input form.
            Engine::Postgres => format!("'\\x{value}'"),
            _ => format!("X'{value}'"),
        };
    }
    // A MySQL BIT is read as its number; a string would be stored as its character codes.
    if (col.kind == ValueKind::Number || (engine == Engine::Mysql && col.base_type == "bit"))
        && number(value)
    {
        return value.to_string();
    }
    match engine {
        // Written for the settings a file of these literals runs under (backslashes escape),
        // and escaped as mysqldump escapes: the `mysql` client turns a CR LF into LF and
        // ends a statement at a NUL, unless they are escapes.
        Engine::Mysql => {
            let mut out = String::with_capacity(value.len() + 2);
            out.push('\'');
            for ch in value.chars() {
                match ch {
                    '\\' => out.push_str("\\\\"),
                    '\'' => out.push_str("''"),
                    '\0' => out.push_str("\\0"),
                    '\n' => out.push_str("\\n"),
                    '\r' => out.push_str("\\r"),
                    '\u{1a}' => out.push_str("\\Z"),
                    c => out.push(c),
                }
            }
            out.push('\'');
            out
        }
        Engine::Sqlserver => format!("N'{}'", value.replace('\'', "''")),
        _ => format!("'{}'", value.replace('\'', "''")),
    }
}

/// `INSERT` statements for `rows` (as `page_sql` read them), `per_insert` rows each.
pub fn inserts(
    engine: Engine,
    table: &TableRef,
    meta: &TableMeta,
    computed: &[String],
    rows: &[Vec<Option<String>>],
    per_insert: usize,
) -> Result<String> {
    inserts_into(
        engine,
        &local_name(engine, table)?,
        meta,
        computed,
        rows,
        per_insert,
    )
}

/// [`inserts`] into `target`, a name already quoted (a copy writes MySQL's with its database).
pub fn inserts_into(
    engine: Engine,
    target: &str,
    meta: &TableMeta,
    computed: &[String],
    rows: &[Vec<Option<String>>],
    per_insert: usize,
) -> Result<String> {
    if per_insert == 0 || per_insert > MAX_ROWS_PER_INSERT {
        return Err(Error::Invalid(format!(
            "An INSERT of a dump holds 1 to {MAX_ROWS_PER_INSERT} rows"
        )));
    }
    let columns = written(meta, computed);
    let names = columns
        .iter()
        .map(|c| write::quote(engine, &c.name))
        .collect::<Result<Vec<_>>>()?
        .join(", ");
    // An identity column (GENERATED ALWAYS) refuses a value unless the INSERT says so.
    let overriding = if engine == Engine::Postgres && columns.iter().any(|c| c.generated) {
        " OVERRIDING SYSTEM VALUE"
    } else {
        ""
    };
    let mut out = String::new();
    for chunk in rows.chunks(per_insert) {
        out.push_str(&format!(
            "INSERT INTO {target} ({names}){overriding} VALUES\n"
        ));
        let values: Vec<String> = chunk
            .iter()
            .map(|row| {
                let cells: Vec<String> = columns
                    .iter()
                    .enumerate()
                    .map(|(i, col)| literal(engine, col, row.get(i).and_then(|v| v.as_deref())))
                    .collect();
                format!("  ({})", cells.join(", "))
            })
            .collect();
        out.push_str(&values.join(",\n"));
        out.push_str(";\n");
    }
    Ok(out)
}

/// The table's name as the file names it: without the database, so that the file loads
/// into whichever database it is run in; with the schema on PostgreSQL.
pub fn local_name(engine: Engine, table: &TableRef) -> Result<String> {
    Ok(match (engine, table.schema.as_deref()) {
        (Engine::Postgres, Some(schema)) => format!(
            "{}.{}",
            write::quote(engine, schema)?,
            write::quote(engine, &table.name)?
        ),
        _ => write::quote(engine, &table.name)?,
    })
}

/// A table's definition split around its rows: what must exist before them (the table, its
/// keys and checks), and what comes after them. Foreign keys, indexes and triggers come
/// after: a foreign key would check each row against rows not loaded yet (PostgreSQL has no
/// switch to turn that off), and a trigger would change the rows a second time.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Definition {
    /// Statements, each ending with `;`.
    pub before_rows: Vec<String>,
    pub after_rows: Vec<String>,
}

/// MySQL's session while rows load, as mysqldump sets it: a key of 0 stays 0 (not the next
/// number), backslashes escape whatever the server's default, TIMESTAMP values are in UTC as
/// written, foreign keys are not checked. The session's own settings are saved first.
pub(crate) const MYSQL_LOAD_SETTINGS: &str =
    "SET @puricat_sql_mode = @@SESSION.sql_mode, @puricat_foreign_key_checks = @@SESSION.foreign_key_checks, \
     @puricat_time_zone = @@SESSION.time_zone;\n\
     SET SESSION sql_mode = 'NO_AUTO_VALUE_ON_ZERO,STRICT_ALL_TABLES', SESSION foreign_key_checks = 0, \
     SESSION time_zone = '+00:00';\n";

/// The session's own settings, saved by [`MYSQL_LOAD_SETTINGS`], put back.
pub(crate) const MYSQL_OWN_SETTINGS: &str =
    "SET SESSION sql_mode = @puricat_sql_mode, SESSION foreign_key_checks = @puricat_foreign_key_checks, \
     SESSION time_zone = @puricat_time_zone;\n";

/// Statements as a file holds them: one per line, then a blank line.
pub fn statements(list: &[String]) -> String {
    if list.is_empty() {
        return String::new();
    }
    format!("{}\n\n", list.join("\n"))
}

/// What a dump starts with: what it is, and the session settings that make it read back as
/// it was written.
pub fn header(engine: Engine, table: &TableRef, written_at: &str, version: &str) -> String {
    let mut out = format!(
        "-- {} — written by PuriCat {version} on {written_at}\n\
         -- Run it in the database to load the table into. It creates the table, then adds its rows.\n\n",
        table.name.replace(['\n', '\r'], " ")
    );
    out.push_str(&settings(engine));
    out
}

/// The session settings a file of the export's literals runs under, then a blank line. The
/// session's own settings are put back by [`settings_back`].
pub fn settings(engine: Engine) -> String {
    match engine {
        Engine::Mysql => format!("SET NAMES utf8mb4;\n{MYSQL_LOAD_SETTINGS}\n"),
        Engine::Postgres => {
            "SET client_encoding = 'UTF8';\nSET standard_conforming_strings = on;\n\n".into()
        }
        Engine::Sqlite => "PRAGMA foreign_keys = OFF;\nBEGIN;\n\n".into(),
        Engine::Sqlserver => String::new(),
    }
}

/// What ends a file of the export's literals: the session's own settings put back.
pub fn settings_back(engine: Engine) -> String {
    match engine {
        Engine::Mysql => format!("\n{MYSQL_OWN_SETTINGS}"),
        Engine::Sqlite => "\nCOMMIT;\nPRAGMA foreign_keys = ON;\n".into(),
        _ => String::new(),
    }
}

/// On PostgreSQL, the sequences the columns' defaults draw from (`serial`): the definition
/// names them in `DEFAULT nextval('…')` without making them, so the file makes them first.
/// An identity column makes its own.
pub fn sequences(engine: Engine, meta: &TableMeta) -> String {
    statements(&sequence_statements(engine, meta))
}

/// [`sequences`], each statement.
pub fn sequence_statements(engine: Engine, meta: &TableMeta) -> Vec<String> {
    if engine != Engine::Postgres {
        return Vec::new();
    }
    meta.columns
        .iter()
        .filter_map(sequence_of)
        .map(|name| format!("CREATE SEQUENCE IF NOT EXISTS {name};"))
        .collect()
}

/// The sequence a PostgreSQL column's default draws from, as `regclass` writes its name
/// (already quoted where it needs to be): `app.items_code_seq` of
/// `nextval('app.items_code_seq'::regclass)`.
fn sequence_of(col: &ColumnMeta) -> Option<String> {
    let rest = col.default.as_deref()?.strip_prefix("nextval('")?;
    let (name, _) = rest.split_once("'::regclass)")?;
    Some(name.replace("''", "'"))
}

/// A definition as one statement of the file: SHOW CREATE TABLE ends without a `;`.
pub fn statement(definition: &str) -> String {
    let text = definition.trim_end();
    if text.ends_with(';') {
        format!("{text}\n\n")
    } else {
        format!("{text};\n\n")
    }
}

/// What a dump ends with. On PostgreSQL a sequence does not move when rows are loaded with
/// their own keys, so each column a sequence fills is set past the largest value loaded: a
/// default's sequence by its name, an identity's through `pg_get_serial_sequence`. Then the
/// settings of the header are put back.
pub fn footer(
    engine: Engine,
    table: &TableRef,
    meta: &TableMeta,
    computed: &[String],
    with_data: bool,
) -> Result<String> {
    let mut out = String::new();
    if with_data {
        let resets = sequence_resets(engine, table, meta, computed)?;
        if !resets.is_empty() {
            out.push('\n');
            out.push_str(&resets.join("\n"));
            out.push('\n');
        }
    }
    out.push_str(&settings_back(engine));
    Ok(out)
}

/// On PostgreSQL, each sequence a written column draws from set past the largest value
/// loaded: a default's sequence by its name, an identity's through `pg_get_serial_sequence`.
pub fn sequence_resets(
    engine: Engine,
    table: &TableRef,
    meta: &TableMeta,
    computed: &[String],
) -> Result<Vec<String>> {
    let mut out = Vec::new();
    if engine != Engine::Postgres {
        return Ok(out);
    }
    let name = local_name(engine, table)?;
    for col in written(meta, computed) {
        if col.kind != ValueKind::Number {
            continue;
        }
        let sequence = match sequence_of(col) {
            Some(seq) => format!("'{}'", seq.replace('\'', "''")),
            None if col.generated => format!(
                "pg_get_serial_sequence('{}', '{}')",
                name.replace('\'', "''"),
                col.name.replace('\'', "''")
            ),
            None => continue,
        };
        let quoted = write::quote(engine, &col.name)?;
        out.push(format!(
            // Never backwards: a sequence already past the rows (in use, or shared) stays.
            "SELECT setval({sequence}, GREATEST(COALESCE(MAX({quoted}), 0), COALESCE(pg_sequence_last_value({sequence}), 0), 1), \
             MAX({quoted}) IS NOT NULL OR pg_sequence_last_value({sequence}) IS NOT NULL) FROM {name};"
        ));
    }
    Ok(out)
}

/// What ends a dump: the definition's part that follows the rows (`after_rows`, empty when
/// the structure is not written), then the [`footer`].
pub fn ending(
    engine: Engine,
    table: &TableRef,
    meta: &TableMeta,
    computed: &[String],
    after_rows: &[String],
    with_data: bool,
) -> Result<String> {
    let mut out = String::new();
    if !after_rows.is_empty() {
        out.push('\n');
        out.push_str(&statements(after_rows));
    }
    out.push_str(&footer(engine, table, meta, computed, with_data)?);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn col(name: &str, kind: ValueKind) -> ColumnMeta {
        ColumnMeta {
            name: name.into(),
            data_type: "x".into(),
            kind,
            nullable: true,
            default: None,
            primary_key: false,
            generated: false,
            editable: true,
            base_type: "x".into(),
        }
    }

    #[test]
    fn a_page_after_a_key_starts_there() {
        let key = |name: &str, kind: ValueKind, base: &str| ColumnMeta {
            primary_key: true,
            nullable: false,
            base_type: base.into(),
            ..col(name, kind)
        };
        let table = TableRef {
            database: "d".into(),
            schema: Some("s".into()),
            name: "t".into(),
        };
        let two = TableMeta {
            columns: vec![
                key("shop", ValueKind::Text, "varchar"),
                key("n", ValueKind::Number, "int"),
                col("note", ValueKind::Text),
            ],
            primary_key: vec!["shop".into(), "n".into()],
            estimated_rows: None,
        };
        let after = ["it's".to_string(), "7".to_string()];
        let page = page_sql(Engine::Mysql, &table, &two, &[], 900, Some(&after), 10).unwrap();
        assert!(
            page.ends_with(
                "FROM `d`.`t` WHERE (`shop` > 'it''s') OR (`shop` = 'it''s' AND `n` > 7) \
                 ORDER BY `shop`, `n` LIMIT 10"
            ),
            "{page}"
        );
        // One column; no key given; a key of the wrong length: at the offset.
        let one = TableMeta {
            columns: vec![
                key("id", ValueKind::Number, "bigint"),
                col("v", ValueKind::Text),
            ],
            primary_key: vec!["id".into()],
            estimated_rows: None,
        };
        // PostgreSQL orders by the table's column, not the one read as text.
        let page = page_sql(
            Engine::Postgres,
            &table,
            &one,
            &[],
            900,
            Some(&["41".into()]),
            10,
        );
        let page = page.unwrap();
        assert!(
            page.ends_with(" WHERE \"id\" > 41 ORDER BY \"s\".\"t\".\"id\" LIMIT 10"),
            "{page}"
        );
        let page = page_sql(Engine::Postgres, &table, &one, &[], 900, None, 10).unwrap();
        assert!(
            page.ends_with("ORDER BY \"s\".\"t\".\"id\" LIMIT 10 OFFSET 900"),
            "{page}"
        );
        let page = page_sql(
            Engine::Postgres,
            &table,
            &two,
            &[],
            900,
            Some(&after[..1]),
            10,
        );
        assert!(page.unwrap().ends_with("LIMIT 10 OFFSET 900"));

        // Keys that do not compare as they order are read at the offset: an approximate
        // number, a MySQL ENUM.
        for (engine, base) in [
            (Engine::Mysql, "float"),
            (Engine::Mysql, "double"),
            (Engine::Postgres, "double precision"),
            (Engine::Postgres, "real"),
            (Engine::Mysql, "enum"),
            (Engine::Mysql, "set"),
        ] {
            let odd = TableMeta {
                columns: vec![key("k", ValueKind::Number, base)],
                primary_key: vec!["k".into()],
                estimated_rows: None,
            };
            let page = page_sql(engine, &table, &odd, &[], 900, Some(&["1".into()]), 10).unwrap();
            assert!(
                page.ends_with("OFFSET 900") && !page.contains("WHERE"),
                "{base}: {page}"
            );
        }

        // The cursor: the key of the last row read, for the page right after it only.
        let rows = vec![
            vec![Some("a".into()), Some("1".into()), None],
            vec![Some("b".into()), Some("2".into()), Some("x".into())],
        ];
        let mut cursor = Cursor::default();
        assert_eq!(cursor.after(0), None);
        cursor.note(0, &two, &[], &rows);
        assert_eq!(
            cursor.after(2),
            Some(&["b".to_string(), "2".to_string()][..])
        );
        assert_eq!(cursor.after(0), None, "a page asked for again");
        cursor.note(2, &two, &[], &[]);
        assert_eq!(cursor.after(2), None, "nothing more");
        // A NULL in the key (SQLite allows one), or a table without a key: no key to go on.
        cursor.note(0, &two, &[], &[vec![None, Some("1".into()), None]]);
        assert_eq!(cursor.after(1), None);
        let keyless = TableMeta {
            columns: vec![col("v", ValueKind::Text)],
            primary_key: vec![],
            estimated_rows: None,
        };
        cursor.note(0, &keyless, &[], &[vec![Some("v".into())]]);
        assert_eq!(cursor.after(1), None);
    }

    #[test]
    fn values_are_written_as_each_engine_reads_them() {
        let text = col("t", ValueKind::Text);
        let n = col("n", ValueKind::Number);
        let bin = col("b", ValueKind::Binary);
        assert_eq!(literal(Engine::Mysql, &text, None), "NULL");
        assert_eq!(
            literal(Engine::Mysql, &text, Some(r"it's a\b")),
            r"'it''s a\\b'"
        );
        assert_eq!(
            literal(Engine::Postgres, &text, Some(r"it's a\b")),
            r"'it''s a\b'"
        );
        // SQLite's page holds literals already.
        assert_eq!(literal(Engine::Sqlite, &text, Some("'ก'''")), "'ก'''");
        let bit = ColumnMeta {
            base_type: "bit".into(),
            ..col("f", ValueKind::Bool)
        };
        assert_eq!(literal(Engine::Mysql, &bit, Some("5")), "5");
        assert_eq!(literal(Engine::Sqlserver, &text, Some("ก'")), "N'ก'''");
        assert_eq!(literal(Engine::Mysql, &n, Some("-12.50")), "-12.50");
        assert_eq!(literal(Engine::Postgres, &n, Some("1e-5")), "1e-5");
        // A "number" the server wrote otherwise is a string, not a bare word.
        assert_eq!(literal(Engine::Postgres, &n, Some("NaN")), "'NaN'");
        assert_eq!(literal(Engine::Postgres, &n, Some("1; DROP")), "'1; DROP'");
        assert_eq!(literal(Engine::Mysql, &bin, Some("0A0B")), "X'0A0B'");
        assert_eq!(literal(Engine::Postgres, &bin, Some("0a0b")), r"'\x0a0b'");
        assert_eq!(
            literal(Engine::Mysql, &col("g", ValueKind::Other), Some("00")),
            "X'00'"
        );
        assert_eq!(
            literal(Engine::Postgres, &col("u", ValueKind::Other), Some("a-b")),
            "'a-b'"
        );
    }

    #[test]
    fn rows_are_batched_into_inserts_under_the_tables_own_name() {
        let meta = TableMeta {
            columns: vec![
                // An identity column: written, so the INSERT overrides it.
                ColumnMeta {
                    primary_key: true,
                    generated: true,
                    ..col("id", ValueKind::Number)
                },
                col("name", ValueKind::Text),
                // A computed column: left out.
                ColumnMeta {
                    generated: true,
                    editable: false,
                    ..col("total", ValueKind::Number)
                },
            ],
            primary_key: vec!["id".into()],
            estimated_rows: None,
        };
        let table = TableRef {
            database: "shop".into(),
            schema: Some("app".into()),
            name: "or\"ders".into(),
        };
        let rows: Vec<Vec<Option<String>>> = (1..=3)
            .map(|i| vec![Some(i.to_string()), Some(format!("n{i}"))])
            .collect();
        let computed = vec!["total".to_string()];
        let sql = inserts(Engine::Postgres, &table, &meta, &computed, &rows, 2).unwrap();
        assert_eq!(
            sql,
            "INSERT INTO \"app\".\"or\"\"ders\" (\"id\", \"name\") OVERRIDING SYSTEM VALUE VALUES\n  (1, 'n1'),\n  (2, 'n2');\n\
             INSERT INTO \"app\".\"or\"\"ders\" (\"id\", \"name\") OVERRIDING SYSTEM VALUE VALUES\n  (3, 'n3');\n"
        );
        let page = page_sql(Engine::Postgres, &table, &meta, &computed, 10, None, 5).unwrap();
        assert!(
            page.ends_with("ORDER BY \"app\".\"or\"\"ders\".\"id\" LIMIT 5 OFFSET 10"),
            "{page}"
        );
        assert!(
            !page.contains("total"),
            "a generated column is not read: {page}"
        );
        assert!(inserts(Engine::Mysql, &table, &meta, &computed, &rows, 0).is_err());
        assert!(page_sql(
            Engine::Mysql,
            &table,
            &meta,
            &computed,
            0,
            None,
            MAX_PAGE + 1
        )
        .is_err());
    }

    #[test]
    fn numbers_are_digits_and_nothing_else() {
        for yes in ["0", "-1", "12.5", ".5", "1e10", "1.5E-3"] {
            assert!(number(yes), "{yes}");
        }
        for no in ["", "-", "1.", "abc", "1e", "1 2", "0x10", "Infinity", "--1"] {
            assert!(!number(no), "{no}");
        }
    }
}
