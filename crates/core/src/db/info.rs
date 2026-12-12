//! What a table or a view is, and what it is tied to: the facts the server keeps about it,
//! its foreign keys in both directions, the objects that use it and that it uses, and its
//! triggers ([ADR 0038](../../../../docs/adr/0038-table-information.md)). Read only.
//!
//! Where the server keeps the dependencies between objects (MySQL 8.0.13 and later,
//! PostgreSQL, SQL Server) they are its own. SQLite keeps none, nor do MySQL servers before
//! 8.0.13 and MariaDB: there a view is taken to use a table when its text names it, and the
//! result says it is a reading of the text (`exact: false`).

use serde::Serialize;

use super::{mysql::MySqlSession, postgres::PgSession, sqlite::SqliteSession};
use super::{ObjectKind, TableRef};
use crate::Result;

/// Everything the information view shows besides the columns.
#[derive(Serialize, Clone, Debug, Default, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct TableInfo {
    pub facts: Facts,
    /// This table's foreign keys: `table` is the table referred to.
    pub references: Vec<Link>,
    /// Other tables' foreign keys to this one: `table` is the table that refers.
    pub referenced_by: Vec<Link>,
    /// The objects that read this one (views, and on SQL Server routines and triggers).
    pub used_by: Vec<Dependency>,
    /// What a view reads.
    pub uses: Vec<Dependency>,
    pub triggers: Vec<Trigger>,
    /// `used_by` and `uses` are the server's own record; `false`: a reading of the views'
    /// text, which can miss a name built at run time and count one in a comment.
    pub exact: bool,
    /// The account may not see every object that uses this one (SQL Server without
    /// `VIEW DEFINITION`): `used_by` and `uses` can be short.
    pub limited: bool,
}

/// What the server keeps about a table, each only where the engine has it.
#[derive(Serialize, Clone, Debug, Default, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Facts {
    /// MySQL's storage engine (`InnoDB`).
    pub engine: Option<String>,
    pub collation: Option<String>,
    pub comment: Option<String>,
    pub owner: Option<String>,
    /// Bytes of the rows, of the indexes, and of everything together.
    pub data_bytes: Option<i64>,
    pub index_bytes: Option<i64>,
    pub total_bytes: Option<i64>,
    /// As the server writes them.
    pub created: Option<String>,
    pub updated: Option<String>,
    /// The next value of the auto-increment / identity column.
    pub next_id: Option<String>,
}

/// One foreign key, seen from the table it is shown on.
#[derive(Serialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Link {
    pub name: String,
    /// The other table.
    pub table: TableRef,
    /// The columns of the table that refers, in key order.
    pub columns: Vec<String>,
    /// The columns referred to, in the same order.
    pub ref_columns: Vec<String>,
    /// As the server spells them (`CASCADE`, `SET NULL`, …); `NO ACTION` too.
    pub on_delete: Option<String>,
    pub on_update: Option<String>,
}

/// An object that uses another, or is used by it.
#[derive(Serialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Dependency {
    pub table: TableRef,
    pub kind: DependencyKind,
}

#[derive(Serialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum DependencyKind {
    Table,
    View,
    Matview,
    Procedure,
    Function,
    Trigger,
    Other,
}

impl DependencyKind {
    /// What the explorer can open in a tab.
    pub fn object(self) -> Option<ObjectKind> {
        match self {
            DependencyKind::Table => Some(ObjectKind::Table),
            DependencyKind::View => Some(ObjectKind::View),
            DependencyKind::Matview => Some(ObjectKind::Matview),
            _ => None,
        }
    }
}

#[derive(Serialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Trigger {
    pub name: String,
    /// `BEFORE`, `AFTER`, `INSTEAD OF`.
    pub timing: String,
    /// `INSERT`, `UPDATE`, `DELETE`, joined with ` OR ` when it fires on several.
    pub events: String,
}

type Rows = Vec<Vec<Option<String>>>;

fn at(row: &[Option<String>], i: usize) -> Option<String> {
    row.get(i).cloned().flatten()
}

