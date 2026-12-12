//! What a SQL Server table or view is tied to ([`crate::db::info`]), read from the catalogue
//! of its own database (`[db].sys.…`), as its definition is.
//!
//! Dependencies are the server's record (`sys.sql_expression_dependencies`): views, and also
//! procedures, functions and triggers. The server leaves out what an account without
//! `VIEW DEFINITION` may not read, without a word; the result says when that may be so
//! (`limited`). Sizes the account may not see are unknown, not 0.

use tiberius::ToSql;

use super::SqlServerSession;
use crate::db::info::{Dependency, DependencyKind, Facts, Link, TableInfo, Trigger};
use crate::db::{ident, ObjectKind, TableRef};
use crate::{Error, Result};

fn at(row: &[Option<String>], i: usize) -> Option<String> {
    row.get(i).cloned().flatten()
}

fn kind_of(code: Option<&str>) -> DependencyKind {
    match code.map(str::trim) {
        Some("U") => DependencyKind::Table,
        Some("V") => DependencyKind::View,
        Some("P" | "PC") => DependencyKind::Procedure,
        Some("FN" | "IF" | "TF" | "FS" | "FT") => DependencyKind::Function,
        Some("TR") => DependencyKind::Trigger,
        _ => DependencyKind::Other,
    }
}

/// `CASCADE`, `SET NULL`, … from `NO_ACTION`, `SET_NULL`.
fn action(desc: Option<String>) -> Option<String> {
    desc.map(|d| d.replace('_', " "))
}

