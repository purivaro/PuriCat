//! Two tables' rows compared by their primary key, and a script that makes the target like
//! the source ([ADR 0044]). Same engine only. Every value is read as the SQL export reads it
//! ([`super::dump`]), so equal text is an equal value, and the script writes it back with the
//! export's literals. Nothing is written: the script opens in a query tab.
//!
//! [ADR 0044]: ../../../../docs/adr/0044-data-sync.md

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};

use serde::Serialize;

use super::{dump, write, ColumnMeta, Session, TableMeta, TableRef};
use crate::model::Engine;
use crate::{Error, Result};

/// Rows read at a time, from either table.
const PAGE: usize = 1_000;
/// Keys of each kind kept to show.
const SAMPLES: usize = 20;
/// Differences above which no script is written: the counts are still given.
pub const MAX_DIFFERENCES: u64 = 10_000;

#[derive(Serialize, Clone, Debug, Default, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct DataComparison {
    /// The primary key both tables have.
    pub key: Vec<String>,
    /// The columns compared: those both tables have, which neither server computes.
    pub columns: Vec<String>,
    /// Columns not compared: on one side only, or computed by a server.
    pub left_out: Vec<String>,
    pub same: u64,
    pub only_in_source: u64,
    pub only_in_target: u64,
    pub different: u64,
    /// The first keys of each kind, as the key's values joined with ", ".
    pub samples: Samples,
    /// Statements that make the target like the source: inserts, updates, and the rows only
    /// in the target deleted as comments. `None` when nothing differs, or when more than
    /// [`MAX_DIFFERENCES`] do.
    pub script: Option<String>,
}

#[derive(Serialize, Clone, Debug, Default, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Samples {
    pub only_in_source: Vec<String>,
    pub only_in_target: Vec<String>,
    pub different: Vec<String>,
}

