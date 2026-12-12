//! The definition of a SQL Server table or view, as text to read
//! ([ADR 0036](../../../../../docs/adr/0036-sql-server-definitions.md)).
//!
//! A view's is the text the server keeps for it. SQL Server has no statement that prints a
//! table, so a table's is put together from the catalogue of its own database (`[db].sys.…`:
//! the session's connections are not in that database, and functions such as
//! `OBJECT_DEFINITION` or `SCHEMA_NAME` would look in the wrong one). Only catalogue views
//! that SQL Server 2012 has are read.
//!
//! An account without `VIEW DEFINITION` sees the catalogue but not the text of defaults,
//! checks, computed columns, filtered indexes, views and triggers: the server returns NULL.
//! Such a part is marked [`HIDDEN`], and a note at the top says the text is incomplete. A
//! statement holding the mark does not run, so a table is never made again without them.

use std::collections::BTreeMap;

use tiberius::ToSql;

use super::{spelled, SqlServerSession};
use crate::db::ddl::DefinitionSource;
use crate::db::{ident, ObjectKind, TableRef};
use crate::{Error, Result};

/// Where the server gave no text: not readable by this account, or encrypted.
pub(crate) const HIDDEN: &str = "/* not readable */";

const NOTE: &str = "-- Parts of this definition are not readable by this account (it needs VIEW DEFINITION),\n\
                    -- or are encrypted on the server. They are marked /* not readable */ below: the text is\n\
                    -- incomplete, and a statement holding a mark does not run.";

type Rows = Vec<Vec<Option<String>>>;

/// One row's text fields, by position.
fn field(row: &[Option<String>], i: usize) -> Option<String> {
    row.get(i).cloned().flatten()
}

fn flag(row: &[Option<String>], i: usize) -> bool {
    field(row, i).as_deref() == Some("1")
}