impl SqlServerSession {
    pub async fn table_info(&self, table: &TableRef, kind: ObjectKind) -> Result<TableInfo> {
        let schema = crate::db::require_schema(table.schema.as_deref())?;
        let db = ident::sqlserver(&table.database)?;
        let object = format!(
            "{db}.{}.{}",
            ident::sqlserver(schema)?,
            ident::sqlserver(&table.name)?
        );
        let object = object.as_str();
        let at_db = |sql: &str| sql.replace("{db}", &db);
        let read = |sql: String| async move {
            let params: [&dyn ToSql; 1] = [&object];
            self.rows(&sql, &params).await
        };

        let found = read(at_db(
            "SELECT RTRIM(o.type), CONVERT(nvarchar(30), o.create_date, 120), \
               CONVERT(nvarchar(30), o.modify_date, 120), CONVERT(nvarchar(max), ep.value), \
               CASE WHEN COUNT(a.container_id) > 0 THEN CONVERT(nvarchar(30), \
                 SUM(CASE WHEN p.index_id IN (0, 1) THEN a.total_pages ELSE 0 END) * 8192) END, \
               CASE WHEN COUNT(a.container_id) > 0 THEN CONVERT(nvarchar(30), \
                 SUM(CASE WHEN p.index_id > 1 THEN a.total_pages ELSE 0 END) * 8192) END, \
               CASE WHEN COUNT(a.container_id) > 0 THEN CONVERT(nvarchar(30), SUM(a.total_pages) * 8192) END \
             FROM {db}.sys.objects o \
             LEFT JOIN {db}.sys.extended_properties ep \
               ON ep.class = 1 AND ep.major_id = o.object_id AND ep.minor_id = 0 AND ep.name = 'MS_Description' \
             LEFT JOIN {db}.sys.partitions p ON p.object_id = o.object_id \
             LEFT JOIN {db}.sys.allocation_units a ON a.container_id = p.partition_id \
             WHERE o.object_id = OBJECT_ID(@P1) \
             GROUP BY o.type, o.create_date, o.modify_date, ep.value",
        ))
        .await?;
        let wanted = if kind == ObjectKind::Table { "U" } else { "V" };
        let Some(row) = found
            .into_iter()
            .find(|r| at(r, 0).as_deref() == Some(wanted))
        else {
            return Err(Error::NotFound(format!("Table {}", table.name)));
        };
        let bytes = |i: usize| at(&row, i).and_then(|v| v.parse::<i64>().ok());
        // Without it, the server leaves out of its record of dependencies what the account
        // may not read, and says nothing.
        let sees_all = self
            .first_text(
                "SELECT CONVERT(nvarchar(1), HAS_PERMS_BY_NAME(@P1, 'DATABASE', 'VIEW DEFINITION'))",
                &[&table.database.as_str()],
            )
            .await?;
        let mut info = TableInfo {
            exact: true,
            limited: sees_all.as_deref() != Some("1"),
            facts: Facts {
                comment: at(&row, 3),
                created: at(&row, 1),
                updated: at(&row, 2),
                data_bytes: if kind == ObjectKind::Table {
                    bytes(4)
                } else {
                    None
                },
                index_bytes: bytes(5).filter(|&b| b > 0 || kind == ObjectKind::Table),
                total_bytes: if kind == ObjectKind::Table {
                    bytes(6)
                } else {
                    None
                },
                ..Default::default()
            },
            ..Default::default()
        };

        let columns = read(at_db(
            "SELECT CONVERT(nvarchar(20), fkc.constraint_object_id), pc.name, rc.name \
             FROM {db}.sys.foreign_key_columns fkc \
             JOIN {db}.sys.columns pc ON pc.object_id = fkc.parent_object_id AND pc.column_id = fkc.parent_column_id \
             JOIN {db}.sys.columns rc ON rc.object_id = fkc.referenced_object_id AND rc.column_id = fkc.referenced_column_id \
             WHERE fkc.parent_object_id = OBJECT_ID(@P1) OR fkc.referenced_object_id = OBJECT_ID(@P1) \
             ORDER BY fkc.constraint_object_id, fkc.constraint_column_id",
        ))
        .await?;
        let link = |r: &Vec<Option<String>>| -> Option<Link> {
            let id = at(r, 0)?;
            let mine: Vec<&Vec<Option<String>>> = columns
                .iter()
                .filter(|c| at(c, 0).as_deref() == Some(id.as_str()))
                .collect();
            Some(Link {
                name: at(r, 1)?,
                table: TableRef {
                    database: table.database.clone(),
                    schema: at(r, 2),
                    name: at(r, 3)?,
                },
                columns: mine.iter().filter_map(|c| at(c, 1)).collect(),
                ref_columns: mine.iter().filter_map(|c| at(c, 2)).collect(),
                on_delete: action(at(r, 4)),
                on_update: action(at(r, 5)),
            })
        };
        info.references = read(at_db(
            "SELECT CONVERT(nvarchar(20), fk.object_id), fk.name, rs.name, ro.name, \
               fk.delete_referential_action_desc, fk.update_referential_action_desc \
             FROM {db}.sys.foreign_keys fk \
             JOIN {db}.sys.objects ro ON ro.object_id = fk.referenced_object_id \
             JOIN {db}.sys.schemas rs ON rs.schema_id = ro.schema_id \
             WHERE fk.parent_object_id = OBJECT_ID(@P1) ORDER BY fk.name",
        ))
        .await?
        .iter()
        .filter_map(link)
        .collect();
        info.referenced_by = read(at_db(
            "SELECT CONVERT(nvarchar(20), fk.object_id), fk.name, ps.name, po.name, \
               fk.delete_referential_action_desc, fk.update_referential_action_desc \
             FROM {db}.sys.foreign_keys fk \
             JOIN {db}.sys.objects po ON po.object_id = fk.parent_object_id \
             JOIN {db}.sys.schemas ps ON ps.schema_id = po.schema_id \
             WHERE fk.referenced_object_id = OBJECT_ID(@P1) ORDER BY ps.name, po.name, fk.name",
        ))
        .await?
        .iter()
        .filter_map(link)
        .collect();

        let dependency = |r: &Vec<Option<String>>| -> Option<Dependency> {
            Some(Dependency {
                table: TableRef {
                    database: table.database.clone(),
                    schema: at(r, 0),
                    name: at(r, 1)?,
                },
                kind: kind_of(at(r, 2).as_deref()),
            })
        };
        // What belongs to the table itself (its checks, defaults and triggers) is not a use.
        info.used_by = read(at_db(
            "SELECT DISTINCT s.name, o.name, RTRIM(o.type) \
             FROM {db}.sys.sql_expression_dependencies d \
             JOIN {db}.sys.objects o ON o.object_id = d.referencing_id \
             JOIN {db}.sys.schemas s ON s.schema_id = o.schema_id \
             WHERE d.referenced_id = OBJECT_ID(@P1) AND d.referencing_id <> OBJECT_ID(@P1) \
               AND o.parent_object_id <> OBJECT_ID(@P1) \
             ORDER BY 1, 2",
        ))
        .await?
        .iter()
        .filter_map(dependency)
        .collect();
        if kind != ObjectKind::Table {
            info.uses = read(at_db(
                "SELECT DISTINCT s.name, o.name, RTRIM(o.type) \
                 FROM {db}.sys.sql_expression_dependencies d \
                 JOIN {db}.sys.objects o ON o.object_id = d.referenced_id \
                 JOIN {db}.sys.schemas s ON s.schema_id = o.schema_id \
                 WHERE d.referencing_id = OBJECT_ID(@P1) AND d.referenced_id <> OBJECT_ID(@P1) \
                 ORDER BY 1, 2",
            ))
            .await?
            .iter()
            .filter_map(dependency)
            .collect();
        }

        let mut triggers: Vec<Trigger> = Vec::new();
        for r in read(at_db(
            "SELECT t.name, CASE WHEN t.is_instead_of_trigger = 1 THEN 'INSTEAD OF' ELSE 'AFTER' END, \
               e.type_desc \
             FROM {db}.sys.triggers t JOIN {db}.sys.trigger_events e ON e.object_id = t.object_id \
             WHERE t.parent_id = OBJECT_ID(@P1) ORDER BY t.name, e.type",
        ))
        .await?
        {
            let (Some(name), Some(timing), Some(event)) = (at(&r, 0), at(&r, 1), at(&r, 2)) else {
                continue;
            };
            match triggers.iter_mut().find(|t| t.name == name) {
                Some(t) => t.events = format!("{} OR {event}", t.events),
                None => triggers.push(Trigger {
                    name,
                    timing,
                    events: event,
                }),
            }
        }
        info.triggers = triggers;
        Ok(info)
    }
}