/// Compare `from` on `source` with `to` on `target`. `stop` ends it between pages.
pub async fn compare(
    source: &Session,
    from: &TableRef,
    target: &Session,
    to: &TableRef,
    stop: &AtomicBool,
) -> Result<DataComparison> {
    let engine = source.engine();
    if engine == Engine::Sqlserver || target.engine() == Engine::Sqlserver {
        return Err(super::not_for_sqlserver());
    }
    if target.engine() != engine {
        return Err(Error::Invalid(
            "Rows are compared between tables of the same kind of database".into(),
        ));
    }
    let a = source.describe_table(from).await?;
    let b = target.describe_table(to).await?;
    let computed_a = source.computed_columns(from).await?;
    let computed_b = target.computed_columns(to).await?;
    if a.primary_key.is_empty() || b.primary_key.is_empty() {
        return Err(Error::Invalid(format!(
            "Rows are matched by the primary key, and {} has none",
            if a.primary_key.is_empty() {
                &from.name
            } else {
                &to.name
            }
        )));
    }
    let same_key = a.primary_key.len() == b.primary_key.len()
        && a.primary_key.iter().all(|k| b.primary_key.contains(k));
    if !same_key {
        return Err(Error::Invalid(format!(
            "The primary keys differ: ({}) and ({})",
            a.primary_key.join(", "),
            b.primary_key.join(", ")
        )));
    }

    // PostgreSQL numbers an identity column GENERATED ALWAYS itself, and refuses an UPDATE
    // that sets it: unless it is the key, each side's own numbers are not compared.
    let numbered = identity_always(target, to).await?;
    // The columns both have, in the source's order; the key's first.
    let compared: Vec<String> = a
        .columns
        .iter()
        .filter(|c| !computed_a.contains(&c.name) && !computed_b.contains(&c.name))
        .filter(|c| !numbered.contains(&c.name) || a.primary_key.contains(&c.name))
        .filter(|c| b.columns.iter().any(|d| d.name == c.name))
        .map(|c| c.name.clone())
        .collect();
    let mut left_out: Vec<String> = a
        .columns
        .iter()
        .chain(b.columns.iter())
        .map(|c| c.name.clone())
        .filter(|n| !compared.contains(n))
        .collect();
    left_out.dedup();
    let mut ordered: Vec<String> = a.primary_key.clone();
    ordered.extend(
        compared
            .iter()
            .filter(|c| !a.primary_key.contains(c))
            .cloned(),
    );
    let cols_a = columns_of(&a, &ordered)?;
    let cols_b = columns_of(&b, &ordered)?;
    let keys = a.primary_key.len();
    let key_a: Vec<&ColumnMeta> = cols_a[..keys].to_vec();
    let key_b: Vec<&ColumnMeta> = cols_b[..keys].to_vec();
    // Read in the source's key order: a table of only the compared columns.
    let reading = TableMeta {
        columns: cols_a.iter().map(|c| (*c).clone()).collect(),
        primary_key: a.primary_key.clone(),
        estimated_rows: None,
    };
    let keys_of_b = TableMeta {
        columns: key_b.iter().map(|c| (*c).clone()).collect(),
        primary_key: b.primary_key.clone(),
        estimated_rows: None,
    };

    let mut out = DataComparison {
        key: a.primary_key.clone(),
        columns: ordered.clone(),
        left_out,
        ..DataComparison::default()
    };
    let mut inserts: Vec<Vec<Option<String>>> = Vec::new();
    let mut updates: Vec<String> = Vec::new();
    let mut deletes: Vec<String> = Vec::new();
    let differences = |o: &DataComparison| o.only_in_source + o.only_in_target + o.different;
    let name_b = dump::local_name(engine, to)?;

    // The source's rows, each looked for in the target by its key.
    let mut offset = 0u64;
    let mut cursor = dump::Cursor::default();
    loop {
        cancelled(stop)?;
        let after = cursor.after(offset);
        let sql = dump::page_sql(engine, from, &reading, &[], offset, after, PAGE)?;
        let rows = source.read_exact(&from.database, &sql).await?;
        cursor.note(offset, &reading, &[], &rows);
        offset += rows.len() as u64;
        if rows.is_empty() {
            break;
        }
        let page_keys: Vec<Vec<Option<String>>> = rows.iter().map(|r| r[..keys].to_vec()).collect();
        refuse_null_keys(engine, from, &page_keys)?;
        let found = target
            .read_exact(
                &to.database,
                &dump::rows_by_keys_sql(engine, to, &cols_b, &key_b, &page_keys)?,
            )
            .await?;
        let found: HashMap<Vec<Option<String>>, Vec<Option<String>>> =
            found.into_iter().map(|r| (r[..keys].to_vec(), r)).collect();
        for row in &rows {
            match found.get(&row[..keys]) {
                None => {
                    out.only_in_source += 1;
                    sample(&mut out.samples.only_in_source, &row[..keys]);
                    if differences(&out) <= MAX_DIFFERENCES {
                        inserts.push(row.clone());
                    }
                }
                Some(there) if there == row => out.same += 1,
                Some(there) => {
                    out.different += 1;
                    sample(&mut out.samples.different, &row[..keys]);
                    if differences(&out) <= MAX_DIFFERENCES {
                        updates.push(update(engine, &name_b, &cols_b, keys, row, there)?);
                    }
                }
            }
        }
        if rows.len() < PAGE {
            break;
        }
    }

    // The target's keys, each looked for in the source: those it lacks are only there.
    let mut offset = 0u64;
    let mut cursor = dump::Cursor::default();
    loop {
        cancelled(stop)?;
        let after = cursor.after(offset);
        let sql = dump::page_sql(engine, to, &keys_of_b, &[], offset, after, PAGE)?;
        let page_keys = target.read_exact(&to.database, &sql).await?;
        refuse_null_keys(engine, to, &page_keys)?;
        cursor.note(offset, &keys_of_b, &[], &page_keys);
        offset += page_keys.len() as u64;
        if page_keys.is_empty() {
            break;
        }
        let found = source
            .read_exact(
                &from.database,
                &dump::rows_by_keys_sql(engine, from, &key_a, &key_a, &page_keys)?,
            )
            .await?;
        for key in &page_keys {
            if !found.contains(key) {
                out.only_in_target += 1;
                sample(&mut out.samples.only_in_target, key);
                if differences(&out) <= MAX_DIFFERENCES {
                    deletes.push(commented(&format!(
                        "DELETE FROM {name_b} WHERE {};",
                        key_condition(engine, &key_b, key)
                    )));
                }
            }
        }
        if page_keys.len() < PAGE {
            break;
        }
    }

    if differences(&out) > 0 && differences(&out) <= MAX_DIFFERENCES {
        let target_meta = TableMeta {
            columns: cols_b.iter().map(|c| (*c).clone()).collect(),
            primary_key: b.primary_key.clone(),
            estimated_rows: None,
        };
        let mut script = format!(
            "-- Make {} like {}: {} rows added, {} changed. Rows only in {} are left as they are;\n\
             -- the statements that would delete them are at the end, as comments.\n\n",
            place(to),
            place(from),
            out.only_in_source,
            out.different,
            place(to),
        );
        // No session settings: the script runs in a query tab, where a statement that fails
        // would leave them on the tab's connection. Its literals read the same in any session.
        if !inserts.is_empty() {
            script.push_str(&insert_statements(engine, &name_b, &cols_b, &inserts)?);
            let resets = dump::sequence_resets(engine, to, &target_meta, &[])?;
            if !resets.is_empty() {
                script.push_str(&resets.join("\n"));
                script.push('\n');
            }
            script.push('\n');
        }
        if !updates.is_empty() {
            script.push_str(&updates.join("\n"));
            script.push_str("\n\n");
        }
        if !deletes.is_empty() {
            script.push_str(&format!("-- Only in {}:\n", place(to)));
            script.push_str(&deletes.join("\n"));
            script.push('\n');
        }
        out.script = Some(script);
    }
    Ok(out)
}