impl SqlServerSession {
    /// The statements that would create a table or a view as it is now. Read, never run.
    pub async fn table_definition(
        &self,
        table: &TableRef,
        kind: ObjectKind,
    ) -> Result<(String, DefinitionSource)> {
        let schema = crate::db::require_schema(table.schema.as_deref())?;
        let db = ident::sqlserver(&table.database)?;
        let object = format!(
            "{db}.{}.{}",
            ident::sqlserver(schema)?,
            ident::sqlserver(&table.name)?
        );
        // Two-part: the text runs in whichever database it is opened on, and `CREATE VIEW`
        // takes no database.
        let local = format!(
            "{}.{}",
            ident::sqlserver(schema)?,
            ident::sqlserver(&table.name)?
        );
        let at = |sql: &str| sql.replace("{db}", &db);
        let object = object.as_str();
        let read = |sql: String| async move {
            let params: [&dyn ToSql; 1] = [&object];
            self.rows(&sql, &params).await
        };

        let found = read(at(
            "SELECT RTRIM(o.type), m.definition FROM {db}.sys.objects o \
             LEFT JOIN {db}.sys.sql_modules m ON m.object_id = o.object_id \
             WHERE o.object_id = OBJECT_ID(@P1)",
        ))
        .await?;
        let row = found.into_iter().next();
        let wanted = if kind == ObjectKind::Table { "U" } else { "V" };
        let Some(row) = row.filter(|r| field(r, 0).as_deref() == Some(wanted)) else {
            return Err(Error::NotFound(format!("Table {}", table.name)));
        };

        let mut hidden = false;
        let mut batches: Vec<String> = Vec::new();
        let index_columns = index_columns(read(at(INDEX_COLUMNS)).await?);
        let source;
        if kind == ObjectKind::Table {
            source = DefinitionSource::SqlServer;
            let collation = self
                .first_text(
                    "SELECT CONVERT(nvarchar(128), DATABASEPROPERTYEX(@P1, 'Collation'))",
                    &[&table.database.as_str()],
                )
                .await?;
            let columns = read(at(COLUMNS)).await?;
            let keys = read(at(KEYS)).await?;
            let checks = read(at(CHECKS)).await?;
            let fks = read(at(FOREIGN_KEYS)).await?;
            let fk_columns = read(at(FOREIGN_KEY_COLUMNS)).await?;

            let mut body = Vec::with_capacity(columns.len());
            for c in &columns {
                body.push(column_line(c, collation.as_deref(), &mut hidden)?);
            }
            for k in &keys {
                let (name, primary, kind, index) = (
                    field(k, 0).unwrap_or_default(),
                    field(k, 1).as_deref() == Some("PK"),
                    field(k, 2).unwrap_or_default(),
                    field(k, 3).unwrap_or_default(),
                );
                let cols = index_columns
                    .get(&index)
                    .map(|c| c.keys())
                    .unwrap_or_default();
                body.push(format!(
                    "    CONSTRAINT {} {} {kind} ({cols})",
                    ident::sqlserver(&name)?,
                    if primary { "PRIMARY KEY" } else { "UNIQUE" },
                ));
            }
            let mut after = Vec::new();
            for c in &checks {
                let name = ident::sqlserver(&field(c, 0).unwrap_or_default())?;
                let definition = field(c, 1).unwrap_or_else(|| {
                    hidden = true;
                    format!("({HIDDEN})")
                });
                let replication = if flag(c, 3) {
                    " NOT FOR REPLICATION"
                } else {
                    ""
                };
                body.push(format!(
                    "    CONSTRAINT {name} CHECK{replication} {definition}"
                ));
                if flag(c, 2) {
                    after.push(format!("ALTER TABLE {local} NOCHECK CONSTRAINT {name};"));
                }
            }
            for fk in &fks {
                let id = field(fk, 0).unwrap_or_default();
                let name = ident::sqlserver(&field(fk, 1).unwrap_or_default())?;
                // A table the account may not see is not in the catalogue it reads.
                let referenced = match (field(fk, 2), field(fk, 3)) {
                    (Some(schema), Some(name)) => {
                        format!(
                            "{}.{}",
                            ident::sqlserver(&schema)?,
                            ident::sqlserver(&name)?
                        )
                    }
                    _ => {
                        hidden = true;
                        HIDDEN.to_string()
                    }
                };
                let mut from = Vec::new();
                let mut to = Vec::new();
                for c in fk_columns
                    .iter()
                    .filter(|c| field(c, 0).as_deref() == Some(&id))
                {
                    from.push(ident::sqlserver(&field(c, 1).unwrap_or_default())?);
                    to.push(match field(c, 2) {
                        Some(column) => ident::sqlserver(&column)?,
                        None => {
                            hidden = true;
                            HIDDEN.to_string()
                        }
                    });
                }
                let mut line = format!(
                    "    CONSTRAINT {name} FOREIGN KEY ({}) REFERENCES {referenced} ({})",
                    from.join(", "),
                    to.join(", ")
                );
                for (when, action) in [("DELETE", field(fk, 4)), ("UPDATE", field(fk, 5))] {
                    if let Some(action) = action.filter(|a| a != "NO_ACTION") {
                        line.push_str(&format!(" ON {when} {}", action.replace('_', " ")));
                    }
                }
                if flag(fk, 7) {
                    line.push_str(" NOT FOR REPLICATION");
                }
                body.push(line);
                if flag(fk, 6) {
                    after.push(format!("ALTER TABLE {local} NOCHECK CONSTRAINT {name};"));
                }
            }
            let mut first = format!("CREATE TABLE {local} (\n{}\n);", body.join(",\n"));
            for line in after {
                first.push('\n');
                first.push_str(&line);
            }
            batches.push(first);
        } else {
            source = DefinitionSource::Module;
            let Some(text) = field(&row, 1) else {
                return Err(Error::Unsupported(format!(
                    "The server did not give the text of view {}: this account may not read \
                     definitions (it needs VIEW DEFINITION), or the view is encrypted",
                    table.name
                )));
            };
            batches.push(text.trim().to_string());
        }

        // Indexes that no key above makes, then triggers, each trigger alone in its batch.
        let mut indexes = Vec::new();
        for i in read(at(INDEXES)).await? {
            let (id, name, kind) = (
                field(&i, 0).unwrap_or_default(),
                ident::sqlserver(&field(&i, 1).unwrap_or_default())?,
                field(&i, 2).unwrap_or_default(),
            );
            if kind != "CLUSTERED" && kind != "NONCLUSTERED" {
                indexes.push(format!("-- Not shown: index {name}, {kind}"));
                continue;
            }
            let cols = index_columns.get(&id).cloned().unwrap_or_default();
            let mut line = format!(
                "CREATE {}{kind} INDEX {name} ON {local} ({})",
                if flag(&i, 3) { "UNIQUE " } else { "" },
                cols.keys()
            );
            if !cols.included.is_empty() {
                line.push_str(&format!(" INCLUDE ({})", cols.included.join(", ")));
            }
            if flag(&i, 5) {
                let filter = field(&i, 4).unwrap_or_else(|| {
                    hidden = true;
                    format!("({HIDDEN})")
                });
                line.push_str(&format!(" WHERE {filter}"));
            }
            line.push(';');
            indexes.push(line);
            if flag(&i, 6) {
                indexes.push(format!("ALTER INDEX {name} ON {local} DISABLE;"));
            }
        }
        if !indexes.is_empty() {
            if kind == ObjectKind::Table {
                let first = batches.last_mut().expect("the table's batch");
                first.push('\n');
                first.push_str(&indexes.join("\n"));
            } else {
                batches.push(indexes.join("\n"));
            }
        }
        for t in read(at(TRIGGERS)).await? {
            let name = format!(
                "{}.{}",
                ident::sqlserver(schema)?,
                ident::sqlserver(&field(&t, 0).unwrap_or_default())?
            );
            match field(&t, 1) {
                Some(text) => batches.push(text.trim().to_string()),
                None => {
                    hidden = true;
                    batches.push(format!("-- Trigger {name}: {HIDDEN}"));
                }
            }
            if flag(&t, 2) {
                batches.push(format!("DISABLE TRIGGER {name} ON {local};"));
            }
        }

        let mut text = batches.join("\nGO\n");
        if hidden {
            text = format!("{NOTE}\n\n{text}");
        }
        Ok((text, source))
    }
}

