//! A table copied into another database of the same kind ([ADR 0042]): made from its own
//! definition, split around its rows as a SQL export writes it ([`super::dump`]), and filled
//! with the export's reader and literals, so every value arrives whole. Same engine only: the
//! definition is the source server's own text.
//!
//! [ADR 0042]: ../../../../docs/adr/0042-copy-a-table.md

use std::collections::HashMap;

use serde::Serialize;

use super::{dump, ObjectKind, Session, TableMeta, TableRef};
use crate::model::Engine;
use crate::{Error, Result};

/// What a copy runs on the target, worked out before anything runs.
#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Plan {
    /// The table copied.
    pub source: TableRef,
    /// Where the table goes: its own name, in the target database (and in the same schema).
    pub target: TableRef,
    /// Run first: on PostgreSQL the sequences its defaults draw from, then the table with its
    /// keys, checks and comments.
    pub before_rows: Vec<String>,
    /// Run after the rows, one at a time: foreign keys, indexes, triggers, and on PostgreSQL
    /// the sequences set past the rows copied.
    pub after_rows: Vec<String>,
    pub estimated_rows: Option<i64>,
    #[serde(skip)]
    pub meta: TableMeta,
    /// Columns the server computes, left out of the rows.
    #[serde(skip)]
    pub computed: Vec<String>,
}

/// A statement after the rows that the target refused. The table and its rows are there.
#[derive(Serialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Unapplied {
    pub statement: String,
    pub error: String,
}

/// The plan of copying `table` from `source` into `database` on `target`. Refused when the
/// engines differ, when the target already has an object of that name, when (on PostgreSQL)
/// the target database has no schema of that name, or when a foreign key of the table
/// refers to a table the target does not have.
pub async fn plan(
    source: &Session,
    table: &TableRef,
    target: &Session,
    database: &str,
    with_data: bool,
) -> Result<Plan> {
    let mut plans = plan_tables(
        source,
        std::slice::from_ref(table),
        target,
        database,
        with_data,
    )
    .await?;
    Ok(plans.remove(0))
}

/// A copy of every table of a database (on PostgreSQL, of a schema): the plans, made
/// together ([`plan_tables`]), and the views and materialized views a copy of tables leaves
/// behind, by name.
#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct DatabasePlan {
    pub tables: Vec<Plan>,
    pub left_out: Vec<String>,
}

/// The plan of copying every table of `database` (and `schema`) into `target_database`.
pub async fn plan_database(
    source: &Session,
    database: &str,
    schema: Option<&str>,
    target: &Session,
    target_database: &str,
    with_data: bool,
) -> Result<DatabasePlan> {
    let objects = source.list_objects(database, schema).await?;
    let (tables, others): (Vec<_>, Vec<_>) = objects
        .into_iter()
        .partition(|o| o.kind == ObjectKind::Table);
    let tables: Vec<TableRef> = tables
        .into_iter()
        .map(|o| TableRef {
            database: database.to_string(),
            schema: schema.map(str::to_string),
            name: o.name,
        })
        .collect();
    if tables.is_empty() {
        let place = schema.map_or(database.to_string(), |s| format!("{database}.{s}"));
        return Err(Error::Invalid(format!("{place} has no tables to copy")));
    }
    Ok(DatabasePlan {
        tables: plan_tables(source, &tables, target, target_database, with_data).await?,
        left_out: others.into_iter().map(|o| o.name).collect(),
    })
}

/// The plans of copying several tables of one database (and schema) together, in their
/// order. Their foreign keys may refer to each other: they are all made before any foreign
/// key is added. Every name already taken, and every table referred to that is neither among
/// them nor on the target, is said at once.
pub async fn plan_tables(
    source: &Session,
    tables: &[TableRef],
    target: &Session,
    database: &str,
    with_data: bool,
) -> Result<Vec<Plan>> {
    let engine = source.engine();
    if engine == Engine::Sqlserver || target.engine() == Engine::Sqlserver {
        return Err(super::not_for_sqlserver());
    }
    if target.engine() != engine {
        return Err(Error::Invalid(format!(
            "A table is copied to a database of the same kind ({}). To write its rows into a table of another kind, use Copy rows to…",
            engine_name(engine)
        )));
    }
    let into = |table: &TableRef| TableRef {
        database: database.to_string(),
        schema: table.schema.clone(),
        name: table.name.clone(),
    };
    let mut schemas_checked: Vec<String> = Vec::new();
    let mut listed: HashMap<(String, Option<String>), Vec<String>> = HashMap::new();
    let mut taken = Vec::new();
    for table in tables {
        if let Some(schema) = &table.schema {
            if !schemas_checked.contains(schema) {
                let schemas = target.list_schemas(database).await?;
                if !schemas.iter().any(|s| &s.name == schema) {
                    return Err(Error::Invalid(format!(
                        "{database} has no schema {schema}. The tables keep their schema: create it there first"
                    )));
                }
                schemas_checked.push(schema.clone());
            }
        }
        let to = into(table);
        if has(target, &mut listed, &to).await? {
            taken.push(to.name);
        }
    }
    if !taken.is_empty() {
        return Err(Error::Invalid(format!(
            "{} already has {}. To add rows to a table that is there, use Copy rows to…",
            place(&into(&tables[0])),
            taken.join(", ")
        )));
    }

    // The tables their foreign keys refer to must be there, or be among those copied.
    let mut missing: Vec<String> = Vec::new();
    for table in tables {
        for referred in referred_tables(source, table).await? {
            if tables.contains(&referred) {
                continue;
            }
            let there = TableRef {
                database: if referred.database == table.database {
                    database.to_string()
                } else {
                    referred.database.clone()
                },
                ..referred
            };
            let named = place_of_table(&there);
            if !missing.contains(&named) && !has(target, &mut listed, &there).await? {
                missing.push(named);
            }
        }
    }
    if !missing.is_empty() {
        return Err(Error::Invalid(format!(
            "{} foreign keys refer to {}, which the target does not have. Copy {} first",
            if tables.len() == 1 { "Its" } else { "Their" },
            missing.join(", "),
            if missing.len() == 1 {
                "that table"
            } else {
                "those tables"
            }
        )));
    }

    let mut plans = Vec::with_capacity(tables.len());
    for table in tables {
        let to = into(table);
        let definition = source
            .table_definition_around_rows(table, ObjectKind::Table)
            .await?;
        let meta = source.describe_table(table).await?;
        let computed = if with_data {
            source.computed_columns(table).await?
        } else {
            Vec::new()
        };
        let mut before_rows = dump::sequence_statements(engine, &meta);
        before_rows.extend(definition.before_rows);
        let mut after_rows = definition.after_rows;
        if with_data {
            after_rows.extend(dump::sequence_resets(engine, &to, &meta, &computed)?);
        }
        plans.push(Plan {
            estimated_rows: if with_data {
                meta.estimated_rows
            } else {
                Some(0)
            },
            source: table.clone(),
            target: to,
            before_rows,
            after_rows,
            meta,
            computed,
        });
    }
    Ok(plans)
}