fn lines(row: &[Option<String>], i: usize) -> Vec<String> {
    at(row, i)
        .map(|s| s.split('\n').map(str::to_string).collect())
        .unwrap_or_default()
}

fn number(row: &[Option<String>], i: usize) -> Option<i64> {
    at(row, i).and_then(|v| v.trim().parse().ok())
}

/// Triggers from rows of (name, timing, event), one row per event, in firing order.
fn triggers(rows: Rows) -> Vec<Trigger> {
    let mut out: Vec<Trigger> = Vec::new();
    for r in rows {
        let (Some(name), Some(timing), Some(event)) = (at(&r, 0), at(&r, 1), at(&r, 2)) else {
            continue;
        };
        match out.iter_mut().find(|t| t.name == name) {
            Some(t) if !t.events.split(" OR ").any(|e| e == event) => {
                t.events = format!("{} OR {event}", t.events);
            }
            Some(_) => {}
            None => out.push(Trigger {
                name,
                timing,
                events: event,
            }),
        }
    }
    out
}

// ---- MySQL ---------------------------------------------------------------------------

pub(super) async fn mysql(
    s: &MySqlSession,
    table: &TableRef,
    kind: ObjectKind,
) -> Result<TableInfo> {
    let place = [Some(table.database.clone()), Some(table.name.clone())];
    let mut info = TableInfo {
        exact: true,
        ..Default::default()
    };
    if let Some(r) = s
        .query_text(
            "SELECT ENGINE, TABLE_COLLATION, NULLIF(TABLE_COMMENT, ''), CAST(DATA_LENGTH AS CHAR), \
               CAST(INDEX_LENGTH AS CHAR), CAST(DATA_LENGTH + INDEX_LENGTH AS CHAR), \
               CAST(CREATE_TIME AS CHAR), CAST(UPDATE_TIME AS CHAR), CAST(AUTO_INCREMENT AS CHAR) \
             FROM information_schema.TABLES WHERE TABLE_SCHEMA = ? AND TABLE_NAME = ?",
            &place,
        )
        .await?
        .into_iter()
        .next()
    {
        if kind == ObjectKind::Table {
            info.facts = Facts {
                engine: at(&r, 0),
                collation: at(&r, 1),
                comment: at(&r, 2),
                owner: None,
                data_bytes: number(&r, 3),
                index_bytes: number(&r, 4),
                total_bytes: number(&r, 5),
                created: at(&r, 6),
                updated: at(&r, 7),
                next_id: at(&r, 8),
            };
        }
    }
    let link = |r: &Vec<Option<String>>, schema: usize, name: usize| -> Option<Link> {
        Some(Link {
            name: at(r, 0)?,
            table: TableRef {
                database: at(r, schema)?,
                schema: None,
                name: at(r, name)?,
            },
            columns: lines(r, 3),
            ref_columns: lines(r, 4),
            on_delete: at(r, 5),
            on_update: at(r, 6),
        })
    };
    info.references = s
        .query_text(
            "SELECT k.CONSTRAINT_NAME, k.REFERENCED_TABLE_SCHEMA, k.REFERENCED_TABLE_NAME, \
               GROUP_CONCAT(k.COLUMN_NAME ORDER BY k.ORDINAL_POSITION SEPARATOR '\n'), \
               GROUP_CONCAT(k.REFERENCED_COLUMN_NAME ORDER BY k.ORDINAL_POSITION SEPARATOR '\n'), \
               r.DELETE_RULE, r.UPDATE_RULE \
             FROM information_schema.KEY_COLUMN_USAGE k JOIN information_schema.REFERENTIAL_CONSTRAINTS r \
               ON r.CONSTRAINT_SCHEMA = k.CONSTRAINT_SCHEMA AND r.CONSTRAINT_NAME = k.CONSTRAINT_NAME AND r.TABLE_NAME = k.TABLE_NAME \
             WHERE k.TABLE_SCHEMA = ? AND k.TABLE_NAME = ? AND k.REFERENCED_TABLE_NAME IS NOT NULL \
             GROUP BY k.CONSTRAINT_NAME, k.REFERENCED_TABLE_SCHEMA, k.REFERENCED_TABLE_NAME, r.DELETE_RULE, r.UPDATE_RULE \
             ORDER BY 1",
            &place,
        )
        .await?
        .iter()
        .filter_map(|r| link(r, 1, 2))
        .collect();
    // Their columns first, then ours: the columns of the table that refers come first.
    info.referenced_by = s
        .query_text(
            "SELECT k.CONSTRAINT_NAME, k.TABLE_SCHEMA, k.TABLE_NAME, \
               GROUP_CONCAT(k.COLUMN_NAME ORDER BY k.ORDINAL_POSITION SEPARATOR '\n'), \
               GROUP_CONCAT(k.REFERENCED_COLUMN_NAME ORDER BY k.ORDINAL_POSITION SEPARATOR '\n'), \
               r.DELETE_RULE, r.UPDATE_RULE \
             FROM information_schema.KEY_COLUMN_USAGE k JOIN information_schema.REFERENTIAL_CONSTRAINTS r \
               ON r.CONSTRAINT_SCHEMA = k.CONSTRAINT_SCHEMA AND r.CONSTRAINT_NAME = k.CONSTRAINT_NAME AND r.TABLE_NAME = k.TABLE_NAME \
             WHERE k.REFERENCED_TABLE_SCHEMA = ? AND k.REFERENCED_TABLE_NAME = ? \
             GROUP BY k.CONSTRAINT_NAME, k.TABLE_SCHEMA, k.TABLE_NAME, r.DELETE_RULE, r.UPDATE_RULE \
             ORDER BY 2, 3, 1",
            &place,
        )
        .await?
        .iter()
        .filter_map(|r| link(r, 1, 2))
        .collect();
    let mysql_kind = |r: &Vec<Option<String>>| match at(r, 2).as_deref() {
        Some("VIEW") => DependencyKind::View,
        Some(_) => DependencyKind::Table,
        None => DependencyKind::Other,
    };
    let dependency = |r: &Vec<Option<String>>| -> Option<Dependency> {
        Some(Dependency {
            table: TableRef {
                database: at(r, 0)?,
                schema: None,
                name: at(r, 1)?,
            },
            kind: mysql_kind(r),
        })
    };
    // The server's record (MySQL 8.0.13 and later). Without it, the views' own text.
    let used_by = s
        .query_text(
            "SELECT u.VIEW_SCHEMA, u.VIEW_NAME, 'VIEW' FROM information_schema.VIEW_TABLE_USAGE u \
             WHERE u.TABLE_SCHEMA = ? AND u.TABLE_NAME = ? ORDER BY 1, 2",
            &place,
        )
        .await;
    match used_by {
        Ok(rows) => {
            info.used_by = rows.iter().filter_map(dependency).collect();
            if kind != ObjectKind::Table {
                info.uses = s
                    .query_text(
                        "SELECT u.TABLE_SCHEMA, u.TABLE_NAME, t.TABLE_TYPE \
                         FROM information_schema.VIEW_TABLE_USAGE u \
                         LEFT JOIN information_schema.TABLES t \
                           ON t.TABLE_SCHEMA = u.TABLE_SCHEMA AND t.TABLE_NAME = u.TABLE_NAME \
                         WHERE u.VIEW_SCHEMA = ? AND u.VIEW_NAME = ? ORDER BY 1, 2",
                        &place,
                    )
                    .await?
                    .iter()
                    .filter_map(dependency)
                    .collect();
            }
        }
        Err(_) => {
            info.exact = false;
            // MySQL keeps a view's text with every name written in full: `db`.`table`. The
            // escape is given, so that it holds whatever the session's SQL mode.
            let literal = |name: &str| {
                name.replace('`', "``")
                    .chars()
                    .flat_map(|c| match c {
                        '!' | '%' | '_' => vec!['!', c],
                        c => vec![c],
                    })
                    .collect::<String>()
            };
            let pattern = format!(
                "%`{}`.`{}`%",
                literal(&table.database),
                literal(&table.name)
            );
            info.used_by = s
                .query_text(
                    "SELECT TABLE_SCHEMA, TABLE_NAME, 'VIEW' FROM information_schema.VIEWS \
                     WHERE VIEW_DEFINITION LIKE ? ESCAPE '!' AND NOT (TABLE_SCHEMA = ? AND TABLE_NAME = ?) ORDER BY 1, 2",
                    &[Some(pattern), place[0].clone(), place[1].clone()],
                )
                .await?
                .iter()
                .filter_map(dependency)
                .collect();
        }
    }
    info.triggers = triggers(
        s.query_text(
            "SELECT TRIGGER_NAME, ACTION_TIMING, EVENT_MANIPULATION FROM information_schema.TRIGGERS \
             WHERE EVENT_OBJECT_SCHEMA = ? AND EVENT_OBJECT_TABLE = ? ORDER BY ACTION_TIMING, ACTION_ORDER",
            &place,
        )
        .await?,
    );
    Ok(info)
}

