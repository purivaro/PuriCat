//! Procedures, functions and triggers of a SQL Server schema ([`crate::db::routines`]), read
//! from the catalogue of its own database. Their text is `sys.sql_modules`, which an account
//! without `VIEW DEFINITION` is not given.

use tiberius::ToSql;

use super::SqlServerSession;
use crate::db::ident;
use crate::db::routines::{Routine, RoutineKind};
use crate::{Error, Result};

fn at(row: &[Option<String>], i: usize) -> Option<String> {
    row.get(i).cloned().flatten()
}

impl SqlServerSession {
    pub async fn list_routines(&self, database: &str, schema: &str) -> Result<Vec<Routine>> {
        let db = ident::sqlserver(database)?;
        let params: [&dyn ToSql; 1] = [&schema];
        let mut out: Vec<Routine> = self
            .rows(
                &format!(
                    "SELECT CONVERT(nvarchar(20), o.object_id), o.name, RTRIM(o.type) \
                     FROM {db}.sys.objects o JOIN {db}.sys.schemas s ON s.schema_id = o.schema_id \
                     WHERE s.name = @P1 AND o.is_ms_shipped = 0 \
                       AND o.type IN ('P', 'PC', 'FN', 'IF', 'TF', 'FS', 'FT') \
                     ORDER BY o.name"
                ),
                &params,
            )
            .await?
            .into_iter()
            .filter_map(|r| {
                Some(Routine {
                    id: at(&r, 0)?,
                    name: at(&r, 1)?,
                    kind: if matches!(at(&r, 2).as_deref(), Some("P" | "PC")) {
                        RoutineKind::Procedure
                    } else {
                        RoutineKind::Function
                    },
                    arguments: None,
                    table: None,
                })
            })
            .collect();
        out.extend(
            self.rows(
                &format!(
                    "SELECT CONVERT(nvarchar(20), t.object_id), t.name, p.name \
                     FROM {db}.sys.triggers t JOIN {db}.sys.objects p ON p.object_id = t.parent_id \
                       JOIN {db}.sys.schemas s ON s.schema_id = p.schema_id \
                     WHERE s.name = @P1 AND t.parent_class = 1 ORDER BY t.name"
                ),
                &params,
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

    pub async fn routine_definition(&self, database: &str, routine: &Routine) -> Result<String> {
        let db = ident::sqlserver(database)?;
        let id: i32 = routine
            .id
            .parse()
            .map_err(|_| Error::Invalid(format!("“{}” is not an object id", routine.id)))?;
        let rows = self
            .rows(
                &format!(
                    "SELECT o.name, m.definition FROM {db}.sys.objects o \
                     LEFT JOIN {db}.sys.sql_modules m ON m.object_id = o.object_id \
                     WHERE o.object_id = @P1"
                ),
                &[&id],
            )
            .await?;
        let row = rows
            .into_iter()
            .next()
            .ok_or_else(|| Error::NotFound(format!("Routine {}", routine.name)))?;
        at(&row, 1).map(|t| t.trim().to_string()).ok_or_else(|| {
            Error::Unsupported(format!(
                "The server did not give the text of {}: this account may not read definitions \
                 (it needs VIEW DEFINITION), or it is encrypted",
                routine.name
            ))
        })
    }
}