/// The columns of each index (by its id): the key in order, then the included ones.
#[derive(Clone, Default)]
struct IndexColumns {
    key: Vec<String>,
    included: Vec<String>,
}

impl IndexColumns {
    fn keys(&self) -> String {
        self.key.join(", ")
    }
}

fn index_columns(rows: Rows) -> BTreeMap<String, IndexColumns> {
    let mut out: BTreeMap<String, IndexColumns> = BTreeMap::new();
    // Rows come ordered by index, key position, then column position.
    for r in rows {
        let (Some(index), Some(column)) = (field(&r, 0), field(&r, 1)) else {
            continue;
        };
        let Ok(column) = ident::sqlserver(&column) else {
            continue;
        };
        let entry = out.entry(index).or_default();
        if flag(&r, 3) {
            entry.included.push(column);
        } else if field(&r, 4).is_some_and(|k| k != "0") {
            entry.key.push(if flag(&r, 2) {
                format!("{column} DESC")
            } else {
                column
            });
        }
        // Neither: a column a partitioned index carries, not part of what it was made with.
    }
    out
}

/// One line of the column list: name, type (or the expression of a computed column),
/// collation where it is not the database's, identity, NULL, the default.
fn column_line(
    row: &[Option<String>],
    database_collation: Option<&str>,
    hidden: &mut bool,
) -> Result<String> {
    let text = |i: usize| field(row, i).unwrap_or_default();
    let number = |i: usize| text(i).parse::<i64>().unwrap_or(0);
    let name = ident::sqlserver(&text(0))?;
    if flag(row, 13) {
        // A computed column has no type of its own; only a persisted one takes NOT NULL.
        let expression = field(row, 14).unwrap_or_else(|| {
            *hidden = true;
            format!("({HIDDEN})")
        });
        let persisted = flag(row, 15);
        let mut line = format!("    {name} AS {expression}");
        if persisted {
            line.push_str(" PERSISTED");
            if !flag(row, 7) {
                line.push_str(" NOT NULL");
            }
        }
        return Ok(line);
    }
    let (user_type, system_type) = (text(1), text(2).to_ascii_lowercase());
    let data_type = if user_type.is_empty() {
        // An alias type is not in `sys.types` for an account without a permission on it.
        *hidden = true;
        format!(
            "/* not readable: a type made of {} */",
            spelled(&system_type, number(4), number(5), number(6))
        )
    } else if flag(row, 21) {
        // A CLR type (geography, geometry, hierarchyid) by its own name.
        user_type
    } else if flag(row, 20) {
        // An alias type, in its schema.
        format!(
            "{}.{}",
            ident::sqlserver(&text(3))?,
            ident::sqlserver(&user_type)?
        )
    } else if system_type == "timestamp" {
        "rowversion".to_string()
    } else {
        spelled(&system_type, number(4), number(5), number(6))
    };
    let mut line = format!("    {name} {data_type}");
    if let Some(collation) = field(row, 8).filter(|c| Some(c.as_str()) != database_collation) {
        line.push_str(&format!(" COLLATE {collation}"));
    }
    if flag(row, 19) {
        line.push_str(" SPARSE");
    }
    if flag(row, 9) {
        line.push_str(&format!(" IDENTITY({},{})", text(10), text(11)));
        if flag(row, 12) {
            line.push_str(" NOT FOR REPLICATION");
        }
    }
    if flag(row, 18) {
        line.push_str(" ROWGUIDCOL");
    }
    line.push_str(if flag(row, 7) { " NULL" } else { " NOT NULL" });
    if let Some(constraint) = field(row, 16) {
        let default = field(row, 17).unwrap_or_else(|| {
            *hidden = true;
            format!("({HIDDEN})")
        });
        line.push_str(&format!(
            " CONSTRAINT {} DEFAULT {default}",
            ident::sqlserver(&constraint)?
        ));
    }
    Ok(line)
}

