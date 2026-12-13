//! Stored procedures, functions and triggers: listed in the explorer under a database or a
//! schema, and their text read for a dialog ([ADR 0040](../../../../docs/adr/0040-routines-in-the-explorer.md)).
//! Read only: nothing here runs or changes a routine.
//!
//! A routine is named back to the server by an `id` the listing gave: its name on MySQL and
//! SQLite (with its kind), its object id on PostgreSQL and SQL Server, where several
//! functions can share a name (PostgreSQL overloads them by their arguments).

use serde::{Deserialize, Serialize};

use super::{ident, mysql::MySqlSession, postgres::PgSession, sqlite::SqliteSession};
use crate::{Error, Result};

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum RoutineKind {
    Procedure,
    Function,
    Trigger,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Routine {
    /// What the server is asked for again: a name, or an object id.
    pub id: String,
    pub name: String,
    pub kind: RoutineKind,
    /// PostgreSQL's arguments, which tell overloads apart (`integer, text`).
    #[serde(default)]
    pub arguments: Option<String>,
    /// The table a trigger fires on.
    #[serde(default)]
    pub table: Option<String>,
}

fn at(row: &[Option<String>], i: usize) -> Option<String> {
    row.get(i).cloned().flatten()
}

fn not_readable(name: &str) -> Error {
    Error::Unsupported(format!(
        "The server did not give the text of {name}: this account may not read it, or it is encrypted"
    ))
}

// ---- MySQL ---------------------------------------------------------------------------

pub(super) async fn mysql_list(s: &MySqlSession, database: &str) -> Result<Vec<Routine>> {
    let db = [Some(database.to_string())];
    let mut out: Vec<Routine> = s
        .query_text(
            "SELECT ROUTINE_NAME, ROUTINE_TYPE FROM information_schema.ROUTINES \
             WHERE ROUTINE_SCHEMA = ? ORDER BY ROUTINE_NAME, ROUTINE_TYPE",
            &db,
        )
        .await?
        .into_iter()
        .filter_map(|r| {
            let name = at(&r, 0)?;
            Some(Routine {
                id: name.clone(),
                kind: if at(&r, 1).as_deref() == Some("PROCEDURE") {
                    RoutineKind::Procedure
                } else {
                    RoutineKind::Function
                },
                name,
                arguments: None,
                table: None,
            })
        })
        .collect();
    out.extend(
        s.query_text(
            "SELECT TRIGGER_NAME, EVENT_OBJECT_TABLE FROM information_schema.TRIGGERS \
             WHERE TRIGGER_SCHEMA = ? ORDER BY TRIGGER_NAME",
            &db,
        )
        .await?
        .into_iter()
        .filter_map(|r| {
            let name = at(&r, 0)?;
            Some(Routine {
                id: name.clone(),
                name,
                kind: RoutineKind::Trigger,
                arguments: None,
                table: at(&r, 1),
            })
        }),
    );
    Ok(out)
}

pub(super) async fn mysql_definition(
    s: &MySqlSession,
    database: &str,
    routine: &Routine,
) -> Result<String> {
    let what = match routine.kind {
        RoutineKind::Procedure => "PROCEDURE",
        RoutineKind::Function => "FUNCTION",
        RoutineKind::Trigger => "TRIGGER",
    };
    let sql = format!(
        "SHOW CREATE {what} {}.{}",
        ident::mysql(database)?,
        ident::mysql(&routine.id)?
    );
    // The statement is the third column of each answer; it is NULL for an account that may
    // not read the routine's body.
    let row = s
        .query_text(&sql, &[])
        .await?
        .into_iter()
        .next()
        .ok_or_else(|| Error::NotFound(format!("Routine {}", routine.name)))?;
    at(&row, 2).ok_or_else(|| not_readable(&routine.name))
}

// ---- PostgreSQL ----------------------------------------------------------------------

pub(super) async fn postgres_list(
    s: &PgSession,
    database: &str,
    schema: &str,
) -> Result<Vec<Routine>> {
    let schema = [Some(schema.to_string())];
    // Functions an extension brought are the extension's: left out, as psql's \df+ does not.
    let mut out: Vec<Routine> = s
        .query_text(
            database,
            "SELECT p.oid::text, p.proname::text, p.prokind::text, pg_get_function_identity_arguments(p.oid) \
             FROM pg_proc p JOIN pg_namespace n ON n.oid = p.pronamespace \
             WHERE n.nspname = $1 AND p.prokind IN ('f', 'p') \
               AND NOT EXISTS (SELECT 1 FROM pg_depend d WHERE d.classid = 'pg_proc'::regclass \
                 AND d.objid = p.oid AND d.deptype = 'e') \
             ORDER BY 2, 4",
            &schema,
        )
        .await?
        .into_iter()
        .filter_map(|r| {
            Some(Routine {
                id: at(&r, 0)?,
                name: at(&r, 1)?,
                kind: if at(&r, 2).as_deref() == Some("p") {
                    RoutineKind::Procedure
                } else {
                    RoutineKind::Function
                },
                arguments: at(&r, 3),
                table: None,
            })
        })
        .collect();
    out.extend(
        s.query_text(
            database,
            "SELECT t.oid::text, t.tgname::text, c.relname::text \
             FROM pg_trigger t JOIN pg_class c ON c.oid = t.tgrelid \
               JOIN pg_namespace n ON n.oid = c.relnamespace \
             WHERE n.nspname = $1 AND NOT t.tgisinternal ORDER BY 2, 3",
            &schema,
        )
        .await?
        .into_iter()
        .filter_map(|r| {
            Some(Routine {
                id: at(&r, 0)?,
                name: at(&r, 1)?,
                kind: RoutineKind::Trigger,
                arguments: None,
                table: at(&r, 2),
            })
        }),
    );
    Ok(out)
}

pub(super) async fn postgres_definition(
    s: &PgSession,
    database: &str,
    routine: &Routine,
) -> Result<String> {
    // The id is the object's oid, as the listing gave it: a number, and nothing else.
    let oid: u32 = routine
        .id
        .parse()
        .map_err(|_| Error::Invalid(format!("“{}” is not an object id", routine.id)))?;
    let sql = match routine.kind {
        RoutineKind::Trigger => {
            "SELECT pg_get_triggerdef(t.oid, true) || ';' FROM pg_trigger t WHERE t.oid = $1::oid"
        }
        _ => "SELECT pg_get_functiondef(p.oid) FROM pg_proc p WHERE p.oid = $1::oid",
    };
    s.query_text(database, sql, &[Some(oid.to_string())])
        .await?
        .into_iter()
        .next()
        .and_then(|r| at(&r, 0))
        .map(|text| text.trim_end().to_string())
        .ok_or_else(|| Error::NotFound(format!("Routine {}", routine.name)))
}

// ---- SQLite --------------------------------------------------------------------------

/// A SQLite file has triggers, and no procedures or functions of its own.
pub(super) async fn sqlite_list(s: &SqliteSession, database: &str) -> Result<Vec<Routine>> {
    super::sqlite::only_main(database)?;
    Ok(s.query_text(
        "SELECT name, tbl_name FROM main.sqlite_master WHERE type = 'trigger' ORDER BY name",
        &[],
    )
    .await?
    .into_iter()
    .filter_map(|r| {
        let name = at(&r, 0)?;
        Some(Routine {
            id: name.clone(),
            name,
            kind: RoutineKind::Trigger,
            arguments: None,
            table: at(&r, 1),
        })
    })
    .collect())
}

pub(super) async fn sqlite_definition(
    s: &SqliteSession,
    database: &str,
    routine: &Routine,
) -> Result<String> {
    super::sqlite::only_main(database)?;
    s.query_text(
        "SELECT sql FROM main.sqlite_master WHERE type = 'trigger' AND name = ?",
        &[Some(routine.id.clone())],
    )
    .await?
    .into_iter()
    .next()
    .and_then(|r| at(&r, 0))
    .map(|sql| format!("{};", sql.trim_end().trim_end_matches(';')))
    .ok_or_else(|| Error::NotFound(format!("Trigger {}", routine.name)))
}