// ---- PostgreSQL ----------------------------------------------------------------------

fn pg_action(code: Option<String>) -> Option<String> {
    Some(
        match code?.as_str() {
            "a" => "NO ACTION",
            "r" => "RESTRICT",
            "c" => "CASCADE",
            "n" => "SET NULL",
            "d" => "SET DEFAULT",
            other => return Some(other.to_string()),
        }
        .to_string(),
    )
}

fn pg_kind(relkind: Option<&str>) -> DependencyKind {
    match relkind {
        Some("r" | "p" | "f") => DependencyKind::Table,
        Some("v") => DependencyKind::View,
        Some("m") => DependencyKind::Matview,
        _ => DependencyKind::Other,
    }
}

pub(super) async fn postgres(
    s: &PgSession,
    table: &TableRef,
    kind: ObjectKind,
) -> Result<TableInfo> {
    let schema = super::require_schema(table.schema.as_deref())?;
    let db = &table.database;
    let found = s
        .query_text(
            db,
            "SELECT c.oid::text, pg_get_userbyid(c.relowner)::text, obj_description(c.oid, 'pg_class'), \
               pg_relation_size(c.oid)::text, pg_indexes_size(c.oid)::text, pg_total_relation_size(c.oid)::text \
             FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace \
             WHERE n.nspname = $1 AND c.relname = $2 AND c.relkind IN ('r', 'p', 'v', 'm', 'f')",
            &[Some(schema.to_string()), Some(table.name.clone())],
        )
        .await?;
    let Some(r) = found.into_iter().next() else {
        return Err(crate::Error::NotFound(format!("Table {}", table.name)));
    };
    let oid = [at(&r, 0)];
    let mut info = TableInfo {
        exact: true,
        facts: Facts {
            owner: at(&r, 1),
            comment: at(&r, 2),
            data_bytes: (kind != ObjectKind::View).then(|| number(&r, 3)).flatten(),
            index_bytes: (kind != ObjectKind::View).then(|| number(&r, 4)).flatten(),
            total_bytes: (kind != ObjectKind::View).then(|| number(&r, 5)).flatten(),
            ..Default::default()
        },
        ..Default::default()
    };
    let columns = |key: &str, rel: &str| {
        format!(
            "array_to_string(ARRAY(SELECT a.attname FROM unnest(c.{key}) WITH ORDINALITY k(n, o) \
               JOIN pg_attribute a ON a.attrelid = c.{rel} AND a.attnum = k.n ORDER BY k.o), E'\\n')"
        )
    };
    let link = |r: &Vec<Option<String>>| -> Option<Link> {
        Some(Link {
            name: at(r, 0)?,
            table: TableRef {
                database: db.clone(),
                schema: at(r, 1),
                name: at(r, 2)?,
            },
            columns: lines(r, 3),
            ref_columns: lines(r, 4),
            on_delete: pg_action(at(r, 5)),
            on_update: pg_action(at(r, 6)),
        })
    };
    info.references = s
        .query_text(
            db,
            &format!(
                "SELECT c.conname::text, fn.nspname::text, ft.relname::text, {}, {}, \
                   c.confdeltype::text, c.confupdtype::text \
                 FROM pg_constraint c JOIN pg_class ft ON ft.oid = c.confrelid \
                   JOIN pg_namespace fn ON fn.oid = ft.relnamespace \
                 WHERE c.contype = 'f' AND c.conrelid = $1::oid ORDER BY 1",
                columns("conkey", "conrelid"),
                columns("confkey", "confrelid")
            ),
            &oid,
        )
        .await?
        .iter()
        .filter_map(link)
        .collect();
    info.referenced_by = s
        .query_text(
            db,
            &format!(
                "SELECT c.conname::text, tn.nspname::text, t.relname::text, {}, {}, \
                   c.confdeltype::text, c.confupdtype::text \
                 FROM pg_constraint c JOIN pg_class t ON t.oid = c.conrelid \
                   JOIN pg_namespace tn ON tn.oid = t.relnamespace \
                 WHERE c.contype = 'f' AND c.confrelid = $1::oid ORDER BY 2, 3, 1",
                columns("conkey", "conrelid"),
                columns("confkey", "confrelid")
            ),
            &oid,
        )
        .await?
        .iter()
        .filter_map(link)
        .collect();
    let dependency = |r: &Vec<Option<String>>| -> Option<Dependency> {
        Some(Dependency {
            table: TableRef {
                database: db.clone(),
                schema: at(r, 0),
                name: at(r, 1)?,
            },
            kind: pg_kind(at(r, 2).as_deref()),
        })
    };
    // A view's query is a rewrite rule; the rule depends on every relation it reads.
    info.used_by = s
        .query_text(
            db,
            "SELECT DISTINCT vn.nspname::text, v.relname::text, v.relkind::text \
             FROM pg_depend d JOIN pg_rewrite w ON w.oid = d.objid \
               JOIN pg_class v ON v.oid = w.ev_class JOIN pg_namespace vn ON vn.oid = v.relnamespace \
             WHERE d.classid = 'pg_rewrite'::regclass AND d.refclassid = 'pg_class'::regclass \
               AND d.refobjid = $1::oid AND v.oid <> $1::oid \
             ORDER BY 1, 2",
            &oid,
        )
        .await?
        .iter()
        .filter_map(dependency)
        .collect();
    if kind != ObjectKind::Table {
        info.uses = s
            .query_text(
                db,
                "SELECT DISTINCT tn.nspname::text, t.relname::text, t.relkind::text \
                 FROM pg_rewrite w JOIN pg_depend d ON d.objid = w.oid AND d.classid = 'pg_rewrite'::regclass \
                   JOIN pg_class t ON t.oid = d.refobjid AND d.refclassid = 'pg_class'::regclass \
                   JOIN pg_namespace tn ON tn.oid = t.relnamespace \
                 WHERE w.ev_class = $1::oid AND t.oid <> $1::oid AND t.relkind IN ('r', 'p', 'v', 'm', 'f') \
                 ORDER BY 1, 2",
                &oid,
            )
            .await?
            .iter()
            .filter_map(dependency)
            .collect();
    }
    info.triggers = triggers(
        s.query_text(
            db,
            "SELECT trigger_name::text, action_timing::text, event_manipulation::text \
             FROM information_schema.triggers \
             WHERE event_object_schema = $1 AND event_object_table = $2 \
             ORDER BY action_timing, action_order, trigger_name",
            &[Some(schema.to_string()), Some(table.name.clone())],
        )
        .await?,
    );
    Ok(info)
}