const COLUMNS: &str = "SELECT c.name, ut.name, COALESCE(st.name, ut.name), us.name, \
       CONVERT(nvarchar(10), c.max_length), CONVERT(nvarchar(10), c.precision), \
       CONVERT(nvarchar(10), c.scale), CONVERT(nvarchar(1), c.is_nullable), c.collation_name, \
       CONVERT(nvarchar(1), c.is_identity), CONVERT(nvarchar(40), ic.seed_value), \
       CONVERT(nvarchar(40), ic.increment_value), CONVERT(nvarchar(1), ic.is_not_for_replication), \
       CONVERT(nvarchar(1), c.is_computed), cc.definition, CONVERT(nvarchar(1), cc.is_persisted), \
       dc.name, dc.definition, CONVERT(nvarchar(1), c.is_rowguidcol), CONVERT(nvarchar(1), c.is_sparse), \
       CONVERT(nvarchar(1), ut.is_user_defined), CONVERT(nvarchar(1), ut.is_assembly_type) \
     FROM {db}.sys.columns c \
     LEFT JOIN {db}.sys.types ut ON ut.user_type_id = c.user_type_id \
     LEFT JOIN {db}.sys.schemas us ON us.schema_id = ut.schema_id \
     LEFT JOIN {db}.sys.types st ON st.user_type_id = c.system_type_id \
     LEFT JOIN {db}.sys.identity_columns ic ON ic.object_id = c.object_id AND ic.column_id = c.column_id \
     LEFT JOIN {db}.sys.computed_columns cc ON cc.object_id = c.object_id AND cc.column_id = c.column_id \
     LEFT JOIN {db}.sys.default_constraints dc ON dc.object_id = c.default_object_id \
     WHERE c.object_id = OBJECT_ID(@P1) ORDER BY c.column_id";

const KEYS: &str = "SELECT k.name, RTRIM(k.type), i.type_desc, CONVERT(nvarchar(10), i.index_id) \
     FROM {db}.sys.key_constraints k \
     JOIN {db}.sys.indexes i ON i.object_id = k.parent_object_id AND i.index_id = k.unique_index_id \
     WHERE k.parent_object_id = OBJECT_ID(@P1) \
     ORDER BY CASE RTRIM(k.type) WHEN 'PK' THEN 0 ELSE 1 END, k.name";