/// Make the table on the target. On PostgreSQL the statements run as one, so a failure
/// leaves nothing; MySQL and SQLite make the table in a single statement.
pub async fn create(target: &Session, plan: &Plan) -> Result<()> {
    let database = &plan.target.database;
    if target.engine() == Engine::Postgres {
        return target
            .run_definition(database, &plan.before_rows.join("\n"))
            .await;
    }
    for sql in &plan.before_rows {
        target.run_definition(database, sql).await?;
    }
    Ok(())
}

/// One page of the rows: read from the source with the export's reader, written to the
/// target with its literals, in one transaction. `cursor` carries the key of the last row
/// read from one page to the next ([`dump::Cursor`]). Returns how many rows it read: fewer
/// than `limit` means there are no more.
pub async fn copy_page(
    source: &Session,
    table: &TableRef,
    target: &Session,
    plan: &Plan,
    offset: u64,
    cursor: &mut dump::Cursor,
    limit: usize,
) -> Result<usize> {
    let rows = source
        .dump_page(
            table,
            &plan.meta,
            &plan.computed,
            offset,
            cursor.after(offset),
            limit,
        )
        .await?;
    cursor.note(offset, &plan.meta, &plan.computed, &rows);
    if rows.is_empty() {
        return Ok(0);
    }
    let sql = dump::inserts(
        target.engine(),
        &plan.target,
        &plan.meta,
        &plan.computed,
        &rows,
        dump::MAX_ROWS_PER_INSERT,
    )?;
    target.load_rows(&plan.target.database, &sql).await?;
    Ok(rows.len())
}

/// Run what comes after the rows, each statement on its own. Those the target refuses (a
/// trigger's function it does not have, say) are returned with the reason, and the rest run.
pub async fn finish(target: &Session, plan: &Plan) -> Vec<Unapplied> {
    let mut refused = Vec::new();
    for sql in &plan.after_rows {
        if let Err(e) = target.run_definition(&plan.target.database, sql).await {
            refused.push(Unapplied {
                statement: sql.clone(),
                error: e.to_string(),
            });
        }
    }
    refused
}

/// The tables a table's foreign keys refer to.
async fn referred_tables(source: &Session, table: &TableRef) -> Result<Vec<TableRef>> {
    if source.engine() == Engine::Sqlite {
        let rows = source
            .query_text(
                &table.database,
                "SELECT DISTINCT \"table\" FROM pragma_foreign_key_list(?)",
                &[Some(table.name.clone())],
            )
            .await?;
        return Ok(rows
            .into_iter()
            .filter_map(|r| r.into_iter().next().flatten())
            .map(|name| TableRef {
                database: table.database.clone(),
                schema: None,
                name,
            })
            .collect());
    }
    Ok(source
        .foreign_keys(table)
        .await?
        .into_iter()
        .map(|fk| fk.references)
        .collect())
}

/// Does the target have an object of that name in that database (and schema)? Each place is
/// listed once.
async fn has(
    target: &Session,
    listed: &mut HashMap<(String, Option<String>), Vec<String>>,
    table: &TableRef,
) -> Result<bool> {
    let key = (table.database.clone(), table.schema.clone());
    if !listed.contains_key(&key) {
        let names = target
            .list_objects(&table.database, table.schema.as_deref())
            .await?
            .into_iter()
            .map(|o| o.name)
            .collect();
        listed.insert(key.clone(), names);
    }
    Ok(listed
        .get(&key)
        .is_some_and(|names| names.contains(&table.name)))
}

fn place(table: &TableRef) -> String {
    match &table.schema {
        Some(schema) => format!("{}.{schema}", table.database),
        None => table.database.clone(),
    }
}

fn place_of_table(table: &TableRef) -> String {
    format!("{}.{}", place(table), table.name)
}

fn engine_name(engine: Engine) -> &'static str {
    match engine {
        Engine::Mysql => "MySQL",
        Engine::Postgres => "PostgreSQL",
        Engine::Sqlite => "SQLite",
        Engine::Sqlserver => "SQL Server",
    }
}