// ---- SQLite --------------------------------------------------------------------------

/// Whether `sql` names `name` as an identifier: bare (not inside a longer word), or quoted
/// with `"`, `` ` `` or `[]`. Case does not matter, as in SQLite's own names.
pub(crate) fn names(sql: &str, name: &str) -> bool {
    let sql = sql.to_lowercase();
    let name = name.to_lowercase();
    for quoted in [
        format!("\"{}\"", name.replace('"', "\"\"")),
        format!("`{}`", name.replace('`', "``")),
        format!("[{name}]"),
    ] {
        if sql.contains(&quoted) {
            return true;
        }
    }
    let word = |c: char| c.is_alphanumeric() || c == '_' || c == '$';
    sql.match_indices(&name).any(|(i, _)| {
        let before = sql[..i].chars().next_back();
        let after = sql[i + name.len()..].chars().next();
        !before.is_some_and(word) && !after.is_some_and(word)
    })
}

pub(super) async fn sqlite(
    s: &SqliteSession,
    table: &TableRef,
    kind: ObjectKind,
) -> Result<TableInfo> {
    super::sqlite::only_main(&table.database)?;
    let mut info = TableInfo::default();
    let db = &table.database;
    let link = |r: &Vec<Option<String>>, other: usize| -> Option<Link> {
        Some(Link {
            name: format!("#{}", at(r, 0)?),
            table: TableRef {
                database: db.clone(),
                schema: None,
                name: at(r, other)?,
            },
            columns: lines(r, 2),
            ref_columns: lines(r, 3),
            on_delete: at(r, 4),
            on_update: at(r, 5),
        })
    };
    // A foreign key has no name in SQLite: it is told by its number in the table.
    info.references = s
        .query_text(
            "SELECT f.id, f.\"table\", group_concat(f.\"from\", char(10)), group_concat(f.\"to\", char(10)), \
               f.on_delete, f.on_update \
             FROM pragma_foreign_key_list(?) f GROUP BY f.id ORDER BY f.id",
            &[Some(table.name.clone())],
        )
        .await?
        .iter()
        .filter_map(|r| link(r, 1))
        .collect();
    info.referenced_by = s
        .query_text(
            "SELECT f.id, m.name, group_concat(f.\"from\", char(10)), group_concat(f.\"to\", char(10)), \
               f.on_delete, f.on_update \
             FROM main.sqlite_master m JOIN pragma_foreign_key_list(m.name) f \
             WHERE m.type = 'table' AND lower(f.\"table\") = lower(?) \
             GROUP BY m.name, f.id ORDER BY m.name, f.id",
            &[Some(table.name.clone())],
        )
        .await?
        .iter()
        .filter_map(|r| link(r, 1))
        .collect();
    // SQLite keeps no record of what a view reads: its text is read for the names.
    let objects = s
        .query_text(
            "SELECT name, type, sql FROM main.sqlite_master WHERE type IN ('table', 'view') ORDER BY name",
            &[],
        )
        .await?;
    let dependency = |r: &Vec<Option<String>>| -> Option<Dependency> {
        Some(Dependency {
            table: TableRef {
                database: db.clone(),
                schema: None,
                name: at(r, 0)?,
            },
            kind: if at(r, 1).as_deref() == Some("view") {
                DependencyKind::View
            } else {
                DependencyKind::Table
            },
        })
    };
    info.used_by = objects
        .iter()
        .filter(|r| at(r, 1).as_deref() == Some("view"))
        .filter(|r| !at(r, 0).is_some_and(|n| n.eq_ignore_ascii_case(&table.name)))
        .filter(|r| at(r, 2).is_some_and(|sql| names(&body(&sql), &table.name)))
        .filter_map(dependency)
        .collect();
    if kind != ObjectKind::Table {
        let own = objects
            .iter()
            .find(|r| at(r, 0).is_some_and(|n| n.eq_ignore_ascii_case(&table.name)))
            .and_then(|r| at(r, 2))
            .map(|sql| body(&sql))
            .unwrap_or_default();
        info.uses = objects
            .iter()
            .filter(|r| !at(r, 0).is_some_and(|n| n.eq_ignore_ascii_case(&table.name)))
            .filter(|r| at(r, 0).is_some_and(|n| names(&own, &n)))
            .filter_map(dependency)
            .collect();
    }
    info.triggers = s
        .query_text(
            "SELECT name, sql FROM main.sqlite_master WHERE type = 'trigger' AND lower(tbl_name) = lower(?) ORDER BY name",
            &[Some(table.name.clone())],
        )
        .await?
        .iter()
        .filter_map(|r| {
            let (timing, events) = sqlite_trigger(&at(r, 1)?);
            Some(Trigger {
                name: at(r, 0)?,
                timing,
                events,
            })
        })
        .collect();
    Ok(info)
}