const INDEX_COLUMNS: &str = "SELECT CONVERT(nvarchar(10), ic.index_id), c.name, \
       CONVERT(nvarchar(1), ic.is_descending_key), CONVERT(nvarchar(1), ic.is_included_column), \
       CONVERT(nvarchar(10), ic.key_ordinal) \
     FROM {db}.sys.index_columns ic \
     JOIN {db}.sys.columns c ON c.object_id = ic.object_id AND c.column_id = ic.column_id \
     WHERE ic.object_id = OBJECT_ID(@P1) \
     ORDER BY ic.index_id, ic.key_ordinal, ic.index_column_id";

const INDEXES: &str = "SELECT CONVERT(nvarchar(10), i.index_id), i.name, i.type_desc, \
       CONVERT(nvarchar(1), i.is_unique), i.filter_definition, CONVERT(nvarchar(1), i.has_filter), \
       CONVERT(nvarchar(1), i.is_disabled) \
     FROM {db}.sys.indexes i \
     WHERE i.object_id = OBJECT_ID(@P1) AND i.index_id > 0 AND i.is_primary_key = 0 \
       AND i.is_unique_constraint = 0 AND i.is_hypothetical = 0 \
     ORDER BY i.name";

const CHECKS: &str = "SELECT name, definition, CONVERT(nvarchar(1), is_disabled), \
       CONVERT(nvarchar(1), is_not_for_replication) \
     FROM {db}.sys.check_constraints WHERE parent_object_id = OBJECT_ID(@P1) ORDER BY name";

const FOREIGN_KEYS: &str =
    "SELECT CONVERT(nvarchar(20), fk.object_id), fk.name, rs.name, ro.name, \
       fk.delete_referential_action_desc, fk.update_referential_action_desc, \
       CONVERT(nvarchar(1), fk.is_disabled), CONVERT(nvarchar(1), fk.is_not_for_replication) \
     FROM {db}.sys.foreign_keys fk \
     LEFT JOIN {db}.sys.objects ro ON ro.object_id = fk.referenced_object_id \
     LEFT JOIN {db}.sys.schemas rs ON rs.schema_id = ro.schema_id \
     WHERE fk.parent_object_id = OBJECT_ID(@P1) ORDER BY fk.name";

const FOREIGN_KEY_COLUMNS: &str = "SELECT CONVERT(nvarchar(20), fkc.constraint_object_id), pc.name, rc.name \
     FROM {db}.sys.foreign_key_columns fkc \
     JOIN {db}.sys.columns pc ON pc.object_id = fkc.parent_object_id AND pc.column_id = fkc.parent_column_id \
     LEFT JOIN {db}.sys.columns rc ON rc.object_id = fkc.referenced_object_id AND rc.column_id = fkc.referenced_column_id \
     WHERE fkc.parent_object_id = OBJECT_ID(@P1) \
     ORDER BY fkc.constraint_object_id, fkc.constraint_column_id";

const TRIGGERS: &str = "SELECT t.name, m.definition, CONVERT(nvarchar(1), t.is_disabled) \
     FROM {db}.sys.triggers t LEFT JOIN {db}.sys.sql_modules m ON m.object_id = t.object_id \
     WHERE t.parent_id = OBJECT_ID(@P1) ORDER BY t.name";

#[cfg(test)]
mod tests {
    use super::*;

    fn row(fields: &[(usize, &str)]) -> Vec<Option<String>> {
        let mut out = vec![None; 22];
        for (i, v) in fields {
            out[*i] = Some(v.to_string());
        }
        out
    }