/// On PostgreSQL, the table's identity columns GENERATED ALWAYS.
async fn identity_always(session: &Session, table: &TableRef) -> Result<Vec<String>> {
    if session.engine() != Engine::Postgres {
        return Ok(Vec::new());
    }
    let name = dump::local_name(Engine::Postgres, table)?.replace('\'', "''");
    let rows = session
        .read_exact(
            &table.database,
            &format!(
                "SELECT attname::text FROM pg_attribute WHERE attrelid = '{name}'::regclass \
                 AND attnum > 0 AND NOT attisdropped AND attidentity = 'a'"
            ),
        )
        .await?;
    Ok(rows
        .into_iter()
        .filter_map(|r| r.into_iter().next().flatten())
        .collect())
}

/// The columns named, in that order, from a table's description.
fn columns_of<'a>(meta: &'a TableMeta, names: &[String]) -> Result<Vec<&'a ColumnMeta>> {
    names.iter().map(|n| write::column(meta, n)).collect()
}

/// `UPDATE` of the columns whose value differs, by the row's key.
fn update(
    engine: Engine,
    name: &str,
    columns: &[&ColumnMeta],
    keys: usize,
    row: &[Option<String>],
    there: &[Option<String>],
) -> Result<String> {
    let mut set = Vec::new();
    for (i, col) in columns.iter().enumerate().skip(keys) {
        if row.get(i) != there.get(i) {
            set.push(format!(
                "{} = {}",
                write::quote(engine, &col.name)?,
                script_literal(engine, col, row.get(i).and_then(|v| v.as_deref()))
            ));
        }
    }
    Ok(format!(
        "UPDATE {name} SET {} WHERE {};",
        set.join(", "),
        key_condition(engine, &columns[..keys], &row[..keys])
    ))
}

fn key_condition(engine: Engine, key: &[&ColumnMeta], values: &[Option<String>]) -> String {
    key.iter()
        .enumerate()
        .map(|(i, col)| {
            format!(
                "{} = {}",
                write::quote(engine, &col.name).unwrap_or_else(|_| col.name.clone()),
                script_literal(engine, col, values.get(i).and_then(|v| v.as_deref()))
            )
        })
        .collect::<Vec<_>>()
        .join(" AND ")
}