/// What a view's statement reads: the text after its first `AS`, so that the view's own
/// name in `CREATE VIEW name AS` is not taken for a use.
fn body(sql: &str) -> String {
    let lower = sql.to_lowercase();
    let mut from = 0;
    while let Some(i) = lower[from..].find("as") {
        let at_ = from + i;
        let before = lower[..at_].chars().next_back();
        let after = lower[at_ + 2..].chars().next();
        if before.is_some_and(char::is_whitespace)
            && after.is_some_and(|c| c.is_whitespace() || c == '(')
        {
            return sql[at_ + 2..].to_string();
        }
        from = at_ + 2;
    }
    sql.to_string()
}

/// `BEFORE` / `AFTER` / `INSTEAD OF` and the event of a `CREATE TRIGGER` statement.
fn sqlite_trigger(sql: &str) -> (String, String) {
    let upper = sql.to_uppercase();
    let words: Vec<&str> = upper.split_whitespace().collect();
    let timing = if upper.contains(" INSTEAD OF ") {
        "INSTEAD OF"
    } else if words.contains(&"BEFORE") {
        "BEFORE"
    } else {
        "AFTER"
    };
    let event = ["INSERT", "UPDATE", "DELETE"]
        .into_iter()
        .find(|e| words.contains(e))
        .unwrap_or("");
    (timing.to_string(), event.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_is_found_as_a_name_and_not_inside_another() {
        assert!(names("SELECT * FROM orders", "orders"));
        assert!(names("select o.id from \"Orders\" o", "orders"));
        assert!(names("SELECT * FROM [order items]", "order items"));
        assert!(names("SELECT * FROM `odd``name`", "odd`name"));
        assert!(!names("SELECT * FROM orders_2026", "orders"));
        assert!(!names("SELECT * FROM preorders", "orders"));
        assert!(names("SELECT * FROM t JOIN orders ON 1", "orders"));
    }

    #[test]
    fn a_views_own_name_is_not_a_use() {
        let sql = "CREATE VIEW recent_orders AS SELECT * FROM orders";
        assert_eq!(body(sql).trim(), "SELECT * FROM orders");
        assert!(!names(&body(sql), "recent_orders"));
        assert!(names(&body("CREATE VIEW v AS(SELECT 1 FROM x)"), "x"));
    }

    #[test]
    fn triggers_gather_their_events() {
        let rows = vec![
            vec![
                Some("audit".into()),
                Some("AFTER".into()),
                Some("INSERT".into()),
            ],
            vec![
                Some("audit".into()),
                Some("AFTER".into()),
                Some("UPDATE".into()),
            ],
            vec![
                Some("audit".into()),
                Some("AFTER".into()),
                Some("UPDATE".into()),
            ],
            vec![
                Some("stamp".into()),
                Some("BEFORE".into()),
                Some("UPDATE".into()),
            ],
        ];
        assert_eq!(
            triggers(rows),
            vec![
                Trigger {
                    name: "audit".into(),
                    timing: "AFTER".into(),
                    events: "INSERT OR UPDATE".into()
                },
                Trigger {
                    name: "stamp".into(),
                    timing: "BEFORE".into(),
                    events: "UPDATE".into()
                },
            ]
        );
        assert_eq!(
            sqlite_trigger("CREATE TRIGGER t BEFORE DELETE ON orders BEGIN SELECT 1; END"),
            ("BEFORE".into(), "DELETE".into())
        );
        assert_eq!(
            sqlite_trigger("create trigger t instead of update on v begin select 1; end"),
            ("INSTEAD OF".into(), "UPDATE".into())
        );
    }
}