    #[test]
    fn a_column_line_says_what_the_catalogue_says_and_marks_what_it_withholds() {
        let mut hidden = false;
        // varchar(20) in another collation, an identity, a named default.
        let plain = row(&[
            (0, "code"),
            (1, "varchar"),
            (2, "varchar"),
            (3, "sys"),
            (4, "20"),
            (7, "0"),
            (8, "Thai_CI_AS"),
            (16, "df_code"),
            (17, "('x')"),
        ]);
        assert_eq!(
            column_line(&plain, Some("SQL_Latin1_General_CP1_CI_AS"), &mut hidden).unwrap(),
            "    [code] varchar(20) COLLATE Thai_CI_AS NOT NULL CONSTRAINT [df_code] DEFAULT ('x')"
        );
        // The database's own collation is not repeated.
        assert!(!column_line(&plain, Some("Thai_CI_AS"), &mut hidden)
            .unwrap()
            .contains("COLLATE"));
        assert!(!hidden);
        // A default the account may not read, and an alias type it may not see.
        let withheld = row(&[
            (0, "phone"),
            (2, "varchar"),
            (4, "20"),
            (7, "1"),
            (16, "df_phone"),
        ]);
        assert_eq!(
            column_line(&withheld, None, &mut hidden).unwrap(),
            "    [phone] /* not readable: a type made of varchar(20) */ NULL \
             CONSTRAINT [df_phone] DEFAULT (/* not readable */)"
        );
        assert!(hidden);
        // A computed column: its expression, PERSISTED, and NOT NULL only when persisted.
        let mut hidden = false;
        let computed = row(&[
            (0, "total"),
            (7, "0"),
            (13, "1"),
            (14, "([a]*(2))"),
            (15, "1"),
        ]);
        assert_eq!(
            column_line(&computed, None, &mut hidden).unwrap(),
            "    [total] AS ([a]*(2)) PERSISTED NOT NULL"
        );
        let virtual_column = row(&[
            (0, "half"),
            (7, "0"),
            (13, "1"),
            (14, "([a]/(2))"),
            (15, "0"),
        ]);
        assert_eq!(
            column_line(&virtual_column, None, &mut hidden).unwrap(),
            "    [half] AS ([a]/(2))"
        );
        // rowversion by its name, an alias type in its schema, a CLR type by its own.
        let rv = row(&[
            (0, "rv"),
            (1, "timestamp"),
            (2, "timestamp"),
            (3, "sys"),
            (7, "0"),
        ]);
        assert_eq!(
            column_line(&rv, None, &mut hidden).unwrap(),
            "    [rv] rowversion NOT NULL"
        );
        let alias = row(&[
            (0, "p"),
            (1, "Phone"),
            (2, "varchar"),
            (3, "dbo"),
            (7, "1"),
            (20, "1"),
        ]);
        assert_eq!(
            column_line(&alias, None, &mut hidden).unwrap(),
            "    [p] [dbo].[Phone] NULL"
        );
        let place = row(&[
            (0, "g"),
            (1, "geography"),
            (2, "geography"),
            (3, "sys"),
            (7, "1"),
            (20, "1"),
            (21, "1"),
        ]);
        assert_eq!(
            column_line(&place, None, &mut hidden).unwrap(),
            "    [g] geography NULL"
        );
        assert!(!hidden);
    }

    #[test]
    fn an_index_keeps_its_key_in_order_and_its_included_columns_apart() {
        let rows = vec![
            // index, column, descending, included, key position
            vec![
                Some("2".into()),
                Some("customer_id".into()),
                Some("0".into()),
                Some("0".into()),
                Some("1".into()),
            ],
            vec![
                Some("2".into()),
                Some("placed".into()),
                Some("1".into()),
                Some("0".into()),
                Some("2".into()),
            ],
            vec![
                Some("2".into()),
                Some("price".into()),
                Some("0".into()),
                Some("1".into()),
                Some("0".into()),
            ],
            // A partitioning column: neither key nor included.
            vec![
                Some("2".into()),
                Some("region".into()),
                Some("0".into()),
                Some("0".into()),
                Some("0".into()),
            ],
            vec![
                Some("1".into()),
                Some("id".into()),
                Some("1".into()),
                Some("0".into()),
                Some("1".into()),
            ],
        ];
        let columns = index_columns(rows);
        assert_eq!(columns["2"].keys(), "[customer_id], [placed] DESC");
        assert_eq!(columns["2"].included, ["[price]"]);
        assert_eq!(columns["1"].keys(), "[id] DESC");
    }
}