fn sample(list: &mut Vec<String>, key: &[Option<String>]) {
    if list.len() < SAMPLES {
        list.push(
            key.iter()
                .map(|v| v.clone().unwrap_or_else(|| "NULL".into()))
                .collect::<Vec<_>>()
                .join(", "),
        );
    }
}

fn cancelled(stop: &AtomicBool) -> Result<()> {
    if stop.load(Ordering::Relaxed) {
        return Err(Error::Conflict("Cancelled".into()));
    }
    Ok(())
}

/// A table's place, for the script's comments: a line break in a name would end the comment.
fn place(table: &TableRef) -> String {
    let text = match &table.schema {
        Some(schema) => format!("{}.{schema}.{}", table.database, table.name),
        None => format!("{}.{}", table.database, table.name),
    };
    text.replace(['\r', '\n'], " ")
}

/// A statement as comment lines: every line of it, since a value may hold a line break, which
/// would end a `--` comment and let the rest run.
fn commented(statement: &str) -> String {
    statement
        .split(['\r', '\n'])
        .map(|line| format!("-- {line}"))
        .collect::<Vec<_>>()
        .join("\n")
}

/// A literal for the sync script, which runs in a query tab under that tab's own session:
/// it must mean the same whatever the session's settings. MySQL text with a backslash or a
/// control character is written in hex (`NO_BACKSLASH_ESCAPES` would read an escape as two
/// characters), and a TIMESTAMP (read in UTC) is converted to the session's zone; PostgreSQL
/// text with a backslash is an `E''` string (`standard_conforming_strings` may be off).
fn script_literal(engine: Engine, col: &ColumnMeta, value: Option<&str>) -> String {
    let plain = dump::literal(engine, col, value);
    let Some(v) = value else { return plain };
    if !plain.starts_with('\'') {
        return plain;
    }
    match engine {
        Engine::Mysql if col.base_type == "timestamp" && !v.starts_with("0000-00-00") => {
            format!("CONVERT_TZ({plain}, '+00:00', @@session.time_zone)")
        }
        Engine::Mysql if v.contains(['\\', '\0', '\n', '\r', '\u{1a}']) => {
            let hex: String = v.as_bytes().iter().map(|b| format!("{b:02X}")).collect();
            format!("_utf8mb4 X'{hex}'")
        }
        Engine::Postgres if v.contains('\\') => format!("E{}", plain.replace('\\', "\\\\")),
        _ => plain,
    }
}

/// Multi-row `INSERT`s of the script, 100 rows each, with its literals.
fn insert_statements(
    engine: Engine,
    name: &str,
    columns: &[&ColumnMeta],
    rows: &[Vec<Option<String>>],
) -> Result<String> {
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
    for chunk in rows.chunks(100) {
        let values: Vec<String> = chunk
            .iter()
            .map(|row| {
                let cells: Vec<String> = columns
                    .iter()
                    .enumerate()
                    .map(|(i, col)| {
                        script_literal(engine, col, row.get(i).and_then(|v| v.as_deref()))
                    })
                    .collect();
                format!("  ({})", cells.join(", "))
            })
            .collect();
        out.push_str(&format!(
            "INSERT INTO {name} ({names}){overriding} VALUES\n{};\n",
            values.join(",\n")
        ));
    }
    Ok(out)
}

/// Rows are matched by their key: a NULL in it (SQLite allows one) matches nothing.
fn refuse_null_keys(engine: Engine, table: &TableRef, keys: &[Vec<Option<String>>]) -> Result<()> {
    let null = |v: &Option<String>| match v {
        None => true,
        // SQLite's reader gives literals: NULL is the word, a text 'NULL' is quoted.
        Some(text) => engine == Engine::Sqlite && text == "NULL",
    };
    if keys.iter().any(|key| key.iter().any(null)) {
        return Err(Error::Invalid(format!(
            "{} has rows whose primary key holds NULL: such rows cannot be matched",
            table.name
        )));
    }
    Ok(())
}
